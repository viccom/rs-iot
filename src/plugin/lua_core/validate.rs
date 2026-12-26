//! 本地脚本保存前校验（V2B-8）：**仅编译 / 解析，不执行**。
//!
//! 与 [`super::manifest::dry_run`] 的分工：dry-run 在实例启动 / reload 期把 main.lua
//! 载入沙箱 VM 后按角色契约检查全局回调——它必须执行顶层 chunk；本模块面向
//! 编辑器「保存前校验」：顶层 chunk 可能含死循环 / 阻塞 IO 等副作用，故只做
//! `Lua::load(...).into_function()`（编译成字节码即止）+ manifest 头静态检查。
//! 角色契约只能做**文本启发式**（`function collect(` / `collect = function`），
//! 结果以 warning 呈现，权威拒载仍由运行期 dry-run 承担。
//!
//! 返回 [`ScriptValidation`] 报告（HTTP 恒 200，`ok=false` 表示校验未通过）。

use mlua::Lua;
use serde::Serialize;
use std::path::Path;

use super::capability::{CUR_API_VER, MIN_API_VER};
use super::manifest;

/// 单条校验错误（语法 / 头部声明 / api_ver 协商）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ValidationError {
    /// 源码行号（1-based；语法错误可定位时给出，否则 None）。
    pub(crate) line: Option<u32>,
    /// 可读错误文案。
    pub(crate) message: String,
}

/// 校验报告（`POST /api/v1/lua/script/validate` 响应体）。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ScriptValidation {
    /// 语法与硬性声明检查全部通过（warning 不影响）。
    pub(crate) ok: bool,
    /// `-- @role` 原始声明（未声明 = null；运行期缺省按 collector 处理）。
    pub(crate) role: Option<String>,
    /// `-- @api_ver`（缺省 1）。
    pub(crate) api_ver: u32,
    /// 硬性错误（任一条存在即 `ok=false`）。
    pub(crate) errors: Vec<ValidationError>,
    /// 非阻断提示（契约回调静态扫描未发现 / stdlib 版本未比对等）。
    pub(crate) warnings: Vec<String>,
}

/// 校验一段 Lua 源文本：manifest 头 → api_ver 协商 → 编译 → 角色契约静态扫描。
///
/// `scripts_root` 仅用于读取本机 stdlib index 做 `@stdlib` 范围提示（缺 index 跳过）。
/// `role_contract=false`（共享库 `kind=lib`）跳过 `@role` 契约检查——库不是入口脚本，
/// 没有 collector/transform 角色，缺省 warning 会误导。
pub(crate) fn validate_source(
    source: &str,
    scripts_root: &Path,
    role_contract: bool,
) -> ScriptValidation {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    let header = match manifest::parse(source) {
        Ok(header) => header,
        Err(message) => {
            errors.push(ValidationError {
                line: None,
                message,
            });
            return ScriptValidation {
                ok: false,
                role: None,
                api_ver: MIN_API_VER,
                errors,
                warnings,
            };
        }
    };

    // 1) api_ver 协商（与 dry_run 同口径，纯声明检查无需执行）。
    if header.api_ver > CUR_API_VER {
        errors.push(ValidationError {
            line: None,
            message: format!(
                "脚本 api_ver {} > 宿主 {CUR_API_VER}，请升级宿主",
                header.api_ver
            ),
        });
    } else if header.api_ver < MIN_API_VER {
        errors.push(ValidationError {
            line: None,
            message: format!(
                "脚本 api_ver {} < 宿主最低 {MIN_API_VER}，请升级脚本",
                header.api_ver
            ),
        });
    }

    // 2) 仅编译不执行：顶层 chunk 的任何副作用（死循环 / IO）都不会触发。
    let lua = Lua::new();
    if let Err(e) = lua.load(source).set_name("=validate").into_function() {
        let message = e.to_string();
        errors.push(ValidationError {
            line: syntax_error_line(&message),
            message,
        });
    }

    // 3) 角色契约静态扫描（与 dry_run 的 All/Any 清单同口径；文本启发式 → warning）。
    match header.role.as_deref() {
        _ if !role_contract => {}
        Some("collector") => warn_missing(&mut warnings, source, &["collect"], false),
        Some("mqtt-north") => warn_missing(&mut warnings, source, &["auth", "up"], false),
        Some("transform") => warn_missing(&mut warnings, source, &["on_timer", "on_rtdata"], true),
        Some(other) => errors.push(ValidationError {
            line: None,
            message: format!("@role {other} 未知（本宿主支持：collector、mqtt-north、transform）"),
        }),
        None => warnings.push("未声明 -- @role：运行期按 collector 缺省处理且不做契约校验".into()),
    }

    // 4) @stdlib 范围 vs 本机 index（缺 index = 种子态，无法比对 → 提示）。
    if let Some(spec) = header.stdlib.as_deref() {
        match super::stdlib_sync::read_index(scripts_root) {
            Some(index) if !manifest::stdlib_range_ok(spec, &index.version) => {
                warnings.push(format!(
                    "本机 stdlib {} 不满足脚本要求 {spec}，运行期将拒载；请 sync（POST /api/v1/lua/stdlib/sync）",
                    index.version
                ));
            }
            Some(_) => {}
            None => warnings.push(format!(
                "脚本要求 stdlib {spec}，本机无 index（种子态）未比对"
            )),
        }
    }

    ScriptValidation {
        ok: errors.is_empty(),
        role: header.role,
        api_ver: header.api_ver,
        errors,
        warnings,
    }
}

/// 角色必需回调的文本扫描：All 清单逐个检查；Any 清单至少其一。
fn warn_missing(warnings: &mut Vec<String>, source: &str, names: &[&'static str], any_of: bool) {
    if any_of {
        if !names.iter().any(|name| defines_global(source, name)) {
            warnings.push(format!(
                "transform 角色需至少定义 {} 其一：静态扫描未发现（运行期 dry-run 将拒载）",
                names.join(" / ")
            ));
        }
        return;
    }
    for name in names {
        if !defines_global(source, name) {
            warnings.push(format!(
                "静态扫描未发现全局 {name}() 定义：显式 @role 需定义该回调，运行期 dry-run 将拒载"
            ));
        }
    }
}

/// 文本启发式：是否出现全局函数定义 `function name(` / `name = function`。
/// 逐行剥离 `--` 注释；`local function name(` 是局部定义，不算全局。
fn defines_global(source: &str, name: &str) -> bool {
    source.lines().any(|line| {
        let code = line.split("--").next().unwrap_or("").trim_start();
        let head = code.strip_prefix("function ").map(str::trim_start);
        if let Some(rest) = head {
            if rest == name
                || rest
                    .strip_prefix(name)
                    .is_some_and(|tail| tail.starts_with('('))
            {
                return true;
            }
        }
        code.starts_with(&format!("{name} = function"))
            || code.starts_with(&format!("{name}=function"))
    })
}

/// 从 mlua 语法错误文案提取行号：`syntax error: validate:3: '=' expected` /
/// `[string "validate"]:3: ...` → 3（首个 `:<数字>:` 段；chunk 名不含冒号）。
fn syntax_error_line(message: &str) -> Option<u32> {
    let bytes = message.as_bytes();
    (0..bytes.len())
        .filter(|&i| bytes[i] == b':')
        .find_map(|i| {
            let digits: Vec<u8> = bytes[i + 1..]
                .iter()
                .copied()
                .take_while(u8::is_ascii_digit)
                .collect();
            (!digits.is_empty() && bytes.get(i + 1 + digits.len()) == Some(&b':'))
                .then(|| std::str::from_utf8(&digits).ok())
                .flatten()
                .and_then(|d| d.parse().ok())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("rsiot-lua-validate-{}", std::process::id()))
    }

    #[test]
    fn good_collector_passes_without_warnings() {
        let src = "-- @role collector\nfunction collect() return {} end";
        let report = validate_source(src, &root(), true);
        assert!(report.ok, "{report:?}");
        assert_eq!(report.role.as_deref(), Some("collector"));
        assert!(report.errors.is_empty());
        assert!(report.warnings.is_empty(), "{report:?}");
    }

    #[test]
    fn syntax_error_reports_line_without_executing() {
        // 顶层含死循环：若校验误执行会挂死；只编译则瞬间返回。
        let src = "-- @role collector\nwhile true do end\nfunction collect( end";
        let report = validate_source(src, &root(), true);
        assert!(!report.ok);
        assert_eq!(report.errors.len(), 1, "{report:?}");
        assert_eq!(report.errors[0].line, Some(3));
        assert!(report.errors[0].message.contains("validate"));
    }

    #[test]
    fn role_contract_missing_callback_is_warning_not_error() {
        let report = validate_source("-- @role transform\nreturn {}", &root(), true);
        assert!(report.ok, "契约缺失只是 warning：{report:?}");
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("on_timer / on_rtdata")),
            "{report:?}"
        );

        let report = validate_source("-- @role mqtt-north\nfunction auth() end", &root(), true);
        assert!(report.ok);
        assert!(
            report.warnings.iter().any(|w| w.contains("up()")),
            "{report:?}"
        );
    }

    #[test]
    fn local_function_does_not_count_as_global_callback() {
        let report = validate_source(
            "-- @role collector\nlocal function collect() end",
            &root(),
            true,
        );
        assert!(
            report.warnings.iter().any(|w| w.contains("collect()")),
            "local function 不是全局回调：{report:?}"
        );
        let report = validate_source(
            "-- @role collector\ncollect = function() end",
            &root(),
            true,
        );
        assert!(report.warnings.is_empty(), "赋值形态应识别：{report:?}");
    }

    #[test]
    fn unknown_role_and_api_ver_are_errors() {
        let report = validate_source("-- @role dashboard\nreturn {}", &root(), true);
        assert!(!report.ok);
        assert!(report.errors[0].message.contains("未知"));

        let report = validate_source("-- @api_ver 999\nreturn {}", &root(), true);
        assert!(!report.ok);
        assert!(report.errors[0].message.contains("升级宿主"));

        let report = validate_source("-- @api_ver abc\nreturn {}", &root(), true);
        assert!(!report.ok);
        assert!(report.errors[0].message.contains("@api_ver"));
    }

    #[test]
    fn lib_mode_skips_role_contract() {
        let report = validate_source("local M = {}\nreturn M", &root(), false);
        assert!(
            report.ok && report.warnings.is_empty(),
            "库无 @role 不应告警：{report:?}"
        );
        let report = validate_source("-- @role collector\nreturn {}", &root(), false);
        assert!(report.warnings.is_empty(), "库模式跳过契约：{report:?}");
    }

    #[test]
    fn undeclared_role_warns_and_stdlib_hint() {
        let report = validate_source("function collect() end", &root(), true);
        assert!(report.ok);
        assert!(report.role.is_none());
        assert!(report.warnings.iter().any(|w| w.contains("@role")));

        let report = validate_source("-- @stdlib >=99.0\nfunction collect() end", &root(), true);
        assert!(report.ok);
        assert!(
            report.warnings.iter().any(|w| w.contains("stdlib")),
            "{report:?}"
        );
    }
}

//! Lua 子系统对外管理面（REST 唯一入口）。
//!
//! `api::routes_lua` 只经本模块触达 Lua 引擎，不再直接引用 `loader`/`stdlib`/
//! `stdlib_sync`/`reload` 内部模块（分层门禁 `scripts/check_layers.py` 的 FORBIDDEN
//! 规则）。本模块只做**策略收口**（保留段判定、已装版本读取、种子计数）与类型/函数
//! 转发，不承载新逻辑——真正的实现在各内部模块，此处是它们的稳定缝。

use std::path::Path;

/// 全实例 reload：仅 stdlib sync 端点（`lua-http`）使用。
#[cfg(feature = "lua-http")]
pub(crate) use crate::plugin::lua_core::reload::reload_all_lua_instances;
#[cfg(feature = "lua")]
pub(crate) use crate::plugin::lua_core::reload::reload_instances_referencing;
pub(crate) use crate::plugin::lua_core::reload::{reload_lua_inst, ReloadOutcome};
pub(crate) use crate::plugin::lua_core::stdlib_sync::InventoryEntry;

// ---- 托管包（.luapkg）管理面（P2）----

pub(crate) use crate::plugin::lua_core::packages::bundle::import_bundle;
pub(crate) use crate::plugin::lua_core::packages::install::{install_bytes, validate_bytes};
pub(crate) use crate::plugin::lua_core::packages::ops::{clone_local, detach, remove, rollback};
pub(crate) use crate::plugin::lua_core::packages::query::{
    capabilities, detail as package_detail, list as package_list, references as package_references,
};
#[cfg(feature = "lua-http")]
pub(crate) use crate::plugin::lua_core::packages::sync::{fetch_catalog, CatalogRequest};
#[cfg(feature = "lua-http")]
pub(crate) use crate::plugin::lua_core::packages::sync::{sync_packages, SyncMode, SyncRequest};
pub(crate) use crate::plugin::lua_core::packages::{
    decode_key_hex, InstallMeta, PackageError, PackageSource, PackageTrust, OFFICIAL_VERIFY_KEYS,
    RESERVED_SCRIPT_DIRS,
};

// V2B-15 本地打包：manifest runtime.api_ver 回填当前宿主值。
pub(crate) use crate::plugin::lua_core::capability::CUR_API_VER;

// ---- 本地脚本编辑器支持面（V2B-7 摘要 / V2B-8 保存前校验）----

pub(crate) use crate::plugin::lua_core::validate::validate_source;

/// 读 main.lua 头部 `-- @role` 原始声明（脚本摘要用；头部解析失败 → None）。
///
/// 与 [`validate_source`] 不同：本函数不编译、不校验契约，只取角色徽标；
/// 未声明返回 None（运行期缺省 collector 由消费方自行标注）。
pub(crate) fn script_role(source: &str) -> Option<String> {
    crate::plugin::lua_core::manifest::parse(source)
        .ok()
        .and_then(|header| header.role)
}

/// 目录 URL 归一化：去首尾空白/尾斜杠、去 query/fragment，scheme 与 host 小写，路径保留。
#[cfg(any(feature = "lua-http", test))]
pub(crate) fn normalize_catalog_url(url: &str) -> String {
    let trimmed = url.trim();
    let trimmed = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
    let trimmed = trimmed.trim_end_matches('/');
    match trimmed.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = match rest.find('/') {
                Some(index) => (&rest[..index], &rest[index..]),
                None => (rest, ""),
            };
            format!(
                "{}://{}{}",
                scheme.to_ascii_lowercase(),
                authority.to_ascii_lowercase(),
                path
            )
        }
        None => trimmed.to_string(),
    }
}

/// 一次 sync 的信任决策：公钥集 + publisher 白名单 + 是否命中专用 trust 条目。
#[cfg(any(feature = "lua-http", test))]
#[derive(Debug, Clone)]
pub(crate) struct CatalogTrustDecision {
    pub(crate) keys: Vec<[u8; 32]>,
    pub(crate) allowed_publishers: Vec<String>,
    /// true = 命中 `lua_package_catalog_trust`（只用该条目 keys，不合并全局/官方钥）；
    /// false = 回退全局 `lua_package_verify_keys` + 内置官方钥（兼容旧配置）。
    pub(crate) trust_bound: bool,
}

/// 按目录 URL 解析本次 sync 的信任锚（P0）。
///
/// - 命中 trust 条目：只用该条目 `keys`；`publishers` 非空时作为白名单。
/// - 未命中但 URL 是**官方目录**（`OFFICIAL_LUA_CATALOG_URL`）：用内置官方公钥
///   （`trust_bound=true`，默认市场开箱可用，不需要用户手配 trust）。
/// - 其余未命中：回退全局 `lua_package_verify_keys` + 内置官方钥（`trust_bound=false`，
///   调用方应回告 warning）。
/// - 重复 url / 空 keys → `catalog_invalid`。
#[cfg(any(feature = "lua-http", test))]
pub(crate) fn catalog_verify_keys(
    catalog_url: &str,
    trust: &[crate::config::CatalogTrust],
    global_keys: &[String],
) -> Result<CatalogTrustDecision, PackageError> {
    let target = normalize_catalog_url(catalog_url);
    let mut matched = trust
        .iter()
        .filter(|entry| normalize_catalog_url(&entry.url) == target);
    let first = matched.next();
    if matched.next().is_some() {
        return Err(PackageError::bad_request(
            "catalog_invalid",
            format!("lua_package_catalog_trust 存在重复 url: {catalog_url}"),
        ));
    }
    match first {
        Some(entry) => {
            if entry.keys.is_empty() {
                return Err(PackageError::bad_request(
                    "catalog_invalid",
                    format!("目录信任条目 {} 未配置 keys", entry.url),
                ));
            }
            let keys = entry
                .keys
                .iter()
                .map(|key| decode_key_hex(key))
                .collect::<Result<Vec<_>, _>>()?;
            let allowed_publishers = entry
                .publishers
                .iter()
                .map(|publisher| publisher.trim().to_ascii_lowercase())
                .filter(|publisher| !publisher.is_empty())
                .collect();
            Ok(CatalogTrustDecision {
                keys,
                allowed_publishers,
                trust_bound: true,
            })
        }
        None => {
            if target == normalize_catalog_url(crate::config::OFFICIAL_LUA_CATALOG_URL) {
                let key = decode_key_hex(crate::config::OFFICIAL_LUA_CATALOG_VERIFY_KEY)?;
                return Ok(CatalogTrustDecision {
                    keys: vec![key],
                    allowed_publishers: Vec::new(),
                    trust_bound: true,
                });
            }
            let mut keys = global_keys
                .iter()
                .map(|key| decode_key_hex(key))
                .collect::<Result<Vec<_>, _>>()?;
            keys.extend_from_slice(OFFICIAL_VERIFY_KEYS);
            Ok(CatalogTrustDecision {
                keys,
                allowed_publishers: Vec::new(),
                trust_bound: false,
            })
        }
    }
}

/// 生效的目录验签公钥集：配置钥 + 内置官方钥（去重由调用方按字节自行处理）。
pub(crate) fn package_verify_keys(configured: &[String]) -> Result<Vec<[u8; 32]>, PackageError> {
    let mut keys: Vec<[u8; 32]> = configured
        .iter()
        .map(|value| decode_key_hex(value))
        .collect::<Result<_, _>>()?;
    keys.extend_from_slice(OFFICIAL_VERIFY_KEYS);
    Ok(keys)
}

/// 保留段判定（D11 封闭集，单一事实源 `loader::RESERVED_TOP`）。
///
/// REST 的 `_lib/` 写入校验与 loader 的 require 路由共用这一判定——此前 api 层
/// 直接遍历 `loader::RESERVED_TOP`，两处各自持有同一规则。
pub(crate) fn is_reserved_top(seg: &str) -> bool {
    crate::plugin::lua_core::loader::RESERVED_TOP.contains(&seg)
}

/// 保留段全集（仅测试使用：REST 的保留段拒绝测试遍历此表；如需对外回显，
/// 去掉 `cfg(test)` 即可——事实源仍是 `loader::RESERVED_TOP`）。
#[cfg(test)]
pub(crate) fn reserved_top() -> &'static [&'static str] {
    crate::plugin::lua_core::loader::RESERVED_TOP
}

/// 解析实例生效参数（P0）：托管包按 sidecar manifest 合并默认值并校验；
/// 本地脚本原样透传 `app_config.params`。返回 Arc 供 ApiCtx 共享。
pub(crate) fn script_params(
    scripts_root: &Path,
    script: &str,
    app_params: &serde_json::Map<String, serde_json::Value>,
) -> Result<std::sync::Arc<std::collections::BTreeMap<String, serde_json::Value>>, String> {
    crate::plugin::lua_core::packages::params::load_for_script(scripts_root, script, app_params)
        .map(std::sync::Arc::new)
}

/// 本地 stdlib 清单（版本 + 条目）。
pub(crate) fn stdlib_inventory(scripts_root: &Path) -> (Option<String>, Vec<InventoryEntry>) {
    crate::plugin::lua_core::stdlib_sync::inventory(scripts_root)
}

/// 本地已装 stdlib 版本（`_stdlib/.index.json`；缺失 → None，首装跟随 latest）。
/// 仅 stdlib sync 的 pin 解析（`lua-http`）使用。
#[cfg(feature = "lua-http")]
pub(crate) fn installed_stdlib_version(scripts_root: &Path) -> Option<String> {
    crate::plugin::lua_core::stdlib_sync::read_index(scripts_root).map(|i| i.version)
}

/// 种子模块数（仅测试使用：REST 清单回显测试的期望值分母）。
#[cfg(test)]
pub(crate) fn seed_module_count() -> usize {
    crate::plugin::lua_core::stdlib::SEED_MODULES.len()
}

/// 验签同步官方源/镜像（仅 `lua-http` feature；无此 feature 时 sync 端点一并缺席）。
#[cfg(feature = "lua-http")]
pub(crate) async fn stdlib_sync(
    upstream: &str,
    scripts_root: &Path,
    pin: Option<&str>,
) -> Result<crate::plugin::lua_core::stdlib_sync::SyncReport, String> {
    crate::plugin::lua_core::stdlib_sync::sync(upstream, scripts_root, pin).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CatalogTrust;

    fn hex_key(byte: u8) -> String {
        format!("{byte:02x}").repeat(32)
    }

    #[test]
    fn normalize_catalog_url_trims_and_lowercases() {
        assert_eq!(
            normalize_catalog_url(" HTTPS://Luascr.PX.Metme.Top/catalog/?channel=stable#x "),
            "https://luascr.px.metme.top/catalog"
        );
        assert_eq!(
            normalize_catalog_url("https://host/catalog///"),
            "https://host/catalog"
        );
    }

    #[test]
    fn trust_entry_uses_only_its_keys_not_global() {
        let trust = vec![CatalogTrust {
            url: "https://hub.example/catalog/".into(),
            keys: vec![hex_key(1)],
            publishers: vec![" Viccom ".into()],
        }];
        let global = vec![hex_key(2)];
        let decision = catalog_verify_keys("https://HUB.example/catalog", &trust, &global).unwrap();
        assert!(decision.trust_bound);
        assert_eq!(decision.keys, vec![[1u8; 32]], "不得合并全局钥");
        assert_eq!(decision.allowed_publishers, vec!["viccom"]);
    }

    #[test]
    fn unmatched_catalog_falls_back_to_global_keys() {
        let trust = vec![CatalogTrust {
            url: "https://hub.example/catalog".into(),
            keys: vec![hex_key(1)],
            publishers: vec![],
        }];
        let global = vec![hex_key(2)];
        let decision =
            catalog_verify_keys("https://other.example/catalog", &trust, &global).unwrap();
        assert!(!decision.trust_bound);
        assert!(decision.keys.contains(&[2u8; 32]));
        assert!(decision.allowed_publishers.is_empty());
    }

    #[test]
    fn duplicate_url_or_empty_keys_rejected() {
        let dup = vec![
            CatalogTrust {
                url: "https://hub.example/catalog".into(),
                keys: vec![hex_key(1)],
                publishers: vec![],
            },
            CatalogTrust {
                url: "https://hub.example/catalog/".into(),
                keys: vec![hex_key(2)],
                publishers: vec![],
            },
        ];
        let err = catalog_verify_keys("https://hub.example/catalog", &dup, &[]).unwrap_err();
        assert_eq!(err.code, "catalog_invalid");
        assert!(err.message.contains("重复"));

        let empty = vec![CatalogTrust {
            url: "https://hub.example/catalog".into(),
            keys: vec![],
            publishers: vec![],
        }];
        let err = catalog_verify_keys("https://hub.example/catalog", &empty, &[]).unwrap_err();
        assert_eq!(err.code, "catalog_invalid");
    }

    /// 官方目录不配任何 trust 也能验签：默认市场自带默认信任锚。
    #[test]
    fn official_catalog_is_trusted_without_explicit_trust_config() {
        let decision = catalog_verify_keys(crate::config::OFFICIAL_LUA_CATALOG_URL, &[], &[])
            .expect("official catalog must resolve trust out of the box");
        assert!(
            decision.trust_bound,
            "official catalog is bound by the built-in anchor"
        );
        let official =
            decode_key_hex(crate::config::OFFICIAL_LUA_CATALOG_VERIFY_KEY).expect("official key");
        assert_eq!(decision.keys, vec![official]);
        assert!(decision.allowed_publishers.is_empty());
    }

    /// 用户显式为官方目录配了 trust → 以用户配置为准（可轮换/收紧 publisher）。
    #[test]
    fn explicit_trust_for_official_catalog_overrides_builtin_anchor() {
        let trust = vec![CatalogTrust {
            url: crate::config::OFFICIAL_LUA_CATALOG_URL.into(),
            keys: vec![hex_key(9)],
            publishers: vec!["viccom".into()],
        }];
        let decision =
            catalog_verify_keys(crate::config::OFFICIAL_LUA_CATALOG_URL, &trust, &[]).unwrap();
        assert!(decision.trust_bound);
        assert_eq!(decision.keys, vec![[9u8; 32]], "不得把内置钥混进来");
        assert_eq!(decision.allowed_publishers, vec!["viccom"]);
    }
}

//! 实例参数解析与运行期注入（P0）。
//!
//! 生效值 = `manifest.params[].default` ← `app_config.params`。
//! 托管包（存在 `.package.json` sidecar）按 manifest 校验：未知参数名、类型不符、
//! 必填缺失、min/max/enum 越界均报错（实例启动失败，不静默降级）。
//! 本地脚本（无 sidecar）不做 manifest 校验，`app_config.params` 原样注入。

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value};

use super::manifest::{PackageManifest, ParamSpec};
use super::sidecar;

/// 合并默认值并校验，返回生效参数表。
pub(crate) fn resolve(
    specs: &[ParamSpec],
    app: &Map<String, Value>,
) -> Result<BTreeMap<String, Value>, String> {
    for key in app.keys() {
        if !specs.iter().any(|spec| spec.name == *key) {
            return Err(format!("未知参数 {key}（manifest 未声明）"));
        }
    }
    let mut out = BTreeMap::new();
    for spec in specs {
        let value = app.get(&spec.name).or(spec.default.as_ref());
        let Some(value) = value else {
            if spec.required {
                return Err(format!("缺少必填参数 {}", spec.name));
            }
            continue;
        };
        validate_value(spec, value)?;
        out.insert(spec.name.clone(), value.clone());
    }
    Ok(out)
}

fn validate_value(spec: &ParamSpec, value: &Value) -> Result<(), String> {
    let ok = match spec.ty.as_str() {
        "number" => value.as_f64().is_some(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        _ => false,
    };
    if !ok {
        return Err(format!("参数 {} 期望 {}，实际 {value}", spec.name, spec.ty));
    }
    if let Some(number) = value.as_f64() {
        if let Some(min) = spec.min {
            if number < min {
                return Err(format!("参数 {}={number} 小于下限 {min}", spec.name));
            }
        }
        if let Some(max) = spec.max {
            if number > max {
                return Err(format!("参数 {}={number} 超过上限 {max}", spec.name));
            }
        }
    }
    if let Some(enum_values) = &spec.enum_values {
        if let Some(text) = value.as_str() {
            if !enum_values.iter().any(|allowed| allowed == text) {
                return Err(format!(
                    "参数 {}={text:?} 不在枚举 {enum_values:?}",
                    spec.name
                ));
            }
        }
    }
    Ok(())
}

/// 按脚本是否托管分流：托管包校验 manifest 并合并默认值；本地脚本原样返回。
pub(crate) fn load_for_script(
    scripts_root: &Path,
    script: &str,
    app_params: &Map<String, Value>,
) -> Result<BTreeMap<String, Value>, String> {
    let dir = scripts_root.join(script);
    let sidecar = sidecar::read(&dir)
        .map_err(|error| format!("读取托管包 sidecar 失败: {}", error.message))?;
    match sidecar {
        Some(sidecar) => {
            let manifest: PackageManifest = serde_json::from_value(sidecar.manifest.clone())
                .map_err(|error| format!("sidecar manifest 解析失败: {error}"))?;
            let specs = manifest.param_specs().map_err(|error| error.message)?;
            resolve(&specs, app_params)
        }
        None => Ok(app_params.clone().into_iter().collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec {
                name: "period".into(),
                ty: "number".into(),
                required: false,
                default: Some(json!(5)),
                description: None,
                enum_values: None,
                min: Some(1.0),
                max: Some(60.0),
            },
            ParamSpec {
                name: "mode".into(),
                ty: "string".into(),
                required: false,
                default: Some(json!("fast")),
                description: None,
                enum_values: Some(vec!["fast".into(), "slow".into()]),
                min: None,
                max: None,
            },
            ParamSpec {
                name: "token".into(),
                ty: "string".into(),
                required: true,
                default: None,
                description: None,
                enum_values: None,
                min: None,
                max: None,
            },
        ]
    }

    fn app(value: serde_json::Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn defaults_apply_and_app_overrides() {
        let out = resolve(&specs(), &app(json!({"token":"abc","period":10}))).unwrap();
        assert_eq!(out["period"], json!(10), "app 覆盖默认");
        assert_eq!(out["mode"], json!("fast"), "未给走默认");
        assert_eq!(out["token"], json!("abc"));
    }

    #[test]
    fn unknown_required_type_range_enum_rejected() {
        assert!(resolve(&specs(), &app(json!({"token":"abc","nope":1})))
            .unwrap_err()
            .contains("未知参数"));
        assert!(resolve(&specs(), &app(json!({})))
            .unwrap_err()
            .contains("缺少必填参数"));
        assert!(resolve(&specs(), &app(json!({"token":"abc","period":"5"})))
            .unwrap_err()
            .contains("期望 number"));
        assert!(resolve(&specs(), &app(json!({"token":"abc","period":100})))
            .unwrap_err()
            .contains("超过上限"));
        assert!(
            resolve(&specs(), &app(json!({"token":"abc","mode":"turbo"})))
                .unwrap_err()
                .contains("不在枚举")
        );
    }

    #[test]
    fn local_script_passes_through_without_manifest() {
        let root = std::env::temp_dir().join(format!("rsiot-params-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("local")).unwrap();
        let out = load_for_script(&root, "local", &app(json!({"anything": true, "n": 2}))).unwrap();
        assert_eq!(out["anything"], json!(true));
        assert_eq!(out["n"], json!(2));
        let _ = std::fs::remove_dir_all(&root);
    }
}

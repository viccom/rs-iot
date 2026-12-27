//! 模型/设备校验（计划 T3 结构自校验 + T5 引用完整性）。
//!
//! 结构自校验（`DeviceModel::validate` / [`valid_id`]）：id 与 tag 名字符集、
//! tag 名模型内唯一、模板 addr 占位符 ⊆ 模型 params。
//! 引用完整性（T5 补）：模型存在、参数齐套、覆盖 tag ∈ 模型、绑定合法。

use crate::model::addr;
use crate::model::types::{DeviceEntry, DeviceModel, Provenance};
use std::collections::BTreeSet;

// 校验错误类型定义在 `error`（`RsIotError::Model(#[from] …)` 直接持有它；定义在
// 本模块会造成 error -> model 回边），此处重导出保持 `model::validate::ModelError`
// 路径与既有匹配点不变。
pub use crate::error::ModelError;

/// id/tag 名合法性：非空、无空白、不含 `. * { } ,`（允许中文等非 ASCII——
/// 迁移场景既有 label 如 "炉温" 合法）。
pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && !s
            .chars()
            .any(|c| c.is_whitespace() || ['.', '*', '{', '}', ','].contains(&c))
}

/// extra 扩展槽键契约（设计 §4.1，规范性）：`x_` 前缀 + 非空的
/// ASCII 字母/数字/下划线余部，即 `^x_[A-Za-z0-9_]+$`。
fn valid_extra_key(k: &str) -> bool {
    k.strip_prefix("x_").is_some_and(|rest| {
        !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// 模型结构自校验：model_id/tag 名/addr 占位符一致性 + extra 键契约（§4.1）。
pub fn validate_model(m: &DeviceModel) -> Result<(), ModelError> {
    if !valid_id(&m.model_id) {
        return Err(ModelError::InvalidId {
            what: "model_id",
            value: m.model_id.clone(),
        });
    }
    if let Some(provenance) = &m.provenance {
        validate_provenance(m, provenance)?;
    }
    for (field, value) in [
        ("comm_profiles", &m.comm_profiles),
        ("business_fields", &m.business_fields),
    ] {
        if let Some(value) = value {
            if !value.is_array() {
                return Err(ModelError::InvalidPlatformField {
                    model: m.model_id.clone(),
                    field,
                    reason: "必须为 JSON 数组".into(),
                });
            }
        }
    }
    for key in m.extra.keys() {
        if !valid_extra_key(key) {
            return Err(ModelError::BadExtraKey {
                model: m.model_id.clone(),
                tag: None,
                key: key.clone(),
            });
        }
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let declared: BTreeSet<&str> = m.params.iter().map(String::as_str).collect();
    if let Some(specs) = &m.param_specs {
        for param in specs.keys() {
            if !declared.contains(param.as_str()) {
                return Err(ModelError::UndeclaredParamSpec {
                    model: m.model_id.clone(),
                    param: param.clone(),
                });
            }
        }
    }
    for t in &m.tags {
        if !valid_id(&t.name) {
            return Err(ModelError::InvalidId {
                what: "tag",
                value: t.name.clone(),
            });
        }
        if let Some(semantic) = &t.semantic {
            validate_semantic(&m.model_id, &t.name, semantic)?;
        }
        if !seen.insert(t.name.as_str()) {
            return Err(ModelError::DuplicateTag {
                model: m.model_id.clone(),
                tag: t.name.clone(),
            });
        }
        for key in t.extra.keys() {
            if !valid_extra_key(key) {
                return Err(ModelError::BadExtraKey {
                    model: m.model_id.clone(),
                    tag: Some(t.name.clone()),
                    key: key.clone(),
                });
            }
        }
        if let Some(a) = &t.addr {
            for name in addr::placeholders(a).map_err(|e| ModelError::BadAddr {
                model: m.model_id.clone(),
                tag: t.name.clone(),
                reason: e.to_string(),
            })? {
                if !declared.contains(name.as_str()) {
                    return Err(ModelError::UndeclaredParam {
                        model: m.model_id.clone(),
                        tag: t.name.clone(),
                        param: name,
                    });
                }
            }
        }
    }
    Ok(())
}

fn validate_provenance(m: &DeviceModel, p: &Provenance) -> Result<(), ModelError> {
    let fail = |reason: String| ModelError::InvalidProvenance {
        model: m.model_id.clone(),
        reason,
    };
    if p.source.trim().is_empty() || p.source.chars().any(char::is_whitespace) {
        return Err(fail("source 必须非空且不含空白".into()));
    }
    if !valid_id(&p.source_id) || p.source_id.contains('@') {
        return Err(fail(format!("source_id {:?} 非法", p.source_id)));
    }
    if p.source_revision == 0 {
        return Err(fail("source_revision 必须 >= 1".into()));
    }
    if p.source_version.trim().is_empty() {
        return Err(fail("source_version 不能为空".into()));
    }
    if p.projection.trim().is_empty() || p.projection.chars().any(char::is_whitespace) {
        return Err(fail("projection 必须非空且不含空白".into()));
    }
    if p.synced_at < 0 {
        return Err(fail("synced_at 不能为负".into()));
    }
    let Some(hex) = p.content_hash.strip_prefix("sha256:") else {
        return Err(fail("content_hash 必须以 sha256: 开头".into()));
    };
    if hex.len() != 64
        || !hex
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    {
        return Err(fail("content_hash 必须是 64 位小写 hex".into()));
    }
    let expected = format!("{}@{}", p.source_id, p.source_revision);
    if m.model_id != expected {
        return Err(fail(format!(
            "model_id 必须等于 source_id@source_revision（{expected}）"
        )));
    }
    if let Some(url) = &p.source_url {
        let lower = url.to_ascii_lowercase();
        if url.len() > 2048
            || url.chars().any(|c| c.is_whitespace() || c.is_control())
            || !(lower.starts_with("http://") || lower.starts_with("https://"))
        {
            return Err(fail("source_url 必须为 http(s) URL".into()));
        }
    }
    Ok(())
}

fn validate_semantic(model: &str, tag: &str, value: &str) -> Result<(), ModelError> {
    let segments: Vec<&str> = value.split('.').collect();
    let ok = segments.len() >= 2
        && segments.iter().all(|segment| {
            segment
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_lowercase())
                && segment
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        });
    if ok {
        Ok(())
    } else {
        Err(ModelError::BadSemantic {
            model: model.to_string(),
            tag: tag.to_string(),
            value: value.to_string(),
        })
    }
}

/// 设备条目结构自校验（devid 非空合法；引用完整性见 T5 的 devreg 写入校验）。
pub fn validate_device_id(dev: &DeviceEntry) -> Result<(), ModelError> {
    if !valid_id(&dev.devid) {
        return Err(ModelError::InvalidId {
            what: "devid",
            value: dev.devid.clone(),
        });
    }
    Ok(())
}

/// 引用完整性校验（写入前，纯函数）：params 齐套（模型声明 ⊆ 设备提供；
/// 多余参数容忍——与 `addr::resolve` 容忍口径一致，参数可服务非 addr 用途）
/// + 覆盖 tag ∈ 模型 tags。
///
/// 模型存在性由 store 层查 lux（→ [`ModelError::ModelNotFound`]）；
/// DeviceBinding 合法性预留 M-2（实例接线期才有消费方）。
pub fn validate_device_entry(dev: &DeviceEntry, model: &DeviceModel) -> Result<(), ModelError> {
    for p in &model.params {
        if !dev.params.contains_key(p) {
            return Err(ModelError::MissingDeviceParam {
                devid: dev.devid.clone(),
                param: p.clone(),
            });
        }
    }
    let known: BTreeSet<&str> = model.tags.iter().map(|t| t.name.as_str()).collect();
    for tag in dev.overrides.keys() {
        if !known.contains(tag.as_str()) {
            return Err(ModelError::UnknownTagOverride {
                devid: dev.devid.clone(),
                tag: tag.clone(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::types::{TagOverride, TagTemplate};

    fn ok_model() -> DeviceModel {
        DeviceModel {
            model_id: "vx_dtz341".into(),
            params: vec!["base".into(), "db".into()],
            tags: vec![
                TagTemplate {
                    name: "ua".into(),
                    data_type: "f32".into(),
                    addr: Some("holding:{base}:f32".into()),
                    ..Default::default()
                },
                TagTemplate {
                    name: "总加".into(),
                    data_type: "f64".into(),
                    addr: Some("DB{db}.DBD{base}+4".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn valid_id_rules() {
        assert!(valid_id("vx_dtz341"));
        assert!(valid_id("_sys_rsiot"));
        assert!(valid_id("总加"), "允许中文（迁移场景既有 label）");
        assert!(!valid_id(""), "空非法");
        assert!(!valid_id("a b"), "空白非法");
        assert!(!valid_id("a.b"), "点号与 tag_key 层级冲突");
        assert!(!valid_id("a*b"), "星号与 glob 冲突");
        assert!(!valid_id("{a}"), "花括号与地址占位符冲突");
        assert!(!valid_id("a,b"), "逗号与 wire 串接冲突");
    }

    #[test]
    fn well_formed_model_passes() {
        assert_eq!(validate_model(&ok_model()), Ok(()));
    }

    #[test]
    fn empty_model_id_rejected() {
        let mut m = ok_model();
        m.model_id = String::new();
        assert_eq!(
            validate_model(&m),
            Err(ModelError::InvalidId {
                what: "model_id",
                value: String::new()
            })
        );
    }

    #[test]
    fn illegal_model_id_rejected() {
        let mut m = ok_model();
        m.model_id = "bad id".into();
        assert!(matches!(
            validate_model(&m),
            Err(ModelError::InvalidId {
                what: "model_id",
                ..
            })
        ));
    }

    #[test]
    fn duplicate_tag_name_rejected() {
        let mut m = ok_model();
        m.tags[1].name = "ua".into();
        assert_eq!(
            validate_model(&m),
            Err(ModelError::DuplicateTag {
                model: "vx_dtz341".into(),
                tag: "ua".into()
            })
        );
    }

    #[test]
    fn empty_or_illegal_tag_name_rejected() {
        let mut m = ok_model();
        m.tags[0].name = String::new();
        assert!(matches!(
            validate_model(&m),
            Err(ModelError::InvalidId { what: "tag", .. })
        ));
        let mut m = ok_model();
        m.tags[0].name = "a.b".into();
        assert!(matches!(
            validate_model(&m),
            Err(ModelError::InvalidId { what: "tag", .. })
        ));
    }

    #[test]
    fn addr_placeholder_undeclared_rejected() {
        let mut m = ok_model();
        m.params = vec!["base".into()]; // 少声明 db
        assert_eq!(
            validate_model(&m),
            Err(ModelError::UndeclaredParam {
                model: "vx_dtz341".into(),
                tag: "总加".into(),
                param: "db".into()
            })
        );
    }

    #[test]
    fn malformed_addr_template_rejected() {
        let mut m = ok_model();
        m.tags[0].addr = Some("holding:{base".into()); // 未闭合
        assert!(matches!(
            validate_model(&m),
            Err(ModelError::BadAddr { .. })
        ));
    }

    #[test]
    fn none_addr_skips_consistency() {
        // lua/纯软设备模型 addr=None（M-2 dataSim 路径）。
        let mut m = ok_model();
        m.tags[0].addr = None;
        m.tags[1].addr = None;
        assert_eq!(validate_model(&m), Ok(()));
    }

    // ===== extra 扩展槽键契约（设计 §4.1：^x_[A-Za-z0-9_]+$） =====

    #[test]
    fn model_extra_bad_key_rejected() {
        // 模型级 extra 非 x_ 前缀键 → Err（带 model/键名，tag=None）。
        let mut m = ok_model();
        m.extra.insert("bad_key".into(), serde_json::json!(1));
        assert_eq!(
            validate_model(&m),
            Err(ModelError::BadExtraKey {
                model: "vx_dtz341".into(),
                tag: None,
                key: "bad_key".into()
            })
        );
    }

    #[test]
    fn tag_extra_typo_key_rejected() {
        // tag 级 extra 拼写错误键（"vendo"）→ Err（带 model/tag/键名）。
        let mut m = ok_model();
        m.tags[0]
            .extra
            .insert("vendo".into(), serde_json::json!("威胜"));
        assert_eq!(
            validate_model(&m),
            Err(ModelError::BadExtraKey {
                model: "vx_dtz341".into(),
                tag: Some("ua".into()),
                key: "vendo".into()
            })
        );
    }

    #[test]
    fn extra_key_edge_cases() {
        // 合法：x_scale（纯小写）+ x_S7_len（大写/数字允许）。
        let mut m = ok_model();
        m.extra.insert("x_scale".into(), serde_json::json!(0.1));
        m.tags[0]
            .extra
            .insert("x_S7_len".into(), serde_json::json!(4));
        assert_eq!(
            validate_model(&m),
            Ok(()),
            "x_scale / x_S7_len（大写允许）合法"
        );
        // "x_" 单独：余部为空 → Err。
        let mut m = ok_model();
        m.extra.insert("x_".into(), serde_json::json!(1));
        assert!(
            matches!(
                validate_model(&m),
                Err(ModelError::BadExtraKey { key, .. }) if key == "x_"
            ),
            "x_ 余部为空非法"
        );
    }

    #[test]
    fn valid_extra_keys_pass() {
        let mut m = ok_model();
        m.extra.insert("x_code".into(), serde_json::json!(7));
        m.extra
            .insert("x_asset_category".into(), serde_json::json!("动力配电"));
        m.tags[1]
            .extra
            .insert("x_alarm_high".into(), serde_json::json!(90.0));
        assert_eq!(validate_model(&m), Ok(()));
    }

    #[test]
    fn declared_but_unused_param_allowed() {
        // params ⊇ addr 占位符即可（同模型参数被不同 tag 部分使用）。
        let mut m = ok_model();
        m.params.push("spare".into());
        assert_eq!(validate_model(&m), Ok(()));
    }

    #[test]
    fn param_specs_must_reference_declared_params() {
        let mut m = ok_model();
        m.param_specs = Some(
            [(
                "base".to_string(),
                crate::model::types::DeviceParamSpec {
                    desc: Some("起始地址".into()),
                    default: Some("0".into()),
                },
            )]
            .into_iter()
            .collect(),
        );
        assert_eq!(validate_model(&m), Ok(()));

        m.param_specs.as_mut().unwrap().insert(
            "ghost".into(),
            crate::model::types::DeviceParamSpec::default(),
        );
        assert_eq!(
            validate_model(&m),
            Err(ModelError::UndeclaredParamSpec {
                model: "vx_dtz341".into(),
                param: "ghost".into(),
            })
        );
    }

    #[test]
    fn device_id_validated() {
        let ok = DeviceEntry {
            devid: "dev1".into(),
            model: "m".into(),
            ..Default::default()
        };
        assert_eq!(validate_device_id(&ok), Ok(()));
        let bad = DeviceEntry {
            devid: "dev 1".into(),
            model: "m".into(),
            ..Default::default()
        };
        assert!(matches!(
            validate_device_id(&bad),
            Err(ModelError::InvalidId { what: "devid", .. })
        ));
    }

    #[test]
    fn override_keys_use_same_charset_via_valid_id() {
        // 覆盖键 = tag 名：同一字符集规则（BTreeMap key，写入侧校验复用 valid_id）。
        assert!(valid_id("ua"));
        assert!(!valid_id("u a"));
        let _ = TagOverride::default();
    }

    // ===== T5 引用完整性 =====

    fn host_model() -> DeviceModel {
        DeviceModel {
            model_id: "m1".into(),
            params: vec!["base".into()],
            tags: vec![TagTemplate {
                name: "ua".into(),
                data_type: "f32".into(),
                addr: Some("holding:{base}:f32".into()),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn device(params: &[(&str, &str)], overrides: &[(&str, TagOverride)]) -> DeviceEntry {
        DeviceEntry {
            devid: "d1".into(),
            model: "m1".into(),
            params: params
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            overrides: overrides
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn complete_params_and_known_override_pass() {
        let dev = device(
            &[("base", "100")],
            &[(
                "ua",
                TagOverride {
                    deadband: Some(None),
                    ..Default::default()
                },
            )],
        );
        assert_eq!(validate_device_entry(&dev, &host_model()), Ok(()));
    }

    #[test]
    fn missing_param_rejected() {
        let dev = device(&[], &[]);
        assert_eq!(
            validate_device_entry(&dev, &host_model()),
            Err(ModelError::MissingDeviceParam {
                devid: "d1".into(),
                param: "base".into()
            })
        );
    }

    #[test]
    fn extra_param_tolerated() {
        // 齐套 = 模型声明 ⊆ 设备提供；多余容忍（与 resolve 口径一致）。
        let dev = device(&[("base", "100"), ("spare", "x")], &[]);
        assert_eq!(validate_device_entry(&dev, &host_model()), Ok(()));
    }

    #[test]
    fn unknown_tag_override_rejected() {
        let dev = device(&[("base", "100")], &[("nope", TagOverride::default())]);
        assert_eq!(
            validate_device_entry(&dev, &host_model()),
            Err(ModelError::UnknownTagOverride {
                devid: "d1".into(),
                tag: "nope".into()
            })
        );
    }

    fn platform_model() -> DeviceModel {
        let mut m = ok_model();
        m.model_id = "acme-dtz341@3".into();
        m.tags[0].semantic = Some("meter.voltage_a".into());
        m.provenance = Some(Provenance {
            source: "platform".into(),
            source_id: "acme-dtz341".into(),
            source_version: "1.4.0".into(),
            source_revision: 3,
            projection: "rs-iot-edge@3".into(),
            synced_at: 1_734_835_200,
            content_hash: format!("sha256:{}", "a".repeat(64)),
            source_url: None,
        });
        m
    }

    #[test]
    fn platform_model_with_provenance_passes() {
        assert_eq!(validate_model(&platform_model()), Ok(()));
    }

    #[test]
    fn provenance_model_id_mismatch_rejected() {
        let mut m = platform_model();
        m.model_id = "acme-dtz341@4".into();
        assert!(matches!(
            validate_model(&m),
            Err(ModelError::InvalidProvenance { .. })
        ));
    }

    #[test]
    fn provenance_bad_hash_rejected() {
        let mut m = platform_model();
        m.provenance.as_mut().unwrap().content_hash = "md5:abc".into();
        assert!(matches!(
            validate_model(&m),
            Err(ModelError::InvalidProvenance { .. })
        ));
    }

    #[test]
    fn bad_semantic_rejected() {
        let mut m = platform_model();
        m.tags[0].semantic = Some("Meter.Voltage".into());
        assert!(matches!(
            validate_model(&m),
            Err(ModelError::BadSemantic { .. })
        ));
    }

    #[test]
    fn provenance_source_id_with_at_rejected() {
        let mut m = platform_model();
        m.provenance.as_mut().unwrap().source_id = "a@b".into();
        m.model_id = "a@b@3".into();
        assert!(matches!(
            validate_model(&m),
            Err(ModelError::InvalidProvenance { .. })
        ));
    }

    #[test]
    fn provenance_uppercase_hash_rejected() {
        let mut m = platform_model();
        m.provenance.as_mut().unwrap().content_hash = format!("sha256:{}", "A".repeat(64));
        assert!(matches!(
            validate_model(&m),
            Err(ModelError::InvalidProvenance { .. })
        ));
    }

    #[test]
    fn platform_array_fields_shape_enforced() {
        let mut m = platform_model();
        m.comm_profiles = Some(serde_json::json!({"not": "array"}));
        assert!(matches!(
            validate_model(&m),
            Err(ModelError::InvalidPlatformField {
                field: "comm_profiles",
                ..
            })
        ));
        let mut m = platform_model();
        m.business_fields = Some(serde_json::json!("not-array"));
        assert!(matches!(
            validate_model(&m),
            Err(ModelError::InvalidPlatformField {
                field: "business_fields",
                ..
            })
        ));
    }
}

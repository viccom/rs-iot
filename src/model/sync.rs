//! 设备模型平台同步域（P1；决策 `docs/decisions/2026-12-22-device-model-platform-sync.md`）。
//!
//! 职责：原始 JSON 的 canonical hash 复核、bundle 幂等应用（只增不改）、
//! 替换式 adopt、detach/retire/status。模型只读闸在 `store` 层兜底；
//! 本模块是唯一允许写入带 provenance 模型的业务路径。

use crate::error::RsIotError;
use crate::model::store::{self, DeleteGuardOutcome};
use crate::model::types::DeviceModel;
use crate::model::validate;
use lux::EmbeddedClient;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// 同步域错误（REST 层按变体映射状态码与 `error.code`）。
#[derive(Debug)]
pub enum SyncError {
    /// 结构 / hash / model_id 校验失败（400 `validation_failed`）。
    Validation(String),
    /// 目标模型不存在（404 `not_found`）。
    NotFound(String),
    /// 同 model_id 已存在但 content_hash 不同（409 `immutability_violation`）。
    ImmutabilityViolation {
        /// 冲突的模型 id。
        model_id: String,
    },
    /// 同 model_id 已存在且为本地记录（409 `local_collision`，需先 adopt）。
    LocalCollision {
        /// 冲突的模型 id。
        model_id: String,
    },
    /// 平台托管记录只读（409 `platform_managed`）。
    PlatformManaged {
        /// 模型 id。
        model_id: String,
    },
    /// 非平台托管记录（409 `not_platform_managed`）。
    NotPlatformManaged {
        /// 模型 id。
        model_id: String,
    },
    /// 模型被设备引用，拒绝删除（409 `referenced`）。
    Referenced {
        /// 模型 id。
        model_id: String,
        /// 引用该模型的 devid 列表。
        devices: Vec<String>,
    },
    /// 替换模型后引用设备不再合法（409 `reference_conflict`）。
    ReferenceConflict {
        /// 模型 id。
        model_id: String,
        /// `(devid, 原因)` 列表。
        conflicts: Vec<(String, String)>,
    },
    /// 内部存储/序列化错误（500 `internal_error`）。
    Internal(RsIotError),
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(msg) => write!(f, "{msg}"),
            Self::NotFound(msg) => write!(f, "{msg}"),
            Self::ImmutabilityViolation { model_id } => {
                write!(
                    f,
                    "model {model_id} already exists with different content_hash"
                )
            }
            Self::LocalCollision { model_id } => {
                write!(
                    f,
                    "model {model_id} already exists as a local model; run sync/adopt first"
                )
            }
            Self::PlatformManaged { model_id } => {
                write!(f, "model {model_id} is platform-managed and read-only")
            }
            Self::NotPlatformManaged { model_id } => {
                write!(f, "model {model_id} is not platform-managed")
            }
            Self::Referenced { model_id, devices } => {
                write!(
                    f,
                    "model {model_id} is referenced by devices: {}",
                    devices.join(", ")
                )
            }
            Self::ReferenceConflict {
                model_id,
                conflicts,
            } => {
                write!(
                    f,
                    "model {model_id} conflicts with {} referencing device(s)",
                    conflicts.len()
                )
            }
            Self::Internal(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SyncError {}

impl From<RsIotError> for SyncError {
    fn from(e: RsIotError) -> Self {
        match e {
            RsIotError::Model(m) => Self::Validation(m.to_string()),
            other => Self::Internal(other),
        }
    }
}

/// `sync/apply` 成功结果（整批通过后无冲突）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApplyReport {
    /// 新写入的模型 id。
    pub applied: Vec<String>,
    /// 已存在且 content_hash 相同、幂等跳过的模型 id。
    pub skipped: Vec<String>,
}

/// 托管模型摘要（`sync/status`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ManagedModelStatus {
    /// 模型 id（`source_id@source_revision`）。
    pub model_id: String,
    /// 来源系统标识。
    pub source: String,
    /// 平台模型编码。
    pub source_id: String,
    /// 平台人类可读版本。
    pub source_version: String,
    /// 平台单调修订号。
    pub source_revision: u64,
    /// 消费投影标识。
    pub projection: String,
    /// 同步时刻（Unix 秒）。
    pub synced_at: i64,
    /// 平台编译模型规范化 JSON 的 sha256。
    pub content_hash: String,
    /// 平台档案页链接（可选）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
}

/// 规范化 JSON：对象键字典序、数组保持顺序、无多余空白（与平台一致）。
pub fn canonical_json(value: &Value) -> String {
    let mut output = String::new();
    write_canonical(value, &mut output);
    output
}

fn write_canonical(value: &Value, output: &mut String) {
    match value {
        Value::Null => output.push_str("null"),
        Value::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
        Value::Number(value) => output.push_str(&value.to_string()),
        Value::String(value) => {
            output.push_str(&serde_json::to_string(value).expect("string json"))
        }
        Value::Array(items) => {
            output.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                write_canonical(item, output);
            }
            output.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            output.push('{');
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                output.push_str(&serde_json::to_string(key).expect("key json"));
                output.push(':');
                write_canonical(&map[*key], output);
            }
            output.push('}');
        }
    }
}

/// 平台 `content_hash`：`sha256(canonical_json(model_json_without_provenance))`。
pub fn content_hash(value: &Value) -> String {
    let canonical = canonical_json(value);
    let digest = Sha256::digest(canonical.as_bytes());
    let mut output = String::with_capacity(7 + 64);
    output.push_str("sha256:");
    use std::fmt::Write as _;
    for byte in digest {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

/// 对原始模型 JSON（平台 wire，含 provenance）复核 `provenance.content_hash`。
///
/// 计算口径：删除顶层 `provenance` 键后 canonical_json + sha256。**不**先反序列化
/// 成 `DeviceModel` 再重算——那会补齐缺省字段，口径与平台不同。
pub fn verify_model_hash(model: &Value) -> Result<(), SyncError> {
    let object = model
        .as_object()
        .ok_or_else(|| SyncError::Validation("model must be a JSON object".into()))?;
    let model_id = object
        .get("model_id")
        .and_then(Value::as_str)
        .unwrap_or("<unknown>");
    let provenance = object
        .get("provenance")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            SyncError::Validation(format!(
                "model {model_id} is missing provenance (platform-managed models only)"
            ))
        })?;
    let declared = provenance
        .get("content_hash")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            SyncError::Validation(format!("model {model_id} provenance.content_hash missing"))
        })?;
    let mut without_provenance = object.clone();
    without_provenance.remove("provenance");
    let actual = content_hash(&Value::Object(without_provenance));
    if actual != declared {
        return Err(SyncError::Validation(format!(
            "model {model_id} content_hash mismatch: declared {declared}, computed {actual}"
        )));
    }
    Ok(())
}

/// 解析并校验单条平台模型（原始 JSON hash 复核 → 结构校验 → 必须带 provenance）。
fn parse_platform_model(value: &Value) -> Result<DeviceModel, SyncError> {
    verify_model_hash(value)?;
    let model: DeviceModel = serde_json::from_value(value.clone())
        .map_err(|e| SyncError::Validation(format!("invalid model JSON: {e}")))?;
    if model.provenance.is_none() {
        return Err(SyncError::Validation(format!(
            "model {} is missing provenance",
            model.model_id
        )));
    }
    validate::validate_model(&model).map_err(|e| SyncError::Validation(e.to_string()))?;
    Ok(model)
}

/// 幂等应用平台 bundle：先全量校验（任一冲突整批拒绝、不落盘），全部通过后
/// 批量写入并只刷新一次 effective 缓存。bundle 顶层 `projection`/`schema`/
/// `generated_at`/`attachments` 被忽略，只消费 `models[]`。
pub async fn apply_bundle(c: &EmbeddedClient, envelope: &Value) -> Result<ApplyReport, SyncError> {
    let models = envelope
        .get("models")
        .and_then(Value::as_array)
        .ok_or_else(|| SyncError::Validation("bundle must contain a models array".into()))?;
    let mut parsed = Vec::with_capacity(models.len());
    let mut seen = BTreeSet::new();
    for raw in models {
        let model = parse_platform_model(raw)?;
        if !seen.insert(model.model_id.clone()) {
            return Err(SyncError::Validation(format!(
                "duplicate model_id in bundle: {}",
                model.model_id
            )));
        }
        parsed.push(model);
    }

    let mut applied = Vec::new();
    let mut skipped = Vec::new();
    let mut to_write = Vec::new();
    let _guard = store::lock_registry_write().await;
    for model in parsed {
        match store::get_model(c, &model.model_id).await? {
            None => {
                applied.push(model.model_id.clone());
                to_write.push(model);
            }
            Some(existing) => {
                let Some(existing_provenance) = &existing.provenance else {
                    return Err(SyncError::LocalCollision {
                        model_id: model.model_id,
                    });
                };
                let incoming_hash = model
                    .provenance
                    .as_ref()
                    .expect("parse_platform_model 保证 provenance 存在")
                    .content_hash
                    .as_str();
                if existing_provenance.content_hash == incoming_hash {
                    skipped.push(model.model_id);
                } else {
                    return Err(SyncError::ImmutabilityViolation {
                        model_id: model.model_id,
                    });
                }
            }
        }
    }
    if !to_write.is_empty() {
        store::set_models_batch_unlocked(c, &to_write).await?;
    }
    Ok(ApplyReport { applied, skipped })
}

/// 替换式收编：仅针对已存在的本地记录，用平台模型替换并挂 provenance。
///
/// 替换前复核原始 JSON hash、校验结构、校验引用设备在新模型下仍合法
/// （params 齐套 / overrides ∈ tags）；任一失败不落盘。
pub async fn adopt(c: &EmbeddedClient, model_value: &Value) -> Result<DeviceModel, SyncError> {
    let model = parse_platform_model(model_value)?;
    let _guard = store::lock_registry_write().await;
    let existing = store::get_model(c, &model.model_id)
        .await?
        .ok_or_else(|| SyncError::NotFound(format!("model {} not found", model.model_id)))?;
    if existing.provenance.is_some() {
        return Err(SyncError::PlatformManaged {
            model_id: model.model_id,
        });
    }
    let refs = store::referencing_devices(c, &model.model_id).await?;
    let mut conflicts = Vec::new();
    for devid in &refs {
        if let Some(dev) = store::get_device(c, devid).await? {
            if let Err(e) = validate::validate_device_entry(&dev, &model) {
                conflicts.push((devid.clone(), e.to_string()));
            }
        }
    }
    if !conflicts.is_empty() {
        return Err(SyncError::ReferenceConflict {
            model_id: model.model_id,
            conflicts,
        });
    }
    store::set_model_unlocked(c, &model).await?;
    Ok(model)
}

/// 摘掉 provenance，保留 model_id 与内容，转为本地可编辑副本。
pub async fn detach(c: &EmbeddedClient, model_id: &str) -> Result<DeviceModel, SyncError> {
    let _guard = store::lock_registry_write().await;
    let mut model = store::get_model(c, model_id)
        .await?
        .ok_or_else(|| SyncError::NotFound(format!("model {model_id} not found")))?;
    if model.provenance.is_none() {
        return Err(SyncError::NotPlatformManaged {
            model_id: model_id.to_string(),
        });
    }
    model.provenance = None;
    store::set_model_unlocked(c, &model).await?;
    Ok(model)
}

/// 删除未被设备引用的平台托管版本（有引用 → 409 带引用列表）。
pub async fn retire(c: &EmbeddedClient, model_id: &str) -> Result<(), SyncError> {
    let _guard = store::lock_registry_write().await;
    let model = store::get_model(c, model_id)
        .await?
        .ok_or_else(|| SyncError::NotFound(format!("model {model_id} not found")))?;
    if model.provenance.is_none() {
        return Err(SyncError::NotPlatformManaged {
            model_id: model_id.to_string(),
        });
    }
    match store::delete_model_after_gate_unlocked(c, model_id).await? {
        None => Err(SyncError::NotFound(format!("model {model_id} not found"))),
        Some(DeleteGuardOutcome::Deleted) => Ok(()),
        Some(DeleteGuardOutcome::Referenced(devices)) => Err(SyncError::Referenced {
            model_id: model_id.to_string(),
            devices,
        }),
    }
}

/// 回读所有平台托管记录摘要（按 model_id 升序）。
pub async fn status(c: &EmbeddedClient) -> Result<Vec<ManagedModelStatus>, SyncError> {
    let models = store::list_models(c).await?;
    let mut items: Vec<ManagedModelStatus> = models
        .into_values()
        .filter_map(|model| {
            let p = model.provenance?;
            Some(ManagedModelStatus {
                model_id: model.model_id,
                source: p.source,
                source_id: p.source_id,
                source_version: p.source_version,
                source_revision: p.source_revision,
                projection: p.projection,
                synced_at: p.synced_at,
                content_hash: p.content_hash,
                source_url: p.source_url,
            })
        })
        .collect();
    items.sort_by(|a, b| a.model_id.cmp(&b.model_id));
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::types::{DeviceEntry, TagOverride, TagTemplate};
    use serde_json::json;

    /// 跨仓统一 fixture 的 content_hash（与平台 canonical_json 口径一致）。
    const FIXTURE_HASH: &str =
        "sha256:c6285e661f6c3bc23e34344ed5f9d98130a84f822b2e149ff29eefa3214fc7c6";

    async fn test_client(tag: &str) -> lux::EmbeddedClient {
        let cfg = crate::config::AppConfig {
            lux: crate::config::LuxConfig {
                port: 0,
                data_dir: std::env::temp_dir()
                    .join(format!("modelsync-{tag}-{}", std::process::id()))
                    .to_str()
                    .unwrap()
                    .to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let handle = lux::run_with_config(crate::db::build_lux_config(&cfg))
            .await
            .expect("lux");
        let client = handle.client();
        std::mem::forget(handle);
        client
    }

    /// 与平台 `compile_model_with_context` 输出一致的模型 JSON（不含 provenance）。
    fn fixture_model() -> Value {
        json!({
            "model_id": "acme-dtz341@3",
            "vendor": "ACME",
            "model_no": "DTZ341",
            "category": "meter",
            "params": ["base"],
            "tags": [{
                "name": "ua",
                "semantic": "meter.voltage_a",
                "data_type": "f32",
                "unit": "V",
                "rw": "r",
                "addr": "holding:{base}:f32",
                "props": {"history": true, "deadband": 0.5}
            }],
            "comm_profiles": []
        })
    }

    fn with_provenance(mut model: Value, hash: &str) -> Value {
        let model_id = model["model_id"].as_str().unwrap().to_string();
        let (source_id, revision) = model_id.rsplit_once('@').unwrap();
        let revision: u64 = revision.parse().unwrap();
        model["provenance"] = json!({
            "source": "platform",
            "source_id": source_id,
            "source_version": "1.4.0",
            "source_revision": revision,
            "projection": "rs-iot-edge@3",
            "synced_at": 1_734_835_200,
            "content_hash": hash
        });
        model
    }

    fn platform_model() -> Value {
        with_provenance(fixture_model(), FIXTURE_HASH)
    }

    fn local_model(model_id: &str) -> DeviceModel {
        DeviceModel {
            model_id: model_id.into(),
            vendor: Some("本地".into()),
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

    #[test]
    fn canonical_json_sorts_keys_and_preserves_arrays() {
        let value = json!({"b": 1, "a": [2, {"d": 4, "c": 3}]});
        assert_eq!(canonical_json(&value), r#"{"a":[2,{"c":3,"d":4}],"b":1}"#);
    }

    #[test]
    fn fixture_hash_matches_platform_contract() {
        assert_eq!(content_hash(&fixture_model()), FIXTURE_HASH);
        verify_model_hash(&platform_model()).expect("原始 JSON hash 复核通过");
    }

    #[test]
    fn verify_hash_detects_tampering_and_missing_provenance() {
        let mut tampered = platform_model();
        tampered["vendor"] = json!("EVIL");
        assert!(matches!(
            verify_model_hash(&tampered),
            Err(SyncError::Validation(_))
        ));
        let no_prov = fixture_model();
        assert!(matches!(
            verify_model_hash(&no_prov),
            Err(SyncError::Validation(_))
        ));
    }

    #[tokio::test]
    async fn apply_inserts_then_skips_idempotently() {
        let c = test_client("apply").await;
        let envelope = json!({"projection": "rs-iot-edge@3", "models": [platform_model()]});
        let report = apply_bundle(&c, &envelope).await.unwrap();
        assert_eq!(report.applied, vec!["acme-dtz341@3"]);
        assert!(report.skipped.is_empty());
        let stored = store::get_model(&c, "acme-dtz341@3")
            .await
            .unwrap()
            .expect("模型已写入");
        assert_eq!(stored.provenance.unwrap().content_hash, FIXTURE_HASH);
        assert_eq!(stored.tags[0].semantic.as_deref(), Some("meter.voltage_a"));

        let again = apply_bundle(&c, &envelope).await.unwrap();
        assert!(again.applied.is_empty());
        assert_eq!(again.skipped, vec!["acme-dtz341@3"]);
    }

    #[tokio::test]
    async fn apply_rejects_whole_batch_when_any_model_invalid() {
        let c = test_client("apply-batch").await;
        let mut bad = platform_model();
        bad["vendor"] = json!("TAMPERED");
        let envelope = json!({"models": [platform_model(), bad]});
        assert!(matches!(
            apply_bundle(&c, &envelope).await,
            Err(SyncError::Validation(_))
        ));
        assert!(
            store::get_model(&c, "acme-dtz341@3")
                .await
                .unwrap()
                .is_none(),
            "整批拒绝时不落盘"
        );
    }

    #[tokio::test]
    async fn apply_conflict_matrix() {
        let c = test_client("apply-conflict").await;
        // 本地记录冲突 → local_collision
        store::set_model(&c, &local_model("acme-dtz341@3"))
            .await
            .unwrap();
        let envelope = json!({"models": [platform_model()]});
        assert!(matches!(
            apply_bundle(&c, &envelope).await,
            Err(SyncError::LocalCollision { .. })
        ));
        // 托管记录同 id 不同 hash → immutability_violation
        let c2 = test_client("apply-immutable").await;
        apply_bundle(&c2, &envelope).await.unwrap();
        let mut other = fixture_model();
        other["vendor"] = json!("OTHER");
        let other_hash = content_hash(&other);
        let mut changed = with_provenance(other, &other_hash);
        changed["provenance"]["synced_at"] = json!(1_734_835_201);
        assert!(matches!(
            apply_bundle(&c2, &json!({"models": [changed]})).await,
            Err(SyncError::ImmutabilityViolation { .. })
        ));
    }

    #[tokio::test]
    async fn apply_rejects_model_id_mismatch_after_hash_pass() {
        let c = test_client("apply-id").await;
        let mut model = fixture_model();
        model["model_id"] = json!("acme-dtz341@9");
        let hash = content_hash(&model);
        let mut model = with_provenance(model, &hash);
        // provenance 的 source_id/revision 由 with_provenance 生成，与 model_id 一致；
        // 手工改成不一致以触发 validate_model。
        model["provenance"]["source_revision"] = json!(3);
        assert!(matches!(
            apply_bundle(&c, &json!({"models": [model]})).await,
            Err(SyncError::Validation(_))
        ));
        assert!(store::get_model(&c, "acme-dtz341@9")
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn adopt_replaces_local_then_apply_skips() {
        let c = test_client("adopt").await;
        store::set_model(&c, &local_model("acme-dtz341@3"))
            .await
            .unwrap();
        let adopted = adopt(&c, &platform_model()).await.unwrap();
        assert_eq!(adopted.model_id, "acme-dtz341@3");
        let stored = store::get_model(&c, "acme-dtz341@3")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            stored.vendor.as_deref(),
            Some("ACME"),
            "本地内容被平台模型替换"
        );
        assert_eq!(stored.provenance.unwrap().content_hash, FIXTURE_HASH);
        let report = apply_bundle(&c, &json!({"models": [platform_model()]}))
            .await
            .unwrap();
        assert!(report.applied.is_empty());
        assert_eq!(report.skipped, vec!["acme-dtz341@3"]);
    }

    #[tokio::test]
    async fn adopt_rejects_missing_or_already_managed() {
        let c = test_client("adopt-err").await;
        assert!(matches!(
            adopt(&c, &platform_model()).await,
            Err(SyncError::NotFound(_))
        ));
        store::set_model(&c, &local_model("acme-dtz341@3"))
            .await
            .unwrap();
        adopt(&c, &platform_model()).await.unwrap();
        assert!(matches!(
            adopt(&c, &platform_model()).await,
            Err(SyncError::PlatformManaged { .. })
        ));
    }

    #[tokio::test]
    async fn adopt_prechecks_referencing_devices() {
        let c = test_client("adopt-refs").await;
        let mut local = local_model("acme-dtz341@3");
        local.tags.push(TagTemplate {
            name: "ghost".into(),
            data_type: "f32".into(),
            ..Default::default()
        });
        store::set_model(&c, &local).await.unwrap();
        store::set_device(
            &c,
            &DeviceEntry {
                devid: "d1".into(),
                model: "acme-dtz341@3".into(),
                params: [("base".to_string(), "100".to_string())].into(),
                overrides: [("ghost".to_string(), TagOverride::default())].into(),
                desc: None,
            },
        )
        .await
        .unwrap();
        let err = adopt(&c, &platform_model()).await.unwrap_err();
        assert!(matches!(err, SyncError::ReferenceConflict { .. }));
        assert!(
            store::get_model(&c, "acme-dtz341@3")
                .await
                .unwrap()
                .unwrap()
                .provenance
                .is_none(),
            "预检失败不改写本地模型"
        );
    }

    #[tokio::test]
    async fn detach_clears_provenance_and_allows_update() {
        let c = test_client("detach").await;
        store::set_model(&c, &local_model("acme-dtz341@3"))
            .await
            .unwrap();
        adopt(&c, &platform_model()).await.unwrap();
        let detached = detach(&c, "acme-dtz341@3").await.unwrap();
        assert_eq!(detached.model_id, "acme-dtz341@3");
        assert!(detached.provenance.is_none());
        let stored = store::get_model(&c, "acme-dtz341@3")
            .await
            .unwrap()
            .unwrap();
        assert!(stored.provenance.is_none());
        assert_eq!(stored.tags.len(), 1, "内容保留");
        // 转本地后可编辑
        let mut edited = stored;
        edited.desc = Some("本地修改".into());
        assert_eq!(
            store::update_model(&c, &edited).await.unwrap(),
            store::UpdateOutcome::Updated
        );
        assert!(matches!(
            detach(&c, "acme-dtz341@3").await,
            Err(SyncError::NotPlatformManaged { .. })
        ));
    }

    #[tokio::test]
    async fn retire_rejects_referenced_then_deletes() {
        let c = test_client("retire").await;
        store::set_model(&c, &local_model("acme-dtz341@3"))
            .await
            .unwrap();
        adopt(&c, &platform_model()).await.unwrap();
        store::set_device(
            &c,
            &DeviceEntry {
                devid: "d1".into(),
                model: "acme-dtz341@3".into(),
                params: [("base".to_string(), "100".to_string())].into(),
                overrides: Default::default(),
                desc: None,
            },
        )
        .await
        .unwrap();
        let err = retire(&c, "acme-dtz341@3").await.unwrap_err();
        assert!(matches!(err, SyncError::Referenced { devices, .. } if devices == vec!["d1"]));
        assert!(store::get_model(&c, "acme-dtz341@3")
            .await
            .unwrap()
            .is_some());

        store::delete_device(&c, &c, "d1").await.unwrap();
        retire(&c, "acme-dtz341@3").await.unwrap();
        assert!(store::get_model(&c, "acme-dtz341@3")
            .await
            .unwrap()
            .is_none());
        assert!(matches!(
            retire(&c, "acme-dtz341@3").await,
            Err(SyncError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn status_lists_managed_models_only() {
        let c = test_client("status").await;
        store::set_model(&c, &local_model("local_m")).await.unwrap();
        store::set_model(&c, &local_model("acme-dtz341@3"))
            .await
            .unwrap();
        adopt(&c, &platform_model()).await.unwrap();
        let items = status(&c).await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].model_id, "acme-dtz341@3");
        assert_eq!(items[0].source_id, "acme-dtz341");
        assert_eq!(items[0].source_revision, 3);
        assert_eq!(items[0].content_hash, FIXTURE_HASH);
    }

    #[tokio::test]
    async fn concurrent_apply_same_id_has_single_winner() {
        let c = test_client("apply-race").await;
        let mut other = fixture_model();
        other["vendor"] = json!("OTHER");
        let other_hash = content_hash(&other);
        let other_model = with_provenance(other, &other_hash);
        let envelope_a = json!({"models": [platform_model()]});
        let envelope_b = json!({"models": [other_model]});
        let (first, second) =
            tokio::join!(apply_bundle(&c, &envelope_a), apply_bundle(&c, &envelope_b),);
        assert_eq!(
            usize::from(first.is_ok()) + usize::from(second.is_ok()),
            1,
            "exactly one apply wins: {first:?} / {second:?}"
        );
        let loser = if first.is_err() {
            first.unwrap_err()
        } else {
            second.unwrap_err()
        };
        assert!(
            matches!(loser, SyncError::ImmutabilityViolation { .. }),
            "loser must see immutability violation: {loser:?}"
        );
    }

    #[tokio::test]
    async fn concurrent_create_and_apply_has_single_winner() {
        let c = test_client("create-apply-race").await;
        let local = local_model("acme-dtz341@3");
        let envelope = json!({"models": [platform_model()]});
        let (created, applied) =
            tokio::join!(store::create_model(&c, &local), apply_bundle(&c, &envelope),);
        match (created.unwrap(), applied) {
            (store::CreateOutcome::Created, Err(SyncError::LocalCollision { .. })) => {
                assert!(
                    store::get_model(&c, "acme-dtz341@3")
                        .await
                        .unwrap()
                        .unwrap()
                        .provenance
                        .is_none(),
                    "local create wins: model stays local"
                );
            }
            (store::CreateOutcome::AlreadyExists, Ok(report)) => {
                assert_eq!(report.applied, vec!["acme-dtz341@3"]);
                assert!(
                    store::get_model(&c, "acme-dtz341@3")
                        .await
                        .unwrap()
                        .unwrap()
                        .provenance
                        .is_some(),
                    "apply wins: model is platform-managed"
                );
            }
            other => panic!("unexpected create/apply outcome: {other:?}"),
        }
    }

    #[tokio::test]
    async fn concurrent_adopt_and_device_create_preserves_validity() {
        let c = test_client("adopt-device-race").await;
        let mut local = local_model("acme-dtz341@3");
        local.tags.push(TagTemplate {
            name: "ghost".into(),
            data_type: "f32".into(),
            ..Default::default()
        });
        store::set_model(&c, &local).await.unwrap();
        let dev = DeviceEntry {
            devid: "d1".into(),
            model: "acme-dtz341@3".into(),
            params: [("base".to_string(), "100".to_string())].into(),
            overrides: [("ghost".to_string(), TagOverride::default())].into(),
            desc: None,
        };
        let incoming = platform_model();
        let (adopted, dev_created) =
            tokio::join!(adopt(&c, &incoming), store::set_device(&c, &dev),);
        match (adopted, dev_created) {
            (Ok(_), Err(_)) => {
                assert!(
                    store::get_device(&c, "d1").await.unwrap().is_none(),
                    "adopt wins: incompatible device must not exist"
                );
            }
            (Err(SyncError::ReferenceConflict { .. }), Ok(())) => {
                let model = store::get_model(&c, "acme-dtz341@3")
                    .await
                    .unwrap()
                    .unwrap();
                assert!(
                    model.provenance.is_none(),
                    "device create wins: model stays local"
                );
                assert!(store::get_device(&c, "d1").await.unwrap().is_some());
            }
            other => panic!("unexpected adopt/device outcome: {other:?}"),
        }
    }

    #[tokio::test]
    async fn concurrent_retire_and_detach_preserves_invariant() {
        let c = test_client("retire-detach-race").await;
        store::set_model(&c, &local_model("acme-dtz341@3"))
            .await
            .unwrap();
        adopt(&c, &platform_model()).await.unwrap();
        let (retired, detached) =
            tokio::join!(retire(&c, "acme-dtz341@3"), detach(&c, "acme-dtz341@3"),);
        let final_model = store::get_model(&c, "acme-dtz341@3").await.unwrap();
        match (retired, detached) {
            (Ok(()), Err(SyncError::NotFound(_))) => {
                assert!(final_model.is_none(), "retire wins: model deleted");
            }
            (Err(SyncError::NotPlatformManaged { .. }), Ok(_)) => {
                let model = final_model.expect("detach wins: local model remains");
                assert!(model.provenance.is_none(), "detached model stays local");
            }
            other => panic!("unexpected retire/detach outcome: {other:?}"),
        }
    }
}

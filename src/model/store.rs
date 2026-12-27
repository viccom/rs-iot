//! 模型/设备注册表 lux 存储（Hash `devmodels` field=model_id / `devreg`
//! field=devid；口径同 `db/dev_registry.rs`：EmbeddedClient 直连；进程内写路径
//! 由 `lock_registry_write` 串行化「读-判-写」，跨进程仍由 lux 最终一致）。
//!
//! T4：devmodels CRUD + 删除引用校验；T5：devreg CRUD。

use crate::db::embedded_to_string_allow_empty;
use crate::error::RsIotError;
use crate::model::types::{DeviceEntry, DeviceModel};
use crate::model::validate;
use lux::EmbeddedClient;
use std::collections::HashMap;
use std::sync::OnceLock;
use tokio::sync::Mutex;

/// 模型表名。
const MODELS: &str = "devmodels";
/// 设备注册表名（T4 只读引用统计；T5 补 CRUD）。
const DEVICES: &str = "devreg";

static REGISTRY_WRITE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// 进程内串行化模型/设备注册表写路径。
///
/// lux 单条命令原子但「读-判-写」跨多条命令非事务；同步只增不改、本地记录
/// 不被覆盖、retire 仅删托管等不变量依赖检查与写入之间不被并发写打断。
/// 跨进程仍由 lux 最终一致（当前单进程部署）。
pub(crate) async fn lock_registry_write() -> tokio::sync::MutexGuard<'static, ()> {
    REGISTRY_WRITE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .await
}

/// create-only 写入结果（[`create_model`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateOutcome {
    /// 已创建。
    Created,
    /// 同 id 模型已存在（REST 映射 409）。
    AlreadyExists,
}

/// 模型复刻结果（V2B-2；[`clone_model`]）。
#[derive(Debug, Clone, PartialEq)]
pub enum CloneOutcome {
    /// 已生成去 provenance 的本地副本。
    Cloned(Box<DeviceModel>),
    /// 源模型不存在（REST 404 `not_found`）。
    SourceNotFound,
    /// 目标 model_id 已被占用（REST 409 `local_collision`）。
    TargetExists,
}

/// 模型删除结果：被 devreg 引用时拒绝（REST 409 载荷为引用方 devid 列表）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteOutcome {
    /// 已删除。
    Deleted,
    /// 被 devreg 设备引用，拒绝删除。
    Referenced(Vec<String>),
    /// 平台托管模型只读（REST 映射 409 `platform_managed`）。
    PlatformManaged,
}

/// 删除守卫结果（不含平台只读闸——由调用方决定是否允许删除）。
pub(crate) enum DeleteGuardOutcome {
    /// 已删除。
    Deleted,
    /// 被 devreg 设备引用，拒绝删除。
    Referenced(Vec<String>),
}

/// 模型更新结果（[`update_model`]）：引用完整性预检不通过时拒绝落盘。
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateOutcome {
    /// 已更新（同型号设备 effective 随模板生效）。
    Updated,
    /// 模型不存在（REST 映射 404）。
    NotFound,
    /// 平台托管模型只读（REST 映射 409 `platform_managed`）。
    PlatformManaged,
    /// 请求体携带 provenance（只能经 `sync/apply|adopt` 写入；REST 映射 400）。
    ProvenanceNotAllowed,
    /// 新模板与既有引用设备冲突（REST 409 载荷）；`(devid, 原因)` 列表。
    Conflict(Vec<(String, validate::ModelError)>),
}

/// 更新模型：结构校验 + **引用设备预检**（每台引用设备在新模板下重验
/// params 齐套/覆盖 tag ∈ tags），全部通过才落盘——预检先行则无需回滚。
pub async fn update_model(
    c: &EmbeddedClient,
    m: &DeviceModel,
) -> Result<UpdateOutcome, RsIotError> {
    let _guard = lock_registry_write().await;
    update_model_unlocked(c, m).await
}

/// 更新模型（调用方须已持有 [`lock_registry_write`]）。
pub(crate) async fn update_model_unlocked(
    c: &EmbeddedClient,
    m: &DeviceModel,
) -> Result<UpdateOutcome, RsIotError> {
    let Some(existing) = get_model(c, &m.model_id).await? else {
        return Ok(UpdateOutcome::NotFound);
    };
    if existing.provenance.is_some() {
        return Ok(UpdateOutcome::PlatformManaged);
    }
    if m.provenance.is_some() {
        return Ok(UpdateOutcome::ProvenanceNotAllowed);
    }
    validate::validate_model(m)?;
    let refs = referencing_devices(c, &m.model_id).await?;
    let mut conflicts = Vec::new();
    for devid in &refs {
        if let Some(dev) = get_device(c, devid).await? {
            if let Err(e) = validate::validate_device_entry(&dev, m) {
                conflicts.push((devid.clone(), e));
            }
        }
    }
    if !conflicts.is_empty() {
        return Ok(UpdateOutcome::Conflict(conflicts));
    }
    set_model_unlocked(c, m).await?;
    Ok(UpdateOutcome::Updated)
}

/// 写入模型：先 [`validate::validate_model`] 结构校验，再 HSET JSON。
///
/// upsert 语义（同 id 整体替换）——本地模型路径；平台托管模型只能经
/// `model::sync` 持写锁调用 [`set_model_unlocked`] 写入。
pub async fn set_model(c: &EmbeddedClient, m: &DeviceModel) -> Result<(), RsIotError> {
    if m.provenance.is_some() {
        return Err(RsIotError::Model(validate::ModelError::InvalidProvenance {
            model: m.model_id.clone(),
            reason: "平台托管模型只能经 sync 路径写入".into(),
        }));
    }
    let _guard = lock_registry_write().await;
    set_model_unlocked(c, m).await
}

/// 写模型（调用方须已持有 [`lock_registry_write`]）。
pub(crate) async fn set_model_unlocked(
    c: &EmbeddedClient,
    m: &DeviceModel,
) -> Result<(), RsIotError> {
    validate::validate_model(m)?;
    let raw = serde_json::to_string(m)?;
    crate::db::execute_write(c, "HSET", &[MODELS, &m.model_id, &raw]).await?;
    crate::model::cache::refresh_after_write(c).await;
    Ok(())
}

/// 建模型（create-only 原子版）：写锁内检查不存在再写入。
pub async fn create_model(
    c: &EmbeddedClient,
    m: &DeviceModel,
) -> Result<CreateOutcome, RsIotError> {
    if m.provenance.is_some() {
        return Err(RsIotError::Model(validate::ModelError::InvalidProvenance {
            model: m.model_id.clone(),
            reason: "平台托管模型只能经 sync 路径写入".into(),
        }));
    }
    let _guard = lock_registry_write().await;
    if get_model(c, &m.model_id).await?.is_some() {
        return Ok(CreateOutcome::AlreadyExists);
    }
    set_model_unlocked(c, m).await?;
    Ok(CreateOutcome::Created)
}

/// 复刻模型为本地副本：复制全部内容（含 tags/params/元数据/通讯档案），
/// 改 `model_id` 并去掉 `provenance`；源记录原样保留。
///
/// 写锁内完成「源存在 → 目标不存在 → 校验 → 落盘」，目标冲突返回
/// [`CloneOutcome::TargetExists`]；新 id 非法返回 `InvalidId`。
pub async fn clone_model(
    c: &EmbeddedClient,
    source_model_id: &str,
    new_model_id: &str,
) -> Result<CloneOutcome, RsIotError> {
    if !validate::valid_id(new_model_id) {
        return Err(RsIotError::Model(validate::ModelError::InvalidId {
            what: "model_id",
            value: new_model_id.to_string(),
        }));
    }
    let _guard = lock_registry_write().await;
    let Some(source) = get_model(c, source_model_id).await? else {
        return Ok(CloneOutcome::SourceNotFound);
    };
    if get_model(c, new_model_id).await?.is_some() {
        return Ok(CloneOutcome::TargetExists);
    }
    let mut cloned = source;
    cloned.model_id = new_model_id.to_string();
    cloned.provenance = None;
    set_model_unlocked(c, &cloned).await?;
    Ok(CloneOutcome::Cloned(Box::new(cloned)))
}

/// 批量写入模型：先全部校验，再逐条 HSET，末尾只刷新一次 effective 缓存。
///
/// 语义与逐条 [`set_model`] 一致（同 id 后者覆盖前者），但同步器一次 apply
/// 可能写入多条模型——逐条刷新是 O(n²) 全表重建（同 `set_devices` P2-1 教训）。
/// 任一条校验失败则整批不写（调用方拿到 Err 时 lux 与缓存都是旧态）。
pub async fn set_models_batch(
    c: &EmbeddedClient,
    models: &[DeviceModel],
) -> Result<(), RsIotError> {
    if let Some(m) = models.iter().find(|m| m.provenance.is_some()) {
        return Err(RsIotError::Model(validate::ModelError::InvalidProvenance {
            model: m.model_id.clone(),
            reason: "平台托管模型只能经 sync 路径写入".into(),
        }));
    }
    let _guard = lock_registry_write().await;
    set_models_batch_unlocked(c, models).await
}

/// 批量写模型（调用方须已持有 [`lock_registry_write`]）。
pub(crate) async fn set_models_batch_unlocked(
    c: &EmbeddedClient,
    models: &[DeviceModel],
) -> Result<(), RsIotError> {
    if models.is_empty() {
        return Ok(());
    }
    for m in models {
        validate::validate_model(m)?;
    }
    for m in models {
        let raw = serde_json::to_string(m)?;
        crate::db::execute_write(c, "HSET", &[MODELS, &m.model_id, &raw]).await?;
    }
    crate::model::cache::refresh_after_write(c).await;
    Ok(())
}

/// 读单模型（缺 → None）。
pub async fn get_model(
    c: &EmbeddedClient,
    model_id: &str,
) -> Result<Option<DeviceModel>, RsIotError> {
    let v = c.execute_value("HGET", &[MODELS, model_id]).await?;
    match embedded_to_string_allow_empty(v) {
        Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
        None => Ok(None),
    }
}

/// 全模型表（HGETALL 扁平序列解析；坏值条目跳过）。
pub async fn list_models(c: &EmbeddedClient) -> Result<HashMap<String, DeviceModel>, RsIotError> {
    let v = c.execute_value("HGETALL", &[MODELS]).await?;
    let mut out = HashMap::new();
    if let lux::EmbeddedValue::Array(arr) = v {
        let mut i = 0;
        while i + 1 < arr.len() {
            let id = embedded_to_string_allow_empty(arr[i].clone()).unwrap_or_default();
            let raw = embedded_to_string_allow_empty(arr[i + 1].clone()).unwrap_or_default();
            if !id.is_empty() {
                if let Ok(m) = serde_json::from_str::<DeviceModel>(&raw) {
                    out.insert(id, m);
                }
            }
            i += 2;
        }
    }
    Ok(out)
}

/// 引用某模型的设备 devid 列表（删除守卫；devreg 只读，T5 补写侧）。
pub async fn referencing_devices(
    c: &EmbeddedClient,
    model_id: &str,
) -> Result<Vec<String>, RsIotError> {
    let v = c.execute_value("HGETALL", &[DEVICES]).await?;
    let mut out = Vec::new();
    if let lux::EmbeddedValue::Array(arr) = v {
        let mut i = 0;
        while i + 1 < arr.len() {
            let devid = embedded_to_string_allow_empty(arr[i].clone()).unwrap_or_default();
            let raw = embedded_to_string_allow_empty(arr[i + 1].clone()).unwrap_or_default();
            if !devid.is_empty() {
                if let Ok(dev) = serde_json::from_str::<crate::model::types::DeviceEntry>(&raw) {
                    if dev.model == model_id {
                        out.push(devid);
                    }
                }
            }
            i += 2;
        }
    }
    Ok(out)
}

/// 删除模型：被 devreg 引用 → [`DeleteOutcome::Referenced`]（不删）；
/// 无引用 → HDEL。模型不存在 → `None`（REST 映射 404）。
pub async fn delete_model(
    c: &EmbeddedClient,
    model_id: &str,
) -> Result<Option<DeleteOutcome>, RsIotError> {
    let _guard = lock_registry_write().await;
    let Some(existing) = get_model(c, model_id).await? else {
        return Ok(None);
    };
    if existing.provenance.is_some() {
        return Ok(Some(DeleteOutcome::PlatformManaged));
    }
    let outcome = delete_model_after_gate_unlocked(c, model_id)
        .await?
        .map(|o| match o {
            DeleteGuardOutcome::Deleted => DeleteOutcome::Deleted,
            DeleteGuardOutcome::Referenced(refs) => DeleteOutcome::Referenced(refs),
        });
    Ok(outcome)
}

/// 删除模型（跳过平台只读闸；调用方须已持有 [`lock_registry_write`]）。
pub(crate) async fn delete_model_after_gate_unlocked(
    c: &EmbeddedClient,
    model_id: &str,
) -> Result<Option<DeleteGuardOutcome>, RsIotError> {
    if get_model(c, model_id).await?.is_none() {
        return Ok(None);
    }
    let refs = referencing_devices(c, model_id).await?;
    if !refs.is_empty() {
        return Ok(Some(DeleteGuardOutcome::Referenced(refs)));
    }
    crate::db::execute_write(c, "HDEL", &[MODELS, model_id]).await?;
    crate::model::cache::refresh_after_write(c).await;
    Ok(Some(DeleteGuardOutcome::Deleted))
}

// ---------- devreg（T5） ----------

/// 写入设备条目：结构校验 + 模型存在（→ `ModelNotFound`）+ 引用完整性后 HSET。
///
/// upsert 语义（同 devid 整体替换）——设备覆盖编辑（三态 overrides）是常规
/// 工作流，与模型的 create-only（REST 重名 409）不同。
pub async fn set_device(c: &EmbeddedClient, dev: &DeviceEntry) -> Result<(), RsIotError> {
    let _guard = lock_registry_write().await;
    set_device_unlocked(c, dev).await
}

async fn set_device_unlocked(c: &EmbeddedClient, dev: &DeviceEntry) -> Result<(), RsIotError> {
    validate::validate_device_id(dev)?;
    let model = get_model(c, &dev.model).await?.ok_or_else(|| {
        RsIotError::Model(validate::ModelError::ModelNotFound {
            devid: dev.devid.clone(),
            model: dev.model.clone(),
        })
    })?;
    validate::validate_device_entry(dev, &model)?;
    let raw = serde_json::to_string(dev)?;
    crate::db::execute_write(c, "HSET", &[DEVICES, &dev.devid, &raw]).await?;
    crate::model::cache::refresh_after_write(c).await;
    Ok(())
}

/// 批量写入设备条目：逐条校验语义与 [`set_device`] 完全一致，但**整批只刷新
/// 一次 effective 缓存**（P2-1，2026-12-19）。
///
/// `set_device` 每写一条就 `cache::reload` 全表重建（HGETALL devmodels +
/// devreg → 重算全部 tag），万点级夹具/迁移逐条调用是 O(n²)——实测 10 万点
/// 逐条注册 >10 分钟。本函数先读一次模型表，在内存中做全部校验，全部通过
/// 后再逐条 HSET，最后统一 `reload` 一次；任一条校验失败则**整批不写**
/// （比逐条写一半再失败更好推理——调用方拿到 Err 时 lux 与缓存都是旧态）。
///
/// 写路径持有注册表写锁（与模型写/删除/同步串行）；跨进程仍由 lux 最终一致。
pub async fn set_devices(c: &EmbeddedClient, devs: &[DeviceEntry]) -> Result<(), RsIotError> {
    let _guard = lock_registry_write().await;
    set_devices_unlocked(c, devs).await
}

/// 批量写设备（调用方须已持有 [`lock_registry_write`]）。
///
/// 语义：先全部校验（失败即未写）→ 快照旧值 → 逐条写；任一条写失败则回滚
/// 已写入条目（best-effort），使「整批原子」在 lux 写错误时也成立。
pub(crate) async fn set_devices_unlocked(
    c: &EmbeddedClient,
    devs: &[DeviceEntry],
) -> Result<(), RsIotError> {
    if devs.is_empty() {
        return Ok(());
    }
    let models = list_models(c).await?;
    // 先全部校验，再写：保证「失败即未写」。
    for dev in devs {
        validate::validate_device_id(dev)?;
        let model = models.get(&dev.model).ok_or_else(|| {
            RsIotError::Model(validate::ModelError::ModelNotFound {
                devid: dev.devid.clone(),
                model: dev.model.clone(),
            })
        })?;
        validate::validate_device_entry(dev, model)?;
    }
    // 快照旧值，供写失败回滚（同 devid 重复出现时按出现顺序恢复到最后一次旧值）。
    let mut previous = Vec::with_capacity(devs.len());
    for dev in devs {
        let old = crate::db::embedded_to_string_allow_empty(
            c.execute_value("HGET", &[DEVICES, &dev.devid]).await?,
        );
        previous.push(old);
    }
    for (written, dev) in devs.iter().enumerate() {
        let raw = serde_json::to_string(dev)?;
        if let Err(error) = crate::db::execute_write(c, "HSET", &[DEVICES, &dev.devid, &raw]).await
        {
            for (index, done) in devs[..written].iter().enumerate() {
                let rollback = match &previous[index] {
                    Some(old) => {
                        crate::db::execute_write(c, "HSET", &[DEVICES, &done.devid, old]).await
                    }
                    None => crate::db::execute_write(c, "HDEL", &[DEVICES, &done.devid]).await,
                };
                if let Err(rollback_error) = rollback {
                    tracing::warn!(
                        "[model] devreg 批量写失败回滚 {} 失败: {rollback_error}",
                        done.devid
                    );
                }
            }
            return Err(error);
        }
    }
    crate::model::cache::refresh_after_write(c).await;
    Ok(())
}

/// 读单设备（缺 → None）。
pub async fn get_device(
    c: &EmbeddedClient,
    devid: &str,
) -> Result<Option<DeviceEntry>, RsIotError> {
    let v = c.execute_value("HGET", &[DEVICES, devid]).await?;
    match embedded_to_string_allow_empty(v) {
        Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
        None => Ok(None),
    }
}

/// 全设备表（HGETALL；坏值条目跳过）。
pub async fn list_devices(c: &EmbeddedClient) -> Result<Vec<DeviceEntry>, RsIotError> {
    let v = c.execute_value("HGETALL", &[DEVICES]).await?;
    let mut out = Vec::new();
    if let lux::EmbeddedValue::Array(arr) = v {
        let mut i = 0;
        while i + 1 < arr.len() {
            let raw = embedded_to_string_allow_empty(arr[i + 1].clone()).unwrap_or_default();
            if let Ok(dev) = serde_json::from_str::<DeviceEntry>(&raw) {
                out.push(dev);
            }
            i += 2;
        }
    }
    Ok(out)
}

/// 删除设备 + 级联（计划 §四完整语义）：**解绑实例引用**（instances JSON 的
/// devices 数组移除该 devid 条目，其余字段原样——同 migrate 改写口径）+ HDEL
/// devreg + 清 dev2inst 归属 + 删 `rtdata:<devid>`（best-effort，对齐
/// routes_device 删除口径；历史不级联——master plan D9）。返回解绑实例数；
/// 不存在 → `None`。
pub async fn delete_device(
    c: &EmbeddedClient,
    rtdata: &EmbeddedClient,
    devid: &str,
) -> Result<Option<usize>, RsIotError> {
    let _guard = lock_registry_write().await;
    if get_device(c, devid).await?.is_none() {
        return Ok(None);
    }
    // 级联解绑走 db::instances（P2-2：`instances` 表访问收拢到 db 层）。
    let unbound = crate::db::instances::unbind_device(c, devid).await?;
    crate::db::execute_write(c, "HDEL", &[DEVICES, devid]).await?;
    crate::db::execute_write(c, "HDEL", &["dev2inst", devid]).await?;
    if let Err(e) = crate::db::rtdata::delete_device(rtdata, devid).await {
        tracing::warn!("[model] delete rtdata:{devid} failed: {e}");
    }
    crate::model::cache::refresh_after_write(c).await;
    Ok(Some(unbound))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::types::{TagOverride, TagTemplate};
    use crate::model::validate::ModelError;
    use crate::types::TagProps;

    /// 唯一临时 data_dir（tag 区分用例防并行互扰；dev_registry::tests 模式）。
    async fn test_client(tag: &str) -> lux::EmbeddedClient {
        let cfg = crate::config::AppConfig {
            lux: crate::config::LuxConfig {
                port: 0,
                data_dir: std::env::temp_dir()
                    .join(format!("devmodels-{tag}-{}", std::process::id()))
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
        // lux ≥0.37.1：ServerHandle drop 即发起优雅停机——测试 helper 只回
        // client，绑定保活至函数尾（进程退出统一回收）。
        let client = handle.client();
        std::mem::forget(handle); // lux ≥0.37.1：drop=停机——async helper 栈帧随 future 完成销毁，绑定保活无效，须 forget
        client
    }

    fn sample_model() -> DeviceModel {
        DeviceModel {
            model_id: "vx_dtz341".into(),
            vendor: Some("威胜".into()),
            params: vec!["base".into()],
            tags: vec![TagTemplate {
                name: "ua".into(),
                data_type: "f32".into(),
                addr: Some("holding:{base}:f32".into()),
                props: TagProps {
                    history: true,
                    ..Default::default()
                },
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn set_get_roundtrip() {
        let c = test_client("roundtrip").await;
        set_model(&c, &sample_model()).await.unwrap();
        let got = get_model(&c, "vx_dtz341").await.unwrap().expect("存在");
        assert_eq!(got, sample_model());
    }

    #[tokio::test]
    async fn get_missing_returns_none() {
        let c = test_client("missing").await;
        assert!(get_model(&c, "nope").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn set_rejects_invalid_model() {
        // 结构校验在写入前：重复 tag 名拒于门外。
        let c = test_client("invalid").await;
        let mut m = sample_model();
        m.tags.push(TagTemplate {
            name: "ua".into(),
            data_type: "f64".into(),
            ..Default::default()
        });
        let err = set_model(&c, &m).await.unwrap_err();
        assert!(
            matches!(&err, RsIotError::Model(ModelError::DuplicateTag { .. })),
            "应为 Model 校验错误，实际 {err:?}"
        );
        assert!(
            get_model(&c, "vx_dtz341").await.unwrap().is_none(),
            "非法模型不入表"
        );
    }

    #[tokio::test]
    async fn list_maps_all_and_skips_bad_entries() {
        let c = test_client("list").await;
        let mut m2 = sample_model();
        m2.model_id = "m2".into();
        set_model(&c, &sample_model()).await.unwrap();
        set_model(&c, &m2).await.unwrap();
        // 坏值条目：跳过不炸（HGETALL 解析容错，同 tag_registry 口径）。
        c.execute("HSET", &[MODELS, "broken", "{not json"])
            .await
            .unwrap();
        let all = list_models(&c).await.unwrap();
        assert_eq!(all.len(), 2, "坏值跳过：{all:?}");
        assert!(all.contains_key("vx_dtz341") && all.contains_key("m2"));
    }

    /// 手工种一条 devreg 引用（T5 前的测试脚手架）。
    async fn seed_device_ref(c: &EmbeddedClient, devid: &str, model_id: &str) {
        let raw = format!(r#"{{"devid":"{devid}","model":"{model_id}"}}"#);
        c.execute("HSET", &["devreg", devid, &raw]).await.unwrap();
    }

    #[tokio::test]
    async fn referencing_devices_finds_refs() {
        let c = test_client("refs").await;
        set_model(&c, &sample_model()).await.unwrap();
        seed_device_ref(&c, "d1", "vx_dtz341").await;
        seed_device_ref(&c, "d2", "vx_dtz341").await;
        seed_device_ref(&c, "d3", "other_model").await;
        let mut refs = referencing_devices(&c, "vx_dtz341").await.unwrap();
        refs.sort();
        assert_eq!(refs, vec!["d1", "d2"]);
    }

    #[tokio::test]
    async fn delete_blocked_by_reference() {
        let c = test_client("del-ref").await;
        set_model(&c, &sample_model()).await.unwrap();
        seed_device_ref(&c, "d1", "vx_dtz341").await;
        assert_eq!(
            delete_model(&c, "vx_dtz341").await.unwrap(),
            Some(DeleteOutcome::Referenced(vec!["d1".into()])),
            "被引用拒绝删除"
        );
        assert!(
            get_model(&c, "vx_dtz341").await.unwrap().is_some(),
            "模型保留"
        );
        // 解除引用后可删。
        c.execute("HDEL", &["devreg", "d1"]).await.unwrap();
        assert_eq!(
            delete_model(&c, "vx_dtz341").await.unwrap(),
            Some(DeleteOutcome::Deleted)
        );
        assert!(get_model(&c, "vx_dtz341").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn delete_missing_returns_none() {
        let c = test_client("del-miss").await;
        assert!(delete_model(&c, "nope").await.unwrap().is_none());
    }

    /// T5 前瞻锁定：坏 JSON 的 devreg 条目不参与引用统计（解析容错）。
    #[tokio::test]
    async fn referencing_devices_tolerates_bad_entries() {
        let c = test_client("refs-bad").await;
        c.execute("HSET", &["devreg", "bad", "{not json"])
            .await
            .unwrap();
        assert!(referencing_devices(&c, "m").await.unwrap().is_empty());
        let _ = TagOverride::default();
    }

    // ===== T5 devreg CRUD =====

    fn device_entry(devid: &str) -> crate::model::types::DeviceEntry {
        crate::model::types::DeviceEntry {
            devid: devid.into(),
            model: "vx_dtz341".into(),
            params: [("base".to_string(), "100".to_string())].into(),
            overrides: [(
                "ua".to_string(),
                TagOverride {
                    deadband: Some(Some(0.5)),
                    ..Default::default()
                },
            )]
            .into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn set_get_device_roundtrip() {
        let c = test_client("dev-rt").await;
        set_model(&c, &sample_model()).await.unwrap();
        set_device(&c, &device_entry("d1")).await.unwrap();
        let got = get_device(&c, "d1").await.unwrap().expect("存在");
        assert_eq!(got, device_entry("d1"));
    }

    /// P2-1：批量写与逐条写语义一致（持久化结果 + effective 缓存）。
    #[tokio::test]
    async fn set_devices_matches_set_device_semantics() {
        let c = test_client("dev-bulk").await;
        set_model(&c, &sample_model()).await.unwrap();
        let devs: Vec<DeviceEntry> = (0..5).map(|i| device_entry(&format!("b{i}"))).collect();
        set_devices(&c, &devs).await.unwrap();
        for d in &devs {
            assert_eq!(get_device(&c, &d.devid).await.unwrap().expect("存在"), *d);
        }
        // effective 缓存包含全部 5 个设备的 tag（整批只 reload 一次）
        let eff = crate::model::cache::effective();
        for d in &devs {
            assert!(
                eff.contains_key(&crate::types::tag_key(&d.devid, "ua")),
                "缓存应含 {}.ua",
                d.devid
            );
        }
    }

    /// P2-1：任一条校验失败 → 整批不写（含合法条目），缓存与 lux 保持旧态。
    #[tokio::test]
    async fn set_devices_rejects_whole_batch_on_any_invalid_entry() {
        let c = test_client("dev-bulk-fail").await;
        set_model(&c, &sample_model()).await.unwrap();
        let mut bad = device_entry("bad");
        bad.model = "no-such-model".into();
        let devs = vec![device_entry("ok2"), bad];
        assert!(set_devices(&c, &devs).await.is_err());
        assert!(
            get_device(&c, "ok2").await.unwrap().is_none(),
            "批量失败时合法条目也不得落库"
        );
        assert!(
            !crate::model::cache::effective().contains_key(&crate::types::tag_key("ok2", "ua")),
            "批量失败时缓存不得出现未落库条目"
        );
    }

    #[tokio::test]
    async fn set_device_unknown_model_rejected() {
        let c = test_client("dev-nomodel").await;
        let err = set_device(&c, &device_entry("d1")).await.unwrap_err();
        assert!(
            matches!(
                &err,
                RsIotError::Model(ModelError::ModelNotFound { model, .. }) if model == "vx_dtz341"
            ),
            "应为 ModelNotFound，实际 {err:?}"
        );
        assert!(get_device(&c, "d1").await.unwrap().is_none(), "不入表");
    }

    #[tokio::test]
    async fn set_device_incomplete_params_rejected() {
        let c = test_client("dev-param").await;
        set_model(&c, &sample_model()).await.unwrap();
        let mut dev = device_entry("d1");
        dev.params.clear();
        let err = set_device(&c, &dev).await.unwrap_err();
        assert!(
            matches!(
                &err,
                RsIotError::Model(ModelError::MissingDeviceParam { param, .. }) if param == "base"
            ),
            "应为 MissingDeviceParam，实际 {err:?}"
        );
    }

    #[tokio::test]
    async fn set_device_unknown_override_rejected() {
        let c = test_client("dev-ov").await;
        set_model(&c, &sample_model()).await.unwrap();
        let mut dev = device_entry("d1");
        dev.overrides
            .insert("nope".to_string(), TagOverride::default());
        assert!(matches!(
            set_device(&c, &dev).await,
            Err(RsIotError::Model(ModelError::UnknownTagOverride { .. }))
        ));
    }

    #[tokio::test]
    async fn set_device_upserts_overrides() {
        // 设备 upsert：覆盖编辑是常规工作流（与模型 create-only 不同）。
        let c = test_client("dev-upsert").await;
        set_model(&c, &sample_model()).await.unwrap();
        set_device(&c, &device_entry("d1")).await.unwrap();
        let mut edited = device_entry("d1");
        edited.overrides.insert(
            "ua".to_string(),
            TagOverride {
                history: Some(true),
                ..Default::default()
            },
        );
        set_device(&c, &edited).await.unwrap();
        let got = get_device(&c, "d1").await.unwrap().unwrap();
        assert_eq!(got, edited, "同 devid 整体替换");
    }

    #[tokio::test]
    async fn list_devices_maps_entries() {
        let c = test_client("dev-list").await;
        set_model(&c, &sample_model()).await.unwrap();
        set_device(&c, &device_entry("d1")).await.unwrap();
        set_device(&c, &device_entry("d2")).await.unwrap();
        c.execute("HSET", &["devreg", "bad", "{not json"])
            .await
            .unwrap();
        let all = list_devices(&c).await.unwrap();
        assert_eq!(all.len(), 2, "坏值跳过：{all:?}");
    }

    #[tokio::test]
    async fn delete_device_cascades_dev2inst_and_rtdata() {
        let c = test_client("dev-del").await;
        set_model(&c, &sample_model()).await.unwrap();
        set_device(&c, &device_entry("d1")).await.unwrap();
        // 种归属与实时数据。
        crate::db::dev_registry::note(&c, "d1", "inst-a")
            .await
            .unwrap();
        c.execute("HSET", &["rtdata:d1", "d1.temp", "[1,1,42]"])
            .await
            .unwrap();
        assert_eq!(delete_device(&c, &c, "d1").await.unwrap(), Some(0));
        assert!(get_device(&c, "d1").await.unwrap().is_none());
        let v = c.execute_value("HGET", &["dev2inst", "d1"]).await.unwrap();
        assert!(matches!(v, lux::EmbeddedValue::Nil), "归属清理");
        let exists = c.execute_value("EXISTS", &["rtdata:d1"]).await.unwrap();
        assert!(
            !matches!(exists, lux::EmbeddedValue::Int(n) if n != 0),
            "rtdata 清理"
        );
    }

    #[tokio::test]
    async fn delete_device_missing_returns_none() {
        let c = test_client("dev-del-miss").await;
        assert!(delete_device(&c, &c, "nope").await.unwrap().is_none());
    }

    /// 计划 §四删除级联完整语义：解绑实例引用（instances JSON 的 devices
    /// 数组移除该 devid 条目，其余字段/实例原样保留）。
    #[tokio::test]
    async fn delete_device_unbinds_instance_references() {
        let c = test_client("dev-unbind").await;
        set_model(&c, &sample_model()).await.unwrap();
        set_device(&c, &device_entry("d9")).await.unwrap();
        // i1 绑定 d9 + other（部分解绑）；i2 仅绑 d9（清空数组）；i3 无 devices（不动）。
        c.execute(
            "HSET",
            &[
                "instances",
                "i1",
                r#"{"inst_id":"i1","app_code":"modbusClient","app_config":{"endpoint":"x"},"devices":[{"devid":"d9","bind":{"slave_id":"3"}},{"devid":"other"}]}"#,
            ],
        )
        .await
        .unwrap();
        c.execute(
            "HSET",
            &[
                "instances",
                "i2",
                r#"{"inst_id":"i2","app_code":"dataSim","devices":[{"devid":"d9"}]}"#,
            ],
        )
        .await
        .unwrap();
        let i3_raw = r#"{"inst_id":"i3","app_code":"luaNorth"}"#;
        c.execute("HSET", &["instances", "i3", i3_raw])
            .await
            .unwrap();

        assert!(delete_device(&c, &c, "d9").await.unwrap().is_some());
        // i1：d9 条目移除、other 保留、其余字段不动。
        let v = c.execute_value("HGET", &["instances", "i1"]).await.unwrap();
        let j: serde_json::Value =
            serde_json::from_str(&embedded_to_string_allow_empty(v).unwrap()).unwrap();
        let devs: Vec<String> = j["devices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["devid"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(devs, vec!["other"], "d9 解绑、other 保留");
        assert_eq!(j["app_code"], "modbusClient", "其余字段不动");
        // i2：devices 清空（实例保留）。
        let v = c.execute_value("HGET", &["instances", "i2"]).await.unwrap();
        let j: serde_json::Value =
            serde_json::from_str(&embedded_to_string_allow_empty(v).unwrap()).unwrap();
        assert!(j["devices"].as_array().unwrap().is_empty(), "清空不删实例");
        // i3：无 devices 字段原样。
        let v = c.execute_value("HGET", &["instances", "i3"]).await.unwrap();
        assert_eq!(
            embedded_to_string_allow_empty(v).unwrap(),
            i3_raw,
            "无绑定实例不动"
        );
    }

    // ===== P1：批量写模型 + 平台托管只读闸 =====

    fn managed_model() -> DeviceModel {
        DeviceModel {
            model_id: "acme-dtz341@3".into(),
            provenance: Some(crate::model::types::Provenance {
                source: "platform".into(),
                source_id: "acme-dtz341".into(),
                source_version: "1.4.0".into(),
                source_revision: 3,
                projection: "rs-iot-edge@3".into(),
                synced_at: 1_734_835_200,
                content_hash: format!("sha256:{}", "0".repeat(64)),
                source_url: None,
            }),
            ..sample_model()
        }
    }

    #[tokio::test]
    async fn set_models_batch_writes_all_and_reloads_once() {
        let c = test_client("models-bulk").await;
        let mut m1 = sample_model();
        m1.model_id = "bm1".into();
        let mut m2 = sample_model();
        m2.model_id = "bm2".into();
        let before = crate::model::cache::test_reload_count();
        set_models_batch(&c, &[m1.clone(), m2.clone()])
            .await
            .unwrap();
        assert_eq!(
            crate::model::cache::test_reload_count() - before,
            1,
            "整批只刷新一次 effective 缓存"
        );
        assert_eq!(get_model(&c, "bm1").await.unwrap().expect("bm1"), m1);
        assert_eq!(get_model(&c, "bm2").await.unwrap().expect("bm2"), m2);
    }

    #[tokio::test]
    async fn set_models_batch_rejects_whole_batch_on_any_invalid() {
        let c = test_client("models-bulk-fail").await;
        let mut good = sample_model();
        good.model_id = "bm-ok".into();
        let mut bad = sample_model();
        bad.model_id = "bm-bad".into();
        bad.tags.push(TagTemplate {
            name: "ua".into(),
            data_type: "f64".into(),
            ..Default::default()
        });
        assert!(set_models_batch(&c, &[good, bad]).await.is_err());
        assert!(
            get_model(&c, "bm-ok").await.unwrap().is_none(),
            "任一条非法时整批不写"
        );
    }

    #[tokio::test]
    async fn platform_managed_model_is_read_only() {
        let c = test_client("managed-ro").await;
        let m = managed_model();
        assert!(
            set_model(&c, &m).await.is_err(),
            "公共 set_model 不得写 provenance"
        );
        set_model_unlocked(&c, &m).await.unwrap();
        assert_eq!(
            update_model(&c, &m).await.unwrap(),
            UpdateOutcome::PlatformManaged,
            "托管模型 update 被 store 层只读闸拒绝"
        );
        assert_eq!(
            delete_model(&c, "acme-dtz341@3").await.unwrap(),
            Some(DeleteOutcome::PlatformManaged),
            "托管模型 delete 被 store 层只读闸拒绝"
        );
        assert!(get_model(&c, "acme-dtz341@3").await.unwrap().is_some());
    }

    #[tokio::test]
    async fn clone_model_strips_provenance_and_keeps_source() {
        let c = test_client("clone-model").await;
        let mut source = managed_model();
        source.name = Some("三相电表".into());
        source.protocol = Some("modbus-tcp".into());
        source.param_specs = Some(
            [(
                "base".to_string(),
                crate::model::types::DeviceParamSpec {
                    desc: Some("起始寄存器".into()),
                    default: Some("0".into()),
                },
            )]
            .into_iter()
            .collect(),
        );
        set_model_unlocked(&c, &source).await.unwrap();

        let outcome = clone_model(&c, "acme-dtz341@3", "acme-dtz341-local")
            .await
            .unwrap();
        let cloned = match outcome {
            CloneOutcome::Cloned(cloned) => cloned,
            other => panic!("应成功复刻，实际 {other:?}"),
        };
        let cloned = *cloned;
        assert_eq!(cloned.model_id, "acme-dtz341-local");
        assert!(cloned.provenance.is_none());
        assert_eq!(cloned.name, source.name);
        assert_eq!(cloned.protocol, source.protocol);
        assert_eq!(cloned.param_specs, source.param_specs);

        let original = get_model(&c, "acme-dtz341@3").await.unwrap().unwrap();
        assert_eq!(original, source, "源托管模型原样保留");
        assert_eq!(
            get_model(&c, "acme-dtz341-local").await.unwrap().unwrap(),
            cloned
        );
        assert_eq!(
            clone_model(&c, "acme-dtz341@3", "acme-dtz341-local")
                .await
                .unwrap(),
            CloneOutcome::TargetExists
        );
        assert_eq!(
            clone_model(&c, "nope", "x-local").await.unwrap(),
            CloneOutcome::SourceNotFound
        );
        assert!(matches!(
            clone_model(&c, "acme-dtz341@3", "bad id").await,
            Err(RsIotError::Model(ModelError::InvalidId { .. }))
        ));
    }

    #[tokio::test]
    async fn create_model_is_create_only() {
        let c = test_client("create-only").await;
        assert_eq!(
            create_model(&c, &sample_model()).await.unwrap(),
            CreateOutcome::Created
        );
        let mut changed = sample_model();
        changed.vendor = Some("other".into());
        assert_eq!(
            create_model(&c, &changed).await.unwrap(),
            CreateOutcome::AlreadyExists
        );
        assert_eq!(
            get_model(&c, "vx_dtz341").await.unwrap().unwrap(),
            sample_model(),
            "已存在时不得覆盖"
        );
    }

    #[tokio::test]
    async fn update_model_rejects_provenance_on_local_model() {
        let c = test_client("update-provenance").await;
        set_model(&c, &local_managed_shape()).await.unwrap();
        let mut injected = local_managed_shape();
        injected.provenance = managed_model().provenance;
        assert_eq!(
            update_model(&c, &injected).await.unwrap(),
            UpdateOutcome::ProvenanceNotAllowed
        );
        let got = get_model(&c, "acme-dtz341@3").await.unwrap().unwrap();
        assert!(
            got.provenance.is_none(),
            "本地记录不得被 update 注入 provenance"
        );
        assert_eq!(got.vendor.as_deref(), Some("本地"));
    }

    fn local_managed_shape() -> DeviceModel {
        let mut m = sample_model();
        m.model_id = "acme-dtz341@3".into();
        m.vendor = Some("本地".into());
        m
    }
}

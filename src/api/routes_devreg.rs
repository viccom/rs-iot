//! 设备注册表管理 API（M-1 T6；决策 D-M1，风格对齐 routes_tag）。
//!
//! **过渡路径**：`/api/v1/devices` 与 `/api/v1/device/set|delete` 现由
//! routes_device（实例内联点表聚合）占用——M-2 InstConfig 切 DeviceBinding
//! 时换路径并更新 MCP/前端消费方。M-1 期设备注册表 REST 走 `/api/v1/devreg*`。
//!
//! - `GET /api/v1/devreg?devid=&model=`：设备列表/过滤，含 effective 摘要
//!   （模型 tags ∪ 覆盖三态合并结果）；
//! - `POST /api/v1/devreg/set`：设备 CRUD（upsert——覆盖编辑是常规工作流；
//!   写前三级校验：devid 字符集/模型存在/params 齐/覆盖 tag ∈ 模型）；
//! - `POST /api/v1/devreg/delete`：删除 + 级联（dev2inst 归属 + rtdata；
//!   历史不级联——master plan D9）。
//! - `POST /api/v1/devreg/retarget`：批量把设备指向另一模型（版本升级 /
//!   本地模型迁移到平台模型）；逐台引用完整性预检，整批 409 带明细。

use crate::api::{error_json, internal_error_json, rsiot_error_json, AppState};
use crate::model::effective;
use crate::model::store;
use crate::model::types::DeviceEntry;
use crate::model::validate;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

/// `GET /api/v1/devreg` query。
#[derive(Deserialize)]
pub struct ListQuery {
    /// 精确过滤设备 id。
    pub devid: Option<String>,
    /// 按模型 id 过滤。
    pub model: Option<String>,
}

/// `GET /api/v1/devreg`：`{devid: {…DeviceEntry, effective: {tag: TagProps}}}`。
///
/// 悬空模型引用（validate 拒于写入前，防御）设备照常列出，effective 为空对象。
pub async fn list(State(st): State<AppState>, Query(q): Query<ListQuery>) -> Response {
    let devs = match store::list_devices(&st.lux).await {
        Ok(v) => v,
        Err(e) => return internal_error_json(e.to_string()),
    };
    let models = match store::list_models(&st.lux).await {
        Ok(m) => m,
        Err(e) => return internal_error_json(e.to_string()),
    };
    let mut out = serde_json::Map::new();
    for dev in devs {
        if let Some(want) = &q.devid {
            if &dev.devid != want {
                continue;
            }
        }
        if let Some(want) = &q.model {
            if &dev.model != want {
                continue;
            }
        }
        let eff = models
            .get(&dev.model)
            .map(|m| effective::effective_tags(m, &dev))
            .unwrap_or_default();
        let mut v = match serde_json::to_value(&dev) {
            Ok(v) => v,
            Err(e) => return internal_error_json(e.to_string()),
        };
        if let Some(obj) = v.as_object_mut() {
            obj.insert(
                "effective".into(),
                serde_json::to_value(&eff).unwrap_or_default(),
            );
        }
        out.insert(dev.devid.clone(), v);
    }
    Json(serde_json::Value::Object(out)).into_response()
}

/// `POST /api/v1/devreg/set` body = DeviceEntry JSON。
pub async fn set(State(st): State<AppState>, Json(dev): Json<DeviceEntry>) -> Response {
    match store::set_device(&st.lux, &dev).await {
        Ok(()) => Json(json!({"status": "ok", "devid": dev.devid})).into_response(),
        Err(e) => rsiot_error_json(e),
    }
}

/// `POST /api/v1/devreg/batch` body。
#[derive(Deserialize)]
pub struct BatchReq {
    /// 本批设备条目（语义与 `devreg/set` 逐条一致：upsert 整体替换）。
    pub devices: Vec<DeviceEntry>,
}

/// `POST /api/v1/devreg/batch`（V2B-6）：整批原子写设备。
///
/// 复用 `store::set_devices_unlocked`：持注册表写锁 → 全部条目先校验（devid 字符集/
/// 模型存在/params 齐/覆盖 tag ∈ 模型）→ 全过才逐条 HSET → 统一刷新一次 effective
/// 缓存；写失败时回滚已写条目（旧值快照）。任一条校验失败 → 400 统一信封
/// `validation_failed`，**整批不写**（lux 与缓存保持旧态）。空 `devices` → 400
/// （防前端误传空数组静默成功）。复合端点
/// （设备+实例一次提交）维持一期前端编排裁决，不新增——实例创建失败回滚设备
/// 的语义前端已有（`devreg/delete` 本次新建设备）。
pub async fn batch(State(st): State<AppState>, Json(req): Json<BatchReq>) -> Response {
    if req.devices.is_empty() {
        return error_json(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "devices 不能为空（批量删除/清空无此端点；单台用 /devreg/set，删除用 /devreg/delete）",
            json!({}),
        );
    }
    let _guard = store::lock_registry_write().await;
    match store::set_devices_unlocked(&st.lux, &req.devices).await {
        Ok(()) => {
            let devids: Vec<String> = req.devices.iter().map(|d| d.devid.clone()).collect();
            Json(json!({
                "status": "ok",
                "count": devids.len(),
                "devids": devids,
            }))
            .into_response()
        }
        Err(e) => rsiot_error_json(e),
    }
}

/// `POST /api/v1/devreg/delete` body。
#[derive(Deserialize)]
pub struct DeleteReq {
    /// 目标设备 id。
    pub devid: String,
}

/// `POST /api/v1/devreg/delete`：删除 + 级联（**解绑实例引用** + dev2inst 归属 +
/// rtdata；历史不动——master plan D9）。返回解绑实例数（悬空绑定不再残留）。
pub async fn delete(State(st): State<AppState>, Json(req): Json<DeleteReq>) -> Response {
    match store::delete_device(&st.lux, &st.rtdata_lux, &req.devid).await {
        Ok(Some(unbound)) => {
            Json(json!({"status": "ok", "unbound_instances": unbound})).into_response()
        }
        Ok(None) => error_json(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("device {} not found", req.devid),
            json!({"devid": req.devid}),
        ),
        Err(e) => internal_error_json(e.to_string()),
    }
}

/// `POST /api/v1/devreg/retarget` body。
#[derive(Deserialize)]
pub struct RetargetReq {
    /// 源模型 id（设备当前必须引用它）。
    pub from_model: String,
    /// 目标模型 id（必须存在）。
    pub to_model: String,
    /// 限定设备列表；缺省 = 所有当前引用 `from_model` 的设备。
    #[serde(default)]
    pub devids: Option<Vec<String>>,
}

fn retarget_conflict(conflicts: Vec<(String, String)>) -> Response {
    let items: Vec<Value> = conflicts
        .into_iter()
        .map(|(devid, reason)| json!({"devid": devid, "reason": reason}))
        .collect();
    error_json(
        StatusCode::CONFLICT,
        "reference_conflict",
        "retarget conflicts with devices",
        json!({"conflicts": items}),
    )
}

/// `POST /api/v1/devreg/retarget`：批量把设备从 `from_model` 指向 `to_model`。
///
/// 整批原子（持有注册表写锁）：源/目标模型不存在 → 404；任一设备不存在/
/// 当前模型既非 from 也非 to/新模型下 params 不齐或覆盖 tag 不在 tags →
/// 409 带 `conflicts` 明细，全部不写。已在 `to_model` 的设备幂等跳过
/// （`skipped`）。成功走 `set_devices_unlocked`（整批一次 effective 刷新）。
/// 点表在实例启动时展开，运行中的采集实例需重启后才按新模型采集
/// （仅实际移动设备时 `restart_required=true`）。
pub async fn retarget(State(st): State<AppState>, Json(req): Json<RetargetReq>) -> Response {
    let _guard = store::lock_registry_write().await;
    let target = match store::get_model(&st.lux, &req.to_model).await {
        Ok(Some(m)) => m,
        Ok(None) => {
            return error_json(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("target model {} not found", req.to_model),
                json!({"model_id": req.to_model}),
            );
        }
        Err(e) => return internal_error_json(e.to_string()),
    };
    match store::get_model(&st.lux, &req.from_model).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return error_json(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("source model {} not found", req.from_model),
                json!({"model_id": req.from_model}),
            );
        }
        Err(e) => return internal_error_json(e.to_string()),
    }
    let devices = match store::list_devices(&st.lux).await {
        Ok(v) => v,
        Err(e) => return internal_error_json(e.to_string()),
    };

    let selected: Vec<DeviceEntry> = match &req.devids {
        Some(ids) => {
            let by_id: HashMap<&str, &DeviceEntry> =
                devices.iter().map(|d| (d.devid.as_str(), d)).collect();
            let mut out = Vec::with_capacity(ids.len());
            let mut missing = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for id in ids {
                if !seen.insert(id.as_str()) {
                    continue;
                }
                match by_id.get(id.as_str()) {
                    Some(dev) => out.push((*dev).clone()),
                    None => missing.push((id.clone(), "设备不存在".to_string())),
                }
            }
            if !missing.is_empty() {
                return retarget_conflict(missing);
            }
            out
        }
        None => devices
            .into_iter()
            .filter(|d| d.model == req.from_model)
            .collect(),
    };

    let mut conflicts = Vec::new();
    let mut updated = Vec::with_capacity(selected.len());
    let mut skipped = Vec::new();
    for dev in selected {
        if dev.model == req.to_model {
            skipped.push(dev.devid);
            continue;
        }
        if dev.model != req.from_model {
            conflicts.push((
                dev.devid.clone(),
                format!(
                    "当前模型 {} 不等于 from_model {}",
                    dev.model, req.from_model
                ),
            ));
            continue;
        }
        if let Err(e) = validate::validate_device_entry(&dev, &target) {
            conflicts.push((dev.devid.clone(), e.to_string()));
            continue;
        }
        let mut next = dev;
        next.model = req.to_model.clone();
        updated.push(next);
    }
    if !conflicts.is_empty() {
        return retarget_conflict(conflicts);
    }
    if !updated.is_empty() {
        if let Err(e) = store::set_devices_unlocked(&st.lux, &updated).await {
            return rsiot_error_json(e);
        }
    }
    let devids: Vec<String> = updated.iter().map(|d| d.devid.clone()).collect();
    let restart_required = !devids.is_empty();
    Json(json!({
        "status": "ok",
        "from_model": req.from_model,
        "to_model": req.to_model,
        "retargeted": devids.len(),
        "devids": devids,
        "skipped": skipped,
        "restart_required": restart_required,
    }))
    .into_response()
}

/// `POST /api/v1/migrate/inline-devices`：一次性迁移（幂等，可重复执行；M-2 起
/// **升级必经路径**——旧内联形态实例在新类型下无法反序列化）。
///
/// 隐式模型 + devreg 设备入册（已存在跳过）+ 实例配置 devices 改写为
/// DeviceBinding；单条失败记入 `failures` 继续（不中断整体）。
pub async fn migrate_inline(State(st): State<AppState>) -> Response {
    match crate::model::migrate::run(&st.lux).await {
        Ok(sum) => Json(json!({
            "status": "ok",
            "converted_models": sum.converted_models,
            "converted_devices": sum.converted_devices,
            "converted_instances": sum.converted_instances,
            "failures": sum.failures,
        }))
        .into_response(),
        Err(e) => internal_error_json(e.to_string()),
    }
}

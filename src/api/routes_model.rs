//! 设备模型管理 API（M-1 T6；决策 D-M2，风格对齐 routes_tag）。
//!
//! - `GET /api/v1/devmodels?model_id=`：模型列表 / 单查；
//! - `POST /api/v1/devmodel/set`：建模型（**create-only**：重名 409——模型是
//!   多设备共享模板，误覆盖代价高；adopt 等更新路径走 store 层）；
//! - `POST /api/v1/devmodel/clone`：复刻为本地副本（去 provenance，源保留）；
//! - `POST /api/v1/devmodel/delete`：删模型（被 devreg 引用 → 409 + 引用列表）。

use crate::api::{error_json, internal_error_json, rsiot_error_json, AppState};
use crate::model::store::{self, CloneOutcome, CreateOutcome, DeleteOutcome};
use crate::model::types::DeviceModel;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

/// `GET /api/v1/devmodels` query。
#[derive(Deserialize)]
pub struct ListQuery {
    /// 单查模型 id（缺省 = 全部）。
    pub model_id: Option<String>,
}

/// `GET /api/v1/devmodels`：`{model_id: DeviceModel}` 对象（单查命中即单键）。
pub async fn list(State(st): State<AppState>, Query(q): Query<ListQuery>) -> Response {
    let all = match store::list_models(&st.lux).await {
        Ok(m) => m,
        Err(e) => return internal_error_json(e.to_string()),
    };
    let mut out = serde_json::Map::new();
    for (id, m) in all {
        if let Some(want) = &q.model_id {
            if &id != want {
                continue;
            }
        }
        let Ok(v) = serde_json::to_value(&m) else {
            continue;
        };
        out.insert(id, v);
    }
    Json(serde_json::Value::Object(out)).into_response()
}

/// `POST /api/v1/devmodel/set` body = DeviceModel JSON（缺省字段容错）。
pub async fn set(State(st): State<AppState>, Json(m): Json<DeviceModel>) -> Response {
    if m.provenance.is_some() {
        return error_json(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "devmodel/set 不接受 provenance；平台模型请走 /api/v1/sync/apply",
            json!({"model_id": m.model_id}),
        );
    }
    match store::create_model(&st.lux, &m).await {
        Ok(CreateOutcome::AlreadyExists) => error_json(
            StatusCode::CONFLICT,
            "local_collision",
            format!(
                "model {} already exists（create-only；删除后重建或走迁移）",
                m.model_id
            ),
            json!({"model_id": m.model_id}),
        ),
        Ok(CreateOutcome::Created) => {
            Json(json!({"status": "ok", "model_id": m.model_id})).into_response()
        }
        Err(e) => rsiot_error_json(e),
    }
}

/// `POST /api/v1/devmodel/clone` body（V2B-2）。
#[derive(Deserialize)]
pub struct CloneReq {
    /// 源模型 id（本地或平台托管均可）。
    pub source_model_id: String,
    /// 新本地模型 id（不可与现有模型冲突）。
    pub new_model_id: String,
}

/// `POST /api/v1/devmodel/clone`：复制模型内容并去 provenance，生成新的本地模型；
/// 源模型（含平台托管版本）原样保留。引用设备切换由前端按需调用 `devreg/retarget`。
pub async fn clone(State(st): State<AppState>, Json(req): Json<CloneReq>) -> Response {
    match store::clone_model(&st.lux, &req.source_model_id, &req.new_model_id).await {
        Ok(CloneOutcome::Cloned(model)) => Json(json!({
            "status": "ok",
            "source_model_id": req.source_model_id,
            "model_id": model.model_id,
        }))
        .into_response(),
        Ok(CloneOutcome::SourceNotFound) => error_json(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("source model {} not found", req.source_model_id),
            json!({"model_id": req.source_model_id}),
        ),
        Ok(CloneOutcome::TargetExists) => error_json(
            StatusCode::CONFLICT,
            "local_collision",
            format!("target model {} already exists", req.new_model_id),
            json!({"model_id": req.new_model_id}),
        ),
        Err(e) => rsiot_error_json(e),
    }
}

/// `POST /api/v1/devmodel/delete` body。
#[derive(Deserialize)]
pub struct DeleteReq {
    /// 目标模型 id。
    pub model_id: String,
}

/// `POST /api/v1/devmodel/update` body = DeviceModel JSON（model_id 定位，整包替换）。
///
/// 引用完整性预检：新模板必须让全部引用设备仍通过校验（params 齐/覆盖 tag
/// ∈ tags），否则 409 带冲突明细不落盘——"改模板 → 同型号设备生效"的安全面。
pub async fn update(State(st): State<AppState>, Json(m): Json<DeviceModel>) -> Response {
    match store::update_model(&st.lux, &m).await {
        Ok(store::UpdateOutcome::Updated) => {
            Json(json!({"status": "ok", "model_id": m.model_id})).into_response()
        }
        Ok(store::UpdateOutcome::NotFound) => error_json(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("model {} not found", m.model_id),
            json!({"model_id": m.model_id}),
        ),
        Ok(store::UpdateOutcome::PlatformManaged) => error_json(
            StatusCode::CONFLICT,
            "platform_managed",
            format!("model {} is platform-managed and read-only", m.model_id),
            json!({"model_id": m.model_id}),
        ),
        Ok(store::UpdateOutcome::ProvenanceNotAllowed) => error_json(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "devmodel/update 不接受 provenance；平台模型请走 /api/v1/sync/apply 或 sync/adopt",
            json!({"model_id": m.model_id}),
        ),
        Ok(store::UpdateOutcome::Conflict(list)) => {
            let conflicts: Vec<serde_json::Value> = list
                .iter()
                .map(|(devid, e)| json!({"devid": devid, "reason": e.to_string()}))
                .collect();
            error_json(
                StatusCode::CONFLICT,
                "reference_conflict",
                format!("model {} conflicts with referencing devices", m.model_id),
                json!({"model_id": m.model_id, "conflicts": conflicts}),
            )
        }
        Err(e) => rsiot_error_json(e),
    }
}

pub async fn delete(State(st): State<AppState>, Json(req): Json<DeleteReq>) -> Response {
    match store::delete_model(&st.lux, &req.model_id).await {
        Ok(None) => error_json(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("model {} not found", req.model_id),
            json!({"model_id": req.model_id}),
        ),
        Ok(Some(DeleteOutcome::Deleted)) => Json(json!({"status": "ok"})).into_response(),
        Ok(Some(DeleteOutcome::PlatformManaged)) => error_json(
            StatusCode::CONFLICT,
            "platform_managed",
            format!("model {} is platform-managed and read-only", req.model_id),
            json!({"model_id": req.model_id}),
        ),
        Ok(Some(DeleteOutcome::Referenced(refs))) => {
            let refs: Vec<&str> = refs.iter().map(String::as_str).collect();
            error_json(
                StatusCode::CONFLICT,
                "referenced",
                format!("model {} is referenced by devices", req.model_id),
                json!({"model_id": req.model_id, "referenced_by": refs}),
            )
        }
        Err(e) => rsiot_error_json(e),
    }
}

// ---------- V2B-15：模型导出（本地部分；Hub/DMP 发布流另行排期） ----------

/// `GET /api/v1/devmodel/{model_id}/export` query。
#[derive(Deserialize, Default)]
pub struct ExportQuery {
    /// `true` → 去掉 `provenance`（导出物可直接回投 `POST /devmodel/set` 重建为
    /// 本地模型）；缺省保留平台元数据（平台模型回投走 `POST /sync/adopt`）。
    #[serde(default)]
    pub strip_provenance: bool,
}

/// `GET /api/v1/devmodel/{model_id}/export`（V2B-15）：模型 JSON 导出下载。
///
/// 返回 `application/json` 附件（`Content-Disposition: attachment`，文件名
/// `<model_id>.model.json`）——模型内容原样（含平台元数据与 `x_` 扩展键，可
/// 直接回投 `POST /sync/adopt`）。`?strip_provenance=true` 去掉 provenance 后
/// 可回投 `POST /devmodel/set` 重建为本地模型。不存在 404；平台托管模型同样
/// 可导出（只读闸只限制写）。
pub async fn export(
    State(st): State<AppState>,
    Path(model_id): Path<String>,
    Query(q): Query<ExportQuery>,
) -> Response {
    match store::get_model(&st.lux, &model_id).await {
        Ok(Some(mut model)) => {
            if q.strip_provenance {
                model.provenance = None;
            }
            let bytes = match serde_json::to_vec_pretty(&model) {
                Ok(b) => b,
                Err(e) => return internal_error_json(e.to_string()),
            };
            // Content-Disposition 文件名仅 ASCII id 字符（model_id 校验限制
            // `[a-z0-9_]` 等安全集，无引号/换行注入面；防御性双保险仍过滤）。
            let safe: String = model_id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            let safe = if safe.is_empty() {
                "model".to_string()
            } else {
                safe
            };
            let disposition = format!("attachment; filename=\"{safe}.model.json\"");
            let mut resp = (StatusCode::OK, bytes).into_response();
            resp.headers_mut().insert(
                axum::http::header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/json"),
            );
            if let Ok(value) = axum::http::HeaderValue::from_str(&disposition) {
                resp.headers_mut()
                    .insert(axum::http::header::CONTENT_DISPOSITION, value);
            }
            resp
        }
        Ok(None) => error_json(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("model {model_id} not found"),
            json!({"model_id": model_id}),
        ),
        Err(e) => rsiot_error_json(e),
    }
}

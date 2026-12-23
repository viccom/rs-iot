//! 设备模型平台同步 API（P1；契约见
//! `docs/decisions/2026-12-22-device-model-platform-sync.md`）。
//!
//! - `POST /api/v1/sync/apply`：幂等应用平台 bundle（只增不改）；
//! - `POST /api/v1/sync/adopt`：替换式收编已存在的本地记录；
//! - `POST /api/v1/sync/detach`：摘掉 provenance 转本地可编辑副本；
//! - `POST /api/v1/sync/retire`：删除无引用的平台托管版本；
//! - `GET  /api/v1/sync/status`：回读托管记录摘要。

use crate::api::{error_json, AppState};
use crate::model::sync::{self, SyncError};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

fn map_error(err: SyncError) -> Response {
    match err {
        SyncError::Validation(message) => error_json(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            message,
            json!({}),
        ),
        SyncError::NotFound(message) => {
            error_json(StatusCode::NOT_FOUND, "not_found", message, json!({}))
        }
        SyncError::ImmutabilityViolation { model_id } => error_json(
            StatusCode::CONFLICT,
            "immutability_violation",
            format!("model {model_id} already exists with different content_hash"),
            json!({"model_id": model_id}),
        ),
        SyncError::LocalCollision { model_id } => error_json(
            StatusCode::CONFLICT,
            "local_collision",
            format!("model {model_id} already exists as a local model; run sync/adopt first"),
            json!({"model_id": model_id}),
        ),
        SyncError::PlatformManaged { model_id } => error_json(
            StatusCode::CONFLICT,
            "platform_managed",
            format!("model {model_id} is platform-managed and read-only"),
            json!({"model_id": model_id}),
        ),
        SyncError::NotPlatformManaged { model_id } => error_json(
            StatusCode::CONFLICT,
            "not_platform_managed",
            format!("model {model_id} is not platform-managed"),
            json!({"model_id": model_id}),
        ),
        SyncError::Referenced { model_id, devices } => error_json(
            StatusCode::CONFLICT,
            "referenced",
            format!("model {model_id} is referenced by devices"),
            json!({"model_id": model_id, "referenced_by": devices}),
        ),
        SyncError::ReferenceConflict {
            model_id,
            conflicts,
        } => {
            let conflicts: Vec<Value> = conflicts
                .into_iter()
                .map(|(devid, reason)| json!({"devid": devid, "reason": reason}))
                .collect();
            error_json(
                StatusCode::CONFLICT,
                "reference_conflict",
                format!("model {model_id} conflicts with referencing devices"),
                json!({"model_id": model_id, "conflicts": conflicts}),
            )
        }
        SyncError::Internal(e) => error_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            e.to_string(),
            json!({}),
        ),
    }
}

/// `POST /api/v1/sync/apply`：body = bundle（`{"models":[...]}` 或平台完整
/// envelope；顶层其它字段忽略）。任一模型校验/冲突失败整批拒绝。
pub async fn apply(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    match sync::apply_bundle(&st.lux, &body).await {
        Ok(report) => Json(json!({
            "applied": report.applied,
            "skipped": report.skipped,
            "conflicts": [],
        }))
        .into_response(),
        Err(e) => map_error(e),
    }
}

/// `POST /api/v1/sync/adopt`：body = 单个平台模型 JSON（即 bundle `models[]`
/// 元素，含 provenance）。
pub async fn adopt(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    match sync::adopt(&st.lux, &body).await {
        Ok(model) => Json(json!({"status": "ok", "model_id": model.model_id})).into_response(),
        Err(e) => map_error(e),
    }
}

/// `sync/detach` 与 `sync/retire` 共用请求体。
#[derive(Deserialize)]
pub struct ModelIdReq {
    /// 目标模型 id。
    pub model_id: String,
}

/// `POST /api/v1/sync/detach`：摘掉 provenance，保留 model_id 与内容。
pub async fn detach(State(st): State<AppState>, Json(req): Json<ModelIdReq>) -> Response {
    match sync::detach(&st.lux, &req.model_id).await {
        Ok(model) => Json(json!({"status": "ok", "model_id": model.model_id})).into_response(),
        Err(e) => map_error(e),
    }
}

/// `POST /api/v1/sync/retire`：删除未被设备引用的平台托管版本。
pub async fn retire(State(st): State<AppState>, Json(req): Json<ModelIdReq>) -> Response {
    match sync::retire(&st.lux, &req.model_id).await {
        Ok(()) => Json(json!({"status": "ok", "model_id": req.model_id})).into_response(),
        Err(e) => map_error(e),
    }
}

/// `GET /api/v1/sync/status`：返回 `{"models":[ManagedModelStatus]}`（model_id 升序）。
pub async fn status(State(st): State<AppState>) -> Response {
    match sync::status(&st.lux).await {
        Ok(models) => Json(json!({"models": models})).into_response(),
        Err(e) => map_error(e),
    }
}

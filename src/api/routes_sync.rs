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

// ---------- V2G-G7 主动拉取（方案 A；出站走 lua-http 的 reqwest） ----------

/// `GET /api/v1/devmodel/catalog` query。
#[cfg(feature = "lua-http")]
#[derive(Deserialize)]
pub struct CatalogQuery {
    /// 平台基址（缺省用配置 `devmodel_catalog_url`）。
    pub catalog_url: Option<String>,
    /// 平台 Bearer token（缺省用配置 `devmodel_catalog_token`）。
    pub catalog_token: Option<String>,
    /// 投影 `name@version`（缺省用配置 `devmodel_projection`）。
    pub projection: Option<String>,
}

/// 解析生效的消费投影：显式请求优先；缺省取配置；空白值拒绝（400 `catalog_invalid`）。
#[cfg(feature = "lua-http")]
pub(crate) fn resolve_projection(
    requested: Option<&str>,
    configured: &str,
) -> Result<String, String> {
    match requested {
        Some(value) if value.trim().is_empty() => {
            Err("projection 不能为空字符串（省略时使用配置 devmodel_projection）".into())
        }
        Some(value) => Ok(value.trim().to_string()),
        None if configured.trim().is_empty() => {
            Err("缺少 projection（请求未传且配置 devmodel_projection 为空）".into())
        }
        None => Ok(configured.trim().to_string()),
    }
}

/// `GET /api/v1/devmodel/catalog`：代理平台目录 + 标本地 `synced`（V2G-G7）。
///
/// 平台不可达 → 502 `catalog_unreachable`；缺 URL → 400 `catalog_invalid`。
#[cfg(feature = "lua-http")]
pub async fn catalog(State(st): State<AppState>, Query(q): Query<CatalogQuery>) -> Response {
    let base = q
        .catalog_url
        .clone()
        .or_else(|| st.config().devmodel_catalog_url.clone());
    let Some(base) = base else {
        return error_json(
            StatusCode::BAD_REQUEST,
            "catalog_invalid",
            "缺少 catalog_url（query 或配置 devmodel_catalog_url）",
            json!({}),
        );
    };
    if let Err(message) = crate::api::catalog_policy::validate_catalog_url(&base) {
        return error_json(
            StatusCode::BAD_REQUEST,
            "catalog_invalid",
            message,
            json!({}),
        );
    }
    // H2：URL 覆盖时不得回退配置 token（避免配置 token 被发往任意 URL）。
    let token = match crate::api::catalog_policy::resolve_catalog_token(
        q.catalog_url.as_deref(),
        st.config().devmodel_catalog_url.as_deref(),
        q.catalog_token.as_deref(),
        st.config().devmodel_catalog_token.as_deref(),
    ) {
        Ok(token) => token,
        Err(message) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "catalog_invalid",
                message,
                json!({}),
            );
        }
    };
    let projection =
        match resolve_projection(q.projection.as_deref(), &st.config().devmodel_projection) {
            Ok(value) => value,
            Err(message) => {
                return error_json(
                    StatusCode::BAD_REQUEST,
                    "catalog_invalid",
                    message,
                    json!({}),
                )
            }
        };
    let managed = crate::model::platform::local_managed_ids(&st.lux).await;
    match crate::model::platform::fetch_catalog(&base, &projection, token, &managed).await {
        Ok(listing) => Json(listing).into_response(),
        Err(crate::model::platform::PlatformError::Invalid(msg)) => {
            error_json(StatusCode::BAD_REQUEST, "catalog_invalid", msg, json!({}))
        }
        Err(crate::model::platform::PlatformError::Unreachable(msg)) => error_json(
            StatusCode::BAD_GATEWAY,
            "catalog_unreachable",
            msg,
            json!({}),
        ),
        Err(crate::model::platform::PlatformError::InvalidBody(msg)) => {
            error_json(StatusCode::BAD_GATEWAY, "platform_invalid", msg, json!({}))
        }
    }
}

/// `POST /api/v1/devmodel/pull` body（V2G-G7）。
#[cfg(feature = "lua-http")]
#[derive(Deserialize)]
pub struct PullBody {
    /// 平台基址（缺省用配置）。
    pub catalog_url: Option<String>,
    /// 平台 Bearer token（缺省用配置）。
    pub catalog_token: Option<String>,
    /// 投影 `name@version`（缺省用配置 `devmodel_projection`）。
    pub projection: Option<String>,
    /// 指定型号（`<code>` 取最高已发布版本，或 `<code>@<rev>` 指定）；空 = 全量。
    #[serde(default)]
    pub models: Vec<String>,
    /// 透传平台 `include_retired`（缺省 false）。
    #[serde(default)]
    pub include_retired: bool,
}

/// `POST /api/v1/devmodel/pull`：从平台拉 bundle 并 `apply_bundle` 落库（V2G-G7）。
///
/// 复用入站 `sync/apply` 的全部校验（schema/哈希/幂等/只读闸）；拉取失败 → 502
/// `catalog_unreachable`，apply 冲突 → 与 `sync/apply` 同错误码。
#[cfg(feature = "lua-http")]
pub async fn pull(State(st): State<AppState>, Json(req): Json<PullBody>) -> Response {
    let base = req
        .catalog_url
        .clone()
        .or_else(|| st.config().devmodel_catalog_url.clone());
    let Some(base) = base else {
        return error_json(
            StatusCode::BAD_REQUEST,
            "catalog_invalid",
            "缺少 catalog_url（body 或配置 devmodel_catalog_url）",
            json!({}),
        );
    };
    if let Err(message) = crate::api::catalog_policy::validate_catalog_url(&base) {
        return error_json(
            StatusCode::BAD_REQUEST,
            "catalog_invalid",
            message,
            json!({}),
        );
    }
    // H2：URL 覆盖时不得回退配置 token（避免配置 token 被发往任意 URL）。
    let token = match crate::api::catalog_policy::resolve_catalog_token(
        req.catalog_url.as_deref(),
        st.config().devmodel_catalog_url.as_deref(),
        req.catalog_token.as_deref(),
        st.config().devmodel_catalog_token.as_deref(),
    ) {
        Ok(token) => token,
        Err(message) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "catalog_invalid",
                message,
                json!({}),
            );
        }
    };
    let projection =
        match resolve_projection(req.projection.as_deref(), &st.config().devmodel_projection) {
            Ok(value) => value,
            Err(message) => {
                return error_json(
                    StatusCode::BAD_REQUEST,
                    "catalog_invalid",
                    message,
                    json!({}),
                )
            }
        };
    let bundle = match crate::model::platform::fetch_bundle(
        &base,
        &projection,
        &req.models,
        req.include_retired,
        token,
    )
    .await
    {
        Ok(b) => b,
        Err(crate::model::platform::PlatformError::Invalid(msg)) => {
            return error_json(StatusCode::BAD_REQUEST, "catalog_invalid", msg, json!({}))
        }
        Err(crate::model::platform::PlatformError::Unreachable(msg)) => {
            return error_json(
                StatusCode::BAD_GATEWAY,
                "catalog_unreachable",
                msg,
                json!({}),
            )
        }
        Err(crate::model::platform::PlatformError::InvalidBody(msg)) => {
            return error_json(StatusCode::BAD_GATEWAY, "platform_invalid", msg, json!({}))
        }
    };
    match crate::model::sync::apply_bundle(&st.lux, &bundle).await {
        Ok(report) => Json(json!({
            "applied": report.applied,
            "skipped": report.skipped,
            "conflicts": [],
        }))
        .into_response(),
        Err(e) => map_error(e),
    }
}

#[cfg(feature = "lua-http")]
use axum::extract::Query;

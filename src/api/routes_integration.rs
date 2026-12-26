//! 外部集成 REST（V2B-11，设计标准 §6.5.3）：注册表 / 详情 / 配置 / 动作 / 日志 / 面板。
//!
//! P0 只读阶段：`GET` 五端点可用；`PUT config` 与 `POST actions/{action}` 在校验
//! 集成存在后统一返回 **501 `not_implemented`**（写路径随 RPX P1 / vnt2 ADR 落地）。
//! 全部默认 JWT 保护；错误统一 `{error:{code,message,...}}` 信封。

use crate::api::{error_json, AppState};
use crate::integration::{self, IntegrationError};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

/// 构造聚合上下文（integration 不依赖 api::AppState，由本层适配）。
fn ctx(st: &AppState) -> integration::Ctx<'_> {
    integration::Ctx {
        config: &st.config,
        hwid: st.hwid.as_ref(),
        lux: &st.lux,
        logs: &st.log_ringbuffer,
    }
}

fn map_error(error: IntegrationError) -> Response {
    match error {
        IntegrationError::NotFound(what) => error_json(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("{what} not found"),
            json!({}),
        ),
        IntegrationError::NotImplemented(what) => error_json(
            StatusCode::NOT_IMPLEMENTED,
            "not_implemented",
            format!("{what}：P0 只读阶段，写动作随 RPX P1 落地"),
            json!({}),
        ),
    }
}

/// `GET /api/v1/integrations` → `{integrations:[IntegrationStatus]}`。
pub async fn list(State(st): State<AppState>) -> Response {
    Json(json!({ "integrations": integration::list(&ctx(&st)).await })).into_response()
}

/// `GET /api/v1/integrations/{id}` → 清单 + 状态 + 脱敏配置。
pub async fn detail(State(st): State<AppState>, Path(id): Path<String>) -> Response {
    match integration::detail(&ctx(&st), &id).await {
        Ok(detail) => Json(detail).into_response(),
        Err(error) => map_error(error),
    }
}

/// `PUT /api/v1/integrations/{id}/config` → P0 只读阶段 501（校验 id 后）。
pub async fn put_config(
    State(st): State<AppState>,
    Path(id): Path<String>,
    _body: Option<Json<serde_json::Value>>,
) -> Response {
    let _ = &st;
    match integration::validate_write_target(&id) {
        Ok(_) => map_error(IntegrationError::NotImplemented("config write")),
        Err(error) => map_error(error),
    }
}

/// `POST /api/v1/integrations/{id}/actions/{action}` → P0 只读阶段 501（校验 id 后）。
pub async fn action(
    State(st): State<AppState>,
    Path((id, action)): Path<(String, String)>,
) -> Response {
    let _ = &st;
    match integration::validate_write_target(&id) {
        Ok(_) => error_json(
            StatusCode::NOT_IMPLEMENTED,
            "not_implemented",
            format!("action {action:?}：P0 只读阶段，写动作随 RPX P1 落地"),
            json!({ "id": id, "action": action }),
        ),
        Err(error) => map_error(error),
    }
}

/// `GET /api/v1/integrations/{id}/logs` query。
#[derive(Deserialize, Default)]
pub struct LogsQuery {
    /// 级别下限（与 `/logs/recent` 同阈值语义）。
    pub level: Option<String>,
    /// 消息关键字（大小写不敏感）。
    pub q: Option<String>,
    /// 条数上限（默认 200，上限 1000）。
    pub limit: Option<usize>,
}

/// `GET /api/v1/integrations/{id}/logs` → `{logs:[LogEntry]}`（按 `integration:<id>` 过滤）。
pub async fn logs(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<LogsQuery>,
) -> Response {
    match integration::logs(&ctx(&st), &id, q.level.as_deref(), q.q.as_deref(), q.limit) {
        Ok(logs) => Json(json!({ "logs": logs })).into_response(),
        Err(error) => map_error(error),
    }
}

/// `GET /api/v1/integrations/{id}/view/{panel}` → 面板数据（未知面板 404）。
pub async fn view(
    State(st): State<AppState>,
    Path((id, panel)): Path<(String, String)>,
) -> Response {
    match integration::view(&ctx(&st), &id, &panel).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => map_error(error),
    }
}

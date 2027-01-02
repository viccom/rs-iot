//! 外部集成 REST（V2B-11，设计标准 §6.5.3）：注册表 / 详情 / 配置 / 动作 / 日志 / 面板。
//!
//! P1：`GET` 五端点 + `PUT config` / `POST actions/{action}` 委托 provider；未实现写路径的
//! provider（vnt2 等 P0 只读）由 trait 缺省返回 **501 `not_implemented`**。动作 id 先按
//! manifest 校验（未知 → 404）；业务拒绝 / 上游失败走 `Rejected{status,code}`。
//! 全部默认 JWT 保护；错误统一 `{error:{code,message,...}}` 信封；动作与配置写入落审计日志。

use crate::api::{error_json, AppState};
use crate::integration::{self, IntegrationError};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Extension;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

/// 构造聚合上下文（integration 不依赖 api::AppState，由本层适配）。
fn ctx(st: &AppState) -> integration::Ctx<'_> {
    integration::Ctx {
        config: st.config(),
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
            format!("{what}：该集成未实现写路径"),
            json!({}),
        ),
        IntegrationError::Rejected {
            status,
            code,
            message,
            details,
        } => error_json(
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            &code,
            message,
            details,
        ),
    }
}

/// 操作者（JWT 用户；AccessKey 直通无 AuthedUser → "accesskey"）。
fn operator(auth: &Option<Extension<crate::api::auth::AuthedUser>>) -> String {
    auth.as_ref()
        .map(|a| a.user_id.clone())
        .unwrap_or_else(|| "accesskey".into())
}

/// 发布 `integration` SSE 帧（V2B-11）：动作完成 / 配置写入。
///
/// 无订阅者时 publish 静默（EventBus 语义）；失败也发帧（`ok=false` + 错误码），
/// 前端集成卡片据此即时刷新徽标，不必等下轮轮询。
fn publish_event(
    st: &AppState,
    id: &str,
    kind: &'static str,
    action: Option<&str>,
    result: Option<&Result<Value, IntegrationError>>,
) {
    let (ok, error, summary) = match result {
        Some(Ok(value)) => (
            true,
            None,
            value
                .get("summary")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| "成功".into()),
        ),
        Some(Err(error)) => {
            let (code, message) = match error {
                IntegrationError::NotFound(what) => {
                    ("not_found".into(), format!("{what} not found"))
                }
                IntegrationError::NotImplemented(what) => (
                    "not_implemented".into(),
                    format!("{what}：该集成未实现写路径"),
                ),
                IntegrationError::Rejected { code, message, .. } => (code.clone(), message.clone()),
            };
            (false, Some(code), message)
        }
        None => (true, None, "已写入".into()),
    };
    // 兜底脱敏：token 形态串（secret: ref / 长随机串语义上不可能进 summary，
    // 但 provider 文案拼错时这层挡住凭据进 SSE）。
    let summary = if summary.contains("token=") || summary.len() > 500 {
        "（摘要省略）".into()
    } else {
        summary
    };
    st.event_bus
        .publish(crate::event_bus::EventPayload::Integration {
            id: id.to_string(),
            event: kind,
            action: action.map(str::to_string),
            ok,
            error,
            summary,
            ts: crate::event_bus::now_iso8601(),
        });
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

/// `PUT /api/v1/integrations/{id}/config` → 写配置 + secrets（write-only）；provider 缺省 501。
pub async fn put_config(
    State(st): State<AppState>,
    Path(id): Path<String>,
    auth: Option<Extension<crate::api::auth::AuthedUser>>,
    body: Option<Json<serde_json::Value>>,
) -> Response {
    let Some(provider) = integration::provider(&id) else {
        return map_error(IntegrationError::NotFound(id));
    };
    let body = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    // 串行化集成写路径（覆盖层 RMW / secret / 动作 / auto_start 不交错）。
    let _guard = crate::netop::mutation_guard().await;
    tracing::info!(
        target: crate::integration::AUDIT_TARGET,
        "[audit] integration={id} config write by={}",
        operator(&auth)
    );
    let result = provider.write_config(&ctx(&st), &body).await;
    publish_event(&st, &id, "config", None, Some(&result));
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => map_error(error),
    }
}

/// `POST /api/v1/integrations/{id}/actions/{action}` → 委托 provider（未知动作 404）。
pub async fn action(
    State(st): State<AppState>,
    Path((id, action)): Path<(String, String)>,
    auth: Option<Extension<crate::api::auth::AuthedUser>>,
) -> Response {
    if let Err(error) = integration::action_spec(&id, &action) {
        return map_error(error);
    }
    let Some(provider) = integration::provider(&id) else {
        return map_error(IntegrationError::NotFound(id));
    };
    // 串行化集成写路径（与 PUT config / auto_start 互斥）。
    let _guard = crate::netop::mutation_guard().await;
    tracing::info!(
        target: crate::integration::AUDIT_TARGET,
        "[audit] integration={id} action={action} by={}",
        operator(&auth)
    );
    let result = provider.run_action(&ctx(&st), &action).await;
    publish_event(&st, &id, "action", Some(&action), Some(&result));
    match result {
        Ok(value) => Json(value).into_response(),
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

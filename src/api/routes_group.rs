//! 用户组 + 全局 accesskey（lux Hash `groups` / string `accesskey`）。

use crate::api::AppState;
use crate::db::groups;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

/// 500 JSON 响应（审计 B1 写路径失败口径）。
fn internal_err(msg: &str) -> Response {
    (
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({"error": msg})),
    )
        .into_response()
}

pub async fn list(State(st): State<AppState>) -> Json<serde_json::Value> {
    Json(groups::list(&st.lux).await)
}

#[derive(Deserialize)]
pub struct MemberReq {
    pub user_id: String,
    pub group_id: String,
}

pub async fn add(State(st): State<AppState>, Json(req): Json<MemberReq>) -> Response {
    // 审计 B1：落库失败必须 5xx——原吞错谎报 ok（失败时组数据不变，用户以为已加入）。
    if let Err(e) = groups::add_member(&st.lux, &req.group_id, &req.user_id).await {
        tracing::warn!(
            "[routes_group] 加入组 {}/{} 失败: {e}",
            req.group_id,
            req.user_id
        );
        return internal_err("组落库失败");
    }
    Json(serde_json::json!({"status": "ok"})).into_response()
}

pub async fn remove(State(st): State<AppState>, Json(req): Json<MemberReq>) -> Response {
    if let Err(e) = groups::remove_member(&st.lux, &req.group_id, &req.user_id).await {
        tracing::warn!(
            "[routes_group] 移出组 {}/{} 失败: {e}",
            req.group_id,
            req.user_id
        );
        return internal_err("组落库失败");
    }
    Json(serde_json::json!({"status": "ok"})).into_response()
}

#[derive(Deserialize)]
pub struct AccessKeyReq {
    pub key: String,
}

pub async fn set_accesskey(State(st): State<AppState>, Json(req): Json<AccessKeyReq>) -> Response {
    // 审计 B1：accesskey 落库失败必须 5xx（原吞错谎报 ok）。
    if let Err(e) = groups::set_accesskey(&st.lux, &req.key).await {
        tracing::warn!("[routes_group] SET accesskey 失败: {e}");
        return internal_err("accesskey 落库失败");
    }
    Json(serde_json::json!({"status": "ok"})).into_response()
}

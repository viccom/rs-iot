//! 日志 ring buffer 快照 REST:取最近 N 条日志(结构化 JSON)。JWT 保护。
//!
//! `GET /api/v1/logs/recent?level=&target=&inst_id=&limit=` → `[LogEntry]`。
//! level=warn → error+warn(>= 给定级别);target=io_trace → 精确;limit 默认 200。
//!
//! `inst_id`(V2G-G2):按实例过滤,匹配 `fields.inst_id`(实例任务由 `instance.rs`
//! 的 `info_span!("plugin_instance", inst_id=..)` 注入)。同插件多实例共用 target,
//! 只能靠这个字段精分。过滤先于 limit,避免别的实例占满窗口导致漏条目。

use crate::api::AppState;
use axum::extract::{Query, State};
use axum::Json;
use serde::Deserialize;

/// query 参数(均可选)。
#[derive(Deserialize, Default)]
pub struct RecentQuery {
    /// 过滤级别(>= 给定,如 "warn" → error+warn)。
    pub level: Option<String>,
    /// 精确级别(V2B-17,如 "warn" → 仅 warn;与 `level` 同给时以本字段为准)。
    pub level_exact: Option<String>,
    /// 过滤 target(精确,如 "io_trace")。
    pub target: Option<String>,
    /// 过滤实例 ID(精确,匹配 `fields.inst_id`;空串视为不过滤)。
    pub inst_id: Option<String>,
    /// 返回条数(默认 200)。
    pub limit: Option<usize>,
}

/// `GET /api/v1/logs/recent`:取最近日志(过滤 + 限数)。
pub async fn recent(
    State(st): State<AppState>,
    Query(q): Query<RecentQuery>,
) -> Json<Vec<crate::log_ringbuffer::LogEntry>> {
    let limit = q.limit.unwrap_or(200);
    let entries = st.log_ringbuffer.query(
        crate::log_ringbuffer::LogQuery {
            level: q.level.as_deref(),
            level_exact: q.level_exact.as_deref(),
            target: q.target.as_deref(),
            inst_id: q.inst_id.as_deref().filter(|s| !s.is_empty()),
        },
        limit,
    );
    Json(entries)
}

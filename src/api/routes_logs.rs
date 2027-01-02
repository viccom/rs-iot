//! 日志 ring buffer 快照 REST:取最近 N 条日志(结构化 JSON)。JWT 保护。
//!
//! `GET /api/v1/logs/recent?level=&target=&inst_id=&limit=` → `[LogEntry]`。
//! level=warn → error+warn(>= 给定级别);target=io_trace → 精确;limit 默认 200。
//!
//! `inst_id`(V2G-G2):按实例过滤,匹配 `fields.inst_id`(实例任务由 `instance.rs`
//! 的 `info_span!("plugin_instance", inst_id=..)` 注入)。同插件多实例共用 target,
//! 只能靠这个字段精分。过滤先于 limit,避免别的实例占满窗口导致漏条目。

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::api::AppState;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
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

// ---------- 历史日志文件 tail（M3：远程 Agent 诊断早于 ring buffer 的问题） ----------

/// `GET /api/v1/logs/file` 查询参数。
#[derive(Deserialize, Default)]
pub struct FileTailQuery {
    /// 指定日期（`YYYY-MM-DD`）；缺省取 `log.dir` 下最新日志文件。
    pub date: Option<String>,
    /// 返回尾部行数（默认 200，夹到 [1, 2000]）。
    pub lines: Option<usize>,
}

/// tail 读取的最大字节窗口（8 MiB；大文件只读末尾，避免整文件读入内存）。
const MAX_TAIL_BYTES: u64 = 8 * 1024 * 1024;
/// `lines` 上限。
const MAX_TAIL_LINES: usize = 2000;

/// 取日志文件尾部 `max_lines` 行；返回 `(lines, truncated)`。
///
/// `truncated=true` 表示：文件超过 8 MiB 窗口，或总行数多于 `max_lines`。
fn tail_file_lines(path: &Path, max_lines: usize) -> std::io::Result<(Vec<String>, bool)> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let start = len.saturating_sub(MAX_TAIL_BYTES);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<&str> = text.lines().collect();
    if start > 0 && !lines.is_empty() {
        // 从文件中间开始读时首行可能是半行，丢弃。
        lines.remove(0);
    }
    let truncated = start > 0 || lines.len() > max_lines;
    let out: Vec<String> = lines
        .iter()
        .rev()
        .take(max_lines)
        .rev()
        .map(|line| line.to_string())
        .collect();
    Ok((out, truncated))
}

/// `log.dir` 下最新的日志文件（`rs-iot.log` 或 `rs-iot.log.YYYY-MM-DD`）。
fn latest_log_file(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(String, PathBuf)> = None;
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name != "rs-iot.log" && !name.starts_with("rs-iot.log.") {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if best.as_ref().is_none_or(|(current, _)| name > *current) {
            best = Some((name, path));
        }
    }
    best.map(|(_, path)| path)
}

/// `GET /api/v1/logs/file?date=&lines=`：读 `log.dir` 下日志文件尾部（默认最新文件）。
///
/// 远程 Agent 诊断早于 ring buffer 的问题用；JWT 保护；只允许 `log.dir` 下
/// `rs-iot.log*` 文件，日期严格 `YYYY-MM-DD`（无路径穿越）。
pub async fn file_tail(State(st): State<AppState>, Query(q): Query<FileTailQuery>) -> Response {
    let dir = st.config().log.dir.trim().to_string();
    if dir.is_empty() {
        return (StatusCode::BAD_REQUEST, "log.dir is not configured").into_response();
    }
    let dir_path = PathBuf::from(&dir);
    let path = match q.date.as_deref() {
        Some(date) => {
            if chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err() {
                return (StatusCode::BAD_REQUEST, "invalid date (expect YYYY-MM-DD)")
                    .into_response();
            }
            dir_path.join(format!("rs-iot.log.{date}"))
        }
        None => match latest_log_file(&dir_path) {
            Some(path) => path,
            None => {
                return (StatusCode::NOT_FOUND, "no log file under log.dir").into_response();
            }
        },
    };
    if !path.is_file() {
        return (StatusCode::NOT_FOUND, "log file not found").into_response();
    }
    let lines = q.lines.unwrap_or(200).clamp(1, MAX_TAIL_LINES);
    let read_path = path.clone();
    let result = tokio::task::spawn_blocking(move || tail_file_lines(&read_path, lines)).await;
    match result {
        Ok(Ok((lines, truncated))) => {
            let file = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            Json(serde_json::json!({
                "file": file,
                "lines": lines,
                "truncated": truncated,
            }))
            .into_response()
        }
        Ok(Err(error)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("read log: {error}"),
        )
            .into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("read task failed: {error}"),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod file_tail_tests {
    use super::{latest_log_file, tail_file_lines};

    #[test]
    fn tail_returns_last_lines_and_marks_truncated() {
        let dir = std::env::temp_dir().join(format!("rsiot-log-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("rs-iot.log.2026-12-28");
        let body: String = (1..=10).map(|i| format!("line-{i}\n")).collect();
        std::fs::write(&file, body).unwrap();
        let (lines, truncated) = tail_file_lines(&file, 3).unwrap();
        assert_eq!(lines, vec!["line-8", "line-9", "line-10"]);
        assert!(truncated);
        let (all, truncated) = tail_file_lines(&file, 100).unwrap();
        assert_eq!(all.len(), 10);
        assert!(!truncated);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn latest_log_file_picks_newest_date_and_ignores_other_files() {
        let dir = std::env::temp_dir().join(format!("rsiot-log-latest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("rs-iot.log.2026-12-27"), "old\n").unwrap();
        std::fs::write(dir.join("rs-iot.log.2026-12-28"), "new\n").unwrap();
        std::fs::write(dir.join("other.log"), "ignore\n").unwrap();
        let latest = latest_log_file(&dir).unwrap();
        assert_eq!(latest.file_name().unwrap(), "rs-iot.log.2026-12-28");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

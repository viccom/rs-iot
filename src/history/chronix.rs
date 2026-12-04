//! Chronix 嵌入过渡骨架（P1）。
//!
//! 本模块只在 `history-chronix` feature 下编译，与现有 `history`/tsink
//! 路径并存：它验证 `Chronix::open`、资源预算映射、幂等 close 能编入
//! rs-iot，但尚未接 pipeline/reader/writer。完整 P1 再把 `history` feature
//! 切到 Chronix，并删除 tsink 分支。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ::chronix::prelude::*;

use crate::config::HistoryConfig;
use crate::error::{RsIotError, TResult};
use crate::history::rows::{HistoryHandle, HistoryRow, HistoryStats, WriteErrorKind};
use crate::history::HistoryPoint;
use crate::types::SampleValue;

/// MiB 换算。
const MIB: usize = 1024 * 1024;
/// Chronix 的最低可用内存预算。
const MIN_MEMORY_MIB: usize = 64;
/// 一天秒数（retention 映射）。
const SECS_PER_DAY: u64 = 86_400;
/// writer 攒批窗口（与 fan-out 50ms 节奏对齐）。
const BATCH_WINDOW: Duration = Duration::from_millis(50);
/// 拒绝时间戳的时界窗。
const TS_BACKSTOP_BEFORE_MS: i64 = 7 * 24 * 3600 * 1000;
/// 拒绝未来时间戳的容忍窗。
const TS_BACKSTOP_AFTER_MS: i64 = 3600 * 1000;

/// Chronix 引擎骨架：持有打开后的数据库，close 幂等。
pub struct ChronixEngine {
    db: Arc<Chronix>,
    handle: Option<HistoryHandle>,
    writer_joins: Option<Vec<std::thread::JoinHandle<()>>>,
    writer_shutdown: Arc<AtomicBool>,
    stats: Arc<HistoryStats>,
    closed: AtomicBool,
}

impl std::fmt::Debug for ChronixEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChronixEngine")
            .field("closed", &self.closed.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl ChronixEngine {
    /// 按 rs-iot `[history]` 配置打开 Chronix。
    ///
    /// P1 只验证资源映射：内存 35/10/25/15/10、4 GiB 目标档之外的字段暂用
    /// 设计默认（c4/c4、5ms 组提交、query 8s、并行度 2）。完整配置键在
    /// P1 收口时补齐。
    ///
    /// # Errors
    ///
    /// 配置低于 64 MiB 预算、目录创建失败、Chronix 打开/锁失败时返回
    /// [`RsIotError::HistoryEngine`] 或 [`RsIotError::Config`]。
    pub fn open(cfg: &HistoryConfig) -> TResult<Self> {
        if cfg.memory_limit_mb < MIN_MEMORY_MIB {
            return Err(RsIotError::Config(format!(
                "[history] memory_limit_mb={} 低于 Chronix 最低 {MIN_MEMORY_MIB} MiB",
                cfg.memory_limit_mb
            )));
        }
        std::fs::create_dir_all(&cfg.data_dir)?;
        let mem = cfg.memory_limit_mb;
        let cardinality = if cfg.cardinality_limit == 0 {
            1_000_000
        } else {
            cfg.cardinality_limit
        };
        let retention = Duration::from_secs(cfg.retention_days.saturating_mul(SECS_PER_DAY));
        let config = ChronixConfig::builder()
            .data_dir(&cfg.data_dir)
            .max_memtable_memory(mem.saturating_mul(35) / 100 * MIB)
            .memtable_flush_threshold(mem.saturating_mul(10) / 100 * MIB)
            .segment_cache_size(mem.saturating_mul(25) / 100 * MIB)
            .per_query_memory_limit(mem.saturating_mul(15) / 100 * MIB)
            .max_query_result_bytes(mem.saturating_mul(10) / 100 * MIB)
            .max_series_cardinality(cardinality)
            .flush_concurrency(4)
            .compaction_concurrency(4)
            .shard_duration(Duration::from_secs(3_600))
            .retention(Some(retention))
            .wal_fsync_policy(if cfg.wal_sync_ms == 0 {
                FsyncPolicy::PerWrite
            } else {
                FsyncPolicy::PerBatch
            })
            .wal_max_file_size(cfg.wal_size_limit_mb.saturating_mul(MIB))
            .wal_group_commit_delay(Duration::ZERO)
            .maintenance_interval(Duration::from_secs(60))
            .query_timeout(Duration::from_secs(8))
            .parallelism(Parallelism::threads(2))
            .ooo_shard_tolerance(2)
            .build()
            .map_err(|e| RsIotError::HistoryEngine(e.to_string()))?;
        let db = Chronix::open(config).map_err(|e| RsIotError::HistoryEngine(e.to_string()))?;
        let db = Arc::new(db);
        let writer_shutdown = Arc::new(AtomicBool::new(false));
        let (handle, writer_joins) =
            spawn_chronix_writer(Arc::clone(&db), cfg, Arc::clone(&writer_shutdown))?;
        let stats = Arc::clone(&handle.stats);
        Ok(Self {
            db,
            handle: Some(handle),
            writer_joins: Some(writer_joins),
            writer_shutdown,
            stats,
            closed: AtomicBool::new(false),
        })
    }

    /// 只读数据库句柄；供后续 P1 reader/telemetry 接线。
    #[must_use]
    pub fn db(&self) -> &Chronix {
        &self.db
    }

    /// writer 发送句柄；`HostContext.history`/test 侧 fan-out 用。
    #[must_use]
    pub fn handle(&self) -> Option<HistoryHandle> {
        self.handle.clone()
    }

    /// 旁路计数（与现有 `HistoryHandle.stats` 同源）。
    #[must_use]
    pub fn stats(&self) -> &Arc<HistoryStats> {
        &self.stats
    }

    /// 幂等关闭：第一次调用执行 `Chronix::close`，之后 no-op。
    ///
    /// # Errors
    ///
    /// Chronix flush/WAL close 失败时返回 [`RsIotError::HistoryEngine`]。
    pub fn close(&mut self) -> TResult<()> {
        if self.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        self.writer_shutdown.store(true, Ordering::Release);
        self.handle = None;
        if let Some(joins) = self.writer_joins.take() {
            for join in joins {
                let _ = join.join();
            }
        }
        self.db
            .close()
            .map_err(|e| RsIotError::HistoryEngine(e.to_string()))
    }
}

/// 每个 series 的 lane / 死区 / 时间戳状态（跨批保持）。
#[derive(Debug, Clone, Copy)]
struct SeriesState {
    lane: Option<u8>,
    last_val: Option<f64>,
    last_ts: i64,
}

impl Default for SeriesState {
    fn default() -> Self {
        Self {
            lane: None,
            last_val: None,
            last_ts: i64::MIN,
        }
    }
}

fn lane_of(value: &SampleValue) -> u8 {
    match value {
        SampleValue::Float(_) => 0,
        SampleValue::Int(_) => 1,
        SampleValue::UInt(_) => 2,
        SampleValue::Bool(_) => 3,
        SampleValue::Str(_) => 4,
        SampleValue::Null => 5,
    }
}

fn numeric(value: &SampleValue) -> Option<f64> {
    match value {
        SampleValue::Float(v) => Some(*v),
        SampleValue::Int(v) => Some(*v as f64),
        SampleValue::UInt(v) => Some(*v as f64),
        SampleValue::Bool(_) | SampleValue::Str(_) | SampleValue::Null => None,
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 启动 N 个 Chronix writer 线程（系列亲和由 `HistoryHandle::send` 路由）。
fn spawn_chronix_writer(
    db: Arc<Chronix>,
    cfg: &HistoryConfig,
    shutdown: Arc<AtomicBool>,
) -> TResult<(HistoryHandle, Vec<std::thread::JoinHandle<()>>)> {
    let shards = cfg.writer_threads.max(1);
    let per_shard_cap = cfg.channel_capacity.div_ceil(shards).max(1);
    let batch_max = cfg.batch_max_rows.max(1);
    let stats = Arc::new(HistoryStats::default());
    let mut txs = Vec::with_capacity(shards);
    let mut rxs = Vec::with_capacity(shards);
    for _ in 0..shards {
        let (tx, rx) = tokio::sync::mpsc::channel(per_shard_cap);
        txs.push(tx);
        rxs.push(rx);
    }
    let mut joins = Vec::with_capacity(shards);
    for (i, rx) in rxs.into_iter().enumerate() {
        let db = Arc::clone(&db);
        let stats = Arc::clone(&stats);
        let writer_shutdown = Arc::clone(&shutdown);
        let spawned = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .name(format!("chronix-history-writer-{i}"))
            .spawn(move || writer_loop(db, stats, rx, batch_max, writer_shutdown));
        match spawned {
            Ok(join) => joins.push(join),
            Err(e) => {
                shutdown.store(true, Ordering::Release);
                drop(txs);
                for join in joins {
                    let _ = join.join();
                }
                return Err(RsIotError::HistoryEngine(format!(
                    "spawn chronix writer {i}: {e}"
                )));
            }
        }
    }
    Ok((HistoryHandle::new(txs, Arc::clone(&stats)), joins))
}

fn writer_loop(
    db: Arc<Chronix>,
    stats: Arc<HistoryStats>,
    mut rx: tokio::sync::mpsc::Receiver<HistoryRow>,
    batch_max: usize,
    shutdown: Arc<AtomicBool>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            tracing::error!(error = %e, "chronix history writer runtime build failed");
            return;
        }
    };
    let mut buf: Vec<HistoryRow> = Vec::with_capacity(batch_max);
    let mut state: HashMap<(String, String), SeriesState> = HashMap::new();
    loop {
        if shutdown.load(Ordering::Acquire) {
            drain_and_flush(&db, &stats, &mut rx, &mut buf, &mut state);
            break;
        }
        match rt.block_on(async { tokio::time::timeout(BATCH_WINDOW, rx.recv()).await }) {
            Ok(Some(row)) => {
                push_dedup(&mut buf, row);
                if buf.len() >= batch_max {
                    flush(&db, &stats, &mut buf, &mut state);
                }
            }
            Ok(None) => {
                drain_and_flush(&db, &stats, &mut rx, &mut buf, &mut state);
                break;
            }
            Err(_) => {
                if !buf.is_empty() {
                    flush(&db, &stats, &mut buf, &mut state);
                }
            }
        }
    }
}

fn drain_and_flush(
    db: &Chronix,
    stats: &HistoryStats,
    rx: &mut tokio::sync::mpsc::Receiver<HistoryRow>,
    buf: &mut Vec<HistoryRow>,
    state: &mut HashMap<(String, String), SeriesState>,
) {
    while let Ok(row) = rx.try_recv() {
        push_dedup(buf, row);
    }
    flush(db, stats, buf, state);
}

fn push_dedup(buf: &mut Vec<HistoryRow>, row: HistoryRow) {
    if let Some(existing) = buf
        .iter_mut()
        .find(|r| r.devid == row.devid && r.tag == row.tag && r.ts_ms == row.ts_ms)
    {
        existing.value = row.value;
        existing.deadband = row.deadband;
    } else {
        buf.push(row);
    }
}

fn flush(
    db: &Chronix,
    stats: &HistoryStats,
    buf: &mut Vec<HistoryRow>,
    state: &mut HashMap<(String, String), SeriesState>,
) {
    let now = now_ms();
    let mut accepted = Vec::with_capacity(buf.len());
    for row in buf.drain(..) {
        if row.ts_ms < now.saturating_sub(TS_BACKSTOP_BEFORE_MS)
            || row.ts_ms > now.saturating_add(TS_BACKSTOP_AFTER_MS)
        {
            stats.ts_rejected.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let key = (row.devid.clone(), row.tag.clone());
        let state = state.entry(key).or_default();
        let lane = lane_of(&row.value);
        if lane == 5 {
            stats.nonfinite_skipped.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if let Some(previous) = state.lane {
            if previous != lane {
                stats.lane_mismatch.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        } else {
            state.lane = Some(lane);
        }
        if let Some(v) = numeric(&row.value) {
            if !v.is_finite() {
                stats.nonfinite_skipped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if let Some(db) = row.deadband {
                stats.deadband_evaluated.fetch_add(1, Ordering::Relaxed);
                if state.last_val.is_some_and(|last| (v - last).abs() < db) {
                    stats.deadbanded.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
            }
        }
        if row.ts_ms == state.last_ts {
            stats.dup_ts_skipped.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if row.ts_ms < state.last_ts {
            stats.stale_ts_dropped.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        state.last_ts = row.ts_ms;
        if let Some(v) = numeric(&row.value) {
            state.last_val = Some(v);
        }
        accepted.push(row);
    }
    if accepted.is_empty() {
        return;
    }
    match insert_history_rows(db, &accepted) {
        Ok(n) => {
            stats.written.fetch_add(n as u64, Ordering::Relaxed);
            if n < accepted.len() {
                stats.record_error_rows(WriteErrorKind::Other, (accepted.len() - n) as u64);
            }
        }
        Err(e) => {
            stats.record_error_rows(WriteErrorKind::Other, accepted.len() as u64);
            tracing::warn!(error = %e, "chronix insert_history_rows failed (batch dropped)");
        }
    }
}

fn sql_ident(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn sql_str(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn timestamp_text_ms(ms: i64) -> Result<String, String> {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
        .map(|t| t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .ok_or_else(|| format!("timestamp out of range: {ms}ms"))
}

fn value_at(array: &dyn ::chronix::arrow::array::Array, row: usize) -> Result<SampleValue, String> {
    use ::chronix::arrow::array::{
        BooleanArray, Float64Array, Int64Array, StringArray, UInt64Array,
    };
    use ::chronix::arrow::datatypes::DataType;

    if array.is_null(row) {
        return Ok(SampleValue::Null);
    }
    match array.data_type() {
        DataType::Float64 => Ok(SampleValue::Float(
            array
                .as_any()
                .downcast_ref::<Float64Array>()
                .ok_or("Float64 downcast failed")?
                .value(row),
        )),
        DataType::Int64 => Ok(SampleValue::Int(
            array
                .as_any()
                .downcast_ref::<Int64Array>()
                .ok_or("Int64 downcast failed")?
                .value(row),
        )),
        DataType::UInt64 => Ok(SampleValue::UInt(
            array
                .as_any()
                .downcast_ref::<UInt64Array>()
                .ok_or("UInt64 downcast failed")?
                .value(row),
        )),
        DataType::Boolean => Ok(SampleValue::Bool(
            array
                .as_any()
                .downcast_ref::<BooleanArray>()
                .ok_or("Boolean downcast failed")?
                .value(row),
        )),
        DataType::Utf8 => Ok(SampleValue::Str(
            array
                .as_any()
                .downcast_ref::<StringArray>()
                .ok_or("Utf8 downcast failed")?
                .value(row)
                .to_string(),
        )),
        other => Err(format!("unsupported Arrow type: {other:?}")),
    }
}

/// raw 半开窗查询：`[start_ms, end_ms)`，返回按 `_time` 升序的 HistoryPoint。
///
/// 只做 P3 raw 路径的第一块：先 `db.schema(metric)`（不存在即空），再
/// `SELECT *` 并用实际 schema 找 `v_*` 非空列；downsample/stats 尚未实现。
///
/// # Errors
///
/// 非法时间/标识符或 Chronix SQL 错误返回可读错误串。
pub fn select_history_rows(
    db: &Chronix,
    hwid: &str,
    metric: &str,
    devid: &str,
    start_ms: i64,
    end_ms: i64,
    limit: usize,
) -> Result<Vec<HistoryPoint>, String> {
    if db.schema(metric).is_none() {
        return Ok(Vec::new());
    }
    let start = timestamp_text_ms(start_ms)?;
    let end = timestamp_text_ms(end_ms)?;
    let limit = limit.max(1);
    let sql = format!(
        "SELECT * FROM {} WHERE devid = {} AND hwid = {} \
         AND _time >= TIMESTAMP '{}' AND _time < TIMESTAMP '{}' \
         ORDER BY _time ASC LIMIT {}",
        sql_ident(metric),
        sql_str(devid),
        sql_str(hwid),
        start,
        end,
        limit
    );
    let batches = db.sql(&sql).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for batch in &batches {
        let time_index = batch
            .schema()
            .index_of("_time")
            .map_err(|e| e.to_string())?;
        let times = ::chronix::arrow::compute::cast(
            batch.column(time_index),
            &::chronix::arrow::datatypes::DataType::Int64,
        )
        .map_err(|e| e.to_string())?;
        let times = times
            .as_any()
            .downcast_ref::<::chronix::arrow::array::Int64Array>()
            .ok_or("_time is not Int64-compatible")?;
        let value_indexes: Vec<usize> = batch
            .schema()
            .fields()
            .iter()
            .enumerate()
            .filter(|(_, field)| field.name().starts_with("v_"))
            .map(|(index, _)| index)
            .collect();
        for row in 0..batch.num_rows() {
            let mut value = SampleValue::Null;
            for &index in &value_indexes {
                let candidate = value_at(batch.column(index).as_ref(), row)?;
                if !matches!(candidate, SampleValue::Null) {
                    value = candidate;
                    break;
                }
            }
            out.push(HistoryPoint {
                ts_ms: times.value(row) / 1_000_000,
                value,
            });
        }
    }
    Ok(out)
}

impl Drop for ChronixEngine {
    fn drop(&mut self) {
        if let Err(e) = self.close() {
            tracing::warn!(error = %e, "Chronix engine close on drop failed");
        }
    }
}

/// 将一批 rs-iot 历史行映射为 Chronix points 并写入。
///
/// 这是 P2 写路径的第一块：`metric=row.tag`，tags=`{devid,hwid}`，五字段
/// `v_f64/v_i64/v_u64/v_bool/v_str`，时间毫秒→纳秒 checked。死区/去重/lane
/// 状态机仍由现有 writer 负责，本函数只做最终类型映射；`SampleValue::Null`
/// 按无效值跳过。
///
/// # Errors
///
/// series 名非法、时间溢出、Chronix 拒批时返回可读错误串。
pub fn insert_history_rows(db: &Chronix, rows: &[HistoryRow]) -> Result<usize, String> {
    let mut points = Vec::with_capacity(rows.len());
    for row in rows {
        let fields = match &row.value {
            SampleValue::Float(v) => fields! { "v_f64" => *v },
            SampleValue::Int(v) => fields! { "v_i64" => *v },
            SampleValue::UInt(v) => fields! { "v_u64" => *v },
            SampleValue::Bool(v) => fields! { "v_bool" => *v },
            SampleValue::Str(v) => fields! { "v_str" => v.clone() },
            SampleValue::Null => continue,
        };
        let key = SeriesKey::new(
            &row.tag,
            tags! { "devid" => row.devid.as_str(), "hwid" => row.hwid.as_str() },
        )
        .map_err(|e| e.to_string())?;
        let ts_ns = row
            .ts_ms
            .checked_mul(1_000_000)
            .ok_or_else(|| format!("timestamp overflow: {}ms", row.ts_ms))?;
        points.push(Point::new(key, fields, ts_ns).map_err(|e| e.to_string())?);
    }
    let result = db.insert_batch(&points).map_err(|e| e.to_string())?;
    Ok(result.accepted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_and_closes_idempotently() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("rsiot-chronix-p1-{}-{stamp}", std::process::id()));
        let cfg = HistoryConfig {
            enabled: true,
            data_dir: dir.to_string_lossy().into_owned(),
            memory_limit_mb: 64,
            ..HistoryConfig::default()
        };
        let mut engine = ChronixEngine::open(&cfg).expect("Chronix must open at 64 MiB");
        assert!(engine.db().schema("probe").is_none());
        engine.close().expect("first close");
        engine.close().expect("second close is idempotent");
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn writes_typed_history_rows_and_reads_them_back() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "rsiot-chronix-p2-write-{}-{stamp}",
            std::process::id()
        ));
        let cfg = HistoryConfig {
            enabled: true,
            data_dir: dir.to_string_lossy().into_owned(),
            memory_limit_mb: 64,
            ..HistoryConfig::default()
        };
        let mut engine = ChronixEngine::open(&cfg).expect("Chronix must open at 64 MiB");
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_millis() as i64;
        let row = |offset: i64, value: SampleValue| HistoryRow {
            devid: "dev1".into(),
            hwid: "hw1".into(),
            tag: "probe".into(),
            ts_ms: now_ms - 1_000 + offset,
            value,
            deadband: None,
        };
        let rows = vec![
            row(0, SampleValue::Float(1.5)),
            row(1, SampleValue::Int(-2)),
            row(2, SampleValue::UInt(3)),
            row(3, SampleValue::Bool(true)),
            row(4, SampleValue::Str("ok".into())),
            row(5, SampleValue::Null),
        ];
        assert_eq!(insert_history_rows(engine.db(), &rows).expect("insert"), 5);
        let batches = engine
            .db()
            .sql("SELECT * FROM \"probe\"")
            .expect("SQL read");
        let total: usize = batches
            .iter()
            .map(::chronix::arrow::record_batch::RecordBatch::num_rows)
            .sum();
        assert_eq!(total, 5, "five typed rows, Null skipped");
        engine.close().expect("close");
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn writer_handle_persists_rows() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "rsiot-chronix-p2-handle-{}-{stamp}",
            std::process::id()
        ));
        let cfg = HistoryConfig {
            enabled: true,
            data_dir: dir.to_string_lossy().into_owned(),
            memory_limit_mb: 64,
            batch_max_rows: 16,
            ..HistoryConfig::default()
        };
        let mut engine = ChronixEngine::open(&cfg).expect("Chronix must open at 64 MiB");
        let handle = engine.handle().expect("writer handle");
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_millis() as i64;
        for i in 0..5 {
            handle
                .send(HistoryRow {
                    devid: "dev1".into(),
                    hwid: "hw1".into(),
                    tag: "probe".into(),
                    ts_ms: now_ms - 1_000 + i,
                    value: SampleValue::Float(i as f64),
                    deadband: None,
                })
                .expect("channel accepts row");
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let written = engine.stats().written.load(Ordering::Relaxed);
            // The table does not exist until the writer's first flush; a
            // missing table is a retry condition, not a failure.
            let rows: usize = engine
                .db()
                .sql("SELECT * FROM \"probe\"")
                .map(|batches| {
                    batches
                        .iter()
                        .map(::chronix::arrow::record_batch::RecordBatch::num_rows)
                        .sum()
                })
                .unwrap_or(0);
            if written >= 5 && rows >= 5 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "writer did not persist rows: written={written}, rows={rows}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let points = select_history_rows(
            engine.db(),
            "hw1",
            "probe",
            "dev1",
            now_ms - 2_000,
            now_ms + 1_000,
            10,
        )
        .expect("raw select");
        assert_eq!(points.len(), 5);
        assert!(points
            .iter()
            .all(|p| matches!(p.value, SampleValue::Float(_))));
        engine.close().expect("close");
        drop(handle);
        let _ = std::fs::remove_dir_all(dir);
    }
}

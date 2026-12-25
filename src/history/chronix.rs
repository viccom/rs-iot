//! Chronix 嵌入过渡骨架（P1）。
//!
//! 本模块是 `history` feature 的唯一引擎实现：负责 `Chronix::open`、资源预算
//! 映射、writer/reader/telemetry 接线与幂等 close。旧引擎分支已移除。

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ::chronix::prelude::*;

use crate::config::{HistoryCompactionStrategy, HistoryConfig};
use crate::error::{RsIotError, TResult};
use crate::history::rows::{HistoryHandle, HistoryRow, HistoryStats, WriteErrorKind};
use crate::history::{
    HistoryAgg, HistoryEngineStats, HistoryPoint, HistoryQuery, HistoryReader, HistoryTelemetry,
};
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

/// flush 阈值是否低于“每 measurement 一段 1 MiB”的 Tiny 层毕业线。
///
/// 空库（measurement_count=0）不告警；只做提示，不改变配置。
fn flush_threshold_below_tiny_floor(threshold_bytes: usize, measurement_count: usize) -> bool {
    measurement_count > 0 && threshold_bytes < measurement_count.saturating_mul(MIB)
}

/// Chronix 引擎骨架：持有打开后的数据库，close 幂等。
pub struct ChronixEngine {
    db: Arc<Chronix>,
    handle: Option<HistoryHandle>,
    writer_joins: Option<Vec<std::thread::JoinHandle<()>>>,
    writer_shutdown: Arc<AtomicBool>,
    stats: Arc<HistoryStats>,
    close_timeout_secs: u64,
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
    /// 资源映射：memtable 35%、flush 阈值 `flush_threshold_percent`（默认 10）、
    /// segment cache 25%、per-query 15%、result 10%；shard 默认随 retention
    /// 联动，`max_unflushed_age_secs` 独立于 maintenance 轮询。
    ///
    /// # Errors
    ///
    /// 配置低于 64 MiB 预算、目录创建失败、Chronix 打开/锁失败时返回
    /// [`RsIotError::HistoryEngine`] 或 [`RsIotError::Config`]。
    pub fn open(cfg: &HistoryConfig) -> TResult<Self> {
        let cfg = cfg.clone();
        let join = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .name("chronix-history-init".into())
            .spawn(move || Self::open_inner(&cfg))
            .map_err(|e| RsIotError::HistoryEngine(format!("spawn chronix init thread: {e}")))?;
        join.join()
            .map_err(|_| RsIotError::HistoryEngine("chronix init thread panicked".to_string()))?
    }

    /// D8：拒绝复用一个已有 tsink 布局的 data_dir。
    ///
    /// 只检查直属子项，避免把用户的其他目录误判为引擎数据。旧 tsink 数据
    /// 不做迁移；命中任一特征即让上层进入 `init_failed`，而不是让 Chronix
    /// 与旧文件混写。
    fn reject_legacy_tsink_layout(dir: &std::path::Path) -> TResult<()> {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(RsIotError::HistoryEngine(format!(
                    "read history data_dir {}: {error}",
                    dir.display()
                )));
            }
        };
        for entry in entries {
            let entry = entry.map_err(|error| {
                RsIotError::HistoryEngine(format!(
                    "read history data_dir {} entry: {error}",
                    dir.display()
                ))
            })?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if is_legacy_tsink_marker(&name) {
                return Err(RsIotError::HistoryEngine(
                    "history data_dir contains tsink data; set a new [history].data_dir or clear it (data is discarded by decision)"
                        .to_string(),
                ));
            }
        }
        Ok(())
    }

    fn open_inner(cfg: &HistoryConfig) -> TResult<Self> {
        cfg.validate().map_err(RsIotError::Config)?;
        if cfg.memory_limit_mb < MIN_MEMORY_MIB {
            return Err(RsIotError::Config(format!(
                "[history] memory_limit_mb={} 低于 Chronix 最低 {MIN_MEMORY_MIB} MiB",
                cfg.memory_limit_mb
            )));
        }
        Self::reject_legacy_tsink_layout(std::path::Path::new(&cfg.data_dir))?;
        std::fs::create_dir_all(&cfg.data_dir)?;
        let mem = cfg.memory_limit_mb;
        let cardinality = if cfg.cardinality_limit == 0 {
            1_000_000
        } else {
            cfg.cardinality_limit
        };
        let retention = Duration::from_secs(cfg.retention_days.saturating_mul(SECS_PER_DAY));
        let shard_duration_secs = cfg.effective_shard_duration_secs();
        let max_unflushed_age = (cfg.max_unflushed_age_secs > 0)
            .then(|| Duration::from_secs(cfg.max_unflushed_age_secs));
        if cfg.shard_duration_secs.is_some() {
            tracing::warn!(
                shard_duration_secs,
                retention_days = cfg.retention_days,
                "[history] shard_duration_secs 为显式配置，不随 retention 联动"
            );
        }
        let flush_threshold_bytes = mem.saturating_mul(cfg.flush_threshold_percent) / 100 * MIB;
        let config = ChronixConfig::builder()
            .data_dir(&cfg.data_dir)
            .max_memtable_memory(mem.saturating_mul(35) / 100 * MIB)
            .memtable_flush_threshold(flush_threshold_bytes)
            .row_group_size(cfg.row_group_size)
            .segment_cache_size(mem.saturating_mul(25) / 100 * MIB)
            .per_query_memory_limit(mem.saturating_mul(15) / 100 * MIB)
            .max_query_result_bytes(mem.saturating_mul(10) / 100 * MIB)
            .max_series_cardinality(cardinality)
            .enable_last_value_cache(true)
            .flush_concurrency(cfg.flush_concurrency)
            .compaction_concurrency(cfg.compaction_concurrency)
            .compaction_count_trigger(cfg.compaction_count_trigger)
            .compaction_strategy(match cfg.compaction_strategy {
                HistoryCompactionStrategy::Twcs => {
                    ::chronix::chronix_core::config::CompactionStrategy::Twcs
                }
                HistoryCompactionStrategy::SizeTiered => {
                    ::chronix::chronix_core::config::CompactionStrategy::SizeTiered
                }
                HistoryCompactionStrategy::Hybrid => {
                    ::chronix::chronix_core::config::CompactionStrategy::Hybrid
                }
            })
            .compaction_size_tier_threshold(cfg.compaction_size_tier_threshold)
            .compaction_max_input_bytes(cfg.compaction_max_input_bytes)
            .compaction_max_inflight_bytes(cfg.compaction_max_inflight_bytes)
            .maintenance_interval(Duration::from_secs(cfg.maintenance_interval_secs))
            .max_unflushed_age(max_unflushed_age)
            .compaction_pass_budget(Duration::from_secs(cfg.compaction_pass_budget_secs))
            .compaction_max_tasks_per_pass(cfg.compaction_max_tasks_per_pass)
            .shard_duration(Duration::from_secs(shard_duration_secs))
            .retention(Some(retention))
            .wal_fsync_policy(if cfg.wal_sync_ms == 0 {
                FsyncPolicy::PerWrite
            } else {
                FsyncPolicy::PerBatch
            })
            .wal_max_file_size(cfg.wal_size_limit_mb.saturating_mul(MIB))
            .wal_group_commit_delay(Duration::from_millis(cfg.wal_group_commit_delay_ms))
            .wal_group_sync_timeout(Duration::from_secs(cfg.effective_group_sync_timeout_secs()))
            .query_timeout(Duration::from_secs(cfg.query_timeout_secs))
            .max_active_queries(cfg.max_active_queries)
            .parallelism(Parallelism::threads(cfg.query_parallelism))
            .ooo_shard_tolerance(cfg.ooo_tolerance_shards)
            .build()
            .map_err(|e| RsIotError::HistoryEngine(e.to_string()))?;
        let db = Chronix::open(config).map_err(|e| RsIotError::HistoryEngine(e.to_string()))?;
        let measurement_count = db.schema_registry().measurement_count();
        if flush_threshold_below_tiny_floor(flush_threshold_bytes, measurement_count) {
            tracing::warn!(
                flush_threshold_bytes,
                tiny_floor_bytes = measurement_count.saturating_mul(MIB),
                measurement_count,
                "[history] memtable flush 阈值低于每 measurement 1 MiB；小 flush 会停留在 Tiny compaction 层"
            );
        }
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
            close_timeout_secs: cfg.close_timeout_secs,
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

    /// REST 读路径句柄：P3 raw/downsample 的 `HistoryReader` 实现。
    #[must_use]
    pub fn reader(&self, hwid: &str) -> Arc<dyn HistoryReader> {
        Arc::new(ChronixReader {
            db: Arc::clone(&self.db),
            hwid: hwid.to_string(),
        })
    }

    /// 过渡 telemetry：把 Chronix `statistics()` 映射到现有 `HistoryTelemetry`。
    #[must_use]
    pub fn telemetry(&self) -> Arc<dyn HistoryTelemetry> {
        Arc::new(ChronixTelemetry {
            db: Arc::clone(&self.db),
        })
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
            let (tx, rx) = std::sync::mpsc::channel();
            let spawned = std::thread::Builder::new()
                .name("chronix-history-close".into())
                .spawn(move || {
                    for join in joins {
                        let _ = join.join();
                    }
                    let _ = tx.send(());
                });
            match spawned {
                Ok(_) => {
                    if rx
                        .recv_timeout(Duration::from_secs(self.close_timeout_secs))
                        .is_err()
                    {
                        tracing::warn!(
                            timeout_secs = self.close_timeout_secs,
                            "[history] writer drain timed out; proceeding to Chronix close (WAL replay recovers ACKed batches)"
                        );
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "[history] writer drain watchdog spawn failed");
                }
            }
        }
        self.db
            .close()
            .map_err(|e| RsIotError::HistoryEngine(e.to_string()))
    }
}

struct ChronixTelemetry {
    db: Arc<Chronix>,
}

impl HistoryTelemetry for ChronixTelemetry {
    fn stats(&self) -> HistoryEngineStats {
        let s = self.db.statistics();
        HistoryEngineStats {
            series: s.series_count as u64,
            segments: s.segment_count as u64,
            measurements: s.measurement_count as u64,
            disk_usage_bytes: self.db.disk_usage_bytes(),
            wal_sequence: s.wal_sequence,
            tombstones: s.tombstone_count as u64,
            leased_segments: s.leased_segments as u64,
            memtable_bytes: s.memtable_memory_bytes as u64,
            interner_bytes: s.interner_memory_bytes as u64,
            wal_buffer_bytes: s.wal_buffer_bytes as u64,
            catalog_bytes: s.catalog_memory_bytes as u64,
            tag_index_bytes: s.tag_index_bytes as u64,
            blooms_bytes: s.blooms_bytes as u64,
            known_series_bytes: s.known_series_bytes as u64,
            max_segments_per_group: s.max_segments_per_group as u64,
            frozen_memtable_bytes: s.frozen_memtable_bytes as u64,
            active_queries: s.active_queries as u64,
            query_inflight_bytes: s.query_inflight_bytes as u64,
            compaction_inflight_bytes: s.compaction_inflight_bytes as u64,
            compaction_working_set_bytes: s.compaction_working_set_bytes as u64,
            flush_inflight_bytes: s.flush_inflight_bytes as u64,
            compaction_pending_tasks: s.compaction_pending_tasks as u64,
            compaction_deferred_tasks: s.compaction_deferred_tasks as u64,
            compaction_last_duration_ms: s.compaction_last_duration_ms,
            compaction_tasks_completed_total: s.compaction_tasks_completed_total,
            compaction_task_failures_total: s.compaction_task_failures_total,
            compaction_unmergeable_pairs: s.compaction_unmergeable_pairs as u64,
            compaction_refused_tasks_pending: s.compaction_refused_tasks_pending as u64,
            compaction_running: s.compaction_running,
            compaction_backpressure_active: s.compaction_backpressure_active,
        }
    }
}

/// `HistoryReader` 的 Chronix 实现（P3）：raw 与六聚合 downsample。
struct ChronixReader {
    db: Arc<Chronix>,
    hwid: String,
}

impl HistoryReader for ChronixReader {
    fn select(
        &self,
        metric: &str,
        devid: &str,
        q: &HistoryQuery,
    ) -> Result<Vec<HistoryPoint>, String> {
        if metric.contains('\0') {
            return Err("bad request: metric contains NUL".to_string());
        }
        if devid.contains('\0') {
            return Err("bad request: dev_id contains NUL".to_string());
        }
        if self.hwid.contains('\0') {
            return Err("bad request: hwid contains NUL".to_string());
        }
        match q.downsample {
            None => select_history_rows(
                &self.db, &self.hwid, metric, devid, q.start_ms, q.end_ms, q.limit,
            ),
            Some(_) => select_downsample_rows(&self.db, &self.hwid, metric, devid, q),
        }
    }

    fn last_value(&self, metric: &str, devid: &str) -> Result<Option<HistoryPoint>, String> {
        if metric.contains('\0') {
            return Err("bad request: metric contains NUL".to_string());
        }
        if devid.contains('\0') {
            return Err("bad request: dev_id contains NUL".to_string());
        }
        if self.hwid.contains('\0') {
            return Err("bad request: hwid contains NUL".to_string());
        }
        // Series identity is metric + the complete label set. `last_value`
        // takes a plain map, so every label the write path uses must be here;
        // a partial set would address a different (empty) series.
        let tags = BTreeMap::from([
            ("devid".to_string(), devid.to_string()),
            ("hwid".to_string(), self.hwid.clone()),
        ]);
        self.db
            .last_value(metric, &tags)
            .map_err(query_error)?
            .map(|point| point_to_history(&point))
            .transpose()
    }
}

/// Convert one Chronix point from `last_value` into the REST-facing type.
///
/// rs-iot writes exactly one `v_*` field per point, so the first value field is
/// the sample. `_start` is filtered by `value_fields()` and is never a sample.
fn point_to_history(point: &Point) -> Result<HistoryPoint, String> {
    // `v_quality` 与 `v_str` 同为 `v_` 前缀且字典序更靠前（BTreeMap 迭代），
    // 不排除的话字符串点的 last_value 会把质量串当成测量值。
    let mut value: Option<SampleValue> = None;
    let mut quality = None;
    for (field, field_value) in point.value_fields() {
        if field == "v_quality" {
            if let FieldValue::String(raw) = field_value {
                quality = decode_quality(raw).map(|q| encode_quality(&q));
            }
            continue;
        }
        if value.is_none() {
            value = Some(field_value_to_sample(field, field_value)?);
        }
    }
    let value = value.ok_or_else(|| {
        "history engine: last_value returned a point without value fields".to_string()
    })?;
    Ok(HistoryPoint {
        ts_ms: point.timestamp() / 1_000_000,
        value,
        quality,
    })
}

fn field_value_to_sample(field: &str, value: &FieldValue) -> Result<SampleValue, String> {
    match value {
        FieldValue::F64(v) => Ok(SampleValue::Float(*v)),
        FieldValue::I64(v) => Ok(SampleValue::Int(*v)),
        FieldValue::U64(v) => Ok(SampleValue::UInt(*v)),
        FieldValue::Bool(v) => Ok(SampleValue::Bool(*v)),
        FieldValue::String(v) => Ok(SampleValue::Str(v.clone())),
        other => Err(format!(
            "history engine: unsupported last_value field '{field}' type {}",
            other.type_name()
        )),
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
    let mut state: HashMap<String, HashMap<String, SeriesState>> = HashMap::new();
    let mut dedup: HashMap<String, HashMap<String, (i64, usize)>> = HashMap::new();
    loop {
        if shutdown.load(Ordering::Acquire) {
            drain_and_flush(&db, &stats, &mut rx, &mut buf, &mut state, &mut dedup);
            break;
        }
        match rt.block_on(async { tokio::time::timeout(BATCH_WINDOW, rx.recv()).await }) {
            Ok(Some(row)) => {
                push_dedup(&mut buf, &mut dedup, row);
                if buf.len() >= batch_max {
                    flush(&db, &stats, &mut buf, &mut state, &mut dedup);
                }
            }
            Ok(None) => {
                drain_and_flush(&db, &stats, &mut rx, &mut buf, &mut state, &mut dedup);
                break;
            }
            Err(_) => {
                if !buf.is_empty() {
                    flush(&db, &stats, &mut buf, &mut state, &mut dedup);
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
    state: &mut HashMap<String, HashMap<String, SeriesState>>,
    dedup: &mut HashMap<String, HashMap<String, (i64, usize)>>,
) {
    while let Ok(row) = rx.try_recv() {
        push_dedup(buf, dedup, row);
    }
    flush(db, stats, buf, state, dedup);
}

/// 批内追加 + 同 series 当前 ts 去重（后写胜出）。
///
/// 两级 `devid -> tag -> (ts_ms, buf index)` 索引把原来的线性 `find`
/// O(n²) 降为稳态 O(1)；仅批内首见 series 时构造 owned 键。索引只跟踪
/// 该 series 最新 ts；更旧 ts 由 flush 的 stale 路径丢弃（D-T3 迟到样本）。
fn push_dedup(
    buf: &mut Vec<HistoryRow>,
    dedup: &mut HashMap<String, HashMap<String, (i64, usize)>>,
    row: HistoryRow,
) {
    if let Some(slot) = dedup
        .get_mut(row.devid.as_str())
        .and_then(|inner| inner.get_mut(row.tag.as_str()))
    {
        if slot.0 == row.ts_ms {
            buf[slot.1].value = row.value;
            buf[slot.1].deadband = row.deadband;
        } else {
            *slot = (row.ts_ms, buf.len());
            buf.push(row);
        }
        return;
    }
    let index = buf.len();
    dedup
        .entry(row.devid.clone())
        .or_default()
        .entry(row.tag.clone())
        .or_insert((row.ts_ms, index));
    buf.push(row);
}

fn flush(
    db: &Chronix,
    stats: &HistoryStats,
    buf: &mut Vec<HistoryRow>,
    state: &mut HashMap<String, HashMap<String, SeriesState>>,
    dedup: &mut HashMap<String, HashMap<String, (i64, usize)>>,
) {
    // 索引只对当前 buf 有效；清空内层、保留外层容量。
    for inner in dedup.values_mut() {
        inner.clear();
    }
    let now = now_ms();
    let mut accepted = Vec::with_capacity(buf.len());
    for row in buf.drain(..) {
        if row.ts_ms < now.saturating_sub(TS_BACKSTOP_BEFORE_MS)
            || row.ts_ms > now.saturating_add(TS_BACKSTOP_AFTER_MS)
        {
            stats.ts_rejected.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let state = series_state(state, row.devid.as_str(), row.tag.as_str());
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
        Ok(outcome) => {
            stats
                .written
                .fetch_add(outcome.accepted as u64, Ordering::Relaxed);
            if outcome.ts_rejected > 0 {
                stats
                    .ts_rejected
                    .fetch_add(outcome.ts_rejected as u64, Ordering::Relaxed);
            }
            if outcome.stale_ts_dropped > 0 {
                stats
                    .stale_ts_dropped
                    .fetch_add(outcome.stale_ts_dropped as u64, Ordering::Relaxed);
            }
            if outcome.other_rejected > 0 {
                stats.record_error_rows(WriteErrorKind::Other, outcome.other_rejected as u64);
            }
            if let Some((kind, rows)) = outcome.backfill_error {
                stats.record_error_rows(kind, rows as u64);
            }
        }
        Err(e) => {
            stats.record_error_rows(classify_chronix_err(&e), accepted.len() as u64);
            tracing::warn!(error = %e, "chronix insert_history_rows failed (batch dropped)");
        }
    }
}

/// 两级 series 状态查找：稳态命中路径只借用 `&str`，不构造 owned 键；
/// `devid` / `tag` 仅在批生命周期内首见该 series 时各分配一次。
fn series_state<'a>(
    state: &'a mut HashMap<String, HashMap<String, SeriesState>>,
    devid: &str,
    tag: &str,
) -> &'a mut SeriesState {
    if state
        .get(devid)
        .is_some_and(|inner| inner.contains_key(tag))
    {
        return state
            .get_mut(devid)
            .and_then(|inner| inner.get_mut(tag))
            .expect("contains_key 已确认 series 存在");
    }
    state
        .entry(devid.to_owned())
        .or_default()
        .entry(tag.to_owned())
        .or_default()
}

fn sql_ident(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn sql_str(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn query_error(error: DbError) -> String {
    if matches!(error, DbError::QueryTimeout(_)) {
        "history query timeout".to_string()
    } else {
        error.to_string()
    }
}

static SQL_RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();

fn sql_runtime() -> &'static tokio::runtime::Runtime {
    SQL_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .expect("chronix reader sql runtime")
    })
}

/// `HistoryReader::select` 是同步 trait；用共享 multi-thread runtime 执行
/// `Chronix::sql_async`，避免 `Chronix::sql()` 的单 current-thread runtime
/// 串行化，也避免每个 reader 线程各建一个 runtime 造成线程过订阅。
fn run_sql(
    db: &Chronix,
    sql: &str,
) -> Result<Vec<::chronix::arrow::record_batch::RecordBatch>, DbError> {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
            // 同步 trait 在 async 测试/调用点内也能工作：让出当前 worker，
            // 用当前 runtime 执行 SQL（与 Chronix::sql 的多线程分支同语义）。
            return tokio::task::block_in_place(|| handle.block_on(db.sql_async(sql)));
        }
        // current-thread runtime 不能阻塞唯一 worker：移到独立线程执行。
        let db = db.clone();
        let sql = sql.to_owned();
        return std::thread::spawn(move || sql_runtime().block_on(db.sql_async(&sql)))
            .join()
            .map_err(|_| DbError::Internal("chronix reader sql thread panicked".into()))?;
    }
    sql_runtime().block_on(db.sql_async(sql))
}

fn timestamp_text_ms(ms: i64) -> Result<String, String> {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
        .map(|t| t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .ok_or_else(|| format!("timestamp out of range: {ms}ms"))
}

fn interval_literal(interval_ms: i64) -> String {
    let interval_ms = interval_ms.max(1);
    if interval_ms % 1_000 == 0 {
        format!("{}s", interval_ms / 1_000)
    } else {
        format!("{interval_ms}ms")
    }
}

fn downsample_columns(agg: HistoryAgg, fields: &[(String, ColumnType)]) -> Option<Vec<String>> {
    let numeric =
        |ty: ColumnType| matches!(ty, ColumnType::F64 | ColumnType::I64 | ColumnType::U64);
    let string = |ty: ColumnType| matches!(ty, ColumnType::String);
    match agg {
        HistoryAgg::Count => {
            if fields.is_empty() {
                return None;
            }
            let names: Vec<String> = fields
                .iter()
                .map(|(name, _)| format!("count({})", sql_ident(name)))
                .collect();
            Some(vec![format!("({}) AS value", names.join(" + "))])
        }
        HistoryAgg::Last => Some(
            fields
                .iter()
                .map(|(name, _)| format!("last({}, _time) AS last_{}", sql_ident(name), name))
                .collect(),
        ),
        HistoryAgg::Min | HistoryAgg::Max => {
            let func = if matches!(agg, HistoryAgg::Min) {
                "min"
            } else {
                "max"
            };
            let expressions: Vec<String> = fields
                .iter()
                .filter(|(_, ty)| numeric(*ty) || string(*ty))
                .map(|(name, _)| format!("{func}({}) AS {func}_{}", sql_ident(name), name))
                .collect();
            if expressions.is_empty() {
                None
            } else {
                Some(expressions)
            }
        }
        HistoryAgg::Sum | HistoryAgg::Avg => {
            let expressions: Vec<String> = fields
                .iter()
                .filter(|(_, ty)| numeric(*ty))
                .map(|(name, _)| {
                    let func = if matches!(agg, HistoryAgg::Sum) {
                        "sum"
                    } else {
                        "avg"
                    };
                    format!(
                        "{func}(CAST({} AS DOUBLE)) AS {func}_{}",
                        sql_ident(name),
                        name
                    )
                })
                .collect();
            if expressions.is_empty() {
                None
            } else {
                Some(expressions)
            }
        }
    }
}

/// 六聚合 downsample：`time_bucket(width, _time, 'UTC', origin=start)`。
///
/// 先按 schema 取实际字段列；`sum/avg` 仅数值字段，若 measurement 只有
/// Bool/Str 字段则返回 400 语义的 bad request 字符串。
pub fn select_downsample_rows(
    db: &Chronix,
    hwid: &str,
    metric: &str,
    devid: &str,
    q: &HistoryQuery,
) -> Result<Vec<HistoryPoint>, String> {
    let Some((interval_ms, agg)) = q.downsample else {
        return Err("downsample query missing interval/aggregation".to_string());
    };
    let start_ms = q.start_ms;
    let end_ms = q.end_ms;
    let limit = q.limit;
    let Some(schema) = db.schema(metric) else {
        return Ok(Vec::new());
    };
    let fields: Vec<(String, ColumnType)> = schema
        .columns()
        .iter()
        .filter(|column| column.role == ColumnRole::Field)
        // QLY-T-Q5：`v_quality` 是质量维度不是测量值，必须排除——
        // 否则 `min/max/count` 会对字符串列聚合（部分引擎可用、部分报错），
        // `count` 会把每个点多数一次。
        .filter(|column| column.name != "v_quality")
        .map(|column| (column.name.clone(), column.column_type))
        .collect();
    if fields.is_empty() {
        return Ok(Vec::new());
    }
    let has_numeric = fields
        .iter()
        .any(|(_, ty)| matches!(ty, ColumnType::F64 | ColumnType::I64 | ColumnType::U64));
    let has_nonnumeric = fields
        .iter()
        .any(|(_, ty)| !matches!(ty, ColumnType::F64 | ColumnType::I64 | ColumnType::U64));
    if matches!(agg, HistoryAgg::Sum | HistoryAgg::Avg) && !has_numeric && has_nonnumeric {
        return Err(format!(
            "bad request: {agg:?} requires a numeric field; measurement '{metric}' has none"
        ));
    }
    let Some(aggregates) = downsample_columns(agg, &fields) else {
        return Err(format!(
            "bad request: {agg:?} is not supported for measurement '{metric}'"
        ));
    };
    let start = timestamp_text_ms(start_ms)?;
    let end = timestamp_text_ms(end_ms)?;
    let sql = format!(
        "SELECT time_bucket('{}', _time, 'UTC', TIMESTAMP '{}') AS bucket, {} \
         FROM {} WHERE devid = {} AND hwid = {} \
         AND _time >= TIMESTAMP '{}' AND _time < TIMESTAMP '{}' \
         GROUP BY bucket ORDER BY bucket ASC LIMIT {}",
        interval_literal(interval_ms),
        start,
        aggregates.join(", "),
        sql_ident(metric),
        sql_str(devid),
        sql_str(hwid),
        start,
        end,
        limit.max(1)
    );
    let batches = run_sql(db, &sql).map_err(query_error)?;
    let mut out = Vec::new();
    for batch in &batches {
        let bucket_index = batch
            .schema()
            .index_of("bucket")
            .map_err(|e| e.to_string())?;
        let times = ::chronix::arrow::compute::cast(
            batch.column(bucket_index),
            &::chronix::arrow::datatypes::DataType::Int64,
        )
        .map_err(|e| e.to_string())?;
        let times = times
            .as_any()
            .downcast_ref::<::chronix::arrow::array::Int64Array>()
            .ok_or("bucket is not Int64-compatible")?;
        let value_indexes: Vec<usize> = (0..batch.num_columns())
            .filter(|&index| index != bucket_index)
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
            if matches!(agg, HistoryAgg::Count) {
                value = match value {
                    SampleValue::Int(v) => SampleValue::UInt(
                        u64::try_from(v)
                            .map_err(|_| format!("count returned a negative value: {v}"))?,
                    ),
                    SampleValue::UInt(v) => SampleValue::UInt(v),
                    SampleValue::Null => SampleValue::UInt(0),
                    other => return Err(format!("count returned non-integer value: {other:?}")),
                };
            }
            out.push(HistoryPoint {
                ts_ms: times.value(row) / 1_000_000,
                value,
                quality: None,
            });
        }
    }
    Ok(out)
}

/// 读 `v_quality` 列（`StringArray`）：null / 非串 → `Ok(None)`（视为 good）。
fn quality_at(
    array: &dyn ::chronix::arrow::array::Array,
    row: usize,
) -> Result<Option<crate::types::TagQuality>, String> {
    if array.is_null(row) {
        return Ok(None);
    }
    match array.data_type() {
        ::chronix::arrow::datatypes::DataType::Utf8 => {
            let a = array
                .as_any()
                .downcast_ref::<::chronix::arrow::array::StringArray>()
                .ok_or("StringArray downcast failed")?;
            Ok(decode_quality(a.value(row)))
        }
        other => Err(format!("v_quality column is not a string: {other}")),
    }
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
/// 只负责 raw 路径：先 `db.schema(metric)`（不存在即空），再 `SELECT *` 并用
/// 实际 schema 找 `v_*` 非空列。六聚合 downsample 见 [`select_downsample_rows`]，
/// 引擎遥测见 [`ChronixEngine::stats`]（由 `HistoryTelemetry` 转发）。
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
    let batches = run_sql(db, &sql).map_err(query_error)?;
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
        // QLY-T-Q5：`v_quality` 也带 `v_` 前缀，必须显式排除——否则它会被当成
        // "第一个非 Null 的 v_ 列"取走，历史值变成质量串（静默污染，且只在有
        // 坏质量行时出现）。质量从独立索引取。
        let quality_index = batch.schema().index_of("v_quality").ok();
        let value_indexes: Vec<usize> = batch
            .schema()
            .fields()
            .iter()
            .enumerate()
            .filter(|(index, field)| {
                field.name().starts_with("v_") && Some(*index) != quality_index
            })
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
            let quality = match quality_index {
                Some(index) => quality_at(batch.column(index).as_ref(), row)?,
                None => None,
            };
            out.push(HistoryPoint {
                ts_ms: times.value(row) / 1_000_000,
                value,
                quality: quality.map(|q| encode_quality(&q)),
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

/// 一批写入的结果：接受数 + partial insert 逐点拒收数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InsertOutcome {
    /// 实际接受的行数。
    pub accepted: usize,
    /// Chronix 逐点拒收的未来时间戳行数。
    pub ts_rejected: usize,
    /// 窗口外回填成功写入的行数已在 `accepted`；此字段保留为 0。
    /// 回填整体失败不再计入这里，见 `backfill_error`。
    pub stale_ts_dropped: usize,
    /// 其余逐点拒收行数。
    pub other_rejected: usize,
    /// 回填子集整体写入失败：错误类别 + 受影响行数。主批已成功落 WAL，
    /// 故不作为整批 `Err` 返回；但也不能记成 `stale_ts_dropped`——那会
    /// 把 WAL 毒化/库已关闭/磁盘满伪装成"按策略丢弃的过期数据"（R1）。
    pub backfill_error: Option<(WriteErrorKind, usize)>,
}

impl InsertOutcome {
    /// 逐点拒收总数。
    #[must_use]
    pub fn rejected(&self) -> usize {
        self.ts_rejected + self.stale_ts_dropped + self.other_rejected
    }
}

/// `v_quality` 的紧凑编码：`good` / `uncertain` / `bad` / `bad:BadTimeout`。
///
/// 用冒号分隔原因；原因本身不含冒号（OPC UA 状态名、`NoValue` 等都是标识符样式），
/// 解码按**首个冒号**切分即可，即使将来原因含冒号也不丢前缀。
fn encode_quality(q: &crate::types::TagQuality) -> String {
    match &q.reason {
        Some(r) => format!("{}:{r}", q.q.as_str()),
        None => q.q.as_str().to_string(),
    }
}

/// `v_quality` 解码（[`encode_quality`] 的逆）：非法/空 → `None`（视为 good）。
fn decode_quality(raw: &str) -> Option<crate::types::TagQuality> {
    let (name, reason) = match raw.split_once(':') {
        Some((n, r)) => (n, Some(r.to_string())),
        None => (raw, None),
    };
    let q = match name {
        "good" => crate::types::Quality::Good,
        "uncertain" => crate::types::Quality::Uncertain,
        "bad" => crate::types::Quality::Bad,
        _ => return None,
    };
    Some(crate::types::TagQuality { q, reason })
}

/// 将一批 rs-iot 历史行映射为 Chronix points 并写入。
///
/// `metric=row.tag`，tags=`{devid,hwid}`，五字段
/// `v_f64/v_i64/v_u64/v_bool/v_str`，时间毫秒→纳秒 checked；Null 跳过。
///
/// # Errors
///
/// series 名非法、时间溢出、Chronix 拒批时返回 [`DbError`]。
pub fn insert_history_rows(db: &Chronix, rows: &[HistoryRow]) -> Result<InsertOutcome, DbError> {
    let mut points = Vec::with_capacity(rows.len());
    for row in rows {
        let mut fields = match &row.value {
            SampleValue::Float(v) => fields! { "v_f64" => *v },
            SampleValue::Int(v) => fields! { "v_i64" => *v },
            SampleValue::UInt(v) => fields! { "v_u64" => *v },
            SampleValue::Bool(v) => fields! { "v_bool" => *v },
            SampleValue::Str(v) => fields! { "v_str" => v.clone() },
            SampleValue::Null => continue,
        };
        // QLY-T-Q5：质量作为**独立第六字段列** `v_quality`（紧凑串
        // `good` / `uncertain` / `bad[:reason]`）。仅非 Good 才写——旧行该列为
        // null，读侧按 good；Good 不写列，避免为健康数据付存储与基数成本。
        // 注意：读侧 `select_history_rows` 必须排除本列（它按 `v_` 前缀取值）。
        if let Some(q) = row
            .quality
            .as_ref()
            .filter(|q| q.q != crate::types::Quality::Good)
        {
            fields.insert("v_quality".to_string(), encode_quality(q).into());
        }
        let key = SeriesKey::new(
            &row.tag,
            tags! { "devid" => row.devid.as_str(), "hwid" => row.hwid.as_str() },
        )?;
        let ts_ns = row.ts_ms.checked_mul(1_000_000).ok_or_else(|| {
            DbError::InvalidRequest(format!("timestamp overflow: {}ms", row.ts_ms))
        })?;
        points.push(Point::new(key, fields, ts_ns)?);
    }
    if points.is_empty() {
        return Ok(InsertOutcome::default());
    }

    let result = db.insert_batch(&points)?;
    let mut outcome = InsertOutcome {
        accepted: result.accepted,
        ..InsertOutcome::default()
    };
    let mut backfill = Vec::new();
    for (index, error) in result.rejected {
        match error {
            DbError::FutureTimestamp { .. } => outcome.ts_rejected += 1,
            DbError::Memtable(
                ::chronix::chronix_engine::memtable::MemtableError::ShardOutOfRange { .. },
            ) => backfill.push(points[index].clone()),
            _ => outcome.other_rejected += 1,
        }
    }
    if backfill.is_empty() {
        return Ok(outcome);
    }

    match db.backfill(&backfill) {
        Ok(result) => {
            outcome.accepted += result.accepted;
            for (_, error) in result.rejected {
                if matches!(error, DbError::FutureTimestamp { .. }) {
                    outcome.ts_rejected += 1;
                } else {
                    outcome.other_rejected += 1;
                }
            }
        }
        Err(error) => {
            // A failed backfill is not "stale data we chose to drop": the
            // error can be a poisoned WAL, a closed database or a full disk,
            // and the points were never written. Reporting them under
            // `stale_ts_dropped` hid real storage failures behind a bucket
            // that means "expired by policy" (review item R1). Hand the
            // classified error back beside the main batch's real outcome.
            outcome.backfill_error = Some((classify_chronix_err(&error), backfill.len()));
            tracing::warn!(
                error = %error,
                rows = backfill.len(),
                "chronix backfill failed; points not written"
            );
        }
    }
    Ok(outcome)
}

/// Chronix 整批写失败 → rs-iot 五桶。逐点窗口拒收在
/// [`insert_history_rows`] 内单独处理，不会进入这里。
fn classify_chronix_err(error: &DbError) -> WriteErrorKind {
    use ::chronix::chronix_engine::memtable::MemtableError;

    match error {
        DbError::CardinalityExceeded { .. } | DbError::NamespaceQuotaExceeded { .. } => {
            WriteErrorKind::Cardinality
        }
        DbError::Closed => WriteErrorKind::Closed,
        DbError::Wal(_) | DbError::Io(_) | DbError::PersistentOverload { .. } => {
            WriteErrorKind::WalDisk
        }
        DbError::TransientOverload { .. }
        | DbError::Memtable(MemtableError::CapacityExceeded { .. }) => WriteErrorKind::MemoryBudget,
        _ => WriteErrorKind::Other,
    }
}

/// 旧 tsink 数据目录的直属特征名（D8）。
fn is_legacy_tsink_marker(name: &str) -> bool {
    name == ".tsink.lock"
        || (name.starts_with("wal-") && name.ends_with(".log"))
        || (name.starts_with("delta-") && name.ends_with(".bin"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config(label: &str) -> (HistoryConfig, std::path::PathBuf) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "rsiot-chronix-{label}-{}-{stamp}",
            std::process::id()
        ));
        let cfg = HistoryConfig {
            enabled: true,
            data_dir: dir.to_string_lossy().into_owned(),
            memory_limit_mb: 64,
            ..HistoryConfig::default()
        };
        (cfg, dir)
    }

    fn open_test_engine(
        label: &str,
        configure: impl FnOnce(&mut HistoryConfig),
    ) -> (ChronixEngine, std::path::PathBuf) {
        let (mut cfg, dir) = test_config(label);
        configure(&mut cfg);
        let engine = ChronixEngine::open(&cfg).expect("Chronix must open at 64 MiB");
        (engine, dir)
    }

    #[test]
    fn configured_row_group_size_is_forwarded_to_the_engine() {
        let (mut engine, dir) =
            open_test_engine("row-group-size", |cfg| cfg.row_group_size = 2_048);
        assert_eq!(engine.db.config().row_group_size, 2_048);
        engine.close().expect("close");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn sample(devid: &str, tag: &str, ts_ms: i64, value: SampleValue) -> HistoryRow {
        HistoryRow {
            devid: devid.into(),
            hwid: "hw1".into(),
            tag: tag.into(),
            ts_ms,
            value,
            deadband: None,
            quality: None,
        }
    }

    fn query(
        start_ms: i64,
        end_ms: i64,
        downsample: Option<(i64, HistoryAgg)>,
        limit: usize,
    ) -> HistoryQuery {
        HistoryQuery {
            start_ms,
            end_ms,
            downsample,
            limit,
        }
    }

    #[test]
    fn raw_window_is_half_open_and_limit_keeps_oldest() {
        let (mut engine, dir) = open_test_engine("raw-window", |_| {});
        let base = now_ms() - 20_000;
        for i in 0..5 {
            let out = insert_history_rows(
                engine.db(),
                &[sample(
                    "dev1",
                    "raw_window",
                    base + i * 1_000,
                    SampleValue::Float(i as f64),
                )],
            )
            .expect("insert raw row");
            assert_eq!(out.accepted, 1);
        }

        let window = select_history_rows(
            engine.db(),
            "hw1",
            "raw_window",
            "dev1",
            base + 1_000,
            base + 4_000,
            10,
        )
        .expect("half-open raw query");
        assert_eq!(window.len(), 3);
        assert_eq!(window[0].ts_ms, base + 1_000);
        assert_eq!(window[2].ts_ms, base + 3_000);

        let limited = select_history_rows(
            engine.db(),
            "hw1",
            "raw_window",
            "dev1",
            base,
            base + 5_000,
            2,
        )
        .expect("limited raw query");
        assert_eq!(limited.len(), 2);
        assert_eq!(limited[0].ts_ms, base);
        assert_eq!(limited[1].ts_ms, base + 1_000);

        engine.close().expect("close");
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn last_value_reads_flushed_data_cold_and_ignores_a_late_memtable_candidate() {
        let (cfg, dir) = test_config("last-value-cold");
        let base = now_ms() - 20_000;
        {
            let mut engine = ChronixEngine::open(&cfg).expect("open writer engine");
            insert_history_rows(
                engine.db(),
                &[
                    sample("dev1", "lv_cold", base, SampleValue::Float(1.0)),
                    sample("dev1", "lv_cold", base + 2_000, SampleValue::Float(3.0)),
                ],
            )
            .expect("insert flushed points");
            engine.db().flush().expect("flush to segment");
            engine.close().expect("close writer engine");
        }

        let mut engine = ChronixEngine::open(&cfg).expect("reopen cold engine");
        // The late point is older than the already-flushed newest point. A
        // memtable candidate alone is not the answer; the segment scan must win.
        insert_history_rows(
            engine.db(),
            &[sample(
                "dev1",
                "lv_cold",
                base + 1_000,
                SampleValue::Float(2.0),
            )],
        )
        .expect("insert late memtable point");
        let last = engine
            .reader("hw1")
            .last_value("lv_cold", "dev1")
            .expect("last_value")
            .expect("series exists");
        assert_eq!(last.ts_ms, base + 2_000);
        assert!(matches!(last.value, SampleValue::Float(v) if v == 3.0));

        engine.close().expect("close");
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn last_value_after_ranged_delete_returns_the_surviving_neighbour() {
        let (mut engine, dir) = open_test_engine("last-value-delete", |_| {});
        let base = now_ms() - 20_000;
        for i in 0..4 {
            insert_history_rows(
                engine.db(),
                &[sample(
                    "dev1",
                    "lv_delete",
                    base + i * 1_000,
                    SampleValue::Float(i as f64),
                )],
            )
            .expect("insert delete fixture");
        }
        engine.db().flush().expect("flush fixture");

        // Delete the two newest points. `last_value` must fall back to the
        // surviving older neighbour, not report None because the newest point
        // was tombstoned.
        let ns = |ms: i64| ms.checked_mul(1_000_000).expect("test ts fits ns");
        let req = engine
            .db()
            .delete_builder()
            .measurement("lv_delete")
            .tag("devid", "dev1")
            .tag("hwid", "hw1")
            .range(ns(base + 2_000), ns(base + 3_000))
            .build()
            .expect("build ranged delete");
        engine
            .db()
            .execute_delete(&req)
            .expect("execute ranged delete");

        let last = engine
            .reader("hw1")
            .last_value("lv_delete", "dev1")
            .expect("last_value after delete")
            .expect("an older point survives");
        assert_eq!(last.ts_ms, base + 1_000);
        assert!(matches!(last.value, SampleValue::Float(v) if v == 1.0));

        engine.close().expect("close");
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn last_value_preserves_every_value_type() {
        let (mut engine, dir) = open_test_engine("last-value-types", |_| {});
        let base = now_ms() - 10_000;
        let cases = [
            ("lv_f", SampleValue::Float(1.25)),
            ("lv_i", SampleValue::Int(-7)),
            ("lv_u", SampleValue::UInt(9)),
            ("lv_b", SampleValue::Bool(true)),
            ("lv_s", SampleValue::Str("x".into())),
        ];
        for (metric, value) in &cases {
            insert_history_rows(engine.db(), &[sample("dev1", metric, base, value.clone())])
                .expect("insert typed point");
        }

        let reader = engine.reader("hw1");
        for (metric, want) in &cases {
            let got = reader
                .last_value(metric, "dev1")
                .expect("last_value typed")
                .expect("typed point exists");
            assert_eq!(got.ts_ms, base);
            assert_eq!(&got.value, want, "metric {metric}");
        }
        assert!(reader
            .last_value("lv_missing", "dev1")
            .expect("missing series is not an error")
            .is_none());

        engine.close().expect("close");
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn downsample_uses_start_origin_and_preserves_type_matrix() {
        let (mut engine, dir) = open_test_engine("downsample", |_| {});
        let start = now_ms() - 30_000;
        for (tag, values) in [
            (
                "f64m",
                vec![SampleValue::Float(1.0), SampleValue::Float(3.0)],
            ),
            ("i64m", vec![SampleValue::Int(10), SampleValue::Int(20)]),
            (
                "boolm",
                vec![SampleValue::Bool(false), SampleValue::Bool(true)],
            ),
            (
                "strm",
                vec![SampleValue::Str("b".into()), SampleValue::Str("a".into())],
            ),
        ] {
            for (i, value) in values.into_iter().enumerate() {
                insert_history_rows(
                    engine.db(),
                    &[sample("dev1", tag, start + i as i64 * 1_000, value)],
                )
                .expect("insert matrix row");
            }
        }

        let reader = engine.reader("hw1");
        let avg = reader
            .select(
                "f64m",
                "dev1",
                &query(start, start + 5_000, Some((5_000, HistoryAgg::Avg)), 10),
            )
            .expect("f64 avg");
        assert_eq!(avg.len(), 1);
        assert_eq!(avg[0].ts_ms, start, "bucket origin must be query start");
        assert!(matches!(avg[0].value, SampleValue::Float(v) if (v - 2.0).abs() < f64::EPSILON));

        let count = reader
            .select(
                "i64m",
                "dev1",
                &query(start, start + 5_000, Some((5_000, HistoryAgg::Count)), 10),
            )
            .expect("i64 count");
        assert!(matches!(count[0].value, SampleValue::UInt(2)));

        let last = reader
            .select(
                "boolm",
                "dev1",
                &query(start, start + 5_000, Some((5_000, HistoryAgg::Last)), 10),
            )
            .expect("bool last");
        assert!(matches!(last[0].value, SampleValue::Bool(true)));

        let error = reader
            .select(
                "boolm",
                "dev1",
                &query(start, start + 5_000, Some((5_000, HistoryAgg::Avg)), 10),
            )
            .expect_err("bool avg must be bad request");
        assert!(
            error.starts_with("bad request: "),
            "unexpected error: {error}"
        );

        let min = reader
            .select(
                "strm",
                "dev1",
                &query(start, start + 5_000, Some((5_000, HistoryAgg::Min)), 10),
            )
            .expect("str min");
        assert!(matches!(&min[0].value, SampleValue::Str(v) if v == "a"));

        engine.close().expect("close");
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// QLY-T-Q5 回归锁：含质量行与无质量行混合时，`v_quality` 不得被当成
    /// 测量值（`v_` 前缀枚举），也不得进入降采样聚合候选。
    #[test]
    fn mixed_quality_rows_round_trip_without_polluting_values() {
        use crate::types::{Quality, TagQuality};

        let (mut engine, dir) = open_test_engine("mixed-quality", |_| {});
        let base = now_ms() - 20_000;
        let good_first = sample("dev_q", "q_raw", base, SampleValue::Float(1.0));
        let mut bad = sample("dev_q", "q_raw", base + 1_000, SampleValue::Float(2.0));
        bad.quality = Some(TagQuality::with_reason(Quality::Bad, "BadTimeout"));
        let mut uncertain = sample("dev_q", "q_raw", base + 2_000, SampleValue::Float(3.0));
        uncertain.quality = Some(TagQuality::new(Quality::Uncertain));
        let good_after = sample("dev_q", "q_raw", base + 3_000, SampleValue::Float(4.0));
        let str_good = sample("dev_q", "q_str", base, SampleValue::Str("ok".into()));
        let mut str_bad = sample(
            "dev_q",
            "q_str",
            base + 1_000,
            SampleValue::Str("bad-value".into()),
        );
        str_bad.quality = Some(TagQuality::with_reason(Quality::Bad, "BadTimeout"));

        // 方向一：首行无质量（schema 无 v_quality）→ 坏质量行触发 schema 增长。
        insert_history_rows(engine.db(), &[good_first]).expect("good-first insert");
        insert_history_rows(engine.db(), &[bad, uncertain]).expect("quality rows insert");
        // 方向二：列已在 schema 中，但本行不写质量 → 读回 None 而非上一行残留。
        insert_history_rows(engine.db(), &[good_after]).expect("good-after insert");
        insert_history_rows(engine.db(), &[str_good]).expect("str good insert");
        insert_history_rows(engine.db(), &[str_bad]).expect("str bad insert");

        let reader = engine.reader("hw1");
        let rows = reader
            .select("q_raw", "dev_q", &query(base, base + 5_000, None, 10))
            .expect("mixed raw read");
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].value, SampleValue::Float(1.0));
        assert_eq!(rows[0].quality, None, "旧行/无质量行 = good");
        assert_eq!(
            rows[1].value,
            SampleValue::Float(2.0),
            "值不得被 v_quality 污染"
        );
        assert_eq!(rows[1].quality.as_deref(), Some("bad:BadTimeout"));
        assert_eq!(rows[2].value, SampleValue::Float(3.0));
        assert_eq!(rows[2].quality.as_deref(), Some("uncertain"));
        assert_eq!(rows[3].value, SampleValue::Float(4.0));
        assert_eq!(rows[3].quality, None, "无质量行不得沿用前一行质量");

        // 字符串 lane：`v_quality` 字典序在 `v_str` 之前——不排除就会把质量串当值。
        let str_rows = reader
            .select("q_str", "dev_q", &query(base, base + 5_000, None, 10))
            .expect("str raw read");
        assert_eq!(str_rows.len(), 2);
        assert_eq!(str_rows[0].value, SampleValue::Str("ok".into()));
        assert_eq!(str_rows[0].quality, None);
        assert_eq!(
            str_rows[1].value,
            SampleValue::Str("bad-value".into()),
            "字符串点值不得被 v_quality 污染"
        );
        assert_eq!(str_rows[1].quality.as_deref(), Some("bad:BadTimeout"));

        // 降采样：count 不得把 v_quality 列多数一次；avg 仍只算数值 lane。
        let count = reader
            .select(
                "q_raw",
                "dev_q",
                &query(base, base + 5_000, Some((5_000, HistoryAgg::Count)), 10),
            )
            .expect("mixed count");
        assert!(
            matches!(count[0].value, SampleValue::UInt(4)),
            "count must ignore v_quality, got {:?}",
            count[0].value
        );
        let avg = reader
            .select(
                "q_raw",
                "dev_q",
                &query(base, base + 5_000, Some((5_000, HistoryAgg::Avg)), 10),
            )
            .expect("mixed avg");
        assert!(
            matches!(avg[0].value, SampleValue::Float(v) if (v - 2.5).abs() < f64::EPSILON),
            "avg must only aggregate numeric lane, got {:?}",
            avg[0].value
        );
        assert_eq!(avg[0].quality, None, "聚合点不携带质量");

        engine.close().expect("close");
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// QLY-T-Q5 回归锁：`last_value` 同时存在 `v_quality` 与 `v_str` 时，
    /// `v_quality` 字典序在前——值仍须是样本字符串且质量正确回读。
    #[test]
    fn last_value_keeps_sample_when_quality_column_exists() {
        use crate::types::{Quality, TagQuality};

        let (mut engine, dir) = open_test_engine("last-value-quality", |_| {});
        let base = now_ms() - 10_000;
        let mut str_bad = sample("dev1", "lv_q_str", base, SampleValue::Str("ok".into()));
        str_bad.quality = Some(TagQuality::new(Quality::Bad));
        let mut f_bad = sample("dev1", "lv_q_f64", base, SampleValue::Float(7.5));
        f_bad.quality = Some(TagQuality::with_reason(Quality::Bad, "BadTimeout"));
        insert_history_rows(engine.db(), &[str_bad]).expect("insert str quality row");
        insert_history_rows(engine.db(), &[f_bad]).expect("insert f64 quality row");

        let reader = engine.reader("hw1");
        let str_got = reader
            .last_value("lv_q_str", "dev1")
            .expect("last_value str")
            .expect("str point exists");
        assert_eq!(str_got.value, SampleValue::Str("ok".into()));
        assert_eq!(str_got.quality.as_deref(), Some("bad"));
        let f_got = reader
            .last_value("lv_q_f64", "dev1")
            .expect("last_value f64")
            .expect("f64 point exists");
        assert_eq!(f_got.value, SampleValue::Float(7.5));
        assert_eq!(f_got.quality.as_deref(), Some("bad:BadTimeout"));

        engine.close().expect("close");
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schema_growth_and_missing_measurement_are_safe() {
        let (mut engine, dir) = open_test_engine("schema-growth", |_| {});
        let start = now_ms() - 10_000;
        insert_history_rows(
            engine.db(),
            &[sample("dev1", "growth", start, SampleValue::Float(1.5))],
        )
        .expect("first lane");
        insert_history_rows(
            engine.db(),
            &[sample(
                "dev1",
                "growth",
                start + 1_000,
                SampleValue::Bool(true),
            )],
        )
        .expect("new column");

        let raw = select_history_rows(
            engine.db(),
            "hw1",
            "growth",
            "dev1",
            start,
            start + 2_000,
            10,
        )
        .expect("raw after schema growth");
        assert_eq!(raw.len(), 2);
        assert!(matches!(raw[0].value, SampleValue::Float(_)));
        assert!(matches!(raw[1].value, SampleValue::Bool(true)));

        let count = engine
            .reader("hw1")
            .select(
                "growth",
                "dev1",
                &query(start, start + 2_000, Some((5_000, HistoryAgg::Count)), 10),
            )
            .expect("downsample after schema growth");
        assert!(matches!(count[0].value, SampleValue::UInt(2)));

        assert!(select_history_rows(
            engine.db(),
            "hw1",
            "does_not_exist",
            "dev1",
            start,
            start + 2_000,
            10,
        )
        .expect("missing measurement")
        .is_empty());
        assert!(engine
            .reader("hw1")
            .select(
                "does_not_exist",
                "dev1",
                &query(start, start + 2_000, Some((5_000, HistoryAgg::Count)), 10,),
            )
            .expect("missing measurement downsample")
            .is_empty());

        engine.close().expect("close");
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sql_escaping_keeps_injection_strings_literal() {
        assert_eq!(sql_ident("a\"b"), "\"a\"\"b\"");
        assert_eq!(sql_str("a'b"), "'a''b'");
        assert_eq!(sql_str("x'; DROP TABLE y; --"), "'x''; DROP TABLE y; --'");

        let (mut engine, dir) = open_test_engine("sql-injection", |_| {});
        let ts = now_ms() - 2_000;
        let devid = "dev' OR '1'='1";
        let metric = "inj\"x;--";
        insert_history_rows(
            engine.db(),
            &[sample(devid, metric, ts, SampleValue::Float(7.0))],
        )
        .expect("injection-shaped identifiers must be valid literal names");
        let rows = select_history_rows(
            engine.db(),
            "hw1",
            metric,
            devid,
            ts - 1_000,
            ts + 1_000,
            10,
        )
        .expect("escaped read");
        assert_eq!(rows.len(), 1);
        let rows = select_history_rows(
            engine.db(),
            "hw1",
            metric,
            "dev1",
            ts - 1_000,
            ts + 1_000,
            10,
        )
        .expect("other devid read");
        assert!(rows.is_empty());

        let nul = engine
            .reader("hw1")
            .select(
                "metric\0x",
                "dev1",
                &query(ts - 1_000, ts + 1_000, None, 10),
            )
            .expect_err("NUL must be a bad request");
        assert!(nul.starts_with("bad request: "), "unexpected error: {nul}");
        let nul_last = engine
            .reader("hw1")
            .last_value("metric\0x", "dev1")
            .expect_err("last_value NUL must be a bad request");
        assert!(
            nul_last.starts_with("bad request: "),
            "unexpected error: {nul_last}"
        );

        engine.close().expect("close");
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn partial_ooo_insert_backfills_and_future_timestamp_is_rejected() {
        let (mut engine, dir) = open_test_engine("backfill", |_| {});
        let now = now_ms();
        insert_history_rows(
            engine.db(),
            &[sample(
                "dev1",
                "backfill",
                now - 1_000,
                SampleValue::Float(1.0),
            )],
        )
        .expect("newest point");

        let old = now - 12 * 3_600_000;
        let outcome = insert_history_rows(
            engine.db(),
            &[sample("dev1", "backfill", old, SampleValue::Float(2.0))],
        )
        .expect("backfill path");
        assert_eq!(outcome.accepted, 1);
        assert_eq!(outcome.stale_ts_dropped, 0);

        let rows = select_history_rows(
            engine.db(),
            "hw1",
            "backfill",
            "dev1",
            old - 1_000,
            now + 1_000,
            10,
        )
        .expect("read backfilled point");
        assert_eq!(rows.len(), 2, "newest + backfilled point must both exist");

        let future = insert_history_rows(
            engine.db(),
            &[sample(
                "dev1",
                "backfill",
                now + 2 * 3_600_000,
                SampleValue::Float(3.0),
            )],
        )
        .expect("future point is a partial rejection, not a batch error");
        assert_eq!(future.accepted, 0);
        assert_eq!(future.ts_rejected, 1);
        assert_eq!(future.rejected(), 1);

        engine.close().expect("close");
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// R1：回填失败的错误分类必须映射到存储错误桶，而不是过期数据桶。
    ///
    /// `insert_history_rows` 把窗口外点路由到 `backfill`；`backfill` 走的是
    /// 与主批相同的 WAL 路径，所以它可能因 WAL 毒化、库已关闭或磁盘满而
    /// 失败。失败时结果通过 `InsertOutcome::backfill_error` 带回真实类别，
    /// 由 writer 按 `WriteErrorKind` 计入对应错误桶——不再记成
    /// `stale_ts_dropped`（那会掩盖真实存储故障）。
    #[test]
    fn a_failed_backfill_is_classified_as_a_storage_error() {
        // The classification the backfill path relies on, for every error a
        // WAL-backed insert can surface.
        assert_eq!(
            classify_chronix_err(&DbError::PersistentOverload {
                reason: "wal poisoned".into()
            }),
            WriteErrorKind::WalDisk
        );
        assert_eq!(
            classify_chronix_err(&DbError::Closed),
            WriteErrorKind::Closed
        );
        assert_eq!(
            classify_chronix_err(&DbError::TransientOverload {
                reason: "memtable full".into()
            }),
            WriteErrorKind::MemoryBudget
        );

        // And the outcome carries it as a distinct field: `stale_ts_dropped`
        // stays reserved for points dropped by policy.
        let outcome = InsertOutcome {
            accepted: 3,
            backfill_error: Some((WriteErrorKind::WalDisk, 2)),
            ..InsertOutcome::default()
        };
        assert_eq!(outcome.stale_ts_dropped, 0);
        assert_eq!(outcome.accepted, 3, "the main batch's outcome is preserved");
        assert_eq!(outcome.backfill_error, Some((WriteErrorKind::WalDisk, 2)));
        assert_eq!(
            outcome.rejected(),
            0,
            "rejected() counts per-point rejections; a failed backfill is reported separately"
        );
    }

    #[test]
    fn cardinality_and_error_classification() {
        let (mut engine, dir) = open_test_engine("cardinality", |cfg| {
            cfg.cardinality_limit = 1;
        });
        let ts = now_ms() - 2_000;
        insert_history_rows(
            engine.db(),
            &[sample("dev1", "card_a", ts, SampleValue::Float(1.0))],
        )
        .expect("first series");
        let error = insert_history_rows(
            engine.db(),
            &[sample("dev1", "card_b", ts + 1, SampleValue::Float(2.0))],
        )
        .expect_err("second series exceeds cardinality");
        assert!(matches!(error, DbError::CardinalityExceeded { .. }));
        assert_eq!(classify_chronix_err(&error), WriteErrorKind::Cardinality);
        assert_eq!(
            query_error(DbError::QueryTimeout(Duration::from_secs(1))),
            "history query timeout"
        );
        assert_eq!(
            classify_chronix_err(&DbError::Closed),
            WriteErrorKind::Closed
        );
        assert_eq!(
            classify_chronix_err(&DbError::TransientOverload {
                reason: "memtable".into()
            }),
            WriteErrorKind::MemoryBudget
        );
        assert_eq!(
            classify_chronix_err(&DbError::PersistentOverload {
                reason: "wal".into()
            }),
            WriteErrorKind::WalDisk
        );

        engine.close().expect("close");
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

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
            flush_concurrency: 2,
            compaction_concurrency: 2,
            query_parallelism: 1,
            ..HistoryConfig::default()
        };
        let mut engine = ChronixEngine::open(&cfg).expect("Chronix must open at 64 MiB");
        assert!(engine.db().schema("probe").is_none());
        let telemetry = engine.telemetry();
        let stats = telemetry.stats();
        assert_eq!(stats.series, 0);
        assert_eq!(stats.segments, 0);
        assert_eq!(stats.measurements, 0);
        engine.close().expect("first close");
        engine.close().expect("second close is idempotent");
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_legacy_tsink_layout_markers() {
        for marker in [".tsink.lock", "wal-000001.log", "delta-000001.bin"] {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock before epoch")
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "rsiot-chronix-legacy-{}-{stamp}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("create legacy fixture dir");
            std::fs::write(dir.join(marker), b"marker").expect("write legacy marker");
            let cfg = HistoryConfig {
                enabled: true,
                data_dir: dir.to_string_lossy().into_owned(),
                memory_limit_mb: 64,
                ..HistoryConfig::default()
            };
            match ChronixEngine::open(&cfg) {
                Ok(mut engine) => {
                    let _ = engine.close();
                    drop(engine);
                    let _ = std::fs::remove_dir_all(&dir);
                    panic!("legacy marker {marker} must be rejected before Chronix opens");
                }
                Err(error) => {
                    let text = error.to_string();
                    assert!(
                        text.contains("contains tsink data"),
                        "marker {marker} must produce the D8 error, got: {text}"
                    );
                }
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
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
            quality: None,
        };
        let rows = vec![
            row(0, SampleValue::Float(1.5)),
            row(1, SampleValue::Int(-2)),
            row(2, SampleValue::UInt(3)),
            row(3, SampleValue::Bool(true)),
            row(4, SampleValue::Str("ok".into())),
            row(5, SampleValue::Null),
        ];
        assert_eq!(
            insert_history_rows(engine.db(), &rows)
                .expect("insert")
                .accepted,
            5
        );
        let batches = engine
            .db()
            .sql("SELECT * FROM \"probe\"")
            .expect("SQL read");
        let total: usize = batches
            .iter()
            .map(::chronix::arrow::record_batch::RecordBatch::num_rows)
            .sum();
        assert_eq!(total, 5, "five typed rows, Null skipped");
        let stats = engine.telemetry().stats();
        assert_eq!(stats.series, 1);
        assert_eq!(stats.measurements, 1);
        assert!(stats.memtable_bytes > 0, "memtable accounting must be live");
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
                    quality: None,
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
        let downsampled = engine
            .reader("hw1")
            .select(
                "probe",
                "dev1",
                &HistoryQuery {
                    start_ms: now_ms - 2_000,
                    end_ms: now_ms + 1_000,
                    downsample: Some((60_000, HistoryAgg::Count)),
                    limit: 10,
                },
            )
            .expect("downsample");
        assert_eq!(downsampled.len(), 1);
        assert!(
            matches!(downsampled[0].value, SampleValue::UInt(5)),
            "unexpected count: {:?}",
            downsampled[0].value
        );
        engine.close().expect("close");
        drop(handle);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn batch_dedup_is_indexed_and_keeps_current_ts_last_write() {
        let mut buf = Vec::new();
        let mut dedup = HashMap::new();
        push_dedup(
            &mut buf,
            &mut dedup,
            sample("dev1", "dedup", 100, SampleValue::Float(1.0)),
        );
        push_dedup(
            &mut buf,
            &mut dedup,
            sample("dev1", "dedup", 100, SampleValue::Float(2.0)),
        );
        assert_eq!(buf.len(), 1);
        assert!(matches!(buf[0].value, SampleValue::Float(v) if v == 2.0));

        push_dedup(
            &mut buf,
            &mut dedup,
            sample("dev1", "dedup", 200, SampleValue::Float(3.0)),
        );
        push_dedup(
            &mut buf,
            &mut dedup,
            sample("dev1", "dedup", 200, SampleValue::Float(4.0)),
        );
        assert_eq!(buf.len(), 2);
        assert!(matches!(buf[1].value, SampleValue::Float(v) if v == 4.0));
    }

    #[test]
    fn tiny_flush_floor_warning_uses_one_mib_per_measurement() {
        assert!(flush_threshold_below_tiny_floor(26 * MIB, 154));
        assert!(!flush_threshold_below_tiny_floor(154 * MIB, 154));
        assert!(!flush_threshold_below_tiny_floor(1, 0));
    }

    #[test]
    fn engine_receives_effective_shard_and_age_settings() {
        let (mut engine, dir) = open_test_engine("config-wiring", |cfg| {
            cfg.shard_duration_secs = Some(7_200);
            cfg.max_unflushed_age_secs = 0;
        });
        let config = engine.db().config();
        assert_eq!(config.shard_duration, Duration::from_secs(7_200));
        assert_eq!(config.max_unflushed_age, None, "0 必须映射为禁用");
        engine.close().expect("close");
        let _ = std::fs::remove_dir_all(dir);

        let (mut engine, dir) = open_test_engine("config-auto", |_| {});
        let config = engine.db().config();
        assert_eq!(config.shard_duration, Duration::from_secs(12 * 3_600));
        assert_eq!(config.max_unflushed_age, Some(Duration::from_secs(60)));
        engine.close().expect("close");
        let _ = std::fs::remove_dir_all(dir);
    }
}

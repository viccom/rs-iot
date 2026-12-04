//! Chronix 嵌入过渡骨架（P1）。
//!
//! 本模块只在 `history-chronix` feature 下编译，与现有 `history`/tsink
//! 路径并存：它验证 `Chronix::open`、资源预算映射、幂等 close 能编入
//! rs-iot，但尚未接 pipeline/reader/writer。完整 P1 再把 `history` feature
//! 切到 Chronix，并删除 tsink 分支。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ::chronix::prelude::*;

use crate::config::HistoryConfig;
use crate::error::{RsIotError, TResult};
use crate::history::rows::HistoryRow;
use crate::types::SampleValue;

/// MiB 换算。
const MIB: usize = 1024 * 1024;
/// Chronix 的最低可用内存预算。
const MIN_MEMORY_MIB: usize = 64;
/// 一天秒数（retention 映射）。
const SECS_PER_DAY: u64 = 86_400;

/// Chronix 引擎骨架：持有打开后的数据库，close 幂等。
pub struct ChronixEngine {
    db: Chronix,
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
        Ok(Self {
            db,
            closed: AtomicBool::new(false),
        })
    }

    /// 只读数据库句柄；供后续 P1 reader/telemetry 接线。
    #[must_use]
    pub fn db(&self) -> &Chronix {
        &self.db
    }

    /// 幂等关闭：第一次调用执行 `Chronix::close`，之后 no-op。
    ///
    /// # Errors
    ///
    /// Chronix flush/WAL close 失败时返回 [`RsIotError::HistoryEngine`]。
    pub fn close(&self) -> TResult<()> {
        if self.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        self.db
            .close()
            .map_err(|e| RsIotError::HistoryEngine(e.to_string()))
    }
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
        let engine = ChronixEngine::open(&cfg).expect("Chronix must open at 64 MiB");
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
        let engine = ChronixEngine::open(&cfg).expect("Chronix must open at 64 MiB");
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
}

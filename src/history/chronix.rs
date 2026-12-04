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
}

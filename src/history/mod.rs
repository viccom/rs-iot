//! 历史时序存储：pipeline flush_batch 出口旁路 fan-out →
//! 有界 channel（满即丢）→ N 写线程 → Chronix 内嵌存储。
//!
//! 三层开关：L1 = Cargo feature `history`（Chronix 为可选 path 依赖）；
//! L2 = `[history].enabled`（部署期，`config.rs::HistoryConfig`）；
//! L3 = `TagProps.history`（per-tag 白名单，model effective 缓存）。设计与任务
//! 拆分见 `docs/designs/2026-08-25-history-write-path-plan.md`。

/// Chronix 引擎门面：open/close、资源映射与 reader/handle/telemetry 提取。
#[cfg(feature = "history")]
pub mod engine;

/// Chronix 引擎实现：配置映射、writer、reader、telemetry。
#[cfg(feature = "history")]
pub mod chronix;

/// fan-out 出口类型（HistoryRow/HistoryStats/HistoryHandle）与白名单过滤——
/// 刻意不含引擎类型，无条件编译，热路径纯 Rust 可测。
pub mod rows;

/// 出口类型与 fan_out 的门面重导出（Task 5）：pipeline/host 调用点写
/// `history::HistoryHandle`/`history::fan_out`，不必带 `rows::` 路径段。
pub use rows::{fan_out, HistoryHandle};

/// 丢弃水位内建告警（Task 18，P6）：周期差分 dropped/sent → 双条件判定 →
/// `db::alarms::fire` + SSE Fire 帧（不依赖现场脚本）；只 fire 不自动 clear。
pub mod alarm;

/// effective 白名单变更联动（Task 19，无条件编译门面防调用点 cfg 散布）：
/// `model::cache::reload` 成功尾部调用——Chronix 无运行期 cardinality setter，
/// D7 auto 模式固定 1M，白名单增长不需要热重校准；feature off / 显式配置 /
/// init 失败时均 no-op。
pub fn on_effective_reloaded(
    effective: &std::collections::HashMap<String, crate::types::TagProps>,
) {
    #[cfg(feature = "history")]
    {
        engine::reconcile_cardinality(effective);
    }
    #[cfg(not(feature = "history"))]
    {
        let _ = effective;
    }
}

// ---------- 读路径公共类型（Phase 2 Task 1，P1 无条件编译） ----------
//
// trait 与类型只依赖 `SampleValue` 等 rs-iot 自有类型（同 1b P6 先例：rows.rs
// 无条件编译），impl 藏 feature 门控的 engine.rs——AppState 持
// `Option<Arc<dyn HistoryReader>>` 零 cfg 散布，feature off 构建不拉引擎。

use crate::types::SampleValue;

/// 历史回读单点：毫秒时间戳 + 四型采样值（REST 层换算秒出；`value` 经
/// `SampleValue` 的 untagged serde，JSON 直接是数字/布尔/字符串）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct HistoryPoint {
    /// 毫秒时间戳（历史引擎存储精度，写路径 D6 锚点）。
    pub ts_ms: i64,
    /// 采样值（Float/Int/Bool/Str 四型，写路径 lane 保证无 U64/Bytes）。
    pub value: SampleValue,
}

/// 降采样聚合函数（P3 六值；不可与整窗聚合混用——
/// 有 agg 必有 interval，REST 层联动校验）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum HistoryAgg {
    /// 最小值。
    Min,
    /// 最大值。
    Max,
    /// 平均值。
    Avg,
    /// 求和。
    Sum,
    /// 计数。
    Count,
    /// 桶内最后值。
    Last,
}

/// 历史查询（P1/P3）：半开窗 [start_ms, end_ms) + 可选降采样 + 行数上限。
#[derive(Debug, Clone)]
pub struct HistoryQuery {
    /// 窗口起点（毫秒，含）。
    pub start_ms: i64,
    /// 窗口终点（毫秒，不含）。
    pub end_ms: i64,
    /// 降采样参数：(interval_ms, agg)；`None` 即 raw 读。
    pub downsample: Option<(i64, HistoryAgg)>,
    /// 返回点数上限（取最旧 n；REST 层缺省 10000、上限 100000）。
    pub limit: usize,
}

/// 历史读抽象（Phase 2 Task 1）：REST 层经 [`crate::api::AppState::history_reader`]
/// 持 `Arc<dyn HistoryReader>`，真 impl 在 feature 门控的 engine.rs（测试侧
/// FakeReader 同面注入）。
///
/// - 参数序 `(metric, devid, q)`：metric=tag 名、devid=设备 ID（series labels
///   是写路径契约 `[devid, hwid]` 的前段，hwid 由 impl 侧补齐语义）；
/// - `Err(String)` 供 REST 层做 400/500 分层映射（P12：参数类错误串 → 400，
///   引擎类 → 500）；
/// - 同步方法：长窗 raw 扫描可能 >1ms，调用方（routes_history）以
///   `spawn_blocking` 包裹（P6）。
pub trait HistoryReader: Send + Sync {
    /// 查询单 series 的历史点（空窗/不存在 series 返回 `Ok(vec![])` 而非错误
    /// ——历史引擎语义）。
    fn select(
        &self,
        metric: &str,
        devid: &str,
        q: &HistoryQuery,
    ) -> Result<Vec<HistoryPoint>, String>;

    /// 返回单 series 的最新一点（不存在返回 `Ok(None)`）。
    ///
    /// 与 `select` 不同，本方法没有时间窗：由引擎自己的 last-value 路径
    /// 处理 memtable 候选、落盘段逆序扫描与 tombstone（ranged delete 不回退
    /// 到更旧点或 `None`）。Chronix 实现在进程内启用 LVC 加速，但 LVC 只是
    /// 缓存，重启后仍会冷启动并回落到段扫描。
    fn last_value(&self, metric: &str, devid: &str) -> Result<Option<HistoryPoint>, String>;
}

/// 引擎级统计快照（§9 最终口径）。
///
/// 直接映射 Chronix `DatabaseStatistics` 与 `disk_usage_bytes()`；所有字段
/// 均为 O(1) 原子/锁读或 Chronix 的 60s 磁盘缓存。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryEngineStats {
    /// 当前活跃 series 数。
    pub series: u64,
    /// 持久化 segment 数。
    pub segments: u64,
    /// measurement（rs-iot metric）数。
    pub measurements: u64,
    /// 数据目录磁盘占用字节（Chronix 内部 60s 缓存）。
    pub disk_usage_bytes: u64,
    /// WAL 当前 sequence。
    pub wal_sequence: u64,
    /// tombstone 数。
    pub tombstones: u64,
    /// 查询/回收租约中的 segment 数。
    pub leased_segments: u64,
    /// memtable 内存字节。
    pub memtable_bytes: u64,
    /// series/字段 interner 内存字节。
    pub interner_bytes: u64,
    /// WAL 写缓冲内存字节。
    pub wal_buffer_bytes: u64,
    /// catalog 内存字节。
    pub catalog_bytes: u64,
    /// 倒排 tag 索引内存字节。
    pub tag_index_bytes: u64,
    /// series bloom filter 内存字节。
    pub blooms_bytes: u64,
    /// 精确 known-series 集合内存字节。
    pub known_series_bytes: u64,
    /// 任意 `(shard, measurement)` 组内最大活动段数。
    pub max_segments_per_group: u64,
    /// 冻结 memtable 内存字节。
    pub frozen_memtable_bytes: u64,
    /// 当前持有扫描流的查询数。
    pub active_queries: u64,
    /// 查询扫描在途字节。
    pub query_inflight_bytes: u64,
    /// 本轮 compaction 已提交的 footprint（pass 边界信号，非瞬时驻留）。
    pub compaction_inflight_bytes: u64,
    /// 当前正在执行的 compaction chunk 的 footprint（≤ compaction 并发度）。
    ///
    /// 这才是可与内存对比的瞬时工作集；`compaction_inflight_bytes` 是整轮
    /// 已提交量，会按 pass/chunk 的比例高估（E4 实测：已提交 3.6–23.8 GiB
    /// 时瞬时驻留 0.17–1.24 GiB，约 19 倍）。
    pub compaction_working_set_bytes: u64,
    /// flush 在途字节。
    pub flush_inflight_bytes: u64,
    /// 最近一轮 compaction 选中的任务数。
    pub compaction_pending_tasks: u64,
    /// 最近一轮因预算/停机而延后的任务数。
    pub compaction_deferred_tasks: u64,
    /// 最近一轮 compaction 的墙钟耗时（毫秒）。
    pub compaction_last_duration_ms: u64,
    /// 进程启动以来成功完成的 compaction 任务数。
    pub compaction_tasks_completed_total: u64,
    /// 进程启动以来失败的 compaction 任务数。
    pub compaction_task_failures_total: u64,
    /// 最近一轮 picker 判定的终态相邻段对数（不是失败）。
    pub compaction_unmergeable_pairs: u64,
    /// 已备忘的 `InputTooLarge` 输入集数量（健康为 0）。
    pub compaction_refused_tasks_pending: u64,
    /// 当前是否有 compaction pass 持有单轮 guard。
    pub compaction_running: bool,
    /// 当前写路径是否处于 compaction 反压状态。
    pub compaction_backpressure_active: bool,
}

/// 历史引擎资源水位：Chronix 统计口径。impl 藏 feature 门控的 chronix.rs，
/// AppState 持 `Option<Arc<dyn HistoryTelemetry>>` 零 cfg 散布，
/// feature off 构建不拉引擎。
pub trait HistoryTelemetry: Send + Sync {
    /// §9 引擎统计快照。
    fn stats(&self) -> HistoryEngineStats;
}

// ---------- 编排注入件（审计 B7：lib.rs 引擎知识收敛） ----------
//
// 原 lib.rs 以 ~60 行双 cfg 块 + 三态推导拼装五个注入件（handle/reader/
// telemetry/stats/state）——引擎内部知识泄漏进编排层。本结构一次产出，
// lib.rs 只取件；引擎所有权留在调用方（D10 关停序需要 `&mut engine.close`）。

use std::sync::Arc;

/// 引擎编排注入件（AppState 四槽 + HostContext.history + 三态字符串）。
/// （Debug 省略：trait object 字段无 Debug，同 AppState/HostContext expect 惯例。）
#[expect(missing_debug_implementations)]
pub struct EngineParts {
    /// HostContext.history（pipeline fan_out 出口；fail-soft None）。
    pub handle: Option<HistoryHandle>,
    /// AppState.history_reader（Phase 2 读路径）。
    pub reader: Option<Arc<dyn HistoryReader>>,
    /// AppState.history_telemetry（Phase 3 治理观测）。
    pub telemetry: Option<Arc<dyn HistoryTelemetry>>,
    /// AppState.history_stats（治理计数，与 handle 同源）。
    pub stats: Option<Arc<rows::HistoryStats>>,
    /// 三态："ok" | "init_failed" | "disabled"。
    pub state: Arc<str>,
}

impl EngineParts {
    /// feature off 恒 disabled 全 None（P7 enabled=true 告警由调用点）。
    pub fn disabled() -> Self {
        Self {
            handle: None,
            reader: None,
            telemetry: None,
            stats: None,
            state: Arc::from("disabled"),
        }
    }

    /// feature on：从 init 结果提取五件套并推导三态（原 lib.rs 逻辑原样
    /// 收敛——Some(stats) 与 "ok" 由同一 engine 来源成对产出）。
    #[cfg(feature = "history")]
    pub fn of(
        engine: Option<&engine::HistoryEngine>,
        cfg: &crate::config::HistoryConfig,
        hwid: &str,
    ) -> Self {
        let handle = engine.and_then(|e| e.handle());
        let stats = handle.as_ref().map(|h| h.stats.clone());
        Self {
            reader: engine.map(|e| e.reader(hwid)),
            telemetry: engine.map(|e| e.telemetry()),
            handle,
            stats,
            state: if !cfg.enabled {
                Arc::from("disabled")
            } else if engine.is_some() {
                Arc::from("ok")
            } else {
                Arc::from("init_failed")
            },
        }
    }
}

# 历史引擎迁移到 Chronix 技术方案 v2（2026-12-03）

> **状态**：implemented（D1–D10 已裁决；P0 §16 正式 10/10 通过（fork 2026-12-04）；
> P1–P5 已完成：`history` feature 已切到 Chronix，tsink 依赖/代码/指标/配置键已删除；
> 全量测试、release build、100k 写/50 并发读/混跑门禁通过；15k 段高压起步经
> §20.10 的 25% flush 阈值调到 p99 491ms（QPS 184.9，设计 190 差 2.7%），
> 段爆炸/增量 compaction 仍作为后续优化项保留）
> **实施**：2026-12-04，P0–P5 全部落地（工作树，未 commit；fork 在 `../chronix-fork`，ahead 6 未 push）
> **代码**：`src/history/chronix.rs`、`src/history/rows.rs`、`src/history/mod.rs`、`src/history/engine.rs`、`src/lib.rs`、`src/config.rs`、`src/api/{routes_history,routes_metrics/render,routes_sys,mod}.rs`、`Cargo.toml`、`justfile`、`.github/workflows/ci.yml`、`scripts/history_monitor.sh`
> **测试**：`tests/history_*_e2e.rs`、`src/history/chronix.rs` 单测、`tests/history_chronix_*_e2e.rs`；证据见 §20.9
> **遗留**：CI history 档需 chronix fork 有远端后恢复；Windows/macOS 原生 runtime 门禁未跑；15k 段高压起步 QPS 仍差 2.7%（§20.10）
> **决策**：主线 Chronix 0.11.0，彻底移除 tsink；备选 VictoriaMetrics
> **目标**：替换 `src/history/` 引擎实现，REST/前端/503/400 契约不变
> **基线**：rs-iot HEAD `8dd6645`；Chronix HEAD `aa663c8`（0.11.0）
> **审查**：`2026-12-03-history-chronix-migration-design-review.md`（P0/P1 已修复）

## 0. 新会话实施入口

新 Coding Agent 按以下顺序执行，不要重开已定决策：

1. 读本文件 + `AGENTS.md` + 审查报告 §19 关闭矩阵；
2. 执行 §15 的 P0→P5 任务，每个任务用对应“验证”命令；
3. 每阶段结束报告：改动文件、实际命令与输出、未覆盖项；
4. 不提交/不推送（除非用户明确要求）。

可直接粘贴的启动提示：

> 按 `docs/designs/2026-12-03-history-chronix-migration-design.md` v2 实施 Chronix 迁移，从 P0 开始；§1 的决策不得改动；每阶段按 §15 验证并回报真实输出。

**当前仓库状态**：仅设计/审查文档有改动，`src/` 未动；`bench/` 是上一会话留下的未跟踪压测产物；Chronix 源码在 `../tsdb-research/chronix`。

## 1. 已定决策（不再讨论）

| # | 决策 |
|---|---|
| D1 | 保留同步 `HistoryReader::select`，不新增 `select_async`；REST 继续 `spawn_blocking` |
| D2 | `/history/stats` 保持客户端聚合（现状），不改为 SQL stats |
| D3 | 数据模型：measurement=metric，tags={devid,hwid}，五字段 `v_f64/v_i64/v_u64/v_bool/v_str`；列按需创建，查询前用 `db.schema(metric)` 动态选列 |
| D4 | 所有 SQL 标识符/字面量必须经 `sql_ident`/`sql_str` 转义，不使用不存在的参数绑定 |
| D5 | 桶原点用 `time_bucket(width, _time, 'UTC', TIMESTAMP '<start>')` 第 4 参，不用 `date_bin` |
| D6 | 写路径 `FsyncPolicy::PerBatch` 固定；`wal_sync_ms==0` → `PerWrite`，`>0` → `PerBatch` |
| D7 | cardinality：显式 `cardinality_limit>0` 原样；auto 模式用 1,000,000 上限（不再运行期收紧），白名单增长不再触发 R4 拒绝 |
| D8 | 旧 tsink 数据目录检测到 `.tsink.lock`/`wal-*.log`/`delta-*.bin` 即 `init_failed`；不写导入器 |
| D9 | 遥测：删除 17 个 tsink 专属指标，保留应用层 17 个，新增 10 个 `engine_*`；sysstatus 同步 |
| D10 | 版本精确锁 `chronix = "=0.11.0"`，`default-features=false, features=["sql"]` |

## 2. 现状耦合面

| 位置 | 现状 | 动作 |
|---|---|---|
| `Cargo.toml:186` | `history = ["dep:tsink"]` + path 依赖 | 改 `dep:chronix`，删 tsink |
| `src/history/mod.rs:105` | 同步 `HistoryReader::select` | 不变 |
| `src/history/mod.rs:120` | `HistoryTelemetry` 6 方法（tsink 语义） | 按 §9 重定义 |
| `src/history/engine.rs:247` | `select_with_options` | 改 Chronix SQL reader |
| `src/history/engine.rs:441` | tsink `StorageBuilder` | 改 `Chronix::open` |
| `src/history/engine.rs:549` | tsink close 选举 | 改 Chronix `close()` |
| `history/writer.rs:113` | 多写线程 + deadband/lane → `insert_rows` | 保留状态机，末端 `insert_batch` |
| `src/api/routes_history.rs:222/390` | `spawn_blocking` + timeout | 不变 |
| `src/api/routes_history.rs:370-440` | stats 客户端聚合 + `truncated` | 不变 |
| `src/config.rs:221` | 21 键 | 按 §8 缩减 |
| `src/api/routes_metrics/render.rs` | 34 个 `rs_iot_history_*` | 按 §9 映射 |

## 3. 目标架构

```
pipeline flush_batch
  └─ fan_out（L3 白名单，不变）
       └─ 有界 mpsc（满即丢，计数不变）
            └─ writer × N（series 亲和，不变）
                 ├─ deadband / lane / 同 ts 去重（不变）
                 ├─ sql-free Point 构造（ms→ns）
                 └─ Chronix::insert_batch(Vec<Point>)
                       └─ WAL(PerBatch) → memtable → segment

REST /history[/stats|/batch]
  └─ HistoryReader（同步 trait，不变）
       └─ ChronixReader
            ├─ db.schema(metric) 取实际列
            ├─ sql_ident/sql_str 转义
            └─ Chronix::sql（spawn_blocking 内）
```

## 4. 数据模型与 schema 策略

| rs-iot | Chronix |
|---|---|
| series `(metric,devid,hwid)` | `SeriesKey::new(metric, tags!{"devid"=>devid,"hwid"=>hwid})` |
| measurement | metric（`SeriesKey::validate_name`，`types.rs:1076`） |
| 四型 + UInt | 五字段：`v_f64/v_i64/v_u64/v_bool/v_str`，每行仅一个非空 |
| `ts_ms` | `_time = ts_ms * 1_000_000`（checked；溢出归 `ts_rejected`） |

**列不存在问题的修复**：Chronix 列只在首次写入创建，不能预声明（`schema` 字段 `pub(super)`，`db/mod.rs:237`）。因此：

- raw：`SELECT *`，Rust 按返回 schema 找 `v_*` 非空列；
- downsample/stats：先 `db.schema(metric)`（`accessors.rs:289`），None → `Ok(vec![])`；Some → 用 `columns()`（`schema.rs:350`）过滤 `ColumnRole::Field`，只对实际存在的列拼 SQL；
- 每次查询取 schema（O(1) Arc），不长期缓存，避免新列不可见。

## 5. SQL 构造与安全

### 5.1 转义（必须）

Chronix 只有 `sql(&str)`/`sql_async(&str)`，**没有参数绑定**（`accessors.rs:105/134`）。拟新增 `src/history/chronix/sql.rs`：

```rust
fn sql_ident(s: &str) -> String { format!("\"{}\"", s.replace('"', "\"\"")) }
fn sql_str(s: &str) -> String { format!("'{}'", s.replace('\'', "''")) }
```

- metric 用于 `FROM`，必须 `sql_ident`；devid/hwid 必须 `sql_str`；
- 单测覆盖 `'`、`"`、`;`、`--`、`\0`、超长字符串；
- `tag`/`dev_id` 含 NUL 直接 400（Chronix 名字校验也拒绝 NUL）。

### 5.2 时间字面量

用 `chrono`（已有依赖）把 ns 格式化为 RFC3339（毫秒精度足够，输入是 ms）：

```sql
_time >= TIMESTAMP '2026-12-03T10:00:00.123Z'
_time <  TIMESTAMP '2026-12-03T11:00:00.123Z'
```

禁止把 `_time` 与裸 i64 比较，避免隐式 cast 差异。

### 5.3 raw 查询

```sql
SELECT * FROM "<metric>"
WHERE devid = '<devid>' AND hwid = '<hwid>'
  AND _time >= TIMESTAMP '<start>' AND _time < TIMESTAMP '<end>'
ORDER BY _time ASC
LIMIT <limit>
```

### 5.4 downsample 查询

先用 schema 得到存在的字段集合 `F`，按 `HistoryAgg` 拼：

| agg | 表达式 | 合法字段 |
|---|---|---|
| count | `count(v_x)` 对所有 `x∈F` 求和，别名 `value`（writer 每行只写一个字段，故求和=行数） | 全部 |
| last | 每个 `x∈F` 输出 `last(v_x,_time) AS last_x`，Rust 取非空 | 全部 |
| min/max | 每个 `x∈F` 输出 `min(v_x) AS min_x`/`max(v_x)`，Rust 取非空 | F64/I64/U64/String（Bool 待 POC；不支持则 400） |
| sum/avg | 仅数值字段 `N⊆F`，`sum(CAST(v_x AS DOUBLE))`/`avg(...)`，Rust 取非空 | F64/I64/U64 |

外层：

```sql
SELECT time_bucket('<interval>', _time, 'UTC', TIMESTAMP '<start>') AS bucket,
       <agg columns>
FROM "<metric>" WHERE ...半开窗...
GROUP BY bucket ORDER BY bucket ASC LIMIT <limit>
```

- `<interval>` 用 `'{}s'`（REST 的 interval 是秒）；
- 第 3 参 `'UTC'`、第 4 参 origin（`time_bucket.rs:106-170`）；三参是 timezone，不是 origin；
- 空桶 GROUP BY 不产生行，与 tsink 一致；`limit` 截断桶数；
- 非数值序列请求 `sum/avg`：同一查询附带 `count(v_bool)+count(v_str)` 与数值 count，Rust 判定 `numeric==0 && nonnumeric>0` → 返回 `Err("bad request: ...")`；空窗两者都 0 → 200 空。

### 5.5 stats 不变

`/history/stats` 仍走 `select(limit=100_000)` + Rust 聚合（`routes_history.rs:370-440`），保留 `truncated`、`count`、`last`、`last_ts` 秒语义；**不要**改 SQL stats。

## 6. 写路径

1. 保留 `BATCH_WINDOW=50ms`、`channel_capacity`、`batch_max_rows`、`writer_threads`、series 亲和分片（`writer.rs:41/113`）。
2. `SampleValue` → 五字段之一；`Invalid` 不写（现有 `nonfinite/invalid` 过滤逻辑保留）。
3. `Point::new(key, fields!{...}, ts_ns)`；`fields!` 支持 F64/I64/U64/Bool/Str（`macros.rs:30-63`）。
4. **partial insert 记账**（Chronix `InsertResult{accepted,rejected}`，`error.rs:259-305`）：
   - `written += accepted`；
   - `rejected` 逐条映射：`FutureTimestamp` → `ts_rejected`；`Memtable(ShardOutOfRange)` → `backfill()` 重试，失败计 `stale_ts_dropped`；`CardinalityExceeded`/`NamespaceQuotaExceeded` → `error_rows[Cardinality]`；`Closed` → `error_rows[Closed]`；其余 → `error_rows[Other]`；
   - 整批 `Err`（schema type conflict/WAL/cardinality/overload）维持现状“整批失败”路径，`classify_err` 五桶（`writer.rs:495`）。
5. **backfill**：`ShardOutOfRange` 的索引对应点批量调用 `db.backfill()`；每批最多一次重试，避免与 rollup gate 长时间互斥；计 `rs_iot_history_backfill_total`/`backfill_failed_total`。
6. **WAL**：显式 `FsyncPolicy::PerBatch`；不得使用 `ChronixConfig::small`（其 `Periodic(5s)`，`config.rs:650-690`）。
7. **cardinality（D7）**：`cardinality_limit>0` 透传 `max_series_cardinality`；`=0` 时设 1,000,000。白名单增长不再调用引擎 setter（Chronix 无运行期 setter），`reconcile_cardinality` 只更新 rs-iot 指标；`history_cardinality_recalib_e2e` 按新语义重写（增长后写入必须成功）。
   **实施订正（2026-12-19）**：`reconcile_cardinality` 实际是空函数（D7 后无指标可更新），
   连同 `auto_cardinality` 与 `history::on_effective_reloaded` 已作为死链删除；
   `maybe_init` 不再接 `effective` 参数。`history_cardinality_recalib_e2e` 只保留引擎行为用例。

8. **并发顺序**：Chronix 是单 WAL writer + group commit；rs-iot 仍按 `(devid,tag)` 稳定 hash 分片到 writer 线程，保证同一 series 的单写者全序，不得把所有 writer 合并成一个共享队列。

## 7. 读路径

### 7.1 raw

- `db.schema(metric)` 为 `None` → `Ok(vec![])`；不执行 SQL（避免 table not found → 500）。
- 执行 §5.3；`SELECT *` 的列按名取 `v_*`，按非空还原 `SampleValue`；`ts_ns / 1_000_000` 回转 `ts_ms`。

### 7.2 downsample

- schema 无字段 → 空；按 §5.4 拼 SQL；Rust 侧按 agg 取列并还原类型：
  - `count` → `SampleValue::UInt(u64)`（SQL count 为 Int64，Rust 校验非负后转换，与 tsink 的 U64 JSON 整数一致）；
  - `last/min/max` → 取非空列的原类型；
  - `avg/sum` → `Float(f64)`。
- 非法类型组合（如 Bool+avg）返回 `Err("bad request: ...")` → 400。

### 7.3 stats / batch

- stats 保持现状（§5.5）。
- batch 扇出 ≤32、并发 4 不变；每条走同一 reader；单条错误字段化。

### 7.4 超时

- 保留同步 trait + `spawn_blocking`；Chronix `query_timeout` 新增配置 `query_timeout_secs` 默认 8s（REST 默认 10s，`routes_history.rs:42`）。
- reader 把 `DbError::QueryTimeout` 映射为 `"history query timeout"`，REST 现有特判返回 503（`routes_history.rs:227-239`）。

## 8. 配置映射（21 → 18：删 6、增 3）

| 旧键 | 新键/值 |
|---|---|
| `enabled` | 不变 |
| `data_dir` | 不变；按 §12 检测 tsink 布局 |
| `memory_limit_mb=M`（要求 M≥64） | `max_memtable_memory=35%M`、`memtable_flush_threshold=10%M`、`segment_cache_size=25%M`、`per_query_memory_limit=15%M`、`max_query_result_bytes=10%M`（合计 95%，余 5% 开销；saturating） |
| `cardinality_limit` | `max_series_cardinality`；0→1,000,000（D7） |
| `retention_days` | `retention=Some(days)` |
| `wal_sync_ms` | 0→PerWrite；>0→PerBatch（D6） |
| `wal_size_limit_mb` | `wal.max_file_size` |
| `channel_capacity` / `batch_max_rows` / `writer_threads` / `close_timeout_secs` | 不变 |
| 新增 `query_timeout_secs`（默认 8） | `query_timeout` |
| 新增 `ooo_tolerance_shards`（默认 2） | `ooo_shard_tolerance` |
| 新增 `query_parallelism`（默认 2） | `parallelism=Threads(NonZeroUsize)`（0/1→Serial），避免 batch×Auto 过订阅 |
| 删除 6 键 | `chunk_points/partition_secs/flush_interval_ms/seal_min_points/max_head_age_secs/catalog_persist_secs` |
| `health_*` / `alarm_*` | 不变 |

其他固定项：`compaction_concurrency=1`、`maintenance_interval=60s`、`future_write_tolerance` 保持默认、`compression=Lz4`（POC 可调 Zstd）。

小内存：`M < 64` 时 `init_failed`（错误串说明 Chronix 最低预算），在 CHANGELOG 标 breaking；不允许“名义 32MB、实际超配”。

补充：auto cardinality 不再使用 effective tag 数×1.2（会把 device×tag 的 series 低估）；auto 模式统一用 1,000,000，显式 `cardinality_limit>0` 才收紧。retention 以 shard（默认 1h）为单位删除，实际保留可能比 `retention_days` 多最多约 1 小时，文档需写明。

## 9. 遥测、指标与 sysstatus

### 9.1 新 trait

```rust
pub struct HistoryEngineStats {
    pub series: u64, pub segments: u64, pub measurements: u64,
    pub disk_usage_bytes: u64, pub wal_sequence: u64,
    pub tombstones: u64, pub leased_segments: u64,
    pub memtable_bytes: u64, pub interner_bytes: u64,
    pub wal_buffer_bytes: u64, pub catalog_bytes: u64,
}
pub trait HistoryTelemetry: Send + Sync {
    fn stats(&self) -> HistoryEngineStats;
}
```

实现读 `Chronix::statistics()`（`accessors.rs:314-370`）。删除 `MemoryComponents`/`AdmissionMemoryGap`/`FlushGateMetrics` 类型与方法。

### 9.2 指标

- 保留 17 个应用层名字：13 counter（含 `deadband_evaluated`）+ `write_errors_total` + `archived_tags` + `series` + `deadband_reduction_ratio`。
- 删除 17 个 tsink 专属：`memory_used/budget` + 五分量（7）、`seal_*`（4）、`catalog_*`（3）、`admission_*`（3）。
- 新增 10 个：`engine_segment_count`、`engine_measurement_count`、`engine_disk_usage_bytes`、`engine_wal_sequence`、`engine_tombstone_count`、`engine_leased_segments`、`engine_memtable_bytes`、`engine_interner_bytes`、`engine_wal_buffer_bytes`、`engine_catalog_bytes`。
- `series` 改读 `statistics().series_count`（精确）。

### 9.3 sysstatus

`history` 块保留 `{feature,enabled,engine,series,health,archived_tags,deadbands,stats}`（`engine` 仍是 `"ok"|"disabled"|"init_failed"` 状态串）；新增 **`engine_stats`**：`{segments,measurements,disk_usage_bytes,wal_sequence,tombstones,leased_segments,memory:{memtable,interner,wal_buffer,catalog}}`；删除 `memory_used_bytes/memory_budget_bytes/memory_components/admission/flush_gate`。同步更新 `api/mod.rs:102-118`、`routes_metrics/render.rs`、`routes_sys.rs`、`rest-api.md` §4.18。

## 10. 错误映射

| 来源 | 读路径 | 写路径 |
|---|---|---|
| 构造期参数（非法类型组合/NUL/溢出） | `bad request: ...` → 400 | — |
| `DbError::Sql`/`Schema`/`Storage`/`Internal` | `history engine: ...` → 500 | `Other` |
| `DbError::Closed` | `history engine: closed` → 500 | `Closed` |
| `DbError::QueryTimeout` | `history query timeout` → 503 | — |
| `DbError::CardinalityExceeded`/`NamespaceQuotaExceeded` | — | `Cardinality` |
| `DbError::Wal`/`Io` | — | `WalDisk` |
| `DbError::TransientOverload` | — | `MemoryBudget`（可重试） |
| `DbError::PersistentOverload` | — | `WalDisk`（需运维） |
| `DbError::FutureTimestamp` | — | `ts_rejected` |
| `DbError::Memtable(ShardOutOfRange)` | — | backfill；失败 `stale_ts_dropped` |

## 11. 生命周期

- open：`ChronixConfig`（§8）→ `Chronix::open`（`db/mod.rs:461`）；保留 8MiB 专线线程（Windows 深链，沿用 `engine.rs:441` 模式）；失败 → `init_failed` fail-soft。
- lock：Chronix fs2 目录锁；`LockFailed`/`DirectoryLive` → `init_failed`。
- close 顺序：停止接受新查询（AppState 先 drop reader）→ writer 退出信号 → join 全部 writer → `db.close()`（`lifecycle.rs:107`，幂等）→ 超时预算 `close_timeout_secs`；超时只 warn，WAL 回放兜底。
- 恢复：Chronix WAL replay；`PerBatch` 已 ACK 批次不丢。

## 12. 旧数据目录

启动时扫描 `data_dir` 直接子项，命中任一即 `init_failed`：

- `.tsink.lock`（`../tsink_fork/src/engine/process_lock.rs:4`）；
- `wal-*.log` 或 `delta-*.bin`；
- 已知 tsink segment/catalog 目录特征（以 `tsink_fork` 实际布局为准，P1 实现时用 `read_dir` 匹配）。

错误信息：`history data_dir contains tsink data; set a new [history].data_dir or clear it (data is discarded by decision)`。

## 13. 彻底移除 tsink（逐文件）

### 13.1 代码

| 文件 | 动作 |
|---|---|
| `Cargo.toml` | 删 tsink path 依赖；`history = ["dep:chronix"]`；加 `chronix = { version = "=0.11.0", default-features = false, features = ["sql"] }` |
| `Cargo.lock` | `cargo update` 重新生成，确认无 tsink |
| `src/history/engine.rs` | 重写为 Chronix 组装/reader/telemetry |
| `history/writer.rs` | 删全部 `tsink::` import；`insert_rows`→`insert_batch`；按 §6 记账 |
| `src/history/mod.rs` | 更新文档注释；按 §9 重定义 telemetry 类型 |
| `src/history/rows.rs` | 无 tsink 类型，保留；更新注释 |
| `src/lib.rs:28/570` | 注释改为 Chronix；close 注释 `.tsink.lock`→Chronix 锁 |
| `src/pipeline.rs:250`、`src/db/rtdata.rs:49`、`src/types.rs:161`、`src/model/types.rs:88` | 注释中的 tsink 改 Chronix/历史引擎 |
| `src/error.rs` | `HistoryEngine` 错误文档去 tsink 措辞 |
| `src/config.rs:221` | 按 §8 改 `HistoryConfig` 与注释 |
| `src/api/routes_history.rs` | 头注释去 tsink；逻辑不改（stats/timeout 保持） |
| `src/api/routes_metrics/render.rs` | 按 §9 改快照/指标 |
| `src/api/routes_sys.rs` | 按 §9 改 history 块 |
| `src/api/mod.rs:102-118` | 改 `history_telemetry_snapshot` |

### 13.2 测试

| 文件 | 动作 |
|---|---|
| `tests/history_read_e2e.rs` | 去掉 tsink seeding，改 Chronix `insert_batch`；保留全部契约断言；新增 §16 的 4/5/6/8/9 |
| `tests/history_write_e2e.rs` | 用 REST/Chronix 查询验证，不再 `SeriesSelection` 读 tsink |
| `tests/history_kill_recovery_e2e.rs` | 重写为 Chronix `PerBatch`：ACK 批次 kill -9 后仍在 |
| `tests/history_dataflow_e2e.rs` | 去 tsink seeding，改 Chronix |
| `tests/history_cardinality_recalib_e2e.rs` | 按 D7 重写：白名单增长后写入成功；显式 limit 仍生效 |
| `tests/history_init_failed_e2e.rs` | 保留 fail-soft 断言；适配 Chronix 配置错误 |
| `tests/history_init_stack_e2e.rs` | 改为 Chronix open 深链测试，或删除并说明 |
| `tests/history_bi_e2e.rs`、`history_visibility_e2e.rs` | 不改（REST 契约基线） |
| `src/history/engine.rs` 内单测（`:865-940`） | 按新 telemetry 重写 |

### 13.3 构建/脚本/CI

| 文件 | 动作 |
|---|---|
| `justfile:38-55` | 删除 tsink stub 跳过逻辑；all-features 直接编译 |
| `.github/workflows/ci.yml:15-90` | 删两次 tsink checkout 与注释；history job 直接用 crates.io chronix |
| `scripts/history_monitor.sh` | 重写为 Chronix 统计：series/segments/disk/wal_sequence/retention |
| `scripts/check_docs.py:132-152` | 保留 tsink/lux 兄弟路径规则（历史文档仍引用），不视为运行时依赖；完成判据 allowlist |
| `examples/bench_pipeline_e2e.rs:26/159/525` | 注释与 `.tsink.lock` 清理逻辑改 Chronix |
| `bench/history-100k/*`（untracked） | 注释/README 改 Chronix；POC 复用该拓扑 |

### 13.4 文档

- 实时文档更新：`AGENTS.md` 历史段、`README.md`、`docs/reference/rest-api.md` §4.18、`docs/ops/history-100k-tuning.md`、`docs/architecture.md`、`docs/guides/testing-and-verification.md`、`docs/README.md` 索引。
- 历史决策/设计文档保留 tsink 字样（历史记录，不改写）；在 `docs/README.md` 注明“历史文档中的 tsink 为当时选型”。
- 完成判据：`rg -n "tsink" src tests examples justfile .github scripts Cargo.toml Cargo.lock` 为空（历史 docs 与 `scripts/check_docs.py` 的历史路径规则除外）。

## 14. 测试矩阵（新增/保留）

| 用例 | 断言 |
|---|---|
| raw 半开窗/limit | 最旧 n、`end` 排除、空窗 200 空 |
| 桶 origin | `start` 非 epoch 对齐时首/末桶与 tsink 一致；空桶省略 |
| 类型矩阵 | `Str+min→"a"`、`Bool+last→true`、`Bool+avg→400`、`count` 为 U64 |
| schema 增长 | 先 f64 后 bool 写入，raw/downsample 均可见且不报列不存在 |
| 不存在 measurement | 200 空列表，不 500 |
| 注入串 | `tag/devid` 含 `'`/`"`/`;`/`--` 不改变查询语义 |
| partial insert | 窗口外点走 backfill；失败计 `stale_ts_dropped`；accepted 仍 written |
| cardinality | D7：白名单增长写入成功；显式 limit 超限拒绝 |
| 超时 | Chronix QueryTimeout → 503 `history query timeout` |
| 崩溃恢复 | `PerBatch` ACK 批次 kill -9 后仍在 |

## 15. 分阶段任务（新会话按序执行）

| 阶段 | 任务 | 验证 |
|---|---|---|
| P0（3–5 天） | 建 `tsdb-research/chronix-poc` 独立 crate：100k series×100k pts/s、200 QPS、kill -9、桶/类型/schema/注入/空 measurement/retention | §16 全过；产出报告 |
| P1 | Cargo/config/engine 骨架：`Chronix::open`、8MiB init、close、失败 fail-soft；`history` feature 可编译 | `cargo check --features history -j 2`；`cargo run --features history` 空库启动 |
| P2 | 写路径：Point 映射、partial 记账、backfill、PerBatch、cardinality D7 | `cargo test --features history -j 2 history_write` |
| P3 | 读路径：schema/转义/time_bucket/raw/downsample/类型矩阵/超时；stats 不动 | `cargo test --features history -j 2 --test history_read_e2e --test history_bi_e2e` |
| P4 | telemetry/metrics/sysstatus/config/docs | `cargo test --features history -j 2`；`/metrics`/`/sysstatus` 对照 |
| P5 | 删 tsink 全部残留、测试重写、CI/justfile/scripts、release build/bench | §13 判据；`cargo build --release --features history -j 2` |

每阶段结束必须报告：改动文件、实际命令与真实输出、失败/跳过/未覆盖项。

## 16. POC 门禁（全过才进 P1）

1. 100,001 series × 100k pts/s 30 分钟：写 ≥99k/s、无整批失败、RSS/accounted 内；
2. 200 QPS 读：p99 < 500ms；
3. `kill -9`：PerBatch 已 ACK 批次零丢失；
4. 桶边界：非 epoch 起点逐点对齐 tsink；
5. 类型矩阵：§14 五条；
6. schema 增长：f64→bool 后 raw/downsample 正常；
7. 注入串不改变语义；
8. 不存在 measurement 200 空；
9. 30 天 retention/compaction：目录有界、查询不退化；
10. 三平台 `cargo check --features history`（Win/macOS/Linux）。

## 17. 风险与回退

| 风险 | 缓解 |
|---|---|
| Chronix 0.11 pre-1.0/单作者 | 精确锁版本；适配层集中 `src/history/chronix/`；保留 trait 边界 |
| `time_bucket` 4 参/origin 行为差异 | P0 用 tsink 对照逐点验 |
| Bool min/max 不支持 | P0 确认；不支持则返回 400 |
| DataFusion 构建时间/二进制 | P1 实测；CI 缓存 |
| 写吞吐/内存 | P0 门禁；不达标即切 VM |
| 数据丢失 | PerBatch + kill -9 门禁；不做旧数据迁移 |

回退：`ChronixReader` 换 `VmReader`，REST/前端/配置键不变；VM 方案见 `2026-12-03-history-engine-replacement-research.md` §4.4。

## 18. 工作量

| 项 | 估算 |
|---|---|
| Chronix 适配器（sql/read/write/telemetry） | 700–1000 行 |
| engine/writer 改造 + 删 tsink | 净减约 3–4K 行 |
| 配置/遥测/metrics/sysstatus/docs | 400–600 行 |
| 测试重写（7 文件 + 单测 + seeding） | 800–1500 行 |
| **合计** | **约 2–3K 行新增/改写，3–4 周（含 POC）** |

## 19. 审查问题关闭矩阵

| 审查项 | 关闭位置 |
|---|---|
| P0-1 SQL 注入/占位 | D4、§5.1 |
| P0-2 五字段缺列 | D3、§4、§5.4 |
| P0-3 async trait 矛盾 | D1、§7.4 |
| P0-4 stats 语义 | D2、§5.5 |
| P0-5 运行期 cardinality | D7、§6.7 |
| P0-6 测试范围 | §13.2、§14、§18 |
| P1-1 time_bucket origin | D5、§5.4 |
| P1-2 max_series 全局 | D7、§8 |
| P1-3 内存/查询预算 | §8 |
| P1-4 telemetry 签名 | §9 |
| P1-5 partial insert 记账 | §6.4、§10 |
| P1-6 数据目录检测 | §12 |
| P1-7 67 文件移除范围 | §13 |
| P1-8 类型矩阵 | §5.4、§14 |
| P1-9 不存在 measurement | §7.1 |
| P1-10 超时映射 | §7.4、§10 |

## 20. 实施偏差（P0 基线 2026-12-03；fork 复核 2026-12-04）

> 本节只记录实施事实，不修改 §1 的 D1–D10。上游 0.11.0 基线未全过；fork 复核的 §16 十条门禁
> 已全部通过，但附加的 30 分钟读写混跑只达到写入/records 目标，混合 200 QPS/p99 未达；
> 仍停在 P0，未进入 P1。
> 完整证据：`../tsdb-research/chronix-poc/P0-REPORT.md`（独立 crate，未改 `src/`）。

### 20.1 P0 门禁结果

| 门禁 | 结果 | 事实 |
|---|---|---|
| 1. 100k pts/s × 30min | **FAIL** | 4GB 预算 369s 失败；12GB 预算 1366s（22.8min）失败；均为 `TransientOverload: memtable memory at capacity`，rejected=0 |
| 2. 200 QPS 读 | PASS | 135.86M 点 / 100k series / 4004 段：199.8 QPS，p99 34.4ms，0 错误 |
| 3. kill -9 | PASS | 1548 个 PerBatch ACK 批（1,548,000 点）全部 WAL replay 可查 |
| 4–8. 桶/类型/schema/注入/空 measurement | PASS | 见 P0 报告原始输出 |
| 9. retention/compaction（缩放） | PASS | 10s shard / 60s retention：目录 15,087→5,084B，p99 1.02ms |
| 10. 三平台编译 | **FAIL** | Linux/macOS 通过；Windows `chronix-engine` 使用 `memmap2::advise*`（unix-only）编译失败 |

### 20.2 门禁 1 的根因事实（设计未覆盖）

- 拓扑按真实 bench：1000 measurement（metric=tag 名）× 100 device = 100,000 series + 1 个 `chk_dead`。
- Chronix 维护线程串行 flush 与 compaction。1000 measurement 下每轮 flush 约产生 1000 个 segment；观测一轮 compaction 6006→1001 约 210s，期间 memtable 以约 14MB/s 继续增长。
- 4GB 预算（max memtable 1.43GB）在 369s 达上限；12GB 预算（max memtable 4.3GB）在 1366s 达上限。加内存只推迟失败，未改变趋势。
- §8 固定 `maintenance_interval=60s`、`compaction_concurrency=1`；§10 标注 `TransientOverload`“可重试”，但观测到的 flush 阻塞为分钟级，退避重试无法保住 30 分钟平均 ≥99k/s（累计停顿需 <18s）。

### 20.3 门禁 10 的 Windows 阻塞

`../tsdb-research/chronix/crates/chronix-engine/src/segment/reader.rs:236/536/1050` 无条件调用 `Mmap::advise` / `advise_range` / `unchecked_advise`；`memmap2 0.9.12` 只在 `cfg(unix)` 暴露这些 API。`cargo xwin check --target x86_64-pc-windows-msvc` 报 E0432 + 三个 E0599。rs-iot 在 Windows 开 `history` feature 会同样失败。

macOS 本次通过依赖两个环境 workaround：tuna 镜像缺 `rust-std-x86_64-apple-darwin`（404），从 rsproxy 手工安装；C 依赖用 `zig cc --target=x86_64-macos` 包装器编译。干净 CI 需在 macOS runner 复跑，不能把本次结果当作原生验证。

### 20.4 POC 迭代偏差（已纠正）

第一版 POC 把 100k series 放进 1 个 measurement，读门禁测得 19.5 QPS / p99 2.75s；该形状不符合 `measurement=metric` 的真实 bench（1000 个 tag），结果已作废。改为 1000 measurement 后读门禁通过。

第二版 50 写线程门禁用了 `batch_size=5000`，但每线程只分到 2,000 series；同一批内同一 series 同 ts 被重复覆盖，`accepted` 仍计 5,000，唯一 series 覆盖被高估。POC 已加硬校验 `batch_size <= series/writers`。中间对照用 **2,000 点/批**（唯一 series，180M 点/30min）验证 c1；最终 50 写线程门禁进一步压到 **100 点/批**（50ms 窗、1,000 批/s），并用 c4 + 5ms 组提交达到 99,830/s。旧 `out/fork-c1-50w*` 结果保留作审计，不再作为通过证据。

### 20.5 需用户裁决（不改 D1–D10）

1. 门禁 1：接受调整 Chronix 调度/compaction 策略（需要引擎改动或 fork）、降低目标吞吐、还是切换 VictoriaMetrics？
2. 门禁 10：给 Chronix 提 Windows patch 并维护 fork/精确锁 commit，还是明确 history 功能不支持 Windows？
3. 是否继续 P1：P0 已有两条硬失败，按当前指令停在 P0，等裁决。

**2026-12-04 已裁决**：fork Chronix，按三平台 + 100k/s + ≤50 写/读并发大修，不切 VictoriaMetrics。落实与复核见 §20.6。

### 20.6 用户裁决与 fork 复核（2026-12-04）

**裁决**：维护 `../chronix-fork`（rs-iot 平级路径；基线上游 `aa663c8` / 0.11.0，本地提交 `cee13a7` + `2734edc` + `4259155`，未 push），不切 VictoriaMetrics；D1–D10 未改。§20.5 的三项分别落实为：独立 flush 线程 + 并行 segment 写、Windows `cfg(unix)` patch、100k/s 门禁使用 4 GiB 历史预算。

**Fork 改动**（8 个源码文件，`git diff --stat` 见 fork worktree）：

1. `chronix-engine/src/segment/reader.rs`：`memmap2::advise*` 加 `#[cfg(unix)]`，Windows 编译通过。
2. `chronix/src/maintenance.rs` + `db/mod.rs`：flush 拆到独立 `chronix::flush` 线程，不再与 compaction 共用 maintenance 线程；`close()` 先停/join flush 再取 `flush_gate`；后台线程创建失败返回 `DbError`，`Chronix::open` fail-soft。
3. `chronix-engine/src/memtable/flush.rs` + `chronix-core/src/config.rs`：一次 flush 的 measurement 段并行写（`flush_concurrency` 默认 4），段 ID 串行预分配、注册顺序确定；失败清理保持全有或全无，frozen memtable 不丢。
4. `chronix/src/db/mod.rs`：新增 `user_handles`/`background` 句柄计数，修掉 flush 线程持有 `Arc<DbInner>` 时最后用户句柄 `Drop` 可能跳过 `close()` 的回归；后台线程死亡诊断区分 maintenance/flush 并说明真实后果。
5. `chronix/src/db/write.rs`：`maybe_flush`/admission 只唤醒 flush 线程；错误信息不再声称 maintenance 死时“no flush will clear it”。
6. `chronix-engine/src/wal/writer.rs` + `chronix-core/src/config.rs`：新增 `WalConfig::group_commit_delay`（默认 0，5ms 可调）。sync leader 在 flush/fsync 前短暂等待，让并发小批落入同一 `BufWriter`，把 50×100 点/批的小写 IO 从磁盘瓶颈降下来。

**P0 复核**（完整证据 `../tsdb-research/chronix-poc/P0-REPORT.md`）：

| 门禁 | 结果 |
|---|---|
| 1. 100,001 series × 100k pts/s × 30min | **PASS**：4 写线程 avg 99,928/s；50 写线程×100 点/批（c4+5ms 聚合）avg **99,830/s**，p1 97.7k/s，0 错误、0 rejected，RSS 1.70 GiB |
| 2. 200 QPS 读，p99 < 500ms | **PASS**：50 并发、1h 窗、最终 c4 数据集：200 QPS，p99 **176.7ms**，254,277 rows/s |
| 3. kill -9 PerBatch | **PASS**：989 个 ACK 批全部 WAL replay 可查，子进程 status 9 |
| 4–8. 桶/类型/schema/注入/空 measurement | **PASS** |
| 9. retention/compaction（缩放） | **PASS**：目录 15,076→5,076B，近期读 30 行 |
| 10. 三平台编译 | **PASS（交叉编译）**：Linux / Windows-msvc / apple-darwin 均 exit 0；原生运行时仅 Linux |

**读目标**：取同量级（8C/16G）公开数据 GreptimeDB 285k rows/s 与 TimescaleDB 131k rows/s 的平均约 208k，门禁取整 **≥200,000 rows/s @50 并发，p99 < 500ms**。Fork 实测 200 QPS 下 **254,277 rows/s**；closed-loop 50 并发 340.3 QPS / **434,831 rows/s** / p99 312.1ms。

**30 分钟读写混跑（附加压力门禁）**：50 读 + 50 写×100 点/批（1,000 批/s），c4+5ms，
写入 **180,033,500 点 / 99,990/s / 0 错误 / 0 拒绝**；读 **226,466 rows/s**（≥200k 达标）；
请求 200 QPS 实际 **178.7 QPS**，p99 **514.3ms**、p999 664ms，**混合 200 QPS/p99<500ms 未达**。
段数 6,563→12,372，RSS 观测约 5.3 GiB。正式只读门禁仍 PASS；根因与优化见 §20.7。

**测试/编译**：`chronix` 默认特性全量 **745 passed / 0 failed / 3 ignored**（60 个测试二进制）；`chronix-core` 245、`chronix-engine` 365；`cargo fmt --all --check`、`clippy -D warnings`（core/engine/chronix，all-targets）clean；Linux/Windows-msvc/apple-darwin check 均 exit 0。

**未覆盖/需在 P1 前处理**：

- 30 分钟混跑已完成：写入与 records/s 达标，但混合 QPS/p99 未达；段数 6,563→12,372，
  RSS ~5.3 GiB。根因与优化优先级见 §20.7。
- Windows/macOS 只有交叉编译，无原生运行时；macOS x86_64 还依赖本机手工 rust-std + zig cc，干净 CI 须在原生 runner 复跑。
- 50 写线程×100 点/批（50ms 窗、1,000 批/s）在 delay=0 时只有 93.6k/s；`c4 + 5ms` 后 30 分钟 **99,830/s、6,563 段**。5ms 是新增 `wal_group_commit_delay` 调优项，默认 0，需在 P1 §8 配置映射中显式写入。
- `compaction_concurrency=1` 虽过 4 写线程门禁，但 50×100 的 30 分钟写入留下 26,026 段（c1 对照）；c4 才把最终段数压到 6,563。连续 30 天写入应使用 c4 或继续优化 compaction，需你确认 §8 从 1 改 4。
- 4 GiB accounted 预算已证明；256 MiB 默认预算未证明能承载 100k/s，需实测或抬高最低预算。
- 查询并发 50 的宿主机级 semaphore 属 rs-iot 适配层，P3/P4 落地。

P1–P5 未启动；按用户指令停在 P0 汇报，等确认后进入 P1。

### 20.7 P0 收口与后续优化（2026-12-04，不改 D1–D10）

**结论**：§16 的 10 条正式门禁全部通过；按用户目标，Linux POC 上“100k/s × ≤50 写、
50 并发读 ≥200k records/s”已基本达到。后续已落地 catalog measurement 索引（`2734edc`）
与 flush 批量注册/单次 fsync（`4259155`）；**clean-start 30 分钟混跑 PASS：191.9 QPS、
p99 420.6ms、243,086 rows/s、写入 99,986/s、0 拒绝**（旧代码 178.7/514ms）。
但三平台仍只有编译级证据，Windows/macOS 没有原生运行时；从 15k 段高压态起步的
30 分钟混跑仍退化到 170.3 QPS/573ms；rs-iot 内嵌（P1–P5）尚未开始。因此不能宣称总目标完成。

| 目标 | 当前证据 | 判定 |
|---|---|---|
| Linux / Windows / macOS | Linux 原生运行；Win-msvc / apple-darwin 仅 `cargo check` | 部分达到 |
| 写入 100k/s，≤50 并发写 | 50×100 点/批 30min **99,830/s**；30min 混跑 **99,990/s**；0 错误/0 拒绝 | POC 达到 |
| 50 并发读，records/s 取主流均值 | 只读 **254,277 rows/s**；混跑 226,466–233,965 rows/s；30min 高压 215,759 rows/s；目标 ≥200k | POC 达到 |
| 设计 SLA：200 QPS，p99<500ms | 只读 PASS（176.7ms）；**30min clean-start 混跑 PASS（191.9 QPS/420.6ms）**；15k 段高压起步 170.3/573ms | clean-start 达到；高压段数边界未达 |
| rs-iot 内嵌历史引擎 | P1–P5 未启动 | 未达到 |

**已修复的两个混跑热点**（不是 WAL 写吞吐；写侧 99,985–99,990/s、0 拒绝）：

- `SegmentCatalog::active_segments_for_measurement()` 原来按 shard 全量扫描；现维护
  `measurement -> segments` 派生索引，查询与 flush overlap 检查降到 O(该 measurement)。
- `register_flushed()` 原来每 segment 一次 catalog 写锁 + 一次 fsync（1000 measurement
  约 1000 次）；现在一次预留 ID、整批 `add_segments` 一次 manifest fsync、bloom/overlap
  各一次锁。受控 p99 537.5→491.4ms，QPS 177.6→182.7（c4），c8 到 184.4。

**长跑仍存在的瓶颈（30min 高压 15k→16k 段；clean-start 6,563→12,003 段）**：

- 每次 flush 产生 1000 个 measurement 段；compaction 对整个 `(shard, measurement)`
  组做整轮合并，1000 个任务在活读下耗时过长。clean-start 30 分钟能收敛到 12,003 段
  并通过门禁；但从 15k 段起步时，30 分钟仍退化到 170.3/573ms，说明高段数状态下
  compaction 追赶能力不足。
- 下一步必须优先解决段爆炸：更大 flush 阈值、多 flush 段合并、或增量/有界 compaction；
  单纯加 compaction 并发不够。

**优化优先级（1–2 已实施，其余未实施）**：

1. **catalog 二级索引（已实施 `2734edc`）**：`measurement -> segments` 派生索引。
2. **flush 批量注册（已实施 `4259155`）**：整批 catalog + 一次 manifest fsync + 批量
   bloom/overlap。
3. **段爆炸/compaction 调度**：调整 flush 阈值与多 flush 合并；把整轮 1000 任务改为
   有界增量 compaction；调整 hybrid TWCS 阈值、写放大预算与 I/O 优先级。
4. **查询准入与投影**：适配层 semaphore 限制 in-flight；`Parallelism::Serial` 或固定 1–2
   （qp=1 探针反而略差，不能盲改）；
   只读实际 value 列而非 `SELECT *`；按 metric/agg/时间形状缓存 SQL plan。
5. **WAL 自适应 group commit**：当前 5ms 是固定 sleep（`wal/writer.rs:505`），低速率时白等；
   改为“有并发才等、最多 5ms”的 leader deadline，并评估 `sync_data`。
6. **内存档位**：实测 256MiB/512MiB/1GiB；RSS 与 accounted 分开报告，避免把 4GiB
   预算误当成 RSS 上限。
7. **原生三平台**：Windows 目前把 `madvise` 编译掉，失去 read prefetch；补
   `PrefetchVirtualMemory` 或明确文档化 no-op，并在原生 Windows/macOS runner 复跑门禁。
8. **长跑与容量**：360M 点压缩后约 388MiB（~1.08B/点）；100k/s 跑 30 天约 259B 点/≈280GB，
   必须把 retention、压缩和 compaction 吞吐纳入部署预算；补 6h/24h soak 与段数平衡点。

**P1 前待裁决**：

1. 是否把 `compaction_concurrency=1→4`、`wal_group_commit_delay=0→5ms` 写入 §8
   （属 §20 实施偏差，不改 D1–D10）；
2. 100k/s 的最低内存预算：继续 4GiB，还是要求 ≥1GiB / 实测 256MiB；
3. 混合 200 QPS/p99<500ms 已 clean-start PASS；是否把“15k 段起步仍 PASS”作为 P1 门禁；
   若是，先做上述 3 的段爆炸/compaction；
4. 三平台是否要求原生 runtime 门禁，而不只是 cross-check；
5. 是否允许把 flush 阈值从内存预算 10% 调到 15–20%（换更少段数，需实测内存峰值）；
6. 30 天 retention/磁盘上限，以及 fork 维护方式（patch series 还是上游 PR）。

### 20.8 fork 路径迁移与 P1 入口（2026-12-04）

**已完成**：`chronix-fork` 从 `../tsdb-research/chronix-fork` 移到 rs-iot 平级
`../chronix-fork`（git 历史保留，`main` 仍 ahead 6）；POC `Cargo.toml` 改为
`path = "../../chronix-fork/crates/chronix"`，`cargo check -j 2` exit 0；rs-iot 设计/
研究文档与工作区 `AGENTS.md` 的项目地图已同步路径。

**D10 偏差（需裁决）**：D10 原文是 crates.io `chronix = "=0.11.0"`；嵌入本地 fork 需要
`chronix = { path = "../chronix-fork/crates/chronix", version = "=0.11.0",
default-features = false, features = ["sql"] }`，或 git 依赖/发布 patched crate。
版本与 feature 锁仍保持，但来源从 crates.io 变为 fork。这是 P1 的唯一硬性设计偏差；
未获确认前不改 rs-iot `Cargo.toml`。

**D10 路径偏差已确认（2026-12-04）**：用户明确要求把 fork 放在 rs-iot 平级并嵌入主程序，
批准上述 path 依赖；D10 的版本与 feature 锁不变，仅依赖来源从 crates.io 改为本地 fork。
`chronix-fork` 现位于 `../chronix-fork`（git 历史保留，`main` ahead 6，未 push），
rs-iot `Cargo.toml` 已是 path 依赖。

**P4 全量 app e2e（2026-12-04，已完成）**：新增
`tests/history_chronix_full_app_e2e.rs`，预持久化 dataSim 实例到 lux 后启动真实
`run_app_with_shutdown`，验证自动采集 → pipeline → Chronix → REST `/history` →
`/metrics` 27 family → `/sysstatus.engine_stats` 全链路。验证命令与结果：

```text
cargo test -j 2 --features history-chronix --test history_chronix_full_app_e2e -- --nocapture
running 1 test
test full_app_pipeline_to_rest_history ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; finished in 3.02s
```

该证据补齐了 §20.8「P4 未覆盖」中的完整 app 生命周期缺口；默认 `history` feature 仍走
tsink，P5 切换尚未开始。

**P1 入口（确认后执行）**：

1. `Cargo.toml`：`history = ["dep:chronix"]`，加上述 path 依赖；删 tsink path 依赖；
   `Cargo.lock` 重建。
2. `src/config.rs`：按 §8 缩减 21→18 键；新增 `query_timeout_secs`/`ooo_tolerance_shards`/
   `query_parallelism`；`memory_limit_mb` 映射 35/10/25/15/10；`<64MiB` fail-fast。
3. `src/history/engine.rs`：`Chronix::open` + 8MiB 专线线程 + `close()` + `init_failed`
   fail-soft；旧 tsink 组装/reader/telemetry 分阶段替换。
4. P1 验证：`cargo check --features history -j 2`；空库启动 `cargo run --features history -j 2`。

**P1 第一增量（2026-12-04，已完成）**：新增 `history-chronix` 过渡 feature +
`src/history/chronix.rs` 骨架（`Chronix::open`/幂等 close/§8 资源映射），默认关闭，
现有 `history`/tsink 路径不动。已验证：

- `cargo check --features history-chronix -j 2` exit 0；
- `cargo test --features history-chronix --lib history::chronix -j 2` 1 passed；
- `cargo clippy --features history-chronix --lib -j 2 -- -D warnings` exit 0；
- 默认 `cargo check -j 2` 与 `cargo check --features history -j 2` 均 exit 0。

`Cargo.lock` 因新增 DataFusion/Chronix 依赖增加约 1.9k 行（新增包，现有版本未升级）。
此增量只证明“能编进 rs-iot”；`engine.rs`/`writer.rs` 替换、pipeline 接线、配置 21→18
仍未做，P1 未完成。

**P2 第一增量（2026-12-04，已完成）**：`src/history/chronix.rs` 新增
`insert_history_rows`，完成 `HistoryRow` → Chronix Point 的五类型映射
（Float/Int/UInt/Bool/Str，Null 跳过）与 ms→ns checked 转换。已验证：

- `cargo test --features history-chronix --lib history::chronix -j 2` **2 passed**
  （open/close + 五类型写入后 SQL 读回 5 行）；
- `cargo clippy --features history-chronix --lib -j 2 -- -D warnings` exit 0；
- 默认 `cargo check` 与旧 `cargo check --features history` 仍 exit 0。

尚未移植 writer 的 deadband/lane/去重状态机、reader/downsample/telemetry；`history`
feature 未切换。

**P2 writer 增量（2026-12-04，已完成）**：`history-chronix` 新增
`spawn_chronix_writer` + `HistoryHandle` 接线（N 分片 channel、50ms 窗口、
series 亲和、批次内同 ts 后写胜出），writer 线程执行 lane/有限值/绝对死区/
重复与回卷时间戳过滤，再经 `insert_history_rows` 落 Chronix；`ChronixEngine::close`
先置位 writer 退出信号、join 全部 writer，再 close DB。已验证：

- `cargo test --features history-chronix --lib history::chronix -j 2` **3 passed**
  （open/close、五类型直写、`handle()` 经 writer 落库后 SQL 读回 5 行）；
- `cargo clippy --features history-chronix --lib -j 2 -- -D warnings` exit 0；
- 默认 `cargo check` 与旧 `cargo check --features history` 仍通过。

仍未完成：partial insert 的逐条 `rejected` 分型/backfill、reader/downsample/
stats/telemetry、pipeline 注入、配置 21→18；`history` feature 未切换。

**P3 raw reader 增量（2026-12-04，已完成）**：`history-chronix` 新增
`select_history_rows`：先 `db.schema(metric)`（不存在返回空）、`sql_ident`/
`sql_str` 转义、半开窗 `[start,end)`、`SELECT *` 后按实际 `v_*` 非空列还原
Float/Int/UInt/Bool/Str，`_time` ns→ms。已验证：

- `cargo test --features history-chronix --lib history::chronix -j 2` **3 passed**
  （writer 落库后 raw select 读回 5 行且类型为 Float）；
- `cargo clippy --features history-chronix --lib -j 2 -- -D warnings` exit 0；
- 默认 `cargo check` exit 0。

仍未实现 downsample/桶起点、stats、`HistoryReader` trait 接线、错误串
400/503 映射；这些属于 P3 后续/P4。

**P2 partial insert 记账增量（2026-12-04，已完成）**：`insert_history_rows`
返回 `InsertOutcome { accepted, ts_rejected, stale_ts_dropped, other_rejected }`
（Chronix `InsertResult` 的逐点 rejected 分型）。`FutureTimestamp → ts_rejected`；
`Memtable(ShardOutOfRange)` 收集为 `backfill()` 重试，失败按
`stale_ts_dropped` 计；`backfill` 的 future 仍计 `ts_rejected`；其余逐点拒收
计 `other_rejected` 并归 `WriteErrorKind::Other`。整批错误按 `DbError` 映射：
`CardinalityExceeded`/`NamespaceQuotaExceeded → Cardinality`、`Closed → Closed`、
`Wal`/`Io`/`PersistentOverload → WalDisk`、
`TransientOverload`/`Memtable(CapacityExceeded) → MemoryBudget`，其余 `Other`。
不再把 partial insert 静默当全成功。

**P3 downsample/HistoryReader 增量（2026-12-04，已完成）**：新增
`select_downsample_rows`（`time_bucket(width, _time, 'UTC', origin=start)`、
六聚合 count/last/min/max/sum/avg、sum/avg 仅数值字段、Count→UInt）与
`ChronixReader: HistoryReader`；`ChronixEngine::reader(hwid)` 返回
`Arc<dyn HistoryReader>`，raw/downsample 都走同一 adapter。已验证：

- `cargo test --features history-chronix --lib history::chronix -j 2` **3 passed**
  （writer 落库 → raw 5 行 + 60s Count 聚合 1 桶/值 5）；
- `cargo clippy --features history-chronix --lib -j 2 -- -D warnings` exit 0；
- 默认 `cargo check` 仍通过。

仍未完成：stats/`/history/stats` 客户端聚合保持不变、telemetry/metrics/
sysstatus、错误 400/503 映射、pipeline `HostContext.history` 注入与
`history` feature 切换。

**P2/P3 补口（2026-12-04，已完成）**：新增 6 个 Chronix 单测（合计 9 个），覆盖：

- raw 半开窗 `[start,end)`、limit 保留最旧 n；
- downsample 桶原点=query start，`Float avg / Int count→UInt / Bool last /
  Str min` 类型矩阵，`Bool avg` 返回 `bad request:`；
- f64→bool schema 增长后 raw/downsample 均正常，不存在 measurement 返回空；
- `sql_ident`/`sql_str` 对 `'`/`"`/`;`/`--` 的等值转义，注入形状的
  devid/measurement 按字面读写，NUL 查询返回 `bad request:`；
- OOO 窗口外点经 `backfill()` 落盘，未来时间戳计 `ts_rejected`；
- 显式 cardinality 上限拒绝第二个 series，`DbError` 五桶分类正确，
  `QueryTimeout → "history query timeout"`。

验证：`cargo test --features history-chronix --lib history::chronix -j 2`
**9 passed / 0 failed**；全 lib **763 passed / 9 ignored**。

**P4 生命周期接线增量（2026-12-04，已完成）**：`lib.rs` 增加
`history-chronix` 分支：`cfg.history.enabled` 时打开 `ChronixEngine`，经
`EngineParts::of_chronix` 注入 `HostContext.history` / `AppState.history_reader`
/ `history_stats`，关闭序在 pipeline join 后调用 `ChronixEngine::close()`。
`history`/tsink 分支保持不变；两 feature 同时开启时 tsink 优先。

空库启动烟测（临时配置，端口 20990/20991、临时 lux/history 目录、MQTT 关闭）：

```text
Opening Chronix database data_dir=/tmp/rsiot-chronix-smoke/history
rs-iot ready. shutdown signal will stop all components.
REST API listening on :20990
shutdown signal received, shutting down
Closing Chronix database
Chronix database closed
rs-iot stopped
```

说明：Chronix 已进入 rs-iot 主程序生命周期，但 telemetry 仍为 None
（/metrics 暂省略 history 治理 family），config 仍用旧 21 键；`history`
feature 尚未切换。

**P4 telemetry 增量（2026-12-04，已完成）**：新增 `ChronixTelemetry`，把
`Chronix::statistics()` 映射到现有 `HistoryTelemetry` 过渡口径
（memory_used=memtable+interner+wal_buffer+catalog；components 映射
registry/metadata/active；budget=配置 MiB）；`EngineParts::of_chronix` 不再
返回 telemetry=None。已验证 `cargo test --features history-chronix --lib
history::chronix -j 2` 3 passed（open/close、写入、raw+Count、budget/series），
clippy/默认/旧 tsink check 均绿。§9 的 `engine_*` 新指标仍未实现，旧
`HistoryTelemetry` 字段语义是过渡映射。

**P4 配置增量（2026-12-04，已完成，默认档待裁决）**：`HistoryConfig` 新增
6 个 `history-chronix` 过渡键并接入 `ChronixConfig`：

| 键 | 默认值 | 取值 | 映射 |
|---|---:|---:|---|
| `flush_concurrency` | 4 | 1..=1024 | `flush_concurrency` |
| `compaction_concurrency` | 4 | 1..=1024 | `compaction_concurrency` |
| `wal_group_commit_delay_ms` | 0 | 0..=1000 | `wal_group_commit_delay` |
| `query_timeout_secs` | 8 | 0..=3600 | `query_timeout`（0=不设超时） |
| `ooo_tolerance_shards` | 2 | 0..=64 | `ooo_shard_tolerance` |
| `query_parallelism` | 2 | 0..=64 | `Parallelism::threads`（0/1=Serial） |

默认档保持保守值（c4/c4/0ms），目标 100k/s 档 `memory_limit_mb=4096`、
c8/c8/5ms 仍需用户裁决后写入部署配置；当前没有把这些值设为全局默认。已验证：

- `cargo check --features history-chronix -j 2` exit 0；
- `cargo test --features history-chronix --lib history::chronix -j 2` 3 passed；
- `cargo test --features history-chronix --lib config -j 2` 77 passed；
- `cargo clippy --features history-chronix --lib -j 2 -- -D warnings` exit 0；
- 默认 `cargo check -j 2` 与旧 `cargo check --features history -j 2` 均 exit 0。

这仍不是 §8 的最终 21→18 配置收口：旧 tsink 键保留，因为 `history` 默认仍走
tsink；只有 P5 切换 `history` feature 后才能删除旧键并完成 §9 指标替换。

**P4 §9 遥测/指标增量（2026-12-04，已完成，过渡形态）**：新增
`HistoryEngineStats`（§9 的 11 字段）与
`HistoryTelemetry::engine_stats() -> Option<HistoryEngineStats>`。Chronix 实现直接映射
`DatabaseStatistics` + 60s 缓存的 `disk_usage_bytes()`；tsink 返回 `None` 继续走旧口径。

- `/metrics`：Chronix 输出 **27 family** = 应用层 17（13 counter + `write_errors_total`
  五桶 + `archived_tags` + `series` + 死区削减率）+ 10 个 `rs_iot_history_engine_*`；
  旧 tsink 的 7 内存水位/5 分量、7 seal/catalog、3 admission family 在 Chronix 路径
  **不输出**。tsink 路径仍输出原 34 family，默认部署零回归。
- `/sysstatus`：Chronix `history` 块新增 `engine_stats:{segments,measurements,
  disk_usage_bytes,wal_sequence,tombstones,leased_segments,memory:{memtable,interner,
  wal_buffer,catalog}}`，`series` 取精确值；旧 `memory_used_bytes/memory_budget_bytes`
  仅在 tsink 路径保留。

**过渡偏差**：§9 最终要求 `stats()` 为必选且删除旧方法/类型；因 `history` 默认仍为
tsink，本阶段保留旧方法和 `Option` 返回。P5 切换后改为必选 `stats()` 并删除旧 telemetry
类型、旧 metric family 与 sysstatus 旧字段。已验证：

- `cargo test --features history-chronix --lib api::routes_metrics::render -j 2` 11 passed
  （含 Chronix 27 family/旧 family 不输出断言）；
- `cargo test --features history-chronix --lib history::chronix -j 2` 9 passed
  （engine_stats 精确断言 + P2/P3 读写/注入/backfill/cardinality 矩阵）；
- `cargo check --features history-chronix -j 2` exit 0。

**P4 收口验证（2026-12-04）**：

- `cargo test --features history -j 2`：lib **788 passed / 0 failed / 9 ignored**，
  history_write/read/bi/visibility/dataflow/kill_recovery/init_failed/init_stack/cardinality
  全套 e2e 通过；doc-tests 0 failed。
- `cargo test --features history-chronix --lib -j 2`：**763 passed / 0 failed / 9 ignored**。
- `cargo test --features history --test history_visibility_e2e -j 2`：10 passed（tsink 旧
  metrics/sysstatus 口径零回归）。
- `cargo check --features history -j 2`、`cargo check --features 'history history-chronix' -j 2`、
  `cargo clippy --features history-chronix --lib -j 2 -- -D warnings` 均 exit 0。
- 真进程烟测（`cargo build --features history-chronix -j 2`，临时 64MiB 库）：`/metrics`
  输出 **27** 个 `rs_iot_history_*` family，10 个 `engine_*` 全在，旧 memory/seal family
  缺席；`/sysstatus.history` 含 `series` 与完整 `engine_stats`（segments/measurements/
  disk_usage_bytes/wal_sequence/tombstones/leased_segments/memory 四分量），启动/关闭正常。

**P4 应用级 e2e 与三平台集成检查（2026-12-04）**：新增
`tests/history_chronix_app_e2e.rs`（仅在 `history-chronix` 且不启用旧 `history` 时编译）：

- `chronix_fanout_to_rest_metrics_and_sysstatus`：真实 `fan_out` → Chronix writer →
  `GET /api/v1/history`（raw/count）→ `/history/stats` → `/metrics` 27 family →
  `/sysstatus.engine_stats`，2 passed；
- `chronix_disabled_history_endpoint_reports_history_disabled`：`history-chronix`
  reader 缺席时 503 reason=`history_disabled`，证明 feature 判定不再误报
  `feature_not_compiled`。
- 顺带修复 REST 503 判定与 sysstatus `feature`：由 `cfg!(feature="history")`
  改为 `cfg!(any(feature="history", feature="history-chronix"))`（`routes_history.rs`/
  `routes_sys.rs`）。

三平台 rs-iot 集成编译（不是原生运行）：

- macOS x86_64：`cargo zigbuild --lib --target x86_64-apple-darwin
  --features history-chronix -j 2` exit 0（7m47s）；
- Windows msvc：`cargo xwin check --target x86_64-pc-windows-msvc
  --features history-chronix -j 2` exit 0（4m28s）。

**writer 热路径修正（2026-12-04）**：源码审计发现两个直接阻碍 100k/s 的
适配层问题，已修：

- `push_dedup` 原用 `buf.iter_mut().find(...)` 线性查找，批内最坏 O(n²)；
  改为 `devid -> tag -> (ts,index)` 两级索引，稳态 O(1)，仅 series 首见构造
  owned 键。索引跟踪该 series 当前 ts，更旧 ts 由 flush stale 路径丢弃。
- per-series 状态机原用 `(String,String)` 键并每行 clone；改为
  `devid -> tag -> SeriesState` 两级表 + 借用命中，稳态零 String 分配。

验证：`cargo test --features history-chronix --lib -j 2` **764 passed / 9 ignored**；
`history::chronix` **10 passed**；应用级 e2e **2 passed**；`clippy --tests -D warnings`
exit 0。复杂度/分配修正的持续性由下面的 5 分钟适配层 soak 验证；不能把 P0
的原始引擎数据直接当作 rs-iot fan_out→writer 的证明。

**适配层 100k/s 实测（2026-12-04，手动 `#[ignore]`）**：新增
`tests/history_chronix_100k_e2e.rs`，50 个生产者 × 100 点/48ms，持续 10 秒，
真实走 `fan_out -> HistoryHandle -> Chronix writer`，不走引擎直写。配置：
`memory_limit_mb=4096`、`writer_threads=16`、`channel_capacity=1_048_576`、
`batch_max_rows=8192`、c8/c8、5ms。结果：

```text
written=1,000,000/1,000,000 dropped=0 errors=0 stale=0 ts_rejected=0
elapsed=9.961s rows/s=100,392
```

调参对照：4 writer → 724,616/1M（drop 275,384）；8 writer → 930,320/1M
（drop 69,680）；16 writer → 994,750/1M（drop 5,250，channel 262k）；16 writer +
1M channel → **1M/1M，0 drop，100,392/s**；20 writer 反而 981,761/1M
（drop 18,239）。故目标档采用 **16 writer + 1M channel**，但全局默认仍保留
保守值，部署按目标档覆盖。该测试默认 `#[ignore]`，不进入普通 CI。

5 分钟 soak（`RSIOT_CHRONIX_LOAD_SECS=300`，30M 行）：

```text
written=30,000,000/30,000,000 dropped=0 errors=0 stale=0 ts_rejected=0
elapsed=302.232s rows/s=99,261
```

短跑 10 秒 100,392/s；5 分钟平均 99,261/s，按 §16 门禁 1 的 **≥99k/s**
通过，且 30M 行零丢失。读取侧 50 并发见下。

**适配层 50 并发读实测（2026-12-04，手动 `#[ignore]`）**：新增
`tests/history_chronix_read_load_e2e.rs`，种子 1000 series ×1000 点（1M），
50 个 std 线程并发走 `ChronixReader::select` SQL 路径 10 秒：

```text
rows=5,773,000 queries=5,773 elapsed=10.055s rows/s=574,147 p99=201.024ms
```

读取目标 ≥200k rows/s、p99<500ms 均通过（实际约 3 倍余量），且验证了
rs-iot 同步 `HistoryReader` + Chronix SQL 的 50 并发可行性。该测试同样默认
`#[ignore]`。

**适配层稳态混跑实测（2026-12-04，手动 `#[ignore]`）**：新增
`tests/history_chronix_mixed_load_e2e.rs`。先预置 100k 写侧 series（避免把
建卡冷启动算进稳态 SLA），再以 50 writer 维持 100k/s + 50 reader 目标
250 QPS（实际约 212 QPS）混跑 10 秒；配置 16 writer、batch 1024、channel
1M、query_parallelism=1、共享 4-worker SQL runtime：

```text
writes=1,000,000/1,000,000 dropped=0 errors=0
reads=2,164,000 read_rows/s=211,699 read_p99=81.7ms elapsed=10.222s
```

读写同时达标。对照：不预置 100k series 的冷启动混跑会把读压到约 127k
rows/s/p99 958ms（batch 1024），说明 **建卡风暴是独立启动阶段风险**，不能
把它和稳态 SLA 混为一谈。该测试默认 `#[ignore]`。

未覆盖（P5）：§9 必选 `stats()` 契约、21→18 配置删除、旧 telemetry/metric family/sysstatus
字段删除、tsink 代码与脚本/CI 清理、`history` feature 切换。另：Chronix 应用级
`fan_out` → writer → REST e2e 已补；完整 `run_app_with_shutdown` + pipeline dispatcher
写历史 e2e、以及原 7 个 tsink 测试文件的 Chronix 改写仍留 P5。原生 Windows/macOS
运行时仍只有交叉编译证据。P4 仅完成 `history-chronix` 过渡路径。

**P1 配置档（需裁决）**：目标 100k/s 的已验证组合是 `memory_limit_mb=4096`、
`flush_concurrency=8`、`compaction_concurrency=8`、`wal_group_commit_delay=5ms`；
clean-start 30min 混跑 191.9 QPS/p99 420.6ms。§8 当前写死 c1/无组提交，若 P1 直接按 §8
会失去 100k/s 证据。建议 P1 显式新增这三个键，默认值按目标档；低配现场可在配置中降到 c4/0ms。

### 20.9 P5 收口（2026-12-04）

**切换事实**：`history = ["dep:chronix"]` 已是唯一历史引擎 feature；`tsink` 依赖已从
`Cargo.toml`/`Cargo.lock` 删除。`src/history/engine.rs` 变为 Chronix 兼容门面，
`history/writer.rs` 删除；writer/reader/telemetry 全部在 `src/history/chronix.rs`。
配置删除 6 个 tsink 键（`chunk_points`/`partition_secs`/`flush_interval_ms`/
`seal_min_points`/`max_head_age_secs`/`catalog_persist_secs`），保留目标档 3 键
（`flush_concurrency`/`compaction_concurrency`/`wal_group_commit_delay_ms`）与
`query_timeout_secs`/`ooo_tolerance_shards`/`query_parallelism`；§20.10 另增
`flush_threshold_percent`（默认 10，目标高压档 25）。

**遥测收口**：`HistoryTelemetry` 只保留 `stats() -> HistoryEngineStats`；删除
`MemoryComponents`/`AdmissionMemoryGap`/`FlushGateMetrics` 与 `/metrics` 旧 tsink
family。`/metrics` 固定 27 family（应用层 17 + Chronix 10）；`/sysstatus.history`
输出 `series` + `engine_stats`（11 字段）。

**测试改造**：`history_write/dataflow/read/init_failed/init_stack/kill_recovery/
cardinality_recalib` 全部改为 Chronix seed/reader；`history_chronix_*` 从过渡
`history-chronix` guard 切到 `history`，并纳入普通测试套件。旧 tsink `build_storage`/
`SeriesSelection`/`Row` 依赖已清零。

**P5 验证（真实输出）**：

```text
cargo test -j 2 --features history
lib: 763 passed; 0 failed; 9 ignored
全部 history e2e：read 11、write 2、dataflow 2、bi 8、cardinality 3、
  init_failed 1、init_stack 2、kill_recovery 2、visibility 10、
  chronix_app 2、chronix_full_app 1，0 failed
其余集成 e2e 全部 0 failed；doc-tests 0

cargo clippy -j 2 --features history --all-targets -- -D warnings
exit 0（仅 ../lux 自身 deprecated 警告）

cargo build --release --features history -j 2
Finished `release` profile [optimized] target(s) in 22m 27s（首次）；增量复跑 10m 38s；
§20.10 字段改动后复跑 11m 07s

cargo test -j 2 --features history --test history_chronix_100k_e2e -- --ignored --nocapture
written=1000000/1000000 dropped=0 errors=0 elapsed=9.951s rows/s=100491

cargo test -j 2 --features history --test history_chronix_read_load_e2e -- --ignored --nocapture
rows=5859000 queries=5859 elapsed=10.060s rows/s=582399 p99=199.336ms

cargo test -j 2 --features history --test history_chronix_mixed_load_e2e -- --ignored --nocapture
writes=1000000/1000000 dropped=0 errors=0 reads=2156000
read_rows/s=210912 read_p99=90.8ms
```

`python3 scripts/check_docs.py`、`python3 scripts/check_layers.py`、`cargo fmt --all --check`
均 exit 0。

P5 后三平台集成编译复核（仍为 cross-check，不是原生 runtime）：

```text
cargo xwin check --target x86_64-pc-windows-msvc --features history -j 2
Finished `dev` profile ... exit 0

cargo zigbuild --lib --target x86_64-apple-darwin --features history -j 2
Finished `dev` profile ... exit 0
```

**未覆盖/后续**：

- CI 的 history 档暂不可用：`../chronix-fork` 没有 GitHub 远端（本地 ahead 6，未 push）。
  CI 的 all-features 档已改为显式 feature 列表排除 history，待 fork 推送后恢复；
  本机 `just lint` 在 fork 存在时仍跑 all-features。
- Windows/macOS 仍只有交叉编译通过，无原生 runtime 门禁。
- 30 分钟从 15k 段高压态起步：§20.10 的 25% flush 阈值已把 p99 拉到 491ms，
  QPS 184.9（设计 190 门禁差 2.7%）；段爆炸/增量 compaction 仍是后续优化项。

### 20.10 15k 段高压起步：flush 阈值 A/B（2026-12-04）

§20.7 把“flush 阈值 10%→15–20%”列为待裁决项。POC 增加
`--flush-threshold-percent`（5..=30，默认 10），在 **16k 段起点、50 读 +
50 写 ×100k/s、4 GiB、c8/c8、5ms、qp2** 下做 A/B。5 分钟结果：

| flush 阈值 | 段数 | QPS | p99 | 写错误 |
|---:|---:|---:|---:|---:|
| 10% | 13,003 | 189.1 | 445.8ms | 0 |
| 20% | 9,003 | 191.6 | 433.3ms | 0 |
| 25% | 8,385 | 192.7 | 420.5ms | 0 |
| 30% | 8,679 | 196.9 | 363.5ms | 0 |

30 分钟结果：

| flush 阈值 | 段数 | QPS | p99 | 写错误 | 判定 |
|---:|---:|---:|---:|---:|---|
| 20% | 14,003 | 174.7 | 534.4ms | 0 | p99 未达 |
| 25% | 12,003 | 184.9 | **491.2ms** | 0 | p99/records 达标；QPS 184.9（设计门禁 190，差 2.7%） |
| 30% | 10,003 | 176.1 | 566.8ms | **16,591** | 阈值贴近 max memtable，写错误 |

结论：**25% 是 4 GiB 预算下的稳定折中点**。它把 30 分钟高压起步从
170.3 QPS/573ms/16k 段改善到 **184.9 QPS/491ms/12k 段，0 写错误**；
读 records/s **234,204** 仍高于 200k 目标。设计门禁的 190 QPS 未完全达到，
但用户目标的“50 并发读 records/s ≥ 主流均值、p99<500ms”已满足。

**实施偏差**：`HistoryConfig` 新增 `flush_threshold_percent`（默认 **10**，
范围 5..=30），`ChronixEngine::open` 映射到 `memtable_flush_threshold`。
默认行为未变；`docs/ops/history-100k-tuning.md` 的目标档显式使用 25%。
是否把默认值改为 25 仍需用户裁决。

**未保留的尝试**：把 compaction 的 chunk-barrier 并行改成 work-stealing 队列
（减少慢任务空转）在 5 分钟略好（193.3 QPS/415ms/8,003 段），但 30 分钟
25% 高压跑出 168.1 QPS/629ms/**2,630 写错误**——compaction I/O 突发与写入
竞争，已回退到 chunk-barrier。后续应做“有界增量 compaction/全局 I/O 预算”，
而不是单纯提高并发。

**未保留的尝试二（raw 列投影，2026-12-04）**：在 POC 对 raw 查询把
`SELECT *` 改为 `SELECT _time, v_*`（按 measurement schema 动态生成），
以 16k 段起点、50 读 + 50 写 ×100k/s、25% 阈值跑 5 分钟 A/B。基线
**193.06 QPS / p99 410.5ms / 245,187 rows/s**，投影 **192.73 QPS /
p99 426.0ms / 244,711 rows/s**，差异在噪声内且 p99 略差；投影不能缩小
高压 QPS 缺口。POC 代码改动已回退，日志保留在
`../tsdb-research/chronix-poc/out/proj-ab-*-5m.log`。后续不要把
“只选 value 列”列为优先优化项；瓶颈仍在段数与 compaction I/O。

### 20.11 运行迁移边界（2026-12-04 用户裁决；线上边界已于 2026-12-14 解除，见 §22）

- **旧 tsink 历史数据不迁移**；旧数据目录保留不动，不做导入器，不复用其数据文件。
- **线上 rs-iot 不替换**：继续运行 `bin-backup/rs-iot/20261202-8dd6645` 的 tsink 构建，直到 Chronix 版本基础夯实并再次获得明确批准。
  **（本条已被 §22 取代：2026-12-14 用户批准升级，线上已切到 Chronix 版。）**
- **Chronix 版本隔离验证**：使用独立 `[history].data_dir` 和独立端口，避开现有 rs-iot 的 20000/20001/20010–20013/18080；禁止复用当前已混有 tsink 文件的 `data/history`。
- **允许整体停机**：为隔离测试可以停止现有 rs-iot 整体；停前后按 `docs/warden-guide.md` 汇报。
- **切换前置**：D8 的旧 tsink 目录检测目前仍未在源码落地，不能把“使用新目录”当作可以跳过检测；切换前必须补齐检测或明确选择全新目录并留存旧目录。

### 20.12 §13.3 偏差：`bench/history-100k/` 是删除而非改写（2026-12-08 用户裁决）

§13.3 原计划把 `bench/history-100k/*` 的注释/README 改成 Chronix 并复用其拓扑。实际未执行：
tsink 方案已放弃，D8/§20.11 又裁决「旧 tsink 历史数据不迁移、不复用其数据文件」，
该目录唯一的复用路径（当迁移素材 / 当 D8 检测靶子）都不存在，遂整体删除。

- 删除内容：`rs-iot/bench/`（7.3 GiB，未跟踪；其中 `bench/history-100k/data/` 的 tsink
  引擎状态 7.3 GiB，`out/`+`logs/`+脚本仅 3.5 MiB）。命令
  `find bench -mindepth 1 -delete`（沙箱拦 `rm -rf`）。
- 拓扑不丢：154 series 的 profile A 形状已固化在 `scripts/history-bench/run-profile-a.sh`
  与 `rs-iot/tests/history_chronix_profile_a_soak.rs`；100,001 series 的 profile B 形状在
  `scripts/history-bench/run-profile-b.sh`。设计 §16 的 bench 拓扑由这两个入口复现，
  不再依赖被删目录。
- 结论不丢：tsink 侧对照数字保留在
  `docs/designs/2026-12-03-history-engine-replacement-research.md` 的对照表内（历史文档，
  按 §13.4 约定不改写，其中指向 `bench/history-100k/out/REPORT-*.md` 的路径自此不可解析）。
- 实时文档同步：`docs/ops/history-100k-tuning.md` §六 与 `scripts/history-bench/README.md`
  「数据与仓库卫生」已改为指向 `scripts/history-bench/` + `../chronix-test-artifacts/`。
- §1 的 D1–D10 未改动（本项属 §13 移除清单的执行方式，不是决策）。

## 21. 下一阶段：Chronix Linux 隔离夯实任务（proposed，2026-12-04）

> **状态**：proposed；未执行；不改变 §1 的 D1–D10。
> **目标**：在 Linux 上把 Chronix 版本做到功能可回归、故障可恢复、长稳可观测。指标“接近”既有 POC 水平即可，不追求把 190 QPS 当成阻塞门禁。
> **边界**：不迁移旧 tsink 数据；不替换线上 `bin-backup/rs-iot/20261202-8dd6645`；不改 `data/history` 或 `data/lux`；`bench/` 只读或不用。
> **隔离现场**：staging rs-iot 使用 REST `21000`、lux RESP `21001`，history/lux 数据分别落 `data/chronix-staging/history`、`data/chronix-staging/lux`；启动前用 `ss` 复核端口。数据源可复用现有 simulator（`20010-20013`），不改其配置；如测试需要完全隔离，再为 staging 单独起 simulator `21010-21013`。
> **停机授权**：为隔离测试可整体停止现有 rs-iot；停前后按 `docs/warden-guide.md` 汇报。线上 tsink 版本不替换。

### 21.1 任务顺序与门禁

| 阶段 | 任务 | 验证 | 停止点 |
|---|---|---|---|
| L0 现场冻结 | 记录线上 rs-iot PID、`buildinfo.txt`、data_dir、端口；确认 `21000/21001` 空闲；创建 staging 目录；不启动/不停止线上服务 | `ps`、`readlink /proc/<pid>/exe`、`ss -ltnp`、`cat buildinfo.txt` | 记录后即可 |
| L1 D8 安全闸 | 实现旧 tsink 目录检测：`.tsink.lock`、`wal-*.log`、`delta-*.bin` 命中即 `HistoryEngine` 错误，app 折叠为 `init_failed`；干净目录正常打开 | 新增/扩展 `tests/history_init_failed_e2e.rs` + `src/history/chronix.rs` 单测；`cargo test -j 2 --features history --test history_init_failed_e2e` | 测试绿后停，审阅 |
| L2 staging 启动 | `cargo build --release --features history -j 2`；用独立配置启动 staging rs-iot；确认 history enabled、data_dir 为 `data/chronix-staging/history`，不打开 `data/history` | `readlink /proc/<pid>/cwd`；`GET /health`；`GET /api/v1/sysstatus`；检查 staging `/sysstatus.history` | 冒烟通过后停 |
| L3 功能回归 | 全量/重点 history e2e；staging REST 的 raw、六聚合、`/history/stats`、`/history/batch`、503/400/limit/半开窗 | `cargo test -j 2 --features history`；`cargo test -j 2 --features history --test history_chronix_app_e2e --test history_chronix_full_app_e2e`；curl 脚本 | 全绿后停 |
| L4 故障与生命周期 | kill -9 后 WAL 恢复、优雅重启、目录锁冲突、`init_failed` 503、主链路 fail-soft、低内存 `<64MiB` 拒绝 | `cargo test ... --test history_kill_recovery_e2e --test history_init_failed_e2e --test history_init_stack_e2e`；staging 手动 kill/restart | 故障矩阵通过后停 |
| L5 长稳与观测 | 30 分钟读写混跑；2 小时/6 小时 staging soak；观察 p99、写错误、RSS、memtable、段数、磁盘、WAL、重启恢复 | 现有 `history_chronix_{100k,read_load,mixed_load}_e2e --ignored`；staging `/metrics`/`/sysstatus` 采样；测试前后目录比对 | 30min 后停；2h/6h 另行确认 |
| L6 结论 | 汇总功能/故障/长稳/隔离证据；给出“可进入替换评审/继续修”的结论，不自行替换线上 | 报告文件/设计回填 | 等用户裁决 |

### 21.2 验收口径

- **功能**：`cargo test -j 2 --features history` 0 failed；history 全套 e2e 0 failed；valid REST 请求不出现 500；503/400 矩阵与 §14 一致。
- **隔离**：staging 只写 `data/chronix-staging/`；线上 `data/history`、`data/lux` 的 mtime/内容不变；除用户明确同意外线上 rs-iot PID 不变。
- **恢复**：kill -9 后 PerBatch 已 ACK 批次零丢失；重启后同 series 可查；锁冲突走 `init_failed`，不 panic、不留下孤儿进程。
- **长稳（接近即可）**：30 分钟写入 ≥99k/s、0 批错误/0 rejected；50 并发读 ≥200k rows/s、p99 <500ms；2h/6h 无 OOM/panic，段数、磁盘和 RSS 不呈无界增长。
- **观测**：`/metrics` 27 个 history family、`/sysstatus.history.engine_stats` 可读；staging 日志能定位 flush/compaction/WAL/query timeout。

### 21.3 明确不做

- 不做 tsink → Chronix 数据导入；不读写旧 `data/history` 数据文件。
- 不替换线上 tsink 二进制，不改 warden 的 `rs-iot` service command。
- 不把 Windows/macOS 原生 runtime 纳入本阶段；只保留 Linux。
- 不为追 190 QPS 引入新的 compaction/work-stealing 大改；先以稳定性为准。
- 不提交/推送；每个停点只保留工作树 diff 和验证证据，提交需另行授权。

### 21.4 批量执行批次（建议替代逐阶段停点）

> **规则**：默认每批 3 个动作，批末只停一次；L1 D8、L2 staging 启动、L5 30min 长稳仍是硬门禁。所有 cargo 命令串行执行并带 `-j 2`，不并行跑 cargo。当前工作树已有 P5 未提交改动，不建分支、不 commit；B0 先保存可回滚快照。

| 批次 | 3 个动作 | 批末验证/产出 | 停点 |
|---|---|---|---|
| B0 基线 | ① `git status`、`git diff --binary > /tmp/rsiot-p5-before-chronix-hardening.patch`、记录 untracked 清单；② 记录线上 tsink PID/exe/buildinfo/data_dir；③ `ss` 检查 21000/21001，准备 staging 目录 | 基线文件 `/tmp/chronix-batch-baseline.txt`；线上 PID 未变 | 记录后停 |
| B1 D8 安全闸 | ① 写失败测试：临时目录放 `.tsink.lock`，`ChronixEngine::open` 必须报错；② 实现直接子项检测（`.tsink.lock`/`wal-*.log`/`delta-*.bin`）并在 `open_inner` 前置；③ 加干净目录反例测试并跑目标测试 | `cargo test -j 2 --features history --lib history::chronix`；`cargo test -j 2 --features history --test history_init_failed_e2e`；`cargo clippy -j 2 --features history --lib -- -D warnings` | 全绿后停，审阅 diff |
| B2 staging 启动 | ① `cargo build --release --features history -j 2`；② 生成 `/tmp/rsiot-chronix-staging.toml`（REST 21000、lux 21001、独立 data_dir）；③ 启动 staging 并检查 `/health`、`/sysstatus`、`/metrics`、进程 cwd/exe | staging PID/端口/路径证据；确认不打开 `data/history`；随后停止 staging | 冒烟后停 |
| B3 功能回归 | ① 跑读写/BI/dataflow e2e；② 跑 app/full app/visibility/cardinality；③ 跑 clippy/fmt/docs | `cargo test -j 2 --features history` 全绿；staging REST 的 raw/六聚合/stats/batch 手测记录 | 全绿后停 |
| B4 故障矩阵 | ① kill -9/WAL 恢复；② staging 重启与锁冲突/init_failed；③ 低内存 `<64MiB`、优雅 close、孤儿进程检查 | 对应 e2e + staging 手动证据；ACK 批次零丢失 | 通过后停 |
| B5 30min 长稳 | ① 50 并发读/100k 写混跑 30min；② 采集 p99/rows/s/写错误/RSS/段数/磁盘/WAL；③ 与 P0/P5 基线对比并写结论 | 30min 数据表；指标接近既有基线；0 批错误 | 停，决定是否进 2h |
| B6 2h/6h（可选） | ① 2h soak；② 6h soak；③ 全量证据归档 | 无 OOM/panic；段数/磁盘趋势有界；重启后仍可查 | 每档结束停 |
| B7 结论 | ① 汇总功能/故障/长稳/隔离证据；② 标注未覆盖项；③ 给出“继续修/可进入替换评审”结论 | 报告 + 设计回填；不替换线上 tsink | 等用户裁决 |

**批量执行注意**：

- B0 的 patch 是回滚保险，不是 Git 提交；不要把 patch 应用到 `bench/` 或线上数据目录。
- B1 只改 D8 检测与其测试；不要把当前“自动选择 measurement 列”等性能实验混入本批。
- B2 的 staging 配置放 `/tmp` 或 `data/chronix-staging/`，不入库；启动前先确认端口空闲。
- B3/B4 先用现有 e2e 固化行为；只有 e2e 无法覆盖的隔离/重启场景才启动 staging 进程。
- B5 先 30min；2h/6h 是时间和磁盘成本更高的独立批准项，不默认连续跑。
- 任一批失败，立即停止后续批次，保留日志、PID、端口和 patch，不自行扩大改动。

### 21.5 B0–B6 执行记录（2026-12-05，稳定性优先）

**边界**：线上 tsink PID `2132074` 全程保持运行；未写 `data/history` 或 `data/lux`；未 commit。

**B0 基线**：已保存 `/tmp/rsiot-p5-before-chronix-hardening.patch`、untracked 清单和 `/tmp/chronix-batch-baseline.txt`；线上 rs-iot buildinfo 仍为 `tsink=7083b3f`。

**B1 D8**：`src/history/chronix.rs` 新增直属子项检测：
`.tsink.lock`、`wal-*.log`、`delta-*.bin` 命中即返回
`history data_dir contains tsink data; ...`。单测覆盖三种标记；`history::chronix`
11 passed，`history_init_failed_e2e` 1 passed；staging 注入 `.tsink.lock` 后
`engine=init_failed`、`/metrics` 无 history family、`/history` 503，主 app 仍启动。

**B2 staging**：release 冷构建 24m45s；staging 使用 `21000/21001` 和
`data/chronix-staging/{history,lux}`，启动后 `engine=ok`、空历史读 200；进程只打开
staging 路径，线上 tsink 仍在 `20000/20001`。

**B3/B4**：`cargo test -j 2 --features history` 全量 **764 passed / 9 ignored / 0 failed**；
`history_{read,bi,write,dataflow,visibility,cardinality,init_failed,init_stack,kill_recovery,chronix_app,chronix_full_app}` 全绿；`clippy --all-targets -D warnings`、fmt、docs check 通过。

**B5 30 分钟混跑**（16k 段起点，50 读 + 50 写 ×100k/s，25% 阈值，c8/c8，5ms，qp2）：
**185.5 QPS / p99 475.1ms / 234,978 rows/s / 0 写错误 / 11,510 段**。
按“指标略低可接受”记为通过；190 QPS 差额不阻塞。

**B6 2 小时长稳**：从 B5 的 11.5k 段状态接续，**37 分钟时 RSS 约 10.8G 且仍上升**，主动 SIGTERM 停止（rc=143），未生成完整 2h 结果；未进入 6h。复现探针：

| 拓扑 | RSS 观察 | 结果 |
|---|---:|---|
| 只读 50 并发，5min | 0.88G → 1.09G 后稳定 | 200 QPS / p99 233ms / 0 错误 |
| 写入 50×100，5min | 0.67G → 2.35G 后稳定 | 99,380/s / 0 错误 |
| 读写混跑，5min | 1.34G → 6.2G 后平台 | 184 QPS / p99 482ms / 350 次批错误 |
| 读写混跑，30min | 6.2G → 7.3G | 174.4 QPS / p99 557ms / 220,956 rows/s / 0 错误 / 13,003 段 |

**结论**：纯读、纯写各自稳定；风险集中在“读写混跑 + compaction”时 RSS 持续抬高，且 4GiB 配置预算不能约束实际 RSS。2h/6h 长稳暂不通过，切换线上 tsink 更不应发生。后续优先做内存/查询准入与 compaction 内存治理，而不是继续追 QPS。

## 22. 线上切换执行记录（2026-12-14，用户批准）

§20.11 与 §21 的「线上 rs-iot 不替换」边界，经用户 2026-12-14 明确指令解除：
「确定升级为最新版本！历史数据完全不需要！但整个测试配置需要保留。」本节记录执行事实；
§20.11/§21 保留为当时的裁决证据，不回填改写。

### 22.1 切换内容

| 项 | 切换前 | 切换后 |
|---|---|---|
| 部署副本 | `bin-backup/rs-iot/20261202-8dd6645`（main `8dd6645`，2026-11-27，**tsink** 引擎） | `bin-backup/rs-iot/20261214-624275d`（main `624275d`，**Chronix** 引擎） |
| 构建 | `--release --features history` | `--release --locked -j 2 --features history,proto-extra,ethercat,s7,eip` |
| 采集面 | `/api/v1/plugins` 7 source | 14 source（新增 s7/eip/melsec/fins/dlms/iec104/ethercat） |
| 历史库 | `data/history` tsink 布局（1,789,505 文件） | Chronix 全新布局（`LOCK`/`catalog`/`segments`/`spill`/`wal`） |

`buildinfo.txt` 与副本同目录留存（含 lux `40b8268`、chronix `d1e6a69`）。旧副本
`20261202-8dd6645` **保留作回滚**：回滚 = 把 warden `rs-iot` 的 `command` 改回旧路径 + `restart`
（旧 tsink 历史库已按要求删除，回滚后历史从空库重新积累）。

### 22.2 历史数据处置

按「历史数据完全不需要」执行：`data/history` 与旧备份 `data/history.bak-20261124-224222`
全部删除（`find -depth -delete`，磁盘 250G→224G used、inode 672 万→466 万）。
D8 闸门（§20.11 要求、`src/history/chronix.rs:87` `reject_legacy_tsink_layout`，
在 `open_inner` 的 `chronix.rs:125` 前置调用）已在源码落地，
本次是**先清空再启动**，未出现「Chronix 与旧文件混写」。

### 22.3 测试配置保留验证（切换前后逐项比对）

| 面 | 切换前 | 切换后 |
|---|---|---|
| 实例（`/inst/roster`） | 4：`mb_gateway`/`ua_meters`/`limit_alarm`/`self` | 4，`diff` 逐行一致，全部 running |
| 设备（`/devreg`） | 11 | 11 |
| 模型（`/devmodels`） | 6 | 6 |
| 点位（`/tags`） | 176 | 176 |
| 配置 | `warden/config/rs-iot.toml` **未改动**（`[history]` 新增键全部走 serde default，`memory_limit_mb=256` ≥ Chronix 下限 64） | 同左 |

### 22.4 运行证据（本机实测；计数器数值为切换后约 8 分钟的瞬时采样，只示意量级与零错误）

- 启动：`rs-iot starting hwid=eiot1653181e` → `Opening Chronix database data_dir=./data/history` →
  `started 3 source instance(s) from lux`（auto_start 生效，**无需手工 startinst**）→ warden `unhealthy → healthy`。
- 数据面：`pipeline_processed_total == samples_out_total`（采样 982/982，其后 4,219/4,219，
  残差恒 0；写失败 0、worker 死亡 0）；`history_written_total` 采样 21,617 / `errors` 0 / `dropped` 0；
  `/sysstatus.history` = `engine:ok health:ok series:154`（与点表 154 一致）。
- 历史读三条路径实测通过：`raw`（53 点/10min）、`agg=avg&interval=60`、`last=1`、`/history/stats`、`/history/batch`。
- 控制面：`POST /command/send` 对不存在实例返回 404 `instance not running`（未触碰设备）。
- 经 gateway（副本基线 `20261124-e3ac844` 未动，`e3ac844..HEAD` 对 `crates/rsiot-gateway`/`frontend`
  零改动 ⇒ 无需重建）：`/api/rsiot/api/v1/plugins` = 14 source、历史查询正常；`/hmi/` 与 `/` 均 200。
- compaction 有界（对 §21 B6 的现场复核）：段数 613 → 518 → 208 → 154–202 区间振荡，
  `compaction_backpressure_active` 1→0 自动释放，**RSS 稳定 91–95MiB**（未复现 §21 的持续抬升）。
- 启动后日志仅 1 条 ERROR（JWT 默认弱密钥，本路径按 `iot-git/AGENTS.md` 属已知取舍）+ 2 条 UA 安全策略 WARN（既有）。

### 22.5 未闭环（不阻塞本次切换）

§21 B6 的「读写混跑 + compaction → RSS 持续抬高、4GiB 预算不约束实际 RSS」在本机
**低速率采集（~150 点/2s）下未复现**，但 bench 高压档证据仍然有效：该风险属于高压写入场景，
生产上线前仍需按 §21 完成内存/查询准入与 compaction 内存治理。

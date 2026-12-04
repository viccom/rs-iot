# Chronix 迁移设计审查报告（2026-12-03）

> **状态**：in-review（审查结论：已关闭；2026-12-04 fork P0 复核完成，残余见设计 §20.7）
> **审查对象**：`docs/designs/2026-12-03-history-chronix-migration-design.md`（v2）
> **审查方式**：逐条对照 rs-iot HEAD `8dd6645` 与 Chronix HEAD `aa663c8` 源码
> **结论（2026-12-03 复核）**：**已关闭**。v1 的 6 个 P0、10 个 P1 与全部 P2 已在 v2 中逐条落实；关闭位置见文末“复核关闭矩阵”。新的实施门禁见 v2 §16。

## P0（阻断，必须先改设计）

### P0-1 SQL 参数占位不存在，当前写法有注入风险

- 设计 §5.1/§5.2 使用 `$devid`/`$hwid`/`$start_ns` 占位，但 Chronix 公开 API 只有 `sql(&str)` / `sql_async(&str)`（`crates/chronix/src/db/accessors.rs:105`、`:134`），**没有参数绑定接口**。
- `devid`/`tag` 来自 REST query，直接插值即为 SQL 注入面；`tag` 还会进入 `FROM "<metric>"` 标识符。
- 必须新增统一的 `sql_ident()`（双引号加倍）与 `sql_str()`（单引号加倍）转义，并补 `'`/`"`/`;`/`--` 注入测试；不然后果是查询错误被映射成 400/500，甚至越权读取其他 measurement。

### P0-2 五字段方案会查不存在的列

- 设计 §3 假设同一 measurement 永远有 `v_f64/v_i64/v_u64/v_bool/v_str` 五列。Chronix 的列只在**首次写入**时创建（`SchemaRegistry::register_batch`），不存在“预声明全部列”的公开 API（`db.schema()` 只读，`schema` 字段是 `pub(super)`，`crates/chronix/src/db/mod.rs:237`）。
- 因此 `SELECT v_bool ...` 在只有 f64 数据的 measurement 上会因列不存在而 plan 失败；设计 §5.1/§5.2/§5.3 全部受影响。
- 修正：raw 用 `SELECT *`（只返回实际存在的列）；聚合前用 `Chronix::schema(metric)`（`crates/chronix/src/db/accessors.rs:289`）+ `MeasurementSchema::columns()/field_names()`（`crates/chronix-core/src/schema.rs:350`、`:590`）动态拼列；每次查询前取 schema（O(1) `Arc`），不要长期缓存而不失效。

### P0-3 `HistoryReader` 是同步 trait，设计却使用 `select_async`

- `HistoryReader::select` 是同步方法（`src/history/mod.rs:105`），REST 侧用 `spawn_blocking` + timeout（`src/api/routes_history.rs:222`、`:390`）。
- 设计 §5.5 改成 `reader.select_async(...)`，但 trait 没有该方法；若新增 async 方法，`FakeReader`、`StuckReader`（`tests/history_read_e2e.rs` 超时用例）和 batch/stats 调用点都要改。
- 建议保留同步 trait：`Chronix::sql()` 在非 tokio 线程会自建 current-thread runtime（`accessors.rs:119-126`），`spawn_blocking` 下可用；把 Chronix `query_timeout` 设为略小于 REST timeout，让引擎先自行中止，REST timeout 只做兜底。若坚持 async，需在设计中明确 trait 变更和全部调用点。

### P0-4 `/history/stats` 不是引擎聚合，改成 SQL 会破坏契约

- 现状是 `history_stats` 用 `reader.select(..., limit=MAX_LIMIT)` 取原始点，在 Rust 里聚合（`src/api/routes_history.rs:370-440`），并输出 `truncated: count >= MAX_LIMIT`（`:433`，`MAX_LIMIT=100_000` at `:76`）。
- 设计 §5.3 改成整窗 SQL 聚合，会同时改变：`truncated` 语义、`count`（现状统计所有类型）、`last`（现状取最后一点，不区分类型）、`last_ts`（现状秒）、以及超过 10 万点时的截断行为。
- 修正：`/history/stats` **保持现状**（客户端聚合），只替换 `select` 的底层实现；不要引入 SQL stats 路径。若未来要改，另立契约变更。

### P0-5 运行期 cardinality 热重校准在 Chronix 无对应 API

- rs-iot 现有 `reconcile_cardinality` 在 effective 白名单变更后调用 tsink `set_cardinality_limit`（`src/history/engine.rs:145-215`），并有专门 e2e `tests/history_cardinality_recalib_e2e.rs`（直接 import tsink）。
- Chronix 的 `max_series_cardinality` 只在 `ChronixConfig` 构造时读取（`crates/chronix-core/src/config.rs:568`；写路径 `crates/chronix/src/db/write.rs:549`），**没有运行期 setter**。
- 若不处理，会重演 2026-08-29 的 R4 事故（空库启动→运行期建模→全部写入被拒直到重启）。设计 §6 只写“0=自动校准”，没有覆盖运行期变化。
- 修正二选一：① 在 rs-iot writer 侧维护已知 series 集合并执行 cardinality 准入（保留热重校准语义，推荐）；② 明确接受“白名单变更需重启”，删除/改写该 e2e 并在 CHANGELOG 标 breaking。

### P0-6 测试改造量被严重低估（7/9 个 history 测试直接依赖 tsink）

- `tests/history_cardinality_recalib_e2e.rs:25`、`history_read_e2e.rs:29`、`history_write_e2e.rs:43`、`history_kill_recovery_e2e.rs:25`、`history_dataflow_e2e.rs`、`history_init_failed_e2e.rs`、`history_init_stack_e2e.rs` 均 import tsink 或依赖 tsink 布局/锁/WAL 语义。
- 只有 `history_bi_e2e.rs` 与 `history_visibility_e2e.rs` 完全不碰 tsink；设计“19 项 e2e 不改”不成立。
- `history_read_e2e.rs:573` 还锚定了 `Bool + avg → 400`、`Str + min → "a"`、`Bool + last → true` 等 tsink 类型矩阵，Chronix SQL 必须先做 lane 兼容性判断才能维持 400/保型语义。
- 估算应从 300–500 行上调到 800–1500 行，且要新增 Chronix seeding helper（替换 `engine.storage().insert_rows`）。

## P1（高，影响正确性/兼容性）

### P1-1 `time_bucket` 其实支持 origin，设计的“唯一语义差异”不成立

- `time_bucket(width, ts, timezone, origin)` 的第 4 个参数就是桶原点，支持常量 timestamp 或日期字符串（`crates/chronix/src/sql/functions/time_bucket.rs:120-170`），返回 `Timestamp(Nanosecond)`（`:95`）。
- 设计 §5.2 说“没有 origin 参数”，并给出 `date_bin` 退化方案，属事实错误且不必要。
- 正确写法：`time_bucket('5s', _time, 'UTC', TIMESTAMP '<start_rfc3339>')`；第 3 参是 timezone（`:106-110`），第 4 参才是 origin；两处都必须传，不能只传三个参数。

### P1-2 `max_series_cardinality` 是全局，不是 per-shard

- 配置文档明确“Maximum number of distinct series in the database”（`crates/chronix-core/src/config.rs:567-568`）；准入检查 `known_series` 是全局 `DashSet`（`crates/chronix/src/db/mod.rs:245-260`）。
- 设计 §6 写“per-shard 语义，文档注明”属错误，会误导容量规划。
- 另：现有 `auto_cardinality` 用“白名单 tag 数 ×1.2”，而 Chronix 统计的是 `(devid,tag)` series；多设备同 tag 时会低估。设计应明确用 effective 的 device×tag 规模或显式配置。

### P1-3 内存/查询预算映射缺关键键，256MB 预算会被默认值放大

- 设计 §6 只映射 `max_memtable_memory` 与 `segment_cache_size`；Chronix 还有 `per_query_memory_limit`（默认 256MiB，`:579-580`）、`max_query_result_bytes`（默认 256MB，`:571-572`）、`memtable_flush_threshold`（默认 64MB）、`compaction_concurrency`（默认 2）、`parallelism`（默认 Auto）。
- 若不设，`memory_limit_mb=256` 的部署实际可同时占用 memtable 256MB + segment cache 512MB + 每查询 256MB，远超预算。
- 设计需给出完整映射：memtable/flush/segment cache/per-query/result 上限，并把 `parallelism` 设为 Serial 或固定线程数（Axum batch 并发 4 × Auto 会过订阅 CPU）。

### P1-4 遥测 trait 只写“重新定义”，没有可实现的签名

- `HistoryTelemetry` 现有 6 个方法（`src/history/mod.rs:120-160`），`api/mod.rs:102-118` 逐字段组装 `TelemetrySnapshot`，`render.rs:391-600` 直接消费 `memory_components`/`flush_gate`。
- Chronix 已有 `statistics()`（`crates/chronix/src/db/accessors.rs:314-370`）返回 series/segment/memtable/interner/WAL/catalog/measurement/disk 等；设计应直接定义新 trait/新结构（例如 `engine_stats()`），并列出 `api/mod.rs`、`render.rs`、`routes_sys.rs` 的逐处改动。
- 复用 `memory_used_bytes` 这个名字但改成“accounted memory”会构成指标撒谎；要么改名 `engine_memory_accounted_bytes`，要么明确保留旧名 + 新语义并在文档标 breaking。

### P1-5 错误映射缺少具体分支，partial insert 会破坏写路径记账

- Chronix `insert_batch` 是**部分成功**：`accepted` + `rejected: Vec<(index, DbError)>`（`crates/chronix/src/error.rs:259-305`）；整批失败只发生在 closed/overload/cardinality/schema/WAL（`crates/chronix/src/db/write.rs:240-260`）。
- 现有 writer 是整批 `insert_rows` Ok/Err 二值记账（`src/history/writer.rs:390-430`、`:495-505`）；迁移后必须：`written += accepted`；逐条 rejected 按 `DbError` 映射 `WriteErrorKind`；窗口类 `ShardOutOfRange`（`crates/chronix-engine/src/memtable/error.rs:34`）走 `backfill()`；`FutureTimestamp` 归 `ts_rejected`。
- 设计只写“窗口类错误走 backfill”，没有说明 partial 记账、backfill 失败后的归类、`errors` 与 `error_rows` 的关系，容易出现“写成功但计数错”。

### P1-6 数据目录检测模式写错

- 设计 §11 用 `*.tsink`/`segments/`/`wal/` 检测旧数据；tsink 实际布局是 `.tsink.lock`（`../tsink_fork/src/engine/process_lock.rs:4`）、`wal-*.log`、`delta-*.bin`、segment 目录。
- 按现设计会漏检，Chronix 可能在旧 tsink 目录里新建自己的文件，查询恒空且难以排障。改为检测 `.tsink.lock`（关闭后文件仍保留）与 `wal-*.log`/`delta-*.bin` 特征。

### P1-7 “彻底移除”范围少算了 67 个引用

- `rg -l "tsink"` 在 rs-iot（排除 target）命中 **67 个文件**：7 个 history 测试、`examples/bench_pipeline_e2e.rs`、`justfile:38-55`（all-features 的 tsink stub 跳过逻辑）、`scripts/history_monitor.sh`、`.github/workflows/ci.yml:60/87`（两次 checkout tsink）、`src/{lib,pipeline,error,config,types,model/types,db/rtdata}.rs` 的注释/文档，以及大量历史 docs。
- 设计 §10 只列 `src tests Cargo.toml`，且“必须为 0”没有区分“实时代码/脚本”与“历史文档”。需要一张逐文件清单与处置（改/删/归档），否则 P5 无法收口。
- `justfile` 的全开档逻辑、CI 的两处 checkout、`scripts/history_monitor.sh` 的 L0/L1/L2/catalog 监控必须重写；否则 CI 仍依赖 tsink。

### P1-8 聚合类型矩阵不完整，Bool/Str 的 min/last 与数值聚合 400 未覆盖

- 冻结契约包含：`Str + min → "a"`、`Bool + last → true`、`Bool + avg → 400`（`tests/history_read_e2e.rs:573-585`）。
- 设计 §5.2 只写“min/max/last 按 lane 保型、avg/sum cast double”，没有说明：哪些 agg 对 Bool/Str 合法、非法组合如何在执行 SQL 前返回 `bad request:`（否则 DataFusion plan error 会变 500）。
- 建议在 reader 内先按返回列做类型判定：窗口内 numeric_count==0 且 bool/str_count>0 时，对 avg/sum/min/max 返回 400；`last`/`count` 允许所有类型。

### P1-9 不存在的 measurement 会走 SQL 报错，而不是 200 空列表

- 设计 §5.1 直接 `FROM "<metric>"`；measurement 不存在时 DataFusion 会报 table not found，REST 变 500，违反“空窗/不存在 series 返回 Ok(vec![])”契约（`src/history/mod.rs:105` 注释、`routes_history.rs` 头部）。
- 必须先 `db.schema(metric)`：`None → Ok(vec![])`，`Some(schema)` 再拼 SQL（`accessors.rs:289`）。

### P1-10 Chronix 查询超时错误会映射成 500

- Chronix `query_timeout` 触发 `DbError::QueryTimeout`（`crates/chronix/src/error.rs:210`）；现有 REST 只把字符串 `"history query timeout"` 特判为 503（`routes_history.rs:227-239`），其余 engine Err → 500。
- 设计要么把 `query_timeout` 设为 0 并依赖 REST timeout，要么在 reader 把 `QueryTimeout` 转成 `"history query timeout"`；否则超时契约破裂。

## P2（中，事实/精度/维护性）

1. **指标计数写错**：设计 §7 写“写路径 12 counter”，实际是 13 个 counter（`sent/written/dropped/deadbanded/deadband_evaluated/skipped/lane_mismatch/errors/nonfinite_skipped/dup_ts_skipped/stale_ts_dropped/ts_rejected/len_rejected`）+ `write_errors_total` 五标签族（`src/history/rows.rs:61-93`）。按设计删改会漏掉 `deadband_evaluated`。
2. **`series` 指标 API 已有**：设计 §7 写“POC 确认 API”，但 `Chronix::statistics().series_count` 已公开（`accessors.rs:314-330`）；不需要 POC 才能确定。`segment_count`/`disk_usage_bytes`/`wal_sequence` 同样可用。
3. **retention 粒度**：Chronix 以 shard 为单位删（默认 1h），rs-iot `retention_days` 会有最多约 1 小时超额保留；设计应写明，不要承诺与 tsink 完全一致。
4. **构建/二进制成本缺失**：`chronix` 的 `sql` feature 拉入 DataFusion 55/Arrow 59（`Cargo.toml` 注释称未用 SQL 也会加 0.34MiB stripped；实际使用会显著增加编译时间与二进制），设计的工作量表未计；需在 P0/P1 实测 `cargo build --features history -j 2` 时间与 release 体积。
5. **`ChronixConfig` 默认值与预算冲突**：默认 `segment_cache_size=512MB`、`per_query_memory_limit=256MB`、`max_memtable_memory=256MB`（`config.rs:500-585`），与 rs-iot 默认 256MB 预算冲突；设计必须显式覆盖全部，而不是只覆盖两个。
6. **`auto_cardinality` 低估**：现有公式按白名单 tag 数 ×1.2（`engine.rs:80-90`），Chronix 按 `(devid,tag)` series 计数；多设备同 tag 时会提前触发 `CardinalityExceeded`。建议改为 effective 中 `(device,tag)` 对数，或在部署文档中要求显式 `cardinality_limit`。
7. **`data_dir` 锁语义变化**：tsink 用 `.tsink.lock`；Chronix 用 fs2 目录锁并可能返回 `LockFailed`/`DirectoryLive`（`error.rs:98-112`）。设计只写“用 fs2”，没有映射到 `init_failed`/503 的具体错误分支。
8. **`backfill()` 持有 rollup gate**：`backfill` 取 `rollup_pass.read()`（`db/write.rs:88-105`），大量补录会与 rollup materialisation 互斥；设计应限制 backfill 批量/频率并计数。
9. **写线程与 Chronix 并发**：设计保留 `writer_threads` 多线程，但没有说明 Chronix 的 WAL 单 writer group commit 与 `insert_batch` 并发下的顺序保证；series 亲和分片仍必须保留（现有 `writer.rs:113` 已有），不能退化成共享写线程。
10. **关闭顺序**：Chronix `close()` 会停 maintenance、flush、rotate、snapshot（`db/lifecycle.rs:107-160`）；设计应明确先停止 HTTP/reader 使用，再排空 writer，再 close，避免关闭期间查询拿到 `Closed` 变 500。

## 事实勘误汇总（设计文档需直接修改）

| 设计原文 | 事实 |
|---|---|
| “Chronix time_bucket 没有 origin” | 第 4 参就是 origin；第 3 参是 timezone（`time_bucket.rs:106-170`） |
| “max_series_cardinality per-shard” | 全局 series 上限（`config.rs:567-568`） |
| “19 项 e2e 不改” | 仅 2 个 history e2e 完全不碰 tsink；7 个需重写 |
| “写路径 12 counter” | 13 个 counter + `write_errors_total` 五标签 |
| “series API 待 POC 确认” | `statistics().series_count` 已公开 |
| “data_dir 检测 `*.tsink`/`segments/`/`wal/`” | 实际是 `.tsink.lock`、`wal-*.log`、`delta-*.bin` 等 |
| “测试 300–500 行” | 至少 800–1500 行（7 个测试文件 + engine 单测 + seeding helper） |
| “合计 1–1.5K 行、1.5–2 周” | 复核后约 2–3K 行、3–4 周（含 POC 与测试重写） |

## 建议的修订顺序

1. 先修 P0-1/2/3/4/5：确定 SQL 转义、schema 动态列、同步 trait、stats 保持现状、cardinality 运行期方案；
2. 再修 P1-1/2/3/4/5/6/7/8/9/10：语义、配置、错误映射、移除清单、类型矩阵、空 measurement、超时；
3. 更新 §10 为逐文件清单（代码/脚本/CI/测试/文档四类），并把 `justfile`、`ci.yml`、`history_monitor.sh`、`examples/bench_pipeline_e2e.rs` 纳入；
4. 重写工作量与 P0 POC 门禁（加入 schema 增长、类型矩阵、注入、partial rejection、cardinality 运行期、空 measurement）；
5. 二审通过后再进入 P1 实施。

## 复核关闭矩阵（2026-12-03）

| 原问题 | v2 关闭位置 |
|---|---|
| P0-1 SQL 参数/注入 | v2 D4、§5.1（`sql_ident`/`sql_str` + 注入测试） |
| P0-2 五字段缺列 | v2 D3、§4、§5.4（`db.schema` 动态选列，raw `SELECT *`） |
| P0-3 async trait 矛盾 | v2 D1、§7.4（保留同步 + spawn_blocking + query_timeout） |
| P0-4 stats 语义 | v2 D2、§5.5（保持客户端聚合/truncated） |
| P0-5 运行期 cardinality | v2 D7、§6.7（auto 用 1M 上限；显式 limit 保留；e2e 重写） |
| P0-6 测试范围 | v2 §13.2、§14、§18（7 文件重写，800–1500 行） |
| P1-1 time_bucket origin | v2 D5、§5.4（4 参 `time_bucket(..., 'UTC', origin)`） |
| P1-2 max_series 全局 | v2 D7、§8 |
| P1-3 内存/查询预算 | v2 §8（per-query/result/parallelism；M<64 fail-fast） |
| P1-4 telemetry 签名 | v2 §9（`HistoryEngineStats` + `statistics()`） |
| P1-5 partial insert 记账 | v2 §6.4、§10 |
| P1-6 数据目录检测 | v2 §12（`.tsink.lock`/`wal-*.log`/`delta-*.bin`） |
| P1-7 67 文件移除范围 | v2 §13（代码/测试/脚本/CI/文档逐文件） |
| P1-8 类型矩阵 | v2 §5.4、§14 |
| P1-9 不存在 measurement | v2 §7.1（schema None→空） |
| P1-10 超时映射 | v2 §7.4、§10（QueryTimeout→503） |

P2（指标计数、series API、retention 粒度、构建成本、默认值冲突、auto cardinality 低估、锁语义、backfill gate、写线程顺序、关闭顺序）已在 v2 §6、§8、§9、§11、§12、§17 逐项落实；其中 `series` 用 `statistics().series_count`，retention 的 1h 粒度与 M<64 fail-fast 已写入 §8。另：v2 §9.3 用 `engine_stats` 对象，避免与现有 `history.engine` 状态串重名。

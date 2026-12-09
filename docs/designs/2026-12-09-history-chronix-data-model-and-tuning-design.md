# Chronix 数据建模与调参设计：应用场景驱动的表设计、切分与参数约束

> **状态**：accepted（表设计/参数约束分析已定稿；参数外置与 flush 修复待实施）
> **日期**：2026-12-09
> **实施**：未开始（本文件是设计定稿；参数外置清单见 §7，flush 耦合修复见 §6.4）
> **代码**：现状映射 `src/history/chronix.rs`；配置面 `src/config.rs`；压测入口 `tests/history_chronix_profile_a_soak.rs`
> **测试**：`tests/history_chronix_profile_a_soak.rs`、`scripts/history-bench/run-profile-a.sh`、`scripts/history-bench/run-profile-b.sh`
> **遗留**：全部实施项——①`shard_duration`/内存切分比例/压缩编码外置（§7.2）；②`maintenance_interval` 与“未 flush 最长驻留时间”解耦（§6.4）；③按查询模式重做基准（§5）；④profile B 与 30 天容量验证
> **取代**：无（本文是 `2026-12-05-history-chronix-memory-and-segment-convergence-plan.md` 的建模层补充，不改变 D1–D10）

## 0. 摘要

Chronix 的存储模型是 **LSM 写路径 + 列式段文件 + 关系表 schema**：
measurement = 表，tag/field = 列，series = measurement + tag 值组合。
写路径是 WAL → memtable → 不可变 `.csx` 段 → 按 `(shard, measurement)` compaction。

本文回答三个问题：

1. **应用场景如何决定表设计**：measurement 粒度、tag 放置、shard 长度、flush/compaction 参数。
2. **参数之间的关系与约束**：段产生速率、compaction 吞吐、RSS 峰、读放大之间的定量关系。
3. **哪些引擎参数必须外置**：不同物联网/SCADA 场景差异很大，`HistoryConfig` 应暴露
   `shard_duration`、内存切分比例、压缩/编码策略等当前硬编码项。

核心结论（均有实测或源码依据）：

- **段产生速率 = 有数据的 measurement 数 ÷ flush 间隔**。这是段数治理的第一公式。
- **`max_group`（单 `(shard, measurement)` 组内活动段数）由 flush 频率与 compaction
  吞吐决定，与 measurement 总数无关**；合并 measurement 只降总段数/组数，不降 `max_group`。
- **表设计决定读放大**：一点位一 measurement 时，单设备单点位查询要扫该 measurement
  下全部设备的数据；设备数越多读放大越大。
- **2026-12-09 的 10h 80k/s 长跑 `max_group=184` FAIL，根因不是引擎 10h 能力上限，
  而是 R3 把 `maintenance_interval=5s` 兼作“未 flush 最长驻留时间”**，导致
  20.5 MiB 就 flush（健康档是 614 MiB），段产生速率放大约 30 倍。

## 1. Chronix 存储机制速览（与本文相关的部分）

```
Point{ series_key: SeriesKey{measurement, tags}, fields, timestamp }
  → 准入（未来时间/乱序窗口/cardinality/schema）
  → WAL append（一批一 record；PerBatch/PerWrite fsync）
  → memtable（SkipMap，key=(series_hash, ts, canonical)）
  → flush：按 measurement 切 Arrow RecordBatch → 写 .csx 列式段
  → catalog manifest 登记（segment/schema/tombstone/wal_floor）
  → compaction：按 (shard, measurement) 合并同组段
```

- **一个 flush = 每个 measurement 一个 segment**（单 measurement 超 256 MiB 才再切）。
  见 `chronix-engine/src/memtable/flush.rs` 的 `write_batch_chunk`：按 measurement batch
  生成 job，每个 job 一个 `.csx`。
- **segment 内部**：列式 row group（默认 65,536 行/组），每列专用编码
  （时间戳 Pco/Delta-of-Delta、浮点 Chimp/ALP、整数 delta/FOR、字符串字典、bool bitmap），
  再做 LZ4/Zstd；每列带 min/max/null/sum/distinct stats；tag 列带 bloom filter。
- **排序**：段内按 `measurement → tag（基数从低到高）→ timestamp` 排序
  （`segment/writer.rs:314`），所以同 series 的时间上相邻。
- **时间分片**：`shard_duration`（rs-iot 硬编码 1h）。compaction 永不跨 shard。
- **表**：`measurement` 即表；schema 列有 `Timestamp/Tag/Field` 三种角色，
  按需创建、可演进、持久化到 catalog。**支持一张表多个 tag 列**。

## 2. 表设计：measurement 粒度是第一决策

### 2.1 三种建模

设现场有 D 台设备，每台 P 个点位（同模板），写入速率 R 点/秒。

| 建模 | measurement 数 | series 数 | 每次 flush 段数 | 适合查询 | 主要代价 |
|---|---:|---:|---:|---|---|
| **A. 一点位一 measurement（当前 rs-iot）** | P | D×P | P | 按点位查、全厂同点位聚合 | 单设备单点位查询读放大 ×D；总段数 ×P |
| **B. 一张大表 + 点位 tag** | 1 | D×P | 1（或按大小切） | 单设备多点位、跨点位分析 | 单段大；点位名进 tag；schema 需统一 |
| **C. 一设备一 measurement** | D | D×P | D | 单设备全部点位 | 段数 ×D；measurement 数随设备增长 |

当前 rs-iot 是 A：`SeriesKey::new(&row.tag, tags!{devid, hwid})`
（`src/history/chronix.rs` 的 `insert_history_rows`）。

### 2.2 800 设备 × 100 点位的例子

- **measurement 数 = 100**（点位名去重后），**series 数 = 80,000**。
- 80k 点/秒时，flush 阈值 614 MiB ≈ 57s 触发一次 flush，一次约 455 万点。
- 一次 flush：100 个 measurement × 每个 1 段 = **100 段**，每段约 45,600 行
  （800 series × 57 点），通常 1 个 row group。
- 段产生速率 ≈ 100 ÷ 57 ≈ **1.75 段/秒**，c8 compaction 可消化。
- 查询“某设备某点位 1 小时”：1 measurement × 63 段 × 45,600 行 ≈ **287 万行扫描**，
  取 3,600 点 → **800× 读放大**（segment 级 bloom 无法剪掉，因为每段都含全部 800 devid）。
- 查询“全厂某点位”：同样 287 万行全部有用，是高效形状。

### 2.3 选择准则

1. **点位名是否有界/模板化**：有界 → A 或 B 均可；无界（任意用户输入）→ 必须 B，
   否则 measurement 数无限增长，每次 flush 段数失控。
2. **主导查询**：
   - 单设备单点位 → A 仍有 ×D 读放大；B 靠 row-group 剪枝也难剪掉同点位其他设备；
     真正解法是按 devid 聚簇的物理排序/索引（Chronix 当前没有，需引擎扩展）。
   - 单设备多点位 → B 明显优于 A（A 要发 P 次查询）。
   - 全厂单点位聚合 → A 最优。
3. **schema 独立性**：A 每点位独立 schema，类型/单位不互相污染；B 需要统一字段列
   （`v_f64/v_i64/...`）或稀疏列。
4. **总段数预算**：A 的组数 = P × shard 数；B 的组数 = shard 数。
   30 天 retention、1h shard：A = 100×720 = 72,000 组；B = 720 组。

## 3. 切分：shard、flush、compaction 的职责边界

| 机制 | 负责什么 | 不负责什么 |
|---|---|---|
| **shard（时间分片）** | 时间剪枝、retention 删除粒度、compaction 边界 | 不是 flush 触发器；不是“攒一小时才写盘” |
| **flush** | memtable → 段文件 | 不合并旧段 |
| **compaction** | 合并同 `(shard, measurement)` 段、去重、应用 tombstone | 不跨 shard；不负责把数据写盘（flush 已做） |

常见误解：**“每小时 compaction 一次然后 flush 到硬盘”**。实际是：
- flush 由 memtable 阈值（或时间触发）决定，与 shard 边界无关；
- compaction 由维护线程周期性触发，逐组做，受 pass budget 限制；
- shard 只决定“哪些段属于同一组、能被合并”。

### 3.1 shard 长度权衡

- **短 shard**（如 10min）：时间剪枝细、retention 精度高；但组数多、总段数下界高、
  小段比例高。
- **长 shard**（如 6h/1d）：组数少、段更大更少；但单次 compaction 任务大、查询时间剪枝粗、
  乱序容忍窗口的绝对时间变长。
- **约束**：`retention ≥ shard_duration`（引擎校验）；`ooo_tolerance_shards` 是 shard 单位，
  shard 越长乱序容忍的绝对时间越长。
- **总段数下界**（无跨 shard compaction）：`measurement 数 × ceil(retention / shard)`。
  这是结构性下界，调 compaction 并发消不掉。

## 4. 参数关系与约束（定量）

### 4.1 段产生速率

```
段产生速率 S_seg = M_active / T_flush
T_flush ≈ memtable_flush_threshold / (R × bytes_per_point)
```

- `M_active`：该 shard 内有数据的 measurement 数（不是 series 数，不是点数）。
- `bytes_per_point`：memtable 内估算，profile A 实测约 135 B/点（含索引与 entry 开销）。
- 例：M=154、threshold=614 MiB、R=80k → T≈57s、S_seg≈2.7 段/s。
- 例：M=154、threshold=20.5 MiB（本次 10h 的时间触发）、R=80k → T≈2s、S_seg≈77 段/s。

### 4.2 compaction 消化速率

```
S_digest ≈ compaction_concurrency × (1 / T_task) × segments_per_task_effective
```

- `T_task` 受分配器、磁盘、单段行数影响；jemalloc 下 profile A 单轮 4–25s（c8/c16）。
- 健康条件：**S_digest ≥ S_seg**，否则 `max_group` 单调上升。
- `compaction_count_trigger` / `compaction_size_tier_threshold` 决定“多少段才值得合”；
  阈值越低合并越频繁、写放大越大；越高 `max_group` 稳态越高。
- `compaction_pass_budget_secs` 与 `compaction_max_tasks_per_pass` 保证一轮不会饿死写路径；
  代价是单轮可能做不完，靠下一轮轮转。

### 4.3 RSS 峰

```
RSS_peak ≈ RSS_trough + k × compaction_concurrency × 单任务工作集
```

- 实测（profile A）：c16 峰 8,111 MiB > 6 GiB；c8 峰 4,773 MiB 通过。
- `compaction_max_inflight_bytes` 现在按**解码后工作集**计（DEV-9 修正），才真正约束峰值。
- flush 侧峰值由 `memtable_flush_threshold` 与 flush 期间的双份物化决定；
  `flush_concurrency` 越高，同时物化的 measurement 越多。

### 4.4 读放大

```
单 series 查询扫描行数 ≈ 该组段数 × 段行数
读放大 ≈ 扫描行数 / 目标行数 ≈ D（一点位一 measurement、段内不按 devid 聚簇）
```

- 剪枝层次：时间范围（catalog）→ tag 倒排索引 → segment bloom → row-group bloom/stats。
- 一点位一 measurement 时，segment 级 tag 剪枝对 devid 无效（每段都含所有 devid）；
  row-group 若只有 1 个组（45,600 行 < 65,536），也剪不掉。

### 4.5 约束汇总表

| 参数 | 影响 | 约束/边界 |
|---|---|---|
| `shard_duration` | 组数、总段数下界、retention 粒度、乱序绝对窗口 | `retention ≥ shard`；当前硬编码 1h（待外置） |
| `memtable_flush_threshold` | flush 频率、段大小、段产生速率 | 5%–30% 内存预算（rs-iot 校验）；越高段越少但峰越高 |
| `max_memtable_memory` | 写反压硬上限 | 必须 > flush 阈值；否则 flush 前就拒绝写入 |
| `flush_concurrency` | flush 并行度、flush 期内存峰值 | 1..=1024；measurement 多时才有意义 |
| `compaction_concurrency` | 消化吞吐、RSS 峰 | 1..=1024；c8 是 profile A 实测折中 |
| `compaction_count_trigger` / `size_tier_threshold` | 合并频率、稳态 `max_group` | 2..=32；越低写放大越大 |
| `compaction_max_input_bytes` | 单任务输入上限 | 超限切分；0=不限 |
| `compaction_max_inflight_bytes` | 单轮工作集上限 | 解码后口径；0=不限 |
| `compaction_pass_budget_secs` / `max_tasks_per_pass` | 单轮时长/任务数 | 防止饿死写路径；0=不限 |
| `maintenance_interval_secs` | 维护轮询 + **未 flush 最长驻留**（R3 耦合） | 1..=3600；**当前兼作 flush 时间触发器** |
| `wal_sync_ms` / `wal_group_commit_delay_ms` | 持久性/吞吐 | 0=PerWrite；delay 聚合小批 |
| `wal_size_limit_mb` | WAL 轮转 | 单文件上限；影响回放时长 |
| `ooo_tolerance_shards` | 乱序容忍 | shard 单位；越大允许越旧数据 |
| `max_active_queries` / `query_parallelism` | 查询并发/并行 | 0=不限/Serial；防内存过订阅 |
| `cardinality_limit` | series 上限 | 0=自动 1,000,000（D7） |
| `retention_days` | 保留期 | 以 shard 为单位删除 |

## 5. 按应用场景的设计食谱

### 5.1 工业 SCADA（模板化点位，按设备看板）

- 点位名有界（模板），设备数中等（百~千级）。
- 主导查询：单设备多点位、历史趋势、报警回放。
- 建议：**B 或 A+B 混合**——若“单设备多点位”是主场景，用一张大表 + `{devid, tag_name}`；
  若点位 schema 差异大，按点位组拆成少量 measurement。
- shard：1h（趋势查询窗口多为小时/天）；retention 30 天。
- flush：阈值取 15%–25%，`maintenance_interval` 不要低于 60s（避免时间触发小 flush）。
- compaction：size-tiered(2)，c8，trigger 4。

### 5.2 大规模 IoT（设备多、点位少、上报稀疏）

- 设备数万~百万，每设备几个点位，上报间隔秒~分钟。
- 主导查询：单设备最新值/短窗趋势、按设备聚合。
- 建议：**B（一张或少数几张表）**，measurement 数固定；`tag_name` 做列。
- shard：1h 或更长（稀疏数据小段多，短 shard 会放大段数）。
- flush：靠时间触发（稀疏数据可能很久达不到阈值），但**时间触发要用独立键**（§6.4），
  且不要太短（60s+）。
- `cardinality_limit` 显式设置，避免无限 series。

### 5.3 高频采集（振动/波形，单设备几千点）

- 点位多有界，写入速率高，单查询常按设备+时间段。
- 建议：**C（一设备一 measurement）** 或按采集单元分表；shard 短（10min~1h）以获得细剪枝。
- flush 阈值偏高（20%–25%）减少段数；compaction 并发按内存预算调。
- 读放大靠时间剪枝 + row-group；按设备分表天然把设备维度放进 measurement。

### 5.4 无界点位名（用户自定义/脚本生成）

- **必须 B**：点位名进 tag 列，measurement 数固定。
- 高基数 `tag_name` 会增大 tag 索引和 bloom；需要评估 cardinality 上限。

## 6. 2026-12-09 10h 长跑：参数耦合的实证

### 6.1 结果

命令：`bash scripts/history-bench/run-profile-a.sh --duration 36000 --rate 80000 --read-qps 250 --tag 10h-80k`
（systemd timer 2026-12-09 00:00 启动；结果目录
`chronix-test-artifacts/history-bench-runs/20261209-0000-10h-80k/`）

```
elapsed=36002.5s written=2,876,478,110 sent=2,876,478,110
errors=0 dropped=0 send_fail=0 read_errors=0
rows/s=246,508 write_rows/s=79,897 p99=20ms
max_rss=2,733.5MiB max_group=184 compaction_failures=0 max_deferred=1,579
rss_trough_slope=0.37MiB/min rss_gen_drift=22.9MiB/h
max_active_queries=8/8
VERDICT: FAILURES: max_group
```

13 项门禁 12 过、1 失败：`max_segments_per_group 184 <= 8 -> FAIL`（99.4% 采样 >8，
总段数峰值 21,875）。

### 6.2 根因

- R3（fork `e52661c`，2026-12-08）让 flush 线程把 `maintenance_interval` 当作
  “未 flush 数据最长驻留时间”：`max_unflushed_age = maintenance_interval`
  （`chronix/src/maintenance.rs:112`）。
- soak 脚本设 `maintenance_interval_secs=5`。80k/s 下每 ~5s 就触发一次小 flush：
  实测冻结 memtable 仅 **20.5 MiB**（健康档 614 MiB，2h 证据里 `flush_inflight≈645–649 MB`）。
- 段产生速率从 ~2.7 段/s 放大到 ~25–30 段/s（9h 内 894 个 flush 窗口 vs 2h 证据 64 个），
  c8 compaction 追不上 → `max_group` 持续上升。
- 对照：同参数 80k/s 2h（R3 之前）`max_group=4`、段数峰值 926、64 个 flush 窗口。

### 6.3 这次不是什么

- 不是“引擎跑不了 10 小时”：0 写错误、0 读错误、RSS 峰 2.7 GiB、drift 22.9 MiB/h 全部健康。
- 不是“measurement 太多导致 max_group”：`max_group` 是单组深度，与 measurement 总数无关。
- 不是“读路径退化”：p99 20ms——但读压测查的是独立 seed shard，**没有测到 184 段组的读放大**。

### 6.4 修复方向

1. **解耦（根治）**：新增 `max_unflushed_age_secs` 独立配置；`maintenance_interval`
   只做维护轮询，不再隐式触发 flush。rs-iot 暴露该键，默认 60s。
2. **最小修正**：soak/高负载档把 `maintenance_interval_secs` 设为 60（或直接不依赖时间触发）。
3. **补测量**：读压测增加“查询 live shard（正在积压的组）”的延迟采样，否则
   `max_group` FAIL 与实际查询退化之间缺直接证据。
4. 修复后**全新数据目录**重跑 10h；旧目录段状态已污染，不可复用。

## 7. 参数外置提案

### 7.1 原则

- **场景差异大**：SCADA/IoT/高频采集在 measurement 粒度、shard、flush 节奏上需求不同，
  硬编码无法适配。
- **安全默认**：所有新键给保守默认值，保持现有行为零漂移；校验范围与引擎约束一致。
- **可观测**：每个新键在 `/sysstatus` 或日志里回显生效值，避免“配了但没生效”。

### 7.2 建议新增的 `[history]` 键

| 键 | 默认 | 范围 | 理由 |
|---|---|---|---|
| `shard_duration_secs` | 3600 | 60..=86400，且 ≤ retention | 当前硬编码 1h（`src/history/chronix.rs:154`）；场景差异最大的一项 |
| `max_unflushed_age_secs` | 60 | 1..=3600 | 与 `maintenance_interval_secs` 解耦（§6.4 根治） |
| `memtable_memory_percent` | 35 | 10..=60 | 当前硬编码 35%（`max_memtable_memory`） |
| `segment_cache_percent` | 25 | 0..=50 | 当前硬编码 25%；N4 未接线，外置后可设 0 |
| `per_query_memory_percent` | 15 | 5..=40 | 当前硬编码 15% |
| `query_result_percent` | 10 | 0..=30 | 当前硬编码 10% |
| `compression` | lz4 | lz4/zstd/none | 当前用引擎默认 LZ4；冷数据/容量敏感场景可选 zstd |
| `zstd_level` | 3 | 1..=22 | 仅 zstd 有效 |
| `float_encoding` | chimp | chimp/gorilla/alp/patas | 当前用引擎默认；传感器数据可 A/B |
| `wal_max_unflushed` | 引擎默认 | 1..=1_000_000 | 稀疏场景 WAL 轮转控制 |
| `future_write_tolerance_secs` | 3600 | 0..=86400 | 设备时钟漂移场景 |

### 7.3 校验与联动

- `shard_duration_secs ≤ retention_days×86400`（引擎已有校验，rs-iot 前置检查）。
- `memtable_memory_percent + segment_cache_percent + per_query_memory_percent +
  query_result_percent ≤ 95`（与 §8 的 95% 预算口径一致）。
- `flush_threshold_percent < memtable_memory_percent`（否则 flush 阈值高于硬上限，永远触发不了）。
- `max_unflushed_age_secs` 与 `maintenance_interval_secs` 独立校验；日志回显两者。

### 7.4 不建议外置的项

- `row_group_size`、`target_segment_size_bytes`：与编码器/内存强耦合，误配会直接 OOM，
  保持引擎默认；确有需要再按场景加 preset（如 `history.preset = "scada" | "iot" | "high-frequency"`）。
- `bloom_fpr`：默认 1% 足够；高基数场景由引擎自动处理。
- compaction 内部切分常量：已有 `compaction_max_input_bytes`/`max_inflight_bytes` 两个上层键，
  不再向下暴露。

## 8. 与现有文档的关系

- 迁移设计与 D1–D10：`docs/designs/2026-12-03-history-chronix-migration-design.md`
  （本文不改变任何 D 决策；`shard_duration` 外置属 §20 实施偏差范畴）。
- 内存/段数收敛与长跑证据：`docs/designs/2026-12-05-history-chronix-memory-and-segment-convergence-plan.md`
  （§1 门禁、§9.5 N1–N7、10h 之前的 2h 证据）。
- 部署调参操作手册：`docs/ops/history-100k-tuning.md`（本文给出“为什么”，那边给出“怎么配”）。
- 可复现压测入口：`scripts/history-bench/README.md`。

## 9. 未验证与后续

- **B 建模（一张大表）未实测**：本文对读放大/段数的判断来自 schema 与排序源码推演，
  需要 profile A/B 之外的第三种 shape（同点位多设备）做基准验证。
- **按 devid 聚簇/索引未实现**：Chronix 当前段内排序是 `measurement → tag(基数升序) → ts`，
  没有“按指定 tag 聚簇”的配置；单设备查询单点位的 ×D 读放大是结构性限制。
- **跨 shard compaction（N6）未实现**：30 天总段数下界仍是 `M × ceil(R/shard)`。
- **10h 修复后重跑未做**：§6.4 的解耦方案落地后需全新目录重跑 10h，并补 live-shard 读延迟。
- **profile B / 30 天容量 / WAL ≥512 MiB 回放**：仍按收敛计划 §7/§8 排期。

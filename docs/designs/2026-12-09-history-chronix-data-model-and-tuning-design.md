# Chronix 数据建模与调参设计：应用场景驱动的表设计、切分与参数约束

> **状态**：partially-implemented（v3 定稿；批次 A/B 已实施；C 读 shape 基线已采集；F `last_value` 已实施（2026-12-11）；既有 `max_group` 门禁记录见优化计划）
> **日期**：2026-12-09（v1 同日定稿；v2 吸收 TDengine 对照；v3 按源码逐条复核并补 compaction 层级机制）
> **实施**：批次 A（fork `480ee52`、rs-iot `b4616ae`）；批次 B（fork `170021b`、rs-iot `161bf85`）；批次 C 测试 `a5c4241`（读基线已落盘，30min `max_group=17` FAIL，D 未启动）；批次 F（fork `284d38f`、rs-iot `1e3a395`，2026-12-11）
> **代码**：现状映射 `src/history/chronix.rs`；配置面 `src/config.rs`；压测入口 `tests/history_chronix_profile_a_soak.rs`
> **测试**：`tests/history_chronix_profile_a_soak.rs`、`scripts/history-bench/run-profile-a.sh`、`scripts/history-bench/run-profile-b.sh`
> **遗留**：③内存比例/压缩编码外置（§9；`shard_duration` 已在批 A 落地）；④读 shape 基线已采集，但扫描放大未测（§10.3）；⑤已关闭——`last_value` 已接入（§10.4）；⑥按 tag 聚簇的引擎扩展（§10.5，需先由 ④ 证明收益）
> **取代**：无（本文是 `2026-12-05-history-chronix-memory-and-segment-convergence-plan.md` 的建模层补充，不改变 D1–D10）

## 0. 摘要

Chronix 的存储模型是 **LSM 写路径 + 列式段文件 + 关系表 schema**：
measurement = 表，tag/field = 列，series = measurement + tag 值组合。
写路径是 WAL → memtable → 不可变 `.csx` 段 → 按 `(shard, measurement)` compaction。

本文是 rs-iot + Chronix 下一阶段改进的基础文档，回答四个问题：

1. **应用场景如何决定表设计**：measurement 粒度、tag 放置、shard 长度、flush/compaction 参数（§2、§3）。
2. **参数之间的关系与约束**：段产生速率、compaction 吞吐、反压、RSS 峰、读放大之间的定量关系（§4）。
3. **TDengine 的"一设备一表"路线能借鉴什么、不能借鉴什么**（§7）。
4. **下一步改什么、按什么顺序改、怎么验证**（§10）。

核心结论（均有实测或源码依据；源码引用以 `chronix-fork@0b6580b`、rs-iot `b64bc47` 为准）：

- **段产生速率 = 有数据的 measurement 数 ÷ flush 间隔**。这是段数治理的第一公式；
  写入速率只通过"多久填满 memtable"间接进入。
- **`max_group`（单 `(shard, measurement)` 组内活动段数）由 flush 频率与 compaction 吞吐决定，
  与 measurement 总数无关**；合并 measurement 只降总段数/组数，不降 `max_group`。
- **表设计决定读放大**：一点位一 measurement 时，单设备单点位查询要扫该 measurement 下全部设备
  的数据；读放大 ≈ 设备数 D。TDengine 用"采集点 = 表"消除这一点，但代价是表数 = 采集点数。
- **Chronix 已有基于 `max_group` 的写反压**（`>4×trigger` 后每批 sleep，封顶 500ms），
  但 2026-12-09 的 10h 跑证明它**挡不住持续小 flush**：`max_group` 在第 1 小时就到 175，
  之后呈 **2–3 小时周期的有界振荡**：compaction 把它压到 ~13–30，新一轮 flush 又推到 150+
  （峰值 164–184）；从第 1 小时起**没有任何采样点 ≤8**（全程 99.4% >8）。
- **10h 跑的根因是 R3 把 `maintenance_interval=5s` 兼作"未 flush 最长驻留时间"**，
  典型 20.5 MiB、峰 82 MiB 就 flush（健康档 614 MiB），flush 间隔从 ~112s 缩到 ~5s，
  段产生速率放大约 20 倍。
- **2026-12-09 的 C 基线补上了下一层事实**：A/B 后 30min、80k/s、50 写者 + 50 读者仍出现
  `max_group=17`、backpressure 15.1%、`max_deferred=142`。A 已把 flush 窗口拉长，
  但 compaction 的 in-flight/轮次预算在 154 个 measurement 的持续 flush 下仍不足；
  峰值采样点存在 `active_queries=0`，不能归因于读者。详见优化计划 §8.2。
- **`max_group` 卡在 184 的深层机制是 size-tiered 的 Tiny 层"不毕业"**（§4.7）：
  每次 flush 每段仅 ~136 KB（<1 MiB），2 合 1 后仍在 Tiny 层；10h 关闭后 18,667 段
  **100% Tiny**，compaction 做了 77,160 个任务却在层内空转。由此得到
  **flush 阈值下界 `≥ M_active × 1 MiB`**（profile A ⇒ ≥154 MiB）；三次已有长跑方向吻合，
  而**默认配置 256 MiB×10%=26 MiB 低于这个下界**。

**v2 修订记录**（相对 v1）：①`bytes_per_point` 由 135 修正为 **72**（按 2h 健康档反推），
§2.2/§4.1 的 flush 间隔与段行数随之重算；②纠正"Chronix 反压只观测不背压"的错误——反压存在
但挡不住时间触发的小 flush（§4.3）；③新增 §1.1 剪枝四层次、§7 TDengine 对照与借鉴矩阵、
§10 按依赖排序的改进路线；④补 §6.1 逐小时分布，说明 `max_group` 是稳态积压而非尖峰。

**v3 修订记录**（逐条对照 `chronix-fork@0b6580b` 源码复核）：①新增 §4.7 size-tiered
层毕业机制与 flush 阈值下界公式，并用三次长跑做事后检验；②修正 §1.1——series bloom 在
rs-iot 两 tag 查询下**是启用的**，失效原因是布局让 bloom 无信息量，不是没启用；
③§10.4 按 `last_value` 真实实现改写（LVC 只是加速、memtable 点是候选非答案、tombstone
逐时间戳检查、tags 必须给全）；④§10.2 补 WAL `max_unflushed_wals=4` 与 aged-flush 兜底
是两个独立维度；⑤§9.2 `wal_max_unflushed` 默认值由"引擎默认"明确为 4；⑥§11 补公式
的检验边界与 profile B 下的预算冲突。

## 1. Chronix 存储机制速览（与本文相关的部分）

```
Point{ series_key: SeriesKey{measurement, tags}, fields, timestamp }
  → 准入（未来时间/乱序窗口/cardinality/schema）→ apply_backpressure（按 max_group sleep）
  → WAL append（一批一 record；PerBatch/PerWrite fsync）
  → memtable（SkipMap，key=(series_hash, ts, canonical)）
  → flush：按 measurement 切 Arrow RecordBatch → 写 .csx 列式段
  → catalog manifest 登记（segment/schema/tombstone/wal_floor）
  → compaction：按 (shard, measurement) 合并同组段
```

- **一个 flush = 每个 measurement 一个 segment**（单 measurement 超 256 MiB 才再切）。
  `chronix-engine/src/memtable/flush.rs` 的 `write_batch_chunk` 按 measurement batch 生成 job，
  每个 job 一个 `.csx`。
- **segment 内部**：列式 row group（引擎与 rs-iot `[history].row_group_size` 默认均为
  4,096 行/组，允许 1..=65,536；见 §10.5 补充），每列专用编码
  （时间戳 Pco/Delta-of-Delta、浮点 Chimp/ALP、整数 delta/FOR、字符串字典、bool bitmap），
  再做 LZ4/Zstd；每列带 min/max/null/sum/distinct stats；**tag 列带 segment 级与 row-group 级 bloom**。
- **排序**：段内按 `measurement → tag（基数从低到高）→ timestamp` 排序
  （`segment/writer.rs`），所以同 series 的时间上相邻。
- **时间分片**：`shard_duration`（rs-iot 硬编码 1h）。compaction 永不跨 shard。
- **写反压**：`db/write.rs` 的 `apply_backpressure` 读 `max_segments_per_shard_measurement`，
  超过 `4×compaction_count_trigger` 后每批 `park_timeout`（10ms/超量段，封顶 500ms）。
- **表**：`measurement` 即表；schema 列有 `Timestamp/Tag/Field` 三种角色，
  按需创建、可演进、持久化到 catalog。**支持一张表多个 tag 列**。

### 1.1 查询剪枝的四个层次（读放大的决定因素）

| 层次 | 依据 | 一点位一 measurement、多设备共享时的效果 |
|---|---|---|
| 时间范围 | catalog 的 `min/max_timestamp` | 有效（按 shard/flush 段剪） |
| tag 倒排索引 | `TagInvertedIndex`：tag 值 → segment 集合 | **无效**：每个 segment 都含全部 devid |
| segment 级 bloom | tag 列整段 bloom | **无效**：同上 |
| series bloom（segment 级） | 完整 series key 的 bloom | **启用**（rs-iot 的 `WHERE devid AND hwid` 恰好覆盖 schema 全部 tag，`complete_series_key` 为 Some）；但布局 A 下每段都含全部 series ⇒ bloom 对每段都答"可能在"，**正确但无信息量** |
| row-group bloom / 列 stats | 每 row group 的 tag bloom | **仅当单个 row group 不含全部设备**才有效；旧 65,536 行组下布局 A 的每个 RG 仍覆盖全部 devid ⇒ 剪不掉；改 4,096 后单 RG 设备数下降，开始有效（§10.5 补充） |

结论（改动前 65,536 行组基线）：在"同点位多设备共段"的布局下，devid 过滤的 segment/RG 级剪枝失效，
退化为**逐行过滤**（DataFusion 在 Arrow batch 上做 `devid = …` 的行级比较），
读放大 ≈ 该 measurement 在窗口内的全部行数 ÷ 目标 series 行数 ≈ D。改为 4,096 行组后，
row-group 级剪枝恢复部分效果，实际读放大取决于单 RG 内设备数（§10.5 补充）。

> 这是源码复核后对 v2 的修正：v2 写"segment 级 tag 剪枝无效"容易被读成 bloom 没启用。
实际是**启用且正确**，但布局让它的答案永远是"可能"。两者的修法不同：前者要修代码，
后者只需换布局（让每段只含少量 series）。

## 2. 表设计：measurement 粒度是第一决策

### 2.1 四种建模

设现场有 D 台设备，每台 P 个点位（同模板），写入速率 R 点/秒，retention R_t，shard S。

| 建模 | measurement 数 | series 数 | 每次 flush 段数 | 30 天总段数下界 | 单设备单点查询读放大 | 适合查询 |
|---|---:|---:|---:|---:|---:|---|
| **A. 一点位一 measurement（当前 rs-iot）** | P | D×P | P | P×⌈R_t/S⌉ | **×D** | 按点位查、全厂同点位聚合 |
| **B. 一张大表 + 点位 tag** | 1 | D×P | 1（超 256MiB 再切） | ⌈R_t/S⌉ | ×D（同点位设备仍在同段） | 单设备多点位、跨点位分析 |
| **C. 一设备一 measurement（TDengine 式）** | D | D×P | **D** | D×⌈R_t/S⌉ | **×1** | 单设备全部点位 |
| **D. 按设备分组（A/C 折中）** | D/G | D×P | D/G | (D/G)×⌈R_t/S⌉ | ×G | 单设备查询 + 段数可控 |

当前 rs-iot 是 A：`SeriesKey::new(&row.tag, tags!{devid, hwid})`
（`src/history/chronix.rs` 的 `insert_history_rows`）。

**关于 TDengine 的"一设备一表"（C）**：它把采集点做成表，单点查询零读放大，这是它的核心优势。
但在 Chronix 上 C 的 flush 段数 = D（800 设备 → 每次 flush 800 段），是 A 的 8 倍；
compaction 组数也 ×8。它**不能直接照搬**，除非引擎改为"按表切 flush"或"段内按表聚簇"（§10.5）。
折中是 D：每 G 台设备一个 measurement，tags={devid, tag_name}，读放大从 ×D 降到 ×G，段数只放大 D/G 倍。

### 2.2 800 设备 × 100 点位的例子（建模 A）

- **measurement 数 = 100**（点位名去重后），**series 数 = 80,000**。
- 80k 点/秒、72 B/点时，flush 阈值 614 MiB ≈ 112s 触发一次 flush，一次约 **895 万点**。
- 一次 flush：100 个 measurement × 每个 1 段 = **100 段**，每段约 **89,500 行**
  （800 series × 112 点），按改动前默认 65,536 行/组跨 2 个 row group。
- 段产生速率 ≈ 100 ÷ 112 ≈ **0.9 段/秒**，c8 compaction 可消化。
- 查询"某设备某点位 1 小时"（改动前 65,536 行组基线）：1 measurement × 32 段
  （每小时 32 次 flush）× 89,500 行 ≈ **287 万行扫描**，取 3,600 点 → **800× 读放大**
  （段内 2 个 row group 仍各含全部 800 设备，bloom 剪不掉；4,096 行组下的收益见 §10.5 补充）。
- 查询"全厂某点位"：同样 287 万行全部有用，是高效形状。
- 30 天总段数下界：100 × 720 = **72,000 段**（无跨 shard compaction，N6）。

### 2.3 选择准则

1. **点位名是否有界/模板化**：有界 → A/D 均可；无界（任意用户输入）→ 必须 B，
   否则 measurement 数无限增长，每次 flush 段数失控。
2. **主导查询**：
   - 单设备单点位 → C 最优（×1），D 次之（×G），A/B 最差（×D）。
   - 单设备多点位 → B 或 C（A 要发 P 次查询）。
   - 全厂单点位聚合 → A 最优（一个 measurement 内扫描）。
3. **schema 独立性**：A/D 每点位独立 schema，类型/单位不互相污染；B 需要统一字段列
   （`v_f64/v_i64/...`）或稀疏列。
4. **段数预算**：总段数下界 = measurement 数 × shard 数；先算预算再选粒度。
5. **rs-iot 现实约束**：REST `/history` 契约是 `(devid, tag, start, end)`，A 与 D 都能零改动适配；
   B 需要 reader 拼两个 tag 过滤；C 需要 measurement 名 = `devid+tag` 的编码规则。

## 3. 切分：shard、flush、compaction 的职责边界

| 机制 | 负责什么 | 不负责什么 |
|---|---|---|
| **shard（时间分片）** | 时间剪枝、retention 删除粒度、compaction 边界 | 不是 flush 触发器；不是"攒一小时才写盘" |
| **flush** | memtable → 段文件 | 不合并旧段 |
| **compaction** | 合并同 `(shard, measurement)` 段、去重、应用 tombstone | 不跨 shard；不负责把数据写盘（flush 已做） |

常见误解：**"每小时 compaction 一次然后 flush 到硬盘"**。实际是：
- flush 由 memtable 阈值（或时间触发）决定，与 shard 边界无关；
- compaction 由维护线程周期性触发，逐组做，受 pass budget 限制；
- shard 只决定"哪些段属于同一组、能被合并"。

### 3.1 shard 长度权衡

- **短 shard**（如 10min）：时间剪枝细、retention 精度高；但组数多、总段数下界高、小段比例高。
- **长 shard**（如 1d）：组数少、段更大更少；但单次 compaction 任务大、查询时间剪枝粗、
  乱序容忍窗口的绝对时间变长。
- **约束**：`retention ≥ shard_duration`（引擎校验）；`ooo_tolerance_shards` 是 shard 单位，
  shard 越长乱序容忍的绝对时间越长。
- **总段数下界**（无跨 shard compaction）：`measurement 数 × ceil(retention / shard)`。
  这是结构性下界，调 compaction 并发消不掉。
- **TDengine 的经验值**：文件组数（= `keep/duration + 1`）建议在 **10~100** 之间，且 `keep ≥ 3×duration`。
  套用到 rs-iot（30 天 retention）：

  | shard | shard 数 | 30 天段数下界（M=100） | 评价 |
  |---|---:|---:|---|
  | 1h（当前） | 720 | 72,000 | 远超 10~100 建议，组数过多 |
  | 6h | 120 | 12,000 | 仍偏多 |
  | 12h | 60 | 6,000 | 在建议区间上沿 |
  | 24h | 30 | 3,000 | 在建议区间内 |

  → **rs-iot 默认 `shard=1h` 对 30 天 retention 偏短**；外置后默认应随 retention 联动
  （`shard ≈ retention / 30~60`），而不是固定 1h。代价：单 shard 内数据量 ×24，
  compaction 单任务更大（需配合 `compaction_max_input_bytes` 切分）、时间剪枝粒度变粗。

## 4. 参数关系与约束（定量）

### 4.1 段产生速率

```
S_seg = M_active / T_flush
T_flush ≈ memtable_flush_threshold / (R × bytes_per_point)
```

- `M_active`：该 shard 内有数据的 measurement 数（不是 series 数，不是点数）。
- `bytes_per_point`：memtable 估算口径，**profile A 实测约 72 B/点**
  （2h 健康档：冻结 619 MiB ÷ 64 次 flush ÷ 每点 80k/s ⇒ 每次 ~899 万点）。
  引擎有 `memtable_estimate_tracks_real_allocation` 单测约束估算与真实分配的偏差。
- 健康档：M=154、threshold=614 MiB、R=80k → T≈112s、S_seg≈1.4 段/s
  （2h 证据实测 64 个 flush 窗口 / 7,200s ≈ 112s 一次，吻合）。
- 10h 实测：threshold 被时间触发压到典型 20.5 MiB、峰 82 MiB → T≈5s、S_seg≈20–30 段/s
  （实测每小时 75–114 个 flush 窗口，每次 ~154 段）。

### 4.2 compaction 消化速率与健康条件

```
S_digest ≈ compaction_concurrency / T_task × segments_per_task
健康条件：S_digest ≥ S_seg（持续成立）
```

- `T_task` 受分配器、磁盘、单段行数影响；jemalloc 下 profile A 单轮 4–25s（c8/c16）。
- `compaction_count_trigger` / `compaction_size_tier_threshold` 决定"多少段才值得合"；
  阈值越低合并越频繁、写放大越大；越高 `max_group` 稳态越高。
- `compaction_pass_budget_secs` 与 `compaction_max_tasks_per_pass` 保证一轮不会饿死写路径；
  代价是单轮可能做不完，靠下一轮轮转。

### 4.3 写反压：存在，但当前挡不住持续小 flush

`apply_backpressure`（`db/write.rs`）：`l0_count > 4×trigger` 后每批 sleep `min(10ms×超量, 500ms)`。

- 设计意图与 TDengine 的"STT 堆到 `3×trigger` 就阻塞 commit"**同源**。
- 这里的 `trigger` 是 `compaction_count_trigger`（soak 设 4；`compaction_size_tier_threshold=2`
  只管合并触发，不进反压公式）⇒ 反压阈值 16。
- 10h 实测：`max_group` 稳态 160–184（超量 ~170 ⇒ 每批 sleep 500ms 封顶），
  但段数仍持续上涨。原因：**反压只降写入速率，不减少每次 flush 的段数**；
  当 flush 由 5s 时间触发而非 memtable 阈值驱动时，sleep 500ms 只是让每 5s 的窗口少写一点，
  flush 照样发生、照样产生 154 段。
- 结论：反压是"防写爆"的保险，不是"治段数"的手段。治段数必须治 flush 频率（§10.1）。
- **观测缺口（批 B 已补）**：`chronix_compaction_backpressure_active` 已映射到 rs-iot
  `/metrics` 的 `rs_iot_history_engine_compaction_backpressure_active`，soak CSV 增加
  `backpressure_active` 列，`offline_gates.py` 报告反压采样占比（不设门禁）。实际触发率
  仍由批次 D 长跑验证。

### 4.4 RSS 峰

```
RSS_peak ≈ RSS_trough + k × compaction_concurrency × 单任务工作集
```

- 实测（profile A）：c16 峰 8,111 MiB > 6 GiB；c8 峰 4,773 MiB 通过；10h 跑峰 2,733 MiB
  （段小、compaction 任务小，所以峰反而低——这也说明 10h 的 FAIL 与内存无关）。
- `compaction_max_inflight_bytes` 现在按**解码后工作集**计（DEV-9 修正），才真正约束峰值。
- flush 侧峰值由 `memtable_flush_threshold` 与 flush 期间的双份物化决定；
  `flush_concurrency` 越高，同时物化的 measurement 越多。

### 4.5 读放大（修正：含段数维度）

```
单 series 查询扫描行数 N_scan ≈ N_segments(窗口内) × rows_per_segment × (1 − 剪枝率)
读放大 A = N_scan / N_target
布局 A（一点位一 measurement，无 devid 聚簇）：剪枝率≈0 ⇒ A ≈ D（设备数）
布局 C/D（按设备/设备组聚簇）：A ≈ G（组内设备数），C 时 G=1
```

- 剪枝率由 §1.1 四层决定；布局 A 下 devid 过滤的剪枝率接近 0。
- 注意：series bloom 与 RG bloom 都**在正常工作**（返回"可能在"），剪枝率接近 0 是
  因为每段/每 RG 都含全部设备——这是布局问题，不是索引 bug；换布局（§2.1 D/C）即可恢复剪枝。
- **10h 跑没测到这一点**：读压测窗口固定在 `seed_base = now−4h` 的 1,000 点独立 shard
  （`tests/history_chronix_profile_a_soak.rs`），p99 20ms 不代表 live shard 上 184 段组的查询延迟。
- **2026-12-09 C 基线（30min，80k/s）**：seed p99 33.6ms、live 266.8ms、single 41.9ms、
  agg 16.0ms。`single` 的 measurement 含 20 个 devid、共 20,000 行，只查 1 个 devid，
  p99 <100ms；`live` 明显高于 seed，符合“live shard 正在 flush/compaction”的预期。
  但 `query_inflight_bytes` 是全局 gauge，无法得到单 query 扫描行数，因此
  **不能用本基线证明 ×D 扫描放大已消失**（详见优化计划 §8.1）。

### 4.6 约束汇总表

| 参数 | 影响 | 约束/边界 |
|---|---|---|
| `shard_duration` | 组数、总段数下界、retention 粒度、乱序绝对窗口 | 批 A 已外置：未配置时 `retention/60`（1h..=1d）；显式 60..=86400 且 ≤ retention。**默认从 1h 变为 12h（30d），乱序窗口随之从 ±2h 变为 ±24h**；显式缩短会同比例收窄窗口 |
| `memtable_flush_threshold` | flush 频率、段大小、段产生速率 | 5%–30% 内存预算；**必须 < memtable 上限**；越高段越少但峰越高 |
| `max_memtable_memory` | 写反压硬上限（`TransientOverload`） | 必须 > flush 阈值 |
| `maintenance_interval_secs` | 维护轮询（compaction/retention 等） | 1..=3600；批 A 后**不再触发 flush**，与 `max_unflushed_age_secs` 独立 |
| `max_unflushed_age_secs` | 未 flush 数据最长驻留（低速率兜底） | 0..=3600；0=禁用；独立于 maintenance 轮询。**反压时让位，最坏驻留 = 10× 本值**（默认 ⇒ 600s） |
| `flush_concurrency` | flush 并行度、flush 期内存峰值 | 1..=1024；measurement 多时才有意义 |
| `compaction_concurrency` | 消化吞吐、RSS 峰 | 1..=1024；c8 是 profile A 实测折中 |
| `compaction_count_trigger` / `size_tier_threshold` | 合并频率、稳态 `max_group`、反压阈值（4×trigger） | 2..=32；越低写放大越大 |
| `compaction_max_input_bytes` | 单任务输入上限 | 超限切分；0=不限 |
| `compaction_max_inflight_bytes` | 单轮工作集上限 | 解码后口径；0=不限 |
| `compaction_pass_budget_secs` / `max_tasks_per_pass` | 单轮时长/任务数 | 防止饿死写路径；0=不限 |
| `wal_sync_ms` / `wal_group_commit_delay_ms` | 持久性/吞吐 | 0=PerWrite；delay 聚合小批 |
| `wal_size_limit_mb` | WAL 轮转 | 单文件上限；影响回放时长 |
| `ooo_tolerance_shards` | 乱序容忍 | shard 单位；**绝对窗口 = `shard_duration_secs × 本值`**，两个键必须一起看 |
| `max_active_queries` / `query_parallelism` | 查询并发/并行 | 0=不限/Serial；防内存过订阅 |
| `cardinality_limit` | series 上限 | 0=自动 1,000,000（D7） |
| `retention_days` | 保留期 | 以 shard 为单位删除 |

### 4.7 size-tiered 的"层毕业"机制：为什么小 flush 会让 `max_group` 卡在稳态

这是 10h 跑 `max_group=184` 的**深层机制**，v2 未写；源码与落盘段大小共同证实。

**分层定义**（`compaction/picker.rs` `SizeTier::classify`，按段**压缩后字节数**）：
`Tiny <1 MiB`、`Small 1–10 MiB`、`Medium 10–100 MiB`、`Large ≥100 MiB`。

**合并规则**（`pick_size_tiered`）：每个 `(shard, measurement)` 组内按层分组，
**同一层**段数 ≥ `compaction_size_tier_threshold` 才合并；整层作为一个任务（受
`compaction_max_input_bytes` 切分），输出 **1 个新段**，新段按大小重新归层。

**"毕业"含义**：N 个 Tiny 段合并后若输出 ≥1 MiB 就升入 Small，Tiny 层清空；
若输出仍 <1 MiB，它留在 Tiny 层，等下一次再和新来的 Tiny 段合并。

**两种 flush 尺寸下的命运完全不同**：

| | 健康档（614 MiB/flush） | 10h 实测（~20 MiB/flush，时间触发） |
|---|---|---|
| 每 measurement 每次段大小 | 614 MiB ÷ 154 ≈ **4 MB** → 直接落在 Small | 20.5 MiB ÷ 154 ≈ **136 KB** → Tiny |
| 首次合并 | Small 层 2 合 1 → 8 MB（Small/Medium 边界） | Tiny 层 2 合 1 → 270 KB，**仍是 Tiny** |
| 后续 | Medium/Large 层间合并，层数自然收敛 | Tiny 层反复 2 合 1，**永不毕业** |
| 落盘证据 | —（2h 数据目录已清理） | **18,667 段 100% Tiny**（均值 20 KB，最大 323 KB） |

**10h 落盘分布**（关闭后的 `data/segments/`，每个 shard 约 451–491 段）：
- ~200–217 段 **<10 KB**：刚 flush 的碎片，还没轮到合并；
- ~133–136 段 **250–310 KB**：Tiny 层内多轮合并的产物（约每 measurement 1 个）；
- 一个 measurement 在 shard 内应有 80k×3600/154 ≈ **187 万行**，合并后只到 ~300 KB
  ⇒ 合并远未完成，Tiny 层是"进多少、合多少、但永远出不去"的稳态。
- compaction 做了 **77,160 个任务**，单轮 **1.2–8.9s（均 3.5s）**，在途 **~1.9 GiB**
  （接近 `compaction_max_inflight_bytes=2 GiB` 上限）⇒ **不是 compaction 不干活，
  是它在 Tiny 层里空转**。

**推论**：
1. `max_group` 的形态是**有界振荡**（§6.1）：compaction 每轮把 Tiny 层整层合并
   （`max_tasks_per_pass=192` 足够覆盖 154 个 measurement），单轮 1.2–8.9s，
   所以能在 2–3 小时内把 `max_group` 从 175 压到 ~15–30；但只要 flush 仍产 Tiny 段，
   下一轮积压立即开始。振荡上界由"flush 速率 × 一轮消化的滞后"决定，10h 为 ~184。
   compaction 吞吐**不是**瓶颈（10h 做了 77,160 个任务、每小时 6–8k 个）；
   瓶颈是 Tiny 层"永不毕业"——每轮合并只把 N 个 Tiny 变成 1 个仍 Tiny 的段。
2. **治本不是加 compaction 并发**（并发再高也是 Tiny 合 Tiny），而是让每段 ≥1 MiB：
   即 flush 阈值 ≥ `154 × 1 MiB ≈ 154 MiB`（profile A），或减少 measurement 数。
3. 这给 `flush_threshold_percent` 一个**下界公式**：
   `memtable_flush_threshold ≥ M_active × 1 MiB`（让 flush 段直接进 Small 层）。
   profile A（M=154）⇒ ≥154 MiB；800 设备场景若用布局 A（M=100）⇒ ≥100 MiB；
   若用布局 D（M=16）⇒ ≥16 MiB。
   **当前默认配置低于这个下界**：`HistoryConfig::default()` 是 `memory_limit_mb=256` ×
   `flush_threshold_percent=10` = **26 MiB**，而 `config.example.toml` 与现网 warden 配置
   恰好都是 `memory_limit_mb=256` 的形状（未设 flush 阈值）。按公式，默认部署在 154 series
   下每次 flush 每段仅 ~170 KB，全部落 Tiny 层——**默认配置本身就处于 Tiny 层空转的风险里**，
   只是低写入速率下 compaction 跟得上、`max_group` 不会涨到门禁以上，所以此前没被注意。
4. 另一条路：把 `SizeTier::Tiny` 的阈值做成可配（或按 measurement 数自适应），
   让小 measurement 场景的"毕业线"下移。这是引擎改动，优先级低于调 flush 阈值。

**公式的事后检验**（用已有两次长跑，非新实验）：

| 运行 | M | flush 阈值 | 每段大小 | 归层 | 实测 `max_group` | 公式预测 |
|---|---:|---:|---:|---|---:|---|
| 10k/s 2h（通过） | 154 | 15%×4096=614 MiB | 4 MB | Small | **6** | ≥154 MiB ⇒ 不空转 ✅ |
| 80k/s 2h（通过，R3 前） | 154 | 614 MiB | 4 MB | Small | **4** | 同上 ✅ |
| 80k/s 10h（FAIL） | 154 | 时间触发 ~20 MiB | 136 KB | Tiny | **184** | <154 MiB ⇒ 空转 ✅ |

三次运行的方向全部吻合。但这是**观察性检验**（阈值不是为检验公式而设的），
且没有覆盖"阈值 ≥154 MiB 但 compaction 仍追不上"的情况（如 profile B 的 1001 measurement
⇒ 下界 1001 MiB，超过 4 GiB 预算的 25%）。后者需要单独验证，见 §11。

**公式的边界（必须一起读）**：10k/s 2h 通过跑（`max_group=6`）关闭后**同样 100% Tiny**
（699 段）。所以"段落 Tiny 层"本身**不是**门禁失败的充分条件——低速率下 flush 间隔长
（~880s），compaction 有充足时间在层内消化，`max_group` 不越线。
真正决定成败的是 **flush 频率**：Tiny 空转放大的是"每次 flush 的段数不减少"这一效应，
只在 flush 跟不上时才表现为门禁失败。
⇒ 公式的定位是**降低 Tiny 空转风险**（减少 compaction 无效功、压低振荡幅度），
不是"满足即不 FAIL"。§10.1 的阈值校验因此做成 **WARN**，不做硬拒绝；
10h FAIL 的主因仍是 §6.2 的 flush 频率。

> **2026-12-11 更正（见优化计划 §8.10）**：本节把 10h 失败归因于“Tiny 层不毕业”，方向对但不完整。
> 批次 A 之后 flush 段已到约 19.5k 行，10h 复测仍失败（`max_group` 190、compaction 失败 2,934）。
> 真正的放大点在**层内**：Tiny 层把解码后 0.4 MiB 与 166 MiB 的段一起排进候选，切块规则又让每个大段
> 恰好拖一个小段，于是每轮重写大段而段数不降。下面第 4 条“把 Tiny 阈值做成可配”因此不是解法——
> 按压缩字节的“毕业线”换到哪一档都会重现。对应修复见 [`2026-12-11-history-chronix-compaction-convergence-plan.md`](2026-12-11-history-chronix-compaction-convergence-plan.md)。

## 5. 按应用场景的设计食谱（量化版）

通用步骤：① 数设备 D、点位 P、速率 R、retention R_t；② 按主导查询选布局（§2.3）；
③ 按 `retention/30~60` 选 shard；④ 按 `M×⌈R_t/S⌉` 算段数预算是否可接受；
⑤ 按 §4.1 算 `S_seg`，确保 compaction 能消化；⑥ 用 `max_unflushed_age`（而非 maintenance
interval）控制稀疏数据的落盘。

### 5.1 工业 SCADA（模板化点位，按设备看板）——rs-iot 当前场景

- 形状：D=100~1000，P=50~200，R=10k~100k，retention 30 天；主导查询：单设备多点位趋势、报警回放。
- 布局：**D（按设备分组）**，G=10~50；或维持 A 但接受单设备查询 ×D 读放大。
- shard：12~24h（30 天 retention）；`compaction_max_input_bytes` 保持 256 MiB 以切分大 shard。
- flush：阈值 15~20%；`max_unflushed_age` 60s；**不要**让 maintenance interval 低于 30s。
- compaction：size-tiered(2)，c8，trigger 4。

### 5.2 大规模 IoT（设备多、点位少、上报稀疏）

- 形状：D=1 万~100 万，P=1~10，上报间隔秒~分钟；主导查询：单设备最新值/短窗。
- 布局：**B**（一张或少数几张表），点位名进 tag；`cardinality_limit` 显式设置。
- shard：按 retention 联动，可到 1d；稀疏数据小段多，短 shard 会放大段数。
- flush：**必须靠独立的时间触发**（`max_unflushed_age`），60s+；否则稀疏数据永远达不到阈值。
- `last_value` 接入（§10.4）对这类场景收益最大。

### 5.3 高频采集（振动/波形，单设备几千点）

- 形状：P 大（千级）、R 高、单查询按设备+时间段。
- 布局：**C（一设备一 measurement）**——此时 D 小（几台~几十台），flush 段数 = D 可接受；
  或按采集单元分表。shard 短（10min~1h）换取细时间剪枝。
- flush 阈值偏高（20~25%）减少段数；compaction 并发按内存预算调。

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

**逐小时分布**（说明这是稳态积压，不是尖峰）：

| 小时 | max_group 峰 | 段数峰 | 采样 ≤8 的个数 | flush 窗口数 |
|---|---:|---:|---:|---:|
| 0 | 126 | 10,456 | 21 | 71 |
| 1 | 175 | 19,049 | 0 | 108 |
| 2–8 | 164–184（谷值 9，仅在 compaction 大批回收的瞬间） | 15,030–21,875 | 0 | 75–114 |
| 9 | 184 | 18,759 | 0 | 77 |

从第 1 小时起**没有任何一个采样点 ≤8**：`max_group` 不是在 10h 末才越线，而是从一开始
就处于"compaction 追不上"的稳态，期间每次 compaction 大批回收只能把它压到 ~9–60，
下一次 flush 又拉回 150+。

**更准确的形态**（按小时末取值复核）：`max_group` 是**有界振荡**而非单调积压——
h1 175 → h2 59 → h3 46 → h4 29（compaction 在追，h4 中段甚至到 13），然后 h4 后半
重新爬到 164，h5 129 → h6 77 → h7 47 → h8 28 → h9 又到 181。
周期约 2–3 小时：compaction 把 Tiny 层消化到 ~15–30 后，新一轮 flush 积压又把它推到 150+。
整点 rollover 处曲线平滑（h2/h3/h4 边界无跳变），**与 shard 边界无关**。
门禁判定的"99.4% >8"仍然成立：振荡的下界（~13）本身就高于 8，compaction 从未真正追平。

### 6.2 根因

- R3（fork `e52661c`，2026-12-08）让 flush 线程把 `maintenance_interval` 当作
  "未 flush 数据最长驻留时间"：`max_unflushed_age = maintenance_interval`
  （`chronix/src/maintenance.rs`）。
- soak 脚本设 `maintenance_interval_secs=5`。80k/s 下每 ~5s 就触发一次小 flush：
  实测冻结 memtable 典型 **20.5 MiB**、峰 82 MiB（健康档 614 MiB，2h 证据里
  `flush_inflight≈645–649 MB`）。
- 段产生速率从 ~2.7 段/s 放大到 ~25–30 段/s（每小时 75–114 个 flush 窗口 vs 2h 证据 64 个），
  c8 compaction 追不上 → `max_group` 第 1 小时就到 175，之后稳态 160–184。
- 对照：同参数 80k/s 2h（R3 之前）`max_group=4`、段数峰值 926、64 个 flush 窗口。

### 6.3 这次不是什么

- 不是"引擎跑不了 10 小时"：0 写错误、0 读错误、RSS 峰 2.7 GiB、drift 22.9 MiB/h 全部健康。
- 不是"measurement 太多导致 max_group"：`max_group` 是单组深度，与 measurement 总数无关。
- 不是"反压没开"：反压已触发（见 §4.3），但它降的是写速率，挡不住时间触发的小 flush。
- 不是"shard 整点 rollover 造成的"：整点处曲线平滑；振荡周期（2–3h）与 shard（1h）不同频。
- 不是"读路径退化"：p99 20ms——但读的是独立 seed shard，**没有测到 184 段组的读放大**。

### 6.4 修复方向

见 §10.1（解耦）与 §10.2（观测）。修复后**全新数据目录**重跑 10h；旧目录段状态已污染。

## 7. TDengine 对照：能借鉴什么、不能借鉴什么

> 依据：`../tsdb-research/notes/06-tdengine.md`（源码 + 官方 internals 文档阅读；未编译未跑基准）。
> **许可红线**：TDengine 是 AGPL-3.0，**只借鉴思想与数据模型，不复制任何代码/头文件/常量**。

### 7.1 TDengine 的核心设计（一句话版）

**超级表（模板）+ 子表（采集点）**：表 = 采集点，标签是子表的静态元数据（B+ 树索引），
行里只有 `ts + 采集量`；文件组按 `duration` 切分，`data/head/sma/stt/tomb` 五类文件；
STT 小文件按 `sttTrigger` 进位合并，堆到 `3×trigger` 阻塞 commit；`last/last_row` 走 LRU。

### 7.2 借鉴矩阵

| TDengine 思想 | 本质收益 | Chronix 现状 | 可借鉴方式 | 优先级 |
|---|---|---|---|---|
| **采集点 = 表**（按设备×点位聚簇） | 单点查询零读放大；一个点的历史物理连续 | 布局 A 把所有设备同点位放一起，×D 读放大；段内排序按 tag 基数升序，不按设备聚簇 | 短期：布局 D（按设备分组）；中期：引擎"段内按指定 tag 聚簇"（§10.5） | ★★★ |
| **标签上提到表元数据** | 行更窄、标签过滤是元数据操作而非数据扫描 | `series_tags` 已 per-series 共享（不是每行一份）；段内 tag 列字典编码 ⇒ 存储侧已接近；**差距在剪枝**（§1.1） | 不需要改存储；改剪枝（同上） | ★★☆ |
| **STT 堆积显式背压**（`3×trigger` 阻塞 commit） | 未合并文件数有硬上限 | 已有反压（`4×trigger` 后 sleep，封顶 500ms）但只降写速率 | 让反压也能**推迟时间触发 flush** / 或把反压阈值与 `max_unflushed_age` 联动（§10.2） | ★★☆ |
| **`last/last_row` 缓存** | 当前值查询不扫盘 | Chronix 有 `last_value()` + LVC，**rs-iot 已接入**（2026-12-11） | `HistoryReader::last_value` + REST `last=1`（§10.4） | ★★☆ |
| **`keep ≥ 3×duration`，文件组数 10~100** | shard 长度有公式，不拍脑袋 | `shard_duration` 硬编码 1h，30 天 → 720 组远超建议 | 外置并随 retention 联动（§3.1、§9） | ★★☆ |
| **块级预计算 sma + 两级压缩** | 聚合免读原始块；压缩率可选 | 每列 stats 已有；`compression`/`float_encoding` 硬编码 | 外置（§9） | ★☆☆ |
| **`sttTrigger=1` 直写 data** | 少表高频少一次合并 | `size-tiered(2)` + 大 flush 阈值思路等价 | 不需要 | — |

### 7.3 不能借鉴的部分

- **集群/vnode/Raft/多副本**：rs-iot 是单机嵌入式。
- **独立进程 + SQL 服务 + 超级表 DDL**：rs-iot 点位来自物模型，不应让用户建表。
- **"一设备一表"直接照搬**：Chronix 的 per-measurement flush 会把段数放大到 D；
  需要引擎层"按表切 flush / 段内按表聚簇"才能承受（§10.5），且要先证明收益。
- **AGPL-3.0**：不能链接、不能复制代码。

## 8. 与现有文档的关系

- TDengine 对照笔记：`../tsdb-research/notes/06-tdengine.md`（AGPL，只借鉴思想）。
- 迁移设计与 D1–D10：`docs/designs/2026-12-03-history-chronix-migration-design.md`
  （本文不改变任何 D 决策；`shard_duration` 外置属 §20 实施偏差范畴）。
- 内存/段数收敛与长跑证据：`docs/designs/2026-12-05-history-chronix-memory-and-segment-convergence-plan.md`
  （§1 门禁、§9.5 N1–N7、10h 之前的 2h 证据、10h 结果补记）。
- 部署调参操作手册：`docs/ops/history-100k-tuning.md`（本文给出"为什么"，那边给出"怎么配"）。
- 可复现压测入口：`scripts/history-bench/README.md`。

## 9. 参数外置提案

### 9.1 原则

- **场景差异大**：SCADA/IoT/高频采集在 measurement 粒度、shard、flush 节奏上需求不同，
  硬编码无法适配。
- **安全默认**：所有新键给保守默认值，保持现有行为零漂移；校验范围与引擎约束一致。
- **可观测**：每个新键在 `/sysstatus` 或日志里回显生效值，避免"配了但没生效"。

### 9.2 建议新增的 `[history]` 键

| 键 | 默认 | 范围 | 理由 |
|---|---|---|---|
| `shard_duration_secs` | **随 retention 联动**（30d→43200） | 60..=86400，且 ≤ retention | 当前硬编码 1h；§3.1 证明 1h 对 30 天偏短 |
| `max_unflushed_age_secs` | 60 | 0（禁用）..=3600 | 与 `maintenance_interval_secs` 解耦（§10.1 根治） |
| `memtable_memory_percent` | 35 | 10..=60 | 当前硬编码 35%（`max_memtable_memory`） |
| `segment_cache_percent` | 25 | 0..=50 | 当前硬编码 25%；N4 未接线，外置后可设 0 |
| `per_query_memory_percent` | 15 | 5..=40 | 当前硬编码 15% |
| `query_result_percent` | 10 | 0..=30 | 当前硬编码 10% |
| `compression` | lz4 | lz4/zstd/none | 当前用引擎默认 LZ4；冷数据/容量敏感场景可选 zstd |
| `zstd_level` | 3 | 1..=22 | 仅 zstd 有效 |
| `float_encoding` | chimp | chimp/gorilla/alp/patas | 当前用引擎默认；传感器数据可 A/B |
| `wal_max_unflushed` | 4（引擎默认） | 1..=1_000 | 未 flush WAL 文件数硬闸（超限 `PersistentOverload` 拒写）；与 `max_unflushed_age` 是不同维度 |
| `future_write_tolerance_secs` | 3600 | 0..=86400 | 设备时钟漂移场景 |
| `compaction_backpressure_threshold` | 4（×trigger） | 2..=16 | 当前硬编码 4×trigger；反压起点可调 |

> 批 A 已落地前两项：`shard_duration_secs` 与 `max_unflushed_age_secs`；其余键仍为提案。

### 9.3 校验与联动

- `shard_duration_secs ≤ retention_days×86400`（引擎已有校验，rs-iot 前置检查）。
- `memtable_memory_percent + segment_cache_percent + per_query_memory_percent +
  query_result_percent ≤ 95`。
- `flush_threshold_percent < memtable_memory_percent`（否则 flush 阈值高于硬上限）。
- `row_group_size ∈ 1..=65,536`（rs-iot 配置入口与 Chronix 引擎双层校验）。
- `max_unflushed_age_secs` 与 `maintenance_interval_secs` 独立校验；日志回显两者。
- 显式配置 `shard_duration_secs` 时打印一行 WARN：它与 retention 不联动，由用户负责。

### 9.4 不建议外置的项

- `target_segment_size_bytes`：与编码器/内存强耦合，误配会直接 OOM；
  确有需要再按场景加 preset（如 `history.preset = "scada" | "iot" | "high-frequency"`）。
  `row_group_size` 已按 1..=65,536 上限开放（见 §10.5 补充），不再属于“不建议外置”。
- `bloom_fpr`：默认 1% 足够。
- compaction 内部切分常量：已有 `compaction_max_input_bytes`/`max_inflight_bytes` 两个上层键。

## 10. 改进路线（按依赖顺序，每项含验证）

> 执行排期、批次停点、验收与退出判据见 `2026-12-09-history-chronix-optimization-plan.md`；
本节保留每项的问题/改动/验证设计。

### 10.1 【P0】flush 时间触发解耦

- **问题**：`maintenance_interval` 兼作未 flush 最大驻留（§6.2），高负载 + 短 interval 产生小 flush 风暴。
- **改动**：fork `maintenance.rs` 新增独立 `max_unflushed_age`（配置键），
  `maintenance_interval` 只做轮询；rs-iot 暴露 `max_unflushed_age_secs`（默认 60）。
  同一 PR 补 **flush 阈值下界校验**（§4.7）：启动时若
  `memtable_flush_threshold < M_active × 1 MiB`（M 用启动时的 measurement 数或上限估计），
  打 WARN 并在 `/sysstatus` 回显"flush 段将落 Tiny 层"；不自动改值（避免静默改内存预算）。
- **验证**：单测——`maintenance_interval=50ms`、`max_unflushed_age=0`（禁用）时，
  低速率数据不因维护周期被 flush；`max_unflushed_age=100ms` 时才触发。
  单测——`memory_limit_mb=256`+154 measurement 时校验触发 WARN。
  长跑——全新目录重跑 10h，`max_group ≤ 32`（原 8，2026-12-10 用户裁决放宽，见优化计划 §8.7）、段数峰值 <2,000。
- **依赖**：无。**是后续所有长跑结论的前提。**

### 10.2 【P0】反压与观测补齐

- **问题**：反压只降写速率；rs-iot 未导出反压指标；CSV 未采样。
- **改动**：
  - rs-iot `/metrics` 增加 `rs_iot_history_engine_compaction_backpressure_active`；
  - soak CSV 增加反压列；
  - flush 线程的 `aged` 判定（`maintenance.rs` 的 `run_flush`）增加一个条件：
    当 `backpressure_delay_ms(max_group) > 0` 且 `!over_threshold` 时，**跳过本次 aged flush**，
    让反压真正减少 flush 次数而不只是减慢写入；`over_threshold`（内存真满）不受此限制，
    避免用 OOM 换段数。
- **验证**：单测——模拟 `max_group > 4×trigger`，断言时间触发 flush 被推迟、阈值触发不受影响；
  长跑——CSV 能看到反压区间与 `max_group` 回落的关系。
- **风险**：若 compaction 持续追不上、写入又不停，跳过 aged flush 会让未 flush 数据驻留更久
  （WAL 回放变长）；用 `max_unflushed_age` 的硬上限（如 10×配置值）兜底，超过后仍强制 flush。
  另有一道独立保险：WAL 侧 `wal.max_unflushed_wals`（引擎默认 **4** 个文件，rs-iot 未改）
  超限即 `PersistentOverload` 拒写——它是"磁盘上未 flush 的 WAL 文件数"的硬闸，
  与本项"内存里未 flush 的时长"是两回事，不能互相替代。

> **批 B 实施**：`maintenance.rs` 在 `!over_threshold` 时按
> `backpressure_delay_ms(max_group) > 0` 跳过 aged flush；`max_unflushed_age × 10` 硬上限
> 强制落盘。`DatabaseStatistics` 增加 `compaction_backpressure_active`，rs-iot 导出
> `rs_iot_history_engine_compaction_backpressure_active`，soak CSV 增加
> `backpressure_active`。验证见计划 §3 批次 B。

### 10.3 【P0】按查询模式的基准补齐

- **问题**：现有 profile A 读的是独立 seed shard，没测到 live shard 的段数读放大，也没测
  "多设备同 measurement 下查单设备"的 ×D 读放大。
- **改动**：soak 增加三种读 shape：
  1. **live-shard 读**：查最近 N 分钟（正在 flush/compaction 的 shard）；
  2. **单设备读**：同 measurement 含 D 个 series，只查 1 个 devid；
  3. **全厂聚合读**：同 measurement 全部 series。
  记录 p99 与"扫描行数/返回行数"。
- **验证**：在 154 series 的 profile A 上跑 30min，得到三种 shape 的基线；
  之后任何布局/引擎改动都用同一 shape 对比。

**实施状态（2026-12-09）**：soak 已加入 `seed/live/single/agg` 四种 shape（测试
`a5c4241`）。seed 仍为主读流，每 50 次查询（2%）轮询一个非 seed shape；多 series seed
为 `tag000..tag009` × 20 devid × 1000 点。30min 基线（`20261209-read-shapes-baseline`）
实测 seed/live/single/agg p99 = 33.6 / 266.8 / 41.9 / 16.0ms；总读 235,463 rows/s、
seed 232,295 rows/s、0 读错误。`single` 的 p99 <100ms，按 §10.5 的前置判据暂不支持
布局 D；但同一次运行的既有 `max_group` 门禁为 17（FAIL），所以 D 尚未启动。
“扫描行数/返回行数”因只有全局 `query_inflight_bytes`，本轮明确记为
`NOT_ASSESSED`，不伪造 ≈20。

### 10.4 【P1】`last_value` 接入 `HistoryReader`

- **问题**：HMI"当前值"查询走 raw 全窗；Chronix LVC 已存在但未用。
- **Chronix 侧的真实语义**（`db/query.rs` `last_value`，源码复核）：
  ① 先查 LVC（可选，`enable_last_value_cache`）；② 取 memtable 中该 series 的最新点作**候选**
  而非答案（乱序写入可能让 memtable 点早于已落盘点）；③ 段按时间**逆序**扫描，段 `max_timestamp`
  不能超过当前最优即停；④ 每个候选逐时间戳查 tombstone（ranged delete 不隐藏邻近点）。
  它**不是**"仅靠 LVC"，LVC 只是加速；LVC 是进程内的，重启后冷。
  `tags` 必须给全（部分 tag 会返回 None）。
- **改动**：`HistoryReader::last_value(metric, devid) -> Result<Option<HistoryPoint>, String>`；
  Chronix 实现调 `db.last_value(metric, {devid, hwid})`，并打开
  `enable_last_value_cache(true)`（rs-iot 当前未设，默认 false）；REST `/history?last=1`。
  rs-iot 的 `select` 已有 `hwid` 维度，`last_value` 签名与 `select` 对齐即可。
- **验证**：单测——写入后返回最新点；flush 后仍正确；ranged delete 后返回邻近存活点而非 None
  （与 Chronix 语义一致）；乱序写入（旧 ts 后到）时返回真正最新的点而非 memtable 点。
  e2e——`/history?last=1` 不触发 raw 扫描（看 `query_inflight_bytes`/延迟）。

**实施状态（2026-12-11）**：已落地。`HistoryReader::last_value(metric, devid)`、
`ChronixReader` 实现、REST `GET /api/v1/history?dev_id=&tag=&last=1`（无窗口；
与 start/end/agg/interval/limit 互斥）均完成；`enable_last_value_cache(true)` 已开启。

实施中发现并修复了 LVC 的一个正确性缺陷：冷启动缓存为空时，先到的乱序旧点会成为
首条缓存，`last_value` 直接返回而不看已落盘的新点。修复采用用户裁决的 A：
fork 写路径改为 `update_if_present`（写不创建条目）、`last_value` 命中时校验
memtable/bloom 过滤后的段上界并在完整扫描后回填缓存；详见优化计划 §8.11。
验证：fork LVC 单测 16/16、fork `last_value` 集成测试 3/3、rs-iot last_value
单测 3/3（LVC 开启），REST e2e 通过。

### 10.5 【P2】按 tag 聚簇的引擎扩展（需 10.3 先证明收益）

- **问题**：段内排序固定为 `measurement → tag(基数升序) → ts`，无法把"同设备"放在一起。
- **候选方案**：
  - (a) 段内按用户指定 tag（如 `devid`）聚簇，row group 按 tag 值边界切分 ⇒ row-group bloom
    对 devid 有效，读放大从 ×D 降到 ×(单 RG 内设备数)；
  - (b) flush 按"表（series 前缀）"切分段（TDengine 式），每段只含少量 series。
- **前置**：10.3 的"单设备读"基线给出 ×D 读放大的真实数字；若 p99 已可接受（<100ms），
  本项降级为"不做"。
- **验证**：同一 shape 下 p99 与扫描行数对比；段数不显著增加；compaction 不退化。

**补充（2026-12-21，row group 粒度）**：先落地了成本更低的 (a) 前一步——引擎新增
`row_group_size`，rs-iot `[history]` 默认 4,096。独立 `chronixd` 同机 A/B（100 设备共享
`cpu` measurement、单设备 1h 查询）显示：4,096 行组纯查询 556.6 QPS / p99 171.7ms，
对照档 65,536（改动前默认）为 248.5 QPS / p99 292.4ms（复测 524.5 / 193.9ms）；50k/s 混合写入时
375.3 QPS / p99 289.9ms，对照档 192.5 QPS / p99 443.0ms。写入维持约 5 万行/秒，
纯写入损失在个位数百分比。证据：`../chronix-test-artifacts/20261221-chronix-rowgroup-tuning/`。
段内排序未改；更多组让单设备数据更容易落入独立 row group，从而使既有 RG bloom 有效。
“按指定 tag 显式聚簇”与“每设备独立 segment”仍未实施。

### 10.6 【P1】参数外置（§9）

- 先做 `shard_duration_secs` + `max_unflushed_age_secs`（与 10.1 同一 PR）；
  再做内存比例与压缩编码；每加一个键补一个 config 单测与 `/sysstatus` 回显。

### 10.7 排期建议

```
10.1 解耦 ──┬── 10.6 参数外置（首批）
            ├── 10.2 反压观测 ──┐
            └── 10.3 基准补齐 ──┴── 10h 重跑（验证 10.1/10.2）
                                   └── 10.4 last_value（独立，可并行）
                                   └── 10.5 聚簇（视 10.3 结果决定做不做）
```

## 11. 未验证与后续

- **§4.7 的 flush 阈值下界公式只有观察性检验**：三次已有长跑方向吻合，但没有专门
  "阈值刚好卡在 154 MiB 上下"的对照；也没覆盖 profile B（1001 measurement ⇒ 下界 1001 MiB，
  超过 4 GiB 预算的 25%）——该场景下公式与内存预算冲突，需要减 measurement 数或调 Tiny 阈值，
  不能只靠加阈值。
- **Tiny 阈值不可配**：`SizeTier::classify` 的 1 MiB 是硬编码；"按 measurement 数自适应毕业线"
  是候选引擎改动，未评估其对 profile B/大段场景的副作用。
- **布局 B/D 未实测**：本文对读放大/段数的判断仍来自 schema 与排序源码推演 + 10h 的间接证据；
  10.3 已给出 `single` 的延迟基线（p99 41.9ms），但扫描放大因全局 gauge 未测，
  不能把“延迟可接受”直接等同于“读放大已消除”。
- **`bytes_per_point=72` 是 2h 健康档的反推值**（冻结 619 MiB ÷ 64 次 flush ÷ 80k/s），
  不同 series 基数/字段数下会变；引擎有 `memtable_estimate_tracks_real_allocation` 单测
  约束估算与真实分配的偏差，但本文未在不同 shape 下重新测量。
- **按 devid 聚簇/索引未实现**：Chronix 当前无"按指定 tag 聚簇"配置。
- **跨 shard compaction（N6）未实现**：30 天总段数下界仍是 `M × ceil(R/shard)`。
- **TDengine 对照全部为源码/文档阅读**：未编译、未跑基准；性能表述为结构性判断。
- **profile B / 30 天容量 / WAL ≥512 MiB 回放**：仍按收敛计划 §7/§8 排期。

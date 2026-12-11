# rs-iot + Chronix 优化方案与实施计划

> **状态**：partially-implemented（批次 A、B、C、F 已完成；`max_group` 门禁 2026-12-10 由 8 放宽到 32；E4/E5 已回退；D 的 10h 验收已跑未通过——`max_group` 190、compaction 失败 2,934，见 §8.9/§8.10；E2/E3 未执行；F 的 LVC 根因修复见 §8.11）
> **日期**：2026-12-09
> **实施**：批次 A（fork `480ee52`、rs-iot `b4616ae`）；批次 B（fork `170021b`、rs-iot `161bf85`）；批次 C 测试 `a5c4241`；D 的 10h 跑 `chronix-test-artifacts/history-bench-runs/20261210-2300-10h-80k/`（rs-iot `e5db2fa`、fork `61ebcf0`，2026-12-11 判读）；批次 F（fork `284d38f`、rs-iot `1e3a395`，2026-12-11）
> **代码**：fork `chronix-fork`（`main@284d38f`）、rs-iot（`master@1e3a395`）；改动面见各批次
> **测试**：每批次的验证列；C 基线 `chronix-test-artifacts/history-bench-runs/20261209-read-shapes-baseline/`（绝对路径见结果目录）；长跑用 `scripts/history-bench/run-profile-a.sh` 与 `run-crash-replay.sh`
> **遗留**：D 未通过（`max_group` 190、compaction 失败 2,934；根因见 §8.10），修复计划 `2026-12-11-history-chronix-compaction-convergence-plan.md` 已批准（S+C+A，T0–T5-C 已完成，T7 待跑）；E2/E3 未执行；C 基线与 E1–E4 的 `max_group=17` FAIL 记录见 §8.2/§8.4/§8.5
> **取代**：收敛计划 `2026-12-05-…-convergence-plan.md` §8.4 的处理顺序（该表写于 R1–R6 之前，大 WAL 回放一项已由 R2/N7 处理，其余项并入本计划批次 D/E）

## 0. 本计划回答什么

建模设计 v3 回答了"为什么"（表设计、参数约束、Tiny 层机制、读放大）。本文件回答
"先做什么、做到什么程度算完、怎么证明没退化"。原则：

- **先治因，再治果**：10h FAIL 的主因是 flush 频率（R3 耦合），不是 compaction 并发、不是表设计。
- **每批都有可失败的验证**：没有 RED 的批次不做。
- **一次只动一个变量**：长跑对比只在上一批固定的基线上改一个参数。
- **不替换线上 tsink**（`bin-backup/rs-iot/20261202-8dd6645`，pid 2132074）；
  不迁旧数据；不写 `data/history`/`data/lux`；`-j 2`；jemalloc 由脚本注入。

## 1. 现状基线（2026-12-09）

| 运行 | 写 | 读 | `max_group` | RSS 峰 | 结论 |
|---|---|---|---|---|---|
| 80k/s 2h（R3 前） | 79,850/s | 247k rows/s, p99 9ms | **4** | 3,160 MiB | 全绿 |
| 10k/s 2h | 9,996/s | 247k rows/s, p99 9ms | **6** | 1,382 MiB | 全绿 |
| 80k/s **10h**（R3 后） | 79,897/s | 246k rows/s, p99 20ms | **184** | 2,733 MiB | **仅 `max_group` FAIL** |

10h 的 12/13 通过说明：写路径、读路径、RSS、drift 都健康；**唯一问题是 flush 频率导致
的 Tiny 层积压**。因此本计划的核心不是"修引擎性能"，而是**先移除 R3 引入的 flush 耦合**，
再补上此前所有长跑都缺的三类证据（live-shard 读、单设备读、512 MiB+ WAL 回放）。

## 2. 批次总览

| 批次 | 内容 | 类型 | 预计 | 停点 |
|---|---|---|---|---|
| **A** | flush 时间触发解耦 + flush 阈值下界 WARN + `shard_duration_secs`/`max_unflushed_age_secs` 外置 | fork + rs-iot | 1 天 | 单测绿后停 |
| **B** | 反压观测 + aged-flush 让位反压 + soak CSV 补列 | fork + rs-iot + 脚本 | 0.5 天 | 单测绿后停 |
| **C** | 读 shape 基准补齐（live-shard / 单设备 / 全厂） | 脚本 | 0.5 天 + 30min 跑 | 基线落盘后停 |
| **D** | **10h 重跑**（A+B 后，全新目录） | 长跑 | 10h（夜间） | PASS/FAIL 都停 |
| **E** | 证据补齐：512 MiB/1 GiB WAL 回放三档；jemalloc 进 warden 部署面；profile B 30min | 运维 + 长跑 | 1 天 | 每项独立停 |
| **F** | `last_value` 接入 `HistoryReader` + REST `last=1` | rs-iot | 0.5 天 | 可与 C/D 并行 |

依赖：`A → B → D`；`C → D`（D 要用 C 的读 shape）；`E` 独立于 A–D，可穿插；
`F` 独立。**D 是第一个真正的验收点**；`E` 是上线前置；按 tag 聚簇（建模设计 §10.5）
不在本计划内，等 C 的"单设备读"数字决定。

## 3. 批次详情

### 批次 A：flush 解耦 + 首批参数外置（P0）

**问题**：fork `maintenance.rs` 的 `run_flush` 把 `maintenance_interval` 当作
"未 flush 最大驻留"（R3，`e52661c`），soak 的 5s 让 80k/s 每 ~5s flush 一次（典型 20.5 MiB、
峰 82 MiB，健康档 614 MiB）。这是 10h FAIL 的直接原因。

**改动**
- fork：`ChronixConfig` 新增 `max_unflushed_age: Option<Duration>`（builder + TOML + 校验）；
  `spawn_flush` 用它替代 `maintenance_interval` 作 aged 判定；`maintenance_interval` 只保留轮询语义。
- rs-iot：`HistoryConfig` 新增 `max_unflushed_age_secs`（默认 60，0=禁用）、`shard_duration_secs`
  （默认 **随 retention 联动**：`retention_days×86400/60`，下限 1h、上限 1d；显式配置时打 WARN
  提示不联动）。两者接进 `ChronixEngine::open_inner`。
- rs-iot：启动时校验 `memtable_flush_threshold < measurement_count × 1 MiB` ⇒ WARN
  （`measurement_count` 取启动时 schema 数；空库跳过）。**只 WARN，不拒绝**——
  建模设计 §4.7 已证明 Tiny 层不是门禁失败的充分条件。

**验证（RED → GREEN）**
- RED 1（fork）：`maintenance_interval=50ms`、`max_unflushed_age=None`、低速率写入 200ms
  ⇒ 修复前有 segment 产生（被维护周期 flush），修复后无。
- RED 2（fork）：`max_unflushed_age=100ms` ⇒ 修复后 ~100ms 内产生 segment。
- RED 3（rs-iot config）：默认 `shard_duration_secs` 随 `retention_days` 变化（30d→12h、1d→1h）；
  显式 60s 时不联动且校验通过。
- 回归：`cargo test -j 2 -p chronix --lib maintenance::`；`cargo test -j 2 --features history --lib config::`；
  全量门禁按 §4。

**不做**：不改 `flush_threshold_percent` 默认值（10%）。它是内存预算的一部分，
改默认等于改用户预算，需单独裁决（见 §6 待裁决 1）。

**实施状态（2026-12-09）**：已落地（fork `480ee52`、rs-iot `b4616ae`）。
fork 侧 RED 1/2、rs-iot 侧 RED 3 均先失败后转绿；全量测试、clippy、fmt、
`documented_metrics` 与 rs-iot `--features history --lib` 均通过。本批未跑长跑，
`max_group` 改善留给批次 D 的全新目录 10h 验收。

### 批次 B：反压观测与 aged-flush 让位（P0）

**问题**：反压已存在（`>4×trigger` 后每批 sleep，封顶 500ms），但 ①rs-iot 未导出指标、
soak CSV 未采样，10h 跑不知反压是否触发；②反压只降写速率，对"时间到了就 flush"无效。

**改动**
- fork：`run_flush` 的 `aged` 分支增加条件——`backpressure_delay_ms(max_group) > 0` 且
  `!over_threshold` 时跳过本次 aged flush；`over_threshold`（内存真满）不受限。
  加硬上限：aged 数据超过 `max_unflushed_age × 10` 仍强制 flush（防 WAL 回放无限增长）。
- fork：导出 `chronix_compaction_backpressure_active`（已有 gauge，确认进 documented_metrics）。
- rs-iot：`/metrics` 增加 `rs_iot_history_engine_compaction_backpressure_active`；
  `HistoryEngineStats` 增加对应字段（或直接读 fork gauge）。
- 脚本：soak CSV 增加反压列；`offline_gates.py` 增加"反压时长占比"统计（不设门禁，只报告）。

**验证**
- RED 1（fork）：构造 `max_group > 4×trigger`（用 20 个小 flush 制造），断言 aged flush
  被跳过、memtable 继续增长；`over_threshold` 时仍 flush。
- RED 2（fork）：aged 超过 10× 上限后强制 flush。
- rs-iot：`render_history_engine_stats_families` 计数 +1；e2e 看到指标。
- 脚本：30min 跑 CSV 有反压列且值非全 0（在刻意制造的积压下）。

**实施状态（2026-12-09）**：已落地（fork `170021b`、rs-iot `161bf85`）。
fork 反压让位/硬上限与 `DatabaseStatistics.compaction_backpressure_active` 已通过单测；
rs-iot `/metrics` 28 family 与 e2e 通过；soak CSV 已加 `backpressure_active` 列。
30min drill（`20261209-batch-b-backpressure-drill`，刻意设 `max_unflushed_age_secs=2`、
`compaction_concurrency=1`）：`backpressure_active` **172/180 采样（95.6%）**，写入
79,442/s、读 238,729 rows/s、p99 22ms、0 错误、RSS 1,132.8 MiB；`max_group=84` 的 FAIL
是人为积压的预期结果，不是 B 的验收结论。C 基线已执行（见下），D–F 尚未执行。

### 批次 C：读 shape 基准补齐（P0）

**问题**：现有 profile A 读的是 `seed_base = now−4h` 的固定 1,000 点独立 shard，
p99 20ms 不代表 live shard 上 184 段组的查询延迟，也没测"多设备同 measurement 查单设备"
的 ×D 读放大。没有这两个基线，后面任何布局/引擎改动都无法证明收益。

**改动**（只改 `tests/history_chronix_profile_a_soak.rs` + 脚本）
- 新增三种读 shape，由 `RSIOT_CHRONIX_SOAK_READ_SHAPES=seed,live,single,agg` 选择（默认全部）：
  - `live`：查最近 N 分钟（N=10，正在 flush/compaction 的 shard），每 series 轮询；
  - `single`：同 measurement 下只查 1 个 devid（profile A 每个 measurement 只有 1 series，
    需要新增一个多 series measurement 的 seed：`tag000..tag009` 各带 20 个 devid）；
  - `agg`：同 measurement 全部 series 的 count 聚合。
- 每 shape 独立统计 p50/p99/扫描行数（`query_inflight_bytes` 峰值近似）/返回行数。
- CSV 每行增加 `read_shape_p99_ms_<shape>` 列；结果行按 shape 分组打印。

**验证**
- 30min 跑（`--duration 1800`，A 之后）：三种 shape 的基线落盘到
  `chronix-test-artifacts/history-bench-runs/<ts>-read-shapes-baseline/`。
- 预期：`single` 的"扫描行数/返回行数"≈ 20（seed 的 devid 数），`live` 的 p99 高于 `seed`。
  **这是基线，不设门禁**。

**实施状态（2026-12-09）**：测试改动已落地（rs-iot `a5c4241`）。
- soak 新增 `Seed/Live/Single/Agg` 四种 shape；`RSIOT_CHRONIX_SOAK_READ_SHAPES` 解析、去重，
  非法 token 在计时开始前失败。
- seed 仍是主读流；每 50 次查询（2%）轮询一个非 seed shape，避免 50 个读者全部轮流跑慢查询
  拉低既有 `seed_rows/s ≥ 200000` 门禁。
- 新增多 series seed：`tag000..tag009` 各 20 个 devid、每 series 1000 点，共 200,000 行；
  与原有 154,000 行合计 354,000 行。`single` 查其中一个 devid；`agg` 对该 measurement 做
  `count(v_f64)`。
- 第一轮 60s 烟测（`20261209-read-shapes-smoke-4`，80k/s、250 QPS）：seed/live/single/agg
  p99 分别 10.9 / 353.5 / 10.7 / 4.8ms；总读 244,885 rows/s、seed 241,562 rows/s；0 错误；
  RSS 峰 1,123.6 MiB；`max_group=1`；`max_active_queries=7/8`。
- 30min 基线（`20261209-read-shapes-baseline`，命令：
  `RSIOT_CHRONIX_SOAK_READ_SHAPES=seed,live,single,agg bash scripts/history-bench/run-profile-a.sh
  --duration 1800 --rate 80000 --read-qps 250 --tag read-shapes-baseline --out <abs>`）：
  写 79,673 rows/s（目标 99.59%）、读 235,463 rows/s、seed 232,295 rows/s；
  seed/live/single/agg p99 = 33.6 / 266.8 / 41.9 / 16.0ms；返回行数
  418,186,000 / 2,850,000 / 2,850,000 / 2,800；0 errors/drops/read_errors；
  RSS 峰 2,626.8 MiB；`max_group` **17（FAIL）**；`max_deferred=142`；
  backpressure 27/179 采样（15.1%）；`max_active_queries=8/8`。
- **结论**：读 shape 延迟基线可用；但这次 30min 运行不是干净通过——既有 `max_group ≤8`
  门禁失败。失败不是读 shape 引入的（峰值采样点出现 `active_queries=0`，且 `single` 仍
  p99 <100ms），而是 compaction 服务率/in-flight 预算在 80k/s + 50 读者下仍不足。
  按 §5，D 不启动；具体待裁决见 §8.2。

**扫描行数口径的限制**：`query_inflight_bytes` 是全局 gauge，不能归因到单次查询/单 shape。
本批不输出伪造的“扫描行数/返回行数≈20”，测试结果统一打印
`scan/returned=NOT_ASSESSED`；详见 §8.1。

### 批次 D：10h 重跑（验收点）

- 前置：A、B、C 全部合入；**全新数据目录**（10h 旧目录段状态已污染）。
- 命令：`run-profile-a.sh --duration 36000 --rate 80000 --read-qps 250 --tag 10h-rerun`
  （systemd timer 夜间启动，同 12-09 的做法）。
- 门禁：原有 13 项（`max_group ≤ 32`，2026-12-10 由 8 放宽，见 §8.7）+ 段数峰值 <2,000、`maintenance_interval=5s` 不再
  触发小 flush（CSV 的 flush 窗口数应从 ~920 降到 ~320，即每 112s 一次）。
- **PASS** ⇒ 进入 E；**FAIL** ⇒ 停下，用 CSV 的反压列、flush 窗口、`max_group` 曲线定位，
  不进入 E，不自行改参数重跑。
- 附带产物：三种读 shape 在 10h 末的 p99（与 C 的 30min 基线对比，看段数对读的影响）。

### 批次 E：上线前置证据（独立项，可穿插）

| 项 | 改动 | 验证 | 备注 |
|---|---|---|---|
| E1 WAL 回放三档 | 无代码（R2 已做流式回放） | `run-crash-replay.sh --wal-mb 512/1024 --allow-large-wal`，记录 `replay_open_ms` + VmHWM | R2 证据只到 128 MiB；512 MiB 旧实现曾 10.26 GiB，需确认新实现 |
| E2 jemalloc 进部署面 | warden `rs-iot.toml` 的 env 加 `LD_PRELOAD`+`MALLOC_CONF`（Chronix 版 staging，**不动线上 tsink**） | staging 起后 `/proc/<pid>/maps` 见 jemalloc；跑 80k/s 2h 与脚本注入组对比 | 2h 通过只代表"测试进程环境"；不注入的裸服务不等价 |
| E3 profile B 30min | 无代码 | `run-profile-b.sh --duration 1800 --read-duration 1800` | 1001 measurement ⇒ flush 阈值下界 1001 MiB，与 4 GiB 预算冲突；本轮只看段数/错误，不设阈值公式门禁 |
| E4 N4 裁决 | 二选一：接 `segment_cache` 或从预算切分移除 25% | 若移除：`segment_cache_percent=0` 默认，文档写明 | 建模设计 §9.2 已含该键；需你裁决（§6 待裁决 2） |

### 批次 F：`last_value` 接入（P1，独立）

- fork 侧已有 `db.last_value()`（语义见建模设计 §10.4），无需改。
- rs-iot：`HistoryReader` 增 `last_value(metric, devid) -> Result<Option<HistoryPoint>, String>`；
  `ChronixReader` 实现（`enable_last_value_cache(true)`）；REST `/history?last=1`。
- 验证：单测覆盖 flush 后/ranged delete/乱序三种；e2e 看 `last=1` 不触发 raw 扫描。
- 收益：HMI"当前值"查询不走全窗；对稀疏 IoT 场景（建模设计 §5.2）价值最大。

**实施状态（2026-12-11）**：已落地。`HistoryReader::last_value`、`ChronixReader`
实现、REST `last=1`（与 start/end/agg/interval/limit 互斥）与 LVC 根因修复完成；
四个 last_value 单测与 REST e2e 通过。LVC 冷启动乱序问题与修复见 §8.11。

## 4. 门禁与回归（每批次通用）

- fork：`cargo test -j 2 -p chronix-core -p chronix-engine -p chronix`（含 150s 并发守卫）；
  `cargo clippy -j 2 … --all-features --all-targets -- -D warnings`；`cargo fmt --all -- --check`；
  `cargo test -j 2 -p chronixd --test documented_metrics`。
- rs-iot：`cargo test -j 2 --features history --lib`；`python3 scripts/check_docs.py`；
  `bash rs-iot/scripts/history-bench/tools/doc_symbol_audit.sh <改动的设计文档>`。
- 长跑：`CARGO_BUILD_JOBS=2 bash scripts/history-bench/run-canonical.sh --quick --out <abs>`。
- 提交：每批次 RED→GREEN 后本地原子提交（fork 代码、rs-iot 代码/文档分开），**不 push**。

## 5. 退出/放弃判据（沿用收敛计划 §1 的用户裁决）

- 批次 D 的 10h 重跑若在 `max_group` 上仍 FAIL，且 CSV 证明 flush 窗口已降到 ~320/10h
  （即 A 已生效）⇒ 问题不在 flush 频率，进入"引擎层 Tiny 毕业/跨 shard compaction"评估，
  **不自行降指标**。
- 若 A 生效后 `max_group` 仍 >8 且 flush 窗口未降 ⇒ A 的实现有问题，回到批次 A。
- 任何"再优化也过不了 80k/s 长时间稳定"的情况 ⇒ 停下报告，不切换 VictoriaMetrics（由你裁决）。

## 6. 待裁决（不阻塞 A–D）

1. **`flush_threshold_percent` 默认是否从 10 改为 15–20**：建模设计 §4.7 的下界公式在
   154 series 下要求 ≥154 MiB（即 256 MiB 预算的 60%——不可能；4096 MiB 的 4%——可满足）。
   默认值与小内存部署强相关，建议只在 `memory_limit_mb ≥ 1024` 时把下界 WARN 升级为
   "建议值"提示；默认值本身不动。
2. **N4（segment_cache 空预算）**：接缓存（改 RSS 形状，需重测）还是移除 25% 预算（诚实但
   少一个未来旋钮）。建议移除并在文档写明，等有真实读缓存需求再接。
3. **布局 D（按设备分组）是否要做**：取决于 C 的 `single` 读 shape 数字。若 p99 <100ms，
   不做；若 >500ms，另立批次做引擎"按 tag 聚簇"（建模设计 §10.5）。
4. **批次 E2 的 jemalloc 注入是否算"配置变更"**：它改 warden 托管 env，属部署面；
   需要你明确批准后执行。

## 7. 与旧计划的关系

- 收敛计划 §8.4 第 1 项（大 WAL 回放）→ 本计划 E1（R2 已修，只差三档实测）。
- 收敛计划 §8.4 第 2 项（jemalloc 部署）→ E2。
- 收敛计划 §8.4 第 3 项（跨 shard 日层 compaction）→ **不在本计划**；它是 30 天容量项，
  等 D/E 的段数数据后再立项（N6 仍 OPEN 需裁决）。
- 收敛计划 §8.4 第 4 项（profile B / 6h–24h）→ E3 + 后续。
- 建模设计 §10.1–10.6 → 本计划 A/B/C/F + 待裁决 1/2；§10.5（聚簇）→ 待裁决 3。

## 8. 实施偏差（2026-12-09，批次 C）

### 8.1 `scan/returned` 无法用现有指标测量

- 计划原文希望用 `query_inflight_bytes` 峰值近似“单 query 扫描行数/返回行数”。
  源码复核（`chronix-fork` `DatabaseStatistics.query_inflight_bytes`）显示它是**全库
  所有活跃查询共享的 gauge**，由 `InflightBytesGuard` 在扫描/物化路径累加，无法拆分到
  某个 shape 或某次查询。
- 因此测试已删除扫描行数估算与 scan/returned 旧字段，只保留可证据化的
  p50/p99、queries、returned rows；结果行明确写 `scan/returned=NOT_ASSESSED`。
  这是**测量能力缺口**，不是读放大已经消失。
- 若后续需要真实扫描放大，需给 Chronix 增加 per-execution metrics（DataFusion
  `ExecutionPlan` metrics 或 `EXPLAIN ANALYZE` 路径），或在无并发时做串行微基准；
  在此之前，不能用本基线证明“×D 读放大”已被消除，也不能据此单独裁决布局 D。

### 8.2 30min C 基线未过既有 `max_group` 门禁

- 事实：80k/s、50 写者、50 读者、250 QPS、`max_unflushed_age_secs=60`、
  `maintenance_interval=5s`、size-tiered trigger=2、compaction concurrency=8、
  max in-flight=2 GiB；30min 内 `max_group` 峰值 **17**（179 个采样点，均值 8.2、
  p95 17），`max_deferred=142`，backpressure 15.1%。`max_group>8` 的采样点里
  有 `active_queries=0` 的时刻（如 t=230s / 311s），说明读者不是唯一原因。
- 机制证据：`compaction_inflight` 在 ~2.0–2.1 GiB 与 0 之间交替，接近
  `compaction_max_inflight_bytes=2 GiB` 上限；每轮在途时 `compaction_pending_tasks`
  仅 12–30，空闲时 `compaction_deferred_tasks` 100–142。即 compaction 并非失败
  （失败计数 0），而是**每轮可接纳的任务量被 in-flight 预算/轮次预算截断**，
  154 个 measurement 的 flush 段持续追上。
- 与 A/B 的关系：A 已把 aged flush 从 `maintenance_interval=5s` 解耦到 60s，flush
  窗口明显拉长（B 的 drill 也验证了反压让位）；但 C 证明这还不够——下一层瓶颈是
  compaction 的并发/在途工作集调度，不是“读者把 compaction 拖慢”，也不是读 shape。
- **待裁决（不自行改参数）**：
  1. 先做 compaction 专项：提高 `compaction_max_inflight_bytes` 或调整
     `compaction_max_tasks_per_pass` / `compaction_concurrency` / 更细的 per-group
     调度，用同一 30min C 基线复测 `max_group`，通过后再进 D；
  2. 或明确接受 C 仅作为读基线，D 仍用当前配置直接跑 10h（按现有证据大概率
     `max_group` FAIL）；
  3. 或调整 D 的验收口径（不建议，且必须由你明确裁决）。
- 在裁决前不启动批次 D，不降低 `max_group` 门禁，不切换 VictoriaMetrics。

### 8.3 A/B 代码审查发现（2026-12-09，已修复）

对 fork `480ee52`/`170021b` 与 rs-iot `b4616ae`/`161bf85` 做了一次逐行审查，
实现与方案一致、无丢数据/崩溃路径，但发现三处方案未覆盖的行为，已按序修复：

1. **A 改变了上游默认行为（高）**：`max_unflushed_age` 默认 `None`，此前它等价于
   `maintenance_interval`。rs-iot 显式传 60s 不受影响，但 `chronixd` 配置层没有
   暴露该键 ⇒ fork 内 server 部署的低速率数据会一直留在 WAL 直到撑满阈值。
   修复：`chronixd` 新增 `max_unflushed_age_secs`（`0`=禁用，未设=引擎默认）并透传；
   `documented_config` 新增两条 RED→GREEN 测试（可设且到达引擎 / `0` 禁用）；
   `site/content/reference/configuration.md` 同步。
2. **`shard_duration` 默认变更的副作用未记录（中）**：默认从固定 1h 变为
   `retention/60`（30d ⇒ 12h），乱序容忍按 shard 个数计，绝对窗口从 ±2h 变为 ±24h；
   反向地，显式配 60s 会把窗口缩到 ±2 分钟，离线补传被 `ShardOutOfRange` 拒绝。
   修复：`HistoryConfig` doc 注释、`config.example.toml`、调参文档、本文件 §4.6
   均写明「绝对窗口 = `shard_duration_secs × ooo_tolerance_shards`」。
3. **B 的 10× 硬上限未对用户可见（中）**：默认 60s ⇒ 最坏 600s 不落盘，
   `validate` 允许到 3600 ⇒ 最坏 10h。修复：同上三处文档写明「最坏驻留 = 10× 配置值」；
   倍数保持常量（未改为绝对上限，避免新增配置键）。

未改动的低优先级观察：B 在 flush 线程每 tick 读 catalog 的 group max，但该访问器有
1s 限速缓存并与写路径共享，最坏扫描频次与改动前相同；30 天 11 万段时单次约 100ms，
当前规模无感，长跑后是潜在尾延迟来源，记录备查。

### 8.4 compaction 专项：三个单变量 30min 实验全部未达标（2026-12-09）

用户批准后，按"一次只动一个变量"做了三轮 30min profile A（80k/s、50 写者、
50 读者、250 QPS、四种读 shape 全开），对照 C 基线（§8.2）：

| 运行 | 改动 | `max_group` 峰 | >8 采样占比 | 首次 >8 | deferred 峰 | deferred 占比 | 反压 | RSS 峰 | 完成任务 |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| C 基线 | — | 17 | 43% | 230s | 142 | 66% | 15.1% | 2,627 MiB | 6,188 |
| E1 | `max_inflight_bytes` 2→3 GiB | 17 | 33% | 331s | 136 | 50% | 11.7% | 2,975 MiB | 7,530 |
| E2 | `flush_threshold_percent` 15→20 | 17 | 47% | 451s | 142 | 66% | 16.2% | 2,870 MiB | 6,169 |
| E3 | `maintenance_interval` 5→2s | 17 | 41% | 331s | 142 | 65% | 15.6% | 2,611 MiB | 6,367 |

产物目录：`chronix-test-artifacts/history-bench-runs/20261209-compaction-e{1,2,3}-*/`
（E1 `…-inflight3g`、E2 `…-flush20`、E3 `…-maint2s`）。

**三轮都是 `max_group=17` FAIL，读写吞吐/p99 与基线无实质差异**（写 79.6–79.7k/s、
总读 235.0–235.8k rows/s、seed p99 32.5–37.6ms、live p99 267–303ms）。

**结论：这不是调度/预算问题，是机制问题。** 证据：

- E1 把 in-flight 预算放宽 50%，deferred 占比只从 66% 降到 50%，RSS +13%，
  峰值不变。E2 把 flush 阈值放宽 33%，首次超标推迟 221s，但总占比反升到 47%。
  E3 把 pass 间隔缩到 2s（空窗从 ~3s 降到接近 0），占比几乎不变。
  三个方向各自把积压"推迟一点"，没有一个把它"消除"。
- 每轮 `pending` 24–52 个任务、`deferred` 100–142 个任务，**单轮只能处理约 1/3 的组**，
  而 in-flight 预算（2 或 3 GiB）已贴顶。154 个 measurement 的 flush 段以固定速率产生，
  compaction 每轮只消化 1/3，剩余 2/3 顺延到下一轮——积压是**稳态**，不是瞬时。
- 因此 `max_group` 的峰值 17 由「每轮可处理的组数 ÷ 每轮新增的组数」决定，
  与 pass 频率、flush 阈值、in-flight 预算的关系都很弱。

**根因定位（源码级）**：`select_pass_tasks` 按 footprint 降序装填，装到 in-flight 预算即 `break`。
单个 `(shard, measurement)` 组的任务 footprint = `rows × (columns×8+156)`。
profile A 单组 flush 段 ~141 MiB 解码后 ≈ 1.5–2 GiB 量级，于是**一轮只装得下 1–2 个大组**，
小组被 `break` 全部 defer。也就是说预算不是"每轮做多少个任务"，而是"每轮做几个大组"，
放宽预算只是让"能装下的大组"多一点，无法让轮转覆盖全部 154 个组。

**候选下一步（需裁决，未实施）**：

1. **引擎层：让单轮选中的任务在预算内按"组数"而非"footprint"公平轮转**——
   即预算约束的是并发执行的工作集，而不是"选进本轮的组集合"。选中后分批执行、
   边执行边释放预算，使一轮能覆盖所有到期组。这是机制修复，改动面在
   `db/lifecycle.rs` 的 pass 执行循环，需要重新评估 RSS 峰（在途工作集仍是硬上限）。
   **（已试，即 E4：覆盖问题消失但单轮工作量无界增长，已回退，见 §8.5。）**
2. **引擎层：按 measurement 数自适应 Tiny 毕业线**（建模设计 §11 已列为候选），
   让小 flush 段合并后能升层，减少 Tiny 层的反复重合并。
3. **降低目标**：接受 `max_group` 在 80k/s 下稳定在 ~17（读写吞吐、错误率、
   RSS 均健康，仅此项超标），把门禁改为"`max_group ≤ 24` 且不单调增长"——
   这是口径变更，必须由你明确裁决。
   **（2026-12-10 已裁决：放宽到 32，见 §8.7。）**
4. **放弃 80k/s 档**，退到已验证全绿的更低档位。

在裁决前不再做第四轮调参实验（按 §4 调试熔断：同一问题连续 3 轮未解，停止继续改参数），
不启动批次 D，不降低门禁。

### 8.5 E4：取消选中阶段的字节截断——已实验并回退（2026-12-09）

按 §8.4 方向 1 做了 E4：`select_pass_tasks` 不再按 `compaction_max_inflight_bytes` 截断
选中集合（执行侧本就按 `compaction_concurrency` 分块、逐块释放输入）。RED→GREEN 单测
后跑 30min（`chronix-test-artifacts/history-bench-runs/20261209-compaction-e4-coverage-fix/`）：

| 指标 | C 基线 | E4 | 说明 |
|---|---:|---:|---|
| deferred 峰 | 142 | **0** | 每轮选中全部 154 组 |
| 反压采样占比 | 15.1% | 5.6% | |
| seed p99 | 33.6ms | 13.8ms | |
| single p99 | 41.9ms | 18.9ms | |
| 读吞吐 | 235,463 | 244,114 | |
| `max_group` 峰 | 17 | 17 | **仍 FAIL**；前 18 分钟峰仅 11，末 12 分钟冲到 17 |
| 单轮时长 | ~2.2s | 5s → **23.5s** | 随运行时长持续增长 |
| 单轮已提交 footprint | ~2.0 GiB | 3.6 → **23.8 GiB** | 随运行时长持续增长 |
| RSS 峰 | 2,627 MiB | 2,811 MiB | |

**结论与回退理由**：字节预算同时承担着"限制单轮重写量"的作用。在 2 路 size-tiered
合并、Tiny 层不毕业的条件下，每一轮都会把每个组的历史整体重写一遍（O(n²) 写放大）；
取消截断后单轮工作量随运行时长无界增长，长跑必然失控（默认
`compaction_pass_budget=30s` 下会被时间预算截断，饥饿以另一种形式回来）。
按"中性或有害即回退"，**选中逻辑已回退到提交前**。保留
`compaction_working_set_bytes`（按 chunk 登记的瞬时工作集）及其测试：E4 的 CSV 首次
量出"已提交 3.6–23.8 GiB、瞬时驻留 0.17–1.24 GiB"，约 19 倍（= 每轮 154 组 ÷ 并发 8），
证实原 gauge 不能当内存读数。

**根因更新**：`max_group` 的直接成因不是"每轮覆盖不全"（那只是症状），而是**重写放大**
——单轮越到后面越重，才装不下更多组。下一步应针对写放大（例如 Tiny 层毕业条件改按
解码后大小/行数而非压缩后字节，或限制单组单轮重写比例），而不是继续改选中逻辑。

### 8.6 soak 装置时钟修正，并更正一处误判（2026-12-10）

- **装置偏差（已修）**：原 `ts_ms = write_base + tick × owned_tags / 2`，等于 tick 间隔
  只在 `write_rate=100k/s` 时成立。RED 实测：80k/s 下 100 万个 tick 的时间戳只前进
  1,500,000 ms，应为 1,875,000 ms（**0.8× 实时**）。30min 窗口内时间戳只覆盖约 24 分钟，
  `live` 的"最近 10 分钟"实际装了 12.5 分钟的数据。修复：`tick_timestamp_ms` 按 tick
  间隔前进；结果行新增 `ts_span_s` 供核对。
- **影响**：live 窗口的数据密度下降 20%。C、E1–E4 的 `live` p99 与修复后**不可直接
  比较**，需要重建基线；seed/single/agg 读的是独立 seed，不受影响。
- **更正 E4 汇报里的一处误判**：当时写"时间戳挤在约 1 秒内、数据量比真实小 80 倍"
  是算错的。实际时间戳覆盖约 24 分钟；落盘只有 28 MB 是因为合成值完全线性
  （`value = tick`、时间戳等差），压缩后约 0.15 B/行，10h 跑是 0.17 B/行，同一量级。
  与生产真正有差距的是**值的熵**（FORK.md 的 POC 数据约 1.08 B/点），不是时间戳范围。
- **对既有结论的影响**：合成数据把"段长期停在 Tiny 层并被反复重写"这一相放大了
  （真实数据约 1 B/点时，Tiny 层毕业约快 8 倍）。因此**段数、`max_group`、读放大的
  绝对值不能直接外推到生产**；吞吐、错误率、RSS 不依赖值的熵，仍然有效。
- **未做（待裁决）**：提高合成值的熵会改变所有历史基线的可比性，属口径变更。

### 8.7 `max_group` 门禁由 8 放宽到 32（2026-12-10，用户裁决）

- **改动**：soak 断言（`MAX_SEGMENTS_PER_GROUP`）与 `offline_gates.py` 同步改为 32。
  不在 D1–D10 内（迁移设计与评审关闭矩阵均未定义该阈值）；其余门禁（p99 < 500ms、
  读 ≥ 200k rows/s、写 ≥ 99%、四类错误 = 0、RSS ≤ 6 GiB、compaction 0 失败）不变。
- **依据**：8 是写反压拐点而非 SLA。判读规则见 `docs/ops/history-100k-tuning.md`
  「`max_group` 门禁」。
  **（2026-12-10 更正：当时按"实测峰 17"写"32 约 2 倍余量"过于乐观。同配置复跑峰到 31，
  距阈值仅 1。见 §8.8.5。）**
- **校准**：峰 17 的 C 基线 `ALL ASSESSED GATES PASS`；峰 184 的 10h 运行仍
  `FAILURES: max_group`。
- **回退后重建的 30min 基线**（`chronix-test-artifacts/history-bench-runs/20261210-post-fix-baseline/`，
  时钟已 1:1：`ts_span_s=1797.4` / `elapsed=1801.0s`）：

  | 指标 | C 基线（0.8× 时钟） | E4（已回退） | 回退 + 时钟修正 |
  |---|---:|---:|---:|
  | `max_group` 峰 | 17 | 17 | 17 |
  | >8 / >16 的采样数 | 78 / 27 | 51 / 10 | 97 / 27 |
  | deferred 峰 | 142 | 0 | 142 |
  | 单轮时长 中位 / 后半程峰 | 2,340 / 3,107ms | 12,237 / 23,462ms | 2,343 / 4,196ms |
  | 单轮已提交 峰 | 2,048 MiB | 25,474 MiB | 2,046 MiB |
  | 瞬时驻留 中位 / 峰 | — | 780 / 1,359 MiB | 727 / 1,282 MiB |
  | 反压采样占比 | 15.1% | 5.6% | 15.1% |
  | RSS 峰 | 2,627 MiB | 2,811 MiB | 2,368 MiB |
  | compaction 完成任务 | 6,213 | 12,474 | 6,064 |
  | 写 | 79,673/s | 79,865/s | 79,691/s |
  | 读 总 / seed | 235,463 / 232,295 | 244,114 / 240,835 | 235,457 / 232,289 |
  | live p50 / p99 | 76.4 / 266.8ms | 80.6 / 276.6ms | 63.3 / 225.8ms |
  | seed p99 / single p99 | 33.6 / 41.9ms | 37.6 / 35.1ms | 34.6 / 30.3ms |

  - 回退后与 C 基线逐项重合（单轮时长、已提交量、deferred、反压、任务数），
    E4 引入的无界增长已消除。
  - **live p99 267→226ms 不是引擎变快**：时钟修正后"最近 10 分钟"从 12.5 分钟的数据
    变回 10 分钟，密度降 20%。此后 live 的对照基线是本表第三列。
  - RSS 峰 2,368 MiB（C 基线 2,627），在噪声范围内。
  - `rss_gen_drift` 三次 30min 分别为 142 / −370 / 491 MiB/h，离散度远超阈值 400，
    印证 30min 窗口**不可用于**判断增长；该门禁只在 ≥2h 生效，本次 `NOT_ASSESSED`。
- **带新阈值的端到端验证**（`chronix-test-artifacts/history-bench-runs/20261210-gate32-verify/`，
  重编后的二进制，30min）：`test result: ok. 1 passed`、`test_rc=0 gate_rc=0`、
  `VERDICT: ALL ASSESSED GATES PASS`。`max_group` 峰 17（>16 的采样 15%）、
  deferred 峰 141、反压 15.0%、RSS 峰 2,708 MiB、写 79,452/s（99.31%）、
  读 242,363 rows/s、seed p99 16.2ms、live p99 215.5ms、`ts_span_s=1798.8`。
  这是 30min 档第一次二进制断言与离线门禁同时通过。
  **仍未覆盖**：≥2h 的 RSS 增长门禁（本窗口 `NOT_ASSESSED`）与 10h 长跑（批次 D 未做）。

### 8.8 `max_group` 机制研究：它量的是碎片数，不是读放大（2026-12-10）

针对"让 `max_group` 冲高后能自然消退、不涨到巨大"做了一轮源码 + 探针 + 实测研究，
结论纠正了此前对该指标的三处误读，并记录一条**已证伪**的改进路线。

#### 8.8.1 指标语义（已验证）

- 定义（`catalog.rs:819`）：最大的 `(shard, measurement)` 组内 **Active 段数**。
  段按时间顺序追加时，该数是**碎片数**，不是读放大。
- 读路径（`stream.rs:622` `build_buckets`）只把**时间范围重叠**的段归入同一 bucket
  做 K 路归并；不重叠的段各自成桶、顺序扫。
- 探针实测最深组：15 段全在 Tiny 层，**105 对里只有 1 对时间重叠**。
- 真实 soak 对照（`20261210-gate32-verify`）：`max_group>15` 时 live p99 中位
  **223.6ms**；`max_group≤8` 时 **260.8ms** —— **段数多时读延迟反而更低**（段小、扫描快）。

#### 8.8.2 形态：锯齿 → 谷底抬升 → 平台，但峰有界（已验证）

`20261210-gate32-verify` 的 `max_group` 时间线：

- 前 17 分钟：健康锯齿，冲到 11–17 后 **50–80s 内回落到 1–2**（7 次，谷底都回到 1–2）。
- 17 分钟后：谷底抬到 14–15，峰保持 17，**平台约 400s 不再回落**。
- 峰 **17 是有界稳态**（触发阈值之后），不随运行时长增长；10h 事故的 184 是另一个病
  （每 5s flush、136KB Tiny 空转，批次 A 已修）。

所以"冲高后自然消退"这个性质，**A/B 之后引擎本来就有**；17 分钟后的平台是稳态而非漂移
（读写吞吐/错误率/RSS 全程健康）。

#### 8.8.3 真正随时间衰减的量（已验证）——长期风险在这里

| 阶段 | 每轮选中组数 | 任务均重 | 单轮已提交 |
|---|---:|---:|---:|
| 前 17min | 34 | 60 MiB | 2,047 MiB |
| 平台期 | 18 | 113 MiB | 2,039 MiB |
| 回落期 | 14 | 146 MiB | 2,038 MiB |

in-flight 预算固定 2 GiB，而 picker 把**整个 Tiny 层**作为一个任务，任务随组内历史变重
（60→146 MiB），于是**每轮能装下的组数持续衰减**。10h 尺度是否衰到 compaction 追不上，
30min 窗口看不出——**这才是需要长跑回答的问题**，而不是 `max_group`。

#### 8.8.4 已证伪：Tiny 层改"相邻配对合并"（E5，已回退）

改动：`pick_size_tiered` 不再整层合并，改为按段 ID 相邻两两配对。
RED→GREEN 单测通过（任务重量恒定、`lww_consistency` 4/4 通过）。
4 分钟 1/20 速率探针显示任务均重钉在 1.5–2.0 MiB、每轮组数不再衰减（192 vs 基线 30）。

**满速 30min 实测严重回归**（`20261210-pairing-verify`）：

| 指标 | 基线 | E5 配对 |
|---|---:|---:|
| `max_group` 峰 | 17 | **158** |
| `send_fail` | 0 | **3,876** |
| `read_errors` | 0 | **1** |
| 反压采样 | 15.0% | **77.5%** |
| `max_deferred` | 141 | **9,692** |
| live p99 | 215ms | **1,583ms** |
| 写吞吐 | 99.3% | **98.75%** |
| 单轮时长 | 2.3s | **8.6s+** |

失败机制：配对让一轮产出 6 倍任务（188 vs 30），每个任务都要读 2 段/写 1 段/fsync/登记
catalog，**总 I/O 与元数据操作暴增**，单轮被拉长，compaction 有效吞吐反而下降；
同时配对产物仍是小 Tiny 段，净减速度跟不上 flush → `max_group` 冲高 → 写反压 →
`send_fail` → 恶性循环。

**教训**：低速率短探针验证了"任务变轻、组数不衰减"为真，但没暴露满速下"I/O 总量翻倍"
这个致命代价。**机制探针不能替代满速验证**。已回退，代码与远端一致。

#### 8.8.5 回退确认，以及峰值在运行间波动这一事实（已验证）

回退后重跑 30min（`20261210-post-revert-confirm`）：`test_rc=0 gate_rc=0`、
`VERDICT: ALL ASSESSED GATES PASS`，`send_fail=0`、`read_errors=0`、`max_deferred=143`、
写 99.06%、读 230,624 rows/s、RSS 峰 2,628 MiB —— 引擎已恢复健康。

**但 `max_group` 峰是 31，不是上一次的 17**（同代码、同配置）：

| 运行 | 峰 | 均 | >16 采样 | 最长连续 >16 | 反压 |
|---|---:|---:|---:|---:|---:|
| `20261210-gate32-verify` | 17 | 8.5 | 27 | 50s | 15% |
| `20261210-post-revert-confirm` | **31** | 13.4 | 51 | **250s** | 28% |

两次都是"冲高后回落"（31→8，17→1），消退性质成立。但要更正两处：

1. **"峰 17 是有界稳态"不成立**——峰值在运行间波动，31 距阈值 32 只差 1。
   §8.7 写的"32 约为实测峰的 2 倍"过于乐观，实际余量很薄。
2. **平台不是唯一形态**：这次出现了约 300s 的持续爬升（17→18→21→22→25→26→27→28→29→31），
   然后才回落。共同点是"那段时间 compaction 追不上 flush"。

**结论边界**：30min 内峰值可到 31；**10h 会到多少没有证据**（10h 的 184 是 flush 风暴，
批次 A 已修，修完后的 10h 峰值从未测过）。§8.8.3 的"每轮组数衰减"确实带来了更多反压
（15%→28%），但未导致门禁失败。

### 8.9 10h 80k 验收（2026-12-11）：数据零丢失，两项门禁失败，失败根因已定位

批次 D 的长跑于 2026-12-10 23:00 由用户级 systemd 定时器启动、2026-12-11 09:00 结束
（`elapsed=36003.4s`）。代码 `rs-iot e5db2fa` / `chronix-fork 61ebcf0`；
配置为 profile A（154 series、50 写、50 读、250 read QPS），
`size-tiered/threshold=2/并发 8/触发 4/每轮 192 任务/单轮预算 300s/max_input 256MiB`。
结果目录 `chronix-test-artifacts/history-bench-runs/20261210-2300-10h-80k/`。

#### 8.9.1 主链路与读延迟：全部达标（已验证）

| 指标 | 实测 | 门禁 |
|---|---|---|
| 写入/送达 | 2,876,048,772 / 2,876,048,772 行 | — |
| `errors` / `dropped` / `send_fail` / `read_errors` | 0 / 0 / 0 / 0 | PASS |
| 写吞吐 | 79,883 行/s（目标 99.85%） | PASS（≥99%） |
| 读吞吐 | 244,633 行/s | PASS（≥200k） |
| p99（写入口） | 11ms | PASS（<500ms） |
| RSS 峰 | 3,385.5 MiB | PASS（≤6GiB） |
| RSS 增长漂移 | +63.0 MiB/h | PASS（≤400） |

读 shape（每 50 次 seed 探测一次）：seed 8,688,574 次 p50 1.7ms / p99 12.0ms；
live 59,105 次 p50 48.2ms / p99 **130.7ms**；single 59,096 次 p50 4.1ms / p99 15.7ms；
agg 59,086 次 p50 1.6ms / p99 9.6ms。live 的 p99 比 30min 基线（226ms）更低。

#### 8.9.2 两项失败：`max_group` 190、compaction 任务失败 2,934（已验证）

- `max_group`：p50 **68**、p95 **154**、峰 **190**；69.5% 采样点 >32。小时级形态
  18→90→104→146→157→**110**→189→150，**会回落但平台在 100–190**，不是单调发散。
- 写反压：**93.2%** 采样点处于反压（30min 基线 15–28%）。
- `compaction_task_failures_total`：**2,934**，首次出现在 t=4.32h，之后几乎每秒 +1/+2
  （1,828 个采样秒有增量），直到结束。

#### 8.9.3 失败根因：2 段组超过 256MiB 且按设计不可再拆（已验证）

soak 默认不初始化 tracing，CSV 只有计数没有原因。用最终数据目录的副本单开一次
引擎（同一配置、`RUST_LOG=chronix=warn,chronix_engine=warn`）复现，90s 内 19 次失败，
真实日志：

```
WARN chronix::db::lifecycle: Compaction task failed shard=shard-41595 \
  error=Compaction input too large: 302604455 bytes exceeds 268435456 byte limit
WARN chronix_engine::compaction::executor: compaction input exceeds the cap and this \
  group cannot be split smaller: it stays unmerged until compaction_max_input_bytes \
  is raised shard=shard-41595 measurement=tag146 inputs=2 \
  loaded_bytes=270555536 limit_bytes=268435456
```

机制链条：

1. executor 的预算是**解码后 Arrow 字节**（`get_array_memory_size()`），不是磁盘压缩字节
   （最终语料 5,946 个段全部 ≤0.93MB 压缩，但两段解码后可达 270–300MB）。
2. `CompactionTask::is_splittable()` 定义为 `inputs >= SPLIT_MIN_GROUP`，而
   `SPLIT_MIN_GROUP = 4`（`picker.rs`）。**2 段组永远不被再拆**。
3. 于是 picker 每轮照旧吐出这对段 → executor 每轮拒绝（`InputTooLarge`）→
   计数器 +1/+2 → 那两段永远不合并。每秒重复，正是观测到的失败节律。

复现中另见一条独立告警：`overlapping segments detected at same level
measurement="tag023" segment_a=216517 segment_b=216518`（同层时间重叠），未定位，
记入遗留。

#### 8.9.4 处置选项（未裁决，不自行改方案）

| 选项 | 做法 | 代价/风险 |
|---|---|---|
| A | 限制 compaction **输出**段大小（解码字节上限），使任意两段之和不会越过 256MiB | 需要输出侧切分逻辑；段数会多一档 |
| B | 允许 2 段组拆成"单段重写"任务 | 单段任务不减段数，只重编码，收益存疑 |
| C | 把"不可拆且超预算"的组标记为 settled，picker 不再重选，同时单独出指标 | 不动数据布局，止住失败风暴与空转 I/O；两段永久共存 |
| D | 提高 `compaction_max_input_bytes` | 并发 8 × 上限直接吃内存；且只是把阈值推到更大的段 |

无论选哪个，`max_group` 190 与 93% 反压是**另一个问题**（compaction 有效吞吐 < 写入），
不会因修掉失败计数而消失。

#### 8.9.5 可观测性缺口（待修）

soak 只有 `RSIOT_CHRONIX_SOAK_TRACE=1` 时才装 tracing subscriber，否则所有
`Compaction task failed` 的 `warn!` 全部丢弃——本次只能靠事后离线复现拿到原因。
建议：失败计数首次非零时至少打一条带 `error` 的日志（或把 error kind 写进 CSV 列）。
### 8.10 根因再定位：尺寸混档让 compaction 做无效重活（2026-12-11，已验证）

§8.9 把失败归到“2 段组超过 256 MiB 且不可再拆”，并给出 A–D 四个处置选项；你裁决为 C+A。
出计划前按源码把 picker 的候选任务在 10h 跑的**末态数据**上重放了一遍，结论是：卡死对只是症状，
真正让 `max_group` 到 190、反压 93% 的是 compaction 在反复重写大段。**只做字面 C+A 不够。**

**证据（可复核，材料在 `20261210-2300-10h-80k/analysis/`）**

| # | 事实 | 来源 |
|---|---|---|
| E1 | 末态 5,946 段 100% 在 Tiny 层；154 个组**每个**都有两段之和 >256 MiB | 只读探针，调用真实 picker 与 `select_pass_tasks` |
| E2 | 候选 601 个任务中 308 个是“大段 + 1 个小跟班”，占候选内存足迹的 **97.6%**（432 GiB 中的 422 GiB） | 同上 |
| E3 | 单轮只放行 4 个任务（1 个组）；每轮任务数 16→8→4→2，吞吐 2.52→0.21 个/s；轮间隔 p50 10 s | `profile-a.csv`，3,393 个采样 |
| E4 | 失败原文 `Compaction input too large: 302604455 bytes exceeds 268435456 byte limit`，`inputs=2` | 数据副本离线复现 |

**因果链（代码行号见收敛性计划 §1.3）**：同层混尺寸（`SizeTier` 按压缩字节分档，Tiny 把 0.4 MiB 与
166 MiB 的段放在一起）→ 切块规则“当前块不足 2 个输入就不切”使每个大段恰好拖一个小段 →
这种任务的内存足迹约 1.3 GiB，2 GiB 的单轮预算一轮只装得下 1 个组 → 大段每轮被重写、段数不降 →
两个大段在 id 序上相邻后必然超限 → 被拒的任务下一轮原样再选。

**对 §8.9.4 的修正**：四个选项都只处理最后一环（卡死对）。用策略模型把字面 C+A 跑 10 小时：
失败归零，但 `max_group` 逐小时 9→…→66 不收敛，重写量 78 GiB/h 是各方案最高（现行 58）。
因此把 C+A 扩成 **S+C+A**（S = 只合并 id 相邻且尺寸相近的段；A 的输出上限移到 picker 侧实现；
C 改为 picker 直接判定“相邻两段超限即终态”，另加拒绝备忘兜底）。完整设计、测试清单与停点见
[`2026-12-11-history-chronix-compaction-convergence-plan.md`](2026-12-11-history-chronix-compaction-convergence-plan.md)。模型只用于比较规则，**不含每个任务的 I/O 开销**，结论须由满速实测确认。

**范围外的两个发现**（记录，不在本计划处理）：

- 上游 v0.12.0（`5ef301e`）未改 `picker.rs`/`executor.rs`；`db/lifecycle.rs` 有 547 行变更，后续同步需手工合并。
- `detect_segment_overlaps` 在复现时报告同层时间重叠（`tag023` 的 216517/216518），未定位。

### 8.11 批次 F 实施偏差：LVC 在“冷启动 + 乱序旧点”下返回过期值（2026-12-11，已修复）

- **事实（已验证）**：新增单测
  `history::chronix::tests::last_value_reads_flushed_data_cold_and_ignores_a_late_memtable_candidate`
  先写入 `t+2s` 并 flush，关闭再重开引擎（LVC 冷），随后写入 `t+1s` 的乱序旧点。
  `enable_last_value_cache(true)` 时 `last_value` 返回 **`t+1s`（旧值）**；
  关闭 LVC 后返回 **`t+2s`（正确值）**。
- **根因（源码）**：`chronix-fork/crates/chronix/src/db/query.rs` 的 LVC 命中路径
  直接返回缓存点，不校验落盘段是否已有更新点；`db/write.rs` 对每次 insert
  无条件 `lvc.update(point)`。冷启动缓存为空时，先到的乱序旧点会成为该 series 的
  首条缓存并被直接信任。现有 fork 单测只覆盖“同进程先写新点、后写旧点”
  （`older_does_not_overwrite`），未覆盖“重启后缓存为空、先写旧点”。
- **影响**：`last=1` 在进程重启后首次查询、且该 series 先收到离线/乱序旧点时，
  会返回过期当前值。这是正确性问题，不是性能问题。
- **修复（A，用户裁决 2026-12-11）**：
  1. fork 写路径改用 `LastValueCache::update_if_present`：**写不创建缓存条目**，
     冷启动后先到的乱序旧点不会再成为首条缓存。
  2. `last_value` 先取 memtable 候选与 bloom 过滤后的段快照，缓存命中必须同时
     满足“memtable 无更新点”和“所有可能含该 series 的段上界不更新”；验证后再
     读一次缓存，避免并发写刷新与本次快照交错时返回旧值。完整扫描结束后把最优
     点回填缓存，后续查询恢复快路径。
  3. rs-iot 重新开启 `enable_last_value_cache(true)`。
- **回归（已验证）**：
  - fork `chronix-engine` LVC 单测 **16/16**（新增 `update_if_present` 不建条目、
    只保留更新点两条）。
  - fork `chronix` 集成测试 **3/3**，新增
    `last_value_ignores_an_out_of_order_point_after_restart_with_lvc`：重启后先写
    旧点，返回已落盘新点；扫描后缓存命中仍正确；后续新写能刷新缓存。
  - rs-iot `cargo test --features history --lib last_value` **3/3**（LVC 开启）。
- **语义边界**：缓存条目由读路径创建，因此重启后某 series 的第一次
  `last_value` 可能执行一次完整扫描；这是有意取舍，避免写路径在冷缓存上落错答案。

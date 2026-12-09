# rs-iot + Chronix 优化方案与实施计划

> **状态**：partially-implemented（批次 A、B 已完成；C–F 待执行）
> **日期**：2026-12-09
> **实施**：批次 A（fork `480ee52`、rs-iot `b4616ae`）；批次 B（fork `170021b`、rs-iot `161bf85`）；C–F 未开始
> **代码**：fork `chronix-fork`（`main@170021b`）、rs-iot（`master@161bf85`）；改动面见各批次
> **测试**：每批次的验证列；长跑用 `scripts/history-bench/run-profile-a.sh` 与 `run-crash-replay.sh`
> **遗留**：批次 C–F（A/B 已完成）；本文件是执行清单，设计依据见 `2026-12-09-history-chronix-data-model-and-tuning-design.md`（下称"建模设计"）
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
是人为积压的预期结果，不是 B 的验收结论。C–F 尚未执行。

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

### 批次 D：10h 重跑（验收点）

- 前置：A、B、C 全部合入；**全新数据目录**（10h 旧目录段状态已污染）。
- 命令：`run-profile-a.sh --duration 36000 --rate 80000 --read-qps 250 --tag 10h-rerun`
  （systemd timer 夜间启动，同 12-09 的做法）。
- 门禁：原有 13 项 + 期望 `max_group ≤ 8`、段数峰值 <2,000、`maintenance_interval=5s` 不再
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

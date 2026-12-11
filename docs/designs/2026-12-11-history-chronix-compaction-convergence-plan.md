# Chronix compaction 收敛性修复计划（相似尺寸合并 + 终态规则 + 输出上限）

> **状态**：accepted（S+C+A 与 R=4 于 2026-12-11 经用户批准）；**T0–T4 已完成**；**B 修复已完成并提交 `6248c55`**；T6（阈值 4）判定不可取；**T5-C（阈值 2 + B，完整 30min）13 项 + DEV-6 全绿**，见 DEV-T5C-1；下一步 T7 2h（同配置，判定 RSS 代际漂移是否收敛）
> **日期**：2026-12-11
> **依据**：优化计划 §8.9/§8.10；`chronix-fork` `main@61ebcf0` 源码；10h 跑末态 catalog 探针与策略模型（§2、§11）
> **范围**：`chronix-fork` 的 `compaction/picker.rs` 与 compaction 生命周期的选中/统计；rs-iot 的指标透传、soak 装置、配置注释。**不改**段文件格式、catalog 格式、读路径、flush 路径、shard 语义
> **前置**：优化计划批次 A/B/C 已落地；D 的 10h 验收未通过（§8.9）
> **规范**：fork `FORK.md`；建模设计 `2026-12-09-history-chronix-data-model-and-tuning-design.md`；本仓 `docs/conventions/documentation.md`
> **遗留**：T5–T8 待实施；§11 的模型数字来自已停用的 Python 原型，已由 T0/T1 的 Rust 模型复核，只可作规则相对比较（见“实施偏差”）

## 实施偏差

| 编号 | 阶段 | 计划 | 实测 | 原因 | 处置 |
|---|---|---|---|---|---|
| DEV-T0-1 | T0 Step 1/3 | 10k/s、90s、默认 60s age flush，只把 `compaction_max_input_bytes` 压到 4 KiB，预期 DEV-6 FAIL 并复现“失败无原因日志” | 90s 内只有 60s 的一次 age flush，154 组各 1 段（`max_group=1`），compaction 0 任务、DEV-6 PASS，**无法复现失败** | 10k/s 的 memtable 远未达到 15% 内存阈值；60s 年龄触发在 90s 窗口只够一次。计划的预期误判了触发条件 | drill 额外设 `RSIOT_CHRONIX_SOAK_MAX_UNFLUSHED_AGE_SECS=10`（60s→10s），其余参数不变；该跑触发 2,306 次失败，日志仍 0 条原因，RED 成立。只改观测参数，不改日志链路 |
| DEV-T0-2 | T0 Step 1 | 命令用 `--read-qps 50`，但门禁固定按 `read rows/s >= 200000` 判定 | 50 QPS × 1,000 rows/query = 49,870 rows/s，读门禁必然 FAIL；与 compaction 无关 | 200k 阈值按默认 250 QPS 标定，50 QPS 在 90s 内数学上达不到 | T0 的 RED/GREEN 统一改用 250 QPS 隔离读门禁；不为短 smoke 调整门禁公式（不在 T0 范围） |
| DEV-T0-3 | T0 Step 5 | 计划未定义策略模型的维护轮间隔；模型按脚本里的 5s 轮询间隔建模 | 首跑 10h：tasks=38,818、fails=1,780、rewritten=1,623.9 GiB、max_group=25；相对 §11 “现行”行 18,020/510/580/62 高 1.6–2.8 倍 | E2 实测轮间隔 p50=10s（5s 轮询 + 单轮执行耗时）；只按 5s 轮询会过度 compaction | 模型默认 `--maintenance-secs=10`（可显式覆盖）。10s 结果 19,707 任务、687 失败、840 GiB、max_group 45；11s 结果 17,895/580/770/49。绝对值仍差 1.2–1.5 倍（模型不含每任务 I/O、反压、flush 抖动），按 §2 只用于规则相对比较，不作验收数字 |
| DEV-T3-1 | T3 Step 1/4 | 命令写 `cargo test -j 2 -p chronix --lib refused memoized unmergeable` | cargo 只接受一个 TESTNAME，报 `unexpected argument 'memoized'` | 三个过滤词不能同时传给 cargo；libtest 需要 `--` 后的参数 | 改用模块过滤 `cargo test -j 2 -p chronix --lib refusal_tests`，3 条全过 |
| DEV-T3-2 | T3 Step 5 | 全量门禁写 `cargo test -j 2 -p chronix --test documented_metrics` | `no test target named documented_metrics in chronix package`；目标实际在 `chronixd` | 包名写错，测试文件位于 `crates/chronixd/tests/` | 改跑 `cargo test -j 2 -p chronixd --test documented_metrics`，2 条全过；其余门禁命令未变 |
| DEV-T4-1 | T4 验证 | smoke 命令用 `--read-qps 50`，门禁固定按 `read rows/s >= 200000` 判定 | 50 QPS × 1,000 rows/query = 50k rows/s，读门禁必然 FAIL；与 T4 要验证的透传/CSV 无关 | 同 DEV-T0-2：200k 阈值按 250 QPS 标定 | T4 smoke 改用 250 QPS，其余参数不变；T4 结论只看 CSV 两列与 `refused_pending` |
| DEV-T5-1 | T5 30min 80k/s | 计划预期反压不增长、`max_group` 进入平台、任务/轮几十；反压 >30% 即熔断并转 T6 | 10.7min 时反压 **28/64=43.8%**，按熔断停止：`max_group p50/p95/max=15/18/19`、失败 0、`unmergeable=0`、`refused=0`、单轮最长 4.65s、RSS 峰 1.65GiB。只读快照 1,148 段中有 **377 个同层重叠对 / 144 组**（旧 10h 末态 5,946 段 83 对 / 67 组）；日志有 19,953 条 `overlapping segments detected`（4.7MB） | 推断：S 规则（R=4）不把小于大段 1/4 的尾部段并入大段，尾部段的时间范围落在大段内部，形成同层重叠；这些段数量约 10–18/组，计划 §5.2 只预期约 6/组。T0 打开的 warn 日志把每次 flush/compaction 的 overlap 诊断放大成日志风暴。**未验证**，需 T6 数据或专项实验确认 | 用户选 B（2026-12-11）：planner 增加“时间重叠覆盖尺寸比”的 run 合并，重叠 chunk 在硬上限内允许超过软目标、不拆成两个重叠输出；新 flush 落在大段范围之外时仍不合并。overlap 逐对降为 `debug`，每进程每 60s 最多一条 summary `warn`。新增 3 条 picker 测试；模型 10h `max_group 9/13/15`、overlap_pairs 134，快照 103 轮/47 对。真实效果待 T6 后用只读快照复核 |
| DEV-T6-1 | T6 30min 80k/s，阈值 4 | 计划预期任务/小时约降到 1/3，`max_group` 仍 ≤20 | 16.6min 时停止：`max_group p50/p95/max=19/31/32`（p95 已 31，仍在爬升）、反压 **71/99=71.7%**、失败 0、`unmergeable=0`、`refused=0`、单轮最长 2.18s、RSS 峰 1.40GiB、完成任务 1,424（约 5.2k/h）。日志 2.0KB/10 条 summary（B 的限流有效） | 阈值 4 把 compaction 次数压得太低，组段数反而从 T5 的 15–19 升到 19–32，越过写反压拐点（`4×count_trigger=16`）；任务数下降没有换来稳定 | 停止 T6，未改参数。下一步应回到阈值 2 + B 重跑 T5（模型 max_group 9/13/15，预计低于反压拐点）；若仍 >16，再单独调 `compaction_count_trigger`，不要用阈值 4 继续 |
| DEV-T5B-1 | T5-B 30min 80k/s，阈值 2 + B | 验证 B 后 max_group/反压是否回到稳定区 | 18.25min 时反压 **52/109=47.7%** 触发熔断停止：`max_group p50/p95/max=16/19/19`、失败 0、单轮最长 4.43s、RSS 峰 1.99GiB、任务 7,410（约 24.4k/h）。只读快照 1,133 段 **47 重叠对 / 32 组**（B 前 T5 为 377/144），日志 14 条 summary | B 把重叠和日志修好；反压仍因组段数 16–19 越过 `4×count_trigger=16` 的写反压拐点，不是重叠导致。阈值 2 下任务吞吐约 6.8/s，组数稳定在 16–19，没有继续发散 | 未改配置/代码。请裁决：A) 把 `compaction_count_trigger` 从 4 提到 8（反压拐点 32，与 max_group 门禁一致）后重跑 T5-B；B) 保留 4，增加 compaction 吞吐（并发/inflight/任务数）把 max_group 压到 ≤16；C) 接受 16–19 的反压为设计内的温和节流，跑完整 30min 看写入率和 13 门禁 |
| DEV-T5C-1 | T5-C 30min 80k/s（阈值 2 + B，选项 C） | 30min 门禁不要求反压占比；只看 13 项 + DEV-6 | **全绿**：写入 79,343/s（99.18% 目标）、读 239,803 rows/s、p99 23ms、`max_group` 25（≤32）、RSS 峰 2,135.9 MiB、失败 0、`unmergeable=0`、`refused=0`、`send_fail/errors/dropped/read_errors` 全 0；`active_queries` 峰 8/8（贴帽通过）。反压 **138/180=76.7%**，5min 后基本持续 100%。末态 1,195 段 **27 重叠对 / 21 组**；日志 6.0KB / 24 条 summary | 反压持续但只节流不丢数：`(段数−16)×10ms`/批，19–25 段即 30–90ms，写入仍达 99.18%。`max_group` 在 19–25 之间走平（非发散），总段数 512→1,041（+17.6/min，shard 填充期）。B 的重叠/日志收益在满速下确认 | 采用选项 C，未改代码或参数。**遗留信号**：`rss_gen_drift=179.2 MiB/h`（谷值 999.7→1,673.9 MiB，trough_n=18）与 DEV-4 的 400 MiB/h 预算同向但未评估（窗口 30min<120min）；必须由 T7 2h 跑判定是否收敛，不能据 30min 下结论 |

## 0. 一页结论

**问题不是“卡死对”，是 compaction 在做大量无效的重活。** 10h 跑结束时（已验证，§1.2）：

1. 5,946 个段**全部**落在 Tiny 层（压缩后 <1 MiB），但解码后从 0.4 MiB 到 166 MiB，相差 400 倍；
   154 个组**每个**都有两段之和超过 executor 的 256 MiB 上限——永远合不到一起。
2. picker 给出的 601 个候选任务里，308 个是“大段 + 1 个小跟班”：占候选 **97.6% 的内存足迹**，
   只为把 0.4–21 MiB 新数据并进一个 137–166 MiB 的段——下一轮再重写一遍。
3. 单轮预算 2 GiB 被这种任务吃光，**每轮只能服务 1 个组**：任务吞吐从第 0 小时的
   2.52 个/s 掉到第 3 小时起的 0.21 个/s（约 10 倍），反压 93%，`max_group` 190。

**方案（三条规则，全部在 picker 侧，不碰 executor 的写路径）：**

| 规则 | 一句话 | 对应原方案 |
|---|---|---|
| **S 相似尺寸合并** | 只合并 **segment id 相邻且尺寸相近**（比值 ≤ 4）的段；大段不再为小跟班重写 | 新增（根因） |
| **A 输出上限** | 软目标 T = C/2 用于切块，硬上限 C（256 MiB）用于放行；输出永不超过 C | 原方案 A，改到 picker 侧实现 |
| **C 终态规则** | 相邻两段之和 > C 即判“终态”：不再选中、单独出指标、不算失败；另加“拒绝备忘”兜底 | 原方案 C |

**预期（模型推演，未验证）**：10h 末态积压 71 轮排空、0 失败；稳态 `max_group` 最大 15
（现行规则 62、字面 C+A 66 且不收敛）；compaction 重写量不高于现状。**满速实测前这些数字都不作数。**

## 1. 问题：代码与数据怎么说

### 1.1 量纲（先统一，后面全用这套符号）

| 符号 | 含义 | 代码位置 | 备注 |
|---|---|---|---|
| `C` | executor **硬上限**：一个任务解码后的 Arrow 字节 | `chronix-fork/crates/chronix-engine/src/compaction/executor.rs:276` | 配置键 `compaction_max_input_bytes`，默认 256 MiB；超过即 `InputTooLarge` |
| `D(seg)` | 段的解码字节**估计**：`row_count × column_count × 8` | 本计划新增 | profile A 实测 24 B/行，估计 32 B/行（上界） |
| `F(seg)` | 内存足迹估计：`row_count × (column_count × 8 + 156)` | `picker.rs:699` `footprint_bytes_of` | 现行切分与单轮预算所用；本计划不改 |
| `T` | 输出**软目标**：`C / 2` | 本计划新增 | 默认 128 MiB |
| `R` | 相似尺寸比：同一合并内最大/最小 ≤ 4 | 本计划新增常量 | §11 有 R=2/3/4 的对比 |

现行实现把 `C` 同时用于两件事且**单位不同**：picker 按 `F` 切块（`picker.rs:646` `split_by_task_footprint`），
executor 按**实际解码字节**拒绝。profile A 上 `F ≈ 7.8 × D`，所以 picker 认为的“256 MiB 任务”
只相当于 33 MiB 解码数据——而对单段超过这个数的段，切块规则干脆失效（见 1.3）。

### 1.2 证据

**E1 末态探针**（只读打开 10h 跑数据的副本，调用真实 picker 与 `select_pass_tasks`；原始输出与快照存于
`chronix-test-artifacts/history-bench-runs/20261210-2300-10h-80k/analysis/`）：

```
active segments=5946  tiers Tiny/Small/Medium/Large = [5946, 0, 0, 0]
groups=154  segs/group p50=29  max=91  groups_top2_sum>256MiB=154
  tag007: n=91 decoded=439MiB shape(id-order)=f1 X1 s1 X1 s3 f84      (f<10MiB s<100MiB X>=128MiB)
picker candidates: tasks=601
  [big+1: n=308 inputs=616 decoded=55142MiB footprint=431952MiB]
  [mid:   n=161 inputs=1268 decoded=9713MiB  footprint=76087MiB]
  [light: n=132 inputs=3908 decoded=971MiB   footprint=7609MiB]
select_pass_tasks(2GiB): tasks=4  [big+1: n=2 footprint=2870MiB] [mid: n=1] [light: n=1]
```

**E2 pass 节律**（10h 跑 CSV，3,393 个采样点，`compaction_tasks_completed_total` 每次自增记一轮）：

| 小时 | 轮数 | 任务/轮 | 任务/s | 失败(+) | 单轮耗时 p50 | 工作集 p50 |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 332 | 16 | 2.52 | 0 | 2.5 s | 0.72 GiB |
| 1 | 355 | 8 | 0.91 | 0 | 3.5 s | 1.65 GiB |
| 2 | 349 | 4 | 0.43 | 0 | 4.9 s | 1.68 GiB |
| 3 | 322 | 2 | 0.21 | 0 | 6.1 s | 1.19 GiB |
| 4–9 | 321–347 | 2 | 0.21–0.26 | 228–907/h | 1.8–5.8 s | 1.4–3.15 GiB |

轮与轮间隔 p50 = 10 s（5 s 维护间隔 + 单轮耗时）。全程完成 19,598 个任务、失败 2,934 个。

**E3 失败原文**（数据副本上离线复现，90 s 内 19 次）：

```
WARN chronix::db::lifecycle: Compaction task failed shard=shard-41595 \
  error=Compaction input too large: 302604455 bytes exceeds 268435456 byte limit
WARN chronix_engine::compaction::executor: compaction input exceeds the cap and this group \
  cannot be split smaller: ... measurement=tag146 inputs=2 loaded_bytes=270555536
```

### 1.3 因果链（每一环都有代码行号）

1. **同层混尺寸**：`SizeTier::classify`（`picker.rs:89`）按**压缩后**字节分四档，Tiny 是 `<1 MiB`；
   profile A 压缩率约 180 倍，于是 3 KB 的 flush 段和 965 KB 的合并段（解码后约 166 MiB）同属 Tiny，
   `pick_size_tiered`（`picker.rs:551`）把整层一起排进候选。
2. **“+1 跟班”规则**：`split_by_task_footprint`（`picker.rs:646`）只有在当前块已有 ≥2 个输入时才肯切
   （`picker.rs:665`）。一个大段后面必然拖进**恰好一个**小段：`[f(0.4 MiB), X(166 MiB)]`、
   `[X(137 MiB), s(21 MiB)]`——这就是 E1 里的 308 个 `big+1`。
3. **预算被吃光**：`select_pass_tasks`（`lifecycle.rs:2017`）按 `F` 之和受 2 GiB 约束，且“第一个组必放行、
   之后放不下即 `break`”（`lifecycle.rs:2077`）。含大段的组一轮就要 2.9–3.4 GiB ⇒ **每轮只做 1 个组**。
4. **大段只增不减**：`big+1` 的输出仍是 Tiny，下一轮又被选中、又重写一遍，直到两个大段在 id 序上相邻
   （如 `… X1 s1 X2 …` 中间的 `s1` 被并掉）⇒ `[X1, X2]` 解码后 >256 MiB ⇒ `InputTooLarge`。
5. **永久重试**：被拒的任务不改变 catalog，下一轮 picker 原样再选。executor 的
   `is_splittable()`（`picker.rs:319`）要求 ≥4 个输入，2 段组永远“不可拆”——于是每秒重读
   约 270–300 MB 再扔掉，直到 shard 过期。

### 1.4 为什么调参绕不过去

E1–E5（优化计划 §8.4/§8.5/§8.8）把 in-flight 预算、flush 比例、维护间隔、选中截断、相邻配对各试了一遍，
`max_group` 峰值都停在 17–31（30min）。对照 1.3 可见它们都没碰到三条结构性规则：
**同层混尺寸**、**“+1 跟班”**、**终态无定义**。不动这三条，只调数值等于换一种方式重写大段。

### 1.5 与“字面 C+A”的差异（2026-12-11 已裁决：采纳 S+C+A）

你定的是 C（不可拆且超预算的组标记 settled）+ A（限制输出大小，使任意两段之和不越过 256 MiB）。
两者都保留，但**只做这两条不够**。用同一个模型把字面 C+A 跑 10 小时（§11.2）：
失败归零，但 `max_group` 逐小时 9→17→26→45→…→66 **不收敛**，重写量 78 GiB/h 是所有方案里最高的
（现行 58、本计划 63）。原因：字面方案不碰 1.3 的第 1、2 环，大段照样为每个小跟班重写。
所以本计划加了 **S（相似尺寸合并）**，并据此调整了 A、C 的落点：

| | 字面 C+A | 本计划 | 调整理由 |
|---|---|---|---|
| A 的实现点 | executor 写出时切分输出 | **picker**：任务输入的 `ΣD ≤ T`，输出自然 ≤ T（输出行数 ≤ 输入行数，`executor.rs:208` 单任务单输出） | 不碰最敏感的写路径（catalog 登记、租约、多输出）；改动面小一个量级 |
| A 的界 | 任意两段之和 ≤ C | 软目标 T=C/2 切块；2 输入块之和在 (T, C] 时照常合并 | 保留既有“上限让位于收敛”的合理部分，终态段更大更少 |
| C 的判据 | executor 拒绝后再标记 | **picker 直接判定**：相邻两段 `ΣD > C` 即终态，不选中 | 无状态、重启不丢、不产生“先失败一次”的 I/O |
| C 的兜底 | — | 另加“拒绝备忘”：executor 真拒了就不再选 | 防估计失真或未来回归重演失败风暴 |

## 2. 证据怎么来的、能信到什么程度

| 手段 | 做法 | 能回答 | 不能回答 |
|---|---|---|---|
| 末态探针 | fork 内临时 `#[ignore]` 测试，只读打开数据副本，调用真实 `pick_with_active_shard` 与 `select_pass_tasks`（已删除，fork 工作区干净） | 现行规则在真实数据上产出什么任务 | 运行过程中的动态 |
| CSV 统计 | `profile-a.csv` 逐列聚合 | 轮次节律、吞吐退化、失败起点 | 失败原因（已靠离线复现补上） |
| 策略模型 | Rust example `compaction_policy_model`（T0 交付）：**调用真实 `CompactionPicker`**，喂 154 组 × 每 37.5 s 一个 flush 段。设计期间用的是一次性 Python 原型（已停用、未入库，数据见 §11） | 规则之间**相对**好坏、量级 | **每个任务的 I/O 与元数据开销**——E5 就是在这一步上翻车的 |
| 静态排空 | 同一个 example 的 `--snapshot` 模式：在真实末态快照上反复调用 picker 直到不再产出任务 | 现有积压几轮排空、还会不会失败 | 新数据持续进入时的形态 |

模型可信度的自检：现行规则在原型里复现了 10h 跑的三个定性特征——失败从第 3–4 小时出现、
任务吞吐塌到每轮个位数、`max_group` 不收敛。**绝对值对不上**（原型 `max_group` 62、真实 190），
因为模型不含反压让位、flush 尺寸抖动和小文件噪声。所以模型只用于比较规则，结论必须由满速实测确认。

**为什么 T0 要用 Rust 重写并直接调用真实 picker**：Python 原型是对 picker 规则的**手工复刻**，
两份实现会漂移（§11 开头记了两处已知差异），而且原型是解释执行、10 小时场景要跑几十秒到数分钟，
一次失控的版本曾占到 14 GiB 内存。Rust 版只做“喂数据、调 picker、汇总计数”，规则只有 picker 一份，
单线程、内存与段数成正比（万级段 ≈ 几 MiB），秒级跑完。

## 3. 设计

### 3.1 不变量（每条都有对应测试）

| 编号 | 不变量 | 测试 |
|---|---|---|
| I1 | picker 发出的每个任务 `ΣD ≤ C`（`C=0` 即不限时除外） | `no_task_ever_exceeds_the_cap_or_has_one_input` |
| I2 | 没有单输入任务 | 同上 |
| I3 | 一个任务的输入在 segment id 序上**连续**，且尺寸两两相差 ≤ R | `tasks_are_contiguous_in_id_order_and_within_the_run_ratio` |
| I4 | 同组任务按首个输入 id 升序、互不交错 | 既有 `pass_selection_tests`、`lww_consistency` 不改且必须继续通过 |
| I5 | 相邻两段 `ΣD > C` 的对永不被选中 | `an_adjacent_pair_over_the_hard_cap_is_terminal_and_counted` |
| I6 | 新数据上 executor 的 `InputTooLarge` 恒为 0 | soak 门禁 DEV-6（既有） |

**I3/I4 为什么是硬约束**：读路径按 **catalog 位置**判后写胜（`chronix-fork/crates/chronix/src/db/stream.rs:622`
`build_buckets` 恢复 catalog 序），而合并输出总是追加在末尾。fork 此前已修过“同组块乱序登记”
（`FORK.md` 第 10 条）。id 连续 + 左到右登记保证了这条修复在新规则下不回退；**非连续的按尺寸分桶
（Cassandra 式）本计划不做**，因为它会让较老的数据登记在较新的数据之后。

### 3.2 planner 规则（替换 `split_by_task_footprint`，TWCS 与 size-tiered 共用）

输入：一个组（TWCS）或一个层（size-tiered）的候选段，按 segment id 升序。

1. **切段（run）**：相邻两段 `D` 之比 > R 处断开；一个 run 内所有段的 `max/min ≤ R`。
2. **是否够格**：层/组先按既有阈值过滤（不变）；run 内 size-tiered 要求 `len ≥ compaction_size_tier_threshold`，
   TWCS 要求 `≥ 2`。不够格的 run 不产生任务（等后续 flush 凑数）。
3. **切块**：在 run 内按 id 序贪心装填，`ΣD + 下一段 ≤ T` 就继续装。
4. **放行与终态**：若当前块只有 1 个输入且装不下下一段——
   `ΣD ≤ C` 则放行（2 输入块，输出可超过 T）；`ΣD > C` 则左侧这段是**终态**：不出任务，
   计入 `unmergeable_pairs`，从右侧那段重新开始。
5. **收尾**：≥2 个输入的块成为任务；末尾若只剩 1 段，且并入同 run 前一块后 `ΣD ≤ C`，则并回
   （既有行为，`lww_consistency` 依赖它）；否则留着等下一个伙伴。
6. 同组全部任务按首个输入 id 升序输出。

实现（`chronix-fork/crates/chronix-engine/src/compaction/picker.rs`，完整代码）：

```rust
/// Largest size ratio between the members of one merge. A segment is never
/// rewritten to absorb a neighbour less than a quarter of its own size.
const SIZE_RUN_RATIO: u64 = 4;

/// Upper bound of the Arrow bytes a segment decodes to: one 64-bit slot per
/// column per row. Profile A measures 24 B/row against this 32 B/row, so the
/// planner under-promises; a schema with wide string columns can overshoot,
/// and the refusal memo in `db/lifecycle.rs` is what catches that.
fn decoded_bytes_of(segment: &SegmentCatalogEntry) -> u64 {
    segment
        .row_count
        .saturating_mul(u64::from(segment.column_count.max(1)) * 8)
}

/// Split an id-ordered list into runs of similar decoded size.
fn size_runs<'a>(sorted: &[&'a SegmentCatalogEntry]) -> Vec<Vec<&'a SegmentCatalogEntry>> {
    let mut runs: Vec<Vec<&SegmentCatalogEntry>> = Vec::new();
    let (mut low, mut high) = (0_u64, 0_u64);
    for segment in sorted {
        let bytes = decoded_bytes_of(segment);
        // The borrow of `runs` ends with this match: pushing into `runs` from
        // inside an arm would be a second mutable borrow.
        let joins = match runs.last_mut() {
            Some(run)
                if bytes <= low.saturating_mul(SIZE_RUN_RATIO)
                    && high <= bytes.saturating_mul(SIZE_RUN_RATIO) =>
            {
                run.push(segment);
                true
            }
            _ => false,
        };
        if joins {
            low = low.min(bytes);
            high = high.max(bytes);
        } else {
            runs.push(vec![segment]);
            low = bytes;
            high = bytes;
        }
    }
    runs
}

/// Plan the merges for one id-ordered candidate list.
///
/// `max_input_bytes` is the executor's hard cap (`0` = unlimited); the planner
/// fills chunks to half of it. Returns the tasks and the number of adjacent
/// pairs that can never be merged because they exceed the cap.
fn plan_group_tasks<'a>(
    sorted: &[&'a SegmentCatalogEntry],
    max_input_bytes: u64,
    min_run_len: usize,
) -> (Vec<Vec<&'a SegmentCatalogEntry>>, usize) {
    let target = max_input_bytes / 2;
    let mut tasks = Vec::new();
    let mut unmergeable_pairs = 0;
    for run in size_runs(sorted) {
        if run.len() < min_run_len.max(2) {
            continue;
        }
        let run_start = tasks.len();
        let mut chunk: Vec<&SegmentCatalogEntry> = Vec::new();
        let mut bytes = 0_u64;
        for segment in run {
            let next = decoded_bytes_of(segment);
            let over_target = max_input_bytes != 0 && bytes.saturating_add(next) > target;
            let over_cap = max_input_bytes != 0 && bytes.saturating_add(next) > max_input_bytes;
            if !chunk.is_empty() && over_target && (chunk.len() > 1 || over_cap) {
                if chunk.len() == 1 {
                    // This input cannot pair with anything to its right inside
                    // the cap: it stays, and the pair is reported as terminal.
                    unmergeable_pairs += 1;
                    chunk.clear();
                } else {
                    tasks.push(std::mem::take(&mut chunk));
                }
                bytes = 0;
            }
            chunk.push(segment);
            bytes = bytes.saturating_add(next);
        }
        if chunk.len() >= 2 {
            tasks.push(chunk);
        } else if chunk.len() == 1 && tasks.len() > run_start {
            // A trailing singleton is folded back into the previous chunk of
            // the same run while that stays inside the hard cap: the segments
            // of one old group land in one pass, in ascending order.
            if let Some(last) = tasks.last_mut() {
                let folded: u64 = last
                    .iter()
                    .map(|segment| decoded_bytes_of(segment))
                    .sum::<u64>()
                    + bytes;
                if max_input_bytes == 0 || folded <= max_input_bytes {
                    last.push(chunk.pop().expect("len checked above"));
                }
            }
        }
    }
    (tasks, unmergeable_pairs)
}
```

`pick_twcs` 与 `pick_size_tiered` 改为调用它：TWCS 传 `min_run_len = 2`，size-tiered 传
`self.policy.size_tier_threshold`；两处调用点在 `picker.rs:532` 与 `picker.rs:594`。`split_by_task_footprint`
删除；`SPLIT_MIN_GROUP` 只留给 `is_splittable()`（逻辑不变，更新文档注释）。

### 3.3 终态（C）

“终态”= 相邻两段 `ΣD > C`。它们不再被常规 compaction 选中，**不是失败**：

- fork 新增 `DatabaseStatistics.compaction_unmergeable_pairs`（gauge `chronix_compaction_unmergeable_pairs`）：
  最近一轮候选列表里这种相邻对的数量。
- 它有设计上界：每个 (shard, measurement) 组约为 `⌈该组解码总量 / (C/(1+R))⌉ − 1`，shard 封口后不再增长。
  **跨 shard 持续单调上涨才是异常**。

**兜底（C 的字面形态，防估计失真）**：`apply_compaction_results` 收到 `InputTooLarge` 时，把该任务的输入 id
集合记入 `refused_tasks`；下一轮选中前丢弃“包含任一已拒绝集合”的任务；集合里有输入离开 catalog 即遗忘。
配 gauge `chronix_compaction_refused_tasks_pending`。估计失真时每个坏对**每个进程生命周期最多失败一次**，
而不是每秒一次。

### 3.4 输出上限（A）

由 3.2 第 3–5 步保证：输出行数 ≤ 输入行数（去重与 tombstone 只减不增），故输出 `D ≤ C` 恒成立，
executor 不需要任何改动。`compaction_max_input_bytes` 的对外语义随之写清楚：
“单个任务的**解码后**输入上限（硬）；picker 以其一半为切块目标”。rs-iot `src/config.rs:300` 的注释同步。

### 3.5 明确不改

- `F` 与单轮预算 `compaction_max_inflight_bytes`（E4 已证伪“取消选中截断”，本计划不动）。
- `SizeTier` 四档（按压缩字节）。它只决定“同层的候选集合”，不再决定“谁跟谁合并”。
- executor（解码、去重、写出、拒绝逻辑）、读路径、flush、shard/乱序容忍。
- 门禁阈值：`max_group ≤ 32` 与其余 12 项一字不改。

## 4. 成熟系统对照（借鉴的是规则，不是代码）

| 系统 | 相关机制 | 本计划的对应 | 核对状态 |
|---|---|---|---|
| InfluxDB 1.x TSM | `DefaultPlanner.PlanLevel(level)` 按层级分组规划合并 | 层只定候选集 | 已核对本地 clone：`tsdb-research/influxdb/tsdb/engine/tsm1/compact.go:229` |
| Prometheus TSDB | 块按时间范围成倍合并，`LeveledCompactor.Compact`；顶层范围不再向上合并 | 终态段不再合并；shard 即时间窗 | 已核对：`tsdb-research/prometheus/tsdb/compact.go:584`、`tsdb/db.go:57` |
| TDengine | STT 文件数达到 `stt_trigger` 才合并 | run 达到阈值才合并 | 已核对：`tsdb-research/TDengine/source/common/src/systable.c:134` |
| RocksDB | `target_file_size_base`（输出目标，软）与 `max_compaction_bytes`（单次合并上限，硬）分设 | T（软）与 C（硬）分设 | 未核对本地源码，凭机制名引用 |
| Lucene `TieredMergePolicy` | 只在同一尺寸层内选段；超过 `maxMergedSegmentMB` 的段不再参与常规合并 | S + 终态 | 同上 |
| Cassandra STCS/TWCS | 相似尺寸分桶（约 1.5 倍）+ `min_threshold`；TWCS 以时间窗为合并单位 | R 与阈值；shard | 同上 |
| ClickHouse MergeTree | 超过最大合并体积的 part 不再合并，靠分区/索引剪枝保证读性能 | 终态段 | 同上 |

共同点只有三条，也正是本计划的 S、A、C：**别拿大段去凑小段；输出要有目标大小；到顶的段就别再动它**。
“未核对”的三行仅作思路参照，实施不依赖其细节。

## 5. 代价与已知限制

1. **终态段上的 tombstone 要等 shard 过期才回收。** tombstone 在其记录的段全部离开 catalog 时才被回收
   （`chronix-fork/crates/chronix-engine/src/index/catalog.rs:1293`），终态段不再被重写，只能等保留期删除。
   rs-iot 的历史面不调用 `delete_series`（已核对 `src/history/`），当前不受影响；通用引擎用法下是真实限制。
   需要时再加“带 tombstone 的终态对在 `ΣD ≤ C` 时允许合并”的清除式合并，不在本计划。
2. **滞留的小段。** 合并输出追加在 id 序末尾，会把等待中的单个 flush 段“埋”在新输出左侧；
   它左右都是大段时再也凑不到伙伴。模型里 12h 最差组约 6 个。**不重写、只占一个段位**。
   若 10h 实测显示数量可观，再启用“尾部折入”规则，不在本计划。
3. **LWW 的既有风险不变。** “较老的数据在较新的重复写之后才被合并登记”这一风险今天就跨层存在，
   本计划靠 I3/I4 不让它恶化，也不修它。根治需要行级版本或按时间连续性合并，另立项。
4. **`D` 是估计值。** 数值/低基数标签列下是上界；宽字符串列可能低估。兜底见 3.3。
5. **上游同步。** 上游 v0.12.0（`5ef301e`，2026-12-11 拉取）未改 `picker.rs`/`executor.rs`；
   `db/lifecycle.rs` 上游改了 547 行（删除结果可恢复），本计划在该文件的改动届时需手工合并。

## 6. 实施任务（TDD；每个停点停下汇报，等你确认）

约定：所有 cargo 命令带 `-j 2`；测试输出写到
`/home/ncpe/iot-git/chronix-test-artifacts/history-bench-runs/<目录>`；提交只在停点经你确认后做，不推送。
路径前缀 `chronix-fork/` 指同级仓库。

### T0 观测先行（rs-iot + fork，无行为变更）

**为什么排第一**：10h 事故的 2,934 次失败没有一条带原因的日志；而且 T1 做完后失败会消失，
“日志能抓到失败”就只能趁现在验证。

**Files**
- Modify: `scripts/history-bench/run-profile-a.sh:64` 与其后的 `export` 段
- Modify: `chronix-fork/crates/chronix/src/db/lifecycle.rs`（文件末尾测试模块，新增）
- Create: `chronix-fork/crates/chronix/examples/compaction_policy_model.rs`（example 自动发现，不需改 `Cargo.toml`；**不用 Python**——见 §2 末段）
- Modify: `chronix-fork/FORK.md`（记 example 用法一行）

**Step 1 — RED（证明今天抓不到失败原因）**

```bash
cd /home/ncpe/iot-git/rs-iot && RSIOT_CHRONIX_SOAK_COMPACTION_MAX_INPUT_BYTES=4096 \
  bash scripts/history-bench/run-profile-a.sh --duration 90 --rate 10000 --read-qps 50 --tag t0-red --out \
  /home/ncpe/iot-git/chronix-test-artifacts/history-bench-runs/t0-red
grep -c "Compaction task failed" /home/ncpe/iot-git/chronix-test-artifacts/history-bench-runs/t0-red/profile-a.log
```

预期：`grep` 输出 `0`；`offline-gates.txt` 里 DEV-6 为 FAIL（上限被压到 4 KiB，属刻意制造）。

**Step 2 — 改脚本**：`run-profile-a.sh` 在既有 `export` 段末尾加三行，并把第 64 行硬编码的 `2` 改为引用：

```bash
# 10h 事故的 2,934 次 compaction 失败没有一条带原因的日志；warn 级在健康运行下只有个位数行。
export RSIOT_CHRONIX_SOAK_TRACE="${RSIOT_CHRONIX_SOAK_TRACE:-1}"
export RSIOT_CHRONIX_SOAK_LOG="${RSIOT_CHRONIX_SOAK_LOG:-chronix=warn,chronix_engine=warn}"
export RSIOT_CHRONIX_SOAK_SIZE_TIER_THRESHOLD="${RSIOT_CHRONIX_SOAK_SIZE_TIER_THRESHOLD:-2}"
```

```bash
export RSIOT_CHRONIX_SOAK_COMPACTION_SIZE_TIER_THRESHOLD="$RSIOT_CHRONIX_SOAK_SIZE_TIER_THRESHOLD"
```

**Step 3 — GREEN**：重跑 Step 1（`--tag t0-green`、输出目录换成 `t0-green`）。预期 `grep -c` ≥ 1，且能看到
`error=Compaction input too large: … bytes exceeds 4096 byte limit`；`offline-gates.txt` 仍正常生成
（结果行解析不被日志行干扰）。

**Step 4 — catalog 快照导出（fork）**：在 `lifecycle.rs` 的测试模块里加一个常驻的 `#[ignore]` 诊断测试
`dump_active_segments_csv`（读 `CHRONIX_DUMP_DIR`/`CHRONIX_DUMP_OUT`，只读打开，列同
`analysis/catalog-snapshot-end-of-run.csv`），`FORK.md` 记一行用法。验证：

```bash
cd /home/ncpe/iot-git/chronix-fork && CHRONIX_DUMP_DIR=/home/ncpe/iot-git/chronix-test-artifacts/history-bench-runs/20261210-2300-10h-80k/data \
  CHRONIX_DUMP_OUT=/tmp/t0-snapshot.csv cargo test -j 2 -p chronix --lib dump_active_segments_csv -- --ignored --nocapture
wc -l /tmp/t0-snapshot.csv    # 预期 5947（表头 + 5,946）
```

**Step 5 — 策略模型（Rust example，调用真实 picker）**

结构（约 200 行，无第三方依赖；`chronix` 已 `pub use chronix_engine`）：

```rust
//! # Compaction policy model
//!
//! Feeds synthetic (or snapshot) segment populations to the **real**
//! `CompactionPicker` and reports how fast each policy converges. Run it with
//! `cargo run --release -p chronix --example compaction_policy_model -- --help`;
//! the two modes are `--hours N` (synthetic ingest) and `--snapshot <csv>`
//! (drain a real end-of-run catalog).

use std::collections::BTreeMap;

use chronix::chronix_core::{SegmentFile, SegmentId, ShardId};
use chronix::chronix_engine::compaction::{CompactionPicker, CompactionPolicy, CompactionStrategy};
use chronix::chronix_engine::index::{CatalogColumnStats, SegmentCatalogEntry};

/// What the simulation knows about one segment. `rows` is all the planner reads.
#[derive(Debug, Clone)]
struct SimSegment {
    id: u64,
    rows: u64,
    bytes: u64,
}

impl SimSegment {
    fn entry(&self, measurement: &str) -> SegmentCatalogEntry {
        SegmentCatalogEntry {
            segment_id: SegmentId(self.id),
            shard_id: ShardId(1),
            measurement: measurement.to_string(),
            file: SegmentFile::new(ShardId(1), &format!("seg_{}.csx", self.id))
                .expect("a name built from digits is valid"),
            min_timestamp: 0,
            max_timestamp: 0,
            row_count: self.rows,
            series_count: 1,
            byte_size: self.bytes,
            row_group_count: 1,
            column_count: 4,
            column_stats: Vec::<CatalogColumnStats>::new(),
            state: Default::default(),
        }
    }
}

/// One `(shard, measurement)` group, oldest first by id.
type Group = BTreeMap<u64, SimSegment>;
```

主循环（时间驱动，**单线程**；每轮先把 flush 段追加进各组，再调 picker，再按任务替换输入）：

```rust
fn pass(groups: &mut BTreeMap<String, Group>, picker: &CompactionPicker, next_id: &mut u64, stats: &mut Stats) {
    let mut per_group: BTreeMap<String, Vec<SegmentCatalogEntry>> = BTreeMap::new();
    for (name, group) in groups.iter() {
        per_group.insert(
            name.clone(),
            group.values().map(|segment| segment.entry(name)).collect(),
        );
    }
    for (name, entries) in &per_group {
        // The picker sees exactly what it would see in the engine: one
        // measurement's active segments.
        let tasks = picker.pick(entries, std::path::Path::new("/model/segments"));
        stats.candidates += tasks.len();
        for task in &tasks {
            stats.footprint_bytes += task.estimated_task_footprint_bytes();
            let output_rows: u64 = task.input_segments.iter().map(|segment| segment.row_count).sum();
            stats.rewritten_rows += output_rows;
        }
        apply(groups, name, &tasks, next_id);
        stats.tasks += tasks.len();
    }
    stats.max_group = groups.values().map(|group| group.len()).max().unwrap_or(0).max(stats.max_group);
}
```

`apply` 的规则（必须与 `db/lifecycle.rs` 一致，写在 example 的模块注释里）：任务输入按 id 升序依次离开组，
输出追加为一个新 id；`estimated_task_footprint_bytes` 之和超过 `compaction_max_inflight_bytes` 的组整组推迟到下一轮
（照抄 `select_pass_tasks` 的“第一个组必放行、之后放不下即停”）。

参数：`--hours`、`--flush-secs`（默认 37.5）、`--rows-per-flush`（默认 19,481）、`--bytes-per-row`（默认 0.16）、
`--strategy current|new`（`current` = T1 之前的 picker；T1 落地后同一个 example 自动变成新 picker，无需改代码）、
`--ratio`、`--threshold`、`--snapshot <csv>`（读 Step 4 导出的快照做静态排空）。

输出一行一个场景，字段用空格分隔，便于 `awk` 汇总：

```text
policy=… hours=10 max_group_p50=… max_group_p95=… max_group_max=… tasks=… fails=… rewritten_gib=…
```

`fails` 的口径 = picker 发出的任务里，输入的解码估计之和（`row_count × column_count × 8`）超过
`compaction_max_input_bytes` 的个数——即 executor 一定会以 `InputTooLarge` 拒掉的任务数。
它**不**依赖 executor 的真实计量，所以这是一个偏乐观的近似；真实拒绝仍以 soak 的 DEV-6 为准。

模型**不**包含的东西（写在 example 模块注释里，防止日后有人拿它当验收）：每个任务的固定 I/O 与
catalog 登记开销、反压让位、flush 尺寸抖动、pass 的时间预算。
**验证**

```bash
cd /home/ncpe/iot-git/chronix-fork && /usr/bin/time -v cargo run --release -j 2 -p chronix \
  --example compaction_policy_model -- --hours 10 2> /tmp/t0-model.time | tee /tmp/t0-model.out
grep -E "Maximum resident|Elapsed" /tmp/t0-model.time
```

预期：T1 之前跑出来的是**现行规则**的数字；`Maximum resident set size` < 200 MiB、`Elapsed` < 60 s；
`fails` 的口径见下。把它与 §11.1 的“现行”行对照，量级相符才算模型可用（对不上就先修模型，不进 T1）。

**停点 S0**：汇报 RED/GREEN 输出、快照行数、模型首跑的三个数（`max_group`、任务数、耗时/峰值内存）。

### T1 新 planner（fork，先红后绿）

**Files**
- Modify: `chronix-fork/crates/chronix-engine/src/compaction/picker.rs`（`pick_twcs`、`pick_size_tiered`、删除 `split_by_task_footprint`、新增 3.2 的三个函数、新增 `plan_with_active_shard`）
- Test: 同文件 `tests` 模块

夹具约定：沿用 `test_entry_sized(id, 0, "cpu", 500)`（5 列），只改 `row_count` 表达尺寸；`D = row_count × 40`，
所以 **1 MiB = 26,214 行**。

**Step 1 — 写失败测试（8 条）**

| 测试名 | 夹具 | 断言 |
|---|---|---|
| `a_big_segment_never_merges_with_small_neighbours` | `[150, 0.5, 0.5]` MiB，size-tiered/阈值 2，`C=256 MiB` | 恰 1 个任务，输入 id `[2, 3]` |
| `an_adjacent_pair_over_the_hard_cap_is_terminal_and_counted` | `[150, 150, 150]`；`[150, 150, 0.5, 0.5]` MiB | 前者 0 任务、`unmergeable_pairs == 2`；后者 `[[3, 4]]`、`== 1` |
| `a_lone_input_may_take_one_partner_up_to_the_hard_cap` | `C = 100_000`；rows `[1_500, 1_000, 1_000]`（60/40/40 KB） | 恰 1 个任务 `[1, 2]`（和为 T 的 2 倍、未超 C）；第 3 段不并回 |
| `a_trailing_singleton_folds_back_inside_the_hard_cap` | `C = 100_000`；rows `[750; 5]`（各 30 KB） | `[[1, 2], [3, 4, 5]]` |
| `tasks_are_contiguous_in_id_order_and_within_the_run_ratio` | `[1, 1, 9, 1, 1]` MiB，`CompactionPicker::new(2)` | `[[1, 2], [4, 5]]`，首输入 id 升序 |
| `a_run_shorter_than_the_tier_threshold_stays` | size-tiered/阈值 4；3 个同尺寸；再 4 个同尺寸 | 0 任务；1 任务（4 输入） |
| `twcs_merges_similar_runs_only` | 默认 Hybrid、触发 4；`[150, 0.5, 0.5, 0.5]` MiB | `[[2, 3, 4]]` |
| `the_ten_hour_shape_drains_without_a_task_over_the_cap` | E1 的 `f1 X1 s1 X1 s3 f84`（rows：f=19,481、X=7,234,791、s=458,907） | 2 个任务（`[s,s,s]` 与 84 个 f），不含任何 X，`ΣD ≤ C` |

**Step 2 — 跑 RED**

```bash
cd /home/ncpe/iot-git/chronix-fork && cargo test -j 2 -p chronix-engine --lib compaction::picker
```

预期：新增 8 条编译失败（`plan_with_active_shard`/`unmergeable_pairs` 不存在）。

**Step 3 — 实现 3.2**，并给 picker 加带统计的入口：

```rust
/// What one `pick` produced, and what it had to leave alone.
#[derive(Debug, Default)]
pub struct PickOutcome {
    pub tasks: Vec<CompactionTask>,
    /// Adjacent pairs whose merge would exceed `max_input_bytes`.
    pub unmergeable_pairs: usize,
}
```

`pick_with_active_shard` 保持原签名（内部取 `.tasks`），新增 `plan_with_active_shard(...) -> PickOutcome`。

**Step 4 — 跑 GREEN**：同 Step 2 命令。预期 `test result: ok`，新增 8 条通过（旧测试按 T2 处理）。

### T2 改约两条旧测试 + 一处集成夹具

这两条旧测试把“上限让位于收敛”写成了“哪怕 executor 一定会拒也要发任务”，正是 1.3 第 5 环的来源。

**Files**: `chronix-fork/crates/chronix-engine/src/compaction/picker.rs`（2 条）、`chronix-fork/crates/chronix/tests/lww_consistency.rs:123`

| 旧测试 | 处置 |
|---|---|
| `picker_splits_a_group_when_input_bytes_exceed_the_limit`（cap=250，5 段各 160,000 B） | 改名 `a_cap_below_every_pair_emits_nothing_and_reports_it`：断言 0 任务、`unmergeable_pairs == 4` |
| `the_cap_never_produces_no_op_single_segment_tasks_or_drops_input` | 改名 `no_task_ever_exceeds_the_cap_or_has_one_input`：对 `cap ∈ {1, 200_000, 272_000, 300_000, 1_000_000, 10_000_000}` × `count ∈ {2,3,4,6,9}` 断言每个任务 `ΣD ≤ cap && len ≥ 2`；`cap ≥ 80_000` 时至少 1 个任务且覆盖 ≥ `count − 1` 段；`cap < 80_000` 时 0 任务且 `unmergeable_pairs == count − 1` |
| `lww_consistency::a_split_group_still_registers_in_ascending_segment_order` | cap 由 `400 * 1024` 改为 `100 * 1024`（`T = 51_200`：两段 48,000 可并、三段 72,000 触发切分），注释里的“footprint 估计”改为“解码字节估计 `rows × columns × 8`”；**断言一字不改** |

**验证**

```bash
cd /home/ncpe/iot-git/chronix-fork && cargo test -j 2 -p chronix-engine --lib compaction::picker && \
  cargo test -j 2 -p chronix --test lww_consistency
```

预期：两条改约测试通过；`lww_consistency` 4 条全过（`a_split_group…` 仍完成 ≥2 个任务且查到新值 2.0）。
**若 `lww` 这条失败，说明连续性或收尾折回没做对——停下，不要改断言。**

### T3 终态指标 + 拒绝备忘（fork）

**Files**
- Modify: `chronix-fork/crates/chronix/src/db/mod.rs`（`DatabaseStatistics` 两个字段、`Chronix` 三个字段与初始化，位置分别在 `:184`、`:536`、`:1073` 之后）
- Modify: `chronix-fork/crates/chronix/src/db/lifecycle.rs`（`compact()` `:817` 改调 `plan_with_active_shard`；新增 `drop_refused_tasks`；`apply_compaction_results` 的 `Err` 分支 `:1337`）
- Modify: `chronix-fork/crates/chronix/src/db/accessors.rs`（`:409` 一带导出两个 gauge）
- Modify: `chronix-fork/site/content/reference/metrics.md`（两行）
- Modify: `chronix-fork/FORK.md`（第 15 条）

**Step 1 — RED（3 条，`chronix-fork/crates/chronix/src/db/lifecycle.rs` 测试模块；T1 之后 picker 发出的任务 executor 不会拒，所以备忘靠白盒注入验证）**

| 测试名 | 构造 | 断言 |
|---|---|---|
| `a_refused_input_set_is_not_selected_again` | 白盒向 `refused_tasks` 放入某组相邻两段的 id；`maintenance_interval` 置零后 `compact()` | 该轮任务不含任何包含这两段的任务；`statistics().compaction_refused_tasks_pending == 1` |
| `an_input_too_large_result_is_memoized` | 直接调 `apply_compaction_results(&[task], vec![Err(InputTooLarge { .. })], …)` | `compaction_task_failures_total == 1`；`refused_tasks_pending == 1` |
| `unmergeable_pairs_are_reported_from_the_last_pass` | 3 次 flush × 300 点；`compaction_max_input_bytes(8_000)`、`compaction_count_trigger(2)`；`compact()` | 完成任务 0；`statistics().compaction_unmergeable_pairs == 2` |

**Step 2 — 跑 RED**

```bash
cd /home/ncpe/iot-git/chronix-fork && cargo test -j 2 -p chronix --lib refused memoized unmergeable
```

**Step 3 — 实现**：按 3.3。`compact()` 里选中前调用 `drop_refused_tasks(&segments, tasks)`；
`apply_compaction_results` 的 `Err` 分支保持“计数 +1 + `warn!`”不变，仅当错误是 `InputTooLarge` 时额外登记备忘。

**Step 4 — 跑 GREEN**：同 Step 2。预期 3 条通过。

**Step 5 — fork 全量门禁**

```bash
cd /home/ncpe/iot-git/chronix-fork && cargo fmt --all -- --check && \
  cargo clippy -j 2 -p chronix-engine -p chronix --all-targets -- -D warnings && \
  cargo test -j 2 -p chronix-engine && cargo test -j 2 -p chronix --lib && \
  cargo test -j 2 -p chronix --test lww_consistency && cargo test -j 2 -p chronix --test documented_metrics
```

**停点 S1**：汇报改动文件、每条命令的真实输出尾部、未通过项。全绿后经你确认再提交 fork。

### T4 rs-iot 透传

**Files**
- Modify: `src/history/mod.rs`（`HistoryEngineStats` 加 `compaction_unmergeable_pairs: u64`、`compaction_refused_tasks_pending: u64`，位置 `:178` 之后）
- Modify: `src/history/chronix.rs:308`（映射两个字段）
- Modify: `src/api/routes_metrics/render.rs`（两个 family：`rs_iot_history_compaction_unmergeable_pairs`、`rs_iot_history_compaction_refused_tasks_pending`；`:994` 的 `42/41` 与 `:1030` 测试按实际值更新）
- Modify: `tests/history_chronix_profile_a_soak.rs`（CSV 表头与行 `:895`、`SoakSample`、结果行加 `unmergeable_pairs_max`/`refused_pending_max`）
- Modify: `scripts/history-bench/tools/offline_gates.py`（两行 `[OBS]`，列不存在时跳过）
- Modify: `src/config.rs:300`（`compaction_max_input_bytes` 注释按 3.4 改写）

**验证**

```bash
cd /home/ncpe/iot-git/rs-iot && cargo fmt --all -- --check && \
  cargo test -j 2 --features history --lib routes_metrics && \
  cargo test -j 2 --features history --test history_chronix_profile_a_soak --no-run && \
  python3 scripts/check_docs.py && bash scripts/history-bench/run-profile-a.sh --duration 120 --rate 10000 --read-qps 50 --tag t4-smoke --out /home/ncpe/iot-git/chronix-test-artifacts/history-bench-runs/t4-smoke
```

预期：`render_history_family_count_and_values` 的计数先红（实际比期望多 2）再按实际值改绿；
smoke 跑 CSV 末尾两列存在且 `refused_pending` 全 0。

**停点 S2**：汇报后经确认提交 rs-iot。`just lint` 仍会红在 `crates/rsiot-mcp/src/server.rs:901`（既有问题，不在本计划）。

### T5–T8 满速验证（每一段都停）

统一命令（只列变化的参数）：

```bash
cd /home/ncpe/iot-git/rs-iot && RSIOT_CHRONIX_SOAK_READ_SHAPES=seed,live,single,agg \
  bash scripts/history-bench/run-profile-a.sh --duration <秒> --rate 80000 --read-qps 250 --tag <tag> --out <绝对路径>
```

| 段 | 时长 | 变量 | 对照 | 看什么 |
|---|---|---|---|---|
| T5 | 30 min | 无（阈值仍为 2） | `20261210-post-revert-confirm`（峰 31、deferred 143、live p99 约 226 ms、RSS 峰 2,628 MiB） | 13 项门禁 + DEV-6；`refused_pending == 0`；任务/轮（模型预期几十，现状 2–4）；单轮耗时 p90 |
| T6 | 30 min | `RSIOT_CHRONIX_SOAK_SIZE_TIER_THRESHOLD=4`（引擎与 rs-iot 的默认值） | T5 | 任务/小时应降到约 1/3；`max_group` 是否仍 ≤ 20 |
| T7 | 2 h | 取 T5/T6 中更稳的一档 | `20261210-2300-10h-80k` 前 2 小时 | `max_group` 是否进入平台而不是爬升；反压占比 |
| T8 | 10 h（夜间，systemd 瞬态定时器） | 同 T7 | `20261210-2300-10h-80k` 全程 | §7 判读 |

**T5 的提前熔断**：出现 `send_fail > 0`、`read_errors > 0`、单轮耗时 p90 > 10 s、反压 > 30% 中的任意一项，
不等跑完——停下汇报并直接进 T6（任务数是首要怀疑对象，模型没有每个任务的 I/O 开销）。

## 7. 验收与判读

**门禁（不改）**：13 项 + DEV-6，全绿才算过。`max_group ≤ 32` 保持。

**新增观察项（只报告，不设门禁）**：

| 指标 | 健康形态 | 异常形态 |
|---|---|---|
| `compaction_unmergeable_pairs` | 随 shard 填充上升、shard 封口后走平 | 跨 shard 持续单调上涨 |
| `compaction_refused_tasks_pending` | 0 | > 0：`D` 估计失真，查该 schema 的列类型 |
| 任务/轮 | 几十（阈值 2）或十位（阈值 4） | 又掉到 2–4 |
| 重写量（按 `compaction_tasks_completed` 的输入行数估） | 模型量级 40–63 GiB/h | 明显高于 80 |

**10h 的判读顺序**：先看 DEV-6 与四类错误，再看 `max_group` 的小时序列是否“进平台”，最后才看峰值数字。
RSS 仍按 §8.9 的提醒看峰 ≤ 6 GiB 与曲线形态，不看 `rss_gen_drift`。

**没过怎么办**：`max_group` 仍 > 32 但 0 失败、反压不增长——说明方向对、参数不够，回到 §11 调 R 或阈值，
不回退代码；若出现失败或 `send_fail`，回退（§8）。

## 8. 回退

无落盘格式变更：新代码写出的段旧代码照样能读。回退 = revert fork 与 rs-iot 的对应提交（两个仓库各一个原子提交）。
回退后已形成的终态段会重新变成“每轮被拒的任务”，即回到 §8.9 的状态。

## 9. 风险登记

| # | 风险 | 依据 | 缓解 |
|---|---|---|---|
| 1 | 任务数上升带来 I/O 开销 | 模型不含每任务开销；E5 在约 22 任务/s 时 I/O 翻倍 | T5 熔断线；T6 的阈值 4 |
| 2 | `D` 低估（宽字符串列） | 估计按每列 8 B | 拒绝备忘；rs-iot 历史面为数值 + 低基数标签 |
| 3 | 滞留小段偏多 | §5.2 | 只占段位不重写；必要时加尾部折入 |
| 4 | 既有集成测试对旧切分的隐式依赖 | 只逐条核对了 4 条 picker 测试与 1 条 lww | T3 Step 5 全量跑；红的先判断是否夹具依赖再改 |
| 5 | Hybrid（rs-iot 默认策略）行为同步变化 | TWCS 也走新 planner | `twcs_merges_similar_runs_only` + 全量测试 |
| 6 | 上游同步冲突 | §5.5 | 改动集中在 picker.rs；lifecycle.rs 的改动独立成小函数便于手工合并 |

## 10. 裁决记录（2026-12-11）

用户批准 S+C+A，其余按本计划的建议执行：

| # | 事项 | 裁决 | 依据 |
|---|---|---|---|
| 1 | C+A 扩成 **S+C+A** | **采纳** | 只做字面 C+A：失败归零但 `max_group` 不收敛、重写量最高（§1.5、§11.2） |
| 2 | 相似尺寸比 **R = 4** | **采纳** | 模型里 `max_group` 峰：R=2 → 33（贴门禁）、R=3 → 19、R=4 → 15；代价是重写量比 R=2 高约 35% |
| 3 | 验证顺序 | **先 T5（阈值不变）再 T6（阈值 4）** | 单变量；T5 与既有 30min 基线同配置可比 |
| 4 | 门禁 `max_group ≤ 32` 及其余 12 项 | **不动** | 不改口径来让结果变绿 |
| 5 | 文档提交 | 本地提交、**不推送** | 用户已授权保留改动并提交；推送仍需单独授权 |

**约束（用户 2026-12-11 追加）**：数据模拟/批量分析工具**不得用 Python**——大数据量下解释执行的资源占用不可控
（一次性原型曾占到 14 GiB）。此类工具一律用 **Rust 或 Go**；本计划的策略模型因此是 fork 的 Rust example。
既有的小型离线门禁脚本（`offline_gates.py` 等，逐行读 CSV、常驻内存几 MiB）不在此次约束范围，未改写。

## 11. 模型推演数据（来自已停用的 Python 原型；**未验证**，待 T0 的 Rust 模型复核）

**这一节数字的地位**：它们是设计期间用一次性 Python 原型得到的（原型已删除、未入库），只用来在几条规则之间
**选方向**，不是验收依据。T0 Step 5 的 Rust 模型落地后先复核本节；R=4 与验证顺序这两项裁决如果被复核推翻，
回到 §10 重新裁决，不带着错的数字往下做。

原型与 §3.2 的规范有两处差异，方向都是让原型**偏保守**：原型按相邻两段的比值切段（规范要求整个 run 都在
R 倍以内，run 只多不少）；原型没有第 5 步的收尾折回（规范的段数只会更少）。Rust 版直接调用真实 picker，
这两处差异自动消失。

复核时请求数字**自洽**而不是逐位相符——原型在好几处是“重新跑一遍会差几个百分点”的：`run()` 的时间步进、
候选任务在组间的遍历顺序、以及收尾折回都依赖遍历顺序。下表两次成稿之间就有过这样的出入
（R=2 一行的任务数 14,468 与 14,442；10 倍压缩一行 51.7 与 52 GiB/h），**量级和排序没有变**。

### 11.1 真实末态快照上排空现有积压

| 规则 | 轮数 | 任务 | 失败 | 重写 | 收敛后 段/组 p50 / p90 / max |
|---|---:|---:|---:|---:|---|
| 现行 | 500（上限，未收敛） | 735 | **345** | 74.5 GiB | 最差组留下 `185 + 139 MiB` 的卡死对 |
| S+C+A，R=2 | 24 | 665 | 0 | 4.5 GiB | 5 / 12 / 19 |
| **S+C+A，R=4** | 71 | 640 | 0 | 13.6 GiB | **4 / 9 / 12** |
| S+C+A，R=4，阈值 4 | 10 | 412 | 0 | 2.3 GiB | 5 / 12 / 15 |

### 11.2 持续写入 10 小时（`max_group` p50 / p95 / max；任务/小时；重写 GiB/h）

| 场景 | 现行 | 字面 C+A | S+C+A R=2 | S+C+A R=4 | S+C+A R=4 阈值 4 |
|---|---|---|---|---|---|
| 80k/s，压测数据 | 25/61/62；1,802；58（失败 51/h） | 48/64/66；1,491；78 | 20/31/33；14,442；47 | **11/14/15**；13,535；63 | 12/15/20；4,840；40 |
| 80k/s，正常熵（10 倍压缩） | 7/61/62；5,298；59（失败 62/h） | 44/60/66；2,628；76 | 10/15/19；14,172；52 | **6/8/11**；13,311；58 | 10/12/22；4,767；32 |
| 4k/s，60 s 时间触发 flush（低速现场） | 2/3/5；9,111；**42** | — | 6/8/10；9,152；2.6 | **4/6/7**；9,182；3.3 | 4/6/8；3,049；1.7 |

两点值得单独说：

- **字面 C+A 的 `max_group` 逐小时 9→17→26→45→48→51→55→60→63→66**，没有进入平台的迹象。
- 低速现场下现行规则“看起来健康”（`max_group` 2–5），但重写量是新规则的约 13 倍——这是 SSD 寿命和
  后台 I/O 上的真实代价，此前没有任何门禁能看到它。


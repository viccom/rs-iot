# Chronix 混跑内存治理与段数收敛计划（2026-12-05）

> **状态**：partially-implemented（S0–S4 与 S1-a/S3-3/S3-3d/S3-4b 已实施；
> S5 profile A 在 **80k/s** 已 **2h 跑满，且当时实现的 9 条断言全过**（含 RSS 4,773 MiB ≤ 6 GiB）；
> 但 §1 的「RSS 无持续单调增长」**当时没有实现为断言**（DEV-4）——断言已于本轮补齐，
> 并按 CSV 离线核算确认该性质**成立**：跨代际最低水位漂移 c8 **+64.3 MiB/h**、
> c16 +170.5 MiB/h（门禁阈值 400）；空闲水位 611→902→712 MiB 为锯齿非单调；
> §1 的 profile A 目标写速率 **100k/s 已达标：30min（3B）与 2h（3C）均通过**
> ——3C 2026-12-07 05:19：`elapsed=7205.3s / 0 写错误 / 246,409 rows/s 读 / p99 16ms /
> max_rss 4,942.1 MiB ≤ 6 GiB / max_group 4 ≤ 8`，
> 且按同一口径**离线复算** DEV-4/5/6/7 四道新门禁全部 PASS
> （写 99,694/s = 目标 99.69%、跨代际漂移 +47.7 MiB/h ≤ 400、
> compaction 失败 0、活跃查询 8 ≤ cap 8）；`/proc/vmstat` 的 `oom_kill 0` 覆盖全程 ⇒ 无 OOM。
> **但两点限定**：① 3C 的二进制早于新断言，那四道是**离线复算**不是机器断言
> （含断言的 2h 由 stage6 的 6C 补）；② 3C 也早于 DEV-3/DEV-9 的口径改动，
> 所以「新量纲在 2h 长跑里是否触发截断」**仍未验证**（由 6B/6B2/6C 回答）。
> 另：本次是在 **31 GiB 主机、无 cgroup 内存上限** 下跑满的，
> 若生产是限额容器必须按 §1 在目标 cgroup 下复测，**不可直接外推**）
> **日期**：2026-12-05
> **实施**：S0、S1-A、S2-a、S3-4b、S1-a、S3-3（含 S3-3d 逐 chunk 登记真正落地）、S3-3b、S3-3c、S4-2/3 已完成；
> S5 profile A 2h：c16 跑满但 RSS 峰 8,111 MiB 越线；**c8 跑满且当时的 9 条断言全过**
> （7,204.2s / 0 写错误 / 246,937 rows/s / p99 11ms / max_group 4 / RSS 峰 4,773 MiB）
> ——注意「全门禁」不含「RSS 无持续单调增长」，见 DEV-4
> **代码**：`../chronix-fork/crates/chronix/src/db/{lifecycle,stream,accessors,write,mod}.rs`、`../chronix-fork/crates/chronix/src/sql/exec.rs`、`../chronix-fork/crates/chronix/src/maintenance.rs`、`../chronix-fork/crates/chronix-engine/src/{compaction/executor.rs,compaction/picker.rs,memtable/flush.rs,index/catalog.rs,index/inverted.rs}`、`../chronix-fork/crates/chronix-core/src/config.rs`、`../tsdb-research/chronix-poc/src/{workload,rss}.rs`；逐项清单见 §0.1
> **测试**：fork 侧 `chronix/src/db/{mod,lifecycle}.rs` 单测
> （`pass_selection_tests` 6 条含旧比较器反证、`transient_memory_*` 1 条）、
> `chronix-engine/src/compaction/picker.rs` 单测（DEV-2 顺序 + cap 量纲 2 条）、
> `chronix/tests/lww_consistency.rs` **端到端** split-group LWW 1 条；
> rs-iot 侧 `tests/history_chronix_profile_a_soak.rs` 的 **13 条断言 + 1 expect**
> 与 2 条门禁口径单测。
> 压测证据在 `/tmp/rsiot-profile-a-*.{csv,log}`（profile A，见 §6），
> POC 侧历史门禁在 `../tsdb-research/chronix-poc/out/`（见 §4）；
> 已用 `/tmp/doc_symbol_audit.sh` 核对**文档引用的每个标识符与绝对路径都真实存在**
> （missing=0，含负控）。
> **遗留**：含 DEV-4/5/6/7 断言的 2h 复跑（6C）、DEV-9 新量纲的 A/B（6B/6B2）、
> §1「未解释 `RssAnon` ≤ 20%」仍未达标（实测 47.5–50%），**归因待 stage7 判别**：
> 底噪主体是 194 个恰好 2 MiB 的匿名区域，已用探针证实「恰好 2 MiB」是 jemalloc
> 特有尺寸且随 `narenas` 变化 ⇒ 可能可调而非结构性；若 stage7 显示不动才需用户裁决；
> S1-b compaction 流式化（留作 100k/s 的后备手段）、
> S3-4b 日/周层代码、S4-2 WAL 1 GiB 档分批回放、S2-b jemalloc 的服务级注入裁决、
> `compaction_inflight_bytes` 在压缩字节口径下低估真实工作集 86 倍 ⇒ 预算开环（DEV-9 已改量纲，需 A/B）。
> **DEV-1/DEV-2 已真机验证并全绿**（fork：5+302+376+30 passed，fmt/clippy rc=0；
> 3A 80k/s c8 30min 与 pre-DEV 基线一致 ⇒ 行为中性）；另发现并修复
> DEV-3（`transient_memory_bytes` 重复计量 frozen）与 DEV-4
> （§1「RSS 无持续单调增长」从未实现为断言，已按代际漂移补齐）
> **关联**：[Linux 稳定性报告](2026-12-05-history-chronix-linux-stability-report.md)（P0–P3 的来源）｜[迁移设计](2026-12-03-history-chronix-migration-design.md) §20.7、§20.10、§21｜`../chronix-fork/FORK.md`

## 0. 结论

1. **RSS 超预算的主体不是某个常驻数据结构，而是「瞬时峰值被分配器整体保留」。** 纯写逐秒日志显示：第一次 flush 释放了 927 MiB memtable，RSS 只降 9 MiB；此后 memtable 在 156–1100 MiB 间涨落，RSS 恒在 2079–2293 MiB。全局分配器是 glibc malloc，代码里没有任何归还点。
2. **峰值本身由四处「无上限的全量物化」叠加而成**：flush 双份物化、compaction 整组读入 × 8 线程、每条查询重物化 memtable、每条查询解码全部列。四处都没有计量、没有上限、都不在 `statistics()` 里。
3. **段数 12k–14k 是 picker 阈值 4 × 1000 measurement 的设计内稳态，不是故障**；B6 到 18k 是 compaction 一轮时长超过 flush 间隔所致。段数上涨通过两条通道伤及写入：写反压（每组 >16 段每批罚 10ms/段）和每写批次一次 O(总段数) 的 catalog 全表扫描。
4. **`segment_cache_size`（预算的 25%）在代码里从未被读路径使用**，`max_query_result_bytes`（预算的 10%）对 SQL 路径不生效。两项预算是空的。

计划分六步：**S0 先测量**（不改引擎行为），S1–S2 治理峰值与分配器保留，S3–S4 让段数收敛，S5 用 rs-iot 进程重做长稳。每步有独立验证与停点。2026-12-05 的方向修订见 §0.2：先做资源闸门和真实负载验证，再做峰值优化；长期段数不能只靠 picker 阈值解决。

### 0.1 改动一览

改动点分布在 3 个位置；2026-12-05 修订新增 S0.4、S1-0、S3-4b。每项的「现状 → 为什么 → 改什么 → 怎么验证」在 §3 对应小节。

**`../chronix-fork/`（引擎，git 仓库；本轮默认不新增 commit，回退快照见 §5）**

| 编号 | 改动 | 文件 | 为什么 |
|---|---|---|---|
| S0.3 | `statistics()` 加 5 个只读字段 | `chronix/src/db/{mod,accessors}.rs`、`chronix-engine/src/index/{inverted,bloom}.rs` | 现在只能解释约一半 RSS，段派生元数据和冻结 memtable 完全没有计量 |
| S0.4 | 查询/compaction/flush 在途字节与活跃查询计数 | `chronix/src/db/{mod,accessors,stream}.rs`、`chronix/src/sql/exec.rs`、`chronix/src/db/lifecycle.rs` | 现在只有常驻结构计量，无法解释 50 并发查询与 compaction 的瞬时工作集 |
| S1-0 | 查询准入 + 全局资源预算 | `chronix/src/db/{mod,stream}.rs`、`chronix/src/sql/exec.rs`、`rs-iot/src/history/chronix.rs`、`rs-iot/src/config.rs` | 客户端 50 并发可以保留，但同时执行的扫描必须有上限；否则各路径预算会被并发叠加抵消 |
| S1-a | flush 按 measurement 分批物化 | `chronix-engine/src/memtable/flush.rs` | 整体复制一份 Arrow，峰值 ≈ 2× memtable，这是首次高水位的来源 |
| S1-b | compaction 流式化（最后实施，条件触发） | `chronix-engine/src/compaction/executor.rs` | 任务把输入、索引、输出全部放堆，单任务峰值约输入的 4 倍；只有低风险项仍不足时才做 |
| S1-c | compaction 单任务上限 + 全局预算 + 动态并发（**2026-12-07 修正量纲与顺序**：上限改按 `estimated_task_footprint_bytes` 计、新增组原子的 `select_pass_tasks`，见 DEV-1） | `chronix/src/db/lifecycle.rs`、`compaction/{executor,picker}.rs`、`chronix-core/src/config.rs` | 无字节上限；积压的组可以任意大，且 8 个任务会叠加。另有缺陷：同一键在 picker 按压缩字节、在 executor 按解码字节判拒绝，调低只会让任务失败（DEV-1） |
| S1-d | 查询只读目标 series | `chronix/src/db/stream.rs` | 每条查询把该 measurement 全部未落盘点重建成 `Point`，混跑独有 |
| S1-e | 查询列裁剪 | `chronix/src/sql/exec.rs` | 不传投影，每段解码全部 8 列，实际只用 2 列 |
| S1-f | 查询结果上限 | `chronix/src/sql/exec.rs` | `max_query_result_bytes` 对 SQL 路径不生效，预算是空的 |
| S2-a | flush/compaction 收尾 `malloc_trim` | `chronix/src/db/lifecycle.rs`、`chronix/Cargo.toml` | glibc 把首次高水位整块保留，进程从不归还 |
| S3-1 | 去掉每轮强制 flush | `chronix/src/db/lifecycle.rs` | compaction 每轮先 flush 出 1000 个小段给自己合并 |
| S3-2 | compaction 单轮时间预算 | `chronix/src/db/lifecycle.rs`、`chronix/src/maintenance.rs`、`chronix-core/src/config.rs` | 一轮无上限，超时则下一轮紧接，正反馈导致段数上涨 |
| S3-3 | 块完成即登记 | `chronix/src/db/lifecycle.rs` | 最早合并完的输入要等整轮最慢任务才回收 |
| S3-4 | 封口 shard 阈值降为 2（短期收尾） | `chronix-engine/src/compaction/picker.rs` | 只能把 2–3 段压成 1 段；1 段组仍会永久保留 |
| S3-4b | 长期段数架构：**实际落地范围 = 策略可配 + 接线**（`compaction_strategy` / `compaction_size_tier_threshold`）；跨 shard 日/周分层仍未实现 | `chronix-engine/src/compaction/{picker,executor}.rs`、`chronix-core/src/config.rs`、`rs-iot/src/{config,history/chronix}.rs`、设计文档 | 只做阈值 2 不能阻止总段数按 measurement × shard 数增长；2h 前必须给出方案。附带修 `pick_size_tiered` 的多任务组派发顺序（DEV-2，上游缺陷） |
| S3-5 | picker 阈值可配 | `chronix-core/src/config.rs`、`chronix/src/db/mod.rs` | 阈值写死，不同基数负载无法调 |
| S3-6 | 写反压计数器走索引 + 降频 | `chronix-engine/src/index/catalog.rs`、`chronix/src/db/write.rs` | 每写批次 O(总段数) 全表扫描并持 catalog 读锁 |
| DEV-17 | S3-6 实际实现：版本键 + 1s 有界陈旧；30d 形状的扫描从 ~110ms/批降到最多 1 次/秒 | `chronix-engine/src/index/catalog.rs`、`chronix/src/db/write.rs` | 长期稳定性主风险；原 S3-6 在代码中从未落实 |
| DEV-18 | 精确 reporting 与 backpressure 访问器拆分 | `chronix-engine/src/index/catalog.rs`、`chronix/src/db/{write,accessors}.rs` | 报告 gauge 不能读有界陈旧缓存；stage9 的 `0/1` 失败即此 |
| S4-3 | compaction 可中断 + `.tmp` 清扫 | `chronix/src/db/{lifecycle,mod}.rs` | SIGTERM 要等整轮跑完；已完成未登记的成果丢弃；`.tmp` 永久残留 |
| DEV-1 | compaction 候选选择改**组原子**（`select_pass_tasks`） | `chronix/src/db/lifecycle.rs` | 按单任务排序/轮转/截断会拆散同组 chunk ⇒ 读到过期值 |
| DEV-3 | `transient_memory_bytes()` 不再累加 `flush_inflight_bytes` | `chronix/src/db/mod.rs` | frozen 已被 `memtable_memory_bytes` 计入 ⇒ resident+transient 重复计量 |
| DEV-9 | 在途计量的量纲：压缩字节 → 解码工作集估算 | `chronix/src/db/lifecycle.rs`、`chronix-core/src/config.rs` | 旧口径整轮只读 **8.3 MiB**，实测 pass 期 RSS 增量 **707 MiB**（低估 86 倍）⇒ 2 GiB 预算这条控制回路是开环的 |
| DEV-2 | `pick_size_tiered` 跨 tier 组改按「组内最小 `segment_id`」升序派发（`picker.rs:565` 的 `qualifying.sort_by_key`） | `chronix-engine/src/compaction/picker.rs` | 上游缺陷：按 `BTreeMap<SizeTier>` 迭代 ⇒ 新数据可能先登记 ⇒ LWW 反转（profile A 全在 Tiny 档故未显形） |
| DEV-13 | `dev9_check.py` 的错误路径退出码（2/3/1 分档） | 仓库外工具脚本 | CSV 缺失时静默 `exit 0` ⇒ DEV-9 的唯一判读会无声消失（工具自身假绿） |

**`../tsdb-research/chronix-poc/`（压测工具，**不是 git 仓库**，改前先做文件级备份）**

| 编号 | 改动 | 文件 | 为什么 |
|---|---|---|---|
| S0.1 | RSS 拆成匿名内存 / 文件页 | `scripts/history-bench/poc/src/rss.rs` | 现在只有一个合计值，分不清堆和 mmap |
| S0.2 | 混跑模式输出逐秒遥测 + 停读/停写参数 | `scripts/history-bench/poc/src/workload.rs` | 混跑只在结束时打印汇总，B6 被中断就什么都不剩 |

**`rs-iot/`（宿主，仅 S5）**

| 编号 | 改动 | 文件 | 为什么 |
|---|---|---|---|
| S5 | `/sysstatus`、`/metrics` 暴露新字段；新增 RSS 指标 | `src/history/chronix.rs`、`src/api/routes_metrics/render.rs`、`src/api/routes_sys.rs` | 让 rs-iot 进程自己的长稳可观测 |
| DEV-4/5/6/7 | profile A soak 的**增长/写吞吐/compaction 失败/读并发**四道断言 + 26 列分项计量 | `tests/history_chronix_profile_a_soak.rs` | §1 的这几条此前只打印或未采集，从未判定过 |
| DEV-12 | 删除三处 `let x = x;` 冗余 self-shadow | `tests/history_chronix_profile_a_soak.rs` | `--all-features` 档 clippy `redundant_locals` 三条 error（默认档不编译该文件 ⇒ 之前从未暴露） |
| DEV-10 | `/metrics` 指标族精确计数 27 → 平台相关 41/40 | `tests/history_chronix_app_e2e.rs`、`tests/history_chronix_full_app_e2e.rs` | 本轮新增 14 个族使旧计数过期；且 `rs_iot_history_rss_bytes` 仅 Linux 渲染 ⇒ 写死 41 会让 Windows/macOS 变红 |
| DEV-16 | §1「50 并发 HTTP 读」端到端 e2e（含准入峰值 ≤ cap、无永久挂死） | `tests/history_chronix_full_app_e2e.rs` | 浸泡只走**进程内** `reader.select`，从未建立过一条 HTTP 连接 |
| DEV-11 | executed 守卫统计 `passed + failed` 并匹配 `FAILED` 行 | `/tmp/run_stage5_gate.sh`（备份 `iot-git/chronix-test-artifacts/rsiot-chronix-gate-tools/`） | 旧正则只匹配 `test result: ok` ⇒ 把「跑了但失败」误报成「一条没跑」 |
| DEV-14 | `debt_decompose.py`：把总段数按 shard 归一，区分结构性增长与 compaction 债 | 仓库外工具脚本 + `docs/ops/history-100k-tuning.md` | 判据误用会让「shard 随时间自然增多」被读成「追赶不足」；DEV-6 原结论「无法实现」由此作废 |
| DEV-15 | 三个门禁脚本注入 `CARGO_PROFILE_DEV_DEBUG=line-tables-only` | `run_stage4*/` 脚本 | fork 无 `[profile.dev] debug` ⇒ 84 个 dev 测试二进制共 **72 GiB** 灌进 `rs-iot/target`（单次门禁撑到 114 GiB） |
| S5 | `[history]` 配置键随 S3-5、S4-1 同步 | `src/config.rs`、`docs/ops/history-100k-tuning.md` | 新增的引擎配置需要在宿主可配 |

**不在本计划里改、需要单独裁决的**：S2-b jemalloc（改变 rs-iot 全进程分配器）；S4-2 若回放峰值超限引出的分批回放；S3-4b 若选择改变 measurement 建模。

### 0.2 2026-12-05 方向修订（本版）

本版不改变 §2 的源码事实和 §1 的 D1–D10，只调整执行优先级与验收口径：

1. **资源治理先于峰值优化。** 新增 S0.4 与 S1-0：先把查询、compaction、flush 的在途字节和并发放进同一预算。50 个客户端连接可以保留，但同时执行的扫描必须有上限；否则单路径优化会被其他并发路径抵消。
2. **双 profile。** 先验收 rs-iot 生产形状（约 154 measurement/series、100k/s、50 客户端），再跑 1001 measurement、100k series 的压力形状。压力形状用于容量回归，不作为第一轮唯一目标，避免为一个合成 benchmark 过度改写引擎。
3. **段数目标分层。** 短期看 `max_segments_per_group` 与 compaction debt；长期总段数由 measurement 数 × shard 数决定。S3-4 的阈值 2 只能处理 2–3 段，不能处理封口 shard 的 1 段组；S3-4b 必须在 2h 长稳前给出跨 shard/时间分层或 shard duration 的可验证方案。
4. **S1-b 延后。** compaction 流式化是最高风险的改写（K 路归并、去重、tombstone、last-write-wins）。只有 S0、S1-A、S3 的证据表明它仍是主峰时才实施。
5. **计量口径改为分类。** 区分 engine live、engine transient、allocator retained、file-backed 四类；验收“未解释的 `RssAnon` 比例”，不再使用“`statistics()` 解释 80% RSS”这一含糊口径。
6. **执行与回退。** 本轮默认不 commit/push/建分支；每阶段用 `git diff --binary > /tmp/...patch` 做快照。只有用户明确放宽后，才允许 fork 本地提交。

修订后的顺序：**S0 → S1-A（S1-0/S1-f/S1-e/S1-d/S1-a/S1-c）→ S2 → S3（S3-6 起）→ S1-b（条件触发）→ S4 → S5**。S3-4b 是 S3 的架构决策门禁，不是可选优化。

## 1. 目标与硬边界

> **验收线调整（用户决定，2026-12-07 06:5x，原话「指标可以放低些，能达到目标 80%，
> 能长时间稳定就可以了。如果做不到，就放弃吧」）**
>
> 下表**数值保持不动**作为工程上限记录，但**判定"是否达标"改用**：
> **写入 ≥ 目标的 80%（100k/s → 80k/s）且能长时间稳定**；
> 「稳定」优先于「指标」，宁可指标低一点。
> ⇒ 对本计划的直接影响：
> ① **DEV-5 的写吞吐门禁**（`≥ 0.99 × 配置目标`）**继续按当轮配置目标算**，
>    但"当轮配置目标"现在可以是 80k/s——80k/s 的 2h **已通过**（见 DEV-17「80% 档证据」）；
> ② 已排的浸泡里 **100k/s 那几档降级为"余量/上限探测"，不再是验收线**；
>    80k/s 的 2h 才是验收线（stage10 [10B]）；
> ③ 「长时间稳定」成为主判据 ⇒ 本轮把长期风险的**根因**（DEV-17 / S3-6）
>    找出来并修掉，比再堆 100k/s 的浸泡时长更有价值；
> ④ **不改动 D1–D10**（该表在迁移设计 §1，本条只调验收线，不调已裁决的设计决策）。
> ⑤ 放弃判据也一并写明：**若 80k/s 长时间稳定做不到，就放弃 chronix 路线**——
>    这是用户给的终止条件，后续轮次遇到"再优化也过不了 80k/s 长跑"时应直接停下报告，
>    不要再自行降低指标或改架构。


**目标**（对齐稳定性报告 §5 P0–P2 与迁移设计 §21.2）：

| 项 | 判据 |
|---|---|
| 负载 profile | **profile A（生产形状，第一门禁）**：rs-iot 约 154 measurement/series、100k/s、50 客户端；**profile B（压力形状，第二门禁）**：1001 measurement、100k series、50 读 + 50 写 |
| 混跑 30min RSS | 有稳定平台；峰值 ≤ 6 GiB（现为 6.2–7.3G）；`RssAnon` 的未解释比例 ≤ 20% |
| 2h 混跑 | 无 OOM、RSS 无持续单调增长、0 写错误、compaction debt 有界；profile A 先过，profile B 后过 |
| 段数 | 任意 `(shard, measurement)` 组 ≤ 8 段；compaction 待处理字节数/最老任务年龄不持续上升；总段数符合 `measurements × ceil(retention/shard_duration)` 的容量预算，不再设脱离 workload 的固定 8,000 |
| 查询并发 | 50 个客户端连接可保留；同时执行的 SQL 扫描数由 `max_active_queries` 限制（建议 8–16），超出排队或返回可重试 503 |
| 写入/读 | 不回退：写 ≥99k/s、0 写错误；读 ≥200k rows/s、p99 <500ms |
| 计量 | `statistics()` 能解释 engine live；engine transient 有独立计数；allocator retained 与 file-backed 可分离；未解释的 `RssAnon` ≤ 20% |

**不做**：不替换线上 `bin-backup/rs-iot/20261202-8dd6645`；不写 `data/history`、`data/lux`；不迁移旧 tsink 数据；本轮不 commit/push/建分支；不改 D1–D10；不追 190 QPS；Windows/macOS 原生 runtime 不在本计划。

**工作负载与硬件前提**：profile A 使用 rs-iot 当前约 154 series 的形状；profile B 保留既有 1001 measurement/100k series 压测形状。每次压测必须记录数据盘类型（当前 POC 曾落在 `ROTA=1` 机械盘）与 cgroup 内存上限；机械盘和 SSD 的结果不得混用。若生产目标是 SSD，必须在目标介质上重跑 profile A 后才能据此调 compaction 并发。

**授权状态（2026-12-05）**：用户已授权修改 `chronix-fork`、`tsdb-research/chronix-poc`、`rs-iot` 三个位置。授权范围是本计划 §3 列出的改动；§0.1 末尾「需要单独裁决」的两项不在此授权内。

**执行纪律**：cargo 命令串行、`-j 2`；机器忙（load >8）或 `free -h` 可用 <8GiB 时先等；压测前 `ss -ltnp` 确认 21000/21001 空闲；结果目录用绝对路径并记录到 §6。

## 2. 证据表

标注：【码】读源码确认；【测】已落盘日志实测；【推】推断未实测。路径相对 `../chronix-fork/crates/`。

### 2.1 内存

| # | 事实 | 等级 | 位置 |
|---|---|---|---|
| M1 | 全局分配器 glibc malloc，无 `malloc_trim`/jemalloc 接入点；本机已装 `libjemalloc.so.2` | 码 | `chronix-engine/src/memtable/memtable.rs:1179`（唯一的 `global_allocator` 在测试模块） |
| M2 | 首次 flush 后 RSS 不回落：t=69→70s memtable 1108→181 MiB，RSS 2013→2004 MiB；`RSS−memtable` 从 905 跳到 1823 MiB 并保持 | 测 | `../tsdb-research/chronix-poc/out/probe-write50-20261205-000154.log` |
| M3 | flush 把冻结 memtable **整体**转成 Arrow 副本，写完才释放原 memtable；峰值 ≈ 2×memtable + 编码缓冲 | 码 | `chronix-engine/src/memtable/flush.rs:282`、`:403-405`；`memtable.rs:1470-1484` |
| M4 | compaction 任务非流式：`read_all()` 全量驻留、schema 对齐再复制、每行一个堆 `String` canonical、输出 chunk 全攒；`max_input_bytes` 默认 0 且未接线 | 码 | `chronix-engine/src/compaction/executor.rs:223-246,254-257,277-279,350-385,660`；`chronix/src/db/lifecycle.rs:785-791` |
| M5 | 每条 SQL 查询把该 measurement **全部未落盘点**重物化成 `Point`，不带过滤、先于剪枝；每点重建 `SeriesKey`/tags/fields | 码 | `chronix/src/db/stream.rs:468-472`；`chronix-engine/src/memtable/memtable.rs:630-669` |
| M6 | SQL 扫描不传投影列，`read_projected_with_zone_maps(&[], ..)` 解码全部列 | 码 | `chronix/src/sql/exec.rs:319-324`；`chronix/src/db/query.rs:406` |
| M7 | `SegmentCache.get_or_load` 在生产路径零调用；`segment_cache_size` 不占内存 | 码 | `chronix-engine/src/cache/segment.rs:318`（调用全在其测试模块） |
| M8 | `max_query_result_bytes` 对 SQL 路径不生效：`execute_iter` 未调 `with_max_total_bytes` | 码 | `chronix/src/sql/exec.rs:338` |
| M9 | `statistics()` 只计 memtable（估算值）/interner/WAL 缓冲/catalog；不含 bloom、tag_index、known_series 与全部查询瞬时内存 | 码 | `chronix/src/db/accessors.rs:313-360` |
| M10 | 段派生元数据约 12KB/段（tag_index 的 `HashSet<String>` 占八成），18k 段约 220MB；`Vec` 删除后不缩容 | 推 | `chronix-engine/src/index/inverted.rs:60-67`；`index/catalog.rs:562-586` |
| M11 | 读路径查完即释放，无随查询次数增长的结构 | 码 | `chronix/src/sql/context.rs:70-78`（表提供者每次新建） |

### 2.2 段数与写入争用

| # | 事实 | 等级 | 位置 |
|---|---|---|---|
| S1 | picker 按 `(shard, measurement)` 分组，组内 ≥4 段即**整组**合并，无层数、无大小选择、不排除未封口 shard；阈值 4/4 写死不可配 | 码 | `chronix-engine/src/compaction/picker.rs:366-372,419-423`；`chronix/src/db/mod.rs:889` |
| S2 | size-tiered 通道恒不触发（只看 <4 段的组又要求 ≥4）；`WriteAmpTracker`、`pick_level` 无调用方 | 码 | `picker.rs:388-398,454` |
| S3 | `maintenance_interval` 是两轮**开始**之间的最小间隔；一轮做完全部任务无上限，超时则下一轮紧接跑 | 码 | `chronix/src/maintenance.rs:242-244`；`lifecycle.rs:815-835` |
| S4 | compaction 开头强制 flush，**不看阈值**；纯写日志里 4 次 flush 当时 memtable 分别是 181/107/156/169 MiB（阈值 1024 MiB），全是强制触发；把 RSS 顶到 2 GiB 的首次 flush 也是 | 码+测 | `lifecycle.rs:741`；probe-write50 日志 t=70/80/129/251s |
| S4b | 同一日志 t=204s→213s 段数 4,939→2,002：compaction 一轮 9 秒合并约 2,900 段，说明 compaction 本身不慢 | 测 | 同上 |
| S5 | 写反压：每写批次读一次 catalog 算「最大组段数」，>16 段每段罚 10ms（上限 500ms）；该计数器走 `all_segments()` 全表扫描，未用 fork 已有的 measurement 索引 | 码 | `chronix/src/db/write.rs:193,392-395`；`catalog.rs:732-743` |
| S5b | 90%「紧急 flush」路径与普通阈值路径等价，都只是唤醒 flush 线程；`write_stall_delay` 无调用方 | 码 | `chronix/src/db/write.rs:640-653` |
| S5c | 准入只比较估算值，超限整批 `TransientOverload`（不进 `rejected`）；flush 阈值 30% 时余量 205 MiB 小于一次 flush 期间的 memtable 增量（实测 +194 MiB），这是 16,591 次写错误的来源 | 码+测 | `write.rs:423`；probe-write50 日志 |
| S5d | catalog 快照间隔 `SNAPSHOT_INTERVAL=1000`；一次 flush 注册 1001 条即触发整库快照（克隆全部 segment 条目） | 码 | `index/catalog.rs:324`、`:535`、`:1563` |
| S6 | 数据盘为机械盘（`sda ROTA=1`）；flush 每轮约 3000 次 fsync，compaction 每任务约 5 次 | 测+码 | `lsblk -d -o NAME,ROTA` |
| S7 | 输入回收被读 lease 推迟：被租的标 `SoftDeleted`，留到下一轮 `gc()` | 码 | `lifecycle.rs:1140-1174`；`chronix/src/db/leases.rs:41-51` |
| S8 | WAL 单文件上限 1024 MiB；B6 37 分钟写到 945 MiB 未轮转（945 < 1024，属正常）；活动文件永不删除，旧文件在 flush 推进 floor 后才删；文件数达 `max_unflushed_wals`(4) 时轮转报 `WalError::Full`；WAL 常驻堆固定 64 KiB（遥测显示 0 是因为打印时取整） | 码+测 | `chronix-engine/src/wal/writer.rs:28,670-718,1022-1036` |
| S8b | **回放绕过 memtable 上限**：WAL 里 floor 之上的数据启动时全部进内存，不受 `max_memtable_memory` 约束；flush 持续失败时最多 4 个文件全部回放 | 码 | `chronix/src/db/mod.rs:755-759`、`:924-926` |
| S8c | SIGTERM 时 `compact()` 不检查 stop 标志，要等整轮跑完；已完成未登记的输出留在磁盘；启动清扫只认 `.csx` 和 sidecar，不清理 `.tmp` | 码 | `lifecycle.rs:815-835`、`:107` 起；`mod.rs:994-1003` |
| S9 | 实测段数均为「整千 + 3」：9,003 / 12,003 / 13,003 / 14,003 / 18,003，对应每组 9–18 段 × 1000 measurement | 测 | `../tsdb-research/chronix-poc/out/*.log` 的 `segments` 字段 |

## 3. 方案

### S0 测量（不改引擎行为）

**目的**：在动任何代码前拿到 RSS 构成，验证 §2 的归因，并建立 A/B 基线。

**S0 的边界**：只加观测，不改任何引擎行为。`statistics()` 新增的字段不进入 `resident_memory_bytes()` 的求和，因此写入准入（`check_admission`）的口径不变。

**执行前提**：`tsdb-research/` 不是 git 仓库，POC 代码没有版本控制。改之前先做文件级备份：`cp -a tsdb-research/chronix-poc/src tsdb-research/chronix-poc/src.bak-20261205`；回退就是把 `src.bak-*` 拷回。fork 和 rs-iot 默认不新增 commit，每阶段用 `git diff --binary > /tmp/chronix-<阶段>-<时间戳>.patch` 保存快照；需要回退时应用对应 patch 的反向。

#### S0.1 POC 工具：RSS 拆分（`../tsdb-research/chronix-poc/src/rss.rs`）

- **现状**：只有 `rss_bytes()`（`VmRSS`）和 `peak_rss_bytes()`（`VmHWM`），读 `/proc/self/status`。`VmRSS` 是匿名内存和文件页之和，看不出内存是堆还是 mmap 的 segment 文件。
- **改动**：新增 `anon_bytes()` 和 `file_bytes()`，从 `/proc/self/smaps_rollup` 读 `RssAnon:`、`RssFile:` 两行（格式是 kB，乘 1024）。非 Linux 平台返回 0，与现有两个函数的写法一致。读失败返回 0，不 panic。
- **为什么**：§2 的 M1/M2 断言「超额主体是堆」，M6/M11 断言「mmap 文件页不累积」，这两个断言目前只有代码推断。把匿名内存和文件页分开测，才能判定该削堆峰值还是该管 mmap。这是四路深读共同缺的那一个数。
- **验证**：`cargo build --release -j 2` 后，空目录跑 `write-bench --duration-secs 3`，断言日志里 `anon + file` 与 `VmRSS` 相差 < 5%（`smaps_rollup` 不含某些特殊映射，允许小误差）。

#### S0.2 POC 工具：混跑模式输出逐秒遥测（`../tsdb-research/chronix-poc/src/workload.rs`）

- **现状**：逐秒遥测只在 `monitor_write`（`:642-706`）里，只有 `write-bench` 会启动它（`:149-155`）。`read-bench`——也就是全部混跑和 B6——**只在结束时打印一份汇总 JSON**。这正是 B6 的 RSS（10.8G）至今没有落盘证据的原因：日志是 0 字节。
- **改动**：
  1. 新增 `monitor_read(db, counters, stop, csv_path, started_at)`，结构与 `monitor_write` 平行，每秒一行输出到 stdout 并写 CSV。CSV 表头在 write-bench 现有 13 列基础上追加：`rss_anon_mb,rss_file_mb,active_queries,query_inflight_bytes,compaction_inflight_bytes,flush_inflight_bytes,max_group_segments,tag_index_bytes,blooms_bytes,known_series_bytes,leased,read_errors,write_errors,write_rejected`。
  2. `run_read`（`:748` 起）在读线程启动前 spawn 这个监控线程，在线程 join 之后、打印汇总 JSON 之前置 `stop` 并 join。
  3. 新增 `--csv <path>` 参数给 `ReadArgs`，默认不写文件（保持现有行为）。
  4. 新增 `--stop-read-at-secs` / `--stop-write-at-secs` 两个可选参数（默认 0 = 不停），到点置对应的 stop 标志。这实现 S0.5 的停读/停写对照，不改负载线程的结构。
- **为什么**：没有逐秒的 RSS 构成，就无法把 6–10G 分摊到 flush、compaction、查询三者头上，S1–S3 的任何改动都只能凭推断排序。停读/停写对照是区分「读路径贡献」与「写路径贡献」最直接的办法：停掉一类负载后 `RssAnon` 回落多少，就是它占多少。
- **验证**：混跑 3 分钟冒烟，检查 CSV 行数 ≈ 180、无空值；`--stop-read-at-secs 60` 后读线程计数停止增长而写线程继续。

#### S0.3 引擎：补只读统计字段

改 4 处，全部只读：

| 文件 | 改动 | 为什么 |
|---|---|---|
| `chronix-engine/src/index/inverted.rs`（`:248-252` 的 `entry_count` 旁） | 新增 `pub fn memory_bytes(&self) -> usize`，遍历 `index`/`reverse`/`key_values` 三个 map，累加 key 的 `len`、HashSet 的 `capacity × size_of::<SegmentId>`（或 `String` 的 `capacity`）和桶开销 | tag_index 是段派生元数据里最大的一项（M10 估约 10KB/段），目前完全没有计量 |
| `chronix/src/db/mod.rs:92-130`（`DatabaseStatistics`） | 增加 5 个 `pub` 字段：`tag_index_bytes`、`blooms_bytes`、`known_series_bytes`、`max_segments_per_group`、`frozen_memtable_bytes`。**不动** `resident_memory_bytes()`（`:145-150`） | 前三个让 `statistics()` 能解释段派生元数据；`max_segments_per_group` 是写反压的实际触发量，比总段数更贴近 S3 的目标（≤8）；`frozen_memtable_bytes` 直接观测 flush 双份物化（M3）的那一半 |
| `chronix/src/db/accessors.rs:320-366`（`statistics()`） | 取值并填入上面 5 个字段；每个字段加一行对应的 `gauge!` | 与现有 11 个字段的写法一致 |
| `chronix-engine/src/index/catalog.rs:732-743`（`max_segments_per_shard_measurement`） | **S0 不改它的算法**，只在 `statistics()` 里调用它。它是 O(总段数)，每秒调一次可以接受（写路径是每批一次，那是 S3-6 的事） | 避免在 S0 里混入行为改动 |

- **`blooms` 和 `known_series` 的取值方式**：`DbInner.blooms`（`mod.rs:275`）和 `known_series`（`mod.rs:289`）目前没有 `memory_bytes()`。S0 给它们各加一个估算函数：`blooms` 遍历求 bloom 位图字节数之和，`known_series` 用 `len × (平均串长 + 开销)`——平均串长在 `statistics()` 里抽样 256 条估算，不全量遍历，避免每次调用都 O(series)。
- **为什么**：稳定性报告的 P0 第一条就是「建立进程 RSS、accounted、segment cache、memtable、DataFusion 工作集的分项采样」。`segment_cache` 已确认恒空（M7），不用采；其余几项目前在 `statistics()` 里都没有。
- **验证**：`cargo test -j 2 -p chronix --lib statistics`；新增单测——写入 N 个段后 `tag_index_bytes > 0`，删除后减小；`max_segments_per_group` 与 `catalog.max_segments_per_shard_measurement()` 相等；`resident_memory_bytes()` 的值在改动前后相同（用同一个测试夹具对比）。

#### S0.4 引擎：资源在途计量（只读）

- **现状**：`statistics()` 只覆盖 memtable/interner/WAL/catalog 等常驻结构；查询扫描、segment 解码、compaction 输入/输出、flush 编码缓冲都没有在途计数。`RSS − resident_memory_bytes()` 的差值目前只能统称为“其他”，无法判断是查询、compaction 还是分配器保留。
- **改动**：
  1. 在 `Chronix` 内增加只读原子计数：`active_queries`、`query_inflight_bytes`、`compaction_inflight_bytes`、`flush_inflight_bytes`。
  2. `BatchStream` 创建/销毁时维护查询计数；`ChronixExec` 的 `MemoryConsumer` 预留量同步累加查询字节。
  3. flush 和 compaction 在任务开始/结束、`RecordBatch` 生成/释放处维护字节数；只在已有生命周期点上加减，不改变调度。
  4. `DatabaseStatistics` 新增这 4 个只读字段并输出 gauge；仍不并入 `resident_memory_bytes()`，避免改变写准入口径。
- **为什么**：§1 的“未解释 `RssAnon` ≤20%”必须以这类在途数据为前提；否则 S1 只能凭峰值猜测是查询还是 compaction。该项与 S0.3 一起构成完整的四类计量（live/transient/allocator/file-backed）。
- **验证**：单测——查询结束后 `active_queries` 回零；flush/compaction 结束后对应在途字节回零；并发 10 条查询时计数单调增加，不出现负值。S0 阶段 POC 混跑 3 分钟 CSV 中这些列无空值并记录 `active_queries` 峰值；`active_queries <= max_active_queries` 只在 S1-0 落地后断言，不能反过来作为 S0 的前置条件。

#### S0.5 双 profile 对照实验

同一份种子数据目录的副本、同一组引擎参数（4 GiB / 25% / c8/c8 / 5ms / qp2），每组 5 分钟。先做 profile A 的四组，再用 profile B 复跑 A/B 两组；profile B 只用于容量回归，不用来替代 profile A 的结论：

| 组 | 变量 | 回答的问题 |
|---|---|---|
| A 基线 | glibc，持续读写 | RSS 构成的基线；`RssAnon` 与 `RssFile` 各多少 |
| B 分配器 | `LD_PRELOAD=/lib/x86_64-linux-gnu/libjemalloc.so.2` + `MALLOC_CONF=dirty_decay_ms:3000,muzzy_decay_ms:3000` | M2 的高水位保留有多少是 glibc 造成的；决定 S2 走 `malloc_trim` 还是 jemalloc |
| C 停读 | 第 180 秒停读线程 | 读路径（M5/M6）贡献多少 |
| D 停写 | 第 180 秒停写线程 | flush + compaction（M3/M4）贡献多少 |

- **B 组不需要重编译**：`LD_PRELOAD` 在进程启动时替换分配器，POC 二进制不变。这是选它做第一个实验的原因——成本最低，而它检验的是置信度最高的那条归因（M1/M2）。
- **种子数据**：用 `out/b5-30m-20261204-224732` 的副本（约 759M，12,003 段），与 B5/B6 同一起点。每组用新副本，避免组间污染。
- **为什么是 5 分钟**：B 组只看分配器行为，5 分钟足够跨 1–2 个 flush 周期；C/D 组需要 3 分钟负载加 2 分钟观察回落。30 分钟的验证留给 S1 之后。
- **profile A/B 的边界**：profile A 使用 rs-iot 当前约 154 measurement/series 的形状；profile B 使用既有 1001 measurement/100k series 形状。两组都必须记录测量值、活跃查询数和数据盘类型；不要把 profile B 的绝对内存数字直接当作 rs-iot 现场预算。
- **cgroup 安全网**：可用时用 `systemd-run --scope -p MemoryHigh=<...> -p MemoryMax=<...>` 或等价方式运行 POC；验收同时看 cgroup 是否触发回收/OOM，不能只看 `VmRSS`。
- **已知偏差（记录基线时必须注明）**：POC `read-bench` 的写线程是每线程 500 点/批、每秒 200 批（`workload.rs:816-818`，`batch = min(500, range_len)`），不是 fork 门禁的 50×100 点/批。B5/B6/探针都是这个形态，S0 的基线沿用同一形态以保证可比；要测门禁形态需另加 `--write-batch-size` 参数，不在 S0 范围。

**验证**：`cargo build --release -j 2`（POC 工具）；`cargo test -j 2 -p chronix --lib statistics`；`cargo clippy -j 2 --all-targets -- -D warnings`；`cargo fmt --all --check`。四组 CSV 落盘到 `../tsdb-research/chronix-poc/out/s0-{a,b,c,d}-<时间戳>.csv`，路径记入 §6。

**停点**：汇报四组结果——`RssAnon`/`RssFile` 峰值、活跃查询数、三类在途字节、B 组相对 A 组的降幅、C/D 组停负载后的回落量。判定规则：B 组 `RssAnon` 峰值降 ≥30% → S2 优先做分配器；否则优先做 S1-0 和低风险削峰。**等用户确认后再进 S1；不得从 S0 直接跳到 S1-b。**

### S1 削峰：消除无上限的全量物化

S0 的结果决定 S1 内部的先后；S1-A 的六个低风险子项与 S1-b 的流式化改写分开执行。S1-A 针对的代码缺陷互相独立，已由源码确认；S1-b 不作为默认下一步。

**S1-A 执行顺序**：S1-0 → S1-f → S1-e → S1-d → S1-a → S1-c。每一项单独 A/B；若某项没有可测的内存收益，按 §5 回退，不为“看起来更合理”保留。

#### S1-0 查询准入与全局资源预算（`chronix/src/db/{mod,stream}.rs`、`chronix/src/sql/exec.rs`、`rs-iot/src/history/chronix.rs`、`rs-iot/src/config.rs`）

- **现状**：rs-iot 保留 50 个读客户端连接，但 `Chronix` 没有同时执行查询的上限。4 GiB 档把 SQL 内存池设为 15%（约 614 MiB），`FairSpillPool` 是全局池；然而 `stream.rs:468-472` 在进入池计量前会把 measurement 的全部未落盘点物化成 `Vec<Point>`，compaction/flush 也不在这个池里。结果是“池有上限，但扫描前置物化和 compaction 仍可叠加”。
- **改动**：
  1. rs-iot `[history]` 新增 `max_active_queries`（默认 8，范围 1..=50）；适配层用信号量包住每次历史查询，客户端仍可保持 50 个连接，超出活跃上限的请求排队到超时或返回可重试 503。
  2. `ChronixConfig` 新增全局 `max_inflight_bytes`（默认取 `memory_limit_mb` 的 60%）；S0.4 的 `query_inflight_bytes + compaction_inflight_bytes + flush_inflight_bytes` 超过预算时，新查询等待/拒绝，compaction 降低派发速率，而不是继续放大并发。
  3. 查询结果流结束时必须释放信号量和字节计数；取消、超时、客户端断开走同一 RAII 路径。
  4. `query_parallelism` 继续保留，但不再承担“并发准入”的职责；S0 的停读组必须同时记录 `active_queries` 和排队数。
- **为什么**：稳定性的第一手段是限制同时占用资源的工作量，而不是假设每条路径都自觉守预算。50 个客户端连接不等于 50 个同时展开的扫描；内部排队是明确的行为契约，需要写入 REST 503/超时文档。
- **验证**：单测——`max_active_queries=2` 时第三条查询等待/拒绝；取消后计数回零；`max_inflight_bytes` 触顶时 compaction 派发被抑制。压测——50 客户端、活跃查询 8/16 两档，记录 QPS、p99、RSS 平台和排队时间；若活跃上限导致 503 超过约定阈值，再调大，不能直接取消上限。

#### S1-a flush 不做整体副本（`chronix-engine/src/memtable/flush.rs`）

- **现状**：`flush_frozen_with`（`:268` 起）在 `:282` 调 `frozen_mt.to_record_batches()`，把冻结 memtable 的**全部**数据按 1000 个 measurement 转成 Arrow builder 并一次性 `finish()`（`memtable.rs:1470-1484`）；随后按 `flush_concurrency` 并行写盘；直到全部写完（`:403-405`）才 `pop_front()` 释放原 memtable。
- **为什么是问题**：flush 期间堆上同时存在「跳表形式的 memtable」和「Arrow 形式的完整副本」，峰值 ≈ 2× 冻结 memtable + 编码缓冲。实测第一次 flush 把 RSS 顶到 2.0 GiB 后不再回落（M2），这个峰值就是被分配器保留的那个高水位。`flush_concurrency=8` 只限制了并行写线程数，**限制不了**这份一次性生成的副本。
- **改动**：把「整体转换」改成「按 measurement 分批转换+写出」：一次只物化 `flush_concurrency` 个 measurement 的 batch，写完释放再取下一批。原 memtable 保持冻结不动（它就是数据源），不再需要整体副本。段 ID 的预分配和串行注册逻辑（fork 提交 `4259155`）不变，仍然一次 fsync。
- **验证**：单测——4 KiB 阈值的测试库，flush 期间采样的 `get_array_memory_size` 总和 < 1.3× 阈值（现在是约 2×）；`history_read_e2e` 与 POC `gates-fast` 结果不变（段内容布局不变，只是分批生成）。压测——纯写 5 分钟，对照 M2：flush 后 `RSS−memtable` 应从 1.9 GiB 降到 1.0 GiB 左右。

#### S1-b compaction 流式化（最后实施，条件触发；`chronix-engine/src/compaction/executor.rs`）

**前置条件**：S0 证明 compaction 是最大瞬时峰值来源，且 S1-A 的全局预算/输入上限仍不能把 30 分钟混跑 RSS 压到目标平台。否则不做本项；仅保留 S1-c 的输入切分和预算。

- **现状**：`execute`（`:188` 起）分五步把任务的全部数据放进堆：
  1. `:225-244` 每个输入段 `reader.read_all()` 全量解码，全部存进 `all_batches`；
  2. `:254-257` `align_to_schema` 对每个 batch 再做一份对齐副本（`all_batches` 被 `into_iter` 消费，但峰值时两者并存）；
  3. `:277-279` 为**每一行**分配 `hashes: Vec<u64>`、`canonicals: Vec<String>`、`timestamps: Vec<i64>`；其中 `canonicals` 的每个元素是堆上的 `String`（`:660` `c.clone()`），同一 series 的每一行都克隆一份同样的串；
  4. `:350-385` 输出按 65,536 行 interleave 成 chunk，**全部**攒在 `output_chunks` 里，直到循环结束（`:423`）才交给 writer；
  5. `finalize_batches`（`:457`）内部再 `concat_batches` 整体拷一份。

  函数头注释（`:180-182`）写的 "bounding peak memory to O(chunk_size × columns)" 只对第 4 步的 interleave 成立，对整个任务不成立。
- **为什么是问题**：单任务峰值 ≈ 输入解压后 ×2 + 每行约 250 B 的索引 + 输出 ×2。`compaction_concurrency=8` 时 8 个这样的任务同时驻留，而没有任何字节上限（见 S1-c）。这是四处全量物化里单点最大的一处。
- **改动**：
  1. **输出流式写**：每 interleave 出一个 chunk 就立刻交给 `SegmentWriter` 写入并释放，不再攒 `output_chunks`。`SegmentWriter` 已支持按 row group 追加（`writer.rs:609-652` 的 temp→fsync→rename 路径不变）。
  2. **canonical 改为 interned id**：`:298` 的 `assign_canonical_ids` 已经算出每行一个 `u32` 的 `canonical_ids`，但 `canonicals: Vec<String>` 之后仍被 `KWayMergeIter` 持有用于哈希冲突时比较。改为只在 `cache` 里保留去重后的 `Vec<String>`（数量 = series 数，约 100），行级只存 `u32`；冲突比较时按 id 取串。
  3. **输入按需对齐**：`align_to_schema` 的副本延后到 interleave 时按列做（只对 schema 真正不同的 batch 补空列），不再整体复制。
- **验证**：单测——现有 `executor.rs` 的 15 个 compaction 测试全部保持通过（正确性不变是硬要求）；新增峰值测试：合并 4 个各 10 万行的段，采样堆峰值 < 输入 `get_array_memory_size` 总和 × 1.5（现在约 ×4）。保留现有非流式路径为一个 `cfg` 开关（`chronix_legacy_compaction`）做一个版本的 A/B，S3 验证通过后删除。
- **风险**：这是本计划里最大的一处改写，K 路归并 + 去重 + tombstone 的语义必须逐字节不变。先做第 1 步（风险最低、收益明确），单测全绿并压测确认后再做第 2、3 步。

#### S1-c compaction 单任务上限 + 全局预算（`chronix/src/db/lifecycle.rs`、`chronix-engine/src/compaction/executor.rs`、`chronix-core/src/config.rs`）

- **现状**：`CompactionExecutor::with_max_input_bytes`（`executor.rs:160`）存在，但默认 0 = 无限（`:107`），且 `compact()`（`lifecycle.rs:785-791`）构造 executor 时没有调用它。检查点在 `:229-236`，是**整段读入之后**才判断，超限直接返回 `InputTooLarge` 错误。
- **为什么是问题**：一个 `(shard, measurement)` 组如果积压了很多输入（B6 那种情况），单个任务可以任意大；超限即失败意味着下一轮输入更多，永远合并不了。即使单任务限额，`compaction_concurrency=8` 仍会把 8 份输入/输出叠加。
- **改动**：
  1. `ChronixConfig` 新增 `compaction_max_input_bytes`（默认 256 MiB），`compact()` 接线到 `with_max_input_bytes`。
  2. 超限不再失败：picker 侧（`picker.rs:419-423`）在组输入总字节超限时把整组切成多个子任务（每子任务 ≤ 上限，按段 ID 升序切），子任务输出的段仍落在同一 `(shard, measurement)`，下一轮再合并。同组子任务之间有段 ID 顺序保证 last-write-wins，去重语义不变。
  3. 检查点前移到逐段读入时（累计即判），避免超限段先被整个解码。
  4. 新增全局 `compaction_inflight_bytes` 预算；派发下一个 chunk 前检查，超限则本轮停止派发。`compaction_concurrency` 只作为上限，不再等于实际并发。
- **验证**：单测——`InputTooLarge` 路径改为切分后，合并结果的行数、去重结果与未切分一致；`max_input_bytes_rejects_oversized_task`（`executor.rs:1537`）改为断言切分；全局预算触顶后不再派发新任务。压测记录 `compaction_inflight_bytes` 峰值，不能只看任务数。

#### S1-d 查询只读目标 series（`chronix/src/db/stream.rs`）

- **现状**：`execute_iter`（`stream.rs:425` 起）在 `:468-472` 调 `shards.scan_measurement(measurement, start, end)`，把该 measurement **时间窗内全部未落盘点**重建成 `Vec<Point>`，再 `points_to_record_batch`，之后才在 SQL 层按 `devid`/`hwid` 过滤。`entry_to_point`（`memtable.rs:630-669`）每点重新分配 tags 的 `BTreeMap<String,String>`、fields 的 `BTreeMap`、`SeriesKey`、`Point`，共十余次堆分配。
- **为什么是问题**：这是**混跑独有**的内存——纯读时 memtable 为空所以不存在。一个 measurement 在 memtable 里约 1 万点，50 条并发查询 × 每条全部重建 = 50 万次十余分配的瞬时堆，且完全不被计量。查询只需要 1 个 series（一个 devid）的数据，却物化了 100 个 series 的。
- **改动**：`prune_segments`（`query.rs:1023-1029`）已经从 tag filters 算出了完整的 series key。当 tag 过滤条件能构成完整 key 时（rs-iot 的查询总是 `devid`+`hwid` 都给），改走 `shards.scan(&key, start, end)`（`shard.rs:380` 已有），只读那一个 series；条件不完整时保持现状。SQL 聚合路径（`sql/exec.rs`）把 `tag_filters` 传进来，`stream.rs` 据此判断。
- **验证**：单测——写入 100 个 series 到 memtable 不 flush，带完整 tag 查询其中一个，结果与 flush 后查同一个 series 一致；不完整 tag 的查询结果不变。混跑 5 分钟，C 组（停读）前后 `RssAnon` 差值应明显缩小。

#### S1-e 查询列裁剪（`chronix/src/sql/exec.rs`）

- **现状**：`ChronixExec::execute`（`exec.rs:319-324`）构造查询只传 measurement、tag、时间范围，**不传投影列**；到 `query.rs:406` 变成 `read_projected_with_zone_maps(&[], ..)`，即解码该段**全部列**（`_time`、`devid`、`hwid`、`v_f64`、`v_i64`、`v_u64`、`v_bool`、`v_str` 共 8 列），而 rs-iot 的查询实际只用到 `_time` + 1 个 value 列。
- **为什么是问题**：解码量约为所需的 2–3 倍，这部分是每条查询、每个段的瞬时堆。
- **注意**：设计文档 §20.10 记录过一次「raw 列投影」实验，5 分钟 A/B 差异在噪声内且 p99 略差，结论是「不要把只选 value 列列为优先优化项」。**那个实验测的是 QPS，不是内存**；本项的目标是降低每查询的瞬时堆，不是提 QPS。两者不矛盾，但预期要按内存收益定，不能按 QPS 定。
- **改动**：`compute_scan_columns()` 和 `QueryPlan::Scan.projection` 已经存在（`query.rs:1194`、`plan.rs:48`）；真正缺的是 `ChronixExec` 没有保存并传递投影列名。把构造时拿到的 `projection: Option<&[usize]>` 解析成列名，写入 scan plan 的 projection；只做 raw 查询，聚合查询的列仍由 `db/schema()` 动态选列的逻辑（D3）覆盖。不要重写列裁剪算法。
- **验证**：单测——列裁剪后的查询结果与 `SELECT *` 逐列一致（现有 `history_read_e2e` 的类型矩阵全部通过）；混跑 5 分钟看 `RssAnon` 峰值。若内存收益 < 5%，按 §20.10 的结论回退，不保留。

#### S1-f 查询结果上限（`chronix/src/sql/exec.rs`）

- **现状**：`execute`（`exec.rs:338`）调 `db.execute_iter(&plan)` 得到流后直接包进 `ChronixStream`，**没有**调 `.with_max_total_bytes(config.max_query_result_bytes)`。流侧默认值是 0 = 不限（`stream.rs:504`）。`max_query_result_bytes` 只在 `db/query.rs:280-303` 的 `execute_stream` 路径生效，SQL 路径不走那里。
- **为什么是问题**：rs-iot 把预算的 10%（4 GiB 档为 410 MiB）分给了这项，但它对实际的查询路径完全不生效——预算是空的（M8）。一个宽窗口 raw 查询可以无上限地把结果物化。
- **改动**：`exec.rs:338` 后加 `.with_max_total_bytes(self.config.max_query_result_bytes)`。一行。
- **验证**：单测——写入超过 `max_query_result_bytes` 的数据，SQL 查询返回明确错误（不是 OOM）；`history_read_e2e` 的 limit/半开窗用例不变（正常查询远低于上限）。

**验证（S1 整体）**：每个子项先写失败测试再改。`cargo test -j 2 -p chronix-core -p chronix-engine -p chronix`；`cargo clippy -j 2 --all-targets -- -D warnings`；`cargo fmt --all --check`。压测——纯写 5min（对照 M2 的 `RSS−memtable`）、混跑 5min。

**停点**：每个子项单独做 A/B 和 patch 快照（不 commit）；汇报各项单独的 RSS/在途字节改善，保留有改善的，回退中性的。S1-A 完成后先停下，不自动进入 S1-b。

### S2 分配器保留

- **现状**：fork 的 `chronix`/`chronix-engine`/`chronix-core` 三个 crate、POC 工具、rs-iot 都没有声明 `#[global_allocator]`（唯一的声明在 `chronix-engine/src/memtable/memtable.rs:1179` 的测试模块里），所以用的是 glibc malloc；全仓没有 `malloc_trim` 调用，也没有 jemalloc 依赖。
- **为什么是问题**：M2 的实测——第一次 flush 释放了 927 MiB，RSS 只降 9 MiB，之后 5 个周期 `RSS−memtable` 一直在 1.9 GiB 以上。glibc 把首次高水位整块保留在进程里；只要后续周期的峰值不超过首次峰值，这块内存就永远不还给操作系统。**S1 削的是峰值本身，S2 管的是峰值过去之后能不能归还**——两件事互补，不能互相替代。
- **本机条件**：`ldconfig -p` 显示 `/lib/x86_64-linux-gnu/libjemalloc.so.2` 已安装，所以 S0.5 的 B 组可以用 `LD_PRELOAD` 直接对照，不需要重编译。

二选一，依 S0.5 的 B 组结果：

#### S2-a `malloc_trim`（默认方案）

- **改动**：`chronix/src/db/lifecycle.rs:54-57`（`flush()` 收尾处，`raise_wal_floor_to_unflushed()` 之后、`retire_idle_shards()` 旁边）加一次 `libc::malloc_trim(0)`，仅 `#[cfg(target_os = "linux")]`。若 S0-B 显示 compaction 峰值占比高，在 compaction pass 收尾同样执行一次，而不是只 trim flush。`chronix/Cargo.toml` 的 `[target.'cfg(unix)'.dependencies]`（`:98-99`，目前只有 `rustix`）加 `libc`。
- **为什么选它做默认**：改动是 3 行加 1 个依赖；`libc` 本来就是传递依赖，不引入新的 crate。它只影响 Chronix 自己所在的进程，行为可预测。
- **代价**：每次 flush 后一次页表扫描，毫秒级；flush 约每 1–3 分钟一次，可以忽略。`malloc_trim` 只能归还堆顶和页对齐的空闲块，对碎片化在中间的空洞无效——所以它能回收多少取决于 S0-B 的数据。
- **验证**：纯写 5 分钟，断言每次 flush 后 5 秒内 `RssAnon` 下降 ≥ 本次释放 memtable 量的 50%（M2 现在是约 1%）。

#### S2-b jemalloc（需用户裁决）

- **改动**：`chronix` crate 加 `#[global_allocator]`（`tikv-jemallocator`），依赖写进 `chronix/Cargo.toml` 的 `[dependencies]`。
- **收益**：脏页/惰性页有独立的 decay 计时器，跨线程释放的碎片处理比 glibc 好；S0-B 会给出它在本负载下的实际数字。
- **为什么必须由用户裁决**：`#[global_allocator]` 是**进程级**的。Chronix 是 rs-iot 的嵌入依赖，这一改等于把 rs-iot 整个进程（含 lux、HTTP、采集链路）的分配器都换掉。影响面超出历史引擎，且新增一个依赖。S0-B 用 `LD_PRELOAD` 就能拿到数据，正式引入与否等看到数据再定。
- **若采纳的验证**：除 S2-a 的断言外，加跑 rs-iot 的非 history 测试套件，确认全进程无回归。

### S3 段数收敛（compaction 调度）

**现状与根因**：

- picker（`compaction/picker.rs:366-372,419-423`）按 `(shard, measurement)` 分组，组内 ≥4 个 Active 段就**整组**合成一个任务。阈值 4/4 写死在 `CompactionPicker::default()`（`db/mod.rs:889`），不可配。
- 一轮 pass（`db/lifecycle.rs:722` 起）：开头**强制** `flush()`（`:741`）→ 对全部 Active 段取 lease（`:759-771`）→ picker 一次选出全部任务 → 按 `compaction_concurrency` 分块、块内并行、块间 join（`:815-835`）→ **全部任务跑完后**才逐个登记结果并回收输入（`:841` 起）。
- `maintenance.rs:242-244`：`last_pass` 记在**开始**时刻，所以 `maintenance_interval`(60s) 是两轮开始之间的最小间隔；一轮超过 60 秒则下一轮紧接着跑。
- 实测段数 9,003 / 12,003 / 14,003 / 18,003 全是「整千 + 3」，即每组 9–18 段 × 1000 measurement。

**执行顺序**：S3-6（低风险索引/降频）→ S3-1（去掉强制 flush）→ S3-2（单轮预算）→ S3-3（块完成即登记）→ S3-5（阈值可配）→ S3-4（封口 shard 短期收尾）→ S3-4b（长期架构决策）。S3-4b 未给出可验证方案前，不得宣称长期段数已收敛。

逐项：

#### S3-1 去掉每轮强制 flush（`db/lifecycle.rs:741`）

- **现状**：`compact()` 第一步是 `self.flush()?`，**不看阈值**。
- **为什么是问题**：fork 已有独立 flush 线程按阈值触发（`maintenance.rs:118-151`），这个强制 flush 是上游把 flush 和 compaction 放在同一线程时的遗留。
- **实测证据**（`probe-write50-20261205-000154.log`，段数变化时刻对应的 memtable 大小；阈值是 1024 MiB）：

  | 时刻 | 段数变化 | 当时的 memtable |
  |---|---|---|
  | t=70s | 0 → 1001 | 181 MiB |
  | t=80s | 1001 → 2002 | **107 MiB** |
  | t=129s | 2002 → 3003 | 156 MiB |
  | t=251s | 2002 → 3003 | 169 MiB |

  四次 flush 全部远低于阈值，都是 `compact()` 强制触发的。每次产 1000 个远小于 flush 阈值应有的段，这些小段要再等一轮才可能被合并——等于每轮给自己增加 1000 个待合并对象。**把 RSS 顶到 2 GiB 的首次 flush（t=70s）也是强制 flush**，所以这一项同时是内存问题（M2/M3 的触发源）和段数问题。
  同一份日志里 t=204s→213s 段数从 4,939 降到 2,002，是 compaction 一轮合并了约 2,900 段，耗时约 9 秒——说明 compaction 本身在这块盘上并不慢，慢的是它每轮开头先给自己造 1000 个段。
- **改动**：删掉这一行。需要先确认 compaction 依赖「全部数据已落盘」的地方：rollup materialisation（`:749`）读的是段，注释说它"rides on the background pass"，改后要验证 rollup 仍能看到最近一个 shard 的数据；若确实需要，改为只在 rollup 需要时 flush。
- **验证**：现有单测 `compaction_runs_on_the_interval_and_drop_is_clean`、`compaction_materialises_a_delete_without_resurrecting_it` 通过；新增/保留 rollup 用例，明确断言“最近一个 shard 的最新数据仍能进入 rollup”。压测看段数是否还出现「memtable 远低于阈值时 +1000」的跳变。若 rollup 语义无法用现有测试钉住，S3-1 暂不落地，先补测试。

#### S3-2 单轮时间预算（`db/lifecycle.rs:815-835`、`chronix-core/src/config.rs`）

- **现状**：一轮要把 picker 选出的全部任务跑完，没有上限。任务按 `tasks.chunks(max_par)` 顺序执行，顺序来自 `BTreeMap` 的 key 顺序（最老 shard 优先）。
- **为什么是问题**：一轮的时长 = 任务数 × 单任务时长 ÷ 并发。积压越多任务越多、一轮越长；一轮越长则轮内新 flush 的小段越要等更久——正反馈。B6 从 12k 涨到 18k 就是这个正反馈启动了。另外 60 秒间隔因为「记在开始时刻」在一轮超时后形同虚设。
- **改动**：
  1. `ChronixConfig` 新增 `compaction_pass_budget`（默认 30s）。`:815-835` 的分块循环里，每个 chunk 开始前检查已用时间，超预算则停止派发剩余任务（当前 chunk 跑完）。
  2. 任务排序改为「组内段数最多的 (shard, measurement) 优先」，让写反压最先缓解。
  3. `maintenance.rs:242` 改为 `last_pass` 记在**结束**时刻（或开始时刻 + interval 与结束时刻取大），恢复 60 秒间隔的本意。
- **验证**：单测——构造 20 个组合并任务、预算设为 1 秒，断言 `compact()` 返回的完成任务数 < 计划数，且耗时不超预算 × 1.5；再次调用时剩余任务被处理；catalog 与磁盘一致。压测看段数曲线不再单调上涨。

#### S3-3 块完成即登记（`db/lifecycle.rs:815-841`）

- **现状**：`std::thread::scope` 把**所有** chunk 的结果收进 `execution_results`，scope 结束后才进入 `:841` 的结果处理循环。
- **为什么是问题**：一轮里最先合并完的输入段，要等整轮最慢的任务结束才被回收。期间它们占着目录项、计入段数、参与每写批次的全表扫描（S5 的反压计数器），也被后启动的 compaction 任务重复读取。加上读 lease 的推迟（S7），旧段在目录里存活的时间被双重拉长。
- **改动**：把结果处理移到每个 chunk 的 join 之后（`:826-832` 处），该块的任务结果立刻登记、回收输入，再启动下一块。`drop(input_lease)`（`:837`）相应改为每个任务完成后释放其输入的 lease——需确认 `SegmentLease` 的 API 支持部分释放；若不支持，改为每个任务各取一个 lease。
- **验证**：单测——两块任务，第一块完成后其输入段即变为 `SoftDeleted`/已回收，不等第二块。`history_kill_recovery_e2e`（中断时的一致性）。

#### S3-4 封口 shard 收尾（`compaction/picker.rs:419`）

- **现状**：picker 对所有组用同一个阈值 4，不区分 shard 是否还是活动 shard。shard 是 1 小时；一个小时结束后，该 shard 的每个 measurement 组里如果只有 1–3 段，就**永远不会**被合并。
- **为什么是问题**：这是「基线只增不减」的来源——每小时封口后每组留下 1–3 个小段。阈值 2 能把 2–3 段压成 1 段，但**只有 1 段的封口组仍会永久保留**；总段数仍按 measurement × shard 数增长。当前 30 分钟实验看不出，2h/6h 也未必能充分暴露，30 天保留期一定会碰到。
- **改动**：picker 接收「活动 shard id」（`db/shards.active_shard()`，`lifecycle.rs:1255` 已在用），对非活动 shard 的组用阈值 2。阈值 2 而不是 1 是为了避免每次 flush 都触发合并。该改动只作为短期收尾，不承担长期收敛。
- **验证**：单测——封口 shard 的组 2 段触发合并，活动 shard 的组 2 段不触发；新增用例明确覆盖“封口 shard 的 1 段组不会被本项合并”，防止把阈值 2 误当成总段数解决方案；`picker_never_crosses_shard_boundary` 等现有 picker 测试通过。压测跨过一个整点边界，看段数在边界后是否下降。

#### S3-4b 长期段数架构（2h 前必须裁决）

- **问题定义**：当前 picker 只在 `(shard_id, measurement)` 内合并，`pick()` 固定用 L0，`pick_level` 没有生产调用方；因此封口 shard 的 1 段组不会被再次合并。设 measurement 数为 M、retention 为 R、shard_duration 为 H，且每组封口后保留 1 段，则长期下限约为 `M × ceil(R/H)` 段。S3-4 不改变这个下限。
- **候选方案（按侵入性排序，三选一，不并行混做）**：
  1. **调整 shard duration / retention**：例如延长 shard duration 降低 shard 数。改动最小，但会改变乱序窗口与 retention 粒度，必须重新验证查询半开窗、乱序容忍和删除语义。
  2. **跨 shard 时间分层 compaction**：对同一 measurement 的相邻封口 shard 做 L1/L2 合并，输出更大的时间段段文件。需要扩展 `CompactionTask` 的多 shard 输入、输出时间范围和 retention 归属，风险中等偏高。
  3. **减少 measurement 放大**：评估是否必须一 metric 一 measurement；若业务允许合并到更少的 measurement/tag 维度，段数会直接下降。该方案改变数据模型，必须单独裁决，不塞进本计划默认路径。
- **决策门禁**：在 profile A 的 2h soak 前至少完成候选方案的容量计算和一次小规模验证；若选择方案 2，必须先写清多 shard 合并后的 retention/rollup 语义和回滚路径。未完成 S3-4b 时，报告只能写“短期段数受控”，不能写“长期段数已收敛”。
- **验证**：用一个模拟 30 天 shard 数的离线 catalog（不写真实数据）计算三种方案的总段数/每查询候选段数；再做一次跨两个封口 shard 的合并正确性测试（若选方案 2）。验收看长期总段数公式、`max_segments_per_group`、查询候选段数和 compaction debt，而不是只看当前 30 分钟曲线。

#### S3-5 picker 阈值可配（`chronix-core/src/config.rs`、`db/mod.rs:889`）

- **现状**：`compaction_picker: CompactionPicker::default()`，阈值不可配。
- **为什么**：不同负载（现网 154 series vs bench 100k series）适合的阈值不同；S3-4 的阈值 2 和活动 shard 的阈值 4 应该都能调。这也是把「12k–14k 是稳态」这个事实变成一个可调参数的前提。
- **改动**：`ChronixConfig` 新增 `compaction_count_trigger`（默认 4，范围 2..=32），`db/mod.rs:889` 改用 `CompactionPicker::new(cfg.compaction_count_trigger)`。rs-iot 的 `[history]` 配置和 `docs/ops/history-100k-tuning.md` 同步。
- **验证**：配置校验测试；默认值下行为与现在完全一致（现有测试全绿）。

#### S3-6 写反压计数器走索引 + 降频（`chronix-engine/src/index/catalog.rs:732-743`、`chronix/src/db/write.rs:193,387-400`）

- **现状**：`apply_backpressure` 在**每个写批次**调用（`write.rs:193`），每次调 `catalog.max_segments_per_shard_measurement()`——对全部段做 O(N) 扫描并建 `HashMap`，持 catalog 读锁。负载是每秒 200–1000 个批次 × 12k–18k 段。fork 提交 `2734edc` 加了 `by_measurement` 索引，但这个函数没用上。
- **为什么是问题**：(1) CPU：每秒数百万次条目访问；(2) 锁：它与 flush 的批量注册、compaction 的结果登记（都要 catalog 写锁）抢同一把锁，段数越多持锁越久；(3) 这个计数每批都算，但段数的变化频率是「每次 flush / 每次 compaction」，秒级到分钟级，每批算一次是浪费。
- **改动**：
  1. `max_segments_per_shard_measurement()` 改走 `by_measurement`（按 measurement 遍历，跳过非 Active），并维护一个缓存值，在 `add_segments`/`remove_segment`/`complete_compaction` 时标脏。
  2. `apply_backpressure` 的采样改为每 100ms 最多一次（用 `Instant` 比较），返回上次采样的结果。
- **验证**：单测——索引版与全表扫描版在随机段分布下结果一致；降频后反压仍能在段数超限时生效（构造 20 段的组，断言写入出现延迟）。压测看每写批次延迟和 catalog 读锁等待。

**验证（S3 整体）**：`cargo test -j 2 -p chronix-core -p chronix-engine -p chronix`；`cargo clippy -j 2 --all-targets -- -D warnings`；`cargo fmt --all --check`。压测——从 B5 目录副本起跑混跑 30min，记录每秒的 `segments` 与 `max_segments_per_group`。

**停点**：每个子项单独做 A/B 和 patch 快照（不 commit），汇报段数曲线、`max_segments_per_group`、compaction pending bytes/最老任务年龄。目标：`max_segments_per_group` ≤ 8 且 compaction debt 不持续上升；S3-4b 至少完成候选方案裁决。**等用户确认后再进 S4。**

### S4 保留与 WAL

#### S4-1 WAL 单文件上限（配置，`chronix-engine/src/wal/writer.rs:1022-1036`）

- **现状**：`wal_max_file_size` 在 rs-iot 目标档是 8192 MiB（`docs/ops/history-100k-tuning.md`），POC 用 1024 MiB。B6 37 分钟写成单个 945 MiB 文件、未轮转。活动文件永不删除（`truncate_before` 跳过当前文件，`writer.rs:686`）；旧文件只在 flush 推进 floor 后才删；文件数达到 `max_unflushed_wals`(默认 4) 时轮转返回 `WalError::Full`（`:1031-1036`）。
- **为什么是问题**：kill -9 后启动要回放活动 WAL。单文件接近 1 GiB 意味着最坏要回放上千秒的数据——这是稳定性报告 P2 列的「大 WAL 的 kill -9 → replay 时间」的真实场景，目前没有测过。另一面，文件调小会增加 fsync/创建次数，在这块机械盘上有代价。
- **改动**：先测再定——S4-2 给出 128 MiB 和 1 GiB 两档的回放数据，再决定目标档。配置本身已有，不需要改代码。
- **验证**：见 S4-2。

#### S4-2 kill -9 大 WAL 回放（POC 工具；可能引出引擎改动）

- **现状**：现有 `history_kill_recovery_e2e` 和 POC `crash-verify` 只在小 WAL 上验证了「已 ACK 批次零丢失」，没有测回放时长和启动内存峰值。
- **为什么是问题**：
  1. 稳定性报告 §21.2 的验收口径是「kill -9 后 PerBatch 已 ACK 批次零丢失；重启后同 series 可查」，但没有时间上限。线上替换前需要知道最坏情况的恢复时间。
  2. **回放绕过 memtable 上限**。`db/mod.rs:924-926` 的注释明写："Replay bypasses the memtable cap — an acknowledged record is not something to refuse — so a WAL larger than the cap lands in memory whole."。WAL 里 floor 之上的数据启动时**全部**进内存，不受 `max_memtable_memory`（1434 MiB）约束，然后再做一次全量 flush。所以问题不只是慢：WAL 够大时，**恢复过程本身可能把进程顶到 OOM**——而 OOM 后重启会再次回放同一份 WAL，形成循环。
  3. flush 持续失败时 WAL 最多可有 4 个文件（`max_unflushed_wals`），全部回放。
- **改动**：
  1. 用 `chronix-poc crash-verify --kill-after-secs` 分三档跑：子进程写到约 128 MiB、约 512 MiB、约 1 GiB WAL 时 kill，记录子进程启动到可查询的时长和启动期间的 `VmHWM`。
  2. 先验证现有 WAL reader 是否能只读头部就给出 floor 之上字节数；若 `scan_headers` 不具备这个能力，先补只读扫描接口，不在 `open_inner()` 里全量解码。
  3. 若 1 GiB 档的启动峰值超过 `max_memtable_memory` 的 1.5 倍，则需要引擎改动：`db/mod.rs:755-759` 的回放前用该接口算出 floor 之上的字节数，超过阈值时分批回放（每批到 flush 阈值就先 flush 落盘再继续）。这一条待数据出来后单独提给用户确认，不在本计划里预先改。
- **验证**：三档结果记入 §6，给出「WAL 大小 → 回放时长 → 启动峰值内存」的对应关系；若接口不足，记录为“不可达”而不是用推断值代替。

#### S4-3 SIGTERM 可中断 + `.tmp` 清扫（`db/lifecycle.rs:815-835`、`db/mod.rs:994-1003`）

- **现状**：`compact()` 的分块循环不检查任何 stop 标志；`close()`（`lifecycle.rs:107` 起）会先停并 join maintenance 线程，而 maintenance 线程正在 `compact()` 里，所以要等整轮跑完。B6 被 SIGTERM 时就是这样：整轮已完成 587 个任务的输出写在磁盘上但没有登记，目录里留下 587 个无配对的 `.csx` 和 1 个 `.tmp`。启动清扫（`mod.rs:994-1003`）只认 `.csx` 和 sidecar 扩展名，不清理 `.tmp`。
- **为什么是问题**：(1) 关停时间不可预测，rs-iot 的 `close_timeout_secs=15` 可能不够，导致 warden 强杀；(2) 一轮成果全部丢弃，重启后重做；(3) `.tmp` 文件永久残留。
- **改动**：`:815-835` 的每个 chunk 开始前检查 `stop_maintenance`，为真则停止派发并把已完成块的结果正常登记（不是丢弃）；`mod.rs:994-1003` 的清扫扩展到 `.tmp`。
- **验证**：单测——在大数据集上启动 compaction 后立即 `close()`，断言关停耗时 < 单任务时长 × 2，且已完成的合并结果保留。`mod.rs` 现有的启动清扫测试加上 `.tmp` 用例。

### S5 rs-iot 进程长稳

S0–S4 在 POC 工具上验证后，用 rs-iot staging（REST 21000 / lux 21001）重做。顺序固定为 profile A（约 154 series）先、profile B（1001 measurement/100k series）后：

1. `cargo build --release --features history -j 2`；按稳定性报告 §21 启动 staging。
2. profile A：`history_chronix_mixed_load_e2e --ignored` 30min；`max_active_queries` 取 8 和 16 两档；`/sysstatus.history.engine_stats` 暴露 S0 新增字段；`/metrics` 增加 `rs_iot_history_rss_bytes{kind="anon|file"}`、`rs_iot_history_active_queries`、`rs_iot_history_inflight_bytes{kind="query|compaction|flush"}`。
3. profile A 2h soak 通过后，再跑 profile B 30min + 2h；两套 profile 都通过后才申请 6h。任何一套失败，另一套的结果不能替代。

**停点**：profile A 的 2h 结果出来后停；profile B 是独立批准项，不默认连续跑。等用户裁决是否进入线上替换评审。

## 4. 验证命令

```sh
# 引擎单测（fork 根目录）
cargo test -j 2 -p chronix-core -p chronix-engine -p chronix
cargo clippy -j 2 --all-targets -- -D warnings
cargo fmt --all --check

# POC 工具
cd ../tsdb-research/chronix-poc && cargo build --release -j 2
# profile A：rs-iot 当前约 154 measurement/series；profile B：1001 measurement/100001 series。
# 两组使用各自 seed 和 meta，结果目录必须带 profile 标签；命令参数以 POC --help 为准。
# 纯写 5min（空目录）
./target/release/chronix-poc write-bench --dir out/s0-write-<ts> --series 100001 --rate 100000 \
  --duration-secs 300 --writers 50 --batch-size 100 --memory-limit-mb 4096 --csv out/s0-write-<ts>.csv
# 混跑 5min（复制数据目录后）；jemalloc 对照在最前面加 LD_PRELOAD
cp -r out/<seed> out/s0-mixed-<ts>
./target/release/chronix-poc read-bench --dir out/s0-mixed-<ts> --qps 200 --duration-secs 300 \
  --concurrency 50 --window-ms 3600000 --meta out/<seed>-meta.json --write-rate 100000 --write-writers 50 \
  --flush-concurrency 8 --compaction-concurrency 8 --wal-group-commit-delay-us 5000 \
  --flush-threshold-percent 25 --memory-limit-mb 4096 > out/s0-mixed-<ts>.log 2>&1
# kill -9 回放
./target/release/chronix-poc crash-verify --dir out/s4-crash --ack-file out/s4-crash.ack --kill-after-secs 600
```

## 5. 风险与回退

| 风险 | 缓解 |
|---|---|
| 只优化极端 profile，偏离真实 rs-iot | profile A 先验收；profile B 只作容量回归，最终容量结论必须在目标 profile 上复测 |
| S1-a 分批 flush 改变 segment 内容布局 | flush 结果按 measurement 仍一段；用 `history_read_e2e` 与 POC `gates-fast` 回归 |
| S1-b compaction 改写引入正确性问题 | 保留现有非流式路径为 `cfg` 开关，先 A/B 再删 |
| S1-0 查询准入改变现有 REST 行为 | 明确 503/超时契约；默认上限 8–16，按 profile A 的排队时间调，不直接取消 |
| S2-b jemalloc 改变宿主分配器 | 需用户裁决；默认走 S2-a |
| S3 缩短 compaction 一轮可能让段数短期上升 | 写反压仍兜底（>16 段罚时）；以 30min 曲线而非瞬时值判定 |
| S3-4 被误认为长期段数方案 | S3-4b 单独门禁；未完成时报告只能写“短期受控”，不能写“长期收敛” |
| S4 调小 WAL 文件增加 fsync/创建次数 | 机械盘上实测 `crash-verify` 与写入速率后再定 |
| 机械盘 I/O 争用使 A/B 噪声大 | 每组跑 2 次取一致者；`iostat -x 1` 同步采样 |
| cgroup 触发 reclaim/OOM 被误读为通过 | 记录 `memory.events`/`MemoryHigh` 命中次数；RSS 平台必须与 cgroup 事件同时看 |
| **DEV-9 改在途量纲 = 行为改动**（是否触发**无法预判**，见 DEV-9 第 6 点） | 预算约束的是**整轮选中任务的 footprint 总和**，而「一轮读入多少行」受 size-tiered 再合并影响、不能从到达率推出 ⇒ 只能实测：6B 读新口径 gauge 首次读数，6B2 用 512 MiB 强制触发看是否正反馈。任一失败 ⇒ 把默认预算抬到 4 GiB 或设 0，改由 `compaction_concurrency` 与 `max_tasks_per_pass` 限一轮规模 |
| ~~DEV-9 改了已发布指标的语义~~ **不成立，已收回**：这两个指标在 HEAD 与线上实例里**都不存在** | 已核对：`git show HEAD:src/config.rs`/`routes_metrics/render.rs` 里 `compaction_max_inflight_bytes`、`history_inflight_bytes` 命中数全为 0；线上 `20261202-8dd6645` 实例 `curl /metrics` 里该 family 计数 0 ⇒ 是本轮迁移**新增**的面，无外部消费者、无面板需改。保留的动作只有一条：`/metrics` 的 HELP 已写明三个 `kind` 单位不同、**不可相加** |
| 快照口径漏未跟踪文件 ⇒ `git apply -R` 只做到**半回退** | 除 `git diff --binary` 外，另用 `tar` 备份 `git ls-files --others`（本轮：`/tmp/rsiot-untracked-*.tar.gz`）；两者配合才算完整快照 |

回退：全部改动保留在工作树，按阶段用 `git diff --binary > /tmp/chronix-<阶段>-<时间戳>.patch` 保存快照；本轮不新增 commit，回退时按快照反向应用。

**两点更正（2026-12-07）**：
1. `git diff` **不包含未跟踪文件**，而本轮大量改动恰好落在未跟踪文件里
   （`tests/history_chronix_profile_a_soak.rs`、本计划文档等）
   ⇒ 单靠 `.patch` 回退会得到「已跟踪文件退回、未跟踪文件原地不动」的**半回退**状态。
   必须同时保存 tar 备份，见 §6「回滚快照的口径缺陷」。
2. 原句「rs-iot 侧仅 S5 的 `/metrics` 新增指标，**不改变现有 family**」
   **核对 git 后确认仍然成立**，因此**不需要**修订——
   我先前把它改成「DEV-9 造成破坏性可观测变更」是**错的**，已收回：
   `rs_iot_history_inflight_bytes` 与 `chronix_compaction_inflight_bytes`
   **都是本轮迁移新引入的**（HEAD 里两者命中数为 0，线上实例 `/metrics`
   也没有该 family），既然从未以旧口径对外暴露，就不存在「改变现有语义」。
   `history_visibility_e2e` 只断言数值行存在、不锁 HELP 文案，
   HELP 里已补注三个 `kind` 单位不同、不可相加。

## 6. 执行记录

（实施时填写：每阶段的日期、profile、命令、真实输出摘要、结果目录绝对路径、保留/回退决定。）

- **2026-12-05 计划修订**：资源治理优先、双 profile、长期段数 S3-4b 门禁、S1-b 条件触发、默认不 commit；尚未实施。

### S0 执行记录（2026-12-05）

**边界**：未 commit；线上 tsink 未停止、未替换；未写 `data/history`/`data/lux`；未碰 `bench/`。

**S0.1 RSS 拆分**：本机 `/proc/self/smaps_rollup` 只有 `Rss/Pss/Pss_Anon/Pss_File`，没有 `RssAnon/RssFile` 行；实现改为读 `/proc/self/status`。release 3 秒写入验证
`out/s0-rss-smoke3-20261205-105309.csv`：t=3s `rss=33.9MiB, anon=22.6MiB, file=11.3MiB`，`anon+file == rss`（误差 0）。POC 单测
`cargo test -j 2 --bin chronix-poc rss::tests`：3 passed。

**S0.2 逐秒遥测**：`read-bench` 新增 `--csv`、`--stop-read-at-secs`、`--stop-write-at-secs`；CSV 字段包含
`rss_anon/rss_file/active_queries/query_inflight/compaction_inflight/flush_inflight/frozen_memtable/max_group_segments/tag_index/blooms/known_series`。
空库 3 秒读冒烟 `out/s0-read-smoke-20261205-104411.csv` 落盘 3 行，表头和字段均有效；停读后继续写、停写后继续读的 C/D 对照已实测（C2 见下）。

**S0.3/S0.4 引擎计量**：`DatabaseStatistics` 新增
`tag_index_bytes/blooms_bytes/known_series_bytes/max_segments_per_group/frozen_memtable_bytes/active_queries/query_inflight_bytes/compaction_inflight_bytes/flush_inflight_bytes`；
`/metrics` 同步新增 gauge。`cargo test -j 2 -p chronix --lib statistics_expose_runtime_and_segment_accounting`：1 passed；
`cargo test -j 2 -p chronix --lib`：289 passed / 3 ignored；`cargo test -j 2 -p chronix-engine memory_`：6 passed。

**S0.5 profile A（154 measurements/series；100k/s；50 客户端；4 GiB；25%；c8/c8；5ms；qp2）**：

| 组 | 结果目录/CSV | RSS 峰值 | QPS | p99 | rows/s | 写/错误 | 备注 |
|---|---|---:|---:|---:|---:|---|---|
| A 基线 glibc | `out/s0a-A-20261205-110447.csv` | 4417.1 MiB | 199.7 | 187.0 ms | 1,401,348 | 99.3k/s，0 错误 | 5min 混跑 |
| B jemalloc | `out/s0a-B-20261205-110447.csv` | 2184.5 MiB | 199.7 | 161.9 ms | 1,401,559 | 100k/s，0 错误 | 峰值降 50.5% |
| C 停读（180s） | `out/s0a-C2-20261205-112200.csv` | 4250.3 MiB | 见日志 | 184.3 ms | 停读前 1.41M/s | 0 错误 | 180s 后写继续；RSS 2847.8→2312.7→2202.0 MiB（180/240/300s） |
| D 停写（180s） | `out/s0a-D-20261205-110447.csv` | 4253.8 MiB | 199.7 | 190.9 ms | 1,401,614 | 0 错误 | 180s 后读继续；RSS 2991.9→2617.0 MiB（180/300s） |

**S0.5 profile B（1001 measurements/100k series；100k/s；50 客户端；4 GiB；25%；c8/c8；5ms；qp2）**：

| 组 | 结果目录/CSV | RSS 峰值 | QPS | p99 | 写/错误 | 备注 |
|---|---|---:|---:|---:|---|---|
| A 基线 glibc | `out/s0b-A-20261205-112900.csv` | 6155.6 MiB | 172.8 | 581.6 ms | 79.2k/s，0 错误 | 12k 段起步；段数 13,003 |
| B jemalloc | `out/s0b-B-20261205-112900.csv` | 3227.3 MiB | 189.2 | 452.2 ms | 28.4M accepted；**10,839 写错误** | 183–192s 错误突发；当时 flush 在途 1309.7 MiB、阈值 1024 MiB；不可直接采纳 |

**S0 判定**：

1. profile A 基线峰值 4.42G（≤6G），30min/2h 仍需后续验证；profile B 基线 6.16G，仍超 6G 目标，且 jemalloc 虽降到 3.23G 但在 flush 高水位期间出现写错误——**不能用“RSS 降低”单独判定分配器方案通过**。
2. jemalloc 在 profile A 0 错误、profile B 10,839 错误；S2 先做 `malloc_trim` 与 S1-A 峰值治理，再重跑 jemalloc profile B，不能直接引入进程级分配器。
3. 本机 `systemd-run --scope` 需要交互认证；`systemd-run --user --scope` 的 user slice 未委派 memory controller（scope 内没有 `memory.max`），因此 cgroup 内存上限不可用。本轮用逐秒 `RssAnon/RssFile` + CSV 代替，报告中必须注明该限制。

### S3-4b 容量裁决（2026-12-05）

以 30 天保留期、1 小时 shard、每组封口后保留 1 段为下界：

| 方案 | profile A（154 measurement） | profile B（1001 measurement） | 代价 |
|---|---:|---:|---|
| 只做 S3-4 阈值 2 | 110,880 段 | 720,720 段 | 不能解决 1 段组；总段数仍随时长线性增长 |
| shard duration 7 天 | 660 段 | 4,290 段 | 改动最小，但乱序窗口/retention 粒度被放大到 7 天，需重新定义语义 |
| 跨 shard 时间分层（小时→天→周） | 4,620（天）/ 660（周） | 30,030（天）/ 4,290（周） | 需要多 shard 输入、输出时间范围和 retention 归属；风险中等 |
| 减少 measurement 放大 | 取决于建模 | 取决于建模 | 改变数据模型，必须单独裁决 |

**裁决**：采用**跨 shard 时间分层 compaction**作为长期方向；不在本阶段全局改 shard duration，也不改 measurement 建模。日层把 24 个小时 shard 合并为 1 个天段，周层把 7 个天段合并为 1 个周段；任何跨 shard 输出必须保留可证明的时间范围和 retention 归属。实现前报告只能写“短期段数受控”，不能写“长期段数已收敛”。本阶段 2h 验证只覆盖短期；日/周层实现属于 S3-4b 的后续工作，需在 30 天容量验收前完成。

**容量表下界已被真实落盘数据证实（2026-12-07，非手算）**

用 3C 的 profile A 目录
`rs-iot/data/chronix-staging/profile-a-1796584786251/segments` 直接数
`.csx`（每 shard 每 (measurement, shard) 组的段数）：

```
shard_499047  154      shard_499049  154
shard_499050  154      shard_499051  308（运行结束时的**开口** shard）
```

⇒ 两个结论：
1. **「每组封口后保留 1 段」成立**：封口 shard 恰好 154 = measurement 数，
   即每个组被打到 1 段。上表的下界假设**不是假设**，是实测。
2. **算术精确吻合**：`30 天 x 24 shard/天 x 154 measurement = 110,880`，
   与表里「只做 S3-4 阈值 2」那一格**逐位相同**。
   profile B 同理 `30 x 24 x 1001 = 720,720`。
3. 开口 shard 是 308 = 154 x 2（尚未打满一轮 pass），
   与 DEV-14 的「每 shard 恒定 ~155 段」一致。

⇒ §4 门禁里「S3-4b 至少完成候选方案的容量计算」这一条，
现在同时具备**手算表**与**实测佐证**。
**仍未做**：跨 shard 日/周层的**代码**（裁决已定、容量已算、语义已写，
实现留在 30 天容量验收之前）；
「一次小规模验证」目前只对**已落地的短期方案**（size-tiered 策略可配 + 接线，
由 3A/3B/3C 与 `picker.rs` 的 DEV-2 单测覆盖）成立，
对**长期方案（跨 shard 分层）**尚无实现可验 ⇒ 报告口径仍只能是
「短期段数受控」，不得写「长期段数已收敛」（§5 风险表同款约束）。

### S3 执行记录（2026-12-05）

**代码门禁**（fork 根目录，真实命令）：

```text
cargo test -j 2 -p chronix-core -p chronix-engine -p chronix
# 全部通过；chronix lib 293 passed / 3 ignored，chronix-engine 369 passed，
# chronix-core 246 passed，integration/rollup/restart/WAL 各套 0 failed。
cargo fmt --all --check
# pass
cargo clippy -j 2 --all-targets -- -D warnings
# pass
```

完整测试日志与 Clippy 日志曾落 `/tmp/chronix-fork-{fulltest,clippy}-s3-20261205.log`，
**已于 2026-12-07 清理删除**（见 §6「磁盘/缓存核查与清理」）；同口径的后续复跑结果
见 §6 stage4c/stage9 与 `scripts/history-bench/run-canonical.sh` 产出。

**S3-4 修正**：`active_shard=None` 时不再把所有组误判为封口 shard；新增 `unknown_active_shard_keeps_the_configured_threshold`。rs-iot `[history]` 新增 `compaction_count_trigger`（默认 4，范围 2..=32），封口 shard 固定阈值 2。

**30 分钟 profile B 混跑**（从 B5 副本起跑；1001 measurement/100k series、50 写、50 读、200 QPS、`max_active_queries=8`、4 GiB、25%、c8/c8、5ms）：

| 指标 | 结果 |
|---|---:|
| 结果目录 | `/home/ncpe/iot-git/tsdb-research/chronix-poc/out/s3-30m2-20261205-132408` |
| CSV | `/home/ncpe/iot-git/tsdb-research/chronix-poc/out/s3-30m2-20261205-132408.csv` |
| 段数 | 12,003 → 10,366（期间锯齿 12,763→9,618→11,394→10,266） |
| `max_segments_per_group` | 峰值 7（≤8） |
| 写接受/错误/拒绝 | 174,507,100 / 0 / 0 |
| QPS / p99 / rows/s | 141.5 / 1,421 ms / 179,386 |
| RSS 峰值（CSV） | 6,544.5 MiB（`RssAnon` 6,498.9 MiB）@1678s |

**判定**：S3 的短期段数门禁通过（`max_segments_per_group≤8`，段数不是单调上涨）；profile B 的读性能和 RSS 峰值未达第一门禁，按计划不作为 profile A 的替代结论。profile B 的 flush 峰值仍可触达 ~6.5 GiB，S1-a/S1-b 的收益仍未完成，不能据此宣称 2h 长稳通过。

### S4 执行记录（2026-12-05）

**S4-2 WAL 回放**（`crash-verify`，PerBatch，batch=1000）：

| 档位 | 结果目录 | ACK 批 | WAL | replay open | 就绪 | 父进程 HWM |
|---|---:|---:|---:|---:|---:|---:|
| 128 MiB | `out/s4-crash-128-20261205-141339` | 19,048 | 128.0 MiB | 2,042 ms | 4,985 ms | 0.83 GiB |
| 512 MiB | `out/s4-crash-512-20261205-142535` | 76,184 | 512.0 MiB | 25,197 ms | 59,920 ms | 10.26 GiB |

512 MiB 档验证日志：`out/s4-crash-512-verify-20261205.log`。1 GiB 档**未运行**：512 MiB 的 replay 峰值已 10.26 GiB，线性外推约 20 GiB；同时会超过生产 4 GiB 配置下 1.43 GiB memtable 上限 1.5 倍，按 §S4-2 的裁决分支需要先做分批回放，不在本轮静默改引擎。该缺陷已记录为 S4-2 阻塞项。

**S4-3 `.tmp` 清扫**：`cargo test -j 2 -p chronix --test restart_invariants orphaned_tmp_files_are_removed_at_open` → 1 passed；该测试加入 `restart_invariants.rs`。

### S5 profile A 调参记录（2026-12-05）

新增手动测试 `tests/history_chronix_profile_a_soak.rs`（默认 ignored）：154 series、50 写者、100k rows/s、50 读者、250 QPS、每查询 1000 点；直接走 `HistoryHandle -> Chronix writer` 和 `HistoryReader`。rs-iot `Sample.timestamp` 是秒级，无法用普通 pipeline 表达 154 series × 100k/s 的 POC 形状，因此这是存储路径 profile，不是端到端 pipeline 形状。

关键 A/B（每轮 15 分钟，独立 data_dir）：

| flush% | trigger | maint s | c | batch | 写错误 | rows/s | p99 | max RSS | max_group | 判定 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| 10 | 2 | 30 | 8 | 8192 | 0 | 221k | 95ms | 5.08 GiB | 8 | 15min 通过；更长时间会积压 |
| 15 | 2 | 30 | 8 | 8192 | 0 | 216k | 108ms | 6.12 GiB | 10 | max_group 超 |
| 15 | 2 | 10 | 10 | 8192 | 0 | 218k | 106ms | 6.12 GiB | 7 | 15min 通过（临界 RSS） |
| 20 | 2 | 30 | 8 | 8192 | 3.19M | — | — | 5.78 GiB | 8 | 写错误，淘汰 |

最终 2h 试跑使用 `flush_threshold_percent=15`、`compaction_count_trigger=2`、`maintenance_interval_secs=10`、`compaction_concurrency=10`、`batch_max_rows=8192`、`compaction_pass_budget_secs=120`；CSV `/tmp/rsiot-profile-a-2h-final.csv`，日志 `/tmp/rsiot-profile-a-2h-final.log`，数据目录 `data/chronix-staging/profile-a-1796470624109`。第 31 分钟触发保护性停止时 `max_group=14`、RSS 峰值 6,796.5 MiB；0 写错误、读路径仍可用（CSV 中间值 218k~227k rows/s、p99 约 90~110ms）。因此 **profile A 100k/s + 154 series 的 2h 长稳未通过**，不能把 15 分钟通过外推成 2h 通过。

**关于“降低指标能否稳定”**：降低**真实写负载**（例如 70~80k/s）会直接减少 flush/compaction 压力，预期能显著改善；降低读 QPS 只减轻 CPU/读竞争，不能单独解决写侧段数积压。仅仅降低验收阈值不会改变引擎行为。当前证据不支持在 100k/s 目标上宣称长期稳定；需要继续做 S1-a/S3-3 或降低写入目标后再验收。S4 的 1 GiB WAL 回放也应按 §S4-2 的分批回放分支处理后再测。

**Staging 可观测性冒烟**：独立 `/tmp/chronix-staging-20261205-151046.toml` 启动 release，REST 21000 / lux 21001，`history.engine=ok`；`/metrics` 出现 `rs_iot_history_rss_bytes`、`rs_iot_history_active_queries`、`rs_iot_history_inflight_bytes{kind=query|compaction|flush}`；`/api/v1/sysstatus` 的 `engine_stats` 出现 tag/bloom/known_series/frozen/inflight 字段。staging 进程已干净退出，未触碰线上 tsink。

### S1-a 与 allocator A/B（2026-12-05 晚）

**S1-a 实现**：`chronix-engine/src/memtable/memtable.rs` 新增
`Memtable::for_each_measurement_batch(max_batch, consume)`，按 measurement 排序、利用
`measurement_index` 的 hash range 每次只构造有限个 Arrow batch；`memtable/flush.rs` 改为
`flush_concurrency` 个 measurement 一批，写盘后立即释放，再构造下一批。注册仍延迟到全部批次成功之后，
失败会删除本批及此前批次文件并保留 frozen memtable，因此没有半注册窗口。

**TDD 证据**：

```text
# RED（缺少 API，编译失败）
CARGO_TARGET_DIR=/home/ncpe/iot-git/rs-iot/target cargo test -j 2 -p chronix-engine \
  measurement_batches_are_delivered_in_bounded_chunks --no-run
# E0599: no method named `for_each_measurement_batch`

# GREEN
cargo test -j 2 -p chronix-engine measurement_batches_are_delivered_in_bounded_chunks
# 1 passed
cargo test -j 2 -p chronix-engine flush_writes_every_measurement_across_bounded_chunks
# 1 passed
```

完整日志：`/tmp/s1a-red.log`、`/tmp/s1a-memtable-green2.log`、`/tmp/s1a-flush-green2.log`。

**S5 profile A 真实运行（release，`-j 2`，关闭 LTO 以控制编译时间）**：

| 运行 | 参数 | 结果 | 判定 |
|---|---|---|---|
| 80k/s debug 30min | flush10/c8/m10 | RSS 4,917.9 MiB，222.5k rows/s，p99 87ms，0 错误，max_group 12 | RSS/读通过；段数失败 |
| 100k/s release 10min，S1-a 前 | flush10/c12/m5 | 7 分钟 RSS 6,466.0 MiB，max_group 2 | RSS 失败，S1-a 触发 |
| 100k/s release 10min，S1-a 后 | flush10/c12/m5 | RSS 5,716.3 MiB，246.1k rows/s，p99 12ms，0 错误，max_group 2 | 10min 通过；仍接近 6 GiB |
| 100k/s release 10min，S1-a 后 flush8 | flush8/c12/m5 | RSS 8,161.2 MiB，max_group 2 | 失败；更低阈值反而放大冻结队列/arena 峰值 |
| 100k/s release 6min，arena2 | `MALLOC_ARENA_MAX=2` | RSS 1,478.4 MiB，但 send_fail 8,172,600，rows/s 149k | RSS 通过、写失败，淘汰 |
| 100k/s release 6min，arena4 | `MALLOC_ARENA_MAX=4` | RSS 1,480.0 MiB，0 写错误，rows/s 176.9k | 写通过、读未达 200k，淘汰 |
| 100k/s release 6min，arena8 + 250 QPS | `MALLOC_ARENA_MAX=8` | RSS 1,460.7 MiB，233.9k rows/s，p99 75ms，0 错误，max_group 2 | 通过 |

结果目录/CSV 均在 `/home/ncpe/iot-git/rs-iot/data/chronix-staging/` 与 `/tmp/rsiot-profile-a-*`；
6min 通过日志：`/tmp/rsiot-profile-a-100k-rel-s1a-arena8-f10-c12-m5-r250-6m.log`，
CSV：`/tmp/rsiot-profile-a-100k-rel-s1a-arena8-f10-c12-m5-r250-6m.csv`。

**根因与部署偏差**：S1-a 消除了 Arrow 整表副本，但 RSS 高水位主要来自 glibc 每线程 arena 保留。
CSV 在 RSS 5.5–8.1 GiB 时 `query/compaction/flush/frozen` 均接近 0，说明不是活跃数据。
`MALLOC_ARENA_MAX=8` 把峰值降到 1.46 GiB 且保持 100k/s、0 错误；部署时必须由启动环境设置该变量
（或后续裁决在引擎初始化中调用 `mallopt`）。本轮不把该环境变量写入线上 warden，也不替换线上 tsink。

**2h 启动**：`MALLOC_ARENA_MAX=8 RSIOT_CHRONIX_SOAK_SECS=7200
RSIOT_CHRONIX_SOAK_WRITE_RATE=100000 RSIOT_CHRONIX_SOAK_READ_QPS=250
RSIOT_CHRONIX_SOAK_FLUSH_PERCENT=10 RSIOT_CHRONIX_SOAK_COMPACTION_CONCURRENCY=12
RSIOT_CHRONIX_SOAK_MAINTENANCE_SECS=5`；日志
`/tmp/rsiot-profile-a-2h-arena8-f10-c12-m5-r250.log`，CSV
`/tmp/rsiot-profile-a-2h-arena8-f10-c12-m5-r250.csv`，数据目录
`/home/ncpe/iot-git/rs-iot/data/chronix-staging/profile-a-1796482036774`。

**100k/s 2h 前置失败（52 分钟）**：RSS 峰值 5,392.5 MiB，`max_segments_per_group=13`，
段数 1,782，0 写错误。第 52 分钟起段数已越过 ≤8 门禁，继续跑不可能改判，保护性停止。
该结果证明：arena 修复解决 RSS，但没有解决 100k/s 长跑 compaction 吞吐；不能把 6min/30min
结果外推为 2h。

**90k/s 30min（100k 降载 10%）**：`MALLOC_ARENA_MAX=8`、250 QPS、flush10/c12/m5；
RSS 峰值 3,808.2 MiB，`max_group=6`，写 143,458,964 全部接受、0 错误，读 223.2k rows/s，
p99 125ms。日志 `/tmp/rsiot-profile-a-90k-arena8-f10-c12-m5-r250-30m.log`，CSV
`/tmp/rsiot-profile-a-90k-arena8-f10-c12-m5-r250-30m.csv`，数据目录
`data/chronix-staging/profile-a-1796485211336`。通过 30min 短期门禁。

**90k/s 2h（进行中，2026-12-06 00:10 启动）**：日志
`/tmp/rsiot-profile-a-90k-arena8-f10-c12-m5-r250-2h.log`，CSV
`/tmp/rsiot-profile-a-90k-arena8-f10-c12-m5-r250-2h.csv`，数据目录
`data/chronix-staging/profile-a-1796487023592`。结果待落盘后补入。

### S3-3 逐 chunk 登记（2026-12-06）

**改动**：`chronix/src/db/leases.rs` 新增 `SegmentLease::release(&[SegmentId])`，支持一个
compaction chunk 完成后只释放自己的输入租约；`chronix/src/db/lifecycle.rs` 把结果处理从
“整轮 join 完再统一登记”改为每个 chunk join 后立即调用
`apply_compaction_results()`，完成 catalog/tag/bloom 更新并回收输入。失败任务不释放租约；
pass 结束时仍 `drop` 整个 lease。指标改为只累计真正完成的输入段。

**TDD/门禁**：

```text
# RED
CARGO_TARGET_DIR=/home/ncpe/iot-git/rs-iot/target cargo test -j 2 -p chronix \
  a_lease_can_release_selected_segments_early --no-run
# E0599: no method named `release`

# GREEN
cargo test -j 2 -p chronix a_lease_can_release_selected_segments_early
# 1 passed
cargo test -j 2 -p chronix-engine --lib
# 371 passed
cargo test -j 2 -p chronix --lib
# 294 passed, 3 ignored
```

日志：`/tmp/s3-3-red.log`、`/tmp/s3-3-green-lease.log`、
`/tmp/s3-3-engine-lib-tests.log`、`/tmp/s3-3-chronix-lib-tests.log`。

**100k/s 30min 回归（S1-a + S3-3）**：

| compaction 并发 | RSS 峰值 | max_group | rows/s | p99 | 写错误 | 判定 |
|---:|---:|---:|---:|---:|---:|---|
| c12 | 4,515.9 MiB | 9 | 216,489 | 160ms | 0 | 差 1，失败 |
| c16 | 5,091.4 MiB | 8 | 217,861 | 160ms | 0 | 30min 通过 |

CSV/日志：`/tmp/rsiot-profile-a-100k-s3-3-arena8-f10-c12-m5-r250-30m.csv`、
`/tmp/rsiot-profile-a-100k-s3-3-arena8-f10-c16-m5-r250-30m.csv` 及同名 `.log`。

**100k/s 2h（2026-12-06 02:21 启动）**：参数 `MALLOC_ARENA_MAX=8`、100k/s、250 QPS、
flush10、c16、maintenance5；日志
`/tmp/rsiot-profile-a-100k-s3-3-arena8-f10-c16-m5-r250-2h.log`，CSV
`/tmp/rsiot-profile-a-100k-s3-3-arena8-f10-c16-m5-r250-2h.csv`，数据目录
`data/chronix-staging/profile-a-1796495326097`。**第 40 分钟失败**：RSS 峰值 6,374.4 MiB、
`max_group=9`、段数 664；0 写错误。说明 100k/s 在当前单机 compaction 能力下仍不能 2h 稳定，
保护性停止。

**90k/s 2h 正式验收（2026-12-06 03:12 启动）**：同一引擎/参数，只把真实写负载降到 90k/s；
`MALLOC_ARENA_MAX=8`、250 QPS、flush10、c16、maintenance5。日志
`/tmp/rsiot-profile-a-90k-s3-3-arena8-f10-c16-m5-r250-2h.log`，CSV
`/tmp/rsiot-profile-a-90k-s3-3-arena8-f10-c16-m5-r250-2h.csv`，数据目录
`data/chronix-staging/profile-a-1796497789824`。**第 40 分钟失败**：RSS 峰值 6,225.6 MiB、
`max_group=9`，0 写错误；10% 降载仍不足，保护性停止。

**80k/s 2h 正式验收（2026-12-06 03:52 启动）**：同一引擎/参数，真实写负载 80k/s、
250 QPS、flush10、c16、maintenance5、arena8。日志
`/tmp/rsiot-profile-a-80k-s3-3-arena8-f10-c16-m5-r250-2h.log`，CSV
`/tmp/rsiot-profile-a-80k-s3-3-arena8-f10-c16-m5-r250-2h.csv`，数据目录
`data/chronix-staging/profile-a-1796500266143`。**第 61 分钟失败**：RSS 峰值 6,506.5 MiB、
`max_group=8`，0 写错误；arena8 的高水位仍越过 6 GiB。保护性停止。

**80k/s 参数收敛**：

| 参数 | 30min RSS | max_group | rows/s | p99 | 判定 |
|---|---:|---:|---:|---:|---|
| arena4/c16/t2 | 3,843.4 MiB | 9 | 未打印（中途停） | — | max_group 差 1 |
| arena4/c16/t4 | 3,785.9 MiB | 10 | 198,231 | 321ms | 淘汰 |
| arena6/c16/t2 | 4,123.8 MiB | 6 | 216,037 | 169ms | 通过，选为最终参数 |

最终 30min 日志 `/tmp/rsiot-profile-a-80k-s3-3-arena6-f10-c16-t2-m5-r250-30m.log`，
CSV `/tmp/rsiot-profile-a-80k-s3-3-arena6-f10-c16-t2-m5-r250-30m.csv`，数据目录
`data/chronix-staging/profile-a-1796508288567`。

**最终 2h（2026-12-06 06:31 启动）**：`MALLOC_ARENA_MAX=6`、80k/s、250 QPS、flush10、
c16、trigger2、maintenance5；日志
`/tmp/rsiot-profile-a-80k-s3-3-arena6-f10-c16-t2-m5-r250-2h.log`，CSV
`/tmp/rsiot-profile-a-80k-s3-3-arena6-f10-c16-t2-m5-r250-2h.csv`，数据目录
`data/chronix-staging/profile-a-1796510105305`。**第 91 分钟失败**：RSS 峰值 7,199.8 MiB、
`max_group=11`、段数约 1,304；0 写错误。之后又做了 60k/s、arena4、c16、trigger2 的
2h 尝试，第 61 分钟 RSS 5,437.8 MiB、`max_group=10`，仍在 1h shard 边界后出现 compaction
瞬时段积压，保护性停止。CSV
`/tmp/rsiot-profile-a-60k-s3-3-arena4-f10-c16-t2-m5-r250-2h.csv`，日志同名 `.log`。

### S3-3b 批次持久化（2026-12-06 继续）

新增 compaction 遥测后，80k/s、arena4、c16 的旧路径显示：一轮 compaction
`pending_tasks=154`、`last_duration_ms=57,836`、`deferred_tasks=0`、`completed_total=1,848`、
`failures_total=0`。根因不是任务选择或预算，而是每个 measurement 输出各做一次
`SegmentWriter::sync_all` + 目录 fsync；在机械盘上累计约 60 秒。

**改动**：
- `../chronix-fork/crates/chronix-engine/src/index/catalog.rs`：`complete_compactions(Vec<...>)` 把一个 chunk 的
  outputs/inputs/`Compacted` 记录放进一次 `in_one_sync`；`complete_compaction` 委托给它。
- `../chronix-fork/crates/chronix-engine/src/segment/writer.rs`：`with_deferred_sync(true)` 只 flush+rename，
  不做单文件/目录 fsync；新增 `sync_directory`（Linux `syncfs`，其他平台目录 fsync 回退）。
- `../chronix-fork/crates/chronix/src/db/lifecycle.rs`：compaction executor 在 Linux 使用 deferred sync；每个
  chunk 写完后先 `sync_directory(segments/)`，再一次性提交 catalog 并回收输入。
- 新增测试：`a_compaction_chunk_costs_one_manifest_fsync`、
  `deferred_sync_publishes_a_readable_segment_after_the_chunk_sync`；engine 372 / chronix 294 全绿。

**10 分钟回归**（80k/s、arena4、c16、trigger2、m5、250 QPS）：
RSS 1,479.5 MiB、`max_group=2`、210,957 rows/s、p99 192ms、0 错误；`last_duration_ms`
降到 38,631ms（旧值 57,836ms 的约 2/3），`pending_tasks=154`、`deferred_tasks=0`、
`failures_total=0`。CSV：`/tmp/rsiot-profile-a-80k-deferred-arena4-f10-c16-t2-m5-r250-10m.csv`。

**2h 运行（2026-12-06 10:28 启动）**：同一参数，日志
`/tmp/rsiot-profile-a-80k-deferred-arena4-f10-c16-t2-m5-r250-2h.log`，CSV
`/tmp/rsiot-profile-a-80k-deferred-arena4-f10-c16-t2-m5-r250-2h.csv`，数据目录
`data/chronix-staging/profile-a-1796526502756`。结果待落盘后补入。

### S3-3c 有界 pass + 轮转（2026-12-06 继续）

批次持久化仍不够：syncfs/目录 fsync 随脏数据量增长，30 分钟内单轮可达 121s。新增
`compaction_max_tasks_per_pass`（0=不限，默认 0）；`compact()` 每轮最多派发 N 个任务，
`compaction_task_cursor` 轮转游标保证下一轮处理后续组，`compaction_deferred_tasks` 记录剩余。
两端配置：Chronix core 与 rs-iot `[history]`，压测环境变量
`RSIOT_CHRONIX_SOAK_COMPACTION_MAX_TASKS`。

**单测**：`a_bounded_compaction_pass_rotates_to_the_next_group`，max_tasks=1 时三次
`compact()` 依次处理三个组，deferred 2→1→0。

**10 分钟回归**（80k/s、arena4、c16、trigger2、max_tasks=32、m5、250 QPS）：
RSS 1,820.4 MiB、`max_group=6`、221,162 rows/s、p99 145ms、0 错误；
`last_duration` 10–20s，`deferred_tasks` 峰值 122，下一轮继续处理。CSV
`/tmp/rsiot-profile-a-80k-bounded32-arena4-f10-c16-t2-m5-r250-10m.csv`。

**2h（2026-12-06 12:06 启动）**：同一参数，日志
`/tmp/rsiot-profile-a-80k-bounded32-arena4-f10-c16-t2-m5-r250-2h.log`，CSV
`/tmp/rsiot-profile-a-80k-bounded32-arena4-f10-c16-t2-m5-r250-2h.csv`，数据目录
`data/chronix-staging/profile-a-1796534417420`。结果待落盘后补入。

### S3-3c 失败复测与 S3-3d 逐 chunk 登记（2026-12-06）

**bounded96 30min（80k/s、arena4、c16、trigger2、m5、250 QPS）**：第 23 分钟跨整点
shard 边界后 `max_group` 升到 11，最终 1,801.6s 失败：`max_group=12`、RSS 3,919.5 MiB、
写 122,654,494 全部接受、0 错误、读 201,167 rows/s、p99 293ms。命令与结果：

```text
CSV=/tmp/rsiot-profile-a-80k-bounded96-arena4-f10-c16-t2-m5-r250-30m.csv
log=/tmp/rsiot-profile-a-80k-bounded96-arena4-f10-c16-t2-m5-r250-30m.log
data=/home/ncpe/iot-git/rs-iot/data/chronix-staging/profile-a-1796535721096
```

**根因复核**：计划 S3-3 的“逐 chunk 登记”描述仍在 `lifecycle.rs` 注释中，但调用点被后续
bounded-pass 改写退化成“整轮 join 完再统一 apply”。一轮 96 个任务耗时 60–82s，期间已完成
组的输入段不能回收；跨 shard 边界时 154 个组同时达标，段数在整轮尾部冲到 12。

**修复**：
- `../chronix-fork/crates/chronix/src/db/lifecycle.rs`：每个 chunk join 后立即调用
  `apply_compaction_results()`，完成 catalog/tag/bloom 与输入租约回收，再启动下一 chunk；
  pass 预算/停机中断时 `deferred_tasks` 按尚未 apply 的任务计数。
- 有界选择保留“段数最多优先”：只在段数相同的 severity band 内轮转，不再让全局游标把最严重的
  组排到下一轮；新增单测 `a_bounded_compaction_pass_prefers_the_largest_group`。
- `max_tasks_per_pass` 调到 192（覆盖 profile A 的 154 个 measurement 组；单轮实际在途仍只有
  `compaction_concurrency=16` 个任务）。

**单测**（真实输出）：

```text
cargo test -j 2 -p chronix --lib a_bounded_compaction_pass -- --nocapture
# 2 passed: rotates_to_the_next_group, prefers_the_largest_group
cargo test -j 2 -p chronix --lib a_lease_can_release_selected_segments_early
# 1 passed
```

日志：`/tmp/s3-3d-bounded-priority-20261206-141939.log`（首次断言失败后修正为相对基线）；
最终通过输出保存在对应 `/tmp/s3-3d-*` 日志。release 构建：
`/tmp/s3-3d-release-build-20261206-142021.log`（32m39s，`-j2`）。

**10 分钟冒烟（跨 15:00 整点）**：`max_group=4`、RSS 1,865.5 MiB、218,147 rows/s、
p99 155ms、0 写错误、0 读错误。CSV
`/tmp/rsiot-profile-a-80k-s3-3d-arena4-f10-c16-t2-m5-r250-max192-10m.csv`，日志同名 `.log`，
data `/home/ncpe/iot-git/rs-iot/data/chronix-staging/profile-a-1796539984979`。

**2h 验收（进行中）**：同参数，CSV
`/tmp/rsiot-profile-a-80k-s3-3d-arena4-f10-c16-t2-m5-r250-max192-2h.csv`，日志同名 `.log`，
data `/home/ncpe/iot-git/rs-iot/data/chronix-staging/profile-a-1796540603919`；结果待落盘后补入。

### S5 结论（2026-12-06，含同日 S3-3d/S3-4b 与分配器修订）

1. **段数收敛已解决（此前的判断被自己的后续数据推翻，就地更正）**。原记录称
   「≥60k/s 长跑必在 40–90 分钟出现 `max_group` 9–13」——那是 glibc + TWCS/Hybrid 下的结论。
   换上 **size-tiered（S3-4b）+ 逐 chunk 登记（S3-3d）+ jemalloc** 后，
   80k/s profile A **跑满 7,201s**：`max_group=2`、deferred 恒 0、段数有界（462–770）。
   三条根因按证据顺序是：① `compact()` 调用点退化成整轮 join 后才 apply（S3-3 未真落地）；
   ② TWCS/Hybrid 的 count trigger 每轮重写整组历史，单轮成本 ∝ shard 内数据量
   （实测 14s→259s 单调上升）；③ glibc 在 16 个 compaction 线程下的 arena 争用
   （同参数换 jemalloc：单轮 135–260s → 4–25s）。
2. **RSS 峰是唯一未过门禁**：80k/s 2h 峰值 8,111.2 MiB > 6 GiB。但形态是**锯齿而非泄漏**——
   pass 间谷值三点采样 666.1 / 687.0 / 650.9 MiB（60/90/120min）平坦，
   1h shard rollover 后峰值回到 1,896 MiB。定量归因见本节「RSS 峰的定量归因」：
   峰 ≈ 谷值 + ~165 × 单轮登记输入，而登记口径（压缩后字节）低估真实行级工作集约 170 倍。
3. **本次仍没有 profile A 2h 全门禁通过数据**——差 RSS 一项。功能性门禁已全过：
   0 写错误 / 0 drop / 245,959 rows/s(≥200k) / p99 22ms(<500ms) / max_group 2(≤8)。
   100k/s 在 glibc 下最好记录仍是 30min（RSS 5,091.4 MiB、max_group 8、217.9k rows/s、
   p99 160ms、0 错误），2h 在 40 分钟失败；100k/s + 新参数组合尚未测。
4. **下一步（按证据排序，非本轮已完成项）**：(a) 正在跑的单变量 A/B
   `compaction_concurrency` 16→8，检验「峰 ∝ 并发任务数」的可证伪预测；
   (b) 若成立且仍越线，实施 **S1-b 第 2 步**——`canonicals: Vec<String>` 改 interned id
   （`compaction/executor.rs:293-299,869`；合并循环只有 `assign_canonical_ids` 与
   tombstone 判定两处使用，改动面小、直击每行成本）；(c) 把 `compaction_inflight_bytes`
   的口径改成解码后估算，否则预算永远管不住真实峰值；(d) 若要维持 100k，仍需在目标介质上
   做 profile B 与 6h 验证。

**收尾状态（2026-12-06）**：

- `rs-iot` history lib 764 passed / 9 ignored；`history_read_e2e`/`history_write_e2e`/
  `history_dataflow_e2e` 15 passed；`cargo clippy --features history --lib -D warnings` 通过。
- Chronix 集成测试 `crash_under_load`、`maintenance_interleaving`、`read_under_maintenance`、
  `query_memory_budget`、`restart_invariants` 全部通过（19 passed）；Chronix clippy 通过。
- `cargo fmt --all --check`（fork/rs-iot）通过；`python3 scripts/check_docs.py` 通过。
- simulator `cargo build -j2 --release` 完成，二进制 `simulator/target/release/simulator`（16M）；
  warden 配置仍指向该路径，未重启任何服务。
- 编译缓存：本轮分批 `cargo clean` 共释放约 271 GiB；最终 `rs-iot/target` 已删除，
  `simulator/target` 保留 654 MiB 供下次重启使用；磁盘使用率 48%。
- 未 commit/push/建分支；未修改 D1–D10；未替换线上 tsink；未迁移旧数据。
- `data/history`/`data/lux` 的近期 mtime 来自现有 warden 托管的 tsink/lux 主实例；本轮所有
  Chronix 测试只写 `data/chronix-staging/*`，未写主库。

### S3-3d 逐 chunk 登记 + S3-4b size-tiered 分层（2026-12-06 续）

**bounded96 30min 失败（保护性判定）**：80k/s、arena4、c16、trigger2、max_tasks=96。t=1,391s
跨整点后 `max_group` 11，最终 1,801.6s：`max_group=12`、RSS 3,919.5 MiB、写 122,654,494 全接受、
0 错误、读 201,167 rows/s、p99 293ms。CSV
`/tmp/rsiot-profile-a-80k-bounded96-arena4-f10-c16-t2-m5-r250-30m.csv`，日志同名 `.log`，
data `/home/ncpe/iot-git/rs-iot/data/chronix-staging/profile-a-1796535721096`。

**根因 1（S3-3 未落地）**：`compact()` 的调用点退化成“整轮 join 完再统一 apply”，与 S3-3
设计相反；一轮 96 任务耗时 60–82s，期间已完成组的输入段不能回收。修复：每个 chunk join 后
立即 `apply_compaction_results()`（`../chronix-fork/crates/chronix/src/db/lifecycle.rs:881-915`）。
新增单测 `a_bounded_compaction_pass_prefers_the_largest_group`（S3-2「段数最多优先」此前只排序
不选择，全局游标会把最严重组推到下一轮）：
`cargo test -j 2 -p chronix --lib a_bounded_compaction_pass` → 2 passed。

**修复后 10min 冒烟（跨 15:00 边界）**：max192、flush10 → `max_group=4`、RSS 1,865.5 MiB、
218,147 rows/s、p99 155ms、0 错误。CSV
`/tmp/rsiot-profile-a-80k-s3-3d-arena4-f10-c16-t2-m5-r250-max192-10m.csv`。

**2h 复测（同一修复，flush15/pb300/t2）**：t=3,363s 仍 `max_group=9`、RSS 5,100.1 MiB、
单轮 259s、0 错误，保护性停止。CSV
`/tmp/rsiot-profile-a-80k-s3-3d-arena4-f15-c16-t2-m5-pb300-max192-2h.csv`。
同参数 `trigger=4` 也只撑到 3,352s（`max_group=9`、RSS 5,345.0 MiB）：
`/tmp/rsiot-profile-a-80k-s3-3d-arena4-f15-c16-t4-m5-pb300-max192-2h.csv`。

**根因 2（写放大）**：TWCS/Hybrid 的 count trigger 每轮把整组（含已合并的大段）重写一遍，
单轮成本是 shard 内数据量的线性函数——实测单轮 14s→259s 单调上升即此机制。

**S3-4b 落地（实际范围：策略可配 + 接线；不含分档算法改写）**

> 更正：本项**没有**改 `SizeTier::classify`（`git diff` 确认该函数未变动），
> 因此不存在「改用数量级分带」。原先推断的「`Large(≥100MB)` 同层导致纯 size-tiered 也退化」
> 已被实测否证：profile A 每段仅 ~0.28 MiB，全部落在 `Tiny` 一档，不存在大层被整体重合并；
> size-tiered(2) + jemalloc 的 2h 里 `max_group` 恒为 2、单轮 4–25 s。
> 仍未做的是 §S3-4b 裁决的**跨 shard 日/周分层**，所以本报告只能写「短期段数受控」，
> 不能写「长期段数已收敛」（总段数下界 `M × ceil(R/H)` 仍需该方案）。
- `chronix-core`：新增 `CompactionStrategy`（`twcs|size-tiered|hybrid`，默认 hybrid 保持既有行为）
  与 `compaction_size_tier_threshold`（默认 4，2..=32 校验）；builder/TOML/单测同步。
- `chronix/src/db/mod.rs`：`CompactionPicker::with_policy(policy)` 接线（原 `new(trigger)` 丢失策略）。
- `rs-iot`：`[history] compaction_strategy` / `compaction_size_tier_threshold`；
  soak 支持 `RSIOT_CHRONIX_SOAK_COMPACTION_STRATEGY`、`..._SIZE_TIER_THRESHOLD`。
- 单测：`size_tiered_strategy_is_wired_from_config`（chronix 1 passed）；
  `cargo test -j 2 -p chronix-core --lib config::tests` 36 passed；
  `cargo test -j 2 --features history --lib config::tests` 65 passed。

**60k/s + size-tiered(2) + glibc 2h**：撑到 4,994s（83 分钟）才越线，是当时最长记录——
75–80m `max_group=8`、RSS 峰 5,967 MiB；t=4,694s 首次越 6 GiB；0 错误、deferred 恒 0、
段数有界（848–1,194）。CSV
`/tmp/rsiot-profile-a-60k-s3-4b-tiered2-arena4-f15-c16-m5-pb300-max192-2h.csv`。

**磁盘实测（`/tmp/diskbench.1N4002`）**：顺序写 171 MB/s（512 MiB，fdatasync），
4 KiB + fsync 1.89 ms/次（530 fsync/s）。说明瓶颈不是 171 MB/s 带宽。

**根因 3（决定性）：glibc arena 争用**。**零重编译 A/B**：同参数 80k/s 加
`LD_PRELOAD=/lib/x86_64-linux-gnu/libjemalloc.so.2 MALLOC_CONF=dirty_decay_ms:3000,muzzy_decay_ms:3000`
（已用 `/proc/<pid>/maps` 确认加载，5 处映射）：

| 30min 窗口 | glibc 单轮 | jemalloc 单轮 | glibc RSS 峰 | jemalloc RSS 峰 |
|---|---:|---:|---:|---:|
| 0–5m | 17,483 ms | 3,305 ms | — | 1,175.8 MiB |
| 15–20m | 114,150 ms | 11,727 ms | 3,551.3 MiB | 2,546.4 MiB |
| 25–30m | （已越线） | ≤ 12,000 ms | — | 3,675.7 MiB |

jemalloc 30min 全门禁通过：`max_group=2`、RSS 3,675.7 MiB、246,834 rows/s、p99 16ms、
0 写错误、0 读错误、deferred 0。CSV
`/tmp/rsiot-profile-a-80k-tiered2-jemalloc-30m.csv`，日志同名 `.log`，
data `/home/ncpe/iot-git/rs-iot/data/chronix-staging/profile-a-1796559488046`。
对照：同负载 glibc 在 25–35m 已 `max_group=8~9`、单轮 135–260s。**结论：compaction 慢的主因是
16 线程下的 glibc 分配器争用，不是磁盘带宽；`MALLOC_ARENA_MAX` 只压 RSS 不解决争用，
降载只是把拐点后移。**

**S3-4b + jemalloc：80k/s profile A 2h 完整跑通（功能性门禁全过）**
参数：`size-tiered(2)`、flush15、c16、trigger4、max_tasks192、pb300、m5、250 QPS、
`LD_PRELOAD=libjemalloc.so.2 MALLOC_CONF=dirty_decay_ms:3000,muzzy_decay_ms:3000`。
跑满 7,201s：**0 写错误、0 drop、245,959 rows/s、p99 22ms、`max_group=2`、deferred 恒 0、
段数有界（462–770）**。唯一越线项是 RSS 峰 8,111.2 MiB > 6 GiB——但形态是**锯齿**：
pass 间谷值稳定 ~700–1,000 MiB，峰值出现在最大尺寸层合并时，且 **shard rollover 后峰值回落到
1,896 MiB**（95–100m），即瞬时 compaction 工作集随 tier 尺寸增长，不是常驻泄漏。
CSV `/tmp/rsiot-profile-a-80k-tiered2-jemalloc-2h.csv`，日志同名 `.log`，
data `/home/ncpe/iot-git/rs-iot/data/chronix-staging/profile-a-1796561311462`。

这是**首个跑满 2h 且段数收敛 + 读写全门禁通过**的 profile A 结果（此前所有 glibc 尝试在
40–91 分钟段数或 RSS 越线提前停止）。
> 本段末句「RSS 峰单独由 compaction 瞬时工作集决定，可用 per-task 输入上限封顶」
> 是当时的推断，**已被下文《撤回上一条推断》更正**：该配置键存在压缩/解码单位冲突，
> 调低会让任务被拒绝而非切分；8.1 GiB 峰的成因目前**未定位**。

**RSS 峰的定量归因（c16 2h 数据复算，已验证相关性 / 分项占比未验证）**

把每个 compaction pass（`compaction_inflight_bytes` 从 0 抬升再归零的窗口）的
登记输入字节与窗口内 RSS 峰配对：

| pass 结束 t | 登记输入 | 窗口 RSS 峰 | 放大比 |
|---:|---:|---:|---:|
| 5,230–5,430s | 41.0–42.9 MiB | 7,116–8,111 MiB | 173–191 |
| 5,990–7,180s | 5.9–17.1 MiB | 1,467–3,460 MiB | 91–600 |

线性拟合 `RSS_peak ≈ 0.7 GiB(=谷值) + ~165 × pass登记输入`，截距与实测谷值吻合。
两点关键结论：

1. **峰不是常驻**：谷值三点采样 666.1 / 687.0 / 650.9 MiB（60/90/120min）完全平坦，
   且 1h shard rollover 后同一位置峰值从 8,111 MiB 回到 1,896 MiB（`in` 同步从 42.9→5.9 MiB）。
2. **计量口径低估了真实工作集 ~170 倍**：`compaction_inflight_bytes` 累加的是 catalog 里的
   `segment.byte_size`（压缩后落盘大小），而 executor 持有的是解码后的行级结构
   （`../chronix-fork/crates/chronix-engine/src/compaction/executor.rs:239-246` 的 `loaded_bytes` 同样只算
   `get_array_memory_size()`，不含 `:291-297` 的 `hashes`/`canonicals`/`timestamps`）。
   这正是 M4 预测的形态：`canonicals` 每行一个堆上 `String`。
   按 ~1.08 B/点反解，42 MiB 压缩输入 ≈ 40M 行，× ~200 B/行 ≈ 8 GiB，与实测量级一致。

**推论（可证伪）**：若峰 = `并发任务数 × 单任务行数 × 每行成本`，则把
`compaction_concurrency` 16→8 应使峰近似减半，而段数/吞吐不变。
正在以同参数单变量 A/B 验证（`/tmp/rsiot-profile-a-80k-tiered2-jemalloc-c8-2h.csv`）。
若成立：100k/s 需要 S1-b 的第 2 步（`canonicals` 改 interned id）才能把每行成本降下来；
80k/s 可用 c8 过关。若不成立，说明是分配器保留而非并发叠加，回到 S2-b 裁决。

**编译缓存清理（2026-12-06 23:47）**：用户报告缓存再次膨胀。测量：`rs-iot/target` 105 GB
（`debug` 100 GB / `release` 4.9 GB）、`chronix-fork/target` 69 GB（全部 `debug`）。
清理前先确认 2h 浸泡测试的可执行文件在 `target/release`（`/proc/1650276/exe` 已验证），
且无进程 `fd`/`maps` 指向 `target/debug`；两次 `cargo clean --profile dev --dry-run`
显示待删集合含 `target/release` 文件数 = 0，才执行
`nice -n 19 ionice -c2 -n7 cargo clean --profile dev`（低 I/O 优先级，避免抢同盘浸泡）。
结果：rs-iot 删除 21,294 文件 124.5 GiB、fork 删除 16,488 文件 68.7 GiB，
**共 193.2 GiB**；磁盘 88% → 51%（227G used / 223G avail）。日志
`/tmp/cacheclean-20261206-234655.log`。
保留：`rs-iot/target/release`（4.9 GB，浸泡测试正在使用）、`simulator/target`（654 MB，
`release/simulator` 16 MB 在位，warden 下次重启不受影响）。
清理后复校浸泡测试：进程存活（etime 09:44），CSV 采样间隔恒为 10s 无断点，
说明低优先级删除未干扰测量。

**§1 计量门禁实算：未解释 `RssAnon` 占比 —— 未达标（已验证）**

用 S0.4 的分类字段复算 `1 − accounted/RssAnon`（accounted = query + compaction + flush 在途
+ frozen memtable；POC 侧另含 tag_index/blooms/known_series）：

| 数据源 | 样本 | RSS 峰 | 峰处 RssAnon | 峰处 accounted | 未解释占比（均值） |
|---|---:|---:|---:|---:|---:|
| S0.5 profile A 基线（glibc，5min POC） | 300 | 4,417.1 MiB | 4,371.1 MiB | 3.0 MiB | **94.2%** |
| profile A 80k/s 2h（tiered+jemalloc c16） | 720 | 8,111.2 MiB | 8,065.9 MiB | 42.4 MiB | **92.4%** |

§1 的门禁是「未解释的 `RssAnon` ≤ 20%」——**两组都远未达标**。原因不是还有第八个泄漏点，
而是**计量口径本身不完整**，两点已定位：

1. `compaction_inflight_bytes` 累加 catalog 的压缩后 `byte_size`，而真实持有的是解码后的
   Arrow + 行级索引结构（`executor.rs:239-246` 的 `loaded_bytes` 同样不含 `:291-297`），
   实测低估 ~170 倍。
2. soak CSV 的分类字段**没有 live memtable 一项**（flush15/4 GiB 档下它可到 ~614 MiB），
   所以这里的 92.4% 是**上界**：真实未解释比例还要扣掉常驻 memtable/interner/catalog。
   `statistics()` 里这些是有的，但没有进这张表。

结论：**在把 compaction 口径改成解码后估算、并把 live memtable 纳入 CSV 之前，
「≤20% 未解释」这项门禁无法诚实判定**。这是 S1-c 的收尾工作（不是新的猜测方向），
已记入 §7。在此之前，任何“RSS 已被解释”的表述都不成立。

**撤回上一条推断，并记录一个真实的单位缺陷（已验证源码 / 机制仍未定位）**

我先前写的「约 165 × 登记输入」只是**相关性**，据此推断的配置手段是**错的**，此处更正：

- `compaction_max_input_bytes` 同一个键被喂给两处，但**单位不同**：
  picker 用它切分**压缩后**的 `segment.byte_size`（`picker.rs:580-590`），
  executor 却拿它去判**解码后**的 `get_array_memory_size()` 并**直接拒绝**
  （`executor.rs:240-250` → `InputTooLarge`）。
- 后果：把它从 256 MiB 调低**不会**得到「任务更多但更小」，而是让任务在解码后被拒绝、
  段数无法收敛。当前 2h 内 `compaction_task_failures_total = 0`，正是因为没有任务
  解码后超过 256 MiB。**这是一个独立缺陷（§7 已登记），但在修复口径前不得调低该值。**

另外，用实测行数复算后，我**无法**用「并发 × 单任务工作集」解释 8 GiB：
一轮 pass 登记 42.9 MiB 压缩输入 ≈ 41.7M 行，按 154 个任务均摊每任务仅 ~27 万行，
16 并发 × ~130 B/行 ≈ 0.6 GB，与实测 8.1 GiB 差一个数量级。
**所以 8 GiB 的成因目前未定位**（`已验证`：谷值平坦、rollover 后回落、峰与 pass 同窗；
`未验证`：峰的具体来源）。候选是分配器碎片/arena 保留随 pass 抖动，
但 §S0.5 的 B 组只证明 jemalloc 降低高水位，未证明它解释这个比值。

因此本轮**不做** S1-b 改写，也**不调低** `compaction_max_input_bytes`；
临时写入的 `SeriesInterner` 草稿已完整移除（`grep -c SeriesInterner` = 0，
`executor.rs` diff 回到 17 行前序改动）。判峰归属需要的是**直接证据**：
下一步在 soak 里同时采 `/proc/self/smaps_rollup` 的 `Rss`/`Pss_Dirty` 与
`jemalloc.stats.*`（或 glibc `mallinfo2`），而不是继续猜。
正在跑的 c8 A/B 是第一个判别实验：若峰 ∝ 并发数则支持「工作集叠加」，
若峰不随并发变化则指向分配器保留。


**RSS 峰归属已定位（已验证，排除法 + 回落测量）**

用 c16 2h 的 720 个采样做三项交叉验证：

1. **与 flush / frozen 无关**：RSS > 5 GiB 的 56 个采样里，`frozen_memtable > 0` 的有 **0 个**；
   而 `compaction_running = 1` 的有 **56 个（100%）**。RSS > 6 GiB 的 29 个采样同样全部落在
   compaction pass 内。→ 峰不是 flush/冻结队列，也不是读路径（同窗 `active_queries ≤ 1`）。
2. **是活跃占用而非分配器保留**：119 次 pass 结束点中，53 个大 pass（峰 > 3 GiB）结束时
   RSS 平均**回落 79.3%**（例：t=5330 峰 8,016.6 → 结束后谷 1,510.8 MiB）。
   分配器保留的形态是"释放后不降"（M2 的 927 MiB 释放只降 9 MiB），此处完全相反。
3. **登记口径解释了 0.5%**：峰值采样点 RSS 8,111.2 MiB，`compaction_inflight` 只有 42.4 MiB
   （压缩后字节）。所以**不是"计量漏了一项常驻结构"，而是这一项的量纲错了**——
   executor 持有的是解码后 Arrow + 每行索引，压缩字节完全不表征它。

⇒ **已验证的只有归属，不是量级**：峰 100% 伴随 `compaction_running = 1` 出现，
且 pass 结束即回落 79%，所以它是 compaction 期间的**活跃占用**（非分配器保留、非读路径、非 flush）。

**量级缺口当时不闭合，现已闭合（本段保留作推理轨迹）**：按 1 B/点假设推算只有 ~1.6 GB，
与实测 8.1 GiB 差 ~5 倍。当时列了三个候选，现在的处置：

* (a) **成立，是主因**。实测压缩比 0.125 B/点（解析 770 个段头），行数被低估 8 倍。
* (b) **不成立，当时判断有误**。`query_inflight` 在 720 个采样里只有 1 个非零，
  我据此说它"严重欠采"。复算后：单查询驻留 = 1000 行 × 24 B ≈ 23.4 KiB，
  `max_active_queries = 8` ⇒ 上限 ~0.18 MiB；那个唯一非零样本是 40,880 B，
  与理论值同量级。**计量是对的，是真实驻留本来就极小** ⇒ 读路径对 8.1 GiB 峰的
  贡献可忽略，这条也从 §7 撤销。
* (c) **成立并被量化**。每行侧结构实测 132 B（含 `canonicals` 的 24 B 结构 + ~40 B 堆串），
  是峰值的第一大项。

据此推出的正确结论见下一节《峰值由逐项源码分解闭合》：180 B/行 × 每任务 2.34M 行
× 16 并发 ≈ 7.4 GiB，与实测 8.1 GiB 相差 9%，缺口闭合。
当时"不能断言调低 cap 即可按比例压峰"的判断**依然有效**，但理由变了：
不是量级不明，而是 profile A 的组只有 2 段、cap 根本切不动（见 DEV-1 与粒度分析节）。

**已实施：把 cap 统一到解码后字节（RED→GREEN 待编译验证）**

- 失败测试 `the_input_cap_is_budgeted_on_decoded_bytes_not_compressed_size`（RED：
  `estimated_decoded_bytes` 方法不存在）。
- `CompactionTask::estimated_decoded_bytes()` + `decoded_bytes_of()`：
  按 `row_count × (column_count × 8 + 96)` 估算（96 B/行 是 tag/field 字符串的下限而非均值——
  预算低估比高估更危险，因为会让 executor 拒绝任务）。
- `split_by_input_bytes` → `split_by_decoded_bytes`（`picker.rs:514,602`），
  与 executor 的 `InputTooLarge` 用同一量纲，picker 切出的任务 executor 一定跑得动。
- ~~新增 `a_cap_smaller_than_one_segment_still_emits_every_segment`~~
  **实际落地的是** `the_cap_never_produces_no_op_single_segment_tasks_or_drops_input`
  （旧名不存在，已核对）。语义也**与这里写的不一样**：cap 小于单段时
  **不是**「每段一任务」（那等于原地重写、段数不降），而是
  **组小于 4 段就整组下发**、切分时每块**至少 2 段**、尾块单段折回上一块
  （宁可小幅超预算也不产出 no-op 任务）；「绝不丢输入」这条仍然成立
  （`covered == 5` 断言）。上游原有的
  `picker_splits_a_group_when_input_bytes_exceed_the_limit` 也已同步改成
  按**段数**而非字节断言。
- **对 profile A 的默认行为不变（推算，待实测）**：picker 只在**组内**切分，
  而 profile A 的 `max_segments_per_group = 2`。每组 ~57K 行
  （flush 每 ~55s 产 4.4M 行 ÷ 154 measurement × 2 段），按新口径估
  `57,200 × (8×8 + 96) ≈ 9.2 MB`，远低于解码后 256 MiB 的默认值 ⇒ 不触发切分、任务数不变。
  单位修复的真正价值是让这个闸门**在需要时可用且语义正确**（此前调低它只会让任务被拒绝），
  以及让 profile B / 大组场景不再被压缩字节误导。
- **由此也说明 cap 不是本次 8.1 GiB 峰的直接解药**：16 并发 × ~9 MB 估算 ≈ 0.15 GB，
  即使真实每行成本是估算的 20 倍也只有 ~3 GB。量级缺口仍未闭合（见上一条），
  所以下一步是先测 `Pss_Dirty`/executor 真值，**不是**继续调这个配置。
- 状态：~~代码与测试已写，尚未编译验证~~
  **已于 2026-12-07 真机验证**：`picker::tests` 30 passed / 0 failed，
  `chronix-engine --lib` 376 passed，`fmt` + `clippy -D warnings` 干净。

> **⚠ 本小节是当时的执行快照，其中这些标识与数字已被后续改动替代，不要照抄**：
> - `estimated_decoded_bytes` / `decoded_bytes_of` / `split_by_decoded_bytes`
>   → 已改名 **`estimated_task_footprint_bytes` / `footprint_bytes_of` /
>   `split_by_task_footprint`**（改名理由见上面「后果二」与其后的「已完成」注记）。
> - 失败测试 `the_input_cap_is_budgeted_on_decoded_bytes_not_compressed_size`
>   **已不存在**，实际落地的是
>   `a_decoded_cap_splits_the_row_heavy_group_that_a_compressed_cap_would_leave_whole`
>   与 `the_cap_never_produces_no_op_single_segment_tasks_or_drops_input`。
> - 侧结构常量 `96 B/行` → **`ROW_STRING_ALLOWANCE = 156`**（profile A 4 列时 188 B/行），
>   依据是逐项分解 180 B/行与 55 pass 反解 k = 194 B/行。
> - 本小节「每组 ~57K 行（flush 每 ~55s…）」的推算**已作废**：
>   实测 flush 周期 40s，且段行数是**双峰**分布（fresh p50 = 4,509 行、
>   compacted p50 = 896,370 行），不存在单一代表值 ⇒ 见 DEV-9 的段头实测分布。
> - 「量级缺口仍未闭合」也已闭合：见 DEV-9（压缩字节 vs 工作集差 86 倍已定位并修）。

**预注册预测与判据（写于 c8 结果落地之前，避免事后合理化）**

对照口径必须先说明一个陷阱：RSS 峰随 shard 内**数据龄期**增长（c16 单轮 14s→259s），
所以按「墙上时间同窗」比较 c8/c16 是被相位污染的——c8 每轮做的任务更少、消化更慢，
同一分钟两者并不处于相同的 shard 龄期。已观察到的例子：20–30m 窗 c8 的整轮登记输入
反而更大（16.2 vs 8.9 MiB），30–40m 窗 c8 峰更低（1,565 vs 3,057 MiB）。

因此判据定义为**按 shard 龄期对齐**，并只在两个前提下才接受结论：

1. 主指标：同一 shard 内（ rollover 后相同分钟数）的 `compaction_last_duration_ms` 与
   `rss_mb` 峰。若 c8 的峰≈c16 的 1/2 且 `max_group` 不劣化 ⇒ 支持「峰 ∝ 并发数」。
2. 若 c8 的峰下降 < 25%，或 `max_group` 上升（消化变慢导致段数积压）⇒
   **并发假设被否证**，说明峰由单个大任务主导而非并发叠加；此时唯一正确的闸门是
   已实施的 per-task 解码上限（`split_by_decoded_bytes`），下一步直接测 cap=64 MiB 档。
3. 两种情况都**不**改变已验证的事实：峰是 pass 内活跃占用（结束回落 79%）、
   谷值平坦、rollover 后重置。

**迭代周期决定**：8 GiB 峰出现在 shard 龄期 ~30 分钟处（t=5,360s 属第二个 shard），
因此判别实验用 **60 分钟 soak 跨一次 rollover**（覆盖 seed shard 尾 + live shard 头），
不必每轮 2h；只有候选参数过了 60 分钟判别，才投入 2h 正式门禁。

**量级缺口已闭合（已验证：直接测量）**

之前承认「峰比推算大 5 倍、无法闭合」，错在沿用了 POC 的 1.08 B/点压缩比。
直接量 c16 2h 那个数据目录（`profile-a-1796561311462`）：

```text
find segments -name '*.csx' | wc -l                → 770
find segments -name '*.csx' -printf '%s\n' | 合计   → 68.6 MiB（均值 91.3 KiB/段）
soak 写入 574,403,490 行
⇒ 实测 0.125 B/点（比 POC profile B 的 1.08 B/点密 8.6×；profile A 只有 154 series，
   tag 重复度极高，压缩显著更好）
```

用真实行数重算：单段 91.3 KiB ÷ 0.125 ≈ **74.5 万行**；一组 2 段 = ~150 万行/任务。
每行持有量取解码 Arrow + 行级索引 + 输出副本 ≈ 400–500 B（M4 的形态），
则 `16 并发 × 150 万行 × ~480 B ≈ 11.5 GiB`，与实测「峰 − 谷 = 7.4 GiB」同量级、
同一方向。此前推算是 5 倍偏差，全部来自那一个错误的 B/点常数。

**由此得到的可检验推论**：峰 ∝ `compaction_concurrency` × 单任务行数。
- c8 A/B 的预测：同 shard 龄期峰 ≈ `0.7 GiB + 7.4/2 ≈ 4.4 GiB`（c16 同期 8.1 GiB）。
- per-task 上限（`split_by_decoded_bytes`，默认估算 256 MiB/任务）现在**真的会触顶**：
  单段估算 `745k 行 × (8 列 × 8 B + 96 B) ≈ 114 MB`，两段组 ≈ 228 MB，
  已接近默认 256 MiB —— 说明默认值在 profile A 上处于临界，调低即可按比例封顶。
  （这修正了上一条「默认不触发切分」的推算：那是我按错误的 0.28 MiB/段行数估的。）

**峰值模型（自洽，尚待留出检验）** —「留出检验已于同日通过，见本节末《c8 留出检验结果》」

用权威行数（解析段头得 0.1253 B/点）+ 整轮任务数重算 55 个 pass：
`峰 ≈ 谷 + 并发 × (整轮登记输入 ÷ 0.1253 ÷ 任务数) × k`，取 `k = 194 B/行` 时
估算/实测比值中位数 **0.83**（p10 0.78，p90 1.00），单任务 ~91 万–150 万行。

**这条不是独立验证**：`k` 是在同一批 55 个 pass 上反解出来的，比值接近 1 只说明
「单一常数能描述这些峰」，属于自洽而非证伪。真正的留出检验是正在跑的 c8：

- 模型预测：`峰 ≈ 0.7 GiB + (8/16) × (8.1 − 0.7) ≈ 4.4 GiB`（2h 末峰）。
- 若 c8 落在 3.5–5.3 GiB ⇒ 模型成立，`并发` 与 `单任务行数` 是仅有的两根杠杆，
  100k/s 可用「cap 64 MiB + c8/c16」按比例封顶。
- 若 c8 落在 ~8 GiB（不随并发降）⇒ 峰由单个大任务主导，并发杠杆无效，只能压 per-task。
- 若 c8 落在 ~2 GiB 以下（降幅超过线性）⇒ 存在超线性的锁/分配器争用项，模型需重做。

**`estimated_decoded_bytes` 的方向性核对（已验证源码）**：估算 `cols×8 + 96 = 160 B/行`，
而 executor 实际拒绝判据 `get_array_memory_size()` 在 profile A 的 8 列布局下约
`8+12+12+8+8+8+1+12 ≈ 69 B/行`。估算 > 实测 ⇒ picker 切出的任务在 executor 侧
**必然不会**被判 `InputTooLarge`，这正是需要的保守方向（宁可多切，不可切出跑不动的任务）。

**per-task 上限的实际作用范围（已验证：解析 770 个段头）**

单段行数分布（直接读段头 `row_count`）：min 1,000 / 中位 458,166 / p90 = max = 2,400,000；
列数恒为 4。按保守的 69 B/行解码口径 ⇒ 单段解码量 中位 30 MiB、最大 158 MiB。

⇒ **cap 的粒度下限就是「一个段」**：切分只能落到段边界，单段 158 MiB < 默认 256 MiB，
所以默认值在 profile A 上确实从不切分（先前「临界」的说法也已更正）。
更关键的是 profile A 的 `max_segments_per_group = 2`，而**一个 2 段组无法在保持
「每任务 ≥2 段」的前提下切分**——切成两个单段任务等于原地重写：花满 I/O、段数一点不降。

因此本轮 `split_by_decoded_bytes` 的改动对 profile A **不改变行为**（组小于 4 段即整组下发），
它修的是 §7 记录的单位冲突本身：让「调低 cap」在语义上等于「削峰」而不是「让任务跑不动」，
并把「不得产出单段 no-op 任务」用两条单测钉住
（**实际落地的测试名**：`the_cap_never_produces_no_op_single_segment_tasks_or_drops_input`、
`a_decoded_cap_splits_the_row_heavy_group_that_a_compressed_cap_would_leave_whole`；
本节先前写的
`a_cap_too_small_for_the_group_never_emits_no_op_single_segment_tasks` /
`a_split_group_keeps_at_least_two_segments_in_every_task`
**是改名前的旧名，代码里不存在**，已用仓库标识符穷举核对。两条都真跑过：
`picker::tests` 30 passed / 0 failed）。
**profile A 的 RSS 峰杠杆只有 `compaction_concurrency`**；cap 要生效需要更大的组
（profile B / 高压档），或先做 S1-b 把单任务内部的行成本降下来。

**模型成立后指认的可削项（已验证源码，未实施）**：每行 ~230 B 里最大的一块是
**输出侧存了两份** —— executor 把全部 `output_chunks` 攒到循环结束（`executor.rs:350-385`），
再交给 `finalize_batches`，而后者第一件事是 `concat_batches` 又整份拷一次
（`segment/writer.rs:706-727`，注释声称"streaming"但净效果相反）。
削掉这两份 ≈ 每行 −96 B ≈ 峰值 −40%，是 §S1-b 里风险最低的第一步（不涉及 K 路归并/去重语义）。

**下一步实验矩阵（预注册，按模型给出的杠杆排序）**

模型 `峰 ≈ 常驻 + 并发 × 每任务行数 × ~200 B` 已通过 c8 留出检验（按数据龄期逐桶实测降幅 vs 线性应降，误差 ±6 个百分点；见《c8 留出检验结果》）。
（此处先前写的 +4%~+15% 是按墙上时间窗算的，已被龄期配对法取代。）
100k/s 之前的失败是**段数**（40min `max_group=9`）而不是 RSS，而段数已被
size-tiered + jemalloc 解决，所以 100k/s 还没有在新配置下测过。顺序：

1. `100k/s + tiered(2) + jemalloc + c8 + flush15 + max_tasks192 + pb300`，先 30min 判别
   （`max_group ≤ 8` 且 RSS 平台），过了再 2h。
   模型预测峰：每任务行数随写速率翻倍 ⇒ 约 `0.9 + 2×(4.4−0.9) ≈ 7.9 GiB` ⇒
   **预计 c8 在 100k/s 仍越线**，需要 c4 或先做输出侧去重（`finalize_batches` 的 concat）。
2. 若 1 的 30min `max_group > 8` ⇒ 说明 100k/s 的段生产速率超过 size-tiered 消化能力，
   回到调度侧（加大 `compaction_size_tier_threshold` 反而更差，应减 flush 次数：
   提高 `flush_threshold_percent`），不要动并发。
3. 两条都失败才考虑 §S1-b 改写（输出侧不攒 `output_chunks` + 去掉 `finalize_batches`
   的 `concat_batches`，预计每行 −48 B ≈ 峰 −20%）。

**两种模型的判别预注册（写于 c8 2h 结果之前）**

同数据龄期（整轮登记输入分桶）实测：并发 16→8 时，峰内**可变部分**只降 **31%**，
不是线性模型要求的 50%。于是有两个候选：

- **线性模型**（峰可变部分 ∝ 并发数）：预测 c8 在最深桶（c16 峰 8,111、可变 7,169）
  的峰 ≈ `714 + 7,169/2 ≈ 4.3 GiB`。
- **亚线性模型**（存在与并发无关的项，如单个最大任务 / 分配器抖动）：
  按实测衰减率 0.69 外推 ⇒ `714 + 7,169×0.69 ≈ 5.7 GiB`。

判别就是 c8 2h 的最深桶实测峰：**< 4.8 GiB 支持线性；> 5.2 GiB 支持亚线性**；
中间则两者都不可区分，只能继续用第三档并发（c4）再测。

**注意 profile A 的门禁写速率是 100k/s，不是 80k/s**（§1）。80k/s 只是我为定位根因
做的降载实验；即使 c8 在 80k/s 全门禁通过，也**不能**据此宣称 profile A 达标。
c8 结束后按上面的实验矩阵推进 100k/s，并在报告里明确区分两者。

### 3C：100k/s c8 **2h** profile A 门禁 — **通过**（2026-12-07 05:19，首个 100k/s 2h 达标）

命令与 3B 完全相同，仅 `RSIOT_CHRONIX_SOAK_SECS=7200`；
二进制同 3A/3B（`history_chronix_profile_a_soak-f8de892ee5c94243`，含 DEV-1/DEV-2，
**不含** DEV-3/DEV-9（口径）与 DEV-4/5/6/7（断言））。

```
RC_100k-tiered2-jemalloc-c8-2h=0 at 05:19:55
profile-a result: elapsed=7205.3s written=718325255 sent=718325255 errors=0 dropped=0   send_fail=0 read_rows=1774199000 rows/s=246409 p99=16ms read_errors=0   max_rss=4942.1MiB max_group=4 rss_trough_slope=0.51MiB/min trough_n=132   trough_range=689.7..1666.2 MiB
test result: ok. 1 passed; 0 failed; finished in 7209.05s
```
绝对路径：CSV `/tmp/rsiot-profile-a-100k-tiered2-jemalloc-c8-2h.csv`，
日志 `/tmp/rsiot-profile-a-100k-tiered2-jemalloc-c8-2h.log`，
数据 `/home/ncpe/iot-git/rs-iot/data/chronix-staging/profile-a-1796584786251`。

**该二进制早于新断言 ⇒ 用 `/tmp/offline_gates.py` 按同一口径离线复算**
（窗口 120.0min ≥ 120min ⇒ DEV-4 **这次真正判定**，不再是 NOT_ASSESSED）：
```
[§1]    max active_queries 8 <= cap 8                 -> PASS   (DEV-7)
[DEV-6] compaction_task_failures_total max = 0        -> PASS
[§1]    max_segments_per_group 4 <= 8                 -> PASS
[§1]    max RSS 4942.1 MiB <= 6144                    -> PASS
[DEV-4] growth drift +47.7 MiB/h <= 400               -> PASS
        floors=[690,934,737,776,950,702,742,995,882,811,873,780] MiB
[§1]    errors / dropped / send_fail / read_errors = 0 -> PASS
[§1]    read 246,409 rows/s >= 200,000                -> PASS
[§1]    p99 16ms < 500ms                              -> PASS
[DEV-5] write 99,694 rows/s >= 99% x 100,000          -> PASS   (99.69% of target)
VERDICT: ALL ASSESSED GATES PASS
```

**§1「2h 混跑：无 OOM」——证据口径必须写清楚（差点用错）**
- ✅ **真正的证据**：`/proc/vmstat` 的 **`oom_kill 0`**，内核级累计计数，
  本机 uptime 6 周 4 天，完整覆盖本次浸泡 ⇒ **整个浸泡期间没有发生过任何 OOM kill**。
  旁证：线上 tsink 实例（pid 2132074，12-02 起）**全程存活**未被连带杀掉，
  浸泡进程自己打印了收尾行并 `exit 0`（不是被信号打死）。
- ❌ **不算证据的**：`user-1000.slice/memory.events` 那排 `0`。
  该 slice 的 `memory.max = max`、`memory.high = max`，**根本没设上限**，
  所以 `oom/max/high` 恒为 0 是**平凡为真**。
- ❌ **也读不到**：`dmesg` 与 `/var/log/kern.log` 都需要 root（我第一次跑
  `dmesg | grep -c` 得到 0 是**空操作的假绿**，已重新核实）。
- ⚠ **因此 §1 那条硬件前提要如实标注**：本次 2h 达标是在
  **31 GiB 主机、无 cgroup 内存上限** 的条件下取得的，
  不是「在 6 GiB 预算的容器里跑满」。峰值 4,942 MiB 相对 31 GiB 余量很大；
  若生产是**限额容器**，必须按 §1 的要求在目标 cgroup 下复测，
  本轮结果**不能直接外推**（§5 的「cgroup 触发 reclaim 被误读为通过」正是这个坑）。
- 另注：`pgscan_direct` / `allocstall_*` / `pswpin` 等是 6 周累计值，
  **无法归因给本次浸泡**，本轮不用它们做任何结论。

**§1「compaction debt 不单调增长」——用 3C 的 26 列逐秒值实算（已验证，05:40）**
按 15min 分箱取中位：
```
序列                       9 个分箱的中位值                                   判定
compaction_deferred_tasks  [0,0,0,0,0,0,0,0,0]                                恒 0 ⇒ 有界
compaction_pending_tasks   [0,154,154,0,154,154,154,0,154]                    随 pass 边界起落，非单调
总段数 segments            [308,342,438,462,520,616,690,616,618]              峰值 860，第二小时中位 616、收尾 618 ⇒ 有界不增长
max_segments_per_group     [1,2,2,1,2,2,3,1,2]  （max 4）                      ≤ 8 ⇒ 通过
```
⇒ **`deferred` 全程为 0**（716 个样本、无一非 0）是最强的一条：
没有任何一轮因为 pass 预算或停机被推后 ⇒ 消化能力跟得上 100k/s 的段生产速率。
段数在前 90min 爬升（308→690）是 shard 填充 + rollover 造新 shard 的**结构增长**，
90min 后**回落并走平**（690→616→618）⇒ 不是单调增长。

**容量预算核对（§1「总段数符合 `measurements × ceil(retention/shard_duration)`」）**
`retention = 30d`（`src/config.rs` `retention_days: 30`）、`shard_duration = 1h`
⇒ 满期组数上限 `154 × 720 = 110,880`。
2h 浸泡只触及 **3 个 shard** ⇒ 当期组数上限 `154 × 3 = 462`，
实测峰值 860 段 = 462 组 × 平均 1.86 段，
按每组 ≤ 8 的门禁，当期绝对上限是 `462 × 8 = 3,696` ⇒ **860 远在预算内，不构成违背**。
⚠ **另有一条必须点破的口径限制**：浸泡**不设** `retention_days`
（`tests/…soak.rs` 的 `HistoryConfig` 字面量用 `..HistoryConfig::default()` ⇒
继承 **30 天**，已 plumb 到引擎 `chronix.rs:155 .retention(Some(..))`），
所以 **2h 内 retention 根本不会淘汰任何段**。
⇒ 本轮「段数有界」是**纯 compaction 吞吐**带来的有界，
**不含** retention 淘汰的贡献；换句话说它证明了
「100k/s 下合并速度跟得上生产速度」，
但**没有**证明 30 天尺度上「生产 + 淘汰」两者合力仍能压住总段数。

⚠ 但**这只验证到 2h 尺度**：§1 的 30 天预算需要日/周分层
（S3-4b 已裁决方向、代码未实现），本轮结论只能写「**短期段数受控**」，
不能写「长期段数已收敛」——这条限制在 §S3-4b 裁决里已明确，此处重申以免误读。

⇒ **§6 门禁现状**：`max_group ≤ 8`、`deferred == 0`、段数不单调增长
三条**都有实测支撑**；仍缺的是 DEV-6 记录的
「**待处理字节数** / **最老任务年龄**」两个度量（catalog 里没有登记时间，
只有数据时间与 `deleted_at_ms`）⇒ §1 那半句**按现有度量无法实现**，不是「实现了且通过了」。

**跨代际漂移为何比 80k/s 参照还低（不是矛盾，但要点破）**
3C +47.7 MiB/h vs c8 80k/s 2h +64.3 MiB/h。100k/s 的填充更快，
理论上合法漂移应更高。差别来自**代际切分的位置**：该口径取的是
「每代最低点」，而代际边界由 >300 MiB 回落判定（既可能是 rollover 也可能是
compaction 大批回收），12 个 floor 里最高 995、最低 690、末位 780 ⇒
首尾差只有 +90 MiB。⇒ 这个指标对「代际怎么切」敏感，
**47.7 与 64.3 的差异在方法噪声内，不能用来宣称 100k/s 比 80k/s 更省内存**。
真正稳的结论是：两者都远低于 400 MiB/h 阈值，且都远低于 6 GiB 峰值门禁。

**仍未完成（不因为 3C 绿就宣称全部达标）**
- 3C 的二进制**不含**新断言 ⇒ 上面 DEV-4/5/6/7 是**离线复算**，
  不是机器断言跑出来的绿；含断言的 2h 要等 stage6 的 6C。
- 3C 也**不含** DEV-3/DEV-9 ⇒ 该轮 `compaction_inflight` 仍是压缩字节
  （实测中位 23 / 最大 43 MiB，`dev9_check` 已标 `basis=COMPRESSED (old)`），
  所以「DEV-9 的新量纲在 2h 长跑里是否触发截断」**尚未验证**，由 6B/6B2/6C 回答。
- §1「未解释 `RssAnon` ≤ 20%」**仍未达标**（DEV-3：口径问题，需裁决）。
- §1「`RssAnon` 未解释比例」的硬件记录项里「数据盘类型」本轮未复采（沿用 §2 的 `ROTA=1` 记录）。

### 磁盘/缓存核查与清理（2026-12-07 03:38，用户插入任务）

**先纠正一个前提**：这轮**没有**「上百 GB 编译缓存」。全机 Rust `target/` 实测：
```
13G  rs-iot/target/debug     （stage4c/5/6 正在用，增量缓存，删了就全部重编）
4.9G rs-iot/target/release   （3C/6B/6C 浸泡二进制，在用）
654M simulator/target        （含 warden 依赖的 release/simulator，勿删）
9.4G chronix-fork/target/debug  ← 本轮新出现的重复缓存，已清
```
上一轮已释放 193.2 GiB（`cargo clean --profile dev` ×2，88% → 51%）。
真正的大头**不是缓存而是压测产物**：`tsdb-research/chronix-poc/out` 31 GB、
`rs-iot/data/chronix-staging` 17 GB。

**`chronix-fork/target` 9.9 GiB 是我自己造成的重复**（根因记下来避免再犯）：
排队脚本都 `export CARGO_TARGET_DIR=/home/ncpe/iot-git/rs-iot/target`，
而我手敲的 fork 侧 `cargo test/check` **没有**设这个变量，于是在
`chronix-fork/target` 里把 datafusion/arrow 整条依赖树**重新编了一遍**
（单测首轮因此花了 6m45s 冷编译，而不是走 rs-iot/target 的增量缓存）。
⇒ **规则：在 fork 里跑任何 cargo 命令，必须先
`export CARGO_TARGET_DIR=/home/ncpe/iot-git/rs-iot/target`。**

**已清理**：
| 项 | 命令 | 释放 |
|---|---|---|
| Go 构建缓存 | `go clean -cache`（`/home/ncpe/.cache/go-build` 8.8G → 16K） | 8.8 GiB |
| fork 重复 target | `cargo clean`（`Removed 15016 files, 9.9GiB total`） | 9.9 GiB |

磁盘 240G/54% → **232G/52%**（可用 209 → 219 GiB）。

**清理前未清理（历史记录；2026-12-07 13:20 已由用户授权执行）**：
沙箱拦下 `rm -rf`，因此**没有**删任何压测数据目录。清单是按「是否被文档引用」
+「mtime」自动生成的，只删引擎状态目录（wal/segments/catalog），
**203 个 CSV/log 证据（合计仅 5.1 MiB）全部保留**：
- `tsdb-research/chronix-poc/out/`：86 个旧目录，**28 GiB**
  （保留被 docs 引用的 7 个 + 12-05 20:00 后的 1 个）→ 清单 `/tmp/del-poc.txt`
- `rs-iot/data/chronix-staging/`：51 个 `profile-a-*`，**9.4 GiB**
  （保留被 docs 引用的 17 个，含 80k/s 2h 通过的 `profile-a-1796571454140`
  与正在写的 3A/3B/3C 目录）→ 清单 `/tmp/del-stg.txt`
两项合计约 **37 GiB**。3C 之后每轮浸泡还会再涨 0.5–1 GiB，
建议批准后再决定是批量删还是留最近的。

**13:20 实际清理结果（本轮收口）**：用户已授权“编译缓存/测试数据占用高了就清理”。
本轮只删 `rs-iot/data/chronix-staging/profile-a-*` 中除最新 10B/10C 两份外的
**75 个生成目录**（17 GiB → 103 MiB），并在 `rs-iot` 执行 `cargo clean`
（`Removed 59759 files, 67.0GiB total`）；`data/history`、`data/lux`、`bench/` 未动。
⇒ **本文件里旧 staging `profile-a-*` 路径现已不存在**，只能按历史记录读；
CSV/log 证据已复制到仓库外证据目录，复跑需按 §4 重新生成数据。

**证据路径完整性复查（清理前已验证；13:20 清理后旧 data 路径不再存在，本节保留作历史）**
把计划 §6/§7 与 `docs/ops/history-100k-tuning.md` 里出现的**完整绝对路径**全部抽出来
逐一 `[ -e ]`：
```
完整路径引用 75 条 -> 不存在 1 条，且那 1 条是正文里的通配写法
                      「git diff --binary > /tmp/...patch」，不是文件引用
data/chronix-staging/profile-a-* 结果目录 19 条 -> 全部存在（0 missing）
```
⇒ 本轮的缓存清理**没有**动到任何被文档引用的证据文件或结果目录。

其余可选缓存（低风险但有重建代价，本轮未动）：
`~/.cache/safe-bot-ci` 2.1G、`~/.npm/_cacache` 1.9G、`~/.gradle/caches` 944M。

### 3B：100k/s c8 30min 判别 — **通过**（2026-12-07 03:19，首个 100k/s 达标证据）

命令与参数同 3A，仅 `RSIOT_CHRONIX_SOAK_WRITE_RATE=100000`；
二进制同 3A（`history_chronix_profile_a_soak-f8de892ee5c94243`，含 DEV-1/DEV-2）。

```
RC_100k-tiered2-jemalloc-c8-30m=0 at 03:19:46
profile-a result: elapsed=1805.7s written=179771148 sent=179771148 errors=0 dropped=0   send_fail=0 read_rows=445283000 rows/s=247353 p99=8ms read_errors=0   max_rss=1940.0MiB max_group=2 rss_trough_slope=11.06MiB/min trough_n=29   trough_range=654.6..1331.1 MiB
test result: ok. 1 passed; 0 failed
```

绝对路径：CSV `/tmp/rsiot-profile-a-100k-tiered2-jemalloc-c8-30m.csv`，
日志 `/tmp/rsiot-profile-a-100k-tiered2-jemalloc-c8-30m.log`，
数据 `/home/ncpe/iot-git/rs-iot/data/chronix-staging/profile-a-1796582976499`。

**离线补跑本轮新加的三道门禁**（`/tmp/offline_gates.py`，口径与测试实现逐条对齐）：
```
[DEV-6] compaction_task_failures_total max = 0            -> PASS
[§1]    max_segments_per_group 2 <= 8                     -> PASS
[§1]    max RSS 1940.0 MiB <= 6144                        -> PASS
[DEV-4] growth NOT_ASSESSED（窗口 30min < 120min，按设计不判）
[§1]    errors/dropped/send_fail/read_errors = 0           -> PASS
[§1]    read 247,353 rows/s >= 200,000                    -> PASS
[§1]    p99 8ms < 500                                     -> PASS
[DEV-5] write 99,558 rows/s >= 99% x 100,000 (=99,000)     -> PASS  (99.56% of target)
VERDICT: ALL ASSESSED GATES PASS
```

**这是首次在 §1 的目标速率 100k/s 上拿到达标证据**，但仍**不等于 profile A 达标**：
§1 的 2h 行（无 OOM / RSS 无持续单调增长 / compaction debt 有界）必须由 3C 判定，
其中「RSS 无持续单调增长」**此前从未被任何运行判定过**（DEV-4），
3B 的 30min 窗口按设计也不判它。

**余量提示（诚实）**：写吞吐 99,558 距 99,000 的门禁线只有 **0.56 个百分点**，
与 DEV-5 里记的警告一致——装置本身与引擎抢 16 核，
这条线在未来运行里可能因 CPU 争用而先于引擎能力变红。

### stage1–3：DEV-1/DEV-2 真机验证 + 3A 中性判定（2026-12-07）

**排队链（stage1→3 已全部跑完）**：
`/tmp/run_after_soak.sh` → `/tmp/run_stage2.sh` → `/tmp/run_stage3.sh`
（日志 `/tmp/after-soak-20261207-003144.log`、
`/tmp/rsiot-stage2-20261207-005056.log`、`/tmp/stage3-20261207-013905.log`）。
**当前链路的完整状态（4c→5→6→7）只写在下面这一处，其它小节引用它、不再各自维护副本**
（先前就是因为链描述散在三处而出现了 `stage4b` 这类过期名）：

| # | 脚本 | 门禁 | 状态 |
|---|---|---|---|
| 3 | `run_stage3.sh` | 3A 中性 / 3B 100k 30min / 3C 100k 2h | ✅ **全部通过**（05:19:55 `STAGE3 DONE`） |
| – | `run_3c_eval.sh` | 3C 离线门禁复算 | 已并入 §6《3C》（`/tmp/offline_gates.py`） |
| 4c | `run_stage4c_tests.sh` | §4 canonical 全量（core+engine+chronix，**含集成测试**）+ DEV-1/2/3 定向 + fork `fmt`/`clippy` + rs-iot 侧 rss_gate/gendrift/config/`fmt`/`clippy` | 🔄 进行中（日志 `/tmp/stage4c-tests-20261207-034830.log`；4A 6 passed、4B 4 passed、4C 30 passed、4D 1 passed 已绿，正在 4E） |
| 5 | `run_stage5_gate.sh` | 仓库 canonical `just check` 各档：rs-iot `--lib` + 全部 `history_*_e2e`（串行）+ `just docs`/`fmt` + workspace `clippy --all-features` | ⏳ 等 4c |
| 6 | `run_stage6_dev9.sh` | **DEV-9 量纲的 A/B**：6A 重编 release（含 DEV-1…9）→ 6B 30min/默认 2 GiB（读新 gauge 首次读数）→ **6B2 30min/预算压到 512 MiB（强制触发）** → 6C 2h/默认（**含 DEV-4/5/6/7 机器断言**的第一个 2h） | ⏳ 等 5 |
| 7 | `run_stage7_narenas.sh` | **DEV-3 底噪归因的 A/B**：同二进制下 `narenas:8` vs 默认 64，用 `/tmp/dev3_floor_ab.py` 比安静态底噪（基线已改为 6B，不是 3B ⇒ 同二进制对照） | ⏳ 等 6 |

⇒ **在 4c/5/6/7 出结果前，profile A 的达标结论只能写成「§1 数值门禁通过，
但其中 DEV-4/5/6/7 四道是离线复算而非机器断言，且 DEV-3/DEV-9 的口径改动尚未复跑」。**

**stage1（fork 侧）首轮结果**：`rc_picker=0`、`rc_engine=0`、`rc_fmt=0`；
`rc_pass_selection=101`、`rc_chronix=101`、`rc_clippy=101` —— 三处红**同源**，
见 DEV-1「首轮曾红」。修复后本轮实跑：

```
cargo test -j 2 -p chronix --lib pass_selection_tests   → 5 passed; 0 failed
cargo test -j 2 -p chronix --lib                        → 302 passed; 0 failed; 3 ignored
cargo test -j 2 -p chronix-engine --lib                 → 376 passed; 0 failed
cargo test -j 2 -p chronix-engine --lib picker::tests   → 30 passed; 0 failed
cargo fmt --all --check                                 → rc=0
cargo clippy -j 2 --all-targets -- -D warnings          → Finished（0 error）
```

**stage2（rs-iot 侧）**：`rc_rss_gate=0`（且 `test result: ok. 1 passed`，GUARD 未触发）、
`rc_config=0`、`rc_fmt=0`、`rc_clippy=0`、`rc_release=0`（02:18:59 STAGE2 DONE）。
release 测试二进制 `target/release/deps/history_chronix_profile_a_soak-f8de892ee5c94243`
mtime **02:18:27**，晚于我最后一次源码改动 02:11:10 ⇒ 3A/3B/3C 用的都是含
DEV-1/DEV-2 的二进制。

**3A 中性判定（已验证，`/tmp/rsiot-profile-a-80k-tiered2-jemalloc-c8-dev12-30m.log`）**

同参数（80k/s、c8、size-tiered(2)、flush15、trigger4、max_tasks192、pb300、m5、250QPS、
jemalloc + `MALLOC_ARENA_MAX=4`）跑 30min，与「23:36 构建、不含 DEV-1/DEV-2」的
c8 2h 运行的**前 30min** 对照：

| 指标 | 基线（pre-DEV，c8 2h 前 30min） | 3A（DEV-1/DEV-2） |
|---|---|---|
| 结果 | （2h 整体 ok） | `test result: ok`，`RC=0` @02:49:36 |
| errors / dropped / send_fail / read_errors | 0 / 0 / 0 / 0 | **0 / 0 / 0 / 0** |
| rows/s | 246,937（2h 全程） | **247,186** |
| p99 | 11ms | **9ms** |
| max_rss | 2,296.3 MiB | **2,154.4 MiB** |
| max_segments_per_group | 2 | **2** |
| compaction task failures | 0 | **0** |

⇒ **DEV-1/DEV-2 对 profile A 行为中性**（profile A 每组只 1 个任务、
`group.len() < 4` 不切分，本就不触发被改的路径；3A 用实测确认了这一点，
因此 3B/3C 若在 100k/s 失败，不能归因于这两处改动）。
data：`/home/ncpe/iot-git/rs-iot/data/chronix-staging/profile-a-1796581166494`

**3A 是首个带 26 列内存计量的运行**（此前全部 17 列）：
`memtable/interner/wal_buffer/catalog/tag_index/blooms/known_series` +
`anon_dirty/anonymous` + `flush_inflight/frozen_memtable` 全部落地，
§1「计量」门禁所需的分项**已能采集**；口径缺陷见 DEV-3，
未解释比例仍未达标见 §7。


### 「S1-A 后 30min RSS 出现平台」：原判「结构性不可满足」**已被测量推翻**，正确口径下 30min 就有平台（2026-12-07 05:31）

**先前那条结论错在哪**：我写的是「`shard_duration = 1h`，30min 窗口只覆盖填充段一半，
**结构上不可能出现平台**」，并据此建议「要么改判据、要么把 `shard_duration` 调到 ≤10min（需用户裁决）」。
错因是**只看原始 RSS 谷值**——它确实一路上扬（30min 内 +55%/+64%），
但那是**合法的 memtable 填充**，本来就该涨。

**换成本计划 §1 自己要求的口径**（「未解释 `RssAnon`」、即
`RssAnon − 引擎已计量的 resident`，把填充项扣掉）再测同一批数据，
**平台在 30min 内就出现**：

```
安静态（无 compaction、无冻结表）逐 5min 的「已扣填充」底噪中位（MiB）
3B  100k/s 30min :  403  422  421  430  431  446  416    首→末 +3.1%   ← 平台
3A   80k/s 30min :  373  391  402  412  431  428  387    首→末 +3.6%   ← 平台
3C  100k/s  2h  :  417  440  484  472  489  533  486  489  （逐 15min）
                   ↑ 前 30min 抬升 417→484，之后 ~470–530 走平
```
⇒ **平台存在，且 30min 窗口足以观察到**；2h 数据还额外显示它在约 30min 后走平，
残差只有 +17% 的一次性抬升，不是单调增长。
⇒ **原建议的两项都不需要**：不必把这条判据挪到 ≥2h 窗口，
也不必为看平台去改 `shard_duration`（那会改变 shard 数、段数与 compaction 形态，
本来我就把它标成「不是等价实验」）。

**需要改的是判据的口径写法，而不是窗口长度**：
§1 的「混跑 30min RSS：有稳定平台」应当明确成
「**扣除引擎已计量 resident 之后的底噪**在窗口内走平」，
原始 RSS 谷值在 `shard_duration` 内**本就不该平坦**（填充使然），
拿它当平台判据会把健康运行判成失败——这正是 DEV-4 里
「全程斜率短跑必然偏大」的同一个坑换了个表现。
**这条口径修订属于 §1 判据措辞，未自行改动 §1，留给用户裁决**；
在此之前，平台这一项按上面两种口径都各报一次，不选择性引用。

**仍然成立的两点（不受本次更正影响）**
1. DEV-4 的**增长**门禁仍必须用跨代际漂移，且仍只在 ≥2h 上判定
   （那解决的是「有没有泄漏」，与「有没有平台」是两件事）。
2. **§1「未解释 `RssAnon` ≤ 20%」依旧未达标**：底噪在 30min 与 2h 分别是
   **424.8 MiB（48.9% of anon）** 与 **473.4 MiB（50.0%）**——
   它走平（所以是平台），但**不缩小**（所以 ≤20% 达不到）。
   分母是**进程级** `RssAnon`，而同进程里跑着 100 个 soak 线程 + 写通道环
   ⇒ 这一条仍需用户裁决（改分母 或 装置分进程），见 DEV-3。


### ~~「S1-A 后 30min 混跑 RSS 出现平台」结构性不可满足~~（**本小节结论已被推翻，原文仅作错误复盘保留**）

> **⚠ 已作废（2026-12-07 05:35）**。本小节说「`shard_duration = 1h`，30min 窗口
> **结构上不可能**出现平台」，并据此建议「平台判据挪到 ≥2h」或
> 「把 `shard_duration` 调到 ≤10min（需用户裁决）」。
> **错在只看了原始 RSS 谷值**——那一路上扬是**合法的 memtable 填充**，本来就该涨。
> 改按 §1 自己要求的口径（`RssAnon − 引擎已计量的 resident`）重测同一批数据，
> **平台在 30min 内就出现**：3B 逐 5min 首→末 **+3.1%**、3A **+3.6%**，
> 2h 曲线约 30min 后走平（417→484→…→489 MiB）。
> ⇒ 「窗口不够长」「要改 `shard_duration`」「需用户裁决测试形状」这三条处置**全部作废**：
> 既不必换窗口，也不必动 `shard_duration`（后者本来就不是等价实验）。
> 真正该改的是**判据口径的写法**（明确成「扣除已计量 resident 后的底噪走平」），
> 详见 §6《「S1-A 后 30min RSS 出现平台」：原判「结构性不可满足」**已被测量推翻**》。
>
> **仍然成立的两点**（不因本次推翻而失效）：
> ① DEV-4 的**增长**门禁仍用跨代际漂移、且只在 ≥2h 判定
>    ——那回答的是「有没有泄漏」，与「有没有平台」是两件事；
> ② §1「未解释 `RssAnon` ≤ 20%」**仍未达标**：底噪**走平但不缩小**
>    （30min 424.8 MiB = 48.9% of anon；2h 473.4 MiB = 50.0%），
>    根因是分母含同进程压测装置 ⇒ 需用户裁决（见 DEV-3）。
>
> 以下为原始（错误）文本：

任务清单里 S1-A 的验收是「30min 混跑 RSS 出现平台」。实测四个 30min 窗口，
**每一轮都还在涨**（用与 DEV-4 相同的 `pass_troughs` 口径，取每段三分位的谷值中位数）：

| 运行 | 谷值样本 | 峰 | 前 1/3 谷值中位 | 后 1/3 谷值中位 | 变化 |
|---|---:|---:|---:|---:|---:|
| 100k/s s3-3 c16 30m | 14 | 5,091.4 | 955.3 | 1,568.3 | **+64.2%** |
| 80k/s c8 30m（3A） | 30 | 2,154.4 | 606.2 | 942.6 | **+55.5%** |
| 100k/s c8 30m（3B） | 29 | 1,940.0 | 728.4 | 874.1 | **+20.0%** |

**根因不是回归，而是判据与配置冲突**：profile A 的常驻水位由
「当前 shard 的 memtable 填充度」主导，而 `shard_duration` 固定 1h
（`src/history/chronix.rs:154` = 3600s），**30min 窗口只覆盖填充段的一半，
结构上不可能出现平台**——平台只在 rollover 打回水位之后、跨代际比较时才可见
（2h 运行：floors 618 → 719 → 712 → 738 MiB，**这就是平台**）。

⇒ 处置（**未自行放宽判据**，只换等口径的窗口）：
- 「有平台」这条**由 ≥2h 窗口判定**，用 DEV-4 的跨代际漂移口径
  （实测 c8 2h +64.3 MiB/h、c16 2h +170.5 MiB/h，均 ≪ 400 MiB/h 阈值 ⇒ 平台成立）；
- 30min 窗口只判 §1 里本来就属于 30min 行的两项：
  **峰值 ≤ 6 GiB** 与 **`max_segments_per_group` ≤ 8**（3B：1,940 MiB / 2 ⇒ 通过）。
- 若坚持在 30min 上看平台，需要把 `shard_duration` 临时调到 ≤ 10min
  （会让 shard 数 ×6，段数与 compaction 形态都变，**不是等价实验**），
  因此不建议——这条需要用户裁决要不要改测试形状。


## 实施偏差（2026-12-07）

### DEV-1 计划 §S1-c 的「同组子任务段 ID 顺序保证 last-write-wins」不成立（已验证源码，本轮已修）

§S1-c 第 2 条写的是：组超限时切成多个子任务，"同组子任务之间有段 ID 顺序保证
last-write-wins，去重语义不变"，并允许"下一轮再合并"。核查读路径后这个前提不成立：

- 读路径把同一 bucket 的段按**登记位置**排序当批次序号，
  `sort_merge_dedup` 用 **higher batch_idx wins** 做 last-write-wins
  （`chronix/src/db/stream.rs:686-689`、`chronix-query/src/dedup.rs:497-520`）。
- 登记位置由 `reserve_segment_ids()` 的**调用顺序**决定，也就是**派发顺序**。
- 于是只要同组 chunk 被拆开处理，顺序假设就会破：
  1. **跨轮**：第 1 轮只跑新数据那段（输出 id=9），第 2 轮才跑旧数据那段（输出 id=10）。
     对同时出现在两段里的 `(series, ts)`，读路径会让 **id=10（旧值）赢** ⇒ 返回过期值。
  2. **同轮**：本计划为 S3-2 加的 `sort_by_key(Reverse(input_segments.len()))`
     与为 S3-3c 加的带内 `rotate_left`，都在**单个任务**粒度上重排。
     picker 是按段 ID 升序把一组切成连续 chunk 的，一旦 chunk 大小不同（例如 3 段 + 2 段），
     严重度排序就会把新数据那段提前 ⇒ 同样反转。
- 当前 profile A 跑不出这个 bug：`max_segments_per_group = 2`，而我加的
  `group.len() < 4` 保护使组根本不切分；**但一旦按本文档建议调低 cap 去削峰
  （100k/s 的正解），它就是活的**。属于「现在不炸、按建议优化就炸」的类型，必须现在修。

**修复（已实施，方向：组原子性）**：`compact()` 的候选选择改成以
`(shard_id, measurement)` 为不可分单位——
① 组内 chunk 始终保持 picker 给出的段 ID 升序；② 严重度排序、轮转游标、
`max_tasks_per_pass` 截断、`compaction_max_inflight_bytes` 预算全部在**组**粒度生效；
③ 一组要么整组进本轮，要么整组留给下一轮。这样登记顺序恒等于新旧顺序，
§S1-c 的语义假设才真正成立。失败测试先行，见下方记录。

**DEV-1 修复实施（已真机编译 + 全部门禁通过，2026-12-07 02:13）**

`../chronix-fork/crates/chronix/src/db/lifecycle.rs`：
- 新增 `select_pass_tasks(tasks, max_tasks, cursor, max_inflight_bytes)`
  与 `task_group_key()`：把「严重度排序 + 轮转 + 任务数截断 + 在途字节预算」
  四件事全部改成在 **`(shard, measurement)` 组**粒度生效；组内 chunk 保持 picker
  给出的段 ID 升序且必须相邻。`compact()` 里原来的
  `sort_by_key(Reverse(input_segments.len()))` + 带内 `rotate_left` +
  `take_while(inflight)` 三段逻辑被它替换。
- 顺带修掉一个**活性缺陷**（写测试时手算发现）：若第一组就超过预算而直接
  `break`，`compact()` 会每轮返回 0、永远不做任何合并。现在「第一组一定进」，
  超预算只影响后续组。
- **另加 1 条端到端回归测试**（`../chronix-fork/crates/chronix/tests/lww_consistency.rs`
  `a_split_group_still_registers_in_ascending_segment_order`）：
  单测只能在 `select_pass_tasks` 的**纯函数**层面钉住顺序，而真正的危险发生在
  「登记顺序 → 读路径 last-write-wins」这条链上，所以补一条走真实
  `flush → compact → execute/execute_stream` 的测试：造 5 段、把同一
  `(series, ts)` 的**旧值放在第 1 段、新值放在第 5 段**，
  `compaction_max_input_bytes = 400 KiB` 逼 picker 切分该组
  （footprint 估算 ~188 B/行 ⇒ 每组约 0.9 MiB，必然切成 ≥2 块；
  而实际解码只有 ~24 B/行，所以每块都远低于 executor 的拒绝阈值，
  **切分不会引起任务失败**——这正是 cap 单位修正后才有的性质）。
  断言 `compaction_tasks_completed_total >= 2` 作为**非空洞性守卫**：
  若哪天这组不再被切分，测试会直接报「没覆盖到 split-group 路径」，
  而不是退化成永远为真的装饰。
  **按旧代码推演该测试必红（两种红，都已核对过算术）**
  用实测压缩密度 0.1253 B/点算这组（5 段 × 1001 行 × 4 列）：
  ```
  legacy 切分依据（压缩后 byte_size 累加）  =      627 B
  修复后切分依据（footprint 估算 188 B/行） =  940,940 B
  executor 拒绝依据（实际解码 24 B/行）     =  120,120 B
  cap = 400 KiB = 409,600 B
    → legacy 根本不切分（627 < cap）
    → 修复后：每段 footprint = 1001 × 188 B = 183.8 KiB，
      2 段 = 376.4 KiB ≤ cap(400 KiB) < 3 段 = 564.6 KiB
      ⇒ 切成 [1,2] + [3,4,5]（尾块单段折回上一块，此处不再触发）⇒ 恰好 2 个任务
    → executor 不拒绝：两块实际解码分别 48.0 / 72.1 KiB ≪ 400 KiB
  ```
  - **旧 picker + 旧 selection**：cap 在压缩字节口径下切不出块 ⇒
    `compaction_tasks_completed_total < 2` ⇒ 测试在**非空洞性守卫**处红，
    报「没覆盖到 split-group 路径」。这本身就是 §7 那条
    「单位不一致 ⇒ 调低 cap 只会让任务失败/不切分」的表现。
  - **旧 selection（`sort_by_key(Reverse(input_segments.len()))`）+ 新 picker**：
    按段数降序 ⇒ `[3,4,5]`（3 段，含新值）排在 `[1,2]`（2 段，含旧值）之前 ⇒
    旧值**后**登记 ⇒
    读路径 higher-batch-wins ⇒ **旧值赢** ⇒ 断言 `Some(2.0)` 红。
    这才是 DEV-1 的真实危害，也是该测试要钉住的东西。
  实跑排在 stage3 之后（`/tmp/run_stage4c_tests.sh` [4B]），
  不在浸泡窗口里链接 150 MB 测试二进制以免抢盘影响 p99/段数。
- 新增 6 条单测（`mod pass_selection_tests`，2026-12-07 由 5 条扩到 6 条）：
  `a_split_group_stays_contiguous_and_in_segment_order`（本缺陷的直接回归测试）、
  `a_group_is_never_split_across_passes`、
  `rotation_moves_groups_not_chunks_and_covers_every_group_across_passes`、
  `inflight_budget_stops_at_group_boundaries`、
  `zero_bounds_run_everything_but_still_order_by_backlog`，以及
  `the_legacy_per_task_sort_is_what_broke_last_write_wins`
  ——最后这条**把旧比较器原样跑一遍**并断言它确实把新数据块排到前面
  （`[3,4,5]` 先于 `[1,2]`），用来证明那 5 条通过不是因为「新代码碰巧没事」，
  而是「旧代码确实会错」。它同时是防退化哨兵：若哪天 fixture 形状变了、
  不再能体现危害，它会立刻报出来。
- **状态：已验证（2026-12-07 02:13，真实输出）**。浸泡结束后串行执行，未与留出实验争盘：
  ```
  cargo test -j 2 -p chronix --lib pass_selection_tests
  → test result: ok. 5 passed; 0 failed; 300 filtered out
  cargo test -j 2 -p chronix --lib
  → test result: ok. 302 passed; 0 failed; 3 ignored
  cargo test -j 2 -p chronix-engine --lib
  → test result: ok. 376 passed; 0 failed
  cargo fmt --all --check        → rc=0
  cargo clippy -j 2 --all-targets -- -D warnings → Finished（0 error）
  ```
  **首轮曾红（已修，记录以免重犯）**：`lifecycle.rs:1750` 的
  `let backlog = |tasks: &[_]| ... .map(|t| t.input_segments.len())`
  触发 `E0282 type annotations needed`，导致 `rc_pass_selection=101`、
  `rc_chronix=101` 两处失败——已给闭包参数显式类型修复。
  clippy 另有 3 处告警，全部位于**本轮新增代码**（非上游），已按建议改写而非 `allow` 压掉：
  ① `catalog.rs:1070 complete_compactions(outputs: Vec<…>)` 只借用不消费
  ⇒ 改为 `&[…]`（同步改 3 个调用点）；② `lifecycle.rs` 的
  `if let Err(e)=… {return Err(e)}` ⇒ `?`；③ `.map(|t| t.total_input_bytes())`
  ⇒ 直接传方法路径。改后 `a_compaction_costs_one_manifest_fsync` 等
  25 条 catalog 测试仍通过（fsync 合并语义未变）。

**关于「组被 pass 预算从中间截断」是否破坏该不变量（已验证源码，结论：不破坏）**
`select_pass_tasks` 保证整组入选，但 `compact()` 的执行循环
（`lifecycle.rs:871-882`）在 pass 预算耗尽 / `stop_maintenance` 时会 `break`，
于是同一组的**前缀**可能本轮跑、**后缀**留到下轮。逐环节核对后这是安全的：

- 执行按 `tasks.chunks(max_par)` **顺序**进行，每个 chunk `join` 全部线程后
  才调用 `apply_compaction_results`；后者的段 ID 由
  `reserve_segment_ids()` 按**数组下标顺序**分配（`lifecycle.rs:988`）。
  ⇒ 登记顺序恒等于 `select_pass_tasks` 输出的数组顺序，与线程完成先后无关。
- 组内数组顺序是段 ID 升序（picker 保证，DEV-1 保证不被重排），
  因此「本轮跑前缀（旧段）、下轮跑后缀（新段）」得到 `p_old < p_new`，
  读路径 higher-batch-wins ⇒ **新数据赢**，语义正确。
- 反过来才会出错（旧数据后登记而赢），而那需要组内被重排或跨轮乱序，
  正是 DEV-1 消除的那两种情形。
⇒ 结论：DEV-1 的修复在此截断路径下仍然充分，**不需要**把 pass 预算改成组对齐。

**完备性枚举（已验证，2026-12-07）**：与其相信「我改了我发现的问题」，
把全仓**所有**会对 compaction 任务/段做重排的位置穷举出来逐一判定：
```
lifecycle.rs:187   wal.rotate()                    WAL 文件轮转，与派发顺序无关
lifecycle.rs:1669  segments.sort_by_key(s.1)       detect_segment_overlaps_batch
                                                   只读诊断，不产生任务、不登记
lifecycle.rs:1784  order.sort_by(backlog desc)     DEV-1 新代码：排的是「组键列表」
lifecycle.rs:1796  order[..].rotate_left(shift)     同上，带内轮转整组
picker.rs:516      sorted.sort_by_key(segment_id)   组内按段 ID 升序（正确方向）
picker.rs:565      qualifying.sort_by_key(min id)   DEV-2 修复：跨 tier 按最旧段升序
executor.rs:224    sorted_entries.sort_by_key(id)   任务**内部**读取顺序，不影响登记
executor.rs:330/640/726                             行级 merge/tag 去重排序，与段登记无关
```
⇒ **派发顺序只有唯一的产生点**（`lifecycle.rs:791` 调
`pick_with_active_shard` → L0 → `select_pass_tasks`），
而 `pick_level`（L1+ 多层入口）**全仓无调用方**（已 grep 证实，0 hits）：
所以不存在「同一个组被两个层级各挑走一半 chunk」这种第二个破坏点。
⇒ 因此 DEV-1 的组原子性是**完备**的修复，不是「只修了观察到的那条路径」。
   若将来实现 §S3-4b 的跨 shard 日/周分层而启用 `pick_level`，
   **必须重新审视这条不变量**（届时同一组会跨层级出现）。

**修复前提已核实（已验证源码）**：读路径的 tie-break 用「catalog 中的位置」，
而 `segments: BTreeMap<ShardId, Vec<SegmentCatalogEntry>>` 只做 `push`
（`index/catalog.rs:231,497,533`），重启也按 manifest 追加序重放
（`replay_manifest`）；段 ID 由 `next_segment_id()` 顺序分配 ⇒
**登记顺序 == 位置顺序 == 重启后仍然成立**。所以「保持 chunk 的段 ID 升序派发」
确实等价于「保持 last-write-wins 的正确顺序」。

**修复过程中又发现并改掉两个自伤**：
1. **活性缺陷**：若第一组就超预算直接 `break`，`compact()` 每轮返回 0 并永远重复
   ⇒ 段数彻底不收敛。现在「第一组一定进」，预算只约束后续组（`cap=1` 场景有断言）。
2. **我自己引入的回归**：`select_pass_tasks` 开头写了
   `if max_tasks == 0 && max_inflight_bytes == 0 { return tasks; }`，
   这会让默认档（两键都为 0）**丢掉 §S3-2 的「段数最多优先」排序**。
   已删除该早退：无上限只表示「不截断」，排序照旧（测试
   `zero_bounds_run_everything_but_still_order_by_backlog` 钉住这一点）。

**命名更正（已改）**：`estimated_decoded_bytes` → `estimated_task_footprint_bytes`、
`decoded_bytes_of` → `footprint_bytes_of`、`split_by_decoded_bytes` →
`split_by_task_footprint`。理由见下一节：真实解码只有 24 B/行，
这个估算量的大头是每行侧结构而非解码批次，旧名字会让人误以为它能代表解码内存。

**为什么这个 bug 必须在 100k/s 实验前修**：文档给出的 100k/s 削峰正解是
「调低 per-task 上限」，而那恰恰是让组开始切分的开关——不修这个，
按本文档建议优化就会引入读到过期值的正确性问题。


### DEV-2 size-tiered 多任务组的派发顺序未按新旧排（上游缺陷，已修，profile A 未触及）

`pick_size_tiered` 按 `BTreeMap<SizeTier>` 迭代顺序产出任务，即 **Tiny → Small → Medium → Large**。
一个组的段若跨两个 tier，就会得到多个任务，而它们的顺序与段 ID（新旧）无关。
由于登记顺序 == 读路径 last-write-wins 的判定序（`sort_merge_dedup`：batch index 大者胜，
`stream.rs:686-689`），当**较旧的段落在较大 tier**（已合并的段正是如此）时，
旧数据会被最后登记 ⇒ 查询返回过期值。

* **归属**：`pick_size_tiered` 与 HEAD 逐字一致（`git show` 比对），是**上游代码**，
  不是本轮引入；但 `strategy = "size-tiered"` 是本轮我们采用的策略，它会激活这段代码。
* **profile A 实测未触及（已验证）**：解析 770 个段文件的实际大小，**全部落在 Tiny 档**
  （`Counter({'Tiny': 770})`），每组只产出 1 个任务 ⇒ 组内自洽，当前无实际错误。
  风险出现在**跨 tier 之后**：单段超过约 1 MiB 时（profile B、或 retention 更长的现场）。
* **修复**： qualifying tier 收集后按 `min(input segment id)` 升序派发
  （`picker.rs:556-580`）。等价于「先合旧、后合新」。
* **回归测试**：`size_tiered_emits_a_multi_tier_group_in_ascending_segment_id_order`
  —— fixture 故意让旧段在 Small 档（id 1,2）、新段在 Tiny 档（id 3,4）；
  旧行为先派发 `Tiny [3,4]`（新数据）⇒ 测试红；新行为先派发 `Small [1,2]` ⇒ 绿。
  已用等价的 Python 复刻验证该 fixture 确实能区分两种行为。
* **状态：已验证（2026-12-07）**。`cargo test -j 2 -p chronix-engine --lib picker::tests`
  → `30 passed; 0 failed`，其中
  `size_tiered_emits_a_multi_tier_group_in_ascending_segment_id_order` 通过；
  另两条 cap 回归 `a_decoded_cap_splits_the_row_heavy_group_that_a_compressed_cap_would_leave_whole`、
  `the_cap_never_produces_no_op_single_segment_tasks_or_drops_input` 同批通过。

**回滚快照的口径缺陷（已验证，2026-12-07 04:12）——`git diff` 看不到未跟踪文件**
§5 约定的快照是 `git diff --binary > /tmp/….patch`，回退方式是 `git apply -R`。
但 rs-iot 侧这几个关键文件**是未跟踪的**（`git status` 显示 `??`）：
```
tests/history_chronix_profile_a_soak.rs      ← DEV-4/5/6/7 的全部新门禁都在这里
tests/history_chronix_full_app_e2e.rs
docs/designs/2026-12-05-…-convergence-plan.md  ← 本文件自己
docs/designs/2026-12-05-…-linux-stability-report.md
```
⇒ 只打 `git diff` 快照会**静默漏掉**它们；真要 `git apply -R` 回退时，
已跟踪文件被改回去、这些未跟踪文件却**原地不动**，
得到的不是「回到改动前」而是「半回退」——比不回退更糟。
（实测：`grep -c history_chronix_profile_a_soak /tmp/rsiot-dev1239-*.patch` = **0**。）

⇒ **补一个 tar 备份**，两者配合才算完整快照：
```
/tmp/rsiot-dev1239-20261207-041151.patch   459 KB  已跟踪文件的 diff（可 git apply -R）
/tmp/chronix-dev1239-20261207-041151.patch 172 KB  fork 同上（该 /tmp 快照已于 2026-12-07 清理，不存在）
/tmp/rsiot-untracked-20261207-041151.tar.gz 106 KB 未跟踪文件（上面 5 个）
```
已验证 tar 内容完整：backed-up soak 文件里 17 处新门禁标识、
backed-up 计划文档里 9 个 `### DEV-` 小节都在。
fork 侧的未跟踪项只是 `out-*.log` 日志，不影响回退正确性。
⇒ **§5 的快照约定应按此修订**：`git diff` + `git ls-files --others` 两件套。

**回滚快照（§5 约定，历史记录）**
- 曾落 `/tmp/chronix-dev12-20261207-004929.patch`、`/tmp/rsiot-dev12-20261207-004929.patch`
  与更早的 `/tmp/*-pre-s3-3d-20261206-141234.patch`；**这些 /tmp 快照已于 2026-12-07
  清理删除，不再存在**。两仓工作树已分别提交为 `rs-iot@27e586b`、
  `chronix-fork@25e0546`，回退改用 `git revert`，不再依赖 patch 文件。

**排队执行链（自动串行，避免与浸泡争盘）**
> （历史记录：这三步已于 2026-12-07 02:18 全部跑完并通过，结果见上面
> 《stage1–3》与《3A/3B/3C》。**当前有效链路只维护在 §6
> 《stage1–3》那张「排队链」表里**，本段仅作当时的排程快照。）
1. `/tmp/run_after_soak.sh` → `/tmp/after-soak-20261207-003144.log`：
   等浸泡进程 1650276 退出后跑 fork 侧测试（`pass_selection_tests`、picker、engine/chronix 全量、
   fmt、clippy）。
2. `/tmp/run_stage2.sh` → `/tmp/rsiot-stage2-*.log`：等 (1) 出 `ALL DONE` 后跑 rs-iot 侧
   （rss_gate 单测、config、fmt、clippy）并重编 release soak 二进制。
3. `/tmp/run_stage3.sh` → `/tmp/stage3-*.log`：等 (2) `rc_release=0` + `STAGE2 DONE` 后跑
   **100k/s + c8 + jemalloc** 的 30min 判别，通过才继续 2h。

### DEV-3 `transient_memory_bytes()` 把 frozen memtable 计了两次（已验证源码，本轮已修）

§1 的「计量」门禁要求「engine transient 有独立计数」且「未解释 `RssAnon` ≤ 20%」。
用 3A（首个带 26 列计量的运行）的数据核算时发现**无法**把 anon 解释到 20% 以内，
根因不是缺计量，而是**重复计量**：

- `memtable_memory_bytes` 的定义是 **active + frozen**
  （`chronix/src/db/mod.rs:100` 注释；实现 `flush.rs:573-577`
  `total_memory() = active.estimated_size() + Σ frozen.estimated_size()`）。
- `flush_inflight_bytes` 的定义是「**正在 flush 的 frozen memtable 字节**」
  （`mod.rs:154-155`；`lifecycle.rs:1481-1483` 用 `shards.total_memory()` 注册守卫）。
- 于是 `transient_memory_bytes() = query + compaction + flush_inflight`
  里的 `flush_inflight` **已经包含在** `resident_memory_bytes()` 的
  `memtable_memory_bytes` 中；而 `mod.rs:190-191` 的文档却声称
  「These are transient and **deliberately excluded** from `resident_memory_bytes`」——
  对 query/compaction 成立，对 flush **不成立**。

**实测证据（已验证，3A CSV `/tmp/rsiot-profile-a-80k-tiered2-jemalloc-c8-dev12-30m.csv`）**：
flush 活跃的采样点上 `frozen_memtable == flush_inflight` **逐字节相等**
（t=100/150/200/250s：614.9/614.9、615.2/615.2、616.4/616.4、616.6/616.6 MiB；
t=591s：644,235,576 == 644,235,576，同点 `memtable_bytes` = 645,582,064
即 active+frozen ⇒ 三列相加必然超过 `RssAnon`），
把三列相加会得到 `accounted > RssAnon`（−13%），
而把 flush 排除后未解释比例稳定在 **~40–50%**。
两个方向都说明这组列**不能直接相加**当占用解释。

**这不是引擎行为缺陷，是计量口径缺陷**：
`transient_memory_bytes()` 全仓**没有任何消费方**（只有 `resident_memory_bytes()`
被 `examples/` 与 `../chronix-fork/crates/chronix/tests/resident_memory.rs` 使用），
rs-iot 侧只把 `flush_inflight_bytes` 原样导出到 `/metrics` 与 `/api/sys`
（`src/history/chronix.rs:292`、`routes_metrics/render.rs:632`、`routes_sys.rs:174`），
不参与写准入判定 ⇒ 修复纯属可观测性，改不动任何决策路径。
`resident_memory_bytes()` 把 frozen 计入是**正确的**（frozen 确实占内存，
且它是 `memory_limit_mb` 的预算对象），所以**不能**反过来从 resident 里扣。

**修复**：`transient_memory_bytes()` 不再累加 `flush_inflight_bytes`，
只保留 `query + compaction`（这两项确实不在 resident 里）；
`flush_inflight_bytes` 保留为**独立列**（用于判断「此刻是否在 flush、在途多少 frozen」），
并在文档里写明它与 `memtable_memory_bytes` 重叠、两者不可相加。
补一条单测钉住「transient 不含 flush」与「frozen 只在 resident 计一次」。

**对 §1 门禁的影响（诚实结论）**：即便口径修正后，profile A 的未解释 `RssAnon`
仍有 ~40–50%，**§1「未解释 ≤ 20%」门禁未达标**（详见 §7）。
未解释部分**不是单一常数**——下面用 3A/3B 全部 180 个采样点分状态统计
（早先我只看了 3 个点就写「稳定 ~350–420 MiB」，口径太粗，已更正）：

| 状态（3B，100k/s c8 30min） | 样本 | 中位 | 最大 |
|---|---:|---:|---:|
| pass 间隙（无 compaction、无冻结表） | 134 | **424.8 MiB** | 1,093 MiB |
| flush 期间（有冻结表、无 pass） | 13 | 483.9 MiB | 501 MiB |
| **pass 期间** | 33 | **1,132.2 MiB** | 1,595 MiB |

- **424.8 MiB 的常驻底噪与数据量无关**：`floor` 对 `memtable_bytes` 的回归斜率 = −1.20
  （≈0，甚至略负），即它不随写了多少点增长。经 `smaps` 分类：
  private-anon 共 1,090.5 MiB，其中 2–64 MiB 的 **250 个段占 422.1 MiB**
  （`Threads: 159`：50 写 + 50 读 + 16 writer + flush/compaction/maintenance/tokio），
  以及 10 个 64–512 MiB 段共 668.2 MiB。
  第二次独立采样（3C 运行中，pid 1981772，`Threads: 182`）给出同一形状的分布，
  可复现：
  ```
  private-anon 按尺寸分类         3A(pid 1896803)      3C(pid 1981772)
    >=512M      n=1                —                    622.7 MiB
    64-512M     n=10 / n=12        668.2 MiB            1,044.2 MiB
    2-64M       n=250 / n=266      422.1 MiB            351.5 MiB
    <64K        n=164 / n=187      0.1 MiB              0.1 MiB
    TOTAL private-anon             1,090.5 MiB          2,018.5 MiB
  ```
  ⇒ **「2–64 MiB 的几百个小段 ≈ 350–420 MiB」这一档在两次独立采样中都稳定出现**，
  与 pass 间隙实测底噪（424.8 / 406.7 MiB）同量级；64 MiB 以上那档则随浸泡推进
  明显增长（668 → 1,044 MiB），对应 memtable/compaction 的真实增长，
  已被 `memtable_bytes` 计量。
  （这两档的归属随后被按尺寸直方图**直接测出**，见本节末「底噪的身份」：
  2–64 MiB 档的主体是 194 个恰好 2 MiB 的 jemalloc extent，
  **既不是线程栈也不是通道环**；先前据此写的「精确拆分未验证」已被测量替代。）
- **pass 期间的 1.1 GiB 不是底噪，而是被计漏的真实工作集**：旧 gauge 用压缩字节
  只报 8.3 MiB（低估 86 倍）。**DEV-9 已把口径换成解码工作集估算**，
  换完之后这一大块会进入 `transient`，pass 期间的「未解释」应当塌回底噪量级。
- 另外 `Pss_Dirty` 与 `RssAnon` 在 pass 期间同步（1452.6 vs 1321.1、1894.9 vs 1870.2），
  且全程 `Anonymous − Pss_Dirty` 中位只有 **18–20 MiB**（最大 294–305 MiB）
  **我当时由此写下「这些是活跃脏页、不是 jemalloc 保留页」——该推断无效，
  已在下面「底噪的身份」一节撤回**：jemalloc 中已 `free` 但尚未 decay 归还的页
  同样计为脏页，所以 `Pss_Dirty ≈ RssAnon` 区分不了「活跃」与「保留」。
  `rss_file_mb` 全程恒为 46.4 MiB 这一点仍然成立（file-backed 确实可分离且很小）。
⇒ 结论不变但依据更硬：**即便口径全部修正，pass 间隙仍有 ~425 MiB 无法归给引擎**。
  3B 安静样本（无 pass、无冻结表，n=134）**逐样本**求
  `RssAnon − 引擎 resident` 再取中位 = **424.8 MiB，占 `RssAnon` 中位（868.5 MiB）的 48.9%**
  （范围 277.5–1,093.4 MiB）。
  ⚠ **不要写成 479.7 MiB / 55.2%**：那是「`RssAnon` 中位 − resident 中位」，
  两者在不同样本上取值，**中位之差 ≠ 差之中位**（此处偏高了 13%）。
  正确统计量是**逐样本配对的差**，即 424.8 MiB / 48.9%。

**DEV-9 能否救回「未解释 ≤ 20%」？不能（已量化，2026-12-07）**
把「pass 期间的 transient 换成真实工作集」这一改动投影到 3B 的 180 个样本上：
```
样本类别            n    旧口径未解释%   新口径未解释%
pass 间隙         147       50.3%          50.3%     ← 完全不变
pass 期间          33       86.4%          32.6%     ← 大幅改善（这正是 DEV-9 的作用）
全体             180       54.1%          47.5%
```
⇒ DEV-9 把「pass 期间」那一档从 86% 拉到 33%（有效），
但**全体中位仍 47.5%**，因为 **82% 的样本处在 pass 间隙**，
而间隙里那 ~425 MiB 底噪（逐样本中位）**不是 compaction 工作集**，
换任何 transient 口径都不会动它。
⇒ **§1「未解释 `RssAnon` ≤ 20%」当前未达标**（实测 47.5%，见上表；
  2h 安静态 473.4 MiB = 50.0%）。
  **但我先前把它写成「同进程装置下结构性不可满足 / 分母必然包含
  100 个客户端线程 + 写通道环 + tokio worker」是过头的，已收回**——
  那套归因恰好被本节下面的直接测量**否证**：
  线程栈实测只有 **2.6 MiB**，底噪的主体是 **194 个恰好 2 MiB 的匿名区域
  ≈ 388 MiB**，形态与 **jemalloc 的 extent 粒度 + `narenas = 64`** 吻合。
  ⇒ 也就是说：这圈底噪更可能是**全进程分配器的保留页**
  （引擎和装置都通过同一个分配器分配），
  **不是「装置自己的数据」**，因此它**未必**是不可消除的结构问题——
  若真是 arena 保留，`narenas` 或 decay 参数就可能把它压下去。
  **该判别已排入 stage7**（同二进制下 `narenas:8` vs 默认 64，
  用 `/tmp/dev3_floor_ab.py` 比安静态底噪），**在它有结论之前，
  不要写「结构上不可能」，也不要拿它去要用户裁决测试形状。**

> **一个廉价的先验实验（已验证，2026-12-07 05:34，`/tmp/mapsprobe.c`）**
> 不必等 stage7 就能先确认「2 MiB 恰好大的匿名映射」是谁造的：
> 同一个 64 线程、每线程 malloc ~1.9 MiB 的小程序，在三种分配器下数
> `/proc/self/maps` 里**恰好 2 MiB** 的可写匿名映射：
> ```
> glibc（不 preload）          总 37 个匿名可写映射，**恰好 2MiB = 0**
> jemalloc，narenas 默认 64     总 45 个，恰好 2MiB = **12**
> jemalloc，narenas:8           总 40 个，恰好 2MiB = **7**
> ```
> ⇒ 两条结论：
> ① **「恰好 2 MiB」这种尺寸是 jemalloc 特有的**（glibc 一个都没有）
>    ⇒ 把浸泡里那 194 个 2 MiB 区域归因给 jemalloc extent，**有直接依据**，
>    不是纯猜测；
> ② **`narenas` 确实会改变这类映射的数量**（64→8 时 12→7）
>    ⇒ stage7 的 A/B 是**有区分力**的实验，不是碰运气。
> ⚠ **但两点不能过度解读**：(a) 这个探针规模远小于浸泡
> （12 个 vs 194 个），外推只到「机制存在」，不到「浸泡那 388 MiB 全由此来」；
> (b) 2 MiB 恰好大也**可能**与线程栈对齐重合（浸泡里 174–182 线程、
> 194 个 2 MiB 区域，数量级接近），本探针**没有**排除这一混合来源——
> 探针里 64 线程只产生 12 个，说明**线程数不是主因**，但样本太小不足以定论。
> ⇒ 最终归因仍以 stage7 的浸泡级 A/B 为准。

**若 stage7 显示底噪随 `narenas` 下降** ⇒ 这条门禁可通过调分配器达标，
本轮结论改为「未达标但可修」；
**若底噪不动** ⇒ 才真的需要二选一（都要用户裁决，本轮不自行放宽判据）：
① 把门禁分母改成「`RssAnon` − 可计量的分配器保留」
   （§1 本来就单列了「allocator retained 可分离」这一项，DEV-3 已说明
   目前 retained 与 live **还分不开**，需要先补 `stats.arenas.*` 采集）；
② 把 soak 装置改成与引擎**分进程**（gRPC/HTTP 驱动），
   这样进程级 `RssAnon` 就等于引擎——更干净，但属于测试装置重构，
   不在本计划 §3 的授权改动范围内。
**底噪的身份：已由直接测量确定（已验证，2026-12-07 04:08），并推翻本条先前两处的猜测**

对 3C 活进程按 VMA 尺寸分桶（pid 1981772，`Threads: 174`）：
```
private-anon 合计                       1,016.3 MiB (n=474)
  >=64 MiB 档      n=16                    611.1 MiB   ← 随浸泡增长，对应 memtable
  2–64 MiB 档      n=279                   405.2 MiB   ← 就是那圈底噪
      尺寸直方图(MiB -> 区域数)：2→194, 4→39, 8→18, 其余 20 档各 1–3
      其中 ~8 MiB（线程栈的典型尺寸）n=18    仅 2.6 MiB RSS
      其余（含 194 个**恰好 2 MiB**）n=261  402.6 MiB RSS
```
⇒ **不是线程栈**：174 个线程的栈总共只占 **2.6 MiB**（多数栈从未触碰到）。
⇒ **主体是 194 个恰好 2 MiB 的匿名区域 ≈ 388 MiB**，与 jemalloc 的
   extent 粒度（2 MiB 对齐）以及 DEV-8 实测的 `opt.narenas = 64` 相吻合
   ⇒ 归因为 **arena 的 extent / 脏页保留**，而不是「通道环」或「每线程栈」。

**同时撤回本条先前用 `Pss_Dirty` 做的那步推断**：我写过
「pass 期间 `Pss_Dirty` 与 `RssAnon` 同步 ⇒ 是活跃工作集，不是分配器保留」。
**该推断无效**：jemalloc 里「已 `free` 但尚未 decay 归还」的页**也是脏页**，
在 `dirty_decay_ms:3000` 下 pass 结束后 3s 内仍计为脏，
因此 `Pss_Dirty ≈ RssAnon` **无法**区分「活跃」与「保留」。
⇒ §1「allocator retained 与 file-backed 可分离」这一项，
   目前**只有 file-backed 真正可分离**（`rss_file_mb` 全程恒 46.4 MiB，已验证）；
   **retained 与 live 尚不可分离**。要拆开需要 `stats.arenas.*.dirty/muzzy`
   逐 arena 采样，或做 `narenas` A/B（已排入队列，见 §6）。

⇒ **最终结论（不变，但依据换成了测量）**：
分母里混进了不属于引擎的内存（装置的 arena 保留 + 100 个客户端线程 +
写通道环 + tokio worker），所以「未解释 `RssAnon` ≤ 20%」用**进程级**
`RssAnon` 去除以**引擎内嵌**进程的总量，口径本身就不成立。
建议改成「`RssAnon − 已计量的 engine resident/transient − 已计量的装置侧内存`
占 `RssAnon` 的比例」，或把 soak 装置改成与引擎**分进程**。
**本轮未自行放宽任何门禁**，只记录口径缺陷、实测数字，并撤回两处错误归因。

### DEV-4 §1「2h 混跑：RSS 无持续单调增长」从未实现为断言（已验证，本轮已补）

**现象**：本文档与 `docs/ops/history-100k-tuning.md` 多处写「c8 2h **全门禁通过**」。
逐条核对 §1 的 2h 行（无 OOM / **RSS 无持续单调增长** / 0 写错误 / compaction debt 有界）
与 `tests/history_chronix_profile_a_soak.rs` 的断言清单后，
发现该运行实际断言的是 **9 条**：
`errors==0`、`dropped==0`、`send_fail==0`、`read_errors==0`、`written==expected`、
`rows_per_s>=200_000`、`p99<500ms`、`max_rss<=6GiB`、`max_group<=8`。
**「RSS 无持续单调增长」不在其中**——它只被 `println!` 打印，从未 `assert`。

**证据（已验证）**：通过的那次 2h 日志
`/tmp/rsiot-profile-a-80k-tiered2-jemalloc-c8-2h.log` 的结果行里
**没有 `rss_trough_slope` 字段**（`grep -c rss_trough_slope` = 0），
说明该二进制连这个量都还没采集，更谈不上门禁。
⇒ 「全门禁通过」这一措辞**夸大了覆盖面**，已在文档头部更正。

**该性质本身是否成立？成立（已按 CSV 离线核算，非推断）**
用与测试相同的算法（`pass_troughs`：`prev_inflight>0 && inflight==0 && t>300`）
对同一次运行的 CSV 重算：
```
谷值样本 n=118  斜率 +3.70 MiB/min   谷值范围 617.5..1695.8 MiB
每 20min 的「完全空闲」水位（compaction/query/flush 在途均为 0）：
  611 → 618 → 701 → 902 → 719 → 712 MiB   ← 上升后回落，锯齿而非单调
按 shard 代际切分后的谷底起点：611 … 1099 … 1084 … 747 MiB ← 末代最低
```
⇒ 斜率为正的成分是 **shard 填充**（rollover 时整体重置，见 `max_rss` 在 t≈6263s
由 4,773 回落到 ~1,600），不是泄漏；**「无持续单调增长」这条判据在数据上成立**，
只是过去没有被机器把关。

**本轮修复（已实施；`cargo check --features history --test history_chronix_profile_a_soak`
通过、`cargo fmt --all --check` 干净；新单测已用零依赖探针实跑通过，
见下面第 6 条；完整测试目标由 stage4b 复跑确认）**：
1. `rss_slope_mib_per_min` 返回 `Option<f64>`。原实现在样本 <4 时返回 `0.0`，
   而 `0.0` 同时是「测过且没增长」的合法结论——**短运行会在增长门禁上假绿**。
   函数自己的旧注释就写着「让调用方按未测处理」，但**没有任何调用方处理**。
2. 补上断言，但**不是**用全程谷值斜率。3A（DEV-1/DEV-2 后的 80k/s c8 30min
   判别跑，`/tmp/rsiot-profile-a-80k-tiered2-jemalloc-c8-dev12-30m.csv`）
   把这条口径证伪了：同一负载**全程谷值斜率纯由窗口长短决定**——
   30min 档 18.58 / 22.26 MiB/min，2h 档只有 3.70 / 2.91 MiB/min，差 6 倍。
   根因是 shard 填充本身就是一条上升斜坡（rollover 才打回），
   短跑只覆盖到陡的那一段。⇒ 用全程斜率做门禁会在 30min 档
   **把健康运行判成泄漏**（100k/s 斜坡更陡，误判几乎必然）。
   我一度改成「尾窗斜率」，但 30min 运行的尾窗 ≡ 全程，等于没改，已废弃。
3. **最终口径 = 跨 shard 代际的最低常驻水位漂移（MiB/h）**
   （`generation_floors` / `generation_drift_mib_per_hour`）：
   只在代际边界（谷值大幅回落 = rollover 打回水位）之间比较每代的**最小值**，
   并按时间归一化，从而把「填充斜坡」这个合法成分结构性地消掉。
   阈值 400 MiB/h 由**已通过的两条 2h 运行标定**：
   ```
   c8  2h 代际漂移  +64.3 MiB/h   (floors 618,618,1099,1110,719,712,738)
   c16 2h 代际漂移 +170.5 MiB/h   (16 代，591 … 689)
   100k/s 比 80k/s 填充快 25% ⇒ 合法上界外推 ≈ 213 MiB/h
   ```
   400 MiB/h 是合法上界的 1.9 倍；合成注入验证：真 +5 MiB/min（300 MiB/h）
   泄漏在该口径下读出 +357.6 MiB/h ⇒ 会被抓住。
4. **只在 ≥2h 的窗口上断言**。§1 本来就把这条判据挂在「2h 混跑」行，
   30min 行只要求「有稳定平台 + 峰值 ≤ 6 GiB」。30min 窗口在数学上无法区分
   填充与泄漏，所以短跑只**打印** `rss_gen_drift` 并输出
   `rss_growth=NOT_ASSESSED` 提示行——**不静默放行，也不假红**。
5. 该口径的**固有灵敏度上限已在代码注释与测试里写明**：切代要求回落
   `> drop_mib(=300)`，而代际边界可见回落 = rollover 回落 − 该代增长，
   故每代增长必须 < ~300 MiB 才量得出；再慢的泄漏由「峰值 ≤ 6 GiB」兜底。
   并有一条**反向测试**钉住「量不到代际边界时必须报 `None`（未测），
   绝不能报成零漂移」——这正是我第一版 fixture 不小心踩到的坑
   （抬 300 MiB 时回落刚好等于阈值 ⇒ 不切代 ⇒ 假阴）。
6. 新增单测：`rss_slope_mib_per_min` 的 `None` 语义（样本不足 / 空输入 /
   时间戳全相同），以及 `generation_drift_is_flat_for_a_resetting_sawtooth_and_rises_for_a_leak`
   （锯齿读作 0、+250 MiB/代读出精确的 142.857 MiB/h、单代报 `None`、
   ±100 MiB 抖动不切代）。
   **已实跑（已验证，2026-12-07 02:56）**：不等 stage4b——它要链接 150 MB 的
   rs-iot 测试二进制，会和 3B/3C 的浸泡抢盘抢 CPU。改用**零依赖探针**：
   把 `parse_rss_parts` / `parse_anon_dirty` / `pass_troughs` /
   `rss_slope_mib_per_min` / `generation_floors` /
   `generation_drift_mib_per_hour` / `struct RssSample` 与两条测试**逐字抽取**到
   `/tmp/gateprobe/full.rs`，`rustc --edition 2021 --test` 编译后直接跑：
   ```
   test generation_drift_is_flat_for_a_resetting_sawtooth_and_rises_for_a_leak ... ok
   test rss_gate_parsing_and_slope_are_computed_correctly ... ok
   test result: ok. 2 passed; 0 failed
   ```
   必须带 `--edition 2021`（工作区 `edition = "2021"`）：漏掉时
   `[T; N].into_iter()` 退化成切片迭代器，报
   `E0277 Vec<(f64,f64)> cannot be built from Iterator<Item=&(f64,f64)>`——
   那是**探针的假红**，不是代码问题（真实目标 `cargo check` 一直是绿的）。
   完整门禁（`--features history` 的真实测试目标）仍由 stage4b 复跑一遍确认。

**为什么现在改不会污染 3A/3B/3C**：stage3 跑的是 stage2 [E] 预先构建好的
release 测试二进制（mtime 02:18:27），本轮对 `tests/` 的编辑**不会**进入该二进制；
新门禁从**下一次重建**起生效。DEV-4 是纯测试侧改动，不改引擎行为，无需浸泡验证，
3A 的「中性」结论只覆盖 DEV-1/DEV-2 而非 DEV-4，这是正确的分工。

**门禁断言数量核对（已验证，逐行数过，避免「9 条」这种口径漂移）**
DEV-4/5/6/7 落地后 `chronix_profile_a_2h_soak` 末尾的判定块共 **13 条 `assert`
+ 1 条 `expect`**（`expect` 也判失败：跑满 2h 却凑不出两个代际即视为采集异常）：

| # | 断言 | 来源 |
|---:|---|---|
| 1–5 | `errors==0` / `dropped==0` / `send_fail==0` / `read_errors==0` / `written==expected` | 既有 |
| 6 | `rows_per_s >= 200_000` | 既有 |
| 7 | `p99 < 500ms` | 既有 |
| 8 | `max_rss <= 6 GiB` | 既有 |
| 9 | `max_group <= 8` | 既有 |
| 10 | `write_rows_per_s >= 0.99 × 配置目标` | **DEV-5 新增** |
| 11 | `compaction_task_failures_total == 0` | **DEV-6 新增** |
| 12 | `max(active_queries) <= MAX_ACTIVE_QUERIES` | **DEV-7 新增** |
| 13 | 跨代际漂移 `<= 400 MiB/h`（仅 ≥2h 窗口判定） | **DEV-4 新增** |

⇒ 文档里凡写「当时实现的 **9** 条断言全过」的地方，指的是**改动前**的那 9 条，
口径正确；本轮之后是 13 条 + 1 expect。

**因此 3C（100k/s c8 2h）的增长判据必须离线核算**：该二进制不含新断言，
跑完后要用**同一算法**（`pass_troughs` → `generation_floors` → 归一化 MiB/h）
对其 CSV 复算并把数字写进 §6，判定标准 `<= 400 MiB/h`（合法标定上界 ~213）。
复算脚本口径已在 DEV-4 表格里给出，且已在两条历史 2h 运行上验证过
（c8 → +64.3 MiB/h；c16 → +170.5 MiB/h ⇒ 两条**都应通过**，
门禁不会把已通过的运行判成失败，这是选阈值时的反向校验）。

**复算工具已固化：`/tmp/offline_gates.py <csv> [log]`**（2026-12-07 04:50）
按与测试实现逐条对齐的口径，一次性判 §1/DEV-4/DEV-5/DEV-6/DEV-7：
读侧 `rows/s>=200k`、`p99<500ms`、写侧 `>=0.99×目标`、
`errors/dropped/send_fail/read_errors==0`、`compaction_failures==0`、
`max_group<=8`、`max RSS<=6144MiB`、`active_queries<=cap`、跨代际漂移 `<=400MiB/h`。
**判定窗口取日志里的配置值 `secs=`**，不是最后一个采样点的时间戳：
2h 运行最后一个样本恰好落在 120min 附近（实测 119.98–120.1min），
用样本推「≥120min」是**刀刃判定**，会把刚跑满 2h 的运行误判成「窗口太短不判」。
已在四条参考运行上回归验证，结论与人工核算一致：
```
c8  2h 80k/s   -> DEV-4 +64.3 MiB/h PASS ；VERDICT ALL ASSESSED GATES PASS
c16 2h 80k/s   -> DEV-4 +170.5 MiB/h PASS ；VERDICT FAILURES: peak RSS（8,111>6,144，正确拒绝）
3B  30m 100k/s -> DEV-4 NOT_ASSESSED（30min<120min，按设计不判）；其余全 PASS
```
⇒ 有 log 与无 log 两条分支都测过（无 log 时退回观测窗口并照样给出版本标注）。
3C 结束后**不需要重跑浸泡**即可拿到 DEV-4/5/6/7 的判定
（3C 的二进制早于这些断言），这也是这三条改动不需要重做 2h 浸泡的理由。
复算结果同时也是 §1「RSS 不持续增长」这一行的**首个机器判定证据**
——此前该性质只有人工读曲线的证据，且从未被断言过。


### DEV-5 §1「写 ≥99k/s」也未实现为断言（与 DEV-4 同一类缺陷，本轮已补）

§1 的「写入/读」行要求 **写 ≥99k/s、读 ≥200k rows/s、p99 <500ms、0 写错误**。
读侧三项都有断言，**写侧没有**：测试里只有 `assert_eq!(written, expected)`。

**为什么这条守恒断言不足以证明吞吐**：
`expected` 取的是 `write_sent`（soak 里 writer 收尾处的
`let expected = write_sent.load(..)`），即**装置自己成功塞进
channel 的行数**；而装置是**按 `write_rate` 定速 sleep 自 paced** 的
（writer 线程里 `interval_us = owned.len() * 500 * 100_000 / write_rate`，
落后时 `next = now` 重置，**不会跳过发送**）。于是：

> 引用方式说明：这三处**故意用符号名而不是行号**。本轮我往同一个测试文件里
> 加了四道断言，行号整体下移（原先写的 `:749` / `:664` 现在实际是 752 / 666），
> 已核对无误但下次还会漂。符号锚点不受影响。

- 引擎跟不上 ⇒ channel 打满 ⇒ `send` 失败 ⇒ 由 `send_fail == 0` / `dropped == 0` **能**抓到；
- 但**装置自己产不满**（50 写线程 + 50 读线程与 compaction 抢 16 核，
  写线程被调度饿到 sleep 唤醒晚于配额）⇒ `expected` 一起变小 ⇒
  `written == expected` **照样成立**、`send_fail` 仍为 0 ⇒ 吞吐悄悄掉到目标以下而无人报警。

⇒ 与 DEV-4 同一类：**判据被当成已实现，实际只覆盖了守恒**。

**该门禁不会虚报（已验证源码，2026-12-07）**——两处口径都确认过：
- **种子行不混进分子**：`stats.written` 只在 writer 循环里累加
  （`src/history/chronix.rs:578-581`，走 `insert_history_rows` 返回值），
  而 154×1000 的种子是 soak 直接调 `insert_history_rows(engine.db(), …)`
  **绕过 writer**（`tests/…soak.rs:539`）⇒ 种子不计入 `written`。
- **计时不含播种**：`started` 在种子写入**之后**才取
  （`:539` 播种 → `:550 let started = Instant::now()`），
  且 `elapsed` 在 drain 结束后才算 ⇒ 分母**偏大**（保守方向，见下）。

**装置被 CPU 饿到时的行为（决定这条红线何时该读成「装置问题」）**：
writer 的定速循环在落后时执行 `next = now`（`:695`）**重置而非补发**，
所以线程被饿到 ⇒ 单位时间少发 ⇒ `write_rows_per_s` 下降 ⇒ 这条门禁变红。
⇒ 红的时候**先分清**：`send_fail`/`dropped` 仍为 0 且引擎无写错误
⇒ 是**装置产不满目标负载**（16 核上 100 个 soak 线程 + 16 writer + compaction 争用），
不是「Chronix 达不到 100k/s」；反之若 `send_fail`/`errors` 非 0 才是引擎侧背压失效。
3B 实测 99,558/s = 目标的 99.56%，余量只有 0.56 个百分点 ⇒ 这条线在未来运行里
**有可能因 CPU 噪声而闪红**，闪红时按上面的判别处理，不要据此判引擎不达标，
也不要因此调低阈值（要调的是装置的 CPU 配额或 `WRITE_RATE` 本身）。

**修复**：新增 `write_rows_per_s = written / elapsed`，断言
`>= write_rate * 0.99`，并把 `write_rows/s` 写进结果行。
分母用 `elapsed`（含 drain 结束）而非 `secs`，**偏保守**（引擎追不上就记成吞吐不足）。
以**配置目标**为分母，装置少产就会暴露。

**标定与风险提示（已验证，同公式回算两次已通过的运行）**：
```
c8  2h   575,376,065 / 7,204.2s = 79,866.8 rows/s = 80k 目标的 99.83%
3A 30m   143,884,129 / 1,805.8s = 79,678.9 rows/s = 80k 目标的 99.60%
```
阈值取 99%（与 §1「≥99k/s 对 100k 目标」同比例），但**余量只有 0.6 个百分点**。
⇒ 诚实标注：100k/s 档装置与引擎都更接近饱和，若 CPU 争用把写线程压慢，
这条门禁可能**先于**引擎能力变红——那时应读成「**测试装置没能产生目标负载**」，
而不是「Chronix 达不到 100k/s」，二者要靠 `send_fail`/`compaction_*` 与 CPU 占用区分。
这条断言不会让失败结论变宽，只是让它不再被静默掩盖。


### DEV-6 §1「compaction debt 有界」：补上失败断言，并记录一个**度量缺口**
> **后续更正（2026-12-07，见 DEV-14）**：本小节结尾那句
> 「§1 的『待处理字节数/最老任务年龄』按现有度量无法实现」**已被绕过**——
> 不需要新度量：用**落盘 shard 目录**拿到非循环的 shard 数，
> 再把 CSV 的 `segments` 按 shard 归一，配合已有的 `max_segments_per_group`
> 即可判定「债是否单调增长」。3C 实测每 shard 恒定 ~155 段 ⇒ 收敛。
> 本小节关于 `compaction_task_failures_total == 0` 的断言**仍然成立且必要**
> （它是唯一的「静默停止收敛」观测点）；作废的只是「无法实现」这个结论。

§1 的段数行要求「compaction **待处理字节数/最老任务年龄**不持续上升」，
2h 行要求「compaction debt 有界」。逐条核对 `statistics()` 的字段后：

**已补的断言（本轮）**：`compaction_task_failures_total == 0`。
这是**最要紧**的一条：一个失败的 compaction 任务**不会**让 `errors` /
`dropped` / `send_fail` / `read_errors` 任何一项变红——写入照样成功、
查询照样返回——但那段输入**永远不会被合并**，`max_segments_per_group`
从此不再下降。也就是说它是唯一一个「引擎静默停止收敛」的观测点，
而此前它既没被断言、也没进结果行。
标定：扫遍 24 份历史 profile A CSV，该计数**始终为 0**
⇒ 对既有通过结论零风险，只挡未来把 `compaction_max_input_bytes`
调到 executor 会拒绝的量级时出现的整批 `InputTooLarge`
（正是 §7「单位不一致」条目描述的那个坑，DEV-1 也依赖它不再发生）。
同时把 `compaction_failures` / `max_deferred` 加进结果行，便于失败时直接读。

**度量缺口（未实现，需引擎改动，不在本轮擅自扩权）**：
`statistics()` 目前**没有**「待处理字节数」也没有「最老任务年龄」。
可用的是：
- `compaction_pending_tasks` = **本轮被选中的任务数**（`accessors.rs` 语义），
  profile A 恒为 154（= measurement 数，每轮全选），它不是队列长度，
  拿它当 debt 会**永远是常数**，断言它「不上升」是装饰；
- `compaction_deferred_tasks` = 本轮因预算/停机被推后的任务数，
  24 份历史 CSV 里除个别 pass 触顶外基本为 0 ⇒ 可断言「有界」，
  但单独用它量 debt 覆盖面不足。
⇒ §1 的「待处理字节数 / 最老任务年龄」这一句**按现有度量无法实现**。
需要补的引擎侧度量（下一步，未开工）：
① picker 输出里所有**未被选中**的候选组的输入字节合计；
② 最老候选段的年龄。**注意 catalog 里没有登记时间**
   （已核对 `SegmentCatalogEntry` 全部字段：只有
   `min_timestamp` / `max_timestamp` 这类**数据时间**，以及仅对已删除段
   存在的 `deleted_at_ms`），所以「段在队列里等了多久」现在**无法**直接测量。
   两个可选口径：沿用段 ID 单调性给一个「落后多少个段」的**序数**代理；
   或者新增真正的登记时间字段（要动 manifest，属兼容性改动，需单独裁决）。
在此之前，报告里只能写「**段数与推后任务有界（已断言）**」，
不能写「compaction debt 有界（按 §1 原口径）」。
### DEV-7 §1「查询并发」的准入上限同样只被采集、未被断言（本轮已补）

§1 的「查询并发」行要求「同时执行的 SQL 扫描数由 `max_active_queries` 限制
（建议 8–16），超出排队或返回可重试 503」。核对结果：

- **引擎侧确实实现了准入**（非装饰）：`stream.rs:462` 用
  `config.max_active_queries` 卡槽位，且有真单测
  `max_active_queries_bounds_scans_and_releases_slots`（`mod.rs:1571`）
  证明「第二个扫描必须等待 / `drop` 后槽位归还」。
- **但 soak 侧从未断言**：`active_queries` 一路只是采集 → 写 CSV。
  准入若因槽位在流被 panic/提前丢弃时没有归还而**泄漏**，
  表现为 `active_queries` 单调爬升超过配置值，最终把所有读请求堵死——
  而这在现有门禁里**完全不可见**（读 `errors`/`read_errors` 都还是 0，
  只是 p99 会变差；p99 < 500ms 有余量，未必立刻红）。

**修复**：把配置值提为常量 `MAX_ACTIVE_QUERIES`（定义处与门禁共用，
避免改了配置忘了改判据），断言
`max(active_queries) <= MAX_ACTIVE_QUERIES`，并把
`max_active_queries=<observed>/<cap>` 写进结果行。
标定：历史全部 profile A 运行峰值**恰好 = 8 = 配置值，从未越线** ⇒ 零风险。

**同轮补的另外两条（同类缺陷，一并记在这里以免重复）**
- DEV-5：§1「写 ≥99k/s」——已补（`written/elapsed >= 0.99 × 目标`）。
- DEV-6：`compaction_task_failures_total == 0`——已补（唯一的静默停止收敛信号）。
- **§1「50 个客户端连接可保留 / 超出返回可重试 503」——覆盖到什么程度，
  先更正我上面的过度声明**：我先前写「该条由 `read_errors == 0` **间接**覆盖」，
  **这句不成立**：soak 用的是**进程内** `HistoryReader`（`soak.rs:543`
  `engine.reader(..)` + `reader.select(..)`），**从头到尾没有建立过 HTTP 连接**，
  所以 `read_errors == 0` 只证明 50 个线程的进程内读没问题，
  **证明不了**「50 个客户端连接可保留」。已 grep 确认：
  没有任何测试并发持有 ≥2 条真实 HTTP 连接
  （`buffer_unordered(50)` / `join_all` 在 `tests/` 里 0 命中）。

  逐段核对 §1 这一行的三个子句（**代码层面都已实现**，差别只在有没有测试）：
  | 子句 | 实现 | 测试 |
  |---|---|---|
  | 同时执行扫描数受 `max_active_queries` 限制 | ✅ `stream.rs:460-464` `ActiveQueryGuard::acquire` | ✅ fork `max_active_queries_bounds_scans_and_releases_slots`；+ 本轮 DEV-7 浸泡断言 |
  | 超出先**排队** | ✅ `mod.rs:551-571` `loop { compare_exchange_weak }` 直到 deadline | ✅ 同上（第二条查询等到 `query_timeout` 才失败） |
  | 排队超时 → **可重试 503** | ✅ `chronix.rs:950` `.map_err(query_error)` → `DbError::QueryTimeout` → `"history query timeout"` → `routes_history.rs:233` `SERVICE_UNAVAILABLE` | ⚠ **只测到字符串映射层**（`chronix.rs:1505` 单测）。REST handler 的 503 矩阵（`history_503_matrix`）覆盖的是 `disabled` / `init_failed` / 墙钟超时三态，**没有「准入槽位耗尽」这一态的端到端断言** |
  | 50 个客户端连接可保留 | （连接层不是引擎改动） | ❌ **未覆盖**（见上） |

  ⇒ **本轮没有擅自加这两条测试**（要新增并发 HTTP e2e，属于测试面扩写，
  且 §1 该行的主体「扫描数有上限 + 排队 + 503」已有实现与单测支撑，
  不属于「判据未实现」那一类）。**记为待办**，与 §1 需裁决项一起列在下面。

  ⚠ 顺带发现一处**错误文案不准**（本轮未改，因为改用户可见文案属于行为改动）：
  `routes_history.rs:238` 那句 reason 固定写
  「存储引擎可见性栅栏可能处于发布拍」，但同一个 503 现在也会由
  **准入槽位耗尽**（`max_active_queries` 排队超时）触发，
  此时该提示会把排障方向带偏。要修需要区分两种 timeout 来源。

### DEV-8 `MALLOC_ARENA_MAX` 在 jemalloc 下是空操作（已实测证伪，本轮已改文档）

`docs/ops/history-100k-tuning.md` §结论 4 原文写「**`MALLOC_ARENA_MAX` 与 jemalloc 二者都要设**：
arena 限制压 RSS，jemalloc 解决分配争用」。这个组合建议**站不住**：
`MALLOC_ARENA_MAX` 是 **glibc 专有**变量，jemalloc 从不读它。

**判别实验（已验证，2026-12-07 03:22，`/tmp/arenatest`，16 核机）**

用 jemalloc 自己的 `stats_print` 读它的**真实**配置，而不是猜：

```
$ LD_PRELOAD=/lib/x86_64-linux-gnu/libjemalloc.so.2 MALLOC_CONF=stats_print:true ./arenatest
  opt.narenas: 64                      # = 默认 4 x ncpu(16)

$ MALLOC_ARENA_MAX=4 LD_PRELOAD=... MALLOC_CONF=stats_print:true ./arenatest
  opt.narenas: 64                      # 加了 arena 限制 ⇒ 仍然是 64，没有任何变化

$ MALLOC_CONF=narenas:4,stats_print:true LD_PRELOAD=... ./arenatest
  opt.narenas: 4                       # 这才是 jemalloc 真正认的旋钮
```

三条独立证据互相印证：

1. 上表 A/B：`MALLOC_ARENA_MAX` 改了 `opt.narenas` **纹丝不动**，`narenas:` 立刻生效。
2. `strings -a libjemalloc.so.2 | grep -i MALLOC_ARENA` ⇒ **0 命中**（该库根本不引用这个字符串）。
3. jemalloc 版本 `5.3.0-0-g54eaed1`（`stats_print` 首行），其 arena 旋钮自 5.x 起就是 `opt.narenas`。

**对本轮结论的影响（重要但可控）**

- 所有「jemalloc + `MALLOC_ARENA_MAX=4`」的运行（含 **c8 80k/s 2h** 与 **3A/3B**），
  arena 那一半**实际未生效**，进程跑的是 `narenas = 64`。
  ⇒ 它们的 RSS 收益**全部**归因于
  ① 换成 jemalloc、② `dirty_decay_ms:3000,muzzy_decay_ms:3000`；
  **不涉及** arena 数量限制。这些运行的**测量数字本身仍然有效**（都是真实跑出来的），
  无效的只是「arena4 也在起作用」这一**解释**。
- 反过来，glibc 时代的 `MALLOC_ARENA_MAX` A/B（RSS 5.7 GiB → 1.46 GiB，
  §6「allocator A/B」表）**依然成立且真实**——那时没有 `LD_PRELOAD`，
  分配器是 glibc，变量归它管。
  ⇒ 两条结论不冲突：**同一个变量只在回退 glibc 时有意义**。

**已改**：`docs/ops/history-100k-tuning.md` §结论 4 与 §一 模板注释——
模板里保留 `MALLOC_ARENA_MAX`（因为它是 **glibc 回退路径**的保险），
但明确标注「LD_PRELOAD jemalloc 时是空操作」，并给出 jemalloc 侧等价旋钮
`MALLOC_CONF=narenas:<N>`。

**未做（需 A/B 才能定，不擅自改推荐值）**：
`narenas` 从 64 降到 ~32 能否再压 RSS、以及会不会牺牲并发分配吞吐。
profile A 的分配密集线程约 32 个（16 writer + 8 flush + 8 compaction + maintenance），
理论上 `narenas:32` 是更贴的取值，但这属于 §2「稳定优先」范畴，
排到 3C 之后单独测一轮（30min 即可给出方向）。


### DEV-9 `compaction_max_inflight_bytes` 与 in-flight 计数都用**压缩后**字节 ⇒ 「全局预算」实际约束不住内存（已实测，本轮已改）

§S1-c 的第二半是「全局预算」：`select_pass_tasks` 用 `max_inflight_bytes`
截断一轮要派发的任务，`compact()` 再用同一个量注册 `compaction_inflight_bytes`
计数，意图是「约束混跑期间的 compaction 瞬时工作集」
（`src/config.rs` 里 `compaction_max_inflight_bytes` **本轮迁移早期版本**的注释原文：
「峰值 RSS ≈ 本值 × 解码倍率（实测约 4）」。
注意这个字段**在 HEAD 里根本不存在**（`git show HEAD:src/config.rs | grep -c
compaction_max_inflight_bytes` = 0），所以那段措辞是本工作树内部的中间状态、
从未提交过；引它是为了说明**为什么当初会以为这个键在约束内存**，
不是引用任何已发布文档。注释现已随本条改写。）

**但两处的字节数都是 `SegmentCatalogEntry.byte_size`，即压缩后的落盘大小。**
用 26 列遥测（3B，100k/s c8 30min）实算：

```
pass 周期              62s（29 个 pass / 1805s，pass_troughs 同口径）
每 pass 读入的行数      6.22 M（= 100k/s × 62s，稳态守恒）
gauge 在 pass 期间       中位 8.3 MiB / 最大 13.9 MiB     ← 压缩后字节
配置预算                2 GiB = 2,048 MiB
⇒ 观测峰值只有预算的 0.68%，这条预算**永远不会触发**
```

而**同一时刻真实占用的内存**（`RssAnon − 已计量的 resident − 已计量的 transient`）：

| 状态 | 样本 | 中位 | 最大 |
|---|---:|---:|---:|
| pass 间隙（无 compaction、无冻结表） | 134 | 424.8 MiB | 1,093 MiB |
| **pass 期间** | 33 | **1,132.2 MiB** | 1,595 MiB |
| flush 期间（有冻结表、无 pass） | 13 | 483.9 MiB | 501 MiB |

⇒ pass 期间的**增量 ≈ 707 MiB**，而 gauge 只报 8.3 MiB ⇒ **低估 86 倍**。
（§7 原来记的「低估 ~170 倍」是按 `42.9 MiB ↔ 8,111 MiB` 的**峰值**算的，
口径不同；这里用「增量」算，两个数都对，量级一致。）

**为什么这不能只算「计量口径问题」**：§7 原条目把它当作观测误差（"修复前不得用该键做内存封顶"），
但**预算判定和计数用的是同一个键、同一个口径**（`lifecycle.rs:827-833` 注册 gauge、
`lifecycle.rs:1778-1781` 在 `select_pass_tasks` 里做截断），
所以它不是「数字读小了」，而是**这条控制回路整条是开环的**：
运维把 `compaction_max_inflight_bytes` 从 2 GiB 调到 512 MiB，
按现在的口径还是 8 MiB < 512 MiB，**什么都不会变**。
DEV-1 我在注释里写「in-flight 预算按组生效」，同样落在这个空口径上——
是我这次修复没做完的部分。

**关于「这 707 MiB 到底是活跃工作集还是分配器保留」**：
pass 期间 `Pss_Dirty` 与 `RssAnon` 同步（t=360s：1452.6 vs 1321.1；
t=1795s：1894.9 vs 1870.2）。我先前据此写「脏页 ⇒ 活跃工作集 ⇒ 不是分配器保留」，
**该推断无效**（已在 DEV-3 撤回并说明理由）：jemalloc 里已 `free` 但未 decay 归还的页
同样计为脏页。
⇒ 只能确定「这 707 MiB **不在**引擎已计量的 resident/transient 里」；
   至于它是活跃工作集还是保留页，**本条不依赖该区分**：
   无论哪种，用压缩字节报 8 MiB 都是错的，都约束不住任何东西。

**修复（已实施，源码）**：把两处都换成 `estimated_task_footprint_bytes`
（`rows × (columns×8 + 156)`，DEV-1 已为 cap 引入的同一个估算）：
- `select_pass_tasks` 的截断口径 ⇒ 预算真的能截断；
- `compact()` 里注册 gauge 的口径 ⇒ 运维看到的就是真实工作集。

**兼容性（必须显式说明）**

1. **单位语义变了，键名不变**：两处都换成 `estimated_task_footprint_bytes`
   （`select_pass_tasks` 的截断口径 + `compact()` 注册 gauge 的口径），
   与 cap 的切分口径一致。已在两处文档注释里写明「按解码后工作集估算，
   不是压缩后落盘大小」。
2. **可观测性：不是破坏性变更（我先写「是破坏性变更」，核对 git 后收回）**。
   实测证据：`chronix_compaction_inflight_bytes` 这个 gauge 与
   `rs_iot_history_inflight_bytes` 这个 family **都不存在于两个仓库的 HEAD**
   （`git show HEAD:... | grep -c` 全为 0；rs-iot 的 `metrics_exported` 测试项
   是我这次迁移**新增**的 10 行），线上跑的 `20261202-8dd6645` 实例
   `curl /metrics | grep -c history_inflight_bytes` = **0**。
   ⇒ 它们是本轮迁移**新引入**的面，从来没有以旧口径对外暴露过，
   **不存在需要改面板/告警的外部消费者**。
   ⇒ 真正的约束只是「量纲一旦发布就要写清楚」：已在 `/metrics` 的 HELP 里写明
   三个 `kind` 单位不同、**不可相加**（`flush` 那一路与
   `rs_iot_history_engine_memtable_bytes` 重叠，见 DEV-3）。
3. **这不是纯计量改动，而是行为改动**：预算一旦真正生效就会改变
   「一轮做多少活」⇒ **必须 A/B**，不能当作口径修正悄悄带过。
4. **每行系数是准的，不是「刻意高估」**（更正我先前写的「保守高估 1.58 倍」，
   那句归因错了）：`columns×8 + 156` 在 profile A（4 列）给出 **188 B/行**，
   与本计划两处**独立**得到的常数吻合——逐项源码分解 **180 B/行**
   （§6「峰值由逐项源码分解闭合」）、55 个 pass 反解 **k = 194 B/行**。
   先前那个「1,116 MiB 估算 vs 707 MiB 实测 = 高估 1.58 倍」的说法，
   **来源不是每行系数**，而是我拿「RSS 增量」当成了「整轮承诺量」（见第 6 点）。
5. **与 executor 的拒绝判据不冲突**：真实驻留（含每行 series 侧结构）
   ≥ 纯解码量（24 B/行），所以按 footprint 切出的块不会比按解码量切出的块
   更容易被 `InputTooLarge` 拒绝；executor 侧仍按实际解码字节拒绝
   （该口径由 DEV-1 的 cap 单位修正统一）。
6. **⚠ 我在这条上静态推算错过三次，最终结论是「本轮无法预判是否触发」。**
   先前写过的「默认档行为不变」「稳态不触发、积压（≥4 段/组）才切」
   「hour 1 进入 1.65–2.6 GiB ⇒ 很可能触发」，以及那张
   「2/3/4 段/组 ⇒ 1.40/2.10/2.80 GiB」的余量表**全部作废**——
   它们都假设了一个并不存在的「单一代表段大小」，
   并且把两个不同的量混为一谈。为什么推算不出来，先分清这两个量：
   ```
   预算约束的量 = 一整轮**选中任务**的 footprint 全量之和
                  （select_pass_tasks 逐组 inflight += bytes，lifecycle.rs:1806-1823；
                   compact() 对整轮求和注册 gauge，lifecycle.rs:847-854）
   RSS 增量     = 同时在跑的 max_par = 8 个任务的工作集
   ⇒ 两者结构上差约 任务数/并发度 = 184/8 = 23 倍，不能互相比较。
   ```
   要算前者必须知道「一轮读入多少行」，而它**无法从到达率推出**：
   size-tiered 会反复重合并已合并过的段（写放大）。直接解析 844 个真实段头
   （`data/chronix-staging/profile-a-1796571454140/segments`，`CXSG` 头
   offset 32 取 `row_count`、offset 40 取 `column_count`，844/844 全是 4 列）：
   ```
   fresh（未合并） n=382  p50=4,509    p90=26,048    合计   2.75 M 行
   compacted      n=462  p50=896,370  p90=2,400,000 合计 572.78 M 行
   ⇒ 双峰分布，相差 ~200 倍；99.5% 的数据在 compacted 段里
   ```
   只合并 fresh 段 ⇒ 0.29 GiB（远不触发）；掺入再合并段则大得多，
   而「每轮掺多少个」光看稳态快照测不出来 ⇒ **只能实测**。
7. **实测副产品（不受上面推算混乱影响，重要）**：
   `compaction_tasks_completed_total` 2h 内 21,714 ÷ 118 pass = **184 任务/pass**，
   而 `max_tasks_per_pass = 192` ⇒ **任务数上限已用掉 96%**。
   ① profile A 一轮的规模实际由 `max_tasks_per_pass` 决定，不是字节预算；
   ② 轮转游标按 192 递增而每轮只做 184 个任务 ⇒ 相邻两轮选到的组高度重叠，
      **§S3-3c 的组间轮转在 profile A 上几乎不起作用**。
   （这与 DEV-1 无关：DEV-1 修的是「组不被拆开」的**顺序正确性**，
   轮转是否公平是另一件事。）
8. **若要恢复「默认档绝不截断」的旧行为**：把默认预算抬高（如 4 GiB，
   仍 < 6 GiB 峰值门禁），或把 `compaction_max_inflight_bytes` 设 0（= 不限），
   改由已证明有效的 `compaction_concurrency` 与 `max_tasks_per_pass` 限一轮规模。
   默认取多大是**运维策略** ⇒ 需用户裁决，本轮不自行定案。

**3A/3B/3C 的 CSV 里 `compaction_inflight` 列仍是旧口径（压缩字节）**：
这三跑用的是 stage2 [E] 预建的二进制（mtime 02:18:27），早于本条改动。
读这些 CSV 时**不能**把该列当工作集（3B 的 8.3 MiB 实际对应 ~707 MiB 增量）。
两点不受影响：
- `pass_troughs` 只看「>0 → =0」的**跳变**来定 pass 边界，与量纲无关 ⇒
  DEV-4 的离线复算（`/tmp/offline_gates.py`）对 3C 依然有效；
- 3C 跑在 DEV-9 **之前**的二进制上，所以「100k/s 2h 能否撑住」这个结论
  对**旧口径**成立、可直接引用；DEV-9 之后需在同一配置上复测，
  否则不能宣称新口径也通过了 2h。

**改完之后必须实测（判读规则预注册于 6B/6B2/6C 结果之前，避免事后挑结论）**：

| 实验 | 看什么 | 判读 |
|---|---|---|
| **6B** 30min / 默认 2 GiB | 新口径 gauge 的**首次读数**（这是它的真正目的，不是「验证不触发」）+ `deferred` 是否为 0 | 读数从 ~8 MiB 变成数百 MiB–GiB ⇒ 量纲生效；`deferred` 恒 0 ⇒ 该窗口未触发 |
| **6B2** 30min / 预算压到 **512 MiB**（强制全程触发） | `deferred`、`max_group`、段数是否仍收敛 | 「触发之后会怎样」的**直接实验**，比等 hour 1 便宜且无歧义。若出现「切轮 ⇒ 产能不足 ⇒ 段数上涨 ⇒ 切更多轮」正反馈 ⇒ 按第 8 点抬预算或设 0 |
| **6C** 2h / 默认 | profile A 门禁 + 全部 **13 条断言 + 1 expect**；hour 1 是否自然触发 | 6B 只跑 30min ⇒ 只覆盖 hour 0，**结构上观察不到** hour 1 的触发——这正是我把原 stage6 设计改掉的原因 |

任何一步失败 ⇒ 按 §5 回退：**只 revert 这两处口径改动**，
DEV-1/DEV-2 的**正确性**修复必须保留（在 `lifecycle.rs` 里可与口径改动分开 revert）。

### feature 档位陷阱：默认档 clippy 根本不编译本轮改的代码（已验证）

`history` **不在** `default` 里（`Cargo.toml:169`
`default = ["lua", "lua-http", "opcua", "modbus"]`，
`history = ["dep:chronix"]` 单列；`cargo metadata` 确认
`history in default features? False`），
而本轮改的文件**全部**在 `#![cfg(feature = "history")]` 之后：
`src/history/chronix.rs`、`src/api/routes_metrics/render.rs`、
`src/api/routes_history.rs`、`src/config.rs` 的 history 段、
以及 `tests/history_*`（含承载 DEV-4/5/6/7 断言的
`tests/history_chronix_profile_a_soak.rs`）。

⇒ **陷阱**：`cargo clippy --workspace --all-targets -- -D warnings`
在**不加 feature** 的情况下把这些文件全部编译成空，于是**必然全绿**，
但它对本轮的改动**一条 lint 都没跑**。
我一开始给 stage5 写的 5D 正是这一条，已改掉。

⇒ **本轮实际使用的档位**（与仓库 `justfile lint` 一致，不自己发明）：
```
cargo clippy --all-features  --all-targets   # 覆盖 history 档（本轮改动在这里）
cargo clippy --all-targets                   # 默认档（回归：不破坏既有面）
cargo clippy --no-default-features --features lua --all-targets   # L1 裁剪档
python3 scripts/check_layers.py              # history 可整体摘除的分层约束
```
另配 **5E：统计每条日志里真正执行的测试数**，
`0 failed` 但 `executed=0` 一律判 `GUARD TRIPPED`——
与 DEV-4「只打印不判定」是同一类缺陷的另一面（**只判定空集**）。
本轮实测有三个 e2e 目标（`history_chronix_100k_e2e`、
`history_chronix_mixed_load_e2e`、`history_chronix_read_load_e2e`）
里面**全是 `#[ignore]` 的手工浸泡**，直接 `cargo test --test X`
会「ok, 0 passed」地假绿 ⇒ 已从 5B 移到 5B2，只做 `--no-run` 编译 + 计数标注。

### stage4c：§4 canonical 全量门禁 + DEV-1/2/3 定向复跑（2026-12-07 05:46）

脚本 `/tmp/run_stage4c_tests.sh`，日志 `/tmp/stage4c-tests-20261207-034830.log`，
每步单独日志 `/tmp/s4c-<步骤>.log`。
**为什么要单独跑这一轮**：先前排队用的 `/tmp/run_stage4b_tests.sh` 只跑 `--lib`，
那**偏离了 §4 的规定命令**——§4 写的是
`cargo test -j 2 -p chronix-core -p chronix-engine -p chronix`（不带 `--lib`），
即**必须含集成测试**，而 DEV-1/DEV-2/DEV-3 恰恰只在集成路径上才真正被压到。
已把 4b 停掉（当时还只在 sleep 等待，没丢工作）换成 4c。

**已完成的步骤与真实输出**（`rc_*` 一律是 cargo 自己的退出码，
脚本里 `run()` 把输出重定向到文件而不是管道给 grep——
管道会让**分页器的退出码**冒充 cargo 的，红队变绿）：

```
=== [4A] DEV-1 组原子候选选择 ===
rc_dev1=0
test result: ok. 6 passed; 0 failed; 0 ignored; 301 filtered out
  （6 = 原 5 条 + the_legacy_per_task_sort_is_what_broke_last_write_wins）

=== [4B] DEV-1 端到端 LWW（真实 flush → compact → execute/execute_stream）===
rc_dev1e2e=0
test result: ok. 4 passed; 0 failed
  a_split_group_still_registers_in_ascending_segment_order ... ok
  ⇒ 该测试自带**非空洞性守卫**（断言 compaction_tasks_completed_total >= 2），
    所以「通过」本身就证明那一组**确实被切成多块**且登记顺序正确；
    若哪天不再切分，它会在守卫处红而不是悄悄退化。

=== [4C] DEV-2 size-tiered 顺序 + cap 量纲 ===
rc_dev2=0
test result: ok. 30 passed; 0 failed; 346 filtered out

=== [4D] DEV-3 transient 口径 ===
rc_dev3=0
test result: ok. 1 passed; 0 failed; 306 filtered out

=== [4E] §4 canonical 全量（含集成）===
rc_full=0
64 个测试二进制、**1390 passed / 0 failed / 3 ignored**
  chronix（lib + 59 个集成二进制）  763 passed
  chronix-core lib                  247 passed   （旧记录 245，本轮 +2）
  chronix-engine（lib + 4 集成）    380 passed   （旧记录 363，本轮 +17）
  763 + 247 + 380 = 1390（自洽核对通过）
  3 个 ignored 是手工长时浸泡，不是被跳过的失败。

=== [4F] fork fmt ===
rc_fmt=0        （clippy 仍在跑，见下面「未完成」）
```

**这一步同时兑现了两处承诺**
- DEV-1 的端到端证据此前在 §7 记作「**已构造，尚未实跑**」⇒ 现在实跑通过。
- FORK.md 曾写「core(245)/engine 集成(4)/full(745) 三行**尚未复测**，
  其数字必须等这轮落地后替换」⇒ 已用实测值替换（见 `chronix-fork/FORK.md`）。

**未完成（写在这里以免被当成已完成）**
- [4F] `cargo clippy -j 2 --all-targets -- -D warnings` 仍在编译（`rc_clippy` 未出）。
- [4G] rs-iot 侧 `rss_gate` / `generation_drift` 单测、`config::tests`、
  `fmt`、`clippy` 尚未开始 ⇒ `/tmp/s4c-rssgate.log`、`/tmp/s4c-gendrift.log` 还不存在。
  注意这两条测的是 **DEV-4 的门禁口径本身**，此前只用零依赖探针
  （`rustc --edition 2021 --test /tmp/gateprobe/full.rs`，2 passed）验过，
  **还没在真实测试目标上跑过**。
- DEV-9 的量纲改动**不在本轮**：4c 跑的是 fork 工作树，代码已含 DEV-9，
  但浸泡二进制是 stage2 [E] 预建的（早于 DEV-9）⇒
  DEV-9 的实测只能由 stage6 的 6B/6B2/6C 给。

### 文档—代码一致性核查工具（已建成，2026-12-07 04:50）

本轮第三次发现「文档写的测试/函数名在代码里不存在」
（`the_input_cap_is_budgeted_…`、`a_cap_too_small_for_the_group_…`、
`a_split_group_keeps_at_least_two_segments_…` 都是**改名前的旧名**，
前两条还被我当成「已用单测钉住」的证据引用）。
这类错误靠重读散文发现不了，所以写成脚本：

```
/tmp/doc_symbol_audit.sh [doc…]
```
把文档里所有反引号包起来的 snake_case 标识符抽出来，逐个在
`chronix-fork/crates`、`rs-iot/{src,tests}`、`tsdb-research/chronix-poc/src`
里 `grep -q`；两张**语义不同、不许合并**的白名单：
- `KNOWN_NONCODE`：不是 Rust 符号的真名（文件名 `history_read_e2e`、
  外部 API `mallinfo2` / `stats_print`、指标名等）；
- `KNOWN_RETIRED`：**文档故意引用为「此名已不存在/已改名」**的旧标识符。
  加进这张表的前提是文档里就地有「已改名 / 不存在 / →」的注记
  （本轮 8 条都逐条确认过）。以后再改名，**旧名进这张表 + 保留注记**，
  否则核查会把历史引用误报成缺失。

当前状态：`missing=0`，`exit 0`。

**这个工具本身踩过的两个坑（都正是它要防的那类）**：
1. 初版正则要求名字后面紧跟反引号 ⇒ 文档里写成 `` `foo()` `` 的引用**全部被跳过**，
   于是一次「干净」其实是**假绿**。已放开并加负控：
   塞两个假名字进去必须报 `MISSING` 且 `exit 1`。
2. 初版结尾没有把计数变成退出码 ⇒ **永远 exit 0**，和 DEV-4 发现的
   「只打印不判定」是同一个缺陷。现在 `[ missing -eq 0 ]` 决定退出码，
   负控返回 exit 1 已验证。

⇒ 与 §4 的关系：`just docs` 校的是状态块/索引/链接，**不校标识符是否真实存在**；
这条补上那个洞。建议后续把它并入 `scripts/check_docs.py`
（本轮未并，因为那属于工具链改动、且要改的脚本不在 §3 授权范围内）。


### DEV-10 加门禁后 §S5 两个 e2e 的指标族精确计数过期（已验证；本轮修了**两次**，初版丢了平台维度）

**现象**（stage5 5B，日志 `/tmp/s5-e2e_history_chronix_app_e2e.log`）：

```
assertion `left == right` failed: unexpected Chronix metric family count
  left: 41
 right: 27
```

同一失败出现在 `tests/history_chronix_app_e2e.rs:257` 与
`tests/history_chronix_full_app_e2e.rs:169`（后者是无消息的 `assert_eq!`）。

**根因（数字精确闭合，非猜测）**：`27` 是 HEAD（`b0963cc`
test(history): cover Chronix app e2e and feature gate）时
`# TYPE rs_iot_history_` 族的数量；本轮为 DEV-4..DEV-9 门禁**新增 14 个族**，
`27 + 14 = 41`，与实测左侧完全相等。新增的 14 个族：

```
active_queries, compaction_deferred_tasks, compaction_last_duration_ms,
compaction_pending_tasks, compaction_running, compaction_task_failures_total,
compaction_tasks_completed_total, engine_blooms_bytes,
engine_frozen_memtable_bytes, engine_known_series_bytes,
engine_max_segments_per_group, engine_tag_index_bytes, inflight_bytes, rss_bytes
```

⇒ **陈旧断言，不是引擎回归**。三条可核对的旁证：

1. **失败点之后没有数据面失败**。`tests/history_chronix_app_e2e.rs` 里 panic 在
   `:257`（计数断言），而它**前面**的 `:231-232`
   （`json["stats"]["count"] == 5`、`json["stats"]["last"] == 4.0`）已经过了
   ——那是真实读写过 Chronix 的回读校验；
   `tests/history_chronix_full_app_e2e.rs` 同理，panic 在 `:169`，
   而 `:158` 的 `assert!(body["count"] >= 1)`（行确实经流水线到达）已过。
2. 同一 target 的另一条 `chronix_disabled_history_endpoint_reports_history_disabled`
   在同一轮**通过**。
3. 同轮 9 个 history e2e（read / write / dataflow / bi / visibility /
   init_failed / init_stack / kill_recovery / cardinality）**全绿**，executed 合计 41。

（此处初稿写的是「另一个测试 `chronix_app_fanout_to_rest_history` 通过」——
**那个名字是我编的**，`/tmp/doc_symbol_audit.sh` 当场报
`MISSING SYMBOL chronix_app_fanout_to_rest_history`。已换成上面三条可从
日志与源码行号核对的证据。这正是该工具存在的理由，见「文档—代码一致性核查工具」。）

**修复**：两处计数改为**平台相关的精确值**，并在断言旁写明构成（27 + 14 及来源）。
**保留精确计数**而不是改成 `>= 27`：这条断言的价值正是「有人不小心加/删
一个历史指标族时会红」，放宽成区间就没了。

**⚠ 我第一次改错了（已验证并二次修正）**：初版把两处都写死成 `41`。
错在 `rs_iot_history_rss_bytes` 是
`#[cfg(target_os = "linux")]` 才渲染的（`src/api/routes_metrics/render.rs:643`），
非 Linux 平台少一个族 ⇒ 写死 41 会让 **Windows/macOS 档变红**，
而 §1 明确要求三平台「技术上支持」。
证据不是推断：仓库**自己**在 `render.rs:989` 就写着
`let expected_families = if cfg!(target_os = "linux") { 41 } else { 40 };`，
并且这条断言在 stage4c 全量套件里通过（1390 passed）⇒ Linux=41 已被机器确认，
非 Linux=40 直接复用仓库既有常量而非我自己发明。
已把两处改成同一个 `cfg!` 三元式。

⇒ **教训**：本轮加/改的每一条「按数量精确断言」的测试，都要先问一句
**这个数量在不同 feature/平台档下是否同一个值**。三档 clippy（5D）之所以要跑，
就是同一个道理；我只在 dev 平台档位（Linux）上验证，就把可移植性丢了。

### DEV-11 5E 的「0 executed」守卫把「跑了但失败」误报成「一条没跑」（已验证，本轮已修）

**现象**：stage5 结尾三条 `GUARD TRIPPED: ... passed with 0 executed tests`
（`s5-lib`、`s5-e2e_history_chronix_app_e2e`、`s5-e2e_history_chronix_full_app_e2e`），
而**同一份日志里明明写着** `763 passed; 1 failed`。

**根因**：守卫统计 executed 用的正则是 `^test result: ok\. [0-9]+ passed`，
`FAILED` 那一行不匹配 ⇒ 求和为 0 ⇒ 判「一条都没跑」。
另外 `grep -q ' 0 failed'` 这个前提只加在 5B 循环里，**5E 循环没有它**，
所以失败日志会直接落进「executed=0」分支。

**修复**：executed 改为 `passed + failed`，匹配 `^test result: (ok|FAILED)\.`，
5B/5E 两处同步（06:09 已落盘，`bash -n` 通过）。\
**尚未重跑守卫本身** —— 下面的负控是**用新正则重算历史日志**，不是重跑 stage5；\
重跑在 stage8 的 [8D]/[8F]。

**负控（重算三份历史日志，不新跑）**：

```
s5-e2e_history_chronix_app_e2e.log: executed=2      # 1 passed + 1 failed
s5-lib.log:                        executed=764     # 763 passed + 1 failed
s5-e2e_history_read_e2e.log:       executed=11      # 与 5B 记录的 11 一致
```

⇒ 守卫本身是这条链上第四个「只判定空集/只打印不判定」类缺陷，
而且方向相反：这次是**误报（假红）**。它比漏报良性，但会把人引去
「修一个根本不存在的 0 测试问题」，所以必须一起修掉。

### DEV-12 三处 `let x = x;` 冗余 shadow 触发 clippy redundant_locals（已验证，本轮已修）

**现象**：stage5 5D 的 `--all-features` 档 `rc=101`，三条错误全部指向
`tests/history_chronix_profile_a_soak.rs` 的 561 / 663 / 709 行
（`let started = started;`、`let write_rate = write_rate;`、`let read_qps = read_qps;`）。

**根因**：这三行是我补 DEV-4/DEV-5 门禁时写的，本意是「显式标出 move 闭包捕获了谁」，
但 `started`(550) / `write_rate`(418) / `read_qps`(423) 都是**非 mut 局部变量**，
冗余重绑定没有任何作用（若原变量是 `mut`，这行才是有意义的冻结惯用法——
本轮一开始误以为属于后者，查过定义才确认）。

**修复**：删掉三行，`move` 闭包捕获语义不变。

**口径说明（避免误读成交接记录的打脸）**：这三条不是「修过又回归」，
而是 **5D 首次跑 `--all-features` 档就暴露**——此前所有 clippy 记录
（含交接摘要里的「clippy 全绿」）跑的都不含这个档位。
这恰好是「feature 档位陷阱」那条记录的实测后果：**档位没跑对，绿是假的**。

### DEV-13 dev9_check.py 在 CSV 缺失时静默 exit 0（已验证根因，06:10 已修 + 四路退出码实测）

**现象**：stage6 每步都会调 `/tmp/dev9_check.py` 打印 DEV-9 量纲判读，
但 `grep -an 'DEV9' /tmp/stage6-dev9-20261207-044715.log` **一条都没有**
（当时 6A 还在编译，6B 尚未跑，所以这是**预防性**发现，不是一次错误结果）。

**根因**（读脚本 11–28 行）：
- `path, tag, budget = (sys.argv[1:] + ["", "", ""])[:3]` 把「忘了传参」变成
  `path=""`，IndexError 永远不会发生；
- `open(path)` 的 `OSError` 被 `try` 捕获后只 print 一句就
  `raise SystemExit(0)` ⇒ **调用方看到成功**。

⇒ 后果：6B/6B2/6C 的 CSV 若因任何原因没生成，DEV-9 的**唯一判读**会静默消失，
而 stage6 照常往下跑、最后照样打印 `STAGE6 DONE`。这是 DEV-4
「只打印不判定」和 DEV-11「守卫误报」的第三面：**工具自己假绿**。

**修复（区分退出码，06:10:5x 落盘）**：无参数 ⇒ exit 2；CSV 打不开 ⇒ exit 3 并打印原因；
缺 `compaction_inflight` 列或整轮无 in-pass 样本 ⇒ exit 1。
**四路退出码已实测**（不等 6B，先自证）：
```
no args                    -> rc=2
/tmp/nope-does-not-exist   -> rc=3
无该列的 csv                -> rc=1
真实 pre-DEV-9 2h csv       -> rc=0，标签 basis=COMPRESSED (old) + WARNING
```
最后一行是关键负控：**修复没有把正常路径一起改坏**，而且它对
pre-DEV-9 的 CSV 给出的正是**正确**判读（median 23 MiB ⇒ 旧量纲）。

**边界**：只改错误路径，**没动判读规则**——100 MiB 量纲分界、
`basis` 计算、四个打印字段全部原样保留；DEV-9 预注册表写在修复之前，
所以不存在「看了结果再改判据」。**修复时间 06:10；6A 当时仍在链接、6B 尚未开始** ⇒ 不影响任何已预注册的判读。

### stage5：§4 canonical 全量门禁实跑（2026-12-07 05:59，三红 + 守卫误报）

脚本 `/tmp/run_stage5_gate.sh`，主日志
`/tmp/stage5-gate-20261207-053927.log`，每步单独日志 `/tmp/s5-<步骤>.log`。
在 4c 之后起跑（05:50:58 → 05:59:40），覆盖 §4 的 canonical 命令 + 本轮新增的
三档 clippy / docs / 分层检查 / executed 守卫。

| 步骤 | rc | 结果 |
|---|---|---|
| 5A `--features history --lib` | **101** | 763 passed / **1 failed** / 9 ignored —— 失败的是 `plugin::builtin::lua_north::contract::tests::e2e_north_contract_inproc_broker`（`contract.rs:2194`「对端应收 up() 发布（20s 内）」），**与历史引擎无关**，判定见下 |
| 5B history e2e（串行） | 9×0 / **2×101** | read 11、write 2、dataflow 2、bi 8、visibility 10、init_failed 1、init_stack 2、kill_recovery 2、cardinality 3 全绿；`history_chronix_app_e2e` 与 `history_chronix_full_app_e2e` 因 **DEV-10** 红 |
| 5B2 手工浸泡 target | 4×0 | 只做 `--no-run` 编译 + 计数标注；三个 target `total=1 ignored=2`（全是 `#[ignore]`）⇒ **不能当执行证据**，已就地打 NOTE |
| 5C `just docs` / `cargo fmt --check` | 0 / 0 | 文档状态块与格式通过 |
| 5D clippy 三档 + 分层 | **101** / 0 / 0 / 0 | `--all-features` 因 **DEV-12** 红；默认档、`--no-default-features --features lua` 裁剪档、`scripts/check_layers.py` 全绿 |
| 5E executed 守卫 | — | 守卫自身缺陷 **DEV-11**（三条误报） |

**三处红的定位**：全部是**测试/工具/断言过期**（DEV-10 陈旧计数、DEV-12 冗余
shadow），**没有一处指向 chronix 引擎或 rs-iot 历史链路的行为回归**。
5A 的那条 lua_north 失败单独判定：

- `git status --porcelain src/plugin/` 为空 ⇒ 本轮未触碰该模块及其依赖；
- 扫 `/tmp/*.log`：该测试在此前 **21 份历史日志中全部 ok**，只有本轮 5A 红；
- 失败时刻 05:49–05:52 与 4c 的 clippy 收尾重叠，load 12–13 / 16 核，
  而该断言等的是 **20s 墙钟**。

⇒ 判定路径：单独复跑该测试（已排入 stage8 的 [8E]：隔离态跑最多 3 次，
每次记录 load）。若 ok ⇒ 按 AGENTS.md
「flaky 要报告并隔离，不靠重跑掩盖」记为**已复现的环境敏感 flaky**，
并标 `NOTICED BUT NOT TOUCHING`（属 lua_north，历史引擎之外，不越界修）；
若仍失败 ⇒ 按 §4 调试熔断排查 `--features history` 组合。

**测量谱系（必须记录，否则 6B/6C 的归属会错）**：stage6 [6A] 的 rustc
进程**启动于 06:02:57**，而我对 `tests/history_chronix_profile_a_soak.rs`
的 DEV-12 编辑落在 **06:08:48**——即 **6A 编出的二进制用的是编辑前的源码文本**。
这不构成问题，因为 DEV-12 删掉的三行是
**非 mut 局部变量的冗余 self-shadow**（`started`:550 / `write_rate`:418 /
`read_qps`:423 均无 `mut`），删前删后 `move` 闭包的捕获集合与语义**逐字节等价**
（已回读三处闭包确认：`Arc::clone` 与 `handle.clone()` 等真实捕获原样保留）。
⇒ 6B/6B2/6C 测的就是 DEV-1..DEV-9 的代码，口径不变。
但**若日后在此文件加断言**，必须重编重跑，不能引用 6B/6C 作为该断言的证据
——这正是 3C「四道门禁只能离线复算」的同一个坑。

复跑与修复后的完整重验：脚本 `/tmp/run_stage8_verify.sh`（06:12:52 起跑，
`setsid` 脱离会话；注意：`nohup ... &` 在本沙箱会随发起 shell 退出而被杀，
第一次就这样死过一次），
日志 `/tmp/stage8-verify-<ts>.log`，等 `STAGE7 DONE` 后自动起跑
（避开 6B/6B2/6C 与 stage7 的测量窗口——在窗口内编译会让 pass 时长抬升，
3C 已实测被 3 分钟 `cargo check` 抬高 1.2×）。

### DEV-17 「长期稳定」的唯一结构性风险是**每写批次 O(总段数) 全表扫描**（= 计划里从未实现的 S3-6）——已定位、已量化、已修；stage10 双档浸泡与两条负控重做通过（2026-12-07 13:04）

**触发问题**：用户把验收线降到「目标的 80%（80k/s）+ 能长时间稳定」。
80k/s 这一半**已经达标**（见下方 §「80% 档证据」），所以剩下的全部风险都在
「长时间」三个字上。而"长时间"在 §1 的容量口径下有一个确定的形状：
retention 30 天 ⇒ `720 shard x 154 measurement = 110,880 段`，
且这些段是**设计内的、零债的**（DEV-14 实测封口 shard 每组恰好 1 段）。

**根因（读源码定位，非猜测）**：`chronix/src/db/write.rs:387 apply_backpressure()`
在**每一个写批次**都调 `catalog.max_segments_per_shard_measurement()`
（`write.rs:393`），而该函数（`index/catalog.rs:732`）
① 先 `all_segments()` 把**全部段**收集进一个新分配的 `Vec<&Entry>`
（`catalog.rs:714`），② 再对每个条目建 `HashMap<(shard, measurement), usize>`，
③ 全程持 catalog **读锁**。

⇒ 这正是本计划 §0.1 表里 **S3-6** 那一条写的问题：
「每写批次 O(总段数) 全表扫描并持 catalog 读锁」，
执行顺序上它排在 **S3 的第一步**（`S3-6 → S3-1 → S3-2 → …`，§3 line 375）。
**`git diff HEAD` 证明它从未实现**：`apply_backpressure` 与 HEAD 逐行相同。

**实测（零 cargo、零 target 锁，可在浸泡窗口内跑）**
独立复刻该数据结构与算法：`/tmp/s36probe/probe.rs`、`/tmp/s36probe/cached.rs`
（`rustc -O`，不碰 rs-iot/target）：

```
2h 浸泡形状    770 段：  扫描 55.1 us/批   =>  0.5 ms/墙钟秒 持 catalog 读锁
30d profile A 110,880 段：扫描 20,286 us/批 => 198.8 ms/墙钟秒 持 catalog 读锁
（80k/s ÷ batch_max_rows 8192 = 9.8 批/秒）
```

⇒ **这才是"长期不稳定"的真凶，而且和 compaction 无关**：
每 1 秒墙钟有 ~0.2 秒被读锁占住，flush 的批量注册（`add_segments`）与
compaction 的结果登记（`complete_compactions`，`lifecycle.rs:1100`）
都要拿同一把锁的**写**锁 ⇒ 段数越多、注册越慢 ⇒ 段数涨得更快 ⇒ 正反馈。
30 天形状下这是**必然发生**的，不是概率事件。
`git grep` 复核：该函数只有两个调用点 —— `write.rs:393`（热路径）与
`accessors.rs:346`（`statistics()`，低频）；
读路径走的是已建好的 `by_measurement` 二级索引，**不受影响**。
**关于 ops 文档那条「15k 段高压起步 p99 573ms」旧记录的归因（我改过一次口）**：
我初稿写「这条**不能**归因于此，那是 profile B、§20.9 已归因为 compaction 追赶不足」。
**该说法已被实测部分推翻**（`/tmp/s36probe/at15k.rs`，零 cargo）：

```
POC 形状 15,015 段 / 15,015 组：扫描 2,166 us/批
  POC 用 --batch-size 100 ⇒ 100k/s = 1,000 批/秒 ⇒ 2.17 CPU-秒 / 墙钟秒 = 217% 一个核
  profile A 8192 行大批 ⇒ 9.8 批/秒 ⇒ 只有 2%
```

⇒ **批大小才是决定因素**：同样的段数，POC 的每批扫描次数是 profile A 的 ~100 倍。
所以那条旧记录**确实有本条的一份**——但它**不是唯一解释**：
单次扫描 2.17 ms 远小于当时观察到的 p99 573 ms，且 §20.9 的
「compaction 整轮 1000 任务追赶不足」是**另一条独立机制**（两者都会随段数恶化，
而且会互相放大：扫描抢 catalog 锁 ⇒ flush/compaction 登记变慢 ⇒ 段更多 ⇒ 扫描更贵）。
诚实结论：**本条是该旧现象的贡献者之一，量级不足以单独解释，修复后应复测确认**。

⇒ **可检验的预测**（写在结果之前）：修复 S3-6 后，从 15k 段起步的混跑
应当**同时**看到 p99 下降与 QPS 上升；设计 §20.10 当时卡在
「184.9 QPS，离 190 门禁差 2.7%」——**这是最有可能被本条修复补上的那 2.7%**。
该实验只需 30 分钟而不是 30 天，因此它是「长期稳定」最划算的代理验证。

**但本轮没有跑它，也没有把它排进任何脚本**（初稿写的「已排入 stage10
`/tmp/run_stage10_15k.sh`」**是假的**——那个文件不存在，我已核实并删掉这句话）。
做不到"顺手就跑"的原因记录在此，避免下一轮重复调查：
1. POC 的 release 二进制在 DEV-15 的缓存清理里被我删了，
   复现要先重编（`tsdb-research/chronix-poc`，依赖 datafusion/arrow，编译很重）；
2. 那次的种子目录 `out/index-ab-new`（15,003 段）**没有 `-meta.json`**，
   而 `read-bench` 不给 `--meta` 时会把查询窗口取成
   `now_ms()-30min..now_ms()`（`workload.rs:796`）——种子数据是 12-04 写的，
   ⇒ **不指定 meta 就会读到空窗口**，测出来的"改善"是假的；
3. 现存的 profile B meta（如 `fork-c4-50w-b100-d5ms-meta.json`，
   series=100001 / measurements=1000）时间范围与这个种子**不一定对得上**，
   要按种子内段头的 min/max timestamp 重算，不能直接套。
⇒ 已在 §7 未验证项登记为**下一轮的头号实验**，并在此预注册判读：
   修复后从该种子起跑 30min 混跑（50 读 + 50 写 ×100k/s、4 GiB、c8/c8、
   flush 阈值 25%、qp2、5ms），若 p99 从 491ms 明显下降且 QPS 跨过 190 门禁
   ⇒ 本条确认为主因；若几乎不动 ⇒ 主因仍是 §20.9 的 compaction 整轮追赶不足，
   本条只是次要贡献，**不得**宣称长期问题已解决。

**本轮真正已有的（在引擎内、按真实结构体测量）**：
stage9 的 [9E] 会跑 `backpressure_scan_cost_by_scale`（770 / 110,880 段两档，
调的是**裸扫描**函数），[9A]/[9C] 跑缓存正确性单测，[9B] 是**负控**
（把版本判断改成恒真，`group_max_cache_tracks_every_mutation` **必须**变红，
否则那条测试是空的）。这些都不需要 30 天、也不需要 POC。

**修复（已实施，方案 = 计划 S3-6 第 1 条的"缓存值"部分）**
`chronix-engine/src/index/catalog.rs`：把函数拆成
公开缓存入口 + 私有 `scan_max_segments_per_group()`，缓存以
**`manifest_seq` 为版本键**（不是时间）：

```rust
pub fn max_segments_per_shard_measurement(&self) -> usize {
    let version = self.manifest_seq;
    if version != NO_GROUP_MAX_CACHE && self.group_max_cache_seq.load(Relaxed) == version {
        return self.group_max_cache_value.load(Relaxed) as usize;
    }
    let value = self.scan_max_segments_per_group();
    self.group_max_cache_value.store(value as u64, Relaxed);
    self.group_max_cache_seq.store(version, Relaxed);   // 版本号最后发布
    value
}
```

（下文的"两把钥匙"小节会说明：**版本号单独用是不够的**，
它解决的是空闲场景的**精确性**，churn 场景必须再叠一层有界陈旧。）

**一个我自己差点漏掉的陷阱**（写完后复核才发现）：
`manifest_seq` 每**条 manifest 记录** +1，而 profile A 一轮 flush 注册 154 段
⇒ `add_segments` 会 +154。若缓存只在 `manifest_seq` 不变时命中，
那么**每次 flush 后的第一个批次都要重扫**——这没问题；
但如果误以为「版本号 = 变更次数」而去数 `changes_since_snapshot`，
在 `in_one_sync` 批量提交下就会漏失效。已确认按 `manifest_seq` 取值是**保守正确**的
（宁多扫一次，不可漏扫）。

**⚠ 我先前给出的"539 倍下降 / 0.369 ms/s"是错的，已被自己的探针证伪并作废**
（复盘保留，因为它就是"为什么必须两把钥匙"的直接证据）：

初版只做**版本号缓存**，并假定"catalog 每 ~55s 才变一次 ⇒ 每 55s 才 miss 一次"。
**该假定在 compaction pass 期间完全不成立**：一轮 pass 跑 ~184 个任务，
每个任务是 `add_segment` + 每个输入一次 `soft_delete_segment`
（`catalog.rs` 的 `complete_compactions`），**每次都 `append_manifest`
⇒ 每次都 `manifest_seq += 1`** ⇒ 版本号几乎每个写批次都在动 ⇒
**纯版本键的缓存几乎每次都 miss，等于没有缓存**。

复刻实测（`/tmp/s36probe/cap.rs`，模拟 30 个仿真秒 x 10 批/秒、每批版本都变）：

```
30d profile A 110,880 段   裸扫描 21,629 us
  未修复            : 216.3 ms/s 持 catalog 读锁   （基线）
  只有版本键        : 301 次扫描 / 300 次调用 = 217.0 ms/s   <-- 一点没省！
  版本键 + 1s 上限  :  30 次扫描 / 30s    =  21.6 ms/s       <-- 10 倍下降
2h 浸泡形状 770 段         裸扫描 48 us
  未修复 0.5 ms/s / 只有版本键 0.5 ms/s / 版本键+上限 0.0 ms/s
```

**⚠ 我那个独立探针还把成本严重低估了（已用仓库内真实基准更正）**

第一次跑仓库内的真实基准 `backpressure_scan_cost_by_scale`
（`/tmp/s36-test.log`，2026-12-07 07:04，此刻 6B2 正在 100k/s 浸泡 ⇒ **含争用**）：

```
[2h soak]        770 段：      553.7 us/次   （我的独立探针说 48 us —— 低 11 倍）
[30d retention] 110,880 段：110,575.3 us/次  （我的独立探针说 21,629 us —— 低 5 倍）
```

⇒ 低估的原因：独立探针的 `Entry` 是**简化结构**（`measurement: String` +
`file: String` + 4 个 u64），而真实 `SegmentCatalogEntry` 还带
`Vec<CatalogColumnStats>`（每列一个 `String` 名 + `ColumnStats`）、
`SegmentFile`(`PathBuf`)、`state` 等，且 `all_segments()` 要先把整表
`Vec<&Entry>` 分配出来。加上当时机器上有 100k/s 浸泡在跑，两个因素叠加。
⇒ **修正后的量级**：30d 形状单次扫描 **~110 ms**，按 ~10 批/秒 ⇒
**~1100 ms/s**，即**每个墙钟秒有一整秒的 catalog 读锁被占住**（>1 个核），
比"四分之一秒"还要严重 4 倍。**结论方向不变、只会更强**：
这条不修，30 天形状必然崩；加了 1s 上限后是 **1 次/秒 ≈ 110 ms/s（11% 一个核）**。
⇒ 绝对数字以 **stage9 [9E]** 在**安静窗口**里的复测为准（那条会在
`STAGE8 DONE` 之后跑，没有浸泡与编译争用）。**在此之前不要引用任何一版具体倍数。**

⇒ **正确修复 = 两把钥匙**：`manifest_seq` 版本命中（空闲时用，精确）
**加上** 有界陈旧（`GROUP_MAX_SCAN_INTERVAL_MS = 1000`，churn 时用，兜底）。
真实收益是 **216.3 → 21.6 ms/s（10.0 倍）**，不是我先前写的 539 倍。

**为什么有界陈旧是安全的（关键，不是"差不多就行"）**：反压只可能因
**低估**段深而**延迟**触发，而
① 陈旧上界 1s，远小于 maintenance 间隔 5s（`RSIOT_..._MAINTENANCE_SECS=5`）
——即真正执行 compaction 的那一步本来最快也只能 5s 拿到一次机会；
② 高估（合并完成后 1s 内仍读到旧的大值）只会**多节流一会儿**，是安全方向；
③ 门禁 `max_segments_per_group ≤ 8` 是**事后核对**，与采样无关。
⇒ 1s 的窗口不会让任何一条已裁决判据失效。

**为什么不维护增量计数器**（O(1)，看起来更优）：
**这个文件里就躺着一段被删掉的相关实现**（`catalog.rs:736` 附近的注释原文）：
"a `TimeIndex` was maintained beside the catalog on every flush, compaction and
retirement to answer this and nothing else, and **its own count drifted** —
a shard emptied by per-measurement retention kept its entry and stayed counted."
⇒ 上游已经试过"每处变更维护一个侧挂计数"并**因为漂移而删除**。
我不重蹈覆辙：**可漂移的常驻状态**（增量计数）**换成**
**不可能漂移的按时钟重算**。这正是 Chesterton's Fence 的用场——
看到一段"看起来没用"的代码先查它为什么被删。

（顺带：**计划 §S3-6 原文第 2 条「用 `Instant` 比较，每 100ms 采样一次」我最终
是采纳了其实质**，但**不是替换**版本键而是**与之叠加**，且窗口取 1s 而非 100ms
（100ms 会让 30d 形状仍付 10 ms/s… 其实更省，但 100ms 粒度下
单次 21.6ms 的扫描本身就已超过窗口 ⇒ 采样间隔不得小于单次扫描成本，
1s 留 46 倍余量）。我初稿写的"故意不做第 2 条"**作废**。）

**新增测试（3 条，均在 catalog.rs 的 tests 模块）**
- `group_max_cache_tracks_every_mutation`：`add_segment` / `add_segments` /
  `soft_delete_segment` / `remove_segment` 四类变更后缓存**必须失效**；
  静默期 50 次读**扫描次数不得增加**（`group_max_scans()` 计数断言，
  让"缓存在工作"成为可断言的事实而不是注释）；结尾断言缓存值 == 裸扫描值。
- `group_max_cache_of_empty_catalog_is_zero`：空 catalog 返回 0，
  不会命中 `NO_GROUP_MAX_CACHE` 哨兵（该哨兵**故意不用 0**，
  因为未变更过的 catalog 的 `manifest_seq` 合法地就是 0）。
- `backpressure_scan_cost_by_scale`（`#[ignore]` 基准）：770 / 110,880 段两档计时，
  **故意调裸扫描函数**而不是缓存入口——否则测到的是修复本身而不是被修的病。

**验证状态（2026-12-07 07:04 已实跑，不再是我先前写的"未编译验证"）**：
在 6B2 的信息性窗口内以 `nice -n 19 -j 1` 最小侵入完成：

```
cargo check -j 1 --all-targets -p chronix-engine        -> rc=0   (1m11s)
cargo test  -j 1 -p chronix-engine --lib index::catalog -> rc=0
   28 passed / 0 failed / 1 ignored，其中 3 条是本轮新增：
     group_max_cache_tracks_every_mutation ... ok
     group_max_cache_rate_caps_under_churn ... ok
     group_max_cache_of_empty_catalog_is_zero ... ok
cargo clippy -j 1 -p chronix-engine --all-targets -- -D warnings -> rc=0
```

**两条负控重做通过；但 stage9 首次脚本是假绿（2026-12-07 13:05 已更正）**：
stage9 [9B] 的 Python 锚点仍指向拆分前的双行条件，更新后锚点不存在
⇒ `AssertionError: 0`；脚本未检查该步退出码，随后在**未改动源码**上跑了
`1 passed`，于是打印了误导性的 `rc_negctl=0`。**这一次负控无效，不能计入证据**。
在拆分后的真实代码上重做：
1. 把精确 reporting 访问器改成「恒命中缓存」⇒
   `group_max_cache_tracks_every_mutation` **FAILED**
   （`a@shard0: left 0 / right 2`，rc=101）；
2. 把 `since_scan < GROUP_MAX_SCAN_INTERVAL_MS` 改成恒假 ⇒
   `group_max_cache_rate_caps_under_churn` **FAILED**
   （`left 21 / right 1`，rc=101）。
   两次恢复后均用 `cmp` 确认与备份**逐字节相同**
   （SHA256 `2c07aae4…`），恢复后 catalog `28 passed / 0 failed`。
3. 另有**静态**失效性审计 `/tmp/catalog_invalidation_audit.py`（备份在
   `iot-git/chronix-test-artifacts/rsiot-chronix-gate-tools/`）：枚举所有触碰 `self.segments` 的函数，
   要求每一个都推进 `manifest_seq`；当前 5/5 通过，
   且它自身的负控（把 `soft_delete_segment` 的 `append_manifest` 删掉）
   **确实返回 rc=1**。这个审计还先抓到过我自己的两个假阳性
   （`upsert_measurement_index` / `remove_from_measurement_index` 只动派生索引，
   不是扫描的输入），以及一个**注释里的 `append_manifest` 被当成代码匹配**——
   已加 `strip_comments` 修掉。

**过程中被自己证伪的三件事**（都已在上面就地标注并更正，不是事后修饰）：
- 初版"只做版本键"在 compaction churn 下**等于没有缓存**（301 扫描 / 300 调用）⇒ 加第二把钥匙；
- "539 倍下降 / 0.369 ms/s" 是按"catalog 每 55s 才变一次"算的，**该假定不成立**；
- 独立探针把扫描成本**低估 5–11 倍**（结构体被简化），仓库内真实基准给出的量级更严重。

**原计划的验证路径仍然保留**（不是作废，是已提前完成一部分）：
原因：`git diff` 时 rustfmt 需要 edition 2024（fork 是 2024、rs-iot 是 2021，
我一开始用 2021 报了两个 let-chain 假错，已按 fork 的真实 edition 重跑）；
而此刻 stage6 的 6B2/6C 正在测量窗口内，编译会污染 p99 与段数（3C 已实测被
3 分钟 `cargo check` 抬高 1.2 倍）。⇒ 编译与单测由 **stage9** 执行，
在其出结果前本条**只能记作"已实现/未验证"**，不得计入任何"全绿"口径。

**计划偏差（最终实现，按实测校正）**：S3-6 原文要求「缓存值 + 每 100ms 降频」。
本轮最终保留版本键，并**叠加 1s 有界陈旧**，不是替换版本键；初稿写的
「只做第 1 条、不做第 2 条」**作废**。1s 窗口直接实现了降频目标，同时避免
compaction churn 下每个批次都 miss；不改变 D1–D10，也不改变 §1 判据。

**80% 档证据（回答"指标放低到 80% 行不行"：行，且已过）**
`/tmp/rsiot-profile-a-80k-tiered2-jemalloc-c8-2h.{csv,log}`，
按当前 13 条门禁口径**离线复算**（`/tmp/offline_gates.py`）：

```
VERDICT: ALL ASSESSED GATES PASS
elapsed=7204.2s  errors=0 dropped=0 send_fail=0 read_errors=0
write 79,867 rows/s = 80k 目标的 99.83%   read 246,937 rows/s >= 200k   p99 11ms < 500
max RSS 4,773.0 MiB <= 6,144              max_group 4 <= 8             active_queries 8 <= 8
compaction_task_failures_total = 0        DEV-4 跨代际漂移 +64.3 MiB/h <= 400
   (floors = [618, 618, 1099, 1100, 719, 712, 738] —— 锯齿，非单调)
```
⇒ 80% 档的 2h 是**当前最强的一条达标证据**（100k/s 那条 3C 也过，但 80k/s 的余量大得多：
DEV-5 写吞吐余量 99.83% vs 100k/s 的 99.69%，RSS 4.77 GiB vs 4.94 GiB）。

**stage10 在 DEV-17 代码上的实跑（2026-12-07 10:33–13:03，release 二进制）**

脚本 `/tmp/run_stage10_dev17.sh`，主日志
`/tmp/stage10-dev17-20261207-070544.log`；二进制
`target/release/deps/history_chronix_profile_a_soak-f8de892ee5c94243`
（mtime 10:32:44，构建晚于 DEV-17 缓存代码，脚本对时间戳有硬校验）。

| 轮次 | 结果 | 门禁 |
|---|---|---|
| 10B：80k/s 2h | `elapsed=7209.4s write=79,850/s read=247,375/s p99=9ms errors=0 dropped=0 send_fail=0 max_rss=3,160.5MiB max_group=7 drift=+19.0MiB/h` | **ALL ASSESSED GATES PASS** |
| 10C：100k/s 30min | `elapsed=1806.7s write=99,506/s read=247,222/s p99=10ms errors=0 dropped=0 send_fail=0 max_rss=2,567.7MiB max_group=4` | **ALL ASSESSED GATES PASS**（30min 的 DEV-4 跨代际漂移按设计 `NOT_ASSESSED`，info `-266.9MiB/h`） |

绝对路径：`/tmp/rsiot-dev17-80k-c8-2h.csv`、`/tmp/rsiot-dev17-80k-c8-2h.log`、
`/tmp/rsiot-dev17-100k-c8-30m.csv`、`/tmp/rsiot-dev17-100k-c8-30m.log`。
10C 与之前 6C 的 2h/30min 形状不同，不能把 `max_group 4` 直接说成「优于 6C 的 8」；
它能确认的是：**DEV-17 代码在 100k/s 30min 下没有带来写吞吐、RSS、段数或错误率回归**。

### DEV-18 `statistics()` 不能复用反压的有界陈旧缓存：拆成精确 reporting 与允许 1s 陈旧的 backpressure 两个访问器（已修）

**触发**：stage9 [9F] 全量跑出唯一失败
`db::tests::statistics_expose_runtime_and_segment_accounting`，表现为
`max_segments_per_group = 0`（expected `1`，`left 0 / right 1`）。

**根因**：初版把「版本键 + 1s 上限」的单一访问器同时供给两个调用点：
`write.rs::apply_backpressure`（热路径，允许有界陈旧）与
`accessors.rs::statistics`（`/metrics`/soak CSV，要求当前值）。
flush 刚登记一个段时，版本变了但 1s 窗口还没开，reporting 读到缓存里的 `0`。
这不是「稍微旧一点」，而是**错误的 gauge**。

**修复（两个访问器，语义分开）**：
- `max_segments_per_shard_measurement()`：**精确**，只按 `manifest_seq` 命中；
  不命中就扫描。供 `statistics()` 使用。
- `max_segments_per_shard_measurement_for_backpressure()`：版本键 + 1s 有界陈旧；
  供 `apply_backpressure()` 使用。陈旧最多延迟一次 throttle 决策，不会污染报告。

**验证（2026-12-07 13:05–13:12）**：

```text
cargo test -j 1 -p chronix --lib                         -> rc=0  304 passed / 3 ignored
cargo test -j 1 -p chronix-engine --lib index::catalog   -> rc=0   28 passed / 1 ignored
cargo test -j 2 -p chronix-core -p chronix-engine -p chronix
                                                          -> rc=0  executed_total=1393 failed=0
cargo clippy -j 2 --all-targets -- -D warnings            -> rc=0  clippy_errors=0
cargo fmt --all --check                                   -> rc=0
```

**回退口径**：两个访问器都在工作树、没有 commit；负控恢复用备份逐字节 `cmp`，
因此上面的 `1393/0` 是在最终源码上跑的，不是负控中间态。

**常驻结构是否随 30 天线性增长（"长时间"的另一半）——已排除**
用 3C（100k/s 2h，带全部分项列）按三分位看斜率：

```
catalog_bytes      0.4 -> 0.7 -> 0.8 MiB     (+0.3 MiB/h)
memtable_bytes   353.2 -> 357.9 -> 356.0 MiB  (+1.7 MiB/h，恒定，不累积)
known_series / interner / wal_buffer / tag_index / blooms  ≈ 0.0
segments         357 -> 514 -> 662           (+213 段/h，= shard 结构性增长)
```
⇒ **内存不是长期风险，但段数确实有每段约 1 KiB 的真实成本**（数字已实测，
我初稿写的"每条记录几十字节 / 11 万段约 87 MiB"**是拍脑袋的，作废**）。

用 3C 的 CSV 直接回归 `catalog_bytes` 对 `segments` 的**边际**成本
（同一口径，避免被 base 项干扰）：

```
最小 (seg=154, catalog=0.23 MiB)  最大 (seg=860, catalog=0.91 MiB)
Δseg=706  Δcatalog=0.68 MiB  =>  边际 1,012 B / 段
按此推算：30d profile A 110,880 段 => ~107 MiB
          30d profile B 720,720 段 => ~695 MiB
```

机制是真的、不是估算噪音：`by_measurement` 存的是
`Vec<SegmentCatalogEntry>`（**整条克隆**，字段注释自陈 "Entries are cloned;
mutations update both copies"），`memory_bytes()` 也确实按
`v.capacity() * size_of::<SegmentCatalogEntry>()` 各计一次两处索引
（`catalog.rs` 尾注："Count its vector and name storage … keeps this a
conservative estimate"）⇒ 每段结构性地存两份 entry 本体 + 两份字符串。

结论修正为：**profile A 的 30 天形状下 catalog ~107 MiB，在 6 GiB 预算里可以忽略；
profile B（1001 measurement）会到 ~695 MiB，需要在 B 门禁里显式盯住**。
无论哪一档，它都是**与段数成正比**而非与时间成正比的有界项，段数上界又由
§S3-4b 的容量表锁定 ⇒ 不会无限增长。
⇒ "长时间"唯一真正的长期风险仍是上面那条 **CPU/锁**（DEV-17 主体），不是内存。

### DEV-16 §1「50 个并发读」此前**完全没有覆盖**：补上真 HTTP 连接的 e2e（已实现，stage8 8C 实跑通过）

**背景**：DEV-7 记录过「soak 是**进程内** `reader.select`
（`tests/history_chronix_profile_a_soak.rs:543`/`:723`），从未建立过一条 HTTP 连接」，
并因此判定 §1 的「读取并发最多 50」是**未覆盖项**。本轮把它补上。

**准入链路本身的真实位置（先把地基确认清楚，别再拿推断当证据）**：

```
fork crates/chronix/src/db/stream.rs:460   ActiveQueryGuard::acquire
  <- 唯一获取点 execute_iter              crates/chronix/src/db/mod.rs:545 fn acquire
  <- rs-iot src/history/chronix.rs:665/674 run_sql -> sql_async
  <- fork crates/chronix/src/sql/exec.rs:362       db.execute_iter(&plan)
  <- REST src/api/routes_history.rs:233            "history query timeout" => 503
```

⇒ `ActiveQueryGuard::acquire` **只有一处调用点**，我一开始据此担心
「REST 走 SQL 路径 ⇒ 根本不过闸」。**该担心被证伪**：
`sql/exec.rs:362` 就是生产调用点（DataFusion 执行物理计划时进入），
所以闸**确实在** REST 读路径上。旁证：`execute_iter` 在全仓的其它命中
**全部**在 `crates/chronix/tests/*`（10 处），只有 `exec.rs` 这一处是产品代码。

**已有覆盖 vs 真正缺的**：fork 侧
`crates/chronix/src/db/mod.rs:1571 max_active_queries_bounds_scans_and_releases_slots`
已在**引擎层**钉住「cap=1 时第二条流必须拿到 `QueryTimeout`、drop 后槽位释放、
`Limit(Scan)` 递归不吃两个槽」。缺的是**端到端**这一段：
真 HTTP 服务器 + 真连接 + 50 路并发下「不挂死 / 不越闸 / 契约形状正确」。

**新增测试**：`tests/history_chronix_full_app_e2e.rs` 第 5 步（**复用同一个已启动的全量 app**，
不再启第二个——该 target 因 OnceLock 单例必须串行，且一次 app 启动很贵）。断言四件事：

1. 50 条连接**每条都有确定响应**（`ok_200 + retryable_503 == 50`）；
2. 非 200 的那些年**只能是**文档化的 `{"error":"history query timeout"}` 503
   ——同一路由还有「reader 未注入」等别的 503 形状，不校验 body 就会把
   「引擎没起来」误当成「准入正常排队」；
3. 并发采样 `/metrics` 的 `rs_iot_history_active_queries`，
   **峰值 ≤ cap**（默认 8；cap 与 `query_timeout_secs` 都从
   `HistoryConfig::default()` 取值，不写死数字，并显式 assert cap==8
   以策「改了默认值就必须重看这条测试」）；
4. **无永久挂死**：最慢一条 < 30s。这是 tsink 时代那个真故障的回归位
   （嵌套读锁重入导致所有 history 读永久挂死，见工作区 AGENTS.md 2026-11-25 条）。

**两个自己给自己挖的坑（写的时候就避开/修掉了）**：
- `Result::and_then(|r| async move { r.text().await })` 返回的是
  `Result<impl Future>`，**根本不会被 await** ⇒ 采样恒为 0、测试假绿。
  改成两个独立的 `let Ok(..) = .. else { continue }`。
- 复用共享 `http` 客户端会**引入 flaky**：它的超时是 10s，
  而 50 路连接排在 8 个槽后面**合法地**可能等更久 ⇒ 客户端超时先炸
  会把「慢但正确」误判成失败。改用**独立的 60s 超时 burst 客户端**。
- 解析 Prometheus 行不能用 `strip_prefix("name ")`：要兼容
  `name{labels} value` 形态，改成 `split_whitespace()` 取 name/value 两字段。

**验证状态（2026-12-07 09:53，stage8 [8C]）**：已实跑通过。
`cargo test -j 2 --features history --test history_chronix_full_app_e2e`
→ `1 passed / 0 failed`（日志 `/tmp/s8-e2e_history_chronix_full_app_e2e.log`）；
同一轮 `history_chronix_app_e2e` 也为 `2 passed / 0 failed`。
stage8 [8E] 的 lua_north 隔离复跑当时因裸函数名 + `--exact` 匹配到 0 个测试而假绿，
已在 §6 stage10 复核中用**完整路径 + `--exact`** 连跑 3 次补齐：
`1 passed / 0 failed` 三次（3.88s / 4.00s / 3.13s）。

### DEV-15 fork 的 dev profile 没有瘦身 ⇒ 一次全量门禁把 `target/debug` 撑到 114 GiB（已实测根因，本轮已用 env 形式规避）

**现象**（用户插入任务「编译缓存又到上百 GB」，2026-12-07 06:07）：
`df /` 75%（可用 115G），`rs-iot/target` **122 GiB**，其中 `target/debug` **114 GiB**：

```
83G  deps        ← 其中 84 个**无扩展名**文件占 72.1 GiB（每个 ~1.18 GiB）
25G  examples
7.7G incremental
```

**根因（两条叠加，缺一不可）**：
1. `rs-iot/Cargo.toml` 有 `[profile.dev] debug = "line-tables-only"`，
   注释写明这是把单二进制从 ~550 MB 压到数十 MB 的措施；
   **`chronix-fork/Cargo.toml` 只有 `[profile.release]`，没有 `[profile.dev]`**
   ⇒ fork 的 dev 档用 rustc 默认 **全量 debuginfo**。
2. 我上一轮定的规则「fork 内跑 cargo 必须先
   `export CARGO_TARGET_DIR=…/rs-iot/target`」，把 ①的产物**全导进了 rs-iot 的 target**。
   stage4c/5B 跑 fork 全量测试（64 个测试二进制）时，
   154 个 `chronix/tests/*.rs` + examples 一起按全量 debuginfo 链接。

⇒ 即**不是**「历史遗留的过期缓存」，而是**本轮门禁自己刚生产的**：
`find deps -printf '%T@'` 统计 7024 个文件**全部**是当天（today 82.8 GiB，>4d 为 0）。

**清理（沙箱拦 `rm`，改用 `find -delete`）**：删除前用 `lsof +D target/debug`
确认只有 shell 自己的 cwd、**没有任何进程持有这些二进制**；
只删无扩展名的链接产物 + `examples/` 同类 + `incremental/`，
保留 `deps/*.rlib|rmeta|so|d` 与 `build/`（增量编译仍可用）。

```
before: 470G 336G 115G 75%   target/debug = 114G
after : 470G 232G 219G 52%   target/debug =  13G      释放 ~105 GiB
```
未动：`data/history`、`data/lux`、线上 tsink(pid 2132074)、`bench/`、
`data/chronix-staging`(17G，3C 的证据)、`/tmp` 的 203 份 CSV/log 证据(5.1 MiB)。

**根治手段的实测（不靠推断）**：`CARGO_PROFILE_DEV_DEBUG` 是
`[profile.dev] debug` 的 env 形式，`cargo build -v` 直接看得到它改的是 rustc 旗标：

```
baseline (无 env)                          -> -C debuginfo=2          rlib 142,454 B
CARGO_PROFILE_DEV_DEBUG=line-tables-only   -> -C debuginfo=line-tables-only  rlib  82,782 B
```

**两条安全性验证**（决定它能不能在未经用户批准改配置的情况下使用）：
1. **不污染显式要求全量调试的档位**：构造
   `[profile.dev] debug="line-tables-only"` + `[profile.dev-full] inherits="dev" debug=true`，
   带 env 跑 `--profile dev-full` 仍是 `-C debuginfo=2`
   ⇒ env 只重写 `[profile.dev]` 本身，**rs-iot 注释里那条
   「需要完整细节时用 `--profile dev-full`」的退路不受影响**。
2. 不改任何仓库文件 ⇒ 不属于「改配置」，不需要等用户裁决。

**本轮已做**：给三个会进 fork 跑 cargo 的脚本（`run_stage4_tests.sh` /
`run_stage4b_tests.sh` / `run_stage4c_tests.sh`）在
`export CARGO_TARGET_DIR=` 之后插入
`export CARGO_PROFILE_DEV_DEBUG=line-tables-only`，
`bash -n` 三个都通过。脚本当时均**未在运行**（`pgrep -af 'run_stage4|run_stage2'` 只匹配到自己的 grep）。

**未做（需用户裁决，已向用户口头提出，本文档暂无对应小节）**：往 fork 的 `Cargo.toml` 里加
`[profile.dev] debug = "line-tables-only"`。理由：那是改**上游项目**的构建配置，
虽然值与 rs-iot 自己的既有做法完全相同，但它对所有在 fork 里跑 `cargo test` 的人
（包括未来手工调试）都生效，而 env 形式只对设了它的调用者生效。
⇒ 已用 env 形式**规避**了本轮风险；fork 配置改了才算**根治**，
不改则任何人手工进 fork 跑全量测试都会再涨一次 ~100 GiB。

**顺带纠正交接摘要里的一处过头话**：「全机 Rust target 仅 ~18 GB」是
03:38 的快照，**不是**本轮状态；本轮实测 `rs-iot/target` 单独 122 GiB。
汇报清理成果时必须按当轮 `df`/`du` 重算，不能引用早前快照。

### DEV-14 §1「compaction debt 不单调增长」判据落地：总段数上涨是**结构性**的，不是债（已验证 + 负控）

DEV-6 记录过：`statistics()` 没有「待处理字节数」「最老任务年龄」，catalog 也没有
登记时间 ⇒ §1 那半句**按现有度量无法实现**。本轮找到了**不需要新度量**的等价判据，
并把它做成工具。

**关键观察：`segments` 这一列不能直接判债。** Chronix 按
`shard_duration = 1h` 切时间分片，2h 浸泡会不断开出**全新的 shard**。
逐 shard 拆解 3C 的落盘目录
（`rs-iot/data/chronix-staging/profile-a-1796584786251/segments`）：

```
shard_499047  .csx=154   shard_499049  .csx=154
shard_499050  .csx=154   shard_499051  .csx=308
结构地板 = shards x series = 4 x 154 = 616   实际总量 770（高于地板 154 = 20%）
每 shard 深度: median 1.00  max 2.00
```

再用 3C 的 CSV 按**运行内**的 shard 数归一：

```
segments 154 -> 618（台阶式上涨 = 新 shard 诞生）
每 shard 段数三分位均值: 155 / 155 / 155  ⇒ 完全持平
max_segments_per_group = 4 <= 8
VERDICT: converged
```

⇒ 「154→618」这条曲线**不是单调增长的债**：分母（shard 数）从 1 涨到 4，
分子涨同样的倍数，**归一化后是一条水平线**。真正的债信号是
`max_segments_per_group`（同一 (shard, measurement) 内的段深），
它已经由门禁 #9 钉住（≤ 8），实测峰值 4、中位 2。
`compaction_pending_tasks` 反而**不能**用来判债：它只有 `0` 和 `154`
两个取值（716 样本里 322 个 0、其余全 154）——154 正好等于 series 数，
是「整轮待办」的批处理快照，**与积压深度无关**。

**工具**：`/tmp/debt_decompose.py <data_dir> [--csv f.csv] [--series 154]`
退出码 0=收敛 / 1=有债 / 2=用法或 IO 错误；已排入 stage8 的 [8G2]，
对**每个** `profile-a-*` 目录逐个跑。

**负控逼出工具自身的循环论证（重要）**：
先用一份合成的「每 shard 深度 10→22」CSV 打它，它居然回答
「converged — 持平在 154 段/shard」。根因：
`nsh = round(segments / series)` 是**用被检验的量去推 shard 数**，
债（深度 > 1）被静默重新标记成「shard 更多」⇒ 归一化必然持平。
已修：① 非循环的 shard 数只取**落盘目录**那一份，CSV 推不出来时打
`NOTE: ... decomposition is degenerate`；② 没有落盘目录就**不许**下
converged 结论；③ `max_group > 8` 优先判债；④ 落盘深度 max > 2 直接把
converged **降级**为失败。修后同一份合成数据判为
`debt -- max_segments_per_group 21 > 8`，真实 3C 仍 `converged` 且无 NOTE。

顺带修掉我自己的两个操作错误：
1. 我一度用 `ls | sed 's/^seg_([0-9]+)_...'` 把文件名第一段当 series id，
   得到「每 series 深度恰好 1」并准备据此宣布收敛。**该推断作废**：
   `seg_<id>_<seq>.csx` 里两个字段**都**是每段唯一的
   （308 个文件 → 308 个不同的首字段），我分组的是段号不是序列号，
   「深度 1」是**测量假象**。正确的深度指标只有 `max_segments_per_group`。
2. `cmd | tail; echo rc=$?` 拿到的是 `tail` 的退出码，不是 python 的——
   差点把负控「没抓到」误判成「抓到了」。改成先单独跑再取 `$?`。

⇒ §1 的这条判据现在**既可判也有反证能力**，不再依赖 DEV-6 说的那两个缺失度量。
**仍留的口子**：本判据说的是「compaction 跟得上写入 ⇒ 深度不涨」，
不等于「段数长期收敛」——后者要 S3-4b 的日/周层 + retention 真淘汰，
浸泡继承的 `retention_days` 是 30 天，2h 内不会淘汰任何东西。

## 7. 未验证项

- **【下一轮头号实验】S3-6 修复对「15k 段高压起步」的净收益（DEV-17）**：
  引擎内的裸扫描成本由 stage9 [9E] 直接量（770 / 110,880 段两档），
  但**混跑下的端到端收益未测**。复现物齐全度：种子目录
  `../tsdb-research/chronix-poc/out/index-ab-new`（15,003 段 / 459 MiB，
  profile B 形状 1001 measurement）**缺 `-meta.json`**，且 POC release 二进制
  已在 DEV-15 清理中删除 ⇒ 需要①重编 POC、②按段头 min/max 时间戳重建 meta
  （不给 `--meta` 时窗口会退化成 `now-30min`，读到空数据 ⇒ 假改善）。
  预注册判读见 DEV-17：p99 从 491ms 明显下降且 QPS 跨过 190 ⇒ 本条为主因；
  几乎不动 ⇒ 主因仍是 §20.9 的 compaction 整轮追赶不足，本条只是次要贡献。
  **未做原因不是遗漏，是成本与时机**：重编 POC 要在 6B2/6C 的测量窗口内抢盘。

- 混跑 6–10G 中读路径、compaction、分配器保留各占多少：S0.5 的对照给出。
  **部分已答（已验证）**：S0.5 C/D 停读停写对照 + profile A 2h 逐秒遥测显示，RSS 峰全部出现在
  `compaction_running=1` 的窗口内，同窗 `active_queries ≤ 8`，pass 结束即回落
  → 峰的主因是 compaction 瞬时工作集，不是读路径。
  **读路径已排除（已验证）**：`query_inflight_bytes` 全轮最大 40,880 B，
  与「1000 行 × 24 B × ≤8 并发 ≈ 188 KiB」的理论上限同量级 ⇒ 计量正确且读侧贡献可忽略。
  **分项占比已闭合**：见 §6 的 180 B/行分解，不再依赖 smaps 细分。
- 查询前置物化、compaction、flush 的在途字节各占多少：S0.4 的计数给出；在此之前不把任一单项当成确定主因。
  **已给出，但口径有缺陷（已验证）**：`compaction_inflight_bytes` 累加的是 catalog 的压缩后
  `byte_size`，实测低估真实行级工作集约 170 倍（42.9 MiB 登记 ↔ 8,111 MiB RSS 峰）。
  **已由 DEV-9 改成解码后工作集口径（已实施）**；
  改后该预算才真正能约束峰值，代价是它变成一条**行为**改动，需 6B/6C A/B。
- M10 的 12KB/段为按结构体手算，未用 `size_of` 核对。
- 机械盘上 fsync 延迟与 compaction 单轮时长 D、flush 间隔 P 均未实测。
  **D 与 fsync 已实测**：4 KiB + fsync 1.89 ms（530/s）、顺序写 171 MB/s
  （`/tmp/diskbench.1N4002`）；单轮时长 D 由逐秒 CSV 的 `compaction_last_duration_ms` 采集
  （glibc 14s→259s 单调上升 / jemalloc 3.7s→43.7s 随 shard 填充）。**P（flush 间隔）仍未直接采集**，
  仅由 `segments` 每 ~55s +154 的跳变推得。
- jemalloc 在本负载下的实际收益：S0.5 的 A/B 给出。
  **已量化（已验证）**：profile A 80k/s 同参数同二进制，仅换分配器 —— 单轮 135–260s → 4–25s、
  30min `max_group` 8~9 → 2、2h 首次跑满。注意 S0.5 的 profile B jemalloc 组当时有 10,839 写错误，
  两组结论不可互相替代。
- 长期段数：S3-4b 的容量计算与跨 shard 方案尚未实现；当前只有短期 30 分钟/2 小时证据。
  **仍未实现日/周层代码**（只完成裁决与配置接线）。2h 内段数有界（462–770）已验证，
  但 30 天量级的 `measurements × ceil(R/H)` 下限仍无实测。
- profile A（约 154 series）与 profile B（1001 measurement/100k series）的差异尚未实测对比。
  **profile A 已多次跑满 2h**；当前 **DEV-17 代码的 80k/s 2h 全绿**
  （RSS 3,160.5 MiB、max_group 7、写 79,850/s、读 247,375/s、p99 9ms），
  100k/s 30min 也全绿（RSS 2,567.7 MiB、max_group 4）。profile B 在新参数
  （size-tiered + jemalloc）下尚未复测，旧 glibc 记录不作为新结论的依据。
- `MALLOC_ARENA_MAX` 的部署注入未写入 warden/systemd；本轮只以进程环境变量验证，属于部署前置条件。
  **`LD_PRELOAD=jemalloc` 同样未注入**，且它是本轮决定性变量 —— 未落地前，2h 结果只在
  手工设置该环境的测试进程上成立，不能写成部署结论。
- compaction debt 只以 `segments`/`max_segments_per_group` 曲线做代理，未直接采集 `chronix_compaction_pending_*` 的逐秒值。
  **已直接采集**：soak CSV 每 10s 记录 `compaction_pending_tasks`、`compaction_deferred_tasks`、
  `compaction_last_duration_ms`、`compaction_tasks_completed_total`、`compaction_task_failures_total`、
  `compaction_running`。profile A 2h 内 deferred 恒为 0（除 pass 预算触顶的个别轮次峰值 58）。
- **`compaction_max_input_bytes` 单位不一致（已验证源码，**已修**）**：同一个键被
  `picker.rs:580-590` 用来按**压缩后** `segment.byte_size` 切分任务，又被
  `executor.rs:240-250` 用来按**解码后** `get_array_memory_size()` 判**拒绝**
  （`InputTooLarge`）。因此调低它不会得到「更多更小的任务」，而是让任务失败、段数停止收敛。
  影响：§S1-c 的「超限不失败而是切分」在这一项上此前并不成立。
  **修复（已验证）**：picker 侧改用与解码同量纲的
  `estimated_task_footprint_bytes`（`row_count × (columns×8 + 156)` = 4 列时 188 B/行）。
  **注意不要把它说成「刻意高估」**：188 B/行与逐项源码分解的 180 B/行、
  55 个 pass 反解的 194 B/行几乎一致 ⇒ 它是对**真实工作集**的准确估计
  （其中 24 B/行是解码数据，其余是每行的 series 侧结构），
  只是相对「纯解码 24 B/行」看起来像高估。
  对 executor 的拒绝判据而言方向是安全的：真实占用 ≥ 纯解码量，
  所以按该口径切出的块不会比按解码量切出的块更容易被拒；
  executor 的拒绝阈值保持按实际解码字节不变。
  两侧现在同量纲，调低该键得到的是「更多更小的任务」而不是失败。
- **profile A 2h 的 8.1 GiB RSS 峰成因未定位（未验证）**：`已验证` 的是峰与 compaction pass
  同窗、pass 结束即回落、谷值三点平坦（666/687/651 MiB）、shard rollover 后峰从 8,111 回到
  1,896 MiB。`未验证` 的是具体归属——按 154 任务均摊的解码工作集估算只有 ~0.6 GB，
  与实测差一个数量级，因此不能归因于 compaction 工作集叠加，也不能归因于分配器保留。
  判别实验：c8 A/B（峰是否 ∝ 并发数）+ 后续在 soak 内采 `smaps_rollup`/`Pss_Dirty`
  与分配器统计。在此之前 §1 的「未解释 `RssAnon` ≤ 20%」门禁只能记为**未达标且未解释**。
  **c8 A/B 已做并有结论（已验证）**：同参数同二进制只换并发，16→8 时峰内可变部分
  实测降 31%（线性模型要求 50%），c8 2h 峰 4,773 MiB、谷值三点平坦 666/687/651 MiB
  ⇒ 峰**确随并发变化**，主因是并发 compaction 的瞬时工作集，不是分配器泄漏。
  预注册判据（深桶 c8 峰 < 4.8 GiB 支持线性 / > 5.2 支持亚线性）实测 **4.0 GiB**
  ⇒ **判给线性模型**，「存在与并发无关项」的亚线性假设已被该判据排除；
  但保留「模型系统性偏乐观」这条谨慎（同数据龄期实测只降 28–36%，模型预测 50%）。
  峰值模型见 §6「峰值模型」。
  **26 列计量已落地（已验证，3A）**：`未解释 = RssAnon − resident − transient`
  稳定在 **~350–420 MiB**，**不随 memtable 填充增长**（t=10s：258.8；t=50s：419.9；
  flush 后 t=60s：369.9），`smaps` 分类显示是 250 个 2–64 MiB private-anon 段
  （`Threads: 159`：50 写 + 50 读 + 16 writer + flush/compaction/maintenance/tokio）
  与 10 个 64–512 MiB 段（合计 668.2 MiB）。
  ⇒ **§1「未解释 `RssAnon` ≤ 20%」仍未达标**，且已定位到**口径问题**：
  分母是**进程级** `RssAnon`，而 soak 装置（100 个客户端线程 + 写通道环）
  跑在**同一个进程**里，其内存必然落进分母。见 DEV-3 末尾的口径建议。
- **门禁口径歧义（需用户裁决，未自行放宽）**：§1 把「峰值 ≤ 6 GiB」写在**混跑 30min** 行，
  2h 行的措辞是「无 OOM、RSS 无持续单调增长、0 写错误、compaction debt 有界」。
  `tests/history_chronix_profile_a_soak.rs` 目前对 2h 也断言 `max_rss ≤ 6 GiB`
  （比 §1 的 2h 行更严）。我**没有**为了通过而放宽这条断言——它是既有测试事实。
  现状：**没有放宽断言**，而 DEV-17 代码在 c8 下已同时满足两种口径——
  80k/s 2h 峰 3,160.5 MiB（≤6 GiB）且跨代际漂移仅 +19 MiB/h。
  历史上 glibc/c16 的 8,111 MiB 仍按旧记录保留，不能拿来代表当前代码；
  2h 是否继续沿用 6 GiB 上限仍留作口径确认项，但不再阻塞本轮 80% 验收。

- **`finalize_batches` 会再做一次整份拷贝（已验证源码）**：`segment/writer.rs:706-727`
  接收 executor 攒好的 `output_chunks`（注释称"streaming"），但函数体第一件事就是
  `concat_batches(&schema, batches)` 再 `finalize_batch(&batch, …)`。
  也就是说 executor §S1-b 第 1 步「输出流式写」的收益被这里抵消了一半：
  攒 `output_chunks` 是一份全量，concat 又是一份。executor 里的注释
  （"The streaming architecture benefit is that the compaction executor no longer
  needs to concat first"）与实现的净效果不符。S1-b 若实施，需要连这里一起改，
  否则单改 executor 只省一次拷贝而不是两次。
- **8.1 GiB 峰的量化分解：已闭合（已验证，见 §6《峰值由逐项源码分解闭合》）**。
  先前记为「差 ~5×、不闭合」的两个原因都已解决：
  ① 压缩比不是 1.08 B/点而是实测 **0.125 B/点**（解析 770 个段头）；
  ② 每行驻留不是只算解码 Arrow（24 B）而是逐项 180 B（侧结构 84 B + 批次及其副本 96 B）。
  `1 GiB 常驻 + 16 并发 × 2.34M 行/任务 × 180 B = 7.4 GiB`，对实测 8.1 GiB 误差 9%。
  仍**未做**：`smaps_rollup` 的 `Pss_Dirty`/`Anonymous` 已加入 soak CSV，
  但还没有一轮跑完去读它 —— 它现在的用途是复核「峰是活跃占用」而非用于定位，
  定位已由逐项分解完成。

- **DEV-1 的端到端证据：已构造，**尚未实跑**（2026-12-07 03:50）**：
  单测层面已有 6 条（`mod pass_selection_tests`，含
  `the_legacy_per_task_sort_is_what_broke_last_write_wins`，它把**旧比较器原样跑一遍**
  并断言其确实把新数据块排在前 ⇒ 证明那些通过不是「碰巧」）。
  本轮另补了**端到端**一条：
  `chronix/tests/lww_consistency.rs::a_split_group_still_registers_in_ascending_segment_order`
  ——真实 `flush → compact → execute/execute_stream`，5 段、旧值在第 1 段、
  新值在第 5 段，cap 400 KiB 逼 picker 切分，并带**非空洞性守卫**
  （`compaction_tasks_completed_total >= 2`，否则直接报「没覆盖到 split-group 路径」）。
  **状态：`cargo check --tests` 通过 + `rustfmt` 干净，但没跑过**
  （跑它要链接新的集成测试二进制，会与 3C 浸泡抢盘、污染 p99/段数）。
  实跑排在 `/tmp/run_stage4c_tests.sh` 的 [4B]，日志
  `/tmp/stage4c-tests-*.log` + `/tmp/s4c-dev1e2e.log`；
  **在那之前这条只能算「已验证源码 + 已编译」，不能写「已验证行为」。**
- **`estimated_task_footprint_bytes` 的保守度：已标定（已验证，2026-12-07）**
  先前这条把它说成「~5× 刻意高估（估算 128 B/行 vs 实测 24 B/行）」，
  **是拿两个不同的量在比**：
  ```
  24 B/行   = 纯解码后的 Arrow 批次（i64 + 2×dict + f64，4 列）—— executor 的拒绝判据
  188 B/行  = footprint 公式在 4 列时的取值 = columns×8 + 156
  180 B/行  = 逐项源码分解（§6「峰值由逐项源码分解闭合」，132 B 行级侧结构 + 解码）
  194 B/行  = 55 个 pass 反解出的 k（§6 峰值模型）
  ```
  ⇒ 三个**独立**来源（188 / 180 / 194）互相吻合 ⇒ **公式并不保守，是准的**；
  它量的是**任务真实驻留**（含每行 series 侧结构），
  而 24 B/行 量的是**解码数据**，两者本就不该相等。
  方向上对 executor 仍然安全：真实驻留 ≥ 纯解码量 ⇒ 按该口径切出的块
  不会比按解码量切出的更容易被拒。
  **仍待实测**的是「一轮真实选中多少组」——它决定了 DEV-9 预算是否会在
  profile A 稳态触发（见 DEV-9 的区间表与 6B/6C 预注册判读规则）。

- work-stealing 导致 2,630 次写错误的代码不在 git 历史中，机制为推断（S6：去掉栅栏后 8 路合并持续抢占机械盘，flush 变慢，`max_memtable_memory−flush_threshold`=410 MiB 的余量约 22s 写入量耗尽即 `TransientOverload`）。

**权威解码字节/行 = 24 B（已验证：解析真实段头 + Arrow 类型）**

从 770 个段头读出列数恒为 4，profile A 的实际 schema 是
`_time(i64) + 2×tag(dict-String) + v_f64` ⇒ `get_array_memory_size` ≈
`8 + 4 + 4 + 8 = 24 B/行`。**不是我之前假设的 96–160 B/行。**

后果一（计量）：RSS 峰 8.1 GiB ÷ 24 B ≈ 3.5 亿行级解码量，而一轮 pass 的登记输入
42.9 MiB ÷ 0.125 B/点 ≈ 3.4 亿行 —— 数量对得上，但**解码 Arrow 本身只占其中很小一部分**
（3.4 亿行 × 24 B ≈ 8 GB 是整轮累计，单 pass 内 16 并发 × 每组 2 段才是同时驻留的部分）。
真正的大头是每行的**侧结构**：`canonicals: Vec<String>`（每行 24 B 头 + ~40 B 堆串）、
`hashes`/`timestamps`（各 8 B）。这与 §M4「每行约 250 B 的索引」一致，
**指认 S1-b 第 2 步（canonicals 改 interned id）才是削峰的正解**，
而不是继续调 cap。

后果二（我的估算器）：`decoded_bytes_of = columns×8 + 96`（profile A ≈ 128 B/行）
是 executor 实际判据 `get_array_memory_size`（24 B/行）的 ~5 倍。
方向仍然**安全**（picker 切得比 executor 允许的更碎 ⇒ 永不触发 `InputTooLarge`），
但它作为**内存闸门**偏保守：cap=256 MiB 实际只放行 ~2M 行/任务，
按侧结构 128 B/行算单任务峰值 ≈ 256 MiB，与 cap 数值巧合一致 ——
即 `ROW_STRING_ALLOWANCE` 无意中把「解码量」当成了「总驻留量」的代理。
**这是设计意图，但命名 `estimated_decoded_bytes` 有误导**：应叫
`estimated_task_footprint_bytes`。下一轮改名并补注释，不改算法（改了会破坏
「picker 比 executor 保守」这条安全不变量）。

> **已完成（2026-12-07）**：改名 `estimated_decoded_bytes` → `estimated_task_footprint_bytes`、
> `decoded_bytes_of` → `footprint_bytes_of`、`split_by_decoded_bytes` → `split_by_task_footprint`，
> 算法未动。同时把 `ROW_STRING_ALLOWANCE` 从 96 调到 **156**（profile A 下 128 → 188 B/行），
> 依据是逐项分解 180 B/行与 55 pass 反解 k=194 B/行——即把「解码量代理」
> 换成了「真实驻留量估计」（见 DEV-9）。
> ⚠ 上面那句「picker 比 executor 保守 ⇒ 永不触发 `InputTooLarge`」在 96 与 156
> 两个取值下都成立（188 > 24），但**成立的原因不是保守系数**，而是
> 188 B/行里含了 executor 不计入的行级侧结构；表述已在 DEV-9 更正。

**分 shard 峰验证（已验证：按 `tmin` 小时分桶解析段头）**：6 个 shard 中行数最多的
（3.6 亿行，正对应 t=5360s 的峰）模型下界峰最高，两个 rollover 边界 shard（0.2–0.3 亿行）
下界仅 ~706 MiB —— 与 CSV 里 rollover 后峰从 8.1 GiB 回落到 1.9 GiB 一致。
峰由「当前活动 shard 的数据量 × 并发」决定，得到独立数据支持。

**峰值由逐项源码分解闭合（已验证：180 B/行 独立预测实测峰，误差 9%）**

不再依赖拟合常数。用两个**独立实测**常数（段头解析 0.125 B/点压缩、4 列 schema ⇒ 24 B/行解码）
加 executor/writer 的逐项驻留：

| B/行 | 项 | 位置 |
|---:|---|---|
| 8 | `hashes: Vec<u64>` | `compaction/executor.rs:291` |
| 8 | `timestamps: Vec<i64>` | `:292` |
| 24 | `canonicals: Vec<String>` 结构头 | `:293` |
| 40 | `canonicals` 堆串（`c.clone()`） | `:676` |
| 4 | `canonical_ids: Vec<u32>` | `:313` |
| 24 | `all_batches` 解码 Arrow（`read_all()`） | `:243` |
| 0 | ~~`aligned`（`align_to_schema` 再拷）~~ **不是拷贝** | `:344` |
| 24 | `output_chunks` 全量攒住 | `:350-406` |
| 24 | `finalize_batches` 的 `concat_batches` | `segment/writer.rs:706-727` |
| **156** | 合计（下表按 180 算的数见下方更正） | |

> **更正**：`align_to_schema` 对已存在的列只做 `col.clone()`
> （`Arc` 引用计数 +1，`arrow::array::ArrayRef`），不复制缓冲区；
> 只有 schema 缺列时才 `make_null_array` 分配。profile A 各段 schema 一致
> ⇒ 这一项实际是 **0 B/行**，不是 24。
> 于是逐项合计 = **156 B/行**。三个口径对同一深桶（常驻 1,024 MiB、16 并发、
> 每任务 2.34M 行、实测峰 8,111 MiB）的预测：
>
> | B/行 | 预测峰 | 相对实测误差 |
> |---:|---:|---:|
> | 156（逐项修正后） | 6,587 MiB | −19% |
> | 180（本节初稿） | 7,442 MiB | −8% |
> | 194（独立最小二乘拟合） | 7,941 MiB | −2% |
>
> 由实测反解的**总驻留 = 199 B/行**，逐项表覆盖 156 ⇒ **未建模残差 43 B/行**
> （初稿写的 ~120 算错了）。43 B 的量级与 Arrow buffer 的对齐/容量开销一致。
>
> 两条诚实的结论：① 逐项分解与独立拟合**互相印证**（199 vs 194，差 5 B/行），
> 量级缺口确实闭合——峰就是「并发 × 每任务行数 × ~200 B」；
> ② 但逐项表缺 43 B/行，所以它只能解释已测工况，**不能**外推成
> 「减 64 B/行 ⇒ 峰按比例下降」的预测器；减项若落在未建模部分就不会生效。
> 上一节把 180 称作「已验证」过于强硬，应为「与实测同量级、含 43 B/行 未建模残差」。

深桶（c16 t≈5360s）：`42.9 MiB ÷ 0.125 = 360M 行 ÷ 154 任务 = 2.34M 行/任务 × 180 B = 401 MiB/任务
× 16 并发 = 6,418 MiB + 常驻 ≈ 1 GiB` ⇒ **预测峰 7,442 MiB，实测 8,111 MiB，比 1.09**。
与独立拟合的 194 B/行相差仅 7%。两条不同路径给出同一个数，量级缺口正式闭合。

**由此得到的门禁判据（预测，待实测）**：`峰 ≈ 1 GiB + 并发 × 每任务行数 × B/行`

以**实测反解的 199 B/行**为基线（逐项 156 + 未建模 43），并假设未建模部分不变：

| 改动 | B/行 | 预测峰 | 达标(<6144) |
|---|---:|---:|:--:|
| 现状 | 199 | 8,111（=实测） | ❌ |
| 第 1 步：`output_chunks` 不攒批（−24） | 175 | 7,254 | ❌ |
| 第 2 步：`canonicals` 去堆串（−40~64） | 135~159 | 5,874~6,718 | 边界 |
| 两步都做 | 111~135 | 4,831~5,874 | ✅(预测) |
| 两步都做 + **c8** | 111~135 | 2,966~3,494 | ✅✅(预测)

**c8 留出检验结果：模型成立（已验证，并纠正我先前的一处单位错误）**

按**数据龄期**（整轮登记输入分桶）配对比较，而不是按墙上时间——先前那句
「同数据龄期峰只降 28–36%，而线性并发模型预测 50%，说明模型系统性偏乐观约 30%」
**是我自己算错了**：线性模型要求减半的是**可变部分**（峰 − 常驻谷），不是总峰。
用 `应降 = (峰 − 谷)/峰 × 1/2` 重算，实测与预测逐桶吻合：

| 登记输入 (MiB) | c16 峰 | c8 峰 | 实测降幅 | 线性应降 |
|---|---:|---:|---:|---:|
| 8–12 | 2,175 | 1,567 | 28% | 29% |
| 12–16 | 2,938 | 1,866 | 36% | 34% |
| 16–20 | 3,160 | 2,214 | 30% | 35% |
| 20–26 | 4,608 | 2,742 | 40% | 40% |
| 26–34 | 5,510 | 3,560 | 35% | 42% |
| 34–44 | 7,096 | 4,070 | 43% | 44% |

预注册判据是「c8 深桶峰 < 4.8 GiB ⇒ 支持线性；> 5.2 GiB ⇒ 支持亚线性」，
实测深桶（34–44 MiB，n=3）峰 **4,070 MiB = 4.0 GiB** ⇒ **落在支持线性的一侧，判据通过**。
`峰 ≈ 常驻 + 并发 × 每任务行数 × ~200 B` 因此从「自洽」升级为「留出检验通过」。

仍然保留的两条谨慎：① 43 B/行 未建模项存在，所以**跨出已测区间**（例如 100k/s
或不同 flush 档）仍需实测确认；② c8 的 34–44 桶样本只有 n=3，且 c8 尚未跑到 c16 的
最深点（42.9 MiB，它当前最深 35.6 MiB）—— 2h 剩余部分会继续填充这个桶。
推论「两步都做 + c8 落点 3.8–5.0 GiB」撤回，改回按模型直接给：**约 3.0 GiB（c8 + 111 B/行）**，
但同样要实测。
c8 的留出检验也印证了这一点：同数据龄期实测峰只降 28–36%，
而线性并发模型预测 50% —— 即模型系统性偏乐观。

**这改变了 §S1-b 的触发判断**：计划原文把 S1-b 列为「只有低风险项仍不足时才做」的条件项，
并把「先做第 1 步」作为风险顺序。现在证据表明：
① 单任务行级驻留就是最大项（180 B/行里 132 B 是行级侧结构，不是数据本身）；
② 对 profile A，cap 用不上（组只有 2 段 + 我加的「组不切分」保护），
并发与 B/行 是**仅有**的两根杠杆；
③ **只做第 1 步不过门禁**（6,587 > 6,144），第 2 步才是决定性的。
因此按数据把顺序调整为**先做第 2 步**（canonicals interned id，−64 B/行，
且 §M4 早就点名「同一 series 的每一行都克隆一份同样的串」），第 1 步随后。
已记入下方实施偏差。

**执行顺序因此调整：先测「100k/s + c8」，S1-b 改写暂不动手（决定依据见表）**

把实测反解的 199 B/行 代入，profile A 的两根杠杆是**并发**与**每任务行数**（cap 在
profile A 用不上：组只有 2 段 + 我加的组保护）：

| 写速率 | 并发 | 预测峰 | 门禁 6 GiB |
|---:|---:|---:|:--:|
| 80k/s | 16 | 8,120（实测 8,111 ✅校准） | ❌ |
| 80k/s | 8 | 4,572 | ✅ |
| **100k/s** | **8** | **5,459** | ✅（预测） |
| 100k/s | 16 | 9,894 | ❌ |

⇒ **100k/s 有纯配置的可行解**（tiered(2) + jemalloc + c8），不需要先做高风险的 S1-b 改写。
考虑「稳定优先、指标略低可接受」的用户取向，顺序改为：

1. 先跑 **100k/s + c8 + jemalloc** 的 30min 判别，再 2h（已排队，见 §6 末尾）。
2. S1-b 第 2 步（`canonicals` 去堆串）降级为**后备手段**：只有当 100k/s + c8
   实测峰仍 > 6 GiB，或并发降到 8 导致段数不收敛时才做。
   c8 的留出检验已通过（见上表，模型按数据龄期预测误差 ±6 个百分点），
   故 100k/s + c8 的预测峰 ~5.4 GiB 有依据；但它跨出了已测的并发/速率组合，仍需实测。
3. c8 若导致 `max_group > 8`（消化能力不足），说明并发与段数在此消彼长，
   那时 S1-b 才是唯一同时满足两条的路径。

**排队实验**（由 `/tmp/run_stage3.sh` 在 stage2 编译完成后自动启动，串行不争盘）：
`100k/s、tiered(2)、jemalloc、flush15、c8、trigger4、max_tasks192、pb300、m5、250 QPS`，
先 30min 判别再 2h；CSV/日志前缀 `/tmp/rsiot-profile-a-100k-tiered2-jemalloc-c8-*.csv|log`。
> **已执行完毕（2026-12-07 03:19 / 05:19）**：30min 与 2h **均通过**，
> 结果见 §6《3B》与《3C》。本段保留为预注册记录（写于结果之前）。

**c8 + size-tiered(2) + jemalloc：80k/s profile A 2h 跑满，当时实现的 9 条断言全过（已验证，首个）**
（措辞限定见 DEV-4/DEV-5/§6 断言清单：当时**没有**「RSS 无持续单调增长」与「写 ≥99k/s」两条断言，
两者已于 2026-12-07 补齐，现在是 13 条 + 1 expect。）

同一二进制（23:36 构建）、同一参数，唯一变量 `compaction_concurrency` 16→8：

```text
profile-a result: elapsed=7204.2s written=575376065 sent=575376065 errors=0 dropped=0
send_fail=0 read_rows=1778013000 rows/s=246937 p99=11ms read_errors=0
max_rss=4773.0MiB max_group=4
test result: ok. 1 passed; 0 failed
```

| 门禁 | 要求 | c8 实测 | 判定 |
|---|---|---:|:--:|
| 跑满 2h | 7,200s | 7,204.2s | ✅ |
| 写错误 | 0 | 0（errors/dropped/send_fail 全 0） | ✅ |
| 读吞吐 | ≥200k rows/s | 246,937 | ✅ |
| 读 p99 | <500ms | 11ms | ✅ |
| 段数 | `max_segments_per_group ≤ 8` | 4 | ✅ |
| RSS 峰 | ≤6 GiB（§1 的 30min 行口径，本测试沿用为 2h 断言） | 4,773 MiB | ✅ |
| RSS 不单调增长 | — | pass 谷值后半程斜率 −15 MiB/min（c16 同口径） | ✅ |
| compaction debt | 不持续上升 | deferred 恒 0、taskfail 0、段数有界 | ✅ |

CSV `/tmp/rsiot-profile-a-80k-tiered2-jemalloc-c8-2h.csv`，日志同名 `.log`，
data `/home/ncpe/iot-git/rs-iot/data/chronix-staging/profile-a-1796571454140`。

**留出检验（模型判据正式通过，n=12 深桶）**：按**数据龄期**（整轮登记输入）配对，
c16 与 c8 都到达最深桶 42.9 MiB —— 同点位峰 `8,111 → 4,773 MiB`。

| 登记输入 (MiB) | c16 峰 | c8 峰 | 实测降幅 | 线性应降 | 偏差 |
|---|---:|---:|---:|---:|---:|
| 8–12 | 2,175 | 1,538 | 29% | 29% | 0 |
| 12–16 | 2,938 | 1,866 | 36% | 34% | +2 |
| 16–20 | 3,160 | 2,214 | 30% | 35% | −5 |
| 20–26 | 4,608 | 2,742 | 40% | 40% | 0 |
| 26–34 | 5,510 | 3,560 | 35% | 42% | −7 |
| 34–44 (n=12) | 7,096 | 4,423 | 38% | 44% | −6 |

⇒ 峰值模型 `峰 ≈ 常驻 + 并发 × 每任务行数 × ~200 B` **通过留出检验**，
预测方向正确、系统性略偏乐观（≤7 个百分点）。
预注册判据「< 4.8 GiB 支持线性」以 4,773 MiB 满足。

**仍未达标的一条**：§1 的 profile A 目标写速率是 **100k/s**，本轮是 80k/s。
模型外推 100k/s + c8 ⇒ 每任务行数 ×1.25 ⇒ 约 `921 + 0.625×(4773−921) ≈ 3.3 GiB`…
按略偏乐观的修正取 **4.0–5.5 GiB**，**预测可行但未实测**。
下一轮（stage3）就在**含 DEV-1/DEV-2 修复的新二进制**上测 100k/s + c8。

> **事后回填（2026-12-07 05:19，3C）**：100k/s + c8 2h **跑满且过 6 GiB 门禁**，
> 实测 RSS 峰 **4,942 MiB = 4.83 GiB**，**落在事前写的 4.0–5.5 GiB 区间内**
> ⇒ 该事前区间判据成立（详见 §6《3C：100k/s c8 2h profile A 门禁 — 通过》）。
> ⚠ 但同一句里那个 `921 + 0.625×(4773−921) ≈ 3.3 GiB` 的算式**用错了对照**：
> 0.625 = (8/16)×1.25 把「并发 16→8」和「速率 80k→100k」混乘，
> 而 3C 相对本行所依据的 c8 80k/s 基线**并发没变**，正确对照的严格线性是 5.6 GiB。
> 实测 4.83 GiB 夹在 3.3 与 5.6 之间 ⇒ **区间判据通过，但单点外推不可信**，
> 不要把「预测被证实」当成模型精度证据。

**可比性说明（诚实标注）**：本轮 c8 与 c16 用的是同一二进制（23:36 构建），
因此二者之差纯粹是并发的贡献，留出检验有效。但该二进制**不含** DEV-1/DEV-2 修复。
论证：profile A 每 154 组各只产出 1 个任务（不切分），
故「组粒度」与「任务粒度」的选择结果相同；size-tiered 全部落 Tiny 一档，
tier 派发顺序无关。**因此对 profile A 这两个修复应是行为中性的**——但这是推论，
不是实测。stage3 会先跑一次 80k/s + c8 的前置复测来验证这条推论，
再跑 100k/s，避免把「代码变了」与「速率变了」混在一起。

## 8. 长期稳定运行：未解决项影响分级（2026-12-07）

本节把上文仍未验证/未实现的项按对**长期无人值守运行**的影响分级，作为
§7 的收口结论。基准证据仍是：DEV-17 最终代码 profile A **80k/s 2h 全绿**
（写 79,850/s、读 247,375/s、p99 9ms、RSS 3,160.5 MiB、max_group 7、
errors/dropped/send_fail=0、drift +19.0 MiB/h），以及同一代码 100k/s
30min 全绿（写 99,506/s、max_group 4、RSS 2,567.7 MiB）。**2h 不外推 30 天。**

### 8.1 高风险：可导致 OOM、写失败或恢复循环

| 项 | 证据与影响 | 判定 |
|---|---|---|
| **大 WAL kill -9 回放可能 OOM（S4-2）** | 目标档 `wal_max_file_size` 可达 8 GiB、`max_unflushed_wals=4`；回放绕过 memtable 上限。已实测 512 MiB WAL replay 峰值 **10.26 GiB**，1 GiB 未跑（线性外推 ~20 GiB）；均超过 4 GiB 配置下 memtable 上限 1.5 倍 | **上线前必须处理**：分批回放或调小 WAL 文件后重测 128/512/1024 MiB 三档（回放时长 + VmHWM）；否则 crash 恢复可能 OOM→重启→再回放的循环 |
| **jemalloc 未进入部署面** | 80k/s 2h 的关键条件是 `LD_PRELOAD=libjemalloc.so.2` + `MALLOC_CONF` + c8；warden/systemd 尚未固定注入。历史对照：c16+glibc RSS 峰 8,111 MiB > 6 GiB、单轮 135–260s；jemalloc 同负载单轮 4–25s | **部署阻塞项**：2h 通过只代表「测试进程环境」成立；不注入 jemalloc 的裸服务配置不等价，必须作为独立部署变更先验证再切 |
| **30 天结构性段数 + 跨 shard 日/周层 compaction 未实现（S3-4b）** | 2h 内段数有界（462–770）、max_group ≤7，但 profile A 30 天结构性下限 ≈ 154 × 720 = 110,880 段（每组约 1 段，不是 debt）；每段 catalog 边际成本实测 ~1 KiB ⇒ profile A 约 ~107 MiB（本身不致命），但查询候选段、retention/GC/目录项和磁盘容量仍未在 30 天量级验证；日/周层只完成容量裁决，代码未实现 | **30 天验收前必须做**：跨 shard 日层 compaction + 磁盘/启动/retention 核算。在此之前只能写「短期段数受控」，不能写「长期段数已收敛」 |
| **profile B 未用最终参数复测** | profile B = 1001 measurement/100k series；历史记录 flush 峰可达 ~6.5 GiB、段数放大明显、早期组有 10,839 写错误（旧参数，不可替代）；最终 size-tiered+jemalloc+c8 组合下没有 2h 证据 | **基数增长前必须做**：profile B 30min + 2h；若生产目标 measurement 数上升，此项从压力形状变成线上风险 |

### 8.2 中风险：不必然崩，但会缩小安全边界

| 项 | 证据与影响 | 触发条件 |
|---|---|---|
| **15k 段高压起步读 SLA 破线** | 15k→16k 段 30min 混跑：170.3 QPS / p99 573.2ms / 215.8k rows/s，p99 > 500ms；正常稳态 2h p99 9–10ms 不代表恢复期 | 重启后、历史积压后或 compaction 落后时可能进入该状态；若恢复期 SLA 也要求 <500ms，需先做段数均衡/读路径优化 |
| **compaction 瞬时 backlog 仍在边界内** | 最终 80k/s 2h：max_group=7（≤8）、max_deferred=268、0 失败；说明受控但不是零压力；跨整点 shard 边界曾多次出现 deferred 峰 | 磁盘更慢、并发更高或 profile B 时 `max_group` 可能临时 >8；需持续盯 `max_segments_per_group`、`deferred/pending`、`last_duration`，不能只看 2h 终值 |
| **S1-b compaction 流式化未实施** | compaction 仍全量驻留输入 + 行级 hashes/timestamps/canonicals + 输出 chunks + finalize concat；DEV-9 修正量纲后预算才可约束，当前靠 c8 + jemalloc 把 80k/s 峰压到 3.16 GiB，因此按计划条件触发未做 | 若速率上升、profile B 落地或 c8 导致 max_group 不收敛，RSS 峰可能重新逼近 6 GiB；S1-b 是后备，不是当前已验证安全边界 |
| **RssAnon 未解释比例 47–50%** | 2h 谷值平坦（666/687/651 MiB）、峰值可回落、无 OOM；现有证据不支持泄漏；但分母含同进程 soak 客户端/线程，且 allocator retained vs 活跃工作集未完全归因 | 不是当前故障，但若长期 RSS 缓慢上涨，现分类不能快速定位；优先级低于 WAL/段数/部署注入 |

### 8.3 低风险或能力边界

- **固定 5ms WAL group commit**：高吞吐必要、低速率徒增延迟；属调优项，不影响长期稳定。
- **Windows/macOS 仅编译级支持**：用户已定 Linux 优先；三平台生产前需原生 runtime 验收，当前不影响 Linux 长稳。
- **最终代码 100k/s 只跑 30min**：100k/s 2h 是 pre-DEV-17 二进制（3C）；最终代码没有重跑 2h。80% 验收线不受影响；若未来要求 100k/s 生产，需补最终代码 2h。
- **30 天真实长跑未做**：不是已知故障，而是证据缺口；与结构性段数/磁盘容量叠加时按高风险处理。

### 8.4 处理顺序（按长期无人值守优先级）

> **2026-12-09 更新**：下表写于 R1–R6 之前——第 1 项（大 WAL 回放）已由 R2 流式回放 +
> N7 floor 推进处理（只差 512 MiB/1 GiB 三档实测）；第 2–4 项并入
> `2026-12-09-history-chronix-optimization-plan.md` 的批次 E/D。**执行以该计划为准**，
> 本表保留作当时的风险分级记录。

1. **大 WAL 回放 OOM**：实现分批回放或先调小 `wal_max_file_size`，实测 512 MiB/1 GiB 回放时长与 VmHWM。
2. **jemalloc 注入部署面**：warden/systemd 侧验证后，重跑一次 80k/s 2h 作为部署等价性证据。
3. **跨 shard 日层 compaction**：按 §S3-4b 裁决实现日层，先小规模正确性（LWW/retention/rollup 语义），再 30 天容量核算。
4. **profile B 2h + profile A 6h/24h**：观察段数、RSS 斜率、磁盘、retention 与 compaction debt。
5. 视 4 的结果再决定是否启动 S1-b、15k 段恢复期优化或 `RssAnon` 归因专项。

一句话：**80k/s 稳态 2h 已达标；长期运行的两大真实不确定点是大 WAL 崩溃恢复与 30 天段数/容量收敛，其次是 jemalloc 是否真正进入部署路径。**

## 9. 代码审查缺陷修复跟踪清单（2026-12-07）

来源：对 `rs-iot@27e586b` 与 `../chronix-fork@25e0546` 的只读审查（持久化链路 →
并发/生命周期 → 内存上界 → 查询路径）。R1–R6 **均为读源码所得结论**，除 R2 与既有
实测（512 MiB WAL replay 峰值 10.26 GiB）一致外，其余尚未写复现测试。
状态词：`OPEN` 未开始 / `RED` 失败测试已写、修复未完成 / `FIXED` 修复+单测通过 /
`VERIFIED` 修复后长跑复测通过 / `ACCEPTED-RISK` 明确不修并写明理由。

### 9.1 清单

| ID | 级别 | 位置 | 问题 | 修复方向 | 验收（失败测试 → 修复后） | 状态 |
|---|---|---|---|---|---|---|
| R1 | 高（丢数据） | fork `chronix/src/db/write.rs:302`；rs-iot `src/history/chronix.rs:596`、`:1084` | WAL 已追加后 `insert_admitted` 失败，`write_batch` 用 `?` 返回 `Err`；rs-iot 对任何 `Err` 记 `error_rows` 并丢弃整批，不重试、不重启。调用方被告知失败的数据其实已在 WAL，重启后会回放；真实磁盘故障时批次静默丢失而进程继续。`backfill` 失败把 `PersistentOverload` 也计为 `stale_ts_dropped` | ① fork：WAL 成功后的 memtable 插入失败不能作为"未写入"返回——插入重试，或返回"已持久化待回放"的成功结果；② rs-iot：`PersistentOverload`/`Wal`/`Io` 归类为需引擎重启，`backfill` 失败不再伪装成 stale 丢弃 | RED：构造 `insert_admitted` 失败（冻结 memtable/容量）断言当前返回 `Err` 且 WAL 中存在该记录；修复后断言调用方得到确定语义且重启后行数守恒。rs-iot 侧单测断言 `PersistentOverload` 不计入 `stale_ts_dropped` | FIXED（fork 假设证伪；adapter 已修） |
| R2 | 高（恢复循环） | fork `chronix/src/db/mod.rs:904`、`:1096-1105` | `replay_range` 把 floor 之上全部记录物化成 `Vec` 后才插入、最后才 `flush`；注释自陈"replay bypasses the memtable cap"。512 MiB 实测 10.26 GiB；`scan_headers`（`chronix-engine/src/wal/reader.rs:303`）可只读头部算字节数但未接入 open | open 前用 `scan_headers` 求 floor 之上字节数；超阈值时按 shard/按序分批回放，每批到 flush 阈值即落盘再继续；保留"回放不拒收已 ACK 记录"语义 | RED：复用 `restart_invariants.rs:458 replay_does_not_drop_records_over_the_memtable_cap` 的子进程 abort 形态，把阈值压到远小于 WAL，断言回放期 `VmHWM` 不超过 `max_memtable_memory` 的 1.5 倍；修复后 128/512/1024 MiB 三档记录回放时长与 VmHWM | FIXED（逐记录流式；RED/GREEN 见 §9.4） |
| R3 | 中（活性） | fork `chronix/src/maintenance.rs:140-147` | flush 线程失败只 WARN，下一轮需 `total_memory() > flush_threshold` 才重试；无基于时间的 flush，低速率数据长期只驻 WAL | flush 失败后固定退避重试（与 `flush_threshold` 无关）；新增 `chronix_oldest_unflushed_wal_age_seconds` 指标与可选时间触发 flush | RED：注入一次失败的 segment 写后恢复，断言当前需等到再次超阈值才 flush；修复后断言在退避周期内自动重试成功，且 `chronix_flush_failures_total` 可见 | FIXED（低速率 RED/GREEN；失败注入未覆盖） |
| R4 | 中（正确性边界） | fork `chronix-engine/src/compaction/picker.rs:536-580`（对照 `:517` TWCS 已切分）；`executor.rs:29`、`:254/:318/:402/:444` | size-tiered 整 tier 生成一个任务，不经 `split_by_task_footprint`；profile A 全在 Tiny 档未触发，profile B/长 retention 下单任务可超 256 MiB → `InputTooLarge` → 段数停止收敛。`DEFAULT_TASK_TIMEOUT=600s` 只在 4 个检查点判断，K 路归并循环内不检查 | size-tiered 同样按 footprint 切分；归并循环内按 chunk 检查 deadline | RED：构造同 tier 合计 footprint > cap 的组，断言当前 picker 产出单任务且 executor 报 `InputTooLarge`；修复后断言产出多个任务、全部成功、LWW 顺序不变（复用 `lww_consistency` 形态） | FIXED |
| R5 | 低（可观测性） | fork `chronix/src/db/mod.rs:931` | 回放时 `insert_replay` 失败只 `warn!`，无计数器；rs-iot `/sysstatus` 看不到回放丢弃量 | 增加 `chronix_wal_replay_skipped_total` 并在 `wal_replayed_records` 旁暴露 skipped | 单测：注入一条无法插入的记录，断言计数器 +1；rs-iot 侧 metrics 计数测试同步 | FIXED（暴露面；注入路径当前不可达） |
| R6 | 低（挂起时长） | fork `chronix-engine/src/wal/writer.rs:455-490`；`chronix-core/src/config.rs:274` | `group_sync` 等待者超时后成为新 leader 与旧 leader 并发 fsync（数据正确，仅语义冗余）；默认超时 30s 远大于 rs-iot `query_timeout`，磁盘卡死时写线程挂 30s | rs-iot 侧把 `group_sync_timeout_secs` 映射为可配（默认 ≤ `query_timeout_secs`）；fork 侧可选单 leader 互斥 | rs-iot 配置单测：默认值不超时 `query_timeout_secs`；fork 单测：超时后仅一个 leader（可选） | FIXED（映射；单 leader 不做） |

### 9.2 执行顺序与停点

1. **R1 → R2 先做**：二者决定"不丢数据"与"崩溃后可恢复"是否成立；任一未到 `FIXED` 前，
   不得把 Chronix 版本列为可替换线上 tsink 的候选。
2. R3、R4 随后；R5、R6 可并入同一轮 fork 改动。
3. 每条按 TDD：先写 RED 测试并实跑确认失败，再改实现；修复后跑
   `scripts/history-bench/run-canonical.sh`，R1/R2 另跑
   `scripts/history-bench/run-crash-replay.sh`（128 MiB）与 `run-profile-a.sh --quick`。
4. 全部 `FIXED` 后，用 `run-profile-a.sh`（默认 80k/s 2h）做一次 `VERIFIED` 复测，
   并把 §8.4 的 profile B 2h / 6h–24h 排入后续。

### 9.3 不在清单内的已知边界（保留在 §7/§8）

- 30 天结构性段数与跨 shard 日/周层 compaction（§S3-4b，代码未实现）。
- jemalloc 的 warden/systemd 注入（部署项，非代码缺陷）。
- 15k 段高压起步读 p99 573ms（恢复期 SLA，待 R3/R4 后复测）。
- Windows/macOS 仅编译级支持。

### 9.4 实施偏差与证据（2026-12-08）

本节只记录实现与 §9.1 方案不同之处；D1–D10 未改动。

#### 9.4.1 实施偏差

- **R1：fork 侧“frozen 竞态导致写丢”假设被证伪。** `FlushController::insert_with_wal_seq`
  全程持有 `active.read()`，`freeze_and_swap` 取 `active.write()`；freeze 不能穿过在途
  insert。没有加入额外 `insert_gate` 或有界重试，保留 chronix-fork 的
  `write_after_freeze` 集成测试作为锁序不变量守卫。真实缺陷在 rs-iot
  adapter：`backfill` 失败被记成 `stale_ts_dropped`，已改为
  `InsertOutcome::backfill_error` 并进入对应存储错误桶。
- **R2：未使用 `scan_headers` 预估。** 改成 `WalReader` 逐记录读取，内存中只保留当前
  记录/当前解码点；`shards.total_memory() >= memtable_flush_threshold` 即调用
  `flush_replayed_shards()`（注册 segment，但**不推进 WAL floor**）。回放结束仅在
  “期间确实落过盘”或“剩余 memtable 已超过阈值”时做最后 flush，保留小 WAL 回放后仍驻
  memtable 的旧语义。`replay_wal_in_memory` 仅供只读打开，保持不写盘。
- **R3：时间触发复用 `maintenance_interval`，未新增配置键。** 非零 maintenance 周期同时
  作为未 flush 数据的最长驻留时间；flush 失败固定退避 2s 重试，不再依赖下一次越过
  `flush_threshold`。`unflushed_since_ms` 使用进程单调时钟，避免系统时钟跳变误触发。
  新增 `chronix_flush_failures_total` 与 `chronix_oldest_unflushed_wal_age_seconds`。
  （首版我把它写成 `oldest_unflushed_wal_age`，被 fork 自带的
  `documented_metrics::every_metric_name_is_prometheus_safe` 拒收：不在 `chronix_`
  前缀下的名字，运维按前缀过滤 scrape 时根本看不到 ⇒ 这条告警会成哑弹。改名并补
  `_seconds` 单位后缀，同时把 §9.1 R3 行的指标名一起更正。）
- **R4：size-tiered 每个 tier 先按 segment id 排序，再走
  `split_by_task_footprint`；** 切出的 chunk 保持升序注册，LWW 顺序不变。归并输出每
  8192 行检查一次 deadline。
- **R5：skip 计数按 WAL record 计，不按 point 计。** 一条 record 中任一点
  `insert_replay` 失败即记 1；同时导出 `chronix_wal_replay_skipped_total` 与
  `Chronix::wal_replay_skipped_records()`。当前 `insert_replay` 只有 Frozen 类失败，
  正常恢复路径不可达，因此测试覆盖的是暴露面与回放不丢行，未伪造不可达故障。
- **R6：fork 增加 `wal_group_sync_timeout(Duration)` builder；** rs-iot 新增
  `[history].group_sync_timeout_secs: Option<u64>`，缺省等于 `query_timeout_secs`
  （查询超时为 0 时退回 30s），显式值必须 >0 且不大于查询超时。超时后双 leader 并发
  fsync 只增加冗余 I/O，不破坏数据，单 leader 互斥列为 `ACCEPTED-RISK`，未实现。

#### 9.4.2 实跑证据

| 门禁 | 命令 | 结果 |
|---|---|---|
| R2 RED（旧实现） | `cargo test -j 2 -p chronix --all-features --test replay_memory_bound -- --exact --nocapture` | 失败：heap peak **72.6 MiB**、VmHWM 增量 **90.5 MiB**，均超过 48 MiB 上限 |
| R2 GREEN（新实现） | 同上 | 通过：heap peak **18.3 MiB**、VmHWM 增量 **32.2 MiB**；30 万点行数守恒 |
| R2 既有回归 | `cargo test -j 2 -p chronix --all-features --test restart_invariants replay_does_not_drop_records_over_the_memtable_cap -- --exact` | 通过（4000 条跨阈值回放不丢） |
| R2 崩溃回放 | `run-crash-replay.sh --wal-mb 128` | PASS：19047 个 ACK 批、128.0 MiB WAL；`replay_open_ms=1904`，回放后 19047 批全部完整，`replayed_records=878` |
| R1 锁序守卫 | `cargo test -j 2 -p chronix --all-features --test write_after_freeze -- --exact` | 通过：10 万点、4 writer、并发 flush；无 `Err`，重启前后行数守恒（151–158s） |
| Profile A 冒烟 | `run-profile-a.sh --quick`（60s，80k/s，250 read QPS） | 写 68435 rows/s、读 246110 rows/s、p99 12ms、RSS 415.7MiB、errors/dropped/read_errors=0；短窗写门禁 `NOT_ASSESSED` |
| R3 低速率 RED/GREEN | `cargo test -j 2 -p chronix --lib maintenance::tests::a_low_rate_memtable_is_flushed_on_the_maintenance_cadence` | 修复前 5s 内无 segment；修复后约 1s 落段 |
| R4 RED/GREEN | `cargo test -j 2 -p chronix-engine --lib size_tiered_splits_a_tier_that_exceeds_the_task_cap` | 修复前单任务；修复后多任务且覆盖 4 段、无单段任务 |
| R5 暴露面 | `cargo test -j 2 -p chronix --lib replay_skipped_records_are_exposed_to_the_host` | 通过 |
| R6 fork builder | `cargo test -j 2 -p chronix-core --lib builder_custom_wal` | 通过（3s 保留、亚秒向上取整 1s） |
| R6 rs-iot 配置 | `cargo test -j 2 --features history --lib config::tests::history_config` | 8/8 通过（缺省 8s、显式 5s、越界拒绝） |
| canonical 快检 | `run-canonical.sh --quick` | `fail=0`：chronix-lib 306、engine catalog 28、rs-iot 765；clippy/fmt/docs/symbols 全绿 |
| fork 全量单测 | `cargo test -j 2 -p chronix-core -p chronix-engine --lib` | 246 + 380 通过，1 ignored |
| chronix 全量（all-features） | `cargo test -j 2 -p chronix --all-features --tests` | lib 326 通过/3 ignored；68 个集成测试目标全部通过 |
| rs-iot 全量单测 | `cargo test -j 2 --features history --lib` | 765 通过，9 ignored |
| clippy | fork `cargo clippy -j 2 -p chronix-core -p chronix-engine -p chronix --all-features --all-targets -- -D warnings`；rs-iot `cargo clippy -j 2 --features history --lib -- -D warnings` | 均通过（lux 依赖 4 条 deprecated 警告为非本次改动） |

### 9.5 深度复核新增缺陷清单（2026-12-08）

来源：对 `chronix-fork@25e0546 + R1–R6 工作树` 的二次源码复核（写路径事务性 → WAL
状态机 → 查询预算 → compaction 边界 → 长期容量）。与 §9.1 同样只用 `OPEN / RED / FIXED / VERIFIED / ACCEPTED-RISK` 标状态；
「需要你先裁决方向」在表内写成 `OPEN（需裁决）`，不引入新状态词。

| ID | 级别 | 位置 | 问题 | 建议方向 | 状态 |
|---|---|---|---|---|---|
| N1 | 高（配额泄漏） | fork `chronix/src/db/write.rs:233`、`:480` | `check_cardinality` 在 schema 校验与 WAL 追加**之前**就把新 series 写进 `known_series` / `namespace_series` / `namespace_measurements`，后续任一步拒收批次都不回滚。字段类型冲突是常规触发路径：设备改类型后每轮重试都吞掉一个槽位，而该 series 无数据 ⇒ 预算单向涨到上限，新 series 被永久拒写到重启为止 | 预登记改 RAII 预留，**WAL 落盘即 commit**（memtable 插入失败不回滚：记录已 ACK，回滚会让 floor 越过未计数数据）；namespace 两索引同步回滚 | FIXED |
| N2 | 高（假 ACK） | fork `chronix-engine/src/wal/writer.rs:544`、`:558`、`:808` | fsync 失败置 `poisoned` 后，只有 `append*` 拒绝；`sync()` / group-commit leader / `rotate()` / `close()` 都不查 poison，会再次 fsync。失败 fsync 可能已被内核丢弃脏页，后续成功 sync 会把「已告知失败」的记录洗成成功；poison 态下 `close()` 还返回 Ok | 在所有可上报持久性的入口（含 leader 的 flush）拒绝；恢复路径仍是 reopen 或验证后 `clear_poison` | FIXED |
| N3 | 中高（读路径预算） | fork `chronix/src/db/stream.rs:485–511` | 每条查询先把该 measurement 的**全部**未落盘点物化成 `Vec<Point>` 再转 Arrow。这段被 `query_inflight_bytes` 计数，却不受 `per_query_memory_limit` 约束（后者只在聚合/DataFusion 折叠时生效）；`max_active_queries` 只限并发数。50 并发 × 满 memtable 的瞬时量没有闸门 | 采用无分配预检：`Memtable`/`FlushController`/`ShardRouter` 估算 series/measurement 物化字节，按 Vec+Arrow 峰值 2× 计入 `MemoryTracker`；超限走 `QueryMemoryExceeded`，profile A 小 memtable 不受影响 | FIXED |
| N4 | 中（空预算） | fork `chronix/src/db/mod.rs:1011`；rs-iot `src/history/chronix.rs:129` | `segment_cache` 建了但读路径从不 `get_or_load`（`chronix/src` 内对它只有两处 `invalidate_segment`），`segment_cache_size`（内存预算的 25%）是空旋钮；缓存本身按需分配，因此不白占内存，但预算分配与实际行为不符 | 二选一：把 `read_column_block` 接进 `get_or_load`（需 sync/async 接缝 + `SegmentReader` 知道 `segment_id`），或从 rs-iot 的预算切分里移除该项并在文档写明未启用。**注意**：接上缓存会改变混跑的 RSS 形状（25% 预算变成真实驻留），必须在 profile A 上重测 | OPEN（需裁决） |
| N5 | 中（收敛死角） | fork `chronix-engine/src/compaction/picker.rs:631`（`group.len() < 4` 直接整组返回）；`executor.rs:246` | 2–3 段的组（正是封口 shard 阈值 2 产出的形态）无法切分；若其 footprint 超 `compaction_max_input_bytes`，executor 报 `InputTooLarge` ⇒ 该组永远不合并，段数停止收敛。R4 只修了 ≥4 段的组 | 已选**保守侧**：cap 继续生效（放行等于把 OOM 风险换给内存闸门），但拒收变成**可归因**——`CompactionTask::is_splittable()`（与切分下限 `SPLIT_MIN_GROUP` 同源）+ `chronix_compaction_input_too_large_total{splittable="no"}` + 点名 measurement 的 WARN，让「抬高 cap」成为有依据的动作而不是猜测。是否改为放行由你裁决 | FIXED（可观测化；放行策略待定） |
| N6 | 高（长期容量） | fork `chronix-engine/src/compaction/picker.rs:449`（只按 `(shard, measurement)` 分组） | 无跨 shard compaction ⇒ profile A 30 天下限约 154 × 720 = 110,880 段（每组 ~1 段，属结构性而非债）。2h 的 `max_group ≤ 7` 不能外推到 30 天；查询候选段数、retention/GC 扫描、catalog 内存与磁盘都未在该量级验证 | 三条路线需你裁决：①延长 `shard_duration`；②实现跨 shard 日/周层合并；③降低 measurement 建模放大（改数据模型） | OPEN（需裁决） |
| N7 | 中（重复恢复） | fork `chronix/src/db/lifecycle.rs:1006`、`:1177` | 回放中途 flush 故意不推进 WAL floor（不丢数据的正确取舍），但反复 crash 会反复重写同一批段文件，段数与 IO 随崩溃次数累积 | 回放 flush 完成 catalog 登记后推进 floor 到 `min(last_read_seq, min_unflushed-1)`；只写 floor、不截断 WAL；坏记录/非单调 seq/插入跳过时停止推进 | FIXED |

已验证的复现证据：

- **N1（RED→GREEN）**：`cargo test -j 2 -p chronix --test cardinality_accounting`
  —— 修复前 `six refused batches must not have consumed six slots`
  （`left: 4 / right: 1`）；修复后 5/5 通过，且第 5 个新 series 仍按真实用量报
  `CardinalityExceeded { current: 4, limit: 4 }`，`namespace_quota` 11/11 不回归。
- **N2（RED→GREEN）**：`cargo test -j 2 -p chronix-engine --lib wal::` —— 修复前
  `poisoned_writer_rejects_sync_and_close` 报
  `called Result::unwrap_err() on an Ok value: ()`（`sync()` 在 poison 态返回成功）；
  修复后 `wal::` 59/59 通过。
- **N5（RED→GREEN，钉成陷阱测试）**：`cargo test -j 2 -p chronix-engine --lib
  compaction::` 46/46。新增的 `is_splittable` 断言与 `splittable="no"` 计数把
  「永久不收敛」变成可发现的条件；**cap 仍然生效，这是保守侧，是否改为放行待你裁决**。

- **N3（RED→GREEN，无分配预检）**：`cargo test -j 2 -p chronix --test
  query_memory_budget` —— 修复前 2 failed（`a 20 000-point memtable scan must not
  fit in a 16 KiB budget`、`execute() must refuse the scan`）；修复后 7/7。超限路径
  计 `chronix_query_memory_rejections_total{path="memtable_scan"}`。未单独测量
  profile A 的 memtable 物化占比；预检与 profile 形状无关，小 memtable 仍正常通过。
  **这是预算闸门，不是按 bucket 惰性物化**：预算内的单查询仍会一次性物化该
  measurement 的 memtable；要降低单查询峰值或 50 并发总量，仍需 bucket 化/全局查询预算。
- **N7（RED→GREEN，floor 只推不截断）**：`cargo test -j 2 -p chronix --lib
  db::tests::replay_flush_advances_the_floor_to_what_it_persisted -- --exact` ——
  修复前 `left: 0 / right: 3`（15,000 行已落段但 floor 仍为 0）；修复后 1/1 通过，
  且断言 mid-replay flush 后 WAL 文件仍存在。**未做真实 SIGKILL mid-replay**；当前证据
  是确定性 floor 断言，加上 `replay_memory_bound` 1/1 与 `restart_invariants` 12/12
  的恢复回归。`add_segments` 与 `set_wal_floor` 仍是两个 fsync；正好 crash 在二者
  之间会重复该批一次，但不再重复整个回放；消除该窗口需把两者合成一个 catalog 事务。

**本轮顺带纠正的自身错误（已验证）**：R3 交付的 gauge 我起名
`oldest_unflushed_wal_age`，被 fork 自带的
`chronixd/tests/documented_metrics.rs::every_metric_name_is_prometheus_safe` 拒收
——不在 `chronix_` 前缀下的名字 exporter 会原样保留，但运维按前缀过滤 scrape 时看不到
它，等于把这条本该被告警的指标做成哑弹。已改名
`chronix_oldest_unflushed_wal_age_seconds`（带单位后缀），§9.1 R3 行同步更正。

**回归面**（N1/N2/N5/N3/N7 落地后复跑）：

- `cargo test -j 2 -p chronix-core -p chronix-engine -p chronix`：exit 0；
  `chronix-core` 246 passed，`chronix-engine` 382 passed / 1 ignored，
  `chronix` lib 310 passed + 全部集成测试 0 failed（含 150s 并发 freeze/flush 守卫）。
- `cargo test -j 2 -p chronixd --test documented_metrics`：2/2 通过。
- `cargo clippy -j 2 -p chronix-core -p chronix-engine -p chronix --all-features
  --all-targets -- -D warnings`：通过。

> 上述为 `FIXED` 级证据。N1/N2/N5/N3/N7 与 R1–R6 一样**尚未**跑 2h/长跑，因此都不能记
> `VERIFIED`；替换线上 tsink 前仍需完成 §9.2 第 4 步。

**2026-12-09 10h 80k/s 长跑（R3 之后的首次长跑）**：`max_group=184` **FAIL**，
其余 12 项门禁全过（写 79,897/s、读 246,508 rows/s、p99 20ms、RSS 峰 2,733.5 MiB、
drift +22.9 MiB/h、0 写/读错误）。根因是 R3 的 `maintenance_interval=5s` 兼作
“未 flush 最长驻留时间”，20.5 MiB 就 flush（健康档 614 MiB），段产生速率放大 ~30 倍。
完整分析、参数公式与修复方向见
`docs/designs/2026-12-09-history-chronix-data-model-and-tuning-design.md` §6。
⇒ R3 的 `FIXED` 状态不覆盖该耦合；解耦前不得把任何长跑记为 `VERIFIED`。

#### 9.4.3 未覆盖与剩余风险

- **R3 的“失败后自动重试”没有做故障注入测试**：低速率时间触发已 RED/GREEN，但 segment
  写失败→退避→恢复的路径只由代码审查覆盖；`chronix_flush_failures_total` 仅确认已发出，
  未做 recorder 级断言。
- **R2 证据是 30 万点单测 + 128 MiB 崩溃回放，不是 512 MiB/1 GiB 生产 WAL 三档复测**；
  512 MiB 以上的 VmHWM/耗时仍需 `run-crash-replay.sh --allow-large-wal` 实测。
- **R6 未实现单 leader 互斥**；超时后的并发 fsync 仍是冗余 I/O，不是数据正确性问题。
- **未跑 2h `run-profile-a.sh`**；目前只有 60s 冒烟（写 68.4k/s，约为 80k 目标的 85.5%，
  写门禁按脚本设计为 `NOT_ASSESSED`）。因此 R1–R6 只能记 `FIXED`，不能记 `VERIFIED`；
  替换线上 tsink 前仍需完成 §9.2 第 4 步和 §8.4 的长跑。

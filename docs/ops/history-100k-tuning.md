# 历史存储部署调参指南（Chronix，10 万点/秒量级）

> 可复现测试入口：`scripts/history-bench/README.md`。环境检查、profile A/B、
> canonical 门禁、WAL 回放和离线判读脚本已整理到仓库内；结果默认写到工作区根目录的
> `chronix-test-artifacts/history-bench-runs`，不会污染 `data/history`/`data/lux`。
>
> **状态**：活文档（2026-12-04，Chronix P5 基线）
> 适用 `--features history` 构建；引擎为同级 `../chronix-fork`（`=0.11.0` + `sql`）。
> 实测基线：100,001 series（1000 设备 × 100 tag + 1 对照）、100K pts/s；
> POC 证据见 `../tsdb-research/chronix-poc/P0-REPORT.md` 与设计 §20.6–20.7。
>
> **2026-12-06 更新（两条决定性结论）**
>
> 1. **分配器是主瓶颈，不是磁盘。** 本机数据盘实测顺序写 171 MB/s、4 KiB fsync 1.89 ms，
>    带宽足够；真正拖慢 compaction 的是 glibc 在 16 个 compaction 线程下的 arena 争用。
>    同一份二进制、同一参数，只把分配器换成 jemalloc（`LD_PRELOAD`），单轮 compaction
>    从 135–260 s 降到 4–25 s，`max_segments_per_group` 从 8–9 稳到 2。
>    **Linux 部署应使用 jemalloc**（`LD_PRELOAD=/lib/x86_64-linux-gnu/libjemalloc.so.2
>    MALLOC_CONF=dirty_decay_ms:3000,muzzy_decay_ms:3000`）。仅调 `MALLOC_ARENA_MAX`
>    只能压 RSS，不能解决争用。进程内嵌 `tikv-jemallocator` 会替换 rs-iot 全进程分配器，
>    属需用户裁决项（见设计 §S2-b）。
> 2. **count-trigger 的 TWCS/Hybrid 每轮重写整组历史**，单轮成本是 shard 内数据量的线性
>    函数（实测 14 s→259 s 单调上升）。改用 `[history] compaction_strategy = "size-tiered"`
>    只合并同尺寸层，写放大大幅下降。默认仍是 `hybrid`（不改变既有行为）。
>
> 3. **并发是 RSS 峰的唯一有效闸门（profile A）**。80k/s + size-tiered(2) + jemalloc：
>    `c16` 跑满 2h 但 RSS 峰 8,111 MiB 越 6 GiB；只把 `compaction_concurrency` 降到 **8**，
>    同一二进制跑出 **当时实现的 9 条断言全过**（7,204s / 0 写错误 / 246,937 rows/s /
>    p99 11ms / `max_group` 4 / RSS 峰 4,773 MiB）。措辞限定是必要的：
>    §1 的「RSS 无持续单调增长」当时**没有实现为断言**（该二进制连
>    `rss_trough_slope` 都不采集），现按 CSV 离线核算该性质成立
>    （谷值斜率 +3.70 MiB/min、空闲水位 611→902→712 MiB 为锯齿非单调），
>    断言已补，见设计文档 `2026-12-05-history-chronix-memory-and-segment-convergence-plan.md` DEV-4。按数据龄期配对实测降幅 29–40%，与线性并发模型
>    （减半的是「峰 − 常驻谷」的可变部分）吻合到 ±7 个百分点。`cap` 在 profile A 用不上
>    （每组只有 2 段，切不出 ≥2 段的子块）。
>    **100k/s 已实测（2026-12-07 03:19，30min 判别通过）**：同参数只把写速率提到
>    **100k/s 已实测达标（30min 03:19 / 2h 05:19，2026-12-07）**：
>    - 30min（3B）：`errors/dropped/send_fail/read_errors` 全 0、写 99,558 rows/s
>      （目标 99.56%，过 §1 的 ≥99k/s）、读 247,353 rows/s、p99 8ms、`max_group` 2、
>      RSS 峰 1,940 MiB。证据 `/tmp/rsiot-profile-a-100k-tiered2-jemalloc-c8-30m.{csv,log}`。
>      ⚠ 30min 的峰**不构成对模型预测的检验**（模型给的 4.0–5.5 GiB 指
>      「2h 填满 shard 到深桶之后」；对照组 80k/s 同参数 30min 峰 2,154 MiB，
>      跑满 2h 才到 4,773 MiB）。
>    - **2h（3C）：跑满 7,205.3s，`0 写错误 / 0 读错误 / 0 send_fail / 0 dropped`，
>      读 246,409 rows/s、p99 16ms、RSS 峰 4,942 MiB ≤ 6 GiB、`max_group` 4 ≤ 8，
>      `test result: ok`。** 实测 RSS 峰 4,942 MiB，**通过 6 GiB 门禁**；
>      与事前预测的关系要如实说：那条笔记给了**两个互不一致**的数
>      （严格线性外推 `921 + (4773−921)×1.25 ≈ 5.6 GiB`，
>      笔记正文却写 `921 + 0.625×(4773−921) ≈ 3.3 GiB`，
>      那个 0.625 = (8/16)×1.25 把「并发 16→8」和「速率↑」混在了一起，
>      而 3C 相对 80k/s c8 基线**并发没变**，所以正确的对照是 5.6 GiB）。
>      而笔记最终**事前写下的判定区间是 4.0–5.5 GiB**（原文「预测可行但未实测」，
>      早于 3C，不存在事后改口）。实测 4.83 GiB **落在该区间内 ⇒ 事前区间判据成立**。
>      但要如实标注其内部推导是自相矛盾的：3.3 那个算式把「并发 16→8」和
>      「速率 80k→100k」混乘（3C 相对 80k/s c8 基线并发没变），
>      按正确对照的严格线性应是 5.6 GiB；4.0–5.5 恰好把这两个数夹在中间。
>      ⇒ 结论：**区间判据通过、门禁通过；单点外推不可信，别拿它当精度证据。**
>      证据 `/tmp/rsiot-profile-a-100k-tiered2-jemalloc-c8-2h.{csv,log}`。
>      ⚠ 两条限定：① 3C 用的是补断言之前的二进制，DEV-4/5/6/7 四道新门禁
>      是按同一口径**离线复算**通过的（漂移 +47.7 MiB/h ≤ 400、写 99,694/s ≥ 99k/s、
>      compaction 失败 0、活跃查询 8 ≤ cap 8），含断言的 2h 复跑见计划 §6 stage6；
>      ② 本次在 **31 GiB 主机、无 cgroup 内存上限** 下跑满，
>      若生产是限额容器必须在目标 cgroup 下复测，**不可直接外推**。
> 4. **换用 jemalloc 后 `MALLOC_ARENA_MAX` 就失效了，不要再依赖它**（2026-12-07 实测）。
>    jemalloc **不认识**这个 glibc 变量：`MALLOC_ARENA_MAX=4` 下
>    `MALLOC_CONF=stats_print:true` 报 `opt.narenas: 64`（= 默认 4 × 16 核），
>    而 `MALLOC_CONF=narenas:4` 才真的变成 `opt.narenas: 4`；
>    `strings libjemalloc.so.2 | grep MALLOC_ARENA` 无任何命中。
>    ⇒ 之前「arena4 + jemalloc」那组通过的 c8 2h，**arena 限制那一半是空操作**，
>    RSS 的收益全部来自 jemalloc 本身 + `dirty/muzzy_decay_ms:3000`。
>    两件事都成立、互不矛盾：`MALLOC_ARENA_MAX` 只在**回退到 glibc** 时才起作用
>    （§一之二 的 glibc 时代 A/B：5.7 GiB → 1.46 GiB 是 glibc 真实收益），
>    但它**不能**与 jemalloc 叠加生效，写在一起会让人误以为已经限制了 arena 数。
>    要限制 jemalloc 的 arena，用 `MALLOC_CONF=narenas:<N>`（N 建议 = 活跃线程数，
>    当前 profile A 是 ~32 个分配密集线程 ⇒ 32 或 64 默认；调小会牺牲并发分配吞吐，
>    A/B 见计划 DEV-8）。
>
> profile A 2h 完整证据见 §一之二。

## 一、推荐配置（10 万点/秒量级模板）

```toml
[history]
enabled = true
data_dir = "<独立数据目录>"
memory_limit_mb = 4096          # Chronix 最低 64；目标档 4 GiB
flush_threshold_percent = 15    # profile A 长跑收敛值（10 会在整点边界放大冻结队列峰值）；默认 10
row_group_size = 4096           # 多设备共享 measurement 时的查询剪枝粒度；默认 4096
cardinality_limit = 0           # 0=自动档，固定 1,000,000（D7）
retention_days = 30
wal_sync_ms = 500               # >0 → PerBatch；0 → PerWrite
wal_size_limit_mb = 8192
channel_capacity = 1048576      # 50 writer ×100 点/批目标档
batch_max_rows = 8192
close_timeout_secs = 15
writer_threads = 16             # 目标档；默认 1
flush_concurrency = 8           # 目标档；默认 4
compaction_concurrency = 8      # **profile A 长跑唯一通过 2h 断言集的值**（16 会 RSS 峰 8.1 GiB 越线）；默认 4
                               # 峰值 ≈ 常驻 + 并发 × 每任务行数 × ~200 B，并发是线性杠杆
maintenance_interval_secs = 5   # 只控制 compaction/retention 轮询；不再触发 flush
max_unflushed_age_secs = 60     # 低速率兜底落盘；0=禁用；与 maintenance 解耦
# ⚠ 反压时 aged flush 让位，最坏 10× 本值（默认 ⇒ 600s）才强制落盘
# shard_duration_secs = 43200  # 30d retention 的联动默认值；省略即自动，显式会 WARN
# ⚠ shard 长度同时决定乱序容忍的绝对窗口 = 本值 × ooo_tolerance_shards。
#   默认 43200 × 2 = ±24h；若显式配 60，窗口缩到 ±2 分钟，离线补传会被拒。
#   缩短前先核对数据源的补传延迟，或同步调大 ooo_tolerance_shards。
compaction_pass_budget_secs = 300 # profile A 长跑；默认 30，0=不限。必须 > 单轮实际耗时，否则永远做不完
compaction_max_tasks_per_pass = 192 # profile A 长跑；默认 0=不限。取 >= measurement 组数，避免轮转覆盖周期过长
compaction_strategy = "size-tiered" # 默认 "hybrid"；size-tiered 避免每轮重写整组历史
compaction_size_tier_threshold = 2  # profile A 长跑；默认 4，范围 2..=32
compaction_max_input_bytes = 268435456 # 单任务**解码后**输入上限（引擎默认 256 MiB；0=不限）。
                               # 注意：切分只能落在段边界，profile A 单段约 30-158 MiB，
                               # 且组小于 4 段时不切（切出单段任务等于原地重写、段数不降）
compaction_max_inflight_bytes = 2147483648 # 单轮在途上限（引擎默认 2 GiB；0=不限）
                               # 口径 = **解码后工作集估算**（rows × (columns×8+156)），
                               # 不是压缩后落盘大小（见计划 DEV-9：旧口径整轮只读 8 MiB，
                               # 约束不住任何东西）。
                               # ⚠ 一轮到底会不会被这个预算截断，**目前无法预判**：
                               # 预算比的是「整轮选中任务的 footprint 总和」，而
                               # size-tiered 会反复重合并已合并过的段（实测段行数
                               # 双峰：fresh p50=4.5k / compacted p50=896k），
                               # 所以不能从写入到达率推出。勿按「几段/组 ⇒ 几 GiB」
                               # 这类算法下结论（该表已作废，见计划 DEV-9 第 6 点）。
                               # 实测途径：看 gauge 读数 + compaction_deferred_tasks。
compaction_count_trigger = 4      # 默认 4，范围 2..=32（封口 shard 固定 2）
wal_group_commit_delay_ms = 5   # 目标档；默认 0
query_timeout_secs = 8
max_active_queries = 8          # 同时持有扫描流的查询上限；0=不限
ooo_tolerance_shards = 2
  # 单位是 shard 不是秒：绝对窗口 = shard_duration_secs × 本值
query_parallelism = 1           # 0/1=Serial
```

`memory_limit_mb` 按 §8 拆为：memtable 35% / flush 阈值 10% / segment cache 25% /
per-query 15% / query result 10%，其余 5% 为开销。低于 64 MiB 直接 `init_failed`。

## 一之二、旧历史库升级到 4,096 行组

**先说结论：改 `row_group_size` 只影响之后产生的 segment（新 flush 与 compaction 输出），
已有 segment 不会原地变小。**
普通 compaction 只会处理有多个段的组；如果旧库是“每小时一个 segment”，它不会因为
等待 compaction 而自动重写。因此旧库提速必须迁移或重写，不能只改配置。

**升级兼容**：存量 rs-iot 配置没有 `row_group_size` 时，升级后经 `serde(default)` 自动采用
4,096；需要保持旧布局的现场应显式设置 `row_group_size = 65536`。回退到 65,536 也只影响
之后的新段与 compaction 输出，不会自动合并已有的 4,096 行组。

### 方案 A：零停机迁移（推荐，需要一次性迁移工具）

1. 新建 `data/history-next`，用独立端口启动第二套 rs-iot；两套实例使用相同采集配置，
   新库显式设 `row_group_size = 4096`。生产读请求仍走旧实例，采集继续。
2. 用宿主侧回填工具把旧库历史复制到新库：按 measurement/时间窗读取旧 `HistoryReader`，
   转成 `Point` 后分批调用新引擎的 `insert_batch`（历史数据使用 backfill 模式）。
   工具必须保留 `devid`、`hwid`、tag、timestamp 和字段类型；按时间窗分批，避免一次性
   把 30 天数据读入内存。
3. 对比两库的 series 数、首末时间、抽样点值和行数；确认新库查询 p99 和旧库一致或更好。
4. 将读流量切到新实例，旧目录保留只读回滚；观察一个完整业务周期后再删除旧库。

**当前 rs-iot 没有内置的旧库回填命令**，方案 A 的迁移工具需要单独开发/执行；不要把
“切换 data_dir”误当成数据迁移，切换后旧库不会出现在新实例的查询结果里。

### 方案 B：短停机重建（旧历史可丢弃时最简单）

本项目 2026-12-14 已确认旧历史数据不需要迁移。若现场也接受丢弃旧历史：

1. 正常停止 rs-iot，确认 history 已 flush/close（不要直接 kill -9）。
2. 把 `data/history` 改名为 `data/history.old-YYYYMMDD-HHMMSS` 保留，不要覆盖。
3. 保持 `[history] row_group_size = 4096`（当前默认），启动 rs-iot，新库从零重建。
4. 旧目录只用于回滚；确认新库稳定后再按备份策略清理。

这不是在线重写，但停机时间最短、风险最低。

### 方案 C：原地在线重写（需要新增维护接口）

真正的原地在线重写需要引擎提供“读旧 segment → 写新 segment → 原子切换 catalog”的维护操作：
旧文件在新文件登记前仍可读，切换后旧文件由租约保护，查询不会看到半成品。当前版本没有
这个 HTTP/CLI 入口；不要手工修改 `.csx` 文件或 catalog，否则会破坏段索引、tombstone 和
last-write-wins 语义。需要原地在线重写时，应先补该维护接口并做并发读写测试。

Linux 服务环境额外设置：

```sh
# 首选：jemalloc（已实测，见上方结论 1）
LD_PRELOAD=/lib/x86_64-linux-gnu/libjemalloc.so.2
MALLOC_CONF=dirty_decay_ms:3000,muzzy_decay_ms:3000

# 无法用 jemalloc 时的退路：限制 glibc arena 数（只压 RSS，不解决 compaction 争用）
MALLOC_ARENA_MAX=4   # 仅对 glibc 生效；一旦 LD_PRELOAD jemalloc 就是空操作（见 §结论 4）
                     # jemalloc 侧等价旋钮：MALLOC_CONF=narenas:<N>
```

这不是验收阈值，而是 allocator 的部署参数；不设置时实测 RSS 可额外膨胀数 GiB。
两者都只作用于当前进程，warden/systemd 的服务级注入需另行放行（本轮未改线上配置）。

## 一之二、2026-12-06 长跑证据（必须与 P0 短跑分开看）

| 写负载 | 参数 | 结果 | 结论 |
|---:|---|---|---|
| 100k/s | arena8/c16/flush10/m5，30min | RSS 5.09 GiB，max_group 8，217.9k rows/s，p99 160ms，0 错误 | 短期通过 |
| 100k/s | 同上 2h | 40min RSS 6.37 GiB，max_group 9 | **失败** |
| 90k/s | arena8/c16/flush10/m5，30min | RSS 3.81 GiB，max_group 6，223.2k rows/s，p99 125ms，0 错误 | 短期通过 |
| 90k/s | 同上 2h | 40min RSS 6.23 GiB，max_group 9 | **失败** |
| 80k/s | arena8/c16/flush10/m5，2h | 61min RSS 6.51 GiB，max_group 8 | **失败（RSS）** |
| 80k/s | arena6/c16/t2/flush10/m5，30min | RSS 4.12 GiB，max_group 6，216.0k rows/s，p99 169ms，0 错误 | 短期通过 |
| 80k/s | 同上 2h | 91min RSS 7.20 GiB，max_group 11 | **失败** |
| 60k/s | arena4/c16/t2/flush10/m5，2h | 61min RSS 5.44 GiB，max_group 10 | **失败（段数）** |

**上表全部是 glibc + TWCS/Hybrid 的记录，保留作对照基线，但已被下面两组新证据部分推翻**：

| 写负载 | 参数 | 结果 | 结论 |
|---:|---|---|---|
| 80k/s | size-tiered(2)/flush15/c16/trigger4/max_tasks192/pb300/m5 + jemalloc，2h | 跑满 7,201s：RSS 峰 8,111 MiB，max_group 2，245,959 rows/s，p99 22ms，0 写错误/0 读错误/deferred 恒 0 | 功能性门禁全过；仅 RSS 峰超 6 GiB |
| 60k/s | size-tiered(2) + glibc，2h | 撑到 83 分钟（旧 glibc 记录 61 分钟），max_group 8-9 | 分层有效，分配器仍是瓶颈 |
| 80k/s | size-tiered(2)/flush15/**c8**/trigger4/max_tasks192/pb300/m5 + jemalloc，2h | **跑满 7,204s，当时 9 条断言全过**：RSS 峰 4,773 MiB，max_group 4，246,937 rows/s，p99 11ms，0 写错误/0 读错误/deferred 恒 0；「RSS 无单调增长」当时未断言，离线核算为 +3.70 MiB/min（见 DEV-4）| **通过（80k/s，非 §1 目标速率）** |

修正后的因果：「1h shard 边界 + 每轮 154 任务波峰」导致段数崩溃这一条，已被
size-tiered + jemalloc 消除（2h 内 max_group 恒为 2、段数有界 462-770）。
剩下的唯一失败轴是 RSS 峰。模型 `峰 ≈ 谷 + 并发 × 单任务行数 × k` 拟合了实测的 55 个 pass
（k 为同一批数据上反解的常数，属自洽而非独立验证；c8 的留出检验误差 +4%~+15%），
pass 结束即回落约 79%（是活跃工作集，不是泄漏）；谷值三点采样 666/687/651 MiB 平坦。
因此不要再靠降写负载解决段数；要解决 RSS 就降并发或减单任务行数。

> 仍未测：100k/s 在 size-tiered + jemalloc 下的 2h。§1 的 profile A 目标写速率是
> 100k/s，上表的 80k/s 是定位根因用的降载实验，不能当作达标结论。

完整命令、CSV 与日志见
`docs/designs/2026-12-05-history-chronix-memory-and-segment-convergence-plan.md` §6。

## 二、实测结论（POC / 适配层）

| 场景 | 结果 |
|---|---|
| P0 门禁 1：100k pts/s × 30min | 4 writer avg 99,928/s；50 writer×100 点/批 avg 99,830/s，0 错误/0 拒绝 |
| P0 门禁 2：200 QPS 读 | p99 176.7ms，254,277 rows/s（目标 ≥200k） |
| P0 门禁 3：kill -9 | 989 个 PerBatch ACK 批全部 WAL replay 可查 |
| 适配层 5 分钟 soak | 30,000,000 行 / 99,261 rows/s / 0 丢失 |
| 适配层 50 并发读 | 574,147 rows/s，p99 201ms |
| 稳态混跑（预置 100k series） | 100k/s 写 + 211,699 rows/s 读，p99 81.7ms |
| 30 分钟 clean-start 混跑 | 99,990/s 写、191.9 QPS、p99 420.6ms、243,086 rows/s |

未覆盖：Windows/macOS 只有交叉编译证据；从 15k 段高压态起步的 30 分钟混跑仍退化
（170.3 QPS / p99 573ms），段爆炸/compaction 仍是后续优化重点。

## 三、观测与判读

- **/sysstatus.history**：`engine` 三态 + `engine_stats`（segments/measurements/disk/
  wal_sequence/tombstones/leased_segments/memory 四分量）。
- **/metrics**：应用层 family 数会随门禁演进变化（当前 41 个
  `rs_iot_history_*`，精确计数由 `tests/history_chronix_app_e2e.rs` 与
  `tests/history_chronix_full_app_e2e.rs` 钉住，加/删指标会让它们红）。重点看
  `engine_disk_usage_bytes` 与 retention 是否匹配、`engine_wal_sequence` 是否停涨
  （WAL 卡住）、`engine_memtable_bytes` 是否逼近 `memory_limit_mb×35%`。
- **⚠ 判 compaction 追赶要用 `max_segments_per_group`，不要用
  `engine_segment_count`**（2026-12-07 实测纠正，见设计 DEV-14）：
  Chronix 按 `shard_duration`（默认 1h）切时间分片，**总段数会随 shard 诞生
  结构性线性上涨**，与积压无关。实测 profile A 2h：总段数
  `154 → 618`，但拆到 shard 维度是 `154 / 154 / 154 / 308`
  （4 shard × 154 series = 616 是结构地板），**每 shard 恒定 ~155 段**，
  同时 `max_segments_per_group` 峰值只有 4 —— 完全收敛。
  反过来，`max_segments_per_group` 才是「同一 (shard, measurement) 内段深」的
  债信号：涨 = compaction 追不上。门禁阈值 **32**（2026-12-10 用户裁决，原 8；
  见下文「`max_group` 门禁」）。
  归一化判据脚本：`/tmp/debt_decompose.py <data_dir> [--csv run.csv]`。
- `compaction_pending_tasks` **不能**用来判积压深度：它只有 `0` 和 `154`
  两个取值（154 = series 数），是整轮待办的批处理快照，与深度无关。
- **写侧**：`written_total` 增速、`dropped_total`（channel 满）、`errors_total` 五桶、
  `ts_rejected`/`stale_ts_dropped`（时间窗与乱序）。
- **读侧**：REST `history query timeout` 503 与 `query_timeout_secs` 对照；
  `query_parallelism` 过高会与 batch×Auto 过订阅 CPU。

### `max_group` 门禁（2026-12-10 调整）

- **判据**：`max_segments_per_group ≤ 32`（soak 断言与 `offline_gates.py` 同值）。
  原 8，由用户裁决放宽。
- **为什么 8 不是 SLA**：8 是写反压拐点（`backpressure_delay_ms` 在
  `4 × count_trigger` 之后每批 sleep 10ms/段，封顶 500ms）。超过它表示「开始降速换稳定」，
  不表示读写已不达标。
- **SLA 由其余门禁守，未放宽**：读 p99 < 500ms、读 ≥ 200k rows/s、写 ≥ 目标 99%、
  `errors/dropped/send_fail/read_errors = 0`、RSS 峰 ≤ 6 GiB、compaction 0 失败。
- **32 的依据与余量**：80k/s profile A 的 30min 实测峰在**运行间波动**——同代码同配置
  两次分别是 17 和 31（>16 的采样 15%–28%），对应 live p99 约 215–340ms。
  **31 距阈值仅 1，余量很薄**，不要把 32 当成"离红线还远"。
  另：`max_group` 高时读延迟**未必**恶化（段按时间追加、互不重叠时，段多 = 段小 =
  扫得快；实测 `max_group>15` 时 live p99 223.6ms，`≤8` 时 260.8ms）。**逼近 32 时
  该看的是 p99/吞吐/反压，不是这个数本身**；若 `max_group` 持续上行而其余全绿，
  先判断是否只是碎片变多，不要继续放宽。
- **本项是领先指标**：它回答「compaction 追不追得上」，不回答「稳不稳定」。
  两者都看，不能只看它绿。
- **校准点**：峰 17 的运行在新旧阈值下分别是 PASS / FAIL；峰 184（10h，R3 事故）在
  新阈值下仍 FAIL——放宽没有放过去真正的失败。

## 四、容量数学

- 磁盘：POC 360M 点压缩后约 388MiB（≈1.08 B/点）；100k/s 跑 30 天约 259B 点、
  ≈280GB，必须把 retention/压缩/compaction 吞吐纳入部署预算。
- WAL：`wal_size_limit_mb` 是单文件上限；`wal_sync_ms>0` 时 PerBatch，
  进程级 kill 不丢已 ACK 批，整机断电窗口由 fsync 策略决定。
- cardinality：auto 固定 1,000,000；显式 `cardinality_limit>0` 是硬上限，
  超限写入按 `CardinalityExceeded` 计 `write_errors_total{kind="cardinality"}`。
- retention：以 shard（默认 1h）为单位删除，实际保留可能比 `retention_days`
  多最多约 1 小时。

## 五、行为特征与已知边界

- **启动建卡**：冷启动 100k series 会先经历建卡风暴，读吞吐会明显低于稳态；
  SLA 应按“预置 100k series 后的稳态”与“冷启动”分开评估。
- **段爆炸**：每次 flush 产生约 1000 个 measurement 段；clean-start 30 分钟可从
  6.5k 收敛到 12k 段，高压态起步仍可能退化。优先调 `flush_concurrency`/
  `compaction_concurrency`，并关注后续增量 compaction 优化。
- **优雅关停**：`ChronixEngine::close` 先停 writer、join，再 `Chronix::close`；
  已 ACK 的 PerBatch 数据由 WAL 回放兜底。
- **数据目录**：必须独占（Chronix 目录锁 `LOCK`）；旧 tsink 目录（`.tsink.lock`/
  `wal-*.log`/`delta-*.bin`）会被拒绝，需换新目录。
- **平台**：Linux 原生已验证；Windows/macOS 目前为交叉编译通过，原生运行时门禁待补。

## 六、相关文档

- 表设计与参数约束（为什么这样配）：`docs/designs/2026-12-09-history-chronix-data-model-and-tuning-design.md`
  ——measurement 粒度/shard/flush/compaction 的关系、段产生速率与读放大公式、
  10h 长跑 `max_group=184` 的根因与参数外置提案
- 迁移设计与 P0 证据：`docs/designs/2026-12-03-history-chronix-migration-design.md` §20
- REST 契约：`docs/reference/rest-api.md` §4.18
- POC 报告：`../tsdb-research/chronix-poc/P0-REPORT.md`
- 压测工装与可复现脚本：`scripts/history-bench/`（`just` 目标见仓库根 `justfile`）
- 压测结果（CSV/日志/manifest）：`../chronix-test-artifacts/history-bench-runs/`（不入库）
- 旧的 tsink 压测工装 `bench/history-100k/`（含 7.3G tsink 数据目录）已于 2026-12-08
  随 tsink 方案一并删除；其结论保留在本文件的 Chronix 复现口径与
  `docs/designs/2026-12-03-history-engine-replacement-research.md` 的对照表里。

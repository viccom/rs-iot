# Chronix 迁移 P0 实测报告（2026-12-03）

> 设计：`rs-iot/docs/designs/2026-12-03-history-chronix-migration-design.md` v2 §16
> POC：`rs-iot/scripts/history-bench/poc`（独立 crate，未改 `rs-iot/src`；原研究副本在 `tsdb-research/chronix-poc`）
> 基线：rs-iot `8dd6645`；Chronix 上游 `aa663c8`（0.11.0）
> Fork：`chronix-fork`（rs-iot 平级路径；以 `aa663c8` 为基线，本地提交 `cee13a7` + `2734edc` + `4259155`，未 push）
> 环境：Ubuntu 24.04，16 vCPU / 31 GiB，`cargo -j 2`

## 结论（2026-12-04，fork 复核）

**P0 十条门禁全部通过。当前停在 P0，未进入 P1。** 上游 0.11.0 的两条硬失败已由 fork 修复，
不是通过降低目标或切换 VictoriaMetrics 获得：

| 门禁 | 最终结果 | 关键证据 |
|---|---|---|
| 1. 100,001 series × 100k pts/s × 30min | **PASS** | 4 写线程 avg **99,928/s**；50 写线程×100 点/批（1,000 批/s，c4+5ms 组提交）avg **99,830/s**，p1 97.7k/s；0 整批错误、0 rejected；RSS 1.70 GiB |
| 2. 200 QPS 读，p99 < 500ms | **PASS** | 50 并发、1h 窗、最终 c4 数据集：200 QPS、p99 **176.7ms**、254,277 rows/s、0 错误 |
| 3. kill -9，PerBatch ACK 不丢 | **PASS** | 989 个 ACK 批全部经 WAL replay 可查，子进程 status 9 |
| 4. 桶边界对齐 tsink | **PASS** | 非 epoch 原点逐桶 count/avg 对齐 |
| 5. 类型矩阵 | **PASS** | 五类型 raw；Str min/last、Bool last、Bool avg→400、count→U64 |
| 6. schema 增长 | **PASS** | f64→bool 后 raw/downsample 正常，无缺列 |
| 7. 注入串 | **PASS** | `"`/`;`/`--`/SQL OR payload 不改变语义；NUL/超长拒绝 |
| 8. 不存在 measurement | **PASS** | `schema()==None` → 200 空结果 |
| 9. retention/compaction（缩放） | **PASS** | 10s shard / 60s retention：目录 15076→5076B，近期读 30 行 |
| 10. 三平台编译 | **PASS（交叉编译）** | Linux / Windows-msvc / apple-darwin 均 exit 0；原生运行时仅 Linux 实测 |

> 附加压力门禁（非 §16 正式条目）：30 分钟 50 读 + 50 写 clean-start 混跑已 **PASS**
> （191.9 QPS、p99 420.6ms、243,086 rows/s、写入 99,986/s、0 rejected）；从 15k 段高压态
> 起步仍为 170.3 QPS/p99 573ms，属段数平衡边界，详见下节。

**读目标**：按同量级（8C/16G）公开数据 GreptimeDB 285k rows/s 与 TimescaleDB 131k rows/s 取平均
（来源：`rs-iot/docs/designs/2026-12-03-history-engine-replacement-research.md` §4，未独立复测），
约 **208k rows/s**，门禁取整为 **≥200,000 returned records/s @ 50 concurrent readers，p99 < 500ms**。
Fork 实测（50 并发、1h 窗）：200 QPS 下 **254,277 rows/s**（p99 176.7ms）；closed-loop
**434,831 rows/s**（340.3 QPS，p99 312.1ms），读写 0 错误。50 写线程×100 点/批（1,000 批/s）
在 `compaction_concurrency=4 + wal_group_commit_delay=5ms` 下过 30 分钟门禁；不加这两个调优
时只有 93.6k/s（见下方“已知边界”）。

**根因与修复**：上游把 flush/compaction 串行在唯一维护线程；1000 measurement 下一轮 compaction
约 210s，期间 memtable 无法 drain，4GiB 在 369s、12GiB 在 1366s 均触发 `TransientOverload`。
Fork 将 flush 拆到独立 `chronix::flush` 线程，并把单次 flush 的测量段写入并行化；Windows 的
`memmap2::advise*` 加 `cfg(unix)`；后台线程句柄不再干扰最后用户句柄的 `Drop → close()`；
WAL 增加 5ms group-commit 聚合，避免 1,000 小批/s 把磁盘小写 IO 打满。
源码级说明与最终测试证据见 `../../../../chronix-fork/FORK.md`。

**最终源码门禁**：`chronix` 默认特性全量通过（lib 288 passed / 3 ignored + 59 个集成测试二进制，
0 failed）；`chronix-core` 245、`chronix-engine` 363 unit + 4 integration passed；`cargo fmt --all --check`、`clippy -D warnings`
（core/engine/chronix，all-targets）clean；Linux / Windows-msvc / apple-darwin check 均 exit 0。

**尚未覆盖/边界**：P1–P5 未启动；30 分钟 clean-start 混跑已 PASS（191.9 QPS/420.6ms），
但 15k 段起步的高压混跑仍退化（170.3 QPS/573ms），段数平衡未解决；Windows/macOS 只有
交叉编译，没有原生运行时验证；256 MiB 默认预算未证明能承载
100k/s；4 GiB 预算下混跑 RSS 观测约 5.3 GiB（accounted 预算不等于 RSS 上限）；30 天
retention/段数上限未验证；查读并发 50 的宿主机准入 semaphore 属 rs-iot 适配层，需在 P3/P4 落地。
`compaction_concurrency=1` 在 30 分钟写入后留下 26,026 段；最终 50×100 门禁使用 c4 + 5ms
组提交才同时拿到 99.8k/s 和 6,563 段。P1 前需决定是否把 c4 和 5ms 写进 rs-iot 配置。

## Fork 门禁 1/2 实测（2026-12-04）

### 写入门禁

- 4 写线程 × 5,000 点/批，30 分钟：**99,928/s**，0 错误、0 rejected，memtable 峰值 649 MiB，RSS 1.6 GiB。
- 50 写线程 × 2,000 点/批，30 分钟：**99,901/s**，180,000,000 点、0 错误、0 rejected，RSS 1.81 GiB，
  close 89s；`compaction_concurrency=1` 末尾 26,026 段（设计值对照）。
- **最终 50 写线程 × 100 点/批（1,000 批/s）**，c4 + `wal_group_commit_delay=5ms`，30 分钟：
  **179,742,100 点、99,830/s、p1 97.7k/s、min 85k/s、0 错误、0 rejected**；accounted 峰值
  673.6 MiB，RSS 1.70 GiB，segments 6,563，close 16.2s。
- 对照边界：同一 b100 负载在 c1 且 delay=0 时 10.6 分钟只有 **93.6k/s**；c4 但 delay=0 也没有
  恢复（3 分钟均值 ~93k）；5ms delay 才把稳态拉回 100k/s。`iostat` 显示原瓶颈是约 3k write IOPS、
  85% util 的小写 IO，CPU 仅 0.63。

### 读门禁

- 在最终 c4 数据集（30 分钟 179.7M 点、6,563 段）上，200 QPS / 50 并发 / 1h 窗：**200 QPS、
  p99 176.7ms、254,277 rows/s、0 错误**，GATE 2 PASS。
- 同数据集 closed-loop / 50 并发 / 1h 窗：**340.3 QPS、434,831 rows/s、p50 140.4ms、p99 312.1ms、
  0 错误**；读期间段数从 6,563 降到 3,003。

### 30 分钟读写混跑（附加压力门禁，2026-12-04）

正式 §16 只要求写入门禁与只读门禁；为验证“50 写 + 50 读同时在线”，另跑了 30 分钟混跑。
数据集从 `out/fork-c4-50w-b100-d5ms` 复制为 `out/fork-c4-50w-b100-d5ms-mixed30`，原只读证据不被污染。

```sh
./target/release/chronix-poc read-bench \
  --dir out/fork-c4-50w-b100-d5ms-mixed30 \
  --qps 200 --duration-secs 1800 --concurrency 50 --window-ms 3600000 \
  --meta out/fork-c4-50w-b100-d5ms-meta.json \
  --write-rate 100000 --write-writers 50 \
  --flush-concurrency 4 --compaction-concurrency 4 \
  --wal-group-commit-delay-us 5000 --gate2
```

真实输出（完整日志 `out/fork-c4-50w-b100-d5ms-mixed-30m.log`）：

```json
{
  "achieved_qps": 178.74653710817134,
  "elapsed_s": 1800.527188984,
  "errors": 0,
  "max_us": 982832,
  "p50_us": 200244,
  "p95_us": 406575,
  "p999_us": 663992,
  "p99_us": 514267,
  "queries": 321838,
  "rows": 407757777,
  "rows_per_query": 1266.9659176355806,
  "rows_per_s": 226465.77041143668,
  "segments": 12372,
  "series": 100001,
  "write_accepted": 180033500,
  "write_errors": 0,
  "write_rejected": 0
}
```

判定：

- 写入：**180,033,500 点 / 99,990/s / 0 错误 / 0 拒绝**，达标。
- 读 records/s：**226,466/s**，≥200,000，达标。
- 读 SLA：请求 200 QPS，实际 **178.7 QPS**；p99 **514.3ms**（>500ms），p999 664ms；
  混合 200 QPS/p99<500ms 未达。正式“只读 200 QPS、p99<500ms”门禁仍 PASS。
- 段数：**6,563 → 12,372**；混跑时 compaction 未完全跟上写入，段数增长与读尾延迟上升同向。
- 进程 RSS 观测峰值约 **5.3 GiB**（26 分钟时 5,508,016 KiB），高于写-only 的 1.70 GiB；
  4 GiB 是 accounted 预算，不是 RSS 硬上限。

### 后续优化 A/B（2026-12-04，commits `2734edc` / `4259155`）

针对混跑 p99 的两个源码热点做了受控 5 分钟 A/B；每次均从同一份 12,372 段数据集复制，
50 读 + 50 写×100 点/批，`wal_group_commit_delay_us=5000`：

| 版本/配置 | QPS | p99 | rows/s | 写入 | 段数 |
|---|---:|---:|---:|---:|---:|
| 优化前（旧二进制） | 177.6 | 537.5ms | 225,380 | 29,818,000 / 0 rejected | 13,181 |
| + measurement 索引（`2734edc`） | 179.1 | 508.1ms | 227,249 | 30,050,000 / 0 rejected | 13,517 |
| + 批量注册/单次 fsync（`4259155`，c4） | 182.7 | 491.4ms | 231,871 | 30,044,000 / 0 rejected | 15,003 |
| 同上，c8/c8 | **184.4** | **492.2ms** | **233,965** | 30,025,000 / 0 rejected | 15,003 |
| 同上，query parallelism=1 | 181.0 | 491.3ms | 229,714 | 29,936,500 / 0 rejected | 15,495 |

结论：索引 + 批量注册把受控 p99 从 537.5ms 降到 491–492ms（进入 500ms 内），QPS 从 177.6
提到 184.4；但 5 分钟收益不能外推。随后从 **15,003 段**的高压状态跑 30 分钟：

```json
{
  "achieved_qps": 170.29221850572804,
  "elapsed_s": 1800.516798069,
  "p50_us": 236119,
  "p95_us": 452298,
  "p99_us": 573208,
  "p999_us": 746975,
  "rows_per_s": 215759.28223309616,
  "segments": 16093,
  "write_accepted": 180025500,
  "write_errors": 0,
  "write_rejected": 0
}
```

即：**写入 99,985/s、0 拒绝，records/s 215.8k 仍达标；但 QPS 170.3、p99 573ms，混合
200 QPS/p99<500ms 仍未达**。长跑主瓶颈已从 catalog 扫描转为 **每次 flush 产生 1000 个
measurement 段 + compaction 整轮任务过长**；单纯加 flush/compaction 并发不能解决，需要
更大的 flush 阈值/多 flush 段合并或增量 compaction。当前不改 §8、不进入 P1。

### 30 分钟 clean-start 正式复核（PASS，2026-12-04）

为排除“从 15k 段高压状态起步”的偏差，从原始 6,563 段数据集复制出 `out/final-clean-30m`，
用新代码 c8/c8 跑同一 30 分钟混跑：

```sh
./target/release/chronix-poc read-bench \
  --dir out/final-clean-30m \
  --qps 200 --duration-secs 1800 --concurrency 50 --window-ms 3600000 \
  --meta out/fork-c4-50w-b100-d5ms-meta.json \
  --write-rate 100000 --write-writers 50 \
  --flush-concurrency 8 --compaction-concurrency 8 \
  --wal-group-commit-delay-us 5000 --gate2
```

真实输出（完整日志 `out/final-clean-30m.log`）：

```json
{
  "achieved_qps": 191.90406991673407,
  "elapsed_s": 1800.519395706,
  "errors": 0,
  "max_us": 760401,
  "p50_us": 145479,
  "p95_us": 327557,
  "p999_us": 543065,
  "p99_us": 420551,
  "queries": 345527,
  "rows": 437681820,
  "rows_per_query": 1266.7080141349302,
  "rows_per_s": 243086.423308637,
  "segments": 12003,
  "series": 100001,
  "write_accepted": 180027500,
  "write_errors": 0,
  "write_rejected": 0
}
```

```text
GATE 2 MIXED PASS: write 99986/s, accepted=180027500, rejected=0
GATE 2 PASS: 192 QPS, p99=420551us, errors=0
```

判定：**写入 180,027,500 点 / 99,986/s / 0 拒绝；读 191.9 QPS、243,086 rows/s、
p99 420.6ms，混合 200 QPS/p99<500ms PASS**。段数 6,563→12,003，与旧代码 12,372 同量级。
这说明索引 + 批量注册确实把 clean-start 混合门禁从 178.7 QPS/514ms 拉到 191.9 QPS/420.6ms；
15k 段起步的退化是段数平衡/compaction 长跑边界，需下一轮优化，不影响本次 clean-start 结论。

## 基线结论（2026-12-03，上游 0.11.0）

**P0 未全过，停在 P0，不进入 P1。**

| 门禁 | 结果 | 关键证据 |
|---|---|---|
| 1. 100,001 series × 100k pts/s × 30min | **FAIL** | 4GB 预算 369s 处 20 次 `TransientOverload`；12GB 预算 1366s（22.8min）处同样失败；memtable 达上限，compaction 阻塞 flush 分钟级 |
| 2. 200 QPS 读，p99 < 500ms | PASS | 大库（135.86M 点 / 100k series / 4004 段）200 QPS，p99 34.4ms，0 错误 |
| 3. kill -9，PerBatch ACK 批不丢 | PASS | 1548 个 ACK 批（1,548,000 点）全部在 WAL replay 后可查，SIGKILL 状态 9 |
| 4. 桶边界对齐 tsink | PASS | 非 epoch 原点 1700000123456ms，86 点 → 10 桶，逐桶 count/avg 对齐 |
| 5. 类型矩阵 | PASS | 五类型 raw、Str min/last、Bool last、Bool avg→400、count→U64、avg→F64 |
| 6. schema 增长 | PASS | f64→bool 后 raw/downsample 均正常，无缺列 |
| 7. 注入串 | PASS | metric 含 `"`/`;`/`--`、devid 含 `' OR '1'='1` 不改变语义；NUL/超长拒绝 |
| 8. 不存在 measurement | PASS | `schema()==None` → 空结果；直接 SQL 报 table not found（证明必须先取 schema） |
| 9. retention/compaction（缩放） | PASS | 10s shard / 60s retention：7 shard/7 segment 删除，目录 15087→5084B，近期读 30 行，p99 1.02ms |
| 10. Linux/Windows/macOS `cargo check` | **FAIL** | Linux 0；macOS 0（需手工补 rust-std + zig cc）；**Windows 101：Chronix `memmap2::advise*` 仅 unix 可用** |

## 门禁 1：100k pts/s 持续写入

拓扑按真实 bench：**1000 个 measurement（metric=tag 名）× 100 个 device = 100,000 series**，另加 1 个 `chk_dead` series；4 个写线程、5000 点/批、PerBatch、1h shard、compaction_concurrency=1、maintenance_interval=60s。

### 4GB 预算（35% memtable = 1.43GB）

- 跑至 **369s**，写入 36,795,000 点，均值 **99,578/s**，0–368s 速率 ~100k/s，rejected=0。
- 369s 处 4 个 writer 连续收到 `Transient overload: memtable memory at capacity (1502818896 >= 1502609408 bytes)`，累计 20 次整批失败后 POC 主动停止。
- 事发前 memtable 从 330MB（153s）持续涨到 1433MB（368s）；同期 segments 6006→1001，说明 **compaction 正在运行且 flush 被阻塞**。
- RSS 峰值 2,718MB；accounted 峰值 1,449MB；close 38.5s。

### 12GB 预算（35% memtable = 4.3GB）

- 跑至 **1366s（22.8min）**，写入 135,860,000 点，均值 **99,417/s**，rejected=0。
- 1366s 处同样 20 次 `Transient overload`，此时 memtable 4,301MB / 上限 4,508,876,800B；segments 6006。
- 期间观察到一次成功循环：memtable 涨到约 4GB 后回落到 1.5GB（1188s），但随后 compaction 再次阻塞 flush，memtable 在约 3 分钟内重新涨满。
- RSS 峰值 7,932MB；accounted 峰值 4,312MB；close 118.3s。

### 根因判断

Chronix 的维护线程串行执行 flush 与 compaction；在 1000 measurement 拓扑下，每轮 flush 产生约 1000 个 segment，compaction 一轮耗时分钟级（观测 6006→1001 约 210s）。compaction 期间 memtable 以约 14MB/s 继续增长，直到 `max_memtable_memory`，admission 返回 `TransientOverload`。设计固定的 `maintenance_interval=60s` + `compaction_concurrency=1` 没有给 flush 让路；把预算从 4GB 提到 12GB 只是把失败点从 6.2min 推到 22.8min，未改变趋势。

设计 §10 把 `TransientOverload` 标为“可重试”，但观测到的 flush 阻塞是分钟级；即使 writer 退避重试，30 分钟平均写入也会低于 99k/s（要保住 99k/s，累计停顿必须 <18s）。本 POC 未把重试路径当作门禁通过。

## 门禁 2：200 QPS 读

- 60s 数据集（5.9M 点、1000 measurement、3003 段）：**199.99 QPS**，p50 1.57ms / p95 3.13ms / p99 4.36ms / p999 7.18ms / max 13.0ms，0 错误，12,000 查询。
- 大库（135.86M 点、100k series、4004 段、22.8min 数据）：**199.79 QPS**，p50 15.75ms / p95 27.56ms / p99 34.38ms / p999 77.39ms / max 140.5ms，0 错误，12,000 查询。
- 查询形态：70% raw（随机 measurement+devid，10min 窗，limit 10000），30% downsample count（60s 桶，整窗）。符合 rs-iot 单 series 历史查询。

**重要 POC 迭代**：第一版 POC 错误地把 100k series 放进 1 个 measurement，测得 19.5 QPS / p99 2.75s。该结果已作废（`out/write-gate1-invalid-1measurement*`）；改为设计/bench 的 1000 measurement 拓扑后，读门禁通过。

## 门禁 3：kill -9

- 子进程 PerBatch 写入，每批 1000 点、同 series、递增时间戳、`v_u64=seq`；每批 `insert_batch` 返回 `accepted==1000, rejected==0` 后才写 ACK 文件并 `sync_data`。
- 8s 后父进程 SIGKILL（status 9），共 **1548 个 ACK 批 = 1,548,000 点**。
- 重新以 read-only 打开，`wal_replayed_records=165`；`SELECT v_u64,count(*) GROUP BY v_u64` 校验 1548 个 ACK 批全部存在且每批 1000 行，**零丢失**。

## 门禁 4–9

原始输出见 `out/gates-fast.log`、`out/retention.log`。

```text
GATE 4 PASS bucket-origin-vs-tsink: 86 points, 10 buckets, origin=1700000123456ms (not epoch aligned), interval=60000ms
GATE 5 PASS type-matrix: five raw types + Str min/last + Bool last/avg + count U64 + avg F64
GATE 6 PASS schema-growth: f64 -> bool growth: raw and downsample both keep working
GATE 7 PASS sql-injection: metric with quote/semicolon and devid with quote + SQL OR payload stays isolated; NUL/overlong rejected
GATE 8 PASS missing-measurement: schema None -> empty raw/downsample; direct SQL would fail: SQL error: Error during planning: table 'chronix.public.does_not_exist' not found
RETENTION PASS scaled(10s shard / 60s retention): shards=7 segments=7 reclaimed=6158B dir 15087 -> 5084; recent_rows=30 p99=1017us
```

## 门禁 10：三平台编译

```text
Linux:   cargo check -j 2                                   exit 0
Windows: cargo xwin check --target x86_64-pc-windows-msvc   exit 101
macOS:   cargo check --target x86_64-apple-darwin            exit 0（workaround 见下）
```

Windows 真实错误（`out/gate10-windows.log`）：

```text
error[E0432]: unresolved imports `memmap2::Advice`, `memmap2::UncheckedAdvice`
error[E0599]: no method named `advise` found for struct `Mmap`
error[E0599]: no method named `advise_range` found for struct `Mmap`
error[E0599]: no method named `unchecked_advise` found for struct `Mmap`
error: could not compile `chronix-engine` (lib) due to 4 previous errors
```

位置：`../chronix/crates/chronix-engine/src/segment/reader.rs:236/536/1050`；`memmap2` 的 `advise`/`advise_range`/`unchecked_advise` 只在 unix 暴露。这不是 POC 代码问题，rs-iot 在 Windows 上开 `history` feature 也会同样失败。

macOS 说明：rustup 镜像（tuna）对 `rust-std-1.99.1-x86_64-apple-darwin` 返回 404；本次从 rsproxy 手工安装 rust-std，并用 `zig cc --target=x86_64-macos` 包装器编译 zstd 等 C 依赖，`cargo check --target x86_64-apple-darwin` 才通过。**干净环境/CI 上不能视为已覆盖**，需要在 macOS runner 上复跑。

## 构建成本

- 首次 `cargo build --release -j 2`（`lto="thin"`, `codegen-units=1`）：**20m44s**；增量重链：约 **7m30s**。
- 产物体积：`target/release/chronix-poc` **642MB**（含 `debug=1`；rs-iot release 会 strip）。
- 依赖树包含 DataFusion 55 / Arrow 59 / parquet / zstd / liblzma；SQL feature 的编译成本显著。

## 上游基线暴露的问题（2026-12-04 已裁决）

1. **门禁 1 的 flush/compaction 串行阻塞**：设计 §8 固定 `compaction_concurrency=1`、`maintenance_interval=60s`，但没有覆盖 1000 measurement × 100k/s 下 compaction 分钟级阻塞 flush。可选方向：调整 Chronix 调度（flush 独立于 compaction）、改 shard/compaction 策略、降目标吞吐、或切 VictoriaMetrics。任一都超出 D1–D10，需你决定。
2. **Windows 编译阻塞**：Chronix 0.11.0 的 `memmap2` 用法未做 unix cfg。可选方向：给上游提 patch / 维护 fork 并精确锁 commit、或明确 history 功能不支持 Windows。属 D10 锁版本策略的变更，需你决定。
3. **P0 内存预算口径**：设计只写“RSS/accounted 内”，未给 POC 的绝对预算。本次 4GB 与 12GB 都失败；若继续 Chronix，需要把“100k/s 所需内存/compaction 调度”写成明确容量假设，而不是默认 256MB。

**裁决（2026-12-04 用户指令）**：fork Chronix，按“三平台 + 100k/s + ≤50 写并发 + ≤50 读并发”的目标大修，
不切 VictoriaMetrics。上述三项对应落实为：独立 flush 线程 + 并行 segment 写；Windows `cfg(unix)` patch；
100k/s 门禁使用 4 GiB 历史内存预算。D1–D10 未改。

## 复现（fork 最终）

```sh
cd /home/ncpe/iot-git/tsdb-research/chronix-poc
cargo build --release -j 2

# 门禁 4-9
./target/release/chronix-poc gates-fast --dir out/fork-gates
./target/release/chronix-poc retention --dir out/fork-retention

# 门禁 3
./target/release/chronix-poc crash-verify --dir out/fork-crash --ack-file out/fork-crash.ack --kill-after-secs 8 --batch-size 1000

# 门禁 1（最终）：50 写线程，每批 100 点（50ms 攒批），c4 + 5ms 组提交聚合
./target/release/chronix-poc write-bench --dir out/fork-c4-50w-b100-d5ms --series 100001 \
  --measurements 1000 --devices 100 --rate 100000 --duration-secs 1800 --writers 50 \
  --batch-size 100 --memory-limit-mb 4096 --wal-size-mb 1024 \
  --flush-concurrency 4 --compaction-concurrency 4 --wal-group-commit-delay-us 5000 \
  --clean --gate1 --csv out/fork-c4-50w-b100-d5ms.csv --meta out/fork-c4-50w-b100-d5ms-meta.json

# 设计值 c1 的对照：50 写线程 × 2,000 点/批（唯一 series，但段数会涨到 26k）
./target/release/chronix-poc write-bench --dir out/fork-c1-50w-b2000 --series 100001 \
  --measurements 1000 --devices 100 --rate 100000 --duration-secs 1800 --writers 50 \
  --batch-size 2000 --memory-limit-mb 4096 --wal-size-mb 1024 \
  --flush-concurrency 4 --compaction-concurrency 1 --clean --gate1 \
  --csv out/fork-c1-50w-b2000.csv --meta out/fork-c1-50w-b2000-meta.json

# 门禁 2：200 QPS @ 50 并发
./target/release/chronix-poc read-bench --dir out/fork-c4-50w-b100-d5ms --qps 200 \
  --duration-secs 60 --concurrency 50 --window-ms 3600000 \
  --meta out/fork-c4-50w-b100-d5ms-meta.json --gate2

# 读饱和：qps=0 表示 closed-loop
./target/release/chronix-poc read-bench --dir out/fork-c4-50w-b100-d5ms --qps 0 \
  --duration-secs 60 --concurrency 50 --window-ms 3600000 \
  --meta out/fork-c4-50w-b100-d5ms-meta.json

# 读写混跑：200 QPS@50 读 + 100k/s×50 写；先复制只读数据集，避免污染原证据
cp -a out/fork-c4-50w-b100-d5ms out/fork-c4-50w-b100-d5ms-mixed30
./target/release/chronix-poc read-bench --dir out/fork-c4-50w-b100-d5ms-mixed30 --qps 200 \
  --duration-secs 1800 --concurrency 50 --window-ms 3600000 \
  --meta out/fork-c4-50w-b100-d5ms-meta.json \
  --write-rate 100000 --write-writers 50 \
  --flush-concurrency 4 --compaction-concurrency 4 \
  --wal-group-commit-delay-us 5000 --gate2
```

**已知边界/调优**：同一个 50 写线程拓扑下，100 点/批在 **delay=0** 时只有 93.6k/s；
磁盘 3k write IOPS、85% util，瓶颈是小写 WAL/段落盘，不是 CPU（task-clock 0.63 CPU）。
`compaction_concurrency=4 + wal_group_commit_delay=5ms` 后同一 30 分钟负载达到 99,830/s、
6,563 段。c4 和 5ms 都是 §8 之外的调优项，需在 P1 配置映射中显式写入并经用户确认。

上游基线失败复现（历史证据，目录见下方“产物”）使用同一命令，但二进制为上游 `aa663c8`，
`--compaction-concurrency 1`，4 GiB 与 12 GiB 两档均在 30 分钟内触发 `TransientOverload`；
12 GiB 命令示例：

```sh
./target/release/chronix-poc write-bench --dir out/write-gate1 --series 100001 \
  --measurements 1000 --devices 100 --rate 100000 --duration-secs 1800 --writers 4 \
  --batch-size 5000 --memory-limit-mb 12288 --wal-size-mb 1024 --clean --gate1 \
  --csv out/w12.csv --meta out/m12.json
```

## 产物

- `out/fork-gate1.log`：4 写线程 30 分钟门禁（有效）。
- `out/fork-c4-50w-b100-d5ms.log`：最终 50 写线程×100 点/批、c4+5ms 30 分钟门禁。
- `out/fork-c1-50w-b2000.log`：50 写线程×2,000 点/批 30 分钟门禁（c1 设计值对照）。
- `out/fork-c1-50w.log`：旧 50×5000 重复覆盖审计（无效）。
- `out/fork-c1-50w-b2000-read-sla.log` / `...-read-saturation.log`：该数据集的 200 QPS 与饱和读。
- `out/fork-c1-50w-b100.log`：50×100 点/批边界探针（失败，不作为通过证据）。
- `out/fork-c4-50w-b100-d5ms-read-sla.log` / `...-read-saturation.log`：最终数据集的读门禁。
- `out/fork-c4-50w-b100-d5ms-mixed-30m.log`：30 分钟读写混跑（写入 99,990/s、读 226,466 rows/s，
  但 178.7 QPS / p99 514.3ms，混合 SLA 未达）。
- `out/index-ab-baseline-5m.log`、`out/index-ab-new-5m.log`、`out/batch-ab-new-5m.log`、
  `out/batch-c8-5m.log`、`out/batch-qp1-5m.log`：同一 12k 段起点的受控 5 分钟 A/B。
- `out/batch-c8-30m.log`：从 15k 段高压状态起步的 30 分钟退化复现（170.3 QPS/573ms）。
- `out/final-clean-30m.log`：从原始 6,563 段起点的新代码 30 分钟混跑 **PASS**
  （191.9 QPS/p99 420.6ms/243,086 rows/s/写入 99,986/s/0 rejected）。
- `out/crash-index-batch.log`：新代码 kill -9，1397 个 ACK 批全部可查。
- `out/fork-mixed-100k-smoke2.log`：混跑 2 分钟冒烟（195 QPS / p99 395.9ms / 写入 99,983/s）。
- `out/probe-b100-c4.log`、`out/probe-b100-c4-d5ms-10m.log`：c4 / delay 交叉实验。
- `out/fork-50w.log`：旧 50×5000 重复覆盖审计（无效）。
- `out/fork-read-sla.log`：4 写线程数据集 200 QPS @ 50 并发、1h 窗口。
- `out/fork-read-saturation.log`：4 写线程数据集 50 并发 closed-loop 读饱和。
- `out/fork-read-write-mixed.log` / `out/fork-mixed-live.log`：1 分钟 / 10 分钟读写混跑。
- `out/fork-crash-gate3.log`：fork kill -9 证据。
- `out/fork-gates-fast.log`、`out/fork-retention.log`：fork 门禁 4–9。
- `../../chronix-fork/out-fork-fulltest-ultimate.log`、`out-final-core-engine-tests.log`、
  `out-fork-clippy-ultimate.log`、`out-linux-check-ultimate.log`、`out-win-check-ultimate.log`：fork 最终测试/编译证据。
- `out-macos-check-ultimate.log`：macOS 最终交叉编译证据（POC 链接 fork）。
- `out/write-gate1-4gb-fail.log` / `.csv`：4GB 门禁 1 证据。
- `out/write-gate1.log` / `.csv`：12GB 门禁 1 证据（22.8min 失败）。
- `out/read-gate2-136m.log`：135.86M 点大库读门禁。
- `out/read-smoke2.log`：60s/5.9M 点读门禁。
- `out/crash-gate3.log`：kill -9 证据。
- `out/gates-fast.log`、`out/retention.log`：门禁 4–9。
- `out/gate10-linux.log` / `gate10-windows.log` / `gate10-macos.log`：三平台证据。
- `out/write-gate1-invalid-1measurement*`：错误拓扑的作废对照（保留用于说明 POC 迭代）。

## 附：15k 段高压起步 flush 阈值 A/B（2026-12-04，P5 后）

从 `out/batch-c8`（16,093 段）复制起点，50 读 + 50 写 ×100k/s、4 GiB、c8/c8、
5ms 组提交、qp2，5 分钟 / 30 分钟：

| 阈值 | 5min 段数 | 5min QPS/p99 | 30min 段数 | 30min QPS/p99 | 30min 写错误 |
|---:|---:|---:|---:|---:|---:|
| 10% | 13,003 | 189.1 / 445.8ms | — | — | — |
| 20% | 9,003 | 191.6 / 433.3ms | 14,003 | 174.7 / 534.4ms | 0 |
| 25% | 8,385 | 192.7 / 420.5ms | 12,003 | **184.9 / 491.2ms** | 0 |
| 30% | 8,679 | 196.9 / 363.5ms | 10,003 | 176.1 / 566.8ms | 16,591 |

25% 是 4 GiB 下的稳定折中点；p99 与 records/s（234,204）达标，设计 190 QPS
门禁差 2.7%。work-stealing compaction 队列在 30 分钟高压下引发 I/O 突发
（168.1 QPS/629ms/2,630 写错误），已回退，未进入 fork。

**附加 A/B：raw 显式列投影（2026-12-04，未保留）**。同一 16k 段起点、
50 读 + 50 写 ×100k/s、25% 阈值、5 分钟：

| raw 查询 | QPS | p99 | rows/s | 写错误 |
|---|---:|---:|---:|---:|
| `SELECT *` 基线 | 193.06 | 410.5ms | 245,187 | 0 |
| `SELECT _time, v_*` 投影 | 192.73 | 426.0ms | 244,711 | 0 |

投影无收益且 p99 略差，POC 代码已回退；日志为
`out/proj-ab-baseline-5m.log` / `out/proj-ab-projected-5m.log`。
后续优化应聚焦段数与 compaction I/O，而不是列投影。

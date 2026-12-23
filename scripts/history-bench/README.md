# Chronix 历史引擎测试工具包

本目录把 Chronix 历史引擎的可复现测试入口从 `/tmp` 研究脚本整理为仓库内工具。
目标是让另一台 Linux 机器按固定步骤完成：

1. 依赖与目录布局检查；
2. canonical 编译/单测/clippy/fmt/docs；
3. profile A（154 series、50 写 + 50 读）短跑或 2h 长跑；
4. profile B（1001 measurement / 100001 series）POC 形状；
5. kill -9 WAL 回放；
6. 离线 gate 判读与结果 manifest。

本目录只放源码、配置、脚本和轻量配置，**不放** CSV、日志、target、压测数据或
编译产物。默认结果写到工作区根目录的 `chronix-test-artifacts/history-bench-runs`，
可用 `RSIOT_HISTORY_BENCH_OUT` 覆盖。

> 重要：本工具包不改变 D1–D10，不替换线上 tsink，不写 `data/history` 或
> `data/lux`。所有 profile/soak 数据目录都由脚本显式放到结果目录。

## 先决条件

- Linux，建议 16 vCPU / 31 GiB 或等价资源；
- Rust **>= 1.95**（仓库 `rust-toolchain.toml` 目前是 `stable`，脚本会检查实际版本）；
- `python3`、`git`、`cargo`、`rustfmt`、`clippy`；
- jemalloc 2：Ubuntu/Debian 通常是 `libjemalloc2`，默认路径
  `/lib/x86_64-linux-gnu/libjemalloc.so.2`；
- 同级仓库布局：

```text
iot-git/
  rs-iot/
  lux/
  chronix-fork/
  tsdb-research/            # 可选，仅历史 POC 参考
```

`rs-iot` 内嵌 fork 使用 `../chronix-fork`，lux 使用 `../lux`。不要把这些路径
写成绝对路径。

## 一键起步

在 `rs-iot` 仓库根执行：

```bash
bash scripts/history-bench/check-env.sh
bash scripts/history-bench/run-quick.sh
```

`run-quick.sh` 会执行环境检查、quick canonical 和 60 秒 profile A 短跑。
第一次执行会编译 release 测试二进制，可能耗时 10–30 分钟。

完整 profile A（80k/s、2h、验收口径）：

```bash
bash scripts/history-bench/run-profile-a.sh
```

100k/s 30 分钟余量探测：

```bash
bash scripts/history-bench/run-profile-a.sh --duration 1800 --rate 100000 --tag 100k-30m
```

profile B（1001 measurement / 100001 series；默认 30min 写 + 30min 混跑）：

```bash
bash scripts/history-bench/run-profile-b.sh
```

物联网适配层形状（100 设备 × 1000 点位 = 100,000 series；纯写 5 分钟 + 纯查 60 秒 +
混合 60 秒，走真实 `fan_out -> HistoryHandle -> Chronix writer` 与 `HistoryReader`；
默认保留数据目录）：

```bash
RSIOT_IOT_BENCH_DIR="$PWD/../chronix-test-artifacts/iot-adapter/data" \
RSIOT_IOT_BENCH_RESULT="$PWD/../chronix-test-artifacts/iot-adapter/result.json" \
RSIOT_IOT_BENCH_WRITE_CSV="$PWD/../chronix-test-artifacts/iot-adapter/write.csv" \
LD_PRELOAD=/lib/x86_64-linux-gnu/libjemalloc.so.2 \
MALLOC_CONF='dirty_decay_ms:3000,muzzy_decay_ms:3000' \
cargo test --release -j 2 --features history \
  --test history_iot_adapter_bench -- --ignored --nocapture
```

默认保留数据目录，便于随后用真实 rs-iot 主二进制打开同一份数据，验证 `/api/v1/history`；
仅在显式设置 `RSIOT_IOT_BENCH_KEEP=0` 时结束清理。若 `RSIOT_IOT_BENCH_DIR` 已存在且非空，
默认拒绝删除；确认可覆盖后设置 `RSIOT_IOT_BENCH_CLEAN=1` 才会清空该目录。

可用 `RSIOT_IOT_BENCH_WRITE_SECS` / `RSIOT_IOT_BENCH_READ_SECS` /
`RSIOT_IOT_BENCH_MIXED_SECS` 缩短或延长各相位；查询窗口默认 1 小时，总相位变长时会自动
扩展到数据结束时间之后。

大 WAL 回放：

```bash
# 默认 128MiB，安全
bash scripts/history-bench/run-crash-replay.sh

# 512MiB/1GiB 已知回放内存风险，必须显式允许
bash scripts/history-bench/run-crash-replay.sh --wal-mb 512 --allow-large-wal
```

`just` 等价入口：

```bash
just history-check-env
just history-canonical
just history-soak-a
just history-soak-b
just history-crash-replay
```

## 脚本清单

| 文件 | 作用 |
|---|---|
| `check-env.sh` | Rust/jemalloc/同级仓库/测试文件/端口/资源检查，失败快 |
| `run-quick.sh` | 环境检查 + quick canonical + 60s profile A |
| `run-canonical.sh` | chronix lib、catalog、fork 三 crate、rs-iot lib、clippy、fmt、docs、文档符号审计 |
| `run-profile-a.sh` | rs-iot 嵌入 Chronix 的 profile A；默认 80k/s、2h、c8、size-tiered(2)、jemalloc |
| `run-profile-b.sh` | vendored POC 的 1001 measurement/100001 series 写+混跑 |
| `run-crash-replay.sh` | vendored POC 的 WAL kill -9 回放 |
| `run-poc-p0.sh` | POC 的快速 gate/retention/crash；`--full` 加 30min write/60s read |
| `tools/offline_gates.py` | 对 profile A CSV 复算 DEV-4/5/6 门禁 |
| `tools/dev9_check.py` | 检查 DEV-9 footprint 量纲是否生效 |
| `tools/debt_decompose.py` | 按 shard 分解结构性段数与 compaction debt |
| `tools/catalog_invalidation_audit.py` | 检查每个 catalog mutation 是否推进 `manifest_seq` |
| `tools/rss_growth_gate.py` | 独立的 RSS 代际漂移复算 |
| `tools/doc_symbol_audit.sh` | 设计文档中的符号/路径解析审计 |

## 结果目录

每次运行默认创建：

```text
../chronix-test-artifacts/history-bench-runs/<ts>-<tag>/
  manifest.txt          # commit、rustc、jemalloc、CPU/内存、磁盘、命令
  logs/                 # canonical 的逐步日志
  data/                 # profile/soak 数据（只在这里，不进仓库）
  profile-a.csv/.log    # profile A
  offline-gates.txt     # 离线判读
```

建议把 `manifest.txt`、CSV、log、`offline-gates.txt` 一起归档；不要只保留终端输出。

## profile A 参数含义

`run-profile-a.sh` 默认对齐已通过的 80% 验收口径：

- 80,000 rows/s（100k 目标的 80%）；
- 7,200 秒；
- 250 read QPS；
- `flush_threshold_percent=15`；
- `compaction_concurrency=8`；
- `compaction_strategy=size-tiered`；
- `compaction_size_tier_threshold=2`；
- `compaction_max_tasks_per_pass=192`；
- `compaction_pass_budget_secs=300`；
- `maintenance_interval_secs=5`（只控制 compaction/retention 轮询，不再触发 flush）；
- `max_unflushed_age_secs=60`（独立的时间触发；默认 60，0=禁用）；
- CSV 末列 `backpressure_active`（0/1）；`offline_gates.py` 会报告反压采样占比，不设门禁；
- `LD_PRELOAD=libjemalloc.so.2`。

如果要刻意制造积压来验证反压观测链，可显式覆盖 drill 参数（仅观测，不用于验收）：

```bash
RSIOT_CHRONIX_SOAK_MAX_UNFLUSHED_AGE_SECS=2 \
RSIOT_CHRONIX_SOAK_COMPACTION_CONCURRENCY=1 \
RSIOT_CHRONIX_SOAK_COMPACTION_TRIGGER=2 \
bash scripts/history-bench/run-profile-a.sh --duration 1800 --tag backpressure-drill
```

该 drill 预期 `max_group` 会超过 8 并让 offline gate 报 FAIL，但应看到
`backpressure_active` 非全 0、写入/读取错误为 0；它不是 2h 验收运行的替代。

`--allow-glibc` 只用于快速排障，不等价于已通过的 2h 结果。glibc 的历史高水位
可到 8.1 GiB，且 compaction 单轮显著更慢。

## 环境与常见坑

- **jemalloc 不是可选装饰**：历史通过数据是 `LD_PRELOAD` + `MALLOC_CONF` 的
  jemalloc 数据；没有 jemalloc 的 80k/s 2h 不能视为同一条验收线。
- **`MALLOC_ARENA_MAX` 在 jemalloc 下无效**。要限制 jemalloc arena 用
  `MALLOC_CONF=narenas:N`；不要把两个变量混用后声称限制了 arena。
- **`-j 2` 是硬约束**：脚本统一传 `-j 2`，避免大型依赖编译挤爆内存。
- **不要用仓库内 `data/history` 或 `data/lux`**：脚本显式写结果目录；线上 tsink
  和 lux 主实例不能被测试触碰。
- **磁盘类型会影响结果**：POC 曾在机械盘上测试；SSD/机械盘的结果不可混用。
  记录 `lsblk -d -o NAME,ROTA`。
- **旧 profile 目录不是可复跑种子**：数据目录带时间戳，旧 staging 可能已清理；
  要复跑请用脚本重新生成，不要引用文档中的旧路径当输入。
- **100k/s 2h 与最终代码**：当前最终代码的 100k/s 证据是 30min；100k/s 2h 是
  pre-DEV-17 二进制。不要把两者混写。
- **大 WAL 回放危险**：512MiB WAL 已有约 10.26GiB 启动峰值记录；1GiB 未验证。
  `run-crash-replay.sh` 默认只跑 128MiB，超过 512MiB 必须显式允许。

## 数据与仓库卫生

- `scripts/history-bench/poc/` 只保留 POC 源码、`Cargo.toml/lock` 和小型说明；
  `target/`、`out/`、编译日志、历史 `src.bak-*` 不纳入。
- `rs-iot/bench/`（旧 tsink 压测工装 + 7.3G tsink 数据目录）已于 2026-12-08 删除，
  不要期待它存在；本工具包是唯一的压测入口。
- 结果默认在 `$HOME`，不要提交 CSV/log/数据目录。
- `run-profile-a.sh` 不自动删除数据；确认结果后才手工清理结果目录。

## 当前边界

本工具包能把测试入口规范化，但不会把未验证项变成已通过项：

- 30 天真实长跑未完成；
- profile B 尚未用最终参数得到 2h 结论；
- S4-2 大 WAL 1GiB 回放未完成；
- S3-4b 跨 shard 日/周层 compaction 未实现；
- Windows/macOS 只有编译级支持；
- jemalloc 的 warden/systemd 注入尚未落地。

相关设计、风险分级和真实结果：

- `docs/designs/2026-12-05-history-chronix-memory-and-segment-convergence-plan.md`
- `docs/designs/2026-12-05-history-chronix-linux-stability-report.md`
- `docs/ops/history-100k-tuning.md`
- `../chronix-fork/FORK.md`

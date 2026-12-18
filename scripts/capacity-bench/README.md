# rs-iot 插件级容量压测工具箱

用**真实插件**（`dataSim` / `luaClient`）跑完整生产链路，测端到端实时数据容量：

```text
Source 插件（period=1s） → SampleSender → hub(512) → dispatcher → 8 worker
  → write_batch（16,384 点 / 4 MiB 分块）→ rtdata 独立内存 lux runtime
```

与既有压测资产的分工：

| 资产 | 测什么 | 入口 |
|---|---|---|
| `examples/bench_pipeline_e2e.rs` | 直接构造 Sample 推 hub，测 pipeline 上限（不含插件采集逻辑） | `cargo run --release --example bench_pipeline_e2e` |
| `examples/bench_rtdata.rs` | 纯 lux 写路径（prep 在计时区外） | `cargo run --release --example bench_rtdata` |
| `scripts/history-bench/` | Chronix 历史引擎（profile A/B、kill -9、长稳） | `bash scripts/history-bench/run-quick.sh` |
| **本工具箱** | **真实 dataSim/luaClient 插件端到端**（含校验闸、组包、hub、入库） | `python3 scripts/capacity-bench/bench.py …` |

历史结论（2026-12-18，release `0560eb0`）见 `docs/architecture.md` §3.1/§3.2；
本工具箱在 release `56cefcc`（rtdata 分块 + RESP 错误检测修复后）复测一致，见下文「复测结论」。

## 先决条件

- Linux，16 vCPU / 31 GiB 或等价资源；`python3`（3.11+）；
- 同级 `../lux` 源码（release 构建需要）；
- 已构建 release：`cargo build --release -j 2`（二进制默认 `target/release/rs-iot`）；
- 压测端口空闲：默认 `29010`（API）/ `29011`（配置 lux RESP）。**不要**复用演示实例的 20000/20001；
- 不要把本工具指向仓库的 `data/` 或生产实例。

## 快速开始

```bash
# 1) 自检：2 设备×10 点，约 10s，验证建模→采集→入库→REST 读回全链路
python3 scripts/capacity-bench/bench.py smoke

# 2) 核心矩阵（5 档，约 5 分钟）：dataSim 1000×100 / 100×1000 / 100×10000，
#    lua 1000×100 / 100×1000
python3 scripts/capacity-bench/bench.py run --group core

# 3) 单档 / 扩展档（Lua 边界与横向扩展）
python3 scripts/capacity-bench/bench.py run --scene lua-1000x1000
python3 scripts/capacity-bench/bench.py run --group extended

# 4) 查看场景矩阵
python3 scripts/capacity-bench/bench.py list
```

也可用 just 入口：`just bench-capacity-smoke` / `just bench-capacity`。

## 场景矩阵（`scenarios.json`）

| 场景 | 插件 | 设备×点位 | 供给点/秒 | 实例数 | 组 |
|---|---|---|---:|---:|---|
| `dataSim-1000x100` | dataSim | 1000×100 | 100,000 | 1 | core |
| `dataSim-100x1000` | dataSim | 100×1000 | 100,000 | 1 | core |
| `dataSim-100x10000` | dataSim | 100×10000 | 1,000,000 | 1 | core/extended |
| `lua-1000x100` | luaClient | 1000×100 | 100,000 | 1 | core |
| `lua-100x1000` | luaClient | 100×1000 | 100,000 | 1 | core |
| `lua-500x1000` | luaClient | 500×1000 | 500,000 | 1 | extended |
| `lua-1000x1000` | luaClient | 1000×1000 | 1,000,000 | 1 | extended |
| `lua-4x-250x1000` | luaClient | 1000×1000 | 1,000,000 | 4 | extended |
| `dataSim-2x-100x10000` | dataSim | 200×10000 | 2,000,000 | 2 | extended |
| `dataSim-4x-100x10000` | dataSim | 400×10000 | 4,000,000 | 4 | extended |

多实例场景把设备均分给 `instances` 个实例（如 `lua-4x-250x1000` = 4×250 设备×1000 点）。

## 口径与指标

- 每档：起隔离实例（`bench.toml`：8 worker、`rtdata.sub_impl=ksub`、
  `max_memory_mb=2048`、history/mqtt 关闭）→ 建模型/设备/实例 → 预热 `warmup`
  秒 → 每秒采样 `/metrics` 共 `duration` 秒。
- 点/秒 = (`rs_iot_pipeline_processed_total` 差分) × 每 Sample 点数。
  **注意**：`samples_out` / `pipeline_processed` 计的是 **Sample 条数**，不是点数。
- CPU/RSS 取 `/proc/<pid>/stat`、`/proc/<pid>/status`；多实例共享一个 rs-iot 进程，CPU 为进程合计。
- 健康判据：`write_fail=0`、`samples_dropped_*=0`、`worker_deaths=0`、日志 0 次 `Lagged`；
  `hub` 稳态应接近 0（瞬时峰值是攒批/调度抖动）。
- 结果：每个场景写 `<out-root>/<scene>/result.json`，控制台同时打印 JSON 与可直接粘贴的
  Markdown 行。默认 `out-root=/tmp/rsiot-capacity-bench/<run-id>`（不写入仓库）。
- 结束时会用 REST `GET /api/v1/rtdatas?dev_ids=d00000` 校验该设备实时点非空。

## 踩坑清单（都是本工装实际踩过的）

1. **luaClient 必须配 `app_config.endpoint`**（缺失 → 实例 `failed`，日志
   `app_config.endpoint missing`）。压测脚本不发起 IO，用 `tcp://127.0.0.1:1` 占位即可。
2. **rtdata 是独立 `Memory + Ephemeral` runtime，没有 RESP/HTTP 端口**。验证实时数据
   走 REST `/api/v1/rtdatas?dev_ids=...`；连配置库 lux 的 RESP 口 `HGETALL rtdata:*`
   只会读到空或旧数据（rtdata 与配置库已解耦）。
3. **大量设备用 RESP 批量 `HSET devreg` 后，必须再调一次 `devreg/set`**（upsert）触发
   effective 缓存 reload。RESP 直写绕过 store 写路径；不触发时 lua 校验闸/发现引擎
   会拿旧快照（lua 可能整设备拒收）。
4. `devmodel/set` 是 **create-only**：同场景重跑返回 409，工装视为复用；模型变更请换
   `model_id` 或清场景目录。
5. `period` 在 `app_config.period`（**秒**）；dataSim 缺省 3s，压测必须显式 `period=1`。
6. `/metrics` 的 `samples_out` / `pipeline_processed` 是 **Sample 条数**，换算点/秒要乘
   每 Sample 点数。
7. 采样窗口与 1s tick 边界不对齐会产生逐秒抖动（实测单秒可到 54 万~169 万）；看
   mean/median，不要拿单秒下结论。
8. 子进程必须 `start_new_session=True`（setsid 等价）。否则工具 shell 退出会连带
   杀掉 rs-iot（手工压测时踩过：进程"消失"、日志为空）。
9. 日志 `level="warn"`：既捕获 `Lagged`/写失败告警，又避免逐拍 info 刷盘。
   `Lagged` 是 warn 级；info 级日志量大且会干扰压测 IO。
10. 连续场景要等端口**真正释放**再起下一个实例；工装已内置 `wait_ports_free`
    （SO_REUSEADDR + 轮询），单独手工起停时也要注意。
11. **`GET /api/v1/rtdatas` 的参数名是 `dev_id`（单值），不是 `dev_ids`**。写错不会
    报错——axum 忽略未知参数后落进「全量」分支，对 1M 点场景等于整库 `KEYS` + 逐设备
    `HGETALL` 扫描（慢且误导）。单设备返回**扁平** `{field: cell}`，全量才多套一层 devid；
    工装的 `verify_rtdata` 对两种形状都兼容。

## 复测结论（2026-12-18，release `56cefcc`）

隔离实例、period=1s、预热 15s、采样 30s，同机 16 核 / 31 GiB：

| 场景 | 供给点/秒 | 入库点/秒（mean / min / max） | CPU 均值/峰 | 与基线 §3.1/§3.2 对比 |
|---|---:|---:|---:|---|
| dataSim 1000×100 | 100,000 | 100,020 / 100,000 / 100,100 | 0.34/0.38 核 | 基线 98,968（噪声内） |
| dataSim 100×10000 | 1,000,000 | 1,002,000 / 1,000,000 / 1,010,000 | 3.42/3.80 核 | 基线 992,513（噪声内） |
| lua 1000×100 | 100,000 | 103,353 / 94,700 / 150,000 | 1.35/1.42 核 | 基线 99,006（噪声内） |
| lua 100×1000 | 100,000 | 100,200 / 100,000 / 101,000 | 1.52/1.64 核 | 基线 102,165（噪声内） |
| lua 500×1000 | 500,000 | 429,967 / 285,000 / 512,000 | 3.13/3.51 核 | 基线 428,259（一致） |
| lua 1000×1000 | 1,000,000 | 434,733 / 106,000 / 768,000 | 3.10/4.11 核 | 基线 448,908（噪声内） |

- **无性能回退**：六档与基线差异 -3.2% ~ +4.4%，均在采样/调度抖动内。
- dataSim 100×10000 的 RSS 峰值 **2.94 GiB**，基线同档 4.6 GiB（-36%），方向与
  P1-2 流式分块写入（峰值只与单块成正比）一致；单次对比、非同机 A/B，归因标为未验证。
- 全档 `write_fail=0`、`dropped=0`、`worker_deaths=0`、`hub` 稳态 0、日志 **0 次 Lagged**。
- 结论保持：dataSim 单实例稳态约 1.0M 点/秒；Lua 单 VM 天花板约 43–45 万点/秒；
  1000×100 与 100×1000 均稳定 1 轮/秒。
- 工装自检（`smoke`）与 `lua-1000x100` / `dataSim-100x10000` 两档实跑通过，结果与上表一致。

## 结果回写

复测后把 `result.json` 的 mean/min/max、CPU、RSS 与异常计数整理进
`docs/architecture.md` §3.1/§3.2 的表格（或在本文件「复测结论」追加一行），
并注明 release commit 与硬件。压测产物（日志/数据/结果）只落 `/tmp`，**不入库**。

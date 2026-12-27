# 测试与验证手册（分域验证规则 / 端到端清单）

> **状态**：活文档（随 feature 面与测试结构演进；改动后同步 `just check` 与 `.github/workflows/ci.yml`）
>
> 本文是 `CLAUDE.md`「验证规则」节的完整版。**日常只需 `just check`**；本文用于按改动面选择精准验证集，
> 以及需要真机/外网依赖时的端到端步骤。

## 〇、一键门禁（首选）

```bash
just check          # fmt + docs + layers + clippy 四档（默认/workspace/最小裁剪/all-features）+ 单测/e2e（本机实测基线：全绿）
just check-s7-eip   # s7/eip 裁剪档 e2e（出默认 feature，需显式档）
just check-s7ppi    # S7-200 PPI 独立插件（s7ppi feature；进程内 mock + 非阻塞探针）
just check-dlt645   # DL/T 645-2007 独立插件（dlt645 feature；进程内 TCP/PTY mock + 非阻塞探针；跨仓见 tests/dlt645_sim_e2e.rs）
```

分步：

```bash
just fmt                     # cargo fmt --all --check
just docs                    # python3 scripts/check_docs.py（文档宪法）
just layers                  # python3 scripts/check_layers.py（模块图无环 + 禁止越层引用）
just lint                    # clippy 四档：默认 / --workspace / 最小裁剪（no-default+lua）/ all-features（需 ../chronix-fork，缺失自动跳过），均 -D warnings
just test                    # cargo test --lib + cargo test --tests --no-default-features --features lua
```

> **`--all-features` 需要同级 `../chronix-fork`**：本机存在时 `just lint` 会跑 all-features；
> 缺失时自动跳过并打印原因。CI 目前显式排除 history（fork 尚无 GitHub 远端）。
> 本机全开：`cargo test --all-targets --all-features`。

### 插件级容量压测（真实 dataSim / luaClient）

```bash
cargo build --release -j 2                                  # 工装默认用 target/release/rs-iot
just bench-capacity-smoke                                    # 2 设备×10 点，约 10s，自检全链路
just bench-capacity                                          # 核心 5 档，约 5 分钟
python3 scripts/capacity-bench/bench.py run --group extended # Lua 边界/横向扩展档
```

口径（隔离实例、period=1s、预热 15s + 采样 30s、点/秒换算）、场景矩阵、踩坑清单与
2026-12-18 复测结论见 [scripts/capacity-bench/README.md](../../scripts/capacity-bench/README.md)。
与 `examples/bench_pipeline_e2e.rs`（直推 hub 测 pipeline 上限）互补，不替代。

## 一、按改动面选验证集

### 通用

改 `src/` 任意代码：`just check`（= fmt + clippy 四档 + 单测 + 裁剪档 e2e）。

### 插件 / 管道 / 类型

- 对应单测：`cargo test <module>`（如 `cargo test hwid`、`cargo test pipeline::route`）
- **改 pipeline/dispatcher/worker/write_batch**：额外跑 `cargo test --test throughput_e2e`
  + `cargo run --release --example bench_pipeline_e2e`（吞吐基线对照）
- **改 rtdata 写路径**：`cargo test --lib db::rtdata`（含 per-devid 容错与旁路过滤语义）
- **改 `s7ppiClient`（feature `s7ppi`）**：`just check-s7ppi`；对 simulator-v2 从站的插件级互通：
  `RS_IOT_REQUIRE_TEST_FIXTURE=1 cargo test -j 2 --no-default-features --features "lua,s7ppi" --test s7ppi_sim_e2e -- --test-threads=1`
  （先 `cd ../simulator-v2 && cargo build -j 2 --features s7-ppi`）
  - 跨仓矩阵：10 个区 × 全部合法类型的 56 组读写组合（AI 2 型只读，AQ/C/T 各 2 型读写，
    S/SM/I/Q/M/V 各 8 型读写；S 区 8 字节窗口分主矩阵 + 32 位宽类型两段覆盖）。
  - 跨仓异常路径：未映射读、越界写被拒且保持会话、从站进程重启后重连、从站暂停触发超时后恢复。
  - 进程内 `s7ppi_e2e` 另覆盖：只读拒写、写后校验不一致、写后校验超时、断链重连、Setup/读超时。
- **改 `dlt645Client`（feature `dlt645`）**：`just check-dlt645`（15 单测 + 6 进程内 TCP/PTY e2e + 1 非阻塞探针）。
  e2e 用独立手写的 645-2007 TCP/串口从站 mock，覆盖多 DI 家族读、写后回读、只读拒写、
  ERR=0x04 密码异常保留会话、坏校验码重连；对 simulator-v2 真从站的插件级互通：
  `RS_IOT_REQUIRE_TEST_FIXTURE=1 cargo test -j 2 --no-default-features --features "lua,dlt645" --test dlt645_sim_e2e -- --test-threads=1`
  （先 `cd ../simulator-v2 && cargo build -j 2 --features dlt645`）。
  - 跨仓矩阵：33 个点位覆盖全部 DI 格式族（Bcd 1/2/3/4/5 字节 × 有/无符号 × 0..4 位小数、
    BCD 数字串 3/4/5/6/7 字节、ASCII 4/6/10/16/32 字节、最大需量 str/f32 双解码、
    1/2/3 字节可写参数的写后回读）。
  - 跨仓异常路径：错误密码 ERR=0x04 保留会话、未映射 DI ERR=0x02 投 Null、
    模型拒绝写 ERR=0x04 后同会话仍可写、从站重启自动重连、串口 PTY（2400 8E1）。

### 历史存储（feature `history`，需同级 `../chronix-fork`）

| 改动面 | 验证命令 |
|---|---|
| 写路径 / pipeline 出口 | `cargo test -j 2 --features history --test history_dataflow_e2e --test history_write_e2e --test history_kill_recovery_e2e --test history_visibility_e2e` |
| 读路径 / 订阅读源 | `cargo test -j 2 --features history --test history_read_e2e --test history_bi_e2e` + `--test rtdata_subscribe_e2e --test rtdata_watch_e2e`（双 impl 等价守门） |
| 治理 / init 路径 | `cargo test -j 2 --features history --test history_visibility_e2e --test history_init_failed_e2e --test history_init_stack_e2e` + 前端 `cd frontend-v2 && npx vitest run src/lib/dataModel.test.ts` |
| 全量 app e2e | `cargo test -j 2 --features history --test history_chronix_full_app_e2e --test history_chronix_app_e2e` |
| 100k/50 并发手动门禁 | `cargo test -j 2 --features history --test history_chronix_100k_e2e --test history_chronix_read_load_e2e --test history_chronix_mixed_load_e2e -- --ignored` |

bench 守门（主链路劣化 <5%）：
```bash
RSIOT_BENCH_HISTORY=off|on cargo run --release --features history --example bench_pipeline_e2e
RSIOT_BENCH_HISTORY=on RSIOT_BENCH_SUB=poll|ksub cargo run --release --features history --example bench_pipeline_e2e
```
门禁数据见 `designs/2026-08-25-history-{write-path,read-subscribe}-plan.md §三`。

### 协议客户端端到端（真机/外网依赖，CI 不跑）

| 协议 | 前置 | 步骤 |
|---|---|---|
| `opcuaClient` | 本机 UA Server `opc.tcp://127.0.0.1:49320`；订阅链路的**跨仓守恒**见 `tests/opcua_client_sim2_e2e.rs`（`../simulator-v2` 作从站，默认 10K 点 × 30 s，`SIM2_SUB_DEVICES`/`SIM2_SECONDS` 可调；断言到达值数 = 源 tick 数 × 订阅点数，D116 回归） | REST 建实例 → `/rtdatas` 见点 → 写命令闭环 |
| `modbusClient` | TCP / RTU serial / RTU over TCP-UDP 设备；跨仓对 `../simulator-v2` 的 Modbus TCP 从站见 `tests/modbus_client_sim2_e2e.rs`（多 unit、FC01/02/03/04、u16/i16/f32 双字序、写回读/异常/重启重连；`just check-modbus-sim2`） | 同上 |
| `iec104Client` | IEC 60870-5-104 从站；跨仓对 `../simulator-v2` 的 IEC104 从站见 `tests/iec104_client_sim2_e2e.rs`（GI/自发、写回执+模型核对、SBO、异常/重启重连；`just check-iec104-sim2`） | REST 建实例 → 采点/写命令 |
| `s7Client` | 西门子 S7（CI 内 `tests/s7_e2e.rs` 有 mock server 覆盖协议链路） | REST 建实例 → 采点 |
| `s7ppiClient` | S7-200 PPI 串口（`--features s7ppi`；CI 内 `tests/s7ppi_e2e.rs` 进程内 mock；跨仓对 `../simulator-v2` 的 `s7ppi` 从站见 `tests/s7ppi_sim_e2e.rs`，覆盖区域×类型×读写完整矩阵与异常路径，需 socat + 带 `s7-ppi` 构建的 simulator-v2） | REST 建实例 → 采点/写回读 |
| `dlt645Client` | DL/T 645-2007 电能表（`--features dlt645`；串口/TCP；进程内 mock 见 `tests/dlt645_e2e.rs`；跨仓对 `../simulator-v2` 的 `dlt645` 从站见 `tests/dlt645_sim_e2e.rs`，覆盖 DI 格式全矩阵与异常路径） | REST 建实例 → 采点/写参数 + 写后回读 |
| `eipClient` | 罗克韦尔 AB PLC（**需 `--features eip`**，已出默认） | REST 建实例 → 采点；位寻址写 tag 路径 `.N` |
| `sidecarClient` | 无（CI 内 `tests/sidecar_e2e.rs` 进程内模拟外部客户端） | bridge 握手/配置推送/数据上行/写命令闭环；改 bridge 协议跑 `cargo test --test sidecar_e2e` |

### REST 端点

| 端点 | 验证要点 |
|---|---|
| `POST /api/v1/command/send` | body `{instance,devid,cmd:'write',data:'{"tag":..,"value":..}'}`；实例未跑 → 404 |
| `GET /metrics`（顶层，免 JWT） | Prometheus 文本；进程级 + per-instance + history family |
| `POST/GET/DELETE /api/v1/inst/trace` | per-instance 报文 hex dump 按需激活（实例须 Running） |
| `GET /api/v1/logs/recent` | ring buffer 快照（内存 2000 条/实例；另可走 SSE `log` 事件） |
| `GET /api/v1/history` | raw + 六聚合；503/400 矩阵 |

### 数据流端到端（改数据流/API 后必做）

```bash
./target/debug/rs-iot --config config.toml &
redis-cli -p 6390 PING                       # → PONG（只到配置 runtime）
mosquitto_sub -h broker.emqx.io -t '+/devA/datas' -v   # 北向发布
# REST：login 拿 token → GET /api/v1/rtdatas?dev_id=devA 验采集→管道→入库
#   注意：rtdata 是独立 Memory+Ephemeral runtime，**无 RESP 口**——
#   `redis-cli -p 6390 HGETALL rtdata:devA` 读不到实时值（只会得空），必须走 REST
```

### 前端（改 `frontend-v2/` 后）

管理台 v2 是当前主线（独立工程 `frontend-v2/`，gateway 嵌入其 `dist/`）；v1 已归档为 `frontend-v1/`（2026-12-28），不再构建、不再测试，详见 [docs/ops/frontend-v2-cutover.md](../ops/frontend-v2-cutover.md)。

```bash
cd frontend-v2
npm ci
npx vitest run                  # 单元/组件/store（当前 256 用例 / 37 文件，2026-12-28）
npx vue-tsc --noEmit            # 类型检查
npm run build                   # vue-tsc + vite build → frontend-v2/dist/
npx playwright test             # e2e（自动起 Vite :5296；先停 5280 dev 防 Vite command lock）；83 例 + 1 条网关验收 skip
cargo test -j 2 -p rsiot-gateway  # 仓库根执行；含嵌入内容守卫（见下）
# 网关部署验收（真实 gateway + rs-iot 在跑；新二进制先起旁路端口）：
GW_BASE=http://127.0.0.1:18089 npx playwright test e2e/gateway-deploy.spec.ts
```

- **经 gateway 部署的差异必须单独验**：dev/e2e 是「直连 rs-iot」形态（基址 `/api/v1`、API mock），而生产是「经 gateway」（基址 `/api/rsiot/api/v1`、登录走 `/api/gw/login`）。2026-12-28 切换时两处差异都出过缺陷而 dev e2e 全绿——改 `src/api/`、登录/会话、或 gateway 嵌入后，跑一次 `gateway-deploy.spec.ts`（`frontend-v2/README.md` 有对照表）。

- **dev**：`RSIOT_PROXY_TARGET=http://127.0.0.1:20000 npm run dev -- --host 192.168.123.1 --port 5280 --strictPort`（真实后端冒烟指向 :20000；缺省代理 :8080 gateway）。
- **rust-embed 重建陷阱**：`crates/rsiot-gateway/src/static_assets.rs` 编译期嵌入 `frontend-v2/dist/`。仅 `npm run build` 不会更新 gateway 二进制；改 dist 后必须 `touch crates/rsiot-gateway/src/static_assets.rs` 再重建 gateway。回归守卫：`cargo test -j 2 -p rsiot-gateway --test static_assets_e2e`（`embedded_index_is_the_frontend_v2_build` 断言嵌入的 index.html 与磁盘 `frontend-v2/dist/index.html` 逐字节一致——嵌错目录或忘了重建都会红）。
- 计划、审查修复与 CLOSE-1 记录：`../designs/2026-12-26-admin-ui-v2-implementation-plan.md`、`../designs/2026-12-27-frontend-v2-review-fix-list.md`。

## 二、集成测试索引（`tests/`，数量 `ls tests/*.rs | wc -l`，命名规约见下）

命名 `*_e2e.rs` 为端到端，无后缀三篇为早期 M0 遗留（`dataflow` / `api_flow` / `config_load`）。
`tests/common/mod.rs` 提供 `start_lux`（端口 0 + 独立临时 data_dir）/ `test_data_dir` /
`register_devices_as_models`，避免测试间端口与数据冲突。

- **真实 vnt2_web 契约冒烟（opt-in）**：
  `RS_IOT_VNT2_WEB_ADDR=127.0.0.1:59880 cargo test -j 2 --test integration_e2e vnt2_real_web_contract_smoke`
  ——对本机 `vnt2_web` 做只读探针 + 对**不存在**实例名的 start/stop/restart（真实 handler 在
  文件存在性校验阶段返回 code=-1，无状态变更），锁定 `start/stop/restart` 用 `Json<FileReq>`、
  `peers/routes/logs/config` 用 `Query<FileReq>` 的提取器口径；未设环境变量时该用例直接跳过。
  `integration_e2e` 内的 mock vnt2_web 与真实提取器同形（缺 body/缺 `file_name` 即 415/400），
  契约回归会在默认 e2e 里失败，而不是被宽松 mock 放过。

## 三、已知失败与豁免

- Windows Service `sc stop` 退出码 1066（ERROR_EXCEPTION_IN_SERVICE）是已知平台限制，日志可见完整关闭序列即视为通过。
- `lua_north_e2e::north_lifecycle_running_stats_stop` 需本地 MQTT broker（`127.0.0.1:1883`）；
  无 broker 时该用例显式 SKIP 并打印原因（`degraded` 是正确行为，不是缺陷）。
- 本机真机 e2e 环境说明见仓库根 `FIELD_E2E_LOCAL.md`（已 gitignore，不入库）。

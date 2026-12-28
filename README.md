# rs-iot

轻量级**跨平台工业物联网边缘框架**（Rust）。内嵌 [lux](https://github.com/lux-db/lux) 作为存储引擎（**双 runtime**：配置库 Tiered WAL + snapshot 持久化、对外 Redis 兼容 RESP；实时数据跑独立内存 runtime，不落盘、有界预算），插件化采集/发布，REST 管理 API（JWT 鉴权），可作为前台进程或系统服务（Windows Service / systemd）部署。

是 Go 项目 [Lite_IOT](https://github.com/) 的 Rust 重写与增强，面向工业物联网边缘网关场景，并预留数据应用分析、数据转换服务的扩展能力。

## 特性

- **lux 嵌入（双 runtime）**：**配置 runtime** 同时对外 RESP（`:6390`）+ 进程内零拷贝 `EmbeddedClient`，Tiered WAL + snapshot 持久化；durability 显式选 `EverySecond`（后台 250ms fsync）而非 lux 库默认 `AlwaysSync`，避免高频实时写被 fsync 放大。配置 runtime 只承载持久配置与元数据（users/instances/devmodels/devreg/alarms/discoveries/stat/luakv…）。
- **实时数据独立内存 runtime**：`rtdata:<devId>` 最新值缓存跑在**另一个** lux runtime（`Memory + Ephemeral`）——无 RESP/HTTP 监听、不落盘、无 WAL/快照；重启清空、采集恢复自动填充；`[rtdata].max_memory_mb`（默认 512）给出界预算，超限拒绝写入并保留已有最新值。**验证实时值走 `GET /api/v1/rtdatas`**（连 RESP 口查 `rtdata:*` 读不到）。布局详解见 [docs/architecture.md](docs/architecture.md) §三。
- **插件分层**：
  - L1 核心协议插件：`inventory` 静态注册，编进单一二进制（零开销）。已实现：`dataSim`（模拟）/ `opcuaClient`（OPC UA client）/ `modbusClient`（Modbus TCP / RTU serial / RTU over TCP-UDP）/ `eipClient`（罗克韦尔 AB EtherNet/IP）/ `s7Client`（西门子 S7-200/200Smart/300/400/1200/1500/Sinumerik828D）/ `s7ppiClient`（S7-200 PPI/MPI 串口主站，独立协议，feature `s7ppi`）/ `dlt645Client`（DL/T 645-2007 电能表，串口/TCP）/ `iec104Client`（IEC 60870-5-104 master）/ `iec101Client`（IEC 60870-5-101 FT1.2 串口主站）/ `melsecClient`（三菱 MC 3E/4E）/ `dlmsClient`（DLMS/COSEM 电能表）/ `finsClient`（欧姆龙 FINS UDP/TCP）/ `ethercatClient`（EtherCAT 主站，需 Linux 网卡/relay）/ `pmuClient`（GB/T 26865.2-2011 PMU V3 同步相量）/ `luaClient`（Lua 5.4 动态脚本，覆盖长尾/自定义协议，串口+tcp+udp，热加载）
  - L2 数据转换：内嵌 `rhai` 脚本（feature `transform`，默认开启）——**已冻结 deprecated**（Q7：不接线不投入，数据加工走 Lua transform 角色即 `luaTransform` 实例）
  - **外部南向插件（sidecarClient bridge，M7）**：任意语言（C/Go/Python/Java…）外部进程经 TCP bridge 接入，token 鉴权；外部=纯运行时（配置/数据在 rs-iot，本地仅缓存补传），lux 不对暴露。协议见 `docs/reference/external-plugin-protocol.md`；样例：`examples/ext-plugin-python/`（Python）、`examples/ext-plugin-opcda-go/`（OPC DA，Go + opcda，连 Matrikon DA Server）
  - L3 WASM 扩展：v2 路线
- **数据流（hub + 双总线）**：数据上行 `N × Source → hub(mpsc 512) → pipeline(Processor) → rtdata 内存 runtime`；控制下行 `写入口 → CtlRegistry → 实例 cmd_rx`。南向采集与北向发布完全解耦（`rtdata:*` 单一交汇点）；单 Source 启停不影响管道。
- **北向发布 + 写入口多源**：默认 luaNorth 实例 `mqtt-pub-default` 独立常驻周期从 lux 抽取发布（pull 模式）；写命令入口：MQTT `<hwid>/command` 订阅 + REST `POST /api/v1/command/send`（经 CtlRegistry 路由到实例，opcua/modbus 即时下行）。
- **Feature 裁剪**：`opcua`/`modbus`/`s7`/`s7ppi`/`eip`/`iec104`/`iec101`/`melsec`/`dlms`/`fins`/`ethercat`/`pmu`/`dlt645`/`lua` 均为可选 Cargo feature（`opcua`/`modbus`/`lua` 默认开；其余需显式 `--features`，或四协议合并开关 `proto-extra`、联调开关 `proto-extra-all`；`ethercat`/`dlt645` 保持独立、不并入 `proto-extra`），现场可 `--no-default-features --features "lua,modbus"` 按需裁剪（减二进制体积 / 省编译时间）。详见 `docs/decisions/2026-08-07-feature-gating-protocols.md`。
- **REST 管理 API**（默认 `:8790`，本机实例配置见 gitignore 的 `config.toml`，模板 `config.example.toml`）：JWT 中间件 + 白名单 + `X-Access-Key`；对标 Lite_IOT 路由（sysinfo/plugins/inst/user/group/accesskey/inst 启停 + `/rtdatas` 实时数据查询 + `/command/send` 写命令）；管理台 v2 独立工程 `frontend-v2/`（12 业务路由 + 登录/404；gateway rust-embed 嵌入 `frontend-v2/dist`，v1 源码归档为 `frontend-v1/`——2026-12-28 切换，记录与回滚见 [切换记录](docs/ops/frontend-v2-cutover.md)）。端点契约以 [docs/reference/rest-api.md](docs/reference/rest-api.md) 为唯一权威源。
- **实例动态启停**：REST `startinst`/`stopinst` 从 lux `instances` 读配置动态启停 Source。
- **服务化**：Windows Service（`windows-service` crate dispatch）/ Linux systemd unit 生成；SCM stop 触发 `CancellationToken` → 优雅关闭：**先关 rtdata 内存 runtime（不得 SAVE——Ephemeral 下 SAVE 仍会写 `lux.dat`，破坏不落盘约束），再 SAVE + 关闭配置 runtime**。
- **文件日志（M3）**：`tracing-appender` daily 轮转，`[log].dir` 默认 `./logs`（开箱即落盘）+ `max_days`/`max_size_mb` 保留期清理（按天/按总大小删旧，跳过当天活动日志）+ 退出 `WorkerGuard` flush（不再 `mem::forget`，保故障末尾日志）。
- **可观测性（M4 + P1 三子系统）**：统一埋点（`InstanceStat` + `StatTracker`，全部内置插件 + sidecar + 北向 luaNorth）+ `GET /metrics`（Prometheus 文本，免 JWT，进程级 + per-instance 指标）+ `POST/GET/DELETE /api/v1/inst/trace`（per-instance 报文 hex dump 按需激活，lua + modbus 4 传输）+ `GET /api/v1/logs/recent`（日志 ring buffer 快照，进程级单 buffer 2000 条）+ `GET /api/v1/inst/stats`（per-instance JSON 指标，替代废弃的 `/api/v1/lua/stats`）。详见 `docs/reference/rest-api.md` §4.10。
- **实例自愈可信（M3）**：实例 task 异常退出（panic/配置错误早退）由 supervisor 真实标 `Failed` + `error!` 落盘；REST `inststatus` 可见，`startinst` 重拉。
- **历史时序存储（Chronix）**：三层开关（`history` Cargo feature，默认关 / `[history].enabled` / 标签 `TagProps.history` 白名单）；pipeline 出口**旁路**（fail-soft 满即丢 + 绝对死区 + 类型保真 + 写错误五型分桶）→ Chronix `insert_batch`（PerBatch）；读面 `GET /api/v1/history`（raw / 六聚合降采样）+ BI 大屏端点 `GET /api/v1/history/stats`（整窗统计）/ `POST /api/v1/history/batch`（≤32 条批量，单条错误字段化）；运行态观测走 `/sysstatus` 的 `history` 块（`engine_stats`）与 `/metrics` 的 27 个 `rs_iot_history_*` family。详见 `docs/reference/rest-api.md` §4.18。
- **L1→L2 生产基线**：`missing_docs`/clippy/rustfmt 基线、统一 `RsIotError`（thiserror + `#[non_exhaustive]`）错误规范、newtype ID（`Hwid`/`InstId`/`UserId`/`PluginName`）、`tracing` 日志（`#[instrument]` + TraceLayer）、GitHub Actions CI。规范依据为外部文档《rust-architecture-by-code-size》（未入库）。

## 构建

```bash
cargo build             # debug
cargo build --release   # release（lto + strip）
```

> 依赖 `lux = { path = "../lux" }`（v0.37.1 + 本地补丁，清单见 `docs/ops/lux-upstream-sync-strategy.md` §四；其中 `ksub-capacity` 是 rtdataWatch 滞后修复的依赖），需 lux 源码在同级 `../lux`（或从私人 fork 拉含补丁的 main）。lux 强制带入 tokio[full]/mlua(vendored)/ring/reqwest，首次编译约 1–2 分钟。

## 运行

```bash
# 前台。不带 --config 时用代码默认（lux :6390、REST :8790、mqtt localhost）；
# 带本地 config.toml 时：lux :6390、REST :8790、mqtt broker.emqx.io:1883
# （仓库只带 config.example.toml；config.toml 是本机实例配置，已 gitignore）
./target/debug/rs-iot
./target/debug/rs-iot --config config.toml
```

### 端到端验证（公共 broker，已实测通过）

```bash
redis-cli -p 6390 PING                       # PONG（配置 runtime RESP）
# 实时数据在独立内存 runtime（无 RESP 口）——必须走 REST，见下方 login + /api/v1/rtdatas

# 北向 MQTT 周期发布（pull 模式：[mqtt] 配置生成的默认 luaNorth 实例周期从 lux 抽取发布）
mosquitto_sub -h broker.emqx.io -t '+/devB/datas' -v

# REST + JWT
curl -X POST localhost:8790/api/v1/user/login \
  -H 'Content-Type: application/json' -d '{"user_id":"admin","pass":"admin"}'   # 拿 token
curl -H "Authorization: <token>" localhost:8790/api/v1/sysinfo
curl -H "Authorization: <token>" localhost:8790/api/v1/rtdatas   # 实时数据查询（全部/单设备）
# REST 写命令（opcua/modbus 写命令均可走 REST，不必依赖 MQTT broker；经 CtlRegistry 路由到实例）
curl -X POST localhost:8790/api/v1/command/send \
  -H "Authorization: <token>" -H 'Content-Type: application/json' \
  -d '{"instance":"mb1","devid":"devA","cmd":"write","data":"{\"address\":\"holding:0:f32:ABCD\",\"value\":12.5}"}'

# 可观测性（M4 + P1）
curl -s localhost:8790/metrics | head                          # Prometheus 端点（免 JWT，对接 Grafana）
curl -H "Authorization: <token>" "localhost:8790/api/v1/inst/stats?inst_id=mb1"   # per-instance 指标 JSON
curl -X POST -H "Authorization: <token>" -H 'Content-Type: application/json' \
  -d '{"inst_id":"mb1","duration_secs":60}' localhost:8790/api/v1/inst/trace       # 激活报文 trace
curl -H "Authorization: <token>" "localhost:8790/api/v1/logs/recent?level=warn&limit=20"  # 最近日志快照
# 核心程序不内嵌前端（2026-12-28 决策）：本端口是纯 API；管理台经 gateway 提供
```
> 本端口（默认 `:8790`）只服务 REST/SSE API，无页面。管理台 v2 由 `rsiot-gateway` 在 `:18080/` 提供（[切换记录](docs/ops/frontend-v2-cutover.md)）。

## 服务化

```bash
rs-iot install        # Windows: sc create rs-iot ... / Linux: 写 /etc/systemd/system/rs-iot.service
# Windows
sc start rs-iot
sc stop rs-iot
# Linux
sudo systemctl enable --now rs-iot
rs-iot uninstall      # 卸载
```

## 配置（config.toml）

> 仓库只带 **`config.example.toml`**（占位值）；运行用的 `config.toml` 是本机实例配置，已 gitignore：
> `cp config.example.toml config.toml` 后按需修改（`jwt_secret`、非 loopback lux 的 `password` 必改）。

```toml
api_port = 8790
jwt_secret = "qwerty1234567890asdfgh1234567890"

[lux]
port = 6390
bind_host = "127.0.0.1"
data_dir = "./data/lux"
save_interval_secs = 300

[mqtt]
host = "broker.emqx.io"       # 公共 MQTT broker（匿名；生产换私有 broker + credentials）
port = 1883
publish_interval_secs = 5     # 北向 pull 发布周期（秒）

[bridge]
enable = false                # 外部插件 bridge（sidecarClient）；默认关，现有部署零影响
bind_host = "127.0.0.1"       # 同机；跨机部署改 "0.0.0.0"（token 强制校验）
port = 8781
heartbeat_timeout_secs = 15
accept_hello_timeout_secs = 10

# 日志（M3，默认即可：落盘 ./logs，保留 7 天，daily 轮转，退出自动 flush）
[log]
dir = "./logs"                # 默认 "./logs"；置 "" 关闭文件层（仅终端）
level = "info"                # RUST_LOG 优先
max_days = 7                  # 按文件名日期保留最近 N 天（0 = 不按天删）
max_size_mb = 0               # 0=不限；>0 时按目录总大小删最旧
ring_buffer_capacity = 2000   # 日志 ring buffer 容量（GET /api/v1/logs/recent 读；含报文 trace 衔接）
```

## 架构

两条总线：数据上行（采集→入库）+ 控制下行（写命令→设备）。南向 N 种协议 × 北向 M 种对接，经双总线降维成 N+M（每个协议只对接总线，不互相适配）。

```text
── 数据上行 ────────────────────────────────────────────────
N × Source(南向协议 / dataSim / luaClient)
  ─► hub(mpsc 512) ─► pipeline(按 devid 分片 + 攒批) ─► write_batch(分块 HSET)
  ─► rtdata 内存 runtime（Memory + Ephemeral：无 RESP 监听、不落盘、有界预算）
       └─ 读出口：REST /rtdatas · SSE /rtdatas/subscribe · 北向 luaNorth(pull) · 脚本 ctx:get_value

── 控制下行（多源写入口 → 实例 cmd_rx）──────────────────────
MQTT <hwid>/command ┐
POST /api/v1/command/send ┼► CtlRegistry ─► 实例 Source::run ─► handle_write
未来北向 Server(UA/Modbus slave/104) ┘

── 持久面（与实时面物理隔离）────────────────────────────────
配置 runtime（Tiered + WAL + snapshot，对外 RESP :6390）：持久配置与元数据

── 管理与可观测 ─────────────────────────────────────────────
REST :8790(axum + JWT) ─► InstanceManager（动态启停）
GET /metrics（Prometheus，免 JWT）· /api/v1/inst/stats · /api/v1/inst/trace · /api/v1/logs/recent
```

图只到进程级：**完整数据流图、关键不变量与逐模块职责见
[docs/architecture.md](docs/architecture.md) §一/§二**（本文不复制，避免两处漂移）。

**外部插件 bridge（sidecarClient，M7）**——任意语言（C/Go/Python/Java…）外部进程经 TCP bridge 作为南向 Source 接入：token 鉴权、每外部实例一个 task、`DataUp → Sample → hub → pipeline → rtdata` 与内置插件同构，写命令经 `CtlRegistry` 回流。**外部永不触碰 lux**（配置/数据/状态全在 rs-iot，外部本地仅缓存待补传）；双向重连容错。拓扑图、帧协议与字段以 [docs/reference/external-plugin-protocol.md](docs/reference/external-plugin-protocol.md) 为唯一权威源；样例见 `examples/ext-plugin-python/`、`examples/ext-plugin-opcda-go/`。


## CI

job 清单与档位以 `.github/workflows/ci.yml` 为**唯一事实源**（本文件不复制，避免漂移）；
覆盖面为格式/静态检查/双平台测试/裁剪档/文档/前端/依赖审计。

- **lux 检出**：CI 从 GitHub 私有镜像 `viccom/lux` 检出含本地补丁的 main——**本地 `lux`
  的 `main` 一变就要重推镜像**，否则 CI 测的是旧 lux（流程见
  `docs/ops/lux-upstream-sync-strategy.md` §九.5）。
- **本地 vs CI**：本地门禁 = 每次改动必跑（`just check`，秒~分钟级）；CI = 远端全量矩阵。
  历史教训：CI 曾因 `viccom/lux` 匿名 404 从未真正跑通，故 `justfile` 才是本机真实拦截层
  （见 `justfile` 头部注释）。
- **Chronix 历史档**：`--features history` 依赖同级 `../chronix-fork`（尚无 GitHub 远端），
  CI 显式排除；本机用 `cargo test --all-targets --all-features` 覆盖。
- 验证命令与判据全表见 `docs/guides/testing-and-verification.md`。

## 里程碑

只记"做成了什么"，**实现细节不在本文维护**——逐主题的定稿见
[docs/README.md](docs/README.md) 主题链路视图（决策 → 设计 → 代码 → 测试），完整过程见 `git log`。

**内核与南向接入**

- M1 lux 嵌入（RESP + Tiered WAL + 身份 bootstrap）· M2 插件化 Source/Sink/Processor + pipeline
- M3 REST :8790 + JWT + apiTest + 实例动态启停 · M4 服务化（Windows Service / systemd）+ 优雅关闭
- M5 opcuaClient · M6 modbusClient（含 REST 写命令总线）· M8 modbus RTU 三传输
- M9 s7Client（S7 全系列）· M10 luaClient（mlua 动态脚本 + 沙箱 + 热加载）
- M12 四协议扩容（iec104 / melsec / dlms / fins，simulator 真对端 e2e）
- M13 ethercatClient（ethercrab，Linux-only；KickCAT 差分对测）
- M14 iec101Client + pmuClient；后续补 `dlt645Client`（DL/T 645-2007）、`s7ppiClient`（S7-200 PPI/MPI 串口）
- M7 外部插件 bridge（sidecarClient，任意语言接入，外部不触碰 lux）
- M11 Feature 裁剪（协议可选编译 + CI minimal 档守护裁剪组合可编译）
- 管理台 v2（AUV2，2026-12-26/27）：独立 `frontend-v2/`（Vue3/TS/Pinia/Vitest/Playwright）完成 12 业务路由与 A–J 能力面、审查修复 RV-01–RV-40、CLOSE-1 收尾；阶段 B 切换与 v1 归档已执行（2026-12-28）

**现场可用性与可观测性**

- modbus 多 slave 轮询（`slave_id` 下沉设备级 + 轮询策略 + per-request 超时隔离）
- lua 单实例多设备输出（`collect` 嵌套返回自动分设备）
- 日志兜底（默认落盘 + 保留期清理 + 退出 flush）与实例自愈可信（异常退出真实标 `Failed`）
- 统一埋点（`InstanceStat` + `StatTracker` + `ProcessMetrics`）+ `/metrics` + 报文 trace + 日志 ring buffer

**数据面治理**

- L1→L2 治理基线（统一错误规范 + newtype ID + `#[instrument]` + CI）
- 设备模型注册表（物模型 M-1~M-4：模型 / 实例化参数 / 覆盖三态 / 发现引擎，取代内联点表与 `tags` 表）
- 历史时序存储：三层开关 + pipeline 旁路归档 + 读/聚合/BI 端点；引擎由 tsink 迁移至 **Chronix**
  （fork 修复 flush / compaction / WAL 组提交，十条门禁全过）
- 实时数据链路容量治理：rtdata 与持久配置解耦为独立内存 runtime、写入/通知分块、订阅滞后修复
  （实测口径与结论见 [docs/architecture.md](docs/architecture.md) §3，可复现工装 `scripts/capacity-bench/`）


> 过程档案：审查报告 `development-audit-2026-08-08-to-2026-08-10.md` 与场景缺口基线
> `scenario-gap-assessment.md` 已归档（git 历史 66945dd 可溯）。
## v2 路线

- 更多南向协议：OPC DA client / DNP3 / BACnet …（IEC 60870-5-101 与 PMU 已在 M14 落地，不再是路线项）
- 北向服务器插件（既读出口又写入口）：OPC UA Server / OPC DA Server / Modbus slave / IEC 60870-5-104 Server —— 都经 CtlRegistry 写总线 + lux rtdata 读
- L3 WASM 插件（wasmtime/extism）
- 外部插件 bridge 增强：TLS（rustls）、配置变更自动 notify、外部直写历史存储、迟到数据 ts 单调过滤、北向外部插件（app_type=North + sidecarClient）、批量导入 API（几百实例运维）
- DataFusion 分析视图（SQL/UDF，REST `/api/v1/query`）
- 时序 downsample（lux Stream + 周期聚合）
- v2 push sink：Sink trait 已保留，供推送式北向插件使用

## 已知限制

- `WIN32_EXIT_CODE 1066`：Windows Service `sc stop` 后进程退出码报告为 1066（ERROR_EXCEPTION_IN_SERVICE），但 lux SAVE 已先执行、数据完整恢复（已验证）。根因为 tokio runtime/lux 关闭时残留 task，后续优化。
- lux 依赖无法 feature 裁剪（tokio[full]/mlua/ring/reqwest 强制链接）。
- RESP 认证为单一密码（非 ACL）；默认 loopback 不启用。
- 依赖安全：传递依赖 rustls TLS 链有已知 advisory（`cargo audit`），rs-iot 用明文 MQTT 实际风险低，升级 lux/rumqttc 依赖链后清理。

## 许可证

MIT

### 第三方声明

- `ethercrab` 0.7.1：MIT/Apache-2.0，作为 `ethercatClient` 的协议栈依赖编入产品。
- KickCAT（`leducp/KickCAT`，CeCILL-C）：**仅用于测试对端**（`tools/ecat-sim/` 的 relay 与 C++ 差分主站）；未修改上游源码、未链接进 rs-iot 产品二进制。

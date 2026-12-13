# 南向四协议采集插件（iec104 / melsec / dlms / fins）实施计划

> 日期：2026-12-10
> **状态**：implemented + reviewed（T0–T13 全部执行；2026-12-12 深度审查 R1–R10 全部修复并回归；T14 MELSEC/FINS 六类型读写矩阵、T15 IEC104 命令矩阵（含 simulator 侧命令执行实现）、T16 IEC104 `dp` 双点命令接线、T17 IEC104 剩余控制 TI（47/48/49/51）接线已补齐；四个协议插件、simulator 真对端 e2e、不阻塞 worker 断言与收尾门禁均通过；主体实现提交 `35fcce3`，六类型矩阵提交 `ab93b5a`）
> **实施**：T0 Step 1–2 —— `0ff6849`（`ADDR_VALUE_APPS` 4→8 + 内嵌用例）；T0 Step 3–4 与 T1–T13 —— 2026-12-12（四依赖 + 五 feature / 四协议插件实现 + simulator e2e / iec104 总召·读投递·写回执·重关联 / 不阻塞 worker 探针 / 文档·justfile·CI 收尾）。
> **测试策略修订** —— 2026-12-12（§4.1）：取消手写协议 mock，simulator 为协议层唯一权威对端
> **代码**：已落地——`src/model/migrate.rs`、`Cargo.toml`、`tests/common/mod.rs`（helper）、`src/plugin/builtin/{melsec,fins,dlms,iec104}_client/`、`tests/plugin_nonblocking_probe.rs`
> **测试**：已落地——`src/model/migrate.rs` 内嵌用例 `new_protocol_plugins_keep_child_value_as_addr`；`src/plugin/builtin/melsec_client/` 35 单测 + `src/plugin/builtin/fins_client/` 26 单测 + `src/plugin/builtin/dlms_client/` 16 单测 + `src/plugin/builtin/iec104_client/` 38 单测；`tests/melsec_client_sim_e2e.rs` 8 + `tests/fins_client_sim_e2e.rs` 10 + `tests/dlms_client_sim_e2e.rs` 6 + `tests/iec104_client_sim_e2e.rs` 9 用例（对端 = `../simulator`，全绿）+ `tests/plugin_nonblocking_probe.rs` 4 例
> **遗留**：真机未验——真实综自/RTU 对 select 的语义与 `Qu` 解释（simulator 已实现 `access: read_write` 的命令执行 + SBO，正向确认与生效值均有 e2e）；DLMS 的真实 ProfileGeneric GBT 电表行为（simulator 无该对象；插件侧 GBT 续传/ack 已有单测 + 回放 e2e）；melsec 写后校验失败路径无 simulator 对端可构造，仅覆盖成功路径与分类单测；FINS 首版未接入报文 trace。R4（坏质量位）与 R6（合并空洞）的 simulator e2e 不可达，证据止于单测（见 §八）。

> **2026-12-12 补充约束（用户，强制）**：
> 1. 插件开发/测试的编译面**关闭 chronix**——不启用 `history` feature，命令统一
>    `--no-default-features --features "lua,<plugin>"`；禁用 `--all-features` 与
>    `just lint` 的 all-features 档。Cargo 仍会解析 `../chronix-fork` 清单（path 依赖
>    解析需要），但**不编译**其代码；以 `cargo tree` 中 chronix 计数 0 为证据。
> 2. 四插件各自提供**独立 Cargo feature**（不进 `default`），另加合并开关
>    `proto-extra`；关闭时 `find_source` 优雅降级（建实例报
>    `source plugin not found`）。详见 §2.2。

> **上位文档**：[开发计划](2026-12-10-southbound-protocol-plugins-plan.md)（缺口与排期）·
> [阶段 0 探针结论](2026-12-10-southbound-protocol-probe-findings.md) ·
> [库选型结论](2026-12-10-southbound-protocol-library-selection.md)
> **规范**：[`plugin-development-guide.md`](../guides/plugin-development-guide.md)（§4 全节 + §4.13 同步/阻塞库接入规范）
> **对端**：`../simulator`（`599709d`，release 二进制 `target/release/simulator`）——四协议 server 侧均已就绪

**Goal:** 为 rs-iot 新增四个内置南向采集插件——`iec104Client`（IEC 60870-5-104）、
`melsecClient`（三菱 MELSEC MC 3E/4E）、`dlmsClient`（DLMS/COSEM 电能表）、
`finsClient`（欧姆龙 FINS UDP/TCP）——每个插件以 **simulator 为对端**做端到端测试，
读、写、回读、坏值、断线重连五条路径全部有自动化断言。

**Architecture:** 四个插件都实现 `Source` trait（`inventory` 静态注册 + Cargo feature 门），
复用同一套装配/投递/回执骨架（模型驱动的点表展开 → 预解析 → `select!` 四分支主循环 →
`StatTracker`）。传输层分两类：**原生 async**（`iec104` 事件推送、`plc-comm-slmp` 请求响应）
直接用库；**拆层 + 自建 tokio 传输**（FINS 复用库的纯字节编解码、DLMS 复用库的
sans-I/O `ClientSession`），两者都**不使用** `spawn_blocking`。

**Tech Stack:** Rust 2021 / tokio / `iec104` 0.6（MIT）/ `plc-comm-slmp` 5.2（MIT）/
`dlms-cosem-kit` 0.4（MIT OR Apache-2.0）/ `omron-fins` 0.6（MIT）。

---

## 一、代码事实：框架约束（2026-12-10 逐行核对，非文档转述）

实施前已把下列事实对照源码核实。**与开发指南文字冲突时以本节为准**（指南 §4.6 的写命令
一节落后于代码，见 C-4）。

| # | 事实 | 证据 | 对插件的约束 |
|---|---|---|---|
| C-1 | `Source::run` 在独立 task 内执行，`token.cancelled()` 必须及时退出；`cmd_rx` 关闭（`recv()==None`）必须 `break`，否则 `select!` 空转热循环 | `src/plugin/instance.rs:152`（spawn）；`s7_client/mod.rs:1600` 附近注释 | 四分支 `select!`，`cmd_rx` 用 `let Some(m) = msg else { break }` |
| C-2 | 停实例只等 **3s**，超时即放行（旧 task 可能残留） | `src/plugin/instance.rs:258` | 插件的停机路径必须在 3s 内完成；库若有不可取消的常驻任务须显式收尾（见 L-2） |
| C-3 | 点表装配：`expand_to_specs(&ctx.lux, &inst.devices)` 一次性展开；`ChildSpec.value` = 协议地址串、`label` = Sample key、`r#type` = 插件自定义类型串 | `src/model/expand.rs:127`；`src/types.rs:304` | 入口预解析，循环内不 parse；坏点启动期 warn 跳过（对标 `s7_client/mod.rs:1455`） |
| C-4 | 写命令**有回执**：插件须 `ctx.ctl_registry.declare_write_ack(inst_id)`，处理完调 `finish_write(request_id, Result)`；REST 据此回 200/422/504 | `src/api/routes_command.rs`；`src/host.rs:101` | `handle_write` 返回 `Result<(), String>`，成败都回报；声明放在装配成功之后 |
| C-5 | 写命令兼容两种载荷：HMI 的 `{"tag","value"}` 与原生地址形式；需启动期建 **tag→地址** 索引 | `s7_client/mod.rs:1948`（`WriteIndex::by_tag`） | 四插件都建 `WriteIndex`，`tag` 与原生地址双认 |
| C-6 | `SampleValue` 有 `Null`（点级坏质量，rtdata/历史跳过）与 `UInt(u64)` | `src/types.rs:114` | 单点失败投 `Null` 而非静默跳过；u32/u64 用 `UInt`，防符号翻转 |
| C-7 | **`model/migrate.rs:22` 的 `ADDR_VALUE_APPS` 是硬编码数组**，新插件不在其中 → 经 `register_devices_as_models` 建的点表 `addr=None`、地址丢失 | `src/model/migrate.rs:22,69,109` | **每个新插件必须登记**，否则 e2e 与旧配置迁移都拿不到地址（T0 处理） |
| C-8 | `startinst` 对南向实例逐绑定 `expand_binding` 预检，失败 404 | `src/api/routes_sys.rs:313` | 无需插件处理；e2e 可断言「设备未注册 → startinst 404」 |
| C-9 | 模型层 `addr.rs` 协议无关（只做 `{param}` 与 `+N`） | `src/model/addr.rs:50` | 新协议地址语法**下沉到插件**，模型层零改动 |
| C-10 | `data_type` 是自由字符串，无白名单 | `src/model/types.rs:50` | 各插件自定义类型串语义 |
| C-11 | e2e 脚手架：`tests/common::{start_lux, register_devices_as_models}` + 进程内 `HostContext`/`InstanceManager`/`pipeline`，断言读 lux `rtdata:<devid>` | `tests/common/mod.rs`；`tests/s7_e2e.rs:456` | 四插件 e2e 沿用同一 `setup/teardown` 形态 |
| C-12 | **插件开发期编译面关闭 chronix**：不启用 `history`；但 `chronix` 是 optional **path 依赖**，Cargo 仍需解析 `../chronix-fork` 的清单（不等于编译） | `Cargo.toml` `history = ["dep:chronix"]`；`.github/workflows/ci.yml` 头注 | 命令一律 `--no-default-features --features "lua,<plugin>"`；禁用 `--all-features`；以 `cargo tree` 中 chronix 计数 0 为证据（§2.2） |

## 二、代码事实：四个依赖库（含 2026-12-10 探针实测）

| 库 | 模型 | 实测结论 | 关键 API |
|---|---|---|---|
| `iec104` 0.6.0 | **事件推送 + 自管重连** | ✅ 连接/变化上送/总召/遥控发出 | `Client::new/connect/start_receiving/stop_receiving/send_asdu/send_command_{sp,dp,rc,bs}`；`ClientCallback::{on_new_objects, on_connection_started, on_connection_stopped, on_error, on_reconnecting}` |
| `plc-comm-slmp` 5.2.0 | **async 请求响应** | ✅ 3E/4E 读写回读 | `SlmpClient::connect(options)`、`read_words/read_bits/read_float32s/write_*`、`close()`；`SlmpAddress::parse(text, profile)`；`SlmpError.kind` |
| `dlms-cosem-kit` 0.4.0 | **sans-I/O 协议核** | ✅ 关联/GET/SET/**with-list** | `ClientSession::{associate_request, handle_associate_response, get_request, get_request_with_list, set_request, release_request, handle_response}`；`Wpdu`、`StreamReassembler` |
| `omron-fins` 0.6.0 | **纯字节编解码 + 阻塞 UDP** | ✅ UDP 与 **TCP** 自建传输均通 | `ReadWordCommand/ReadBitCommand/Write*Command::to_bytes()`、`FinsResponse::from_bytes()`、`FinsHeader`、`NodeAddress::new(net,node,unit)` |

### 2.1 库的硬约束（探针实证，直接决定插件结构）

| # | 约束 | 实测证据 | 设计响应 |
|---|---|---|---|
| L-1 | **`iec104` 的 `on_new_objects` 在接收循环内被 `.await`** | `iec104-0.6.0/src/receive_handler.rs:257`：回调在 `read` 分支内串行调用 | 回调**只做解析 + 入有界队列**，投递 Sample 交给独立任务；回调内不做 IO、不 `send().await` 到 hub |
| L-2 | **`iec104` 的 `Client` 无 `Drop`、无 `disconnect`：直接 drop 后接收任务仍在运行并持续回调** | 探针：持续上送点表下 drop 后 2.5s 命中数 5→22 | 停机必须 `stop_receiving()` → 等 `on_connection_stopped` → 再 drop。实测规范路径干净（6→6） |
| L-3 | `stop_receiving()` 38µs 即返回，**不等待**停止完成；`on_connection_stopped` 取决于对端回 STOPDT CON | 探针：约 800ms 到达 | 停机路径用 `timeout(≤2s)` 等待 stopped 信号，为 C-2 的 3s 留余量 |
| L-4 | `iec104` 库**无总召方法**；`Asdu::parse` 对所有类型按「IOA(3)+payload」计长，系统命令无 IOA → 报 `Invalid number of objects` | 源码 `asdu.rs:60`；探针复现 | 总召/对时用 **`Asdu` 结构体直构**（字段全 pub），不走 `parse` |
| L-5 | `iec104` 自带断线重连（`on_reconnecting`），重连后**重新 STARTDT** 但**不自动总召** | `connection_handler.rs:70` 状态机 | 插件在每次 `on_connection_started` 后自发一次总召重建基线 |
| L-6 | `plc-comm-slmp` 的 `SlmpClient` 是 `Clone` + 内部 `Arc<Mutex<>>`，全部方法 `&self`；读写天然串行 | `client.rs:50` | 连接可放 `Arc` 共享给写路径，无需 `Option<Conn>` 借用 gymnastics |
| L-7 | `SlmpError.kind` 是 pub 字段：`Closed/NotConnected/Transport/Timeout` = 连接类，`PlcEndCode` = 对端拒绝；另有 `is_outcome_unknown()` | `error.rs:6` | 连接类错误才重连；`PlcEndCode` 是业务失败（回执报 422），**不重连** |
| L-8 | MELSEC 设备号进制随 profile（Q 系列 X/Y 为八进制），地址解析必须交给库 | `address.rs:101` | 插件不自己解析设备号，只做「设备地址 + 类型」的二段拆分 |
| L-9 | simulator 的 MELSEC/FINS 可读范围 = **已映射点的 extent**，越界返回协议错误 | 探针：`0x0002` / `11:03` | e2e 用「越界读 → 该点 `Null`」作坏值用例；插件按点表分批，不盲批量 |
| L-10 | FINS 库**只有阻塞 UDP 传输**，无 TCP | `transport.rs:1` 注释 | UDP 与 TCP 都走拆层自建（规范 §4.13 路线 B）；不存在「退回阻塞库」选项 |
| L-11 | FINS/TCP 帧：`"FINS"+len(u32 BE，含 cmd+err)+cmd(u32)+err(u32)+body`；握手 cmd=0（body=本地 node 4B），数据 cmd=2（body=FINS 帧）；握手响应第 4 字节是单元标识非 node | 探针：握手回 `[00,00,00,fe]` | 自建 transport 只取响应前 3 字节为对端 node |
| L-12 | DLMS `ClientSession` 类型参数须为 `RustCryptoProvider<OsRandom>`（非 `SystemTime`）；wrapper 帧为 8 字节头 + APDU | 探针（E0277）；`wrapper.rs` | 自建 `wrap()` + `StreamReassembler::next_pdu` 分帧 |
| L-13 | DLMS `access` 默认只读，写须显式 `read_write` | 探针：`ReadWriteDenied` | e2e 的可写点须在 simulator 配置里声明 `access: read_write` |
| L-14 | DLMS with-list：一次往返返回 `DataList`，单点失败以 `DataError` 呈现、不影响其余点 | 探针：`DataList{count:3}`，含 `DataError(0x04)` | **点表用 with-list 批量读**（D9），逐点结果映射 |

### 2.2 编译面与 feature 开关（2026-12-12 用户补充，强制）

| feature | 依赖（optional） | 进 default | 作用 |
|---|---|---|---|
| `iec104` | `iec104` | 否 | `iec104Client` |
| `melsec` | `plc-comm-slmp` | 否 | `melsecClient` |
| `dlms` | `dlms-cosem-kit` | 否 | `dlmsClient` |
| `fins` | `omron-fins` | 否 | `finsClient` |
| `proto-extra` | 上面四个 | 否 | 四插件合并开关（联调/CI 便捷） |

**规则**：

1. **chronix 关闭**：插件开发/测试命令一律 `--no-default-features --features "lua,<plugin>"`
   （或 `"lua,proto-extra"`）；**不得**出现 `--all-features`、`--features history`，也不跑
   `just lint` 的 all-features 档——这些都要求编译 chronix。
2. **Cargo 仍需解析 chronix 清单**：`chronix` 是 optional path 依赖，即使不启用
   `history`，Cargo 也要读 `../chronix-fork/crates/chronix/Cargo.toml`（否则 workspace
   解析失败）。这是**清单解析**，不是编译；判定不编译的依据是 `cargo tree` 中
   chronix 计数为 0。
3. **开关关闭的行为**：`find_source` 优雅降级——建实例报
   `source plugin not found: <app_code>`，`GET /api/v1/plugins` 不列出；主程序照常运行。
4. **测试门**：四插件的 e2e 文件头必须 `#![cfg(feature = "<plugin>")]`（与
   `tests/s7_e2e.rs` 一致）；否则默认构建会因找不到模块而编译失败。
5. **默认面不变**：`default` 仍为 `["lua","lua-http","opcua","modbus"]`；新增依赖与
   feature 不得改变默认构建的依赖图（验证：`cargo tree | grep -c` 为 0）。

**命令矩阵**：

| 场景 | 命令 |
|---|---|
| 单插件单测 | `cargo test -j 2 --lib --no-default-features --features "lua,melsec"` |
| 单插件 e2e | `cargo test -j 2 --test melsec_client_e2e --no-default-features --features "lua,melsec"` |
| 四插件一起 | `cargo test -j 2 --no-default-features --features "lua,proto-extra"` |
| simulator 真对端 | `SIMULATOR_BIN=../simulator/target/release/simulator cargo test -j 2 --no-default-features --features "lua,proto-extra" --test iec104_client_sim_e2e --test melsec_client_sim_e2e --test dlms_client_sim_e2e --test fins_client_sim_e2e` |
| 关闭验证 | `cargo test -j 2 --lib --no-default-features --features "lua"`（四插件均不注册） |

## 三、四插件设计（点表语法 / 配置 / 采集与写）

### 3.1 共用骨架（四插件逐字对标 `s7_client`，仅协议层不同）

```
run(ctx, inst, tx, cmd_rx, token)
 ├─ parse_cfg(&inst.app_config)                 失败 → warn + return（实例 Failed）
 ├─ expand_to_specs(&ctx.lux, &inst.devices)    失败 → error + return
 ├─ 预解析：每设备 PointSpec 列表 + WriteIndex   坏点 → warn 一次 + 跳过
 ├─ ctx.ctl_registry.declare_write_ack(inst_id)
 ├─ ticker（phase_ms 错峰，MissedTickBehavior::Skip）+ flush_ticker + StatTracker
 └─ loop { select! {
      token.cancelled()   => break（停机收尾，见各插件）
      cmd_rx.recv()       => None → break；write → handle_write → finish_write
      flush_ticker.tick() => tracker.flush_if_due()
      ticker.tick()       => 懒连接 → 逐设备采集 → 单点失败投 Null → send_device_sample
   }}
```

**共用 helper（放进各插件目录，不抽公共 crate——四插件正交，避免过早抽象；若第三、四个
插件出现逐字重复再提取）**：

- `send_device_sample(tx, hwid, devid, values) -> bool`：空 values 不投（F-9）；发送失败 = hub 关闭
- `WarnLimiter`（60s/点 限流 warn）、tick 超期告警、连续失败计数重连：对标 `s7_client/mod.rs:1083-1157`
- `WriteIndex`：`by_tag(devid, tag)` 与 `by_addr(devid, addr)` 双查
- 写载荷双契约：`{"tag","value"}`（HMI）优先，`{"address", …}` 原生形式次之；`value` 用
  `json_to_sample_value` 归一

### 3.2 `iec104Client`（IEC 60870-5-104）——事件推送型，结构与另三个不同

| 项 | 设计 |
|---|---|
| 点表地址 | `iec104:{ca}:{ioa}:{type}`，`type` ∈ `sp`（单点→bool）/ `dp`（双点→u8）/ `st`（步位置→i16）/ `na`（归一化→f32）/ `nb`（标度→i16）/ `nc`（短浮点→f32）。参数化示例：`iec104:1:{ioa}+5:nc`（模型层 `addr.rs` 的 `+N` 偏移直接可用，C-9） |
| `app_config` | `endpoint`（必填，`host[:port]`，默认 2404）、`period`（采集兜底周期秒，默认 2）、`ca`（默认公共地址，点表未写 ca 时用）、`originator_address`、`k`/`w`/`t0`/`t1`/`t2`/`t3`、`gi_on_start`（默认 true）、`gi_interval_secs`（周期总召，0=关闭） |
| 结构 | **双 task**：①库的接收 task（`Client` 内部）→ 回调；②插件主 task（`select!`）。回调 → `mpsc::channel::<PointUpdate>(1024)` → 主 task 消费。**回调只解析 ASDU + try_send**（L-1；满则丢并计数 `dropped_updates`） |
| 首次基线 | `on_connection_started` → 触发一次**总召**（C_IC_NA_1，`Asdu` 直构，L-4）；点表里配置的每个 `(ca, ioa, type)` 从总召（COT=20）与变化上送（COT=3）中**按 `(ca, ioa, type_id)` 三元组**匹配 |
| 投递 | 主 task 收到 `PointUpdate` 即按设备聚合成 Sample 投递（**不等 tick**，保事件时效）；`period` tick 仅用于「超过 N 个周期无任何更新的设备」的兜底检查与 stat |
| 写 | `sp`（`C_SC_NA_1`）+ `dp`（`C_DC_NA_1`，值按 DPI 1=分 / 2=合）+ `nc`（`C_SE_NC_1`）经 `Asdu` 直构（`dp` 于 T16 接线，见 §九）；可选 `select`/`execute` 两段（`select_before_operate` 配置项，缺省直接执行）。**回执语义**：库的 `send_asdu` 成功 = 已写入发送队列，**不代表对端确认**——插件在窗口内等待对端 `ActCon`（COT=7，同 IOA）才算成功，否则回执报 `Err("no activation confirmation")`。对端 simulator 现按点表 `access: read_write` 执行命令：可写点回正向确认并写回真值，只读/未映射/类型错配回**负确认** → 用例分别断言「正确认 + 生效值回读」与「负确认 → 回执 Err」，不得为凑绿断言成功 |
| 停机 | `stop_receiving()` → `timeout(2s)` 等 `on_connection_stopped` → drop（L-2/L-3）；超时则 warn「接收任务可能残留」后照常退出 |

> **不在首版**：时钟同步（C_CS_NA_1）、计数总召（C_CI_NA_1）、时标类型（`*_TA_1`/`*_TB_1`）的
> 时间戳传递（首版统一用采集时刻，不解析 CP24/CP56）、文件传输。

### 3.3 `melsecClient`（MELSEC MC 3E/4E）——最贴近 `s7_client` 的请求响应型

| 项 | 设计 |
|---|---|
| 点表地址 | `{device}{number}:{type}`，例 `D100:u16`、`D200:f32`、`M10:bool`、`W1A0:i16`。`{device}{number}` 整体交给 `SlmpAddress::parse(text, profile)`（进制由 profile 决定，L-8）；类型决定调用 `read_words/read_bits/read_float32s` |
| `app_config` | `endpoint`（必填，可带端口）、`profile`（取库规范名：`melsec:qnu` / `melsec:iq-r` / `melsec:qcpu` …，默认 `melsec:qnu`）、`target` 对象（network/station/module_io/multidrop，默认 `0/255/0x03FF/0`）、`period`、`timeout_ms`（默认 3000）、`max_merge_gap`（默认 16，0=不合并）、`verify_write`（默认 true） |
| 采集 | 按设备把**同设备码且连续**的点合并成一次批量读（`read_words(addr, n)`），不连续的分别读；位设备与字设备分两条请求（协议上是 `0401` + 子命令 `0000`（字单位）/`0001`（位单位），写为 `1401`）。批量上限取库的**本地** `profile.profile_limit(key)`（文档明示 "no PLC communication"），不硬编码；**不用** `read_device_range_catalog()`——那是一次联网请求，simulator 也不响应 |
| 连接 | `Arc<SlmpClient>`（L-6）；连接类错误（L-7）→ `close()` + 下拍重连 |
| 写 | `write_words/write_bits/write_float32s`；**写后回读校验**（对标 s7 的 `verify_written`）可选开启（`verify_write`，默认 true） |
| 停机 | `timeout(1s, client.close())`（对标 s7 的 `CONN_SHUTDOWN_TIMEOUT`） |

### 3.4 `dlmsClient`（DLMS/COSEM）——OBIS 语义，点表模型与其余三个不同

| 项 | 设计 |
|---|---|
| 点表地址 | `{class_id}:{obis}:{attr}`，例 `3:1-0:1.8.0*255:2`、`1:0-0:96.3.10*255:2`。**类型取自 `r#type`**（`u32`/`i32`/`f32`/`u16`/`bool`/`str`）——OBIS 对象自身带类型，`r#type` 是「期望的工程值类型」，不一致时尝试安全转换，不可转换投 `Null` |
| `app_config` | `endpoint`（必填，TCP wrapper）、`client_sap`（默认 0x10）、`server_sap`、`auth`（`none`/`low`，首版不含 GMAC/加密）、`password`（`secret:<ref>` 走 secrets 解析——**明文不入日志**）、`period`、`timeout_ms`、`batch_size`（with-list 每批上限，默认 32）、`reassociate_every`（0=长连接，N=每 N 轮重连） |
| 采集 | 关联（AARQ → AARE `Established`）→ **with-list 批量读**（L-14，`batch_size` 分批）→ `DataList` 逐点映射；单点 `DataError` → `Null`。`Block`（GBT）首版**不支持**：回 `Null` 并计数 `unsupported_block_count`（simulator 无 profile 对象，对测覆盖不到） |
| scaler | `read_scaled` 的 scaler/unit 仅单点 GET 提供；with-list 返回原始值 → **首版用 with-list 读原始值**，`scaler` 作为可选点属性（`props` 里带 `x_scale`？否——首版不做缩放，文档写明取原始值；需要缩放的点位在 simulator 侧配 `scaler: 0`） |
| 写 | `set_request`（单点）；对端 `ReadWriteDenied` → 回执 `Err` |
| 停机 | `release_request` → `timeout(1s)` → 关 socket |

### 3.5 `finsClient`（Omron FINS UDP/TCP）——路线 B，自建传输

| 项 | 设计 |
|---|---|
| 点表地址 | `fins:{area}:{word}[.{bit}]:{type}`，例 `fins:DM:100:u16`、`fins:DM:110:f32`、`fins:CIO:0.5:bool`。area ∈ `CIO/WR/HR/DM/AR`（DM 无位访问——库约束） |
| `app_config` | `endpoint`（必填，可带端口，默认 9600）、`transport`（`udp`/`tcp`，默认 udp）、`dest_node`/`dest_network`/`dest_unit`（默认 1/0/0）、`src_node`（默认 0）、`period`、`timeout_ms`（默认 2000）、`word_order`（`low_high`/`high_low`）、`max_merge_gap`（默认 16，0=不合并） |
| 传输（自建，约 60 行） | `enum FinsLink { Udp(UdpSocket), Tcp(TcpStream, NodeAddress /*对端 node*/) }`，`async fn transact(&mut self, frame: &[u8]) -> Result<Vec<u8>>`：UDP 直接收发；TCP 包/解 FINS/TCP 帧（L-11），连接时先握手取对端 node。**请求/响应用 sid 配对**（`cmd.sid()` ↔ `FinsResponse::check_sid`）——防串包 |
| 采集 | 同 area 连续字合并为一次 `ReadWordCommand`（`MAX_WORDS_PER_COMMAND` 为上限）；位点单独 `ReadBitCommand`。数据点 → `SampleValue`：`u16/i16` → `Int`，`u32/i32` 由两字按 `word_order` 合成，`f32/f64` 同理；`word_order`（`low_high` 默认 / `high_low`）为配置项 |
| 写 | `WriteWordCommand/WriteBitCommand`；对端 `11:03`（地址不可达）→ 回执 `Err` |
| trace | 裸报文协议 → UDP/TCP socket 包 `TraceIo<T>`（规范 §4.13.3；`TraceIo` 支持 `AsyncRead/AsyncWrite`，TCP 直接包；UDP 的 `AsyncWrite` 实现是否适用须在 T9 验证，不适用则记入「未能接入 trace」清单） |

## 四、测试策略（TDD + simulator 端到端）

### 4.1 分层（2026-12-12 修订：协议层以 simulator 为权威，**取消手写 mock server**）

| 层 | 位置 | 对端 | 覆盖什么 |
|---|---|---|---|
| 单测 | `src/plugin/builtin/<x>/…` 内嵌 `#[cfg(test)]` | 无 | 地址解析、类型映射、段规划/切片、帧编解码、配置解析与 clamp；对端不可注入的边界（半帧/粘包/坏 sid）**在此层用纯函数字节输入覆盖** |
| **真对端 e2e（主力，必须全绿）** | `tests/<x>_client_sim_e2e.rs` | **`../simulator` 真实二进制**（`SIMULATOR_BIN` 指路，缺则 SKIP 并打印原因） | 读 → rtdata、写 → 对端生效、坏值 → `Null`、断线重连、回执 200/422 |

**修订理由（2026-12-12 用户裁定）**：e2e 必须**真实**且**全部通过**。手写 mock 与实现同源，
「双方按同一份规范一起读错」时 mock 测试照样绿；simulator 是另一方按规范写的独立实现，
只有它能证伪这类错误（simulator 自己的 104 测试也是为此才加第三方 master 对测）。

**代价与对策（诚实记录）**：

| mock 能做、simulator 做不到的 | 新对策 |
|---|---|
| 发畸形帧（半帧 / 粘包 / 坏 sid / 超长长度） | 归入**单测层**：分帧器与解码器直接吃字节序列（`T4` 的 `TcpDecoder` 四例即此类） |
| 对端不应答（超时） | 单测用**不应答的监听桩**（只 accept 不回包，约 10 行，非协议 mock）；插件侧断言降级为 tick_fail + 重连 |
| 对端回特定 end code | simulator 用**未映射地址**天然产生越界 end code（已实测：D500 → 整段拒绝），足以覆盖「单段失败连坐」路径 |
| 真断链 | simulator 进程可杀可重启（已实测：重连后 rtdata 时间戳继续前进） |

> **`iec104` 的历史例外（T11 当时的事实，现已不成立）**：撰写本计划时 simulator 的 104 从站
> 在命令方向**只做负确认**，所以 T11 的遥控用例按「负确认 → 回执 `Err`」断言，正向 ActCon
> 只在单测层用字节输入覆盖。**2026-12-12 T15 起对端已实现命令执行**（点表 `access: read_write`），
> 正向确认 + 生效写回 + SBO 两段由 `tests/iec104_client_sim_e2e.rs` 的矩阵用例覆盖；
> T11 那条负确认用例仍然有效（其点未声明 `access` ⇒ 缺省只读）。当时的取舍保留在此，
> 避免被误读为漏测。

### 4.2 TDD 节奏（每个任务）

1. **RED**：写一个失败测试（单测或 e2e），**运行并确认它因「功能缺失」而失败**（不是编译错误/笔误）
2. **GREEN**：写**最小**实现让它通过
3. **REFACTOR**：测试保持绿
4. 跑受影响层的回归

> 纪律：没有先看到红，就不算 TDD。e2e 的 RED 形态是「插件未注册 → `start_source` 返回
> `source plugin not found`」或「rtdata 无数据」；插件登记后的首个红是「连不上/读不到」。
> 每个任务的「预期失败输出」在任务里写明，执行时逐条对照。

### 4.3 公共断言 helper（放 `tests/common/mod.rs`，T0 新增）

```rust
/// 轮询等待 lux Hash field 出现且包含期望子串；超时返回最后一次读到的值用于断言信息。
pub async fn wait_hget_contains(client, key, field, needle, timeout) -> Result<(), String>;
/// 读 rtdata:<devid> 的 field，解析 JSON 数组 [ts, localTime, value]，返回 value 的 JSON。
pub async fn rtdata_value(client, devid, tag) -> Option<serde_json::Value>;
/// 经 InstanceManager 投递写命令并等待回执（复用 CtlRegistry 的 ack 槽）。
pub async fn write_and_ack(mgr, inst, devid, data) -> Result<(), String>;
/// 起 simulator 子进程（配置 YAML 写入临时目录），等端口就绪，返回 ChildGuard。
pub fn spawn_simulator(name: &str, config_yaml: &str, port: u16) -> Option<ChildGuard>;
```

### 4.4 四插件的 e2e 用例矩阵（每格至少一个断言）

| 路径 | iec104 | melsec | dlms | fins |
|---|---|---|---|---|
| 读 → rtdata | 总召回 3 类型点 + 变化上送更新 | 字/位/f32 批量读 | with-list 读 3 点（含单点失败→Null） | UDP 与 TCP 各读字/位/f32 |
| 写 → 对端生效 | 遥控发出 + 收到对端（负）确认 | 写 D/M/f32，**经 simulator REST 读回** | SET 生效，回读一致 | 写 DM/CIO bit，回读一致 |
| 写回执 | 成功 200 / 对端拒绝 422 / 未连接 422 | 同左 | `ReadWriteDenied` → 422 | `11:03` → 422 |
| 坏值 → `Null` | 未配置 IOA 的上送被忽略；匹配点坏质量 → Null | 越界读（extent）→ Null | with-list 中单点 `DataError` → Null | 越界地址 → Null |
| 断线重连 | 杀对端 → 重启，`on_reconnecting` 后总召恢复出数 | 连接类错误 → 重连后恢复出数 | 关联断 → 重新 AARQ 恢复 | UDP 无连接；TCP 断 → 重连+重新握手 |
| 停机 | stop 后 3s 内退出，且无残留回调（L-2） | stop 后 `close()` 被调用 | release 被发出 | socket 关闭 |
| 不阻塞 worker | — | — | — | — （统一在 T13 做一次心跳探针，四插件各一例） |

## 五、任务清单（TDD，逐任务先红后绿）

**执行顺序**：T0 → T1（melsec，最贴近 `s7_client`，立骨架）→ T2/T3（fins，复用骨架 + 拆层传输）
→ T4/T5（dlms，sans-I/O）→ T6–T8（iec104，事件型，结构最不同）→ T9（收尾）。
理由：把不确定性最低的放前面——每个任务结束时代码库都是全绿的，且后一个插件能复用前一个
验证过的骨架。每任务结束跑该层回归；T9 跑四项质量门。

约定：以下命令均在 `rs-iot/` 下执行，cargo 命令带 `-j 2`（本机内存约束）。
「预期失败」指 RED 阶段必须看到的输出；**没看到就不许写实现**。

---

### T0：脚手架与框架集成点（无插件逻辑）—— Step 1–4 ✅ 已执行 2026-12-10/12

**Files**
- Modify: `src/model/migrate.rs`（`ADDR_VALUE_APPS` + 内嵌单测追加 1 例）
- Modify: `tests/common/mod.rs`（helper，测试工具）
- Modify: `Cargo.toml`（4 个 optional 依赖 + 4 个 feature——**只加依赖与 feature，不建模块**；
  `src/plugin/builtin/mod.rs` 的 `pub mod` 留到各插件任务里加，保证每个任务结束时代码可编译）
- Modify: `src/model/migrate.rs` 的 `ADDR_VALUE_APPS` 数组长度 `4` → `8`

**Step 1 — RED（C-7）：新插件的点表地址不得丢失**

在 `src/model/migrate.rs` 的 `mod tests` 里追加（复用同模块已有的 `legacy_inst` / `child` helper）：

```rust
/// C-7：新协议插件必须登记为「地址类插件」，否则旧配置迁移与 e2e 的
/// `register_devices_as_models` 都会把 children.value 当 tag 名、addr 置 None。
#[test]
fn new_protocol_plugins_keep_child_value_as_addr() {
    for app in ["iec104Client", "melsecClient", "dlmsClient", "finsClient"] {
        let mut legacy = legacy_inst("x", app);
        legacy.devices.push(LegacyDevice {
            value: "d1".into(),
            children: vec![child("t", "SOME:ADDR", "f32")],
            slave_id: None,
        });
        let out = convert(&legacy);
        assert_eq!(
            out.models[0].tags[0].addr.as_deref(),
            Some("SOME:ADDR"),
            "{app}: children.value 必须原样进模板 addr"
        );
        assert_eq!(out.models[0].tags[0].name, "t", "{app}: 地址类插件 tag 名取 label");
    }
}
```

Run: `cargo test -j 2 --lib new_protocol_plugins_keep_child_value_as_addr`
**预期失败**（必须看到，才许改实现）：

```
assertion `left == right` failed: iec104Client: children.value 必须原样进模板 addr
  left: None
 right: Some("SOME:ADDR")
```

> 若失败信息是 `tag 名` 那条断言（name 取了 value 而非 label），同样是有效 RED——
> 两条断言指向同一个根因（`is_addr_app == false`）。

**Step 2 — GREEN**：`ADDR_VALUE_APPS` 追加 4 个插件名（保留原 4 个顺序），
数组类型 `[&str; 4]` → `[&str; 8]`。
Run: `cargo test -j 2 --lib migrate` → 新用例 PASS，且原有 golden 用例
（`dataSim 纯软 → addr=None`、`s7Client` 等）不回归。

**Step 3 — 依赖与 feature（配置变更，TDD 豁免；其正确性由编译验证）—— ✅ 已执行 2026-12-12**

`Cargo.toml` `[dependencies]` 追加（版本按 §二，**全部 optional + default-features 关闭**）：

```toml
# IEC 60870-5-104 南向插件（iec104Client）：MIT，tokio 原生，零 FFI；TLS 为可选 feature，默认不启用。
iec104 = { version = "0.6", default-features = false, optional = true }
# 三菱 MELSEC MC 南向插件（melsecClient）：MIT，tokio 原生。
plc-comm-slmp = { version = "5.2", default-features = false, optional = true }
# DLMS/COSEM 南向插件（dlmsClient）：只取 sans-I/O 协议核，自建 tokio 传输（开发指南 §4.13 路线 B）。
dlms-cosem-kit = { version = "0.4", default-features = false, features = ["std", "client", "wrapper", "suite0"], optional = true }
# 欧姆龙 FINS 南向插件（finsClient）：只取纯字节编解码类型，自建 tokio 传输（路线 B）。
omron-fins = { version = "0.6", default-features = false, optional = true }
```

`[features]` 追加（**均不进 `default`**——与 s7/eip 一致，决策见 default-compile-surface）：

```toml
iec104 = ["dep:iec104"]
melsec = ["dep:plc-comm-slmp"]
dlms = ["dep:dlms-cosem-kit"]
fins = ["dep:omron-fins"]
# 四插件合并开关（联调/CI 便捷；仍不进 default）
proto-extra = ["iec104", "melsec", "dlms", "fins"]
```

**编译面约束（2026-12-12 用户补充）**：插件开发/测试一律**不启用 `history`**
（不编译 chronix）；命令统一 `--no-default-features --features "lua,<plugin>"`，
四插件一起用 `"lua,proto-extra"`；**禁用 `--all-features`** 与 `just lint` 的
all-features 档（会编译 chronix）。

验证（实测结果见 §七）：

```bash
cargo check -j 2 --lib --no-default-features --features "proto-extra"   # 四依赖可编译
cargo tree --no-default-features --features "proto-extra" | grep -c chronix  # 必须为 0
for f in iec104 melsec dlms fins; do
  cargo check -j 2 --lib --no-default-features --features "lua,$f"      # 单开关可编译
done
cargo tree | grep -cE "iec104|plc-comm-slmp|dlms-cosem-kit|omron-fins"  # 默认面必须为 0
```

> **chronix 的 path 依赖解析**：即使 `history` 未开，Cargo 仍会读取
> `../chronix-fork/crates/chronix/Cargo.toml` 以解析 workspace（CI 头注同款说明）——
> 这**不是编译** chronix；验证手段是上面的 `cargo tree` 计数为 0。

> 依赖版本核实日期 2026-12-10（crates.io）：`iec104` 0.6.0 / `plc-comm-slmp` 5.2.0 /
> `dlms-cosem-kit` 0.4.0 / `omron-fins` 0.6.0，许可依次为 MIT / MIT / MIT OR Apache-2.0 / MIT。
> `Cargo.lock` 需一并提交。

**Step 4 — 测试 helper（测试工具，TDD 豁免：由后续 e2e 的使用验证）—— ✅ 已执行 2026-12-12**

在 `tests/common/mod.rs` 追加：

```rust
/// 轮询等待 lux Hash field 的值包含 `needle`；超时返回 Err（带最后一次读到的值）。
pub async fn wait_hget_contains(client: &lux::EmbeddedClient, key: &str, field: &str, needle: &str, timeout: Duration) -> Result<(), String>;
/// 读 rtdata:<devid> 的 field，解析 `[ts, localTime, value]`，返回 value 的 JSON。
pub async fn rtdata_value(client: &lux::EmbeddedClient, devid: &str, tag: &str) -> Option<serde_json::Value>;
/// 起 simulator 子进程并等 TCP 端口就绪；`SIMULATOR_BIN` 未设且默认路径不存在 → None（调用方 SKIP）。
pub async fn spawn_simulator(name: &str, config_yaml: &str, ready_port: u16) -> Option<SimGuard>;
```

`spawn_simulator` 约定：二进制取 `SIMULATOR_BIN`，缺省 `../simulator/target/release/simulator`；
配置写入独立临时目录；`SimGuard` 的 `Drop` 杀进程（含 panic 路径）。
端口（避开 simulator 自身测试与工作区正式实例 20010-20013）：iec104 `24104`、
melsec `24106`、dlms `24159`、fins `24960`/`24961`，各协议 REST 观察口 `2418x`。

> **写回执断言不抽 helper**：`InstanceManager::send_ctl` 投递后，回执在 `CtlRegistry`
> 的 ack 槽上等——e2e 里直接走 REST `POST /api/v1/command/send` 最真实（它就是回执契约的
> 消费方），各测试文件用 `tower::ServiceExt::oneshot` 调（对标 `model_registry_e2e` 的
> `test_app` 形态）。若第二个插件出现逐字重复再提取。

---

### T1：`melsecClient` — 地址解析与配置（纯函数，单测驱动）—— ✅ 已执行 2026-12-12

**Files**
- Create: 计划新增 `src/plugin/builtin/melsec_client/mod.rs`（先只含 `parse_cfg` + 类型映射 + 注册占位）
- Create: 计划新增 `src/plugin/builtin/melsec_client/address.rs`
- Modify: `src/plugin/builtin/mod.rs`（`#[cfg(feature = "melsec")] pub mod melsec_client;`）
- Modify: `Cargo.toml`（`melsec = ["dep:plc-comm-slmp"]`）
- Test: 两个新文件内嵌 `#[cfg(test)]`

**Step 1 — RED：地址二段拆分**

```rust
#[test]
fn split_device_and_type() {
    assert_eq!(split("D100:u16").unwrap(), ("D100", "u16"));
    assert_eq!(split("M10:bool").unwrap(), ("M10", "bool"));
    assert_eq!(split("W1A0:i16").unwrap(), ("W1A0", "i16"));
}

#[test]
fn split_rejects_missing_or_empty_type() {
    assert!(split("D100").is_err(), "缺类型段必须报错（不猜类型）");
    assert!(split("D100:").is_err());
    assert!(split(":u16").is_err());
}
```

Run: `cargo test -j 2 --no-default-features --features "lua,melsec" --lib melsec_client`
**预期失败**：`E0432 unresolved import`（模块不存在）——这是编译期红；补一个空的 `melsec_client/mod.rs`
（只声明 `mod address;`）后重跑，预期变为运行期断言失败（函数未定义 → 编译错，补 `fn split` 返回
`Err` 存根使其编译）→ 此时看到 `assertion failed` 才算有效 RED。

> 说明：纯函数任务里「存根返回 Err」是让测试**可编译且失败**的最小手段，不是实现。

**Step 2 — GREEN**：`split` 按**最后一个 `:`** 切分（设备名可含字母数字，类型在尾段）。

**Step 3 — RED：类型 → 读法映射**

```rust
#[test]
fn kind_decides_read_api() {
    use Kind::*;
    assert_eq!(parse_kind("u16").unwrap(), Word(U16));
    assert_eq!(parse_kind("i16").unwrap(), Word(I16));
    assert_eq!(parse_kind("u32").unwrap(), Dword(U32));
    assert_eq!(parse_kind("f32").unwrap(), Dword(F32));
    assert_eq!(parse_kind("bool").unwrap(), Bit);
    assert!(parse_kind("string").is_err(), "首版不支持 string");
}
```

**Step 4 — GREEN**：实现 `Kind` 枚举与 `parse_kind`（`u16/i16/u32/i32/f32/bool`；
其它串在装配期报错，首版不含 string）。

**Step 5 — RED：配置解析**（endpoint 必填、profile 合法、period/timeout clamp）

```rust
#[test]
fn parse_cfg_requires_endpoint() {
    assert!(parse_cfg(&json!({})).is_err(), "endpoint 必填");
    assert!(parse_cfg(&json!({"endpoint": "   "})).is_err());
}

#[test]
fn parse_cfg_clamps_period_to_at_least_one() {
    let c = parse_cfg(&json!({"endpoint": "h", "period": 0})).unwrap();
    assert_eq!(c.period_secs, 1, "period 最小 1，防 ticker 空转");
}

#[test]
fn parse_cfg_rejects_unknown_profile() {
    assert!(parse_cfg(&json!({"endpoint": "h", "profile": "nope"})).is_err());
}
```

Run: `cargo test -j 2 --no-default-features --features "lua,melsec" --lib melsec_client`
**预期失败**：三条校验类断言全部不成立（当时的实现容忍空 endpoint、未知 profile 回落
默认、period=0 未夹取）——逐条看到红再补实现。

**Step 6 — GREEN**：补 endpoint 非空校验、profile 未知即报错、`period.max(1)`、
`timeout_ms.clamp(100, 120_000)`。

**Step 7 — 地址类型回退**（与 modbus 同构：类型通常在地址尾段，尾段缺失时回退
`ChildSpec.r#type`，两者都缺则装配期报错不猜）：先红（存根 `Err("TODO(T2)")`）后绿。

> **实测（2026-12-12）**：T1 共 14 个单测，RED 均按计划出现（`TODO` 存根失败 /
> 校验断言不成立），GREEN 后 **14 passed; 0 failed**。

---

### T2：`melsecClient` — 读到 rtdata + 坏值 + 断线重连（simulator e2e）—— ✅ 已执行 2026-12-12

**Files**（实际落地）
- Create: `src/plugin/builtin/melsec_client/collect.rs`（段规划 / 空洞拆分 / 切片 / 字序）
- Modify: `src/plugin/builtin/melsec_client/mod.rs`（`Source` impl + `inventory::submit!`）
- Create: `tests/melsec_client_sim_e2e.rs`

> **2026-12-12 修订：本任务原计划手写 MC 3E mock server，已取消**（理由见 §4.1）。
> 对端直接用 simulator；对端无法注入的边界改在 `collect.rs` 单测覆盖：
> 段起点/长度与点表分布（相邻合并、空洞超 16 分段、位与字不混段、不同设备码不混段）、
> 段长超 profile 请求上限时的二次拆分、切片越界只坏本点。
> 批量上限取库的本地表 `profile_limit(DirectWordRead / DirectBitRead)`——不联网。

**Step 1 — RED：插件未注册**

```rust
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn melsec_read_lands_in_rtdata() {
    let (mc, rest) = PORTS[0];
    let Some(_sim) = common::spawn_simulator("melsec-read", &sim_config(mc, rest, false), mc).await
    else { return };
    let env = setup_with("mread", mc, json!({}), vec![]).await;
    // u16=4660 / f32=1.5 / bool=true 三点断言
}
```

Run: `SIMULATOR_BIN=… cargo test -j 2 --no-default-features --features "lua,melsec" --test melsec_client_sim_e2e`
**预期失败**：`start melsec: Config("source plugin not found: melsecClient")`。
> **实测**：失败输出逐字一致（simulator 已就绪、插件未注册）。

**Step 2 — GREEN**：`Source::run`（`parse_cfg` → `expand_to_specs` → `build_devices` 预解析 →
`declare_write_ack` → 四分支 `select!`；tick 内懒连接 + 按段批量读 + `send_device_sample`）
+ `inventory::submit!` 注册。

> **实现期间发现并修正的两处（都是测试逼出来的）**：
> 1. `SlmpError` > 200B，直接进 `Result` 触发 clippy `result_large_err` → 装箱；
>    同时把「外层超时」显式归入**连接类**（`ReadErr::Conn`）——半开连接若只当业务失败，
>    tick 分支会被反复挂住。
> 2. 段合并的空洞上限从 8 改为 16：8 会让 `D100 → D110`（9 字空洞）分两段，
>    与「同设备块内相邻参数一次取回」的意图相反。

**Step 3 — RED/GREEN：写命令回执（当前仅声明能力，写路径待 T3）**
`cmd_rx` 分支返回 `Err("写命令将在后续里程碑接入")` 并经 `finish_write` 回流——
未知/未支持命令**不得**只 warn 后返回成功（规范 §4.6）。

**Step 4 — 坏点（对端未映射地址）投 Null（F-3）**

```rust
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn melsec_unmapped_point_is_null_others_keep_flowing() {
    // 插件配 D500:u16，simulator 侧**不**映射它 → 对端整段拒绝（end code 0x0002）
    // 断言三件事：
    //   1) 邻居点（D100 / M10）照常出数 —— 失败没有连坐整轮采集
    //   2) spare 点不落 rtdata（Null 被 db/rtdata.rs 跳过）
    //   3) 停止实例后 stat 的 point_bad_count > 0
    //      —— 反假绿：证明走的是**运行期读失败**，不是装配期判非法后跳过点
}
```

> 第 3 条是实测中补上的：只断言「rtdata 没有这个 field」时，装配期跳过与运行期
> Null 两种成因无法区分（都会让 field 缺失）——那是假绿。第一版没这条，测试直接过；
> 加上后立刻暴露「extra 字段按 `FLUSH_MAX_INTERVAL_SECS`(30s) 粒度落盘」，
> 遂改为**停止实例**（退出路径无条件 flush）再读 stat。

**Step 5 — 断线重连（真 TCP 断链）**

```rust
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn melsec_reconnects_after_peer_restart() {
    // 出数 → sim.kill() → 等 3s → 重启同端口对端
    // 断言 rtdata 时间戳在 25s 内继续前进
}
```

**Step 6 — GREEN（失败分类）**：`ReadErr::Conn`（连接类**含外层超时**）→
`client.take()` + `close()` → 下拍重连；`ReadErr::Biz`（对端 end code）→
**只把本段成员标 Null**，不重连、不拖累其它段。

Run: `SIMULATOR_BIN=… cargo test -j 2 --no-default-features --features "lua,melsec"
--test melsec_client_sim_e2e` → **3 用例全绿**（2026-12-12 实测 6.40s）。
---

### T3：`melsecClient` — 写命令、写后校验与 4E profile

**Files**
- Modify: `src/plugin/builtin/melsec_client/mod.rs`（`WriteIndex` + `handle_write`）
- Modify: `tests/melsec_client_sim_e2e.rs`

**Step 1 — RED：写生效 + 回执**

新增用例 `melsec_write_lands_on_simulator_and_acks`：等 1.5s 建立连接后，
两种载荷契约各发一次写（HMI 形态 tag/value，与原生形态 address/value，
目标 D100=4321），断言 ① 回执为 Ok，② 经 simulator REST
`GET /api/points/temp1` 读回 4321——**对端真的生效**才算写成功。

Run: `SIMULATOR_BIN=… cargo test -j 2 --no-default-features --features "lua,melsec"
--test melsec_client_sim_e2e melsec_write`
**预期失败**：回执是 T2 Step 3 埋下的显式拒绝
（`Err`，文本含"后续里程碑"）。

**Step 2 — GREEN**：`WriteIndex`（`by_tag` / `by_addr`，重名报错不猜）+ 按 `Kind`
分派 `write_words` / `write_bits` / `write_float32s`；未连接立即 `Err("not connected")`。

**Step 3 — RED：对端拒绝必须回流为业务失败**

写 simulator 未映射的 D500 → 对端回 end code；断言回执 `Err` 且文本含该 end code
（**不是**静默成功、**不是** 200）。

**Step 4 — GREEN**：`SlmpErrorKind::PlcEndCode` 归**业务**失败（不重连），
文本带 end code 与地址，便于现场定位。

**Step 5 — RED：4E（iQ-R）profile**

同一 simulator，实例 `profile=melsec:iq-r`，点表设备号写法不变；断言读写都通
（L-8：设备规格与进制由 profile 决定，插件不自写解析）。

**Step 6 — GREEN**：profile 已在 `parse_cfg` 支持；若无需新代码，直接记录
"已被 T1 配置档覆盖"。

**Step 7 — 写后回读校验**（配置项 `verify_write`，默认 true）：写成功再读一次比对，
不一致 → 回执 `Err`；`write_verify_fail_count` 进 stat。

> **TDD 说明**：Step 1/3/5 都是**新行为**，必须先看到红。

**实施记录（2026-12-12）— 已验证**
- GREEN 落地：`WriteIndex`（`by_tag`/`by_addr`；设备内重名、全表多义、地址不在点表均拒绝）、
  `convert_value` 严格类型转换、`handle_write`（未连接立即 `not connected`；`PlcEndCode`
  业务失败不拆链路；超时/传输/协议错乱拆连接）、`verify_write`（缺省 true，读回比对 +
  `write_verify_fail_count`）。
- 与原计划的差异（事实驱动）：e2e 写目标改用专用点 `setp`（D200，**无 source**）。
  simulator 对带 source 的点每 `update_ms` 重新求值（`constant` 会覆盖客户端写入），
  D100/temp1 无法稳定证明写生效；无 source 点保留客户端写入（对照
  `simulator/src/model.rs` 的 `tick_updates_sourced_points_and_keeps_client_writes`）。
  原生写要求地址在插件点表中（`by_addr`），不写未采集的任意地址。
- 写后校验**失败路径无 e2e**：simulator 没有「接受写但读回撒谎」模式，无法确定性构造；
  成功路径由 e2e（默认 `verify_write=true`）覆盖，错误分类与取值转换由单测覆盖。
- 证据：`melsec_write_lands_on_simulator_and_acks` / `melsec_write_unmapped_reports_end_code` /
  `melsec_iqr_profile_reads_and_writes` 全绿；e2e 合计 **6/6**，melsec 单测 **32**。
> **本节按 §4.1（2026-12-12 修订）重写**：原文把 simulator 当作"mock 之后的互操作复核"，
> 并写了"测试直接通过不算违规"——在"e2e 必须真实且全绿"的要求下该定位已作废：
> simulator 是**主对端**，写生效只能靠对端 REST 读回证明，这是 mock 给不了的证据。
> 读路径的 simulator 用例已在 T2 落地（3 例全绿），本任务只做**写**与 **4E**。

---


### T4：`finsClient` — 帧层与自建传输（单测驱动，纯函数优先）

**Files**
- Create: `src/plugin/builtin/fins_client/{mod.rs,address.rs,link.rs}`
- Modify: `Cargo.toml`（`fins = ["dep:omron-fins"]`）、`src/plugin/builtin/mod.rs`

**Step 1 — RED：地址解析**

```rust
#[test]
fn parse_fins_addr_word_bit_f32() {
    assert_eq!(parse("fins:DM:100:u16").unwrap(), Spec{area:DM, word:100, bit:None, kind:U16});
    assert_eq!(parse("fins:DM:110:f32").unwrap().kind, F32);
    assert_eq!(parse("fins:CIO:0.5:bool").unwrap(), Spec{area:CIO, word:0, bit:Some(5), kind:Bool});
}

#[test]
fn parse_fins_addr_rejects_dm_bit_and_bad_bit() {
    // DM 是字专用区（库约束）：位访问必须在装配期拒绝，不能留给运行期每拍失败
    assert!(parse("fins:DM:3.1:bool").is_err());
    assert!(parse("fins:CIO:0.16:bool").is_err(), "bit 必须 0..=15");
    assert!(parse("fins:XX:0:u16").is_err());
}
```

Run: `cargo test -j 2 --no-default-features --features "lua,fins" --lib fins_client` → 先编译红（模块不存在），建空模块后断言红。

**Step 2 — GREEN**：实现 `address.rs`。

**Step 3 — RED：FINS/TCP 分帧（§4.13.6 强制：半帧/粘包/超长）**

```rust
#[test]
fn tcp_codec_roundtrip() {
    let f = tcp_frame(CMD_DATA, &[0x80, 0x00, 0x02]);
    assert_eq!(&f[..4], b"FINS");
    assert_eq!(u32::from_be_bytes(f[4..8].try_into().unwrap()), 8 + 3);
}

#[test]
fn tcp_decoder_handles_partial_frame() {
    let mut d = TcpDecoder::new();
    let f = tcp_frame(CMD_DATA, &[1,2,3,4]);
    assert_eq!(d.push(&f[..5]), None, "半帧不出包");
    assert_eq!(d.push(&f[5..]), Some(vec![1,2,3,4]));
}

#[test]
fn tcp_decoder_handles_coalesced_frames() {
    // 两帧粘在一个读里 → 必须出两个包（规范 §4.13.3：不得假设一次 recv 一帧）
    let mut d = TcpDecoder::new();
    let mut buf = tcp_frame(CMD_DATA, &[1]); buf.extend(tcp_frame(CMD_DATA, &[2]));
    assert_eq!(d.push(&buf), Some(vec![1]));
    assert_eq!(d.pop(), Some(vec![2]));
}

#[test]
fn tcp_decoder_rejects_oversized_length() {
    // 长度字段是对端可控的：声明超大长度不得导致预分配（防内存放大）
    let mut d = TcpDecoder::new();
    let mut f = b"FINS".to_vec(); f.extend(0xFFFF_FFFFu32.to_be_bytes());
    assert!(d.push(&f).is_err());
}
```

**Step 4 — GREEN**：实现 `link.rs` 的 `TcpDecoder`（带 `MAX_FRAME` 上限）与 `tcp_frame` 编码。

**Step 5 — RED：值映射**

```rust
#[test]
fn words_to_value_word_order() {
    assert_eq!(words_to_value(&[0x1234, 0x5678], U32, LowHigh), json!(0x5678_1234));
    assert_eq!(words_to_value(&[0x1234, 0x5678], U32, HighLow), json!(0x1234_5678));
    // f32 1.5 = 0x3FC00000
    assert_eq!(words_to_value(&[0x0000, 0x3FC0], F32, LowHigh), json!(1.5));
}
```

**Step 6 — GREEN**：实现值映射（`u32` → `SampleValue::UInt`，C-6）。

**实施记录（2026-12-12）— 已验证**
- `address.rs`：`fins:{area}:{word}[.{bit}]:{type}`（前缀可省）；DM 位访问、bit 号 >15、
  bool 缺 bit、带 bit 配非 bool、未知区/类型、word 超 u16 全部装配期拒绝。
- `link.rs`：`tcp_frame`（`"FINS"+len+cmd+error`）与增量 `TcpDecoder`——半帧等待、
  粘包排队、`MAX_FRAME=1MiB`（对端可控长度不预分配）、bad magic 拒绝；`words_to_value`
  支持 u16/i16/u32/i32/f32 双档字序（`LowHigh` 缺省）。
- 解码器返回 `TcpFrame{command,error,body}`（比计划片段多 command/error 两个字段）——
  T5 握手必须校验 command 0/1 与 error，只回 body 不够。
- 证据：`cargo test --lib --no-default-features --features "lua,fins" fins_client` →
  **8 passed**；RED 时 7 例失败（1 例“非法输入必拒绝”对空桩天然通过，属预期）。

---

### T5：`finsClient` — 读写到 rtdata（simulator 主对端 + 字节级边界单测）

**Files**
- Modify: 计划新增 `src/plugin/builtin/fins_client/mod.rs`（`Source` impl + `inventory`）
- Create: 计划新增 `tests/fins_client_sim_e2e.rs`（UDP 与 TCP 两个 transport 档）
- Modify: 计划新增 `src/plugin/builtin/fins_client/link.rs`（分帧/配对边界的单测落在此模块内）

> **2026-12-12 修订**：原文用「mock UDP/TCP server」做主对端，已按 §4.1 取消。
> FINS 的协议真相以 simulator 为准；**只有 simulator 产生不了的输入**
> （半帧 / 粘包 / 错 sid / 超长长度）留在单测层用字节序列直接喂解码器。

**Step 1 — RED**：`fins_udp_read_roundtrip_to_rtdata`（simulator FINS/UDP 档）。
**预期失败**：`source plugin not found: finsClient`。
**Step 2 — GREEN**：`Source::run` + 自建 tokio UDP 传输 + 注册。

**Step 3 — RED**：`fins_tcp_read_roundtrip_to_rtdata`（simulator FINS/TCP 档）。
预期失败于 TCP transport 未实现（含 node-address 握手）。
**Step 4 — GREEN**：`FinsLink::Tcp`（握手 L-11 + `TcpDecoder`）。

**Step 5 — RED**：写与回执——双契约（HMI tag/value + 原生 address/value）各一次，
写 simulator **已映射**的 DM 点，断言回执 Ok **且** 经 simulator REST 读回新值；
再写**未映射**地址，断言回执 `Err` 且文本含 `11:03`。
**Step 6 — GREEN**：`handle_write`。

**Step 7 — 边界（单测层，非 e2e）**
- 越界地址 → `Null`（L-9，simulator 可注入，e2e 覆盖）
- 半帧 / 粘包 / 超长长度 → `TcpDecoder` 字节级单测（T4 Step 3 已建，本步补 e2e 断不了的路径）
- **sid 配对**：simulator 不会回错 sid → 在单测层直接构造错 sid 字节，断言本次读判失败
  而不是取到错值（串数据的后果比失败更严重）

Run: `SIMULATOR_BIN=… cargo test -j 2 --no-default-features --features "lua,fins"
--test fins_client_sim_e2e` → 全绿（两 transport × 读写 × 坏值）。

**实施记录（2026-12-12）— 已验证**
- 自建传输：`FinsLink::Udp`（connect + 一问一答）与 `FinsLink::Tcp`（node-address 握手
  command `0x0000` → 响应 `0x0001`，body 8 字节 = client node + server node；数据帧
  command `0x0002`；后续命令的目的 node 与源 node 都以握手返回值为准——`src_node=0`
  时对端分配 `0xFE`，只取 server node 会让源地址不一致）。
- 读段规划：位点各自一条 `ReadBitCommand`；字点按区排序合并（空洞 ≤16 字），单段
  上限库常量 `MAX_WORDS_PER_COMMAND=700`；dword/f32 占两字。
- 写：双契约（tag/address 均须命中启动期索引）+ 严格类型转换 + `word_order` 拆分；
  `address` 可省略类型（按点表反查），声明了类型必须一致。
- 错误分类：`FinsResponse::check_sid` 失败与响应解析失败归连接类（**丢弃响应防串包**）；
  `PlcError` 归业务类（链路保留），错误文本显式格式化为 `end code 11:03`（crate 原生
  Display 是 `0x11:0x03`，不满足断言也不利于现场检索）。
- 与原计划的差异：`TcpDecoder` 在每次读帧前先 `pop()` 已解出的粘包帧（否则残留帧会错位）。
- 证据：e2e **4/4**（UDP 读 / TCP 读 / 双契约写 + REST 回读 + 11:03 / 越界读 Null 且
  `point_bad_count>0`）；fins 单测 **23**；双插件同开 lib **692 passed**。

---

### T6：`finsClient` — 字序双档、越界 extent 与停机收尾

> **定位调整（2026-12-12）**：T5 已把 simulator 作为主对端（读写与回执都在 T5），
> 本任务不再重复「simulator 真对端」，只做 T5 没覆盖的三档。编号保持不变以免
> T7 之后大面积重排。

**Files**
- Modify: 计划新增 `tests/fins_client_sim_e2e.rs`（追加用例）
- Modify: 计划新增 `src/plugin/builtin/fins_client/mod.rs`（停机收尾）

**Step 1 — RED：字序双档**
同一 simulator，实例分别配 word_order 的 low_high（默认）与 high_low 两档，
读同一个 f32/u32 点：断言两档取回的值都与 simulator 侧写入值一致（对端按该档编码）。
这一档专门防「插件硬编码一种字序」——探针阶段只验过默认档。

**Step 2 — RED：越界 extent 投 Null（L-9）**
读 simulator 未映射的 DM 地址：断言该点不落 rtdata、邻居点照常出数、
停实例后 stat 的 point_bad_count 大于 0（反假绿手法同 T2 Step 4）。

**Step 3 — RED：停机不泄漏**
mgr.stop() 后断言三点：一是 3s 内返回（规范 C-2）；二是停止后不再有新的 rtdata
写入；三是 TCP 档下 simulator 侧连接数归零。

**Step 4 — GREEN**：停机路径用 timeout(1s) 关 socket；UDP 无连接则断言停止后
rtdata 不再前进。

> **探针已手动跑通的部分**（PROBE_DONE fins-async-codec-reuse 与
> PROBE_DONE fins-tcp-sansio）在本任务固化为自动化用例——探针不是测试，
> 只有进 cargo test 才算覆盖。

**实施记录（2026-12-12）— 已验证**
- 字序双档：同一份 simulator 点表分别以 `low_high` / `high_low` 启动，插件配同档，
  读 f32(1.5) 与 u32(0x12345678) 均正确——若插件硬编码任一档必有一例失败。
  `word_order` 在 T5 已实现，本任务用例首跑即绿（**未构造假红**；这两例的价值是锁定
  回归面，而不是驱动新代码）。
- Step 2（越界 extent 投 Null）已由 T5 的 `fins_unmapped_read_is_null_others_keep_flowing`
  覆盖（DM300 不落 rtdata、邻居照常、`point_bad_count>0`），本任务不重复建例。
- 停机：`run` 退出路径改为 `timeout(1s, FinsLink::shutdown())`（TCP 发 FIN，UDP 直接 drop）。
  e2e 断言三点：`mgr.stop` 3s 内返回；对端 `/proc/net/tcp` 中该端口 ESTABLISHED 归零；
  停机后 rtdata 时间戳不再前进（TCP/UDP 各一例）。
- 证据：e2e **8/8**（2 字序 + 2 停机 + T5 的 4 条），lib **660 passed**。

---


### T7：`dlmsClient` — wrapper 分帧 + 关联状态机（单测驱动）

**Files**
- Create: `src/plugin/builtin/dlms_client/{mod.rs,address.rs,link.rs}`
- Modify: `Cargo.toml`（`dlms = ["dep:dlms-cosem-kit"]`）、`src/plugin/builtin/mod.rs`

**Step 1 — RED：OBIS 地址解析**

```rust
#[test]
fn parse_dlms_addr() {
    let a = parse("3:1-0:1.8.0*255:2").unwrap();
    assert_eq!(a.class_id, 3); assert_eq!(a.attr, 2);
    assert_eq!(a.obis, Obis::new(1,0,1,8,0,255));
    assert_eq!(parse("1:0-0:96.3.10*255:2").unwrap().class_id, 1);
}

#[test]
fn parse_dlms_addr_rejects_malformed() {
    assert!(parse("3:1.8.0:2").is_err(), "OBIS 六段缺一不可");
    assert!(parse("3:1-0:1.8.0*255:0").is_err(), "attr 必须 1..=9");
}
```

**Step 2 — GREEN**：`address.rs`（OBIS 解析用库的 `Obis` 构造 + 自己做 `a-b:c.d.e*f` 切分）。

**Step 3 — RED：wrapper 编解码（半帧/粘包/超长/错端口）**

```rust
#[test]
fn wrap_roundtrip_header() {
    let w = wrap(&[0xC0,0x01,0x81]).unwrap();
    assert_eq!(&w[..2], &0x0010u16.to_be_bytes(), "source = client SAP");
    assert_eq!(&w[2..4], &0x0001u16.to_be_bytes(), "dest = server SAP");
    assert_eq!(&w[4..6], &0x0003u16.to_be_bytes(), "length");
}

#[test]
fn recv_splits_and_rejects_wrong_ports() {
    // 粘包两帧 → 两个 APDU；端口不匹配的帧（非 server→client 方向）被拒
}
```

> 分帧直接复用库的 `StreamReassembler`（已验证：`next_pdu` 返回 `None` 表示数据不足），
> 本测试的意义是**钉住我们对库行为的依赖**：若库升级改了语义，测试先红。

**Step 4 — GREEN**：`link.rs`（`wrap` + 基于 `StreamReassembler` 的 `recv_apdu`）。

**实施记录（2026-12-12）— 已验证**
- 计划片段里的 wrapper 断言少了 version 字段（写成 `w[..2]=source`）。实际 8 字节头是
  `version(2) + source(2) + destination(2) + length(2)`（库与 simulator 同构），测试已按
  真实布局断言：`[0..2]=0x0001`、`[2..4]=0x0010`、`[4..6]=0x0001`、`[6..8]=len`。
- OBIS 解析**不复用**库的 `Obis::parse` 简写（`1.8.0` 会被库接受），点表强制六段规范形
  `a-b:c.d.e*f`；attr 限 1..=9，class_id 不得为 0。
- `DlmsDecoder` 用 `StreamReassembler::with_peer(SERVER_SAP, CLIENT_SAP)`：反方向帧在
  8 字节头上即拒绝（测试初版用 client→server 帧驱动，正好被拒——证明端口过滤生效）。
- 关联状态机 `AssocState`：`Disconnected → Associating → Associated/Failed`；
  `Established` 成功，`HlsReplyRequired`/`Rejected`/`Exception` 全部 Failed + Err
  （首版不支持 HLS）。
- 证据：`cargo test --lib --no-default-features --features "lua,dlms" dlms_client` →
  **6 passed**；RED 时 5 例失败（1 例非法输入测试对空桩天然通过）。

---

### T8：`dlmsClient` — 关联 / with-list 批量读 / 写 / 重关联（simulator 单对端）

**Files**
- Create: 计划新增 `tests/dlms_client_sim_e2e.rs`
- Modify: 计划新增 `src/plugin/builtin/dlms_client/mod.rs`（`Source` impl + `inventory`）

> **2026-12-12 修订**：原文的 mock 档全部取消——阶段 0 探针已在 simulator 上验证过
> 这三条路径需要的**全部**对端行为，mock 是多余的：
> with-list 返回 `DataList{count:3}` 且**含一个 `DataError(0x04)`**（不存在的 OBIS，
> 不影响其余点）；未声明 `access: read_write` 的点 SET → `ReadWriteDenied`；
> 进程可杀可重启（重关联）。

**Step 1 — RED**：`dlms_with_list_read_to_rtdata`
simulator 配 3 个对象（energy/power 可读 + 插件侧再配一个**未定义**的 OBIS）。
断言：两点值正确落 rtdata，第三点不落（`Null`）且 stat `point_bad_count > 0`。
**预期失败**：`source plugin not found: dlmsClient`。
**Step 2 — GREEN**：`Source::run`（关联 → with-list 按 `batch_size` 分批 → `DataList`
逐项映射 → 投递）。

**Step 3 — RED**：`dlms_write_denied_yields_422`
写一个 simulator 侧**只读**（未声明 `access: read_write`）的对象。
断言回执 `Err` 且文本含拒绝原因；对照写一个 `read_write` 对象 → 回执 Ok
且经 simulator REST 读回新值。
**Step 4 — GREEN**：`set_request` + 回执（拒绝归**业务**失败，不重连）。

**Step 5 — RED**：`dlms_reassociates_after_drop`
出数后 `sim.kill()` → 重启同端口 → 断言 rtdata 时间戳继续前进
（插件必须重新 `associate_request`，不能假设 TCP 连着就还能读写）。
**Step 6 — GREEN**：`AssociationStep` 非 `Established`、或 IO/超时错误 → 置未关联 →
下拍重连重关联。

**Step 7 — 边界（单测层）**：`Block`（GBT 分块响应）simulator 无 ProfileGeneric
对象、造不出来 → 在单测层用字节输入断言首版行为 = 该点 `Null` +
`unsupported_block_count` 计数，并登记为**未覆盖**（§六）。

Run: `SIMULATOR_BIN=… cargo test -j 2 --no-default-features --features "lua,dlms"
--test dlms_client_sim_e2e` → 全绿。

**实施记录（2026-12-12）— 已验证**
- 传输/会话：自建 tokio TCP + `ClientSession<RustCryptoProvider<OsRandom>, 1024>`；
  `associate_request` → AARE → `AssocState`；IO/超时/会话未关联 → 丢弃链接，下拍重连重关联。
- 读：`batch_size`（1..=64，缺省 32）分批 `get_request_with_list`；`DataList` 逐项映射，
  单点 `DataError`（如未定义 OBIS 0x04）只坏该点，不影响同批其它点。
- 写：HMI tag / 原生 address 双契约；`r#type` 决定 A-XDR `Data` 变体（u16→LongUnsigned、
  u32→DoubleLongUnsigned、i32→DoubleLong、f32→Float32、bool→Boolean）；字符串写首版拒绝。
  对端 `ReadWriteDenied` 归业务失败（回执 422，不重连）。
- 安全转换口径：安全加宽允许（u16→u32），有损/越界/负数→无符号一律 `Null`。
- Step 7（Block）：with-list 请求正常不会产生 GBT Block；若对端异常返回，
  本批标 Null + `unsupported_block_count`（simulator 无 ProfileGeneric，**未自动覆盖**）。
- **TDD 诚实说明**：T8 的 `mod.rs` 与 e2e 测试同批落地，**未观察到**计划预期的
  `source plugin not found: dlmsClient` 红；首跑即绿。协议路径由 simulator 真对端证明，
  但这一段不属于“先红后绿”。
- 证据：e2e **3/3**（with-list 读 + 坏点 / 写成功 + 只读拒绝 / 杀对端后重关联）；
  dlms 单测 **13**；四插件同开 lib **705 passed**。

---

### T9：`iec104Client` — ASDU 构造与解析（纯函数，字节级单测）

**Files**
- Create: `src/plugin/builtin/iec104_client/{mod.rs,asdu.rs,points.rs}`
- Modify: `Cargo.toml`（`iec104 = ["dep:iec104"]`）、`src/plugin/builtin/mod.rs`

**Step 1 — RED：总召 ASDU 字节布局（L-4：结构体直构，且须与 simulator 的解析互证）**

```rust
#[test]
fn interrogation_asdu_wire_layout() {
    let a = interrogation_asdu(1 /*ca*/);
    let mut buf = Vec::new(); a.to_bytes(&mut buf).unwrap();
    assert_eq!(buf, vec![100, 0x01, 0x06, 0x00, 0x01, 0x00, 20], "type=100 VSQ=1 COT=6 OA=0 CA=1(LE) QOI=20");
}

#[test]
fn setpoint_asdu_wire_layout() {
    // C_SE_NC_1(50) + IOA=5(3B LE) + QOS(1B) + f32 LE
    let mut buf = Vec::new(); setpoint_asdu(1, 5, 12.5).to_bytes(&mut buf).unwrap();
    assert_eq!(buf, vec![50, 0x01, 0x06, 0x00, 0x01, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0x41]);
}
```

**预期失败**：编译红（函数不存在）。**注意**：`Asdu` 没有 `to_bytes` 的直接等价物时，用
`iec104` 的 `Asdu::to_bytes(&self, &mut Vec<u8>)`（`asdu.rs:93`，pub）。

**Step 2 — GREEN**：`asdu.rs`（`interrogation_asdu` / `setpoint_asdu` / `single_command_asdu`）。
**字节布局的权威性**：这些期望值在 T11 由 simulator 真对端验证（它接受我们发的总召 ⇔ 布局正确）。

**Step 3 — RED：入站 ASDU → 点更新**

```rust
#[test]
fn decode_single_point_update() {
    // M_SP_NA_1(1) VSQ=1 COT=3(自发) OA=0 CA=1 IOA=7(LE) SIQ=0x01
    let raw = [1u8, 0x01, 0x03, 0x00, 0x01, 0x00, 0x07, 0x00, 0x00, 0x01];
    let asdu = Asdu::parse(&raw).unwrap();
    let ups = to_updates(&asdu).unwrap();
    assert_eq!(ups, vec![PointUpdate{ca:1, ioa:7, tid:M_SP_NA_1, value:json!(true), cot:Spontaneous}]);
}

#[test]
fn decode_measured_value_f32_update() {
    // M_ME_NC_1(13) IOA=100 value=1234.0(LE) QDS=0
    // 断言 value == json!(1234.0) 且 tid == M_ME_NC_1
}

#[test]
fn decode_ignores_unsupported_types_without_panicking() {
    // M_ME_NA_1(9) 首版若不支持 → to_updates 返回空（不 panic）
}

#[test]
fn activation_con_is_recognized() {
    // COT=7 + negative=false + type=C_SC_NA_1(45) → CommandAck{ioa, ok:true}
    // COT=7 + negative=true  → CommandAck{ioa, ok:false}
}
```

> **入站解析可用 `Asdu::parse`**：数据点 ASDU 有 IOA，长度自洽（L-4 只坑系统命令）。

**Step 4 — GREEN**：`points.rs`（`to_updates`：按 `type_id` 分派 `InformationObjects::MSpNa1/MMeNc1/…`）。

**Step 5 — RED：点表地址与匹配键**

```rust
#[test]
fn parse_point_addr_and_build_key() {
    let p = parse("iec104:1:100:nc").unwrap();
    assert_eq!(p.key(), (1, 100, TypeId::M_ME_NC_1));
    let p2 = parse("iec104:1:7:sp").unwrap();
    assert_eq!(p2.key().2, TypeId::M_SP_NA_1);
}

#[test]
fn parse_point_addr_rejects_unknown_type() {
    assert!(parse("iec104:1:100:zz").is_err());
    assert!(parse("iec104:1:100").is_err(), "缺类型段");
}
```

**Step 6 — GREEN**：`points.rs` 的 `parse` + `key`。

**实施记录（2026-12-12）— 已验证**
- 计划片段有两处与真实线格式不符，已按库/协议修正：
  1. 总召 ASDU 实际是 **10 字节**（`IOA=0` 三字节在 QOI 之前），片段写成 7 字节；
  2. `interrogation_asdu` 初版误用 `Cot::InterrogationGeneral(20)`（那是 QOI 值），
     RED 直接抓到（COT 字节 20≠6），改为 `Cot::Activation(6)`。
- 库的导入路径与直觉不同：`Qoi`/`Sco`/`Qu` 在 `types::commands`，
  `Spi`/`SelectExecute` 在 `types::information_elements`，`Qos` 在 `types::quality_descriptors`。
- `to_updates` 首版支持 `M_SP_NA_1`（bool）与 `M_ME_NC_1`（f32），以及
  `C_SC_NA_1`/`C_SE_NC_1` 的 COT=7 确认（negative → ok=false）；其它类型返回空，不 panic。
- 点表严格 3 段 `iec104:{ca}:{ioa}:{type}`，ioa 限 3 字节，type ∈ sp/dp/st/na/nb/nc。
- 证据：RED **5 failed**（含 COT 错误与两处 TODO）；GREEN **10 passed**；lib **647 passed**。

---

### T10：`iec104Client` — 回调桥接与生命周期（重点：L-1/L-2/L-3）

**Files**
- Modify: 计划新增 `src/plugin/builtin/iec104_client/mod.rs`（`Bridge` + `Source` impl）

**Step 1 — RED：回调不得阻塞接收循环（L-1）**

```rust
#[tokio::test]
async fn bridge_callback_returns_promptly_even_when_consumer_is_slow() {
    let (tx, rx) = mpsc::channel::<PointUpdate>(4);
    let bridge = Bridge::new(tx, /*dropped=*/Default::default());
    // 不消费 rx（模拟主 task 卡住）→ 填满队列后继续推
    let t0 = Instant::now();
    for i in 0..100 { bridge.on_asdu(raw_single_point(i)).await; }
    assert!(t0.elapsed() < Duration::from_millis(50), "回调必须 try_send 立即返回，不得 await 阻塞");
    assert!(bridge.dropped() > 0, "队满必须计数丢弃，而非静默");
}
```

**预期失败**：若实现里用了 `tx.send(..).await`，此测试会因通道满而**挂起到测试超时**——
这正是要防的缺陷。先写一个用 `send().await` 的存根来**看到它失败**，再改为 `try_send`。

**Step 2 — GREEN**：`Bridge::on_asdu` 用 `try_send`，满则 `dropped.fetch_add(1)`。

**Step 3 — RED：停机后无残留回调（L-2）**

```rust
#[tokio::test]
async fn stop_leaves_no_lingering_callbacks() {
    let Some(_sim) = spawn_simulator("iec104lc", CONTINUOUS_PUSH_CONFIG, 24104) else { return };
    let env = setup(/* 持续上送的 simulator */).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let before = env.bridge.hits();
    let t0 = Instant::now();
    env.mgr.stop("i104").await;               // 内部 3s 超时
    let stop_took = t0.elapsed();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(env.bridge.hits(), before, "stop 后不得再有回调（库无 Drop，必须显式 stop_receiving）");
    assert!(stop_took < Duration::from_secs(3), "停机须在框架 3s 超时内完成");
}
```

**预期失败**（存根直接 drop `Client` 时）：`hits` 在 stop 后继续增长——与探针实测一致（5→22）。

**Step 4 — GREEN**：停机路径 `stop_receiving()` → `timeout(2s)` 等 `stopped` 信号（`watch`/`Notify`）→ drop。

Run: `SIMULATOR_BIN=… cargo test -j 2 --no-default-features --features "lua,iec104" --lib iec104_client` + `--test iec104_client_sim_e2e stop_leaves` → 全绿。

**实施记录（2026-12-12）— 已验证**
- L-1 RED 是**真实观察到的**：`Bridge::on_asdu` 先用 `send().await`，队列容量 4、消费者不读，
  500ms 超时断言直接 `Elapsed`；改为 `try_send` 后通过，队满计入 `dropped`。
- L-2：库无 `Drop`，停机路径固定为 `stop_receiving()` → `timeout(2s)` 等
  `on_connection_stopped` → `drop(client)`。e2e 用真 simulator + 库 `Client` 直接验证：
  stop 后回调计数稳定不增长。
- 实测发现 stop 调用与接收循环之间存在 **1 帧在途回调**（17→18）：测试改为等
  `stopped` 后再 settle 300ms，断言 stop 期间增长 ≤2、此后严格不再增长。原计划
  「before 严格等于 after」是竞态写法，已按事实修正。
- T10 e2e 直接驱动库 `Client` + 本地计数回调（`Bridge` 是 crate 私有）；插件
  `Source::run` 使用同一停止序列，`mgr.stop` 的 3s 上限由 T11 e2e 覆盖。
- 证据：RED `Elapsed(())`；GREEN lib `13 passed`；e2e `1 passed`（3.46s）；lib 全量
  **650 passed**。

---

### T11：`iec104Client` — 读到 rtdata + 写回执（simulator 对端 + 回执状态机单测）

**Files**
- Create: 计划新增 `tests/iec104_client_sim_e2e.rs`
- Modify: 计划新增 `src/plugin/builtin/iec104_client/mod.rs`（`Source` impl + `inventory`）
- Test: 计划新增 `src/plugin/builtin/iec104_client/write.rs` 内嵌单测（回执配对状态机）

> **2026-12-12 修订（§4.1 的唯一切外情形，理由写清）**：
> simulator 的 104 从站在命令方向只做负确认（`simulator/src/iec104/server.rs:774`），
> 所以「对端回正向 ActCon、回执 Ok」这条路径在真对端上不可达。
>
> 处理原则：**不为此手写假 104 从站**。§4.1 反对的是协议 mock——自己写一个假对端
> 与自己的实现互测，双方同源，规范读错也照样绿。而「正向 ActCon 如何影响回执」是
> 插件**自己的状态机行为**，应在单测层用输入直接驱动（喂一个已确认的 ack），
> 不需要假装是从站。前者排除，后者正当且必要。

**Step 1 — RED**：`iec104_gi_and_spontaneous_to_rtdata`
启动后插件自发总召（C_IC 由 `Asdu` 结构体直构，L-4），simulator 回 COT=20 全量点；
随后周期变化上送 COT=3。断言 rtdata 三点值正确且随上送更新。
**预期失败**：`source plugin not found: iec104Client`。

**Step 2 — GREEN**：`Source::run`（`Client::connect` + `start_receiving` +
`on_connection_started` 触发总召 + 队列消费投递）+ `inventory` 注册。

**Step 3 — RED（真对端，按真实行为断言）**：`iec104_write_negative_confirmation_yields_err`
对 simulator 发单点遥控，对端回 ActCon 且 negative=true。
断言回执为 Err 且文本能定位（IOA 与「负确认」）。
**不得**为了让用例变绿而断言成功——负确认就是失败。

**Step 4 — GREEN**：`handle_write` 发出命令后等 `CommandAck`（按 ioa + 类型配对，
带超时），据 positive/negative 回报。

**Step 5 — 回执状态机（单测层，非 e2e）**
在 `write.rs` 内用输入驱动，覆盖 simulator 造不出的分支：
- 喂 positive 的 ActivationConfirmation → 回执 Ok
- 不喂任何 ack → 窗口内超时 → 回执 Err，文本含 no activation confirmation；
  且**不**触发重连（对端在线，只是没确认）

**Step 6 — RED**：`iec104_reconnects_and_resyncs_by_gi`
出数后 sim.kill() → 重启同端口 → 断言恢复后先有一次总召（L-5）且点值恢复、
rtdata 时间戳继续前进。

**Step 7 — GREEN**：`on_connection_started` 触发总召（库自管重连，插件不另起）。

**Step 8 — 未覆盖登记**：正向 ActCon 的**对端语义**（真机是否真执行）单测证不到，
写进 §六「真机未验」。

Run: `SIMULATOR_BIN=… cargo test -j 2 --no-default-features --features "lua,iec104"`
`--test iec104_client_sim_e2e` → 全绿；单测档同命令去 --test 加 --lib。

**实施记录（2026-12-12）— 已验证**
- 总召：`on_connection_started` → `started` watch → 主 task 发 C_IC（`Asdu` 直构）；
  重连后每次 started 都重发总召（L-5）。另支持 `gi_interval_secs` 周期总召。
- 读投递：`PointIndex` 以 `(ca, ioa, type_id)` 索引点表；事件按设备聚合后立即投 Sample
  （不等 tick）；支持 sp/dp/st/na/nb/nc 六类入站；未映射点计入 `unknown_updates`。
- 写：sp → C_SC_NA_1（bool）、nc → C_SE_NC_1（f32）；`write::wait_ack` 按 (ca, ioa)
  等待 COT=7，正向 → Ok、负向 → Err（422，不重连）、超时 → Err 含
  `no activation confirmation`（不重连）。
- 回执状态机单测覆盖 simulator 造不出的正向确认分支（不写假 104 从站）。
- **TDD 诚实说明**：T11 的 e2e 在实现完成后才首次运行，**未观察到**
  `source plugin not found: iec104Client` 红；GI/负确认/重关联三例首跑即绿。T9/T10 的
  RED 是真实观察到的；T11 这一段不属于“先红后绿”。
- 证据：e2e **4/4**（含 T10 停机；GI 读只在实机 5.13s 完成）；iec104 单测 **20**；
  lib **657 passed**；四插件同开 **725 passed**。

---


### T12：不阻塞 worker 断言（规范 §4.13.6）

**Files**: Create 计划新增 `tests/plugin_nonblocking_probe.rs`

对四个插件各一例：同一 runtime 内起 50ms 周期心跳 task，插件满负荷采集 3s，
断言心跳最大间隔 < 200ms。**四插件都是 async/拆层路线，此测试预期直接通过**——
它的价值是**回归防护**：若日后有人把某个调用改成阻塞的，此测试先红。
（RED 形态：临时在某个插件里塞 `std::thread::sleep(200ms)` 验证测试确实会红，再移除。）

**实施记录（2026-12-12）— 已验证**
- `tests/plugin_nonblocking_probe.rs`：四插件各一例；每例 `worker_threads = 1` + 50ms 心跳，
  等该插件真的出数后再观测 3s；阈值 `<200ms`。
- 实测最大间隔：melsec 51.4ms / fins 51.6ms / dlms 53.0ms / iec104 52.0ms（并行跑，
  四个独立单 worker runtime）。
- RED 验证：临时在 melsec tick 塞 `std::thread::sleep(300ms)`（比计划写的 200ms 更大，
  避免阈值边界歧义）→ 心跳最大间隔 **348.6ms**，用例失败；移除后复跑 4/4 绿。
- 注：`worker_threads=1` 是探针灵敏度的关键——多 worker 下单个 worker 被阻塞时心跳
  仍可在另一 worker 运行，测试会假绿。

---

### T13：收尾

1. `README.md` 插件清单 + 里程碑；`AGENTS.md` 模块表与验证规则；`docs/README.md` 索引；
   `docs/guides/plugin-development-guide.md` §2.3 现状清单加 4 行、§1.2 Source 列表、
   §4.6 写命令一节已于 2026-12-12 按 C-4/C-5 更新（回执 + 双契约）
2. `justfile`：`check-s7-eip` 旁新增 `check-protocols`
   （`cargo test --no-default-features --features "lua,proto-extra"`，**不含 history**）；
   CI `ci.yml` 的全开/默认/测试 feature 列表加 `proto-extra`（仍不含 `history`）
3. 质量门（**插件期不启用 history/chronix**）：
   - `cargo fmt --all --check`
   - `python3 scripts/check_docs.py`
   - `cargo clippy -j 2 --all-targets --no-default-features --features "lua,proto-extra" -- -D warnings`
     ＋ CI 同款默认档 `cargo clippy -j 2 --all-targets -- -D warnings` 与最小裁剪档
   - `cargo test -j 2 --all-targets --no-default-features --features "lua,proto-extra"`
   - `cargo doc -j 2 --no-deps --no-default-features --features "lua,proto-extra"`
     （**不加** `RUSTFLAGS=-D warnings`：会连带 `../lux` 的 deprecated 告警变错，见指南 §10）
   - 需覆盖现役协议时用 CI 同款显式列表（**不含 history**）：
     `"lua,lua-http,opcua,modbus,s7,eip,transform,proto-extra"`
4. 运行时自检：默认构建下 `GET /api/v1/plugins` 不含新插件且建实例报 `plugin not found`；
   带 feature 构建下含
5. simulator 真对端全套：`SIMULATOR_BIN=… cargo test -j 2 --no-default-features
   --features "lua,proto-extra" --test iec104_client_sim_e2e --test melsec_client_sim_e2e
   --test dlms_client_sim_e2e --test fins_client_sim_e2e`

**实施记录（2026-12-12）— 已验证**
- README：插件清单加四协议、feature 段说明独立开关 + `proto-extra`、里程碑新增 M12；v2 路线删去已落地的 104。
- AGENTS：builtin 计数 11→15；验证规则加 `just check-protocols`、四插件 feature 面（禁用
  `--all-features`，避免拉入 history/chronix）、simulator e2e 命令；新增插件流程补
  `builtin/mod.rs` feature 门控与 `model/migrate.rs` `ADDR_VALUE_APPS` 登记要求。
- 指南：§1.2 L1 协议示例、§2.3 现状清单 10→14 行、§3.1 目录树同步。
- justfile：`check` 加入 `check-protocols`；新 recipe 为
  `cargo test --no-default-features --features "lua,proto-extra"`（dry-run 已验证）。
- CI：clippy/test/doc 显式 feature 列表加 `proto-extra`；minimal job 增加
  `proto-extra` lib 测试步骤；YAML 解析通过。
- 质量门：fmt / docs / clippy 三档（proto-extra、默认、lua-only）/ all-targets 测试
  （61 个测试 binary，四协议 e2e 21 例 + 探针 4 例）/ doc（0 error；修复 1 条新增私有链接告警）。
- 运行时自检（临时端口 24250-24253，独立 data_dir）：
  - 默认档 `/api/v1/plugins` = dataSim/luaClient/luaTransform/selfMonitor/sidecarClient/modbusClient/opcuaClient；
    `startinst` melsecClient → `config error: source plugin not found: melsecClient`
  - `lua,proto-extra` 档 sources 含 iec104Client/melsecClient/dlmsClient/finsClient；`startinst` → `{"status":"ok"}`
- simulator 四协议 e2e 汇总（命令矩阵 + 六类型矩阵补齐后）：6+10+9+8 = **33 passed; 0 failed**。
- 说明：计划状态改为 `implemented` 指任务全部执行完毕；主体实现提交 `35fcce3`，MELSEC/FINS 六类型矩阵测试随本文档提交。

---

## 六、风险与未覆盖

| 风险 | 应对 |
|---|---|
| **`iec104` 库的生命周期缺陷**（L-2：无 Drop、drop 后任务常驻） | T10 用显式 stop 路径规避并加回归测试；若上游修复则简化。**不修改上游库**（遵循上游库缺陷处置策略：先插件侧规避） |
| `iec104` 回调内阻塞会卡死接收循环（L-1） | T10 的 50ms 断言把这条约束固化成测试 |
| `iec104` 写回执能证到「对端正向 ActCon + 值生效」，证不到真实综自/RTU 的 SBO 语义 | simulator 自 T15 起按 `access: read_write` 执行命令并回正向确认（`../simulator/tests/integration_iec104_control.rs` 锁定）；**真实对端的 select 语义/`Qu` 解释 → 真机未验**；`dp` 双点命令自 T16 起已接线 + e2e |
| MELSEC/FINS 批量读受对端 extent 限制（L-9） | 按点表分批；越界作为坏值用例 |
| DLMS 的 scaler/unit、GMAC/加密、HDLC/P1 不在首版 | 明示为未覆盖；GBT 链路已实现续传/ack 并用单测 + 回放 e2e 验证，真实 ProfileGeneric 电表行为待真机 |
| FINS 的 UDP trace 需自写 `UdpIo` 适配器 | T5 评估；不适用则登记「未接入 trace」 |
| 四插件各自复制骨架代码（§3.1） | 有意的取舍：先三个插件验证骨架，出现逐字重复再提取（避免过早抽象） |
| simulator 真对端 e2e 依赖本机二进制 | 缺 `SIMULATOR_BIN` 时 SKIP 并打印原因；CI 上不阻塞 |

## 七、验证记录（实施时回填）

| 任务 | 命令 | 结果 |
|---|---|---|
| T0 Step 1（RED） | `cargo test -j 2 --lib new_protocol_plugins_keep_child_value_as_addr` | **FAILED**（预期）：`iec104Client: children.value 必须原样进模板 addr / left: None / right: Some("SOME:ADDR")` |
| T0 Step 2（GREEN） | `cargo test -j 2 --lib migrate` | **ok. 7 passed; 0 failed**（新用例 + 6 个既有 golden 零回归） |
| T0 回归·fmt | `cargo fmt --all --check` | 通过（exit 0） |
| T0 回归·clippy（默认面） | `cargo clippy -j 2 --all-targets -- -D warnings` | **Finished**，0 warning |
| T0 回归·clippy（全 feature 面） | `cargo clippy -j 2 --all-targets --features "lua,lua-http,opcua,modbus,s7,eip,transform" -- -D warnings` | **Finished**，0 warning |
| T0 回归·lib 全量 | `cargo test -j 2 --lib` | **ok. 755 passed; 0 failed; 9 ignored** |
| T0 回归·s7 e2e（`register_devices_as_models` 直接消费方） | `cargo test -j 2 --features s7 --test s7_e2e` | **ok. 4 passed; 0 failed** |
| T0 门禁·doc | `RUSTFLAGS="-D warnings" cargo doc -j 2 --no-deps` | **未通过——与本改动无关**：4 处 `fetch_update` 弃用报错全在兄弟仓 `lux/src/store/mod.rs`、`lux/src/pubsub.rs`（本仓 diff 中 `fetch_update` 出现 0 次）；不带 `-D warnings` 时本仓 29 个 doc warning 全在其它文件（`config.rs`/`stat_tracker.rs`/`routes_*.rs`），`migrate.rs` 相关 0 个。**均为预存问题，未触碰**（NOTICED BUT NOT TOUCHING） |
| T0 Step 3·四依赖编译（关 default、不启 history） | `cargo check -j 2 --lib --no-default-features --features "proto-extra"` | **Finished** 48.61s（警告 4 条全在兄弟仓 `lux`，预存） |
| T0 Step 3·chronix 未进图 | `cargo tree --no-default-features --features "proto-extra" \| grep -c chronix` | **0**（不编译 chronix；`../chronix-fork` 仅清单解析） |
| T0 Step 3·默认面不变 | `cargo tree \| grep -cE "iec104\|plc-comm-slmp\|dlms-cosem-kit\|omron-fins\|chronix"` | **0** |
| T0 Step 3·单开关编译 | `for f in iec104 melsec dlms fins; do cargo check -j 2 --lib --no-default-features --features "lua,$f"; done` | 四个均 **Finished**（29.38s / 12.84s / 12.37s / 10.44s） |
| T0 Step 3·clippy（插件面） | `cargo clippy -j 2 --all-targets --no-default-features --features "lua,proto-extra" -- -D warnings` | **Finished** 23.60s，0 warning |
| T0 Step 4·helper 编译 | `cargo check -j 2 --tests --no-default-features --features "lua"` | **Finished** 18.12s（`tests/common` 三个 helper + `SimGuard`） |
| T1 RED·地址/类型 | `cargo test -j 2 --lib --no-default-features --features "lua,melsec" melsec_client` | **FAILED**（预期）：3 个行为测试 `called Result::unwrap() on an Err value: "TODO(T1)"`；错误分支测试在实现后补红：`split("D100:")` 被接受 |
| T1 RED·配置校验 | 同上 | **FAILED**（预期）：`endpoint` 缺失/空白、未知 profile、`period=0` 未夹到 1、`timeout_ms` 未夹取——均按计划先红 |
| T1 GREEN | 同上 | **ok. 10 passed; 0 failed**（地址拆分 2 + 类型映射 1 + 配置 7） |
| T1 回归·clippy | `cargo clippy -j 2 --all-targets --no-default-features --features "lua,melsec" -- -D warnings` | **Finished** 19.11s，0 warning（`builtin/mod.rs` 的临时 `allow(dead_code)` 待 T2 删除） |
| T1 回归·fmt | `cargo fmt --all --check` | 通过 |
| T2 RED·段规划 | `cargo test -j 2 --lib --no-default-features --features "lua,melsec" melsec_client` | **FAILED**（预期）：4 例 `left: 0 / right: 1|2`（存根 `plan_reads` 返回空 Vec） |
| T2 GREEN·段规划 | 同上 | 通过（相邻合并 / 空洞分段 / 位字不混段 / 设备码不混段） |
| T2 RED·切片 | 同上 | **FAILED**（预期）：4 例 `no entry found for key`（存根 `extract_from_plan` 返回空） |
| T2 GREEN·切片 | 同上 | 通过（含「dword 缺字只坏本点，不连坐同段邻居」） |
| T2 RED·e2e（simulator 真对端） | `SIMULATOR_BIN=… cargo test -j 2 --no-default-features --features "lua,melsec" --test melsec_client_sim_e2e` | **FAILED**（预期）：`start melsec: Config("source plugin not found: melsecClient")` |
| T2 GREEN·读路径 | 同上 | 通过（u16=4660 / f32=1.5 / bool=true 三类点落 rtdata） |
| T2 反假绿补强 | 同上 | 第一版坏值用例**直接通过 = 假绿**：只断言「rtdata 无此 field」无法区分「装配期跳过」与「运行期读失败投 Null」。补 stat `point_bad_count > 0` 断言后立刻暴露第二处问题——extra 按 `FLUSH_MAX_INTERVAL_SECS` 粒度落盘，运行中读不到；改为 `mgr.stop()` 走退出路径无条件 flush 再读 |
| T2 全绿（simulator） | 同上 | **ok. 3 passed; 0 failed** 6.40s（读 / 坏值 Null 不连坐 / 杀对端重连后时间戳前进） |
| T2 回归·lib 全量 | `cargo test -j 2 --lib --no-default-features --features "lua,melsec"` | **ok. 662 passed; 0 failed; 5 ignored** |
| T2 回归·clippy | `cargo clippy -j 2 --all-targets --no-default-features --features "lua,melsec" -- -D warnings` | **Finished**，0 warning（临时 `allow(dead_code)` 已删；`SlmpError` 装箱消 `result_large_err`） |
| T2 回归·fmt | `cargo fmt --all --check` | 通过（exit 0） |
| T2 隔离·默认面不含新插件 | `cargo tree \| grep -cE "iec104\|plc-comm-slmp\|dlms-cosem-kit\|omron-fins\|chronix"` | **0** |
| T2 隔离·chronix 关闭 | `cargo tree --no-default-features --features "lua,melsec" \| grep -c chronix` | **0** |
| T2 隔离·feature 关档降级 | `cargo test -j 2 --test feature_gate_e2e --no-default-features --features "lua"` | **ok. 1 passed**（关 feature → `source plugin not found` 优雅降级） |
| T3 RED·写命令 | `SIMULATOR_BIN=… cargo test -j 2 --no-default-features --features "lua,melsec" --test melsec_client_sim_e2e -- melsec_write melsec_iqr` | **FAILED**（预期）：3 例均回 `melsecClient 写命令将在后续里程碑接入（当前仅采集）` |
| T3 GREEN·写 + 回执 + 对端读回 + 4E | 同上（全量 6 例） | **ok. 6 passed; 0 failed** 6.53s（HMI tag / 原生 address 各写一次并经 simulator REST 读回；D500 → end code 0x0002 且不拆链路；iQ-R 4E 读写） |
| T3 回归·melsec 单测 | `cargo test -j 2 --lib --no-default-features --features "lua,melsec" melsec_client` | **ok. 32 passed; 0 failed**（索引歧义 / 类型化转换 / 错误分类 / verify_write 配置） |
| T3 回归·lib 全量 | `cargo test -j 2 --lib --no-default-features --features "lua,melsec"` | **ok. 669 passed; 0 failed; 5 ignored** |
| T3 回归·clippy | `cargo clippy -j 2 --no-default-features --features "lua,melsec" --lib --tests -- -D warnings` | **0 warning**（仅兄弟仓 `lux` 4 条预存弃用告警） |
| T3 回归·fmt | `cargo fmt --check` | 通过（exit 0） |
| T4 RED·地址/分帧/值映射 | `cargo test -j 2 --no-default-features --features "lua,fins" --lib fins_client` | **FAILED**（预期）：7 例失败（地址 `TODO(T4)`、`tcp_frame` 空帧、decoder 不出包、超大长度未拒绝、值映射 `TODO(T4)`） |
| T4 GREEN | 同上 | **ok. 8 passed; 0 failed**（地址正反例 / 半帧 / 粘包 / 超长 / bad magic / 双档字序 / u16·i16·u32·i32·f32） |
| T4 回归·lib 全量 | `cargo test -j 2 --lib --no-default-features --features "lua,fins"` | **ok. 645 passed; 0 failed; 5 ignored** |
| T4 回归·clippy | `cargo clippy -j 2 --no-default-features --features "lua,fins" --lib --tests -- -D warnings` | **0 warning**（仅兄弟仓 `lux` 4 条预存弃用告警） |
| T4 回归·fmt | `cargo fmt --check` | 通过（exit 0） |
| T4 隔离·chronix 关闭 | `cargo tree --no-default-features --features "lua,fins" \| grep -c chronix` | **0**（`omron-fins` 进图） |
| T5 RED·UDP 读 | `SIMULATOR_BIN=… cargo test -j 2 --no-default-features --features "lua,fins" --test fins_client_sim_e2e fins_udp_read` | **FAILED**（预期）：`start fins: Config("source plugin not found: finsClient")` |
| T5 GREEN·UDP 读 | 同上 | **ok. 1 passed**（DM100=4660 / DM110 f32=1.5 / CIO0.5=true） |
| T5 GREEN·TCP 读 | 同上 `fins_tcp_read` | **ok. 1 passed**（node-address 握手 + FINS/TCP 分帧） |
| T5 GREEN·写与回执 | 同上 `fins_write` | **ok. 1 passed**（HMI tag=4321、原生 address=1234 均经 simulator REST 读回；DM300 未映射 → Err 含 `11:03`） |
| T5 GREEN·越界读 Null | 同上 `fins_unmapped_read` | **ok. 1 passed**（DM300 不落 rtdata、邻居照常、`point_bad_count>0`） |
| T5 e2e 合计 | 同上（全量 4 例） | **ok. 4 passed; 0 failed** 2.60s |
| T5 回归·fins 单测 | `cargo test -j 2 --lib --no-default-features --features "lua,fins" fins_client` | **ok. 23 passed**（含 SID 错配、end code 分类、读段规划、700 上限切分、写索引/转换） |
| T5 回归·lib 全量 | `cargo test -j 2 --lib --no-default-features --features "lua,fins"` | **ok. 660 passed; 0 failed; 5 ignored** |
| T5 回归·双插件同开 | `cargo test -j 2 --lib --no-default-features --features "lua,melsec,fins"` | **ok. 692 passed; 0 failed; 5 ignored** |
| T5 回归·clippy | `cargo clippy -j 2 --no-default-features --features "lua,fins" --lib --tests -- -D warnings` | **0 warning**（仅兄弟仓 `lux` 4 条预存弃用告警） |
| T5 回归·fmt | `cargo fmt --check` | 通过（exit 0） |
| T5 隔离·chronix 关闭 | `cargo tree --no-default-features --features "lua,fins" \| grep -c chronix` | **0** |
| T6·字序 low_high | `SIMULATOR_BIN=… cargo test -j 2 --no-default-features --features "lua,fins" --test fins_client_sim_e2e fins_word_order` | **ok. 2 passed**（f32=1.5、u32=0x12345678；低字在前） |
| T6·字序 high_low | 同上 | **ok**（同两点，高字在前；硬编码单一档会失败） |
| T6·TCP 停机 | 同上 `stop` | **ok**（stop <3s；`/proc/net/tcp` 该端口 ESTABLISHED=0；时间戳停止） |
| T6·UDP 停机 | 同上 | **ok**（stop <3s；2.5s 后时间戳不再前进） |
| T6 e2e 合计 | 同上（全量 8 例） | **ok. 8 passed; 0 failed** 5.98s |
| T6 回归·lib 全量 | `cargo test -j 2 --lib --no-default-features --features "lua,fins"` | **ok. 660 passed; 0 failed; 5 ignored** |
| T6 回归·clippy | `cargo clippy -j 2 --no-default-features --features "lua,fins" --lib --tests -- -D warnings` | **0 warning**（仅兄弟仓 `lux` 4 条预存弃用告警） |
| T6 回归·fmt | `cargo fmt --check` | 通过（exit 0） |
| T6 隔离·chronix 关闭 | `cargo tree --no-default-features --features "lua,fins" \| grep -c chronix` | **0** |
| T7 RED·地址/分帧/状态机 | `cargo test -j 2 --no-default-features --features "lua,dlms" --lib dlms_client` | **FAILED**（预期）：5 例失败（OBIS `TODO(T7)`、wrap 空、decoder 不出包/不拒错端口、状态机 `TODO(T7)`） |
| T7 GREEN | 同上 | **ok. 6 passed; 0 failed**（六段 OBIS 正反例 / wrapper 头 / 半帧 / 粘包 / 错端口 / 超长 / 关联状态机） |
| T7 回归·lib 全量 | `cargo test -j 2 --lib --no-default-features --features "lua,dlms"` | **ok. 643 passed; 0 failed; 5 ignored** |
| T7 回归·clippy | `cargo clippy -j 2 --no-default-features --features "lua,dlms" --lib --tests -- -D warnings` | **0 warning**（仅兄弟仓 `lux` 4 条预存弃用告警） |
| T7 回归·fmt | `cargo fmt --check` | 通过（exit 0） |
| T7 隔离·chronix 关闭 | `cargo tree --no-default-features --features "lua,dlms" \| grep -c chronix` | **0**（`dlms-cosem-kit` 进图） |
| T7 隔离·feature 关档 | `cargo check -j 2 --lib --no-default-features --features "lua"` | **Finished**（dlms 模块未编入） |
| T8 e2e·with-list 读 | `SIMULATOR_BIN=… cargo test -j 2 --no-default-features --features "lua,dlms" --test dlms_client_sim_e2e` | **ok. 3 passed**（energy=12345 / power=1.5 / 未定义 OBIS 不落库 + `point_bad_count>0`） |
| T8 e2e·写与拒绝 | 同上 | **ok**（HMI 4321、原生 1234 均经 REST 读回；只读 energy → Err 含 `ReadWriteDenied`） |
| T8 e2e·重关联 | 同上 | **ok**（杀 simulator 重启后 25s 内 rtdata 时间戳前进） |
| T8 e2e 合计 | 同上（全量 3 例） | **ok. 3 passed; 0 failed** 5.93s |
| T8 回归·dlms 单测 | `cargo test -j 2 --lib --no-default-features --features "lua,dlms" dlms_client` | **ok. 13 passed**（配置/取值转换/写转换/索引/注册） |
| T8 回归·lib 全量 | `cargo test -j 2 --lib --no-default-features --features "lua,dlms"` | **ok. 650 passed; 0 failed; 5 ignored** |
| T8 回归·四插件同开 | `cargo test -j 2 --lib --no-default-features --features "lua,melsec,fins,dlms"` | **ok. 705 passed; 0 failed; 5 ignored** |
| T8 回归·clippy | `cargo clippy -j 2 --no-default-features --features "lua,dlms" --lib --tests -- -D warnings` | **0 warning**（仅兄弟仓 `lux` 4 条预存弃用告警） |
| T8 回归·fmt | `cargo fmt --check` | 通过（exit 0） |
| T8 隔离·chronix 关闭 | `cargo tree --no-default-features --features "lua,dlms" \| grep -c chronix` | **0** |
| T8 隔离·feature 关档 | `cargo test -j 2 --test feature_gate_e2e --no-default-features --features "lua"` | **ok. 1 passed** |
| T9 RED·ASDU/点更新/地址 | `cargo test -j 2 --no-default-features --features "lua,iec104" --lib iec104_client` | **FAILED**（预期）：5 例失败（总召 COT=20≠6、`to_updates` 空、`parse` `TODO(T9)`） |
| T9 GREEN | 同上 | **ok. 10 passed; 0 failed**（总召/设定值/单点遥控线布局；M_SP_NA_1/M_ME_NC_1；COT=7 正负确认；地址正反例） |
| T9 回归·lib 全量 | `cargo test -j 2 --lib --no-default-features --features "lua,iec104"` | **ok. 647 passed; 0 failed; 5 ignored** |
| T9 回归·clippy | `cargo clippy -j 2 --no-default-features --features "lua,iec104" --lib --tests -- -D warnings` | **0 warning**（仅兄弟仓 `lux` 4 条预存弃用告警） |
| T9 回归·fmt | `cargo fmt --check` | 通过（exit 0） |
| T9 隔离·chronix 关闭 | `cargo tree --no-default-features --features "lua,iec104" \| grep -c chronix` | **0**（`iec104` 0.6 进图） |
| T9 隔离·feature 关档 | `cargo check -j 2 --lib --no-default-features --features "lua"` | **Finished**（iec104 模块未编入） |
| T10 RED·回调阻塞（L-1） | `cargo test -j 2 --no-default-features --features "lua,iec104" --lib bridge_callback_returns_promptly` | **FAILED**（预期）：`Elapsed(())`——`send().await` 在队满时挂起接收循环 |
| T10 GREEN·try_send | 同上 | **ok**（100 条 <50ms，`dropped>0`） |
| T10 e2e·停机无残留（L-2） | `SIMULATOR_BIN=… cargo test ... --test iec104_client_sim_e2e` | **ok. 1 passed** 3.46s（stop <3s；`stopped` 后回调计数不再增长） |
| T10 回归·lib 全量 | `cargo test -j 2 --lib --no-default-features --features "lua,iec104"` | **ok. 650 passed; 0 failed; 5 ignored** |
| T10 回归·clippy | `cargo clippy -j 2 --no-default-features --features "lua,iec104" --lib --tests -- -D warnings` | **0 warning**（仅兄弟仓 `lux` 4 条预存弃用告警） |
| T10 回归·fmt | `cargo fmt --check` | 通过（exit 0） |
| T10 隔离·chronix 关闭 | `cargo tree --no-default-features --features "lua,iec104" \| grep -c chronix` | **0** |
| T11 e2e·总召+自发 | `SIMULATOR_BIN=… cargo test ... --test iec104_client_sim_e2e iec104_gi` | **ok. 1 passed**（COT=20 快照 + COT=3 变化；u=42、f∈[9,11] 且持续变化、bool 落库） |
| T11 e2e·负确认 | 同上 `iec104_write` | **ok. 1 passed**（回执 Err 含「负确认」+`IOA 1`；随后 f 点时间戳继续前进，未重连） |
| T11 e2e·重关联+重总召 | 同上 `iec104_reconnects` | **ok. 1 passed** 4.35s（杀 sim 重启后 25s 内时间戳前进） |
| T11 e2e 合计 | 同上（全量 4 例） | **ok. 4 passed; 0 failed** 5.13s |
| T11 回归·iec104 单测 | `cargo test -j 2 --lib --no-default-features --features "lua,iec104" iec104_client` | **ok. 20 passed**（含正向/负向/超时/迟到 ack 状态机与 na/nb 解析） |
| T11 回归·lib 全量 | `cargo test -j 2 --lib --no-default-features --features "lua,iec104"` | **ok. 657 passed; 0 failed; 5 ignored** |
| T11 回归·四插件同开 | `cargo test -j 2 --lib --no-default-features --features "lua,melsec,fins,dlms,iec104"` | **ok. 725 passed; 0 failed; 5 ignored** |
| T11 回归·clippy | `cargo clippy -j 2 --no-default-features --features "lua,iec104" --lib --tests -- -D warnings` | **0 warning**（仅兄弟仓 `lux` 4 条预存弃用告警） |
| T11 回归·fmt | `cargo fmt --check` | 通过（exit 0） |
| T11 隔离·chronix 关闭 | `cargo tree --no-default-features --features "lua,iec104" \| grep -c chronix` | **0** |
| T11 隔离·feature 关档 | `cargo test -j 2 --test feature_gate_e2e --no-default-features --features "lua"` | **ok. 1 passed** |
| T12 探针·四插件 | `SIMULATOR_BIN=… cargo test -j 2 --no-default-features --features "lua,proto-extra" --test plugin_nonblocking_probe` | **ok. 4 passed**（max gap 51.4/51.6/53.0/52.0ms，均 <200ms） |
| T12 RED 验证 | 临时在 melsec tick 加 `thread::sleep(300ms)` 后同上单例 | **FAILED**（预期）：max gap **348.6ms ≥ 200ms**；移除后复跑 4/4 绿 |
| T12 回归·clippy（全 targets） | `cargo clippy -j 2 --all-targets --no-default-features --features "lua,proto-extra" -- -D warnings` | **0 warning**（仅兄弟仓 `lux` 4 条预存弃用告警） |
| T12 回归·fmt | `cargo fmt --check` | 通过（exit 0） |
| T12 隔离·chronix 关闭 | `cargo tree --no-default-features --features "lua,proto-extra" \| grep -c chronix` | **0** |
| T13 文档/门禁清单 | README / AGENTS / 指南 §1.2+§2.3+§3.1 / justfile `check-protocols` / CI feature 列表 | 已更新；`just --dry-run check-protocols` 输出正确命令；CI YAML 解析通过 |
| T13 质量门·fmt/docs | `cargo fmt --all --check` + `python3 scripts/check_docs.py` | 通过；`docs check: OK（94 个 md）` |
| T13 质量门·clippy 三档 | proto-extra / 默认 / lua-only `--all-targets -- -D warnings` | 三档均 **0 warning**（仅兄弟仓 `lux` 4 条预存弃用告警） |
| T13 质量门·all-targets | `cargo test -j 2 --all-targets --no-default-features --features "lua,proto-extra"` | **全部通过**（61 个测试 binary；四协议 e2e 21 例 + 探针 4 例全绿） |
| T13 质量门·doc | `cargo doc -j 2 --no-deps --no-default-features --features "lua,proto-extra"` | **DOC_EXIT=0**；本仓新增告警 0（其余为预存文档链接告警） |
| T13 运行时自检·默认档 | 临时端口启动默认构建，登录后 `GET /api/v1/plugins` + `POST /api/v1/startinst` | 新插件不在列表；`startinst` → `source plugin not found: melsecClient` |
| T13 运行时自检·插件档 | 同上，`lua,proto-extra` 构建 | sources 含四插件；`startinst` → `{"status":"ok"}` |
| T13 simulator 四协议汇总 | `SIMULATOR_BIN=… cargo test -j 2 --no-default-features --features "lua,proto-extra" --test iec104_client_sim_e2e --test melsec_client_sim_e2e --test dlms_client_sim_e2e --test fins_client_sim_e2e` | **31 passed; 0 failed**（7+8+6+10；R1–R10 修复 + MELSEC/FINS 六类型矩阵后复跑） |
| T13 隔离·chronix 关闭 | 所有插件命令使用 `--no-default-features --features "lua,proto-extra"`（无 history） | chronix 树计数 **0** |

> **关于 T0 的前置执行**：Step 1–2 是在计划撰写阶段按 TDD 走的，目的不是提前写代码，
> 而是**用真实执行检验计划本身**——RED 的失败输出与 §五 T0 所写逐字一致，证明 C-7 是
> 真实缺陷（不是纸面推断），且任务里的「预期失败」确实可对照。这是对计划可执行性的验证。

## 八、深度审查与修复记录（2026-12-12）

审查对象：`src/plugin/builtin/{iec104,melsec,dlms,fins}_client/` 与四套 simulator e2e。
结论：发现 10 项真实缺陷（1 CRITICAL / 2 HIGH / 5 MEDIUM / 2 LOW），全部修复；
每项均有单测或 e2e 证据，无“只改代码不验证”的项。

| # | 缺陷 | 级别 | 修复 | 证据 |
|---|---|---|---|---|
| R1 | IEC104 写链路异常后只 `stop_receiving` 不重启 → 永久停采 | CRITICAL | `restart_receiving`：stop → wait_stopped → start → wait_started；未连接/重连中返回 no-op | 单测 `restart_receiving_on_disconnected_is_noop`；e2e `iec104_recovers_after_receive_stop`（含“只 stop 即停收”前置断言） |
| R2 | FINS/TCP 位读、字写使用配置源节点而非握手协商的 `client_node` | HIGH | 四条命令路径统一经 `FinsLink::nodes()` / `command_nodes()` | 单测 `command_nodes_come_from_handshake_on_tcp`；修复前实测 `SA1=0`，修复后为握手节点 |
| R3 | DLMS 未处理 GBT `Pending`/`Acknowledge` → 误判链路失效 | HIGH | `exchange` 循环：Pending 续收、Acknowledge 回发、非末块 `get_next_block_request`、末块就地转 owned | 单测 `exchange_reassembles_gbt_response`；e2e `dlms_gbt_response_is_reassembled`（首块后回 `0xE0` ack） |
| R4 | IEC104 入站点丢弃 IV/NT/SB/BL/OV 质量位 | MEDIUM | `PointUpdate.invalid`；sp/dp/st/na/nb/nc 均读 IV，invalid → `SampleValue::Null` | 单测 `invalid_quality_makes_point_null`、`measured_value_bad_quality_is_invalid`；**e2e 不可达**：simulator 恒发 good quality |
| R5 | IEC104 `na` 归一化用 `/32768`，应为 `/32767` | MEDIUM | 改为 `/32767.0` | 单测 `normalized_value_uses_32767_full_scale`；e2e `iec104_all_monitored_types_decode_correctly`（容差 1e-6，已做红绿双向验证） |
| R6 | FINS/MELSEC 批量读合并空洞硬编码 16，无法按对端 extent 调整 | MEDIUM | 新增 `max_merge_gap` 配置（缺省 16，0=不合并），FINS/MELSEC 共用语义 | 单测 `merge_gap_is_configurable`（两家）+ `parse_cfg_max_merge_gap_is_configurable`；**e2e 不可达**：simulator extent 只是上界，空洞读回 0 |
| R7 | DLMS 每次 `read` 重置超时 → 一次交换可被慢速对端无限续命 | MEDIUM | `exchange` 以单一 deadline 计算剩余预算；`associate` 的 send+recv 共享预算 | 单测 `associate_times_out_on_silent_peer`；GBT 单测覆盖多块续传 |
| R8 | 四插件建连/握手无时限；写命令阻塞停机 | MEDIUM | FINS TCP 握手、MELSEC connect、DLMS connect/associate、IEC104 connect/start 全部加 `tokio::time::timeout`；写命令与 `token.cancelled()` 竞速，停机回执“实例停止，写命令已中断” | 单测 `tcp_handshake_times_out`、`associate_times_out_on_silent_peer`；四套 e2e 各一条 `*_stop_interrupts_blocked_write`（SIGSTOP 冻结 simulator，stop < 上限且回执来自停机中断） |
| R9 | DLMS `password` 不支持 `secret:<ref>`；`client_sap` 语义未说明 | LOW | 装配期 `db::secrets::resolve_ref` 解析；low 认证下引用无值拒绝启动；`client_sap` 明确为 public client wrapper 端口（缺省 0x10，范围 1..=255） | 单测 `password_secret_ref_is_resolved_from_lux`（加密写入路径）；e2e `dlms_low_auth_secret_ref_associates`（simulator `authentication: low`；集成测试经 lux 明文兼容写入，`resolve_ref` 读取路径与加密值一致） |
| R10 | MELSEC 计划声明 `target` 可配，代码却始终用库默认目标地址 | LOW | 解析 `target{network,station,module_io,multidrop}`（严格范围校验，缺省保持库默认） | 单测 `parse_cfg_target_is_configurable_and_validated`；simulator e2e 使用默认目标，不受影响 |

**回归结果（全部为实际执行）**：

- 四插件单测：IEC104 24 / MELSEC 35 / DLMS 16 / FINS 26，全绿。
- simulator e2e：IEC104 9 / MELSEC 8 / DLMS 6 / FINS 10 = **33 passed, 0 failed**。
- T14 六类型矩阵：MELSEC/FINS 各新增一条真实 simulator e2e，覆盖 u16/i16/u32/i32/f32/bool 的读点 + 可写点；每条类型写后同时校验 simulator REST 生效和插件下一轮 rtdata 回读。覆盖点表见两个 e2e 文件中的 `sim_config_matrix`。
- 不阻塞 worker 探针：4 passed。
- `cargo test -j 2 --lib --no-default-features --features "lua,proto-extra"`：**738 passed, 0 failed, 5 ignored**。
- `cargo test -j 2 --all-targets --no-default-features --features "lua,proto-extra"`：全部测试 binary 通过（history 系列因未启用 feature 为 0 测试）。
- clippy 三档（proto-extra / 默认 / lua-only）`--all-targets -- -D warnings`：0 warning（仅兄弟仓 `lux` 4 条预存 deprecated 告警）。
- `cargo fmt --all --check`、`python3 scripts/check_docs.py`：通过（94 个 md）。
- `cargo tree --no-default-features --features "lua,proto-extra" | grep -c chronix`：**0**；默认树中新协议库与 chronix 计数 **0**。

**未覆盖/限制**：

- R4（坏质量位）与 R6（合并空洞）无 simulator 可构造的 e2e，证据止于单测，已在 §六登记。
- R8 的“停机中断写”e2e 用 SIGSTOP 冻结对端，依赖 Unix `/proc`；Windows 上只跑单测与普通 e2e。
- 真机未验：真实综自/RTU 对 select 的语义与 `Qu` 解释（simulator 侧正向 ActCon + 生效写回已由 T15 覆盖）、DLMS 真实 ProfileGeneric GBT 电表行为、MELSEC 写后校验失败路径。


## 九、T14/T15 覆盖度补齐（2026-12-12）

用户裁决：工业数据采集的核心价值是**协议数据读写覆盖度**，因此按「先 MELSEC/FINS 六类型矩阵、
再 IEC104 命令矩阵」的顺序补齐真对端 e2e。

### T14 — MELSEC / FINS 六类型读写矩阵（提交 `ab93b5a`）

- 每个协议新增一条 e2e + 一份 `sim_config_matrix` 点表：六类型各一个**只读点**（带 source）
  与一个**可写点**（无 source，避免被源刷新覆盖）。
- 每次写做**双重校验**：simulator REST 点位已变更 + 插件下一轮 `rtdata` 回读到新值。
- 踩到的对端事实：simulator REST 的 `value` 统一是 f64（bool = 1.0/0.0），
  测试 helper 不能按 JSON bool 读——首版因此假失败，修正后两协议矩阵一次通过。

### T15 — IEC104 命令矩阵（正向确认 / `nc` 写 / SBO）

**前置：simulator 侧必须先实现命令执行**（原从站对 `45..=51 | 58..=64` 一律回 `7|NEG`，
正向确认与生效写回在对端不可构造）。改动落在 simulator 仓：

| 层 | 改动 |
|---|---|
| `../simulator/src/config.rs` | `Iec104Map` 新增 `access: read\|read_write`（缺省 `read`，与 DLMS 段 `DlmsAccess` 同款拼写） |
| `../simulator/src/model.rs` | `PointDef.iec104` 由 `Option<(u32,u8)>` 改为 `Option<Iec104Point{ioa,ti,writable}>`——执行权限与 `(ioa,ti)` 同源解析，运行时不再回查 schema |
| `../simulator/src/iec104/asdu.rs` | `Control` 枚举 + `decode_control`：`C_SC_NA_1`/`C_DC_NA_1`/`C_SE_NC_1` 三型解码；VSQ≠1、SQ=1、体长不足、未实现 TI 一律 `None`（调用方保持负确认） |
| `../simulator/src/iec104/server.rs` | `handle_control`：按 `(ioa, 期望监视 TI)` 定位点 → 权限 → 类型匹配 → DCS/有限性校验 → select 记 `(ioa,ti)` 到**按连接**的 `pending_selects` 且不写值 → execute 写 `SharedPoints::write_at` + 回 `7`（曾被 select 则追加 `10` ACTTERM） |

写回走 `write_at`（与 REST `PUT /value`、MELSEC/FINS 镜像同一条就地写路径），因此新值天然进入
COT=3 变化推送与后续总召——生效性可以从**监视方向**独立读回，不依赖 REST。

**测试（先红后绿 + 变异校验）**：

- `../simulator/tests/integration_iec104_control.rs`（新，端口 24047，REST off）：11 段——
  STARTDT / 基线 GI / 单点正确认+推送 / 设定值正确认+推送 / 双点正确认+推送 /
  只读点负确认且值不变 / 未映射 IOA 负确认 / 设定值打向单点 IOA（类型错配）负确认 /
  未实现控制 TI 仍负确认 / select 不写值 + execute 追加 ACTTERM / 收尾 GI 读回全部生效值
  并证明被拒者未生效。
- **变异双向**：① 把执行器改成「一律拒绝」→ 用例在第 3 段红；②「正确认但不写回」→
  红在推送断言；③ rs-iot 侧「跳过 select 半程」→ 红在「必须停在 select 阶段」。
  第 ③ 项暴露了首版 SBO 用例的**假绿**（只断言终值，两段与一帧不可区分），
  补拒绝分支断言后才具判别力。
- `rs-iot` 插件侧新增 `select_before_operate`（计划早已声明、代码未实现——本次补齐）：
  select 半程失败**必须止步**，否则被拒的 select 会退化成一次未登记的写入。
  单测 `select_half_sets_the_select_execute_bit`（S/E 位 = SCO/QOS bit7）+
  `parse_cfg_select_before_operate_defaults_off_and_configurable`；
  e2e `iec104_command_matrix_positive_negative_and_effect`、
  `iec104_select_before_operate_writes_in_two_halves`。
- 旧的 `iec104_write_negative_confirmation_yields_err` 仍然有效：其点未声明 `access` ⇒ 缺省只读。

**验证（实跑）**：simulator 352 单测 + 全部集成文件绿（含 104 主/流控/第三方回归）；
rs-iot IEC104 26 单测 + 9 e2e 绿；四协议 e2e **33 passed, 0 failed**。

**T15 未覆盖（登记）**：

- ~~`dp` 双点命令：对端已支持并已由 simulator 侧 e2e 覆盖，**rs-iot 插件未接线**~~
  → **T16 已接线**（见下）。
- 计数总召 `C_CI_NA_1`、时钟同步 `C_CS_NA_1`（对端只回显，插件无写语义需求）不在矩阵内。
- 真实综自/RTU 的 select 语义与 `Qu` 脉冲宽度解释仍是真机事项。

### T16 — IEC104 `dp` 双点命令接线（2026-12-13）

**先修对端的协议错配（前置，落在 simulator 仓）**：T15 的实现把 `C_SC_NA_1` 与
`C_DC_NA_1` **都**配到单点监视类型 TI 1，并把双点命令写成 0/1。这与
IEC 60870-5-101 §7.2.6 不符——命令形状与监视类型一一对应：
`C_SC`(45)→`M_SP`(1)、`C_DC`(46)→`M_DP`(3)、`C_SE_NC`(50)→`M_ME_NC`(13)；
且 DPI 有四个状态（0=不确定 / 1=分 / 2=合 / 3=无效），bool 单元存不下。
不改这一层，插件接 `dp` 只能接到一个语义错的对象上，因此 simulator 侧一并修正：

| 层 | 改动 |
|---|---|
| `../simulator/src/iec104/server.rs` | `handle_control` 的 `want_monitor_ti` 按形状三分（双点→TI 3）；双点写回存 **DPI 1/2**（原 0/1 会被 `encode_element` 掩码成「不确定/分」） |
| `../simulator/tests/integration_iec104_control.rs` | 目标点由 `bool@15` 改为 `u16@15 + asdu_type: m_dp_na_1`；5a/5b 断言 DPI=2/1 回推；新增 5c/5d 两条**跨形状拒绝**（双点→单点 IOA、单点→双点 IOA）；收尾 GI 读回 DPI=1 |

**插件侧（rs-iot）**：

- `asdu::double_command_asdu(ca, ioa, on, select)`：`C_DC_NA_1` 直构，
  DCS 用 `Dpi::On`(2) / `Dpi::Off`(1)——**写成 1 表示「合」是这条路径唯一
  「形状对但语义错」的坑**，单测 `double_command_asdu_wire_layout` 逐字节钉住。
- `points::to_updates`：新增 `InformationObjects::CdcNa1` 回执分支。缺它时 `dp`
  写会一路等到 `io_timeout` 才失败，现象像「对端不响应」而不是没接线。
- `handle_write`：`PointType::Dp` → `CommandPayload::Double`，与 `sp`/`nc` 共用
  SBO 两段与回执窗口；错误文案「首版仅支持 sp/nc」改为「仅支持 sp/dp/nc」。
- 值口径 `json_double_point`：接受 **1/2**（与读方向 DPI 往返）与 bool（HMI 开关
  习惯）；**0/3 本地拒绝**——它们是监视态而非可命令状态，当作开/关下发等于凭猜测
  动一次真实设备。

**测试**：IEC104 单测 26 → **29**（`double_command_asdu_wire_layout`、
`double_command_con_is_recognized`、`json_double_point_accepts_dpi_1_2_and_bool_only`）。
`iec104_command_matrix_positive_negative_and_effect` 扩到双点：`2`/`1`/`true` 三种载荷
正确认 + DPI 回读、DPI 0/3 本地拒绝且对端现值不变、跨形状（`sp` 打向双点 IOA）由
**真对端**负确认；`iec104_select_before_operate_writes_in_two_halves` 补双点两段下发。

> **一条在跑之前就挡住的坑**：「跨形状拒绝」最初写成 `address: iec104:1:15:sp`。
> 读 `WriteIndex::resolve_addr` 时发现其键是 `(ca, ioa, kind)`，而点表里 ioa 15 只登记了
> `dp` 形状 ⇒ 该地址在**插件本地**就被判「不在点表中」拒绝，命令从不下发。这样断言
> `err.contains("负确认")` 会直接失败（不是假绿），但它证明的是本地解析、不是对端校验。
> 改为在同一 IOA 上再注册一个 `sp` 形状的点位，命令才真的以 C_SC 下发、由对端判类型错配，
> 并额外断言对端的 TI 3 上报不会落进这个 `sp` 点。
> 与 §八 T15 的 SBO 假绿同一类：**拒绝类断言必须能区分「是谁拒的」**。

**变异校验（三条，全部让用例变红）**：① DCS 一律写 `Dpi::Off` → 红在 DPI=2 回读；
② 删 `CdcNa1` 回执分支 → 红在 `double_command_con_is_recognized`；
③ 放行 DPI 0/3 → 红在本地拒绝断言。

**验证（实跑）**：simulator **393 passed / 0 failed**（352 单测 + 全部集成）；
rs-iot `--all-targets --no-default-features --features "lua,proto-extra"`
**928 passed / 0 failed**；IEC104 e2e **9 passed**；四协议 e2e 仍 **33 passed**
（双点扩在既有用例内，未新增文件）+ 不阻塞 worker 探针 4 passed。

**T16 未覆盖（登记）**：控制范围内其余 TI 仍未接线——`C_RC_NA_1`(47 步调节)、
`C_SE_NA_1`(48 归一化设定值)、`C_SE_NB_1`(49 标度化设定值)、`C_BO_NA_1`(51 位串)
与 58..=64（时标变体）；对端对它们保持负确认（T15 已覆盖）。
`Qu` 脉冲宽度仍固定 `Unspecified`（0），真机对 QU 的解释未验。→ **47/48/49/51 已由 T17 接线**
（58..=64 时标变体仍未接）。

### T17 — IEC104 剩余控制 TI 47/48/49/51 接线（2026-12-13）

T16 收尾时登记的四个缺口：步调节 `C_RC_NA_1`(47)、归一化设定值 `C_SE_NA_1`(48)、
标度化设定值 `C_SE_NB_1`(49)、位串命令 `C_BO_NA_1`(51)。三处协议细节决定了实现形状：

| 命令 | 载荷 | 关键约束 |
|---|---|---|
| 47 `C_RC_NA_1` | IOA+RCO（bit7 S/E，bits0-1 RCS 1=减/2=增） | **方向**不是位置：对端把 VTI ±1 并夹到 −64..=63；写"位置值"是错的 |
| 48 `C_SE_NA_1` | IOA+NVA(i16)+QOS | NVA 与归一化值按 **/32767** 互换（与读方向同口径），越界拒绝 |
| 49 `C_SE_NB_1` | IOA+SVA(i16)+QOS | 整数 i16；小数/越界拒绝，不静默取整 |
| 51 `C_BO_NA_1` | IOA+BSI(u32)，**无 QOS** | 线上**没有 S/E 位** ⇒ 不能 SBO；且 BSI 低字节 bit7 是数据 |

**simulator 侧**：

- `Iec104TypeId` 增 `m_bo_na_1`(7)；`encode_element` 增 TI 7（u32 LE + QDS）。
  此前该 TI 落到 `_ => Vec::new()`——映射到位串点会生成元素为空的畸形帧。
- `Control` 增 `Step` / `SetpointNormalized` / `SetpointScaled` / `Bitstring`；
  `decode_control` 对 45/46/47 **严格**校验 body=4（IOA+1 限定符），48/49=6、
  50=8、51=7，超长/截断一律 `None`（负确认，不误读）。
- `handle_control` 七型配对：45→TI 1、46→TI 3、47→TI 5、48→TI 9、49→TI 11、
  50→TI 13、51→TI 7。步进抽成纯函数 `stepped_value(current, up)`（±1 + 钳位，
  非有限值从 0 起）。位串命令 `select()` 恒为 false（无 S/E 可读）。
- 控制 e2e 扩到 9 个点：5e 步调节（select 不动、execute 0→1→2→1、RCS 0/3 拒绝）、
  5f 归一化 NVA 16384 往返、5g 标度化 SVA −1234 往返、5h 位串 **0x923456F8**
  （低字节 bit7=1，若实现误当 S/E 会静默吞写）、5i 三条跨形状拒绝；收尾 GI 全量回读。

**rs-iot 插件侧**：

- `PointType::Bo`（地址 `bo`）→ `M_BO_NA_1`，读方向新增 `MBoNa1` 解码（u32）；
  原先被当作"未支持类型"的单测改用 TI 15（累计量）。
- `double_command_asdu` 之后新增 `step_command_asdu` / `normalized_setpoint_asdu` /
  `scaled_setpoint_asdu` / `bitstring_asdu`；回执 arm 收敛为 `acks()` 助手覆盖七型。
- 写值口径四个新解析器：`json_step_direction`（1=减/2=增/bool，拒 0/3）、
  `json_normalized`（−1..=1 → ×32767，越界拒）、`json_scaled`（严格 i16 整数）、
  `json_bitstring`（u32）。
- **SBO 与位串互斥**：`select_before_operate=true` 时写 `bo` 明确报错
  "没有 S/E 位"，不退化成单帧直发——开了 SBO 就是为了那半程确认。
- `handle_write` 的点型 match 改为穷尽（删掉 `other` 兜底）：以后新增点型忘记接
  写路径会直接编译失败，而不是运行时静默走到"不支持"。

**测试**：IEC104 单测 29 → **38**（步进/归一化/标度化/位串线型 + 四型回执 + 四解析器）。
命令矩阵 e2e 增 2c–2f（步调节方向与本地拒绝、归一化 NVA 往返、标度化整数往返、
位串 u32 往返与负拒绝、位串→浮点跨形状负确认）；SBO e2e 增"位串被 SBO 拒绝"。

**变异校验（五条，全部转红）**：① 插件 RCS 恒 Decrement → 红在 st 回读；
② 归一化漏乘 32767 → 红在 NVA 等待；③ simulator 步进写字面值 → 红在 VTI=2；
④ simulator 把 49 配到 TI 13 → 红在 nb 负确认；⑤（T16 遗留）位串误读 S/E 由
0x923456F8 的 bit7 覆盖。

**验证（实跑）**：simulator **394 passed / 0 failed**；rs-iot `--all-targets
--no-default-features --features "lua,proto-extra"` **937 passed / 0 failed**；
IEC104 e2e 9 passed；四协议 e2e 33 passed + 探针 4。

**T17 未覆盖（登记）**：58..=64 时标命令变体仍未接；`Qu`/`Ql` 仍固定 0
（真机对脉冲宽度/品质限定词的解释未验）；步调节的"一档"物理幅度由设备定义，
simulator 按 1 个 VTI 计数模拟。

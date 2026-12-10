# 南向四协议采集插件（iec104 / melsec / dlms / fins）实施计划

> 日期：2026-12-10
> **状态**：accepted（计划已定；已前置完成 T0 Step 1–2 的 TDD 循环以验证计划可执行，其余按 T0 Step 3 → T13 顺序执行）
> **实施**：T0 Step 1–2 —— `0ff6849`（`ADDR_VALUE_APPS` 4→8 + 内嵌用例）
> **代码**：已落地——`src/model/migrate.rs`（`ADDR_VALUE_APPS` 登记四插件）；计划新增——`src/plugin/builtin/` 下四个插件目录、`Cargo.toml` 四个 optional 依赖与 feature
> **测试**：已落地——`src/model/migrate.rs` 内嵌用例 `new_protocol_plugins_keep_child_value_as_addr`；计划新增——四插件的 `tests/*_e2e.rs`（mock）与 `tests/*_sim_e2e.rs`（对端 = `../simulator`）
> **遗留**：T0 Step 3（Cargo.toml 依赖与 feature）、T0 Step 4（测试 helper）、T1–T13 全部未开始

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
| 写 | `send_command_sp/dp`（单/双点遥控）+ `C_SE_NC_1` 设定值（`Asdu` 直构）；支持 `select`/`execute` 两段（`select_before_operate` 配置项，默认直接执行）。**回执语义**：库的 `send_asdu` 成功 = 已写入发送队列，**不代表对端确认**——插件在窗口内等待对端 `ActCon`（COT=7，同 IOA）才算成功，否则回执报 `Err("no activation confirmation")`。simulator 对命令方向**只负确认**（L-15）→ e2e 里遥控用例断言「收到负确认 → 回执 Err」，不得断言成功 |
| 停机 | `stop_receiving()` → `timeout(2s)` 等 `on_connection_stopped` → drop（L-2/L-3）；超时则 warn「接收任务可能残留」后照常退出 |

> **不在首版**：时钟同步（C_CS_NA_1）、计数总召（C_CI_NA_1）、时标类型（`*_TA_1`/`*_TB_1`）的
> 时间戳传递（首版统一用采集时刻，不解析 CP24/CP56）、文件传输。

### 3.3 `melsecClient`（MELSEC MC 3E/4E）——最贴近 `s7_client` 的请求响应型

| 项 | 设计 |
|---|---|
| 点表地址 | `{device}{number}:{type}`，例 `D100:u16`、`D200:f32`、`M10:bool`、`W1A0:i16`。`{device}{number}` 整体交给 `SlmpAddress::parse(text, profile)`（进制由 profile 决定，L-8）；类型决定调用 `read_words/read_bits/read_float32s` |
| `app_config` | `endpoint`（必填）、`port`（默认 5006）、`profile`（必填，取库的规范名：`melsec:qnu` / `melsec:iq-r` / `melsec:qcpu` …，默认 `melsec:qnu`）、`target`（network/station/module_io/multidrop，默认 `0/255/0x03FF/0`）、`period`、`timeout_ms`（默认 3000）、`frame`（可选覆盖） |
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
| `app_config` | `endpoint`（必填）、`port`（默认 9600）、`transport`（`udp`/`tcp`，默认 udp）、`dest_node`/`dest_network`/`dest_unit`（默认 1/0/0）、`src_node`（默认 0）、`period`、`timeout_ms`（默认 2000） |
| 传输（自建，约 60 行） | `enum FinsLink { Udp(UdpSocket), Tcp(TcpStream, NodeAddress /*对端 node*/) }`，`async fn transact(&mut self, frame: &[u8]) -> Result<Vec<u8>>`：UDP 直接收发；TCP 包/解 FINS/TCP 帧（L-11），连接时先握手取对端 node。**请求/响应用 sid 配对**（`cmd.sid()` ↔ `FinsResponse::check_sid`）——防串包 |
| 采集 | 同 area 连续字合并为一次 `ReadWordCommand`（`MAX_WORDS_PER_COMMAND` 为上限）；位点单独 `ReadBitCommand`。数据点 → `SampleValue`：`u16/i16` → `Int`，`u32/i32` 由两字按 `word_order` 合成，`f32/f64` 同理；`word_order`（`low_high` 默认 / `high_low`）为配置项 |
| 写 | `WriteWordCommand/WriteBitCommand`；对端 `11:03`（地址不可达）→ 回执 `Err` |
| trace | 裸报文协议 → UDP/TCP socket 包 `TraceIo<T>`（规范 §4.13.3；`TraceIo` 支持 `AsyncRead/AsyncWrite`，TCP 直接包；UDP 的 `AsyncWrite` 实现是否适用须在 T9 验证，不适用则记入「未能接入 trace」清单） |

## 四、测试策略（TDD + simulator 端到端）

### 4.1 分层

| 层 | 位置 | 对端 | 覆盖什么 |
|---|---|---|---|
| 单测 | `src/plugin/builtin/<x>/…` 内嵌 `#[cfg(test)]` | 无 | 地址解析、类型映射、ASDU/wrapper/FINS-TCP 帧编解码、配置解析与 clamp |
| 进程内 e2e | `tests/<x>_client_e2e.rs` | **手写 mock server**（对标 `s7_e2e.rs`，127.0.0.1:0） | 框架集成：装配 → rtdata、写回执 200/422、Null 投递、重连。**CI 必跑** |
| 真对端 e2e | `tests/<x>_client_sim_e2e.rs` | **`../simulator` 真实二进制**（`CARGO_BIN_EXE` 不可用 → 环境变量 `SIMULATOR_BIN` 指路，缺则 SKIP 并打印原因） | 协议互操作：与 simulator 的真实实现互通。**本机 `just check` 跑，CI 跑不了 simulator 时 SKIP** |

**为什么两层**：mock server 是「我们按协议规范写的」，simulator 是「另一方按规范写的」——
只有后者能证伪「双方读了同一份规范却一起读错」（simulator 自己的 104 测试正是为此加了
第三方 master 对测）。但 mock server 能精确注入故障（半包、错 sid、异常码），
simulator 做不到，故两层都要。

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
| 写 → 对端生效 | 遥控发出 + 收到对端（负）确认 | 写 D/M/f32，mock 记录 + 回读 | SET 生效，回读一致 | 写 DM/CIO bit，回读一致 |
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

### T0：脚手架与框架集成点（无插件逻辑）—— Step 1–2 ✅ 已执行 2026-12-10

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

**Step 3 — 依赖与 feature（配置变更，TDD 豁免；其正确性由后续任务的编译与测试验证）**

`Cargo.toml` `[dependencies]` 追加（版本按 §二，**全部 optional + default-features 关闭**）：

```toml
# IEC 60870-5-104 南向插件（iec104Client）：MIT，tokio 原生，零 FFI；TLS 为可选 feature，默认不启用。
iec104 = { version = "0.6", default-features = false, optional = true }
# 三菱 MELSEC MC 南向插件（melsecClient）：MIT，tokio 原生。
plc-comm-slmp = { version = "5.2", optional = true }
# DLMS/COSEM 南向插件（dlmsClient）：只取 sans-I/O 协议核，自建 tokio 传输（开发指南 §4.13 路线 B）。
dlms-cosem-kit = { version = "0.4", default-features = false, features = ["std", "client", "wrapper", "suite0"], optional = true }
# 欧姆龙 FINS 南向插件（finsClient）：只取纯字节编解码类型，自建 tokio 传输（路线 B）。
omron-fins = { version = "0.6", optional = true }
```

`[features]` 追加（**均不进 `default`**——与 s7/eip 一致，决策见 default-compile-surface）：

```toml
iec104 = ["dep:iec104"]
melsec = ["dep:plc-comm-slmp"]
dlms = ["dep:dlms-cosem-kit"]
fins = ["dep:omron-fins"]
```

验证：`cargo build -j 2`（默认面）成功且**不**编译新依赖；
`cargo build -j 2 --features "iec104,melsec,dlms,fins"` 成功（依赖可解析、MSRV 兼容——
`iec104` 是 edition 2024 的 crate，此处即验证它与本仓 `rust-version = "1.96"` 不冲突）。

> 依赖版本核实日期 2026-12-10（crates.io）：`iec104` 0.6.0 / `plc-comm-slmp` 5.2.0 /
> `dlms-cosem-kit` 0.4.0 / `omron-fins` 0.6.0，许可依次为 MIT / MIT / MIT OR Apache-2.0 / MIT。
> `Cargo.lock` 需一并提交。

**Step 4 — 测试 helper（测试工具，TDD 豁免：由后续 e2e 的使用验证）**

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

### T1：`melsecClient` — 地址解析与配置（纯函数，单测驱动）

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

Run: `cargo test -j 2 --features melsec --lib melsec_client`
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

**Step 4 — GREEN**：实现 `Kind` 枚举与 `parse_kind`。

**Step 5 — RED：配置解析**

```rust
#[test]
fn parse_cfg_requires_endpoint_and_defaults() {
    assert!(parse_cfg(&json!({})).is_err(), "endpoint 必填");
    let c = parse_cfg(&json!({"endpoint":"127.0.0.1"})).unwrap();
    assert_eq!(c.port, 5006);
    assert_eq!(c.profile, SlmpPlcProfile::QnU);
    assert_eq!(c.period, 2);
    assert_eq!(c.timeout_ms, 3000);
}

#[test]
fn parse_cfg_clamps_period_and_rejects_unknown_profile() {
    let c = parse_cfg(&json!({"endpoint":"h","period":0})).unwrap();
    assert_eq!(c.period, 1, "period 最小 1，防 ticker 空转");
    assert!(parse_cfg(&json!({"endpoint":"h","profile":"nope"})).is_err());
}

#[test]
fn parse_cfg_melsec_iq_r_profile_selects_4e() {
    let c = parse_cfg(&json!({"endpoint":"h","profile":"melsec:iq-r"})).unwrap();
    assert_eq!(c.profile, SlmpPlcProfile::IqR);
}
```

**Step 6 — GREEN**：实现 `parse_cfg`（`profile` 用库的 `SlmpPlcProfile::parse_label`）。

Run: `cargo test -j 2 --features melsec --lib melsec_client` → 全绿。

---

### T2：`melsecClient` — 读到 rtdata（mock server e2e 驱动）

**Files**
- Create: 计划新增 `tests/melsec_client_e2e.rs`
- Modify: 计划新增 `src/plugin/builtin/melsec_client/mod.rs`（`Source` impl + `inventory::submit!`）

> mock server：手写最小 MC 3E server——只响应 `0401`（批量读，子命令 `0000` 字单位 /
> `0001` 位单位）与 `1401`（批量写，同两个子命令）；其余命令回 end code `0x0050`（对标 simulator）。
> 帧格式参照 simulator 的 `simulator/src/melsec/codec.rs` 与 `simulator/tests/integration_melsec.rs` 里手写的
> 裸帧解析。**字节布局以库的编码为准做 round-trip 断言**（库产出的请求喂给 mock 解析器），
> 避免 mock 与实现一起读错。

**Step 1 — RED：插件未注册**

```rust
#[tokio::test]
async fn melsec_read_roundtrip_to_rtdata() {
    let env = setup("mread", vec![dev("devM", &[("temp","D100","u16"), ("press","D200","f32"), ("run","M10","bool")])]).await;
    seed(&env, "D100", &[0x12,0x34]);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let v = rtdata_value(&env.client, "devM", "devM.temp").await;
    assert_eq!(v, Some(json!(0x1234)));
    // …f32、bool 同理
}
```

Run: `cargo test -j 2 --features melsec --test melsec_client_e2e`
**预期失败**：`start melsec: Config("source plugin not found: melsecClient")`。

**Step 2 — GREEN**：实现 `Source::run`（懒连接、合并批量读、`send_device_sample`）+ 注册。
Run: 同上 → PASS。

**Step 3 — RED：写命令与回执**

```rust
#[tokio::test]
async fn melsec_write_acks_and_lands_on_mock() {
    // … 等 1.5s 建立连接
    let err = write_and_ack(&env.mgr, "mwrite", "devM", json!({"tag":"temp","value":4321})).await;
    assert_eq!(err, None, "写成功回执应为 Ok");
    assert_eq!(env.state.last_write(), Some(("D100", vec![0x10,0xE1])));

    // 对端以 end_code 拒绝 → 422 语义（Err 带原因）
    env.state.reject_next_write(0x0002);
    let err = write_and_ack(&env.mgr, "mwrite", "devM", json!({"tag":"temp","value":1})).await;
    assert!(err.unwrap().contains("0x0002"), "对端拒绝必须回流为业务失败");
}
```

**Step 4 — GREEN**：`handle_write`（tag 索引 + 写 + 可选回读校验）+ `declare_write_ack` + `finish_write`。

**Step 5 — RED：坏点投 Null（F-3）**

```rust
#[tokio::test]
async fn melsec_point_read_failure_yields_null() {
    // mock 对 D300 返回 end_code=0x0002
    // 断言 rtdata 的 devM.bad 不出现新值，且 hub 侧收到 Null（经 pipeline：Null field 被 rtdata 跳过）
    // 观测点：实例 stat 的 point_bad_count >= 1
}
```

**Step 6 — GREEN**：单点失败路径投 `SampleValue::Null` + 限流 warn + `point_bad_count`。

**Step 7 — RED：断线重连**：`env.state.drop_connection()` → mock 重新 accept → 断言 5s 内 rtdata 时间戳推进。
**Step 8 — GREEN**：连接类错误（L-7）→ `close()` + 置 `None` → 下拍重连。

Run: `cargo test -j 2 --features melsec --test melsec_client_e2e` → 4 用例全绿。

---

### T3：`melsecClient` — simulator 真对端

**Files**
- Create: 计划新增 `tests/melsec_client_sim_e2e.rs`

**Step 1 — RED**：

```rust
#[tokio::test]
async fn melsec_interops_with_simulator() {
    let Some(_sim) = spawn_simulator("melsec", CONFIG, 24106) else { return };
    // 点表：D100:u16(=4660) / D110:f32(=1.5) / M10:bool(=true)；QnU(3E) 与 iQ-R(4E) 各一轮
    // 断言 rtdata 三个值与 simulator 配置一致；写 D100=4321 后经 simulator REST(24186) 读回 4321
}
```

Run: `SIMULATOR_BIN=../simulator/target/release/simulator cargo test -j 2 --features melsec --test melsec_client_sim_e2e -- --nocapture`
**预期失败**（插件已实现后）：此测试首次编写时插件已能工作 → **它会直接通过**。
**这不是 TDD 违规**：本任务是**互操作验证**（证伪「mock 与实现一起读错」），不是新行为。
若它直接通过，说明 mock 忠实；若失败，暴露的是 mock 未覆盖的协议细节——此时按 RED→GREEN 处理
（先让测试表达正确行为，再修实现或 mock）。

**Step 2**：记录结果；3E 与 4E 两个 profile 都必须通过（L-8 的进制差异在此被真实对端检验）。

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

Run: `cargo test -j 2 --features fins --lib fins_client` → 先编译红（模块不存在），建空模块后断言红。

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

---

### T5：`finsClient` — 读写到 rtdata（mock：UDP + TCP 两种 transport）

**Files**
- Create: 计划新增 `tests/fins_client_e2e.rs`
- Modify: 计划新增 `src/plugin/builtin/fins_client/mod.rs`（`Source` impl + `inventory`）

**Step 1 — RED**：`fins_udp_read_roundtrip_to_rtdata`（mock UDP server 用库的 `FinsResponse`/`FinsHeader` 构造响应）。
**预期失败**：`source plugin not found: finsClient`。
**Step 2 — GREEN**：`Source::run` + UDP 传输 + 注册。

**Step 3 — RED**：`fins_tcp_read_roundtrip_to_rtdata`（mock TCP server：握手 → 数据帧）。预期失败于 TCP 未实现。
**Step 4 — GREEN**：`FinsLink::Tcp`（握手 L-11 + `TcpDecoder`）。

**Step 5 — RED**：写与回执（`{"tag","value"}` + 原生地址双契约；mock 返回 `11:03` → `Err`）。
**Step 6 — GREEN**：`handle_write`。

**Step 7 — RED**：越界地址 → `Null`（L-9）；**sid 配对**：mock 回一个错 sid 的响应 → 本次读失败而非取错值。
**Step 8 — GREEN**：`check_sid` 失败按读失败处理。

Run: `cargo test -j 2 --features fins --test fins_client_e2e` → 全绿。

---

### T6：`finsClient` — simulator 真对端（UDP + TCP）

同 T3 形态：计划新增 `tests/fins_client_sim_e2e.rs`，对 simulator `24960`（UDP）与 `24961`（TCP）各读字/位/f32，
写 DM100 → 经 REST(24187) 读回。**本任务的探针版已手动跑通**（`PROBE_DONE fins-tcp-sansio`），
自动化版本是把该探针固化为测试。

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

---

### T8：`dlmsClient` — 关联/批量读/写（mock + simulator）

**Files**
- Create: 计划新增 `tests/dlms_client_e2e.rs`、`tests/dlms_client_sim_e2e.rs`
- Modify: 计划新增 `src/plugin/builtin/dlms_client/mod.rs`

**Step 1 — RED**：`dlms_with_list_read_to_rtdata`（mock：AARE → DataList；**含一个 `DataError` 点 → `Null`**，L-14）。
**预期失败**：`source plugin not found: dlmsClient`。
**Step 2 — GREEN**：`Source::run`（关联 → with-list 分批 → 投递）。

**Step 3 — RED**：`dlms_write_denied_yields_422`（mock 回 `ReadWriteDenied`）。
**Step 4 — GREEN**：`set_request` + 回执。

**Step 5 — RED**：`dlms_reassociates_after_drop`（mock 断开 → 新连接上重新 AARQ → 恢复出数）。
**Step 6 — GREEN**：`AssociationStep` 非 `Established` 或 IO 错误 → 置未关联 → 下拍重连。

**Step 7 — simulator 真对端**：计划新增 `tests/dlms_client_sim_e2e.rs`——3 点 with-list（含 1 个不存在 OBIS）、
SET 后回读。配置里可写点必须带 `access: read_write`（L-13）。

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

Run: `SIMULATOR_BIN=… cargo test -j 2 --features iec104 --lib iec104_client` + `--test iec104_client_sim_e2e stop_leaves` → 全绿。

---

### T11：`iec104Client` — 读到 rtdata + 写回执（mock 104 slave + simulator）

**Files**
- Create: 计划新增 `tests/iec104_client_e2e.rs`（mock slave）、`tests/iec104_client_sim_e2e.rs`

mock slave：进程内最小 104 server（STARTDT ACT→CON、C_IC→ActCon + COT=20 全量点、
periodic COT=3 上送、命令方向 → ActCon|NEG）。帧编解码可用库的 `Apdu`/`Asdu`（pub）构造。

**Step 1 — RED**：`iec104_gi_and_spontaneous_to_rtdata`——启动后总召回 3 点（sp/nc/nb），
随后自发上送更新 nc 点；断言 rtdata 值与更新。
**预期失败**：`source plugin not found: iec104Client`。
**Step 2 — GREEN**：`Source::run`（连接 + start_receiving + on_started 触发总召 + 队列消费 → 投递）+ 注册。

**Step 3 — RED**：`iec104_write_awaits_activation_con`——mock 对 C_SC_NA_1 先**不回** ActCon，
断言回执在窗口内报 `Err("no activation confirmation")`；再回 ActCon（正）→ `Ok`；回 ActCon|NEG → `Err`。
**Step 4 — GREEN**：`handle_write` 等待 `CommandAck`（经同一队列，带 `ioa` 配对 + 超时）。

**Step 5 — RED**：`iec104_reconnects_and_resyncs_by_gi`——杀连接（mock 关 socket）→ mock 重新
accept → 断言恢复后**先收到一次总召**（L-5）且点值恢复。
**Step 6 — GREEN**：`on_connection_started` → 触发总召。

**Step 7 — simulator 真对端**：总召（`type_id=100` 回显 + 点值）+ 变化上送 + 遥控**负确认**断言
（simulator 命令方向只负确认 → 插件回执必须为 `Err`，**不得**断言成功）。

---

### T12：不阻塞 worker 断言（规范 §4.13.6）

**Files**: Create 计划新增 `tests/plugin_nonblocking_probe.rs`

对四个插件各一例：同一 runtime 内起 50ms 周期心跳 task，插件满负荷采集 3s，
断言心跳最大间隔 < 200ms。**四插件都是 async/拆层路线，此测试预期直接通过**——
它的价值是**回归防护**：若日后有人把某个调用改成阻塞的，此测试先红。
（RED 形态：临时在某个插件里塞 `std::thread::sleep(200ms)` 验证测试确实会红，再移除。）

---

### T13：收尾

1. `README.md` 插件清单 + 里程碑；`AGENTS.md` 模块表与验证规则；`docs/README.md` 索引；
   `docs/guides/plugin-development-guide.md` §2.3 现状清单加 4 行、§1.2 Source 列表、
   **§4.6 写命令一节按 C-4/C-5 更新**（补回执与 `{tag,value}` 契约——该节当前落后于代码）
2. `justfile`：`check-s7-eip` 旁新增 `check-protocols`（四插件 mock e2e）；CI `ci.yml`
   feature 列表加 4 个新 feature
3. 四项质量门：`cargo fmt --all --check` / `cargo clippy -j 2 --all-targets --features <all> -- -D warnings` /
   `cargo test -j 2 --all-targets --features <all>` / `RUSTFLAGS="-D warnings" cargo doc -j 2 --no-deps --features <all>`
4. 运行时自检：默认构建下 `GET /api/v1/plugins` 不含新插件且建实例报 `plugin not found`；
   带 feature 构建下含
5. simulator 真对端全套：`SIMULATOR_BIN=… cargo test -j 2 --features "iec104,melsec,dlms,fins" --test *_sim_e2e`

---

## 六、风险与未覆盖

| 风险 | 应对 |
|---|---|
| **`iec104` 库的生命周期缺陷**（L-2：无 Drop、drop 后任务常驻） | T10 用显式 stop 路径规避并加回归测试；若上游修复则简化。**不修改上游库**（遵循上游库缺陷处置策略：先插件侧规避） |
| `iec104` 回调内阻塞会卡死接收循环（L-1） | T10 的 50ms 断言把这条约束固化成测试 |
| `iec104` 的写回执只能证到「对端 ActCon」，证不到「执行成功」 | 文档写明语义；simulator 只负确认，正向 ActCon 仅 mock 覆盖 → **真机未验** |
| MELSEC/FINS 批量读受对端 extent 限制（L-9） | 按点表分批；越界作为坏值用例 |
| DLMS 的 scaler/unit、GBT、GMAC/加密、HDLC/P1 不在首版 | 明示为未覆盖；GBT 返回 `Null` + 计数 |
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
| T0 Step 3–4 | — | 待执行 |
| T1–T13 | — | 待执行 |

> **关于 T0 的前置执行**：Step 1–2 是在计划撰写阶段按 TDD 走的，目的不是提前写代码，
> 而是**用真实执行检验计划本身**——RED 的失败输出与 §五 T0 所写逐字一致，证明 C-7 是
> 真实缺陷（不是纸面推断），且任务里的「预期失败」确实可对照。这是对计划可执行性的验证。


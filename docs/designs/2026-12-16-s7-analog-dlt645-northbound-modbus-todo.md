# 协议面缺口 TODO：S7 模拟量区 / DL-T 645 / 北向 Modbus Slave

> **状态**：partially-implemented（T3.1a/T3.1b/T3.1c + T3.2a–T3.2f 已落地；T3.3 待实施）
> **日期**：2026-12-16
> **实施**：2026-12-16（T3.1a/T3.1b 同批落地；同日 T3.1c 以独立插件 `s7ppiClient` 落地，feature `s7ppi`；T3.2a–T3.2e 以独立插件 `dlt645Client` 落地，feature `dlt645`；同日 T3.2f 在 `../simulator-v2` 落地 `protocol: dlt645` 从站并补跨仓 e2e；T3.3 未开工）
> **代码**：`src/plugin/builtin/s7_client/address.rs`、`src/plugin/builtin/s7ppi_client/`、`src/plugin/builtin/dlt645_client/`、`tests/s7ppi_e2e.rs`、`tests/s7ppi_sim_e2e.rs`、`tests/dlt645_e2e.rs`、`tests/dlt645_sim_e2e.rs`；simulator-v2 `crates/simulator/src/dlt645/`、`tests/dlt645_e2e.rs`、`examples/faces/dlt645.yaml`
> **遗留**：1997 版、T3.3 北向 Modbus TCP/RTU Slave；T3.1c 批量读合并与真机电气验证
> **来源**：ThingsGateway（Apache-2.0）借鉴评估的第二轮。第一轮（采集组调度 + 写后回读）已收口，见 [2026-12-16-thingsgateway-borrowings-todo.md](2026-12-16-thingsgateway-borrowings-todo.md)。
> **参考源**：`../Protocol-Research/Foundation/src/`（ThingsGateway 驱动库，已 clone）、`../Protocol-Research/ThingsGateway/`、`../simulator/`（v1）、`../simulator-v2/`
> **裁决编号**：本文的 **D1–D6 是文内局部编号**，与第一轮文档的 D1–D5 无关。

## 0. 结论与优先级

| 优先级 | 项 | 为什么 | 预计 |
|---|---|---|---|
| ~~P1~~ → **暂缓** | T3.1 S7 AI/AQ 模拟量区 | **跨语言调研推翻了初稿判断**：0x06/0x07 很可能是 **PPI（S7-200 串口）** 区码，而 rs-iot 插件只跑 S7comm/TCP；`snap7-client`（现代 Rust TCP 实现）的区域表**根本没有**这两个码（§1.2） | 见 §1.3 拆项：只修提示 0.2 天；PIW/PQW(0x80) 0.5 天；PPI 与 200Smart 寻址另立项 |
| **P1** | T3.2 DL-T 645-2007（+1997 待定） | rs-iot 全仓零命中；**Rust 生态没有可用库**（§2.1 已调研）→ 必须自研，宜早立项；国内集抄刚需 | 大（4–6 天） |
| **P2（后期）** | T3.3 北向 Modbus TCP/RTU Slave | `AGENTS.md:16,20` 已把它列为「未来北向」；**成本比预想的低**：`tokio-modbus` 自带 `server`，我们已在依赖树里（§3.1） | 中（3–4 天） |

**本轮明确不做**（避免顺手扩面）：

- **C/T 定时器计数器区**：早先已裁决不做（`src/plugin/builtin/s7_client/mod.rs:94`「counter/timer（`C`/`T` 区）不支持」+ `address.rs:56` 的拒绝分支）。本文不重开。
- **OPC DA 进核心**：已有正确形态 `examples/ext-plugin-opcda-go/`（Go + COM 经 sidecarClient bridge）。ThingsGateway 的 `OpcDa` 也是 Windows COM 专属，不移植进 Rust。
- **逐行搬运 C#**：`.NET` 代码无法编译进 rs-iot，且驱动文件头声明「遵循本仓库开源协议**及附加协议**」。本表所有条目一律**照国标/厂商协议自研 + 用其地址文法与帧样例当测试向量**。

## 1. T3.1 — S7 模拟量区：跨语言调研后**降级**（原 P1 → 暂缓）

> **实施状态（2026-12-16）**：T3.1a（提示更正）+ T3.1b（PI/PQ 0x80 只读）**已落地**；T3.1c（PPI 串口）**已按方案 A 以独立插件 `s7ppiClient` 落地**（feature `s7ppi`，见 [S7-200 PPI/MPI 属独立协议](../decisions/2026-12-16-s7-ppi-mpi-separate-protocol.md)）；T3.1d（200Smart 寻址查证）**不做**（仍未验证）。证据见 §1.4 与 `docs/designs/2026-11-01-protocol-semantics-audit.md` §9.2 的 S-13 行。
> **2026-12-16 第二轮补充**：T3.1c 的一条依据（「Rust 无 PPI 实现」）已被推翻，且 simulator-v2 已建成
> PPI 从站并通过 python-snap7 / rs-snap7 两套客户端互认，见 §1.3b。
> **2026-12-16 第三轮（方案 A）**：决定不 fork `rs-snap7`，把 simulator-v2 已三方互认的自研 clean-room codec
> 移植进 rs-iot 新插件 `s7ppiClient`；位访问、`AIW/AQW` 上界、写后回读与插件级 e2e 均已落地，批量读合并仍待（见 §1.3b）。

### 1.1 现状（已验证）

rs-iot 在**配置期**直接拒绝这些区（`src/plugin/builtin/s7_client/address.rs`）：

| 拒绝点 | 行 | 现提示 |
|---|---|---|
| `T` / `C` | `:56` | 改 DB 区镜像（早先已裁决不做，不重开） |
| `P*`（PIW/PQW） | `:61` | 改 I/Q |
| `AI` / `AQ` | `:66` | 改 I/Q 或 DB 区镜像 |
| `SM` | `:71` | 无提示 |

初稿把「`tokio-s7` 已定义区域码」当成低成本缺口的依据（`~/.cargo/git/checkouts/tokio-s7-*/b04826c/src/types.rs:95-102`：`SystemFlagsOf200Family = 0x05`、`AnalogInputsOf200Family = 0x06`、`AnalogOutputsOf200Family = 0x07`），只是 `from_first_char` 缺解析入口（`types.rs:179-189`）。**这个推断不成立**，见 §1.2。

### 1.2 跨语言调研（2026-12-16，第二轮）

按你的要求核查主流语言实现是否**真的**支持 S7-200 的 AI/AQ 区读写。关键区分：**rs-iot 的 `s7Client` 只跑 S7comm over ISO-on-TCP（102 端口）**，而 S7-200 家族的**经典型号只有 PPI/MPI 串口**，无以太网。所以「某库枚举里有 AI/AQ」≠「S7comm/TCP 能读 AI/AQ」。

| 语言 / 库 | AI/AQ（0x06/0x07） | 传输 | 证据 |
|---|---|---|---|
| **Rust `snap7-client` 0.1.7**（现代维护中的纯 Rust S7 库） | **完全没有** | TCP（含 S7comm-plus） | `src/proto/s7/header.rs:30-41` 的 `Area` 枚举只有 `0x80/0x81/0x82/0x83/0x84/0x85/0x86/0x1C/0x1D`；`TryFrom<u8>` 其余值一律 `UnsupportedArea`（`:43-58`） |
| **Rust `tokio-s7`（我们的 fork）** | 枚举有，**解析器不认**，插件层拒绝 | TCP | `types.rs:95-102` 有码；`from_first_char`（`types.rs:179-189`）只认 `I/Q/M/D/V/T/C` |
| **C/C++ snap7（经典库）** | 未在其 S7comm 区域表中见到 `0x06/0x07`（**未验证**：本轮 GitHub API 配额耗尽，未能读其头文件原文） | TCP | — |
| **Python `python-snap7`** | 相关 AI/AQ 用法出现在 **PPI（串口）** 客户端一侧（**未验证**：同上） | PPI 串口 / TCP | — |
| **Java（`automator`/`s7connector` 一族）** | 有「200 系列」区域码 | 含 **PPI 串口**支持 | **间接证据**：我们 fork 的 `S7Area` 注释写着「注意：Java 中 0x80 对应 byte 的 -128」「等价于 Java 的 `from(byte)`」（`types.rs:101,160`）⇒ 这套枚举是**从支持 PPI 的 Java 库移植**来的，其 0x03/0x05/0x06/0x07/0x1E/0x1F 带的是 **200 系列 PPI 语义**，不是 S7comm/TCP 语义 |
| **C# ThingsGateway（Apache-2.0）** | **有**，且**真的写进 TCP 请求项** | **仅 `TcpClient`** | `S7/SiemensS7Master.cs:34-37` `SupportedChannelTypes() => [ChannelTypeEnum.TcpClient]`；`S7/Core/S7Send.cs:143,187` 把 `(byte)address.DataCode` 原样写入 read/write 项；`SiemensS7Address.cs:159-176` 解析 `AI/AQ` + `AIB/AIW/AID/AIX` |

**读法**：唯一在 TCP 上真发 0x06/0x07 的参考实现是 ThingsGateway（自研 TCP 帧，非 snap7 封装）。它是**可用线索，不是正确性证明**——本轮无法实机验证西门子 PLC 是否会正常应答（无 200/200Smart 设备，两个仿真器也都只有 `Db/Mk/Pe/Pa` 四区：`simulator-v2/crates/simulator/src/s7/config.rs:31-39`、`simulator/src/s7/config.rs:182-190`）。同时**至少三个主流 TCP 实现（snap7、snap7-client、我们 fork 的解析层）不提供这些码**，这个不对称本身就是强信号：`0x06/0x07` 很可能只在 **PPI** 上有意义。

**结论**：把 T3.1 当成「补个地址解析就行、1 天」的 P1 是**错的**。要么它是「PLC 直接回错/回 0」的静默陷阱，要么它需要的是**整套 PPI 串口协议**（SD1/SD2 帧、RS-485、总线仲裁），两者都不是小改动。

### 1.3 重新拆项

| ID | 项 | 依据 | 判定 |
|---|---|---|---|
| **T3.1a** | **只修错误提示**（把 AI/AQ/SM 的拒绝理由改准确：说明属 S7-200 PPI 语义 / 需串口，并指向 `%IW`/`%QW`（S7-1200/1500 模拟量的正确入口）与 DB 镜像） | 零协议风险，纯文本；现有提示对 200 系现场是误导 | **做**（0.2 天）。这是本轮唯一无争议的产出 |
| **T3.1b** | `PIW/PQW` → `DirectPeripheralAccess = 0x80` 直读外设 | **0x80 是 S7comm/TCP 的合法区码**：`snap7-client` 与我们的 fork 都定义它（`header.rs:32`、`types.rs:102`） | **可做**（0.5 天含测试）。老 300/400 模块直读有需求；仿真器侧 `snap7-server/src/store.rs:129 register_area(area_code: u8, size)` 是**通用的**，注册 0x80 面即可自测 |
| **T3.1c** | S7-200 系（含 AI/AQ/SM/V）**PPI 串口**支持 | 需要新 transport + 新协议（PPI 帧、总线仲裁、SD1/SD2），与现有 tokio-s7 TCP 插件**不同物种**。**验证前提已变化**：Rust 有 `rs-snap7` 的 PPI 模块，simulator-v2 也已建成 PPI 从站（§1.3b） | **已实施（2026-12-16，方案 A）**：新插件 `s7ppiClient`（feature `s7ppi`）移植 simulator-v2 自研 clean-room codec（不依赖/fork `rs-snap7`），覆盖 `AI/AQ/SM/V/I/Q/M/S/C/T` 读写、位访问、`AIW/AQW` 上界、写后回读；插件级 e2e 对 simulator-v2 `s7ppi` 从站通过（`tests/s7ppi_e2e.rs` + `tests/s7ppi_sim_e2e.rs`）。**批量读合并未做**（simulator-v2 从站与 python-snap7/rs-snap7 两套参考客户端均按单 item/PDU 收发）。决策：[2026-12-16-s7-ppi-mpi-separate-protocol.md](../decisions/2026-12-16-s7-ppi-mpi-separate-protocol.md) |
| **T3.1d** | S7-200 **Smart**（有以太网、走 S7comm）的模拟量寻址到底是 `%IW`（过程映像，rs-iot 现在就能读）还是 `AIW`+0x06 | **未验证**（配额耗尽，未取得权威寻址表） | **前置调研项**（0.5 天，读文档/借设备）。**这一条决定 T3.1 整块要不要复活** |

### 1.3b T3.1c 后续调研结论（2026-12-16 第二轮，推翻 ADR 初稿的一条依据）

ADR §3 原文写「未见现成 Rust PPI 实现（无正面线索）」——**这条是错的**。逐语言核查（源码级）：

| 语言 | 项目 | PPI/MPI | 许可 |
|---|---|---|---|
| Python | `python-snap7` 3.8.0 | ✅ 官方 `s7[ppi]` extra（3.2 起），3.0 起重写为**纯 Python** | **MIT**（PyPI 核对） |
| **Rust** | **`rs-snap7` 0.1.0** | ✅ **`ppi = ["dep:serialport"]`**，`src/ppi/{mod,frame}.rs` 492 行，`PpiArea::Ai=0x06`/`Aq=0x07` | **MIT** |
| Go | `robinson/gos7` | ⚠️ 有 `ppiclient.go`/`mpiclient.go`，README 自陈 *under construction* | 未查 |
| Go | `zgwit/go-plc` | ✅ `siemens/ppi.go` | 未查 |
| Node.js | `st-one-io/nodes7` | ✅ README：ISO-on-TCP **or MPI/PPI/DP USB adapters** | 未查 |
| C | `libnodave` | ✅ MPI/PPI 逆向鼻祖 | LGPL（搜索命中，未逐字核实） |
| Java | `Apache PLC4X` | ❌ 不支持 S7-200（issue #2247） | Apache-2.0 |
| C# | ThingsGateway / Sharp7 | ❌ TCP-only | Apache-2.0 |

Rust 侧穷尽性：crates.io 关键词 `ppi` 命中且描述含 S7/Siemens 的 crate = **0**；逐个查 5 个
S7 crate 的 git tree（`fieldr`/`turbos7`/`rust7`/`s7-comm`/`s7`），串口相关文件 = **0**。
即 **Rust 有且仅有 `rs-snap7` 一个 PPI 实现**，Java/C# 的开源主流库反而都没有。

**`rs-snap7` 质量评估（源码审查 + 实测）**

成立的部分（已验证）：`cargo check/test --features ppi` 通过；区码表与上游 `python-snap7`
`3.4.0→3.8.0` **逐字节相同**（`git diff` 为空 = 移植没过时）；MIT 且 `NOTICE` 写明上游 commit。
一处**比上游更安全**：`exchange(pdu, replay_safe)` 让写请求永不重传，上游 `ppi.py` 不区分读写、
ACK 丢失时会重发写。

不足以「直接当依赖」的部分（最终决定：既不依赖也不 fork，仅作第三方互认/协议对照；rs-iot 采用 simulator-v2 自研 clean-room codec）：
- **R2 作者孤岛**：1 star / 0 fork / 1 contributor / 52 commits，created 2026-11-08、last push **2026-11-09（两天活动后沉寂至今）**。
- **R1 零真机验证**：5 个测试全是 `Fake` mock port。
- **R4 同步串口**：PPI 路径用 blocking `serialport`（全模块无 tokio）；rs-iot 插件面是 tokio，需 `spawn_blocking` 包裹（已有先例 `src/api/routes_history.rs:237`）。
- **R5 无批量、无位访问**：`read_request(…, &[address])` 恒单 item，且 ppi 模块无 `Bit` 路径 ⇒ 每点一次完整令牌交换（PPI 9600/19200 下是吞吐天花板），`SM0.0` 这类**位**读不了。
- **R6 AI/AQ 无上界校验**：`PpiArea::Ai/Aq` 复用 `Area::Markers`，`Address::new` 只校验 24 位空间 ⇒ `AIW` 越界（实机只到 AIW62 量级）**配置期拦不住**，必须插件层自补。
- 工具链：edition 2024 / rust 1.95（rs-iot workspace 是 edition 2021 / 1.96）。edition 是 per-crate、跨 edition 依赖合法，本机实编通过 ⇒ **不是障碍**。

**已建成的验证手段（本轮最大产出）**

simulator-v2 新增 `protocol: s7ppi` 从站（提交 `89d7022` / `88a7d9c`，决策 D86/D87），
`crates/simulator/src/s7ppi/`。**三方互认已完成**：

| 层 | 结果 |
|---|---|
| 单元（帧/PDU/影像/会话，含 E5→轮询时序） | 38 passed |
| `socat` pty 上用手算字节的独立 master | 2 passed |
| **python-snap7 自己的 `PPIClient`** | 3 passed（8 项断言） |
| **`rs-snap7` 的 `PpiClient`（手工）** | **7/7 PASS** |
| 8E1 配置缺省（pty 测不出，改在 sim-core 断言） | 1 passed |

两套第三方客户端读到的字节完全一致：`AI=03e8f830`、`AIW0=1000`、`AIW2=-2000`（负值走符号路径）、
`V0=7`、`SM0=0`、写后 `4660`、未映射 `AQ` 回 S7 条目错误 `0x0A` 而非挂死或回零。
过程中还抓出从站侧一个真实缺陷（应答 transport size 回显请求，两个客户端都拒收）——
说明这套互认确实在做协议裁判，不是自证。

**对 ADR 的三处修正**（详见 ADR 同步更新）
1. §3 依据表：删「未见现成 Rust PPI 实现」，替换为上表。
2. §4 出路表：sidecar 首选由 `libnodave`(C) 改为**移植 simulator-v2 已三方互认的自研 clean-room codec**
   （同语言、tokio 生态、零新增依赖；不依赖/fork `rs-snap7`）；`gos7`/`python-snap7` 桥接降为次选。
3. §5 触发条件：「出现**可信的** Rust PPI 实现」记为**弱命中**（代码存在且质量可用，真机证据缺失）；
   强触发条件改为「拿到 PPI 真机，或以 simulator-v2 的 `s7ppi` 从站完成 rs-iot 插件级互通」。

**T3.1c 立项时列出的四件**（都不在 ADR 原始决策里，是实测出来的；方案 A 落地时逐项处置）
① 批量读合并（R5）——**未做**：simulator-v2 从站与 python-snap7 / rs-snap7 两套参考客户端都按单 item/PDU 收发，合并需先扩展从站或取得真机证据；
② `SM`/`I`/`Q`/`M`/`V`/`S` 的位访问（R5）——**已做**（配置期校验位号 0..=7 与区窗口）；
③ `AIW0..AIW62` / `AQW0..AQW30` 配置期上界（R6）——**已做**（越界/奇数/非 16 位类型配置期拒绝）；
④ 用 `s7ppi` 从站做 **rs-iot 插件级** e2e——**已做**（`tests/s7ppi_e2e.rs` 进程内 mock + `tests/s7ppi_sim_e2e.rs` 对 simulator-v2 从站）。

**仍未验证**：T3.1d（200 Smart 走 S7comm/TCP 时模拟量寻 `%IW` 还是 `AIW`）——两轮都没拿到
西门子寻址表原文，仍是 T3.1 整块是否复活的闸门。

### 1.4 验收（仅 T3.1a/T3.1b）

- T3.1a：`validate_address` 的拒绝文本含「PPI / 串口」与替代方案；新增/更新单测断言错误文案（防漂移）；模块头地址语法节（`src/plugin/builtin/s7_client/mod.rs` kind 与地址语法）同步。注：`pluginSchemas.ts` 的 s7Client 段**没有**地址字段（地址在设备模型点表里），无需改前端。
- T3.1b：`PIW<n>`/`PQW<n>` 解析出 `(0x80, byte, count)`；**golden 字节**逐字节断言请求项（区码 0x01 段的 `address_bits = byte<<3`，同 I/Q）；`simulator-v2` 补 0x80 面后跑通读；既有 `tests/s7_e2e.rs` 不回归。
- 不做 T3.1c/T3.1d 前，**不得**在文档/前端宣称支持 S7-200 AI/AQ。

**T3.1c（已落地）验收**：`s7ppiClient` 独立 feature `s7ppi`（`Cargo.toml`）；地址/类型/区窗口单测见
`src/plugin/builtin/s7ppi_client/points.rs`；进程内从站 e2e 见 `tests/s7ppi_e2e.rs`（读全区/写回读/条目错误/只读拒写/断链重连）；
对 simulator-v2 `s7ppi` 从站的跨仓 e2e 见 `tests/s7ppi_sim_e2e.rs`（10 区 × 全部合法类型的 56 组读写矩阵，
以及未映射读、越界写、从站重启、暂停超时异常路径）；非阻塞探针见 `tests/plugin_nonblocking_probe.rs`。

### 1.5 关键风险：无对端（已核实；PPI 部分已被 §1.3b 更新）

两个仿真器的 **S7comm/TCP** 面只实现 4 区（`0x84/0x83/0x81/0x82`）；但 `snap7-server/src/store.rs:129` 的 `register_area(area_code: u8, …)` 接受任意区码，故 **0x80（T3.1b）可以低成本补面**。

**本节的「0x06/0x07 补面没有意义」结论已被 §1.3b 取代**：当时判断的依据是「只能按猜测造对端」，现在 PPI 对端是**按协议规格实现并经两套第三方客户端互认**的（simulator-v2 `s7ppi` 面），不再是猜测。仍然成立的是：**真机电气与时序不可达**（pty 不承载校验位）。

## 2. T3.2 — DL/T 645 电表规约

> **实施状态（2026-12-16）**：T3.2a–T3.2e 已落地——`src/plugin/builtin/dlt645_client/`
> （`frame.rs` / `address.rs` / `link.rs` / `mod.rs`），feature `dlt645 = []` 独立开关（按 D1 只做
> 2007、按 D2 不并入 `proto-extra`），串口 8E1 与 TCP 均支持，`WriteAcl`/`verify_write`/写回执接入
> 双总线。单测 15、进程内 TCP/PTY 从站 e2e 6、非阻塞探针 1 全绿。**T3.2f 也已落地**：
> `../simulator-v2` 新增 `protocol: dlt645` 从站（TCP 缺省 + `transport: rtu` 串口，DI 格式表
> 镜像本插件，见 simulator-v2 D88），本仓 `tests/dlt645_sim_e2e.rs` 5 例对真从站全绿——覆盖
> 33 个 DI 点位的格式矩阵读写、错误密码/未映射 DI/模型拒绝写异常路径、从站重启重连与
> socat PTY 串口互通。

### 2.1 Rust 生态调研（已验证，2026-12-16）

| 渠道 | 检索 | 结果 |
|---|---|---|
| crates.io | `q=dlt645`、`q=645`、`q=dlt`、`q=645-2007`、`q=iec-62056` | **零命中**（全是无关 crate：`dlt` 是相机标定 / `dlt_log` 是 AUTOSAR DLT） |
| crates.io 直取 | `GET /crates/dlt645` | 无此 crate |
| GitHub | `dlt645 language:rust` | **3 个**：`lighkLife/iot-device-simulator`(3★)、`fdxxw/rs-dlt645`(2★，**无 license / 无描述 / 未发布到 crates.io**)、`xzyvv/gateway-platform`(0★，个人项目) |

结论：**没有可依赖的成熟库**。参照组——同属电能表域的 DLMS/COSEM 反而有 4 个 crate（`dlms-cosem-kit` 0.4 等，rs-iot 已在用）。所以 DL-T 645 必须自研，这与「抄一个库」的路线冲突，**必须按自研排期**。

**许可证红线**：`fdxxw/rs-dlt645` 无 license ⇒ 默认 **all rights reserved**，**不得**参考其源码、不得复制其测试向量。可用参考只有 ThingsGateway（Apache-2.0）与国标 DL/T 645-1997/2007 文本本身。

### 2.2 两代规约的范围裁决

ThingsGateway 只有 **2007**：`Foundation/src/ThingsGateway.Foundation.Dlt645/Dlt645/`（`Dlt645_2007Master/Message/Send/Address/BitConverter/ControlCode/PackHelper`），全目录 `grep 1997` **零命中**；网关侧封装 `Plugin/src/ThingsGateway.Plugin.Dlt645/Dlt645_2007/`。传输支持 `TcpClient` / `TcpService` / `SerialPort`。

| 方案 | 范围 | 取舍 |
|---|---|---|
| **①（推荐）** | **先 2007**，把 1997 留作 `version` 字段的第二个分支 | 2007 是新装表 mainstream；先把帧/地址/数据标识解析做扎实 |
| ② | 2007 + 1997 同期 | 1997 的数据标识是**另一套 2 字节 DI**、无 e 数据域加密、前导码/校验略有差异；同期做等于两个插件的调试量 |

**D1**：默认走 ①。若现场存量老表以 1997 为主（老式机电/早期电子表），改成 ②。

### 2.3 架构落位（不新增依赖）

沿用本项目已验证的 **route B（sans-I/O 协议核 + 自建 tokio 传输）**，与 `fins_client`、`dlms_client` 同构：

- `src/plugin/builtin/dlt645_client/{mod.rs, frame.rs, address.rs, link.rs}`：`frame.rs` 纯编解码（`68 A A A A A A A A A A 68 C L DATA CS 16`、地址 BCD + 0x33 加偏、数据域 +0x33、CS 算术和）；`link.rs` 走串口/TCP 帧同步与超时；`address.rs` 做 DI 数据标识解析与校验。
- **feature：`dlt645 = []`**（零依赖，先例 `pmu = []` 已证明纯自研协议可以无依赖）。**不进 default**；是否并入 `proto-extra`（现 `[features] proto-extra = ["iec104","melsec","dlms","fins"]`）见 **D2**——建议先**不并**，避免改变既有 CI 语义。
- 串口：`tokio-serial = "5.5"` 已是无条件依赖（`Cargo.toml:116`，因 lua serial 需要），**无新增依赖**。参数校验与退避复用 `iec101_client` 的既有写法（`baud` 300..=4_000_000、`data_bits`/`parity`/`stop_bits`、`reconnect` 与 `CancellationToken` 竞争）。
- 装配/点表：走 `model::expand::expand_with_acl`（T2.4 的 `WriteAcl` 自动生效），`ChildSpec.value` 用 `dlt645:{di}[:{type}]` 形态或 `address`/`tag` 双契约（对齐 `s7Client`/`modbusClient` 的 F-1 惯例）。
- 写命令：读-写-校验走 T2.1–T2.5 的 `write_verify`（**默认 false**，与其他新接入协议一致）；广播校时（0x08）与冻结（0x16）作为独立 `cmd` 而非写点，避免伪造「写入已生效」语义。
- 指标：`StatTracker` 实例级 tick + `extra`（` associate/校验失败/CRC 错帧`计数），per-device 采集组沿用 T1.x 的 `GroupScheduler`。

### 2.4 任务分解与验收

| ID | 任务 | 验收 |
|---|---|---|
| T3.2a | `frame.rs` 纯编解码（读数据 0x11、写数据 0x14、地址、BCD+0x33、CS） | **已实施**：`frame.rs` 含读请求/读响应/写请求 golden（按 2007 国标字节推导）、坏 CS 重同步、前导 FE 与分片解码测试；回显码表按附录 C |
| T3.2b | `address.rs` DI 解析（电能量/最大需量/电压电流功率/频率/表号/费率） | **已实施**：能量/费率/结算日、最大需量及时间、电压/电流/功率/功率因数/频率、表号/通信地址/ASCII 参数、常用可写参变量；未知 DI 与 FF 数据块在装配期 warn 跳过 |
| T3.2c | `link.rs` 串口 + TCP 客户端、超时、异常应答帧（ERR=01/02/04…） | **已实施**：串口（8E1，缺省 2400）与 TCP 共用帧交换；超时/EOF/坏帧拆链重连，ERR 异常应答保留链路；`CancellationToken` 可中断读写 |
| T3.2d | `Source` 装配 + `WriteAcl` + `verify_write` | **已实施**：`tests/dlt645_e2e.rs` 6 例（多 DI 读、写回读、只读拒写、密码 0x04 异常保留会话、坏 CRC 重连、PTY 串口读写）；`verify_write` 缺省 false、超时/失败分类入 `VerifyMetrics` |
| T3.2e | 文档/前端/schema/feature 表 | **已实施**：`pluginSchemas.ts` 增 `dlt645Client`、默认值镜像锁、`just check-dlt645`、插件清单/测试手册/README/AGENTS 同步；`ADDR_VALUE_APPS` 已登记 |
| T3.2f | **simulator-v2 增 DL/T 645 从站面** | **已实施**：`../simulator-v2` 新增 `dlt645` feature 与 `protocol: dlt645` 面（`crates/simulator/src/dlt645/{frame,di,config,server}.rs`：2007 帧层 + 附录 A 单 DI 表 + 1/2/3/4/5B BCD / BCD 数字串 / ASCII / 最大需量编解码；TCP 缺省与 `transport: rtu` 2400 8E1 串口；写密码与模型写回 ack）；`dlt645` 单元 14 + `dlt645_e2e` 4 例（手写 master 打 TCP/PTY + 异常/生命周期）+ 示例面 `examples/faces/dlt645.yaml`；本仓跨仓 `tests/dlt645_sim_e2e.rs` **5 passed**（33 点 DI 格式全矩阵读写、错误密码 ERR=0x04、未映射 ERR=0x02、模型拒绝写后同会话续写、重启重连、PTY 串口），`RS_IOT_REQUIRE_TEST_FIXTURE=1` 实跑 |

**注**：T3.2d 的进程内 e2e 仍保留为快速回归（测试内手写从站 mock，照 `tests/modbus_write_verify_e2e.rs` 的裸字节 mock 范式）；真对端由 T3.2f 的 `tests/dlt645_sim_e2e.rs` 对 simulator-v2 从站承担，两者不得互相替代。

## 3. T3.3 — 北向 Modbus TCP/RTU Slave（后期）

### 3.1 成本比预想的低（关键发现，已验证）

`AGENTS.md:16,20` 与 `docs/architecture.md:21` 已登记「未来北向 UA Server·DA·Modbus slave·104」，rs-iot 现在**一个北向 server 插件都没有**（`src/plugin/builtin/` 只有 `lua_north` 是 pull 型 Sink）。

两条现成条件：

1. **`tokio-modbus` 0.17 自带 server**：`src/server/{mod,tcp,rtu,rtu_over_tcp,service}.rs`，feature `tcp-server`/`rtu-server`/`rtu-over-tcp-server`（`$REG/tokio-modbus-0.17.0/Cargo.toml:66-94`）。rs-iot 已依赖 `tokio-modbus = { version = "0.17", default-features = false, features = ["tcp","rtu"] }`（`Cargo.toml:113`）⇒ **打开 server feature 是零新增依赖**，`rtu-server` 所需 `tokio-serial` 也已在树内。
2. 参考实现有**两份自己的**：`simulator/src/modbus.rs`（v1，`rmodbus` 0.12 server，`ModbusContext`/`ModbusStorageFull`）与 `simulator-v2/crates/simulator/src/driver_modbus.rs`（760 行，自研 MBAP + `dispatch_pdu` + `probe_frame`）+ `driver_rtu.rs`（381 行，CRC16）。

所以「抄 simulator」这个判断成立，但要抄的是**帧分派与 FC 覆盖**，不是数据面：

| 面 | 可直接复用 | 必须重写 |
|---|---|---|
| 帧/FC | `driver_modbus.rs:316 dispatch_pdu`、`:297 probe_frame`、`:346 success/:355 exception`、RTU CRC16 | — |
| 数据源 | — | v1/v2 都从 `SharedPoints`/`SimulationState` 取；rs-iot 要读 **lux `rtdata:<devid>`**（唯一数据交汇点） |
| 写回 | — | v1/v2 写只落自己存储；rs-iot 必须把上位机写**转成 `CtlMessage` 投南向实例** |
| 存储 | — | 需要 `tag ↔ 保持寄存器/coil` 的地址映射表（v1/v2 是配置文件里的 mapping，rs-iot 要走 `InstConfig.app_config` + 物模型） |

### 3.2 契约与数据流（需先定，D3）

`Sink` 契约：`src/plugin/traits.rs:37-50`，`run(ctx, inst, rx, cmd_rx, token)`。但 `InstanceManager::start_sink` **把样本发送端丢了**：

```
src/plugin/instance.rs:225   let (_sample_tx, sample_rx) = mpsc::channel::<Sample>(64);
```

⇒ 现状是**北向只能 pull（自己查 lux），不能靠 hub push**（`luaNorth` 正是这么做的）。这决定了形态：

- **D3 推荐**：北向 Modbus slave 走 **pull + 现算**：每收到一次 FC03/FC04 读请求，从 lux `rtdata` 取当前值编码回帧。**不引入第二个缓存**（避免与 rtdata 抢真相，也避免 `docs/architecture.md` 已登记的 GlobalData 式技术债扩大）。
  - 代价：每次读请求一次 lux 往返。收益：无一致性问题、无脏写。
  - 高频轮询场景（上位机 100ms 扫全表）实测后再决定是否加「短 TTL 快照」（`db::stat` 的 TTL 缓存有先例：`docs/designs/2026-08-26-history-review-fix-plan.md` F6/M6）。
- 写路径：北向收到 FC05/06/15/16 → 反查 `tag` → `CtlRegistry::send(南向实例, CtlMessage{cmd:"write"})`。`start_sink` 已像 source 一样 `ctl_registry.register(&id_key, cmd_tx)`（`instance.rs:239`），故**下行总线不变量保持**（写必经 `CtlRegistry`）。
  - 回执：北向要「写成功才回 ACK 帧」需 `declare_write_ack` + `finish_write`，但那是**南向实例**的能力声明；北向需自己等南向 ack 再答 Modbus，注意 `routes_command.rs:30` 的 `WRITE_ACK_TIMEOUT = 12s` 与 Modbus 主站典型 1–3s 超时严重不匹配 ⇒ **D4**：北向写默认「先答 ACK 再异步下发」还是「等南向 ack（≤N ms）后决定异常码」？推荐**可配**，默认异步 + 失败计入 `extra`（工业现场宁可由上位机重发，也不要让从站在总线上沉默到超时）。
- 质量：坏值（`Null`）如何呈现给主站——**D5**：推荐返回 `Illegal Data Address`（0x02）而非伪造 0，并在 `extra` 计数；不照抄 v1/v2（仿真器造数据，rs-iot 报真值）。

### 3.3 任务分解

| ID | 任务 | 备注 |
|---|---|---|
| T3.3a | 地址映射面定稿：`app_config.maps: [{register:"holding:0", tag:"<devid>.<tag>", scale?, type?}]` 或 tag 序自动分配 | 与 `simulator-v2` 的 `mappings` 文法对齐，便于互测；**先出 schema 再写码** |
| T3.3b | `modbusSlave` Sink 骨架：TCP server（`tcp-server` feature）+ 会话循环 + 优雅停机 | 监听端口冲突须 `Failed` 且不影响其他实例 |
| T3.3c | 读面：FC01/02/03/04（pull rtdata + 类型编码，字节序沿用 modbusClient 的 4 种 order） | 32 位量的字序必须与南向 `modbusClient` 一致，否则自环对不上 |
| T3.3d | 写面：FC05/06/15/16 → `CtlRegistry`；`rw=r` 拒（复用 T2.4 `WriteAcl`）；D4 语义 | 只读点必须回异常码，不得静默接受 |
| T3.3e | RTU slave（`rtu-server`）与 RTU-over-TCP | 半双工；帧界定沿用 v2 `probe_frame` 思路 |
| T3.3f | 指标与运维：`extra`（在线主站数、请求 RED、异常码分布、坏值次数） | 北向实例也应写 `stat:<inst>` |
| T3.3g | 用 `simulator-v2` 的 Modbus **master** 面做互测 | v2 是主站、rs-iot 是从站，方向刚好互补，**零新增工装** |

## 4. 待裁决（不动代码的前提）

| ID | 问题 | 推荐默认 |
|---|---|---|
| D1 | DL/T 645 是否同期做 1997 | **只做 2007**，1997 留作 `version` 分支（存量老表为主时改 ②） |
| D2 | `dlt645` feature 是否并入 `proto-extra` | **先不并**（保持既有 CI 语义），稳定后再议 |
| D3 | 北向 slave 取数形态：pull 现算 vs 自建寄存器快照 | **pull 现算**（rtdata 仍是唯一真相） |
| D4 | 北向写：先 ACK 后下发 vs 等南向 ack | **默认异步 ACK + 计数**，可配同步（超时须 ≤ 主站超时） |
| D5 | 北向坏值/未采到的呈现 | 回 `Illegal Data Address`（0x02）+ `extra` 计数，不伪造 0 |
| D6 | S7 AI/AQ 是否继续做 | **已实施（2026-12-16 方案 A）**：T3.1a 修提示 + T3.1b 的 PIW/PQW(0x80) 只读 + T3.1c 独立插件 `s7ppiClient`（移植 simulator-v2 自研 clean-room codec，覆盖 AI/AQ/SM/V/I/Q/M/S/C/T 与位访问，见 §1.3b）；T3.1d（200Smart 寻址）仍未验证，不并入 `s7Client` |

## 5. 证据与验证状态

### 5.1 已验证（源码逐行核对 + 真实命令输出）

**rs-iot 侧**：四个拒绝分支与理由文本（`src/plugin/builtin/s7_client/address.rs:56/61/66/71`）；C/T 不支持的裁决说明（`src/plugin/builtin/s7_client/mod.rs:94`）；`Sink` 契约（`src/plugin/traits.rs:37-50`）；`start_sink` 丢弃样本发送端（`src/plugin/instance.rs:225`）；`WRITE_ACK_TIMEOUT = 12s`（`src/api/routes_command.rs:30`）；`tokio-modbus = 0.17`（`Cargo.toml:113`）、`tokio-serial = 5.5`（`Cargo.toml:116`）已在树内。

**Rust 生态（本地依赖源码核对，路径含 `~/.cargo`）**：

| 事实 | 位置 |
|---|---|
| `snap7-client` 0.1.7 的 `Area` **无** 0x05/0x06/0x07，仅 `0x80/0x81/0x82/0x83/0x84/0x85/0x86/0x1C/0x1D` | `src/proto/s7/header.rs:30-41`，`TryFrom` 其余 `UnsupportedArea`（`:43-58`） |
| `tokio-s7` fork **有** 0x03/0x05/0x06/0x07/0x1E/0x1F，但 `from_first_char` 不认 A/S/P | `src/types.rs:91-125`（定义）、`:179-189`（解析入口） |
| 该枚举**源自 Java**（注释自陈） | `src/types.rs:101`「注意：Java 中 0x80 对应 byte 的 -128」、`:154`「等价于 Java 的 `from(byte)`」 |
| `RequestItem` 字段全 `pub`、无 `#[non_exhaustive]`（自建请求项可行） | `~/.cargo/git/checkouts/tokio-s7-*/b04826c/src/item.rs:6-75`；地址编码 `(byte<<3)+bit`、T/C 才 `<<2`（`item.rs:233-240`） |

**ThingsGateway（Apache-2.0，`/home/ncpe/iot-git/Protocol-Research/Foundation`）**：S7 驱动**仅 TCP**（`SiemensS7Master.cs:34-37` `SupportedChannelTypes() => [TcpClient]`，TouchSocket 自研帧、非 snap7 封装）；`DataCode` 原样入帧（`S7Send.cs:143,187`）；`AI/AQ` + `AIB/AIW/AID/AIX` 解析（`SiemensS7Address.cs:159-176`）、`PE/PA` 解析（`:185-215`）；DL/T 645 **只有 2007**（全目录 `grep 1997` 零命中），传输支持 `TcpClient/TcpService/SerialPort`。

**DL/T 645 生态**：crates.io `q=dlt645`/`645`/`dlt`/`645-2007`/`iec-62056` **零命中**；GitHub `dlt645 language:rust` 仅 3 个低星（3★/2★/0★），其中 `fdxxw/rs-dlt645` **无 license ⇒ 不得参考源码**；对照组 DLMS 有 4 个 crate（含我们在用的 `dlms-cosem-kit`）。

**仿真器**：v1/v2 的 S7 都只有 `Db/Mk/Pe/Pa` 四区（`simulator/src/s7/config.rs:182-190`、`simulator-v2/crates/simulator/src/s7/config.rs:31-39`、`vendor/snap7-server/src/store.rs:12-15`）；但 `store.rs:129 register_area(area_code: u8, size)` 接受任意区码 ⇒ 0x80 可低成本补面。

### 5.2 未验证（推断/证据缺口，实施前须破）

- **0x06/0x07 在 S7comm/TCP 上是否被 PLC 接受**：无任何权威协议文档佐证；仅有 ThingsGateway 一处 TCP 实现（自研，无测试证据表明对真机有效）。**snap7 / snap7-client 均不提供**是反向信号。
- **S7-200 Smart（带以太网）的模拟量寻址是 `%IW` 还是 `AIW`+0x06**：**未验证**——本轮 GitHub API 与检索配额耗尽（`api.github.com/search` 返回空、web 检索 429），未能读取西门子寻址表与 python-snap7/S7.Net 的区域枚举原文。此项即 §1.3 的 **T3.1d**，是 T3.1 复活与否的闸门。
- **经典 snap7（C/C++）与 python-snap7 的 AI/AQ 归属**：记忆线索指向「AI/AQ 属 PPI/200 家族路径」，但**未取到源码原文**，不得当结论使用（待补：`snap7` 的 `S7Area` 定义、python-snap7 的 `area` 常量、S7.Net `DataType`）。
- DL/T 645 的密码/权限层级、数据标识全表在不同表厂的实际差异；`pull 现算`在高频轮询下的 lux 往返开销（需 bench）。

### 5.3 不可达

无真机 S7-200/200Smart、无 DL/T 645 表计、无物理 RS-485 环回（pty 不承载校验位，见 simulator-v2 D58）。T3.2 已用 simulator-v2 的 `dlt645` 从站完成跨仓 TCP/PTY 对测（`tests/dlt645_sim_e2e.rs`），但**真机表计差异与 8E1 电气/时序仍不可达**；T3.1b 需先给 `snap7-server` 注册 0x80 面——两处限制均已写入各自验收栏，不得记成真机验证通过。

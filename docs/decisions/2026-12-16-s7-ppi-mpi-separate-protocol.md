# S7-200 的 PPI/MPI 串口属独立协议，不并入 s7Client

> **状态**：implemented（决策即边界：`s7Client` 不扩串口，`AI`/`AQ`/`SM` 继续配置期拒绝；`s7ppiClient` 作为独立协议插件落地）
> **日期**：2026-12-16
> **实施**：2026-12-16（T3.1a 提示更正 + T3.1b 只读外设同批落地；同日按方案 A 落地 `s7ppiClient` 独立插件，feature `s7ppi`）
> **代码**：`src/plugin/builtin/s7_client/address.rs`（`AI`/`AQ`/`SM` 的配置期拒绝与提示）、`src/plugin/builtin/s7_client/mod.rs`（`PI`/`PQ` 自建请求项，只读）、`src/plugin/builtin/s7ppi_client/`（PPI 帧/PDU codec、地址校验、主站会话与插件壳）
> **测试**：`tests/s7_e2e.rs`（`s7_peripheral_read_roundtrip` / `s7_peripheral_write_is_rejected`）、`src/plugin/builtin/s7_client/tests.rs`（PI/PQ golden 字节与编码等价断言）、`src/plugin/builtin/s7_client/address.rs` 内 `rejects_ppi_only_areas_with_actionable_reason`、`tests/s7ppi_e2e.rs`（进程内 PPI 从站 mock）与 `tests/s7ppi_sim_e2e.rs`（simulator-v2 `s7ppi` 从站插件级互通）
> **来源**：第二轮 ThingsGateway 借鉴评估中「S7 AI/AQ 模拟量区」的跨语言调研（见 [协议面 TODO](../designs/2026-12-16-s7-analog-dlt645-northbound-modbus-todo.md) §1.2）；**同日第二轮修订**：§3 的「Rust 无 PPI 实现」一条被推翻、§4/§5 按 `rs-snap7` 与 simulator-v2 PPI 从站改写，证据见 TODO §1.3b
> **关联**：[上游库缺陷处置策略](2026-11-01-upstream-library-fork-policy.md)（本决策沿用「不为 PPI 去改 `tokio-s7`、不给 `s7Client` 加串口」这条边界；§4 的首选已定为**移植 simulator-v2 的自研 clean-room codec**，不依赖/fork `rs-snap7`，与扩现有 TCP 库不冲突）、[协议语义台账 S-13](../designs/2026-11-01-protocol-semantics-audit.md)

## 1. 问题

`s7Client` 现有地址校验把 S7-200 系的 `AIW`/`AQW`/`SM` 一律配置期拒绝。第一轮评估把这条当成
「`tokio-s7` 已有区域码、只缺地址解析入口，1 天可补」的 P1 缺口。跨语言核查（2026-12-16 第二轮）
推翻了这个判断，需要把结论固化成决策，避免下次又把它当低成本缺口重开。

## 2. 决策

1. **`s7Client` 保持 S7comm over ISO-on-TCP（102）单一传输**，不引入串口 transport。
2. **`AI`/`AQ`/`SM` 继续配置期拒绝**，但提示必须点名「属 PPI（RS-485 串口）区码」并给出 §4 的替代入口——不得再写「改 I/Q 或 DB 区镜像」这类对 S7-200 无解的话。
3. **若将来要支持走 PPI/MPI 总线的 S7-200，必须另立新插件 + 新 feature + 自己的串口 transport**（PPI 帧 SD1/SD2、令牌/总线仲裁、`nodave` 式会话建立），与 `s7Client` 是两个物种，不在 `s7Client` 里加 `if serial`。理由与 `modbusClient` 的 RTU 面、`iec101Client` 的 pty 面同构：传输差异会污染地址语义与错误分类。
4. **`PI`/`PQ`（区码 0x80）不受本决策限制**——它是 S7comm/TCP 的合法区域（`snap7-client` 与我们 fork 的枚举都有），已于 T3.1b 实现为**只读**直读外设。

## 3. 依据（已验证）

| 事实 | 证据 |
|---|---|
| 我们用的 `tokio-s7` 是 **TCP-only**：`TcpStream::connect`，依赖表内无串口 crate | 本地 checkout `~/.cargo/git/checkouts/tokio-s7-0243f849ea4fdf58/b04826c`（`client.rs:1176`、`Cargo.toml` 无 `serial`） |
| `snap7-client` 自我定义即「over ISO-on-TCP」，且其区域表**不含** 0x05/0x06/0x07 | crates.io 描述 "Async Rust client for Siemens S7 PLCs over ISO-on-TCP (S7Comm and S7CommPlus)"；`~/.cargo/registry/.../snap7-client-0.1.7` 的 `Area` 仅 `0x80/0x81/0x82/0x83/0x84/0x85/0x86/0x1C/0x1D` |
| 我们 fork 里那几个 200 系区码**源自 Java**（即来自支持 PPI 的库族），带的是串口语义 | `tokio-s7` 的 `types.rs` 注释自陈：「注意：Java 中 0x80 对应 byte 的 -128」「等价于 Java 的 `from(byte)`」 |
| **Rust 有且仅有一个 PPI 实现：`rs-snap7`**（初稿「未见现成 Rust PPI 实现」**已被第二轮核查推翻**）。crates.io 关键词 `ppi` 命中且描述含 S7/Siemens 的 crate = 0；逐个查 5 个 S7 crate 的 git tree，串口文件 = 0（`fieldr`/`turbos7`/`rust7`/`s7-comm`/`s7`）——**除 `rs-snap7` 外确实全无** | `rs-snap7` 0.1.0：`ppi = ["dep:serialport"]`，`src/ppi/{mod,frame}.rs` 492 行，`PpiArea::Ai=0x06`/`Aq=0x07`/`Sm=0x05`/`V=0x84`(DB1)，MIT + `NOTICE` 写明上游 commit；`cargo check/test --features ppi` 实测通过。**但它零真机验证**（5 个测试全是 mock port），且 1 contributor / last push 2026-11-09。跨语言全景见 TODO §1.3b |
| 唯一在 TCP 上发 0x06/0x07 的是 ThingsGateway，属**可用线索而非正确性证明** | `Protocol-Research/Foundation`：`SiemensS7Master.cs` 仅 `TcpClient`，`S7Send.cs` 把区码原样入帧；无真机测试佐证 |
| **本地无法验证**：两个仿真器的 S7 都只实现 `Db/Mk/Pe/Pa` 四区 | `simulator-v2/crates/simulator/src/s7/config.rs:31-39`、`simulator/src/s7/config.rs:182-190` |

**未验证（诚实标注）**：S7-200 **Smart**（带以太网口）经 S7comm/TCP 访问模拟量时到底寻 `%IW` 还是
`AIW`——本轮未取得西门子寻址表原文（GitHub/检索配额耗尽）。这不影响本决策：两种结果下
「不在 `s7Client` 里塞串口」都成立；只影响要不要追加 TCP 侧 `AIW` 寻址支持（见 §5）。

**第三轮（2026-12-16，开工前）**：simulator-v2 的 PPI 从站完成深度审查修复（三处协议缺陷）后，
决定**不 fork `rs-snap7`**，改为把 simulator-v2 已与 python-snap7 / rs-snap7 两套客户端互认的
clean-room codec（`ppi.rs` + `pdu.rs`）移植进 rs-iot 新插件 `s7ppiClient`（见 §4/§6）。
`rs-snap7`（MIT）继续作为第三方互认客户端与协议对照，不进入依赖树。

## 4. 现场怎么采 S7-200 的模拟量（本决策的代价与出路）

| 场景 | 做法 | 是否需改 rs-iot |
|---|---|---|
| S7-300/400/1200/1500 | 模拟量本就走过程映像，写 `IW64`/`QW64` | 否，现在就能采 |
| S7-200/200Smart + 有以太网 | PLC 侧把 `AIW` 搬运到 `V`/`DB` 区（一段 ladder 或系统块配置），rs-iot 读 `V`/`DB` | 否（`V` 经库映射到 DB1，已支持） |
| 同场景、不想改 PLC 程序 | 加 CP243-1 或以太网/Modbus 网关，把模拟量映射成 Modbus 寄存器 | 否，用现成 `modbusClient` |
| 存量只有 RS-485 PPI 口、且无法加装网关 | **首选：移植 simulator-v2 已三方互认的自研 clean-room codec**（`ppi.rs` + `pdu.rs`；同语言、tokio 生态、零新增依赖、零第三方 fork/license 义务；串口直接用现有 `tokio-serial`）。次选：`sidecarClient` 挂外部进程桥 `gos7`(Go) 或 `python-snap7`；`libnodave`(C) 兜底；`rs-snap7`(MIT) 仅作参考实现，不依赖/fork | 是，但属新立项，不改 `s7Client`；已以 `s7ppiClient` 新插件落地（feature `s7ppi`，见 §6） |

推荐顺序：**先网关/PLC 搬运**（现场一次配置，零代码）＞ 新插件（`s7ppiClient` 已实现，量级远超一个地址前缀）。

## 5. 重新评估的触发条件

- **T3.1d 查证**（半天，不需设备）确认 200 Smart 在 TCP 上只认 `AIW` → 追加 TCP 侧 `AIW` 寻址支持（仍不加串口），并补真机或抓包证据。
- 现场出现**只有 PPI 口、且不能加网关**的存量设备 → 立「`s7PpiClient` 新插件」项（含 pty/真机测试方案，参照 `iec101Client` 的 socat pty 纪律）。
- 「出现**可信的** Rust PPI 实现」——**2026-12-16 第二轮已弱命中**（`rs-snap7`），**第三轮决定不 fork 它**，改为移植 simulator-v2 的自研 clean-room codec（见 §4）。**已完成的触发验证**：`s7ppiClient` 已实现位访问（`SM0.0` 类）、`AIW0..AIW62`/`AQW0..AQW30` 配置期上界、写后回读，并以 simulator-v2 `s7ppi` 从站完成 **rs-iot 插件级** 互通（`tests/s7ppi_e2e.rs` + `tests/s7ppi_sim_e2e.rs`）。**仍未完成**：批量读合并（simulator-v2 从站与 python-snap7 / rs-snap7 两套参考客户端都按单 item/PDU 收发，合并需先扩展从站或取得真机证据）、真机电气/时序验证（pty 不承载校验位）——见 TODO §1.3b。

## 6. 影响

- 不改任何既有行为：`AIW0`/`SM0.0` 之前拒、之后仍拒，**只有错误文案变准确**。
- 新增能力仅 `PI`/`PQ` 只读（T3.1b），与本决策正交。
- 2026-12-16 新增独立插件 `s7ppiClient`（feature `s7ppi`），支持 `AI`/`AQ`/`SM`/`V`/`I`/`Q`/`M`/`S`/`C`/`T` 的读写；`s7Client` 行为不变。
- 台账 `S-13` 由「规避」改「部分闭环」，并指向本文。

# S7-200 的 PPI/MPI 串口属独立协议，不并入 s7Client

> **状态**：implemented（决策即边界，无待写代码：`s7Client` 不扩串口，`AI`/`AQ`/`SM` 继续配置期拒绝；承载它的代码后果（拒绝文案更正 + `PI`/`PQ` 只读）已随 T3.1a/T3.1b 落地）
> **日期**：2026-12-16
> **实施**：2026-12-16（T3.1a 提示更正 + T3.1b 只读外设同批落地；本 ADR 只记录决策，无独立待落地项）
> **代码**：`src/plugin/builtin/s7_client/address.rs`（`AI`/`AQ`/`SM` 的配置期拒绝与提示）、`src/plugin/builtin/s7_client/mod.rs`（`PI`/`PQ` 自建请求项，只读）
> **测试**：`tests/s7_e2e.rs`（`s7_peripheral_read_roundtrip` / `s7_peripheral_write_is_rejected`）、`src/plugin/builtin/s7_client/tests.rs`（PI/PQ golden 字节与编码等价断言）、`src/plugin/builtin/s7_client/address.rs` 内 `rejects_ppi_only_areas_with_actionable_reason`
> **来源**：第二轮 ThingsGateway 借鉴评估中「S7 AI/AQ 模拟量区」的跨语言调研（见 [协议面 TODO](../designs/2026-12-16-s7-analog-dlt645-northbound-modbus-todo.md) §1.2）；**同日第二轮修订**：§3 的「Rust 无 PPI 实现」一条被推翻、§4/§5 按 `rs-snap7` 与 simulator-v2 PPI 从站改写，证据见 TODO §1.3b
> **关联**：[上游库缺陷处置策略](2026-11-01-upstream-library-fork-policy.md)（本决策沿用「不为 PPI 去改 `tokio-s7`、不给 `s7Client` 加串口」这条边界；注意 §4 的首选**是** fork——但 fork 的是**新插件**的依赖 `rs-snap7`，不是扩现有 TCP 库，两者不冲突）、[协议语义台账 S-13](../designs/2026-11-01-protocol-semantics-audit.md)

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

## 4. 现场怎么采 S7-200 的模拟量（本决策的代价与出路）

| 场景 | 做法 | 是否需改 rs-iot |
|---|---|---|
| S7-300/400/1200/1500 | 模拟量本就走过程映像，写 `IW64`/`QW64` | 否，现在就能采 |
| S7-200/200Smart + 有以太网 | PLC 侧把 `AIW` 搬运到 `V`/`DB` 区（一段 ladder 或系统块配置），rs-iot 读 `V`/`DB` | 否（`V` 经库映射到 DB1，已支持） |
| 同场景、不想改 PLC 程序 | 加 CP243-1 或以太网/Modbus 网关，把模拟量映射成 Modbus 寄存器 | 否，用现成 `modbusClient` |
| 存量只有 RS-485 PPI 口、且无法加装网关 | **首选：fork `rs-snap7` 的 ppi 模块**（同语言、同 tokio 生态、零进程边界、MIT；blocking 串口用 `spawn_blocking` 包，先例 `src/api/routes_history.rs:237`）。次选：`sidecarClient` 挂外部进程桥 `gos7`(Go) 或 `python-snap7`；桥 `libnodave`(C) 降为兜底 | 是，但属新立项，不改 `s7Client`；fork 须按 `2026-11-01-upstream-library-fork-policy.md` 走审查 |

推荐顺序：**先网关/PLC 搬运**（现场一次配置，零代码）＞ 新插件（自研 PPI 帧 + 串口仲裁，量级远超一个地址前缀）。

## 5. 重新评估的触发条件

- **T3.1d 查证**（半天，不需设备）确认 200 Smart 在 TCP 上只认 `AIW` → 追加 TCP 侧 `AIW` 寻址支持（仍不加串口），并补真机或抓包证据。
- 现场出现**只有 PPI 口、且不能加网关**的存量设备 → 立「`s7PpiClient` 新插件」项（含 pty/真机测试方案，参照 `iec101Client` 的 socat pty 纪律）。
- 「出现**可信的** Rust PPI 实现」——**2026-12-16 第二轮已弱命中**：`rs-snap7` 代码存在、可编译、有 mock 级测试、MIT 且来源标注完整，但**真机证据缺失**且 1 contributor / 自 2026-11-09 沉寂，因此按 **fork 采用**而非 crates.io 依赖处理（见 §4）。**强触发条件改为**：拿到 PPI 真机，**或**用 simulator-v2 的 `s7ppi` 从站（已建成，并经 python-snap7 + rs-snap7 两套客户端互认）完成 **rs-iot 插件级** 互通。立项前还需补四项：批量读合并、位访问（`SM0.0` 类）、`AIW/AQW` 配置期上界、插件级 e2e——见 TODO §1.3b。

## 6. 影响

- 不改任何既有行为：`AIW0`/`SM0.0` 之前拒、之后仍拒，**只有错误文案变准确**。
- 新增能力仅 `PI`/`PQ` 只读（T3.1b），与本决策正交。
- 台账 `S-13` 由「规避」改「部分闭环」，并指向本文。

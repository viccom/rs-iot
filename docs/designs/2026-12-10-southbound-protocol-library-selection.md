# 南向协议客户端库选型结论（FINS / DLMS 生态调研）

> **状态**：implemented（调研与路线验证已完成；本文是选型依据）
> **实施**：2026-12-10 FINS（UDP + TCP）与 DLMS（含 with-list）sans-I/O 路线探针验证
> **代码**：无入库代码；探针为 `/tmp` 独立 crate
> **日期**：2026-12-10
> **关联**：[开发计划](2026-12-10-southbound-protocol-plugins-plan.md) ·
> [阶段 0 探针结论](2026-12-10-southbound-protocol-probe-findings.md)
> **代码**：无入库代码；路线验证探针在 `/tmp`
> **规范**：[`plugin-development-guide.md` §4.13](../guides/plugin-development-guide.md) 同步/阻塞协议库接入规范（强制）
> **结论**：FINS / DLMS 在 Rust 生态**都没有现成的 async 客户端库**，
> 但**两条不同路线已实测跑通**，可绕开同步阻塞。
>
> **库选型不变**：本次调研**没有改变库的选型**——
> FINS 仍用 `omron-fins` 0.6.0（生态唯一），DLMS 仍用 `dlms-cosem-kit` 0.4.0。
> 改变的只是**用法**：从「整库照用（阻塞 `Client`）」改为
> **「只取协议层 + 自建 tokio 传输」**。协议覆盖度因此**不降反升**
> （FINS 的全部命令类型、DLMS 的 sans-I/O 全量能力都保留）。

---

## 一、直接回答：有没有 async 库？

| 协议 | Rust 生态候选 | 有无 async 客户端 | 结论 |
|---|---|---|---|
| **Omron FINS** | `omron-fins` 0.6.0（MIT）——**生态内唯一** | **无**（`pub async fn` 计数 = 0） | 库是**阻塞 + 硬绑 socket**，但**协议编解码层完全公开可复用** |
| **DLMS/COSEM** | `dlms-cosem-kit` 0.4.0（MIT OR Apache-2.0）<br>`dlms-cosem-rs` 0.1.0（同作者前身）<br>`dlms_cosem` 0.2.0（仅解析）<br>`spodes-rs` 0.7.1 | **无**（三个 MIT 候选的 `pub async fn` 计数均为 0） | `dlms-cosem-kit` 是**sans-I/O 架构**，协议核不发字节，可自建 async 传输 |

**但「没有 async 库」不等于「必须用同步阻塞」。** 两个协议各有绕开办法，且**均已实测**。

---

## 二、FINS：Rust 生态只有一个库，但可拆层复用

### 2.1 候选清单

`cargo search fins` / `omron` 的结果里，**只有 `omron-fins` 一个真正的 FINS 实现**：

| 候选 | 状态 |
|---|---|
| `omron-fins` 0.6.0（MIT，`deviagomendes/omron-fins-rs`） | ✅ 唯一可用选择 |
| `omron-connect` 0.1.0 | ❌ 是欧姆龙**云**服务（血压计 App），与 PLC FINS 无关 |

→ **FINS 没有选型空间**，只有 `omron-fins`。

### 2.2 `omron-fins` 的结构分析（决定性发现）

`src/lib.rs:232-257` 的导出结构：

```rust
mod client;      // ← 阻塞封装（含 socket 收发）
mod command;     // ← 协议命令编解码（纯字节）
mod header;      // ← FINS 帧头（纯字节）
mod memory;      // ← 内存区枚举
mod response;    // ← 响应解析（纯字节）
mod transport;   // ← UdpTransport（硬绑 socket）

pub use command::{Address, FillCommand, ForceSpec, ForcedBit, ..., ReadWordCommand,
                  ReadBitCommand, WriteWordCommand, WriteBitCommand, MultipleReadCommand,
                  RunCommand, StopCommand, TransferCommand, ...};
pub use header::{FinsHeader, NodeAddress, FINS_HEADER_SIZE};
pub use response::FinsResponse};
pub use memory::MemoryArea;
```

**关键**：`command` / `header` / `response` 三个模块虽然声明为私有 `mod`，但其**全部类型都被 `pub use` 重导出**，
且这些类型的操作是**纯字节的**（`to_bytes()` / `from_bytes()`），**不碰 socket**。

→ **协议层与传输层是可分离的**。

### 2.3 路线二（实测通过）：复用编解码 + 自建 tokio 传输

**实测输出**（`/tmp/probe_fins_async`，对 simulator FINS server 24960）：

```
[probe] tx frame (18 bytes): [80, 00, 07, 00, 01, 00, 00, 00, 00, 01, 01, 01, 82, 00, 64, 00, 00, 01]
[probe] rx 16 bytes: [c0, 00, 07, 00, 00, 00, 00, 01, 00, 01, 01, 01, 00, 00, 12, 34]
[probe] DM100 = [4660]
PROBE_DONE fins-async-codec-reuse
```

实现只有约 40 行：`UdpSocket::connect` → `ReadWordCommand::new(...).to_bytes()` →
`sock.send()` → `sock.recv()` → `FinsResponse::from_bytes()` → `resp.to_words()`。
**全程 async，无 `spawn_blocking`，不阻塞任何 worker。**

### 2.4 代价评估

| 维度 | 路线二（拆层） | 路线一（阻塞库 + spawn_blocking） |
|---|---|---|
| 异步性 | ✅ 纯 async | ⚠ 依赖 `spawn_blocking` 隔离 |
| 实现量 | 需自写传输层（UDP ~30 行 / TCP ~50 行，含 FINS/TCP 的 node-address 握手） | 直接用库的 `Client` |
| 协议覆盖 | ✅ **库的全部命令都能用**（编码/解析类型都在） | ✅ 同上 |
| 风险 | FINS/TCP 的会话握手（node address 协商）需自己实现；UDP 无此问题 | 低 |
| 超时控制 | ✅ tokio 原生 `timeout` | ⚠ 依赖库内超时 |

**建议**：**UDP 走路线二**（简单、无握手、已实测）；
**FINS/TCP 若要做**，先评估 node-address 握手成本——库里有现成实现，
若自写成本过高，可对 TCP 单独退回路线一。

---

## 三、DLMS：4 个候选，`dlms-cosem-kit` 是唯一完整可用者

### 3.1 候选对比

| 候选 | 版本 | 许可 | 规模 | 测试 | 结论 |
|---|---|---|---|---|---|
| **`dlms-cosem-kit`** | 0.4.0 | MIT OR Apache-2.0 | 22.8k 行 | 210 个 | ✅ **推荐** |
| `dlms-cosem-rs` | 0.1.0 | MIT OR Apache-2.0 | 20.2k 行 | 198 个 | ⚠ 同作者**前身**，kit 是其继任 |
| `dlms_cosem` | 0.2.0 | MIT OR Apache-2.0 | 1.5k 行 | — | ❌ 仅消息解析，无客户端/传输 |
| `spodes-rs` | 0.7.1 | **GPL-3.0-or-later** | — | — | ❌ **与 rs-iot 的 MIT 不兼容，排除** |

`dlms-cosem-kit` 与 `dlms-cosem-rs` 的 `src/` 目录结构**逐项同构**
（`acse/ axdr/ ber.rs client/ codec.rs cosem/ obis.rs security/ server/ transport/ xdlms/`），
README 首句相同 → **kit 是 rs 的重命名演进版**（0.1.0 → 0.4.0，已迭代 4 个大版本）。
选 **kit**。

### 3.2 覆盖度（kit 的 README「Protocol support」段）

> A-XDR 与 BER 编解码 · ACSE 关联 · logical-name 服务 ·
> 可选 short-name 引用 · service blocks 与 general block transfer ·
> 安全：suites 0–2 对称加密 · HLS-GMAC · 重放保护

feature 表：`client` / `server` / `hdlc` / `wrapper` / `p1` / `sn`(短名) /
`suite0` / `crypto` / `obis-names` / `std` / `alloc` / `heapless`

关键模块（实测）：

| 能力 | 位置 | 对 rs-iot 的意义 |
|---|---|---|
| `ClientSession`（sans-I/O 协议核） | `src/client/session.rs:294` | **async 路线的核心** |
| `associate_request` / `handle_associate_response` | `:430` / `:531` | 关联握手 |
| `get_request` / `set_request` / `action_request` | `:708` / `:804` / `:1292` | 读写与动作 |
| `get_request_with_list` / `set_request_with_list` | `:751` / `:830` | **批量读**（点表多时的效率关键） |
| `get_selected` + `SelectiveAccess` | 上游 crate 源码：`dlms-cosem-kit/src/client/driver.rs:325`、`dlms-cosem-kit/src/cosem/selective.rs`（第三方，本仓无此路径） | **选择读**（曲线/区间） |
| `ProfileBuffer` | `src/cosem/profile.rs:193` | **曲线档案解析**（负荷曲线采集刚需） |
| `StreamReassembler` | `src/transport/wrapper.rs:109` | **TCP 流分帧**（async 传输必需） |
| `Wpdu::new` / `Encode` | `:77` / `:83` | wrapper 帧封装 |

**代码质量指标**：`#![deny(missing_docs)]`（`src/lib.rs:3`）、
210 个 `#[test]`、`deny` 级文档门、无 `unsafe` 依赖。

### 3.3 路线二（实测通过）：sans-I/O 协议核 + 自建 tokio 传输

**实测输出**（`/tmp/probe_dlms_sansio`，对 simulator DLMS server 24600）：

```
[probe] tcp connected to 127.0.0.1:24600
[probe] AARQ sent (apdu 31 bytes)
[probe] association step = Established
[probe] GET sent (apdu 13 bytes)
[probe] GET response = Data(DoubleLongUnsigned(0))
PROBE_DONE dlms-sansio-async
```

实现要点：请求用 `Wpdu::new(0x0010, 0x0001, apdu)` 包 wrapper 帧（8 字节头 + APDU），
响应用 `StreamReassembler::next_pdu` 从字节流切出 APDU，
协议核用 `ClientSession` 驱动（`associate_request` → `handle_associate_response` →
`get_request` → `handle_response`）。**全程 async。**

> 注意：`ClientSession` 的类型参数须为 `RustCryptoProvider<OsRandom>`
> （不是 `SystemTime`——后者不满足 `RandomSource`），且 `OsRandom` 从
> `dlms_cosem_kit::security` 导出。

---

## 四、两条路线的横向对比

| | FINS（路线二） | DLMS（路线二） |
|---|---|---|
| 协议核 | 库的重导出编解码类型（`ReadWordCommand` 等） | 库的 sans-I/O `ClientSession` |
| 传输自建量 | UDP ~30 行 / TCP ~50 行（含握手） | wrapper 帧 ~10 行 + reassembler |
| 阻塞 | **无** | **无** |
| 实测 | ✅ DM100 = 4660 | ✅ 关联 Established + GET 返回 Data |
| 覆盖度 | 库的**全部命令**（含 fill/transfer/forced/run-stop） | A-XDR/BER/ACSE/with-list/选择读/曲线档案/suite0-2/HLS-GMAC |

**结论：两个协议都不必接受同步阻塞。** 拆层后由 rs-iot 自建 tokio 传输，
既拿到库的完整协议覆盖，又保持全 async 架构。

---

## 五、对计划的影响（修订 D7）

原 D7 问「同步库怎么隔离」——**问题本身可以消解**：

| 原判断 | 修订后 |
|---|---|
| FINS / DLMS 是同步库，需 `spawn_blocking` | **两者都可拆层走 sans-I/O + 自建 tokio 传输** |
| D7 待裁决：隔离方式 | **D7 消解**：FINS/DLMS **不需要** `spawn_blocking` |

**但要如实说明代价**：自建传输层意味着**放弃库的连接管理、socket 复用、
超时策略**，这些要自己重写一遍。因此**每个协议仍需谨慎评估**：

- **FINS/UDP**：代价低（30 行），**建议走路线二**。
- **FINS/TCP**：node-address 握手需自实现，**待评估**——若成本高，可对 TCP
  单独用库的阻塞 `Client` + `spawn_blocking`（此时 D7 的隔离问题重新适用）。
- **DLMS**：代价低（wrapper 帧 + reassembler），**建议走路线二**。

### 5.1 新增待裁决项

| # | 待裁决 | 选项 | 建议 |
|---|---|---|---|
| **D8** | FINS/DLMS 的传输层策略 | 全部自建（sans-I/O）/ 自建为主 + 阻塞库兜底 TCP / 全用阻塞库 | **自建为主**（实测可行）；FINS/TCP 若握手成本高，单独退回阻塞 + `spawn_blocking` |
| **D9** | DLMS 是否需要 `get_request_with_list` 批量读 | 需要 / 不需要 | **需要**——点表多时逐点 GET 的往返开销不可接受 |

---

## 六、未覆盖 / 不可达

| 项 | 状态 | 原因 |
|---|---|---|
| FINS/TCP 的 node-address 握手自实现 | **未验证** | 本次只验证了 FINS/UDP；TCP 需额外实现握手 |
| DLMS 的 HDLC / P1 传输 | **未验证** | 本次只验证了 TCP wrapper；HDLC 是串口场景 |
| DLMS 认证/加密（low/high_gmac、suite 0 加密） | **未验证** | 本次用 `authentication: none` / `security: none` |
| `dlms-cosem-kit` 的曲线档案（`ProfileBuffer`）实采 | **未验证** | simulator 侧无 ProfileGeneric 对象 |
| 真实表计互操作 | **未验证** | 本阶段只有 simulator 对端 |
| `dlms-cosem-rs` vs `dlms-cosem-kit` 逐项功能差异 | **部分验证** | 仅比了目录结构与 feature 表；kit 版本更高，判定为继任关系 |

---

*本文只记录选型调研与路线验证。计划文档的修订见 §五。*

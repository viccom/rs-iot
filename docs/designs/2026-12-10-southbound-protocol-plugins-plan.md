# 南向工业协议采集插件开发计划（2026-12-10）

> **状态**：implemented（2026-12-12 四协议（iec104/melsec/dlms/fins）全部落地；逐协议实施明细见 [`2026-12-10-southbound-protocol-plugins-implementation-plan.md`](2026-12-10-southbound-protocol-plugins-implementation-plan.md)）
> **实施**：2026-12-12 四协议全部落地（工作树未提交；明细见实施计划 §七）。
> **日期**：2026-12-10
> **依据**：`../simulator` 2026-12-04 协议服务端扩容（commit `599709d`/`a152711`/`dfdef26`/`881bd53`/`e90815b`/`4450ac4`/`f376c69`）
> **规范**：`../docs/guides/plugin-development-guide.md`（权威规范，新增插件前必读）
> **同步库专项**：该指南 §4.13「同步 / 阻塞协议库接入规范（强制）」——
> FINS / DLMS 属首个适用先例，落地前须逐项对照 §12 的同步库专项清单。
> **代码**：`src/plugin/builtin/`（新增插件落点）
> **测试**：`tests/*_e2e.rs`（协议端到端）+ `src/plugin/builtin/<x>/` 内嵌单测
> **遗留**：本文的"待裁决"项未裁决前不动代码
> **选型结论**：FINS / DLMS 生态无现成 async 客户端，但**两条 sans-I/O 路线已实测跑通**，
> 见 [`2026-12-10-southbound-protocol-library-selection.md`](2026-12-10-southbound-protocol-library-selection.md)。
> **D7 由此消解**（两个协议都不必接受同步阻塞），新增 D8/D9。
> **探针结论**：阶段 0 已跑通，结论见
> [`2026-12-10-southbound-protocol-probe-findings.md`](2026-12-10-southbound-protocol-probe-findings.md)。
> 该文修订了本文的 §四 阶段 1/3 估时，并新增待裁决项 D7（同步库运行时隔离）。
> **本文 §一/§三 与探针结论一致的部分已按实测校正**

---

## 一、调研结论（为什么现在做这个）

### 1.1 simulator 侧：服务端已就位，等客户端

`../simulator` 于 2026-12-04 一次性落地六个协议的服务端面（`git log` 实证）：

| 协议 | simulator 实现 | 覆盖等级 | 默认端口 |
|---|---|---|---|
| DLMS/COSEM | `src/dlms/`（1280 行，IEC 62056） | B | 4059 |
| IEC 60870-5-101 | `src/iec101/`（2025 行，串口 FT1.2） | B | 串口 |
| MELSEC MC 3E/4E | `src/melsec/`（1644 行） | B | 5006 |
| Omron FINS | `src/fins/`（1862 行，UDP+TCP） | A | 9600 |
| EtherNet/IP | `src/eip/`（1301 行，explicit tag + Class 1） | B | 44818/44819 |
| Siemens S7comm | `src/s7/`（1206 行） | A | 102 |

连同此前的 OPC UA（4840）、Modbus TCP/RTU（502）、IEC 104（2404）、PMU（8000/8001），
simulator 已覆盖 **10 个工业协议的 server/slave 侧**，覆盖度矩阵见
`../simulator/docs/protocol-coverage.md`（基线 `a152711`）。

**这构成一个罕见的双向缺口**：simulator 有服务端、rs-iot 缺客户端；rs-iot 有客户端、simulator 无服务端。
补上 rs-iot 侧客户端，**立刻获得可复现的端到端对测闭环**，无需真机。

### 1.2 rs-iot 侧：南向插件现状与缺口

现有 10 个 Source（`src/plugin/builtin/`，规范 §2.3 清单）：

| 已实现 | 协议 | feature | 状态 |
|---|---|---|---|
| `modbusClient` | Modbus TCP/RTU | `modbus`（默认） | ✓ |
| `opcuaClient` | OPC UA | `opcua`（默认） | ✓ |
| `s7Client` | Siemens S7comm | `s7`（非默认） | ✓ 真机待验 |
| `eipClient` | EtherNet/IP | `eip`（非默认） | ✓ 真机待验 |
| `luaClient` | Lua 脚本（长尾协议） | `lua`（默认） | ✓ |
| `dataSim`/`selfMonitor`/`sidecarClient`/`luaTransform` | — | — | ✓ |

**缺口**（simulator 有服务端、rs-iot 无客户端）：

| 协议 | 行业覆盖 | 候选客户端库（已核实 crates.io） | 许可 |
|---|---|---|---|
| **IEC 60870-5-104** | 电力调度/变电站——工业网关最高价值缺口 | `iec104` 0.6.0（**async**） | MIT |
| **Omron FINS** | 欧姆龙 PLC（食品/包装/医药常见） | `omron-fins` 0.6.0（**同步**） | MIT |
| **MELSEC MC** | 三菱 PLC（东亚产线常见） | `plc-comm-slmp` 5.2.0（**async**） | MIT |
| **DLMS/COSEM** | 电能表/水表（公用事业计量） | `dlms-cosem-kit` 0.4.0（**同步**） | MIT OR Apache-2.0 |
| IEC 60870-5-101 | 串口版 104（老电网常见） | `iec104`（不含 101） | — |
| BACnet | 楼宇自控 | `bacnet-rs` 0.3.2 | MIT OR Apache-2.0 |

`rs-iot` README「v2 路线」已点名 `IEC 60870-5-104 master`（README:216），本计划与之对齐。

**阶段 0 实测确认（2026-12-10）**：四个候选库**全部连得通、读得到、写得回**，
无许可障碍（104/FINS/MELSEC = MIT，DLMS = MIT OR Apache-2.0），
D3 建议的 `iec104` 0.6.0 成立。新发现的约束见探针结论文档 §四。

### 1.3 关键判断：三个候选库 simulator 已在用

`../simulator/Cargo.toml` 的 dev-dependencies 已锁定三个**客户端** crate：

```
plc-comm-slmp = "=5.2.0"    # MELSEC 客户端
omron-fins    = "=0.6.0"    # FINS 客户端
dlms-cosem-kit = { version = "=0.4.0", features = ["client", ...] }  # DLMS 客户端
```

这三个库**已经在本机 cargo 缓存中**（`~/.cargo/registry/src/` 实测存在），意味着：
版本已验证、许可已审、编译已通过——rs-iot 引入它们属于"复用已验证依赖"，不是新增供应链风险。

`iec104` 0.6.0（MIT）是唯一的全新引入，但它是本计划优先级最高的目标，值得单独评估。

---

## 二、开发规范要点（新增插件必须遵守）

摘自 `docs/guides/plugin-development-guide.md`，逐条对照现有插件：

### 2.1 命名三层派生（强制）

| 层 | 规则 | 例 |
|---|---|---|
| 注册名 `app_code` | lowerCamelCase | `iec104Client` |
| 目录名 | snake_case | `iec104_client/` |
| struct 名 | UpperCamelCase | `Iec104Client` |

- `name()` 返回值 / `inventory::submit!` 的 name / 配置里的 `app_code` **三者必须完全一致**
- `app_code` 一经发布**锁定**（持久化在 lux `instances` 表，改名破坏已部署实例）

### 2.2 Source 契约（`src/plugin/traits.rs`）

```rust
async fn run(&self, ctx: HostContext, inst: InstConfig,
             tx: SampleSender, cmd_rx: mpsc::Receiver<CtlMessage>,
             token: CancellationToken);
```

- `tx` 用 `SampleSender`（D-OWN-1），**不要缓存裸 Sender**——转发前自动登记 devid→inst 归属
- `select!` **三分支缺一不可**：`token.cancelled()` / `cmd_rx.recv()` / `ticker.tick()`
- 懒连接 + 断线重连（`Option<Conn>` + `is_connection_error()`）
- `MissedTickBehavior::Skip`；ticker 用 `src/ticker.rs` 的 FNV-1a 相位错峰（多实例防脉冲）
- `tx.send()` 失败 → `break`（hub 关闭）
- 配置错误：`parse_cfg` 失败 → `warn!` + task 退出（实例标 Failed），**绝不 panic**

### 2.3 点表装配

- 入口一次性 `crate::model::expand::expand_to_specs(&ctx.lux, &inst.devices).await?`
- `specs[i].value` = devid；`children[].value` = 协议地址串；`children[].label` = Sample key
- **采集循环内不重复 parse**
- 模型层地址解析（`src/model/addr.rs`）**协议无关**——新协议地址串无需改模型层

### 2.4 feature 门（四步，缺一不可）

1. `Cargo.toml` 依赖：`optional = true, default-features = false`
2. `[features]`：`<name> = ["dep:<crate>"]`；**是否进 `default` 需单独裁决**
3. `src/plugin/builtin/mod.rs`：`#[cfg(feature = "<name>")] pub mod xxx_client;`
4. 测试文件头 `#![cfg(feature = "<name>")]`

行为语义：关 feature ≠ 编译失败 → `find_source` 优雅降级，建实例返回
`source plugin not found: <app_code>`。

### 2.5 埋点与报文 trace

- `StatTracker`：`tick_ok(elapsed_ms)` / `tick_fail(reason)` + 周期 flush ticker（第 4 个 select 分支）
- 核心 6 字段：`status`/`tick_count`/`fail_count`/`last_activity_ts`/`last_activity_duration_ms`/`last_err`
- **裸报文协议**（自己持有 socket 的）→ 底层 IO 包 `TraceIo<T>` 接入报文 trace
  （豁免仅限 opcua/s7/eip/sidecar——库自管协议栈，线缆字节无意义）

### 2.6 质量门禁（四项全绿才算完成）

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets --all-features
RUSTFLAGS="-D warnings" cargo doc --no-deps
```

- `pub` 项必须有中文 `///` doc（`missing_docs` 零 warning）
- 用 `#[expect(...)]` 不用 `#[allow(...)]`
- 注释中文

---

## 三、待裁决项（裁决前不动代码）

| # | 待裁决 | 选项 | 建议 |
|---|---|---|---|
| D1 | 本轮做几个协议 | 1 个 / 2 个 / 全部 4 个 | **2 个**：IEC 104 + Omron FINS（价值最高、库最成熟） |
| D2 | 新协议是否进 `default` feature | 进 / 不进 | **不进**，与 s7/eip 一致（默认面稳定优先，新增协议走显式 feature） |
| D3 | IEC 104 客户端库选型 | `iec104` 0.6.0 / 自研 / 复用 `../IEC60870-5-104-Simulator` 的 core | **`iec104` 0.6.0**：MIT、tokio-native、有 client 模块；本地 104 simulator 只做 dev-dep 对测 |
| D4 | 104 是"轮询采集"还是"事件订阅" | 轮询（总召+周期）/ 事件（变化上送） | **事件为主**（104 的价值在变化上送），但**必须同时实现总召**做首次基线 |
| D5 | 写命令（遥控）是否纳入首个协议 | 含 / 不含 | **含**：104/FINS 的价值一半在控制；rs-iot 控制下行总线已就绪 |
| D6 | 设备模型 addr 串的协议语法 | 新前缀 / 复用现有 | 新前缀（如 `iec104:{ca}:{ioa}:{type}`），但**模型层 `addr.rs` 不改**——解析下沉到插件 |
| ~~D7~~ | ~~同步协议库的运行时隔离方式~~ | — | **已消解**（选型调研）：FINS / DLMS 均可**拆层走 sans-I/O + 自建 tokio 传输**，无需 `spawn_blocking`。仅 FINS/TCP 若自实现握手成本过高时需回退，届时再议 |
| **D8** | FINS/DLMS 的传输层策略（选型新增） | 全部自建（sans-I/O）/ 自建为主 + 阻塞库兜底 TCP / 全用阻塞库 | **自建为主**（两条路线均已实测通过）；FINS/TCP 握手成本待评估，必要时单独退回阻塞 + `spawn_blocking` |
| **D9** | DLMS 是否需要 `get_request_with_list` 批量读（选型新增） | 需要 / 不需要 | **需要**——点表多时逐点 GET 的往返开销不可接受 |

---

## 四、分阶段计划

### 阶段 0：协议探针（0.5 人日，无代码入库）—— ✅ 已完成 2026-12-10

> **实测结论**：四个协议全部连得通、读得到、写得回。详见探针结论文档。
> 关键修正：**只有 FINS 与 DLMS 的阻塞 `Client` 是同步的**——但两者均可**拆层走
> sans-I/O + 自建 tokio 传输**（选型调研已实测，D7 消解）；`iec104` 与
> `plc-comm-slmp`（MELSEC）**均为原生 async**。
> `iec104` 库**无总召方法**且 `Asdu::parse` 不适用于系统命令，总召需手写 ASDU 构造。

**目标**：确认候选客户端库能连上 simulator 的服务端，验证地址/类型/时标语义。

- 用**独立的探针二进制**（不进 rs-iot 仓库，`/tmp` 或 `../simulator/examples`）验证：
  - `iec104` 0.6.0 client ↔ simulator `iec104` slave（20012）：STARTDT → 总召 → 收 M_ME/M_SP → 反向写
  - `omron-fins` 0.6.0 ↔ simulator `fins` server（需临时起 FINS 端口）：0101 读 CIO/WR/HR/DM
  - `plc-comm-slmp` 5.2.0 ↔ simulator `melsec` server（需临时起 5006）：0401 批量读 D/W/M
  - `dlms-cosem-kit` client ↔ simulator `dlms` server（需临时起 4059）：GET/GET-Next
- **产出**：一张探针结论文档（每个协议：连得上？点表怎么映射？类型/字节序/时标怎么定？），落 `docs/designs/`
- **验证**：每个协议至少跑通一次「读」和一次「写回」

**为什么先做**：104/FINS/MELSEC/DLMS 四者的客户端库成熟度差异大，且 simulator 的服务端覆盖等级不一
（104 是 B 级、FINS 是 A 级、MELSEC 是 B 级、DLMS 是 B 级）。**先探针再选型**，避免按库文档拍脑袋排期。

### 阶段 1：IEC 60870-5-104 采集插件（3–5 人日）

**目标**：`iec104Client` 上线，对标 `s7Client` 的完整度。

| 项 | 内容 |
|---|---|
| 依赖 | `iec104 = { version = "0.6", optional = true, default-features = false }`（MIT，Edition 2024 → 需确认 MSRV 1.96 兼容） |
| feature | `iec104 = ["dep:iec104"]`（**不进 default**，D2 裁决） |
| 目录 | `src/plugin/builtin/iec104_client/`（`mod.rs` + `config.rs` + `asdu.rs` + `mapping.rs`） |
| 配置 | `endpoint`（必填）、`period`、`ca`（公共地址，默认 1）、`reconnect_secs`、`interrogation_timeout_secs` |
| 点表 | addr 串 `iec104:{ca}:{ioa}:{type}`，type ∈ M_SP/M_DP/M_ME/F32/…；插件内解析 |
| 采集 | **事件订阅为主**：连上后收变化上送 ASDU → 映射到点；**总召（IC）**做首帧基线 + 周期对账。⚠ **库无 `send_interrogation`，总召须手写 C_IC ASDU**（`Asdu` 字段全 pub，结构体直构可行；**不能用 `Asdu::parse`**——系统命令无 IOA，解析器会误算长度）。约 0.5 人日用于 ASDU 字节级编码/解码单测 |
| 写 | `handle_write` 支持单点/双点遥控（C_SC/C_DC）、设定值（C_SE），带 select-before-operate 选项 |
| 埋点 | `StatTracker` + `TraceIo<T>`（裸报文，**不在豁免清单**——104 是裸报文协议） |
| 测试 | 计划新增 `tests/iec104_client_e2e.rs`（进程内 mock 104 slave）+ 单测（ASDU 编解码/点映射/时标） |
| 文档 | README 插件清单 + `AGENTS.md` 模块表 + `docs/README.md` 索引 |

**关键风险**：
- `iec104` crate 的 `ClientCallback` 模型是"回调推送"，与 rs-iot 的"轮询 tick"范式不同——需在插件内做桥接
  （回调 → 内部缓冲 → tick 时批量转 Sample）——**已实测可行**（探针用 `Arc<Mutex<Vec<Hit>>>` 模拟该桥接）
- simulator 的 104 覆盖 B 级（无遥控正确认）——写命令的对端验证有限，需人工补
  （探针实测：命令方向一律负确认，**遥控闭环在 simulator 上不可达**）
- ~~Edition 2024 + MSRV 1.96 需核对~~ → **已核对**：依赖树纯 Rust（async-trait/atomic_enum/
  humantime-serde/lazy_static/serde/snafu/tokio/tracing），**零 FFI、零 OpenSSL**，与 `rust-version = "1.96"` 不冲突

### 阶段 2：Omron FINS 采集插件（2–3 人日）

| 项 | 内容 |
|---|---|
| 依赖 | `omron-fins = { version = "0.6", optional = true }`（MIT；本机已有缓存，版本已验证）。**只取其编解码类型**（`command`/`header`/`response` 经 `pub use` 导出），不用其阻塞 `Client` |
| feature | `fins = ["dep:omron-fins"]`（不进 default） |
| 目录 | `src/plugin/builtin/fins_client/` |
| 配置 | `endpoint`（必填，host:port）、`period`、`node`（FINS 节点号）、`reconnect_secs`、`transport`（udp/tcp） |
| 点表 | addr 串 `fins:{area}:{offset}:{type}`，area ∈ CIO/WR/HR/DM/AR；bit 访问独立 type |
| 采集 | 轮询批量读（0101/0102），按设备合并相邻区域段。⚠ **`omron-fins` 的 `Client` 是阻塞实现**，但**协议编解码类型全部 `pub use` 导出且是纯字节的** → **走路线二**：复用 `ReadWordCommand`/`FinsResponse` + 自建 tokio 传输（已实测，UDP ~30 行）；FINS/TCP 的 node-address 握手待评估 |
| 写 | 0101/0102 写；支持 bit 写 |
| 埋点 | `StatTracker` + `TraceIo<T>`（UDP 需注意 trace 对 datagram 的适配） |
| 约束 | 写入范围受**已映射点 extent** 限制——越界返回 `11:03`（探针实测）。写命令需先校验地址在已映射区间 |
| 测试 | 计划新增 `tests/fins_client_e2e.rs` + 单测（地址解析/bit 读写/批量合并） |

**注意**：FINS 覆盖 A 级（simulator 侧最成熟的一个），**阶段 2 的 e2e 成功率应最高**。
若阶段 0 探针显示 FINS 明显比 104 顺，可调换 1/2 顺序。

### 阶段 3：MELSEC MC / DLMS 二选一（2–3 人日）

两者的实现模式与前两阶段同构，择一先做：

| | MELSEC MC | DLMS/COSEM |
|---|---|---|
| 依赖 | `plc-comm-slmp = "=5.2.0"`（MIT，本机已有） | `dlms-cosem-kit = { version = "=0.4.0", features = ["client", "wrapper"] }`（MIT OR Apache-2.0）。**只取 sans-I/O 的 `ClientSession`**，自建 tokio 传输 |
| 难点 | 字/位双设备族（X/Y/M/B/F 与 D/W），字序可配；3E/4E 双 profile（地址规格不同）；位设备 extent 限制（越界 `0x0002`）。✅ **原生 async**（tokio），可直接照 modbus 范式写，**无需 spawn_blocking** | OBIS 码语义（不是纯地址），需要 OBIS→工程量映射表；⚠ `access` 默认只读，写须显式 `read_write`。✅ **走路线二**：`dlms-cosem-kit` 是 sans-I/O 架构，`ClientSession` 协议核 + 自建 tokio 传输（已实测，wrapper 帧 + `StreamReassembler`） |
| 附加 | — | 认证（低/高等级）、大块分帧需处理 |

**建议先 MELSEC**：地址模型与现有 modbus/s7 同构（面积+偏移+类型），复用度高；
DLMS 的 OBIS 语义映射需要额外设计，适合阶段 4 之后。

### 阶段 4：收尾与沉淀（0.5 人日）

- 四个插件的 `just check` 全绿 + `--all-features` 全量测试
- CI 补档：`ci.yml` 的 feature 列表、`justfile` 新增 `check-iec104-fins` 档
- `docs/README.md` 索引、`rs-iot/README.md` 插件清单与里程碑、`AGENTS.md` 模块表
- **设备模型文档**：`docs/reference/` 补各协议 addr 串语法与类型表（当前只在插件内解析，
  运维需要一份可查的对照表）

---

## 五、不做的事（明确划界）

| 不做 | 理由 |
|---|---|
| IEC 60870-5-101 采集插件 | 串口协议；`iec104` crate 明确不含 101；老电网才用。等 104 上线后按需再说 |
| BACnet | 楼宇自控场景与本工作区（工业产线/电力）弱相关；`bacnet-rs` 0.3.2 尚在早期 |
| DNP3 | rs-iot README v2 路线提及，但 simulator 侧无服务端，**无对测闭环**；且 `dnp3` crate 非自由许可（见 `../simulator/AGENTS.md` 许可边界） |
| OPC DA client | 需 COM/Windows 绑定，与 rs-iot 跨平台定位冲突；`examples/ext-plugin-opcda-go/` 的 sidecar 路径已覆盖该场景 |
| 改模型层 `addr.rs` 加协议前缀 | 模型层刻意保持协议无关；协议语法下沉到插件解析（规范 §4.4） |
| 插件内核演进（`2026-11-04-plugin-kernel-evolution-design.md`） | 该文 2026-11-25 裁决后仍"待裁决"，且与本计划正交；新插件按**现行规范**做，不等内核 |

---

## 六、与既有文档的关系

- 本计划**不推翻** `docs/decisions/2026-08-26-default-compile-surface.md`（默认编译面裁决）
- 本计划**不推翻** `docs/decisions/2026-11-01-upstream-library-fork-policy.md`（上游库缺陷处置三层策略）
- 本计划**落实** `README.md`「v2 路线」中的 `IEC 60870-5-104 master`
- 本计划的开发规范来源是 `docs/guides/plugin-development-guide.md`；若二者冲突，以**插件开发指南**为准
- 实施时需同步更新：`README.md`（插件清单+里程碑）、`AGENTS.md`（模块表+验证规则）、`docs/README.md`（索引）

---

*本文为计划文档，非实施记录。落地后请另写实施文档并回链本文。*

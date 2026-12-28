# rs-iot 插件开发指南

> **状态**：活文档（权威规范，随插件体系演进同步）
> 本文档是 rs-iot 插件体系的**权威开发规范**。内置 Source/Sink/Processor、外部 sidecar 插件、
> 北向发布、命名约定、目录结构、测试与质量门槛均在此规定。新增插件前必读；review 插件 PR 时
> 以本指南为准绳。
>
> 相关文档：外部插件二进制协议详见 [`external-plugin-protocol.md`](../reference/external-plugin-protocol.md)；
> 工业协议库选型详见外部资料《RUST生态-工业协议研究报告》（仓库外本地目录，未入库）。

## 目录

- [1. 插件体系总览](#1-插件体系总览)
- [2. 命名规范（强制）](#2-命名规范强制)
- [3. 目录结构规范](#3-目录结构规范)
- [4. 内置 Source 开发（南向采集）](#4-内置-source-开发南向采集)
  - [4.13 同步 / 阻塞协议库接入规范（强制）](#413-同步--阻塞协议库接入规范强制)
- [5. 内置 Sink 开发（北向出口）](#5-内置-sink-开发北向出口)
- [6. 订阅型变换与 Processor](#6-订阅型变换与-processor)
- [7. 外部插件开发（sidecar bridge）](#7-外部插件开发sidecar-bridge)
- [8. 通用数据契约](#8-通用数据契约)
- [9. 测试规范](#9-测试规范)
- [10. 验证与质量门槛](#10-验证与质量门槛)
- [11. 迁移与兼容](#11-迁移与兼容)
- [12. 附录：新增插件检查清单](#12-附录新增插件检查清单)

---

## 1. 插件体系总览

rs-iot 是工业协议网关：**南向 N 种设备协议 × 北向 M 种对接协议**。插件体系用分层 + 双总线把
N×M 网状耦合降维成 N+M——每个协议只对接总线，不互相适配。

### 1.1 三类插件（按职责正交）

| trait | 职责 | 方向 | 现有实现（10 个，2026-10-31；feature 门见 §3.4） |
|---|---|---|---|
| `Source` | 产出数据，推入 hub | 南向（设备 → rs-iot） | dataSim / selfMonitor / sidecarClient / modbusClient / opcuaClient / s7Client / eipClient / luaClient / **luaTransform**（订阅型：消费 EventBus 而非真机采集） |
| `Sink` | 消费数据，发往外部 | 北向（rs-iot → 云/总线） | **luaNorth**（唯一 Sink，MQTT 北向；旧 mqttPub 已删，T8 无损迁移为默认 luaNorth 实例，见 §5） |
| `Processor` | 转换 Sample | 中间（hub → pipeline） | passthrough（恒定）/ rhai（feature `transform`，**Q7 冻结不接线**，见 §6） |

契约定义见 `src/plugin/traits.rs`；权威注册清单 = `src/plugin/builtin/mod.rs` 的模块声明（带 feature 门）。
运行时清单 = `GET /api/v1/plugins`（返回**当前编译面**的 sources/sinks，裁剪构建下 s7/eip 不在列表）。

### 1.2 三层形态（按运行位置）

| 层 | 形态 | 注册方式 | 适用 |
|---|---|---|---|
| **L1 内置** | Rust trait，编进单一二进制 | `inventory` 静态注册 | 主流协议（OPC UA/Modbus/S7/EtherNet-IP/IEC 104/MELSEC/FINS/DLMS），零开销 |
| **L2 外部** | 进程外任意语言，经 TCP bridge 接入 | `host_kind=external` + token | 协议 rs-iot 暂不支持、或复用既有 C/Go/Python 采集库 |
| **L3 WASM** | wasmtime/extism 扩展（路线） | 动态加载 | v2，隔离沙箱 + 热加载 |

> **同步库的接入路径**：第三方协议库若非 async，按 [§4.13](#413-同步--阻塞协议库接入规范强制)
> 的三条路线（A 原生 async / B 拆层 + 自建 async 传输 / C `spawn_blocking` 隔离）择一，
> **不得在 async task 里直接调用阻塞函数**。

### 1.3 双总线架构

```
── 数据上行总线 ──────────────────────────────────────────────
N × Source ──► hub(mpsc 512) ──► pipeline(Processor) ──► lux rtdata:<devid>
   读出口（都从 lux rtdata 取最新值）：luaNorth 北向实例(pull) / GET /api/v1/rtdatas

── 控制下行总线（CtlRegistry）──────────────────────────────
MQTT <hwid>/command / POST /api/v1/command/send ──► CtlRegistry.try_send(64)
   ──► 实例 Source::run 的 cmd_rx ──► handle_write
```

> MQTT `<hwid>/command` 订阅随 T8 迁移落在默认 luaNorth 实例的 down 回调
> （`lua_north/compat.rs`，订阅项由宿主配置生成），不再有独立 mqtt_pub 模块。

- **南向采集与北向发布完全解耦**：Source 只写 hub，Sink 只从 lux rtdata 读（pull）或从独立
  channel 读（push）。lux rtdata 是唯一数据交汇点。
- **单 Source 启停不影响管道**：所有 Source 输出汇聚到一个共享 hub，pipeline 单消费者
  （见 `src/plugin/instance.rs` `InstanceManager`）。

### 1.4 核心解耦机制（五条）

1. **trait 契约**——框架依赖抽象（Source/Sink/Processor），不依赖具体协议实现
2. **channel 解耦**——hub（512，`lib.rs` 构造）+ cmd（64）异步边界 + 背压；写命令 `try_send`
   非阻塞，channel 满丢弃（对标 Go 版 `default` 语义，**勿改阻塞**）
3. **lux 作进程内数据总线**——RESP 契约，上下游无直接引用
4. **`inventory` 静态注册**——编译期发现，无注册顺序依赖，编进单一二进制
5. **`CancellationToken`**——独立启停；控制面（cmd）不阻塞数据面（hub）

---

## 2. 命名规范（强制）

插件有**三层命名**，必须从注册名机械派生，保证可互推。

### 2.1 三层命名映射规则

| 层 | 规则 | 从注册名派生 | 示例 |
|---|---|---|---|
| **注册名** `app_code` | lowerCamelCase | （基准） | `s7Client` |
| **目录名** | snake_case | `s7Client` → `s7_client` | `s7_client/` |
| **struct 名** | UpperCamelCase | `s7Client` → `S7Client` | `S7Client` |

互转规则：lowerCamelCase ↔ snake_case（在大小写边界插 `_` 再小写）；lowerCamelCase ↔
UpperCamelCase（首字母大写）。

### 2.2 注册名锁定（持久化契约）

**注册名（`app_code`）一经发布即锁定，不得改名**。原因：

- 它持久化在 lux `instances` Hash 表（`HGET instances` 的 JSON `app_code` 字段）
- REST 建实例、MQTT 写命令路由、`registry::find_source(name)` 都按它匹配
- 改名 = 破坏所有已部署实例的配置（启动后找不到插件 → 实例无法拉起）

如果必须改，只能新增别名映射（`find_source` 兼容老名），不得直接 rename。

### 2.3 现状清单与偏差（18 个，2026-12-16）

| 注册名 | 目录名 | struct | feature | 状态 |
|---|---|---|---|---|
| `dataSim` | `data_sim/` | `DataSim` | — | ✓ 已规范化（原 `datasim.rs` 连写，2026-08 修正） |
| `selfMonitor` | `self_monitor/` | `SelfMonitor` | — | ✓（自监控设备 devid=rsiot） |
| `sidecarClient` | `sidecar_client/` | `SidecarClient` | — | ✓（写回执经 `CommandAck.cmd_id` 关联，断连/失联丢弃在飞命令立即回执失败，§4.6） |
| `modbusClient` | `modbus_client/` | `ModbusClient` | modbus（默认开） | ✓（拆子模块，见 [§3.1](#31-子目录结构目标态)） |
| `opcuaClient` | `opcua_client/` | `OpcuaClient` | opcua（默认开） | ✓ |
| `s7Client` | `s7_client/` | `S7Client` | s7（默认关） | ✓ |
| `dlt645Client` | `dlt645_client/` | `Dlt645Client` | dlt645（默认关，不并入 proto-extra） | ✓（645-2007 串口/TCP、DI 家族表、WriteAcl/write-verify、异常应答与坏 CRC 重连；进程内 TCP/PTY mock e2e 6 例；跨仓对 simulator-v2 `dlt645` 从站 e2e 5 例） |
| `eipClient` | `eip_client/` | `EipClientPlugin` | eip（默认关） | ⚠ struct 带.Plugin 后缀，是唯一偏离三层派生的存量偏差（保留不改，记录在案） |
| `luaClient` | `lua_client/` | `LuaClient` | lua（默认开） | ✓（写回执：`on_write` 正常 → Ok、`error()`/超预算/未定义 on_write → Err，§4.6） |
| `luaTransform` | `lua_transform/` | `LuaTransform` | lua（默认开） | ✓（Source 订阅型，非 Processor） |
| `luaNorth` | `lua_north/` | `LuaNorth` | lua（默认开） | ✓（唯一 Sink；旧 mqttPub 已删，见 §5） |
| `iec104Client` | `iec104_client/` | `Iec104Client` | iec104（默认关） | ✓（总召/自发/命令矩阵：`sp`/`dp`/`st`（方向）/`bo`（无 S/E）/`na`/`nb`/`nc` 七型 + SBO + 拒绝路径/生命周期/停机中断写；simulator e2e 9 例） |
| `iec101Client` | `iec101_client/` | `Iec101Client` | iec101（默认关） | ✓（FT1.2 非平衡主站：总召/自发 + 七类命令 + SBO + 对时 + 断链重连 + 停机；COT/CA/IOA 三宽度可配且编解码共用同一 profile；帧级 golden 锁 wire；simulator PTY e2e 9 例） |
| `melsecClient` | `melsec_client/` | `MelsecClient` | melsec（默认关） | ✓（3E/4E 读写 + 六类型读写矩阵 + verify_write + 可配置合并空洞/停机中断写；simulator e2e 8 例） |
| `dlmsClient` | `dlms_client/` | `DlmsClient` | dlms（默认关） | ✓（关联/with-list/写/重关联/GBT 重组/secret 引用；simulator e2e 6 例） |
| `finsClient` | `fins_client/` | `FinsClient` | fins（默认关） | ✓（UDP/TCP 读写/六类型读写矩阵/双字序/可配置合并空洞/停机；simulator e2e 10 例） |
| `pmuClient` | `pmu_client/` | `PmuClient` | pmu（默认关） | ✓（GB/T 26865.2-2011 V3 双管道：CFG-1 闸门/通道映射/单位双档/坏帧重同步/重连/停机；只读，不声明写回执；simulator e2e 6 例） |
| `ethercatClient` | `ethercat_client/` | `EthercatClient` | ethercat（默认关，Linux-only、不并入 proto-extra） | ✓（PDO 位级映射/读写矩阵 + SDO expedited/normal/segmented 读写 + 看门狗/重连/停机；KickCAT Lane B e2e 32 例（含 WKC/超时/背压/拒绝进 OP 四类故障注入）+ C++ 主站差分 1 例；Lane A 未跑） |

新增插件必须从注册名严格派生目录名与 struct 名（存量偏差 `EipClientPlugin` 不作为先例）。

---

## 3. 目录结构规范

### 3.1 子目录结构（目标态）

```
src/plugin/builtin/
├── mod.rs                  # 仅 `pub mod xxx;` 声明（一行一插件，字母序；协议插件带 #[cfg(feature)]
├── data_sim/               # —（无条件编译）
├── self_monitor/           # —
├── sidecar_client/         # —（或拆 acceptor.rs / codec.rs / frame.rs）
│   └── mod.rs
├── dlms_client/            # #[cfg(feature = "dlms")]
├── eip_client/             # #[cfg(feature = "eip")]
├── ethercat_client/        # #[cfg(all(feature = "ethercat", target_os = "linux"))]
├── fins_client/            # #[cfg(feature = "fins")]
├── iec104_client/          # #[cfg(feature = "iec104")]
├── lua_client/             # #[cfg(feature = "lua")]
├── lua_north/              # #[cfg(feature = "lua")]（唯一 Sink + compat 默认北向实例）
├── lua_transform/          # #[cfg(feature = "lua")]
├── melsec_client/          # #[cfg(feature = "melsec")]
├── modbus_client/          # #[cfg(feature = "modbus")]；大插件：拆子模块（原 1733 行 → 6 文件）
│   ├── mod.rs              # Source impl + handle_write + Evt + inventory + tests（~960 行）
│   ├── config.rs           # Transport / ModbusCfg / parse_cfg
│   ├── address.rs          # Func / Type / Order / PointSpec / parse_* / addr_*
│   ├── codec.rs            # 字节序 perm / decode / encode / decode_point / encode_value
│   ├── merge.rs            # Region / merge_regions
│   └── transport.rs        # connect / UdpIo / 串口参数映射
├── opcua_client/           # #[cfg(feature = "opcua")]；中等插件：单 mod.rs 足够
│   └── mod.rs
└── s7_client/              # #[cfg(feature = "s7")]
    └── mod.rs
```

**规则**：
- 每个插件一个**唯一命名的子目录**（目录名 = 注册名 snake_case，见 [§2.1](#21-三层命名映射规则)）
- 子目录内至少一个 `mod.rs`；复杂插件可拆同级 `.rs` 子模块，由 `mod.rs` 用 `mod xxx;` 声明并
  `pub use` 重导出对外项
- `builtin/mod.rs` **只放 `pub mod xxx;` 声明**，不放任何逻辑

### 3.2 单文件 vs 多文件（阈值）

| 插件规模 | 结构 | 判断依据 |
|---|---|---|
| < 500 行 | 单 `mod.rs` | datasim / self_monitor / opcua / s7 / sidecar |
| 500–1000 行 | 单 `mod.rs` 仍可接受 | 接近上限时评估拆分 |
| > 1000 行 | **拆子模块** | modbus_client（~1700 行）应拆 transport/codec/address/merge |

拆分边界按**正交关注点**（传输 / 编解码 / 地址模型 / 批量合并），不按"函数多寡"。拆分是机械
重构，必须保证行为零变化（全量测试保回归）。

### 3.3 `mod.rs` 职责

子目录的 `mod.rs` 负责：
1. 插件 struct 定义 + `impl Source`/`Sink`
2. `inventory::submit!` 静态注册（**每个插件恰好一次**）
3. `pub use` 重导出插件 struct（供 `find_source` 工厂返回）
4. 子模块声明（`mod transport;` 等，私有，不对外）

### 3.4 feature gate（编译面裁剪）

协议插件**必须**挂 feature 门（决策 [2026-08-26 默认编译面](../decisions/2026-08-26-default-compile-surface.md)；
机制见 [2026-08-07 feature-gating](../decisions/2026-08-07-feature-gating-protocols.md)）。新增协议插件四步：

1. `Cargo.toml` `[dependencies]`：协议库 `default-features = false, optional = true`（惯例见 tokio-modbus/rust-ethernet-ip 条目）
2. `Cargo.toml` `[features]`：`<name> = ["dep:<crate>"]`；**是否进 `default` 需裁决**——当前
   `default = ["lua", "lua-http", "opcua", "modbus"]`，s7/eip 显式 `--features` 启用
3. `src/plugin/builtin/mod.rs`：`#[cfg(feature = "<name>")] pub mod xxx_client;`
4. 测试：新增端到端测试文件（对标 `tests/s7_e2e.rs` / `tests/eip_client_e2e.rs`），非默认 feature
   的测试文件头加 `#![cfg(feature = "xxx")]`（文件级门）；CI 侧 `just check-s7-eip` 同理扩

**行为语义**：关掉 feature ≠ 编译失败——`find_source` 优雅降级，建实例时返回
`source plugin not found: <app_code>`（`instance.rs`），实例无法拉起但主程序照常运行。
**排障提示**：实例报 plugin not found / `/api/v1/plugins` 列表里没有某插件 → 先确认构建带了
对应 feature（`cargo build --features s7,eip`），再查注册名拼写。

**插件开发期编译面（2026-12-12 起，强制）**：协议插件开发/测试**不启用 `history`**
（不编译 chronix），命令统一为：

- 单插件：`cargo test -j 2 --no-default-features --features "lua,<plugin>" ...`
- 四插件：`cargo test -j 2 --no-default-features --features "lua,proto-extra" ...`
- EtherCAT（Linux-only、独立 feature）：`just check-ecat`——三档都过真跑门禁 `scripts/ecat-assert-real-run.sh`（设 `RS_IOT_REQUIRE_TEST_FIXTURE=1` 让夹具缺失在进程内 panic + 核对实跑数 == `--list` 声明数）。**不要直接跑裸 `cargo test`**：夹具缺失时用例走 `return`，libtest 记作通过，日志照样 `test result: ok`——绿而没测。也别指望加 `--nocapture` 抓 SKIP：它把用例的 `eprintln!` 灌进 stdout，runner 上实测把 32 passed/197s 拖成 8 passed/390s（设计 §16）。
- **禁用** `--all-features` 与 `just lint` 的 all-features 档（会编译 chronix）

`chronix` 是 optional **path 依赖**：即使不启用 `history`，Cargo 仍需解析
`../chronix-fork/crates/chronix/Cargo.toml`（否则 workspace 解析失败）——这是**清单解析**，
不是编译；判定不编译的依据是 `cargo tree --no-default-features --features "lua,<plugin>"
| grep -c chronix` 为 0。

dataSim / selfMonitor / sidecarClient 无条件编译（不挂门——自监控与外部接入是系统能力，非可选协议）。

---

## 4. 内置 Source 开发（南向采集）

Source 是最常见插件类型（设备协议采集）。本节给出强制契约 + 推荐范式。

### 4.1 Source trait 契约

```rust
// src/plugin/traits.rs
#[async_trait]
pub trait Source: Send + Sync {
    /// 插件名（注册表 key，必须与 inventory submit 的 name、app_code 三者一致）。
    fn name(&self) -> &'static str;

    /// 运行采集循环：产出经 tx 推入 hub，命令从 cmd_rx 消费，token 取消时退出。
    ///
    /// `tx` 是 `SampleSender`（D-OWN-1：send/try_send 遮蔽转发前把 devid 归属
    /// 登记到 lux dev2inst）；`Deref` 回 `mpsc::Sender` 兼容其余用法。
    async fn run(
        &self,
        ctx: HostContext,
        inst: InstConfig,
        tx: SampleSender,
        cmd_rx: mpsc::Receiver<CtlMessage>,
        token: CancellationToken,
    );
}
```

**`SampleSender` 契约**（`src/plugin/sample_sender.rs`，D-OWN-1 起替换裸 `mpsc::Sender<Sample>`）：

- **用法与裸 Sender 几乎一致**：`tx.send(sample).await` / `tx.try_send(sample)` 直接用，
  其余方法（`clone`/`is_closed`/`capacity`…）经 `Deref` 透传——**自身 `send`/`try_send` 方法
  遮蔽 Deref 的**（Rust 方法查找优先自身），转发前把 `sample.devid` 归属登记到 lux `dev2inst`
  （设备 → 宿主实例路由表；进程内 `seen` 去重，同 devid 仅首次 HSET）
- **先登记后转发**：样本即使因背压被丢弃，devid 已产出即归属成立（丢样不否定归属）；
  登记失败仅 warn 不阻断数据面（最终一致，启动预登记兜底）
- `Clone` 全共享（inner/lux/seen 同一登记态）——同实例多任务克隆后共享去重表
- **插件不要绕过它**：不要缓存裸 Sender、不要自己写 lux dev2inst——直接用 `tx` 即可
- `InstanceManager::start_source` 是唯一构造点；测试/北向黑洞通道用 `SampleSender::untracked`（纯转发不登记）

**硬性约束**：
- `name()` 返回值、`inventory::submit!` 的 `name` 字段、配置里的 `app_code` **三者必须完全一致**
  （否则 `find_source` 找不到）
- `run` 在独立 tokio task 中执行（`InstanceManager::start_source` spawn），**task 退出即实例停止**
- `run` 必须在 `token.cancelled()` 时及时退出（`InstanceManager::stop` 有 3s 超时，超时强杀）

### 4.2 HostContext 注入

`ctx: HostContext`（`src/host.rs`）注入宿主能力，所有插件可用：

| 字段 | 类型 | 用途 |
|---|---|---|
| `ctx.lux` | `lux::EmbeddedClient` | 进程内 lux（零拷贝）。一般 Source 不直接用——推 hub 即可，pipeline 写 rtdata |
| `ctx.hwid` | `Hwid` | 边缘端硬件 ID，组装 `Sample.hwid` |
| `ctx.shutdown` | `CancellationToken` | 全局关闭（task 应用 `token` = `shutdown.child_token()`，但框架已传 `token` 参数，直接用） |
| `ctx.ctl_registry` | `CtlRegistry` | 命令路由表（框架已自动 register/unregister，插件一般不直接用） |
| `ctx.bridge_registry` | `BridgeRegistry` | 外部插件连接分发（仅 sidecarClient 用） |
| `ctx.metrics` | `Arc<ProcessMetrics>` | 进程级指标（M4，`/metrics` 出口） |
| `ctx.trace_registry` | `TraceRegistry` | 报文 trace 开关注册表（P1：裸报文协议包 `TraceIo` 用，见 §4.12） |
| `ctx.event_tx` | `EventBus` | SSE 事件总线（luaTransform 订阅它做数据加工；普通 Source 不用） |
| `ctx.history` | `Option<HistoryHandle>` | 历史归档旁路句柄（Phase 1b；恒由 pipeline 出口 fan-out，插件不碰） |

（字段清单以 `src/host.rs` `HostContext` 为权威，共 9 项。）

**普通采集插件只需 `ctx.hwid`**（组装 Sample）+ 按需 `ctx.trace_registry`/`ctx.metrics`。lux/registry 由框架管理。

### 4.3 配置解析（`app_config`）

`inst.app_config: serde_json::Value`（任意 JSON）由插件自行解析。约定：

```rust
fn parse_cfg(app: &serde_json::Value) -> Result<S7Cfg, String> {
    let endpoint = app
        .get("endpoint")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "app_config.endpoint missing".to_string())?;
    let period = app.get("period").and_then(|v| v.as_u64()).unwrap_or(2).max(1);
    // ...
    Ok(S7Cfg { /* ... */ })
}
```

- **缺失字段容错**：必填字段缺失报错（`Err(String)`），可选字段用 `unwrap_or(default)`
- **边界 clamp**：如 `period` 最小 1（`.max(1)`），避免 0 导致 ticker 空转
- **返回 `Result<_, String>`**：插件内部用 String 错误（对标 opcua/modbus/s7），不进 `RsIotError`
  （见 [§4.7](#47-错误处理)）
- 解析失败：`tracing::warn!` + `return`（task 退出，实例标记 Failed）
- **连接凭证支持 `secret:<ref>`**：`password` 等敏感字段先原样保留，在 `run()` 装配期
  用 `db::secrets::resolve_ref(Some(&raw), &ctx.lux)` 解析成明文后再连接；明文**不得**
  写入日志、错误文本或指标。引用已配置但 lux secrets 无值、且协议要求认证时，必须
  拒绝启动（不得静默退回匿名连接）。

### 4.4 设备/变量模型

> **M-2 起变更（2026-08-25）**：`InstConfig.devices` 已是 **`Vec<DeviceBinding>`**，
> 不再是 `DeviceSpec`。旧 `DeviceSpec`/`ChildSpec`（`label/value/children`）**已退役**——
> 持久层不再写入，仅 `model::migrate` 迁移命令与装配期展开消费。

`inst.devices: Vec<DeviceBinding>`（`src/types.rs:236`）：

```rust
pub struct DeviceBinding {
    pub devid: String,                    // 引用的 devreg 设备 id
    pub bind: BTreeMap<String, String>,   // 协议绑定参数（如 {"slave_id":"2"}；值均为字符串）
}
```

**插件拿点表的正确方式**（装配期展开，勿自行解析元数据）：

```rust
// 在 run 入口一次性展开（对标 modbus_client/mod.rs:305、opcua_client、s7_client）
let specs: Vec<DeviceSpec> = crate::model::expand::expand_to_specs(&ctx.lux, &inst.devices).await?;
// specs[i].value = devid（Sample.devid）
// specs[i].children[].value = 协议地址串
// specs[i].children[].label = Sample.values 的 key（空则回退 value）
// specs[i].children[].r#type = 值类型（float/int/bool/i16/f32…，插件自定义语义）
```

**DeviceSpec / ChildSpec 仍存在，但只是"装配期只读视图"**（`model::expand` 合成）：

```rust
struct DeviceSpec  { label: String, value: String, children: Vec<ChildSpec> }
struct ChildSpec   { label: String, value: String, r#type: String }
```

**约定**（所有内置 Source 一致）：
- `DeviceSpec.value` = 设备 ID（`Sample.devid`）
- `ChildSpec.value` = 协议地址串（来自设备模型模板 + 参数/覆盖解析）
- `ChildSpec.label` = `Sample.values` 的 key（空则回退用 `ChildSpec.value`）
- `ChildSpec.r#type` = 值类型，由插件定义语义（opcua 的 opc_type / modbus 的 bit/i16/f32 / s7 的 kind）
- 绑定参数（`bind`）由插件自行解释（如 modbus 的 `slave_id`）；展开时 `params` 占位符替换与
  `overrides` 三态覆盖已在 `expand_to_specs` 内完成

**预解析**：`run` 入口一次性展开并解析成插件内部结构，采集循环内不再重复
（对标 `modbus_client/mod.rs:305`）。

**启动前置**：`startinst` 前绑定必须可展开——devices 引用的 devreg 设备/模型不存在或参数缺失，
展开失败直接 **404 拒启**（`routes_sys.rs`，语义见 rest-api.md §4.2）。新插件联调"实例起不来"
先查这条链：devmodel → devreg → inst.devices 绑定。

### 4.5 采集循环范式（`select!` 模板）

所有内置 Source 遵循同一骨架（参考 `opcua_client/mod.rs` run、`s7_client/mod.rs` run）：

```rust
async fn run(&self, ctx, inst, tx, mut cmd_rx, token) {
    let inst_id = inst.inst_id.clone();
    let cfg = match parse_cfg(&inst.app_config) {
        Ok(c) => c,
        Err(e) => { tracing::warn!("[s7Client] inst {inst_id} bad config: {e}"); return; }
    };
    // 预解析 devices（见 §4.4）
    let devices = /* ... */;
    // 启动期 tag→地址/类型索引（§4.6：HMI `{tag,value}` 写命令反查）
    let write_index = /* ... */;

    let mut ticker = tokio::time::interval(Duration::from_secs(cfg.period));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // StatTracker（§4.12）：select! 第 4 分支周期 flush
    let mut tracker = crate::plugin::stat_tracker::StatTracker::new(inst_id.clone(), ctx.lux.clone());
    let mut flush_ticker = crate::plugin::stat_tracker::flush_ticker(&inst_id);

    let mut conn: Option<Connection> = None;   // 懒连接 + 断线重连

    loop {
        tokio::select! {
            _ = token.cancelled() => {
                tracing::info!("[s7Client] inst {inst_id} stopping");
                break;
            }
            msg = cmd_rx.recv() => {
                // 通道关闭（stop 先 unregister 再 cancel）即退出——`None` 空转会让
                // select 立即重新 Poll 成热循环（与 modbus `Evt::Cmd(None) => break` 对齐）。
                let Some(m) = msg else { break };
                let result = if m.cmd == "write" {
                    // 写命令必须与 token 竞速：对端无响应时 io_timeout 可长达数秒，
                    // 不能让它拖住实例停机（§4.9）。
                    let write = handle_write(&conn, &m.data, &m.devid, &write_index);
                    tokio::pin!(write);
                    tokio::select! {
                        r = &mut write => r,
                        _ = token.cancelled() => {
                            ctx.ctl_registry.finish_write(
                                m.request_id.as_deref(),
                                Err("实例停止，写命令已中断（结果未知）".to_string()),
                            );
                            break;
                        }
                    }
                } else {
                    Err(format!("实例不支持命令 '{}'（仅 write）", m.cmd))
                };
                if let Err(e) = &result {
                    tracing::warn!("[s7Client] inst {inst_id} cmd {} 失败: {e}", m.cmd);
                }
                // F-2：业务结果回流 REST 写入口（200/422/504，见 §4.6）
                ctx.ctl_registry.finish_write(m.request_id.as_deref(), result);
            }
            _ = flush_ticker.tick() => {
                tracker.flush_if_due().await;
            }
            _ = ticker.tick() => {
                // 1. 懒连接 / 重连
                if conn.is_none() {
                    // 建连/握手必须有界，且同样与 token 竞速（DNS/TCP/握手都可能挂住）。
                    let connect = tokio::time::timeout(cfg.io_timeout(), connect(&cfg));
                    tokio::pin!(connect);
                    match tokio::select! {
                        r = &mut connect => r,
                        _ = token.cancelled() => break,
                    } {
                        Ok(Ok(c)) => conn = Some(c),
                        Ok(Err(e)) => { tracing::warn!(...); continue; }
                        Err(_) => { tracing::warn!("connect timeout"); continue; }
                    }
                }
                // 2. 逐设备采集 → 组装 Sample → tx.send
                // 3. 读失败且为连接错误 → conn = None（下个 tick 重连）
            }
        }
    }
    // 清理（断开连接、abort handle）
    if let Some(mut c) = conn { let _ = c.disconnect().await; }
    tracing::info!("[s7Client] inst {inst_id} exited");
}
```

**关键点**：
- **四个 select 分支**：`token.cancelled()` / `cmd_rx.recv()` / `flush_ticker.tick()` /
  `ticker.tick()`——缺一不可；`cmd_rx` 返回 `None` 必须 `break`（否则 select 空转热循环）
- **懒连接**：首个 tick 才连接，连接失败 `continue`（下个 tick 重试），不阻塞 task
- **断线重连**：读失败 + 连接错误 → `conn = None`，下个 tick 重连（对标 opcua `session=None`）
- **建连/握手时限**：`connect`（含 TCP/UDP 建连与协议握手）必须包 `tokio::time::timeout`，
  并与 `token.cancelled()` 竞速；不允许裸 `connect().await` 直接出现在 select 分支
- **`MissedTickBehavior::Skip`**：积压 tick 跳过，不补偿（避免catch-up 风暴）
- **ticker 错峰**：多实例整点同步触发会形成脉冲——用 `src/ticker.rs` 的 FNV-1a 确定性相位
  （`fnv1a(inst_id) % period_ms`）把首 tick 散布开（对标 data_sim/modbus；`pipeline::route`
  的 devid 分片复用同算法）
- **`tx.send(sample).await.is_err()` → break**：hub 关闭（pipeline 挂），task 退出
- **埋点（M4）**：task 内持 `StatTracker::new(inst_id, ctx.lux.clone())`，select! 加第 4 分支 `flush_ticker.tick() → tracker.flush_if_due()`；采集成功 `tracker.tick_ok(elapsed_ms)`、失败 `tracker.tick_fail(reason)`。连接底层 IO 包 `TraceIo::new(stream, inst_id, ctx.trace_registry.clone())` 接入报文 trace（详见 [§4.12](#412-运行指标与诊断m4--p1-已落地)）

### 4.6 写命令（`cmd_rx` + `handle_write` + 写回执）

控制下行经 `CtlRegistry` 路由到实例 `cmd_rx`（channel 64，`try_send` 非阻塞）。插件在 select
的 `cmd_rx.recv()` 分支处理，**处理结果必须经回执回流**（F-2，2026-11-01 协议语义审查）：

```rust
// run() 装配成功后声明本实例支持回执（REST 据此在窗口内等待业务结果）
ctx.ctl_registry.declare_write_ack(inst_id.as_str());

// select! 的 cmd 分支
let Some(m) = msg else { break };            // 通道关闭 = 实例停止
let result: Result<(), String> = if m.cmd == "write" {
    handle_write(&conn, &m.data, &m.devid, &write_index).await
} else {
    Err(format!("实例不支持命令 '{}'（仅 write）", m.cmd))
};
if let Err(e) = &result {
    tracing::warn!("[s7Client] inst {inst_id} cmd {} devid {} 失败: {e}", m.cmd, m.devid);
}
ctx.ctl_registry.finish_write(m.request_id.as_deref(), result);
```

**载荷契约**（两种等价、原生地址形式优先；四家内置协议插件均已实现）：

- 原生：`{"address":"holding:0:f32:ABCD","value":12.34}`（opcua 为 `node_id`、eip 为 CIP
  路径、s7 另带 `kind`）
- HMI：`{"tag":"点位显示名","value":12.34}`——按 `msg.devid` 在**启动期建立的 tag→地址索引**
  反查（`WriteIndex`）；devid 内查不到时可全表唯一同名兜底，**重名必须报错**，不得猜
- 写目标索引在 `run` 装配期建好（`ChildSpec.label`/`value` + 类型），采集循环内不重建

**回执语义**（`src/host.rs` `WriteAcks`；REST 侧见 `src/api/routes_command.rs`）：

- `finish_write(Some(request_id), Ok(()))` = 业务成功 → REST `200 {"acked":true}`
- `finish_write(Some(id), Err(reason))` = 明确失败（坏 JSON / 无此 tag / 未连接 / 对端拒绝 /
  超时）→ REST `422 {"status":"error","error":reason}`
- 未在 `WRITE_ACK_TIMEOUT`（12s）内回报 → REST `504`；调用方可用 `"ack": false` 跳过等待
- `request_id` 为 `None`（MQTT 等旁路）时回执是 no-op；实例 `unregister` 时声明自动撤销
- **声明时机**：配置与绑定装配成功后再声明；早期 `return` 的实例不声明（避免写入口白等）

**约定**：
- `CtlMessage.cmd` 通常是 `"write"`；其他 cmd 也应以 `Err` 回流（不要只 warn 后返回成功）
- `CtlMessage.data` 是 JSON 字符串，**插件自定义 schema**
- 未连接时**立即 `Err("not connected")`**，不排队（写命令"最新值生效"语义）
- 写失败不 panic、不阻塞采集；失败文本要能定位（地址 / tag / 取值 / 对端错误码）
- **停机可中断**：`handle_write` 的 await 必须与 `token.cancelled()` 竞速；停机分支先
  `finish_write(..., Err("实例停止，写命令已中断（结果未知）"))` 再 `break`，既不让
  REST 写入口等满 12s，也不让 `io_timeout` 拖住 `InstanceManager::stop` 的 3s 上限

**写入口**（插件不感知，统一经 CtlRegistry）：
- MQTT `<hwid>/command` 订阅（T8 起随默认 luaNorth 实例的 down 回调，`lua_north/compat.rs`）
- REST `POST /api/v1/command/send`（`routes_command.rs` → `InstanceManager::send_ctl`）

### 4.7 错误处理

**两层错误**：
- **库公开 API**（`src/error.rs` `RsIotError` + `TResult`）：thiserror + `#[non_exhaustive]`，
  覆盖 lux/io/bcrypt/json/toml/mqtt/jwt + Config/Identity。**新错误来源加 `#[from]` 变体**
- **插件内部**：`Result<_, String>`（对标所有内置插件）。协议库错误（如 `S7Error`/`modbus Error`）
  经 `to_string()` 转 String；**不进 `RsIotError`**（插件错误不在库公开 API 暴露）

**运行时错误降级**：连接/读/写失败一律 `tracing::warn!` 继续，**绝不 panic**（对标
pipeline/mqtt/opcua/modbus/s7 既有约定）。panic 会拖垮整个 task 甚至进程。

**配置错误**：`parse_cfg` 失败 → warn + task 退出（实例 Failed），不 panic。

### 4.8 日志

- **`tracing`**（不是 `log`/`println!`）
- **模块前缀**：`[pluginName]`（如 `[s7Client]`/`[modbusClient]`），便于 grep 过滤
- **关键入口加 `#[tracing::instrument]`**（对标 `InstanceManager::start_source`）
- **级别**：
  - `info!`：连接建立/断开、task 启动/退出、配置推送
  - `warn!`：连接失败、读/写失败、坏配置、坏帧、丢命令（降级继续类）
  - `error!`：罕见（一般用 warn，error 留给致命）
- **不输出敏感信息**：bcrypt 哈希、JWT 明文、lux passwords 表、外部 token 明文。`hwid` 可输出；**线缆上含凭据的帧（DL/T 645 写帧的密码/操作者码、DLMS `auth=low` 关联请求的口令）经报文 trace 输出前必须脱敏**（见 §4.12「敏感帧脱敏」）。
- **稳态可观测性**：长驻采集/发布插件不能只在连接与异常时打日志；`info!` 除启停/连接外应含周期性运行摘要（如 60s 一次 session/mode/points/bad_quality/errors），否则实例详情「运行日志」在稳态长期为空。
  - **落地形态**：用 `crate::plugin::stat_tracker::status_log_ticker(inst_id)`——60s 周期、**首拍在 60s 之后**、按 `phase_ms(inst_id + "#status")` 在 [60s, 120s) 内散相、`MissedTickBehavior::Skip`。不要手写裸 `tokio::time::interval(60s)`（首拍立即：启动瞬间打一条全 0 摘要；多实例同刻启动挤在同一秒）。ticker 声明在**会话循环之外**（跨重连存续，不随每次会话重建）。参考实现：`opcua_client/mod.rs`。
  - **采用状态（2026-12-27 复核后）**：19 个长驻插件全部落地——opcua / modbus / s7 / eip / melsec / iec104 / iec101 / pmu / dlt645 / s7ppi / fins / dlms / luaClient / luaNorth / luaTransform / sidecarClient / ethercatClient / dataSim / selfMonitor。新增插件按本条强制。
  - **容量注意**：摘要行与运行日志共享进程级单一 ring buffer（`[log].ring_buffer_capacity`，默认 2000 条）。实例数 N 时，任意实例的 warn/error 在 `/logs/recent` 快照里的可见窗口约 `2000 ÷ (N/60)` 秒（N=100 约 20 分钟，N=500 约 4 分钟）——多实例部署按 `N × 60` 量级评估并上调容量（落盘 daily 日志不受影响）。

### 4.8.1 周期摘要行（参考模板）

```rust
// ticker 建在会话循环之外（一次）；不要手写裸 interval(60s)
let mut status_log_ticker =
    crate::plugin::stat_tracker::status_log_ticker(inst_id.as_str());
// select! 内：
_ = status_log_ticker.tick() => {
    tracing::info!(
        "[<pluginName>] inst {inst_id} 运行状态: session={} health={} ticks={} fails={} <协议计数器…>",
        if connected { "connected" } else { "disconnected" },
        tracker.status(),
        tracker.tick_count(),
        tracker.fail_count(),
    );
}
```

要求：
- 一行内含：**会话态** `session=`（连接/断开；摘要只在会话内轮询的插件写 `session=open`/`session=up`；无长连接的 luaClient 省略）+ **`health=`**（`tracker.status()`：running/degraded/stopped——`session=` 只反映连接对象在不在，健康以它为准）+ **成功/失败计数**（`tracker.tick_count()`/`fail_count()`）+ 协议特有计数器（重连/坏点/帧数等）。
- 字段语义必须真实：不得用"曾经连上过"之类的历史标志冒充当前状态（如 `ever_connected`），也不得用"对象还在"冒充"对端可达"（如 s7 的 `shutdown_pending` 期间旧连接已不可用）。

### 4.9 异步生命周期与取消

- **`CancellationToken`**：task 在 `select!` 监听 `token.cancelled()`；`InstanceManager::stop`
  cancel 后等 join 3s 超时
- **独占持有连接**：协议 client（如 `S7Client`/modbus `Context`）在 task 内 owned（`Option<Conn>`），
  不跨 task 共享；写命令经 `cmd_rx` 投递到该 task 内执行（避免 Arc/Mutex）
- **`connect(&mut self)` 适配**：若库的 connect 需可变借用，task 内 `Option<Conn>` 模式天然满足
  （构造时 connect 后 `Some`，重连时 take + 重新 connect）
- **所有外部等待都要有预算**：建连/握手/关联/单次交换/写确认都必须有显式超时；
  超时值来自 `timeout_ms` 等配置项（有下限/上限 clamp），不得依赖库默认值
- **停机路径不叠加等待**：`token.cancelled()` 后不得再进入长达 `io_timeout` 的写/握手；
  库自身的停收/关闭预算（如 `stop_receiving`）应单独受控并记录在插件文档
- **`try_send` 非阻塞**：CtlRegistry 投递写命令用 `try_send`（channel 满丢弃），**勿改阻塞**
  （对标 Go 版 default 语义；阻塞会让写入口拖垮采集 task）

### 4.10 静态注册（`inventory`）

文件末尾（`mod.rs`）：

```rust
inventory::submit! {
    crate::plugin::registry::SourceEntry {
        name: "s7Client",              // 必须与 name() 返回值、app_code 一致
        create: || Box::new(S7Client), // 工厂函数
    }
}
```

- **每个插件恰好一次** `submit!`（重复注册编译期报错或运行时覆盖）
- `registry::find_source(name)` 编译期 collect，无注册顺序依赖
- 无需手改 `registry.rs`（`collect!(SourceEntry)` 自动发现）

### 4.11 完整骨架（最小可运行 Source）

最小参考：`src/plugin/builtin/data_sim/mod.rs`（DataSim，模拟采集，~170 行）。协议采集参考：
`opcua_client/mod.rs`（中等，批量读 + 类型映射）、`s7_client/mod.rs`（中等，批量读 + 大端解码）、
`eip_client/mod.rs`（批量读 + tag 位寻址写）。

### 4.12 运行指标与诊断（M4 + P1 已落地）

> 本节是**已落地的统一规范**：M4 把"埋点"从 lua 专属提升为框架统一 + 全覆盖（`StatTracker` + `InstanceStat`），P1 补报文 trace（`io_trace`）+ `/metrics` Prometheus 端点。新增插件**直接接入**下列机制，无需"预留"。完整约定见 [`instrumentation-conventions.md`](../conventions/instrumentation-conventions.md)。

**指标埋点（M4，`StatTracker`）**：每个 Source task 持有一个 `StatTracker`（`src/plugin/stat_tracker.rs`），周期（`FLUSH_INTERVAL_SECS`）+ 阈值触发 flush 到 lux `stat:<inst_id>`（`db/stat.rs` `InstanceStat`）。核心 6 字段所有插件一致：
- `status`：`running` / `degraded`（连续失败 ≥ 阈值）/ `stopped`
- `tick_count` / `fail_count`：活动成功/失败累计计数
- `last_activity_ts` / `last_activity_duration_ms`：最近活动墙上时间戳与耗时
- `last_err`：最近失败原因（成功时清空）

插件扩展字段经 `extra`（serde flatten）透传——如 opcua `reconnect_count`、modbus `exception_count`、s7/opcua/eip `reconnect_count`、lua `vm_restart_count`/`script_version`、sidecar `connected`/`heartbeat`。`select!` 主循环加 flush ticker + `tick_ok(elapsed_ms)`/`tick_fail(reason)` 两个上报入口（参考任一内置插件实现）。

**报文 trace（P1 #2，`io_trace`）**：收发报文 hex dump，per-instance 运行时开关（`POST /api/v1/inst/trace` 按需激活，惰性超时关闭）。**已接入（2026-12-27 复核）**：
- `lua`（io_engine direct dump：request TX/RX + recv_idle 被动 RX 三点）；
- `ethercat`（FrameTrace hook：`ethercat_client/transport.rs` 收发点调 `dump`）；
- `modbus`（4 传输面 `TraceIo<T>`）、`pmu`（管理口/数据口双连接）、`dlt645`（TCP/串口）、`s7ppi`（TCP 终端服务器/串口）、`iec101`（TCP/串口）、`fins`（TCP 包 `TraceIo`；UDP 一问一答非 AsyncRead/Write，在 transact 的 **send 成功后 / recv 成功后**两点直接调 `io_trace::dump`，0 字节读跳过）、`dlms`（TCP）。

**语义日志面（`TraceKind::Semantic`，2026-12-27）**：`iec104`、`melsec`——协议库在库内部自建 socket
（`iec104 0.6` 的 `Client::new`+`connect()`；`plc-comm-slmp 5.2` 的 `SlmpClient::connect(options)`），外层拿不到
裸字节；报文 trace 激活期间以**解码后的收发语义行**替代 hex dump（实现：`iec104_client/semantic.rs`、
`melsec_client/semantic.rs`，经 `io_trace::Semantic` 输出）。两者都是裸二进制协议，线缆字节本身有诊断意义——
日后若给库加 IO hook（fork / 上游 PR），可再叠加 `TraceKind::Raw`。

**语义日志标准（库自管 socket 的插件必须满足，与裸报文的诊断价值对齐）**：
1. **链路事件**（`dir=evt`）：建连（端点 + 关键协议参数 + 结果与耗时）、连接建立 / 停止 / 重连、库错误；
2. **每个下发的协议请求**一行（`dir=tx`）：类型 + 关键字段（地址 / 数量 / 值）；
3. **每个收到的响应或自发上送**一行（`dir=rx`）：类型 + 结果（成功 / 失败原因 / end code / 负确认）+ 关键取值
   （大帧折叠为 `+N`）；
4. **点表未映射的数据点**一行（收得到但没落到任何点位——点表错位 / 漏点最常见的一手证据）；
5. **写命令**：请求、确认（含耗时）、写后回读与比对结果。

行以 `debug` 级写入 target `proto_trace`：未激活时零开销（闭包不执行）；激活后只进内存 ring buffer
（独立 filter `RING_BUFFER_FILTER` 放行）与 SSE `log` 帧，不进 stdout / daily 文件——与裸报文 trace 同样
「按需、限时、不落盘」。**库回调若跑在库自己的 task 里（不在实例 span 内），常规日志必须显式带 `inst_id`
字段**，否则 `/logs/recent?inst_id=` 与前端实例详情都归属不到本实例。

**单条 dump 上限**：`MAX_DUMP_BYTES = 4096` 字节（`src/io_trace.rs`）——防大点表批量帧/大帧把 ring buffer 与 SSE 灌爆。截断**不改写 `hex` 字段**：`hex` 恒为纯字节对（空格分隔），原始帧总长走独立字段 `total_len`（`EventPayload::Packet.total_len` / tracing 字段 `total_len`；前端 `packetRow` 据此显示原始字节数并在 ASCII 末尾加 `…`）。

**敏感帧脱敏**：线缆上带凭据的帧在 TX dump 前必须脱敏（真实帧照发，只有 dump 副本被改）：
- `dlt645Client` 写帧（控制码 0x14）：数据域 = DI(4)+密码(4)+操作者码(4)+数据，密码/操作者码域置 0（`Dlt645Link::exchange` 的 `redacted_data` 参数）；
- `dlmsClient` 关联请求（AARQ，`auth=low`）：LLS 口令以明文在认证值里，dump 副本用 `io_trace::redact_bytes` 把口令字节置 0。
新插件若协议帧含口令/密钥，按此办理（`TraceIo::write_all_redacted(buf, redacted)` / `io_trace::redact_bytes`）。

**豁免清单（2026-12-27 复核；新增豁免须在此登记理由）**：
- `opcua` / `s7`：库自管会话/协议栈，非裸字节（OPC UA 带安全层），线缆字节对诊断无意义（诊断走库日志 + `/logs/recent`）。
- `iec104` / `melsec`：**豁免裸报文，但不是无诊断面**——走上面的语义日志面（`TraceKind::Semantic`）。
- `eip`：`rust-ethernet-ip` 在 `EipClient::connect` 内部自建并独占 TCP 流，外层拿不到裸
  `TcpStream`，`TraceIo<T>` 无处包装（诊断走库日志 + `/logs/recent`）
- `sidecar`：bridge 是 IPC 帧，已有 DataUp/Command 帧级日志
- `dataSim` / `selfMonitor` / `luaTransform`：**无外部协议连接**（合成源 / 进程内自监控 /
  订阅 EventBus 的总线变换），报文 trace 不适用（`TraceKind::None`）；可观测性走日志基线
  （§4.8；luaTransform 另按 §6.1 强化条款）。（2026-12-28 登记）
- **Sink 侧（北向）**：`luaNorth`（D1 推送型）豁免裸报文——MQTT 载荷自描述、无外部
  请求-响应（`SinkEntry.trace = None`，2026-12-28 登记）。**D2 服务端/从站型不是豁免**——
  按 §5.5 三档取 `Raw` / `Semantic` /（仅加密协议）`None`。

**接入步骤（新增插件必须三处同步）**：
1. 底层 IO：自己持有 socket 的包一层 `TraceIo<T>`（trace 关闭时 dump 快速路径几乎零成本）；**UDP 等非 AsyncRead/AsyncWrite 语义的传输**，在收发调用点直接调 `io_trace::dump(registry, inst_id, Dir::Tx/Rx, bytes)`——**send/recv 成功之后**再 dump 实际字节（与 `TraceIo` 语义一致；不要在 send 之前 dump 未发出的帧）；带凭据的帧走脱敏路径。
2. 能力声明：`inventory::submit!` 的 `SourceEntry.trace` 取 `TraceKind::Raw`（裸报文）/ `TraceKind::Semantic`
   （语义日志，库自管 socket 的插件）/ `TraceKind::None`——`GET /api/v1/inst/roster` 的 `trace_capable` /
   `trace_kind` 由它派生，前端据此开放「激活 trace」入口并决定展示 hex 还是语义行（**前端不维护
   app_code 白名单**；2026-12-27 前硬编码名单曾与后端接入面脱节，新接入插件在前端不可达）。
3. 测试：至少一条「激活 registry 后断言产生诊断行」的用例——裸报文面断言收到 Packet 事件（参考
   `tests/dlt645_e2e.rs` 的 `dlt645_trace_emits_packets_and_masks_write_password`）；语义面断言
   `LogRingBuffer::query(target=proto_trace)` 里有行（参考 `iec104_client::tests::bridge_emits_semantic_line_only_when_trace_active`）。

**链路类型感知（lua）**：lua 脚本经 `ctx:transport()`（返回 `"tcp"`/`"serial"`/`"udp"`）感知底层链路，据此选帧格式（与 `TraceIo` 报文 trace 同属 lua IO 层能力，详见 [`lua-script-guide.md`](lua-script-guide.md)「通讯链路抽象」）。

**自愈（M3）**：§4.5 的懒连接 + 断线重连（`Option<Conn>` + `is_connection_error()`）是 v1 既有范式；**`Failed` 状态真实写入 + 实例 supervisor 已落地**（M3）：`InstanceManager::spawn_supervisor` 唯一 await source task join，task 异常退出（panic/配置错误早退）且 token 未 cancel → 标 `InstState::Failed` + `error!` 落盘；运维 `startinst` 重拉。统一指数退避/熔断仍未做（见场景评估 §2 后续项）。

**写新插件时的实务建议**：① 按 §4.5 范式实现基础重连；② `select!` 加 flush ticker + `StatTracker`（`tick_ok`/`tick_fail`）+ `status_log_ticker` 周期摘要（§4.8.1）；③ 若是裸报文协议，底层 IO 包 `TraceIo<T>` 接入报文 trace（敏感帧脱敏）、`SourceEntry.trace = true`、补激活断言（§4.12）；④ 写路径接回执（`declare_write_ack` + `finish_write`，§4.6）。四步对照任一内置插件（如 `data_sim`/`modbus_client`）即可。

### 4.13 同步 / 阻塞协议库接入规范（强制）

> **适用范围**：接入**非 async** 的第三方协议库（同步 socket API、同步编解码 + 同步 IO）时。
> 现役插件中，opcua / modbus / s7 / eip / melsec / iec104 使用原生 async 库（路线 A）；
> FINS（`omron-fins`）与 DLMS（`dlms-cosem-kit`）走路线 B（2026-12-12 落地）。
> 决策背景与选型依据见 [`../designs/2026-12-10-southbound-protocol-library-selection.md`](../designs/2026-12-10-southbound-protocol-library-selection.md)。

#### 4.13.1 为什么必须成文

rs-iot 的全部 Source 共享同一个 tokio runtime（pipeline worker、REST、SSE 同处其上）。
在 async task 里直接调用**阻塞**函数，会占死 worker 线程，拖垮**与该协议无关**的采集、
管理 API 与事件推送。

实测代价（8 实例 × 200ms 阻塞读；心跳 task 观测 worker 是否被占死）：

| tokio worker 数 | 直接调（naive） | `spawn_blocking` 包裹 | 心跳最大间隔（naive） |
|---:|---:|---:|---:|
| 2 | **800 ms**（4× 劣化） | 200 ms | 800 ms（worker 被占死） |
| 4 | **400 ms**（2× 劣化） | 200 ms | — |
| 16 | 200 ms（持平） | 202 ms | — |

**worker 越少越糟**，而多核开发机（16 核）会**掩盖**问题——在开发机上测不出劣化，
到 2~4 核的边缘设备才暴露。故本节是**强制的**，不是建议。

#### 4.13.2 三条接入路线（按优先级）

| 路线 | 做法 | 适用 | 代价 |
|---|---|---|---|
| **A. 原生 async** | 直接用库的 async API | 库本身是 async（现役：`tokio-modbus` / `async-opcua` / `tokio-s7` / `rust-ethernet-ip` / `plc-comm-slmp` / `iec104`） | 无 |
| **B. 拆层 + 自建 async 传输** | 只取库的**协议编解码/协议核**，socket 用 tokio 自建 | 库的协议层与传输层可分离（`omron-fins` 的 `command`/`header`/`response`；`dlms-cosem-kit` 的 sans-I/O `ClientSession`） | 需自写传输层（约 30~50 行/协议）+ 放弃库的连接管理/超时策略 |
| **C. 阻塞库 + `spawn_blocking`** | 整库照用，IO 调用包 `spawn_blocking` | 库无可拆层接口，且拆层成本高于隔离成本 | 依赖库内超时；阻塞线程不可取消（见 4.13.4） |

**选型顺序：A → B → C**。选 C 前必须先论证 B 为何不可行（写进插件设计文档）。

#### 4.13.3 路线 B（拆层）的硬性要求

拆层时**只复用库的协议层**，**不复用其传输层**：

- **协议编解码必须是纯字节的**（`to_bytes()` / `from_bytes()`），不碰 socket、不含隐式 IO
- **自建传输必须用 tokio 原生 IO**（`TcpStream` / `UdpSocket` / `tokio-serial`），
  **不得**用 `std::net`（`std::net::TcpStream` 的 `read`/`write` 是阻塞的）
- **裸报文协议**：底层 IO 仍要包 `TraceIo<T>` 接入报文 trace（§4.12）
- **分帧由自己做**：流式协议（如 DLMS wrapper 的 8 字节头 + APDU）必须自己实现分帧/重组，
  不能假设「一次 `recv` 就是一个完整帧」
- **协议核是同步方法时，确认它不阻塞**：sans-I/O 协议核（纯计算 + 缓冲区进出）可安全在 async
  上下文直接调用；但**必须逐个确认**——只要内部含 IO 即不可直接调用
- **自建传输必须补齐库原有的预算**：TCP/UDP 建连、协议握手/关联、单次交换、写确认
  都要有显式超时；流式会话的**一次交换**应是总预算（deadline），不能每次 `read`
  重置成新的 `timeout`，否则慢速对端可无限续命
- **停机可取消**：自建传输里的写/握手/关联等待必须能随 `token.cancelled()` 立即放弃；
  丢弃 mid-frame 连接时直接关闭 socket，并在插件侧记录"结果未知"

#### 4.13.4 路线 C（`spawn_blocking`）的硬性要求

若最终仍走路线 C，以下四条**缺一不可**：

1. **库内超时必须设小且可配**：阻塞线程**无法被 `tokio::time::timeout` 取消**——
   外层 timeout 只能放弃 future，线程仍卡在 socket 上直到库自己超时。
   故**库内超时是唯一的兜底**，必须显式设置（不得用库的默认值）。
2. **外层再包一层 `tokio::time::timeout`**：与库内预算对齐（参照 `opcuaClient`
   `src/plugin/builtin/opcua_client/mod.rs:276` 的注释——库内请求也要按同一预算放弃，
   否则超时后旧请求仍占通道）。
3. **限流**：`spawn_blocking` 用的是 tokio **全局阻塞池**（默认上限 512）。rs-iot 的 history
   读路径已在用（`src/api/routes_history.rs:223`），高实例数场景会互相挤占 →
   插件侧须**按实例限制并发中的阻塞任务数**。
4. **取消语义**：实例停止时 `InstanceManager::stop` 只等 3s（`src/plugin/instance.rs:258`），
   阻塞线程不会被杀掉。故插件须保证「停实例后残留线程数 ≤ 实例数」，
   不得在 tick 循环里无限派生阻塞任务。

#### 4.13.5 通用要求（路线 A/B/C 共同）

- **只读框架**：插件不得直接操作 runtime 的 worker 池配置，不得新建 runtime
  （在 async 上下文里建 runtime 会 panic：`Cannot start a runtime from within a runtime`）
- **不得用 `std::thread::sleep` 做重试退避**：一律用 `tokio::time::sleep`
- **阻塞调用不得出现在 `select!` 的 await 分支里**：会推迟 `token.cancelled()` 的响应
- **状态机与 IO 分离**：协议会话状态（连接是否建立、是否需重连）与 IO 执行方式解耦——
  路线 B 的协议核状态应放在插件 struct 内，IO 由 async 层驱动

#### 4.13.6 测试要求

- **路线 B 必须有「协议核 ↔ 传输层」的双向单测**：协议核产出的字节与传输层发出的字节一致；
  收到的字节经协议核解析后语义正确（分帧逻辑单独测）
- **必须有分帧/重组的边界单测**：半个帧、粘包（两帧合一）、超长帧
- **必须有静默对端超时单测**：TCP 能连上但对端不回握手/AARE 时，建连/关联应在预算内
  返回错误，而不是挂住
- **路线 C 必须有超时行为单测**：模拟库内超时触发，确认插件降级（warn + 下拍重试）而非 panic
- **e2e 必须证明「不阻塞 worker」**：同一 runtime 内起一个探针 task（如周期打点），
  断言其最大间隔未被同步 IO 拖长（参照选型调研的量化方法）
- **e2e 必须证明「停机不被写等待拖住」**：对端 TCP 仍连着但不响应（如测试中 SIGSTOP），
  发一条写命令后立刻停实例，断言 `stop` 在上限内返回且写回执是"实例停止"错误

#### 4.13.7 文档要求

插件设计文档须写明：

- 选定的路线（A/B/C）与**理由**（选 C 时必须论证 B 不可行）
- 若为路线 B：列出**复用了库的哪些类型**、**自建了哪些部分**、以及**放弃了库的哪些能力**
  （连接管理 / socket 复用 / 超时策略等，需自行补齐的部分要逐条列出）
- 若为路线 C：库内超时值、外层 timeout 值、并发上限
- 该协议**未能验证**的能力（真机 / 对端不支持的命令等）

---

## 5. 内置 Sink 开发（北向出口）

Sink = **北向出口插件**：数据从 rs-iot 流向外部。2026-12-28 按对外角色分两型，
**同一 `Sink` trait、同一 `SinkEntry` 注册、同一 `app_type=north` 启动路由**承载
（宽化裁决：不新增 `NorthServer` trait——`rx` 通道已死、D2 从 rtdata 现算不经 rx，
扩 `AppType` 枚举横切面大且可回退性差；未来 D2 多到语义混淆成灾再拆）：

| 型 | 定义 | 现役/规划 | rs-iot 角色 |
|---|---|---|---|
| **D1 推送型** | 本地主动把数据发往外部（周期 pull rtdata → PUBLISH/INSERT/…） | `luaNorth`（MQTT，唯一现役）| 客户端 |
| **D2 服务端/从站型** | 监听端口接受外部主站接入，**按请求从 rtdata 现算应答**（pull + 现算，**不引入第二缓存**，D3 裁决见 `docs/designs/2026-12-16-s7-analog-dlt645-northbound-modbus-todo.md` §3） | 规划：Modbus slave / IEC-104 从站 / OPC UA Server（AGENTS 待办 T3.3 等） | 服务端 |

独立 `mqttPub` 插件已删——T8（2026-08）把 `[mqtt]` 配置无损迁移为**默认 luaNorth 实例**
`mqtt-pub-default`（内置 mqttPub 兼容脚本）。

### 5.1 Sink trait 契约

```rust
// src/plugin/traits.rs
#[async_trait]
pub trait Sink: Send + Sync {
    fn name(&self) -> &'static str;
    async fn run(&self, ctx: HostContext, inst: InstConfig,
                 rx: mpsc::Receiver<Sample>,          // 注意：rx 而非 tx
                 cmd_rx: mpsc::Receiver<CtlMessage>,
                 token: CancellationToken);
}
```

**`rx` 通道契约（钉死，防「为什么没人喂 rx」的困惑）**：`rx` 是为未来 push 型逐 tag
低延迟发布保留的通道，pipeline 当前**不向 Sink fan-out**（`start_sink` 的发送端不写入，
`rx` 收不到样本）。**D1/D2 均忽略 `rx`、自行从 lux rtdata pull**——这是契约的一部分而非
疏漏。D2 的服务端生命周期（accept 循环、多主站连接、优雅停机）在 `run` 的
`token.cancelled()` 分支内自管，与 Source 同构；`InstanceManager::stop` 的 3s 超时同样适用，
故 accept 与每连接处理都必须在 token 取消后及时退出。

### 5.2 两种数据范式

- **pull 模式**（D1 luaNorth 现状，D2 唯一许可模式）：task 独占网络 IO，BatchTick 经 lux
  `pull` 收拢批量（`KEYS rtdata:*` → 批量取值 → PUBLISH / 应答编码）。多 Source 产出汇 lux，
  pull 天然聚合 + 单一真相源（rtdata 不落盘语义不因北向改变）。
- **push 模式**（未接线）：Sink 从 `rx` 消费 Sample。trait 保留此能力，留给 v2 逐 tag 低延迟
  发布场景；启用前须先解决 pipeline fan-out 与 §5.1 契约注释的同步修订。

### 5.3 北向现状与扩展路径

- **`[mqtt]` 配置默认北向**：`lib.rs` 启动时 `compat::start_default_north`（R5 单通道锁：本进程
  已运行不二次启动；lux 已有同名配置沿用不覆盖；auto_start 交 lux autoStart 路径）——经
  InstanceManager 全套生命周期管理（supervisor/Failed 状态/stat 埋点一体）。
- **luaNorth 脚本契约**：`auth/up/down/on_connack/on_disconnect` 回调（`down` 即
  `<hwid>/command` 命令订阅转发），详见 `docs/guides/lua-script-guide.md` 北向章节。
- **新增北向协议**：D1 型优先评估 **luaNorth + Lua 脚本**（零编译）；D2 服务端形态 Lua
  脚本不适用（无 listen 语义），走 Rust 进程内：实现 `Sink` trait +
  `inventory::submit! { SinkEntry { name, create, trace } }`（`trace` 按 §5.5 三档取），
  `startinst` 对 `app_type=north` 走 `start_sink`（R4 起支持）。D2 必须独立 feature 门 +
  优雅降级测试（对标南向协议插件的 §3.4 四步）。

### 5.4 北向日志基线（D1/D2 都强制，继承并强化 §4.8）

在 §4.8 全部条款（tracing / `[pluginName]` 前缀 / 级别 / `status_log_ticker` 周期摘要 /
不输出敏感信息）之上，北向特有的三条：

1. **摘要行含出口指标**：D1 = 已发布批量数/点数、broker 连接态、发布失败数；D2 = **在线主站
   连接数**、累计请求数/应答失败数/未映射点命中数。字段语义真实性要求同 §4.8.1。
2. **会话日志（D2 强制，D1 适用）**：外部对端接入/断开各一行 info，**带对端标识**——D1 为
   broker 端点，D2 为主站来源地址 + 协议侧身份（Modbus unit id / 104 主站公共地址 /
   OPC UA Session 信息）。每个 D2 连接都是外部系统，接入面必须可审计。
3. **下行命令链路日志（D2 强制）**：主站写 → `ctl_registry` 投递南向 → 实例回执 → 回答主站，
   这条链每步可查（受理/转发/成功/失败/超时/目标实例未注册）。REST/MQTT 写入口的
   `declare_write_ack`/`finish_write` 语义（§4.6）同样适用于 D2——主站写的结果必须真实回给
   主站，不得先回成功后异步改口。

### 5.5 北向报文诊断三档（`SinkEntry.trace`，对齐 §4.12 机制）

机制与南向同源（`TraceRegistry` 按 `inst_id` 键控、按需激活、不落盘、`MAX_DUMP_BYTES` 截断、
敏感帧脱敏、roster `trace_capable`/`trace_kind` 由注册表派生——`plugin_trace_kind` 统一查
Source/Sink 两表，**Sink 接入诊断面时 API/前端零改动**）。差异在**接入义务按角色定档**：

| 档 | `TraceKind` | 适用 | 要求 |
|---|---|---|---|
| **仅日志** | `None` | D1 全部（载荷自描述、无外部请求-响应，线缆报文无诊断价值）；D2 中会话加密的协议（OPC UA Server——安全层使裸字节无意义，同南向 opcua 豁免逻辑） | §5.4 基线全部满足 |
| **语义行** | `Semantic` | D2 中协议库自管 socket 的（104 从站若用现成库、OPC UA Server） | §4.12「语义日志标准」5 条**原样适用且天然契合服务端**：主站每请求一行（`dir=tx`→应答、`dir=rx`→请求）、未映射点单独一行、写命令请求/确认/回读一行；**每行带主站标识** |
| **完整报文** | `Raw` | D2 中自研栈/自持监听 socket 的（Modbus slave 用 `tokio-modbus` server——待评估能否拿到裸流；104 从站自研） | 收发点包 `TraceIo<T>` 或直接 `io_trace::dump`（§4.12 接入步骤）；敏感帧（带口令的写帧）脱敏 |

**方向语义（D2 必须按此定义，否则 dump 读反）**：`Dir::Rx` = 收到主站请求，`Dir::Tx` = 发出
响应——与南向（rs-iot 发起请求）**相反**。语义行/报文的 `dir` 字段一律按本表取。

**激活盲区**：D2 的流量触发方是外部——激活 trace 后若主站无请求，无报文是**正常状态**不是
bug；验收用例（§4.12 步骤 3）须自带流量（测试内扮演主站发一条请求再断言诊断行）。

**D2 现役无实例**：本档为规范先行；首个从站插件（T3.3 北向 Modbus slave）落地时按接入步骤
回填 `trace` 字段与激活用例，并在本节登记为范例。

---

## 6. 订阅型变换与 Processor

### 6.1 luaTransform（C 类：总线变换 / 订阅型处理器）——日志强化（强制）

`luaTransform` 是 Source 订阅型：订阅 EventBus 点值变更 → Lua 脚本计算 → 衍生点/告警经
`SampleSender` 回 hub（不占 Processor 位）。它**无外部协议连接**，报文 trace 不适用
（`SourceEntry.trace = None`，豁免理由对标 dataSim：非网络 IO），但**脚本与订阅面必须有
专属可观测性**。在 §4.8 通用条款之上，追加四条：

1. **脚本执行可观测**：每拍脚本耗时计入 StatTracker（`tick_ok(elapsed_ms)`）；脚本超时/
   异常必打 warn，**含脚本名与出错位置**（Lua error 的消息串带 `文件:行号` 前缀，原样输出，
   不得只打 "script error"）。
2. **订阅规模入摘要**：周期摘要行必含 **订阅点数 / 每拍处理条数 / EventBus 丢弃计数**
   （`subscribe_fail` 类计数器）——EventBus 积压/丢弃是 C 类特有故障模式，缺这一条则
   「衍生点不更新」无从定位。
3. **产出记账**：每拍产出衍生点数、告警触发/清除数进摘要（对标 `limit_alarm` 的
   `[alarm]` 前缀行——告警写动作逐条 info，计数进摘要）。
4. **脚本版本变更日志**：脚本热更/托管包版本切换打 info（脚本名 + 新旧版本/哈希 + 生效
   实例）；`vm_restart_count`/`script_version` 进 `extra`（已有项，摘要行引用其值）。

新增同类「订阅内部总线做计算」的插件按本节全部条款执行；数据加工需求**一律优先
luaTransform 范式**（§6.2 冻结裁决不变）。

### 6.2 Processor（L2 数据转换）——**冻结**

Processor 在 pipeline 内转换 Sample（hub → Processor → lux rtdata）。

> **Q7 裁决（2026-08）：冻结不接线**。`lib.rs` 构建 pipeline 时**恒用 `Passthrough`**
> （rhai 不经配置切换）；feature `transform` 已出 default，仅为保留解冻入口。
> **数据加工一律走 `luaTransform`**（Source 订阅型：消费 EventBus 上的点值变更做计算/衍生点，
> 产出经 SampleSender 回 hub，不占 Processor 位）——新增转换需求先看 §6.1 luaTransform 范式。

#### 6.2.1 Processor trait 契约

```rust
#[async_trait]
pub trait Processor: Send + Sync {
    /// 返回 None 表示丢弃该样本。
    async fn process(&self, sample: Sample) -> Option<Sample>;
}
```

#### 6.2.2 现有实现

- `transform::passthrough::Passthrough`：恒定使用，原样透传
- `transform::rhai::RhaiProcessor`（feature `transform`，**冻结 deprecated**）：存在但不被接线

#### 6.2.3 新增 Processor

原则上不新增（见本节开头冻结裁决）。确需解冻：实现 trait + `src/transform/` 新文件 +
`lib.rs` 接线选择逻辑——须先在 decisions 登记推翻 Q7 的新裁决。

---

## 7. 外部插件开发（sidecar bridge）

外部进程（任意语言：C/Go/Python/Java）作为南向 Source 接入，无需改 rs-iot 代码。**外部 = 纯
运行时**（配置/数据/状态全在 rs-iot，外部仅本地缓存数据待补传）。

### 7.1 架构（方案 C：lux 不对外暴露）

```
外部进程 ──TCP──► bridge acceptor(:8781, token 鉴权)
                        │ 按 inst_id 分发到实例 task
                        ▼
                  sidecarClient task（每实例一个）
                        │ DataUp → Sample → hub → pipeline → rtdata（与内置同构）
                        │ 写命令 ← CtlRegistry ← MQTT/REST → Command 帧 → 外部
                        ▼
                  lux（loopback，外部永不触碰）
```

- 认证/授权集中在 rs-iot（外部只连 bridge，校验 token）
- lux 永不对外暴露（安全边界）
- 双向重连容错：外部指数退避 + 缓存补传；bridge 断连感知 + 失联期间写命令丢弃

### 7.2 接入流程（rs-iot 侧，无需写代码）

1. REST 建实例：`app_code="sidecarClient"` + `host_kind="external"` + `app_config{heartbeat_timeout_secs?}`
   + `devices:[{devid, bind}]`（**扁平绑定**——设备须先在 devreg 注册，完整流程与 curl 示例见
   [`external-plugin-dev-guide.md`](external-plugin-dev-guide.md) §3.2；`routes_inst::set` 自动签发
   token，**明文返回一次**）
2. `startinst`（注册 slot 等外部接入）
3. 外部进程连 bridge（`config.bridge`，默认 `127.0.0.1:8781`）报到

### 7.3 二进制协议

帧格式 `[4B BE length][1B type][JSON body]`，7 种帧类型（Hello/HelloAck/ConfigPush/DataUp/
Command/CommandAck/Heartbeat）。**完整规范见 [`external-plugin-protocol.md`](../reference/external-plugin-protocol.md)**。

实现：`src/plugin/builtin/sidecar_client/mod.rs`（acceptor + task + codec）。集成测试：
`tests/sidecar_e2e.rs`（进程内模拟客户端闭环）。

### 7.4 安全

- bridge `bind_host` 默认 `127.0.0.1`（同机零暴露）；跨机改 `0.0.0.0` **必须**配 token（强制）
- token：`hmac_sha256` 校验，明文仅建实例时返回一次，存 hash 于 lux `ext_tokens`
- PoC 不上 TLS（局域网信任）；跨机敏感场景 TLS 后置
- 删实例自动清除 token

### 7.5 各语言样例

- Python：`examples/ext-plugin-python/`（见其 README）
- Go（OPC DA）：`examples/ext-plugin-opcda-go/`（huskar-t/opcda，Windows-only，COM）

### 7.6 运行指标（sidecarClient 已接入 M4 统一埋点）

sidecarClient 实例的 health 经 `GET /api/v1/inst/stats?inst_id=<ext>` 查（与内置插件同出口）。`StatTracker` 上报：每收 `DataUp` 帧 → `tick_ok`；扩展字段经 `extra` 透传 `connected`（外部进程在线）/`heartbeat`（最近心跳 ts）。外部进程自身诊断不依赖 rs-iot 埋点（独立进程自带），rs-iot 侧只把连接状态/心跳纳入统一 stat。

---

## 8. 通用数据契约

### 8.1 Sample / SampleValue（`src/types.rs`）

```rust
struct Sample {
    hwid: Hwid,
    devid: String,
    values: BTreeMap<String, SampleValue>,   // key = ChildSpec.label
    timestamp: i64,                           // Unix 秒
}
#[serde(untagged)]
enum SampleValue {
    Float(f64), Int(i64), UInt(u64), Bool(bool), Str(String),
    /// 本拍无有效值（坏质量 / 读失败 / 未就绪）：rtdata 跳过该 field（保留上次有效值与
    /// 时间戳），历史归档跳过该行。
    Null,
}
```

- `values` 是一设备一时刻的多变量 map（不是逐 tag 拆 Sample）；**空 `values` 不要投递**
  （F-9：lux `HSET` 0 field 会报 `ERR wrong number of arguments`，把"本拍无有效值"
  伪装成存储失败）
- `SampleValue` untagged JSON（数值/布尔/字符串直接序列化）
- 协议值映射：`f32`/`f64` → `Float`；`i8..i64` → `Int`；`u8..u64` → `Int`（≤ `i64::MAX`）
  或 `UInt`（超出时，F-5 不静默符号翻转）；`bool` → `Bool`；字符串 → `Str`
- **坏值语义（F-3/F-4）**：单点读失败 / 质量位为坏 / 非有限浮点（NaN、±Inf）→
  `SampleValue::Null`（或跳过该点），**不要**用旧值、`0`、`"NaN"` 冒充新鲜数据；
  rtdata 跳过 `Null` field（保留上次有效值，`ts` 不前进即可判陈旧），历史侧同样跳过

### 8.2 CtlMessage（`src/types.rs`）

```rust
struct CtlMessage {
    instance: InstId,   // 路由 key
    devid: String,
    cmd: String,        // 通常 "write"
    data: String,       // JSON，插件自定义 schema
    request_id: Option<String>,  // 写回执关联 ID（F-2）；None = 无回执通道（MQTT 等）
}
```

- `request_id` 由 REST 写入口生成；插件处理完必须 `finish_write(m.request_id.as_deref(), result)`
- `devid` 是业务校验用（tag 反查的目标设备），**不参与命令路由**（路由 key 是 `instance`）

### 8.3 lux rtdata 布局

- Hash `rtdata:<devid>`，field `<devid>.<tag>`，value `[ts, localTime, value]` JSON
- 由 pipeline 写（`db::rtdata::write_batch`），**插件不直接写**（推 hub 即可）
- 读出口：luaNorth 北向实例（pull）/ `GET /api/v1/rtdatas`

### 8.4 CtlRegistry 路由（`src/host.rs`）

- `CtlRegistry`：`instId → mpsc::Sender<CtlMessage>`（DashMap）
- `send(inst, msg)`：`try_send` 非阻塞，channel 满丢弃，实例未注册返回 `false`
- 框架在 `start_source`/`stop` 自动 register/unregister（`unregister` 同时撤销回执声明）
- **写回执**（插件直接调用）：`declare_write_ack(inst)`（装配成功后声明）/
  `finish_write(request_id, Result)`（每次写回报）——语义见 §4.6

---

## 9. 测试规范

### 9.1 单元测试（`#[cfg(test)] mod tests`，文件内嵌）

测**纯函数**（解析 / 编解码 / 合并 / 类型映射），隔离测，无真机依赖：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cfg_defaults_and_validation() { /* 缺省值 + 必填 + clamp */ }
    #[test]
    fn decode_item_big_endian_roundtrip() { /* 大端字节 → 值 round-trip */ }
    #[test]
    fn decode_item_rejects_bad_return_code() { /* 协议部分失败处理 */ }
}
```

- **一断言一测试**（尽量）、**描述性命名**（`xxx_should_yyy_when_zzz`）
- `serde_json::json!({...})` 构造配置
- 协议采集的端到端（连真 PLC）**不进单测**，靠 [§9.2 集成测试](#92-集成测试teststests) + 人工

### 9.2 集成测试（`tests/`）

- `tests/common::start_lux`：**端口 0（OS 分配）+ 独立临时 data_dir**，勿固定端口、勿写仓库 `./data/`
- 现有：`dataflow.rs`（datasim→hub→pipeline→rtdata）/ `api_flow.rs`（axum + JWT）/ `config_load.rs`
  / `sidecar_e2e.rs`（bridge 闭环，进程内模拟客户端）
- 协议端到端（opcua/modbus/s7 连真 PLC/仿真器）**CI 不跑**，文档记录步骤，人工验证

### 9.3 测试要验证意图

测试必须表达**行为为什么重要**，不只验证"它做了什么"。业务逻辑变时测试应失败。参考全局
AGENTS.md 规则 7。

---

## 10. 验证与质量门槛

改 `src/` 任意代码，**本机 `just check` 全绿才算完成**。它由六档组成（`justfile`）：

```bash
just check
# = fmt + docs + layers + lint + test + check-s7-eip
```

- **fmt**：`cargo fmt --all --check`
- **docs**：`python3 scripts/check_docs.py`（文档体系：状态块/实施块/索引/链接）
- **layers**：`python3 scripts/check_layers.py`（生产段模块图无环、不越层）
- **lint**：clippy 四档——默认档 / `--workspace` / 最小裁剪档（`--no-default-features
  --features lua`）/ `--all-features`（依赖同级 `../chronix-fork`，缺失时显式跳过并提示，
  不是静默通过）；均带 `-- -D warnings`
- **test**：`cargo test --lib` + `cargo test --tests --no-default-features --features lua
  -- --test-threads=4`（e2e 目标串行——部分用例依赖进程级 `OnceLock` 单例）
- **check-s7-eip**：非默认 feature 的显式档（`--features "s7,eip"` 跑三个 e2e）

**CI 矩阵**（`.github/workflows/ci.yml`，与本地门禁的分工见 `justfile` 头注）：

- clippy 三档（全开 / 默认 / 最小裁剪），均 `-- -D warnings`
- test：`cargo test --all-targets --features "lua,lua-http,opcua,modbus,s7,eip,transform"`
  ——**显式排除 `history`**：Chronix 会拉 DataFusion，全量编入会把单 job 拉到十几分钟；
  history 档由本地 `just lint` / profile A soak 覆盖。注意 CI 仍会检出 `../chronix-fork`
  （公开仓）——那是 path 依赖的**清单解析**，不是编译
- doc：`cargo doc --no-deps --features "lua,lua-http,opcua,modbus,s7,eip,transform"`
  ——**不要加全局 `RUSTFLAGS="-D warnings"`**：它会让 path 依赖（`../lux`）的 deprecated
  告警一起变错（CI 头注有明确说明；本仓自身告警严格化由 clippy 的 `-- -D warnings` 承担）

**文档零 warning 基线**：本仓代码的 doc 目标为零 warning（`missing_docs`）；若 `../lux`
等 path 依赖出现告警，**不得**用全局 RUSTFLAGS 升格为错误，应在依赖侧修复或登记为已知项。

**插件开发期**：按 §3.4 的编译面执行（`--no-default-features --features "lua,<plugin>"`，
不启用 `history`）；`--all-features` 会编译 chronix，插件任务禁用。

- **`missing_docs`**：库公开项（`pub`）必须有 `///`/`//!`；模块、struct、字段、函数都要
- **`#[expect(...)]` 而非 `#[allow(...)]`**：lint 不再触发时编译器提示移除，杜绝永久豁免
- **`#[non_exhaustive]`**：`RsIotError` 等公开枚举加它，新增变体不破坏下游 match
- **注释中文**（与现有代码 + 文档一致）

---

## 11. 迁移与兼容

### 11.1 子目录迁移（已完成 2026-08）

Rust 模块系统对 `foo.rs` vs `foo/mod.rs` 透明，迁移**零代码改动**。**全量迁移已完成**：所有 6 个
内置插件已从单文件 `xxx.rs` 迁到 `xxx/mod.rs`（`data_sim/` 目录名同步规范化），76 测试零回归。

迁移步骤（历史记录，新插件直接用子目录）：
1. `xxx.rs` → `xxx/mod.rs`（tracked 用 `git mv` 保历史，untracked 普通 `mv`）
2. `builtin/mod.rs` 的 `pub mod xxx;` **不变**
3. `registry.rs` / import 路径 / lux 持久化数据 **全不变**
4. 跑 `just check` 确认零回归（76 测试是硬凭证）

`modbus_client` 已进一步拆子模块（config/address/codec/merge/transport + mod.rs，见 [§3.1](#31-子目录结构目标态)）。
拆分是机械重构（`pub(super)` 可见性 + sibling `use`），逻辑体与测试断言字节级不变。

### 11.2 命名偏差收敛（已完成 2026-08）

- `datasim.rs` → `data_sim/mod.rs`（目录名规范化；注册名 `dataSim` 锁定不变）
- `MqttPublisher` → `MqttPub`（struct 重命名 + `lib.rs` 调用 + 4 处 doc 注释连带清理；不影响持久化）
- **T8（2026-08）**：`mqttPub` 插件整体删除——`[mqtt]` 配置无损迁移为默认 luaNorth 实例
  `mqtt-pub-default`（`lua_north/compat.rs`）；本节为历史记录，§2.3 现状清单不再含 mqttPub

现状全部插件已符合三层命名规范（见 [§2.3](#23-现状清单与偏差)；存量偏差 `EipClientPlugin` 记录在案）。
**注册名永不改**（持久化契约，见 [§2.2](#22-注册名锁定持久化契约)）。

### 11.3 向后兼容红线

- **`app_code`（注册名）锁定**——改它破坏所有已部署实例
- **`CtlMessage.data` JSON schema 加字段向前兼容**（新字段可选 + 缺省）
- **lux Hash 布局变更需端到端验证**（启动恢复 + 读写）
- **`db::shutdown_lux` 必须先 SAVE**（lux shutdown 默认不落盘）

---

## 12. 附录：新增插件检查清单

新增一个内置 Source 时，逐项确认：

- [ ] 注册名 lowerCamelCase（如 `s7Client`），目录名 snake_case（`s7_client/`），struct UpperCamelCase（`S7Client`）
- [ ] `name()` / `inventory::submit!` name / `app_code` 三者一致
- [ ] 协议插件挂 feature 门四步全做（§3.4：optional dep / `[features]` / `#[cfg]` / 文件级门测试）
- [ ] `Source::run` 四分支 select（token / cmd_rx / flush_ticker / ticker）；`cmd_rx` 返回 `None` 必须 `break`；`tx` 用 `SampleSender` 语义（§4.1，勿缓存裸 Sender）
- [ ] 配置 `parse_cfg` 容错（必填报错 + 可选缺省 + 边界 clamp；`period` 单位=秒且 `.max(1)`）
- [ ] 预解析 `devices`（`expand_to_specs`），采集循环不重复 parse；绑定不可展开 → startinst 404（§4.4）
- [ ] ticker 错峰（`src/ticker.rs` FNV-1a 相位，§4.5）
- [ ] 连接懒连 + 断线重连（`Option<Conn>` + `is_connection_error()`）
- [ ] **若接入非 async 协议库**：按 [§4.13](#413-同步--阻塞协议库接入规范强制) 选定路线（A/B/C）并写进设计文档；路线 B 须列清「复用/自建/放弃」三段清单；路线 C 须给出库内超时、外层 timeout、并发上限
- [ ] 写命令 `handle_write`（cmd_rx 分支 + JSON data + 未连接立即 `Err`，不排队）
- [ ] **写回执（F-2）**：装配成功后 `ctx.ctl_registry.declare_write_ack(inst_id)`；每次写（含未知 cmd）都 `finish_write(m.request_id.as_deref(), result)`；成功/失败对应 REST 200/422（§4.6）
- [ ] **写载荷双契约**：原生地址形式 + HMI `{tag,value}`（启动期 `WriteIndex` 反查；重名报错不猜）
- [ ] 坏值投 `SampleValue::Null`（不静默跳过、不用旧值冒充），按需累计 `point_bad_count`（§8.1）
- [ ] 空 `values` 的 Sample 不投递（F-9）
- [ ] 错误 `tracing::warn!` 降级，绝不 panic
- [ ] 日志 `[pluginName]` 前缀
- [ ] 接入 `StatTracker`（`tick_ok`/`tick_fail` + flush ticker，对标 `instrumentation-conventions.md`，见 [§4.12](#412-运行指标与诊断m4--p1-已落地)）
- [ ] 裸报文协议插件：底层 IO 包 `TraceIo<T>` 接入报文 trace（见 [§4.12](#412-运行指标与诊断m4--p1-已落地)）
- [ ] `pub` 项有 `///` doc 注释（中文）
- [ ] 单测覆盖纯函数（解析/编解码/类型映射）
- [ ] 本机 `just check` 全绿（fmt / docs / layers / clippy 四档 / test / check-s7-eip / check-protocols / check-ecat，见 §10）

新增内置 **Sink**（北向出口）时，在上方通用条目（命名/日志/`StatTracker`/配置容错/取消/
feature 门/测试门槛同样适用）之上，逐项确认：

- [ ] 判定角色：D1 推送型（能用 Lua 脚本就别写 Rust，§5.3）还是 D2 服务端/从站型
- [ ] `inventory::submit! { SinkEntry { name, create, trace } }`——`trace` 按 [§5.5](#55-北向报文诊断三档sinkentrytrace对齐-412-机制) 三档取
- [ ] 忽略 `rx`、从 lux rtdata pull（§5.1 契约）；**不引入第二缓存**（D3 裁决）
- [ ] 日志基线三条齐（§5.4）：摘要含出口指标 / 会话日志带对端标识 / D2 下行链路每步可查
- [ ] D2：`dir` 语义按 §5.5 定义（Rx=主站请求、Tx=响应，与南向相反）
- [ ] D2：主站写经 `ctx.ctl_registry` 下行 + `declare_write_ack`/`finish_write` 回执真实回主站（§4.6）
- [ ] D2：accept 与每连接处理在 `token.cancelled()` 后及时退出（stop 3s 超时）
- [ ] 激活用例自带流量（测试内扮演主站/发布者，§5.5 激活盲区）
- [ ] 独立 feature 门 + 关档优雅降级测试（`find_sink` 路径，对标 §3.4）
- [ ] **平台受限依赖**：用 `target.'cfg(...)'.dependencies` 隔离；非目标平台 feature 可被请求但插件不注册，`find_source` 优雅降级（`ethercatClient` 是现行范例）
- [ ] **PDO 写回执语义**：回执只能在写入序号随一次成功 `tx_rx` 上线后返回；代际切换/链路故障时必须回错，不得静默丢写（`ethercatClient` 的 `write_seq`/`flushed_seq`）
- [ ] **受限协议 e2e**：无 root/外部 C++ 对端时，Lane B 无特权对端必须真跑；Lane A 等需 root 的路径不进主 CI，报告须明写未跑（`ethercatClient` §6/§11）
- [ ] **运行时自检**：`GET /api/v1/plugins` 出现新注册名；带 feature 门的插件在默认构建与 `--features` 构建下各验证一次（默认构建下应优雅报 plugin not found）
- [ ] `README.md` 插件清单 + 里程碑更新
- [ ] `AGENTS.md` 模块表 + 验证规则段更新

新增外部插件（sidecar）：无需写 rs-iot 代码，按 [`external-plugin-dev-guide.md`](../guides/external-plugin-dev-guide.md)
实现外部进程 + 经 REST 建实例（`host_kind=external`）。

### 同步 / 阻塞库插件专项清单（§4.13）

仅当接入的协议库**非 async** 时逐项确认：

- [ ] 设计文档写明选定路线（A / B / C）与理由；选 C 须论证 B 不可行
- [ ] 路线 B：协议编解码确认是纯字节（不碰 socket、不含隐式 IO）
- [ ] 路线 B：自建传输用 tokio 原生 IO（`TcpStream` / `UdpSocket` / `tokio-serial`），**未用 `std::net`**
- [ ] 路线 B：分帧/重组自己实现，并覆盖「半帧 / 粘包 / 超长帧」边界单测
- [ ] 路线 B：裸报文协议的底层 IO 已包 `TraceIo<T>`
- [ ] 路线 C：库内超时显式设置且可配（不用库默认值）+ 外层 `tokio::time::timeout` 对齐
- [ ] 路线 C：并发中的阻塞任务数已限流（不与 history 读路径争全局阻塞池）
- [ ] 路线 C：停止实例后残留阻塞线程数 ≤ 实例数（`InstanceManager::stop` 只等 3s）
- [ ] 未在 async 上下文新建 runtime（会 panic）；未用 `std::thread::sleep` 做退避
- [ ] e2e 有「不阻塞 worker」断言（探针 task 的最大间隔未被拖长）

---

*本指南随插件体系演进持续更新。新增插件类型（如 v2 WASM）或命名规则变更须同步本文件。*

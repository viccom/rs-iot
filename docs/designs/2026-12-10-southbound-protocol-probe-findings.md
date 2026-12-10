# 阶段 0 协议探针结论（南向协议采集插件选型前置验证）

> **状态**：implemented（探针已跑通；本文是结论记录，非计划）
> **实施**：2026-12-10 四协议探针（104 / FINS / MELSEC / DLMS 各自对 simulator 连通·读·写·回读）
> **代码**：无入库代码；探针为 `/tmp` 独立 crate
> **日期**：2026-12-10
> **对应计划**：[`2026-12-10-southbound-protocol-plugins-plan.md`](2026-12-10-southbound-protocol-plugins-plan.md) §四 阶段 0
> **代码**：无入库代码。探针为 `/tmp` 下的独立 crate（不入 rs-iot 仓库）
> **对端**：`../simulator` release 二进制（`git.metme.top/viccom/simulator`，基线 `599709d`）
> **结论**：四个候选协议**全部连得通、读得到、写得回**；但每个协议都暴露了 1–2 个
> 必须在 rs-iot 插件设计里正面处理的约束（见 §四）

---

## 一、结论速览

| 协议 | 客户端库 | 许可 | 连接 | 读 | 写 | 回读 | 关键约束（详见 §四） |
|---|---|---|:-:|:-:|:-:|:-:|---|
| IEC 60870-5-104 | `iec104` 0.6.0 | MIT | ✅ | ✅ | ✅ | — | 库无总召方法；回调推送模型；遥控对端只负确认 |
| Omron FINS | `omron-fins` 0.6.0 | MIT | ✅ | ✅ | ✅ | ✅ | **同步阻塞 API**；写入受已映射 extent 限制 |
| MELSEC MC | `plc-comm-slmp` 5.2.0 | MIT | ✅ | ✅ | ✅ | ✅ | **原生 async**（tokio）；位设备 extent 限制；3E/4E 双 profile |
| DLMS/COSEM | `dlms-cosem-kit` 0.4.0 | MIT OR Apache-2.0 | ✅ | ✅ | ✅ | ✅ | OBIS 语义映射；`access` 默认只读 |

**选型结论**：四个库都可用，无许可障碍，**计划 §三 D3 建议的 `iec104` 0.6.0 成立**。
但探针暴露了一个计划阶段未预见的重要事实：**FINS 与 DLMS 两个库是同步阻塞 API**，
只有 `iec104` 与 `plc-comm-slmp`（MELSEC）是原生 async。这改变了 rs-iot 插件的运行时结构（§五）。

> **2026-12-10 更正**：初稿把 MELSEC 也列为同步库。复核 crate 源码后确认
> `plc-comm-slmp` 5.2.0 **是 tokio 原生 async**（`src/client.rs:114` `pub async fn connect`、
> `:380` `pub async fn read_words`，内部用 `tokio::time::timeout_at`）；
> simulator 自身的 MELSEC e2e（`tests/integration_melsec.rs:167,213`）也全部用 `.await`。
> **同步库实际只有 `omron-fins` 与 `dlms-cosem-kit` 两个。**

---

## 二、探针方法

- **不改 rs-iot 仓库**：4 个独立 crate 建在 `/tmp/probe_{104,fins,melsec,dlms}/`，
  各自 `cargo build` 后跑一次性连接。
- **对端隔离**：每个协议单独起一个 simulator 实例（只开该协议，
  其余 `bind: "off"`），监听实验室高位端口（24046 / 24960+24961 / 24506 / 24600），
  与工作区正式实例（20010–20013）零冲突。
- **点表**：每协议 3–4 个点，覆盖布尔 / u16 / f32 三种类型，读写双向。

**清理确认**：4 个探针 simulator 实例已全部终止；工作区正式实例
（simulator pid 2162852、rs-iot pid 2132074）未受影响，`ss` 复核端口仍为 20010–20013 / 20000 / 20001。

---

## 三、逐协议实测记录

### 3.1 IEC 60870-5-104（`iec104` 0.6.0）

**实测输出**（节选）：

```
[probe] connected to 127.0.0.1:24046
[probe] receiving started
[link] connection started
[recv] type_id=1  objs=[(1, "SP Siq { spi: On }")]        ← M_SP_NA_1 @IOA 1
[recv] type_id=13 objs=[(100, "ME_F32 1234")]              ← M_ME_NC_1 @IOA 100（常量点）
[recv] type_id=13 objs=[(200, "ME_F32 922.01013")]         ← M_ME_NC_1 @IOA 200（正弦点）
...
[probe] general interrogation sent
[recv] type_id=100 objs=[... CIcNa1 { qoi: Global }]      ← 总召应答
[recv] type_id=13 objs=[(100, "ME_F32 1234")]              ← 总召回带全量点
[probe] C_SC_NA_1 (single command ON) sent
[recv] type_id=45 objs=[... CScNa1 { sco: Sco { se: Execute, scs: On } }]  ← 遥控已发出
PROBE_DONE hits=43
```

**验证通过项**：
- TCP 连接 + STARTDT（`on_connection_started` 回调触发）
- **变化上送**（COT=3 自发）：布尔点按 step 翻转、浮点按正弦推进，**值与类型完全正确**
- **总召 C_IC_NA_1**：发送后收到 IOA@100 = 1234、IOA@200 = 波形当前值
- **遥控 C_SC_NA_1**：发送成功，服务端回显 type_id=45

**发现的库限制（3 项）**：

1. **`Asdu::parse` 不能用于系统命令**。`asdu.rs:60-75` 对**所有** type id 一律按
   `IOA(3字节) + payload` 计算长度，而 C_IC / C_CS 这类系统命令**没有 IOA**，
   用 `Asdu::parse` 构造总召会报 `Invalid number of objects. Expected 1 objects, got 1/1`。
   → **必须用结构体直构**：`Asdu { type_id, cot, address_field, information_objects: InformationObjects::CIcNa1(vec![GenericObject { address: 0, object: CIcNa1 { qoi: Qoi::Global } }]) }`。
   `Asdu` 字段全 `pub`，直构可行（已实测）。
2. **库无总召方法**。`Client` 只暴露 `connect` / `start_receiving` / `stop_receiving` /
   `send_asdu` / `send_test_frame` / `send_command_{sp,dp,rc,bs}`——
   **没有 `send_interrogation`**。总召只能自己构造 C_IC ASDU 再 `send_asdu`。
3. **无 MSRV 冲突**。`iec104` 0.6.0 依赖树实测为
   `async-trait / atomic_enum / humantime-serde / lazy_static / serde / snafu / tokio / tracing`，
   **零 FFI、零 OpenSSL**（TLS 是可选 feature，默认不开）→ 与 rs-iot 的 `rust-version = "1.96"` 不冲突。

**对端限制**：simulator 的 104 slave 对命令方向只做**负确认**
（`simulator/src/iec104/server.rs:774-791`：COT 45..=51 | 58..=64 一律回 `ActCon|DeactCon + NEG`），
**不落地控制**。→ 遥控路径**无法用 simulator 做闭环验证**，需真机或人工确认。

### 3.2 Omron FINS（`omron-fins` 0.6.0）

**实测输出**：

```
[probe] read DM100 = [4660]              ← u16
[probe] read_f32 DM110 = 1.5             ← f32（read_f32 便捷方法）
[probe] read HR10 = [111]
[probe] read_bit CIO0.5 = true           ← 位访问
[probe] write DM100 = 1234 OK
[probe] write_f32 DM110 = 7.5 OK
[probe] write_bit CIO0.5 = false OK
[probe] readback DM100 = [1234]          ← 写回闭环 ✓
[probe] readback f32 DM110 = 7.5
[probe] readback bit CIO0.5 = false
[probe] write DM200 (unmapped) rejected as expected: PLC error (0x11:0x03): First address in inaccessible area
PROBE_DONE fins
```

**验证通过项**：读（字/浮点/位）、写（字/浮点/位）、回读闭环、未映射区正确拒绝。

**发现的库限制（2 项）**：

1. **同步阻塞 API**。`Client::new(config) -> Result<Self>`、`read()` / `write()` /
   `read_f32()` / `write_bit()` 等**全是同步方法**，非 async。
2. **配置结构较特殊**：`ClientConfig { plc_addr: SocketAddr, source: NodeAddress,
   destination: NodeAddress, timeout }`，其中 `NodeAddress::new(network, node, unit)` 是**三参数**
   （易错点）；`ClientConfig::new(ipv4, source_node, dest_node)` 是便捷构造器，
   但**不支持自定义端口**（走默认 9600），需手工构造 `ClientConfig`。

**对端限制**：FINS 的可写范围受**已映射点的 extent** 限制
（`simulator/src/fins/image.rs:56-61`：extent = 已映射点最大地址；
`image.rs:195-198`：越界返回 `11:03 First address in inaccessible area`）。
→ **rs-iot 插件的写命令必须先校验地址在已映射区间内**，否则用户会收到协议层错误。

### 3.3 MELSEC MC（`plc-comm-slmp` 5.2.0）

**实测输出**：

```
[probe] slmp 3E connected
[probe] read D100 = [4660]
[probe] read f32 D110 = [1.5]
[probe] read bits M10 x1 = [true]
[probe] write D100 = 4321 OK
[probe] write f32 D110 = 7.5 OK
[probe] write bits M10 = true OK
[probe] readback D100 = [4321]           ← 写回闭环 ✓
[probe] readback f32 D110 = [7.5]
[probe] readback bits M10 = [true]
[probe] read bits M10 x2 rejected as expected: SLMP error end_code=0x0002 command=0x0401 subcommand=0x0001
[probe] slmp 4E connected
[probe] 4E read D100 = [4321]             ← iQ-R 6 字节设备规格同样通
PROBE_DONE melsec
```

**验证通过项**：3E（QnU，4 字节规格）与 4E（iQ-R，6 字节规格）双 profile 均连通；
字/浮点/位三种类型读写 + 回读闭环。

**发现的库限制（2 项）**：

1. **构造器形状**：`SlmpConnectionOptions::new(host, port, transport_mode,
   target: SlmpTargetAddress, plc_profile)` 是五参数构造器
   （`SlmpTargetAddress` 是 network/station/module_io/multidrop **四字段**，
   **不含 host/port**——host/port 在 options 上，与直觉相反）。
2. **profile 决定设备规格**：`SlmpPlcProfile::QnU`（3E，4 字节）与 `IqR`（4E，6 字节）
   地址解析不同，`SlmpAddress::parse(text, profile)` 必须传对 profile。

> **更正**：初稿把本库列为"同步 API"，**错误**。复核源码确认它是 tokio 原生 async
> （`src/client.rs:114/380` 等均为 `pub async fn`，内部 `tokio::time::timeout_at` 管超时）。
> → **MELSEC 插件可直接照 `modbusClient`/`opcuaClient` 的 async 范式写，无需 spawn_blocking。**

**对端限制**：位设备 extent 由**已映射位点数**决定
（`simulator/src/melsec/image.rs:216-233`：位读越界 → `END_ADDRESS = 0x0002`）。
只映射 M10 一个位时，读 2 位即越界。→ 插件的批量读必须按已映射点分批，
不能想当然地按协议最大值批量。

### 3.4 DLMS/COSEM（`dlms-cosem-kit` 0.4.0）

**实测输出**：

```
[probe] dlms client associated to 127.0.0.1:24600
[probe] get logical name = Some([1, 0, 1, 8, 0, 255])
[probe] get serial = Some([83, 73, 77, 85, 76, 65, 84, 79, 82, 45, 68, 76, 77, 83, 45, 48, 48, 48, 49])
[probe] read_scaled energy = 0 scaler=-3 unit=30
[probe] set energy = 42 OK
[probe] readback energy = 42              ← 写回闭环 ✓
[probe] set flag = true OK
[probe] readback flag = Some(true)
PROBE_DONE dlms
```

**验证通过项**：关联（plain）、读（逻辑名 / 字符串 / 带 scaler+unit 的 register）、
写（register + class 1 Data）、回读闭环。

**发现的库限制（3 项）**：

1. **`AttributeDescriptor` 在 `xdlms` 模块**（不在 `cosem`）——易踩。
2. **`Client` 有第三个 const 泛型参数**（缓冲区大小，默认 1024），
   `Client::connect(...)` 的返回类型**必须显式标注**否则 E0284 类型推断失败。
   需自定义类型别名：`type PlainClient = Client<WrapperTransport, RustCryptoProvider<OsRandom>>;`。
3. **同步 API**：`get` / `set` / `read_scaled` 都是同步方法。

**对端限制**：DLMS 对象的 `access` **默认只读**
（`simulator/src/dlms/config.rs:105` `DlmsAccess`，默认 `Read`；
`:345` `writable: o.access == ReadWrite && o.point.is_some()`）。
未显式声明 `access: read_write` 时 SET 返回 `ReadWriteDenied`。
→ **DLMS 的点表语义必须显式建模访问权限**，这是四个协议里唯一需要额外元数据的。

---

## 四、跨协议的共性约束（rs-iot 插件设计必须正面处理）

| # | 约束 | 影响协议 | 处理方向 |
|---|---|---|---|
| C1 | **只有 FINS 与 DLMS 是同步阻塞库**；`iec104` 与 `plc-comm-slmp`（MELSEC）均为原生 async | FINS / DLMS | 这两个库的 IO 必须包 `spawn_blocking`，否则**阻塞 tokio worker**（量化代价见 §五） |
| C2 | **写入范围受对端已映射 extent 限制** | FINS / MELSEC | 写命令前校验地址在已映射点区间，否则用户拿到协议层错误而非清晰提示 |
| C3 | **批量读必须按已映射点分批** | MELSEC（位）/ FINS | 不能按协议最大值盲批量，要按点表实际分布切分 |
| C4 | **点表语义差异大** | 全部 | FINS/MELSEC 是「区+偏移+类型」；DLMS 是「OBIS+class+attr+访问权限」；104 是「CA+IOA+ASDU 类型」 |
| C5 | **命令方向对端不落地** | 104 | 遥控闭环无法用 simulator 验证，需标注为"未覆盖" |

---

## 五、对计划的影响（需要回改计划文档）

### 5.1 必须修正的一处

计划 §四 阶段 1 写「104 采集：事件订阅为主 + 总召做基线」——
**总召需要自己构造 C_IC ASDU**（库无 `send_interrogation`），
且**不能用 `Asdu::parse`**（系统命令无 IOA）。工作量应从「调库方法」上调为
「手写 ASDU 构造 + 单测覆盖字节布局」。阶段 1 估时 3–5 人日**仍成立**，
但其中约 0.5 人日要专门用于 ASDU 编码与解码的字节级单测。

### 5.2 必须新增的一条

计划 §二 规范要点未提**同步库的运行时隔离**。新增插件时若直接调同步库，
会阻塞 tokio worker（rs-iot 的 pipeline 与多实例 Source 共用 runtime）。
→ 阶段 2（FINS）与阶段 3（DLMS）的实现清单需加：
**同步 IO 的 `spawn_blocking` 封装**，并纳入 `just check` 的门禁自检。

> **更正**：初稿把阶段 3 的 MELSEC 也列入本条。**MELSEC 是 async 库，不受影响**；
> 本条只适用于 FINS 与 DLMS。

### 5.2b 阻塞代价的量化实测（2026-12-10 补充）

用一个独立实验量化"同步库直接调 vs `spawn_blocking`"的差异
（模拟 8 个并发实例、每次读阻塞 200ms；心跳 task 观测 worker 是否被占死）：

| tokio worker 数 | 直接调（naive）总耗时 | `spawn_blocking` 总耗时 | 心跳最大间隔（naive） |
|---:|---:|---:|---:|
| 2 | **800 ms**（4× 劣化） | 200 ms | 800 ms（worker 被占死） |
| 4 | **400 ms**（2× 劣化） | 200 ms | — |
| 16 | 200 ms（持平） | 202 ms | — |

结论：**worker 越少越糟**，且本机 16 核会**掩盖**问题——在 4 核以上的开发机上测不出来，
到边缘设备（2~4 核）才暴露。这正是"必须显式隔离"的理由。

反向验证（`spawn_blocking` 下）：4 同步实例 / 2 workers → 心跳最大间隔 **51 ms**
（理论 50 ms），**完全不受影响**；16 同步实例 / 4 workers 同样无影响
（tokio 阻塞池默认上限 512，远未触顶）。

### 5.3 可以确认的三条

- **D3（104 库选型）**：成立。`iec104` 0.6.0 MIT、零 FFI、无 MSRV 冲突。
- **D2（新协议不进 default feature）**：仍建议保持，与 s7/eip 一致。
- **阶段 3 先做 MELSEC**：成立，且**理由更强了**——它是 async 库，
  可直接照 `modbusClient` 的范式写，是三个候选里实现成本最低的；
  地址模型与 modbus/s7 同构，复用度最高。
  DLMS 的 OBIS 语义（C4）+ 同步 API（C1）更适合放到后面。

### 5.4 一个新增待裁决项

| # | 待裁决 | 选项 | 建议 |
|---|---|---|---|
| **D7** | 同步协议库（FINS / DLMS）的运行时隔离方式 | `spawn_blocking` / 独立线程+channel / 等库出 async 版 | **`spawn_blocking`**：改动最小、tokio 原生支持、量化实测无副作用（§五 5.2b）。注意阻塞池默认上限 512，高实例数场景需按实例限流 |

---

## 六、未覆盖 / 不可达

| 项 | 状态 | 原因 |
|---|---|---|
| 遥控（104）落地验证 | **不可达** | simulator 104 slave 命令方向只负确认，不落地控制 |
| 各协议真机验证 | **未验证** | 本阶段只有 simulator 对端；无真机 |
| `iec104` 的 TLS / IEC 62351 | **未验证** | 默认 feature 不含 TLS；本次未开 |
| DLMS 认证/加密（low/high_gmac、suite0） | **未验证** | 本次用 `authentication: none` / `security: none` |
| FINS/TCP 路径 | **未验证** | 本次走 UDP（24960）；TCP 24961 已起但未测（simulator 自身 e2e 已覆盖） |
| MELSEC 随机读写（0403/1402） | **未验证** | simulator 当前只实现 0401/1401 连续批量 |
| MELSEC 库的 async 性质 | **已验证** | 复核 crate 源码：`pub async fn connect/read_words/...`，内部 `tokio::time::timeout_at`；simulator e2e 亦全用 `.await` |

---

*本文只记录阶段 0 的实测结论。计划文档的修订见 §五；实施前请先回改计划文档。*

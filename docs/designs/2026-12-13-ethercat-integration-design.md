# EtherCAT 南向采集插件（ethercatClient）设计 v2

> **状态**：implemented + reviewed（T0–T9 全部执行；2026-12-13）
> **日期**：2026-12-13（v2 同日重写，同日批准 4 项裁决，见 §12）
> **实施**：插件主体 `964985b`；Lane B relay 工装 `abad1a6`；e2e `eeceae9`；T8 差分对测与 T9 文档/门禁随本次收尾提交。
> **代码**：已落地——`src/plugin/builtin/ethercat_client/`（address/config/pdi/mapping/plan/mailbox/transport/error/client/spike）、`src/model/migrate.rs`、`Cargo.toml`（`ethercat` feature，Linux-only）、`tools/ecat-sim/`（relay + C++ master dump + 中性 ESI）、`tests/ecat_client_relay_e2e.rs`、`tests/ecat_kickcat_diff.rs`
> **测试**：`--lib ethercat_client` 121 例；`ecat_client_relay_e2e` 32 例（含 §6.3.5 四类故障注入）；`ecat_kickcat_diff` 1 例；`cargo tree --no-default-features --features lua,ethercat \| grep -c chronix` = 0；Lane A（veth + AF_PACKET）**未跑**（需 root，见 §11）。
> **遗留**：Lane A 真机/DC 同步控制、Windows e2e、EEPROM 写、FoE/EoE/SoE/FSoE、2..7 位整数字段（G4b 仍显式拒绝）未覆盖；**具体 AL 错误码**的注入未做（现有 `holdesm` 冻结的是整个状态机，不写 `AL_STATUS_CODE`，见 §6.3.5）；CI 的 EtherCAT job 需要外部 KickCAT 构建树——远端首跑已于 2026-12-14 完成并逼出三处真缺陷（`transform`×`ethercat` 编译面、KickCAT `ref` 短 SHA、注入基线竞态），修复见 §14，**修复后的 CI 复跑结果以 run 页面为准**。
> **取代**：本文 v1（同日）。v1 的「simulator 从站仿真 + C++ 侧车 + 自研 sidecar IPC + 自研 Rust 协议库」四项**全部作废**，作废理由见 §10。
> **对标物**：`../Protocol-Research/KickCAT`（leducp/KickCAT，pin commit `cb853f8`，2026-12-01，C++17，CeCILL-C）——**仅作测试对端与行为参照，不入产品链路、不复制其代码**。

---

## 一、范围（用户收窄后的最终边界）

| 做 | 不做 |
|---|---|
| rs-iot 内置南向插件 `ethercatClient`（主站 MainDevice） | simulator 侧 EtherCAT 从站仿真（已移出范围） |
| 协议栈**复用 `ethercrab`**，插件内直接依赖（纯 Rust，MIT/Apache-2.0） | 自研 EtherCAT 协议库 / `ecat-core` / `ecat-emu` |
| 补齐 ethercrab 在**数据读写**上的缺口（§5） | C++ 侧车、共享内存 IPC、自定义二进制协议 |
| e2e 对端 = **KickCAT 从站仿真**（`network_simulator` + `simulated_bus`） | DC 运动控制闭环、CiA402 伺服、FSoE、EoE、SoE、FoE 固件升级 |
| Linux 优先；Windows 编译面隔离 | 承诺实时性指标（本机无实时内核，见 §11） |

一句话：**采集/写入覆盖度**是唯一目标，实时性不是本轮承诺。

---

## 二、事实基线

### 2.1 已验证（本机实跑）

- KickCAT 可在本机 **无 root** 构建（CMake 4.5.1 + Conan 2.35 + g++ 13.3）：
  `simulated_bus -f freedom-k64f.xml -t Board` → `OPERATIONAL reached`、`Process data: 12 input byte(s), 3 output byte(s)`；
  `-f ecat402-drive.xml` → `EVS-NET-01`、11/11 字节；`--dc` → `DC initialized, synchronized: yes`。
- `network_simulator -i tap:server` + `easycat_example -i tap:client`（**无 sudo**）25 s 稳定交换，从站侧 `avg ≈ 1001 µs`。
- 研究克隆是 zip 解包、**全仓 CRLF**：`scripts/*.sh` 直接执行报 `pipefail: invalid option name`；构建须在 `/tmp` 的 LF 副本进行（已做，未改研究克隆）。
- KickCAT 从站库实际是两个 target：`build/lib/libkickcat.a`（含从站栈与 `EmulatedESC`）+ `build/lib/simulation/libkickcat_simulation.a`（含 `SimulatedSlave`/`buildSlave`/`Topology`）。工装链两者，只链前者拿不到 `buildSlave()`。
- ethercrab **0.7.1**（2026-03-23）可从 crates.io 取到源码；`Sample.timestamp` 为 Unix **秒**（`src/types.rs:107`）；本仓 MSRV **1.96**（`Cargo.toml:12`）≥ ethercrab 要求的 1.85。
- 本机 `sudo` 存在但**无 passwordless sudo** ⇒ 需要 root 的 veth/raw socket 路径在本机不可自动执行。

### 2.2 已验证（读 ethercrab 0.7.1 源码）

| 事实 | 位置 | 影响 |
|---|---|---|
| PDI 映射**字节对齐**，位打包代码被注释禁用 | `src/pdi.rs:9`（`// Unused, but will become useful if we support bit-packed PDI mappings`） | 位点必须我们自己按位解（§5-G1） |
| `sdo_write` **仅 expedited（≤4 字节）**，>4 直接 `Error::Internal` | `src/mailbox/coe/mod.rs:370,383-388` | >4B 写入需补齐（§5-G2） |
| `sdo_read` 的 normal 读可用；**segmented upload 有头长 bug** | `src/mailbox/coe/mod.rs:584-613`：`mailbox_write_read` 固定 `trim_front(12)`，分段响应实际只有 9 字节头（6 邮箱 + 2 CoE + 1 段头） | 读侧 >4B 也由插件 `mailbox::upload` 补齐；实测 `[u8;64]` 直接走上游会得到 `WireError::InvalidValue`（§5-G2b） |
| ethercrab **不写看门狗寄存器** | 全仓无 `0x0400/0x0410/0x0420` 写入 | 插件补 G7；`watchdog_ms=0` 显式关闭，默认 100ms |
| 邮箱只实现 **CoE**；FoE/EoE/SoE 仅类型枚举 | `src/mailbox/`（只有 `coe/`）、`src/mailbox/mod.rs:19-30` | FoE 等不做（范围外） |
| 多 SyncManager **支持**（遍历全部 SM，按方向归类） | `src/subdevice/configuration.rs:213,292,510` | 优于 KickCAT 的「每方向 1 个 SM」限制 |
| `PduTx::next_sendable_frame()` + `SendableFrame::send_blocking(|&[u8]|)` + `PduRx::receive_frame(&[u8])` 均为 **pub** | `src/pdu_loop/pdu_tx.rs:21`、`frame_element/sendable_frame.rs:104`、`pdu_rx.rs:51` | **可自定义无 root 传输**（§6 Lane B），约 50 行、零 unsafe |
| 官方 Windows 路径要 Npcap，且官方直言「don't expect 100us」「please try to use Linux」 | `doc/windows-tuning.md` | Windows 只保证编译与工具，e2e 不进 CI |

### 2.3 已更正的一条结论（v1 写错了）

v1 断言「KickCAT `tap:` 队列存进程内裸指针 ⇒ 非 C++ 进程无法接入」。**该断言错误**：

- `SBufQueue::pop()` 出队后用 `item.index` 就地重算 `address`（`lib/include/kickcat/SBufQueue.h:110`），存进环里的指针不被消费方使用；
- 其 mutex/cond 显式设置 `PTHREAD_PROCESS_SHARED`（`lib/src/OS/Unix/Mutex.cc:56`、`ConditionVariable.cc:59`）——本就为跨进程设计；
- 实测布局可复现（g++ 计算）：`Meta=48`、`SBufCtx=99648`、两段合计 `199344 B` ≤ `TapSocket` 映射的 `512 KiB`；默认段名 `tap_nominal`（`lib/master/src/helpers.cc:107`）。

⇒ Rust **理论上**能直接接 `tap:`。但它依赖未公开的 C++ 内部布局 + glibc `pthread_mutex_t`/`pthread_cond_t` ABI，版本一漂移就静默错乱。所以 Lane B 仍用**我们自建的 relay 传输**：理由从「不可行」改为「可维护性优先」。

---

## 三、插件架构

```
tokio 多线程运行时（rs-iot 进程内）
  ethercatClient::run
    ├─ 主站循环 task：PduStorage(静态) ─ MainDevice ─ SubDeviceGroup.tx_rx()
    │     └─ 每 cycle_ms 一次：读 shm-free 的 PDI 快照 → 抽稀 → Sample 投递
    ├─ tx_rx task：Lane A = ethercrab::std::tx_rx_task(网卡)
    │               Lane B = 自建 relay（PduTx::send_blocking / PduRx::receive_frame）
    ├─ cmd_rx：写命令 → PDI 写（下拍生效）或 SDO 写（立即，异步等 ack）
    └─ 停机：token 竞速，cancel 后 ≤2s 退出；SDO 在途请求必须可中断
```

关键约束（对齐本仓插件规范）：

- `PduStorage` 必须是 `static`（ethercrab 的 `try_split()` 只能一次），且**每实例一份**——多实例并存要在文档与校验里禁止同网卡重复绑定。
- 循环 task 内**不得** `.await` 阻塞型操作（SDO/mailbox 走独立 task + channel），否则 1 ms 周期被拖死（沿用「不阻塞 worker」探针门禁）。
- 建连/进入 OP 全程 `tokio::time::timeout` 有界，且与 `token.cancelled()` 竞速（既有约束）。

### 3.1 编译面与 CI 交叉（防 `--all-features` 破绿）

- feature `ethercat` 的依赖只在 Linux 生效：`ethercrab = { version = "0.7.1", optional = true }` 之上用 `target.'cfg(target_os = "linux")'.dependencies` 承载；非 Linux 下 `ethercat` feature 仍可被**请求**但不引入依赖，插件整体 `#[cfg(all(feature = "ethercat", target_os = "linux"))]` 注册（非 Linux 走既有 `source plugin not found` 优雅降级）。
- 档位现状（已核对 `.github/workflows/ci.yml` 与 `justfile`）：**CI 显式枚举 feature**（`lua,lua-http,opcua,modbus,s7,eip,transform,proto-extra,ethercat`），不跑 `--all-features`；跨平台 `test` job **不**加 `ethercat`（Windows 无 UNIX socket/ethercrab 依赖），Linux 独立 `ethercat` job 真建 KickCAT 后跑 Lane B e2e + 差分。只有本地 `just lint` 在第 4 档跑 `--all-features`（`../chronix-fork` 存在时）。
- 插件开发/测试一律 `--no-default-features --features "lua,ethercat"`，禁 `--all-features` 作为功能验证手段（chronix 计数 0 门禁沿用 2026-12-12 强制约束）。

---

## 四、点表 schema

### 4.1 实例 `app_config`

```json
{
  "interface": "eth0",
  "cycle_ms": 4,
  "publish_ms": 200,
  "transport": "auto",
  "relay_endpoint": "/tmp/rsiot-ecat-<inst>.sock",
  "watchdog_ms": 100,
  "io_timeout_ms": 2000,
  "sdo_timeout_ms": 1000,
  "sdo_poll_ms": 0,
  "dc": false,
  "topology_expect": [{ "index": 0, "vendor_id": "0x00000002", "product_code": "0x04b23052" }]
}
```

| 字段 | 语义 / 校验 |
|---|---|
| `interface` | 真实网卡名（Lane A）。`transport="relay"` 时可省 |
| `transport` | `auto` / `raw`（`AF_PACKET`，需 `CAP_NET_RAW`）/ `xdp` / `relay`（Lane B，无 root） |
| `cycle_ms` | 主站循环，1..=1000 |
| `publish_ms` | 快照→Sample 抽稀间隔，≥ `cycle_ms`，缺省 200 |
| `sdo_poll_ms` | SDO 点轮询周期；**0 = 不轮询**（只在显式读命令时取），防止 mailbox 拖爆循环 |
| `topology_expect` | 可选。指纹不符 ⇒ 实例 Failed 并报「从站数量/身份与点表不符」，**不得按位序静默映射** |
| `dc` | 缺省 false；true 需 `cycle_ms ≤ 4` 且只在 Lane A 真机验证 |

### 4.2 地址语法

**过程数据（PDO）**

```
ecat:{slave}:{i|o}:{byte}[.{bit}][:{type}]
```

- `slave`：总线位置索引（0 基）；`i` = 从站→主站，`o` = 主站→从站
- `byte`：该从站 PDI 分段内字节偏移（全局逻辑地址由主站分配，写进点表会随拓扑漂移）
- `.bit`：`bool` 必填，0..=7；**由我们按 EtherCAT 位序（LSB-first 打包）自行解析**——ethercrab 的 PDI 是字节对齐的（§2.2）
- `type` ∈ `bool | u8 | i8 | u16 | i16 | u32 | i32 | f32`；SDO 另支持
  `u64 | i64 | str64`（64 字节定长字符串）。**PDO 仍只支持 32 位及以下**：PDI
  映射表与位打包补丁只到 32 位，64 位过程数据会显式拒绝而不是静默截断。
- **打包规则（实现期核实，撤销原「自然对齐」约束）**：条目在 SM 内**连续位排布**，
  主站不得自行补对齐。依据两端源码一致：ethercrab `sm_bit_len += pdo_bit_len`
  （`src/subdevice/configuration.rs:380`）、KickCAT `bit_offset += bits`
  （`lib/slave/src/PDO.cc:178,189`），两者还以 `(bit_offset+7)/8 == sm_length` 互校
  （`PDO.cc:205`）。故 8 个位条目之后的 16 位对象合法地落在 `byte 1`；原稿要求
  `byte%2==0` 会把真设备的合法映射判成非法，属设计错误，已撤销（见 §4.3 闸 4）。
- 例：`ecat:0:i:0:u16`、`ecat:1:i:2.3:bool`、`ecat:1:o:0:f32`

**参数（CoE SDO，慢速通道）**

```
ecat:{slave}:sdo:{index}:{sub}[:{type}][:ro]
```

- `:ro` 点拒绝任何写（返回业务错误，不下发）
- 不登记进 `ADDR_VALUE_APPS` 之外的一致性检查：`addr` 前缀非 `ecat:` 在建实例/建模期即失败

**写命令载荷**

```json
{ "address": "ecat:1:o:0:f32", "value": 12.5 }
{ "address": "ecat:1:sdo:0x607A:0:i32", "value": -1000 }
{ "tag": "位置设定", "value": 1000 }
```

### 4.3 校验闸（建实例即拒，不静默丢点）

1 `slave` 越出拓扑；2 `byte+width` 越出该从站分段；3 `bool` 缺 `.bit` 或非 `bool` 带 `.bit`；~~4 16/32 位未对齐~~（**实现期撤销**：该约束不成立，见 §4.2 打包规则；改为「多字节对象必须从字节边界开始」，由 `mapping::try_from_entries` 把关）；5 值域越界（PDO 按 `u8..i32`，SDO 另含 `u64/i64/str64`；见 §5-G4）；6 同网卡被两个实例绑定 ⇒ 第二实例拒绝启动。

### 4.4 时间戳与抽稀（刻意取舍，非精度缺陷）

`Sample.timestamp` 是秒（已验证）。设计分工：

- 侧**无**——插件在进程内，故 **PDI 全速循环 + 抽稀上送**：每 `cycle_ms` 交换过程数据，每 `publish_ms` 投一次 Sample。
- 拍级真相（`cycle_seq`、WKC、AL 状态、抖动 p99、DC 偏差）经 **stat 点位 + `/metrics`** 暴露，**不改 `Sample`/rtdata 契约**（改时间粒度属破坏性变更，需另立设计并单独裁决）。
- 抽稀丢弃必须可见：`dropped_samples` 计数 + 快照陈旧（`publish_ms×3` 无更新）时投 `Null` 而非陈旧值（对齐质量位口径）。

### 4.5 配置与点表的唯一来源

- 实例配置：REST 建实例的 `app_config` → lux；**插件不写回、侧向不持有副本**（对齐 `iec104Client` 既有语义）。
- 点表：devmodel + devreg 经 `expand` 展开后的 `ChildSpec.value` 即 addr；`addr` 缺省时按既有宽松规则回退 `ChildSpec.type`，**回退不得静默**——非 `ecat:` 前缀的 addr 在启动即告警并丢点计数。
- 运行时热换点表走既有 `ConfigPush`/实例重启路径；本插件不引入第二套配置通道（EtherCAT 的 SM/FMMU 配置在对端 EEPROM/SDO 侧，不在我方可配置面）。

---

## 五、ethercrab 数据读写缺口清单（本插件必须补齐的部分）

| # | 缺口 | 证据 | 补齐方案 | 验收 |
|---|---|---|---|---|
| **G1** | PDO 位级寻址不支持 | `src/pdi.rs:9` 位打包注释禁用；`increment_byte_aligned` 每点至少占 1 字节 | 插件侧维护 `bit_offset` 累加器，按 LSB-first 从字节 PDI 自行取/置位；映射表在配置期由 SDO 读 `0x1C12/0x1C13` + PDO 条目推导 | `bool` 8 点/字节 压缩用例；写位后回读；跨字节位组 |
| **G2** | SDO 写只支持 ≤4 字节（expedited） | `mailbox/coe/mod.rs:383-388`：`>4` 直接 `Error::Internal` | **✅ 已补齐**：`mailbox.rs` 实现 normal + segmented download（请求/响应命令字分开映射、分段 toggle、短段补零、abort 码解析）；SDO-only `u64/i64/str64` 承载 >4B 对象 | 8B normal 写回读；64B segmented 写回读；对端 abort 返回**真实 abort 码**（e2e 均已绿） |
| **G2b** | SDO **segmented upload** 读只在普通对象上可靠 | `mailbox_write_read` 固定按 12 字节头裁剪，分段响应是 9 字节头 | **✅ 已补齐**：插件 `mailbox::upload` 自建 normal/segmented upload，`str64` 轮询与差分对测均走该路径 | 64B `str64` 读回与 C++ 主站逐字节一致 |
| **G3** | 无 ESI/XML 侧的 PDO 映射静态来源 | ethercrab 靠从站 EEPROM 自动配置（其 README 自陈 ESI 支持未完成） | 插件用 SDO 读 `0x1C1x`/`0x16xx`/`0x1Axx` 建「点→字节/位」映射；EEPROM 缺失时回退 `topology_expect` 显式声明 | 空 EEPROM 从站（KickCAT `sim_simple_slave.bin`）下映射不崩、可诊断 |
| **G4** | 类型覆盖：PDO 无 `u64/i64/f64/string` 线格式 | `base_data_types.rs` 有 `LWord/DWord` 枚举但 wire trait 未全覆盖 | **已裁决并落地**：PDO 保持 `bool/u8/i8/u16/i16/u32/i32/f32`；SDO 增加 `u64/i64/str64`（定长 64B）。其余 64 位/动态字符串仍显式拒绝，不做静默截断 | 每类型读写矩阵 + 越界/非有限值拒绝；`str64` 64B segmented e2e |
| **G4b** | 子字节**整数字段**（2..7 位，如旋钮 3 位值、状态枚举 4 位）无类型可承载 | 实现期发现：`Kind::Bool` 只读单位，按位读会**静默丢位**产出错值 | 点表增设 `u8..u7`/`i8..i7` 位域类型（读=掩码右移，写=读-改-写保留邻居位）；首版**显式拒绝** 2..7 位可寻址条目并点名条目号（`mapping::try_from_entries`），不静默降级 | 3 位字段读 0..7 全遍历 + 写后邻居位不变 |
| **G5** | `Error::Internal` 语义过粗 | 同上（4B 限制也用 `Internal`） | 插件错误分类：链路类（重连）/ AL 类（带状态码）/ SDO abort 类（业务失败不拆链）/ 配置类（拒写） | 负确认不拆链路；分类单测逐类 |
| **G6** | 停机/取消与邮箱竞态 | ethercrab 的 SDO 是 `.await` 长操作 | 写命令 `select!` 与 `token.cancelled()` 竞速；PDO 写回执等到 `flushed_seq` 随成功 `tx_rx` 上线，代际切换时不谎报成功 | 停机中断 e2e + 恢复后写回读 e2e |
| **G7** | ethercrab 不配 ESC 看门狗寄存器 | 全仓无 `0x0400/0x0410/0x0420` 写 | 插件按 ETG.1000.4 §6.3 换算 divider/ticks 并写 PDI/PDO 看门狗；0 = 显式关闭 | `watchdog_ms` 换算单测 + 真实夹具进 OP/恢复 |

**不在补齐范围**：FoE/EoE/SoE、FSoE、EEPROM 写、DS402 闭环、oversampling（0.7.0 新增但语义与我们无关）。

---

## 六、端对端测试：以 KickCAT 为唯一对端

### 6.1 Lane 划分

| Lane | 通道 | 权限 | 覆盖 | 门禁归属 |
|---|---|---|---|---|
| **A 原生** | veth 对（`simulation/create_virtual_ethernet.sh`）+ `AF_PACKET`；或 `setcap cap_net_raw,cap_net_admin` 后真网卡 | 需 root（本机不可自动） | 全部功能 + DC + 真收发路径 | 人工放行（不进主 CI，§12-3） |
| **B relay（默认）** | 我方 `ethercrab` 自定义 tx_rx（`send_blocking`/`receive_frame`）⇄ 一个 ≈80 行 C++ `AbstractSocket` 适配器接进 `network_simulator`；UDS `SOCK_SEQPACKET` 传整帧 Ethernet | **无需 root** | ESM、PDO、位打包、SDO、AL 错误、看门狗、多从站链 | **本机 + CI** |
| **C 同进程** | 复用 KickCAT `simulated_bus` 形态（`LoopbackSocket`），C++ 侧驱动，验证我们的**点表/映射生成**是否正确 | 无需 root | 仅点表/映射生成正确性 | 本机调试 |

Lane B 是主力，因为：本机无 passwordless sudo；KickCAT 的 `tap:` 虽经复核**理论可接**（§2.3），但依赖其未公开内部布局与 glibc ABI，不做产品测试基座。

relay 契约（只搬整帧 Ethernet，**不改任何 EtherCAT 语义**）：

- 传输：UDS `SOCK_SEQPACKET`，**一帧一消息**（自动保边界，无需自研长度前缀/分片）；单帧 ≤ 1518 B；不携带 FCS（KickCAT `TapSocket::write` 本身亦 `//TODO: compute FCS!`，双方一致不校验）。
- **多从站帧链由我方 relay 端实现**：按线序把同一帧依次过每个从站再回投（等价于 `EmulatedNetwork::route()`），因为 relay 绕开了 KickCAT 的 `EmulatedNetwork`；`ringIntact()` 在 relay 下恒真。
- 丢弃规则：目标端口未接线 ⇒ 原路回投；帧被 ESC 判定销毁（循环标志已置位的闭合口）⇒ 不回投，与 `network_simulator.cc:118` 的 `route()` 返回 false 分支同构。
- **故障注入走我们自己的带外通道**（`rs-ecat-relay --control <uds>`，纯文本行协议），
  命令只有 `mode normal|passthrough|drop|block` 与 `holdesm 0|1` 两组：
    - `passthrough` = 帧不过 ESC 直接回投 ⇒ **WKC=0**（从站全部旁路）
    - `drop` = 收下不回投 ⇒ 主站 **PDU 超时**
    - `block` = 不消费 socket ⇒ 主站发送侧 **EAGAIN/ENOBUFS 风暴**
    - `holdesm` = 冻结从站 AL 状态机 ⇒ **从站拒绝进 OP**
  刻意**不**用 KickCAT 自带的 `--control` 共享内存通道（`SimulatorControl.h` 的
  `SetLink`/`SetClockJitter`）：那要求我们镜像其 `LockedRing` 的 C++ 内部布局与进程共享
  pthread 原语，正是 §2.3 已经列为 ABI 风险的那条路；而且 `SetLink` 是断**拓扑链路**，
  对单端口 relay 恒真的 `ringIntact()` 表达不了「主站发送侧背压」这类形态。
  注入只改两个 bool + 一个 mode，EtherCAT 语义仍全部由 KickCAT 的 ESC 仿真产生。
- **能力边界**：relay 不模拟物理时延与拓扑分支 ⇒ 一切依赖真实转发时延的断言（DC 传播延迟、线缆冗余闭合）在 Lane B 禁用并显式 SKIP，不得当成通过。

### 6.2 从站夹具（许可纪律）

- 夹具用**自研中性 ESI/SII**（测试专用 vendor id），或 KickCAT 自带的 `sim_simple_slave.bin`；
- 自研 ESI `tools/ecat-sim/fixtures/rsiot_test_coe.xml`：3+3B PDO、8B ULINT、64B STRING(64)、ro/wo abort 对象；邮箱 `DefaultSize=0x40`，使 64B 写/读必然走 segmented；
- **不**把仓库内厂商 ESI（`ecat402-drive.xml` = Ingenia 0x29C、`freedom-k64f.xml`、`xmc4800.xml`）拷进我们任一仓库；允许在本机临时手动引用做一次性验证，用完不入库、不进 CI；
- KickCAT 本体留在 `../Protocol-Research/`（同级 path 引用，同 IEC60870-5-104-Simulator 既有先例），**只在 dev-dependency/测试工装出现**，`cargo tree` 不得含 C++ 产物；
- `README` 第三方声明登记「KickCAT 仅用于测试对端（CeCILL-C，未修改、未链接进产品代码）」。

### 6.3 测试矩阵（每条都要真实断言生效值，不许「非空即过」）

1. 生命周期：`init_single_group` → PRE-OP → SAFE-OP → OP，**逐段断言 AL 状态与状态码**（不得只断言"到了 OP"）。
2. 读写矩阵：`bool/u8/i8/u16/i16/u32/i32/f32` 各 1 读点 + 1 可写点；写后从**对端侧**读回（KickCAT 提供查询接口或回推 PDO）。
3. 位打包：8 个 `bool` 压 1 字节，逐位写/读、跨字节位组、非法 `.bit` 拒绝。
4. SDO：≤4B expedited、>4B normal/segmented（G2）、未知 index/子索引、非有限浮点写 → 各自**确定错误文本**。
5. 错误路径：从站未到 OP（KickCAT 侧设 AL 错）、WKC 不符、帧超时、`-EAGAIN` 风暴。
   **已实现**（2026-12-13，上表注入通道）：`ecat_survives_wkc_mismatch_and_recovers` /
   `ecat_survives_frame_timeout_and_recovers` / `ecat_survives_send_backpressure_storm` /
   `ecat_stays_failed_when_slave_refuses_op`。四条的判据都是「降质量 + 按类处置 + 解除后
   自愈」三件一起，只断言「没 panic」不算过。
   **仍未覆盖**：从站停在某个 AL 错误码并回 `AL_STATUS_CODE`（本注入冻结的是 ESM，
   不写具体错误码），以及 `-EAGAIN` 之外更极端的 socket 错误（EPIPE/ENETDOWN 无对端可造）。
6. 恢复：从站掉线→重连→自动重配到 OP，rtdata 时间戳继续前进。
7. 停机：循环与 SDO 在途时 `stop` 必须 ≤2s 退出且不 panic（既有探针同构）。
8. 多实例：不同网卡/Lane 端点可并存；同网卡重复绑定被拒。

---

## 七、WKC 判据来源（对标不被单一实现污染）

WKC 增量规则**不采用「观测 KickCAT 输出」作为基线**——两家主站若都照同一家实现，错误会被固化成自洽。规则以 ETG.1020（数据链路层）为准：APRD/BRD/FPRD 命中 +1、APRW/BRW/FPRW 读命中 +1 写命中 +1、LRD/LWR 按逻辑段命中 +1、LRW 读 +1 写 +1、从站被旁路时不增。

- 单测层：我方 golden 帧（人工按规范构造 + Wireshark 抓包回放）逐命令断言期望 WKC。
- 对测层：同一夹具比对 **KickCAT 主站的实际 WKC**；不一致即暴露，判定以规范为准，不默认「以 KickCAT 为准」。

## 八、对标矩阵：KickCAT 能力 → 我们的处置

图例：✅ 本插件覆盖 · 🟡 部分/降级 · ❌ 明确不做 · ⚪ 不适用（从站侧/工具）

| KickCAT 能力 | 参照证据 | 我们的处置 | 覆盖 Lane |
|---|---|---|---|
| ESM INIT/PRE-OP/SAFE-OP/OP | `lib/master/include/kickcat/Bus.h` `requestState/waitForState` | ✅ ethercrab `init_single_group`+`into_op`；逐段断言 | A/B |
| 单输入+单输出 PDO/从站（**其自身限制**） | `docs/user-guide/features.md` Known limitations | ✅ 我们**不受此限**：ethercrab 遍历全部 SM（`configuration.rs:213,292,510`），多 SM 方向可用；夹具各配一次验证 | B |
| FMMU/SM 自动配置 | `Bus::createMapping`→`detectMapping/assignLogicalAddresses/mapProcessImage/configureFMMUs`（`Bus.cc:430,564,584`） | ✅ ethercrab 自动配置；我们只加**位级**映射（G1） | A/B |
| CoE SDO expedited/normal/**segmented 读写** | `Bus::readSDO/writeSDO` | ✅ 插件补 G2/G2b：normal + segmented download/upload；上游 0.7.1 写仅 ≤4B、segmented upload 头长有 bug | A/B |
| SDO Information（对象字典浏览） | 官方 `features.md` Supported | 🟡 视需要走 ethercrab `sdo_info_*`（0.7.0+）；首版仅用于映射推导（G3），不对外开 API | B |
| Emergency 消息 | 官方 Supported | ❌ 首版不接线（不产生数据面影响） | — |
| FoE（含 bootstrap） | 官方 Experimental；ethercrab **未实现** | ❌ 范围外（非采集诉求） | — |
| EoE / SoE / AoE / VoE | 官方 Planned / Not planned | ❌ 范围外 | — |
| DC：drift 补偿、SYNC0、软 PLL | `Bus::enableDC`/`sync`/`isDCSynchronized`；官方标 Experimental | 🟡 只做**只读观测**（`dc_system_time`、偏差计数），不做同步控制环 | A（真机） |
| 线缆冗余（双网口） | `Link(2 sockets)`、`checkRedundancyNeeded` | ❌ 首版单链路；配置项预留 `redundancy_interface` 但拒绝非空 | — |
| ETG.8200 邮箱网关 | `Gateway.h` | ❌ 不适用（我们非协议转换网关） | — |
| 诊断与错误计数 | `Bus::sendRefreshErrorCounters`、`Slave::errorCounters` | ✅ 每拍取 WKC + AL；错误计数进 `/metrics`（对齐既有埋点规范） | A/B |
| EEPROM 读/写（从站烧录） | `eeprom` CLI；`tools/` | 🟡 只读（G3 映射兜底）；写 ❌ | B |
| ESI XML → SII + CoE 编译 | `ESI::Parser`/`SIIBuilder` | 🟡 用其产出的 SII 喂**对端从站**；我们侧不解析 ESI（走运行时 SDO，G3） | B（夹具生成） |
| ENI 配置 | `ENI/Parser.h`；`ENI/Parser.cc:428` 注明不用于 mailbox 状态 FMMU | ❌ 不采用 | — |
| DS402 状态机 / 电机模型 | `CoE/CiA/DS402`、`Ds402Motor.h` | 🟡 可作为对端夹具（若厂商 ESI 许可受限则用中性 ESI），我们**不实现**运动控制 | B |
| ESC 寄存器/SM/FMMU 数量 | 源码 `fmmu[16]`、`sync_manager[16]`、`sizeof(Memory)==0x10000`、`process_data_ram[0xf000]`（`EmulatedESC.h:163,166,187,190`）。**注意其自带文档写 8/8，与源码不符** | ✅ 我方点表校验按 **16** 上界；寄存器语义以 `protocol.h::reg` 表为准（`AL_CONTROL 0x120`、`AL_STATUS 0x130`、`AL_STATUS_CODE 0x134`、`WDG_TIME_PDI 0x410`、`WDG_TIME_PDO 0x420`） | B |
| AL 状态码表 | `protocol.h:188-205`（`0x0011` 非法请求态、`0x0012` 未知请求态、`0x0013` 不支持 bootstrap、`0x001B` SM 看门狗…） | ✅ 逐一映射为可读错误文本，禁止「未知 AL 错误」兜底 | A/B |
| 看门狗（PDI / PDO 两类） | `EmulatedESC.h` watchdog 寄存器 + 源码注释「PDO watchdog only applies when outputs exist」 | ✅ `watchdog_ms` 暴露给配置；对端触发看门狗后必须重连恢复 | B |
| 无中断仿真 | `docs/user-guide/simulation.md` Current limitations | ⚪ 对端限制；我们不依赖中断，用轮询邮箱 | — |
| AF_XDP 后端 | `docs/user-guide/realtime.md` §7 | 🟡 配置项接受 `xdp:`，但默认关，性能不作承诺 | A |
| little-endian only | 官方 Known limitations | ⚪ 与我们一致（EtherCAT 本身小端） | — |

**对标的可证伪定义**：同一份 KickCAT 从站配置，在 Lane B 下，我们插件读到的每个点位值 == KickCAT 自带 C++ 主站在同一拓扑上读到的值（差分对测，非单侧断言）。差分脚本 = `tests/ecat_kickcat_diff.rs`（Rust 侧）+ `tools/ecat-sim/ecat_master_dump.cc`（C++ 侧，KickCAT `Bus` 经同一 relay），逐点位比对，差异即失败（T8）。

---

## 九、实施任务（TDD）

| T | 任务 | 预期先红 | 绿判据 |
|---|---|---|---|
| T0 | 依赖与 feature 落地：`ethercrab = "0.7.1"`（**不进 default**，独立 feature `ethercat`）；`ADDR_VALUE_APPS` 8→9 | 迁移用例断言 `child.value` 保留为 addr 失败 | 用例通过；既有 8 插件不变；`cargo tree` chronix 计数 0 |
| T1 | **无 root 通道 spike（前置门禁）**：relay tx_rx + C++ `AbstractSocket` 适配器，把 KickCAT 一个从站从 INIT 带到 OP | 连不上 → `no slaves`/超时 | Lane B 到 OP；否则**停下重议**（改投 Lane A-only，需用户给 root） |
| T2 | 配置解析 + 校验闸 + 点表地址解析（含 `.bit`） | 8 bool 压 1 字节的地址被解析成 8 个字节槽 | 4.3 六条校验各有单测；坏地址报可读错误 |
| T3 | 位级 PDI 映射（G1） | 位点读写取到整字节值 | 位矩阵绿；跨字节位组绿 |
| T4 | 读路径投递 + 抽稀 + 陈旧→Null | 抽稀把有效值当陈旧丢弃 / 秒级 ts 抖动 | 对端值变化 ≤`publish_ms` 内反映到 rtdata |
| T5 | 写路径 PDO 写（下拍生效） | 写后对端未变 / 写被位序错位污染邻居位 | 写回矩阵绿 |
| T6 | SDO 读写 + >4B 补齐（G2）+ 错误分类（G5） | 64B 写返回 `Internal` | 三型写通、abort 码可读、分类不拆链 |
| T7 | 生命周期/重连/停机中断（G6） | 停机被 SDO 拖住 >2s | 恢复 e2e + 中断 e2e 绿 |
| T8 | 差分对测 `ecat_kickcat_diff`（§8 定义） | C++/Rust 两侧读数有任一差异 | 全点位逐字节一致；C++ master dump + Rust 插件两阶段同夹具 |
| T9 | 门禁与文档：feature 裁剪三档 + Lane B e2e 进 CI（Lane A 不进主 CI，见 §12-3）、`just docs/layers`、AGENTS/README/端口与资源登记、许可声明 | — | 全绿 |

### 9.1 实施状态（2026-12-13 收尾）

| T | 状态 | 证据 |
|---|---|---|
| T0 | ✅ | `ADDR_VALUE_APPS` 8→9 迁移用例通过；`cargo tree --no-default-features --features lua,ethercat \| grep -c chronix` = 0 |
| T1 | ✅ | `spike::t1_relay_bring_kickcat_slave_to_op`；Lane B relay 到 OP |
| T2 | ✅ | `address`/`config` 六道闸单测 |
| T3 | ✅ | 位矩阵/跨字节位组单测 + `ecat_bit_*` e2e |
| T4 | ✅ | 读矩阵、抽稀、陈旧 Null e2e |
| T5 | ✅ | 写矩阵 + 对端快照；回执等待 `flushed_seq` 成功 `tx_rx` |
| T6 | ✅ | expedited/normal/segmented 写与 segmented 读；abort 真实码；G2/G2b |
| T7 | ✅ | 恢复、连续重启、停机中断 e2e |
| T8 | ✅ | `ecat_plugin_reads_the_same_bytes_as_kickcat_master`：C++ master dump vs Rust 插件逐字节一致 |
| §6.3.5 | ✅ | 四类故障注入（WKC=0 / 帧超时 / 发送背压风暴 / 从站拒绝进 OP）经 `--control` 通道全绿；注入逼出并修复三处真缺陷（见 §13） |
| T9 | ✅ | `.github/workflows/ci.yml` 独立 `ethercat` job、`justfile check-ecat`、README/AGENTS/插件指南/索引；Lane A 未跑已在 §11 声明 |

---

## 十三、故障注入逼出的三处缺陷（2026-12-13 补记）

§6.3.5 的注入不是「把已有逻辑再跑一遍」：四条用例里有三条各逼出一处此前不可见的真缺陷
（第四条 WKC 用例复用了第 1 条修好的分类）：

| # | 缺陷 | 表现 | 修法 |
|---|---|---|---|
| 1 | **状态迁移超时被误判成链路故障**：`Error::Timeout(StateTransition)` 与 `Timeout(Pdu)` 同归 `Link` | 从站拒绝进 OP（设备侧事实，重建主站不会变）时实例**无限重连**，永不出数 = §5-G5 明确要防的假活 | `error.rs` 把 `StateTransition` 单列归 `Al`（业务类，不重连）；`every_category_maps_to_the_right_disposition` 增一条逐变体断言 |
| 2 | **致命错误被当成优雅停机**：`run` 收尾 `token.cancel()` 取消的是管理器给的那把令牌 | supervisor 的判据是「管理器令牌未取消 = 不是被主动停的」，于是点表全被拒 / 从站拒绝进 OP / 存储槽耗尽这些**致命**退出后，`/inststatus` 永远显示 `Running`，运维看不到任何异常（违背 M3 自愈可信） | 插件内部一律用 `token.child_token()`：收尾仍 `cancel()`，但取消的是子令牌，管理器那把不动 ⇒ supervisor 能区分「主动 stop」与「致命退出」，后者正确标 `Failed`（stop 路径由父令牌取消自动传导，唤醒语义不变） |
| 3 | **工装在主站重连时自杀**：relay 把「主站断开」「回投 EAGAIN」都当致命错误退出 | 「注入 → 主站重连 → 解除注入」这条恢复路径根本走不通，测的是夹具死亡而不是主站自愈 | relay 加 `--survive-disconnect`（有 `--control` 时自动开）：断开只丢连接、`pollReaccept` 接新连接；回投遇 EAGAIN/ENOBUFS 按真网卡语义**丢这一帧**继续跑 |

---

## 十、v1 → v2 作废项（保留脉络）

| v1 内容 | 处置 | 理由 |
|---|---|---|
| simulator 新增 `src/ecat/` 从站仿真 | **作废** | 用户收窄：对端直接用 KickCAT |
| C++ 侧车 `rsiot-ecatd` | **作废** | ethercrab 是纯 Rust，可进程内直用；引入 C++ 只为拿主站已无必要 |
| sidecar IPC v1（UDS 控制面 + shm seqlock 数据面） | **作废** | 无侧车即无此接口；若未来需要（例如把循环搬到专用 RT 线程/独立进程）再单独设计 |
| 自研 `ecat-emu` / `ecat-core` 两 crate | **作废** | 协议不自研；G3 库形态决策由「不做」终结 |
| 「`tap:` 存裸指针故 Rust 不可接」 | **更正** | 见 §2.3：理论可接，改用 relay 是**可维护性**取舍 |
| Lane 1/2/3/4 命名与「KickCAT↔KickCAT 基线」 | 简化为 A/B/C | Lane 2 不是对标证据（只证明工具链没坏），降级为开工前置自检 |

---

## 十一、风险与未覆盖

| 风险 | 处置 |
|---|---|
| Lane B 是我们自造的通道，可能把「我们主站+我们 relay+KickCAT 从站」的错误归于 relay | relay 只搬整帧、零语义；并保留 Lane A（真 `AF_PACKET`）作对照，Lane A 每次改动后人工跑一次 |
| ethercrab 0.x 破坏性变更频繁（0.7.0 含 4 处 breaking） | pin 小版本 + `Cargo.lock` 入库；升级走独立 PR + 全量 e2e |
| 本机无 root ⇒ Lane A 无法自动回归 | 已裁决不进主 CI（§12-3）：改动后由人工放行在本机跑一次 veth + `AF_PACKET`；**本次未跑，报告已写明**。Lane B（relay）32 例 + T8 差分对测已在本机真跑全绿 |
| Windows 交叉编译面未闭环 | 本机尝试 `cargo check --target x86_64-pc-windows-msvc --features lua,ethercat`，在兄弟仓 `lux` → `aws-lc-sys` 的 C 编译处失败（`pthread_rwlock_t` 未定义），**不是本插件错误**；CI 的跨平台 `test` job 不启用 `ethercat`，避免把该预存问题算到本插件头上。Windows 真机 e2e 仍属未覆盖 |
| 性能/抖动不可验证（共享 VM，实测环路 avg ≈1 ms） | 首版**不设**量化实时门禁；只在 Lane A 真机记录基线（不达标即回退，不保留「看起来更好」） |
| G2（>4B SDO 写）实现量可能被低估 | **已按 T6 补齐**：8B normal + 64B segmented 写回读全绿；segmented upload 的同类头长 bug（G2b）也一并补齐，未走降级退路 |
| 未覆盖 | Lane A 真机、DC 同步控制、冗余、FoE/EoE/SoE/FSoE、**PDO** 64 位/字符串点型（SDO 已支持 `u64/i64/str64`）、Windows e2e、多主站共存、EEPROM 写 |

---

## 十二、裁决记录（2026-12-13）

四项均已裁决，按下列结论执行；T0→T9 开跑，**T1 为硬门禁**（relay 带不到 OP 即停，不进入后续任务，回到本文重议）。

| # | 议题 | 裁决 | 依据 / 退路 |
|---|---|---|---|
| 1 | Lane B relay 是否作为默认 e2e 基座 | **接受**，T1 spike 先行验证 | 本机无 passwordless sudo；`tap:` 理论可接但绑未公开内部布局与 glibc ABI（§2.3）。**T1 不通即停并重议**（届时需用户给 root 走 Lane A-only），不得改用「跳过 e2e」蒙过 |
| 2 | `ethercat` 是否并入 `proto-extra` | **不并入**，保持独立 feature `ethercat` | 需网卡特权 + 外部 C++ 对端工装，与四个纯 Rust 插件同质性差；并入会让 `proto-extra` 在普通环境常红。CI 若要回归本插件，须把它**显式加进 feature 列表**（§3.1） |
| 3 | Lane A 进 CI 的权限来源 | **不进主 CI**，维持「nightly + 人工放行」 | 主 CI 跑 Lane B（无 root 可复现）。改动后若未跑 Lane A，**报告必须写明未跑**（§11） |
| 4 | G2（>4B SDO 写）边界 | **按 T6 补齐**（normal + segmented download），带降级退路 | 覆盖度是本项目核心价值，首版即拒绝 >4B 会砍掉字符串/数组对象。若 T2/T3 后评估实现成本过高，退化为「点表校验拒绝 >4B 写 + 文档明示」，并在 §5-G2 标注降级——退化属范围变更，需再裁决 |

注：第 4 项在 v2 提案里没有单一推荐值（原文只列了两个候选），上表是把「补齐为主、降级为退路」这一条路写死；如不同意可单独推翻，不影响 1–3。

## 十四、CI 首跑结论与三处修复（2026-12-14 补记）

本插件的 19 个提交此前从未进过远端 CI（上一次成功 run 停在 `5632c94`，即
四协议插件之前）。`624275d` 推送后 CI run `49179668986` 首次真跑，暴露 3 个红点。
**三个都是真缺陷**（两条 CI 配置/测试缺陷 + 一条编译缺陷），不是 runner 环境抖动：

| # | 红点 | 根因 | 修法 | 证据 |
|---|---|---|---|---|
| 1 | `clippy (all features)` | `transport.rs:877` 用 `a.to_string() + &b`，依赖 `String: Add<&String>`。`transform` 带入的 `smartstring` 给 `String` 另实现 `Add<SmartString>` 后，`&String → &str` 的隐式解引用 coercion 不再命中 ⇒ E0277。**只在 `transform` 与 `ethercat` 同开时成立**：本地 `just check-ecat`（`--features lua,ethercat`）与 CI 的 ethercat job 都不含 rhai，`just lint` 第 4 档 `--all-features` 虽含但本机 chronix-fork 在场时才跑 ⇒ 全程漏网 | 改 `format!`（不依赖 `Add`）；全仓同类写法已扫描，仅此一处 | `cargo clippy --all-targets --features "lua,lua-http,opcua,modbus,s7,eip,transform,proto-extra,ethercat" -D warnings` RC=0；最小复现档 `--features "lua,transform,ethercat"` 修复前红、修复后绿 |
| 2 | `ethercat` job | `actions/checkout` 只把 **40 位完整 SHA** 认作 commit；`ref: cb853f8`（短 SHA，既非分支也非标签）被当成 ref 名去 fetch `refs/heads/cb853f8*` / `refs/tags/cb853f8*` ⇒ 空匹配、重试 3 次 exit 1，**步骤 5 即挂，测试从未执行** | `ref` 改完整 SHA `cb853f8bdb326c8ddc7da384088dda6182050f1d`（`git ls-remote` 实测：短 SHA 无任何 ref 命中） | YAML 解析后 `len(ref)=40`；夹具 `simulation/sim_simple_slave.bin` 在该 commit 存在（4096 B），不会被静默 SKIP |
| 3 | `minimal` | §6.3.5 三条注入用例在 `arm()` 后**立刻**读 rtdata ts 当「冻结基线」。ts 是**秒级**粒度，而插件要到 `stale_after = max(publish_ms×3, 1s)` 才判陈旧，期间 pipeline 攒批与旧代收尾还会把注入前那一拍合法落盘 ⇒ 基线随后必然 +1s，把迟到误读成「注入期间仍在刷新」。整档串行复现时 `wkc_mismatch` 与 `frame_timeout` **轮换**红、单跑皆绿——典型竞态指纹 | 新增 `Env::arm_and_wait_frozen()`：arm 后等「连续 2.5s 不变」才取基线；12s 内不冻结直接红（那才是本用例要抓的假活缺陷）。**判据未放宽，只是不再把基线取错时刻** | 32 例整档串行（`--test-threads=1`）RC=0；三例定向重跑 33.89s 全绿 |

另外 1 个红点与本插件无关，但同期阻塞 CI：`minimal` 的
`lua_north::contract::tests::e2e_north_contract_inproc_broker`。它是
§20.11/§21 那条「放宽到 60s」处置的续集——60s 只是容忍：日志显示 `ups(kv)=2`
而对端只收到 `hello-1`，即第二批样例驱动的 `up()` 恰落在断连窗口内，那帧 QoS0
按既有契约（fire-and-forget，对齐 MqttPub）直接丢弃，此后无新样例 ⇒ 重连后的新连接
无帧可发 ⇒ `republished` 永不成立，与窗口长度无关。改为循环内持续 `try_send`
喂样例（沿用本用例对 `down` 已确立的「周期重发规避时序竞态」模式），消除竞态。
产品侧语义未改：断连期数据留缓冲、重连首批带上（`lua_north/mod.rs:369`）依然成立。

**门禁缺口补记**：§3.1 原本只核对了「CI 显式枚举 feature、不跑 `--all-features`」，
没有覆盖「feature **两两组合**才触发」的编译面。修复 #1 的教训是：`transform` 这类
看似冻结的 feature 会通过第三方 `Add` impl 影响他人。本机 `just check` 覆盖
`default` / `lua` / `proto-extra` / `ethercat` / `s7,eip` / `--all-features` 六档，
`--all-features` 依赖 `../chronix-fork` 在场——fork 缺失时**静默跳过**，这是同一条漏洞；
已在本节登记，不在本次范围内改动 `justfile`（属门禁策略，需另行裁决）。

**Lane A 仍未跑**（需 root，§11/§12-3 的裁决不变），本节的「全绿」只覆盖 Lane B
（relay e2e + C++ 差分对测）。

## 十五、CI 第二跑结论与三处修复（2026-12-14 补记）

§14 的三处修复在 run 49185329668 上全部生效（KickCAT checkout 通过、minimal 转绿、
transform × ethercat 编译面转绿），但再往下暴露三处真缺陷：

| # | 红点 | 根因 | 修法 |
|---|---|---|---|
| 1 | ethercat 步骤 9 exit 126 | tools/ecat-sim/build.sh 在仓库内是 100644（无执行位），与 scripts/ 下其余 11 个 .sh 一致，仓库既有约定是 bash x.sh（见 justfile）。CI 裸路径执行直接 EACCES | CI 改 bash tools/ecat-sim/build.sh；同时修测试内同一缺陷的三处（relay_binary / relay_bin / master_bin 裸 Command::new(script)）：那三处失败路径返回 None ⇒ 32 例全打印 SKIP 后「绿」，静默假绿比红更糟（CI 上 KickCAT 明明在位） |
| 2 | clippy (all features) | 本机 rustc 1.99 / CI stable 1.100：needless_range_loop（tests/ecat_kickcat_diff.rs:455）是 1.100 新增判定，-D warnings 下即红。工具链漂移 ⇒ 本地门禁与 CI 不同源 | 改 iter().enumerate()；本机 rustup update stable 对齐 1.100.1 后四档 clippy 全部重跑（默认/lua/全开/workspace 均 RC=0），并 cargo fmt --all --check 确认 rustfmt 1.11 无残留漂移 |
| 3 | test (windows-latest) | lua_client::tests::good_manifest_with_role_collects 用 from_secs(3) 等首个 Sample。period=1s 时首拍相位 jitter 就占 0~1s（lua_client/mod.rs:293-299 的 interval_at(now+phase)），再叠 VM 构造/脚本加载/on_init，2 核 runner 满载下 3s 把「慢」误报成「不出数」。同一 commit 集上一轮 windows 为 success ⇒ 负载相关 | 按仓库既有先例 8e5543a「去墙钟化」：正向出数断言的窗口放宽为挂死护栏（60s），rx.recv() 一有值立即返回，不判时延。同族的反向用例（bad_manifest_rejects_instance_load，断言应无 Sample）保持 3s 不动——那里窗口越短越好 |

同族第三处（本轮未红，但结构上必然偶发）：§6.3.7 停机用例用**外层**测量
（`shutdown.cancel()` + `mgr.stop_all()`，含 supervisor join）去卡**内层**预算
`client.rs:322 SHUTDOWN_BUDGET = 2s`（已在 `client.rs:2278` 强制执行），比契约更严——
内层允许跑满 2s，叠加 join 后 2.0119s 属调度噪声（本机整档串行实测误红）。两处改判
「2s 内层预算 + 收尾余量」= 5s。G6 真正要抓的「停机挂住」（卡在在途 SDO / 句柄不归还）
是秒级到 indefinite，5s 仍会立刻判红；停机用例核心判据（回执 3s 内必到、不等满
`sdo_timeout=30s`）未放宽。

复跑证据（本机串行，toolchain 已对齐 1.100.1）：`ecat_client_relay_e2e` 32/32
（`--test-threads=1`，199.25s，RC=0）；`ecat_kickcat_diff` 1/1（2.72s，RC=0）；
`lua_client` 两例 2/2；四档 clippy（默认 / lua / 全开 / workspace）均 RC=0；
`cargo fmt --all --check` 干净。差分对测另经**冷构建路径**验证——先移开
`/tmp/rs-iot-ecat-sim`，确认由测试自身经 bash 触发 `build.sh` 重建后通过，
即 CI 的真实场景（CI 上该缓存目录不存在）。

门禁缺口追加：本轮三条里两条属「本地测不到」——工具链版本漂移（CI stable 领先本机）
与「SKIP 被当作通过」。两条现均已闭环：第二条由 §16 的脚本门禁堵死；第一条由 §17
钉住工具链具体版本消除（原「待裁决」已于 2026-12-14 裁决并落地）。

## 十六、真跑门禁 `scripts/ecat-assert-real-run.sh`（2026-12-14）

**要堵的洞**：夹具/工装不可用时用例走 `eprintln!("SKIP: …")` + `return`，而 libtest
把 `return` 视为**通过**——日志照样是 `test result: ok. 32 passed; 0 failed`，作业全绿
却一条都没测。

**判据（两条同时成立才算真跑）**：

1. **严格模式**：脚本导出 `RS_IOT_REQUIRE_TEST_FIXTURE=1`；`tests/common/mod.rs` 的
   `skip_or_fail()` 在该变量存在时**就地 panic**（否则维持 SKIP 语义，不打扰本地开发）。
   全部 11 个 SKIP 出口（`ecat_client_relay_e2e` 7 处 + `ecat_kickcat_diff` 4 处）已收敛到
   这一个函数。判据在**进程内**成立，不依赖日志。
2. **数量核对**：实跑通过数**恰好等于** `cargo test … -- <同一组 libtest 参数> --list`
   的声明数。用 `--list` 而非硬编码：声明数随用例增删自动跟随；且它统计真正编译进
   二进制的用例，被 `cfg` 掉或被 TESTNAME 误过滤的情形同样会红。注意 `--list` 必须带上
   与实跑同一组 libtest 参数——否则 `--lib -- ethercat_client` 会把整包 763 例当成声明数，
   正向被误判成红（本机实测踩过，已修并写进脚本注释）。

**第一版方案已回退（重要教训）**：最初的做法是「脚本追加 `--nocapture` + grep 日志里的
`SKIP:`」。它在 GitHub runner 上把套件本身拖垮——同一命令实测：

| 变体 | 结果 |
|---|---|
| 无 `--nocapture`（门禁接入前） | 32 passed / 197.84s |
| 加 `--nocapture`（CI run 49200504852） | **8 passed / 390.74s**，24 例栽在 `wait_any(12~15s)` 固定窗口 |
| 回退后本机复跑 | 32/32 / 201.69s |

根因：`--nocapture` 把每个用例的 `eprintln!` 直接灌进 stdout 管道，Actions 的日志链路
随之变慢，而这一族 e2e 的判据窗口是**绝对秒数**——时间被 IO 吃掉就误红。本机 stdout
重定向到文件、代价为零，所以这个坑**本地完全复现不了**（我据此误判过一次，教训见 §15）。
结论：门禁绝不能改变被测套件的运行条件；判据要么在进程内（严格模式），要么用与运行
条件无关的计数（`--list` 核对）。

**接入点**：`.github/workflows/ci.yml` 的 `ethercat` job 三档与 `justfile check-ecat`
三行共用同一脚本，判据不两边各写一份。

**双向验证（本机，rustc 1.100.1，最终机制）**：

| 方向 | 做法 | 结果 |
|---|---|---|
| 正向 | 夹具齐备，三档逐字按 CI 文本执行 | `121/121`、`32/32`、`1/1`，均 RC=0 |
| 反向 | `ECAT_RELAY_BIN=/nonexistent/relay` 伪装工装缺失 | cargo 自己报 `FAILED. 0 passed; 32 failed`（32 处严格模式 panic），门禁 **RC=1**，0.02s 即失败 |

**仍未覆盖（如实声明）**：门禁只保证「用例真跑了」，不保证「断言强度足够」；是否让 CI
再断言 `KICKCAT_DIR` 真被消费，另议。

## 十七、工具链钉版（2026-12-14 裁决落地）

§15 登记的两条「本地测不到」缺口之一（工具链版本漂移）已闭环。

**漂移的实际代价**：CI runner 的 `stable` 永远比开发机新。本轮 `needless_range_loop`
是 clippy 1.100 才有的判定，开发机停在 1.99 时**任何本地档都不会红**，EtherCAT 系列
首次进 CI 即撞（run 49185329668）。同类问题还会反复出现——只要版本不钉死。

**落地方式（两处必须同值）**：

| 位置 | 改动 |
|---|---|
| `rust-toolchain.toml` | `channel = "stable"` → `"1.100.1"`；管本机 / IDE / `rustup show` |
| `.github/workflows/ci.yml` | 新增顶层 `env.RUST_TOOLCHAIN: "1.100.1"`，7 个 job 的 `dtolnay/rust-toolchain` 全部加 `with.toolchain: ${{ env.RUST_TOOLCHAIN }}` |

**为什么两处都要钉（优先级已实测，勿再凭直觉）**：

- `rust-toolchain.toml` **压过** `rustup default`。本机实验：文件写 1.95、default 是
  stable，`rustup show active-toolchain` 仍报 `1.95 … (overridden by '…/rust-toolchain.toml')`。
- CI 上 dtolnay 动作做的正是 `rustup default`（日志 `default toolchain set to
  stable-x86_64-unknown-linux-gnu`），因此在**含该文件的目录**里，是文件赢——
  audit job 的日志直接印了这句话：`warning: default toolchain implicitly overridden
  with 'stable-…' by rustup toolchain file`（run 49206364330）。
- 结论：单钉文件其实就能管住 CI（6 个 Rust job 的 `working-directory: rs-iot` 就在
  文件所在目录）。仍补 `env.RUST_TOOLCHAIN` 是为了覆盖**文件不在 cwd 链上**的情形
  并让意图显式，不是因为它优先级更高。两处必须同值；**若忘记同步，不一致时是文件
  生效**（CI 会静默用文件的版本，不会报错）——这是本方案已知的弱点，靠下面的
  升级流程人工保证，未加自动校验。

**注意 `@stable` 与 Rust 版本无关**：`uses: dtolnay/rust-toolchain@stable` 里的
`stable` 是**该 action 自身的 git ref**（其仓库无 `@1.100.1` tag，实测 404），Rust
版本由 `with.toolchain` 决定。

**镜像坑（本机装 1.100.1 时踩到）**：tuna 镜像只提供当前 stable，历史版本清单缺失
（`…/dist/channel-rust-1.100.1.toml` → 404，官方源 → 200）。装指定旧版本需临时走官方
`RUSTUP_DIST_SERVER=https://static.rust-lang.org`。

**本机代价**：切到 `1.100.1` 后 `cargo check --lib` 40.53s 增量（编译器与旧 stable
同版本，指纹复用），`cargo fmt --check` 与 `check_docs` 均通过；`x86_64-pc-windows-msvc`
target 已在新 toolchain 补齐，交叉编译能力不受影响。

**升级流程（写死避免再次漂移）**：改 `rust-toolchain.toml` + `env.RUST_TOOLCHAIN`
两处 → 本地 `just check` → 推 CI 以全绿为准。

## 十八、钉版引出的第二个坑：minimal 档 + 隐式组件同步（2026-12-14）

**现象（已验证）**：run 49210987108 只有 `ethercat` 一个 job 红（其余 9 个含
`test (ubuntu)` / `test (windows)` / `minimal` / `clippy` / `fmt` / `doc` / `audit`
全绿），失败点 0.68 秒即返回，日志只有一行：

```
[ecat-lib] 真跑门禁失败: 无法取得 --list 声明数
```

`cargo` 还没开始编译，说明失败发生在门禁脚本取「编译期声明数」的那一步。旧脚本把
`--list` 的 stderr 重定向进 `/dev/null`，**现场自毁**——这是我自己引入的可观测性缺陷，
已改为失败时打印 `pwd / cargo --version / active-toolchain / cargo stderr / df -h`。

**根因（已验证，非猜测）**：钉版提交 `125d23a` 把 `rust-toolchain.toml` 的 channel
从 `stable` 改成 `1.100.1`，`components` 保持 `["rustfmt", "clippy"]`。而 CI 上
`dtolnay/rust-toolchain` 安装工具链时**固定用 `--profile minimal`**（其脚本可见：
`rustup toolchain install "$toolchain" "${flags[@]}" --profile minimal`），`flags`
只来自 `with.components`。7 个 Rust job 里只有 `fmt`（rustfmt）和 `clippy`（clippy）
声明了组件，其余 **5 个 `components` 为空**——于是装的 1.100.1 缺 rustfmt/clippy，
而工具链文件要求它们存在。rustup 的语义是：**在该目录下的每次 cargo/rustc 调用上
保证文件声明的组件到位**，因此第一次调用触发一次**隐式网络同步**。

直接证据在 minimal job 的日志里（同一次 run，步骤 `Run cargo test …` 的 stdout 顶部）：

```
info: syncing channel updates for 1.100.1-x86_64-unknown-linux-gnu
info: latest update on 2026-11-27 for version 1.100.1 (20ddd0171 2026-11-25)
info: downloading 2 components
```

即：`--list` 之前那一步骤里 rustup 自己去下载 rustfmt+clippy。**钉版之前用的是
runner 预装的 `stable`，镜像里组件齐全，所以从来没有这次同步**——这解释了为什么
同一行命令在上一轮 `bb1330c` 跑过 121/121，本轮 0.68 秒就死。

**为什么只有 ethercat 红**：隐式同步是一次无重试、无代理保障的网络操作，成败看运气。
其余 4 个 job 这次同步恰好成功（minimal 日志已实证）；ethercat job 排在最后启动、
且在此之前刚跑完 apt + conan + KickCAT 编译，撞上了同步失败。**这是同一根因下的
随机分布，不是 ethercat 特有的问题**——所以修复必须消除隐式同步，而不是给 ethercat
单独加重试。

**修复（两处，互为冗余）**：

| 文件 | 改动 |
|---|---|
| `.github/workflows/ci.yml` | 5 个空缺的 `dtolnay/rust-toolchain` 步骤补 `components: rustfmt, clippy`（行 152/187/231/280/363），改由动作显式安装（它自带 5 次重试） |
| `scripts/ecat-assert-real-run.sh` | `--list` 失败不再吞 stderr，打印现场；并把「零结果」与「无法执行」分成两条不同判据 |

**留下的不变量**：`rust-toolchain.toml` 的 `components` 与 ci.yml 每个 Rust job 的
`with.components` 必须同值。不同值不会报错，只会在 CI 上多一次隐式同步——而那次同步
随时可能失败。升级流程（§17）第 1 步之外，还要检查这一条。

**为什么不用「删掉文件里的 components」这个更简单的方案**：那确实也能消除隐式同步，
但会把 `cargo fmt` / `cargo clippy` 从本机开发体验里拿走（新克隆的机器上第一次调用
就要联网装组件），而 `.github` 的显式声明是零代价的。取舍：**显式优于隐式**。

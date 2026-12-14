# IEC 60870-5-101 与 PMU 南向采集插件方案

> 日期：2026-12-14
> **状态**：implemented（T0a–T8 全部执行；2026-12-14）
> **实施**：`8e38bfa`（两个插件、e2e、feature/CI/门禁）
> **代码**：`src/plugin/builtin/iec101_client/`（mod/points/asdu/write）、`src/plugin/builtin/pmu_client/`（mod/codec）、`Cargo.toml`（`iec101`/`pmu`/`proto-extra-all`）、`src/plugin/builtin/mod.rs`、`src/model/migrate.rs`、`tests/iec101_client_sim_e2e.rs`、`tests/pmu_client_sim_e2e.rs`、`tests/plugin_nonblocking_probe.rs`、`tests/feature_gate_e2e.rs`、`tests/common/mod.rs`（PTY/过期守卫）、`justfile`、`.github/workflows/ci.yml`
> **测试**：101 e2e 9 例（含 30s 速率长跑）、PMU e2e 6 例（含 100fps×8 通道 30s 长跑）、非阻塞探针 2 例（心跳最大间隔 ~52ms < 200ms）；`--lib`（`lua,iec101,pmu`）全绿；`cargo tree --features lua,iec101 \| grep -c chronix` = 0；`just check` 全绿
> **遗留**：101 平衡模式、2 字节链路地址、真实设备 Qu/SBO 语义未对真机验证；PMU V2/极坐标/CFG-2 速率下载未做；Windows 101 e2e 因无 PTY 跳过；simulator `integration_security` 偶发红按 §九 处置
> **上位文档**：[南向协议扩容计划](2026-12-10-southbound-protocol-plugins-plan.md)（§五曾把 101 划为「不做」，理由是本仓 `iec104` 库不含 101、且 104 尚未上线；两条前提现已消失，本方案正式取代该划界）
> **规范**：[`plugin-development-guide.md`](../guides/plugin-development-guide.md) §4 全节（含 §4.13 同步/阻塞库接入）
> **对端**：`../simulator`（101 从站 `src/iec101/`；PMU V3 从站 `src/pmu/`）
> **探针**：本方案的 101/PMU 线级结论均来自 2026-12-14 本机实测（socat PTY + Python/Rust 探针），证据见 §2.4，不是文档转述
> **二次修订（2026-12-14）**：第一稿的 **S0 前提被后续探针证伪** —— simulator 的 101 ASDU
> 头是合法的**双字节 COT**（OA 即 COT 的第二字节）配置，与 `iec60870` 本来就互通。误诊源于
> 第一个探针擅自把 COT 宽度取成 1。S0 从「修 simulator 协议」改为「**插件把 COT/CA/IOA
> 三个宽度做成配置项**」，纠错过程见 §2.5，决策见 D9。
> **三次修订（2026-12-14，开工前复核）**：**S2 也被证伪并撤销**——simulator 的 `ANUNIT_WORD` 已是 `100_000`（源码注释自证在 ×1e-5 下恒等），`DIGUNIT_WORD = 0`；第一稿记成「ANUNIT 同 =1、DIGUNIT=1」是未复核源码的误记。至此 simulator 前置**只剩 S1，且已完成**（`dc4cc5b`），PMU 换算语义改由 `pmuClient` 的 `unit_scaling` 承担。**教训同 S0：动对端前先读源码，别信自己的笔记。**
> **四次修订（2026-12-14，开工前工装复核）**：补 e2e 对端前置——`../simulator/target/release/simulator` 现为 **12-13 构建、不含 S1**（S1 提交于 12-14 16:51），直接跑写 e2e 会把旧从站的负确认误判成插件缺陷。新增 T0a（过期二进制守卫 + 对端能力自检），§八 增加 simulator 重建与回归命令。另：`iec60870` 的 `tokio` feature **只覆盖 104**，101 必须自管 Protocol 循环（§4.2）。

**Goal:** 新增两个内置南向采集插件——`iec101Client`（IEC 60870-5-101，串口 FT1.2 非平衡主站）
与 `pmuClient`（GB/T 26865.2-2011 V3 同步相量测量），以 simulator 为唯一协议对端做端到端
测试；101 覆盖读、写、总召、时钟同步、断链重连，PMU 覆盖 CFG-1 校验、双管道数据流、
坏帧重同步与断链重连。

**Architecture:** 两者都实现 `Source` trait（`inventory` 注册 + 独立 Cargo feature），沿用
「模型展开 → 入口预解析 → `select!` 主循环 → `StatTracker` → 有界队列投递」骨架。
101 用 `iec60870` 的 sans-I/O `Cs101Link::primary`（**自管 Protocol 循环**，不碰
`spawn_blocking`，串口用 `tokio-serial`）；PMU **自研 sans-I/O 帧编解码**（CRC16/XMODEM +
20 字节头 + CMD/CFG-1/DATA），传输用 `tokio::net::TcpStream`。

**Tech Stack:** Rust 2021 / tokio / `tokio-serial` 5.5（已有依赖）/
`iec60870` 0.6（MIT OR Apache-2.0，rust-version 1.88，feature `std,cs101`）；PMU 零新增依赖。

---

## 一、结论先行（本方案的裁决）

| # | 裁决 | 依据 |
|---|---|---|
| D1 | 101 **复用 `iec60870` 0.6**，不自研 FT1.2 | 该 crate 的 `Cs101Link::primary` 就是非平衡主站状态机（FCB/FCV、class1/class2 轮询、重发、链路复位），且 sans-I/O；文档示例明确支持 `tokio-serial` 的 `SerialStream` |
| D2 | PMU **自研编解码** | crates.io 检索 `pmu` / `synchrophasor` / `c37.118` / `26865` 无可用库（仅 STTP/IEEE 2664 与 COMTRADE，均不是 PMU）；simulator 已有 clean-room 实现可作线级对照 |
| D3 | simulator 前置只剩 **S1（101 命令执行）**，已完成 = `dc4cc5b`；~~S0 头标准化~~、~~S2 unit word~~ 均撤销 | S1 源码证实必要：`slave.rs:316` 命令方向恒 `7|NEG`、无执行路径，写 e2e 无对端可测。S0 被第二次探针证伪（合法 profile 下 240 帧全解码、0 错、总召跑通，§2.5）。S2 被源码证伪（`ANUNIT_WORD` 已是 `100_000`，见 P-6） |
| D4 | 两个 feature 独立、不进 `default`；`proto-extra` **保持四协议不变** | 避免悄悄扩大既有 CI 编译面；新增合并开关 `proto-extra-all = ["proto-extra","iec101","pmu"]` 仅供联调 |
| D5 | 101 **读写都做**；PMU **只读** | PMU 协议是测量流，没有点位写入语义；`cmd="write"` 返回明确错误，不做假写 |
| D6 | PMU 单位换算做成 `pmuClient` 的 `unit_scaling` 双档（`standard` = raw × unit24 × 1e-5；`none` = 原值）；**不改 simulator** | simulator 的 ANUNIT 已是 100000（×1e-5 下恒等，源码注释自证），PHUNIT 仍是 1；两者语义是否一致未取证，默认档留待 T6 用实测帧定论（§九 开放问题） |

## 二、代码事实（逐项核对，非文档转述）

### 2.1 rs-iot 框架约束（与四协议计划 C-1…C-12 一致的增量部分）

| # | 事实 | 证据 | 对本方案的约束 |
|---|---|---|---|
| C-1 | `Source::run` 在独立 task；`cmd_rx` 关闭必须 `break`，否则 `select!` 空转 | `src/plugin/traits.rs:17`；`src/plugin/instance.rs` | 两插件都是四分支 `select!`（read / cmd / token / tick） |
| C-2 | 停实例只等 3s | `src/plugin/instance.rs:312` | 101 的串口关闭、PMU 的两条 TCP 关闭都必须在 3s 内完成；不做「等对端回 FIN」的阻塞收尾 |
| C-3 | 点表地址来自 `expand_to_specs` 的 `ChildSpec.value`；模型层不解析协议 | `src/model/expand.rs:127` | 地址语法下沉到插件；101/PMU 各自解析 |
| C-4 | 写命令有回执：`declare_write_ack` + `finish_write(request_id, Result)` | `src/api/routes_command.rs`；`src/host.rs:101` | 101 必须声明并回报；PMU 不声明（直接由 API 层回 422） |
| C-5 | 写载荷两种：`{"tag","value"}` 与原生地址 | `s7_client/mod.rs:1948` | 101 建 `WriteIndex`（tag + 地址双认） |
| C-6 | `Sample.timestamp` 是 **Unix 秒（i64）** | `src/types.rs:99` | PMU 的 SOC 直接落位；FRACSEC 亚秒不进入框架时间戳（文档明示局限） |
| C-7 | `model/migrate.rs` 的 `ADDR_VALUE_APPS` 是硬编码数组 | `src/model/migrate.rs:22` | 两个新 app_code 必须登记，否则迁移后 `addr=None` |
| C-8 | e2e 严格模式：`tests/common::skip_or_fail()` 读 `RS_IOT_REQUIRE_TEST_FIXTURE` | `tests/common/mod.rs` | 101 的 PTY 工装缺失时必须能判红（CI Linux 严格、Windows 跳过） |
| C-9 | 编译面规则：插件开发/测试关闭 `history`，`--no-default-features --features "lua,<plugin>"` | 四协议计划 §2.2 | 本方案所有命令同规；以 `cargo tree` 中 chronix 计数 0 为证据 |

### 2.2 simulator 的 101 从站（对端事实）

| # | 事实 | 证据 |
|---|---|---|
| S-1 | 非平衡从站，FT1.2；固定帧 `10 C A CS 16`，可变帧 `68 L L 68 C A ASDU… CKS 16`；校验是**算术和**不是 XOR | `../simulator/src/iec101/ft12.rs` |
| S-2 | 链路地址 1 字节、公共地址 CA 1 字节、IOA **3 字节小端** | `../simulator/src/iec101/asdu101.rs` |
| S-3 | ASDU 头 5 字节 `[TI,VSQ,COT,OA,CA]` = **COT 宽 2（OA 是 COT 的第二字节）+ CA 宽 1 + IOA 宽 3**，属 IEC 60870-5-101 允许的合法宽度组合（标准允许 COT 1/2、CA 1/2、IOA 1/2/3） | `asdu101.rs:11,33,67`、README:501；互通性由 §2.5 正向证明；`iec60870` 的 `CotWidth::Two` 注释同样写明「第二字节就是 originator address」（`asdu/profile.rs:10`） |
| S-4 | 支持总召（C_IC_NA_1）：ActCon → COT=20 全点 → ActTerm，全部进 class-1 队列 | `../simulator/src/iec101/slave.rs:326` |
| S-5 | 支持对时（C_CS_NA_1）：接受则回 COT=7 并原样回显 CP56；拒绝走伪 cause | `slave.rs:305` |
| S-6 | **（S1 前的状态，现已改）**命令方向曾一律否定确认（45–64 → `7\|NEG`）、不执行写；S1 之后七类非时标命令（45–51）在 `access: read_write` 的点上执行，时标型 58–64 仍负确认 | 原态 `slave.rs:316`；现态 simulator `dc4cc5b` |
| S-7 | 只有 master 轮询才发送；从站从不主动上送 | `slave.rs` 模块注释 |

### 2.3 simulator 的 PMU 从站（对端事实）

| # | 事实 | 证据 |
|---|---|---|
| P-1 | V3；20 字节头 `SYNC(2) SIZE(2) IDCODE(8) SOC(4) FRACSEC(4)`；`SYNC=0xAA03(DATA)/0xAA23(CFG-1)/0xAA33(CFG-2)/0xAA43(CMD)`；CRC16/CCITT-XMODEM（poly 0x1021，init 0，大端尾） | `../simulator/src/pmu/codec.rs`、`crc16.rs` |
| P-2 | 双管道：管理口收 CMD/CFG，数据口 = 管理口 **+1** 推 DATA | `../simulator/src/pmu/server.rs` |
| P-3 | 命令集：OpenData `0x0002`、Close `0x0001`、GetCfg1 `0x0004`、GetCfg2 `0x0005`、Heartbeat `0x4000`、Trigger `0xA000`（`0x8000` 为 CFG-2 下载） | `server.rs:52` |
| P-4 | CFG-1 体：TIME_BASE(4) NUM_PMU(2) + STN(16) IDCODE(8) FORMAT(2) PHNMR(2) ANNMR(2) DGNMR(2) + CHNAM(16×N) + PHUNIT/ANUNIT/DIGUNIT(4×N) + FNOM(2) + PERIOD(2)；`FORMAT=0`（矩形 int16） | `../simulator/src/pmu/config.rs:79` |
| P-5 | DATA 体：STAT(2) + 相量 `(re,im)` i16×PHNMR + FREQ `(v−50)×1000` i16 + DFREQ `v×100` i16 + 模拟量 i16×ANNMR + 数字字 u16×ceil(DGNMR/16) + CRC(2) | `server.rs:209` |
| P-6 | 单位字写死三值：`PHUNIT_WORD = 0x0000_0001`、`ANUNIT_WORD = 100_000`（源码注释：低 24 位是 ×0.00001 系数，100000 在标准换算下恰为恒等）、`DIGUNIT_WORD = 0x0000_0000` | `../simulator/src/pmu/config.rs:17,18,20-24,27`（2026-12-14 重读源码；方案第一稿误记为「ANUNIT 同 =1、DIGUNIT=1」，据此作废 S2） |
| P-7 | 管理口串行接受（第二个 master 排队）；OpenData 后数据口才出流；master 断开即停流 | `server.rs` 模块注释与 `stream_task` |

### 2.4 本机探针证据（2026-12-14，已验证）

**101（socat PTY 对 + `iec60870` 0.6 主站探针）**

- `socat -d -d pty,raw,echo=0 pty,raw,echo=0` 生成的 PTY 对读写正常（`PTY_OK`）。
- simulator 以 `iec101.serial=<slave pty>`、`link_addr=1`、`ca=1` 启动；主站 9600 8E1。
- `Cs101Link::primary` 链路层直接互通：`LINK_UP station=1`，10 秒收到 **129 个 ASDU**，
  `M_SP_NA_1`/`M_ME_NC_1` 均可解析。
- 原始帧：`01 01 03 00 01 01 00 00 00` =
  `TI=1, VSQ=1, COT=3, OA=0, CA=1, IOA=01 00 00, SIQ=0`；**多出的 `00`（OA）正是
  `iec60870` 报 `unexpected octet(s)` 的原因**。把第 4 字节（OA）剥掉后，同一批帧全部解码成功。
- 反向同理：探针发出的 GI（4 字节头）被 simulator 的 `peel` 当成 `CA=IOA低字节`，bodies
  错位 → GI 未执行（10 秒内 0 个 COT=20，只有 COT=3）。

**PMU（Python 探针，tcp 127.0.0.1:24600/24601）**

- GetCfg1（`0x0004`）→ `CFG1_SYNC=AA23 SIZE=344`，`FORMAT=0 PHNMR=1 ANNMR=0 DGNMR=1`，
  通道名 `V1`、`brk`。
- OpenData（`0x0002`）后连数据口 → `DATA_SYNC=AA03 SIZE=34`，`STAT=0000`，
  相量 `(re,im)=(226,1234)`，与点表 `volt≈220`、`cv=1234` 一致。
- 由此确认：PMU 双管道、帧长回算、CRC、通道布局与 DATA 偏移全部可独立实现；
  **不需要也不存在第三方 Rust 库**。

### 2.5 S0 的证伪过程（两次探针对照，保留以免重蹈）

| | 第一次探针（结论错误） | 第二次探针（结论正确） |
|---|---|---|
| profile | `Profile::IEC101`（默认 **COT 1**、CA 1、**IOA 2**）后再 `with_ioa(Three)` | `Profile::IEC101.with_cot(Two).with_ioa(Three)`（CA 1） |
| 对 simulator 的 5 字节头 | 第 4 字节被当成 IOA 的一部分 → 每帧 `unexpected octet(s)` | 第 4 字节按 OA 解析 → **240 帧全解码，`decode_err=0`** |
| 总召 | 未跑通 → 我据此误判「simulator 头不合规」 | **跑通**：`C_IC` ActCon(7) → COT=20 ×3（sp×1、nc×2）→ ActTerm(10) |
| 自发上送 | 能收到（COT=3） | COT=3 共 233 帧 |

**根因不是对端，是我的两个擅自假设**：(1) 认定 101 只能单字节 COT；(2) 把「删掉第 4 字节
就能解码」当成缺陷证据 —— OA=0 时两种布局本就等价，那个「修复」纯属巧合。simulator 的
README 早已写明头形如 `[TI,VSQ,COT,OA,CA]`，我没有先怀疑自己的 profile。

**由此得出的真约束（进插件，不进 simulator）**：`iec60870` 的 `Profile::IEC101` 默认宽度
（COT1/CA1/IOA2）**与 simulator 不同**。插件必须把三个宽度做成配置项、显式构造 profile，
编码与解码共用同一个；否则换一家厂商设备就会静默错位。见 §4.2 与任务 T1。

**S0 的替代处置**：不改 simulator 的默认宽度（牵动既有测试与使用习惯）。若将来要让
simulator 以单字节 COT 与第三方主站对测，列为可选增强 **S3**（§五），本期不做。

## 三、库选型

### 3.1 IEC 60870-5-101：`iec60870` 0.6.0

| 项 | 事实 |
|---|---|
| 许可 / MSRV | MIT OR Apache-2.0；rust-version 1.88（本仓 1.100.1） |
| 形态 | `#![no_std]` + `alloc`，sans-IO；`Cs101Link::primary(&[LinkAddress])` 即非平衡主站 |
| API | `handle_input(bytes, now)` / `handle_timeout(now)` / `poll_output() -> Transmit|Event|Deadline` / `submit(asdu, Class, now)`；事件 `Started/Stopped/Asdu` |
| ASDU | `Asdu::new(CommonAddress, Cot, [InformationObject::new(Ioa, Element)])`；`Profile::IEC101.with_ioa(IoaWidth::Three)`；七类命令元素（`SingleCommand`/`DoubleCommand`/`StepCommand`/`Setpoint*`/`BitstringCommand`）全部带 `.select()` |
| 传输 | 任意 `AsyncRead+AsyncWrite`；官方示例即 `tokio-serial` 的 `SerialStream`（也提供 `TokioDriver`，但本方案自管循环，见 §4.2） |
| feature | 取 `default-features=false, features=["std","cs101"]`——**不引入 tokio/tls/serial（阻塞）** |

**为什么不自己写 FT1.2**：链路层要处理 FCB/FCV 翻转、应答丢失重发、链路复位、class1/class2
轮询、字符间超时；simulator 的实现是 471 行，自研等于复制一份并长期维护。库已覆盖且
sans-IO，风险低于自研。

**为什么不选 `fegrid-iec60870-*` 系列**：0.1.0、拆分多 crate、无主站非平衡链路实证；
`iec60870` 的 `cs101` 模块直接给出 primary 状态机与流式驾驶示例。

**已知缺口**：只支持**非平衡**主站；平衡模式不在本方案。

**一个反例正好说明宽度必须可配**：第三方参考实现 lib60870-C 与 `iec60870` 的互操作测试
用的是「COT 1、CA 1、IOA 2」的 4 字节头，simulator 用「COT 2、CA 1、IOA 3」的 5 字节头
（`asdu101.rs:33`）——**两者都是标准允许的组合，谁都没错**。第一稿把这种差异当成缺陷，
才立了 S0。正确处置是插件把三个宽度做成配置项（§4.2），并用 §2.5 的 golden 原始帧锁住
默认档。

### 3.1.1 依赖足迹与成熟度（2026-12-14 核查）

| 项 | 事实 | 证据 |
|---|---|---|
| 传递依赖 | **零**：取 `std,cs101` 后 `cargo tree` 只有 `iec60870 v0.6.0` 一行（`no_std` + `alloc`） | 独立清单 `cargo tree` 实测 |
| 库龄 | 首发 `0.1.0` = **2026-11-22**，当前 `0.6.0` = **2026-12-05**（约 2 周 6 个 minor） | crates.io `/api/v1/crates/iec60870/versions` |
| cs101 年龄 | `Cs101Link` 在 **0.2.0（2026-11-23）** 首次实现，约 3 周 | `CHANGELOG.md` |
| 作者 | `hupe1980`（与本仓在用的 `iec104` 0.6.0 作者 Matheus Zaniolo **不是同一人**，也不是 `tokio-modbus` 的 slowtec） | 两个 crate 的 `Cargo.toml` |
| 一致性证据（**上游发布物内可查**，路径为 iec60870 crate 源码非本仓文件） | `tests/interop_cs101.rs`：与 **lib60870-C 的 101 主站/从站**对测（平衡+非平衡，Docker 内 PTY→TCP-as-serial，pin `LIB60870_COMMIT 7a388e3…`）；`tests/support/harness/cs101.rs` 是 `ft12`/`cs101_link` **fuzz 目标的同一组判据**；`tests/cs101_simulation.rs` 1000 seed 有损/翻转位/截断/带噪确定性仿真；另有 tshark 解码 oracle | 上游发布物 `tests/` 目录实读（未随 crate 发布的 `fuzz/` 目录不在其中，故只声称「判据随测试发布」） |
| 破坏性变更频率 | 6 个版本里仅 **2 处 Breaking**（0.6.0 的 `Backoff` 字段私有化、0.5.0 的 `tls` provider），**均不在本插件用到的 cs101 API** | `CHANGELOG.md` grep 计数 |

结论：**新，但不是没测过的新**——它的 101 实现自带第三方参考实现（lib60870-C）互操作、
tshark 解码 oracle 与确定性仿真判据，这三项本仓自研不可能在合理成本内补上。
「1.0 之前 minor 可破坏 API」是**真实存在的上游规则**（CHANGELOG 前言原文），但它是否
构成我们的风险要按代码算，不能按惯例推——逐版本比对结果见 §3.1.2。

### 3.1.2 版本策略（2026-12-14 二次修订：源码对比后改了结论）

**第一稿写的是「锁 `=0.6.0`，明确反对跟最新」，那是未做源码对比的推断，现予纠正。**
把 0.2.0…0.6.0 五个发布包全部下载解包后逐层比对（`sha256`，命令见下），事实是：

| 层 | 0.2.0 → 0.6.0 差异 | 本插件是否用到 |
|---|---|---|
| `src/cs101/*`（链路状态机 + Config + Event） | **逐字节相同**（`c7455bc4…` 五个版本一致） | ✅ 核心 |
| `src/asdu/*`（`Asdu`/`Profile`/编解码） | **逐字节相同**（`73d32e49…`） | ✅ 核心 |
| `src/types/*`（七类命令元素、信息元素、`Cause`/`Cot`） | **逐字节相同**（`ab1e4679…`） | ✅ 核心 |
| `src/time.rs`（上游 iec60870 crate 的源码路径，非本仓文件） | 0.2→0.4 有改（新增 `TimeZone` 等），但**我们用的 `pub struct Instant` 整块在 0.2.0…0.6.0 逐字节相同**（规范化后 sha256 均为 `6a56dab4318a6513`，含 `from_nanos` / `ZERO`；解包五个 `.crate` 实测） | 局部 |
| `src/driver/*` | 0.6 改（macOS 断连上报、TLS provider），**本插件自管循环不用 driver** | ❌ 不用 |

`Cs101Link` 的 14 个 pub 方法、`Config` 的 10 个字段、`Event` 的 6 个变体在五个版本里
完全一致；CHANGELOG 的 2 处 Breaking 全在 `Backoff`/`tls`，一处 `⚠` wire 变更在
0.3.0 的 **station 命令 `Decision::Pending`（从站侧）**，也不在本插件路径上。
0.4/0.5/0.6 的 `wire⚠` 条目数为 **0**。

**因此版本声明跟本仓既有惯例，不另立 exact pin**：

```toml
iec60870 = { version = "0.6", default-features = false, features = ["std", "cs101"], optional = true }
```

**决定性事实：对 `0.x` crate，caret 本来就不跨 minor。** 本机实测（同一清单只改版本串）：

| 声明 | 实际解析 |
|---|---|
| `version = "0.5"`（上游已有 0.6.0） | `iec60870 v0.5.0` |
| `version = ">=0.6, <0.8"` | `iec60870 v0.6.0` |

即 `^0.6` ≡ `>=0.6.0, <0.7.0`。所以我第一稿想用 exact pin 去挡的「上游 minor 破坏 API/wire」，
**caret 已经挡住了**；`=0.6.0` 相对 `"0.6"` 只多挡掉 **patch**（`0.6.x`）——而 patch 恰是我们
想要的缺陷修复。于是 exact pin 在这里是**纯减分项**：挡住修复、放行不了任何保护。

理由（三条都是核查出来的现状，不是偏好）：

1. **本仓 registry 协议依赖一律 caret**：`iec104 = "0.6"`、`omron-fins = "0.6"`、
   `dlms-cosem-kit = "0.4"`、`plc-comm-slmp = "5.2"`、`ethercrab = "0.7.1"`；
   `=` exact pin 在 rs-iot 只用于 **path 依赖**（`chronix = "=0.11.0"`，因为它是本地
   fork、没有 registry 版本语义可言）。exact pin 的成例在 **simulator**（`evalexpr`
   因上游改 AGPL、`dlms-cosem-kit`/`plc-comm-slmp`/`omron-fins` 因两仓必须同版本才能
   对测）——那是另一种理由，不适用于此。
2. **护栏本来就有两层，exact pin 只是把第二层复制一遍**（2026-12-14 实验，
   订正本节前一稿「CI 每次按 manifest 重新求解」的错误说法）：
   同一清单先解出 `=0.5.0` 写入 lock，再把 manifest 放宽成 `>=0.5`（此时 0.6.0 可用），
   `cargo tree` **仍是 0.5.0**；只有显式 `cargo update -p iec60870` 才变 0.6.0。
   即：**入库的 `Cargo.lock` 本身就固定版本，不需要 `--locked`**（`--locked` 只是
   「lock 不满足 manifest 时报错而不是悄悄改 lock」）。因此本仓 CI（lock 已入库，
   `cargo metadata --locked` RC=0）实际跑的就是 lock 里那一个版本。
   - 第一层 = manifest `"0.6"` → 上限 `<0.7.0`，**结构性挡住 minor**。
   - 第二层 = 入库 `Cargo.lock` → 精确钉 `0.6.0`，**patch 也不漂**，升级要显式动手。
   - 想升 patch：`cargo update -p iec60870`（受控，一条命令）。
     想升 minor：改 manifest 为 `"0.7"` + 跑 §八。
   而 `=0.6.0` 是让两层做同一件事，还额外**永久堵掉** `cargo update` 这条受控升级路径。
3. **exact pin 与本仓其它 registry 依赖不一致，会给后来人错误的信号**：它看起来像在
   说「这个库不可信」，但同一文件里 `iec104`/`omron-fins`/`dlms-cosem-kit` 全是 caret，
   且它们的 lock 同样精确。要么全仓改 exact（大改动、另案），要么跟随现状（本节选择）。

**真正的 wire 风险（这条我第一稿没量化，现在补上）**：上游的 lib60870-C 互操作测试
**默认 skip——没有 Docker 就只打印一条消息**（上游 crate 的 `tests/interop_cs101.rs` 头注原文）。
也就是说**上游 wire 语义变坏不会自动被我们发现**。所以防护不放在 manifest，放在判据：

| 时机 | 动作 |
|---|---|
| 日常 | **什么都不做**：lock 已把版本钉死在 `0.6.0`，CI 与本机构建面完全一致，不会自己漂 |
| 上游出 `0.6.x` patch（含 101 缺陷修复）| `cargo update -p iec60870` 升 patch + 跑 §八（caret 与 lock 都不拦这条路，这正是不用 exact pin 的理由）|
| 需要新 API（平衡模式 / file-transfer / 缺陷修复）时 | 读上游 `CHANGELOG.md` 的 `⚠` 与 **Breaking** 条目，**只有触及 `cs101`/`asdu`/`types` 才评估**；升级后必跑 §八 全部 101 e2e（对 simulator 真进程）才算通过 |
| 建议的加固（本期一并做，成本低） | e2e 里加**帧级 golden 断言**（固定点表 → 断言收到的 ASDU 字节序列），使 wire 漂移在 CI 直接变红，而不是依赖上游的 Docker 互操作 |

**最终结论（三行，可直接执行）**

1. **现在用 0.6.0**，manifest 写 `version = "0.6"`（caret），**不写 `=0.6.0`**。
2. **升**：上游出 `0.6.x` patch → `cargo update -p iec60870` + 跑 §八，绿了就合。
3. **不自动升**：`0.7.0` 及以后（minor，1.0 前允许破坏 API/wire）→ 不主动追；
   真需要（平衡模式 / file-transfer / 上游修了影响我们的缺陷）时才改 manifest + 跑 §八。

> 依据：我们依赖的 `cs101`/`asdu`/`types` 三层在 0.2.0→0.6.0 **逐字节未变**（§3.1.2 表），
> 所以 0.6.0 没有已知缺陷要绕；patch 线只可能是修复，跟着升是净收益。
> 而 caret + 入库 lock 已经把 minor 挡在外面，exact pin 买不到任何额外安全。

### 3.2 PMU：自研 sans-I/O 编解码（零新增依赖）

- crates.io 检索（`cargo search --registry crates-io`）：
  `pmu` → 无相关；`synchrophasor` → 仅 `sttp`（IEEE 2664，不是 C37.118/GB/T 26865.2）；
  `c37.118` / `26865` → 无结果。
- 需要实现的线级子集（约 400–500 行含测试）：
  - `crc16_xmodem`（照标准，17 行）；
  - 头编解码（SYNC/SIZE/IDCODE/SOC/FRACSEC，SIZE 回算与 CRC 校验）；
  - CMD 帧构造（24B）与响应解析；
  - CFG-1 解析（通道数/名/单位字/FORMAT/FNOM/PERIOD）；
  - DATA 解析（STAT/相量/FREQ/DFREQ/模拟量/数字字），带长度一致性校验与坏帧重同步。
- **不引入** `crc` crate：单算法 17 行，避免为一个多项式加依赖。

**为什么不能直接用 simulator 里的 PMU 代码（三条都是硬事实，不是偏好）**

| # | 障碍 | 证据 |
|---|---|---|
| 1 | **simulator 是 bin-only crate，没有库目标**：无 `src/lib.rs`、`Cargo.toml` 无 `[lib]`，只有 `src/main.rs` → **无法被任何 crate `use`** | `ls simulator/src/lib.rs` 不存在；`grep '\[lib\]'` 无命中 |
| 2 | **协议代码方向相反**：simulator 是**子站（从端）**，只有 `build_cfg`/`encode_data_frame`（编码）与 `parse_cmd`/`parse_cfg2`（解 CMD/CFG-2）。主站需要的 **CFG-1 解码**与 **DATA 帧解码**在 simulator 里**根本不存在** | `../simulator/src/pmu/codec.rs`、`config.rs:79`、`server.rs:209` |
| 3 | **可见性 + 仓库边界**：`pmu` 及其子模块是 `pub(crate)`；且 rs-iot 与 simulator 是**两个独立 git 仓库**，本仓对 lux/chronix-fork 才用 path 依赖，对 simulator 从**不**建立编译期依赖——e2e 一直是 `spawn_simulator()` 起**独立子进程**（`SIMULATOR_BIN` 或 `../simulator/target/release/simulator`） | `../simulator/src/pmu/mod.rs:15`；`tests/common/mod.rs:296` |
| 4 | **许可与治理**：simulator 的 PMU 是 clean-room 自标准实现的**从站参考代码**，抽成共享库需引入第三个仓库 + 库化改造 + 双仓同步义务；为 ~400 行 codec 付这个成本不划算 | `../simulator/src/pmu/mod.rs` 模块注释与 `docs/decisions.md` 裁决 |

> 结论：**不是「复用 simulator」与「自研」二选一**——simulator 是测试对端（黑盒子站），
> 插件是主站客户端；两者只共享**线级事实**（§2.3 的 P-1…P-7 + §2.4 探针帧）。
> 若将来要共享，正确做法是把 codec 抽成独立 crate 并由**两个仓库同时依赖**，
> 本期明确不做（会增加第三个仓库与发布义务，收益只有去重 ~400 行）。

**对称说明：为什么 101 不自研、PMU 却自研**（两者相反的结论来自同一个判据）

| | 101 | PMU |
|---|---|---|
| 生态库 | 有，且发布物内自带 lib60870-C 互操作 + tshark oracle + 确定性仿真判据 | **无**（cargo search 四组关键词全空） |
| 我们要的一端 | 库直接提供非平衡**主站**链路状态机 | 只有「自己按标准实现主站解码」一条路 |
| 自研成本 | 复刻 FCB/FCV/重发/复位/字符超时 + 自建等价一致性测试（simulator 侧 471 行 + 计划文档） | ~400–500 行确定性编解码 + CRC + 帧长校验，探针已给出可断言的 golden |
| 判据 | **有成熟库就买，没有就按标准自研**——自研的是标准实现，不是复制 simulator |

## 四、插件设计

### 4.1 共用骨架（两插件一致）

```
run(ctx, inst, tx, cmd_rx, token):
  1. expand_to_specs → 逐 ChildSpec 解析协议地址（坏点 warn+跳过，不 panic）
  2. 建 WriteIndex（仅 101）与通道映射（仅 PMU）
  3. 建连接（101: 串口；PMU: mgmt TCP）
  4. select! { 读/收 → 解析并投递, cmd_rx → 写/控制, token → 收尾, tick → 重连/心跳 }
  5. StatTracker 记 read/write/error/reconnect
```

投递策略：解析回调/读循环**不 `await` hub**；用有界队列（容量 256）+ 独立投递 task
`send().await`。队列满时按 `try_send` 丢弃并计数（与 `iec104Client` 的 L-1 处理一致）。

### 4.2 `iec101Client`

**配置（`app_config` JSON）**

| 键 | 默认 | 说明 |
|---|---|---|
| `serial` | 必填 | 串口路径（`/dev/ttyUSB0`、`COM3`）；也接受 `tcp://host:port` 走终端服务器 |
| `baud` / `data_bits` / `parity` / `stop_bits` | 9600 / 8 / even / 1 | FT1.2 惯例；parity 默认 even |
| `link_addr` | 1 | FT1.2 链路地址 |
| `link_addr_width` | 1 | 1 或 2 字节（`AddressWidth`） |
| `ca` | 1 | ASDU 公共地址（u8） |
| `cot_width` | **2** | 1 或 2；**2 = 带 OA 字节**（simulator 用 2）。⚠ `Profile::IEC101` 默认是 1，必须显式设置 —— §2.5 的误诊正是漏了这一项 |
| `ca_width` | 1 | 1 或 2 |
| `ioa_width` | 3 | 1 / 2 / 3；simulator 用 3。三者共同决定 profile，编解码必须共用同一个 |
| `response_timeout_ms` / `retries` | 500 / 3 | 链路重发 |
| `poll_interval_ms` / `reset_interval_s` / `char_timeout_ms` | 100 / 5 / 300 | 链路节奏 |
| `gi_on_start` / `gi_interval_secs` | true / 0 | 建链后总召；0=只做一次 |
| `select_before_operate` | false | 写命令是否先 select 再 execute |
| `reconnect_secs` | 2 | 串口错误后的重开间隔 |

**点表地址**：`iec101:{ca}:{ioa}:{type}`（前缀可省），`type ∈ sp/dp/st/bo/na/nb/nc`，
与 `iec104Client` **完全同语法**，便于同一份模型在 104/101 间切换。

**主循环**（自管 `Protocol`，不用 `TokioDriver`）：

```rust
let mut link = Cs101Link::primary(&[LinkAddress(cfg.link_addr)], cs101_cfg)?;
let t0 = std::time::Instant::now();
let now = || Instant::from_nanos(t0.elapsed().as_nanos() as u64);
loop {
    link.handle_timeout(now());
    while let Some(out) = link.poll_output() { /* Transmit→串口写; Event→解析 */ }
    select! {
        _ = token.cancelled() => break,
        msg = cmd_rx.recv() => { /* 写命令 → link.submit(...) */ }
        r = port.read(&mut buf) => { link.handle_input(&buf[..n], now()); }
    }
}
```

> **传输形态的硬事实（2026-12-14 核源码）**：`iec60870` 的 `tokio` feature 只提供 **104** 的
> `AsyncClient`/`AsyncServer`（上游 `tokio_station.rs` 只引 `Cs104Link`；101 侧只有阻塞
> `BlockingDriver` 与 `SerialTransport`）。所以**不要为了省事开 `tokio` feature 去找 101 异步客户端**——
> 101 就是在 tokio task 里自管 `handle_timeout` + `poll_output` + 非阻塞读（上面这段骨架；
> §2.4 的 240 帧探针就是此形态）。

**事件处理**：
- `Started` → 可选 GI：`Asdu::new(CommonAddress(ca), Cot::ACTIVATION, [Interrogation::STATION])`，
  `profile_of(cfg)`（= `Profile::IEC101.with_cot(cfg.cot_width).with_ca(cfg.ca_width).with_ioa(cfg.ioa_width)`）编码，`submit(..., Class::One, now())`；
- `Asdu` → 按 `(CA, IOA, TI)` 查点；质量位 IV=1 → `SampleValue::Null`；命令确认（COT=7/
  9/10，含 P/N）→ 完成写回执；
- `Stopped` → 记数、按 `reset_interval` 等库自动复位；不主动重开串口（除非 IO 错误）。

**写命令**：七类（45–51）→ `SingleCommand/DoubleCommand/StepCommand/Setpoint*/BitstringCommand`
构造；`select_before_operate` 时先 `.select()` 发一帧、等正向 ActCon，再发 execute。
负向确认 → 422；超时 → 504。写后**不主动回读**（101 的读回依赖 GI/自发，不能假定对端立即上送），
由下一次自发/轮询自然刷新。

**停机**：`token` → 停止读循环 → `link.close()` → drop 串口 → 投递 task join（总预算 <2s）。

### 4.3 `pmuClient`

**配置**

| 键 | 默认 | 说明 |
|---|---|---|
| `endpoint` | 必填 | 管理口 `host:port`；数据口默认 `port+1` |
| `data_port` | 0 | 0=用 `port+1`；显式端口优先 |
| `idcode` | 空 | 非空则校验 CFG-1 的 IDCODE，不匹配拒绝会话 |
| `heartbeat_secs` | 0 | >0 时周期发 `0x4000` |
| `reconnect_secs` | 2 | 任一管道断开后的重连间隔 |
| `unit_scaling` | 暂 `none`，默认档由 T6 用实测帧定 | `standard` = raw × unit24 × 1e-5；`none` = raw 原值。默认档不在设计期拍：simulator 的 ANUNIT=100000（standard 下恒等）与 PHUNIT=1（standard 下缩 1e5）语义并不一致，见 P-6 与 §九 |

**点表地址**（通道名来自 CFG-1，大小写敏感）：

| 地址 | 取值 |
|---|---|
| `pmu:freq` / `pmu:dfreq` | `50 + raw/1000` Hz；`raw/100` Hz/s |
| `pmu:phasor:<NAME>:re` / `:im` | i16 × unit 换算 |
| `pmu:analog:<NAME>` | i16 × unit 换算 |
| `pmu:digital:<NAME>` | 数字字中该通道的 bit（bool） |

**会话状态机**：

```
connect mgmt → GET_CFG1 → 校验 FORMAT=0 / 通道名与点表一致 / idcode
  → OPEN_DATA → connect data port → 读 DATA 循环
  → 任一管道错 → Close(0x0001)（尽力）→ 断开 → reconnect_secs 后重来
```

- CFG-1 是**启动闸门**：点表里出现 CFG 中不存在的通道名 → 该点启动期 warn 跳过（不阻断
  其他点）；`FORMAT != 0`（非矩形 int16）→ 整个会话拒绝并报错（不猜测极坐标/浮点布局）。
- 每帧 DATA：校验 SIZE/CRC/SYNC → 长度必须等于
  `20+2+4·PHNMR+2+2+2·ANNMR+2·ceil(DGNMR/16)+2`；不等则丢弃并计数，继续找下一个 `0xAA03`。
- 一个 DATA 帧投递**一个 Sample**，包含全部已映射通道；`timestamp = SOC`；STAT 触发位
  0x0800 不作为点位（只记 debug 日志）。
- 写：`cmd="write"` → 明确返回「PMU 为测量流协议，不支持点位写入」；
  `trigger`/`rate` 控制不在本期（避免把控制面混进采集面）。

### 4.4 feature、注册与迁移

```toml
iec101 = ["dep:iec60870"]
pmu = []
proto-extra-all = ["proto-extra", "iec101", "pmu"]
```

- 两者都不进 `default`；关闭时 `find_source` 优雅降级（`source plugin not found`）。
- `model/migrate.rs` 的 `ADDR_VALUE_APPS` 增加 `"iec101Client"`、`"pmuClient"`。
- `/api/v1/plugins` 自动列出（`inventory`），无需改路由。

## 五、simulator 配套改动（先于插件 e2e：S1 已完成；S0、S2 已撤销，S3 可选）

| 任务 | 改动 | 验收 |
|---|---|---|
| ~~S0~~ | **撤销（二次修订）**：5 字节头是合法的双字节 COT 配置，不需要改；由插件的 `cot_width / ca_width / ioa_width` 三配置承接（§4.2、T1） | §2.5 探针已证明互通：240 帧 0 错 + 总召完整 |
| **S1** ✅ **已完成**（simulator `dc4cc5b`，2026-12-14） | 101 命令执行对齐 104：七类命令（45–51）× `access: read_write` × SBO；`Control::monitor_ti` 与 `apply_control`/`CommandOutcome` 已提为 104/101 共享的应用层判据 | 已验证：simulator 单测 373 passed、23 个测试二进制全绿、0 失败；`iec101_control_direction_executes_commands` 线级 e2e 真跑（正向 ActCon + 后续总召读回生效值；只读/未映射/类型不匹配/DCS 未定义 → 负确认且值不变；SBO select 不写值、execute 补 ACTTERM） |
| ~~S2~~ | **撤销（2026-12-14 三次修订）**：前提是错的——`ANUNIT_WORD` **已经是 `100_000`**，源码注释写明「低 24 位 ×0.00001 系数，100000 即恒等」；`DIGUNIT_WORD = 0`。照原计划去改会把一个已经正确的值改错 | 不再改动 simulator；PMU 换算语义只在 `pmuClient` 侧用 `unit_scaling` 双档处理（§4.3） |
| **S3（可选，本期不做）** | 给 101 加 `cot_width`（1 或 2，默认 2 保持现状），使 simulator 能以单字节 COT 与第三方主站对测 | 仅在真要接第三方 101 主站时启用；默认行为与既有测试不变 |

> 结论：**simulator 侧本期已无待办**。S1 是为写路径补的功能（已完成）；~~S0~~、~~S2~~
> 两项都是我对协议的误判（分别见 §2.5 与 P-6），撤销而非修代码。PMU 的单位换算语义
> 只在 `pmuClient` 侧用 `unit_scaling` 双档承担；PHUNIT 在标准下的确切含义仍未取证，
> 属 pmuClient 的开放问题（§九），不靠猜、也不改 simulator 现值。

## 六、测试策略（TDD + simulator 端到端）

### 6.1 e2e 工装

| 协议 | 工装 | 说明 |
|---|---|---|
| 101 | Linux `socat` PTY 对（已验证） | 启动 `socat -d -d pty,raw,echo=0 pty,raw,echo=0`，从 stderr 抓 `PTY is /dev/pts/N`：每端 1 行、共 2 行（实测）；slave 侧写进临时 simulator 配置，master 侧给插件。CI ubuntu job `apt-get install -y socat`；Windows 无 com0com → `skip_or_fail()` 跳过 |
| PMU | 本机回环 TCP | 测试先绑 `127.0.0.1:0` 取空闲端口再释放，simulator 用该端口起管理口（数据口 +1）；无外部依赖 |

**101 工装的三条硬约束（本机踩坑实录，写代码前照此实现）**

1. **每个用例自己新建一对 PTY，结束即 kill。** PTY 号会被内核回收，跨用例或跨轮
   复用已失效的号，症状是对端永远不起、恰好卡满就绪超时（实测 5.01s 报
   `never answered`，一度被我误判成测试 flaky）。
2. **`socat -d -d` 的 stderr 每端恰好 1 行 `PTY is /dev/pts/N`（实测 `grep -c` = 2）**，
   按行取即可；且 `socat` 在两端都关闭后立即退出，脚本里跨轮复用同一 pid 必踩坑。
   simulator 侧 `integration_iec101` 已按此拆成三对独立串口（主链路 / 缓存 / 控制）。
3. **对端二进制必须由 simulator 当前 HEAD 构建。** rs-iot e2e 默认取
   `../simulator/target/release/simulator`，它可能是旧产物（2026-12-14 实测仍是 12-13 13:02
   的构建，**不含 S1 命令执行**）。跑 101 写 e2e 前先
   `cd ../simulator && cargo build -j 2 --release`；helper 在写探测拿不到正向 ActCon 时
   必须报「simulator 过旧（S1 之前），请先 cargo build --release」，而不是把它当插件缺陷。

### 6.2 用例矩阵（每格至少一条断言）

**101**

| 场景 | 断言 |
|---|---|
| 建链 | `Started`；`rtdata:<devid>` 在 GI 后出现全部点 |
| GI 基线 | COT=20 的 sp/na/nb/nc 值等于 simulator 配置；ActTerm 后无残留 |
| 自发上送 | 改 simulator 点（REST `PUT /value`）→ 2s 内新值进 rtdata |
| 写正向 | C_SC 写 bool → ActCon 正向 + 生效值可被下一次自发/GI 读回 |
| 写负向 | 写只读点 / 未映射 IOA → `7|NEG` → REST 422 |
| SBO | `select_before_operate=true`：两帧、select 不生效、execute 生效 |
| 对时 | C_CS_NA_1 → COT=7；错 CP56 → 否定 |
| 断链 | 杀掉 socat 再起 → 重新建链 + 重新 GI，`reconnect` 计数增加 |
| 坏帧 | 注入错 CKS/长度不一致 → 丢帧不崩，后续帧继续 |
| 停机 | token 取消 → <2s 退出，串口释放 |
| **帧级 golden（§3.1.2 的加固）** | 固定 3 点表 → 断言收到的每条 ASDU **字节序列**（TI/VSQ/COT/CA/IOA/元素）与 golden 相等；对端换版或本侧编码改动导致 wire 漂移时直接判红 |

**PMU**

| 场景 | 断言 |
|---|---|
| CFG 闸门 | 正常 CFG → 会话建立；通道名不存在 → 该点跳过；`FORMAT!=0` → 会话拒绝 |
| 数据流 | 一个 Sample 内 freq≈50、相量 re/im、模拟量、digital bit 与 simulator 点表一致 |
| 单位换算 | `standard` 下 unit=100000 恒等；`none` 下原值；两种都有单测 |
| 坏帧 | 篡改 CRC/SIZE → 丢帧并重同步，下一帧继续 |
| 重连 | 断数据口 → 重连 mgmt → 重新 OpenData；断 mgmt → 全量重建 |
| 时间戳 | Sample.timestamp = DATA 头 SOC（允许 ±1s 边界） |
| 停机 | token 取消 → 两条 TCP 关闭 <2s |

### 6.3 非功能

- **不阻塞 worker**：扩 `tests/plugin_nonblocking_probe.rs`，断言两插件运行 500ms 内
  tokio worker 无 >100ms 的阻塞（与 EtherCAT/四协议同一探针）。
- **速率**：PMU 100 fps × 8 通道 30s 长跑，`samples_out` 与帧数守恒、无内存增长；
  101 以 `push_ms=50` 压测 30s，无丢点（除对端队列溢出，需计数）。
- **编译面**：`cargo tree -e features` 中 chronix 计数 0；两 feature 单独可编译。

## 七、任务清单（每个任务先写失败测试）

**执行状态（2026-12-14）**：T0a、T0–T8 全部完成；逐项交付与验证见 §十一。

| # | 任务 | 红测（预期失败输出） | 验收 |
|---|---|---|---|
| ~~S0~~ | **撤销**（§2.5 证伪：双字节 COT 合法且已互通） | — | 判据移交 T1 的三宽度配置 + golden 帧 |
| ~~S1~~ ✅ **已完成** | simulator 101 命令执行 + SBO（simulator `dc4cc5b`） | 当时红测：6 例恒回 `71`(=`7|NEG`) | 已验证：simulator 373 单测 + 23 二进制全绿；101 线级 e2e 真跑（执行/拒绝/SBO/回读） |
| ~~S2~~ | **撤销**：前提错——`ANUNIT_WORD` 已是 `100_000`（P-6） | — | 不改 simulator；换算语义归 T6 的 `unit_scaling` + golden |
| T0a | **e2e 对端前置**：过期二进制守卫 + 101 写探测能力自检（§6.1 硬约束 3）；固化「e2e 前先 `cd ../simulator && cargo build -j 2 --release`」 | 用 12-13 的旧二进制（不含 S1）跑写探测 → 必须报「对端过旧」；没有守卫时会把负确认误导成插件缺陷 | 旧二进制 → 明确 skip/fail + 重建命令；重建后写探测拿到正向 ActCon |
| T0 | 脚手架：feature、`ADDR_VALUE_APPS`、`proto-extra-all`；e2e helper（PTY/端口）**按 §6.1 三条硬约束实现**（每用例新建一对、结束 kill、解析 `-d -d` 的 2 行 `PTY is`） | `ADDR_VALUE_APPS` 内嵌用例失败；feature 不存在导致编译失败；helper 连续 3 轮新建若复用旧号即红 | `cargo check` 两档通过；迁移用例绿；helper 自测连续 3 轮拿到不同 `/dev/pts/N` 且 socat 逐轮存活 |
| T1 | 101 配置/地址解析（纯函数），含 **`profile_of(cot_width, ca_width, ioa_width)`** | 地址表驱动用例全红；**默认档断言 COT2/CA1/IOA3**（漏了就和 simulator 差一字节） | 解析/默认/边界单测绿；默认 profile 能解 §2.5 的 golden 原始帧 `01 01 03 00 01 01 00 00 00` |
| T2 | 101 读到 rtdata + GI（simulator e2e） | e2e 无样本 | GI 全点、自发上送、坏值 Null 绿 |
| T3 | 101 写命令 + 回执 + SBO（e2e） | 写路径 422/无回执 | 正向/负向/SBO 绿 |
| T4 | 101 对时、断链重连、停机（e2e） | 重连计数 0；停机 >2s | 三场景绿 |
| T4b | 101 帧级 golden 断言（§3.1.2 加固项） | 先以「故意篡改一个元素字节」的写法让它红 | golden 稳定通过；篡改必红 |
| T5 | PMU codec（CRC/头/CMD/CFG/DATA） | golden 向量全红 | 单测绿（含篡改/截断） |
| T6 | PMU 会话读 e2e（CFG→OpenData→DATA） | rtdata 无数据 | 全通道映射 + 时间戳绿 |
| T7 | PMU 坏帧重同步 + 重连 + 停机（e2e） | 坏帧后无后续样本 | 三场景绿 |
| T8 | 非阻塞探针 + justfile/CI/文档收尾 | 探针失败（若阻塞） | `just check` 相关档绿；CI 绿 |

## 八、验收标准（可执行）

```bash
# 对端前置：e2e 默认 spawn ../simulator/target/release/simulator；过期二进制会让 101 写 e2e 假红
( cd ../simulator && cargo build -j 2 --release && cargo test -j 2 )

# 编译面（关闭 chronix）
cargo check -j 2 --no-default-features --features "lua,iec101"
cargo check -j 2 --no-default-features --features "lua,pmu"
cargo tree -j 2 --no-default-features --features "lua,iec101" -e features | grep -c chronix   # 期望 0

# 单测 + e2e（101 需 socat）
cargo test -j 2 --no-default-features --features "lua,iec101" --lib
cargo test -j 2 --no-default-features --features "lua,iec101" --test iec101_client_sim_e2e -- --test-threads=1
cargo test -j 2 --no-default-features --features "lua,pmu" --lib
cargo test -j 2 --no-default-features --features "lua,pmu" --test pmu_client_sim_e2e -- --test-threads=1

# 不阻塞 worker
cargo test -j 2 --no-default-features --features "lua,iec101,pmu" --test plugin_nonblocking_probe
```

- 全部通过 + CI 10/10；`check_docs` 通过。
- e2e 必须对 **simulator 真进程**，不允许手写 mock server（沿用 2026-12-12 修订）。
- 对端二进制必须由 simulator **当前 HEAD** 构建（本轮为 `dc4cc5b`，含 S1）；或用 `SIMULATOR_BIN` 指向新构建。simulator 侧回归基线：`cargo test -j 2` 全绿（本轮实测 373 单测 / 23 个测试二进制）。

## 九、风险与未覆盖

| 风险 | 影响 | 处置 |
|---|---|---|
| `iec60870` 库龄约 3 周、上游声明 1.0 前 minor 可破坏 API；其 lib60870-C 互操作测试**无 Docker 即 skip**，wire 回归不会由上游自动兜住 | 未来某次 `cargo update` 或版本范围放宽后引入 wire/行为变化；上游停更需接手 | 跟本仓惯例 caret `0.6` + **入库 `Cargo.lock` 提供复现性**（§3.1.2）；升级必须读 `⚠`/Breaking 且重跑 §八；**e2e 增加帧级 golden 断言**把 wire 漂移变成 CI 红灯；退路是自研 FT1.2（simulator 有 clean-room 从站作线级对照，但需自建互操作测试） |
| 101 平衡模式 / 2 字节链路地址 | 部分老设备不可接 | 本期只做非平衡；`link_addr_width` 已留 2 字节；平衡模式列为后续 |
| `Profile::IEC101` 默认宽度与目标设备不一致（COT1/CA1/IOA2 vs simulator 的 COT2/CA1/IOA3） | 字节错位、静默解错值 | 三宽度全部显式配置、默认对齐 simulator；T1 用 §2.5 的 golden 原始帧断言默认档 |
| 101 真实设备对 GI/命令的 Qu/SBO 语义差异 | 现场行为不同 | `select_before_operate` 可配；e2e 覆盖两种；真机未验（明示） |
| PMU 厂商方言（V2、极坐标、不同 unit 语义） | 部分表不兼容 | `FORMAT!=0` 直接拒绝；`unit_scaling` 双档；V2 不支持（明示） |
| PMU 单位字语义：simulator 的 ANUNIT=100000（standard 下恒等）与 PHUNIT=1（standard 下缩 1e5）不自洽；GB/T 26865.2 的 PHUNIT 确切语义仍无可靠条文依据 | 相量通道按 `standard` 会整体缩 1e5，与 simulator DATA 中的原值（220 等）不符 | **T6 实测定档**：默认取 `none`（与对端实况一致）；`standard` 保留为配置项（unit=100000 恒等、unit=1 缩 1e5）。接第三方 PMU 时按其 CFG-1 单位字实测配置，不靠猜 |
| PMU 100 fps 高负载 | hub 背压/丢帧 | 有界队列 + 计数；30s 长跑验收 |
| Windows 无 PTY | 101 e2e 不能跑 | CI Linux 严格、Windows 跳过；本机 Linux 已实证 |
| simulator 的 `integration_security`（OPC UA 加密端点，端口 5511）在全量套件里偶发 `port 5511 never came up` | 与本协议工作无关，但会让「跑全量」偶发红，容易被误算成新增 e2e 的回归 | **已观测 1 次**（2026-12-14，S1 提交 `dc4cc5b` 后的第 1 轮全量）；定向复现未成功：父提交 `c0a798c` 全量 3/3 绿、HEAD 全量 9/10 绿，`iec101`+`security` 紧邻对跑两版各 4/4 绿，`security` 单跑 5/5 绿。机制上 cargo 串行跑测试二进制（日志中 iec101 结束在第 423 行、security 起于第 534 行），新增第三个 simulator 不与之重叠且 ChildGuard 无泄漏；该用例的 `wait_port` 是 100×100 ms 固定窗口，对机器负载敏感。**处置**：不并入本方案改动，T2/T3 计时判据不依赖它；若再次出现，按既有 flaky 流程隔离并放宽该窗口，不靠重跑掩盖 |
| PMU 无点位写 | 与「读写覆盖」目标不符 | 协议事实如此；文档明示，不造假写 |

## 十、决策记录

| 编号 | 决策 | 备注 |
|---|---|---|
| D1 | 101 用 `iec60870` 0.6（cs101 primary） | 备选：自研 FT1.2（维护成本高）；`fegrid-*`（0.1.0，无主站实证） |
| D2 | PMU 自研 codec | 生态无库（cargo search 证据） |
| D3 | simulator 前置**只需 S1**（已完成 `dc4cc5b`）；~~S0~~、~~S2~~ 均撤销（D9、D10） | S1：命令方向当时无执行路径，写 e2e 无对端；S0/S2 都是我的误判，不动 simulator |
| D4 | feature 独立 + `proto-extra-all` | 不改 `proto-extra` 的四协议语义 |
| D5 | 101 读写、PMU 只读 | PMU 无写语义 |
| D6 | PMU 换算用 `unit_scaling` 双档，**默认档不在设计期定**（暂 `none`，T6 实测后定） | simulator 不改（S2 撤销）；PHUNIT=1 与 ANUNIT=100000 语义不一致，取证前定档等于重犯 S2 |
| D7 | `iec60870` 用 caret `version = "0.6"`（**不**用 exact pin）：patch **跟升**、minor **不自动跟**；复现性由入库 `Cargo.lock` 保证，wire 漂移由帧级 golden 断言兜住 | 2026-12-14 二次修订：0.2.0→0.6.0 的 `cs101`/`asdu`/`types` 三层源码逐字节相同，「库新」对本插件不构成风险；exact pin 与本仓 registry 依赖惯例相反（§3.1.2） |
| D9 | **撤销 S0**：simulator 的 101 双字节 COT 头合法，改为插件侧 COT/CA/IOA 三宽度可配 | 2026-12-14 第二次探针证伪第一稿（§2.5）。教训：「删一字节即可解码」不能证明对端有缺陷 —— OA=0 时两种布局本就等价；定论要用「合法 profile 端到端跑通总召」这类判据 |
| D10 | **撤销 S2**：simulator 的 `ANUNIT_WORD` 已是 `100_000`、`DIGUNIT_WORD = 0`，第一稿记成「都是 1」 | 2026-12-14 开工前重读 `pmu/config.rs:17-27` 证伪。教训同 S0：**动对端前先读源码，别信自己的笔记**；照原文执行会把正确值改错 |
| D8 | 版本策略的第一稿（「锁 `=0.6.0`、明确反对跟最新」）**作废并留痕** | 该结论当时未做源码对比，属推断；纠正过程与数据保留在本节，避免后人重蹈同一处未经检验的判断 |

## 十一、实施结果（2026-12-14）

| 任务 | 交付 | 验证（本机实测） |
|---|---|---|
| T0a | `tests/common/mod.rs` 的 `simulator_stale_reason()` / `require_fresh_simulator()`；simulator release 按 HEAD 重建 | 12-13 的旧二进制被守卫识别为过期；重建后 101 e2e 9/9 |
| T0 | `Cargo.toml` 的 `iec101`/`pmu`/`proto-extra-all`；`ADDR_VALUE_APPS` 登记；`tests/common` 的 PTY 对（每用例新建、结束 kill、解析 2 行 `PTY is`） | `cargo check` 两档；`feature_gate_e2e` 新增 101/PMU 降级用例；PTY helper 连续多轮 e2e 不重号 |
| T1 | `iec101_client/points.rs`（地址/profile）、`mod.rs`（配置解析） | 单测：默认 COT2/CA1/IOA3；§2.5 golden 帧 `01 01 03 00 01 01 00 00 00` 解码 |
| T2 | 101 读路径 + 总召/自发 | `iec101_gi_and_spontaneous_to_rtdata` |
| T3 | 101 写命令 + 回执 + SBO | `iec101_write_positive_and_readback` / `..._negative_confirmation_yields_err` / `..._sbo_select_then_execute...`（含 ACTTERM 不得作陈旧确认的回归） |
| T4 | 对时（`cmd="clock_sync"`）、断链重连、停机 | `..._clock_sync_gets_positive_echo` / `..._reconnects_after_link_loss` / `..._shutdown_finishes_within_two_seconds` |
| T4b | 帧级 golden（ActCon → COT20×3 → ActTerm 逐字节） | `..._golden_asdu_bytes_for_gi`；篡改一个元素字节后 golden 必失配 |
| T5 | `pmu_client/codec.rs`（CRC/头/CMD/CFG-1/DATA/流式取帧） | 单测：CRC-16/XMODEM 公开校验值 0x31C3、CFG/DATA roundtrip、坏 CRC 后重同步 |
| T6 | PMU 会话读（CFG 闸门 → OpenData → DATA） | `pmu_cfg_and_data_stream_map_every_channel` / `..._skips_unknown_channel...` |
| T7 | 坏帧重同步、重建、停机 | `..._bad_frame_resyncs...`（透明中继翻转一帧）/ `..._reconnects_after_substation_restart` / `..._shutdown...` |
| T8 | 非阻塞探针、§6.3 速率档（101 `push_ms=50` 30s；PMU 100fps×8 通道 30s）、`just check-southbound-extra`、CI 步骤、README/指南/本方案回写 | 探针心跳最大间隔 101≈51.5ms、PMU≈51.8ms（阈值 200ms）；长跑 samples_out 与帧数守恒、错误计数 0、RSS 增长 < 128 MiB；`just check` 全绿 |

**实现期发现的、已用测试锁住的行为细节（四个）**

1. **ACTTERM 不是执行确认**：simulator 对 execute-after-select 先回 ActCon 再回 ActTerm；若把 ActTerm 当确认，下一条写会提前成功。101 的写状态机忽略 ACTTERM，SBO e2e 用连续两次写做回归。
2. **M_ME_NC_1 的线上长度含 QDS**：short float 4B + QDS 1B；首版 golden 漏了 QDS（测试变红后修正），golden 现在锁住 9 字节 sp 帧与 13 字节 nc 帧。
3. **PMU 的 `standard` 换算先除后乘**：`raw × (unit24 / 100000)`，使 unit=100000 恰为恒等（避免 `×1e-5` 的浮点尾差）。
4. **§6.3 的 101 压测判据**：simulator 的 class-1 队列溢出计数不在其 REST/日志的可断言面内；测试以插件侧 `decode_errors` / `unknown_updates` / `unconfirmed` / `link_stopped` 全 0 + 样本持续产出为判据，不声称"零丢点"这一不可观测事实。

**验收命令**（本节全部在本机执行过）：`just check-southbound-extra`、`just check-protocols`、`just test`、`just lint`、`just docs`、`just layers`、`just check`。

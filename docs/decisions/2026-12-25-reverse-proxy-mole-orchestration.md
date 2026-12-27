# ADR：内嵌反向代理走独立程序 + rs-iot 编排（server = mole）

> **状态**：accepted（2026-12-25 定方向：反代 = 外部程序，rs-iot 编排；server 复用已有 mole 部署。待评审后分期实施，当前不动代码）
> **日期**：2026-12-25
> **实施**：未实施（本文定边界与编排契约；实现走后续分期）
> **代码**：拟新增 rs-iot 侧「反代 netop 编排」域（`src/netop/` 或并入 `src/plugin/builtin/` 的 host-kind 外部进程模型）+ 前端管理面；mole client 为外部二进制，不改其仓库
> **测试**：待补（清单见 §7）
> **遗留**：全部（编排契约、进程监督、配置下发、状态采集、前端面、部署与安全前置）
> **任务前缀**：RPX
> **关联**：mole 仓库（工作路径 `networking/mole/`）的 `AGENTS.md`（server 部署与线上现状）与 `mole/client/CLAUDE.md`（client 内置 API 与隧道数据流）；[外部插件 bridge](../reference/external-plugin-protocol.md)（编排风格对照）；[网关技术选型](2026-08-12-gateway-tech-selection.md)

## 0. 结论（TL;DR）

**把"通过公网子域名访问内网 rs-iot 的 admin WEB"做成一个 rs-iot 的**一等可选功能**，
但实现为**独立外部程序（mole client）**，rs-iot 只做**编排**（拉取/起停/配置下发/状态采集/前端面）。**
理由：反代 client 必须与中心 server 的**私有协议**配对，编进 rs-iot 会把 rs-iot 钉死在某家
server 实现/版本上；而独立进程给到崩溃隔离、最小攻击面、跨语言解耦（mole 是 Go，本就编不进 Rust）。

**中心 server 复用已在 `px` 部署的 mole server**（`*.px.metme.top` 泛域名 + admin WEB
`https://models.px.metme.top`），不新造 server。同机的 vnt2s（`https://vnts2.px.metme.top`）
是**独立的 VPN 组网能力**，与本反代功能**无关**，不并入本 ADR（见 §5 边界）。

## 1. 背景与现状（代码/部署事实）

**需求**：分布在全球的 rs-iot 网关绝大多数在 NAT/蜂窝后（无公网 IP）。客户要通过**中心平台的
子域名**访问自己名下网关的 admin WEB，而无需给每台网关配公网 IP/端口映射。

**已有能力（mole，本机 `networking/mole/`）**：

- 一个 Go monorepo：`server`（网关+控制+API+管理后台+MQTT+STUN）+ `client`（内网 agent）
  + `shared`（双端协议单源）。client 有 CLI / 桌面 / 管理端三形态。
- **server 已在 `px` 生产运行**（supervisord 程序 `moleagent-serv`，端口 网关 `:9980` /
  控制 `:9981` / API `:9983` / MQTT `:1883`+`:1882`；配置 `configs/server.yaml`：
  `gateway.hyphen_routing: true`，即泛域名为 **`<mappingName>-<clientId>.<domain>`**）。
- **HTTP 隧道就是"按域名反向代理"**：`core.Tunnel{Type:"http", Domain, Target}`；server 网关
  按 `Host` 匹配（泛域名 hyphen 解析 / 精确域名）→ 经节点 smux 会话 `OpenStream` 转发到 client 的
  本地 `Target`。这就是需求原语。
- **client 内置 HTTP 服务 + 统一 REST API**（`/api/tunnels` CRUD、`/api/status`、
  `/api/version`、`/api/check-update`、`/api/self-update`；vpn-manager 类还有 `start/stop/logs/peers/routes/chart/stream`）
  ——**这正是 rs-iot 编排的天然接口**。
- **隧道配置权威源在 server**（`redka + SQLite`），client 只持内存快照：server `tunnel_push`
  下发、client `tunnel_update` 回报。rs-iot 编排朝 server 写即可，client 自动跟随。
- client 有**自更新**（更新源 `fs.px.metme.top/app/molec/latest.json`），部署形态是单二进制。

**关键事实（决定技术方案）**：

1. 反代 client 与 server 之间是**私有协议**（smux + JSON 控制命令 + Challenge-Response 认证），
   非标准、非稳定承诺。→ 编进 rs-iot = 长期跟随该协议。
2. mole client 是 **Go**；rs-iot 是 **Rust**。→ 代码嵌入不现实。
3. 子域名分配是 **server 侧**逻辑（泛域名 hyphen 解析 `<mappingName>-<clientId>`），
   client 只声明隧道名与域名。→ "自动子域名映射"由 server 掌控，rs-iot 侧只需生成规范化的
   `mappingName`/`clientId` 并落隧道。
4. rs-iot 已有**外部进程/host 抽象**（`host_kind=external` + bridge 协议 + `CtlRegistry`），
   但那是**数据面插件**（进程经 bridge 回传采集样本）。反代 client **不是数据面**——
   它自己起 HTTP 服务、自己与 server 通信，rs-iot 只需管理其**生命周期与配置**。两者抽象相近但**契约不同**，故本 ADR 不直接复用 bridge，而是新增"受管外部进程"编排域。

## 2. 决策

### D1 反代 client = 独立外部程序，不编入 rs-iot 二进制

- rs-iot **不**内嵌反代协议、**不** fork/改写 mole client。
- 该程序随 rs-iot 分发（同款部署包/安装器），由 rs-iot **进程级监督**（拉起/重启/退出联动）。
- 判定依据：协议私有（D1 事实 1）+ 跨语言（事实 2）+ 崩溃隔离/最小攻击面收益 > 进程编排成本。

### D2 编排接口 = rs-iot 新增「netop（网络运维）域」，以 mole client 内置 REST 为受控面

- rs-iot 侧新增编排模块（拟 `src/netop/`，与 `plugin/`、`model/` 平级；是否进 `plugin/`
  见 §6 待定项 T0），职责：
  1. **进程监督**：spawn/监测/重启 mole client（`host_kind`-style 受管外部进程）；
  2. **配置下发**：读/写 client 内置 REST（`/api/tunnels`）或经 server API 下发隧道；
  3. **状态采集**：轮询 `/api/status`、`/api/version`、隧道运行态，并入 rs-iot 的可观测面
     （`/sysstatus`、`/metrics`、日志环）；
  4. **前端面**：rs-iot 管理 UI 增「远程访问」页（开关、子域名、连接状态、流量）。
- rs-iot **不**代理 admin 流量本身——反代数据流是 mole client ↔ server ↔ 浏览器，
  与 rs-iot 的 REST/SSE 数据面**互不相干**（rs-iot 只提供被暴露的 `Target`：本机 `127.0.0.1:20000`）。

### D3 隧道配置权威源 = mole server；rs-iot 写 server、读回客户端状态

- 不在 rs-iot 内维护"第二份隧道配置真相"。rs-iot 编排**朝 server 持久化层/API 写**隧道
  （`<clientId>=本机节点ID`、`<mappingName>=rs-iot-admin`、`domain`、`target=127.0.0.1:20000`），
  由 server `tunnel_push` 下发 client；client 状态经 `/api/status` 回读展示。
- 具体写路径（server 管理 API vs server REST 直写隧道表 vs 仅 client 内置 API + `tunnel_update`）
  见 §6 T1——**这是本 ADR 最需要评审确认的点**。

### D4 子域名 = server 泛域名规则派生，rs-iot 负责生成规范化标识

- 采用 server 现有 `hyphen_routing`：`<mappingName>-<clientId>.px.metme.top`。
- rs-iot 生成：`clientId` = 网关稳定 ID（复用 rs-iot `hwid`，同款"同型号会撞号"风险见 §8 R2）；
  `mappingName` = 固定 `rsiot`（或 `admin`）。最终子域名由 rs-iot 展示、用户可复制。
- **不新增子域名分配协议**——用 server 既有泛域名能力，零 server 改动。

### D5 可选 + 默认关：无 mole 配置/无网络时 rs-iot 行为零变化

- 反代功能**默认关闭**；未配置 → 不 spawn client、不注册隧道、admin 页不出该菜单。
- 关闭态下 rs-iot 与今日逐字节一致（同 `device-model-platform` D1 的独立性哲学）。

### D6 安全前置为"开工条件"，不是"收尾项"

暴露的是 **admin WEB**（比数据面敏感）。本功能上线**必须**先满足（见 §5 安全边界）：
TLS、强凭据、中心侧访问控制（mole server 的 RBAC + 隧道 auth）、可选 IP 白名单。
未满足前**只暴露只读看板**或**不暴露**。

## 3. 与 vnt2 的边界（重要澄清）

- **反代（本 ADR）** 与 **VPN 组网（vnt2）** 是两个**独立无关**的功能面：
  - 反代：把**单个 HTTP 服务**经中心 server 的**公网子域名**暴露（浏览器 → server → client → 本地 20000）。
  - vnt2：把多台网关与客户电脑**组成私有局域网**（L3，设备间互访）——不提供公网子域名。
- 二者**不互相依赖**，可各自独立启用。
- vnt2 若也要纳入 rs-iot 编排，**另立 ADR**（`vnt2_web` 已有本地 REST API，编排模式与本文
  类似）。本 ADR 不覆盖 vnt2。
- 澄清用户原始表述中易混点：**mole / orbien 才是"子域名反代"那一层**；vnt2 不是。

## 4. 备选方案与否决理由

| 方案 | 评价 |
|---|---|
| **A（采纳）** 独立 mole client + rs-iot 编排，server 复用 px 现网 | 协议解耦、跨语言可行、复用已有 server/泛域名，增量最小 |
| B 把反代逻辑编进 rs-iot 二进制 | 否决：把 rs-iot 钉死某家 server 私有协议；Go 也无法编入 Rust |
| C 自研反代 client（复刻 mole 协议） | 否决：重复造协议客户端 + 长期跟 server 协议同步，无收益 |
| D 用 orbien 替换 server+client | 否决（本轮）：orbien 无"自动子域名映射"，需改 server+client 代码，工作量最大；且要自建 server / 迁域名 |

## 5. 安全边界（开工条件）

- **凭据**：admin 页当前默认 `admin/admin`（本机是开发/测试环境，见 `iot-git/AGENTS.md`）。
  公网暴露前必须改强口令 / 换机制，并确认 rs-iot `jwt_secret` 非弱默认。
- **TLS**：server 侧 `httpsGwPort` + 通配证书（`*.px.metme.top` 已有 virsual host 可复用）。
- **访问控制**：mole server 的 RBAC + 接入 Token；隧道可配 basic auth；可选按源 IP 限。
- **最小暴露面**：只暴露必要路径；admin 登录/写操作的可审计；考虑仅暴露只读看板。
- **凭据不入库/不入日志**：node token、jwt 等按既有"不提交密钥"红线处理。

## 6. 待评审确认点（T0，落地前必须定）

- **T1 隧道写路径**：rs-iot →（server 管理 API / server 隧道直写 / client 内置 API + `tunnel_update`）
  选哪条？影响是否需要 server 侧改动与鉴权模型。
- **T2 编排模块归属**：`src/netop/` 独立域，还是纳入 `plugin/` 的 host-kind 外部进程模型？
  （分层门禁 `scripts/check_layers.py` 会校验依赖方向。）
- **T3 进程监督责任**：rs-iot 自建 supervise，还是**交给 warden/systemd**（rs-iot 只写配置+监控）？
  现场若已有 systemd，重复监督会打架。
- **T4 clientId 来源**：`hwid`（同型号撞号）vs 设备注册 id vs 随机持久 id。
- **T5 多租户**：一个中心 server 服务多客户时，子域名/隧道如何归属（复用 mole 的 `OwnerUserID`）。

## 7. 验收（拟）

- 未配置 → rs-iot 行为零变化（`/sysstatus`、启动日志、路由表逐项不变）。
- 配置后 → rs-iot 能 spawn mole client、在某子域名下打开本机 admin 页；关掉 → 隧道撤销、
  client 退出、子域名不可达。
- 状态面：rs-iot 可读 client `/api/status`、隧道连接态、流量，并展示。
- 安全：TLS + 非默认凭据 + RBAC 生效；弱凭据/无 TLS 时功能拒绝上线。
- 门禁：`cargo test --lib`、`clippy --all-features -D warnings`、`just check`、
  （前端面）`vitest`。

## 8. 风险与开放问题

- **R1 协议漂移**：mole server↔client 私有协议演进可能破坏编排假设。缓解：编排只依赖
  client **稳定 REST 面**（`/api/tunnels`/`status`），不碰内部协议；client 自更新纳入观测。
- **R2 clientId 撞号**：`hwid` 同型号 CPU 会撞（rs-iot 既有事实）。→ 默认用部署期显式指定的
  唯一 id（对齐 rs-iot `config.hwid` 部署约束）。
- **R3 中心 server 单点**：server 在 px；多客户/多地域时需评估冗余与就近接入（超出本 ADR）。
- **R4 暴露面安全**：见 §5；未满足前不开工。
- **R5 与现有 `iot.gxai.site`/1Panel 反代的关系**：若网关**有公网**，1Panel 泛域名反代即可，
  根本不需要 mole。→ D1 触发条件应写清"仅当网关无公网/NAT 后"。

## 9. 分期（拟，评审后细化）

| 期 | 内容 | 依赖 |
|---|---|---|
| P0 | 编排域骨架 + 进程监督 + client `/api/status` 采集 + 前端「远程访问」只读页 | T2/T3 |
| P1 | 隧道下发（D3 选定写路径）+ 子域名生成（D4）+ 一键开/关 | T1/T4/T5 |
| P2 | 安全硬化（TLS/RBAC/凭据）+ 现场验收 + 文档（ops） | §5 |
| P3（另立） | vnt2 组网编排（独立 ADR） | — |

# 反向代理（mole 编排）分期实施计划（P0–P3）

> **状态**：partially-implemented（P0 R0.1–R0.6 + P1 R1.1–R1.4 + T3 受管进程/auto_start + R1.6 真实联调 + P2 的 R2.1/R2.3 已落地；R0.7/R1.5 前端、R2.5 现场验收待/blocked）
> **日期**：2026-12-25
> **实施**：2026-12-26 完成 P0 只读（R0.1 `[networking]` 配置默认关；R0.2 `src/netop/` 域骨架 + 状态聚合；R0.3 client REST 回读；R0.4 server REST 只读；R0.5 REST 面**并入 V2B-11 集成注册表** `GET /api/v1/integrations[/{id}[/view/tunnels]]`，未另开 `/netop/status`；R0.6 `sysstatus.netop` 配置态摘要）；同日按 T1–T5 推荐裁决完成 P1 R1.1–R1.4（`ServerApi` 写路径：`POST /api/v1/tunnels` / `DELETE …/{name}`，同名隧道幂等复用；`netop::subdomain` 前缀 `<mapping>-<clientId>`；`netop::lifecycle` enable/disable/restart_tunnel；`PUT /integrations/{id}/config` 写 lux `integration_config` 覆盖层 + `server_token` 入 `db/secrets`，进程不重启；`enable` 强制 https/loopback + token 门禁；动作可用性动态计算；审计日志）。随后完成 **T3 自管兜底**（按 `networking/mole/mole/client` 源码核对启动契约：`moleagent-client -config <json>`，配置字段 `server_addr/token/node_id/transport/tls/http_port`；`src/netop/managed.rs` 生成 0600 client 配置、拉起并监督子进程、1→30s 退避重启、独立进程组整组回收、stdout/stderr 脱敏入日志环；**委托优先**——managed 下探测到外部 client 则跳过拉起）与 **auto_start**（`src/lib.rs` 启动后按生效配置后台 enable，失败 5→60s 退避重试，停机取消）。同时把 `client_id` 收敛为 mole 节点 ID（8 位小写字母数字、首字符字母）、`mapping_name` 收敛为隧道名（无 `-`/`.`），并按 mole server 源码对齐 API 契约（`{code,msg,data}` 解包、`W-Access-Key` + Bearer 双鉴权、`delete` 必带 `node_id`）。**T3 三轮深度审查修复（2026-12-26）**：退避在启动成功后不再清零（实测 1→2→4→…→30s）；配置指纹纳入 `client_binary`；日志**先脱敏再按 UTF-8 字符边界截断**并保留退出前日志收尾窗口；`ws://`/`wss://` 仅写主机时转 `host[:port]` 走 client 默认 `/ws`（源码确认带 scheme 会原样拨号不追加路径）；`managed` 陈旧状态不再污染 delegated/disabled 聚合且 `status_for`/`is_supervising` 校验监督任务存活；`auto_start` 遇手动 `disable` 取消重试并回滚在途 enable；`PUT config` 生效配置不再满足受管启用条件（关闭 / 切回 delegated / 清空必要令牌）即停止受管 client 并清 0600 配置；`enable` 对已存在但被禁用的同名 http 隧道保留既有字段重新启用、校验 type 不一致并告警 `client_synced=false`；`enable`/`restart_client` 先解析 server API 凭据再动进程；`security_gates` 与生效 `client_id`（含 hwid 回退）同口径；`auth_failed` 优先于受管降级；停机序先收敛反代暴露面。**`restart_tunnel` 裁决（2026-12-26）**：mole client `handleTunnelAction` 仅实现 vpn-manager/ser2mq/ser2tcp/ser2udp，HTTP 隧道走 `action=restart` 会被拒绝，故改为**重放隧道配置**（`POST /api/v1/tunnels` upsert，保留既有 domain/listen_port/para/rate_limit，`type=http`/`target`/`enabled=true`，由 server 重新推送 client 并刷新运行态）；移除未再使用的 `ServerApi::tunnel_action`。**client 离线读持久化隧道（2026-12-26）**：新增 `ServerApi::persisted_node`（`GET /api/v1/nodes/persisted`）；`probe` 在本机节点不在在线列表时并入持久化隧道（`state:"offline"`、`mine:true`），面板与 `disable`/`restart_tunnel` 动作可用性据此计算；`disable` 在 DELETE 404 后回退读持久层，隧道仍在持久层（节点离线或持久层/运行态分叉）则停止受管 client 并返回 409，不谎报已撤销；`restart_tunnel` 在线列表缺失时读持久层并尝试 upsert，离线被 server 拒（404）映射为 409 可行动提示；老版本 server 无持久层端点时 404 退化为仅在线视图。**R1.6 真实联调（2026-12-26）**：本机以 `networking/mole` 源码构建 server/client（Go 1.27）+ rs-iot debug 二进制端到端——server 起动（`MA_ADMIN_PASS`/`MA_NODE_TOKEN`）→ client 注册（Challenge-Response）→ 探针双 ok `running` → `enable` 建隧道（`created:true`）→ **网关反代闭环**（`curl -H "Host: rsiot-nodee2e1.example" :19980/apitest` → HTTP 200，网关→client→rs-iot 全链）→ `/view/tunnels` 投影 → `restart_tunnel`（`client_synced:true`）→ `disable` 撤销（同 Host 复打 → HTTP 502 暴露面收敛）→ enable 幂等复用。联调核实：**`mat_*` 用户级 access token 只用于节点接入认证，REST API 只认 JWT/全局 AccessKey**（server `auth.authenticate` 无 access-token 通道）——现有 `server_token`（JWT 或全局 AccessKey）/`node_token`（节点接入）双字段口径正确。**P2（2026-12-26）**：R2.1 弱凭据拒绝（`lifecycle::reject_weak_tokens`：字面 token <16 字符或命中公开弱值名单 → enable 409；`secret:<ref>` 引用不做字面检查；保存配置仍允许弱值——草稿语义、启用强制；单测 `gates_reject_weak_literal_tokens`）；R2.3 ops 文档（`docs/ops/mole-reverse-proxy.md`，含双 token 语义/门禁/故障处置/联调记录）；R2.2 复核（secrets 只写不回显 + `sysstatus`/`GET /config`/`GET /{id}` 均 `***` 或 `*_configured`，既有实现即满足）；R2.4 复核（`/integrations` 契约已在 rest-api.md §4.22——R2.4 原「/api/v1/netop/*」路径按 R0.5 裁决并入集成注册表，无独立表项需补）；R2.5 现场验收 blocked（需公网 mole server）
> **代码**：`src/netop/mod.rs`、`src/netop/client_rest.rs`、`src/netop/server_api.rs`、`src/netop/config.rs`、`src/netop/subdomain.rs`、`src/netop/lifecycle.rs`、`src/netop/managed.rs`、`src/netop/managed/imp.rs`、`src/integration/mod.rs`、`src/integration/mole.rs`、`src/api/routes_integration.rs`、`src/api/routes_sys.rs`、`src/lib.rs`、`src/config.rs`、`config.example.toml`；不改 mole 仓库
> **测试**：P0——`src/netop/` 内单测（client_id 回退 / 聚合状态矩阵 / disabled 不探测 / 版本与列表解析 / `{code,msg,data}` 解包 / 节点匹配）；`tests/integration_e2e.rs`（mock mole client/server：running、disabled 零出网、401 auth_failed、offline、404、token 脱敏）；`tests/api_flow.rs`（`sysstatus.netop` 缺省关）。**P1 写路径与 T3 进程监督按用户裁决暂不补自动化用例**（R1.6 真实 mole e2e 待单独做）；T3 以真实 `rs-iot` 进程 + 替身 `moleagent-client` 做人工冒烟：受管拉起 → 0600 配置 → 内置 REST 可达 → 停机整组回收（含包装脚本派生的孙进程）。**三轮审查后复验（2026-12-26）**：fmt / check_docs / check_layers / clippy 四档全过；`cargo test --lib` 942 passed / 0 failed / 9 ignored，`integration_e2e` 4 passed，`api_flow` 8 passed；替身冒烟复核跨 4096 边界的 token 完整脱敏后按字符边界截断（无 panic、无半截 token）、崩溃退避实测 1→2→4s、退出前最后一行日志保留、SIGTERM 后无残留进程且 0600 配置已删除
> **遗留**：R0.7 / R1.5 前端 v2 集成页（随 v2 排期）；R2.5 现场验收（公网子域名真机打开 admin——需公网 mole server 部署，**blocked**：R1.6 本机联调已覆盖编排闭环）；`lua-http` 缺席时探针 `unavailable`、动作 501、受管进程不可用（`NetopState.managed` 恒 None）。其它已知限制：SIGKILL 父进程不触发进程组回收（Unix 未设 PDEATHSIG）；自然退出/崩溃重启不主动杀残留孙进程组（停机与取消路径整组回收）；Windows 无 0600/ACL 等价权限位；server 当前不开放离线节点的隧道写接口——`disable`/`restart_tunnel` 离线时能读到持久化隧道并给出明确 409（无法在离线时删除/重放持久化隧道），待 server 支持离线持久层写或 client 上线后再操作
> **任务前缀**：RPX（沿用 [反代 ADR](../decisions/2026-12-25-reverse-proxy-mole-orchestration.md)）
> **关联**：[反代 ADR](../decisions/2026-12-25-reverse-proxy-mole-orchestration.md)（D1–D6、§5 安全边界、§6 T0 待定点、§9 分期）、[外部插件 bridge](../reference/external-plugin-protocol.md)（受管外部进程的风格对照）、[前端设计标准](2026-12-24-frontend-design-system.md)（§6.5「外部集成 → mole 卡片」的视觉/组件基线）
> **前端入口（2026-12-26）**：按 [前端设计标准 §6.5](2026-12-24-frontend-design-system.md) 收敛到「系统 / 外部集成 → mole 反代客户端」集成卡片 / 详情抽屉（原「远程访问」页）；本计划的后端任务与验收不变。

**Goal:** 让 rs-iot 在「独立可用、默认关、无配置零变化」的前提下，把「经公网子域名访问本机 admin WEB」做成一个一等可选功能：rs-iot 只做**编排**（受管外部进程 + 隧道下发 + 状态采集 + 前端面），反代数据流由独立程序 mole client ↔ 中心 mole server 承载，rs-iot 二进制不承载反代协议。

**Architecture:** rs-iot 新增 `src/netop/` 编排域（进程监督 + mole client 内置 REST 受控面 + server 隧道写路径 + 状态采集），REST 面 `src/api/routes_netop.rs`（拟新增）薄委托；前端在「系统 / 外部集成」中加入 mole 集成卡片（原「远程访问」页）。隧道配置权威源在 mole server，rs-iot 写 server、读回 client 运行态。关闭态与今日逐字节一致。

**Tech Stack:** 既有栈（axum 0.8 / tokio / reqwest（经 `lua-http` 已引入）/ serde_json / Vue3 + vitest），零新增 Rust 依赖；外部二进制 mole client 随部署包分发。

---

## 一、结论先行（裁决表）

本表对 ADR §6 的五个待定项（T1–T5）给出**推荐裁决**，作为本计划的执行前提；被 §六 标为「待确认」的项，开工前须由评审拍板。

| # | 裁决 | 依据 |
|---|---|---|
| **T1** | 隧道写路径走 **mole server REST API**（`POST /api/v1/tunnels` 等，`tunnels` 资源 RBAC），凭据用 server 长期 **access token**（`/api/v1/me/access-tokens`）或 JWT；rs-iot 不直写 server 数据库，也不用 client 内置 API 造 authoritative 状态 | 隧道权威源在 server（ADR D3）；server 已有 `tunnels/{read,write,delete,admin}` 权限面与 access-token 机制，零 server 改动；client 内置 API 无鉴权、仅本机，作为**回读**面更合适 |
| **T2** | 新增 **`src/netop/` 独立域**（与 `plugin/`、`model/`、`history/` 平级），不进 `plugin/builtin/` 的 host-kind 外部进程模型 | 反代是**控制面编排**，不是数据面插件；`plugin/` 契约是「采集样本经 bridge 回传」，二者契约不同（ADR 事实 4）。分层门禁 `scripts/check_layers.py` 要求 `plugin` 无回边，混入会污染方向 |
| **T3** | **委托优先、自管兜底**：若现场已有 systemd/warden 管理 mole client，rs-iot 只做「配置下发 + 状态采集 + 健康上报」，不重复 supervise；仅当探测到未受管时才由 rs-iot 用受管子进程拉起并做轻量重启 | 避免双重监督打架（ADR T3 风险）；rs-iot 现有 `std::process::Command` 仅用于 Windows 服务安装，无长期监督先例，自建监督收益 < 与宿主重复的成本 |
| **T4** | `clientId` 取**部署期显式配置**（拟新增 `[networking].client_id`，缺省回退 `config.hwid`），不直接用硬件 hwid 作默认唯一 id | `hwid = sha256(CPU brand + ARCH)`（`src/hwid.rs`）同型号 CPU 会撞号（ADR R2；`src/config.rs:119` 已注明该风险并支持覆盖） |
| **T5** | v0 **单租户**：一个 rs-iot 网关绑定一个 server 账号（= mole 的 `OwnerUserID`），不做多租户 UI；归属沿用 server 的 owner 过滤 | 多租户是中心平台议题，超出边缘编排范围（ADR R3）；先跑通单网关闭环 |

**分期目标（对齐 ADR §9）**：P0 只读可见（编排骨架 + 状态采集 + 前端只读页）→ P1 可写可控（隧道下发 + 子域名 + 一键开关）→ P2 安全硬化 + 现场验收 + ops → P3（另立 ADR）vnt2 组网，不在本文。

---

## 二、事实与约束（代码/部署事实）

以下事实为计划前提；引 `file:line` 的已核实，其余标「推断」。

| # | 事实 | 证据 | 对本计划的约束 |
|---|---|---|---|
| C-1 | mole server API 走 JWT + RBAC（`Register(method,pattern,handler,resource,action)` → `RequirePermission`），并有 `RegisterStrict`（拒 AccessKey 旁路）与 `RegisterPublic/Auth` | mole server `internal/api/router.go`（文字引用，跨仓） | T1 写路径经 RBAC；rs-iot 需持有效凭据 |
| C-2 | server 提供 `POST /api/v1/auth/login`（public）、`refresh/logout/me`（auth），以及 `/api/v1/me/access-tokens` 的 CRUD | mole server `cmd/moleagent-serv/main.go` 注册段（文字引用） | rs-iot 可用**长期 access token** 免每次登录；token 按「不提交密钥」红线处理 |
| C-3 | 隧道 CRUD：`GET/POST /api/v1/tunnels`、`DELETE /api/v1/tunnels/`、`POST /api/v1/tunnels/`（Action：start/stop/restart）、`PATCH /api/v1/tunnels/rate-limit`；另 `GET /api/v1/tunnels/stats`、`/usage` | 同上 | 下发/撤销/重启/流量**均有现成端点**，无需 server 改动 |
| C-4 | 节点面：`GET/POST/PUT/DELETE /api/v1/nodes`、`POST /api/v1/nodes/`（Restart，`nodes/admin`） | 同上 | rs-iot 可查/建本机节点，拿到 `node_id` 与 `clientId` 对应关系 |
| C-5 | `POST /api/v1/tunnels` body：`{name,type,target,domain?,listen_port?,enabled?,node_id,original_node_id?,para?,rate_limit?}`；`http/https/tcp/udp` 必填 `target`；非 admin 只能操作自己 `OwnerUserID` 的节点 | mole server `internal/api/tunnel_handler.go`（文字引用） | 隧道形态确定：`type=http`、`target=127.0.0.1:20000`、`node_id=<本机>`、`domain` 按 hyphen 规则 |
| C-6 | 泛域名规则 = `<mappingName>-<clientId>.<domain>`（server `gateway.hyphen_routing: true`），server 已在 px 生产运行 | ADR §1（已核实部署） | 子域名由 server 派生；rs-iot 只生成规范化 `mappingName`/`clientId`（ADR D4） |
| C-7 | mole client 内置 REST（默认 `127.0.0.1:59870`，**无鉴权、仅本机**）：`/api/tunnels` CRUD、`/api/status`、`/api/version`、`/api/check-update`、`/api/self-update` | mole client `builtin/server.go`（文字引用） | 客户端**回读面**（状态/版本/隧道运行态）；不作为 authoritative 写入面（T1） |
| C-8 | 隧道配置权威源在 server（redka+SQLite），client 只持内存快照：server `tunnel_push` 下发、client `tunnel_update` 回报 | mole 仓库（文字引用，ADR §1） | rs-iot 写 server 后，client 自动跟随；无需 rs-iot 直接命令 client |
| C-9 | rs-iot 已有受管外部进程**风格先例**：`host_kind=External` 的 sidecar 客户端（准入校验、bridge 数据面）；但出站 HTTP 栈已有 reqwest（经 `lua-http`） | `src/plugin/builtin/sidecar_client/mod.rs:410`；`src/hwid.rs`；`src/config.rs:119` | netop 可复用 reqwest 调 server/client REST；**不复用 bridge 数据面契约**（契约不同） |
| C-10 | rs-iot 无长期外部进程监督先例：`std::process::Command` 仅用于 Windows 服务安装（`src/service/mod.rs`） | `grep -rn "Command::new" src/`（仅命中服务与 ethercat spike） | T3 自管兜底需**新建**子进程监督原语，属新增面积，成本计入 P0 |
| C-11 | 分层依赖门禁：生产段模块图必须无环，且 `api` 不得引用 `plugin::lua_core` 内部、`plugin` 不得依赖 `history` 等 | `scripts/check_layers.py` | netop 的依赖方向须先定：netop 只依赖 `config`/`types`，`api` 经 `routes_netop` 调 netop 的**公开面** |
| C-12 | `sysstatus`/`metrics`/日志环是既有可观测面 | `src/api/routes_sys.rs:56` | netop 状态并入 `sysstatus`（反代开关/连接态/隧道名）与日志环，不新造观测端点（除非必要） |
| C-13 | 前端设计标准 v1 已定（深蓝令牌、Console/Runtime 两变体、v2 信息架构含脚本商店/平台同步/告警页/外部集成） | `docs/designs/2026-12-24-frontend-design-system.md` | mole 集成卡片 / 详情按该标准 §6.5 的集成壳层出，不另立视觉 |

**跨仓边界**：本计划只定义 rs-iot 侧实现与验收。mole server/client 的既有 API、泛域名规则、隧道语义以 mole 仓库为准；若实现中需要 server 改动，改走 mole 仓库自身的评审。

---

## 三、分期任务

编号 `R<期>.<序>`。每期给出「任务 → 文件 → 改动 → 预期失败测试」；「预期失败测试」是 TDD 起点，先红后绿。

### P0 — 编排骨架 + 状态采集 + 只读前端页（零外部副作用）

**目标**：rs-iot 能识别「反代是否配置」、能到达 mole client/server 并**只读**展示状态；不 spawn 进程、不写隧道。关闭态零行为变化。

| 任务 | 文件 | 改动 | 预期失败测试 |
|---|---|---|---|
| R0.1 | `src/config.rs` | 新增 `[networking]` 配置段：`enabled`（默认 false）、`server_url`、`client_id`（缺省回退 `hwid`）、`server_token`（敏感，走 secrets）、`mapping_name`（默认 `rsiot`）、`client_rest`（默认 `127.0.0.1:59870`）、`target`（默认 `127.0.0.1:20000`） | 缺省 `enabled=false`、序列化不含新键（存量 toml 逐字节兼容）；显式配置可解析 |
| R0.2 | `src/netop/mod.rs`（拟新增） | 域骨架 + 依赖方向（只依赖 `config`/`types`）；定义 `NetopState`（配置态/进程态/隧道态）与错误类型 | 分层门禁 `python3 scripts/check_layers.py` 无环、无越层 |
| R0.3 | `src/netop/client_rest.rs`（拟新增） | 只读探测 mole client 内置 REST：`GET /api/status`、`/api/version`；未启用/不可达时返回「未配置/离线」而非错误 | 不可达 → 状态 `offline`（不 panic、不重试风暴） |
| R0.4 | `src/netop/server_api.rs`（拟新增） | 只读探测 mole server：`GET /api/v1/nodes`、`GET /api/v1/tunnels`（带 token）；解析本机节点与隧道运行态 | 401 → 状态 `auth_failed`；200 → 映射到 `NetopState` |
| R0.5 | `src/api/routes_netop.rs` + `src/api/mod.rs`（拟新增） | `GET /api/v1/netop/status`（只读，聚合 R0.3/R0.4）；鉴权复用既有 JWT/Access-Key | 未注册 → 404；`enabled=false` → 返回「未启用」 |
| R0.6 | `src/api/routes_sys.rs` | `sysstatus` 增 `netop` 子对象（enabled/进程态/隧道名/连接态），缺省为「未启用」 | 关闭态 `sysstatus` 与今日逐字段一致（除新增 `netop` 键） |
| R0.7 | `frontend/src/views/`（系统 / 外部集成 → mole 卡片）+ 路由/导航 | 只读：开关（禁用态）、server/client 连接状态、隧道名/子域名（只读）、版本；按设计标准 §6.5 集成壳层出 | vitest：关闭态显示「未启用」；组件级测试 |

验证：`cargo test -j 2 --lib netop::` + `cargo test -j 2 --test netop_status_e2e`（REST 只读）+ `python3 scripts/check_layers.py` + `cd frontend && npm run test -- --run` + `just check`。

### P1 — 隧道下发 + 子域名生成 + 一键开/关（依赖 T1/T4/T5）

**目标**：rs-iot 能创建/撤销 `type=http` 隧道，生成规范子域名，一键开关；关掉后隧道撤销、子域名不可达。

| 任务 | 文件 | 改动 | 预期失败测试 |
|---|---|---|---|
| R1.1 | `src/netop/server_api.rs`（拟新增） | 写路径：`POST /api/v1/tunnels`（创建）、`DELETE /api/v1/tunnels/{name}`（撤销）、`POST /api/v1/tunnels/{name}/action`（start/stop/restart）；idempotent（已存在同名隧道 → 复用/更新，不重复建） | 重复 create → 不产生第二条；撤销幂等 |
| R1.2 | `src/netop/subdomain.rs`（拟新增） | 生成 `mappingName`（默认 `rsiot`）+ `clientId`（T4 来源），拼 `http://<mappingName>-<clientId>.<domain>`；校验字符集（host 合法） | 非法 `client_id` → 拒绝并给可读错误 |
| R1.3 | `src/netop/lifecycle.rs`（拟新增） | 开/关编排：开启 = 确保 node 存在 → 建隧道 → 读回状态；关闭 = 撤销隧道（保 node）。按 T3 决定是否 spawn | 开→关→再开，状态自洽；关闭后 `GET /netop/status` 报「已关闭」 |
| R1.4 | `src/api/routes_netop.rs`（拟新增） | `POST /api/v1/netop/enable`、`POST /api/v1/netop/disable`、`POST /api/v1/netop/restart`（薄委托 lifecycle） | 未配置 `server_url` → 409/400 带可读原因 |
| R1.5 | `frontend/src/views/`（外部集成 → mole 详情） | 一键开/关按钮 + 子域名展示 + 复制按钮 + 连接态刷新；操作反馈（成功/失败原因） | vitest：开→状态变更；失败 → 显示原因 |
| R1.6 | `tests/netop_tunnel_e2e.rs`（拟新增） | 对**真实 mole server**（px）或本地 mock 的端到端：enable → 隧道存在 → 子域名可达 → disable → 隧道消失 | 逐条断言状态码与隧道列表 |

验证：`cargo test -j 2 --test netop_tunnel_e2e` + 前端构建 + `just check`。**本任务受 §5 安全边界门禁**：未满足安全前置前，R1 只允许在测试环境跑，不上公网。

### P2 — 安全硬化 + 现场验收 + ops 文档（依赖 §5）

| 任务 | 文件 | 改动 | 预期失败测试 |
|---|---|---|---|
| R2.1 | `src/netop/lifecycle.rs`（拟新增） + 配置 | 安全门禁：弱凭据（`admin/admin`）/无 TLS/无 token 时**拒绝 enable** 并给明确错误 | 弱凭据 → enable 返回错误码，不建隧道 |
| R2.2 | `src/config.rs` + `src/db/secrets.rs` | `server_token` 入 secrets（加密、不入日志、不入 `sysstatus` 明文） | 日志/sysstatus 无 token 明文 |
| R2.3 | `docs/ops/`（新增反代运维文档） | 部署手册：mole client 部署/更新源、server 侧配置、故障处置、关闭回滚 | `python3 scripts/check_docs.py` 通过 |
| R2.4 | `docs/reference/rest-api.md` | `/api/v1/netop/*` 契约入权威 REST 表 | `just docs` |
| R2.5 | 现场验收 | 真实网关（NAT 后）enable → 公网子域名打开 admin → disable → 不可达；记录证据 | 人工 + 截图/日志 |

验证：`just check` + 现场验收记录。

### P3（另立 ADR）

vnt2 组网编排，独立 ADR，不在本文范围（ADR §3）。

---

## 四、依赖与排序

- **P0 无外部依赖**，可独立合并（关闭态零变化）。
- **P1 依赖 T1/T4/T5 拍板**（§一 已给推荐）；R1.6 需要一个可达的 mole server（px 已有）或本地 mock。
- **P2 依赖 §5 安全边界**；R2.1 是 P1 上公网的**前置**。
- 全程受分层门禁（C-11）、文档门禁（`check_docs.py`）、既有 Rust/前端门禁约束。

## 五、验收（对齐 ADR §7）

- **零变化**：未配置 → `sysstatus`（除新增 `netop` 键）、启动日志、路由表逐项不变；不 spawn、不联网。
- **闭环**：配置后 enable → 子域名打开本机 admin 页；disable → 隧道撤销、子域名不可达。
- **状态面**：`GET /api/v1/netop/status` + `sysstatus.netop` 能读 client 版本/隧道运行态/流量。
- **安全**：TLS + 非默认凭据 + token 生效；弱凭据/无 TLS 时 enable 被拒。
- **门禁**：`cargo test -j 2 --lib`、`cargo clippy --all-features -- -D warnings`、`just check`、`python3 scripts/check_layers.py`、`python3 scripts/check_docs.py`、`cd frontend && npm run test -- --run`。

## 六、待评审确认点

| 项 | 状态 | 需评审拍板 |
|---|---|---|
| T1 写路径 | 本文推荐 server REST API + access token | 是否接受；若选 client 内置 API，需接受「client 无鉴权、本机」前提 |
| T2 模块归属 | 本文推荐 `src/netop/` 独立域 | 是否接受；若并入 `plugin/`，需评估分层门禁回边 |
| T3 监督责任 | 本文推荐委托优先、自管兜底 | 现场部署形态（systemd/warden 是否已管 mole client） |
| T4 clientId | 本文推荐部署期显式配置 | 配置键命名（`[networking].client_id`）与缺省回退策略 |
| T5 多租户 | 本文推荐 v0 单租户 | 是否需要早期保留多租户扩展位 |

## 七、风险

- **R1 协议/端点漂移**：server API 演进可能破坏编排。缓解：只依赖稳定 REST 面（`/tunnels`、`/nodes`、`/auth`），不碰内部协议；client 自更新纳入观测（C-7 `check-update`）。
- **R2 clientId 撞号**：`hwid` 同型号撞（C-9/`src/config.rs:119`）。→ T4 显式配置兜底。
- **R3 中心 server 单点**：server 在 px；多客户/多地域冗余超出本文。
- **R4 暴露面**：见 §5；未满足安全前置前 P1 不上公网。
- **R5 有公网则无需本功能**：网关若有公网 IP，1Panel 泛域名反代即可。→ enable 条件写清「仅当网关无公网/NAT 后」（对齐 ADR R5）。
- **R6 与 warden/宿主进程管理冲突**：T3 未定前，自管兜底先做「探测 + 不重复拉起」。

## 八、下一步

1. 评审本计划的 T1–T5 裁决（§一）与「待确认」（§六）。
2. 拍板后按 P0 → P1 → P2 顺序实施，每期独立提交、独立验收。

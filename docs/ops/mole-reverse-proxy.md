# mole 反代编排运维手册

> **状态**：活文档（部署/现场/维护；随 `[networking]` 编排面演进维护）
> **日期**：2026-12-26
> **实施**：本手册为 RPX P2 R2.3 交付物；相关代码见 `src/netop/`、`src/integration/mole.rs`
> **关联**：[反代 ADR](../decisions/2026-12-25-reverse-proxy-mole-orchestration.md)（D1–D6）、[分期计划](../designs/2026-12-25-reverse-proxy-mole-orchestration-plan.md)（T1–T5 裁决与 P0–P2）、[REST 契约 §4.22](../reference/rest-api.md)（`/integrations` 权威源）

## 1. 定位与角色

| 角色 | 说明 |
|---|---|
| rs-iot | **只做编排**：配置面（`PUT /integrations/mole-reverse-proxy/config`）、隧道下发（写 mole server REST）、状态探针、受管进程监督（`runtime_mode=managed` 时）。rs-iot 二进制不承载反代协议。 |
| mole client（`moleagent-client`） | 外部二进制；与 server 建控制连接（smux），按 server 下发的隧道配置做本地回源。隧道权威源在 server。 |
| mole server（`moleagent-serv`） | 中心服务（公网）；REST API（JWT/AccessKey）+ 网关端口（泛域名 HTTP 反代）+ 控制端口（节点接入）。**不在本仓库维护**（`networking/mole/`，Go monorepo）。 |

## 2. 部署清单

### 2.1 mole server 侧（一次性）

1. 按其仓库 `configs/config.example.yaml` 起服务（网关 `:9980` / 控制 `:9981` / API `:9983`；`gateway.hyphen_routing: true`）。
2. **管理员凭据**：`MA_ADMIN_PASS` 环境变量固定口令（未设时 server 启动生成随机口令打印 stderr 一次，SEC-05——公开默认 `admin` 已强制轮换）。
3. **节点接入令牌**：`MA_NODE_TOKEN`（旧全局）或更优的**用户级 access token**（admin 登录后 `POST /api/v1/me/access-tokens` 创建，明文只返回一次）——managed 模式 client `-token` 用它。
4. **server API 凭据**（rs-iot 写隧道用）：`POST /api/v1/auth/login` 换 **JWT**（默认 24h，过期需更换），或 `PUT /api/v1/accesskey` 设**全局 AccessKey**（长期；`W-Access-Key` 头）。推荐 AccessKey（免轮换）。

> ⚠️ **`mat_*` 用户级 access token 只用于节点接入认证，不能调 REST API**（server `auth.authenticate` 只认 JWT / 全局 AccessKey / Cookie / query token）。两个 "token" 别混用：`node_token` = 节点接入（可以是 `mat_*`），`server_token` = REST API（JWT 或全局 AccessKey）。

### 2.2 rs-iot 侧

1. mole client 二进制随部署包分发（或 `client_binary` 指向现场路径）。
2. 配置（文件 `[networking]` 或运行时 `PUT /integrations/mole-reverse-proxy/config`，后者进程不重启）：

| 键 | 说明 |
|---|---|
| `enabled` | 功能开关（默认 false；默认关零出网） |
| `server_url` | mole server API 基址；公网必须 https（loopback 开发例外，enable 强制） |
| `client_id` | mole 节点 ID：**8 位小写字母数字、首字符字母**；须与 client `-id` 一致 |
| `mapping_name` | 隧道名 / 子域名前缀（小写字母数字无 `-`/`.`；对外 `<mapping>-<nodeId>.<部署域名>`） |
| `server_token` | server API 凭据；**secret 字段只写不回显**，明文经 `POST /api/v1/secret/set` 存 `secret:mole_server_token`，配置里写 ref |
| `node_token` | managed 模式 client 节点接入令牌 → `secret:mole_node_token` |
| `runtime_mode` | `delegated`（warden/systemd 已管 client，rs-iot 只探测）或 `managed`（rs-iot 拉起并监督） |
| `target` | 反代回源（默认 `127.0.0.1:20000` = rs-iot API） |

3. 启用：`POST /api/v1/integrations/mole-reverse-proxy/actions/enable`（建隧道 + managed 拉起 client）；停用：`disable`（撤销隧道 + 停受管 client）。`auto_start=true` 时随 rs-iot 启动自动 enable（失败 5→60s 退避重试）。

## 3. 安全门禁（enable 强制，后端执行）

| 门禁 | 规则 | 违反后果 |
|---|---|---|
| TLS | `server_url` 必须 https（loopback 例外） | 409 `action_rejected` |
| token 存在 | `server_token` 已配置（managed 另需 `node_token`） | 409 `not_configured`/`action_rejected` |
| **弱凭据**（R2.1） | 字面 token <16 字符，或命中公开弱值名单（`admin`/`password`/`changeme` 等，大小写不敏感） | 409；`secret:<ref>` 引用不做字面检查（值在 lux secrets） |
| 节点 ID | `client_id` 合法 mole 节点 ID | 409 |
| runtime | `runtime_mode` ∈ delegated/managed | 400/409 |

设计取舍：**保存配置（PUT config）允许弱值**（草稿语义，现场可先存后补），**enable 动作强制拒绝**——弱凭据永远到不了建隧道那一步。

## 4. 日常运维

### 4.1 状态巡检

- `GET /api/v1/integrations` / `/integrations/mole-reverse-proxy`：聚合状态（`running`/`degraded`/`offline`/`auth_failed`/`not_configured`/`disabled`/`unavailable`）、探针明细、安全门禁、动作可用性。
- `GET /api/v1/integrations/mole-reverse-proxy/view/tunnels`：隧道列表（含节点离线时持久层回退投影）。
- `GET /api/v1/sysstatus` 的 `netop`：配置态摘要（热路径不出网）。
- 日志：日志环 target `integration:mole-reverse-proxy`（`GET /integrations/mole-reverse-proxy/logs`）；受管 client 的 stdout/stderr 先脱敏 token 再入环。

### 4.2 常见故障

| 现象 | 处置 |
|---|---|
| 探针 `auth_failed` | `server_token` 失效/权限不足：JWT 过期（默认 24h）→ 换新或改用全局 AccessKey；检查 ref 是否已写值 |
| 探针 `offline`（client 侧） | client 未运行 / `client_rest` 端口不对；managed 模式看 `/integrations/{id}` 的 `managed.last_error` |
| enable 报「节点未注册」 | client 没连上 server 控制口：检查 `client_server`/`node_token`/控制网连通；managed 看 client 日志 |
| enable 报「同名隧道已存在但 node/target/type 不一致」 | server 上有同 mapping 名他节点的隧道 → 换 `mapping_name` 或在 server 侧处理 |
| 子域名打不开 | ① 隧道 `state` 非 active（`/view/tunnels`）② 部署侧泛域名 DNS/证书 ③ client 离线（隧道在持久层但运行态缺失） |
| disable 报 409「仍存在于 server 持久层」 | 节点离线时 server 无离线撤销通道——待 client 上线后重试，或在 server 侧删 |

### 4.3 升级与回滚

- mole client 自更新：`POST /integrations/mole-reverse-proxy/actions/self-update`（client 自己执行；危险动作前端二次确认）；检查：`check-update`。
- 受管 client 配置（`node_token`/`client_server`/`client_binary` 等）变更在下次 `enable`/`restart` 时按配置指纹生效（指纹变化自动先停旧进程）。
- 关闭回滚：`disable` → `PUT config {"enabled": false}`；确认无残留进程（delegated 模式由 warden/systemd 侧处理）与隧道（`/view/tunnels` 为空）。

## 5. 已知限制

- server 离线节点只开放持久层**读**：`disable`/`restart_tunnel` 离线时返回 409 可行动提示（无法离线撤销/重放）。
- HTTP 隧道不支持 client `action=restart`——`restart_tunnel` 用重放配置实现（server 重新推送）。
- managed 模式下 rs-iot 不派生孙进程回收的 PDEATHSIG（SIGKILL 父进程不触发组回收；正常停机路径整组回收）。
- Windows 无 0600 权限位等价物（受管 client 配置文件在 Windows 上按普通文件落盘）。
- 现场验收（公网子域名真机打开 admin，RPX R2.5）未做——需公网 mole server 部署，本机联调（R1.6）已覆盖编排闭环。

## 6. 真实联调记录（R1.6，2026-12-26）

本机以源码构建 mole server/client（`networking/mole` Go 1.27）+ rs-iot debug 二进制做端到端：

| 步骤 | 结果 |
|---|---|
| server 起动（`MA_ADMIN_PASS`/`MA_NODE_TOKEN` 注入，JWT 登录） | OK |
| client `-id nodee2e1` 注册（Challenge-Response） | OK，探针双 ok、`state=running` |
| rs-iot `actions/enable` → 隧道 `rsiot` 建（`POST /api/v1/tunnels`，`created:true`） | OK |
| 网关反代闭环：`curl -H "Host: rsiot-nodee2e1.example" http://127.0.0.1:19980/apitest` → **HTTP 200**（网关→client→rs-iot :20890 全链） | OK |
| `/view/tunnels` 投影（`mine:true`、`host_prefix` 正确） | OK |
| `restart_tunnel`（重放配置，`client_synced:true`） | OK |
| `actions/disable` → 隧道撤销；同 Host 再打网关 → **HTTP 502**（暴露面收敛） | OK |
| enable 幂等复用（重复 enable 不重复建） | OK |
| 弱凭据 enable 拒绝（单测 `gates_reject_weak_literal_tokens`） | OK |

# ADR：vnt2 组网编排（rs-iot 集成注册表的 vnt2 provider）

> **状态**：accepted（V2B-13 裁决；基于本地 `networking/vnt2` 的 `vnt2_web` HTTP API 契约与 provider 实现同步落地）
> **日期**：2026-12-26
> **实施**：2026-12-26 落地 `src/integration/vnt2.rs` provider（P0 只读 + P1 写路径：实例列表/探针/启停/重启/移除/配置面板/日志透传归一化）+ `routes_integration`/`event_bus` 壳层零改动（注册表追加一行）；V2B-14 vnt2 侧日志归一化（`/api/instance/logs` 透传入日志环）与 secrets（`web_token` 入 `db/secrets`）、动作审计（既有 `routes_integration` `[audit]` 行）同批完成
> **代码**：`src/integration/vnt2.rs`（provider）、`src/config.rs`（`[vnt2]` 配置段）、`src/api/routes_sys.rs`（`redact_config` 扩展）、`src/integration/mod.rs`（注册表）
> **测试**：`src/integration/vnt2.rs` 内单测（envelope 解包 / 状态映射 / 脱敏 / 配置合并）；`tests/integration_e2e.rs`（mock vnt2_web：running / 未配置零出网 / auth 401 / 动作透传 / 未知实例 404 / secrets 不回显）
> **遗留**：vnt2_web 无 check-update/self-update 接口——原型的「检查更新」动作**不提供**（禁用并说明，见 §4 D4）；vnts2 平台侧（订阅签发/网络级拓扑）不在编排范围
> **任务前缀**：V2B（沿用 [前端 v2 二轮清单](../designs/2026-12-26-frontend-v2-round2-backend-adaptation.md)）
> **关联**：[反代 ADR](2026-12-25-reverse-proxy-mole-orchestration.md)（§3 边界澄清：反代与 VPN 组网是两个独立功能面）、vnt2 仓库 web-api 手册 `../networking/vnt2/docs/web-api.md`（跨仓事实源，按规范以行内代码标注、不做 Markdown 链接——CI 只检出本仓）、[集成注册表契约](../reference/rest-api.md)（§4.22）

## 0. 结论（TL;DR）

**vnt2（VPN 组网）纳入 rs-iot 集成注册表，作为第二个 provider**：rs-iot 只做**编排壳层**
（配置 + 探针 + 启停/重启/移除动作 + 面板 + 日志透传），组网数据面完全由 `vnt2_web`
（vnt2 仓库的本地 HTTP 管理服务）承载。与 mole provider 同一套 `Provider` trait、同一
REST 面（`/api/v1/integrations/vnt2`）、同一安全语义（默认关、无配置零出网、secret
只写不回显、动作审计）。**不新增 REST 端点、不改前端壳层**——注册表追加一行即可。

vnt2 与 mole 的边界（反代 ADR §3 澄清的重申）：
- **mole**：公网子域名反代（L7，把 admin WEB 暴露到公网）；
- **vnt2**：多站点私有局域网（L3，网关↔网关↔客户机互访）——**不提供公网子域名**。
二者可独立启用，互不依赖。

## 1. 背景与事实（vnt2_web API，已按源码核对）

事实源：`networking/vnt2/docs/web-api.md`（vnt2 仓库维护，`vnt-web/src/service_http.rs`
的 `api_router` 为代码权威源）。对本编排有效的事实：

| # | 事实 | 约束 |
|---|---|---|
| F1 | `vnt2_web` 监听 `127.0.0.1:19099`（默认），全部 `/api/*` 走 `Authorization: Bearer <token>`；token 来自启动参数/环境变量；**loopback 来源默认免 token**（`--auth-strict` 退回全量 Bearer） | rs-iot 把 `web_token` 存 secrets；loopback 无 token 也允许（对齐 vnt2_web 自身安全模型——同机信任） |
| F2 | 响应统一 `{"code":0,"msg":"success","data":...}`；失败 `code=-1`，HTTP 恒 200（401 除外） | provider 解包 envelope；`code=-1` → 业务错误映射 |
| F3 | 多实例模型：每份配置文件一个实例，除无参接口外均以 `file_name` 定位 | provider 配置缺省 `instance`（默认 `default.toml`）；单实例 v0，多实例面板直出 |
| F4 | 生命周期：`GET /api/instances`（摘要）、`POST /api/start|stop|restart`（body `{file_name}`）、`DELETE /api/instance?file_name=`、`GET /api/start/status` | 动作 start/stop/restart/remove 直映射 |
| F5 | 遥测：`GET /api/info`（综合信息：ip/在线对端/服务器连接/NAT…）、`GET /api/peers`（对端列表）、`GET /api/routes`（路由表）；实例非 Running 报「VNT not running」 | 面板 `peers` / `routes` 透传；探针聚合 |
| F6 | 日志：`GET /api/instance/logs?file_name=` → 最近 50 条 `[{level,message,time}]`（停止后仍可查） | V2B-14：归一化入日志环 target `integration:vnt2` |
| F7 | 配置：`GET /api/config`（TOML 文本）、`POST /api/config`（保存）、`GET /api/subscription/status|preview|detach` | 面板 `config` 透传；**订阅管理不做**（v0 只做查看，改配置建议直接用 vnt2_web UI——rs-iot 不复制配置编辑器） |
| F8 | **无 check-update / self-update 接口**（升级由 vnt2 发版流程/桌面端承担） | 「检查更新」动作不提供（D4） |
| F9 | vnt2_web 是**节点本地**管理面；vnts2 平台 Web API（`{code:200}`+JWT）是网络级管理面，两套互不通用 | rs-iot 只编排本地 vnt2_web，不碰 vnts2 平台 |

## 2. 决策

### D1 编排面 = 集成注册表第二个 provider（`src/integration/vnt2.rs`），不新增 `src/vntop/` 域

mole 之所以有独立 `netop/` 域，是因为它有**隧道写路径 + 受管进程监督 + server 持久层
回退**三类复杂编排。vnt2_web 已把实例生命周期/配置/日志全部做好，rs-iot 只是**薄委托
+ 状态投影**——一个 provider 文件（manifest + 探针 + 动作透传 + 面板透传）足够，独立
域是过度设计。若未来要受管拉起 vnt2_web 进程（类 T3），再升级为独立域（届时另评）。

### D2 配置 = `[vnt2]` 配置段（文件）⊕ lux `integration_config` 覆盖层（field=`vnt2`）

与 mole 同一配置模型：文件段缺省（`enabled=false`）零变化；`PUT /integrations/vnt2/config`
运行时写覆盖层，进程不重启。字段：`enabled` / `web_addr`（默认 `127.0.0.1:19099`）/
`web_token`（secret → `secret:vnt2_web_token`）/ `instance`（缺省 `default.toml`）/
`probe_secs`。安全门禁：`web_addr` 必须 loopback（vnt2_web 的 Bearer 是**本机管理面**
凭据，明文过公网不可接受；远程组网管理属 vnts2 平台职责）。

### D3 状态与动作（P0 只读 + P1 写路径）

- **探针**：`version`（`GET /api/version`）+ `instance`（`GET /api/instances` 摘要 +
  enabled 时 `GET /api/info` 取运行细节）。状态映射：`disabled`（默认关）→
  `not_configured`（enabled 但 web_addr 空——不发生，有默认值）→ 探针 401 →
  `auth_failed` → 不可达 → `offline` → 实例 `running` → `running`；实例
  `stopped`/`starting` → `degraded`。
- **动作**（`POST /integrations/vnt2/actions/{action}`）：`start` / `stop` / `restart` /
  `remove`（DELETE instance，仅停止态，危险动作）；**无** check-update/self-update（D4）。
  动作均透传 vnt2_web 并解包 envelope；业务失败（`code=-1`）→ 502 `upstream_error`
  带 server `msg`；**不做**可用性动态门禁（除 remove 要求实例停止——vnt2_web 自己拒绝
  运行中实例，透传其文案即可）。
- **面板**：`peers`（`GET /api/peers`）、`routes`（`GET /api/routes`）、`config`
  （`GET /api/instance/config` 生效配置 TOML 快照，**只读展示**——改配置走 vnt2_web UI
  或 vnt2 CLI，rs-iot 不做配置编辑器，避免双权威源）。实例非 running → 面板返回
  `{"unavailable":"..."}` 而非报错（前端按空态渲染）。
- **日志**（V2B-14）：`GET /integrations/vnt2/logs` 除日志环外，提供
  `?live=true` 直透 vnt2_web `/api/instance/logs` 的归一化（vnt2 `{level,message,time}`
  → rs-iot LogEntry 形状 `HH:MM:SS` 原样）。**探针时顺带拉一次实例日志写入日志环**——
  vnt2_web 日志是会话级内存环，rs-iot 落日志环后与其他集成日志统一检索口径。

### D4 「检查更新」动作不提供

vnt2_web 无 check-update/self-update 接口（F8）；vnt2 的升级路径是发版分发（桌面端
Tauri sidecar / musl 静态二进制），节点侧自更新无 API。原型的「检查更新」按钮在该
集成卡片上**不渲染**（manifest `actions` 不含），前端无需特判——注册表语义自动生效。
将来 vnt2 提供升级 API 后在 manifest 追加动作即可（只增不改）。

### D5 远程组网管理不做

vnts2 平台（订阅签发/设备拓扑/网络级管理）是**另一个服务**的职责；rs-iot 网关是
vnts2 的**被管理端**（vnt2_web 订阅模式消费平台下发的配置）。rs-iot 编排不跨层——
订阅状态在 `config` 面板可见（F7 透传），签发/拓扑去 vnts2 平台。

## 3. 安全边界

| 项 | 规则 |
|---|---|
| 默认关 | `[vnt2].enabled=false`（缺省整段缺省），零出网、零行为变化 |
| loopback 门禁 | `web_addr` 非 loopback → 探针 `unavailable`、动作 409（Bearer 凭据不出本机） |
| secret | `web_token` 只写不回显（`db/secrets` 固定 ref `secret:vnt2_web_token`）；`GET /{id}` 返回 `web_token_configured` 布尔；`GET /config` 脱敏 `***` |
| 审计 | 动作与配置写入走 `routes_integration` 既有 `[audit] integration=vnt2 …` 行（壳层统一，无 provider 特例） |
| token 出站 | 仅 `Authorization: Bearer` 头；日志/错误/面板数据不回显 token（envelope `msg` 截断 200 字符） |

## 4. 验收

- `tests/integration_e2e.rs`：mock vnt2_web（running / 未配置零出网 / 401 auth_failed /
  动作透传与 envelope 解包 / remove 运行中拒绝透传 / secrets 不出现在任何响应）。
- 壳层回归：注册表含两个 provider；未知面板/动作 404；vnt2 写路径不再 501。
- 前端（v2 排期）：按 manifest 渲染卡片/面板，零特判。

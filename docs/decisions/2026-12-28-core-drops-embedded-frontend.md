# 核心程序不再内嵌前端：只做核心功能 + API 服务器，前端独立部署

> **状态**：implemented（核心移除全部内嵌前端与静态服务；管理台只剩下 `rsiot-gateway` 一个入口）
> **日期**：2026-12-28
> **实施**：2026-12-28 主 crate 删除 `src/api/frontend.rs`（已删除）与 `src/api/static/`（apiTest / SCADA 两页，已删除）、移除 `/apitest` `/scada` `/` 三条静态路由与鉴权白名单项、去掉 root 的 `mime_guess` 依赖（`rust-embed` 去 `mime-guess` feature 后保留，`lua_core/stdlib.rs` 仍用）；同批完成管理台 v1→v2（gateway 嵌入 `frontend-v2/dist`，见 [切换记录](../ops/frontend-v2-cutover.md)）
> **代码**：`src/api/mod.rs`（`mod frontend` / 路由 / `is_public_path`）、`Cargo.toml`（删 `mime_guess`，`rust-embed` 去 `mime-guess` feature 后保留）；删除 `src/api/frontend.rs`（已删除）、`src/api/static/{index.html,scada.html}`（已删除）
> **测试**：`just check`（fmt/docs/layers/clippy 四档/单测/协议 e2e/ecat）全绿；`grep -r apitest\|/scada src/ tests/` 零残留
> **遗留**：无。前端新方案（多前端入口 / AI 助手 / 版本化）见 §影响 的后续项
> **后续演进**（非取代，本决策仍有效）：组件重定位——gateway 功能冻结→最终下线、rsiot-web 平替其传输职能、rsiot-mcp 并入核心、SCADA 立项为衍生产品线——见 [产品形态规划](../designs/2026-12-28-product-distribution-forms.md)
> **关联**：[前端 v2 切换记录](../ops/frontend-v2-cutover.md)、[gateway 技术选型（更早）](2026-08-12-gateway-tech-selection.md)、[多系统网关分层设计](../designs/2026-08-18-multi-system-gateway-design.md)

## 1. 问题

核心程序 `rs-iot` 早期做前端时在自身二进制里嵌了两个极简页面（`src/api/static/`）：

- `/apitest`：apiTest 调接口页（登录框 + 一堆 `call('/api/v1/...')` 按钮），用于手工点验 REST；
- `/scada`：单文件 SCADA 采集器监控终端（amber-phosphor 风格，读 SSE 实时数据）；
- `/`：302 → `/apitest`。

它们诞生于还没有完整管理台的阶段。如今：

- **管理台已是完整 SPA**（`frontend-v2/`），且经 `rsiot-gateway` 提供（`:18080` 的 `/`）。`/apitest` / `/scada` 这两个极简页要么能力远不如管理台，要么（scada）已被 v2 的实时/告警页覆盖，实际无人使用——「已经无意义，没法使用」（用户 2026-12-28）。
- **架构上不该由核心带前端**：`rs-iot` 是南向采集 + API 核心，前端是消费面。前端接入方式会持续演进（多入口、AI 助手、版本化），把它们焊进核心二进制会让每次前端发版都要求重编核心、也让核心的纯 Rust 构建面变重。
- **新增成本的不对称**：核心（root crate）在 CI 里被编译（`clippy` 四档、`test` 两档），若核心继续/改为嵌 v2 dist，则核心的每次编译都依赖 Node 前端产物（或需要 build.rs 占位守卫）；而 `rsiot-gateway` 在 CI 里根本不编。把前端留在 gateway 侧，核心保持零前端依赖。

## 2. 决策

**核心程序不含任何前端**：`rs-iot` 二进制只提供核心功能与 REST/SSE API 服务器，不再内嵌静态前端、不再提供静态服务路由。

**前端（管理台及以后各功能版本前端）不嵌进核心**，改用独立部署形态，入口由网关/反向代理按需指向：

- 当前唯一入口：`rsiot-gateway` 编译期嵌入 `frontend-v2/dist`，在 `:18080` 的 `/` 提供（本次同批落地）。
- `rsiot-gateway` 的定位是「API Gateway + 前端宿主 + AI 助手入口」，**其前端接入方式后续会调整**（例如运行时静态目录以支持多前端入口、按版本切分、AI 助手面板独立化）——这些都在 gateway 侧演进，与核心无关。

## 3. 取舍

| 方案 | 结论 |
|---|---|
| **A. 核心去掉前端（采纳）** | 核心零前端依赖、纯 Rust 可编；前端发版只动 gateway（或未来的独立静态服务），不动核心。代价：直接访问核心端口不再有页面（回到纯 API）。 |
| B. 核心内嵌 v2 管理台 | 否决：核心被迫依赖前端构建产物、二进制变大、每次前端改动要重编核心；与「核心=采集+API」的边界相悖。 |
| C. 核心内嵌 + feature 门控 | 否决：可缓解构建面，但仍把「核心带前端」当默认，方向与本决策相反；且要维护占位/守卫。 |

## 4. 影响

- 核心端口（默认 `:8790`，本机路径级配置 `:20000`）现在是**纯 API**（REST + SSE）。`GET /` 不再有页面——这符合它的定位（机器对接 / 网关反代的回源）。
- 手工调接口的入口改为：管理台（`:18080/`）或任意 HTTP 客户端。核心的「可自测」不再靠内嵌页提供。
- 每台部署的可见前端 = 各自网关（或未来独立前端服务）所指向的版本；核心与前端解耦后，二者可独立发布。
- 删除项（本轮）：`src/api/frontend.rs`（已删除）、`src/api/static/index.html`（已删除）、`src/api/static/scada.html`（已删除）；`src/api/mod.rs` 的 `/apitest` `/scada` `/` 路由与 `is_public_path` 的 `/apitest*` `/scada*` 白名单；root `Cargo.toml` 的 `mime_guess`（删）与 `rust-embed` 的 `mime-guess` feature（去；`rust-embed` 本体保留——`lua_core/stdlib.rs` 嵌入 stdlib 种子仍在用）。

## 5. 文档回写

- `docs/reference/rest-api.md` §4.9（静态前端段）与白名单项 `/apitest*`：改写为「核心不提供前端」。
- 根 `README.md`、`AGENTS.md` 中「浏览器：…/apitest」与「核心内嵌前端」的表述同步删除/改写。
- 核心启动日志里的 `apiTest: http://.../apitest` 提示移除，只保留 API 地址与 SSRF/端口信息。

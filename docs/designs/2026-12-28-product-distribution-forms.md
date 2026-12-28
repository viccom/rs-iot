# rs-iot 产品形态规划（五形态 / 三档产品 / 组件重定位）

> **状态**：partially-implemented（P0 已执行；P1–P4 待排期）
> **日期**：2026-12-28
> **决策人**：用户（形态清单与四项裁决见 §1/§4/§5）；结构分析与分期为 Agent 建议
> **实施**：2026-12-28 **P0（rsiot-web 正式化，§4.2 清单 1-2）**——`cargo build --release -p rsiot-web` 落 `bin-backup/rsiot-web/20261228-7d371a1/`（5.3 MiB stripped，buildinfo 在案；**2026-12-28 审查修复后部署副本更新为 `bin-backup/rsiot-web/20261228-67e6d90/`**，旧副本按用户裁决不保留）；warden 服务 `rsiot-web` 注册并启动（配置 `warden/config/rsiot-web.toml`，health tcp:20020），手工 debug 进程已停；验收：静态 200 / SPA fallback / 带扩展名 404 / 登录转发 + 反代认证边界（401/200）/ SSE 实时帧 / 局域网入口，全过；同日 **rsiot-mcp 并入核心 A 完成**（`src/mcp/` + `rs-iot mcp` + `rsiot-mcp` 兼容薄壳，质量/体积实测见 [实施计划](2026-12-28-rsiot-mcp-core-merge-plan.md) §八）
> **代码**：`crates/rsiot-web/src/main.rs`（路由与配置）、`crates/rsiot-web/src/proxy.rs`（反代/登录转发）、`crates/rsiot-web/src/static_assets.rs`（嵌入 dist）
> **遗留**：P1（nginx 托管样例 + 部署 README + 核心首启安全引导；rsiot-mcp 并入 A 已于 2026-12-28 完成）、P2（B 进程内 HTTP MCP、（若立项）RBAC/审计）、P3（薄客户端 A）、P4（薄客户端 B）；gateway 已按用户裁决于 2026-12-28 提前下线（§4.3 执行记录），`/hmi` 托管暂无归宿
> **取代/收敛**：本文 §4.3 取代「多系统网关分层」（`docs/designs/2026-08-18-multi-system-gateway-design.md`，旧项 accepted 未实施，已回写 superseded）——gateway 终局为冻结下线而非分层扩展
> **关联**：[核心去前端 ADR](../decisions/2026-12-28-core-drops-embedded-frontend.md)（本文全部形态的前置决策）；[前端 v2 切换记录](../ops/frontend-v2-cutover.md)
> **任务前缀**：PDF

## 0. 结论（TL;DR）

- **核心 = 纯 API 平台**，此定位不再变；Agent 友好能力（MCP 等）长在核心侧，跟随业界演进。
- 一份前端产物（`frontend-v2` dist）**多宿主**：rsiot-web / gateway / nginx / Tauri WebView 复用同一 dist，宿主契约是 `/api/rsiot/*` 反代前缀 + `/api/gw/login` 登录别名。
- 四项已裁决：① **rsiot-mcp 并入核心**（A 合仓不合体先行，B 进程内 HTTP MCP 端点随后）；② **rsiot-web 正式化**（release + warden 托管 + 部署件）；③ **rsiot-gateway 功能冻结、最终下线**（AI 面迁桌面后由 rsiot-web 平替）；④ **SCADA 为衍生产品线，仅记录不实施**（缺口盘点见 §5，触发条件见 §5.3）。
- 五形态映射三档产品：**单机版**（形态 1/2）、**工作站版**（形态 4/5）、**平台版**（SCADA 衍生，暂缓）。

## 1. 五个产品形态（用户定义）

| # | 形态 | 组成 | 场景 | OS |
|---|---|---|---|---|
| 1 | 核心（纯 API） | rs-iot | 边缘盒/工控机无人值守；持续扩展有价值功能，含对 Agent 友好的 MCP 服务器或其他方式（跟随业界） | 无桌面 |
| 2 | 核心 + Web | rs-iot + **rsiot-web**，或 dist + **nginx 类文本服务器** | 用户直接运行，或自行用现成 Web 服务器托管界面 | 无桌面/服务器 |
| 3 | rsiot-gateway | 现 AI 增强网关 | **必须改进，不再是当前形态**——AI 职能被形态 5 抽走；终局见 §4.3 | 服务器 |
| 4 | 薄客户端 A | Tauri 壳：管理启停 rs-iot + rsiot-web + 其他程序，打开前端 Web | 桌面系统快速体验版（参考 simulator-v2 桌面壳实践，tauri-thin-client 技能） | Windows/桌面 Linux |
| 5 | 薄客户端 B | A + **本地 AI 助手**（与 rsiot-web 同机，核心可在远端） | 操作站/工程师 PC；与形态 3 的重合部分即「AI 面从服务器搬到桌面」 | 桌面 |

## 2. 三档产品

| 档 | 形态 | 一句话 |
|---|---|---|
| **单机版** | 1 + 2 | 拿包就跑：核心必选，界面要么带 rsiot-web 要么自己挂 nginx |
| **工作站版** | 4 + 5 | 桌面薄客户端：进程管理 + 本地 WebView + 本地 AI 助手，对接本地或远端核心 |
| **平台版** | SCADA 衍生线 | 多用户/权限/审计/报警历史/报表的站级平台——**衍生产品，暂缓**（§5） |

## 3. 资产 → 形态映射（现状支撑度）

| 资产 | 状态 | 支撑 |
|---|---|---|
| rs-iot 核心去前端 | ✅ 已部署（`2734e7f`） | 形态 1 完成态 |
| `frontend-v2` dist | ✅ 生产构建固化 `/api/rsiot/api/v1` + `/api/gw/login`（`frontend-v2/vite.config.ts`、`frontend-v2/src/api/http.ts`） | 全形态共用一份产物，宿主无关 |
| rsiot-web | ✅ 代码落地（`7d371a1`，4 单测 + 本机实测），运行仍临时态 | 形态 2 的直接运行件；形态 4/5 的本地 UI 枢纽 |
| rsiot-mcp | ✅ 独立二进制（reasonix `[[plugins]]` spawn，`RSIOT_BASE` 可指任意核心） | 形态 5 的 AI↔核心通道现成；并入核心见 §4.1 |
| rsiot-gateway | ⚠️ 运行中（warden 托管、公网入口），职能需拆解 | 拆解与下线路径见 §4.3 |
| simulator-v2 桌面壳 | ✅ 工程范本（demo-host + consolectl + Docker 可复现构建，其 D126） | 薄客户端 A 参考实现 |

## 4. 组件重定位（已裁决项）

### 4.1 rsiot-mcp 并入核心（用户裁决：A+B 都做、A 先行）

- **A（先做）**：`crates/rsiot-mcp` 源码迁入主 crate，**独立模块** + **feature 开关 `mcp`（默认开启）**；经 `rs-iot mcp` 子命令以 stdio 模式运行——reasonix `[[plugins]]` 的 spawn 模型零改动，分发包收敛为单一核心二进制。工具实现、risk 三档、25 工具语义全部保持；原 `crates/rsiot-mcp` 目录随迁移移除，workspace 回归三 crate。
- **B（随后）**：核心进程内 Streamable HTTP MCP 端点（挂在 API 服务上，鉴权复用 JWT / X-Access-Key），面向云端 IDE / 远程 Agent 直连；与 A 共用同一套工具实现。**崩溃隔离评估**：进程内端点的解析异常不得影响采集主链路（rmcp handler 与数据面 task 隔离；评估不过则 B 降级为独立 listener task 仍同进程）。
- 成本记录义务：rmcp 进默认 feature 的编译时间与体积增量，落地时实测写入本文。

**A 阶段实施记录（2026-12-28）**：`crates/rsiot-mcp` 迁入 `src/mcp/`（feature `mcp` 默认开），
新增 `rs-iot mcp` stdio 子命令；按 R2 裁决保留 `rsiot-mcp` 薄壳二进制（旧 reasonix 配置零改动），
新部署主形态为 `rs-iot` + `args = ["mcp"]`。43 模块单测 + 6 协议测 + 2 CLI/薄壳冒烟全过，
真实核心 stdio 闭环 `rsiot_read_tags` 返回现场值。成本实测（release，`-j 2`，lto=thin）：
默认档 `rs-iot` 32,536,184 B vs 裁剪档 30,291,784 B，**+2.14 MiB（+7.4%）**；增量重编
**+107 s（约 +43%）**（含 rmcp/schemars 从零编译与重链）。方法与明细见
[mcp 并入核心实施计划](2026-12-28-rsiot-mcp-core-merge-plan.md) §8.2。
- 边界原则（不变）：核心只暴露 API/MCP **契约**；agent 运行时（reasonix 等）住在客户端侧，不进核心分发。

### 4.2 rsiot-web 正式化（形态 2 交付件）

待办清单（P0，L2 动作按纪律逐项放行）：

1. `cargo build --release -j 2 -p rsiot-web`，落 `bin-backup/rsiot-web/<日期>-<commit>/` + buildinfo；
2. warden 注册服务（health tcp:20020、auto_start），停当前手工 debug 进程；
3. 分发件：`rsiot-web` 二进制 + `rsiot-web.toml` 模板 + **nginx 托管样例**（`/api/rsiot/* → 核心` 反代 + `/api/gw/login → /api/v1/user/login` 转发 + 静态 dist，同源零 CORS）+ 一页部署 README；
4. （可选）公网入口反代域名。

**深度审查与修复（2026-12-28，P0 完成后）**：对 `crates/rsiot-web` 做两份独立审查（自审 + 独立 reviewer），发现并修复 18 项（`file:line` 与实测证据见提交信息）：高——配置加载静默降级（改 fail-fast）· 上游无读超时（改 30s 超时 → 504）· 无优雅停机（改有界 drain 5s）· 公开域名下 `/metrics` 匿名可读（跨仓，待裁）；中——多值响应头被折叠（改 `append`）· `login` 读体失败洗成 200（改回 502）· Authorization 重复注入（改去重 + query token 优先）· `rsiot_base` 尾斜杠/缺 scheme 无校验（改启动期拒绝 + 去尾斜杠）· 无请求日志与 panic 隔离（加 `TraceLayer`/`CatchPanicLayer`）；低——静态零拷贝 · ETag/304 · `/api/*` 未知前缀 404 · 方法限制 405 · `Connection` 点名头摘除 · content-type 透传 · 依赖清理 · 非 TTY 关色。**补齐测试缺口**：拆 `lib.rs`+`main.rs`，新增 9 条集成测试（反代/登录/静态行为路径，此前零覆盖）。所有修复以 release 构建实测复核（配/超时/停机/多值头/去重/抓包基线全部复现修复后行为）。

### 4.3 rsiot-gateway：功能冻结 → 最终下线（用户裁决）

- **即刻起功能冻结**：只修缺陷不加功能。AI 面（serve 反代 / providers / attachments / token 桥）的后续演进全部转向薄客户端 B（§6）；SCADA 平台能力不投 gateway（§5 暂缓）。
- **现存职能的归宿**：`/api/rsiot/*` 反代 + 嵌入前端 + 登录 → rsiot-web 已平替；层1 JWT → 刻意不再需要（核心自鉴权，rsiot-web 无 secret）；`/hmi` + `/hmi/widgets` 托管 → 下线前须有归宿（候选：rsiot-web 扩 hmi_router / nginx 样例如 `hmi-studio-v2` 静态目录约定 / 并入平台版），这是下线的**前置条件**；`iot.gxai.site` 公网入口 → 切到 rsiot-web（warden 反代加一条路由即可，模式同 `sim`/`warden` 子域）。
- **下线触发**：薄客户端 B 成型 + `/hmi` 归宿落地后，gateway 退役归档（文档回写 `superseded`，二进制移 archive）。过渡期保持现状运行，不拆不删。
- **执行记录（2026-12-28，用户裁决提前下线）**：warden `rsiot-gateway` 已 `stopped`（18080 无监听）；warden 反代 `iot.gxai.site` / `*.iot.gxai.site` 改指 `rsiot-web:20020`（HTTPS 实测 200），`warden.iot.gxai.site`/`sim.`/`simv2.` 路由不受影响；`/hmi`（HMI 托管）随之下线、暂无宿主——若后续需要，按上文候选方案补（rsiot-web hmi 路由或 nginx 静态托管）；`rs-iot/gateway.toml` 与配置保留作回滚材料，warden 服务条目保留（stopped，不再启用）。复活方式：warden `start rsiot-gateway` + 反代路由临时指回 18080。

### 4.4 前端宿主契约（写为规范条款）

- dist 的 API 基址 `/api/rsiot/api/v1` 与登录别名 `/api/gw/login` 是**宿主义务**，不再是 gateway 私有约定：所有宿主（rsiot-web / gateway 存续期 / nginx 样例 / Tauri 本地枢纽）必须提供同形路由；`loginPath()` 语义与守卫（`frontend-v2/src/api/prodEnv.test.ts`）随首个宿主迁移评审固化进 `docs/reference/rest-api.md`。
- 别名不更名（更名 = 前端契约变更 + 三宿主 + 已部署物同时动，收益不值）；文档明示其历史来源。

## 5. SCADA 衍生产品线（记录，不实施）

### 5.1 定位

基于 rs-iot 核心的站级 SCADA 平台：统一多前端（管理台 v2 + hmi-studio-v2 运行态 + 报表/门户）、多用户会话、权限与审计。**是衍生产品，不是 rs-iot 核心的形态 3 延续**——核心保持纯 API，SCADA 要素缺失的补齐按「核心侧契约 / 平台侧实现」分置（§5.2 标注归属）。

### 5.2 能力盘点（✅ 已有 / ⚠️ 半件 / ❌ 缺失，2026-12-28 实测）

| SCADA 要素 | 状态 | 缺口与归属 |
|---|---|---|
| 实时数据 + 报警活跃集（ack/清除/SSE） | ✅ | — |
| 历史存储 + SQL 降采样聚合 | ✅ Chronix | — |
| 组态画面 2D/3D/孪生/行业包 | ✅ hmi-studio-v2 整套 | 与核心仅 HTTP+SSE 契约耦合 |
| 图元插件分发面 | ✅ `/hmi/widgets` 只读 | 发布/审核流程 = 平台侧 |
| 写控制 + WriteAcl（实例级）+ 写回执 | ✅ | — |
| 多用户账号 | ⚠️ | 核心有 users/groups CRUD + bcrypt + JWT（`src/api/routes_user.rs`、`src/api/auth.rs`），**JWT claims 仅 `sub`，无角色**——角色/权限模型属**核心侧**演进（RBAC 进 JWT claims + 路由级授权） |
| RBAC 权限模型 | ❌ | 路由只有「有效 JWT」单档；读写不分角色；画面操作分层（操作员/工程师/管理员）= 核心鉴权 + 平台前端 |
| 操作审计 | ❌ | 写命令/配置变更/告警确认均无痕：**核心侧**审计事件流（复用 event_bus/SSE 出口 + lux 追加表）+ 平台侧查询报表 |
| 报警历史/统计 | ❌ | 活跃集之外无历史（`src/api/routes_alarm.rs` 仅当前集）：核心侧报警事件归档（可入 Chronix）+ 平台侧查询 |
| 报表（班/日/月报、导出） | ❌ | 数据面（history stats/batch）已够，纯**平台侧**新模块 |
| 冗余/热备、断网缓存续传 | ❌/⚠️ | 平台级双机未做；边缘侧命令/数据缓冲按需评估 |

### 5.3 启动触发条件（满足其一前不立项）

- 出现明确的站级客户/项目（多用户 + 审计合规是硬需求的项目）；
- 或形态 2/4/5 单机-工作站线稳定交付后，作为第二产品线上线。

立项时先补：RBAC 设计（核心 ADR）、报警历史表契约、审计事件模型、`hmi-studio-v2` 用户体系对接方案。

## 6. 薄客户端（形态 4/5）

- **A（工作台底座）**：Tauri 壳（tauri-thin-client 技能），职责= 生命周期管理（启停/端口/日志：rs-iot、rsiot-web、后续件）+ WebView 直开 rsiot-web（或系统浏览器）+ **本地/远端核心切换配置**（rsiot-web `rsiot_base` 即枢纽配置，桌面端指远端核心零改动）。工程范本：simulator-v2 `demo-host`/`consolectl`/D126 容器化构建。
- **B（= A + 本地 AI 助手）**：打包 reasonix（本机已验证的 `serve + agent-bridge + rsiot-mcp` 组合桌面化）；`rsiot-mcp` 指远端/本地核心；provider 管理 UI 复用 gateway `crates/rsiot-gateway/src/providers.rs` 逻辑下沉；聊天面板对本地 serve。B 成型是 §4.3 gateway 下线的触发条件之一。
- 落点：客户端仓独立建（形态 4/5 产物不混入 rs-iot 分发），立项时定。

## 7. 分期计划

| 期 | 内容 | 依赖 |
|---|---|---|
| **P0** | rsiot-web 正式化（§4.2 清单 1-2） | 无 |
| **P1** | 形态 2 成品化：nginx 样例 + 部署 README + 核心首启安全引导（§8）+ rsiot-mcp 并入 A（§4.1，**已实施 2026-12-28**） | P0 |
| **P2** | 核心演进项：Streamable HTTP MCP 端点（§4.1 B）；（立项则加 RBAC/审计——未立项则跳过） | P1 |
| **P3** | 薄客户端 A（含 `/hmi` 归宿方案定案——gateway 下线前置） | P1 |
| **P4** | 薄客户端 B → 触发 §4.3 gateway 退役归档 | P3 |
| 平台线 | SCADA 衍生（§5） | §5.3 触发 |

## 8. 安全前置（形态 2/4/5 发给真实用户前，必须完成）

- 核心**首启强引导**：首次启动生成随机强 `jwt_secret`（不再公开常量）、强制修改默认 `admin/admin`（或首启创建管理员）；dev 默认值仅 `--dev` 或环境变量显式开启。
- 弱密钥 ERROR 升级为「未处理则拒绝对外服务」级别（保留 loopback 开发旁路）。
- 工作站版含 reasonix 后，本地 provider 凭据的存储边界（OS keychain vs 配置文件 0600）在形态 4 设计时定。

## 9. 未决项

1. gateway 存续期公网入口的切换顺序（先 `/hmi` 归宿还是先主域切 rsiot-web）；
2. 薄客户端 B 的 AI 运行时是否长期绑定 reasonix（或观察业界轻量 agent 运行时后替换——B 的对外接口只有 MCP，替换成本受控）；
3. Tauri WebView 直开 vs 外部浏览器（首启体验与安全边界权衡，形态 4 设计定）；
4. SCADA 平台线立项时的仓形态（gateway 仓改造重生 vs 新仓）。

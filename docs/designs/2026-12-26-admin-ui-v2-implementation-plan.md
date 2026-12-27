# rs-iot 管理台 v2 前端实现计划（AUV2）

> **状态**：implemented（2026-12-26 T0–T14 全部完成 + 审计缺陷 A1–A6 修复（FIX1）+ 原型功能跑通 FIX2–FIX4 + 真实后端自测 FIX5–FIX6 + 后端已具备能力 A–J 补齐（AUV2-A–J）；阶段 B 切换为 gateway 部署动作，见 §11 D-04）
> **日期**：2026-12-26
> **实施**：2026-12-26 T0–T14 全部完成（逐任务 commit 见 §7 状态列；收尾 `a79337f` T14）；审计修复 `df96e01`（FIX1 A1–A6）；原型跑通 `c02b6ec`（FIX2 契约/实时/能力位/实例详情）、`babbee8`（FIX3 实例表单/数据/控制/日志/规范）、`aca26e4`（FIX4 模型/脚本/市场/集成）；真实后端逐页自测 `6cfac42`（FIX5 self 实例渲染崩溃）、`49b8068`（FIX6 数据格式化/配置映射/脚本本地Tab/市场按需/双列布局/favicon）；后端能力 A–J 原型增补 `1ef2fee`、实现 `2709a9d`；审查修复 `f1c6f81`（RV-01–RV-40）；CLOSE-1 `fa4d5cf`（日志窗口/文档回写/v1 归档准备）
> **代码**：`frontend-v2/`（独立 Vite 工程，入口 `frontend-v2/src/main.ts`，README 在 `frontend-v2/README.md`；v1 `frontend/` 零改动，见 §11 D-01/D-04）
> **测试**：Vitest 228 用例 + Playwright 82 用例 + `vue-tsc --noEmit` + `vite build` 全绿（2026-12-27）；视觉以像素/DOM 程序化核验（D-03）+ Chromium 对真实后端（rs-iot 20000）逐页只读/交互自测
> **遗留**：原型内功能已全部跑通（FIX2–FIX6）+ 后端已具备能力 A–J（发现队列/secret/stdlib/包导入移除/adopt·retire/devreg batch/history stats/trace 开关/版本/checktoken）已补齐（AUV2-A–J，见 §11.1）；阶段 B 切换（gateway 指向 `frontend-v2/dist`）与 v1 归档为部署动作（D-04）——**已于 2026-12-28 执行**（实施记录、验收证据与两处切换时发现的缺陷见 [`docs/ops/frontend-v2-cutover.md`](../ops/frontend-v2-cutover.md) §9）；审计 B 级项已在 CLOSE-1 处置/裁决（见 §11.1 末）
> **任务前缀**：AUV2
> **关联**：[前端设计标准 v1](2026-12-24-frontend-design-system.md)（§3–§6 视觉/信息架构基线）、[重构原型](2026-12-24-admin-ui-redesign-prototype.html)（唯一视觉与交互目标）、[REST API](../reference/rest-api.md)（契约唯一权威）、[前端 v2 后端适配缺口](2026-12-25-frontend-v2-backend-gaps-todo.md)（G1–G8 已落地）、[二轮后端适配](2026-12-26-frontend-v2-round2-backend-adaptation.md)（V2B 已落地部分）、[任务跟踪规范](../conventions/task-tracking.md)

**Goal:** 以 `2026-12-24-admin-ui-redesign-prototype.html` 为唯一视觉与交互基线，在 rs-iot 现有 Vue 3 前端中实现管理台 v2：同样的信息架构、布局、令牌、图标、组件、文案、交互与响应式/深色行为；数据改为对接真实后端，并补齐空态/加载态/错误态。

**Done:** 12 个业务路由 + 登录 + 404 全部可运行；原型的每条交互都有实现与测试；`npm run test -- --run`、`npm run build`、`npx playwright test`、`python3 scripts/check_docs.py`、`just check` 全绿；视觉对照清单（§12.3）逐项有截图证据；计划文档回写为 `implemented`。

**Evidence:** 每个任务的测试文件与真实输出；e2e 关键旅程截图；真实 API 只读冒烟输出；`just check` 尾部日志；视觉对照清单与偏差登记。

**Boundary:** 不改后端 `src/`（除非 §9 明确允许，当前为「无」）；不 push、不 merge `master`、不 force-push；不碰生产数据与长期资产；不引入组件库/图标字体/远程 JS；不把密钥写进代码、日志或提交。

---

## 1. 结论先行（裁决表）

本计划把设计标准与原型转成可执行任务。以下 12 条为**预裁决**，Agent 不得因「待确认」停下；确需偏离时按 §11 登记并继续。

| # | 裁决 | 依据 / 影响 |
|---|---|---|
| **D1 目标形态** | 原型是唯一基线：信息架构、文案、布局、间距、圆角、令牌、图标、交互、深色、响应式全部照原型；不做「顺手优化」 | 用户指令「完全实现一样的前端」；任何偏离必须进 §11 偏差登记 |
| **D2 交付方式** | 阶段 A：新增 `frontend/v2.html` + `frontend/src/v2/` 并行入口，v1 零改动；阶段 B：切换 `frontend/index.html`/`frontend/src/main.ts`/`frontend/src/router.ts`，删除 v1 视图与组件 | 并行入口可让每个任务独立验证、随时回退；阶段 B 是一次可审计的切换提交 |
| **D3 技术栈** | Vue 3.5 + TypeScript + Pinia + vue-router + Vite + Vitest + Playwright；**不引入** Element Plus / Tailwind / UnoCSS / 图标字体 / 远程 JS / 图表库 | 与现有栈一致；原型是纯 CSS + 内联 SVG，无第三方 UI 依赖 |
| **D4 复用边界** | 复用 v1 的 `api/fetch.ts`、`stores/auth.ts`、`lib/{pluginSchemas,historyQuery,tagops}.ts` 等与 UI 无关的模块；v2 的视图/组件/路由/样式全部新建；阶段 B 前不修改 v1 视图 | 避免重写已验证的 API/鉴权/纯函数；避免并行期互相踩踏 |
| **D5 样式** | 令牌用 `--iot-*` 前缀，作用域 `.app` + `[data-theme="dark"]`；组件内禁止写死色值；浅色默认、深色必选；主题键 `rsiot_admin_v2_theme`（不与 v1 `webhmi_theme` 耦合） | 设计标准 D1/D7/D9；原型令牌名即 `--iot-*` |
| **D6 图标** | 内联 SVG sprite + `<Icon name>` 组件；图标集与原型一一对应；禁止 emoji/图标字体/外链 SVG；装饰性图标 `aria-hidden="true"` | 原型 2026-12-26 图标化改造；零外部请求 |
| **D7 路由** | history 模式；业务路由 12 个 + `/login` + 404；旧路由重定向：`/dashboard→/overview`、`/telemetry→/data`、`/collectors→/instances`、`/lua→/scripts`、`/diagnostics→/syslogs` | 设计标准 §6.1/§6.2；保持旧链接可用 |
| **D8 API 层** | 按域拆 `frontend/src/v2/api/<domain>.ts`（拟新增），类型与归一化集中在 `api/http.ts`/`api/types.ts`（拟新增）；错误统一为 `{code,message,details}`；能力位 `GET /api/v1/plugins.capabilities` 控制市场/集成/历史入口 | rest-api 是契约权威；v1 已有 `apiFetch` 可复用 |
| **D9 测试** | TDD 红→绿→重构；Vitest（jsdom）覆盖纯函数/组件/store；Playwright 覆盖关键旅程；真实 API 只读冒烟；视觉基线取**实现后的应用**，不与原型做像素 diff | 原型是 mock，数据不同；像素 diff 会产生噪声。对照靠 §10.3 清单 + 同视口截图 |
| **D10 数据隔离** | e2e 只使用 `auv2-*` 前缀资产并清理；真实只读冒烟默认 `RSIOT_PROXY_TARGET=http://127.0.0.1:20000`（开发凭据 `admin/admin`）；写路径只打一次性实例 `127.0.0.1:20990` | 本机 20000 是长期开发数据，不得污染；AGENTS.md 数据采集面约定 |
| **D11 分支/提交** | 预授权：`feature/admin-ui-v2` 集成分支与 `auv2/T<n>` 任务分支内创建 worktree、提交、快进合并；**禁止** push、merge `master`、force-push、删除他人分支 | 用户要求全程无人确认；提交范围在计划内可审计 |
| **D12 范围裁剪** | 原型没有的 v1 能力不进 v2：AI 助手抽屉、工业驾驶舱、诊断中心、旧采集器页；HMI/组态、云端发布账户、3D 不在范围 | 「完全实现一样的前端」以原型为准；删除项在 T14 前登记为 follow-up，不阻塞 |

---

## 2. 现状与缺口（为什么需要本计划）

**已有资产**

- 设计标准 v1：令牌表（§4）、组件规则（§5）、信息架构 v2（§6）、集成插件方案（§6.5）；状态 `accepted`（2026-12-26 实施基线，见该文档头部）。
- 原型：`docs/designs/2026-12-24-admin-ui-redesign-prototype.html`，纯静态 + mock 数据 + 无外部请求；2026-12-26 已完成图标化改造（导航前置图标、去掉菜单名右侧补充字符、页面/按钮/抽屉/弹窗图标）。
- 后端：G1–G8 与 V2B 的 P0/P1 已落地（告警 ack/filter、日志实例过滤、`rw`、QLY、插件 schema、脚本/模型目录、集成注册表、`rtdata/summary`、`level_exact` 等）；契约见 [rest-api.md](../reference/rest-api.md)。
- v1 前端：Vue 3.5 + Pinia + vue-router + Vite + Vitest；21 个测试文件 / 242 个测试全绿（2026-12-26 实测）；现有 8 个路由与青蓝渐变视觉，和原型不是同一套。
- 设计标准文档、索引、任务跟踪规范、文档门禁均已具备。

**缺口（本计划补齐）**

| # | 缺口 | 本计划对应 |
|---|---|---|
| 1 | 没有可执行的任务分解、依赖、并行写集与逐任务验收 | §7 任务表（AUV2-T0–T14） |
| 2 | 没有前端架构定稿（目录、路由、状态、API 层、样式作用域、复用边界） | §3 目标架构 |
| 3 | 没有 TDD 工作流、测试金字塔、mock 策略、e2e 隔离、视觉对照方法 | §6 TDD 与测试策略 |
| 4 | 没有约束/非目标/预裁决，Agent 会因「待确认」停下 | §1 裁决表 + §8 约束 + §9 非目标 |
| 5 | 没有跨会话/多 Agent 交接协议（认领、分支、合并、回写、阻塞） | §10 Agent 交接协议 + 附录 A 启动指令 |
| 6 | 原型是 mock，不是可运行应用；缺空态/加载态/错误态/真实 API 对接 | §5 API 契约与数据映射 + 各任务验收 |
| 7 | 设计标准 §10 仍有待裁决项 | §1 D1–D12 已锁定实施基线；设计标准头部已回写 |

---

## 3. 目标架构（定稿）

### 3.1 目录结构（阶段 A）

```text
frontend/
  v2.html                         # 阶段 A 独立入口（拟新增）
  index.html                      # 阶段 B 切换为 v2 入口
  playwright.config.ts            # 拟新增；复用本机 Chromium（CHROME_PATH）
  vitest.v2.config.ts             # 拟新增；jsdom + coverage
  src/
    v2/
      main.ts                     # 拟新增；createApp + Pinia + router + tokens
      App.vue                     # 拟新增；RouterView + 全局 Toast/确认层
      router.ts                   # 拟新增；12 业务路由 + login + 404 + 旧路由重定向
      styles/
        tokens.css                # 拟新增；--iot-* 令牌（浅/深）
        base.css                  # 拟新增；reset/排版/滚动条/焦点环/减动效
      lib/
        icons.ts                  # 拟新增；图标名注册表（与原型 sprite 一致）
        format.ts                 # 拟新增；数字/时间/字节/质量格式化
        theme.ts                  # 拟新增；rsiot_admin_v2_theme，默认 light
      components/
        ui/                       # 拟新增；Icon/Button/Badge/Card/Tag/Kpi/Chip/Search/
                                  #       EmptyState/Toast/Segmented/Tabs/Table/Drawer/
                                  #       Modal/PageHead/Skeleton
        layout/                   # 拟新增；AppShell/Sidebar/Topbar/Breadcrumb
        domain/                   # 拟新增；overview/instances/data/alarms/control/
                                  #       syslogs/models/scripts/market/integrations/
                                  #       config/design
      views/                      # 拟新增；路由级薄壳（T4 先建占位，各任务替换）
      api/
        http.ts                   # 拟新增；apiFetch 封装 + 错误归一化 + 401
        types.ts                  # 拟新增；跨域共享类型
        overview.ts ...           # 拟新增；按域拆（各任务新增）
      stores/                     # 拟新增；按域拆（各任务新增）
      test/
        mount.ts                  # 拟新增；@vue/test-utils 挂载 helper
        apiMock.ts                # 拟新增；fetch stub + fixtures
        fixtures/                 # 拟新增；与原型 mock 对齐的 JSON
```

阶段 B（T14）：`frontend/index.html` 指向 `src/v2/main.ts`（拟新增，或把 v2 提升为 `frontend/src/main.ts`），删除 `src/views/{Overview,IndustryDashboard,Telemetry,Collectors,Diagnostics,Control,Lua,DeviceModels}.vue` 与 `src/components/{layout,monitor,devmeta,lua,chat}/`；保留 `src/api/fetch.ts`、`src/stores/auth.ts`、`src/lib/*` 等共享模块；拟新增 `frontend/README.md` 记录入口与命令。

> **实施偏差（2026-12-26，T1，§11 D-01）**：按用户启动指令「为 v2 创建新的前端文件夹」，v2 实作于与 `frontend/` 平级的独立工程 `frontend-v2/`，不上面的 `frontend/src/v2/`。
> 路径映射：`frontend/src/v2/*` → `frontend-v2/src/*`；`frontend/v2.html` 取消（v2 自有 `frontend-v2/index.html`）；`frontend/vite.config.ts` 不改（v2 自带 `RSIOT_PROXY_TARGET` 代理）。
> 阶段 B（T14）的切换目标相应改为「gateway 指向 `frontend-v2/dist`，v1 目录归档或删除」。

**运行入口**：阶段 A dev 用 `cd frontend && npm run dev` → `http://127.0.0.1:5173/v2.html`；e2e 用 `npx playwright test`（自动起 Vite `127.0.0.1:5296`，baseURL `/v2.html`）；阶段 B 后 `/` 即 v2。Vite 代理目标由 `RSIOT_PROXY_TARGET` 控制（缺省 `http://127.0.0.1:8080` 保持 v1 行为；真实冒烟设 `http://127.0.0.1:20000`），T1 负责把该 env 接入 `frontend/vite.config.ts`。

### 3.2 路由表

| 路由 | 视图 | 说明 |
|---|---|---|
| `/login` | `LoginView.vue` | v2 令牌风格；JWT + cookie（复用 v1 auth store） |
| `/overview` | `OverviewView.vue` | 总览：KPI / 数据链路 / 活跃告警 / 实例状态 |
| `/instances` | `InstancesView.vue` | 实例：角色五 Tab + 协议族 + 表格 + 详情抽屉 + 增删改 |
| `/data` | `DataView.vue` | 数据：设备宫格 + 实时抽屉 + 下置/单点历史 + 历史 Tab |
| `/alarms` | `AlarmsView.vue` | 告警：等级/确认态筛选、ack/clear/批量 |
| `/control` | `ControlView.vue` | 控制：写点位/下发指令 + 预览 + 确认 + 会话记录 |
| `/models` | `ModelsView.vue` | 设备模型 / 设备注册双 Tab |
| `/scripts` | `ScriptsView.vue` | 本地脚本 / 已安装托管包双 Tab |
| `/market` | `MarketView.vue` | 脚本市场 / 设备模型市场双 Tab |
| `/syslogs` | `SyslogsView.vue` | 系统日志：订阅/级别/实例/关键字 |
| `/integrations` | `IntegrationsView.vue` | 外部集成：卡片 + 详情抽屉五 Tab |
| `/config` | `ConfigView.vue` | 系统配置只读/脱敏 |
| `/design` | `DesignView.vue` | 设计规范：令牌/组件样例/对比度 |
| `/:pathMatch(.*)*` | `NotFoundView.vue` | 404 |

旧路由重定向（T4）：`/dashboard→/overview`、`/telemetry→/data`、`/collectors→/instances`、`/lua→/scripts`、`/diagnostics→/syslogs`。

### 3.3 状态与数据流

- **服务端状态**：按域拆 Pinia store（`useOverviewStore` 等，拟新增），只缓存当前域需要的数据；不复制 v1 的全局 monitor 大 store。
- **实时**：`useRealtimeStore`（拟新增）封装 `EventSource('/api/v1/events')`：`log/packet/state/rtdata/alarm/integration` 帧；断线指数退避重连；登出/离开路由关闭；测试用可注入的 fake emitter（不依赖真实 SSE）。
- **会话态**：控制页「最近操作」、抽屉展开态、筛选条件放组件本地或 store，不持久化到 localStorage；主题持久化单独走 `lib/theme.ts`。
- **API 层**：`api/http.ts`（拟新增）基于 v1 `apiFetch`，统一：Bearer 注入、JSON/FormData、`{error:{code,message,details}}` 归一化、旧接口纯文本/`200+status:error` 兼容、401 → login、`AbortController` 超时。域模块只做类型化端点函数，不含 UI 逻辑。
- **能力位**：`GET /api/v1/plugins` 的 `capabilities` 决定市场/集成动作/历史是否可用；不可用时显示原因而非报错。

### 3.4 复用清单（阶段 A 不修改 v1）

| 复用 | 位置 | 用途 |
|---|---|---|
| `apiFetch` | `frontend/src/api/fetch.ts` | Bearer/Content-Type/FormData 处理 |
| `useAuthStore` | `frontend/src/stores/auth.ts` | 登录/登出/JWT 镜像/cookie 自愈 |
| `pluginSchemas` | `frontend/src/lib/pluginSchemas.ts` | 实例表单 schema 本地镜像（后端优先） |
| `usePluginSchemaStore` | `frontend/src/stores/pluginSchema.ts` | 后端 schema 加载/回退 |
| `historyQuery` | `frontend/src/lib/historyQuery.ts` | 历史查询参数构造/钳制 |
| `tagops` | `frontend/src/lib/tagops.ts` | 标签覆盖/批量操作纯函数 |
| `devmeta` | `frontend/src/lib/devmeta.ts` | 模型/设备类型与校验 |
| `useDevregStore` / `useLuaStore` | `frontend/src/stores/{devreg,lua}.ts` | 设备注册/脚本域 API（按需复用，UI 由 v2 重写） |
| 主题**不复用** | `frontend/src/lib/theme.ts` | v1 默认深色且键为 `webhmi_theme`；v2 按 D5 独立实现 |

> 阶段 B 删除 v1 视图时，保留上表共享模块；如发现共享模块与 v2 类型冲突，以 v2 新类型为准并在 §11 登记。

### 3.5 样式与图标

- 令牌取值**只认设计标准 §4**；`tokens.css` 逐项映射为 `--iot-*`（原型同名）。新增语义必须先加令牌，禁止在组件写 `#xxxxxx`/`rgb()`。
- 组件规则只认设计标准 §5：按钮 32/28、表格行 36（紧凑 32）、抽屉 480/880、徽标文字+色点、空态说明「为什么空+下一步」。
- 图标：`lib/icons.ts` 注册原型 sprite 的全部图标名；`Icon.vue` 渲染 `<svg><use href="#i-..."></use></svg>`；sprite 在 `App.vue` 内联一次；图标名缺失时测试失败（不静默渲染空 svg）。
- 深色：`.app[data-theme="dark"]` 覆盖令牌；`color-scheme: dark`；阴影/边框同步；不做「半套深色」。
- 响应式：≤880px 侧栏转横向滚动导航、KPI 2 列、双栏转单列、表格横向滚动、抽屉全宽；≤480px 页头操作换行。
- 减动效：`@media (prefers-reduced-motion: reduce)` 关闭过渡/动画。

---

## 4. 页面与交互对照（原型 → 实现）

> 本节是「做什么」的清单；每条在 §7 对应任务里有测试起点。文案以原型 HTML 为准，**不得改写/翻译/精简**。

| 视图 | 必须实现的原型行为 |
|---|---|
| 壳层 | 3 组导航（监控/模型与脚本/系统）+ 设计规范页脚入口；菜单名前置图标、无右侧补充字符；面包屑；顶栏开发环境标签/网关 ID/主题切换/用户标记；≤880px 横向导航 |
| 总览 | 4 个 KPI（采集实例/实时点位/活跃告警/采样吞吐）+ sparkline；数据链路四节点（现场设备→采集实例→lux 实时库→Chronix 历史）；活跃告警列表；实例状态表；刷新按钮 |
| 实例 | 角色 Tab（采集/加工/北向/外部插件/系统）+ 计数；采集协议族 chips；状态 chips + 搜索；表格（实例/插件/目标/周期/状态/操作）；详情抽屉（概览/绑定设备/运行日志/通讯报文）；新建/编辑抽屉（基本信息/分段参数/设备绑定双模式/按模型批量生成）；删除级联确认；外部实例一次性 token |
| 数据 | 设备宫格（ID/模型来源/在线/2 关键值/点数/更新/告警）；设备抽屉（实时表：选择/变量/描述/数值/时间戳/质量/操作）；行内下置面板（可写校验/当前值/写入值/回执开关/结果）；行内历史面板（60/300/600s + min/avg/max/末值）；多选→历史页；历史 Tab（设备/变量/范围/聚合/间隔/查询；趋势图/表格；质量标记） |
| 告警 | 等级 chips（P1/P3/P4）+ 确认态 chips + 搜索；表格（等级/键/消息/来源实例/设备/次数/首次触发/确认态/操作）；行确认/清除；批量确认；空态 |
| 控制 | 目标实例/设备；写点位（变量仅可写/协议地址/写入值/回执开关）；下发指令（模板/命令/JSON 载荷/合法性提示）；请求预览；二次确认；最近操作（会话态）；只读点禁用原因 |
| 系统日志 | 订阅开关；级别 chips；实例下拉；关键字；跟随最新；日志流；导出 |
| 设备模型 | 设备模型/设备注册双 Tab；平台同步状态条；模型表（模型/来源/版本/点数/引用/同步/编辑/操作）；新建/编辑模型抽屉（基本信息/实例化参数/标签模板表）；平台托管只读 + 复刻/解除托管；申请发布占位；设备注册表 + 批量升级向导 |
| 脚本 | 本地脚本/已安装托管包双 Tab；本地脚本表（脚本/角色/版本/引用/操作）；新建/编辑抽屉（名称/模板/`-- @role`/CodeMirror/版本/回滚/运行反馈：日志/数据/告警/报文）；已安装包表（包/版本/信任/引用/修改/操作）；包详情（声明/预检/参数/README/文件哈希）；复刻/解除托管 |
| 市场 | 脚本市场/设备模型市场双 Tab；各自源状态条（Hub 渠道/时间戳/刷新；DMP 投影/型号/同步/刷新）；子类型 chips；状态 chips；排序；卡片/列表切换；搜索；安装预检；模型抽屉；复刻/解除托管；我的发布占位 |
| 外部集成 | 说明条；状态 chips + 搜索；集成卡片（图标/名称/id·版本/状态/描述/能力/运行方式/摘要/安全门禁/配置）；新增集成占位卡；详情抽屉（概览/配置/运行/日志/清单）；mole 隧道表与子域名；vnt2 实例/对端/订阅码/TOML；安全门禁；危险动作二次确认 |
| 系统配置 | 服务/存储/脚本与包/设备模型平台/北向与日志五组只读脱敏；导出；开发弱凭据警示 |
| 设计规范 | 颜色令牌/字号与间距/对比度实算/组件样例；查看标准文档按钮 |
| 登录/404 | 登录：账号/密码/提交/错误提示（原型无，按令牌补最小实现）；404：返回总览 |

---

## 5. API 契约与数据映射

> 契约唯一权威是 [rest-api.md](../reference/rest-api.md)。本节只列本任务直接用到的端点与**已核实事实**，Agent 不必重新勘察；字段形状以 rest-api 为准。

### 5.1 视图 → 端点

| 视图 | 端点（方法 路径） | 备注 |
|---|---|---|
| 登录 | `POST /api/v1/user/login`、`POST /api/v1/user/logout`、`GET /api/v1/user/checktoken` | JWT + HttpOnly cookie；SSE 用 cookie |
| 总览 | `GET /api/v1/sysstatus`、`GET /api/v1/inst/roster`、`GET /api/v1/alarms`、`GET /api/v1/rtdata/summary` | KPI 与链路 |
| 实例 | `GET /api/v1/inst/roster`、`GET /api/v1/inst/stats`、`POST /api/v1/inst/set`、`POST /api/v1/inst/delete`、`POST /api/v1/startinst`、`POST /api/v1/stopinst`、`POST /api/v1/lua/reload`、`GET /api/v1/plugins`、`GET /api/v1/logs/recent`、`POST /api/v1/inst/trace`、`GET/DELETE /api/v1/inst/trace` | 外部实例 token 在 `inst/set` 响应 |
| 数据 | `GET /api/v1/rtdata/summary`、`GET /api/v1/rtdatas`、`GET /api/v1/tags`、`GET /api/v1/history`、`POST /api/v1/history/batch`、`GET /api/v1/history/stats`、`POST /api/v1/command/send` | 质量位：cell 第 4 位 `[q,reason?]`；`rw` 来自 `/tags` |
| 告警 | `GET /api/v1/alarms`、`POST /api/v1/alarms/ack`、`DELETE /api/v1/alarms?key=` | ack/clear 分离；SSE `alarm` |
| 控制 | `POST /api/v1/command/send`、`GET /api/v1/inst/roster`、`GET /api/v1/tags` | ack 12s：200/422/503/504/404 |
| 系统日志 | `GET /api/v1/logs/recent`、`GET /api/v1/events` | `level_exact`、`inst_id`；SSE `log` |
| 设备模型 | `GET /api/v1/devmodels`、`POST /api/v1/devmodel/set\|update\|clone\|delete`、`GET /api/v1/devmodel/{id}/export`、`GET /api/v1/devreg`、`POST /api/v1/devreg/set\|batch\|delete\|retarget`、`GET /api/v1/sync/status`、`POST /api/v1/sync/detach` | 平台托管只读；clone 去 provenance |
| 脚本 | `GET /api/v1/lua/scripts?detail=1`、`GET/POST /api/v1/lua/script`、`POST /api/v1/lua/script/save\|validate\|rollback`、`GET /api/v1/lua/script/versions`、`GET /api/v1/lua/packages`、`GET /api/v1/lua/packages/{name}`、`POST /api/v1/lua/packages/{name}/detach\|clone\|rollback`、`POST /api/v1/lua/packages/sync`、`POST /api/v1/lua/packages/pack` | validate 仅编译；pack 本地打包 |
| 市场 | `GET /api/v1/lua/packages/catalog`、`GET /api/v1/devmodel/catalog`、`POST /api/v1/devmodel/pull`、`POST /api/v1/lua/packages/sync`、`GET /api/v1/sync/status`、`POST /api/v1/devmodel/clone`、`POST /api/v1/lua/packages/{name}/clone` | 不可达 502 `catalog_unreachable`；能力位控制入口 |
| 外部集成 | `GET /api/v1/integrations`、`GET /api/v1/integrations/{id}`、`PUT /api/v1/integrations/{id}/config`、`POST /api/v1/integrations/{id}/actions/{action}`、`GET /api/v1/integrations/{id}/logs`、`GET /api/v1/integrations/{id}/view/{panel}`、`GET /api/v1/events` | secret 只写不回显；409/502 语义 |
| 系统配置 | `GET /api/v1/config` | 已脱敏；覆盖层已并入 |
| 设计规范 | 无（静态） | 令牌/组件样例 |

### 5.2 已核实契约（子代理不必重查）

| 事实 | 证据 / 口径 |
|---|---|
| 鉴权 | JWT Bearer + HttpOnly cookie；登录 `POST /user/login` 下发 token + Set-Cookie；401 → `/login`；SSE 依赖 cookie |
| 错误信封 | 新端点 4xx/5xx 返回 `{error:{code,message,details?}}`；部分旧端点返回纯文本或 `200 {status:"error"}`；`api/http.ts` 统一归一化，UI 只处理 `{code,message,details}` |
| 能力位 | `GET /api/v1/plugins` 返回 `capabilities`：`devmodel_market`、`lua_package_market`、`lua_stdlib_sync`、`integrations_actions`（随 `lua-http`）、`history`（随 `history` feature）；前端据此显示/禁用并给原因 |
| SSE | `GET /api/v1/events`：`event: log\|packet\|state\|rtdata\|alarm\|integration`，`data: <json>`；cookie 鉴权；断线退避重连；登出关闭 |
| 实例 | `GET /inst/roster` = 配置全集 ∪ 运行态，含 `state`；`inst/set` 成功可带 `plugin_token`（仅外部实例、只显示一次）；`inst/delete` 级联清理 |
| 实时/历史 | `/rtdatas` cell = `[ts,localTime,value]` 或 `[ts,localTime,value,[quality,reason?]]`；`/history/batch` 一次多序列；`/history/stats` 给 `last_quality`；质量缺失 = good |
| 可写性 | `/tags` effective 每 tag 带 `rw:"r"\|"rw"`；只读点前端禁用「下置」并提示；插件写门禁仍独立拒绝 |
| 告警 | `GET /alarms` 支持 `level/source/ack/devid/q/limit`；`POST /alarms/ack` 幂等；`DELETE /alarms?key=` 清除；P1/P3/P4 是展示映射 |
| 模型/设备 | `devmodel/set` create-only；`update` 整包替换 + 引用预检；`clone` 去 provenance；`devreg/retarget` 整批原子；平台托管只读 |
| 脚本 | `lua/script/validate` 仅编译不执行；`packages/pack` 本地打包；`packages/{name}/clone` 整包复制；`detach` 转 local |
| 集成 | `PUT config` secret 明文只写不回显；`clear_*` 显式清除；动作 409 前置不满足、502 上游失败；`view/{panel}` 未知面板 404 |

### 5.3 数据映射与错误态

- 每个视图必须有 **loading / empty / error** 三态；错误文案可行动（「Hub 不可达：检查 catalog_url/网络」而非「请求失败」）。
- 列表为空时给「为什么空 + 下一步」；权限/能力位缺失时禁用入口并显示原因。
- 所有时间用 `Intl.DateTimeFormat('zh-CN')` + 本地时区；数字用 `Intl.NumberFormat('zh-CN')` + tabular-nums；字节/单位按原型文案。
- 质量位：`good` 不显示标记；`uncertain/bad` 显示原因（`BadTimeout` 等），历史表格用 ⚠ + 原因。
- 任何密钥字段（`*_token`、`*_password`、`jwt_secret`）只显示 `***`/「已配置」，绝不回显明文；表单 secret 留空=保持，显式清除=清空。

---

## 6. TDD 工作流与测试策略

### 6.1 红→绿→重构（每个任务）

1. **先写失败测试**：测试名描述行为（中文/英文均可），断言用户可见结果，不断言实现细节。
2. **跑红**：`cd frontend && npm run test -- --run <pattern>`，确认失败原因正确（不是环境错误）。
3. **最小实现**：只写让测试通过的代码；不提前抽象。
4. **跑绿**：相关测试 + `npx vue-tsc --noEmit`。
5. **重构**：消除重复/命名；再跑绿。
6. **任务级门禁**：`npm run test -- --run`、`npm run build`、`npx playwright test --grep <task>`（如适用）、`git diff --check`。
7. **提交**：`feat(auv2): <说明>（AUV2-T<n>）`；一个任务可拆多个提交，但每个提交必须绿。

### 6.2 测试金字塔

| 层 | 工具 | 覆盖 | 门禁 |
|---|---|---|---|
| 单元 | Vitest + jsdom | `src/v2/lib/*` 纯函数（格式化/校验/映射/查询构造/图标注册）、`api/http.ts` 错误归一化 | 每个纯函数至少 1 正常 + 1 边界 |
| 组件 | Vitest + `@vue/test-utils`（拟新增） | UI 基元、域组件、抽屉/弹窗/表单 | 每个组件至少 1 行为 + 1 a11y 断言 |
| Store | Vitest | 每个域 store 的加载/成功/失败/空态；SSE fake emitter | 每个 store 至少 3 条路径 |
| 契约 | Vitest/Playwright | `api/<domain>.ts` 对 fixtures 的请求形状/响应映射/错误码 | 每个域至少 1 组 |
| E2E | Playwright + Chromium | 登录→总览→实例→数据→告警→控制→模型→脚本→市场→集成→配置；关键写操作；深色/窄屏 | 每条关键旅程 1 spec |
| 真实冒烟 | Playwright | `RSIOT_PROXY_TARGET` 只读：登录→总览→实例列表→告警列表→`/config` 脱敏 | 不写数据；无 `RSIOT_PROXY_TARGET` 时 skip 并说明 |
| 视觉 | Playwright screenshot | 12 路由 × 1440×900/390×844 × 浅/深 | 基线为实现应用自身；首次由 Agent 对照 §12.3 清单确认后生成 |
| A11y | `@axe-core/playwright`（拟新增） | 关键页面 | 0 critical/serious；manual 键盘走查记录 |

### 6.3 覆盖率与依赖

- 新增 devDependency（仅测试）：`@vue/test-utils`（MIT）、`@playwright/test`（Apache-2.0）、`@vitest/coverage-v8`（MIT）、`@axe-core/playwright`（MPL-2.0）。版本由 npm 解析并锁入 `package-lock.json`；许可证/版本写入拟新增 `frontend/README.md`（T14）。
- 覆盖率阈值（`vitest.v2.config.ts`）：`src/v2/lib`、`src/v2/stores`、`src/v2/components/ui` 行覆盖 ≥80%；`src/v2/views`/`domain` ≥60%；未达标不得合并。
- 生产依赖**不新增**；如确需，先在 §11 登记理由/许可证/替代方案，再实施。
- Playwright 复用本机 Chromium：`CHROME_PATH=/home/ncpe/.local/bin/chromium`（与 hmi-studio-v2 同法），不下载浏览器。

### 6.4 测试数据与隔离

- 单元/组件 fixtures：`src/v2/test/fixtures/*.json`，形状对齐 rest-api；**优先复用原型 mock 数据**（设备名/实例名/告警键）以便视觉对照；数值可静态。
- E2E：Playwright `page.route('**/api/v1/**', ...)` 按 fixtures 响应；`page.addInitScript()` 注入 fake `EventSource`（可发 `log/rtdata/alarm/integration` 帧）；不依赖真实后端。
- 真实冒烟：只读；默认 `RSIOT_PROXY_TARGET=http://127.0.0.1:20000`，凭据 `admin/admin`（开发环境已知取舍，见 AGENTS.md）；不执行任何写操作。
- 写路径 E2E：只打一次性实例 `RSIOT_E2E_BASE=http://127.0.0.1:20990`；实例由 `scripts/e2e-rsiot.sh`（T14 拟新增）用临时 data_dir 启动，测试结束清理；所有资产以 `auv2-` 前缀。
- 任何测试不得读取/写入 `/home/ncpe/iot-git/rs-iot/data/` 或长期 lux。

### 6.5 视觉对照方法

- 基线：实现后的应用在固定视口（1440×900、390×844）与固定 fixtures 下截图；浅/深各一套；存 `frontend/e2e/__screenshots__/`（拟新增）。
- 对照：Agent 打开原型同路由截图（`file://...#<view>`）与实现截图并排，按 §12.3 清单逐项核对；差异分为「必须修」（布局/颜色/图标/文案/交互缺失）与「可接受」（真实数据不同、字体渲染亚像素）。
- 不做原型 vs 实现的像素 diff：原型是静态 mock，数据/字体渲染不同，噪声大于信号。
- 视觉回归：`npx playwright test --grep @visual`；基线更新必须附「为何变」的说明，不得盲更。

---

## 7. 任务分解（AUV2-T0–T14）

> 状态列：`todo` / `doing` / `done` / `blocked`。**只有集成分支上的本表是权威**；任务分支不改本表，合并后由执行者回写。每行的「TDD 起点」是先红的测试，不是实现顺序的唯一约束。

### 7.1 任务表

| ID | 任务 | 依赖 | 主要写集（相对 `frontend/`） | TDD 起点（先红） | 状态 |
|---|---|---|---|---|---|
| **T0** | 计划/标准基线：本文档、设计标准状态回写、索引、AGENTS 指针 | — | `docs/designs/2026-12-26-admin-ui-v2-implementation-plan.md`、`docs/designs/2026-12-24-frontend-design-system.md`、`docs/README.md`、`AGENTS.md` | `python3 scripts/check_docs.py` 通过；索引状态与头部一致 | done（2026-12-26） |
| **T1** | 脚手架与测试基建：`v2.html`、`src/v2/{main.ts,router.ts,App.vue}`、Vitest/Playwright 配置、`api/http.ts`、`api/types.ts`、`test/{mount,apiMock}.ts`、依赖安装 | T0 | `v2.html`（拟新增）、`src/v2/main.ts`（拟新增）、`src/v2/router.ts`（拟新增）、`src/v2/App.vue`（拟新增）、`src/v2/api/http.ts`（拟新增）、`src/v2/api/types.ts`（拟新增）、`src/v2/test/*`（拟新增）、`vitest.v2.config.ts`（拟新增）、`playwright.config.ts`（拟新增）、`frontend/vite.config.ts`（接 `RSIOT_PROXY_TARGET`）、`package.json`、`package-lock.json` | `router.test.ts`：12 业务路由 + login + 404 + 5 条旧路由重定向；`http.test.ts`：错误信封/纯文本/401 归一化；空 Playwright 项目可启动 | done（2026-12-26，实作于 `frontend-v2/`，见 §11 D-01） |
| **T2** | 令牌/基础样式/图标：`tokens.css`、`base.css`、`lib/icons.ts`、`components/ui/Icon.vue` | T1 | `src/v2/styles/tokens.css`（拟新增）、`src/v2/styles/base.css`（拟新增）、`src/v2/lib/icons.ts`（拟新增）、`src/v2/components/ui/Icon.vue`（拟新增） | `tokens.test.ts`：令牌键齐全/深色覆盖/无裸色值；`icons.test.ts`：原型图标名全部注册、`Icon` 缺名即失败 | done（2026-12-26，`frontend-v2/`） |
| **T3** | UI 基元：Button/Badge/Card/Tag/Kpi/Chip/Search/EmptyState/Toast/Segmented/Tabs/Table/Drawer/Modal/PageHead/Skeleton | T2 | `src/v2/components/ui/*`（拟新增） | 每个基元 1 个行为测试 + 1 个 a11y 断言（角色/标签/键盘/禁用原因）；`Table` 空态/排序/横向滚动 | done（2026-12-26，`frontend-v2/`） |
| **T4** | 壳层/路由/登录/主题/响应式：AppShell/Sidebar/Topbar/Breadcrumb、LoginView、NotFoundView、主题切换、auth guard、旧路由重定向、**全部业务路由占位视图** | T3 | `src/v2/components/layout/*`（拟新增）、`src/v2/views/{Login,NotFound}View.vue`（拟新增）、`src/v2/views/*View.vue` 占位（拟新增）、`src/v2/router.ts`、`src/v2/lib/theme.ts`（拟新增） | `shell.e2e.spec.ts`：12 路由可达/激活态/图标/无右侧补充字符/深色持久化/≤880px 横向导航；`auth.spec.ts`：未登录跳 login、401 回 login | done（2026-12-26，`frontend-v2/`） |
| **T5** | 总览：KPI/sparkline/数据链路/活跃告警/实例状态/刷新/三态 | T4 | `src/v2/views/OverviewView.vue`、`src/v2/components/domain/overview/*`（拟新增）、`src/v2/api/overview.ts`（拟新增）、`src/v2/stores/overview.ts`（拟新增） | `overview.test.ts`：KPI 映射/告警计数/链路节点/空态/错误态；`overview.e2e.spec.ts` | done（2026-12-26，`frontend-v2/`） |
| **T6** | 实例：角色 Tab/协议族/状态筛选/表格/详情抽屉（日志/报文）/新建/编辑/删除/外部 token | T4 | `src/v2/views/InstancesView.vue`、`src/v2/components/domain/instances/*`（拟新增）、`src/v2/api/instances.ts`（拟新增）、`src/v2/stores/instances.ts`（拟新增） | `instances.test.ts`：角色/协议族筛选、schema 回退、设备绑定双模式、批量生成 `{n}`/步长、删除级联、token 只显示一次；`instances.e2e.spec.ts` | done（2026-12-26，`frontend-v2/`） |
| **T7** | 数据：设备宫格/实时抽屉/行内下置/单点历史/多选带入历史/历史查询+图表+表格+质量位 | T4 | `src/v2/views/DataView.vue`、`src/v2/components/domain/data/*`（拟新增）、`src/v2/api/data.ts`（拟新增）、`src/v2/stores/data.ts`（拟新增） | `data.test.ts`：cell 四元组/质量/只读点禁用/下置回执/历史参数钳制/多选带入；`data.e2e.spec.ts`（含 60/300/600s、聚合、双轴、图例显隐） | done（2026-12-26，`frontend-v2/`） |
| **T8** | 告警 + 控制 + 系统日志：ack/clear/批量；写点位/指令/预览/确认/会话记录；订阅/级别/实例/关键字/跟随 | T4 | `src/v2/views/{Alarms,Control,Syslogs}View.vue`、`src/v2/components/domain/{alarms,control,syslogs}/*`（拟新增）、`src/v2/api/{alarms,control,logs}.ts`（拟新增）、`src/v2/stores/*`（拟新增） | `alarms.test.ts`（ack 幂等/批量/筛选）、`control.test.ts`（可写点/载荷校验/12s 回执映射/会话记录）、`syslogs.test.ts`（level_exact/inst_id/SSE fake）；三条 e2e | done（2026-12-26，`frontend-v2/`） |
| **T9** | 设备模型 + 设备注册：双 Tab/同步状态/模型表/新建编辑抽屉/clone/detach/发布占位/设备表/批量升级 | T4 | `src/v2/views/ModelsView.vue`、`src/v2/components/domain/models/*`（拟新增）、`src/v2/api/models.ts`（拟新增）、`src/v2/stores/models.ts`（拟新增） | `models.test.ts`：平台托管只读/参数与标签模板校验/clone 去 provenance/retarget 冲突明细；`models.e2e.spec.ts` | done（2026-12-26，`frontend-v2/`） |
| **T10** | 脚本 + 已安装包：双 Tab/脚本表/编辑器（CodeMirror）/版本回滚/validate/运行反馈/包表/包详情/clone/detach | T4 | `src/v2/views/ScriptsView.vue`、`src/v2/components/domain/scripts/*`（拟新增）、`src/v2/api/scripts.ts`（拟新增）、`src/v2/stores/scripts.ts`（拟新增） | `scripts.test.ts`：`-- @role` 解析/模板骨架/validate 错误行号/版本 ts 排序/包 clone/detach；`scripts.e2e.spec.ts` | done（2026-12-26，`frontend-v2/`） |
| **T11** | 云端市场：双 Tab/源状态条/子类型/状态/排序/卡片列表/搜索/安装预检/模型抽屉/clone/detach/我的发布占位 | T4 | `src/v2/views/MarketView.vue`、`src/v2/components/domain/market/*`（拟新增）、`src/v2/api/market.ts`（拟新增）、`src/v2/stores/market.ts`（拟新增） | `market.test.ts`：两市场数据不混排/子类型切 Tab 复位/状态计数联动/未授权禁用/安装走 sync/pull；`market.e2e.spec.ts` | done（2026-12-26，`frontend-v2/`） |
| **T12** | 外部集成：卡片/详情五 Tab/配置 schema/secret/动作/日志/清单/安全门禁/确认 | T4 | `src/v2/views/IntegrationsView.vue`、`src/v2/components/domain/integrations/*`（拟新增）、`src/v2/api/integrations.ts`（拟新增）、`src/v2/stores/integrations.ts`（拟新增） | `integrations.test.ts`：manifest 驱动渲染/secret 只写不回显/动作可用性/409-502 映射/危险确认；`integrations.e2e.spec.ts` | done（2026-12-26，`frontend-v2/`） |
| **T13** | 系统配置 + 设计规范：五组只读脱敏/导出/令牌/组件样例/对比度 | T4 | `src/v2/views/{Config,Design}View.vue`、`src/v2/components/domain/{config,design}/*`（拟新增）、`src/v2/api/config.ts`（拟新增） | `config.test.ts`：脱敏/覆盖层/导出；`design.test.ts`：令牌样例与设计标准一致 | done（2026-12-26，`frontend-v2/`） |
| **T14** | 阶段 B 切换 + 收尾：`frontend/index.html`/`frontend/src/main.ts`/`frontend/src/router.ts` 切 v2、删除 v1 视图/组件、拟新增 `frontend/README.md`、旧路由重定向复核、全量门禁、视觉/a11y/包体、文档回写 | T5–T13 | `frontend/index.html`、`frontend/src/main.ts`、`frontend/src/router.ts`、删除 `frontend/src/views/*.vue` 与 `frontend/src/components/{layout,monitor,devmeta,lua,chat}/`、拟新增 `frontend/README.md`、`docs/README.md`、本文档 | `cutover.e2e.spec.ts`：默认入口即 v2、旧路由重定向、v1 视图不再被打包；`npm run build` + 全量 e2e + `just check` | done（2026-12-26；旧路由重定向由 `shell.spec.ts` 覆盖，切换为 gateway 部署动作，见 D-04） |

### 7.2 并行轨道与写集

| 轨道 | 任务 | 写集边界 |
|---|---|---|
| **F 基础** | T1–T4 | 配置、入口、路由、样式、图标、UI 基元、布局、登录/404、**全部视图占位**；共享文件唯一所有者 |
| **M 监控** | T5–T8 | `views/{Overview,Instances,Data,Alarms,Control,Syslogs}View.vue`、`components/domain/{overview,instances,data,alarms,control,syslogs}/*`、`api/{overview,instances,data,alarms,control,logs}.ts`、对应 stores/tests |
| **A 资产** | T9–T11 | `views/{Models,Scripts,Market}View.vue`、`components/domain/{models,scripts,market}/*`、`api/{models,scripts,market}.ts`、对应 stores/tests |
| **S 系统** | T12–T13 | `views/{Integrations,Config,Design}View.vue`、`components/domain/{integrations,config,design}/*`、`api/{integrations,config}.ts`、对应 stores/tests |
| **C 收尾** | T14 | 入口切换、v1 删除、README、文档回写、全量门禁 |

**并行规则**：F 先落地；M/A/S 在 T4 完成后可并行。共享文件（`router.ts`、`styles/*`、`lib/icons.ts`、`components/ui/*`、`api/http.ts`、`test/*`）只由 F 修改；M/A/S 只新增自己的文件。若确需改共享文件，先在集成分支做一个只改该文件的 `shared` 提交（说明原因），再开始任务；合并时后到者 rebase 并保留双方新增内容。

### 7.3 每个任务的完成定义（DoD）

- 该任务的「TDD 起点」测试已写且绿；相关单元/组件/store 测试绿。
- `npx vue-tsc --noEmit` 绿；`npm run build` 绿；`git diff --check` 绿。
- 视觉：该视图在 1440×900 与 390×844、浅/深四组截图已生成并对照 §12.3 清单；偏差已登记或修复。
- A11y：键盘可达、焦点可见、标签/角色正确、对比度达标；axe 0 critical/serious。
- 文档：任务行状态 `done`；头部 `实施/代码/测试/遗留` 已回写（阶段完成时）；提交信息带 `AUV2-T<n>`。

---

## 8. 约束（必须遵守）

1. **后端零改动**：不修改 `src/`、`crates/`、`Cargo.toml`、`config.example.toml`；端点缺失/契约不符时按 rest-api 实现前端降级，并在 §11 登记 `blocked`，继续其他任务。
2. **不改设计令牌取值**：令牌只认设计标准 §4；需要新语义先加令牌并写明映射，不得在组件写死颜色。
3. **不引入生产依赖**：不得新增 Element Plus/Tailwind/UnoCSS/图标字体/图表库/状态库；测试依赖仅限 §6.3 列表。
4. **不碰生产数据**：测试/冒烟不得写 `/home/ncpe/iot-git/rs-iot/data/` 或长期 lux；写路径只打 `127.0.0.1:20990` 一次性实例；资产前缀 `auv2-`。
5. **不提交密钥**：fixtures/截图/日志/提交信息不得含真实 token/密码/JWT；`admin/admin` 仅用于本机只读冒烟，不写入代码常量（用环境变量/测试 helper）。
6. **不 push / 不 merge master / 不 force-push**：只在 `feature/admin-ui-v2` 与 `auv2/T<n>` 分支操作；不删除他人分支；不 reset 用户改动。
7. **不改 v1 视图**（阶段 A）：v2 只新增文件；阶段 B 的删除集中在 T14 一次完成。
8. **不做「顺手优化」**：布局/文案/图标/交互与原型不一致即视为缺陷；性能/可维护性重构不得改变用户可见行为（除 §11 登记的偏差）。
9. **浏览器**：以最新 Chromium 为验收基线；Firefox/Safari 尽力兼容但不设门禁；不支持 IE。
10. **包体**：初始入口 ≤300 KB gzip；单路由 chunk ≤300 KB gzip（CodeMirror 编辑器路由允许 ≤400 KB）；总 `dist/` ≤12 MB；超出必须优化或登记偏差。
11. **A11y**：WCAG 2.1 AA（对比度/键盘/焦点/标签/角色/减动效）；状态不得只靠颜色；axe 0 critical/serious。
12. **文档**：每个任务结束必须回写 §7 状态；阶段结束回写头部；`python3 scripts/check_docs.py` 绿。

---

## 9. 非目标（明确不做）

- AI 助手抽屉/聊天面板（v1 有，原型无）。
- 工业驾驶舱、诊断中心、旧采集器页、旧 Lua 页（由 v2 视图取代）。
- HMI/组态编辑器、3D 运行页、大屏 Runtime 变体。
- 云端发布者账户/登录/提交流程（仅保留「我的发布/申请发布」占位与本地导出入口）。
- 后端新端点、数据库迁移、权限系统、双人复核、写保护白名单、审计持久化（原型标注为待后端）。
- i18n 多语言框架（中文单语；文案以原型为准）。
- 移动端原生 App/小程序。

---

## 10. Agent 交接协议（跨会话/多 Agent）

### 10.1 单一事实源

- **任务与状态**：本文档头部 + §7 任务表（只在集成分支 `feature/admin-ui-v2` 上修改）。
- **视觉/交互**：原型 HTML（唯一）。
- **令牌/组件规则**：设计标准 v1 §3–§6。
- **API 契约**：rest-api.md（唯一）。
- **验证命令**：[testing-and-verification.md](../guides/testing-and-verification.md) + 本文 §7。
- 不要通读全仓；不要从 `docs/README.md` 全表开始；不要凭记忆。

### 10.2 认领（原子）

```bash
cd /home/ncpe/iot-git/rs-iot
# 一次性：集成分支不存在则从 master 创建
git switch feature/admin-ui-v2 2>/dev/null || git switch -c feature/admin-ui-v2 master
# 选第一个 todo 且依赖全 done 的任务 T<n>；分支已存在 = 已被认领，选下一个
git worktree add ../rs-iot-auv2-T<n> -b auv2/T<n> feature/admin-ui-v2
cd ../rs-iot-auv2-T<n>
```

- 分支名 `auv2/T<n>` 就是认领锁；不要用文件锁/额外台账。
- 任务分支**不改** §7 任务表；合并后在集成分支回写。

### 10.3 单任务循环

1. 读 §7 该行 + §5 对应端点 + 原型对应视图。
2. 写失败测试（TDD 起点）→ 跑红。
3. 最小实现 → 跑绿 → 重构。
4. 任务级门禁：`npm run test -- --run`、`npx vue-tsc --noEmit`、`npm run build`、`npx playwright test --grep <task>`、`git diff --check`。
5. 提交：`feat(auv2): <说明>（AUV2-T<n>）`。
6. 合并（注意：`feature/admin-ui-v2` 已在主 worktree 检出，不能在任务 worktree 里 switch 过去）：
   ```bash
   # 在任务 worktree 内：把任务分支 rebase 到最新集成分支
   git rebase feature/admin-ui-v2
   # 回到主 worktree（集成分支所在）快进合并
   git -C /home/ncpe/iot-git/rs-iot merge --ff-only auv2/T<n>
   ```
7. 回写：在集成分支编辑本文档 §7 该行 `done`，并在头部 `实施` 追加 `YYYY-MM-DD <commit> T<n>`；如阶段完成，更新 `代码/测试/遗留`；`python3 scripts/check_docs.py`；提交 `docs(auv2): T<n> done（AUV2-T<n>）`。
8. 清理：`git worktree remove ../rs-iot-auv2-T<n>`、`git branch -d auv2/T<n>`。
9. 继续下一个 `todo` 任务。

### 10.4 阻塞处理（不停下等人）

- 端点缺失/契约不符：按 rest-api 实现前端降级（禁用入口/占位/明确错误文案），在 §11 登记 `blocked`，继续下一个独立任务。
- 测试环境不可用（如 20000 未启动/20990 起不来）：记录证据，跳过真实冒烟并标记 `skipped`，继续；**不得**用重跑掩盖。
- 依赖冲突/合并冲突：rebase 后按「保留双方新增、不删他人条目」解决；重跑全量门禁。
- 设计歧义：选择最贴近原型的方案，登记 §11 `deviation`，继续。
- 连续 3 轮同一问题修复失败：停止改代码，记录最可疑假设与一个诊断实验，换下一个任务；最终报告列出。
- 所有 `blocked/deviation` 必须有复现命令/输出/文件行号；没有证据不得写。

### 10.5 汇报格式（每次会话结束）

```
任务号：AUV2-T<n>（本次推进）
状态变化：todo → doing → done / blocked；文档是否已回写
改动摘要：<文件/行为，3–6 条>
验证证据：<命令 + 真实输出尾部；e2e/截图路径>
风险/未覆盖：<未测路径/已知偏差/环境限制>
下一步：AUV2-T<m> + 一句话
```

### 10.6 停止条件

- 全部 T1–T14 `done`，§12.3 视觉清单与 §6 门禁全绿，文档回写 `implemented` → 停止并输出最终报告。
- 或：所有剩余任务均 `blocked` 且无可独立推进任务 → 停止并输出阻塞清单（含证据）。
- 不得因为「不确定/需要确认」停止；预裁决已覆盖常见分歧。

---

## 11. 阻塞与偏差登记

> 初始为空；Agent 按 `blocked` / `deviation` / `skipped` 追加。每条必须有证据与决策；没有证据不得写。

| ID | 任务 | 类型 | 现象/偏差 | 证据 | 决策/影响 | 状态 |
|---|---|---|---|---|---|---|
| D-02 | T4 | deviation | 用户标记（顶栏字母圆标）兼作登出入口；原型无登出交互 | 原型顶栏仅展示用户标记；无登出路径会导致会话无法切换 | 保持原型视觉（圆标不变），点击=登出并回 /login；`auth.spec.ts` 覆盖 | accepted |
| D-03 | T4–T14 | skipped | 视觉对照：执行模型无图像输入，无法人工目检截图 | 四张 1440×900/390×844 截图 + ImageMagick 主色盘抽样（浅 #F5F6F8/#FFFFFF/#E8F0FB/#1F4E8C；深 #0E1116/#161B22/#16283F/#6EA8F0 无白底）；DOM/computed-style e2e（导航文字逐字、图标前置 boundingBox、aria-current、≤880 横向、无溢出） | 以程序化核验替代目检；T14 收尾时若有视觉模型可补人工核对，否则在交付报告标注未目检 | accepted |
| D-04 | T14 | deviation | 阶段 B 的「`frontend/index.html` 切 v2 + 删除 v1 视图」改为「gateway 指向 `frontend-v2/dist`，v1 保留可回退」 | D-01 独立工程已成立；改 gateway 静态目录属后端配置（`crates/rsiot-gateway`），超出“不改后端”边界 | 交付面为 `frontend-v2/dist`；切换与 v1 归档由部署侧执行；回退=改回 v1 dist | accepted |
| D-01 | T1 | deviation | v2 落在与 `frontend/` 平级的独立工程 `frontend-v2/`，非 §3.1 的 `frontend/src/v2/` 并行入口 | 用户 2026-12-26 启动指令「请为前端 v2 版本创建新的前端文件夹，功能代码可以参考 v1 版本前端」；实作提交 `fcedc3e` | 写集映射 `frontend/src/v2/*`→`frontend-v2/src/*`；`frontend/v2.html`、`vitest.v2.config.ts` 更名为 v2 自带 `index.html` / `vitest.config.ts`；v1 `frontend/` 零改动（D2 目标不变）；T14 切换改为 gateway 指向 `frontend-v2/dist`；dev 端口 5280、e2e 5296 | accepted |

---

### 11.1 实现后审计与修复（2026-12-26）

> 对照原型逐视图复核后登记；A 级为功能缺陷（已修，FIX1 `df96e01`），B 级为「原型有、实现缺/不完整」的细节差异（待排期，不阻塞交付）。

**A 级（已修，FIX1 `df96e01`）**

| ID | 视图 | 缺陷 | 修复 |
|---|---|---|---|
| A1 | 实例表单 | `string[]`（`subscribe`）按纯文本保存；后端 schema 以 `stringarray` 下发（`src/plugin/schema.rs` rename_all），未归一化 → 整串写回被 `lua_transform/config.rs` 拒绝 | `resolveFields` 归一化 `stringarray`→`string[]`；`InstanceFormDrawer` 输入镜像 + 提交拆数组；number 空串删键 |
| A2 | 实例表单 | 「按模型新建并绑定」新设备 bind 为空且从无关已有绑定行抄 `slave_id`；默认插件误取 `sources∪sinks` 排序首项（`luaNorth`）；`selectedModel` 按 map 键查表落空 | `bindDefaults`（collect_group/interval_ms/Modbus 族 slave_id）；`defaultAppFor(role)` 按 sources/sinks 取默认；按 `model_id` 在值里查找；模型列表晚到补默认选中 |
| A3 | 外部集成 | 配置表单 `select`/`textarea` 一律渲染成文本框（`runtime_mode` 可填非法值） | 按字段 `type` 渲染 select/textarea/secret；schema 里 `type=secret` 与 secrets 列表去重且不回显 |
| A4 | 数据/历史 | 第 3 种及以上单位的序列被静默画到左轴，误导读数 | `splitByUnits`：仅前两种单位入图，其余进 `skipped`；图例半透明 + 说明列名「未绘出」 |
| A5 | 壳层 | 顶栏网关 ID 永远显示「—」（`AppShell` 收不到 `gatewayId`） | `gatewayIdOf` 取 `GET /config` 的 `api.hwid`；取不到仍显示「—」 |
| A6 | 实例 | 编辑「保存并重载」对非 Lua 实例 `/lua/reload` 400 被 `.catch` 吞掉 | 保存与重载分开汇报，toast 明示「重载未执行：<服务端原因>」 |

**原型功能跑通（FIX2–FIX4，已修）**

- **FIX2 `c02b6ec`**：`GET /sync/status` 按 `{models:[ManagedModelStatus]}` 派生同步状态条；`manifest.panels` 按 `PanelSpec[]` 拉全部面板并声明式渲染（table/kv/未知 JSON，含 mole 隧道表+子域名复制+重启/撤销、vnt2 对端/路由/生效配置）；新增共享事件总线（有订阅才建连/末订阅断开）接入 alarm（fire/ack/clear 增量 + 确认态计数）、state（概览/实例列表）、rtdata（设备抽屉/控制页实时值）、packet（实例报文流）、integration（刷新+toast）、log（系统日志复用）；能力位门禁（历史页按 history 位×sysstatus.history 状态禁用、市场按 lua_package_market/devmodel_market、集成动作按 integrations_actions）；实例详情接 `/inst/stats` 健康指标、日志级别/搜索/订阅、报文方向/搜索/长度/ASCII 列与抓样、底部重载实例。
- **FIX3 `babbee8`**：实例列表协议族计数/副行/插件 Tag/外部徽标/文案 toast；表单插件按角色过滤、宿主形态、外部自由 app_code、已有绑定 interval_ms、按模型新建「批量生成/单台→可编辑行」+ 默认绑定、重复/已存在校验、内联新建本地模型、去云端市场；数据页归属实例筛选/卡片元信息/抽屉描述·单位·派生标记·写后闪烁/历史自定义起止时间与结果副标题；控制页只读点禁用标注、JSON 实时校验、管理员徽标、原型模板；系统日志计数与 target 前置；总览按钮图标；设计规范查看文档/间距条/表单样例。
- **FIX4 `aca26e4`**：模型详情抽屉/复刻弹窗（新 ID + retarget）/解除托管与删除二次确认/设备注册归属实例与最近采到/表单参数说明默认值与品类协议下拉；脚本本地搜索、角色徽标与必需函数拦截、保存并重载、新建测试实例（预填实例页）、运行反馈四页签、托管包源状态条/同步/角色筛选/结构化详情抽屉/解除托管确认；市场安装前预检（dry_run）、复刻为本地、解除托管确认、我的发布抽屉（模型导出 / 脚本打包真实下载）；集成插件规范抽屉、机制三步卡、测试连接；`http.apiFetchBlob/saveBlob`。

**真实后端自测修复（FIX5–FIX6，2026-12-27，已修）**

- **FIX5 `6cfac42`**：真实 roster 内置 `self` 实例无 `app_code/app_type/host_kind` → 实例页渲染崩溃（`familyOf(undefined)` TypeError）；`roleOf/familyOf/buildRows/targetOf` 兼容并补单测。
- **FIX6 `49b8068`**：真实后端（20000，`rtdata/summary` 11 设备在线 / 7 实例运行）逐页 Chromium 自测发现并修复——数据页实时值为全精度字符串（`fmtValue` 收敛 + true/false→是/否，数据卡/抽屉共用）、设备卡模型行去重并显示品类；系统配置按真实 `/config` 扁平字段映射（lux bind:port、`history.memory_limit_mb`、`lua_scripts_root`/`lua_package_catalog_url`/`lua_package_catalog_trust` publishers）；脚本本地 Tab 排除托管包目录（6 本地 + 3 托管包，表头 快照数/最近快照）、脚本编辑器关联实例对无 `app_code` 的 self 空安全（修复 `/scripts` pageerror）；市场 DMP 目录按需加载（脚本 Tab 落地不再 400）、`catalog_invalid` 给未配置说明；模型表名称与 id 相同不重复；实例「本进程 · Ns」仅限内置 selfMonitor（dataSim 不误标）；控制页默认选中首个运行中采集实例；`.two` 双列基础规则补齐（系统配置等桌面一行两卡）；`index.html` 内联 favicon 消除 404 噪声。自测证据：12 路由 0 溢出/0 pageerror，交互探测（实例详情、设备抽屉、历史查询 818 点、脚本编辑器、包详情、模型详情、集成抽屉、系统日志订阅、市场模型 Tab）通过；deployed rs-iot 更新为 `bin-backup/rs-iot/20261227-6cfac42/`（含 `history,proto-extra,ethercat,s7,eip,lua-http`）。

**后端能力 A–J 补齐（2026-12-27，已修）**

原型先增补 `1ef2fee`（`2026-12-24-admin-ui-redesign-prototype.html`，用户确认），实现 `2709a9d`（不改导航，全部落进既有页面壳）：

| 项 | 后端端点 | 前端落点 |
|---|---|---|
| A 发现队列 | `GET /discoveries` · `POST /discovery/adopt` · `POST /discovery/clear` | 设备模型新 Tab「发现队列」（`DiscoveryPanel.vue`）：未建模标签列表/设备过滤/勾选/采纳弹窗（已有本地模型或新建模型骨架 `devmodel/set`→`adopt`）/清空确认 |
| B 密钥库 | `GET /secret/list` · `POST /secret/set` · `DELETE /secret?ref=` | 系统配置新卡片「密钥库（secrets）」：掩码列表/新增/轮换/删除确认（只写不回显） |
| C Lua 标准库 | `GET /lua/stdlib` · `POST /lua/stdlib/sync` | 脚本新 Tab「标准库 stdlib」：文件来源 seed/synced、pin 选择、同步结果摘要、能力位 `lua_stdlib_sync` 门禁 |
| D 包导入/移除 | `POST /lua/packages/import` · `POST /lua/packages/{install_name}/remove` | 已安装托管包：导入本地包弹窗（.luapkg/.luabundle raw 上传 + packages 子集/overwrite_modified）、行内移除（409 referenced 阻断说明/二次确认） |
| E adopt/retire | `POST /sync/adopt` · `POST /sync/retire` | 设备模型：导入平台模型弹窗（JSON 前置校验）、托管模型行「退役」（被引用阻断/确认） |
| F devreg/batch | `POST /devreg/batch` | 设备注册 Tab「批量登记」行编辑 + 整批原子校验/提交 |
| G history/stats | `GET /history/stats` | 历史数据「窗口统计」卡片（同窗口 count/last/last_ts·质量/avg/min/max/sum/truncated） |
| H inst/trace | `GET/POST/DELETE /inst/trace` | 实例详情通讯报文 trace 开关（deadline 倒计时/提前关闭）+ 实例表 trace 徽标；`stores/trace.ts` 共享 |
| I sysinfo | `GET /sysinfo` | 顶栏版本 + 系统配置「服务」卡片版本字段 |
| J checktoken | `GET /user/checktoken`（裸 Authorization） | AppShell 启动会话校验；明确 401 → 清会话回登录页（带 redirect） |

A–J 落地时证据（当时）：Vitest 201（新增 discovery/secret/stdlib/models/instances/config/http 用例）+ Playwright 80（新增 `e2e/capabilities.spec.ts`；data/config-design/instances 同步）+ `vue-tsc`/`vite build` 全绿；真实后端浏览器自测（发现队列 32 条与采纳弹窗、密钥新增→掩码→删除清理、stdlib 9 文件、包移除 409 referenced 阻断、历史窗口统计 850 点、trace 激活/倒计时/关闭闭环、版本 `20250123`、无效 token 401 回登录）0 pageerror；`GET /inst/trace` 与 `GET /secret/list` 清理后为空。

**DMP 设备模型市场接通（2026-12-27 运维处置）**

前端「设备模型市场（DMP）」此前显示不可达，根因是三层叠加，不是前端或网络问题：

1. warden `rs-iot.toml` 未配置 `devmodel_catalog_url` / `devmodel_catalog_token` → rs-iot `GET /devmodel/catalog` 返回 400 `catalog_invalid`（前端显示「未配置设备模型平台」）。
2. px 服务器 DMP 二进制为 2026-12-24 构建（8771ed8），当时还没有 `/api/v1/sync/catalog`（`ca51de4`，2026-12-25 才加入）→ 即使配了 URL 也 404。
3. px DMP 数据库为空（0 型号 / 0 投影）。

处置（2026-12-27）：
- px DMP 升级到 `ca51de4`（开发机构建，`objdump` 最高 `GLIBC_2.34`，目标机 2.35 可运行）；升级前备份二进制/配置/SQLite 到 `/opt/device-model-platform/backup/20261227-pre-ca51de4/`，服务重启后 `/healthz`、`/readyz` 正常。
- 在 px DMP 创建并发布投影 `rs-iot-edge@3`（`output_schema=1`，默认 `include: tags=all / comm_profiles=all / extensions=x_*`），目录端点由 404 变 200。
- `warden/config/rs-iot.toml` 顶层加入 `devmodel_catalog_url = "https://models.px.metme.top"`、`devmodel_catalog_token`（px DMP bootstrap token，文件已 0600）、`devmodel_projection = "rs-iot-edge@3"`，经 warden 重启 rs-iot。

现状（2026-12-27 更新）：px DMP 已创建并发布 4 个真实设备型号（`siemens-pac3200`、`schneider-pm5350`、`schneider-atv320`、`eh-promag-w400`，均 revision 1）；`GET /api/v1/devmodel/catalog?projection=rs-iot-edge@3` → 200，`items` 4 条；前端市场 Tab 显示「已连接 · 4 个型号」。DMP 数据库播种前备份 `backup/20261227-before-seed-models.db`，播种后备份 `backup/20261227-seeded-models.db`。

**审计 B 级项处置（AUV2-CLOSE-1，2026-12-27）**：

- `/logs/recent` 客户端过滤：系统日志快照改为拉满后端 ring 容量 **2000**（`SyslogsView`），前端保留 2000、页面渲染最近 500、导出全部匹配；实例详情日志快照 1000、渲染最近 500。`/alarms` 此前已把上限从 200 提到 1000（RV-16）。仍非服务端分页，但当前 ring 全量可见；真正分页/服务端 `q` 过滤待后端任务。
- 市场排序「引用最多」：Hub 目录接口无引用计数字段（`/lua/packages/catalog` 仅 id/publisher/version/roles/size/installed 等），**当前 UI 不提供该排序**；待 Hub/DMP 增加引用计数后再实现，不以猜测数据冒充。
- 市场「已转本地」：clone 目标名可自定义、安装清单无 origin 标记，**无可靠判据**；当前状态集不暴露该状态，待后端提供 `local_clone`/origin 字段后再加。

**阶段 B 切换**：v2 切换与 v1 归档执行仍待用户指令；v1 dist 已做回退备份，切换预案见 [`docs/ops/frontend-v2-cutover.md`](../ops/frontend-v2-cutover.md)。

---

## 12. 附录

### 12.1 新会话启动指令（复制给 Agent）

```text
你是 rs-iot 管理台 v2 前端实现任务（AUV2）的执行 Agent。用户已明确授权本任务全程无人确认实施：允许在 feature/admin-ui-v2 集成分支与 auv2/T<n> 任务分支内创建 worktree、提交、rebase、快进合并；禁止 push、merge master、force-push、修改后端 src/ 与 crates/、碰生产数据、提交密钥。

第一步（只读，按顺序，不要通读全仓）：
1. 读 /home/ncpe/iot-git/rs-iot/docs/designs/2026-12-26-admin-ui-v2-implementation-plan.md 的头部、§7 任务表、§8 约束、§10 交接协议、§11 登记。
2. 读 docs/designs/2026-12-24-frontend-design-system.md 的 §3–§6。
3. 打开 docs/designs/2026-12-24-admin-ui-redesign-prototype.html，按你任务对应的视图逐项核对。
4. 只读 docs/reference/rest-api.md 中你任务用到的端点（§5 已列）。
5. 确认 git 状态干净；若在 master 上：git switch feature/admin-ui-v2 2>/dev/null || git switch -c feature/admin-ui-v2 master。若工作区有未提交改动：不要丢弃/覆盖，记录后停止。

认领与执行：
- 选 §7 中第一个状态 todo 且依赖全 done 的任务 T<n>；若 auv2/T<n> 分支已存在，视为他人已认领，选下一个。
- git worktree add ../rs-iot-auv2-T<n> -b auv2/T<n> feature/admin-ui-v2
- 在 worktree 内严格按 §6 TDD：先写失败测试→跑红→最小实现→跑绿→重构→任务门禁。
- 命令：cd frontend && npm run test -- --run && npx vue-tsc --noEmit && npm run build && npx playwright test --grep <task>
- 提交信息带 AUV2-T<n>；一个任务可拆多个提交，每个提交必须绿。
- 完成后在任务 worktree 内 git rebase feature/admin-ui-v2，再回主 worktree 执行 git merge --ff-only auv2/T<n>；回写 §7 该行 done 与头部 实施/代码/测试/遗留，跑 python3 scripts/check_docs.py，提交 docs(auv2): T<n> done。
- 继续下一个 todo 任务，直到全部 done 或触发 §10.6 停止条件。

阻塞：
- 不得停下等人。按 §10.4 处理：前端降级/跳过并登记 §11；继续其他独立任务。
- 连续 3 轮同一问题失败：停止改代码，记录假设与诊断实验，换任务。
- 最终按 §10.5 格式汇报：任务号、状态变化、改动摘要、验证证据（真实命令与输出）、风险/未覆盖、下一步。
```

### 12.2 单任务 Agent Brief 模板

```text
任务：AUV2-T<n>（引用计划 §7 该行）
目标：<一句话用户可见结果>
范围：只改 <写集>；共享文件 <...> 不改
已知事实：<§5 端点/字段/错误码；§3 架构；§4 交互>
TDD 起点：<先红的测试名与断言>
验收：<§7 DoD + 该任务特有>
禁止：<§8 中与本任务相关的条目>
完成动作：<§10.3 第 5–8 步>
```

### 12.3 视觉对照清单（§10.3 引用）

| # | 检查点 | 判据 |
|---|---|---|
| V1 | 导航 | 3 组、菜单名前置图标、无右侧补充字符、激活态左侧 2px 主色条、≤880px 横向滚动 |
| V2 | 顶栏 | 面包屑、开发环境绿点标签、网关 ID 等宽、日/月主题图标、用户标记 |
| V3 | 令牌 | 主色 `#1f4e8c`、圆角 8/6、阴影两档、13px 基准、4px 间距、表格行 36px |
| V4 | KPI | 4 个、标签前置图标、数值 24px、sparkline 28px、告警红色 |
| V5 | 卡片 | 标题前置图标、1px 边框、无渐变、`surface` 底 |
| V6 | 按钮 | 主操作每屏最多 1 个实心、危险红色、表格内 28px、图标+文字 |
| V7 | 徽标/标签 | 文字+色点、soft 背景、不靠纯色块 |
| V8 | 表格 | 表头 11px/`surface-2`、ID/地址等宽、行悬停、空态说明 |
| V9 | 抽屉 | 480/880/980 宽、标题图标、右上关闭、底部操作右对齐 |
| V10 | 弹窗 | 标题图标、危险动作红色、取消在左确认在右 |
| V11 | 提示/空态 | `note` 信息图标、`note.warn` 三角警告、空态盒子图标 |
| V12 | 搜索 | 左侧放大镜、占位文案与原型一致 |
| V13 | 图标 | 语义与原型一致、无 emoji、无图标字体、深色可见 |
| V14 | 深色 | 全部令牌覆盖、无白底残留、对比度达标、主题图标切换 |
| V15 | 响应式 | 390×844 无横向溢出（表格容器内滚动除外）、抽屉全宽、KPI 2 列 |
| V16 | 文案 | 与原型逐字一致（除真实数据/必要错误文案） |

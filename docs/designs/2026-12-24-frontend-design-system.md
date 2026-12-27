# rs-iot 体系前端设计标准 v1（Design System）

> **状态**：implemented（2026-12-26 由 AUV2 落地；2026-12-27 RV-01–RV-40 与 CLOSE-1 收口）
> **日期**：2026-12-24
> **实施**：AUV2 T0–T14（2026-12-26，见计划）；审查修复 RV-01–RV-40（2026-12-27）；CLOSE-1（2026-12-27）
> **代码**：`frontend-v2/`（独立工程，入口 `frontend-v2/src/main.ts`）
> **测试**：Vitest 228 / Playwright 82；视觉以像素/DOM 程序化核验（D-03）
> **遗留**：阶段 B 切换与 v1 归档待用户指令（`docs/ops/frontend-v2-cutover.md`）
> **实施计划**：[AUV2 管理台 v2 前端实现计划](2026-12-26-admin-ui-v2-implementation-plan.md)
> **关联**：[rs-iot 管理台重构原型](2026-12-24-admin-ui-redesign-prototype.html)、[设备模型平台消费侧决策](../decisions/2026-12-22-device-model-platform-sync.md)、[托管包 P0 决策](../decisions/2026-12-24-lua-package-p0-trust-params.md)、[前端 v2 后端适配缺口 TODO](2026-12-25-frontend-v2-backend-gaps-todo.md)（G1–G8 已落地）

## 1. 目的与范围

rs-iot 体系现有 5 个带界面的软件，分属两套互不一致的视觉阵营（§2）。本标准定义**一套设计令牌、
组件规则与信息架构约定**，让用户在"设备模型平台 → 脚本商店 → 边缘网关 → 组态画面"之间切换时
感知为同一产品家族。

| 产品 | 形态 | 技术栈 | 现状主色 | 适用范围 |
|---|---|---|---|---|
| rs-iot 管理台（经 rsiot-gateway 提供） | 运维/工程控制台 | Vue 3 + Pinia + vue-router | `#146a9a` | **全量**（本轮重构对象） |
| hmi-studio-v2 | 组态编辑器 + 运行态（内核 hmi-core） | Vue 3 + Element Plus | `#146a9a`（theme-bridge 映射自管理台） | 编辑器壳全量；运行态用 Runtime 变体 |
| device-model-platform | 型号库管理台 | Vue 3 | `#1f4e8c` | 已是令牌基线，零改动 |
| iot-script-hub | 脚本商店/发布/审核 | Vue 3 | `#1f4e8c` | 已是令牌基线，零改动 |
| simulator-v2 内嵌控制台 | 仿真器控制台 | Rust 内嵌静态页 | 自有样式 | 后续对齐壳层与图表色板 |

**非目标**：不统一各仓组件库实现（不强行把 Element Plus 引入所有仓）；不重做 hmi 运行态组态画布；
不涉及计费/购买类界面。

## 2. 现状（证据）

**阵营 A（青蓝、圆润渐变）**：rs-iot 管理台样式表以 `--color-primary:#146a9a`、`--radius-panel:26px`、
`--radius-card:20px` 为核心，大量渐变与半透明面板；hmi-studio-v2 的主题桥文件头注明"把 rs-iot 控制台的
色板映射到 element-plus"，两者同源。

**阵营 B（深蓝、扁平克制）**：device-model-platform 与 iot-script-hub 的样式表令牌**逐项相同**
（`--primary:#1f4e8c`、`--radius:8px`、`--sidebar-w:232px`，含完整 `[data-theme="dark"]` 深色组），
基准字号 13px。

| 维度 | 阵营 A（管理台 / hmi） | 阵营 B（DMP / Hub） |
|---|---|---|
| 主色 | `#146a9a` 青蓝 | `#1f4e8c` 深蓝 |
| 主色/白底对比度 | 5.90（AA） | **8.31（AAA）** |
| 圆角 | 面板 26px / 卡片 20px | 8px / 6px |
| 质感 | 渐变、玻璃、柔和投影 | 纯色面、细边框、两档阴影 |
| 深色模式 | 部分（hmi 运行态） | 完整令牌组 |
| 令牌命名 | `--color-*` / `--shell-*` | 语义名 `--bg/--surface/--primary…` |

对比度为 WCAG 相对亮度公式实算（2026-12-24）：白字于青蓝按钮同为 5.90；平台深色主色 `#6ea8f0` 于深色面
`#161b22` 为 7.02；hmi 运行态青 `#72ddff` 于深色面为 11.12；次要文字 `#667085` 于页面底 `#f5f6f8` 仅
4.60（贴 AA 下限，见 D8）。

## 3. 决策

- **D1 一套系统、两个场景变体**：`Console`（管理台/编辑器壳，浅色默认 + 深色可选）与 `Runtime`
  （HMI 运行态/大屏，深色默认）。令牌同名，取值按变体覆盖。
- **D2 令牌基线取阵营 B**：两个已上线平台零改动；对比度达标等级更高；扁平高密度更适合工业数据面。
- **D3 主色**：Console 浅色 `#1f4e8c`；Console 深色与 Runtime `#6ea8f0`。hmi 运行态的工业青 `#72ddff`
  保留为 Runtime 强调色（`--accent-industrial`），只用于运行态数据高亮/选中框，不用于按钮与正文主色。
- **D4 形态收敛**：圆角 8px/6px；取消大面积渐变与背景模糊；阴影仅 `sm/md` 两档；面板靠 1px 边框分隔。
- **D5 密度**：基准 13px；表格行高 36px（紧凑 32px）；KPI 卡不超过 4 个；不做营销式大卡片留白。
- **D6 状态语义**：`success/warning/danger/info` 四色 + `*-soft` 背景。告警等级沿用现有口径
  （`error→P1`、`warn→P3`、`info→P4`，与 limit-alarm 一致）。状态必须"文字 + 色点/徽标"，不得仅靠颜色。
- **D7 命名与单一源**：组件内禁止写死色值，只消费语义令牌。各仓一份令牌文件为单一事实源；
  hmi 保留现有 theme-bridge 机制，仅改映射取值（桥的设计初衷就是单点换肤）。
- **D8 可访问性**：正文与关键文字对比度 ≥ 4.5，目标 ≥ 7；主色按钮文字 ≥ 4.5；焦点环可见；
  键盘可达。次要文字承载关键信息时置于 `surface` 上（4.97），不放在 `bg` 上（4.60）。
- **D9 嵌入隔离**：界面被宿主容器内嵌展示（原型预览、门户嵌入）时，本地令牌必须加域前缀或限定
  作用域类，不得在 `:root` 覆盖宿主令牌。原型采用 `--iot-*` 前缀演示该约束。
- **D10 图表色板**：固定 5 色序列 `--chart-1..5`，与状态色分离（状态色不进图表序列）。

## 4. 令牌表

| 令牌 | Console 浅色 | Console 深色 / Runtime | 用途 |
|---|---|---|---|
| `--bg` | `#f5f6f8` | `#0e1116` | 页面底 |
| `--surface` | `#ffffff` | `#161b22` | 面板/表格 |
| `--surface-2` | `#f0f2f5` | `#1c222b` | 表头/次级底 |
| `--surface-3` | `#e8ebef` | `#242c37` | 悬浮/分隔 |
| `--border` | `#dde2e8` | `#2b3440` | 1px 分隔 |
| `--border-strong` | `#c5ccd5` | `#3a4554` | 输入框/强调分隔 |
| `--text` | `#161b22` | `#e6edf3` | 正文 |
| `--text-2` | `#344054` | `#c2ccd6` | 次正文 |
| `--muted` | `#667085` | `#8b98a8` | 辅助文字 |
| `--primary` | `#1f4e8c` | `#6ea8f0` | 主操作/激活/链接 |
| `--primary-hover` | `#183d6e` | `#8ab8f5` | 主操作悬停 |
| `--on-primary` | `#ffffff` | `#0b0f14` | 主操作文字 |
| `--primary-soft` | `#e8f0fb` | `#16283f` | 选中行/信息底 |
| `--success` / `-soft` | `#16794b` / `#e6f5ee` | `#4ac48a` / `#122c21` | 运行/正常 |
| `--warning` / `-soft` | `#b45309` / `#fff4e5` | `#e0a458` / `#33250f` | 降级/P3 |
| `--danger` / `-soft` | `#b42318` / `#fdecec` | `#f28b82` / `#351a18` | 故障/P1 |
| `--info` / `-soft` | `#0b6b8a` / `#e6f6fb` | `#67c4dd` / `#102a33` | 提示/P4 |
| `--accent-industrial` | — | `#72ddff` | Runtime 强调（仅运行态） |
| `--shadow-sm` | `0 1px 2px rgba(16,24,40,.05)` | `0 1px 2px rgba(0,0,0,.3)` | 卡片 |
| `--shadow-md` | `0 6px 20px rgba(16,24,40,.12)` | `0 10px 30px rgba(0,0,0,.45)` | 抽屉/浮层 |
| `--radius` / `--radius-sm` | `8px` / `6px` | 同左 | 面板 / 控件 |
| `--sidebar-w` / `--topbar-h` | `232px` / `48px` | 同左 | 壳层尺寸 |

字体：`--sans`（系统中文无衬线栈）与 `--mono`（等宽，用于 ID/地址/哈希/脚本）。字号阶
11 / 12 / 13 / 14 / 15 / 16 / 20 / 24；间距取 4 的倍数（4/8/12/16/24/32）。

## 5. 组件规则

- **按钮**：高度 32（表格内 28）；主操作每屏最多 1 个实心；危险操作用 `danger` 且需二次确认。
- **状态徽标**：`soft` 背景 + 同色文字 + 6px 色点；文字取"运行中/已停止/降级/故障"，不用纯色块。
- **表格**：表头 `surface-2`、11px、`text-2`；行悬停 `primary-soft` 的 50%；ID/地址/哈希列等宽。
- **表单**：标签在上；帮助文字标注**来源与优先级**（如"默认值来自 manifest，实例参数可覆盖"）。
- **只读/托管标记**：平台托管的模型、Hub 托管的包统一用"平台托管""Hub 托管"徽标 + 禁用编辑控件，
  并给出"解绑后可编辑"的说明（对应后端只读闸）。
- **空态**：说明"为什么空 + 下一步动作"（如"尚未绑定脚本目录 → 配置目录源"）。
- **抽屉**：宽度 480px，用于详情/参数配置，不打断列表上下文。
- **代码/JSON**：等宽、`surface-2` 底、最大高度可滚动、可复制。

## 6. rs-iot 管理台信息架构 v2

现状路由：`overview / dashboard / telemetry / collectors / models / diagnostics / control / lua`。

已核实的前端缺口：
- **脚本商店零入口**：前端源码无任何托管包接口调用；`frontend/src/views/Lua.vue` 只覆盖本地脚本、
  stdlib 与实例 reload。后端 7 个包端点与 sync 已就绪（`src/api/mod.rs`）。
- **平台同步半适配**：`frontend/src/views/DeviceModels.vue` 已有平台托管只读态与批量升级；
  但同步状态/应用/采纳/解绑无前端调用（后端 `src/api/mod.rs` 已有）。
- **告警无独立页**：路由表没有告警页，告警只在诊断/驾驶舱内消费。
- **页面过载**：设备模型页同时承载模型、设备注册、发现、迁移、批量升级。
- **命名按实现而非任务**：`collectors`、`lua`。

### 6.1 导航树

二轮评审后由 8 组收敛为 **3 组**，不再有单菜单的孤立分组；分组按**使用任务闭环**而非实体/模块切分：
「监控」负责看与操作、「模型与脚本」负责数据与代码资产、「系统」负责运维。

| 新导航 | 旧路由 | 变化 |
|---|---|---|
| 监控 / 总览 | `/overview`、`/dashboard` | 合并为"健康 + 告警 + 数据链路"；进程健康指标并入 |
| 监控 / **实例** | `/collectors` | **改名并扩展**：实例不止采集——页内 Tab 切分**采集 / 加工 / 北向 / 外部插件 / 系统**五类角色，采集 Tab 内再按协议族筛选；补齐各类实例的**新建 / 编辑 / 删除**；行详情抽屉仍承载运行日志与通讯报文 |
| 监控 / **数据** | `/telemetry` | **更名并扩展**：实时数据（设备宫格 + 点位明细抽屉，行内下置 / 单点历史）+ 历史数据（表格 / 多序列趋势图；历史存储启用时显示；可从抽屉多选带入） |
| 监控 / 告警 | — | **新增**一级页（确认/清除/按等级筛选） |
| 监控 / **控制** | `/control` | **归位**：控制与数据、告警同属监视操作闭环，顺序排在两者之后；页面重新设计（写点位 + 下发指令 + 请求预览 + 二次确认 + 会话内操作记录） |
| 模型与脚本 / 设备模型 · 设备注册 | `/models` | 页内 Tab 分「设备模型 / 设备注册」；平台托管只读标记；模型页含平台同步状态（`GET /api/v1/sync/status`）与**新建 / 编辑本地模型**；设备注册页含批量升级（`POST /api/v1/devreg/retarget`）；页头「浏览模型市场」直达市场页的**设备模型市场** Tab |
| 模型与脚本 / 本地脚本 · 已安装托管包 | `/lua` | 页内 Tab 分「本地脚本 / 已安装托管包」；本地脚本补**新建脚本编辑器 + 运行反馈**；已安装页含参数、升级/回滚/复刻/解除托管；页头「浏览脚本市场」直达市场页的**脚本市场** Tab |
| 模型与脚本 / **云端市场** | — | **新增**：合并脚本商店（Hub）与设备模型平台（DMP），页内以**独立 Tab** 切分「脚本市场 / 设备模型市场」；每个市场自带来源状态条与**子类型分类**（脚本=角色、模型=品类）、状态筛选与安装流程；卡片/列表双视图；安装后分别进入「已安装托管包」与「设备模型」；右上角「我的发布」入口 |
| 系统 / **系统日志** | — | **新增**：全进程日志，按实例/级别过滤 |
| 系统 / **外部集成** | — | **新增（2026-12-26）**：受管外部程序（mole 反代 / vnt2 VPN / 未来其他程序）的插件化配置面；集成卡片网格 + 统一详情抽屉（概览 / 配置 / 运行 / 日志 / 清单），由声明式集成清单驱动；详见 §6.5 |
| 系统 / **系统配置** | — | **新增**：运行时配置只读视图，敏感项脱敏 |

### 6.2 取消的菜单与去向（避免重叠）

- **遥测 → 数据**：原"实时采集焦点 / 实时点位 / 历史查询 / 告警"四合一，拆为「数据」（实时 + 历史）
  与「告警」两个一级页；实例过滤收窄为数据页的筛选条件。
- **诊断 → 取消独立菜单**：
  - 运行日志、链路报文 → **实例详情抽屉**（按实例过滤；日志默认不推送、报文按实例 60s 抓样，沿用 v1 语义）；
  - 全进程日志 → **系统 / 系统日志**；
  - 进程健康 → **总览**；
  - 采集质量（丢样、闸拒绝、连续失败）→ **实例表与详情抽屉**。

### 6.3 关键交互约定

- **实例页与增删改**（对齐 `POST /inst/set` / `POST /inst/delete` 与 v1 `InstanceForm`）：
  - **一级 Tab = 角色**：采集（南向，16 个协议/脚本 Source）· 加工（订阅型 Source，`luaTransform`）· 北向（Sink，`luaNorth`）·
    外部插件（`host_kind=external`）· 系统（`selfMonitor`）。采集 Tab 内再用**协议族 chips** 二次筛选（Modbus / OPC UA / 西门子 /
    IEC 60870 / 电表规约 / 脚本·仿真），避免 15+ 类型平铺成一级 Tab。
  - **新建 / 编辑用右侧抽屉表单**（宽 880，非模态）：基本信息（实例 ID、显示名、插件、宿主形态、自动启动）→ 按 `app_code` 渲染的
    **分段参数表单**（连接 / 采集 / 脚本 / Broker …，字段默认值与后端 `parse_cfg` 对齐）→ 设备绑定表（仅采集类）。
    实例 ID 新建时可填、编辑时只读；`period` 全插件统一**秒**（历史 schema 误标 ms 已修）；改周期/采集组属启动期配置，
    编辑态底部给「保存并重载」。
  - **插件表单 schema 以后端下发为准**（2026-12-25 已落地，G5）：`GET /api/v1/plugins` 响应带 `schema_version`（当前 1）与 `schemas`（7 个 app_code：modbusClient / opcuaClient / s7Client / dlt645Client / luaClient / luaTransform / dataSim，字段默认值引用后端常量单一事实源）；前端后端优先，取不到或版本不识别时回落本地镜像，仍无则回退 JSON 文本框（其余插件如 dlms / eip / s7ppi / iec101 / fins / melsec / pmu / ethercat 等仍只能整包编辑，后续逐个扩展 schema）。
  - **设备绑定 = 两种模式（2026-12-25 二轮评审）**：
    - **绑定已有设备**：只选 devreg 设备 + 绑定参数（Modbus 的 `slave_id`、内置轮询插件的 `collect_group` / `interval_ms`），点表始终来自设备模型。
    - **按模型新建并绑定**：选设备模型 → 填模型实例化参数（如 `hbase` / `io` / `dev`）→ 填采集绑定参数 → 用 devid 模板批量生成（`{n}` 递增；地址块参数如 `hbase` 按步长递增，`io` / `dev` 不递增）或逐行增删。列表里没有模型时给「新建本地模型」与「去云端市场下载」两个入口。
    - **保存编排**：一期由前端编排「逐台 `POST /api/v1/devreg/set` → `POST /api/v1/inst/set`」；若实例保存失败，**只回滚本次新建的设备**，已有设备与绑定不动。新建设备同时进入全局设备注册表，其他实例可复用。**后端缺口（后置）**：批量注册 `POST /api/v1/devreg/batch`（`src/model/store.rs` 已有内部批量函数 `set_devices`）或「设备 + 实例」复合端点；一期不做。
  - **删除走级联确认弹窗**：逐条列出将执行的动作（停 task 并移除运行态 → 清该实例设备的 rtdata，多宿主共写则保留 → 清 stat/trace →
    删 `instances` 配置 → 吊销外部 token → 清 Lua kv），勾选「已知悉」后才能点删除。
  - **外部实例保存后弹一次性 token**：明文只显示这一次，复制交付；再次保存即轮换、旧 token 立即失效（与后端 `set` 语义一致）。
  日志列：时间·级别·消息，支持级别筛选与关键字搜索；报文列：方向·长度·hex·ASCII·时间，支持收发筛选与搜索。
  transform / north 无链路时显示"该实例无通讯链路"。
- **设备模型**（`/models`）：页头「新建模型」打开宽抽屉表单——基本信息（`model_id` / 显示名称 / 厂商 / 型号 / 品类 / 协议 / 描述）、**实例化参数**（名 / 说明 / 默认值，可增删）、**标签模板表**（tag / 类型 / 参数化地址 / rw / 归档 / 死区 / 单位 / 描述，可增删；地址支持 `{param}` 占位）。新建走 `POST /api/v1/devmodel/set`（本地模型，create-only，重名 409）；编辑走 `POST /api/v1/devmodel/update`（整包替换 + 引用完整性预检，引用设备需重启实例生效）。平台托管模型只读；模型详情提供「复刻为本地（保留原包）」与「解除托管（原地）」两个动作（语义见市场条）。本地模型行提供「编辑」与「申请发布到市场」。
- **脚本**（`/scripts`）：本地脚本表动态渲染；「新建脚本」打开宽抽屉编辑器：
  - 基本信息：脚本名（`[A-Za-z0-9_-]`，保存后不可改）+ 模板（空白 / 采集 collector / 加工 transform / 北向 mqtt-north）；模板生成 `-- @role` 头部与必需函数骨架（`collect()` / `on_timer()` 或 `on_rtdata()` / `auth()` + `up()`），**角色由脚本头部声明**，不是独立持久化字段；保存前校验 `-- @role` 与角色必需函数。
  - 编辑器：真实前端用 CodeMirror 6（Lua 高亮），保存走 `POST /api/v1/lua/script/save`；历史版本列表（`/lua/script/versions`）与回滚（`/lua/script/rollback`）。
  - 实时运行反馈：选择关联实例（`luaClient` / `luaTransform` / `luaNorth`，或「新建测试实例」预填脚本）→ 日志（`GET /logs/recent?inst_id=` + SSE `log`）/ 实时数据（rtdata）/ 告警（`/alarms?source=` + SSE `alarm`）/ 通讯报文（`luaClient`：先 `POST /inst/trace` 激活 60s 抓样，再订阅 SSE `packet` 按 `inst_id` 过滤；断连可补拉 `GET /logs/recent?target=io_trace&inst_id=`）；无关联实例时明确显示「脚本已保存，尚未关联运行实例」。`GET /lua/script/versions` 返回 `{ts, size}` 时间戳快照（非 vN 序号）。
  - **边界**：本地脚本当前无语法检查 / 试运行 REST 端点（Hub import dry-run 仅面向托管包），原型不做浏览器内执行；`/api/v1/lua/reload` 文档语义仅 `luaClient`，transform / north 重载方式待后端统一；保存前校验需另立后端 validate 端点。
- **设备卡片**（宫格，`minmax(248px,1fr)` 自适应）：设备 ID + 模型来源徽标（平台托管/本地）+ 在线状态 +
  2 个关键值 + 点位数 + 最近更新 + 告警数；点击打开设备抽屉。
- **设备抽屉**（宽 860）：身份与归属 → 实时数据表，列为**选择 / 变量名 / 描述 / 数值 / 时间戳 / 质量 / 操作**；
  支持变量搜索与"仅看派生点"。
  - **操作列**：`下置` 与 `历史` 两个行内动作，都在**该行正下方**展开固定高度面板（一次只展开一个，切换搜索条件时若该行仍在结果内则保持），
    不跳转、不打断"正在看实时数据"的上下文。
  - **下置**：只对模型声明为可写（复用 `TagTemplate.rw`，`GET /api/v1/tags` effective 视图暴露 `rw`，G3）且非派生的点开放；只读点按钮禁用并提示原因。
    面板内给出目标设备 / 协议地址 / 当前值 / 写入值（按点类型渲染布尔开关或数值输入）与「等待写回执（`ack=true`，最长 12s；超时 504 / 明确失败 422 / 实例未运行 404）」开关，右侧是执行结果区。
    提交走与控制页相同的 `command/send` 通道；写后回读由插件 `app_config.verify_write` 决定（不是请求参数）；操作记录为本次会话前端暂存（后端暂无审计查询端点）。
    成功后该行数值立即更新并高亮一拍，形成"写入 → 看到反馈"的闭环。面板本身即确认步骤（目标与写入值同屏可见），不再叠加二次弹窗。
  - **历史**：单变量最近 60 / 300 / 600 秒趋势（1 / 5 / 10 分钟切换），同一面板内给 min / avg / max / 末值；纵轴按该变量自身量程自适应，
    布尔点画阶跃。定位是"顺便看一眼"，需要多变量对比时用下面的多选入口。
  - **多选 → 历史页**：每行带复选框，表头支持全选/半选；底部「查看历史（N）」在选中 ≥1 时可用，点击后关闭抽屉、切到数据页的
    「历史数据」Tab，并携带**当前设备 + 所选变量**（设备下拉与变量 chips 同步预置）。这是"顺便看"与"认真分析"的分界：
    单点留在抽屉，多点对比去历史页。
- **历史数据**（数据页第二个 Tab）：查询条件 = 设备 + 多选变量 + 时间范围（15 分钟/1 小时/24 小时/今天/自定义）
  + 聚合（原始/avg/min/max/sum/count/last）+ 间隔；结果可在「趋势图 / 表格」间切换。趋势图多序列
  （后端 `history/batch` 一次取回），单位不同的序列按左/右轴分组，图例点击显隐；表格列 = 时间 + 各变量。
  后端护栏：单序列 `limit` 上限 100000、降采样桶数上限 100000，超限需缩窗或加大间隔。
  质量（QLY，2026-12-26 已落地）：历史点可选带 `quality`（缺失 = good）、`/history/stats` 提供 `last_quality`；趋势图与表格对非 good 点做标记（如红圈 / ⚠ + 原因）。
- **告警**（一级页）：确认（`POST /api/v1/alarms/ack`，body `{keys:[...]}`，返回 `acknowledged / unchanged / missing`，幂等、保留最早确认人；仅首次确认发 SSE `ack` 帧）与清除（`DELETE /api/v1/alarms?key=`）语义分离——确认后告警仍活跃，重复 fire 不清确认；
  `GET /api/v1/alarms` 支持 `level`（`error|warn|info`，展示映射 P1/P3/P4）、`source`、`ack`（`true|false`）、`devid`（`none` 只列无设备维度）、`q`、`limit` 过滤；表格列含设备（`devid`，G8）、首次触发（`first_ts`）、确认态（`ack_by/ack_ts`），支持勾选批量确认。
- **统一市场**（脚本商店 Hub + 设备模型平台 DMP 合并为一页，但**按市场类型分区管理**）：
  - **一级 Tab = 市场域**：「脚本市场（Hub）」「设备模型市场（DMP）」，Tab 带来源徽标与条目数。Tab 即决定数据源、信任模型与安装语义，两类条目不在同一列表中混排。
  - **市场内子类型分类**：脚本市场按 manifest `role`（transform / collector / mqtt-north …）分；设备模型市场按 `category`（electric-meter / water-meter / plc / power-quality …）分。
    子类型 chips 归属于各自市场内部（切 Tab 复位为「全部」），计数由当前市场数据实时计算；新增子类型只扩展数据，不改导航结构。
  - 每个 Tab 内顶部是该市场的**源状态条**（Hub：地址 / 渠道 `channel`（stable|beta）/ 目录时间戳 / 公钥与 publisher 白名单 / 刷新；DMP：地址 / **消费投影（必填，如 `rs-iot-edge@3`）** / 型号数 / 上次同步 / 刷新）；
    其下是跨市场一致的共享工具条：状态 chips（全部 / 已安装 / 可升级 / 未安装 / 已转本地，计数随当前市场与子类型联动）、排序（引用最多 / 最新 / 名称）、卡片 / 列表视图切换，另有统一搜索。
  - **卡片**信息层级：类型图标 → 名称 + 认证来源（脚本商店 · publisher / 设备模型平台 · 厂商）→ 描述（2 行截断）→
    类型/版本/大小/品类 → 底部引用数（脚本=引用实例，模型=引用设备）与托管标记（Hub 托管 / 平台托管）；右上角按状态给「安装」/「已安装」/「升级」/「未授权」；已安装 / 可升级条目给「复刻本地」快捷入口。
  - **列表**：名称、类型、来源、版本、状态、引用、操作（同一批数据、同一筛选状态）。
  - **目录接口与投影字段**（2026-12-25 已落地，G6/G7）：脚本 `GET /api/v1/lua/packages/catalog`（安装复用 `POST /api/v1/lua/packages/sync`），目录条目字段 `id / publisher / kind / version / channel / roles / size / installed / installed_version / allowed`；设备模型 `GET /api/v1/devmodel/catalog?projection=` + `POST /api/v1/devmodel/pull`（DMP 侧 `GET /api/v1/sync/catalog`），条目字段 `model_code / model_id / revision / vendor_id / vendor / category_id / category / model_no / name? / desc? / points / synced`；不可达 502 `catalog_unreachable`、缺 URL 400 `catalog_invalid`。卡片中的描述、引用数、变更历史、通讯档案为示意（后续可扩目录投影）；模型「可升级」由前端 join `GET /api/v1/sync/status` 推断（`synced` 只表示同 `model_id` 已托管）。
  - 点卡片/行：脚本进包详情抽屉（声明 + **安装预检** + 参数预览 + README + 文件哈希；预检项中 API 区间 / 角色 / feature 取自 Hub 索引，其余为示意，白名单外红叉并禁用）；模型进模型抽屉（品类、厂商、通讯档案（示意）、点数、包含内容、版本与变更（示意）、安装影响）→「安装到本网关 / 拉取 @rev 到本网关」（`devmodel/pull`，只新增平台托管只读版本，不改已有设备绑定）；已有设备换版本走「设备注册」批量升级（`POST /api/v1/devreg/retarget`，整批原子，成功后运行中采集实例需重启 `restart_required=true`）。
  - **已安装条目的双动作（2026-12-25 裁决：并存）**：
    - **复刻为本地（推荐修改路径）**：模型生成新的本地 `model_id`（默认 `<source_id>-local`，可改），复制点表 / 参数 / 通讯档案并去 provenance；脚本生成新的本地脚本名（默认 `<install_name>-local`），复制整包并去掉 `.package.json`。**原托管版本保留**，仍可继续接收后续升级。模型复刻可选「同时把引用设备切到本地副本」→ `POST /api/v1/devreg/retarget`，提示运行中采集实例需重启；不选则新副本引用为 0。
    - **解除托管（原地，高级动作）**：保留原 `model_id` / 安装名与所有引用关系，仅移除托管标记（模型 `POST /api/v1/sync/detach` 清 provenance；脚本 `POST /api/v1/lua/packages/{install_name}/detach` 删 `.package.json`），之后不再接收远程升级，转为本地可编辑。
    - **后端缺口**：模型 clone 当前可由前端组合（读 devmodels → 去 provenance → 换 id → `devmodel/set`），推荐补 `POST /api/v1/sync/clone` 或 `devmodel/clone` 统一校验与 ID 冲突；脚本 clone 需新端点复制整包目录（现 `save_script` 只写 `main.lua`，会丢 manifest/README 等）。`detach` 两端均已存在。
  - **我的发布 / 申请发布（占位，云端账户待接入）**：市场页头「我的发布」与本地模型 / 脚本的「申请发布到市场」打开占位抽屉——明确说明需在 Hub / DMP 注册发布者并获取发布凭据，**不在浏览器保存云端密码或发布令牌**（后续由网关配置 / secrets 注入）。三期能力：① 本地导出与规范校验（模型 JSON 导出、Lua `.luapkg` 打包器 manifest v1 + 签名——均未实现）；② 云端发布者账户（Hub 已有 Publish / Review 雏形，DMP 账户待补）；③ 提交、审核、上架。原型不伪造登录与提交流程。
- **控制**（写操作有物理副作用；归入「监控 / 控制」，位于数据、告警之后）：目标 = 运行中实例 → 设备；两种方式——「写点位」表单（变量（仅列 `rw=rw` 可写点）+ 协议地址 +
  按类型的值输入 + 范围校验 + 等待写回执）与「下发指令」（命令模板 + JSON 载荷，模板降低手写门槛）；
  右侧实时「请求预览」展示将发送的 `command/send` 内容（`data` 为 JSON 文本字符串；`ack=true` 时最长等 12s 写回执：200 成功 / 422 明确失败 / 504 超时 / 404 实例未运行），提交前二次确认并列出目标与写入值；底部「最近操作」
  为本次会话前端暂存（后端 `command/send` 当前不落审计、无审计查询端点；审计持久化与角色分级 / 双人复核 / 写保护白名单见 §10.6）。

### 6.4 二轮评审确认与后端依赖（2026-12-25）

| 议题 | 结论 | 后端现状 / 缺口 |
|---|---|---|
| 左侧导航 | 8 组收敛为 3 组（监控 / 模型与脚本 / 系统），无孤立分组；控制在监控组内排在数据、告警之后 | 纯前端信息架构 |
| 设备模型 → 设备注册 → 采集实例 | 保留三层数据模型；实例表单内联「按模型新建并绑定」，支持批量生成；**一期前端编排**，实例保存失败只回滚本次新建设备 | 缺口后置：`POST /api/v1/devreg/batch`（复用 `src/model/store.rs` 的 `set_devices`）与可选的实例+设备复合端点 |
| 市场下载物修改 | **复刻为本地（保留原包）**与**解除托管（原地）**并存；复刻为推荐修改路径 | 模型 `sync/detach`、脚本 `lua/packages/{name}/detach` 已有；模型 clone 建议补服务端端点；脚本 clone 需整包目录复制 |
| 发布者 / 云端账户 | 作为有用能力保留占位入口；云端账户体系后期实现 | Hub 已有 Publish / Review 雏形；DMP 账户待补；本地模型导出与 `.luapkg` 打包器未实现；发布凭据不得进浏览器 |
| 新建脚本 | 补原型：脚本名 / 模板 / `-- @role` 约定 → Lua 编辑器 + 版本历史 → 关联实例的日志 / 实时数据 / 告警 / 报文反馈 | 无本地脚本 validate / 试运行端点；`/lua/reload` 文档语义仅 `luaClient`，transform / north 待统一 |

### 6.5 外部集成（集成插件）界面方案（2026-12-26）

**定位**：外部集成（Integration）用于编排**控制面外部程序 / 服务**——mole 反代 client、vnt2 VPN 及未来其他程序；
它**不是数据面采集 Source**（与 `plugin/builtin`、bridge 协议、`InstConfig` 无关，也不走采样管道）。
目标是「**一套集成壳层 + 声明式集成清单（manifest）+ 后端 provider**」：新增程序只加 provider 与清单，
不改导航、不重写配置表单 / 状态 / 日志 / 确认弹窗。默认关、无配置零行为变化。

#### 6.5.1 导航与页面

- **入口**：`系统 / 外部集成`（系统组：系统日志 / 外部集成 / 系统配置），不为单个集成开孤立分组。
- **列表页**：说明条（控制面定位、与数据面插件区分）→ 状态筛选（全部 / 运行中 / 已停止 / 未配置 / 可更新）+ 搜索
  → 集成卡片网格 →「新增集成插件」占位卡 → 集成插件机制三步说明。
- **集成卡片**：图标（短标记）/ 名称 / id·版本 / 状态徽标 / 2 行描述 / 能力标签 / 运行方式（委托·受管·远程）/
  一行摘要 / 安全门禁徽标 / 「配置」。
- **详情宽抽屉（约 980px，Tab）**：
  - **概览**：状态、版本、运行方式、原生控制台地址（仅展示，不经 rs-iot 代理）、摘要、动作按钮（启用 / 停用 / 重启 / 检查更新 / 自更新）、
    探针结果、安全 / 边界清单。
  - **配置**：由 `config_schema` 自动生成（分段字段 + 帮助）；**secret 只写不回显**（显示「已配置」占位、留空保持不变、显式「清除」）；
    「测试连接」+「保存配置」。保存写入 rs-iot 配置 + `db/secrets`。
  - **运行**（按集成命名，如「隧道」/「实例 / 对端」）：插件自定义面板——mole 子域名 + 隧道表（新建 / 重启 / 撤销）；
    vnt2 实例表（启动 / 停止 / 重启 / 移除）+「添加配置」（订阅码预览 / TOML 导入）+ 对端表。
  - **日志**：复用日志环 / SSE，按 `integration:<id>` 过滤；级别 chips + 关键字。
  - **清单**：展示该集成的 manifest JSON（评审 / 排障 / 证明前端按清单渲染）。
- **状态枚举与徽标**：`running` 运行中、`stopped` 已停止、`not-configured` 未配置、`disabled` 已停用、`update` 可更新、
  `error` 异常；探针失败映射到 `degraded / offline / auth_failed`，不抛 500 裸错。
- **动作约定**：停用、撤销隧道、自更新、删除实例等有副作用的动作二次确认；安全门禁未通过或状态不允许时禁用按钮并显示原因。

#### 6.5.2 集成清单（manifest）契约

| 字段 | 说明 |
|---|---|
| `id / name / mark / category / description` | 稳定 id（kebab-case）、展示名、短标记、分类、2 行描述 |
| `runtime.mode` | `managed`（rs-iot 拉起并监督）/ `delegated`（warden / systemd / 独立服务已管，只配置 + 探测）/ `remote`（只调远端 API） |
| `capabilities` | 能力标签（公网反代 / 子域名 / L3 组网 / P2P …） |
| `config_schema` | 分段字段表：`key / label / type`（string / secret / number / bool / select / textarea）/ `default / options / required / help`；与数据面插件 schema 同字段词汇 |
| `secrets` | 需存 `db/secrets` 的 key；API 只返回「已配置 / 未配置」，不回显明文；清空用显式 clear |
| `probes` | 健康探测（HTTP / 进程 / 文件 / 端口）；失败映射离线 / 鉴权失败 / 降级，不阻塞主链路 |
| `actions` | `id / label / confirm / danger`；标准动作（启用 / 停用 / 重启 / 检查更新 / 自更新）+ 插件动作 |
| `panels` | 可选自定义面板：`table / kv / checklist / subdomain / form` 等声明式类型，或前端构建期内置组件注册 id；**不加载远端 JS** |
| `logs` | 日志过滤（如 `target=integration:<id>`），复用既有日志环 / SSE，不另造存储 |

```jsonc
{
  "schema_version": 1,
  "id": "mole-reverse-proxy",
  "name": "mole 反代客户端",
  "runtime": { "mode": "managed | delegated | remote", "binary": "molec", "detect": "/api/version" },
  "capabilities": ["reverse-proxy", "subdomain"],
  "config_schema": [{ "section": "连接（mole server）", "fields": [
    { "key": "server_url", "label": "服务器地址", "type": "string", "required": true },
    { "key": "server_token", "label": "访问令牌", "type": "secret", "required": true }
  ]}],
  "secrets": ["server_token"],
  "probes": [{ "id": "client", "kind": "http", "url": "http://{client_rest}/api/status" }],
  "actions": [{ "id": "enable", "label": "启用并建隧道" }, { "id": "disable", "label": "停用并撤销隧道", "confirm": true, "danger": true }],
  "panels": [{ "id": "tunnels", "label": "隧道", "type": "table", "endpoint": "/api/v1/integrations/{id}/view/tunnels" }],
  "logs": { "filter": { "target": "integration:mole-reverse-proxy" } }
}
```

#### 6.5.3 后端接口建议（方案，落地以实现为准）

| 方法 / 路径 | 用途 |
|---|---|
| `GET /api/v1/integrations` | 集成注册表 + 每项状态摘要（state / version / latest / probes / 安全门禁） |
| `GET /api/v1/integrations/{id}` | 单项 manifest、非敏感配置、状态与面板摘要 |
| `PUT /api/v1/integrations/{id}/config` | 写配置 + secrets（write-only；空 secret 保持，显式 clear）；返回校验结果 |
| `POST /api/v1/integrations/{id}/actions/{action}` | 启用 / 停用 / 重启 / 检查更新 / 自更新 / 插件动作；统一 `{code, message, details}` 错误 |
| `GET /api/v1/integrations/{id}/logs` | 按 `level / q` 查集成日志（并入日志环） |
| `GET /api/v1/integrations/{id}/view/{panel}` | 插件自定义面板数据（mole 隧道、vnt2 实例 / 对端） |
| SSE `integration` 帧（可选） | 状态 / 版本 / 面板数据变更推送；无 SSE 时前端轮询降级 |

- **聚合层**：`GET /api/v1/integrations` 由统一 registry 汇总各 provider；mole 按已接受的 RPX 计划由 `src/netop/` 提供 provider，
  vnt2 另立 ADR 后提供 provider；其他域实现同一契约即可。聚合层可先做薄适配，不影响各域实现节奏。
- **权限与密钥**：管理员 JWT；secret 存 `db/secrets`，API / 状态 / 日志 / 错误信息脱敏；动作审计并入系统日志。
- **前向兼容**：未知 manifest 字段忽略，未知面板类型降级显示（不整页失败）；前端只按白名单声明式类型或**构建期内置组件**渲染自定义面板。

#### 6.5.4 首批集成（2026-12-26）

| 集成 | 配置字段（schema） | 运行面板 | 动作 | 安全 / 边界 |
|---|---|---|---|---|
| `mole-reverse-proxy` | `server_url`、`server_token`（secret）、`mapping_name`、`client_id`、`target`、`runtime_mode`（delegated / managed）、`client_rest`、`probe_secs`、`auto_start` | 派生公网子域名 `<mapping>-<clientId>.px.metme.top` + 隧道表（新建 / 重启 / 撤销）；隧道权威源在 mole server，client 内置 REST 只回读 | 启用并建隧道 / 停用并撤销隧道 / 重启 client / 检查更新 / 自更新 | TLS + 强凭据 + token + RBAC；任一缺失启用被拒；仅当网关无公网 / NAT 后使用（有公网优先 1Panel）；原 RPX「远程访问」页收敛为本集成卡片 |
| `vnt2-vpn` | `web_addr`（默认 127.0.0.1:19099）、`web_token`（secret）、`auth_strict`、`runtime_mode`、`auto_start`、`poll_secs` | 多实例表（`file_name` 定位；启动 / 停止 / 重启 / 移除）+ 添加配置（订阅码预览 / TOML 导入）+ 对端表（mode = lan / udp-v4 / udp-v6 / tcp-v4 / tcp-v6 / relay，RTT / 丢包） | 启动 / 停止 / 重启实例、添加配置、检查更新 | 只消费本机 `vnt2_web` 管理 API（`/api/instances`、`/api/start|stop|restart`、`/api/config`、`/api/subscription/*`、`/api/peers`），不碰 vnts2 网络级 API；loopback 默认免 token、严格模式需 Bearer；与 mole 互不依赖 |

#### 6.5.5 演进

- **P0**：统一 registry + 只读（mole / vnt2 状态、版本、探针、日志）；关闭态零变化。
- **P1**：写动作（mole 隧道 / 启停；vnt2 实例 / 订阅）；mole 与 RPX P1 对齐；vnt2 先立 ADR。
- **P2**：安全硬化（secrets、RBAC、审计、动作确认、自更新源校验）+ ops 文档。
- **未来程序**：新增 provider + manifest；前端仅在需要专用面板时加构建期内置组件，导航 / 卡片 / 配置 / 日志 / 确认弹窗零改动。

## 7. 页面模板

- **列表页**：页头（标题 + 说明 + 主操作）→ 筛选栏 → 表格 → 分页；行内操作不超过 3 个，其余入"更多"。
- **监视页**：KPI 条（≤4）→ 状态分组（数据链路）→ 趋势 → 明细表。
- **详情抽屉**：身份（名称/ID/版本/来源）→ 声明（角色/权限/适用范围）→ 参数表单 → 文档 → 文件哈希 → 操作。

## 8. 落地与迁移（本标准评审通过后另行排期，本轮不实施）

> 2026-12-26：rs-iot 管理台的 S1（换肤）+ S2（信息架构重组）由 [AUV2 实现计划](2026-12-26-admin-ui-v2-implementation-plan.md) 落地；S3（hmi theme-bridge）与 S4（simulator 壳层）仍另行排期。

| 阶段 | 内容 | 验收 |
|---|---|---|
| S1 | rs-iot 管理台换肤：令牌文件替换为 §4，不改信息架构 | 现有页面零功能回归；截图对比；对比度抽检 |
| S2 | 信息架构重组 + 新增脚本商店、平台同步、告警页 | 对应后端端点全部有入口；只读闸可见 |
| S3 | hmi theme-bridge 切换主色取值，编辑器壳对齐 | 编辑器与运行态回归；运行态青仅用于强调 |
| S4 | simulator-v2 控制台壳层与图表色板对齐 | 与管理台并排无明显割裂 |

## 9. 原型

[2026-12-24-admin-ui-redesign-prototype.html](2026-12-24-admin-ui-redesign-prototype.html)：纯静态、mock 数据、无外部请求。
视图（左侧 3 组导航）：总览、数据（设备宫格 + 设备实时数据抽屉）、实例（角色五 Tab + 协议族筛选 + 新建/编辑抽屉 + 级联删除确认 + 外部 token；
设备绑定支持「绑定已有设备 / 按模型新建并绑定」双模式，后者可批量生成设备并前端编排创建设备与实例；行详情抽屉含运行日志 / 通讯报文，均可过滤搜索）、
设备模型（平台同步状态 `sync/status` + 新建 / 编辑本地模型抽屉（实例化参数 + 标签模板表）+ 设备注册批量升级 `retarget` 入口）、
脚本（本地脚本表 + 新建/编辑脚本抽屉：模板 / `-- @role` 校验 / Lua 编辑器 / 历史版本 / 关联实例运行反馈；已安装托管包 + 包详情与参数抽屉）、
**云端市场（一级 Tab 切分脚本市场 / 设备模型市场；Hub 源状态条含渠道，DMP 源状态条含必填消费投影；各市场内子类型分类，卡片/列表双视图，含安装预检与模型抽屉；已安装条目「复刻为本地（保留原包）」+「解除托管（原地）」；页头「我的发布 / 申请发布」占位）**、
告警（确认 / 批量确认 / 清除、等级与确认态筛选、设备列、首次触发、确认态）、系统日志、
**外部集成（集成插件页：mole 反代 / vnt2 VPN 卡片 + 未来集成占位；卡片网格 + 状态筛选；统一详情抽屉「概览 / 配置 / 隧道或实例·对端 / 日志 / 清单」；mole 子域名 / 隧道表 / 安全门禁，vnt2 多实例 / 对端 / 订阅码与 TOML 添加；集成插件规范抽屉）**、
系统配置（含 DMP 源与脱敏目录 token）、
控制（归「监控」组，位于数据、告警之后；写点位 / 下发指令 + 请求预览 + 确认弹窗；回执 12s 口径与「本次会话」操作记录）、设计规范；
数据页含历史趋势图（多序列、双轴、图例显隐、非 good 质量点红圈）与历史表格（质量 ⚠ 标记）；设备抽屉的实时表带**行内「下置 / 历史」面板**（单点写入闭环 + 60–600 秒趋势）与**多选带入历史页**；
支持浅/深主题与 `#overview` `#instances` `#data` `#alarms` `#control` `#models` `#scripts` `#market` `#syslogs` `#integrations` `#config` `#design` 直达。
实例名、包名与告警键取自本机真实环境以便对照，数值为示意。2026-12-25 已对齐 G1–G8 与 QLY 已落地能力（告警 ack、目录接口、消费投影、质量位、schema 下发）；
同日二轮评审更新：导航 3 组收敛与控制归位、设备模型新建表单、实例按模型新建并绑定（前端编排 + 失败回滚演示）、市场复刻 / 解除托管双动作与发布占位、新建脚本编辑器与运行反馈。
2026-12-26 增补：系统 / 外部集成（集成插件）页面与方案——mole 反代 / vnt2 VPN 两份声明式清单、统一详情抽屉与安全门禁、集成插件规范抽屉（§6.5）。

## 10. 待裁决

> 2026-12-26 实施基线裁决：第 1–4 项由 [AUV2 计划](2026-12-26-admin-ui-v2-implementation-plan.md) 锁定（主色 `#1f4e8c`、深色必选交付、不引入统一组件库、Runtime 变体不在本次范围）；其余已裁决项保持原结论。

1. 主色：推荐 `#1f4e8c`（§3 D3）；备选保留青蓝 `#146a9a`（需同时改两个已上线平台，且对比度仅 AA）。
2. Runtime 强调色是否保留工业青，还是完全收敛到 `#6ea8f0`。
3. 是否为五个产品引入统一组件库（当前仅约定令牌与规则）。
4. 管理台深色模式是否作为必选项交付（当前按"必选"设计，原型深浅两套均已验证）。
5. ~~实时数据「质量」列~~（**已裁决，2026-12-26**）：后端 QLY 方案落地——实时 cell 第 4 位
   `[quality, reason?]`（非 good 才带，缺失 = good；质量与采集时刻同源），SSE `rtdata` 帧带可选 `quality`，
   历史点可选 `quality`；原型质量列已按该语义展示 good / uncertain / bad（+ reason）。
   见 [quality-flag-design.md](2026-12-26-quality-flag-design.md)。
6. 控制页细节待细化：命令模板的来源（设备模型 / 插件 / 平台下发）、角色分级（仅管理员）、是否需要双人复核、写保护白名单、批量下发、操作审计持久化与查询端点。
7. ~~模型点表没有读写属性~~（**已裁决，2026-12-25**）：复用既有 `TagTemplate.rw`（`r`/`rw`，`Default=R`），`GET /api/v1/tags` effective 视图每 tag 暴露 `rw`（V2G-G3）；前端按 `<devid>.<tag>` 关联禁用只读点的「下置」并提示原因，插件写门禁（`WriteAcl` / `target.rw`）仍独立拒绝。
8. ~~脚本市场浏览的后端缺口~~（**已裁决，2026-12-25**）：已落地 `GET /api/v1/lua/packages/catalog`（V2G-G6，拉 Hub 目录 + 验签 + 标 `installed` / `installed_version` / `allowed`），安装复用 `POST /api/v1/lua/packages/sync`；目录条目不含名称/描述/README（详见 §6.3 投影字段，卡片丰富信息为示意）。
9. ~~设备模型拉取的后端缺口~~（**已裁决，2026-12-25，方案 A**）：已落地 rs-iot `GET /api/v1/devmodel/catalog` + `POST /api/v1/devmodel/pull` 与 DMP 侧 `GET /api/v1/sync/catalog`（V2G-G7）；`projection` 必填；被动推送 `sync/apply` 通道原样保留；已有设备换版本走 `devreg/retarget`。详见 [前端 v2 后端适配缺口 TODO](2026-12-25-frontend-v2-backend-gaps-todo.md)。
10. ~~插件表单 schema 覆盖缺口~~（**已裁决，2026-12-25**）：`GET /api/v1/plugins` 已下发 `schema_version`（当前 1）与 `schemas`（7 个 app_code，默认值引用后端常量并有对拍测试，V2G-G5）；前端后端优先、本地镜像兜底；其余插件仍回退 JSON 文本框，后续随插件逐个扩展 schema。
11. ~~实例表单内联新建设备~~（**已裁决，2026-12-25**）：保留「设备模型 → 设备注册 → 采集实例绑定」三层数据模型；一期由前端编排（先 `devreg/set` 后 `inst/set`，实例保存失败只回滚本次新建设备）；后端 `POST /api/v1/devreg/batch`（复用内部 `set_devices`）与复合端点后置。
12. ~~市场下载物修改语义~~（**已裁决，2026-12-25**）：「复刻为本地（保留原包）」与「解除托管（原地）」**并存**，复刻为推荐修改入口；原托管版本保留可继续升级。后端建议补 `POST /api/v1/sync/clone` / `devmodel/clone` 与脚本整包复制端点（现有 `save_script` 只写 `main.lua`）。
13. 云端发布者账户与本地导出（后期）：Hub / DMP 发布者账户、审核流程；本地模型导出与 Lua `.luapkg` 打包器（manifest v1 + 签名）；发布凭据由网关配置 / secrets 注入，不进浏览器。原型仅保留「我的发布 / 申请发布」占位。
14. 本地脚本保存前校验与重载统一（另立后端任务）：本地脚本没有语法检查 / 试运行 REST 端点；`/api/v1/lua/reload` 文档语义当前仅 `luaClient`，transform / north 重载方式待确认与统一。
15. 外部集成插件后端契约（待实现，2026-12-26 原型方案）：统一 `GET /api/v1/integrations` registry + manifest/provider；mole 按 RPX 计划落 `src/netop/`（P0–P2），vnt2 需另立 ADR；本次只交付原型与界面方案（§6.5），未动后端代码。
16. 集成安全与审计执行细节（待实现）：secrets 只写不回显、动作二次确认、状态 / 日志 / 错误脱敏、管理员权限与动作审计、自更新源校验；建议与 RPX P2 安全硬化一并落地。

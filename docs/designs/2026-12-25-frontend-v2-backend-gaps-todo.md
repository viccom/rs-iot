# 前端 v2 后端适配缺口 TODO

> **状态**：implemented（G1–G8 全部落地）
> **日期**：2026-12-25
> **实施**：V2G-G1（告警确认/过滤，`ALM-T1`–`T4`）、G2（`/logs/recent?inst_id=`）、G3（`/tags` 暴露 `rw`）、G4（实时质量位，`QLY-T-Q1`–`T-Q7`）、G5（`/plugins` 下发 app_config schema）、G6（`/lua/packages/catalog` 目录浏览）、G7（`/devmodel/{catalog,pull}` 主动拉取，方案 A；DMP 侧 `GET /sync/catalog`）——均 2026-12-25/26 落地
> **代码**：G2——`src/log_ringbuffer.rs`（`LogQuery` + `query()`，`recent()` 转调）、`src/api/routes_logs.rs`（`inst_id` 参数）；G4——`src/types.rs`（`Quality`/`TagQuality`）、`src/db/rtdata.rs`（cell 第 4 位 + RMW）、`src/api/routes_rtdata_subscribe.rs`、`src/pipeline.rs`、`src/event_bus.rs`、`src/history/{rows,chronix,mod}.rs`、`frontend/src/{types.ts,stores/monitor.ts}`
> **测试**：G2——`src/log_ringbuffer.rs` 内 4 例 + `tests/log_e2e.rs` 的 `logs_recent_filters_by_inst_id`；G4——QLY 各档（`cargo test --features history --lib`）+ `history_bi_e2e` + 前端 vitest
> **遗留**：无（G1–G8 全部落地）
> **任务前缀**：V2G

## 0. 结论（TL;DR）

v2 原型（`2026-12-24-admin-ui-redesign-prototype.html`）的页面，后端**大部分已经具备**：实例增删改、实时点位、单点/多点历史、控制下发、系统配置、报文 trace 都能直接对接。

真正缺的是 **8 项**，按「卡不卡 v2 落地」分三档：

- **P0（小而关键，先做）**：G1 告警确认/过滤、G2 日志按实例过滤。
- **P1（能力补齐）**：G3 可写声明、G4 质量位、G5 插件 schema 下发、G6 脚本目录浏览、G7 设备模型目录浏览。
- **P2（数据建模）**：G8 告警缺设备维度。

## 1. 核对方法

以原型视图为索引，逐项对照 `src/api/mod.rs` 的路由表与对应 handler：**只登记「v2 页面要展示或操作、但后端取不到 / 做不到」的项**；原型阶段已确认可用的不列（见 §3）。

## 2. 缺口清单

| ID | 视图 | v2 需要 | 后端现状 | 缺口 | 优先级 |
|---|---|---|---|---|---|
| **G1** | 告警 | 确认、批量确认、首次触发、按等级筛选 | ✅ 已落地（`ALM-T1`–`T4`）：`/alarms` 过滤 + `/alarms/ack` + `first_ts` + SSE ack | — | **P0** |
| **G2** | 实例 / 系统日志 | 实例抽屉「运行日志」按实例过滤 | `GET /logs/recent` 仅 `level` / `target` / `limit`；实例标识在 `fields.inst_id` | 新增 `?inst_id=` | **P0** |
| **G3** | 数据 | 行内「下置」需禁用只读点 | ✅ 已落地（复用既有 `TagTemplate.rw`，在 `/tags` effective 视图暴露 `rw`） | — | P1 |
| **G4** | 数据 | 实时表「质量」列 | ✅ 已落地（QLY-T-Q1–T-Q7）：cell 第 4 位 `[q, reason?]` + SSE/历史/前端 | — | P1 |
| **G5** | 实例 | 新建表单按 `app_code` 渲染分段字段 | ✅ 已落地（`/plugins` 下发 `schemas` + `schema_version`；前端后端优先、回落本地镜像） | — | P1 |
| **G6** | 市场 | 脚本市场浏览目录 | ✅ 已落地（`GET /lua/packages/catalog` 只读投影 + 前端 lua store `loadCatalog`/`syncPackage`） | — | P1 |
| **G7** | 市场 | 设备模型市场浏览并安装 | ✅ 已落地（方案 A：rs-iot `/devmodel/catalog` + `/devmodel/pull`；DMP `GET /sync/catalog` 目录端点） | — | P1 |
| **G8** | 数据 | 设备卡片显示该设备告警数 | ✅ 已落地（方案 B：`ctx:fire_event` 可选 `devid` + 宿主归属校验 + `/alarms?devid=` 过滤） | — | P2 |

## 3. 已具备（不用改）

- **实例**：`GET /inst/roster`（配置 ∪ 运行态，含 `state`）、`POST /inst/set`（整体反序列化校验 + 采集组校验 + 外部实例签发一次性 token）、`POST /inst/delete`（级联清理）、`POST /purge`。
- **运行态**：`GET /inst/stats`、`POST /startinst` / `stopinst`、`GET /inst/trace`（报文开关）、`POST /lua/reload`。
- **数据**：`GET /rtdatas`（实时点位）、`GET /history?dev_id&tag&start&end&agg&interval&limit`（单序列）、`POST /history/batch`（多序列，上限见 handler）、`GET /history/stats`。
- **控制**：`POST /command/send`（`instance + devid + cmd + data`，可等回执）。
- **系统**：`GET /logs/recent`、`GET /events`（SSE：`log` / `packet` / `state` / `rtdata` / `alarm`）、`GET /config`（脱敏）、`GET /sysinfo` / `sysstatus`。
- **模型/脚本**：`devmodels` / `devmodel/set|update|delete`、`devreg`、`devices`、`lua/scripts`、`lua/script/save|get|versions|rollback`、`lua/packages` + `import|rollback|detach|remove|sync`、`sync/apply|adopt|detach|retire|status`。

## 4. 各缺口落地要点

### G1 告警确认与过滤 → 见告警 P0 文档

ADR、接口草案、分期与验收均在 [2026-12-25-alarm-p0-ack-and-query-todo.md](2026-12-25-alarm-p0-ack-and-query-todo.md)，本篇不重复。

### G2 日志按实例过滤

**实施状态**：已完成（2026-12-25，`V2G-G2`）。

- `GET /api/v1/logs/recent` 增 `?inst_id=`：匹配 `LogEntry.fields.inst_id`（**日志已带该字段**，`src/log_ringbuffer.rs` 的测试即按此断言）；缺省不过滤，保持兼容。
- 注意语义：ring buffer 是**进程级**的，实例停止后其历史日志仍在缓冲区内，可继续查；重启进程后清空（与现状一致）。
- v2 实例抽屉的「运行日志」Tab 用此参数；「通讯报文」走 `POST /inst/trace` 激活 60s + SSE `packet`（按 `inst_id` 过滤），断连可补拉 `GET /logs/recent?target=io_trace&inst_id=`。
- 验收：`?inst_id=` 只返回该实例；无参返回全量；不存在的 `inst_id` 返回 `[]`（不是 404）。

### G3 可写声明（`TagProps.rw`）

**实施状态**：已完成（2026-12-25，`V2G-G3`）——**方案修正**：文档初版提议在 `TagProps` 新增 `rw`，但核查发现**设备模型层早已有** `TagTemplate.rw: TagRw`（`r`/`rw`，2026-08-25 M-1 落地），且已驱动装配期写门禁 `WriteAcl`（modbus/s7/s7ppi/dlt645 写路径 `acl.check`；opcua/dlms 用 `target.rw` 校验）。在 `TagProps` 再开一个 `rw` 会造第二事实源、且与插件实际门禁可能漂移。故**复用既有 `TagTemplate.rw`**，只补"暴露"：

- `GET /api/v1/tags` 的 effective 视图每 tag 增 `rw`（`"r"`/`"rw"`），来源即 `TagTemplate.rw`；前端按 `<devid>.<tag>` 键关联，禁用只读点的「下置」。
- 写入面不变：`rw` 是**模板级**声明（`devmodel/set|update` 的 `tags[].rw`），非设备覆盖（`TagOverride` 不加 `rw`）——可写性是型号语义，不是逐设备差异；确需逐设备差异时后续在 `TagOverride` 加（P2，非本项）。
- 兼容：`rw` 是响应**新增字段**，旧消费者忽略；`TagRw` 有 `Default = R`（最小权限），存量模型无行为变化。
- 验收：`GET /tags` 响应含 `rw`；`tests/tag_effective_e2e.rs` 断言模板 `rw=rw` 与缺省 `r`；后端写路径仍由 `WriteAcl`/`target.rw` 独立拒绝（双保险，不因前端禁用而放松）。

### G4 实时质量位 → 已出设计（[2026-12-26-quality-flag-design.md](2026-12-26-quality-flag-design.md)，`QLY`）

**状态**：✅ 已完成（2026-12-26，`QLY-T-Q1`–`T-Q7`，方案 A——**追加 cell 第 4 位**而非可选参数；前置 0 处严格长度判定，6 处 cell 消费者全正向索引，旧消费者零破坏）。

- **实现形状**：rtdata cell `[ts, localTime, value]`（good）或 `[ts, localTime, value, [quality, reason?]]`（非 good）；质量与 `ts` 同源（采集时刻）。SSE `RtdataSample.quality`、历史点 `quality`、`/history/stats` `last_quality`。
- **来源**：OPC UA StatusCode 透传（Bad/Uncertain/Good→None）；无质量协议不伪造字段（缺省 = good）。
- **前端**：v1 `RtdataCell` 扩 4 元 + SSE 合入（`null` 值不覆盖有效值，只更新质量位）；v2 原型质量列已接真值。
- 详见 [2026-12-26-quality-flag-design.md](2026-12-26-quality-flag-design.md)（D1–D7、T-Q1–T-Q7、审查修复 P0-1/P0-2/P0-3）。

### G5 插件 schema 下发

- 现状：`GET /api/v1/plugins` 只返回 `source_names` / `sink_names`；表单字段由 `frontend/src/lib/pluginSchemas.ts` 镜像维护（该文件头部已注明「双侧同步」的审计债）。
- 建议：`GET /api/v1/plugins` 扩为按 `app_code` 返回字段清单——`{key, label, type, default, options, required, hint}`，字段类型枚举 `string|number|bool|select|string[]`（与前端现有 `FieldType` 对齐）。
- 前端策略：优先用后端 schema，取不到时回落本地镜像（灰度期两套并存）。
- 版本：schema 随插件版本演进，响应里带 `schema_version`，前端遇不识别版本回落 JSON。
- 验收：前端删掉本地镜像后仍能渲染全部内置插件的表单；默认值与后端 `parse_cfg` 一致（对拍测试）。

### G5 插件 schema 下发

**实施状态**：已完成（2026-12-25，`V2G-G5`）。

- 后端新增 `src/plugin/schema.rs`：`PluginField`/`PluginSchema` 类型 + 各插件字段表（`SCHEMAS`，按 feature 门控——与 `registry::source_names()` 同源，未编入插件不进表）；`default` 引用各插件 config 常量（`DEFAULT_*`，单一事实源），单测对拍锁防漂移。
- `GET /api/v1/plugins` 增 `schemas`（数组）与 `schema_version`（当前 1）；形状见 rest-api §4.21。
- 前端 `stores/pluginSchema.ts`：`load()` 拉后端 schema（失败静默、可重试）；`lib/pluginSchemas.ts` 的 `schemaFor`/`defaultAppConfig` 加可选 `remote` 参数——后端优先、取不到回落本地镜像；`InstanceForm` 挂载时 `load()` 并在渲染/默认值处传入后端 schema。
- **灰度与兼容**：`schema_version` 不识别 → 前端忽略后端 schema 回退本地镜像；旧后端（无 `schemas`）行为与改造前一致。前端本地镜像暂**保留**（离线/旧后端兜底），后续可随稳定删除镜像与 `schema-values.test.ts`。
- 验收：`cargo test --lib plugin::schema`（3 例：覆盖范围/默认值对拍/JSON 形状）+ `routes_sys::tests::plugins_payload_includes_schema_version_and_schemas`；前端 `pluginSchema.test.ts`（4 例：后端优先/版本不符回退/失败回退/短路）。

### G6 脚本目录浏览

- 现状：`GET /lua/packages` 只列**已安装**；`POST /lua/packages/sync` 按包名拉取；没有「列目录」。
- 建议：新增 `GET /api/v1/lua/packages/catalog`——网关代理 Hub 目录，返回 `{items:[{id, name, publisher, version, role, size, signature_ok, allowed}]}`；`allowed` 由 publisher 白名单判定。
- 安装仍复用 `POST /lua/packages/sync`（已支持未安装包取 channel 最新）。
- 失败语义：Hub 不可达 → 503 + `reason`；白名单外条目照常返回但 `allowed=false`（前端置灰并说明原因）。
- 验收：市场页能列出未安装包；点击安装走现有 sync；断网时页面给出明确错误。

### G6 脚本目录浏览

**实施状态**：已完成（2026-12-25，`V2G-G6`）。

- 后端 `sync.rs` 增 `fetch_catalog`/`fetch_catalog_with_fetcher`（fetcher 可注入便于测试）+ `CatalogListing`/`CatalogEntry`：拉 `index.json` + 验签（与 sync 同信任口径），**不下载 artifact**；每 id 取渠道内最高版本，标 `installed`/`installed_version`/`allowed`（publisher 白名单判定）。
- REST：`GET /api/v1/lua/packages/catalog`（`?catalog_url=&catalog_token=&channel=`，缺省用配置）——Hub 不可达 502 `catalog_unreachable`，缺 URL 400 `catalog_invalid`（`lua-http` feature 门控，与 `sync` 同档）。
- 安装仍复用 `POST /lua/packages/sync`（未改）。
- 前端 `stores/lua.ts` 增 `loadCatalog`/`loadInstalledPackages`/`syncPackage` 与 `CatalogEntry`/`InstalledPackage` 类型（v1 store 面；v2 市场页 UI 已随 AUV2 落地 2026-12-26）。
- 验收：后端 `packages::sync::tests::{catalog_projects_latest_per_id_with_installed_and_allowed, catalog_empty_whitelist_allows_all_and_beta_channel}`；前端 `lua.test.ts` 4 例（目录解析/失败/安装 body/已安装）。

### G7 设备模型目录浏览与拉取

- 现状：网关**被动接收**——平台同步器推送 bundle，`sync/apply` / `sync/adopt` 落库；`sync/status` 只列本地已托管模型。
- 两个方案（取舍待定，见设计标准 §10.9）：
  - **A**：网关新增 `GET /api/v1/devmodel/catalog` + `POST /api/v1/devmodel/pull`，主动拉取。
  - **B**：维持推送模型，平台侧提供「推送到此网关」，网关只保留 `sync/status`。
- 判据：若现场网关普遍出网受限 → 选 B；若需要网关侧自助选型 → 选 A。
- 验收：市场页能列目录并安装；安装后模型出现在「设备模型」且标记为平台托管只读。

### G7 设备模型目录浏览与拉取

**实施状态**：已完成（2026-12-25，`V2G-G7`，**方案 A**——网关主动拉取）。

- **DMP 侧**：新增 `GET /api/v1/sync/catalog?projection=<name@ver>&vendor=&category=&q=`——列投影可见型号（每型号最高已发布版本）：`{projection,schema,items:[{model_code,model_id,revision,vendor_id,vendor,category_id,category,model_no,name,desc,points}]}`；只列**已发布**投影（草稿 → 409）。DMP 仓的 sync 路由与 `CatalogQuery` 请求类型。
- **rs-iot 侧**：新增 `src/model/platform.rs`（出站，`lua-http` 门控）——`fetch_catalog`（代理平台 catalog + 标本地 `synced`）/`fetch_bundle`（拉平台 bundle）；REST `GET /api/v1/devmodel/catalog` + `POST /api/v1/devmodel/pull`（pull 拉 bundle 交既有 `sync/apply` 复用全部校验）；配置 `devmodel_catalog_url`/`devmodel_catalog_token`（`redact_config` 脱敏）。
- 平台被动推送 `sync/apply` 通道**原样保留**，主动拉取与被动推送并存。
- 验收：DMP `tests/m2_versions.rs::projection_catalog_lists_published_models`；rs-iot `tests/devmodel_pull_e2e.rs`（catalog→pull→status→synced 往返 + 502 失败语义）；`model::platform` 单测 3 例。

### G8 告警缺设备维度

- 现状：告警只有 `source`（实例 ID）。`limit-alarm` 脚本把 key 写成 `<devid>.<tag>` 前缀，但 **key 是脚本自定义的**，前端按前缀解析设备是脆弱约定；内建系统告警（`src/history/alarm.rs`）的 `source` 是 `rsiot`，根本没有设备维度。
- 选项：
  - **A**：把「key 前缀 = devid」写成文档约定，前端按前缀聚合（零后端改动，但脆弱）。
  - **B（建议）**：`ctx:fire_event` 增可选第 4 参 `devid`，宿主校验该 devid 属于本实例绑定设备后写入记录；`AlarmItem` 增 `devid: Option<String>`（内建系统告警为 `None`）。
  - **C**：不做设备级，卡片显示「所属实例的告警数」。
- 代价：B 改 Lua API（Hub 包需同步），且要与 `AlarmRecord` 的字段演进一起做（可并入告警 P1）。
- 验收：设备卡片告警数与 `GET /alarms?source=<inst>` 的条数对得上。

**实施状态**：已完成（2026-12-25，`V2G-G8`，**方案 B**）。

- **数据层**：`AlarmRecord`/`AlarmItem` 增 `devid: Option<String>`（`serde(default)`，旧记录零迁移）；`db::alarms::fire` 增 `devid` 参数；`EventPayload::Alarm` 增 `devid`（fire/clear/ack 三动作回填）。
- **Lua API**：`ctx:fire_event(key, level, message, devid?)` 第 4 参可选——**宿主校验** `devid ∈ 实例绑定设备 ∪ 运行时上报设备`，否则 `nil, err`（防伪造归属，与 `source` 不可伪造同哲学）。内建系统告警（`history/alarm.rs`）传 `None`。
- **REST**：`GET /alarms` 输出 `devid`（未关联 → `null`）；增 `?devid=` 过滤（精确；`devid=none` = 只列无设备维度的内建告警）。
- **前端**：`AlarmItem`/`AlarmEvent` 增 `devid`；`onAlarm` fire 帧回填（设备卡片可按 `devid` 聚合告警数）。
- 验收：`lua_core::api::tests::fire_event_devid_validated_and_carried`（绑定成功/非绑定拒绝/不传 → None）；`tests/alarm_e2e.rs::alarms_expose_and_filter_by_devid`；前端 `monitor.test.ts` 补 devid 断言。

## 5. 分期建议

| 批次 | 内容 | 理由 |
|---|---|---|
| **P0** | G1 + G2（**均已完成**） | 都是小改动，但直接卡住 v2 告警页与实例抽屉；先做能让 v2 前端开工 |
| **P1** | （G3–G7 已完成） | 能力补齐 |
| **P2** | G8（**已完成**） | 方案 B 已落地 |

顺序建议：G2（半天）→ G1（1 天）→ G3（半天）→ G5（1–2 天）→ G6（1–2 天）→ G7（取决于方案）→ G4（需先定形状）→ G8。

## 6. 验收

- **G2**：`/logs/recent?inst_id=` 过滤正确；无参兼容；未知 `inst_id` 返回 `[]`。
- **G3**：`rw=false` 的点在前端禁用；直接调 `command/send` 仍被插件拒绝。
- **G4**：旧消费者零变化；新形状带 `quality`；OPC UA 质量、Modbus 映射各一条用例。
- **G5**：前端移除本地 schema 镜像后，全部内置插件表单仍可渲染；默认值与 `parse_cfg` 对拍一致。
- **G6**：目录可列、可安装、断网有明确错误、白名单外条目置灰。
- **G7**：按选定方案验收（A：目录+拉取；B：平台推送后网关可见）。
- **G8**：设备告警数与按 `source` 聚合的条数一致。

门禁统一：`cargo test -p rs-iot --features lua`、`cargo clippy --all-features -- -D warnings`、`just check`。

## 7. 风险

- **G4 形状变更**是唯一可能破坏既有消费者的一项，必须走「可选参数 / 新字段」而非改数组长度。
- **G5 是新契约**：schema 一旦下发就形成兼容承诺，需要 `schema_version` 与回落策略，避免前端与后端互相锁死。
- **G7 依赖平台侧**：若选 B，网关侧工作量很小但产品闭环依赖平台排期。
- **G6/G7 都是出网调用**：需复用现有 HTTP 客户端与超时/重试口径，避免拖慢管理台请求。

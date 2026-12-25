# 前端 v2（二轮原型）后端改造与接口适配清单

> **状态**：in-review（2026-12-26 评估；待评审后排期，未动代码）
> **日期**：2026-12-26
> **实施**：未开始
> **代码**：涉及 `src/api`、`src/model`、`src/plugin/lua_core/packages`、`src/config.rs`；拟新增集成注册表（`src/integration/`）与 mole provider（按 RPX 落 `src/netop/`）
> **测试**：待补（每项验收见 §4）
> **遗留**：全部（按 §4 分期）
> **任务前缀**：V2B
> **关联**：[前端设计标准 v1](2026-12-24-frontend-design-system.md)（§6.3 / §6.5）、[v2 原型](2026-12-24-admin-ui-redesign-prototype.html)、[一轮缺口 TODO](2026-12-25-frontend-v2-backend-gaps-todo.md)（G1–G8 已落地）、[mole 反代 RPX 计划](2026-12-25-reverse-proxy-mole-orchestration-plan.md)

## 0. 结论（TL;DR）

一轮 G1–G8 已覆盖原型大部分读取 / 操作面。对二轮原型逐视图核对后，**真正还需要后端改造的集中在五类**：

1. **设备模型元数据**：原型模型表单的「显示名称 / 协议 / 参数说明与默认值」在后端 `DeviceModel` 中不存在（`params` 只是 `Vec<String>` 名字数组）。
2. **市场「复刻为本地」**：模型与脚本都缺 clone 端点（原地 detach 已有）。
3. **脚本编辑器**：本地脚本列表缺摘要（角色 / 版本数 / 引用实例）、无语法校验端点；手动 reload 仅 `luaClient`。
4. **错误语义统一**：`/inst/set` 用 HTTP 200 携带业务错误，`/devreg/set` 与部分 `/devmodel/*` 返回纯文本，新接口用 `error_json`——前端需要统一契约。
5. **外部集成**：mole / vnt2 需要全新的集成注册表 + provider（mole 走 RPX；vnt2 需另立 ADR）。

另有一批**只改前端即可适配**的契约点（`app_type` 映射、`logs?level=` 阈值语义、版本用时间戳、trace 走 SSE packet、多表 join），集中在 §3。

## 1. 已具备（直接对接，无需改造）

| 域 | 现有端点 | 核对要点 |
|---|---|---|
| 实例 / 运行 | `GET /inst/roster`（配置∪状态，密码脱敏）、`POST /inst/set`、`POST /inst/delete`、`GET /inst/stats`、`POST /startinst` / `stopinst`、`POST /lua/reload`、`GET/POST/DELETE /inst/trace`、`POST /command/send`、`GET /events` | roster 与 InstConfig 结构见 `src/api/routes_inst.rs:39`、`src/types.rs:386`；write ack 走 `command/send`（`src/api/routes_command.rs:57`） |
| 数据 / 历史 | `GET /rtdatas`、`GET /rtdatas/subscribe`、`GET /tags`（含 `rw`）、`GET /history`、`POST /history/batch`、`GET /history/stats` | 实时/历史/质量位均为已落地能力；`/tags` effective 含 `history/deadband/unit/desc/rw`（`src/api/routes_tag.rs`） |
| 告警 | `GET /alarms`（`level/source/ack/devid/q/limit`）、`POST /alarms/ack`、`DELETE /alarms?key=`、SSE `alarm` | `AlarmItem` 含 `devid/first_ts/ack_by/ack_ts`（`src/db/alarms.rs:51`） |
| 设备模型 / 设备注册 | `GET /devmodels`、`POST /devmodel/set`（create-only）、`POST /devmodel/update`、`POST /devmodel/delete`、`GET /devreg`、`POST /devreg/set`、`POST /devreg/delete`、`POST /devreg/retarget`、`POST /sync/{apply,adopt,detach,retire}`、`GET /sync/status`、`GET /devmodel/catalog`、`POST /devmodel/pull` | 模型/设备/同步主体见 `src/api/routes_model.rs`、`src/api/routes_devreg.rs`、`src/api/routes_sync.rs`；平台托管只读闸、批量 retarget、pull 均已有 |
| 脚本 / 市场 | `GET /lua/scripts`、`GET /lua/script`、`POST /lua/script/save`、`GET /lua/script/versions`、`POST /lua/script/rollback`、`GET /lua/packages`、`GET /lua/packages/{name}`、`POST /lua/packages/{name}/detach`、`POST /lua/packages/sync`、`GET /lua/packages/catalog` | 目录条目字段见 `src/plugin/lua_core/packages/sync.rs:90`；已安装包列表含 `referenced_by`（`src/plugin/lua_core/packages/query.rs:59`） |
| 系统 | `GET /sysstatus`、`GET /sysinfo`、`GET /config`（脱敏）、`GET /plugins`（含 schema）、`GET /logs/recent`（`inst_id`）、`GET /metrics` | `/config` 遮蔽 jwt/mqtt/lux/目录 token（`src/api/routes_sys.rs:259`） |

## 2. 后端改造清单（V2B）

### 2.1 设备模型 / 市场

| ID | 改造 | 现状与证据 | 建议 | 优先级 |
|---|---|---|---|---|
| **V2B-1** | `DeviceModel` 元数据扩展 | `DeviceModel` 无 `name` / `protocol`（`src/model/types.rs:36`）；`params` 只是 `Vec<String>`（`:54`），无说明 / 默认值；`TagTemplate` 已有 `name/data_type/addr/rw/props`（`:77`），可覆盖原型标签模板八列（`props` 见 `src/types.rs:203`）；`CatalogItem` 有 `name`（`src/model/platform.rs:17`）但 pull 落库丢失 | 与 DMP 契约协同，给 `DeviceModel` 增可选 `name`、`protocol`、`param_specs`（按参数名给 `desc/default`），全部 `#[serde(default)]` 零迁移；`devmodel/pull` 写入 `name`。**降级方案**：显示名用 `model_no/desc`、协议从地址前缀推导、参数说明/默认值仅前端提示（不改模型契约） | **P0（先定方案）** |
| **V2B-2** | 模型「复刻为本地」 | 仅有原地 `POST /sync/detach`（`src/api/routes_sync.rs:115`，清 provenance）；无 clone | 新增 `POST /api/v1/devmodel/clone`（或 `sync/clone`）body `{source_model_id, new_model_id}`：复制模型内容、去 provenance、校验 id 冲突；引用设备切换继续由前端调 `POST /devreg/retarget` | **P0** |
| **V2B-3** | 脚本「复刻为本地」 | 仅有 `POST /lua/packages/{install_name}/detach`（`src/api/routes_lua_packages.rs:94`）；`save_script` 只写 `main.lua`（`src/api/routes_lua.rs:115`），复制整包会丢 manifest/README | 新增 `POST /api/v1/lua/packages/{install_name}/clone` body `{new_name}`：复制整包目录、去掉 `.package.json`、校验目标名冲突；原托管包保留 | **P0** |
| **V2B-4** | 消费投影默认值持久化 | `AppConfig` 无 projection 字段（`src/config.rs:49`）；`devmodel/catalog` / `pull` 每次必须传 `projection`（`src/api/routes_sync.rs:156`、`:214`）；原型系统配置与市场源状态条需要一个默认值 | 配置增 `devmodel_projection`（默认如 `rs-iot-edge@3`），catalog/pull 缺省取它；或明确放前端 localStorage 并在文档写死口径 | **P1** |

### 2.2 实例 / 设备注册

| ID | 改造 | 现状与证据 | 建议 | 优先级 |
|---|---|---|---|---|
| **V2B-5** | 错误语义统一 | `/inst/set` 校验失败返回 HTTP 200 `{status:"error", msg}`（`src/api/routes_inst.rs:104`）；`devreg/set` 校验失败 400 纯文本（`src/api/routes_devreg.rs:86`）；`devmodel/set` / `update` 混用纯文本与 `error_json` | 统一为 `{error:{code,message,details?}}` + 合理 4xx；旧调用方需兼容的端点可加版本/开关。前端在统一前必须把 `200+status:"error"` 视为失败（否则「前端编排失败回滚」会漏） | **P0** |
| **V2B-6** | `devreg/batch` 与可选复合端点 | 一期已裁决前端编排（逐台 `devreg/set` → `inst/set`，失败回滚本次新建设备）；后端无批量端点 | 后置：`POST /api/v1/devreg/batch` 复用 `store::set_devices_unlocked`（整批原子）；可选「设备+实例」复合端点。保持现有失败回滚语义 | **P2（已裁决后置）** |

### 2.3 脚本

| ID | 改造 | 现状与证据 | 建议 | 优先级 |
|---|---|---|---|---|
| **V2B-7** | 本地脚本摘要 | `GET /lua/scripts` 只返回名字（`src/api/routes_lua.rs:85`）；原型列表要角色 / 版本 / 引用实例；v1 已用 roster 反查引用（`frontend/src/views/Lua.vue:82`） | 增加 `?detail=1` 或新摘要端点，返回 `{name, role, version_count, latest_ts, referenced_by, modified?}`（role 可由 `main.lua` 头部 `-- @role` 解析）；避免前端 3N+1 | **P1** |
| **V2B-8** | 本地脚本校验 | `save_script` 直接落盘，无语法/角色校验；本地脚本没有 validate / 试运行端点 | 新增 `POST /api/v1/lua/script/validate`（仅编译/解析、不执行），返回 `{ok, role, errors:[{line,message}], warnings}`；可选保存前校验。试运行仍不做（沙箱另行设计） | **P1** |
| **V2B-9** | 统一 reload | 手动 `POST /lua/reload?inst_id=` 仅接受 `luaClient`（`src/api/routes_lua.rs:65`、`src/plugin/lua_core/reload.rs:47`）；批量/包引用 reload 已覆盖 `luaClient/luaNorth/luaTransform`（`reload.rs:108`） | 扩展现有 reload（或新增 `POST /inst/reload`）覆盖三类 Lua 实例；或前端对 transform/north 走 stopinst+startinst，并在 UI 标注语义 | **P1** |
| **V2B-10** | 派生点 / 实例运行时视图 | 脚本编辑器的「实时数据」需要展示派生点；`/rtdatas` 是全设备数据，无不按实例过滤的派生点视图 | 约定派生点 devid 规则（如实例 id）或提供按实例查询的轻量端点；否则前端只能按实例绑定的设备过滤，transform 派生点会漏 | **P2** |

### 2.4 外部集成（mole / vnt2 / 未来）

| ID | 改造 | 现状与证据 | 建议 | 优先级 |
|---|---|---|---|---|
| **V2B-11** | 集成注册表与统一 API | 后端完全没有 integration 端点；原型与设计标准 §6.5 已定 UI / manifest | 新增 `src/integration/`（拟新增）聚合层：`GET /api/v1/integrations`、`GET /{id}`、`PUT /{id}/config`、`POST /{id}/actions/{action}`、`GET /{id}/logs`、`GET /{id}/view/{panel}`（+可选 SSE `integration`）；provider 接口返回 manifest + state + action；默认关、无配置零变化；secrets 写-only | **P1** |
| **V2B-12** | mole provider（对齐 RPX） | RPX 计划（in-review）已定 `src/netop/`、server REST 写路径、client REST 回读、安全门禁；尚无 `[networking]` 配置与路由 | 按 RPX P0–P2 实现，并适配成 integration provider：配置 `[networking]`（enabled/server_url/client_id/server_token→secrets/mapping_name/client_rest/target）；probes（client `/api/status|version`、server `/api/v1/nodes|tunnels`）；动作 enable/disable/restart/check-update/self-update；子域名派生；TLS+强凭据+Token+RBAC 门禁。进程监督先 delegated（warden/systemd），managed 后置 | **P1–P2** |
| **V2B-13** | vnt2 provider（需另立 ADR） | 仅契约讨论（ADR §3 明确 vnt2 另立 ADR）；vnt2_web 本地 API 已具备（`/api/instances`、`/api/start|stop|restart`、`/api/config`、`/api/subscription/preview|status|detach`、`/api/peers`、`/api/instance/logs`） | 另立 ADR 后实现 provider：配置 web_addr/web_token(secret)/auth_strict/runtime_mode/auto_start/poll_secs；实例列表/启停/重启/移除；添加配置（订阅码 preview 或 TOML）；对端/路由；实例日志。**vnt2_web 无 check-update 接口**，原型的「检查更新」需禁用或改走订阅/远程升级 | **P2** |
| **V2B-14** | 集成日志 / 密钥 / 审计 | mole client 无日志 API（仅 vpn-manager 隧道日志）；vnt2_web 有 `/api/instance/logs`；`db/secrets` / `/api/secret/*` 已有（`src/api/routes_secret.rs`） | 定 provider 日志来源：mole 用受管进程 stdout / warden / journald 采集并写入 `integration:<id>` 日志环；vnt2 透传 `/api/instance/logs` 归一化；secret 走 secrets 只写不回显；若配置并入 `AppConfig` 须扩展 `redact_config`（`src/api/routes_sys.rs:259`）；动作加管理员审计；安全门禁必须后端强制 | **P1–P2** |
| **V2B-15** | 我的发布 / 本地导出（后期） | 原型为占位；Hub 有 Publish/Review 雏形，DMP 账户待补；本地模型导出与 `.luapkg` 打包器未实现 | 后期：`GET /devmodel/{id}/export`、本地 `.luapkg` 打包（manifest v1 + 签名）、Hub/DMP 发布者账户与提交审核；发布凭据走配置 / secrets，不进浏览器 | **P3** |

### 2.5 总览 / 可选优化

| ID | 改造 | 现状与证据 | 建议 | 优先级 |
|---|---|---|---|---|
| **V2B-16** | 总览 / 设备宫格摘要 | `/rtdatas` 默认返回全量设备点位（`src/api/routes_rtdata.rs:76`）；`/sysstatus` 无实时点数 / 设备摘要（`src/api/routes_sys.rs:56`） | 可选 `GET /api/v1/rtdata/summary`（每设备点数、last_ts、在线启发、关键值）或 `/sysstatus` 增 `rtdata_points`；小规模部署前端可先全量拉取后现算 | **P2（非阻塞）** |
| **V2B-17** | `/logs/recent` 精确级别 | `level` 是最低级别阈值（`src/log_ringbuffer.rs:32`、`:86`），不是精确匹配；无 `q` | 原型级别 chips 若要求精确，前端客户端过滤；或后端加 `level_exact` / `levels` 参数（低优先） | **P2（可选）** |

## 3. 仅前端适配（无需新后端接口）

- **`POST /inst/set`**：body 为 `{inst_id, object}`，`object` 必须是完整 `InstConfig`，含 `app_type: "south"|"north"`（`src/types.rs:259`、`:386`）；二轮原型按角色 Tab 选择，需映射：`north` → `north`，采集 / 加工 / 外部 / 系统 → `south`（luaTransform 是 Source）。校验失败当前可能 HTTP 200 + `{status:"error"}`，先按失败处理。
- **实例失败回滚**：新建实例前逐台 `devreg/set`；`inst/set` 失败（含 200+error）时对本次新建设备调用 `POST /devreg/delete`，已有设备不动。
- **`GET /devmodels` / `GET /devreg`**：返回对象 map（按 `model_id` / `devid`），非数组；`devreg` 每项带 `effective`（可能较大，设备抽屉优先用 `GET /tags?dev_id=`）；模型引用数、设备归属实例需分别 join `devreg` / `inst/roster`。
- **模型新建 vs 编辑**：新建 `POST /devmodel/set`（create-only，重名 409）；编辑 `POST /devmodel/update`（整包替换 + 引用预检 409 `conflicts`）；更新后引用设备需重启实例生效。
- **目录 / 同步**：`GET /devmodel/catalog`、`POST /devmodel/pull` 都必须带 `projection`；市场「可升级」用 `sync/status`（`ManagedModelStatus`，`src/model/sync.rs:129`）与 catalog join；`synced` 只表示同 `model_id` 已托管。
- **`GET /lua/scripts`**：仅名字；role 需读 `GET /lua/script?name=` 解析 `-- @role`，引用实例从 `inst/roster` 的 `app_config.script` 反查。**版本接口 `GET /lua/script/versions` 返回 `{ts,size}`**（`src/api/routes_lua.rs:221`），UI 以时间戳展示（原型 vN 为示意）。
- **报文 / 日志**：`GET /inst/trace` 只列激活实例（`src/api/routes_trace.rs:70`），报文数据走 `POST /inst/trace` 激活 60s 后订阅 SSE `packet`（`src/event_bus.rs:70`），断连可补拉 `GET /logs/recent?target=io_trace&inst_id=`；普通日志 `GET /logs/recent?inst_id=`（`level` 为阈值语义，精确 chips 前端过滤）。
- **市场包**：`GET /lua/packages` 已含 `referenced_by / modified / trust / source / roles`，可直接用于已安装托管包表；目录条目无名称/描述，卡片丰富信息是示意。
- **Feature 门控**：`devmodel/catalog|pull` 与 `lua/packages/catalog|sync` 受 `lua-http` 门控（`src/api/mod.rs` 的 cfg 块）；裁剪构建（如仅 `lua`）下这些路由不存在（404），前端应显示「市场不可用」而不是空目录；建议后端补稳定 501/disabled 响应或由 `/plugins` 暴露能力位。
- **告警条数**：`GET /alarms` 默认 `limit=200`、上限 1000（`src/api/routes_alarm.rs`），超量页面需调大 limit 或分页。
- **`GET /config`**：密钥已脱敏为 `***`，不可原样回写（只读页）；`inst/set` 会对回显的密码哨兵做恢复，但 config 页只展示。
- **SSE**：`GET /events?types=log,packet,state,rtdata,alarm`（cookie 鉴权）；`rtdata` 帧带 `dev_ids`/`samples`，lagged 时用 `/rtdatas` 兜底。

## 4. 分期建议

| 阶段 | 内容 | 依赖 / 说明 |
|---|---|---|
| **P0** | V2B-1 方案拍板（模型元数据扩展或降级方案）、V2B-2 / V2B-3 clone、V2B-4 projection、V2B-5 错误语义（或前端先适配） | 不阻塞原型定稿；前三项直接决定模型 / 市场页能否真实落地 |
| **P1** | V2B-7 脚本摘要、V2B-8 validate、V2B-9 reload、V2B-11 集成注册表、V2B-12 mole 只读（RPX P0） | mole 读写按 RPX P1 继续；vnt2 需先立 ADR |
| **P2** | V2B-6 batch/复合端点、V2B-10 派生点视图、V2B-12 写动作、V2B-13 vnt2 provider、V2B-14 安全/审计、可选 V2B-16/17 | 与 RPX P2 安全硬化同步 |
| **P3** | V2B-15 我的发布 / 本地导出 / 云端账户 | Hub / DMP 云端账户与打包器就绪后 |

**验收底线**：每个新端点带单测 + 至少一条 REST e2e；负例覆盖鉴权、冲突、无配置/关闭态零变化；secrets 绝不出现在响应 / 日志 / 错误；`just check`、`python3 scripts/check_docs.py`、前端 `npm run test -- --run` + `npm run build` 全绿。

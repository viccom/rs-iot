# 前端 v2（二轮原型）后端改造与接口适配清单

> **状态**：partially-implemented（P0 的 V2B-1/2/3/4/5、P1 的 V2B-7/8/9、V2B-11 与 V2B-12 的 P0 只读 + P1 写路径 + T3 受管进程/auto_start 已落地；P2 的 V2B-16/17 与市场能力位已落地；AUV2 前端页面（含集成页）已落地 2026-12-26；vnt2 / 其余 P2 / P3 待排期）
> **日期**：2026-12-26
> **实施**：2026-12-26 完成 P0——V2B-1 模型扩展元数据（`name`/`protocol`/`param_specs`，零迁移）；V2B-2 `POST /devmodel/clone`（去 provenance 本地副本，源保留）；V2B-3 `POST /lua/packages/{name}/clone`（整包复制去 sidecar，源保留）；V2B-4 配置 `devmodel_projection`（默认 `rs-iot-edge@3`，catalog/pull 可省 projection）；V2B-5 统一错误信封（`devmodel/*`、`devreg/*`、`discovery/*`、`inst/set`、`purge` 业务失败改 4xx + `{error:{code,message,...}}`）；同日完成 P1 的 V2B-7（`GET /lua/scripts?detail=1` 脚本摘要）、V2B-8（`POST /lua/script/validate` 仅编译不执行）、V2B-9（`POST /lua/reload` 与批量 VM 级 reload 覆盖三类 Lua 实例）；随后完成 V2B-11（`src/integration/` `Provider` trait 注册表 + `GET/PUT/POST /api/v1/integrations[/{id}[/config|/actions/{action}|/logs|/view/{panel}]]`）与 V2B-12（P0 只读：`[networking]` 配置、client/server 探针、`sysstatus.netop`；P1 写路径：隧道 enable/disable/restart、子域名前缀、`PUT config` 覆盖层 + secrets、动作可用性动态计算、审计；T3：`runtime_mode=managed` 受管子进程监督（0600 配置、退避重启、进程组整组回收、委托优先）+ `auto_start`；默认关零出网）。同日对 T3 + `auto_start` 做三轮深度审查并修复（退避/指纹/日志脱敏截断/收尾/陈旧状态/auto_start 取消回滚/配置收敛/禁用隧道重启用/ws 升级路径/停机序等，详见 RPX 计划实施块）；`restart_tunnel` 裁决改为重放隧道配置（HTTP 隧道不支持 client action=restart）；client 离线时探针与 `disable`/`restart_tunnel` 回退读 `GET /api/v1/nodes/persisted`（离线无法写持久层时返回明确 409）。SSE `integration` 帧随后落地（`event_bus.rs` 新变体 `EventPayload::Integration{id,event,action,ok,error,summary,ts}`，`routes_integration.rs` 动作完成/配置写入后 publish，前端集成卡片即时刷新免轮询）。同日完成 P2 可选优化：V2B-16 `GET /api/v1/rtdata/summary`（每设备点数/last_ts/在线启发 `staleness` 缺省 30s/标量值摘要；`src/api/routes_rtdata.rs` `summary_row_from` 纯函数 + e2e）与 V2B-17 `GET /logs/recent?level_exact=`（LogRingBuffer `LogQuery.level_exact` 精确级别，与阈值 `level` 同给时 exact 优先，未知级别串按 INFO 匹配）；裁剪构建市场 404 以 `/plugins` 新增 `capabilities` 能力位解决（`routes_sys::capabilities_payload`：`devmodel_market`/`lua_package_market`/`lua_stdlib_sync`/`integrations_actions` 随 `lua-http`、`history` 随 `history` feature，前端按能力位显示「市场不可用」）
> **代码**：`src/model/types.rs`、`src/model/validate.rs`、`src/model/store.rs`、`src/error.rs`、`src/api/mod.rs`、`src/api/routes_model.rs`、`src/api/routes_devreg.rs`、`src/api/routes_discovery.rs`、`src/api/routes_inst.rs`、`src/api/routes_sync.rs`、`src/api/routes_lua.rs`、`src/api/routes_lua_packages.rs`、`src/api/routes_integration.rs`、`src/api/routes_sys.rs`、`src/plugin/lua_core/manage.rs`、`src/plugin/lua_core/reload.rs`、`src/plugin/lua_core/validate.rs`、`src/plugin/lua_core/packages/ops.rs`、`src/plugin/lua_core/packages/install.rs`、`src/integration/mod.rs`（provider trait + 注册表）、`src/integration/mole.rs`（mole provider：清单 / 状态 / 动作 / 门禁 / 脱敏）、`src/netop/mod.rs`、`src/netop/client_rest.rs`、`src/netop/server_api.rs`、`src/netop/config.rs`、`src/netop/subdomain.rs`、`src/netop/lifecycle.rs`、`src/netop/managed.rs`、`src/netop/managed/imp.rs`、`src/lib.rs`、`src/config.rs`、`config.example.toml`、`frontend/src/lib/devmeta.ts`、`frontend/src/stores/devreg.ts`、`frontend/src/stores/monitor.ts`、`frontend/src/views/Collectors.vue`
> **测试**：`src/model/types.rs` / `src/model/validate.rs` / `src/model/store.rs` / `src/plugin/lua_core/packages/ops.rs` / `src/plugin/lua_core/validate.rs` / `src/plugin/lua_core/reload.rs` / `src/netop/mod.rs` / `src/netop/client_rest.rs` / `src/netop/server_api.rs` / `src/integration/mod.rs` 内单测；`tests/model_registry_e2e.rs`、`tests/model_sync_e2e.rs`、`tests/devmodel_pull_e2e.rs`、`tests/lua_packages_e2e.rs`、`tests/api_flow.rs`（inst/set + purge 信封 + `sysstatus.netop`）（+ `rtdata/summary` clamp/未鉴权、`logs/recent?level_exact=` 透传、`/plugins.capabilities` 形状）、`tests/lua_api_e2e.rs`、`tests/lua_transform_e2e.rs`、`tests/integration_e2e.rs`（+ `tests/rtdata_isolation_e2e.rs` V2B-10 inst_id 过滤、`tests/model_registry_e2e.rs` V2B-15 导出回投、`tests/lua_packages_e2e.rs` V2B-15 pack 回环校验）（mock mole client/server：running / disabled 零出网 / auth_failed / offline / 写路径委托（PUT 空补丁、缺 token 409、未知动作 404）/ 脱敏）；前端 `frontend/src/lib/devmeta.test.ts`、`frontend/src/stores/devreg.test.ts`、`frontend/src/stores/monitor.test.ts`
> **遗留**：V2B-15 云端发布流（Hub/DMP 账户，blocked）、V2B-14 mole 外部（delegated）client 日志采集（无 API，需 warden/journald，blocked）、P2 全部完成（V2B-6 batch/复合端点裁决不做、V2B-10、V2B-13/14、V2B-16/17）；P3（V2B-15 本地导出/打包已完成，云端发布 blocked）；AUV2 前端集成页已落地（2026-12-26）；`luaNorth` 手动 reload 走 `start_sink` 分支但 REST 级未单独 e2e（需 MQTT broker，`lua_north_e2e` 既有 SKIP 口径）；历史端点纯文本错误未在统一信封范围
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
| **V2B-1** | `DeviceModel` 元数据扩展 | ✅ 已落地：`DeviceModel` 增可选 `name`/`protocol`/`param_specs`（`src/model/types.rs`），全部 `serde(default)` + `None` 不序列化；`param_specs` 键须 ⊆ `params`（`src/model/validate.rs`）；pull 原样保留 | 与 DMP 契约协同，给 `DeviceModel` 增可选 `name`、`protocol`、`param_specs`（按参数名给 `desc/default`），全部 `#[serde(default)]` 零迁移；`devmodel/pull` 写入 `name` | **P0（已完成）** |
| **V2B-2** | 模型「复刻为本地」 | ✅ 已落地：`POST /api/v1/devmodel/clone`（`src/api/routes_model.rs`），store 层 `clone_model` 持注册表写锁 | 新增 `POST /api/v1/devmodel/clone` body `{source_model_id, new_model_id}`：复制模型内容、去 provenance、校验 id 冲突；引用设备切换继续由前端调 `POST /devreg/retarget` | **P0（已完成）** |
| **V2B-3** | 脚本「复刻为本地」 | ✅ 已落地：`POST /api/v1/lua/packages/{install_name}/clone`（`src/api/routes_lua_packages.rs`），整包复制去 sidecar、源保留 | 新增 `POST /api/v1/lua/packages/{install_name}/clone` body `{new_name}`：复制整包目录、去掉 `.package.json`、校验目标名冲突；原托管包保留 | **P0（已完成）** |
| **V2B-4** | 消费投影默认值持久化 | ✅ 已落地：`AppConfig.devmodel_projection`（默认 `rs-iot-edge@3`，`src/config.rs`）；catalog/pull 缺省取它，配置与请求均空 → 400 `catalog_invalid` | 配置增 `devmodel_projection`（默认如 `rs-iot-edge@3`），catalog/pull 缺省取它；或明确放前端 localStorage 并在文档写死口径 | **P0（已完成）** |

### 2.2 实例 / 设备注册

| ID | 改造 | 现状与证据 | 建议 | 优先级 |
|---|---|---|---|---|
| **V2B-5** | 错误语义统一 | ✅ 已落地：`devmodel/*`、`devreg/*`、`discovery/*`、`inst/set`、`purge` 业务失败统一 4xx + `{error:{code,message,...details}}`（`src/api/mod.rs` 的 `error_json`/`model_error_json`/`rsiot_error_json`）；`inst/set` 不再 200+`status:error`；v1 前端同步解析 | 统一为 `{error:{code,message,details?}}` + 合理 4xx；旧调用方需兼容的端点可加版本/开关 | **P0（已完成）** |
| **V2B-6** | `devreg/batch` 与可选复合端点 | ✅ 已落地：`POST /api/v1/devreg/batch` 复用 `store::set_devices_unlocked`（全量校验 + 旧值快照，写失败回滚已写条目）；复合端点裁决不做 | 后置：`POST /api/v1/devreg/batch` 复用 `store::set_devices_unlocked`（整批原子）；可选「设备+实例」复合端点。保持现有失败回滚语义 | **P2（已完成；复合端点不做）** |

### 2.3 脚本

| ID | 改造 | 现状与证据 | 建议 | 优先级 |
|---|---|---|---|---|
| **V2B-7** | 本地脚本摘要 | ✅ 已落地：`GET /lua/scripts?detail=1` 返回 `{name, role, version_count, latest_ts, referenced_by, managed}`（`src/api/routes_lua.rs`；role 经 `manage::script_role` 取 `-- @role`，引用复用包管理器同一口径） | 增加 `?detail=1` 或新摘要端点，返回 `{name, role, version_count, latest_ts, referenced_by, modified?}`（role 可由 `main.lua` 头部 `-- @role` 解析）；避免前端 3N+1 | **P1（已完成）** |
| **V2B-8** | 本地脚本校验 | ✅ 已落地：`POST /lua/script/validate`（`src/plugin/lua_core/validate.rs`）仅 `Lua::load().into_function()` 编译不执行；api_ver/未知 role 为 error、契约缺失为 warning；支持仅传 `name` 校验磁盘现有文件 | 新增 `POST /api/v1/lua/script/validate`（仅编译/解析、不执行），返回 `{ok, role, errors:[{line,message}], warnings}`；可选保存前校验。试运行仍不做（沙箱另行设计） | **P1（已完成）** |
| **V2B-9** | 统一 reload | ✅ 已落地：`POST /lua/reload?inst_id=` 覆盖 `luaClient/luaNorth/luaTransform`（South→start_source、North→start_sink，`src/plugin/lua_core/reload.rs`）；批量 VM 级 reload（stdlib sync / `_lib` watcher）同步覆盖三类 | 扩展现有 reload（或新增 `POST /inst/reload`）覆盖三类 Lua 实例；或前端对 transform/north 走 stopinst+startinst，并在 UI 标注语义 | **P1（已完成）** |
| **V2B-10** | 派生点 / 实例运行时视图 | ✅ 已落地：`GET /rtdatas?inst_id=` 按 `dev2inst` 归属过滤（含 transform 派生点；与 `dev_id` 交集） | 约定派生点 devid 规则（如实例 id）或提供按实例查询的轻量端点；否则前端只能按实例绑定的设备过滤，transform 派生点会漏 | **P2（已完成）** |

### 2.4 外部集成（mole / vnt2 / 未来）

| ID | 改造 | 现状与证据 | 建议 | 优先级 |
|---|---|---|---|---|
| **V2B-11** | 集成注册表与统一 API | ✅ 已落地：`src/integration/`（`Provider` trait + 声明式 manifest 注册表 + 状态聚合）+ `routes_integration.rs`；`GET/PUT/POST /api/v1/integrations[/{id}[/config|/actions/{action}|/logs|/view/{panel}]]`（未实现写路径的 provider 由 trait 缺省 501）；默认关零变化；secret 只返回 `*_configured`；SSE `integration` 帧已落地（动作完成/配置写入发帧，成功失败均发） | 新增 `src/integration/` 聚合层：`GET /api/v1/integrations`、`GET /{id}`、`PUT /{id}/config`、`POST /{id}/actions/{action}`、`GET /{id}/logs`、`GET /{id}/view/{panel}`（+ SSE `integration` 帧）；provider 接口返回 manifest + state + action；默认关、无配置零变化；secrets 写-only | **P1（已完成）** |
| **V2B-12** | mole provider（对齐 RPX） | ✅ RPX P0 只读 + P1 写路径 + T3 受管进程/auto_start 已落地：`src/netop/`（探针 / 配置覆盖层 / 子域名 / 生命周期 / 受管进程监督）+ `[networking]` 配置 + `sysstatus.netop`；`enable`/`disable`/`restart_tunnel`/`restart`/`check-update`/`self-update`；`runtime_mode=managed` 拉起并监督 `moleagent-client`（委托优先、进程组整组回收）；默认关零出网；secret 经 `db/secrets` | 按 RPX P0–P2 实现，并适配成 integration provider：配置 `[networking]`（enabled/server_url/client_id/server_token→secrets/mapping_name/client_rest/target）；probes（client `/api/status|version`、server `/api/v1/nodes|tunnels`）；动作 enable/disable/restart/check-update/self-update；子域名派生；TLS+强凭据+Token+RBAC 门禁。进程监督先 delegated（warden/systemd），managed 后置 | **P1–P2（P1 已落地；P2 安全硬化/现场验收后置）** |
| **V2B-13** | vnt2 provider（需另立 ADR） | ✅ 已落地：`src/integration/vnt2.rs` + ADR（`2026-12-26-vnt2-integration.md`）；按真实 vnt2_web 提取器对齐（start/stop/restart JSON body、remove query；面板/日志带 `file_name`；config 解 envelope）；`enabled=false` 零出网、日志按 `(instance,time,level,message)` 去重 | 另立 ADR 后实现 provider：配置 web_addr/web_token(secret)/auth_strict/runtime_mode/auto_start/poll_secs；实例列表/启停/重启/移除；添加配置（订阅码 preview 或 TOML）；对端/路由；实例日志。**vnt2_web 无 check-update 接口**，原型的「检查更新」需禁用或改走订阅/远程升级 | **P2（已完成）** |
| **V2B-14** | 集成日志 / 密钥 / 审计 | mole client 无日志 API（仅 vpn-manager 隧道日志）；vnt2_web 有 `/api/instance/logs`；`db/secrets` / `/api/secret/*` 已有（`src/api/routes_secret.rs`）。✅ 已落地（2026-12-26 复核补齐）：mole 受管进程 stdout/stderr 已脱敏入日志环（T3 既有）；vnt2 探针顺带拉 `/api/instance/logs` 归一化入 `integration:vnt2`；mole 外部（delegated）client 日志采集 **blocked**（无 API，需 warden/journald）；`redact_config` 已覆盖 `[networking]` 与 `[vnt2]`；动作审计壳层统一；安全门禁后端强制 | 定 provider 日志来源：mole 用受管进程 stdout / warden / journald 采集并写入 `integration:<id>` 日志环；vnt2 透传 `/api/instance/logs` 归一化；secret 走 secrets 只写不回显；若配置并入 `AppConfig` 须扩展 `redact_config`（`src/api/routes_sys.rs:259`）；动作加管理员审计；安全门禁必须后端强制 | **P1–P2（已完成；mole 外部 client 日志 blocked）** |
| **V2B-15** | 我的发布 / 本地导出（后期） | ✅ 本地部分已落地：`GET /devmodel/{id}/export`（`?strip_provenance=true` 可回投 `devmodel/set`）、`POST /lua/packages/pack`（顶层白名单文件 + lib/ 递归）；云端发布流（Hub/DMP 账户/签名）缺凭据 blocked | 后期：`GET /devmodel/{id}/export`、本地 `.luapkg` 打包（manifest v1 + 签名）、Hub/DMP 发布者账户与提交审核；发布凭据走配置 / secrets，不进浏览器 | **P3（本地部分已完成；云端发布 blocked）** |

### 2.5 总览 / 可选优化

| ID | 改造 | 现状与证据 | 建议 | 优先级 |
|---|---|---|---|---|
| **V2B-16** | 总览 / 设备宫格摘要 | ✅ 已落地：`GET /api/v1/rtdata/summary?staleness=`（`src/api/routes_rtdata.rs`）每设备 `{points,last_ts,online,values}`；在线启发阈值缺省 30s（clamp [1,86400]） | 可选 `GET /api/v1/rtdata/summary`（每设备点数、last_ts、在线启发、关键值）或 `/sysstatus` 增 `rtdata_points`；小规模部署前端可先全量拉取后现算 | **P2（已完成）** |
| **V2B-17** | `/logs/recent` 精确级别 | ✅ 已落地：`?level_exact=`（`src/log_ringbuffer.rs` LogQuery 扩展）；与阈值 `level` 同给时 exact 优先；未知级别串按 INFO 匹配不报错 | 原型级别 chips 若要求精确，前端客户端过滤；或后端加 `level_exact` / `levels` 参数（低优先） | **P2（已完成）** |

## 3. 仅前端适配（无需新后端接口）

- **`POST /inst/set`**：body 为 `{inst_id, object}`，`object` 必须是完整 `InstConfig`，含 `app_type: "south"|"north"`（`src/types.rs:259`、`:386`）；二轮原型按角色 Tab 选择，需映射：`north` → `north`，采集 / 加工 / 外部 / 系统 → `south`（luaTransform 是 Source）。校验失败自 V2B-5 起返回 **400** 统一错误信封 `validation_failed`（不再 HTTP 200 + `status:error`）；前端按 `!response.ok` 与 `error.message` 处理。
- **实例失败回滚**：新建实例前逐台 `devreg/set`；`inst/set` 失败（非 2xx，解析 `error.code/message`）时对本次新建设备调用 `POST /devreg/delete`，已有设备不动。
- **`GET /devmodels` / `GET /devreg`**：返回对象 map（按 `model_id` / `devid`），非数组；`devreg` 每项带 `effective`（可能较大，设备抽屉优先用 `GET /tags?dev_id=`）；模型引用数、设备归属实例需分别 join `devreg` / `inst/roster`。
- **模型新建 vs 编辑**：新建 `POST /devmodel/set`（create-only，重名 409）；编辑 `POST /devmodel/update`（整包替换 + 引用预检 409 `conflicts`）；更新后引用设备需重启实例生效。
- **目录 / 同步**：`GET /devmodel/catalog`、`POST /devmodel/pull` 都必须带 `projection`；市场「可升级」用 `sync/status`（`ManagedModelStatus`，`src/model/sync.rs:129`）与 catalog join；`synced` 只表示同 `model_id` 已托管。
- **`GET /lua/scripts`**：缺省仅名字；`?detail=1` 一次返回 role / 版本数 / 最新版本 ts / 引用实例 / 托管标记（V2B-7 已落地，前端不必再逐脚本读回解析 `-- @role`）。**版本接口 `GET /lua/script/versions` 返回 `{ts,size}`**，UI 以时间戳展示（原型 vN 为示意）。
- **报文 / 日志**：`GET /inst/trace` 只列激活实例（`src/api/routes_trace.rs:70`），报文数据走 `POST /inst/trace` 激活 60s 后订阅 SSE `packet`（`src/event_bus.rs:70`），断连可补拉 `GET /logs/recent?target=io_trace&inst_id=`；普通日志 `GET /logs/recent?inst_id=`（`level` 为阈值语义，精确 chips 前端过滤）。
- **市场包**：`GET /lua/packages` 已含 `referenced_by / modified / trust / source / roles`，可直接用于已安装托管包表；目录条目无名称/描述，卡片丰富信息是示意。
- **Feature 门控**：`devmodel/catalog|pull` 与 `lua/packages/catalog|sync` 受 `lua-http` 门控（`src/api/mod.rs` 的 cfg 块）；裁剪构建（如仅 `lua`）下这些路由不存在（404），前端应显示「市场不可用」而不是空目录；建议后端补稳定 501/disabled 响应或由 `/plugins` 暴露能力位。
- **告警条数**：`GET /alarms` 默认 `limit=200`、上限 1000（`src/api/routes_alarm.rs`），超量页面需调大 limit 或分页。
- **`GET /config`**：密钥已脱敏为 `***`，不可原样回写（只读页）；`inst/set` 会对回显的密码哨兵做恢复，但 config 页只展示。
- **SSE**：`GET /events?types=log,packet,state,rtdata,alarm`（cookie 鉴权）；`rtdata` 帧带 `dev_ids`/`samples`，lagged 时用 `/rtdatas` 兜底。

## 4. 分期建议

| 阶段 | 内容 | 依赖 / 说明 |
|---|---|---|
| **P0** | ✅ 已完成（2026-12-26）：V2B-1 元数据扩展、V2B-2 / V2B-3 clone、V2B-4 projection、V2B-5 错误语义 | 已落地；见头部实施/测试字段 |
| **P1** | ✅ V2B-7/8/9、V2B-11、V2B-12（P0 只读 + P1 写路径 + T3 受管进程 / auto_start）已完成（2026-12-26）；待做：V2B-11 SSE 帧 | vnt2 需先立 ADR |
| **P2** | ✅ V2B-6 batch（复合端点裁决不做）、V2B-10 inst_id 归属过滤、V2B-13 vnt2 provider（另立 ADR）、V2B-14 日志/密钥/审计、V2B-16/17 与市场能力位已完成（2026-12-26）；mole 外部 client 日志 blocked | RPX P2（R2.1/R2.3/R1.6 已落地）同步 |
| **P3** | V2B-15 我的发布 / 本地导出 / 云端账户 | Hub / DMP 云端账户与打包器就绪后 |

**验收底线**：每个新端点带单测 + 至少一条 REST e2e；负例覆盖鉴权、冲突、无配置/关闭态零变化；secrets 绝不出现在响应 / 日志 / 错误；`just check`、`python3 scripts/check_docs.py`、前端 `npm run test -- --run` + `npm run build` 全绿。

# rs-iot REST API 文档

> **状态**：活文档（API 变更同步）
> 管理 API（axum）。默认端口 **8790**（2026-08-26 用户裁决统一——`config.rs` 默认值、`rs-iot mcp` 缺省 `RSIOT_BASE`、rsiot-gateway 默认基址三处一致；下文示例同）。
> 鉴权：JWT（24h）+ `X-Access-Key` + 白名单。业务前缀 `/api/v1`；`/metrics` 为顶层路径（免 JWT，Prometheus 抓取）。
> 请求/响应体均为 JSON（`Content-Type: application/json`），唯 `/metrics` 返回 Prometheus 文本。

## 1. 总览

| 项 | 值 |
|---|---|
| 框架 | axum 0.8（`src/api/mod.rs::build_router`） |
| 监听 | `{api_bind_host}:{api_port}`（`api_bind_host` 缺省 `0.0.0.0` 保持既有行为，2026-08-26 审计 B3 增量键——与 lux/bridge bind_host 姿态对齐） |
| 业务前缀 | `/api/v1/...` |
| 持久层 | **双 lux 嵌入式 runtime**：**配置 runtime**（Tiered + RESP `:6390`，持久化）承载 Hash `users`/`passwords`/`instances`/`devices`(遗留)/`groups`/`secrets`/`alarms`/`devmodels`/`devreg`/`discoveries`、string `accesskey`/`stat:<inst>`、Hash `ext_tokens`/`luakv:<inst>`；**rtdata runtime**（`Memory + Ephemeral`，**无 RESP/HTTP 监听、不落盘**、`[rtdata].max_memory_mb` 有界预算默认 512 MiB）承载 Hash `rtdata:<devId>`。旧 `tags` 表已退役 M-4——被 devreg.overrides 吸收，遗留数据经 `/api/v1/tags/legacy-export` 导出 |
| 鉴权中间件 | 全局 `auth::auth_middleware`（`from_fn_with_state`）+ `tower_http::TraceLayer` |

**错误响应格式**：
- **统一信封**（V2B-5 起，设备模型 / 设备注册 / 实例配置域）：HTTP 4xx/5xx +
  `{"error":{"code":"...","message":"...", ...details}}`；`details` 为与该错误相关的
  平铺字段（如 `model_id` / `conflicts` / `referenced_by`）。`code` 用于程序分支，
  `message` 为可读文案。
- 其余历史端点仍可能返回纯文本 body（如 `(404, "instance not running")`）；
  新接口一律使用统一信封。
- 成功：JSON `{"status":"ok"}`（少数 `{"status":"deleted"}`）

## 2. 鉴权

中间件按顺序判定，**任一通过即放行**：

1. **白名单**：`/api/v1/user/login`、`/api/v1/user/register`（注：`register` 路由**当前未注册**，白名单项悬空）、`/metrics`（Prometheus 抓取，机器出口）
2. **`X-Access-Key` 直通**：请求头 `x-access-key` 与 lux `GET accesskey` 的值非空且相等 → 放行（机器对机器，对标 Lite_IOT `globalAccessKey`）
3. **JWT**：`Authorization: Bearer <jwt>` 或裸 `<jwt>`（中间件自动剥离可选的 `Bearer ` 前缀，`auth.rs` auth_middleware）或 Cookie `token=<jwt>`，HS256 校验

**JWT 要点**：
- 签发：`POST /api/v1/user/login` 校验 bcrypt 密码 → 返回 `token`（body）+ `Set-Cookie: token=...; HttpOnly; Max-Age=86400`（24h）
- Claims：`{ sub: userId, exp }`
- 失效：自然过期（24h）；`logout` 仅清 cookie，**服务端无吊销/黑名单**
- **当前无授权层（仅认证）**：中间件解析出 `userId` 但未注入上下文，任何持 token/accesskey 者可访问全部资源，`groups` 数据不参与权限判定。详见 API 完备性评估（`api-completeness-assessment.md`，已归档，git 历史 66945dd 可溯）

## 3. 快速上手

```bash
# 1) 登录拿 JWT（admin/admin 由 identity::bootstrap 幂等建）
TOKEN=$(curl -s -XPOST http://localhost:8790/api/v1/user/login \
  -H 'Content-Type: application/json' \
  -d '{"user_id":"admin","pass":"admin"}' | jq -r .token)

# 2) 带 token 调 API（Authorization 裸 token 与 "Bearer <token>" 两种写法均可，§2）
curl -s -H "Authorization: $TOKEN" http://localhost:8790/api/v1/sysinfo
curl -s -H "Authorization: $TOKEN" http://localhost:8790/api/v1/rtdatas           # 全量实时数据
curl -s -H "Authorization: $TOKEN" "http://localhost:8790/api/v1/rtdatas?dev_id=devA"  # 单设备

# 3) 建实例 → 启动 → 下写命令
curl -s -XPOST -H "Authorization: $TOKEN" -H 'Content-Type: application/json' \
  http://localhost:8790/api/v1/inst/set -d '{...见 4.2...}'
curl -s -XPOST -H "Authorization: $TOKEN" -H 'Content-Type: application/json' \
  http://localhost:8790/api/v1/startinst -d '{"inst_id":"mb1"}'
curl -s -XPOST -H "Authorization: $TOKEN" -H 'Content-Type: application/json' \
  http://localhost:8790/api/v1/command/send \
  -d '{"instance":"mb1","devid":"devA","cmd":"write","data":"{\"address\":\"holding:0:f32:ABCD\",\"value\":12.5}"}'
```

## 4. 端点详解

> 鉴权列：`公开` / `JWT`（JWT 与 AccessKey 均可通过，表中标主路径）；除注明公开外全部需 JWT 或 AccessKey。

### 4.1 系统 / 实例启停（`routes_sys.rs`）

| Method | Path | Body/Query | 成功响应 |
|---|---|---|---|
| GET | `/api/v1/sysinfo` | — | `{"hwid":"...","version":"..."}` |
| GET | `/api/v1/sysstatus` | — | `{"status":"ok","dbsize":<int>,"instances":{<inst>:<state>},"netop":{...},"history":{...}}`（history 块见下方 bullet；`netop` 为反代编排配置态摘要，不做网络探测，见 §4.22） |
| GET | `/api/v1/plugins` | — | `{"sources":[...],"sinks":[...],"schema_version":1,"schemas":[{"app_code","fields":[…]}]}`（`sources`/`sinks` 是**当前编译面**——随 feature 裁剪变化；`schemas` 是各插件 `app_config` 字段表，见 §4.20） |
| GET | `/api/v1/inststatus` | — | `{<inst>:<state>}` |
| POST | `/api/v1/startinst` | `{"inst_id":"..."}` | `{"status":"ok"}`；不存在 404；配置非法 400；绑定展开失败 404；**已运行 409**（幂等拒绝）。南向走 `start_source`、北向走 `start_sink`（R4 起均支持） |
| POST | `/api/v1/stopinst` | `{"inst_id":"..."}` | `{"status":"ok"}` |
| GET | `/api/v1/config` | — | 脱敏后的运行配置 JSON（`AppConfig` 全量结构） |
| PUT | `/api/v1/config` | 白名单子集覆盖 JSON（见下） | `{"status":"ok","persisted":true,"applied":[...],"config":<脱敏快照>}` |

- `<state>` ∈ `starting`/`running`/`stopping`/`stopped`/`failed`。**`failed` 由 M3 supervisor 真实写入**：实例 task 异常退出（panic/配置错误早退/非正常 return）且未被主动 stop → 标 `failed` + `error!` 落盘；运维 `startinst` 可重拉（`failed → starting → running`）。主动 `stopinst` 走 `stopping → stopped`（token cancel）不误判
- `sysstatus` 的 `history` 块：`{"feature":<bool>,"enabled":<bool>,"engine":"ok"|"disabled"|"init_failed","series":<int>,"engine_stats":{...},"archived_tags":<int>,"deadbands":{...},"stats":{...}|null}`——L1 feature 是否编入 / L2 `[history].enabled` 是否启用 / 引擎状态。**engine=`ok` 时**：`series` 与 `engine_stats` 取 Chronix `statistics()`（`segments`/`measurements`/`disk_usage_bytes`/`wal_sequence`/`tombstones`/`leased_segments`/`memory:{memtable,interner,wal_buffer,catalog}`）；`archived_tags` 为 effective 快照 history=true 计数；`deadbands` 为 `{evaluated,ratio}`；`stats` 为应用层十四计数器与五桶 `errors_by_kind`。**engine 非 `ok` 时**这些字段整体省略，`stats` 为 null。语义见 §4.18。
- `startinst` 南北向均支持（R4 起：南向 `start_source`、北向 `start_sink`，见上行表格）——历史版本曾 400 拒绝北向，已废止
- `config` 返回**脱敏回显**：顶层 `jwt_secret`、`mqtt.username`/`mqtt.password` 与 `lux.password` 遮蔽为 `"***"`（保留键、替换值），其余字段原样——诊断需看 lux 端口/`data_dir`、bridge bind、log 级别等（供运维与 MCP `get_config` 工具读配置形态）
- `PUT /api/v1/config`（agent `rsiot.config` 写回的最小面）：**白名单子集覆盖**（merge 语义，只改列出的键）——`meta.versions_ttl_secs`（1..=315360000）、`meta.versions_cap`（1..=500）、`devmodel_projection`（1..=128 字符）、`lua_package_cache_versions`（1..=100）、**`lua_package_catalog_url` / `devmodel_catalog_url`**（合法 http(s) URL；**严格空串 `""` = 显式禁用市场**，纯空白/非 http(s) → `400`）；其余键（`jwt_secret`/`mqtt`/`lux`/`api_port`/`api_bind_host`/`bridge`/`networking`/`vnt2`/各类 token/`log.*` 等）一律 `400`。成功：先原子写回 `--config` 文件（同目录临时文件 + rename），再**热替换**生效配置（`GET /config` 立即可见）；未带 `--config` 启动时 `409`；写盘失败 `500` 且不改内存
- `[history]` 节（L2 部署期开关，缺省整节走默认 `enabled=false`）键清单：`enabled`/`data_dir`/`memory_limit_mb`/`flush_threshold_percent`/`row_group_size`/`cardinality_limit`/`retention_days`/`wal_sync_ms`/`wal_size_limit_mb`/`channel_capacity`/`batch_max_rows`/`close_timeout_secs`/`writer_threads`/`flush_concurrency`/`compaction_concurrency`/`maintenance_interval_secs`/`compaction_pass_budget_secs`/`compaction_count_trigger`/`wal_group_commit_delay_ms`/`query_timeout_secs`/`ooo_tolerance_shards`/`query_parallelism`/`max_active_queries`/`health_degrading_ratio`/`health_dropping_ratio`/`alarm_drop_rate_per_sec`/`alarm_drop_ratio`（全键定义 `src/config.rs::HistoryConfig`；Chronix 后已删除 `chunk_points`/`partition_secs`/`flush_interval_ms`/`seal_min_points`/`max_head_age_secs`/`catalog_persist_secs`）。`memory_limit_mb<64` 直接 `init_failed`；其余边界：`memory_limit_mb`/`wal_size_limit_mb ∈ [1,2^20]`、`flush_threshold_percent ∈ [5,30]`、`row_group_size ∈ [1,65536]`（默认 4096）、`retention_days ∈ [1,36500]`、`channel_capacity ∈ [1,2^24]`、`batch_max_rows ∈ [1,2^20]`、`cardinality_limit ∈ [0,2^24]`、`writer_threads ∈ [1,64]`、`flush/compaction_concurrency ∈ [1,1024]`、`maintenance_interval_secs ∈ [1,3600]`、`compaction_pass_budget_secs ∈ [0,3600]`、`compaction_count_trigger ∈ [2,32]`、`wal_group_commit_delay_ms ∈ [0,1000]`、`query_timeout_secs ∈ [0,3600]`、`ooo_tolerance_shards ∈ [0,64]`、`query_parallelism ∈ [0,64]`（0/1=Serial）、`max_active_queries ∈ [0,64]`、`data_dir` 非空。`wal_sync_ms=0 → PerWrite`，`>0 → PerBatch`；`cardinality_limit=0` 自动档固定 1,000,000（D7）。**告警/健康阈值**：`health_degrading_ratio`（默认 0.005）、`health_dropping_ratio`（默认 0.05，须 > degrading）、`alarm_drop_rate_per_sec`（默认 10.0）、`alarm_drop_ratio`（默认 0.01）。目标 100k/s 档见 `docs/ops/history-100k-tuning.md`。
- `[meta]` 节（P0 版本管理，2026-10-30）：`versions_ttl_secs`（版本正文 TTL 秒，默认 2592000=30 天；0 视为默认）/ `versions_cap`（每画面保留版本数上限，默认 50，钳制 1..=500；元数据超 2×cap 触发紧缩）——全键定义 `src/config.rs::MetaConfig`，语义见 §4.19
- `[lux] password`（D-LUX-1）：`bind_host` 非 loopback（非 `127.0.0.1`/`::1`/`localhost`）时**必须**设置，否则启动即拒（错误信息指路：设密码或改回 loopback 绑定）；设置后 RESP 端口强制 AUTH。loopback 部署缺省空串，维持无密码单机信任模型
- 响应含 `hwid` 覆盖键：空串 = 启动时按硬件自动生成；非空 = 部署期指定的网关 ID（多网关接同一平台需唯一）
- **批 A 新增 `[history]` 键**：`max_unflushed_age_secs`（默认 60，0=禁用；独立于 maintenance 轮询，负责低速率数据兜底落盘）、`shard_duration_secs`（省略=随 `retention_days/60` 联动并夹在 1h..=1d；显式范围 60..=86400 且 ≤ retention，显式配置时启动 WARN 提示不联动）。`maintenance_interval_secs` 只控制 compaction/retention 等周期任务，不再触发 flush。

### 4.2 实例 CRUD（`routes_inst.rs`，lux Hash `instances`）

| Method | Path | Body/Query | 成功响应 |
|---|---|---|---|
| GET | `/api/v1/insts` | — | `{<inst_id>:<InstConfig>}` |
| GET | `/api/v1/inst/roster` | — | `[{<InstConfig>, "state":"<running\|stopped\|...>", "trace_capable":<bool>, "trace_kind":"none"\|"raw"\|"semantic"}, ...]`（配置全集 ∪ 运行态合并；两者由后端 `registry::plugin_trace_kind`（Source/Sink 两表统一查）派生：`trace_capable` 决定是否开放「激活 trace」入口，`trace_kind` 决定激活后是裸报文 hex 还是语义日志） |
| GET | `/api/v1/inst/get` | `?inst_id=` | `{<inst_id>:<InstConfig>}`，无则 `{}` |
| POST | `/api/v1/inst/set` | `{"inst_id":"...","object":<InstConfig>}` | `{"status":"ok"}`；外部插件额外 `{"status":"ok","plugin_token":"<hex>"}`；非法配置 **400** + 统一错误信封 `validation_failed`（含 `inst_id`） |
| POST | `/api/v1/inst/delete` | `{"inst_id":"..."}` | `{"status":"deleted"}` |
| POST | `/api/v1/purge` | `{"scope":"all"\|"rtdata"}` | all：`{"status":"purged","instances":<N>,"rtdata_keys":<M>}`；rtdata：`{"status":"purged","rtdata_keys":<N>}` |

- `inst/set` 会**强校验** `object` 反序列化为 `InstConfig`（避免存入非法配置延迟到 startinst 才报错）
- **外部插件**（`host_kind:"external"`）：每次 `set` 调 `ext_token::issue` **覆盖旧 token**（旧 token 即失效），明文 `plugin_token` 仅此次返回（管理员交付外部进程）。重复 set 同实例 = 轮换 token
- `inst/delete` 连带清除外插件 token + 该实例全部 Lua kv（`luakv`）
- **`inst/roster` 是实例名册的单一权威数据源**：`/inststatus`（`mgr.status()`）只含已 start 过的实例，`auto_start=false` 从未启动的配置实例会缺席。roster 合并 lux `instances` 配置全集与运行态——未在运行态的实例标 `state:"stopped"`；运行态中配置没有的实例（config.toml/代码启动）追加仅含 `inst_id`+`state` 的条目。带 `app_code` 的条目附 `trace_capable: bool` 与 `trace_kind: "none"|"raw"|"semantic"`（后端 `registry::plugin_trace_kind` 统一查 Source/Sink 两表的单一事实源——北向 Sink 亦可声明诊断面，见 plugin-development-guide §5.5；见 §4.10 `/inst/trace`）。回显经 M3 脱敏（`app_config.password` 字面值遮 `"***"`，`secret:` 引用原样），MCP `rsiot_list_instances` 同源
- **`purge` 是危险操作**（前端已接二次确认）：`scope=all` 遍历全部实例逐个级联删除（停 task + 清 rtdata/stat/trace/配置/token/luakv），再兜底 `KEYS` 清 `rtdata:*`/`stat:*`/`luakv:*` 孤儿残留；**绝不碰** `users`/`passwords`/`groups`/`accesskey`/`ext_tokens` 系统数据。`scope=rtdata` 只清实时数据缓存（保留实例配置）；**两者都会 `DEL dev2inst`**（归属表随数据清空，D-OWN-2）；未知 scope 返回 **400** 统一错误信封 `validation_failed`（含 `scope`）

**建普通采集实例示例**（modbus，RS485 多 slave 单实例）：

> **前置（M-2 起强制）**：设备元数据唯一来源是设备模型注册表。建实例**之前**必须先
> `POST /api/v1/devmodel/set`（模型/点位模板）+ `POST /api/v1/devreg/set`（设备实体）。
> 实例只持**绑定** `devices:[{devid, bind}]`；内联点表（`label/value/children`）已随
> `DeviceSpec` 退役——照旧写法得到 **400** `validation_failed`（message 为
> `invalid instance config: missing field \`devid\``）。

```bash
# ① 建模型（一次，可复用）
curl -s -XPOST -H "Authorization: $TOKEN" -H 'Content-Type: application/json' \
  http://localhost:8790/api/v1/devmodel/set -d '{
    "model_id":"meter-1p",
    "tags":[{"name":"voltage","type":"float","addr":"holding:0:f32:ABCD","unit":"V"}]
  }'

# ② 注册设备实体
curl -s -XPOST -H "Authorization: $TOKEN" -H 'Content-Type: application/json' \
  http://localhost:8790/api/v1/devreg/set -d '{
    "devid":"devA","model":"meter-1p","params":{},"overrides":{}
  }'

# ③ 建实例（只写绑定；slave_id 在 bind 里，键值均为字符串）
curl -s -XPOST -H "Authorization: $TOKEN" -H 'Content-Type: application/json' \
  http://localhost:8790/api/v1/inst/set -d '{
    "inst_id":"mb1",
    "object":{
      "inst_name":"modbus 电表","app_code":"modbusClient","app_type":"south",
      "app_config":{"kind":"tcp","endpoint":"192.168.1.10:502","period":2,
        "poll_strategy":"round_robin","request_timeout_secs":2},
      "devices":[{"devid":"devA","bind":{"slave_id":"1"}},{"devid":"devB","bind":{"slave_id":"2"}}]
    }
  }'
```
- **M1 RS485 多 slave**：`slave_id` 在 `DeviceBinding.bind`，一条总线多从站由单实例轮询；
  `poll_strategy` = `round_robin`（默认）/ `sequential`；`request_timeout_secs` per-request 超时跳过
  （单 slave 故障隔离）。模型/设备/绑定完整字段见 §4.15-§4.16。

**建外部插件实例示例**（sidecarClient，返回 plugin_token）：

> 同上前置：外部设备也须先在 devreg 注册（先建模型再 `devreg/set`）。

```bash
curl -s -XPOST -H "Authorization: $TOKEN" -H 'Content-Type: application/json' \
  http://localhost:8790/api/v1/inst/set -d '{
    "inst_id":"ext1",
    "object":{
      "inst_name":"python demo","app_code":"sidecarClient","app_type":"south",
      "host_kind":"external","app_config":{"heartbeat_timeout_secs":30},
      "devices":[{"devid":"devP","bind":{}}]
    }
  }'   # → {"status":"ok","plugin_token":"<hex>"}
```


### 4.3 设备 CRUD（`routes_device.rs`，实例配置聚合 ∪ lux Hash `dev2inst`）

| Method | Path | Body/Query | 成功响应 |
|---|---|---|---|
| GET | `/api/v1/devices` | — | `{<dev_id>:<DeviceSpec>}` |
| GET | `/api/v1/device/get` | `?dev_id=` | `{<dev_id>:<DeviceSpec>}`，无则 `{}` |
| POST | `/api/v1/device/set` | `{"inst_id":"...","dev_id":"...","object":{<bind 参数>}}` | `{"status":"ok"}`；实例不存在 404、设备未在 devreg 400 |
| POST | `/api/v1/device/delete` | `{"inst_id":"...","dev_id":"..."}` | `{"status":"deleted"}`（**解绑**，devreg 设备实体保留） |

- `device/set` = **把已注册设备绑定到实例**（非建设备）：先查实例（404）、再查 devreg（400），
  `object` 值全部字符串化后写入 `bind`（`routes_device.rs:112-172`）。
- 建设备实体请用 `/api/v1/devreg/set`（§4.16）；旧 `DeviceSpec`（label/value/children）已随 M-2 退役。
- `GET /devices` / `device/get` 响应可能含**运行时设备**条目（lua `set_value` 等运行时产生、无配置点表，经 `dev2inst` 归属表并入）：额外带 `"runtime": true` 与 `"owner_inst": "<宿主实例>"`（多宿主逗号串）字段；同 devid 存在配置时以配置为准（不带这两字段）

### 4.4 用户 / 登录（`routes_user.rs`，lux Hash `users`/`passwords`）

| Method | Path | 鉴权 | Body/Query | 响应 |
|---|---|---|---|---|
| GET | `/api/v1/users` | JWT | — | `{<user_id>:<object>}` |
| GET | `/api/v1/user/get` | JWT | `?user_id=` | `{<user_id>:<object>}`，无则 `{}` |
| POST | `/api/v1/user/set` | JWT | `{"user_id":"...","object":<任意 JSON>}` | `{"status":"ok"}` |
| POST | `/api/v1/user/delete` | JWT | `{"user_id":"..."}` | `{"status":"deleted"}`（连清密码） |
| POST | `/api/v1/user/verify` | JWT | `{"user_id":"...","pass":"..."}` | `{"userId":"...","status":<bool>}` |
| POST | `/api/v1/user/changepass` | JWT | `{"user_id":"...","pass":"<旧>","new_pass":"<新>"}` | `{"status":"ok"}`；旧密码错 401 |
| GET | `/api/v1/user/checktoken` | JWT | 头 `Authorization:<token>` | `{"status":"ok","userId":"..."}`；失效 401 |
| POST | `/api/v1/user/login` | **公开** | `{"user_id":"...","pass":"..."}` | `{"status":"ok","token":"...","user":<obj>}` + Set-Cookie；账密错 401 |
| POST | `/api/v1/user/logout` | JWT | — | `{"status":"ok"}` + 清 cookie |

**重要限制**：
- `user/set` **不写密码**（密码独立存 `passwords` Hash）——新建用户无密码无法 login
- 无 `register` 端点（白名单悬空）；`changepass` 要求旧密码（新用户不可用）→ 首个账号只能靠 `identity::bootstrap` 种子（admin/admin），后续账号需带 token 调 `user/set` + 直写密码或先 login 再 changepass。详见 API 完备性评估（`api-completeness-assessment.md`，已归档，git 历史 66945dd 可溯）

### 4.5 用户组 / AccessKey（`routes_group.rs`）

| Method | Path | Body/Query | 成功响应 |
|---|---|---|---|
| GET | `/api/v1/usergroups` | — | `{<group_id>:[<user_id>,...]}` |
| POST | `/api/v1/usergroup/add` | `{"user_id":"...","group_id":"..."}` | `{"status":"ok"}`（组不存在隐式创建） |
| POST | `/api/v1/usergroup/remove` | `{"user_id":"...","group_id":"..."}` | `{"status":"ok"}` |
| POST | `/api/v1/accesskey/set` | `{"key":"..."}` | `{"status":"ok"}` |

- 用户组数据**当前不参与任何权限判定**（无授权层）；AccessKey 全局单值，轮换即时生效

### 4.6 Lua 脚本、stdlib 与托管包运维（`routes_lua.rs` / `routes_lua_packages.rs`）

脚本/共享库资产端点（`kind` 参数区分资产类型：`script` 缺省 / `lib` 站点共享库，阶段 A）：

| Method | Path | Body/Query | 响应 |
|---|---|---|---|
| POST | `/api/v1/lua/reload` | `?inst_id=` | `{"status":"ok"}`（stop+start；South→start_source / North→start_sink）；实例不存在 404；非 Lua 实例 400。V2B-9 起覆盖 `luaClient`/`luaNorth`/`luaTransform` |
| GET | `/api/v1/lua/scripts` | `?kind=script\|lib`（缺省 script）、`?detail=1` | script：`{"scripts":["<目录名>",...]}`；`?detail=1` → `{"scripts":[{name,role,version_count,latest_ts,referenced_by,managed}]}`（V2B-7：role 取 `-- @role` 原始声明、latest_ts 为最新版本快照 ts、referenced_by 为引用该脚本名的 Lua 实例）；lib：`{"libs":["<org>/<路径>.lua",...]}` |
| GET | `/api/v1/lua/script` | `?name=`、`?kind=` | `{"name","kind","content","size","mtime?"}`；不存在 404 |
| POST | `/api/v1/lua/script/save` | `{"name","content","kind?"}` | script 写 `scripts/<名>/main.lua`；lib 写 `scripts/_lib/<org>/...`；覆盖前自动存版本快照 |
| POST | `/api/v1/lua/script/validate` | `{"content"?,"name"?,"kind?"}`（二者至少其一；仅 `name` = 校验磁盘现有文件） | **保存前校验**（V2B-8，仅编译不执行）：HTTP 恒 200 `{ok,role,api_ver,errors:[{line,message}],warnings}`；语法错误带行号、`@api_ver`/未知 `@role` 为 error，角色契约缺失仅 warning；kind 非法 / 二者均缺 / 路径非法 → 400 `validation_failed`，文件不存在 → 404 `not_found`，源码 > 2 MiB → 413 `payload_too_large` |
| GET | `/api/v1/lua/script/versions` | `?name=`、`?kind=` | `{"versions":[{ts,size},...]}`（ts 降序） |
| POST | `/api/v1/lua/script/rollback` | `{"name","ts","kind?"}` | 回滚到 `versions/<ts>.lua`（回滚点另存快照） |
| GET | `/api/v1/lua/stdlib` | — | `{"version","files":[{name,path,ver,source}]}`（source：`synced`/`seed`；`scripts/` 模板条目不列入） |
| POST | `/api/v1/lua/stdlib/sync` | `{"upstream?","pin?"}` | `{"status","upstream","pin","report":{added,updated,removed,version},"reloaded":[{inst_id,result}]}`；失败 502 |
| GET | `/api/v1/lua/capabilities` | — | `{rs_iot_version,api_ver:{min,cur},stdlib_version,features,roles,permissions,builtin_modules}` |
| GET | `/api/v1/lua/packages` | — | `{"packages":[{install_name,id,version,channel,kind,roles,source,trust,artifact_sha256,installed_at,modified,referenced_by}]}` |
| GET | `/api/v1/lua/packages/catalog` | `?catalog_url=&catalog_token=&channel=`（缺省用配置） | **商店目录只读投影**（V2G-G6）：`{channel,generated_at,items:[{id,publisher,kind,version,channel,roles,size,installed,installed_version,allowed}]}`；验签失败 502；Hub 不可达 502 `catalog_unreachable`（需 `lua-http`） |
| GET | `/api/v1/lua/packages/{install_name}` | — | 包详情：摘要 + `manifest_sha256`/`manifest`/`files`；不存在 404 |
| POST | `/api/v1/lua/packages/sync` | `{"catalog_url?","catalog_token?","channel?","packages?","mode?":"pin\|latest","dry_run?","overwrite_modified?"}` | `{dry_run,applied|would_apply,skipped,failed|would_fail,warnings,reloaded}`；验签失败 502 `signature_invalid`（需 `lua-http`） |
| POST | `/api/v1/lua/packages/import` | 原始 `.luapkg`（`application/vnd.iot.luapkg`）或 `.luabundle`（`application/vnd.iot.luabundle`；query `packages=id@ver,...`/`overwrite_modified`） | 单包：`{trust:"unsigned_import",installed,warnings,reloaded}`；bundle：`{trust:"signed_bundle",installed,failed,warnings,reloaded}` |
| POST | `/api/v1/lua/packages/{install_name}/rollback` | `{"version"}` | `{status,install_name,version,reloaded,warnings}`；缓存无版本 404 `version_not_cached` |
| POST | `/api/v1/lua/packages/{install_name}/detach` | — | 删除 `.package.json`，文件保留为本地脚本；`{status,install_name,kind:"local"}` |
| POST | `/api/v1/lua/packages/{install_name}/clone` | `{"new_name"}`（本地脚本名 `[A-Za-z0-9_-]`） | 复制整包为新本地脚本并去掉 `.package.json`；原托管包保留。`{status:"ok",source_install_name,install_name,kind:"local"}`；目标冲突 409 `local_collision`；源非托管 409 `not_package_managed` |
| POST | `/api/v1/lua/packages/{install_name}/remove` | `{"purge_cache?":false}` | 被实例引用 409 `referenced`（附 `referenced_by`）；否则删除安装目录 |
| POST | `/api/v1/lua/packages/pack` | `{"name","id","version","name_label","description","license","roles"?}` | **本地打包**（V2B-15，需 `lua`）：`scripts/<name>/` → `.luapkg` 字节流（`application/vnd.iot.luapkg`，ZIP 含 manifest.json+main.lua+lib/ 递归白名单），产物先过 manifest v1 全量校验（未过 400 `manifest_invalid` 系错误码）；id 须 `publisher/name`、version 严格 SemVer、roles ⊆ 宿主 roles（缺省 `["collector"]`）；脚本不存在 404、保留目录/坏 id 400。云端发布（Hub/DMP 账户、签名）缺凭据/接口未实现 |

- `reload` 对 `luaClient`/`luaNorth`/`luaTransform` 生效（stop+start，IO 重连；与文件 notify 自动热加载等价）；批量 VM 级 reload（stdlib sync / `_lib` watcher）同样覆盖三类运行中 Lua 实例，非运行态不复活
- `?detail=1` 供脚本列表页一次取齐摘要（避免前端逐脚本读 `GET /lua/script` 解析 `@role` 的 N+1）；`managed=true` 表示目录含 `.package.json`（托管包只读，编辑器需禁写）
- `validate` 只编译顶层 chunk（`Lua::load().into_function()`），**不会执行**脚本——死循环/IO 不会触发；角色契约是文本启发式（warning），权威拒载仍由实例启动期 dry-run 承担
- **`/lua/packages/catalog`（V2G-G6）**：代理 Hub 目录的**只读投影**——拉 `index.json` + 验签（与 `sync` 同信任口径），**不下载 artifact**；每 id 取渠道内最高版本；`installed`/`installed_version` 标本地已装，`allowed` 由 publisher 白名单判定（`false` → 前端置灰，安装会被 `publisher_not_allowed` 拒）。安装仍走 `POST /lua/packages/sync`
- `kind=lib` 路径校验：**≥2 段**（`<org>/<库名>.lua`）、首段非官方保留段（`algo`/`codec`/`proto`/`cloud`/`util`/`oo`）、防穿越；脚本名白名单 `[A-Za-z0-9_-]` 且拒绝保留目录 `_lib`/`_stdlib`/`_packages`/`_packages.tmp`
- **托管包**：`save_script`/`rollback_script` 对含 `.package.json` 的目录返回 409 `package_managed`；契约权威源为 `../iot-script-hub/docs/designs/2026-12-24-script-hub-api-draft.md` §4
- `sync`：ed25519 验签 + 逐文件 sha256 + `_stdlib/` 原子替换（失败本地不动）；**pin 默认锁定**（缺省 = 锁定本地已装版本，`"pin":"auto"` 显式跟随 latest，配置键 `lua_stdlib_pin` 持久化锁定）；成功/失败落审计日志；成功后批量 **VM 级 reload**——运行中实例逐一热加载（失败自动回退旧 VM），非运行实例记 `skipped` 不复活；需 `lua-http` feature（缺省开启）
- **实例运行指标（含 luaClient）已统一到 `GET /api/v1/inst/stats`**（M4，见 §4.10）；旧 `GET /api/v1/lua/stats` 已移除

### 4.7 写命令下发（`routes_command.rs`）

| Method | Path | Body | 响应 |
|---|---|---|---|
| POST | `/api/v1/command/send` | `{"instance":"<InstId>","devid":"...","cmd":"write","data":"<JSON 文本>","ack":true?}` | 实例声明写回执时：`200 {"status":"ok","request_id","acked":true}` / 插件明确失败 `422 {"status":"error","error"}` / 12s 无回报 `504` / 实例停止 `503`；未声明回执能力的实例保持 `{"status":"ok"}`（投递即 200）；实例未运行 404 |

- `data` 是**字符串化的 JSON**（注意转义），由具体插件 `handle_write` 解析：
  - opcua：`{"node_id":"ns=2;s=v1","value":123,"opc_type":"Int32"}`
  - modbus：`{"address":"holding:0:f32:ABCD","value":12.5}`
  - s7：`{"address":"DB1.DBD0","value":42.5,"kind":"f32"}`
  - **selfMonitor（rs-iot 自监控设备，instance 恒 `"self"`）**：`{"watchdog":7}`（任意整数，下周期回读——写通路自检）/ `{"note":"机房A-1号网关"}`（现场备注，≤256 字符）/ `{"report_period":2}`（自身上报周期秒，钳 [1,3600]，下周期生效）；多键可一命令同写；写后随下一上报周期出现在 `rtdata:rsiot`（标签全表见 `docs/designs/2026-08-21-self-monitor-device-plan.md`）
- 与 MQTT `<hwid>/command` 共用同一条 `CtlRegistry` 写总线；**仅确认投递到 `cmd_rx`，无执行回执**（见完备性评估）

### 4.8 实时数据（`routes_rtdata.rs`，lux Hash `rtdata:<devId>`）

| Method | Path | Query | 响应 |
|---|---|---|---|
| GET | `/api/v1/rtdatas` | `?dev_id=`（可选）`&inst_id=`（可选，V2B-10） | 单设备 `{<field>:[ts,localTime,value]}` 或 `[ts,localTime,value,[quality,reason?]]`；不传 `{<devId>:{<field>:...}}` 全量；`inst_id=` 按 `dev2inst` 归属表过滤（transform 派生点与采集设备共用此归属；未知实例 → `{}`；与 `dev_id` 交集为空 → `{}`） |
| GET | `/api/v1/rtdatas/subscribe` | `?dev_id=`（逗号分隔，可选）`&tag=`（可选）`&interval=`（ms，可选，默认 1000，clamp [100,60000]） | SSE：`snapshot`（连接即推，逐设备全量）+ `datachange`（周期，仅值变化/删除）；cell 与 `/rtdatas` 同构（§4.14） |
| GET | `/api/v1/rtdata/summary` | `?staleness=`（可选，秒，默认 30，clamp [1,86400]） | `{devices:[{devid,points,last_ts,online,values:{<tag>:value}}],staleness_secs}`（V2B-16，总览宫格摘要；`online` 为启发——`now-last_ts ≤ staleness`；`values` 仅标量值、不带 cell 三元组与质量位） |

- 每个 field 值尝试 JSON 解析（失败保留原始字符串）
- **cell 两形态（QLY）**：无质量 / Good 保持三元组 `[ts, localTime, value]`；非 Good 质量（uncertain/bad）为四元组 `[ts, localTime, value, [quality, reason?]]`——`quality ∈ good|uncertain|bad`，`reason` 可选（如 OPC UA 状态名 `BadTimeout`）。质量与第 1 位 `ts` 同源（采集时刻，无独立质量时间戳，R3 裁决）。坏质量不删值：值沿用上次有效值（RMW），质量单独更新。设计见 `docs/designs/2026-12-26-quality-flag-design.md`
- **只读最新快照**，无时间范围/分页/聚合——历史查询走 §4.18 `GET /api/v1/history`
- **`/api/v1/rtdata/summary`（V2B-16）**：每设备轻量摘要（点数 / `last_ts` 取点集最大 / 在线启发 / 每点最新值，tag 为 field 末段去 `<devid>.` 前缀）。在线是**启发**（rtdata 无心跳概念，采集周期大于阈值的慢设备会被误判离线，前端可按模型 period 校正）；非标量值与坏 cell（缺 ts/非数组）跳过；`points` 数 field 数与值解析无关。全量数据仍走 `/rtdatas`
- **实时值不在配置 runtime 的 RESP 口**：`rtdata:<devId>` 属独立 `Memory + Ephemeral` runtime
  （无 RESP/HTTP 监听）。外部客户端连 `:6390` 执行 `HGETALL rtdata:<dev>` **必然读空**，
  验证实时数据只能走本端点（或 §4.14 SSE）；配置类数据（users/instances/devmodels/devreg…）
  才在 RESP 口

### 4.9 静态前端

**核心程序（`rs-iot`）不提供任何前端**（2026-12-28 决策，见 [core-drops-embedded-frontend](../decisions/2026-12-28-core-drops-embedded-frontend.md)）——它只提供核心功能与 REST/SSE API；本端口（默认 `:8790`）是纯 API，`GET /` 无页面。曾内嵌的 `/apitest`（apiTest）与 `/scada`（SCADA 终端）两页已随之删除。

管理台（v2）及其后续各版本前端**不嵌进核心**，由网关/独立前端服务提供：当前 `rsiot-gateway` 编译期嵌入 `frontend-v2/dist`，在 `:18080` 的 `/` 提供（见 [前端 v2 切换记录](../ops/frontend-v2-cutover.md)）。

### 4.10 可观测性（`routes_metrics.rs` / `routes_stat.rs` / `routes_trace.rs` / `routes_logs.rs`）

> M4 统一埋点 + P1 三子系统（/metrics + 报文 trace + 日志 ring buffer）。

| Method | Path | 鉴权 | Body/Query | 响应 |
|---|---|---|---|---|
| GET | `/metrics` | **公开** | — | Prometheus exposition 文本（`Content-Type: text/plain; version=0.0.4`） |
| GET | `/api/v1/inst/stats` | JWT | `?inst_id=`（可选） | `{inst_id, app_code, host_kind, state, health}`（health = lux `stat:<inst>` InstanceStat） |
| POST | `/api/v1/inst/trace` | JWT | `{"inst_id":"...","duration_secs":60}` | `{"status":"ok","deadline_ms":...}`；实例未运行 404 |
| GET | `/api/v1/inst/trace` | JWT | — | `{"active":["<inst_id>",...]}`（已惰性过滤超时项） |
| DELETE | `/api/v1/inst/trace` | JWT | `?inst_id=` | `{"status":"ok"}` |
| GET | `/api/v1/logs/recent` | JWT | `?level=&level_exact=&target=&inst_id=&limit=`（均可选） | `[LogEntry]`（最近 N 条结构化日志） |

**`/metrics`**（机器出口）：进程级 family 含 `rs_iot_info`/uptime/进程 CPU/内存/ctl/pipeline/hub/主链路守恒账/元数据版本管理/per-instance 9 family —— 实例级 5 = `rs_iot_instance_info` + `tick_total`/`fail_total`/`last_activity_duration_ms`/`last_activity_ts`；per-group 4 = `rs_iot_instance_group_{tick_total,fail_total,last_duration_ms,interval_ms}`（带 `group` 标签，数据源 stat `extra.collect_groups`，仅内置轮询插件按组调度时输出组行；实例级 tick 为各组汇总）。**history 28 family（仅引擎 ok 时输出；disabled/init_failed 省略）**：应用层 17 = 12 counter `rs_iot_history_{sent,written,dropped,deadbanded,skipped,lane_mismatch,nonfinite_skipped,dup_ts_skipped,stale_ts_dropped,ts_rejected,len_rejected,errors}_total` + `deadband_evaluated_total` + `write_errors_total{kind="memory_budget|cardinality|wal_disk|closed|other"}` + gauges `archived_tags`/`deadband_reduction_ratio` + `series`；Chronix 11 = `engine_segment_count`/`engine_measurement_count`/`engine_disk_usage_bytes`/`engine_wal_sequence`/`engine_tombstone_count`/`engine_leased_segments`/`engine_memtable_bytes`/`engine_interner_bytes`/`engine_wal_buffer_bytes`/`engine_catalog_bytes`/`engine_compaction_backpressure_active`。旧 tsink 的 memory/seal/catalog/admission family 已删除。

**`/api/v1/inst/stats`**（M4；缺 `inst_id` 时返回**全实例数组**）：替代废弃的 `/api/v1/lua/stats`，**全部内置插件**（dataSim/opcua/modbus/s7/lua/sidecar）+ 北向 luaNorth 统一经 `StatTracker` 写 lux `stat:<inst>` InstanceStat。核心 6 字段：`status`（running/degraded/stopped）/`tick_count`/`fail_count`/`last_activity_ts`/`last_activity_duration_ms`/`last_err`；插件扩展字段经 `extra` 透传（如 opcua `reconnect_count`、modbus `exception_count`、lua `vm_restart_count`/`script_version`、内置轮询插件 `collect_groups`（`{组名: {interval_ms,tick_count,fail_count,last_duration_ms}}`，T1.5））。写后回读指标同样在 `extra`：`write_verify_fail_count`/`write_verify_timeout_count`/`write_verify_duration_ms`（T2.5）。

**`/api/v1/inst/trace`**（P1 #2，报文 trace 开关）：per-instance 运行时激活收发字节 hex dump（裸报文调试）。激活后该实例收发字节进 tracing target `io_trace`（抓包风格 `[inst_id] TX/RX <hex>`，惰性超时关闭）。**覆盖（2026-12-27 复核，权威清单见 plugin-development-guide §4.12）**：lua（io_engine direct dump）、ethercat（FrameTrace hook）、modbus（4 传输）、pmu、dlt645、s7ppi、iec101、fins、dlms；opcua/s7/eip/sidecar 为豁免面。**语义日志面**（同一开关，2026-12-27）：iec104、melsec 由协议库自管 socket、拿不到裸字节，激活后输出解码后的收发语义行（target `proto_trace`，见 `/logs/recent`）。前端入口由 `roster.trace_capable` / `trace_kind` 驱动（不维护白名单）。**截断**：单条 dump 上限 `MAX_DUMP_BYTES=4096` 字节，`hex` 保持纯字节对、原始总长走 `total_len` 字段。**敏感帧脱敏**：dlt645 写帧的密码/操作者码域、DLMS `auth=low` 关联请求的 LLS 口令在 TX dump 中置 0（真实帧照发）。

**`/api/v1/logs/recent`**（P1 #3，日志 ring buffer 快照）：内存 ring buffer 截获最近 N 条日志（`[log].ring_buffer_capacity` 默认 2000），结构化 `LogEntry{ts, level, target, message, fields}`。`level=`（>= 给定，如 `warn` → error+warn）/`target=`（精确，如 `io_trace`）/`inst_id=`（按实例过滤，匹配 `fields.inst_id`——实例任务由 `instance.rs` 的 `plugin_instance` span 注入；同插件多实例共用 target，只能靠它精分；空串视为不过滤，未知实例返回 `[]` 而非 404；**过滤先于 `limit`**，避免别的实例占满窗口导致漏条目）/`level_exact=`（V2B-17，精确级别——如 `warn` → **仅** warn，与阈值 `level` 同给时以 `level_exact` 为准；未知级别串按 INFO 匹配不报错）
/`limit=`（默认 200）。**报文 trace 衔接**：`?target=io_trace` 拉报文 hex（ring buffer 用独立 filter `info,io_trace=trace,proto_trace=debug` 抓 trace/debug level；报文条目 `fields` 含 `dir`/`hex`/`total_len`/`inst_id`）；`?target=proto_trace` 拉语义 trace 行（`TraceKind::Semantic` 插件激活期间的收发语义日志，`fields` 含 `dir`（tx/rx/evt）/`inst_id`，`message` 为内容）。内存态（重启清空，"最近"快照），常规运行日志落盘靠 daily 文件（M3）。**容量**：ring buffer 为进程级单池（所有实例共享），各插件 60s 周期运行摘要会占用其份额——实例数 N 时 warn/error 的快照可见窗口约 `2000 ÷ (N/60)` 秒，多实例部署按 `N × 60` 量级上调 `[log].ring_buffer_capacity`。

> **报文 trace 按设计不落盘**：trace 报文（trace level）只进内存 ring buffer（2000 条/实例，按需激活、用完关闭），不写入日志文件——避免 hex 数据撑爆磁盘；常规运行日志（info/warn/error）才 daily 落盘。

> 实时性补充：活跃告警清单（§4.12 `GET /api/v1/alarms`）与 SSE 事件流（§4.13 `GET /api/v1/events`）同属可观测面——前者 REST 拉取当前活跃告警，后者增量推送日志/报文/状态/实时数据/告警五类事件。

### 4.11 平台凭证 secret（`routes_secret.rs`，阶段 B T4）

平台级凭证（MQTT broker 密码、OneNET access_key 等）的 lux 全局 `secrets` 表管理面。
ref 规则：`secret:` 前缀 + `[a-z0-9_-]`（小写；非法字符 400，消息含合法字符集）。
消费侧见 Lua 脚本指南（脚本 `ctx:secret_get` 走实例 `app_config.secrets` 授权清单；
mqtt-north password 的 `secret:` 引用走宿主连接序列）。

| Method | Path | 鉴权 | Body/Query | 响应 |
|---|---|---|---|---|
| POST | `/api/v1/secret/set` | JWT | `{"ref":"secret:onenet_key","value":"<明文>"}` | `{"status":"ok","ref":...}`（覆盖旧值；不回显 value） |
| GET | `/api/v1/secret/list` | JWT | — | `[{"ref":"secret:mqtt_pwd","masked":"****"}, ...]`（ref 字典序） |
| DELETE | `/api/v1/secret` | JWT | `?ref=secret:onenet_key` | `{"status":"ok","ref":...}`（幂等：不存在仍 200） |

- **掩码规则**（list 绝不回显明文，D6）：值 >4 字符 → `****` + 后 4；≤4 → 全 `****`。
- **审计**（Q4 ref 级、不落值）：set/delete 各落一条 `[secret][audit] set/delete ref=...`
  日志——日志与响应里**绝不出现明文**（who 由 JWT 访问日志侧承载）；脚本侧读取不落日志。
- **加密存储**（D-SEC-1）：值经 chacha20poly1305 AEAD 加密落库（密钥由 `jwt_secret` 经
  HKDF-SHA256 派生）——RESP 直读 `HGETALL secrets` 只见 `enc:v1:` 密文；旧明文值读兼容
  （懒迁移：读到不回写，下次 set 覆盖时才加密）。
- 删除后引用该 ref 的实例下一轮 auth/重连按"认证失败"退避重试（补写即救活，无需重启）。

```bash
# 写入（管理机）
curl -X POST -H "Authorization: <token>" -H 'Content-Type: application/json' \
  -d '{"ref":"secret:onenet_key","value":"<平台分配 access_key>"}' \
  localhost:8790/api/v1/secret/set
# 列表（仅掩码）
curl -H "Authorization: <token>" localhost:8790/api/v1/secret/list
# 删除
curl -X DELETE -H "Authorization: <token>" "localhost:8790/api/v1/secret?ref=secret:onenet_key"
```

### 4.12 活跃告警（`routes_alarm.rs`，Q12 告警最小闭环）

脚本判定的活跃告警清单（lux Hash `alarms`：field = key，value = `{level,source,message,ts,count,first_ts}`）的查询/确认/手动清除面；确认态存独立 Hash `alarm_acks`（field = key，value = `{by,ts}`）。只存**当前活跃**（历史时序表明确不做）；lux 持久——重启后活跃清单与 count 保留。

| Method | Path | 鉴权 | Body/Query | 响应 |
|---|---|---|---|---|
| GET | `/api/v1/alarms` | JWT | `?level=&source=&ack=&devid=&q=&limit=`（全可选） | `[{key,level,source,devid,message,ts,first_ts,count,ack_by,ack_ts}, ...]`（按 ts 倒序，空表 `[]`）；lux 故障 500 |
| POST | `/api/v1/alarms/ack` | JWT | `{"keys":["k1","k2"]}` | `{"status":"ok","acknowledged":N,"unchanged":M,"missing":K}`（幂等）；lux 故障 500 |
| DELETE | `/api/v1/alarms` | JWT | `?key=<k>` | `{"status":"ok","key":...}`（幂等：不存在仍 200）；lux 故障 500 |

- **触发（fire）无 REST 端点**——判定归脚本 `ctx:fire_event(key, level, message)`（阈值/迟滞逻辑在 Lua 内）；`source` 由宿主注入实例 ID（API 无 source 参数，脚本不可伪造）
- `level` ∈ `info`/`warn`/`error`；`count` 为同 key 累计触发次数（重复报警风暴可见性）；**`first_ts`** 首次触发时间（旧记录缺该字段 → 读时回退 `ts`，无需迁移）；同 key **1s 抖动窗口**内重复 fire 不重发 SSE 帧（前端不被同键闪屏）但 count 仍累计；fire 频控 20/s/实例、key 非空且 ≤128 字符、全局活跃键上限 1000（新键拒存，运维清除后恢复容量）
- **过滤参数**（§ALM-T2）：`level` 逗号分隔多选（值域受限，非法 → 400）；`source` 实例 ID 精确匹配；`devid` 设备 ID 精确匹配（`none` = 只列无设备维度的内建告警，V2G-G8）；`ack=true|false`（缺省=全部）；`q` 对 key/message 大小写不敏感子串；`limit` 默认 200 夹 `[1,1000]`（非数字 → 400）。无参 = 全量（形状只增不减，向后兼容）
- **确认（ack，ALM-T1/T2/T3）**：`POST /alarms/ack` 批量、幂等——已确认再确认保留**最早** `by`/`ts`（审计"第一次有人响应"）；`missing` 的 key 不报错（不写孤儿 ack）。**ack 与 clear 语义分离**：ack = 人已看到、告警**继续活跃**（重复 fire 不重置 ack）；clear = 结束、移出清单（级联删 ack）。确认人取 JWT `user_id`（X-Access-Key 直通路径记 `accesskey`）。**仅首次确认发 `Ack` SSE 帧**（重复 ack 不发，防前端闪屏）
- DELETE 手动清除（运维兜底）：条目存在才发 Clear SSE 事件（alarm 帧 `action:"clear"`，见 §4.13——前端面板视图收敛）；HDEL→publish 统一序，清除失败整轮报错不发帧
- **审计 key 级不落 message 全文**（防日志洪水；message 看 REST/SSE）

```bash
# 活跃清单（ts 倒序）+ 过滤
curl -H "Authorization: <token>" "localhost:8790/api/v1/alarms?level=error,warn&ack=false"
# 批量确认（幂等；仅首次发 Ack 帧）
curl -X POST -H "Authorization: <token>" -H "Content-Type: application/json" \
  -d '{"keys":["dev_gm1.cx_flow_when_closed"]}' localhost:8790/api/v1/alarms/ack
# 手动清除（幂等，前端已接二次确认）
curl -X DELETE -H "Authorization: <token>" "localhost:8790/api/v1/alarms?key=dev1.temp_high"
```

### 4.13 SSE 实时事件流（`routes_events.rs`）

| Method | Path | 鉴权 | Body/Query | 响应 |
|---|---|---|---|---|
| GET | `/api/v1/events` | JWT | `?types=<逗号分隔 kind>`（缺省/空 = 全推） | `text/event-stream`：每事件一帧 `event: <kind>\ndata: <json>\n\n` |

- **kind 七种**（V2B-11 增 `integration`）：`rtdata`（实时数据批量帧，Q6 带值：`{dev_ids,count,samples,ts}`——50ms 攒批窗口按 dev 聚合，**不是每点一次**；单批超过点数/字节预算时拆成多个有界事件（每个事件带本块 `dev_ids/samples`，`count` 仍为整批 Sample 条数），不丢点；lagged 丢帧/dev 超限截断时数据不全，前端靠既有 2s 轮询 `GET /rtdatas` 兜底）/ `alarm`（告警 fire/clear）/ `log`（与 `/api/v1/logs/recent` 同构的 LogEntry）/ `packet`（报文 trace hex dump：`{inst_id,dir:"tx"\|"rx",hex,total_len,ts}`——`hex` 纯字节对（空格分隔），`total_len` 为原始帧字节总数（> `hex` 字节数表示已按 4096 截断））/ `state`（实例状态变更：`{inst_id,state,app_code,host_kind,ts}`）/ `screen`（画面/主题文档变更，§4.19）/ `integration`（外部集成动作完成/配置写入：`{id,"event":"action"|"config",action?,ok,error?,summary,ts}`——`summary` 为 provider 脱敏摘要，详细状态走 §4.22 `GET /integrations/{id}`）
- **rtdata 帧 samples 形状（QLY-T-Q4）**：`samples:[{devid, values:{<tag>:value}, ts, quality?:{<tag>:{q,reason?}}}]`——`quality` 为可选键（缺省 = 全 good；只含非 good 条目，旧消费者忽略）；值聚合语义不变
- **alarm 帧** data 形状：`{"kind":"alarm","action":"fire"|"clear"|"ack","key","level","source","devid","message","first_ts","ack_by","ack_ts","ts"}`（`source` 为宿主注入的实例 ID，不可伪造；`devid` 为 V2G-G8 新增——脚本 `ctx:fire_event` 第 4 参显式传入且宿主校验归属，内建系统告警为 `null`；`first_ts`/`ack_by`/`ack_ts` 为 ALM-T3 新增，`ack_*` 未确认时 `null`；一次 `addEventListener("alarm")` 覆盖 fire/clear/ack 三向）——**仅首次确认发 `ack` 帧**（重复 ack 不发，前端不闪）
- **screen 帧** data 形状（P0 版本管理，§4.19 发布点 routes_meta）：`{"kind":"screen","id","resource":"screen"|"theme"|"symbol","action":"put"|"delete"|"rollback","version","actor","ts"}`——判重命中（内容未变）**不发帧**；`actor` = JWT sub（hmi-mcp 专用 sub 天然可分辨人/AI）。前端 `addEventListener("screen")` 感知「画面已被他人/AI 修改」（`resource:"symbol"` 为 P3a 符号模板变更，前端按 resource 过滤不误报画面横幅）
- **鉴权走 cookie**：EventSource 无法带自定义 header，`/login` 已 `Set-Cookie token=...; HttpOnly` 同源自动带（Authorization 头通道同全局中间件，§2，curl 调试可用）
- broadcast 语义：每连接独立 Receiver；慢客户端缓冲满收 `Lagged` → 丢帧继续不终结流，丢失条数累入 Prometheus `rs_iot_sse_lagged_total`（持续增长提示调大 `event_bus_capacity`，默认 256）
- 无事件时 KeepAlive 周期发注释帧防代理超时；无生产者时连接静默等待

### 4.14 实时数据订阅（OPC UA 式，`routes_rtdata_subscribe.rs`）

外部客户端订阅实时数据（对标 OPC UA CreateSubscription 语义：初次全量 + 周期只推变化；SSE，鉴权同全局中间件——Authorization / cookie / X-Access-Key）。

| Method | Path | 鉴权 | Body/Query | 响应 |
|---|---|---|---|---|
| GET | `/api/v1/rtdatas/subscribe` | JWT | `?dev_id=<逗号分隔设备ID>`（缺省=全部设备）`&tag=<contains>`（可选）`&interval=<ms>`（默认 1000，clamp [100,60000]） | `text/event-stream`：`snapshot` + `datachange` 帧 |

```bash
curl -N -H "Authorization: Bearer $JWT" \
  "http://localhost:8790/api/v1/rtdatas/subscribe?dev_id=devA,devB&tag=temp&interval=1000"
```

帧类型（`event:` 头，EventSource `addEventListener` 分发）：

- `event: snapshot`（连接建立即推，一设备一帧）：`{"dev":"devA","points":{"devA.temp":[ts,"localTime","value"],...}}`
- `event: datachange`（每 interval 一查，仅当有变化/删除才推一帧）：`{"changes":{<field>:[ts,"localTime","value"],...},"removed":[<field>,...],"ts":"RFC3339"}`
- 注释帧（`: `，15s KeepAlive）——代理防超时

语义保证：

- **变化判定 =（cell[2] 值串, cell[3] 质量）**（QLY Q1 裁决）——采集插件周期写回同值且同质量不产生通知；质量变坏/恢复即使值未变也触发 `datachange`（对标 OPC UA DataChangeFilter 值+状态触发）
- **断线重连即重新 snapshot 全量重同步**（EventSource 自动重连即可恢复，无需 resync 协议）
- 设备/点位删除 → `datachange.removed` 列出
- 与 `GET /api/v1/rtdatas` 的 cell 输出同构（三元组 `[ts, localTime, value]` 或质量四元组 `[ts, localTime, value, [quality, reason?]]`），客户端复用同一解析
- **tag 命名约束：tag 名不含点（`.`）**——field 形如 `<devid>.<tag>`，ksub 档增量路径按**最后一个**点切分归属设备段（`dev_segment`），tag 含点会误归设备域（表现为多余的删→重推抖动，不丢数据；tag 过滤本身为末段 contains 不受影响）。**碰撞 fail-closed（2026-08-26 审计 C3）**：devid/tag 含点使不同 (devid,tag) 对可映射同一 tag_key（如 (a,b.c) 与 (a.b,c) 同键）——effective 构建时碰撞 key 整体剔除并 warn 列出冲突源（不授权任何一方，防未授权方蹭白名单归档）；现场按日志改不含点命名即恢复
- 机制为**每连接读侧 poll-diff**（非 EventBus 转发，不受其 dev 截断/丢帧特性影响；设计依据：[2026-08-23-rtdata-subscribe-plan.md](../designs/2026-08-23-rtdata-subscribe-plan.md)）
- **读源双 impl**（`[rtdata].sub_impl`，Phase 2 订阅升级——SSE 帧/参数/diff 语义**两档完全一致**，行为等价由双档参数化 e2e 守门）：

| 配置键 | 值 | 机制 |
|---|---|---|
| `[rtdata].sub_impl` | `ksub`（**缺省**） | 进程内常驻 `RtdataWatchService`（`src/rtdata_watch.rs`）`ksubscribe("rtdata:*")` 消费 key 事件维护 per-devid 单调版本表（**共享 dirty-set**）——连接每 tick 只对版本落后的设备精准 `HGETALL`（替代每连接每 tick 全量轮询；无变更 tick 经 marks 计数器 O(1) 早退，免全表扫描）；订阅溢出（Lagged）→ epoch+1 → 连接全量重读后恢复增量，不丢帧；**watcher 订阅异常 → 自动退订重建**（epoch+1 + 重铺 KEYS + 退避 1s），不静默冻结 |
| | `poll`（回退开关） | 每连接每 tick 全量重读订阅范围（原 Phase 1 实现路径原样保留）；watcher 不启动，lux 无订阅者零开销承诺保持 |

  回退 = 改一个配置键（`sub_impl = "poll"`）重启；`[rtdata]` 节缺省整节走默认（`sub_impl=ksub`、`max_memory_mb=512`）。
- **内存预算 `[rtdata].max_memory_mb`**（P1-1，默认 **512**，合法域 `1..=1_048_576`）：映射 rtdata 内存 runtime 的 lux `EvictionConfig{ max_memory, policy: NoEviction }`——超限**拒绝写入并保留已有最新值**（不静默淘汰设备数据）；越界值在**加载期拒绝启动**（`0` 等价关闭上限、超大值防 MiB→字节换算溢出，二者均拒启）。`load_or_default` 校验；启动日志打印 `budget=N MiB`。回归测试 `db::tests::build_rtdata_lux_config_sets_memory_budget`、`config::tests::load_or_default_rejects_zero_rtdata_memory_budget` 等

### 4.15 标签元数据 effective 视图（`routes_tag.rs`，M-4 T3 改造）

标签级属性读写全部走**设备模型注册表**（旧 lux `tags` 表已退役——被 `devreg.overrides` 吸收，决策 D-M3）：读侧 = 模板默认 ∪ 覆盖三态合并（effective）；写侧 = 设备覆盖（`TagOverride` 三态）。设计：[2026-08-25-device-model-registry-plan.md](../designs/2026-08-25-device-model-registry-plan.md)。

- **`rw` 读写声明（V2G-G3）**：effective 视图每 tag 带 `rw`（`"r"` 只读 / `"rw"` 可写），**来源是模型模板 `TagTemplate.rw`**（非 `TagProps` 字段）——这是写权限的单一事实源（驱动装配期 `WriteAcl`，写路径二次校验）。前端据此禁用只读点的「下置」；后端写路径仍独立拒绝（双保险，不因前端禁用而放松）。缺省 `"r"`（最小权限）。

| Method | Path | 鉴权 | Body/Query | 响应 |
|---|---|---|---|---|
| GET | `/api/v1/tags` | JWT | `?dev_id=<设备ID>` `&history=true`（按 effective 值过滤） | `{"<dev.tag>": {…TagProps, rw: "r"\|"rw", _source: "model" 或 "override"}}` |
| GET | `/api/v1/tags/legacy-export` | JWT | —（旧 `tags` 表只读快照，升级过渡一个版本） | `{"<dev.tag>": TagProps}` |
| POST | `/api/v1/tag/set` | JWT | `{"dev_id","tag", history?, deadband?, desc?, unit?}`（三态：缺省=不动，`null`=恢复继承模板，值=覆盖） | `{"status":"ok","key","props"}`（合并后 effective） |
| POST | `/api/v1/tag/batch` | JWT | `{"pattern":"dev*.temp*","history":true,...}`（glob 批量写覆盖） | `{"status":"ok","matched":n,"updated":n}` |
| POST | `/api/v1/tag/delete` | JWT | `{"dev_id","tag"}`（清该 tag 全部覆盖回模板默认；模型 tag 不删） | `{"status":"ok","cleared":bool}` |

```bash
# 批量开归档 + 死区（历史存储 feature 消费这两个属性；写的是设备覆盖）
curl -X POST -H "Authorization: Bearer $JWT" -H "Content-Type: application/json"   -d '{"pattern":"furnace*.temp*","history":true,"deadband":0.5}'   http://localhost:8790/api/v1/tag/batch
```

- 三态语义：字段**缺省**=不动现有覆盖，显式 `null`=恢复继承模板，值=覆盖；`deadband` 显式关死区传 `0.0`（下游过滤语义与无死区等价——API 不暴露双层 Option）
- `_source` 标注条目来源（"model"=纯模板派生 / "override"=含设备覆盖）；模板顶层 `unit`/`desc` 是 props 同名字段的垫底默认
- 设备不在 devreg → 404；tag 不在设备模型 → 400
- glob `*` 通配匹配 `<devid>.<tag>` 全键（匹配域 = 模型 tag 全集）

> **deadband 三态口径警示（两端口相反，批量消费方必读）**：`/tag/set`、`/tag/batch` 的 `deadband` 三态是 **`null` = 恢复继承模板、`0.0` = 显式关死区**（本端口不暴露双层 Option，`0.0` 与无死区过滤语义等价）；而 `POST /api/v1/devreg/set` 写 `DeviceEntry.overrides` 的 `TagOverride.deadband` 是**双层 Option：字段缺省 = 继承模板、显式 `null` = 显式关死区**——两端口径**相反**，批量 UI/脚本在两端口间搬运 deadband 必须做 `0.0 ↔ null` 语义转换（口径依据：`src/api/routes_tag.rs` 头注、`src/model/types.rs` `TagOverride` serde 注释）。

### 4.16 设备模型注册表（`routes_model.rs`/`routes_devreg.rs`，M-1 起）

物模型（devmodels：参数化地址模板 + 型号级默认属性）+ 全局设备注册表（devreg：模型引用 + 实例化参数 + per-tag 三态覆盖）。**元数据唯一出生地**（决策 [2026-08-25-device-model-registry.md](../decisions/2026-08-25-device-model-registry.md)）。

| Method | Path | 鉴权 | Body/Query | 响应 |
|---|---|---|---|---|
| GET | `/api/v1/devmodels` | JWT | `?model_id=`（单查） | `{model_id: DeviceModel}` |
| POST | `/api/v1/devmodel/set` | JWT | DeviceModel JSON（**create-only**：重名 409；不接受 `provenance` → 400） | `{"status":"ok","model_id"}` |
| POST | `/api/v1/devmodel/update` | JWT | DeviceModel JSON（整包替换；引用设备预检 409 带明细；平台托管 → 409 `platform_managed`；请求体带 provenance → 400） | `{"status":"ok"}` |
| POST | `/api/v1/devmodel/clone` | JWT | `{"source_model_id","new_model_id"}`（V2B-2） | 复制模型内容、去 `provenance`、生成新本地模型；`{status:"ok",source_model_id,model_id}`。源不存在 404 `not_found`；目标已存在 409 `local_collision`；新 id 非法 400 `validation_failed` |
| GET | `/api/v1/devmodel/{model_id}/export` | JWT | `?strip_provenance=true`（可选） | 模型 JSON 原样下载（`Content-Disposition: attachment; filename="<model_id>.model.json"`；含平台元数据与 `x_` 扩展键；平台模型回投 `sync/adopt`，带 `strip_provenance=true` 去 provenance 后可回投 `devmodel/set`）；不存在 404（V2B-15 本地导出） |
| POST | `/api/v1/devmodel/delete` | JWT | `{"model_id"}`（被 devreg 引用 → 409 带引用列表；平台托管 → 409 `platform_managed`） | `{"status":"ok"}` |
| GET | `/api/v1/devreg` | JWT | `?devid=` `?model=` | `{devid: {…DeviceEntry, effective}}` |
| POST | `/api/v1/devreg/set` | JWT | DeviceEntry JSON（upsert；写前三级校验：模型存在/params 齐/覆盖 tag ∈ 模型） | `{"status":"ok","devid"}` |
| POST | `/api/v1/devreg/batch` | JWT | `{"devices":[DeviceEntry,...]}`（V2B-6；语义与逐条 `devreg/set` 一致，upsert） | `{"status":"ok","count":n,"devids":[...]}`；**整批原子**（先全部校验后写，任一条失败 400 `validation_failed` 整批不写）；空 `devices` → 400；复合端点（设备+实例一次提交）维持前端编排裁决 |
| POST | `/api/v1/devreg/delete` | JWT | `{"devid"}`（级联：**解绑实例引用** + dev2inst + rtdata；历史不动） | `{"status":"ok","unbound_instances":n}` |
| POST | `/api/v1/devreg/retarget` | JWT | `{"from_model","to_model","devids"?}`（批量改绑；源/目标不存在 404；逐台预检失败 409 带 `conflicts`） | `{"status":"ok","from_model","to_model","retargeted":n,"devids":[...],"skipped":[...],"restart_required":bool}` |
| POST | `/api/v1/migrate/inline-devices` | JWT | —（幂等；M-2 起**升级必经**——旧内联形态无法反序列化） | `{converted_models, converted_devices, converted_instances, failures}` |

> 平台托管模型（`provenance` 存在）只读；`/api/v1/sync/*` 同步端点与 409/400 矩阵见 §4.20。
>
> `devreg/retarget` 用于批量把设备从旧版本指向新版本（或把本地模型迁到平台模型）。整批原子：源/目标模型不存在 → 404；任一设备不存在 / 当前模型既非 `from_model` 也非 `to_model` / 新模型下 params 不齐或覆盖 tag 不在 tags → 409 统一错误信封 `reference_conflict`（`error.conflicts:[{devid,reason}]`），全部不写；`devids` 缺省 = 所有当前引用 `from_model` 的设备。已在 `to_model` 的设备幂等跳过（`skipped`），重试不会 409。点表在实例启动时展开，仅实际移动设备时 `restart_required=true`（运行中的采集实例需重启后按新模型采集）。

**模型扩展元数据（V2B-1）**：`DeviceModel` 增可选 `name`（显示名）、`protocol`（协议族，仅元数据）、`param_specs`（按参数名索引的 `{desc?,default?}`，键必须 ⊆ `params`）。全部 `serde(default)` 且 `None` 不序列化——存量模型 wire/哈希零变化；`devmodel/pull` 从平台 bundle 原样保留这些字段。

**模型/设备域错误信封（V2B-5）**：`devmodel/*`、`devreg/*`、`discovery/*`、`inst/set`、`purge` 的业务失败统一返回 `{"error":{"code","message",...details}}` + 4xx；`code` ∈ `validation_failed` / `not_found` / `local_collision` / `platform_managed` / `referenced` / `reference_conflict` / `catalog_invalid` / `internal_error`。

**开放扩展槽**（设计 [2026-08-27-model-extension-slot-design.md](../designs/2026-08-27-model-extension-slot-design.md)）：DeviceModel 与每个 tag 均可携带 `x_` 前缀扩展键（wire 上顶层平铺，如 `"x_asset_category":"动力配电"`；tag 级如 `"x_scale":{"k":0.1}`）。

- 键契约：**MUST `^x_[A-Za-z0-9_]+$`**（模型级与 tag 级 extra 顶层键均查）；违规 → **400**（`ModelError` 既有映射）
- 语义：宿主**不解释**扩展键（采集/归档/生效链路零消费）——供外置应用（报警/资产/协议元数据等）经 GET 读取；读写原样保留（跨版本读-改-写不丢）
- GET `/api/v1/devmodels` 全量回显平台元数据（`provenance`/`comm_profiles`/`business_fields`/tag `semantic`）与 `x_` 扩展键；前端 ModelForm 只读展示；MCP 工具 `rsiot_list_devmodels` 原样透传

```bash
# 带扩展键建模型（合法 x_ 键随 GET 原样回显；"vendo" 这类非 x_ 键会被 400 拒绝）
curl -X POST -H "Authorization: Bearer $JWT" -H "Content-Type: application/json" -d '{
  "model_id":"vx_dtz341","params":["base"],
  "x_asset_category":"动力配电",
  "tags":[{"name":"ua","data_type":"f32","addr":"holding:{base}:f32","x_scale":{"k":0.1}}]
}' http://localhost:8790/api/v1/devmodel/set
```

### 4.17 发现队列（`routes_discovery.rs`，M-4）

未建模标签进 `discoveries` 队列（不自动入正式册）——**发现是建模工作流的入口**（人工确认后 adopt 一键建模），D-M3。馈入两路：① pipeline flush 出口（luaTransform 等 hub 旁路数据）；② **lua/sidecar 校验闸拒收点**（D-M4：闸拒的 (devid,tag,样本值) 进队——数据本身不放行，元数据可见供 adopt）。

| Method | Path | 鉴权 | Body/Query | 响应 |
|---|---|---|---|---|
| GET | `/api/v1/discoveries` | JWT | `?dev_id=`（按设备过滤） | `[Discovery]`（count 降序） |
| POST | `/api/v1/discovery/clear` | JWT | `{"dev_id"?}`（缺省全清） | `{"status":"ok","cleared":n}` |
| POST | `/api/v1/discovery/adopt` | JWT | `{"model_id", "tags":[{name,data_type,addr?,unit?,desc?}]}`（同名跳过；引用预检 409/结构 400/模型缺 404；平台托管 → 409 `platform_managed`） | `{"status":"ok","merged":n,"swept":n}`（swept=对账清除的已建模队列条目） |

```bash
# 一键建模：发现的 ghost tag 并入模型 m1，队列自动对账清除
curl -X POST -H "Authorization: Bearer $JWT" -H "Content-Type: application/json" \
  -d '{"model_id":"m1","tags":[{"name":"ghost","data_type":"f32","unit":"V"}]}' \
  http://localhost:8790/api/v1/discovery/adopt
```

- 引擎行为（`src/model/discovery.rs`）：effective 缓存 O(1) 比对（已建模 once-set 纯内存）；未建模 per-entry 60s 节流聚合 count/样本；上限 5000 LRU 批量逐出；重启 count 接续

### 4.18 历史时序存储行为（`src/history/`，Phase 1b 写 + Phase 2 读）

历史归档是 pipeline 出口的**旁路**（fail-soft，不阻塞主链路），受三层开关节流——现场裁剪的机制骨架（总方案 [2026-08-24-history-storage-master-plan.md](../designs/2026-08-24-history-storage-master-plan.md) §一）：

| 层 | 粒度 | 开关 | 默认 |
|---|---|---|---|
| L1 | 编译期 | Cargo feature `history` | **off**（裁剪构建不编入 Chronix 依赖，需同级 `../chronix-fork`；精确锁 `=0.11.0` + `sql`） |
| L2 | 部署期 | `config.toml [history] enabled` | `false`（不初始化引擎、不创建 data_dir） |
| L3 | 标签期 | `TagProps.history`（effective 合并视图，过滤只认 effective） | `false`（逐标签白名单，默认零归档；批量操作面 = §4.15 `POST /api/v1/tag/batch`） |

- **当前状态（2026-12-09，P5 + 批 B）**：`history` feature 已切换到 Chronix；写路径（fan-out/有界 channel/N writer/deadband/lane/去重 → `insert_batch` PerBatch）与读路径（raw/六聚合）均走 Chronix adapter。`GET /api/v1/history` 契约不变；`/sysstatus.history` 输出 `series` + `engine_stats`；`/metrics` 输出 28 个 `rs_iot_history_*` family，含 `engine_compaction_backpressure_active`。旧 tsink 的 seal/catalog/memory/admission 指标与配置键已删除。L2 off / L1 裁剪时读端点仍返 503。BI 大屏端点 `GET /api/v1/history/stats` + `POST /api/v1/history/batch` 保持不变。
- **写路径语义要点**：**满即丢**——旁路有界 channel `try_send` 满 → 丢样本 + `dropped` 计数（不阻塞主链路）；**deadband 绝对死区**（`|new − last_archived| ≥ deadband` 才归档，`last_archived` 仅在归档时更新；仅数值类型生效，Bool/Str 恒归档）；**类型保真**——样本按原类型入行，同 series 类型漂变剔除并计 `lane_mismatch`；**写侧拒收**：Float 非有限值计 `nonfinite_skipped`；时间戳溢出或超出 `[now−7d, now+1h]` 窗计 `ts_rejected`；tag > 64KiB 或 devid/hwid > 16KiB 计 `len_rejected`；同 series 跨批同 ts 计 `dup_ts_skipped`；严格更旧 ts 计 `stale_ts_dropped`。Chronix partial insert 的 `FutureTimestamp`/窗口外 backfill 失败分别归入 `ts_rejected`/`stale_ts_dropped`，整批错误按五桶 `write_errors_total` 记账。

#### 4.18.1 历史读端点 `GET /api/v1/history`（`routes_history.rs`，Phase 2）

单 series 类型化读（raw 或降采样聚合；select 经 `spawn_blocking` 包裹，长窗扫描不占 runtime worker）：

| Method | Path | 鉴权 | Query | 成功响应 |
|---|---|---|---|---|
| GET | `/api/v1/history` | JWT | 见下 | `{dev_id, tag, points, count}`（200） |

**Query 参数**（时间一律**秒**，REST 出入秒/内部 ms）：

| 参数 | 必填 | 语义 |
|---|---|---|
| `dev_id` / `tag` | 是 | 单 series 定位（series = metric(tag) + labels{devid,hwid}） |
| `start` / `end` | 是 | 窗口秒，**半开 [start, end)**——含 start 不含 end |
| `agg` | 否 | `min`/`max`/`avg`/`sum`/`count`/`last` 六值；与 `interval` **成对出现**（单出其一 → 400） |
| `interval` | 否 | 降采样桶宽（秒，>0）；仅与 `agg` 同现；**桶数 `(end-start)/interval` 上限 100000**（超限 400——downsample 全窗聚合的读放大护栏，raw 路径有 limit 分页早停不受限；`end-start` 差值本身溢出 i64（如两端取 i64 极值）同样 400"窗口跨度过大"——审查修复 2026-08-26，此前 debug 档可被单请求 panic） |
| `limit` | 否 | 缺省 10000、上限 100000——**取时间升序最旧 n 个**（非最新；raw 路径分页下推免全窗物化，聚合路径取前 n 桶） |
| `last` | 否 | `1`/`true` = 只取该 series 最新一点（无窗口，不要求 start/end）。与 `start`/`end`/`agg`/`interval`/`limit` **互斥**；`0`/`false` 等价于未设置。走 Chronix `last_value` 路径，不触发 raw 全窗扫描 |

**响应**（200）——`value` **类型保真**（写路径四型直映：Float/Int → JSON number、Bool → boolean、Str → string）；空窗/不存在 series → 200 `points:[]`（历史引擎语义，非错误）。点级质量可选键 `quality`（QLY-T-Q5；`good|uncertain|bad[:reason]`，**缺失 = good**；降采样聚合点不携带质量）：

```json
{
  "dev_id": "devA",
  "tag": "temp",
  "points": [
    {"ts": 1756080000, "value": 23.5},
    {"ts": 1756080001, "value": true},
    {"ts": 1756080002, "value": 24.1, "quality": "bad:BadTimeout"}
  ],
  "count": 3
}
```

**503 矩阵**（reader 未就绪；body JSON `{"error":"history unavailable","reason":…}`）：

| 场景 | `reason` |
|---|---|
| L1 feature 未编译进二进制 | `feature_not_compiled` |
| L2 `[history].enabled=false` | `history_disabled` |
| 引擎初始化失败 | `init_failed` |

**400 矩阵**：① 解析层（纯文本 body）——缺 `dev_id`/`tag`/`start`/`end` 任一（`last=1` 时 start/end 可省略）；`start >= end`；`agg` 无 `interval` 或 `interval` 无 `agg`；`agg` 不在六值集合；`interval=0`；`interval` 域外/秒→ms 换算溢出；降采样桶数 `(end-start)/interval > 100000`；`limit > 100000`；`last` 非法值；`last=1` 与 start/end/agg/interval/limit 任一组合。② 引擎参数类错误映射（JSON body `{"error":…}`；Chronix schema/类型/非法聚合等）——**Bool/String series 上数值聚合（`avg`/`sum`）→ 400**。其余引擎错误 → 500（JSON `{"error":…}`）。**注意两种 400 的 body 形态不同**（①纯文本 / ②JSON），客户端按 Content-Type 区分。

**downsample 桶语义三要点**（契约冻结）：

1. **桶 origin = 查询 `start`**（非 epoch 对齐）——首桶从 start 起算
2. **空桶省略**（无 gap filling）——interval 内无点的桶不出现在 points
3. **桶点 `ts` = 桶起点**（秒）

**聚合类型退化矩阵**：

| agg | 输出类型 |
|---|---|
| `avg` | float64（JSON number） |
| `count` | uint64（**JSON 整数**） |
| `sum` | 保数值域（F64/I64 原域，混型 → F64） |
| `min` / `max` / `last` | **保原类型**（含 bool/string） |

```bash
# raw：最近 1 小时，最旧 10000 点升序
curl -s -H "Authorization: $TOKEN" \
  "http://localhost:8790/api/v1/history?dev_id=devA&tag=temp&start=$(( $(date +%s) - 3600 ))&end=$(date +%s)"
# downsample：5 分钟桶平均
curl -s -H "Authorization: $TOKEN" \
  "http://localhost:8790/api/v1/history?dev_id=devA&tag=temp&start=1756080000&end=1756166400&agg=avg&interval=300"
# → {"dev_id":"devA","tag":"temp","points":[{"ts":1756080000,"value":23.4},{"ts":1756080300,"value":23.6}...],"count":288}
# last：当前值（无窗口；不触发 raw 全窗扫描）
curl -s -H "Authorization: $TOKEN" \
  "http://localhost:8790/api/v1/history?dev_id=devA&tag=temp&last=1"
# → {"dev_id":"devA","tag":"temp","points":[{"ts":1756166400,"value":23.7}],"count":1}
```

#### 4.18.2 BI 大屏端点（`routes_history.rs`，2026-10-29 P1）

为 BI 大屏「一次往返取整屏数据」设的两个端点（消费方：hmi-studio 宿主聚合收集器，通道 B）。
校验语义与 §4.18.1 完全一致（秒出入/半开窗/agg-interval 成对/降采样桶数与 limit 护栏），
503 矩阵同 §4.18.1（引擎未就绪 `{error:"history unavailable",reason:…}`）。

| Method | Path | 鉴权 | Body/Query | 成功响应（200） |
|---|---|---|---|---|
| GET | `/api/v1/history/stats` | JWT | `?dev_id=&tag=&start=&end=`（全必填，缺一 400） | `{dev_id, tag, stats:{count,truncated,last,last_ts,last_quality,avg,min,max,sum}}` |
| POST | `/api/v1/history/batch` | JWT | `{queries:[{dev_id,tag,start,end,agg?,interval?,limit?}]}` | `{results:[…]}`（顺序与 queries 一致） |

- **stats（整窗统计，KPI 一 call 一卡）**：raw 全读（limit 钳到 MAX_LIMIT=100000，护栏同单条读）后进程内聚合。
  `count`/`last`/`last_ts` 统计**全部类型**点；数值聚合 `avg`/`min`/`max`/`sum` 只统计数值 lane（Float/Int），
  无数值点时四者为 `null`；空窗 `count=0`、其余全 `null`。
  **`truncated`**（2026-10-30）：整窗点数超 MAX_LIMIT 时 raw 读只返回**最旧 100k 点**，聚合基于截断前缀——
  响应置 `truncated:true` 提醒 KPI 调用方（`sum`/`last`/`last_ts` 失真），恰等于上限时保守置 true。
  **`last_quality`**（QLY-T-Q5）：末点质量（`good|uncertain|bad[:reason]`；good/旧行 → `null`）；`last` 保持纯数值不变（旧 KPI 消费者零破坏）。
- **batch（多 series 批量）**：≤32 条（`queries` 为空或超限 → 400）；条间并发 cap 4（Semaphore + spawn_blocking，
  引擎查询并发受控）；**单条错误字段化**——参数错/查询失败在对应槽位返回 `{dev_id, tag, error}`，整体仍 200
  （单图失败不拖全屏）；成功槽位 `{dev_id, tag, points:[{ts,value,quality?}], count}`（ts 秒、桶语义与可选 `quality` 同 §4.18.1）。

```bash
# KPI 整窗统计
curl -s -H "Authorization: $TOKEN" \
  "http://localhost:8790/api/v1/history/stats?dev_id=devA&tag=power&start=1756080000&end=1756166400"
# → {"dev_id":"devA","tag":"power","stats":{"count":288,"truncated":false,"last":2.4,"last_ts":1756166100,"avg":2.1,"min":0.4,"max":4.8,"sum":604.8}}
# 多 series 批量（一条参数错不拖整批）
curl -s -X POST -H "Authorization: $TOKEN" -H "Content-Type: application/json" \
  -d '{"queries":[{"dev_id":"devA","tag":"temp","start":1756080000,"end":1756166400,"agg":"avg","interval":300},
       {"dev_id":"devA","tag":"power","start":1756080000,"end":1756166400}]}' \
  "http://localhost:8790/api/v1/history/batch"
# → {"results":[{"dev_id":"devA","tag":"temp","points":[...],"count":288},
#               {"dev_id":"devA","tag":"power","points":[...],"count":1440}]}
```

### 4.19 agent-hmi 画面/主题/符号存储（`routes_meta.rs`，lux Hash `screen:{id}` / `theme:{id}` / `symbol:{id}`）

三资源同构（screens/themes 各七端点；symbols 四端点，P3a 2026-10-31），供 agent-hmi（Web HMI 编辑器）持久化画面文档、主题文档与站点自建组合图元（符号模板）。

| Method | Path | Body/Query | 成功响应 |
|---|---|---|---|
| GET | `/api/v1/screens` | — | `{"screens":["a","b",...]}`（id 升序；lux `KEYS screen:*` 去前缀排序） |
| GET | `/api/v1/screens/{id}` | — | `{"id":"a","doc":{...},"version":N}`；不存在 `404 {"error":"not found"}` |
| PUT | `/api/v1/screens/{id}` | doc 全量 JSON；query `?if_version=N`（可选乐观锁） | `{"status":"ok","version":M}`；同内容判重命中 → version 不变 |
| DELETE | `/api/v1/screens/{id}` | — | `{"status":"ok"}`（幂等；版本键族级联删） |
| GET | `/api/v1/screens/{id}/versions` | — | `{"versions":[{seq,ts,author,size,sha,expired}]}`（seq 降序，至多 `versions_cap` 条） |
| GET | `/api/v1/screens/{id}/versions/{seq}` | — | `{"id","seq","ts","author","doc"}`；元数据无该 seq `404`；正文 TTL 过期 `410 {"error":"version body expired"}` |
| POST | `/api/v1/screens/{id}/rollback` | `{"to_version":N}`；query `?if_version=` 同 PUT | `{"status":"ok","version":M}`（回滚前 head 已存为新版本，回滚可再回滚） |
| GET/PUT/DELETE | `/api/v1/themes[/{id}]` 及 `/versions*`/`/rollback` | 同上 | 同上（MetaKind 泛化，themes 机制同构免费覆盖） |
| GET/PUT/DELETE | `/api/v1/symbols[/{id}]` | 同上（symbols 无 versions 浏览/rollback 端点，v1 裁剪；PUT/DELETE 内部版本捕获/级联删除随 MetaKind 免费继承） | 同上；doc = 符号模板 `{name, combin_json, width, height}`（combin_json = maotu group 项，探针报告 `hmi-studio docs/plans/2026-10-31-reg-combin-probe.md`） |

- **lux 键**：每 id 一个 Hash——key `screen:{id}`（或 `theme:{id}` / `symbol:{id}`），field `doc` → 完整 JSON 文本**原样存储**（不做规范化重序列化），GET 时 parse 后原样返回
- **id 约束**：`^[a-z0-9][a-z0-9-]{0,63}$`，不匹配 `PUT`/`DELETE` 返回 `400 {"error":"invalid id"}`
- **大小钳制**：body ≤ 131072 字节，超出 `413 {"error":"payload too large"}`
- **JSON 语法**：body 须为合法 JSON（`400 {"error":"invalid json"}`），仅存储完整性防御
- **lux 故障**：PUT/DELETE/versions/rollback 任一 lux 命令失败返回 `500 {"error":"<lux 错误>"}`，不静默报 ok
- **版本管理**（P0，design `docs/designs/2026-10-30-screen-versioning-design.md`）：独立键族 `sv:{kind}:{id}:{seq|meta|v:{seq}}`（不放 `screen:` 命名空间——列表 `KEYS screen:*` 的隔离是脆弱巧合，独立前缀从根隔离）。捕获语义 = **记录旧内容**（每次内容变更前快照旧 doc 为版本）；head 永远是最新态不占版本位。三收敛线（§4.1）：**内容判重**（字节级同内容 PUT → 不建版不 INCR 直接返回当前 version——e2e 全量播种幂等的既有收益）、**正文 TTL**（`[meta].versions_ttl_secs` 默认 30 天 SETEX 自动淘汰）、**容量紧缩**（元数据 HLEN > 2×cap 时保留最新 cap 条）
- **if_version 乐观锁**（§3.2）：query 参数（body 是裸 doc JSON 保持原样透传，不塞版本号）。缺省 = 无条件写（**完全向后兼容**，既有编辑器/e2e 播种零改动）；**校验先于判重**——不匹配 → `409 {"error":"version conflict","current_version":M}` 不捕获不留痕（即使内容与旧 head 逐字节相同也 409，判重不是绕过锁的旁路）。`seq` 键缺失视为 0——`?if_version=0` 是合法的「仍是原始版」断言（迁移期遗留画面）。防护的是"读到旧版本后长时间编辑再保存"（人/AI 实际模式），非毫秒级强一致
- **version 字段语义**：遗留画面（机制上线前已存在、未被改过）version=0；首建 PUT 后 =1，此后每次内容变更 +1。GET 原样回传作 if_version 即可，无需特判 0
- **rollback**：读目标版（无 404/过期 410）→ **快照当前 head 为新版本**（回滚本身可再回滚）→ 写 head = 目标正文 → INCR。**目标正文与当前 head 逐字节相同 = no-op**（不建版/不 INCR/不发帧，响应当前 version）。delete 级联清 seq/meta/正文键（30 天内同 slug 重建不读到上一世代孤儿版本）
- **审计**：每版元数据 `{seq,ts,author,size,sha}`（author = JWT sub，hmi-mcp 用专用 sub 天然可分辨人/AI；sha256 前 16 hex）；**X-Access-Key 直通路径无身份注入 → author 记 `unknown`**（hmi-mcp 须用专用 JWT，否则 AI 徽标/审计列同时失效）；指标四族见 §4.10 `rs_iot_meta_*`
- **SSE 变更事件**：`event: screen` 帧（§4.13）——put（判重命中不发）/delete/rollback
- **与 agent-hmi 的分工边界**：rs-iot **只做存储，不做 schema 内容校验**——画面/主题文档的合法性（组件引用、绑定、主题变量等）由 agent-hmi 侧 G1 门禁负责；服务端校验止于 id 词法 / 大小 / JSON 语法三层
- agent-hmi 前端静态产物由 rsiot-gateway `/hmi` 前缀提供（可配 `hmi_dist`，文件系统 serve + SPA fallback，见 `docs/ops/deploy-gateway-and-mcp.md`），经 `/api/rsiot` 反代调用本组端点

```bash
# 存画面
curl -s -XPUT -H "Authorization: $TOKEN" -H 'Content-Type: application/json' \
  http://localhost:8790/api/v1/screens/overview -d '{"name":"总览","widgets":[]}'
# → {"status":"ok","version":1}
curl -s -H "Authorization: $TOKEN" http://localhost:8790/api/v1/screens
# → {"screens":["overview"]}
# 乐观锁：拿着过期版本号写 → 409
curl -s -XPUT -H "Authorization: $TOKEN" -H 'Content-Type: application/json' \
  "http://localhost:8790/api/v1/screens/overview?if_version=0" -d '{"name":"总览v2"}'
# → {"error":"version conflict","current_version":1}（HTTP 409）
# 版本历史与回滚
curl -s -H "Authorization: $TOKEN" http://localhost:8790/api/v1/screens/overview/versions
# → {"versions":[{"seq":1,"ts":1790000000,"author":"admin","size":43210,"sha":"a1b2...","expired":false}]}
curl -s -XPOST -H "Authorization: $TOKEN" -H 'Content-Type: application/json' \
  http://localhost:8790/api/v1/screens/overview/rollback -d '{"to_version":1}'
# → {"status":"ok","version":3}
```

### 4.20 设备模型平台同步（`routes_sync.rs`，P1）

设备模型平台（`device-model-platform`）作为型号库 master，rs-iot 只读消费其**命名投影**编译产物。契约见 [消费决策](../decisions/2026-12-22-device-model-platform-sync.md) 与 [实施计划](../designs/2026-12-22-device-model-platform-sync-plan.md)；平台侧权威源为 `device-model-platform` 仓库的 `docs/designs/2026-12-22-platform-architecture.md` §四。

| Method | Path | 鉴权 | Body/Query | 成功响应 |
|---|---|---|---|---|
| POST | `/api/v1/sync/apply` | JWT | bundle（`{"models":[...]}` 或平台完整 envelope；只消费 `models[]`） | `{"applied":[...],"skipped":[...],"conflicts":[]}` |
| POST | `/api/v1/sync/adopt` | JWT | 单个平台模型 JSON（即 bundle `models[]` 元素，含 provenance） | `{"status":"ok","model_id"}` |
| POST | `/api/v1/sync/detach` | JWT | `{"model_id"}` | `{"status":"ok","model_id"}` |
| POST | `/api/v1/sync/retire` | JWT | `{"model_id"}` | `{"status":"ok","model_id"}` |
| GET | `/api/v1/sync/status` | JWT | — | `{"models":[{model_id,source,source_id,source_version,source_revision,projection,synced_at,content_hash,source_url?}]}` |
| GET | `/api/v1/devmodel/catalog` | JWT | `?catalog_url=&catalog_token=&projection=`（projection 可省，缺省取配置 `devmodel_projection`） | **主动拉取-目录**（V2G-G7）：`{projection,schema,items:[{model_code,model_id,revision,vendor,vendor_id,category,category_id,model_no,name,desc,points,synced}]}`；平台不可达 502 `catalog_unreachable`；配置与请求均无投影 → 400 `catalog_invalid`（需 `lua-http`） |
| POST | `/api/v1/devmodel/pull` | JWT | `{"catalog_url?","catalog_token?","projection?","models?","include_retired?"}`（projection 可省，缺省取配置 `devmodel_projection`） | 拉平台 bundle 并 `sync/apply` 落库：`{applied,skipped,conflicts}`；平台不可达 502 `catalog_unreachable`（需 `lua-http`） |

- **hash 口径**：`content_hash = sha256(canonical_json(模型 JSON 去 provenance))`（对象键字典序、数组保序、无空白）。`sync/apply` 与 `sync/adopt` 入口对请求中的**原始模型 JSON** 复核；不基于本地 `DeviceModel` 重序列化重算。
- **apply 判定**（先全量校验，任一冲突整批拒绝、不落盘）：新 id → `applied`；同 id 同 hash → `skipped`；同 id 不同 hash → 409 `immutability_violation`；同 id 本地记录 → 409 `local_collision`；hash / model_id / 结构校验失败 → 400 `validation_failed`。
- **adopt**：仅针对已存在的本地记录（`model_id == source_id@revision`），用平台模型**替换**并挂 provenance；引用设备在新模型下仍须合法（否则 409 `reference_conflict`）；已托管 → 409 `platform_managed`；不存在 → 404。
- **detach / retire**：`detach` 摘掉 provenance、保留 model_id 与内容转本地可编辑；`retire` 仅托管记录，有设备引用 → 409 `referenced`（附 `referenced_by`），无引用删除。
- **只读闸**：`devmodel/set` 带 provenance → 400；`devmodel/update` 请求体带 provenance（本地记录）→ 400、目标为托管记录 → 409 `platform_managed`；`devmodel/delete` 与 `discovery/adopt` 遇托管记录 → 409 `platform_managed`。`devreg/*` 不设闸（设备个体永远本地）。
- **错误体**：`{"error":{"code":"...","message":"...", ...}}`；`code` ∈ `validation_failed` / `not_found` / `immutability_violation` / `local_collision` / `platform_managed` / `not_platform_managed` / `referenced` / `reference_conflict` / `internal_error`。
- **主动拉取（V2G-G7 方案 A）**：网关侧市场页自助选型——`devmodel/catalog` 代理平台 `GET /sync/catalog`（只读投影 + 标本地 `synced`）；`devmodel/pull` 拉平台 `GET /sync/bundle` 交给 `sync/apply`（复用全部校验）。配置 `devmodel_catalog_url`/`devmodel_catalog_token`/`devmodel_projection`（缺省 `rs-iot-edge@3`；请求显式传入优先）；平台被动推送 `sync/apply` 通道**原样保留**，两者不排斥。出站复用 `lua-http` 的 reqwest 栈。

### 市场开箱默认（2027-01-02）

两个市场地址**不再要求显式配置**，缺省即官方只读市场，开箱可用：

| 配置键 | 缺省值 | 说明 |
|---|---|---|
| `lua_package_catalog_url` | `https://luascr.px.metme.top/catalog` | 官方脚本市场；内置官方验签公钥（`OFFICIAL_LUA_CATALOG_VERIFY_KEY`），**不配 `lua_package_catalog_trust` 也能验签** |
| `devmodel_catalog_url` | `https://models.px.metme.top` | 官方设备模型市场 |

- 指向**自建/镜像**：覆盖对应键；脚本市场自建时仍须配 `[[lua_package_catalog_trust]]` 绑定自建公钥（官方目录显式配了 trust 时以用户配置为准，可轮换/收紧 publisher）。
- **禁用市场**（离线盒）：把键设为**严格空串** `""`；此时 `catalog`/`sync`/`pull` 必须显式传 `catalog_url`，否则 `400`。`GET /config` 对禁用市场回 `""`。
- 与 stdlib 的 `lua_stdlib_upstream` 同款「默认官方、可覆盖、可禁用」口径；此前缺省为「未配置 → 400」，用户必须先手配两个地址才能用市场。

### 4.21 插件 app_config schema（`routes_sys::plugins`，V2G-G5）

`GET /api/v1/plugins` 除 `sources`/`sinks` 外下发各插件 `app_config` 字段表，供前端表单化渲染（此前由 `frontend/src/lib/pluginSchemas.ts` 本地镜像维护，存在双侧同步债——审计 C1）。

```json
{
  "sources": ["modbusClient", "..."], "sinks": ["luaNorth"],
  "schema_version": 1,
  "schemas": [
    {"app_code": "modbusClient", "fields": [
      {"key":"kind","label":"传输类型","type":"select","options":["tcp","..."],"default":"tcp","required":true},
      {"key":"period","label":"采集周期(秒)","type":"number","default":3}
    ]}
  ]
}
```

- **字段形状**：`{key,label,type,options?,default?,required?,hint?}`；`type ∈ string|number|bool|select|stringarray`（`string[]` 输入逗号分隔、写入拆数组）。
- **默认值单一事实源**：`default` 引用各插件 config 常量（`DEFAULT_*`），改一处即跟随；后端 `plugin::schema::tests` 对拍锁防漂移。
- **覆盖范围**：仅登记**编入当前编译面**的插件（feature 门控——与 `sources` 同源）。未登记 `app_code` → 前端回退 JSON 文本框（与旧行为一致）。
- **`schema_version`**：形状版本（当前 `1`）。前端遇不识别版本整体回退本地镜像/JSON 文本框（灰度期两套并存）。
- **`capabilities` 能力位（V2B，裁剪构建 404 问题最小改动解）**：`{devmodel_market, lua_package_market, lua_stdlib_sync, history, integrations_actions}`（布尔）——feature 缺席时市场/同步类端点随编译缺席（404），前端按能力位显示「市场不可用」而不是把 404 当空目录。`devmodel_market`/`lua_package_market`/`lua_stdlib_sync`/`integrations_actions` 随 `lua-http`、`history` 随 `history` feature。

### 4.22 外部集成注册表（`routes_integration.rs`，V2B-11 / V2B-12）

控制面外部程序（mole 反代 client / 未来 vnt2 等）的统一注册表；与数据面插件、`InstConfig`、采样管道无关。壳层只认 `Provider` trait（`integration::Provider`）：`GET` 五端点 + `PUT config` / `POST actions/{action}` 委托 provider；未实现写路径的 provider 由 trait 缺省返回 **501 `not_implemented`**（mole 与 vnt2 均已实现写路径）。`[networking].enabled=false`（默认）时**不发任何出站请求、不 spawn**；裁剪构建无 `lua-http`（reqwest）时探针 `unavailable`、mole 动作 501，配置面仍可读写。

| Method | Path | Body/Query | 成功响应 |
|---|---|---|---|
| GET | `/api/v1/integrations` | — | `{integrations:[IntegrationStatus]}` |
| GET | `/api/v1/integrations/{id}` | — | `{manifest, status, config}`（`config` 为**生效配置**并脱敏：`server_token` / `node_token` 替换为 `*_configured` 布尔） |
| PUT | `/api/v1/integrations/{id}/config` | manifest `config_schema` 字段子集 + `server_token` / `node_token`（明文，只写不回显，留空保持原值）+ `clear_server_token` / `clear_node_token: bool` | `{status:"ok", config:<脱敏生效配置>, security}`；未知键 / 字段非法 → 400 `validation_failed`；持久化失败 → 500 `internal_error`；未知 id → 404 |
| POST | `/api/v1/integrations/{id}/actions/{action}` | — | 动作结果 JSON（见下）；未知 id / 动作 → 404 `not_found`；前置不满足 → 409；上游失败 → 502 |
| GET | `/api/v1/integrations/{id}/logs` | `?level=&q=&limit=`（默认 200 / 上限 1000） | `{logs:[LogEntry]}`——按 `integration:<id>` 精确 target 过滤日志环，`q` 大小写不敏感匹配 message |
| GET | `/api/v1/integrations/{id}/view/{panel}` | — | 面板数据；mole `tunnels` → `{tunnels:[{name,domain,state,enabled,node_id,target,mine}],state,client_id,mapping_name,tunnel_name,expected_host_prefix,managed}`；未知面板 404 |

- **IntegrationStatus**：`{id,name,mark,category,description,state,summary,version,latest,runtime_mode,configured,capabilities,probes:[{id,state,summary,version,detail}],security:{all_passed,blocking,items:[{id,label,passed,detail}]},actions,panels,logs_target}`；`state` ∈ `running` / `degraded` / `offline` / `auth_failed` / `not_configured` / `disabled` / `unavailable`；`actions[].available/reason` **按当前配置与运行态动态计算**（前端据此禁用并显示原因）。
- **manifest**（前端设计标准 §6.5.2）：`schema_version / id / name / mark / category / description / runtime{mode,binary,detect} / capabilities / config_schema[{section,fields[{key,label,type,required,default,help,options}]}] / secrets / probes / actions / panels / logs`。
- **配置模型（mole）**：生效配置 = 文件 `[networking]` ⊕ lux `integration_config` 覆盖层（`PUT config` 运行时写入，**进程不重启**；未覆盖字段跟随文件；`GET /{id}` 返回同一生效配置的脱敏视图）。秘密字段 `server_token`（mole server **API** 凭据：JWT 或全局 AccessKey）与 `node_token`（managed client **节点接入**令牌）明文经 `db/secrets` 落库（固定 ref `secret:mole_server_token` / `secret:mole_node_token`），覆盖层 / 响应只出现 ref 或 `*_configured`；留空保持原值，`clear_<field>:true` 或 `<field>:null` 删除（未知 `clear_` 形态如 `clear_enabled` → 400，不写覆盖层）；所有字段校验通过后才落 secret，覆盖层写失败时回滚已写 secret。`runtime_mode` 接受 `delegated` / `managed`（其余 → 400）。`GET /config` 返回**生效配置**（文件 ⊕ 覆盖层）并对两个 token 均脱敏为 `***`（未配置保持 `null`）。**写入后运行态收敛**：生效配置不再满足「受管启用」条件（`enabled=false`、切回 `delegated`、清空必要令牌等）时，立即停止 rs-iot 监督的 client 并清除其 0600 配置；`enabled=false` 或 `auto_start=false` 时同时取消尚在退避的 auto_start 重试。配置改动（如 `client_binary` / `node_token` / `client_rest`）在下次 `enable` / `restart` 时按配置指纹生效。
- **节点 ID 与隧道名（mole server hyphen 路由契约）**：server `gateway.hyphen_routing: true` 把 Host 首段 `<mapping>-<nodeId>` 拆成隧道名 `mapping` 与节点 ID `nodeId`。故 `client_id` 必须是合法 mole 节点 ID（**8 位小写字母数字、首字符字母**），`mapping_name` 为隧道名（小写字母数字，不含 `-` / `.`），对外子域名 = `<mapping>-<nodeId>`（根域名由部署侧决定）。缺省 hwid（`eiot`+8hex，9 位）不满足该规则 → `client_id` 未显式配置时视为未配置。
- **受管进程（T3，`runtime_mode=managed`）**：rs-iot 在 `<lux.data_dir>/netop/moleagent-client.json` 生成 **0600** 的 client 配置（节点令牌只落该文件与子进程内，不进 argv / 日志 / 响应），拉起 `moleagent-client -config <path>` 并监督：退出后 1→30s 指数退避重启（稳定运行 ≥30s 才重置退避），配置指纹（含 `client_binary`）变化时先停旧进程再拉起新配置，stdout/stderr **先脱敏 token 再按 UTF-8 字符边界截断**后落 `integration:mole-reverse-proxy` 日志 target，退出前保留日志收尾窗口。子进程置独立进程组，停机时**整组回收**（包装脚本派生的孙进程一并清理）；正常停止 / 超时 / 异常结束均清除 0600 配置文件。**委托优先**：managed 模式下若探测到外部 client（内置 REST 可达且非本进程拉起），跳过自管拉起并复用外部进程。`restart` 仅在 managed 且由 rs-iot 监督时可用；delegated 或外部 client → 409。受管模式要求 `client_rest` 为 loopback（内置 REST 无鉴权）。`client_server` 的 `ws://` / `wss://` 仅写主机（可带端口）时自动走 mole client 默认 `/ws` 升级路径；显式非根路径则保留完整 URL。
- **auto_start**：生效配置 `enabled && auto_start` 时，rs-iot 启动后在后台自动执行 enable（managed 会拉起并监督 client），失败按 5→60s 退避重试，进程停机即取消；手动 `disable` 或配置关闭时取消重试（含正在进行中的自动 enable 回滚），避免把刚撤销的隧道又建回来；未启用则零行为变化。
- **mole 动作（RPX P1，T1 写路径走 server REST；已按 mole server 源码契约对齐）**：
  - `enable`「启用并建隧道」→ 门禁（功能开 / runtime 合法 / server_url / server_token / **https 或 loopback**；managed 额外要 node_token、合法控制地址、loopback 内置 REST）→ 先解析 server API 凭据 → managed 且未发现外部 client 时拉起 client 并等待节点注册（≤10s）→ 隧道名 = `mapping_name`，按 `(name, node_id)` 查重（同名存在则幂等复用；target/type 不一致 → 409；已存在但 `enabled=false` 则保留既有 `domain`/`para` 等字段重新启用）→ `POST /api/v1/tunnels`（`type=http`、`target`、`node_id`、`enabled:true`）→ 读回；server 返回 `client_synced=false` 时记告警（不使动作失败）。返回 `{name,created,domain,node_id,state,host_prefix,managed}`。
  - `disable`「停用并撤销隧道」→ `DELETE /api/v1/tunnels/{name}?node_id=<nodeId>`（带 node_id 精确限定，避免误删其他节点的同名 mapping）；若 client 由 rs-iot 受管监督则一并停止，外部 / delegated 进程不停。404 时回退读 `GET /api/v1/nodes/persisted`：持久层也无同名隧道 → 幂等成功（`deleted:[]`）；持久层仍有同名隧道（client 离线，server 当前无离线撤销通道；或在线列表与持久层分叉）→ 停止受管 client 后返回 409 `action_rejected`（不谎报已撤销；server 后续支持离线删除时 DELETE 成功即走正常返回）。返回 `{deleted:[...],client_stopped}`。
  - `restart_tunnel`「重启隧道」→ **重放隧道配置**：在线列表缺失时回退读 `GET /api/v1/nodes/persisted`（client 离线），按生效配置 upsert `POST /api/v1/tunnels`（`type=http`、`target`、`node_id`、`enabled:true`，保留既有 `domain`/`listen_port`/`para`/`rate_limit`），由 server 重新持久化、推送 client 并刷新运行态。HTTP 隧道在 mole client 侧不支持 `action=restart`（`handleTunnelAction` 仅实现 vpn-manager/ser2mq/ser2tcp/ser2udp），故不走动作端点；无本机隧道（在线与持久层均无）或既有类型非 http → 409；节点离线且 server 拒绝离线 upsert（404）→ 409 `action_rejected` 可行动提示；`client_synced=false` 时记告警（不使动作失败）。返回 server upsert 响应（`{status,persisted,client_synced,warning,tunnel}`）。
  - `restart`「重启 client」→ 仅 managed 且由 rs-iot 监督时重启受管 client 并等待重新注册；返回 `{node_id,process}`。delegated 或外部 client → 409。
  - `check-update` / `self-update` → 透传 mole client 内置 REST（`/api/check-update`、`/api/self-update`，更新由 client 自己执行；self-update 需前端二次确认）。
  - 错误码：`action_rejected`（409，门禁 / 节点未注册 / 隧道冲突 / 外部进程拒绝重启）、`not_configured`（409，token 未写入）、`internal_error`（500，本机进程 / 文件失败）、`upstream_unreachable` / `upstream_auth_failed` / `upstream_error`（502，`details.upstream_status` 带 server 状态码）。所有动作与配置写入落审计日志（`[audit] integration=… action=… by=<user>`）。
- **mole server API 契约（按 `networking/mole/mole/server` 源码核对）**：响应统一为 `{code,msg,data}`，本模块自动解包 `data`；鉴权同时携带 `Authorization: Bearer <server_token>`（JWT）与 `W-Access-Key: <server_token>`（全局 AccessKey），由 server 自行匹配。节点列表 `GET /api/v1/nodes` → `data.items[]`（仅在线节点；节点 id 字段为 `id`，**无 `client_id`**——本机节点按 `id == client_id` 匹配，兼容 `client_id` / `clientId` 别名）；隧道列表 `GET /api/v1/tunnels` → `data.items[]`（仅在线节点隧道，`node_id` 为所属节点）；持久化节点 `GET /api/v1/nodes/persisted` → `data.items[]`（含离线节点：`id` / `online` / `tunnels[]`，用于离线时回读与动作判定）。server 当前离线节点只开放持久层读：`POST /api/v1/tunnels` 与 `DELETE /api/v1/tunnels/{name}` 仍要求节点在线（nodeMgr），离线返回 404。
- **mole 探针**（RPX P0）：client `GET http://{client_rest}/api/status` + `/api/version`（本机无鉴权，仅回读）；server `GET {server_url}/api/v1/nodes` + `/api/v1/tunnels`（Bearer + W-Access-Key；`server_token` 经 `db/secrets` 解析 `secret:<ref>`）。本机节点不在在线列表（client 离线）时回退读 `GET /api/v1/nodes/persisted`，把该节点持久化隧道并入只读列表（`state:"offline"`、`mine:true`，`/view/tunnels` 面板可见、`disable`/`restart_tunnel` 动作可用性据此计算；该端点失败不阻断主探针）。401/403 → `auth_failed`；双端不可达 → `offline`；单侧失败 → `degraded`；隧道 `mine` 由节点 `client_id` 匹配推断；受管进程异常（退避中 / 已停止）→ `degraded`。**非 https 且非 loopback 的 `server_url` 不出站、不发送凭据**（返回探针错误 / 动作 409）。
- **vnt2 provider（V2B-13，`src/integration/vnt2.rs`，ADR [vnt2 组网编排](../decisions/2026-12-26-vnt2-integration.md)）**：集成注册表第二个 provider——薄委托 `vnt2_web` 本地管理 API（`networking/vnt2/docs/web-api.md`）。配置 `[vnt2]`（enabled 默认 false / `web_addr` 默认 `127.0.0.1:19099` 必须 loopback / `web_token` → `secret:vnt2_web_token` / `instance` 默认 `default.toml` / `probe_secs`）。探针 `version`+`instances`（状态 running/degraded/offline/auth_failed/unavailable）；动作 `start`/`stop`/`restart`/`remove`（`start/stop/restart` 以 JSON body `{file_name}` 透传、`remove` 用 `DELETE /api/instance?file_name=`；envelope `{code:0,msg,data}` 解包，`code=-1` → 502 `upstream_error`，「VNT not running」→ 502 `vnt_not_running`）；面板 `peers`/`routes`/`config`（均带 `?file_name=`；实例非 running → `{"unavailable":...}` 空态而非报错）；**无 check-update/self-update 动作**（vnt2_web 无该接口，ADR D4）。`enabled=false` 时零出网：探针不跑、面板回空态、动作 409 `action_rejected`；配置校验先于写盘（400 零副作用）。日志（V2B-14）：探针顺带拉 `/api/instance/logs` 归一化（`{level,message,time}` → LogEntry）入日志环 `integration:vnt2`，按 `(instance,time,level,message)` 去重（有界 512 键）。`GET /config` 对 `web_token` 脱敏 `***`（未配置保持 null）。动作与配置写入审计同壳层。
- **安全门禁**（`security.items`）：`tls`（https 或 loopback 开发例外）/ `token`（server API 令牌，`secret:<ref>` 未写入视为未过）/ `node_token`（managed 节点令牌，delegated 视为通过）/ `weak_token`（字面 token 过短或命中公开弱值名单）/ `client_id`（合法 mole 节点 ID）/ `runtime`（delegated 或 managed）；`blocking=true`——`enable` / `restart` 强制全部前置，`actions[].available` 同步反映。
- **关闭态零出网**：`[networking].enabled=false` 时探针不跑、`check-update`/`self-update`/`restart_tunnel`/`enable` 等动作 409 `action_rejected`；唯一例外是 `disable`（撤销暴露面的清理动作，允许在关闭态执行）。
- **`sysstatus.netop`**：按**生效配置**（文件 ⊕ 覆盖层，一次进程内 HGET）给配置态摘要 `{enabled,configured,state,runtime_mode,client_id,mapping_name,target}`——热路径不做网络探测，实时探针走 `/integrations/{id}`。

## 5. 数据模型（`src/types.rs`）

```
InstConfig {
  inst_id: String,          // 实例 ID（rtdata key 组成部分）
  inst_name: String,        // 显示名
  app_code: String,         // 插件注册名：dataSim/opcuaClient/modbusClient/s7Client/eipClient/luaClient/luaNorth/sidecarClient
  app_type: "south"|"north",
  auto_start: bool,         // 启动时自动拉起
  app_config: <任意 JSON>,   // 插件自解析（period/endpoint/...）
  devices: [DeviceBinding], // M-2：绑定全局设备（点表来自设备模型，不在实例配置）
  host_kind: "builtin"|"external"  // 缺省 builtin
}
DeviceBinding { devid, bind:{slave_id?…} }          // 引用 devreg（M-2，旧 DeviceSpec/ChildSpec 已退役）
DeviceModel  { model_id, name?, vendor?, model_no?, category?, protocol?, desc?, params:[..], param_specs?:{param→{desc?,default?}}, tags:[TagTemplate], provenance?, comm_profiles?, business_fields? }  // lux `devmodels`；provenance=平台托管只读；name/protocol/param_specs 为 V2B-1 可选元数据
TagTemplate  { name, data_type, desc?, unit?, addr?(参数化), rw:"r"|"rw", props:TagProps, semantic? }         // addr 语法 {name} 占位 + +N 偏移
DeviceEntry  { devid, model, params:{..}, overrides:{tag→TagOverride}, desc? }                      // lux `devreg`
TagOverride  { history?, deadband?(双层), desc?, unit? }  // 三态：缺省=继承模板（deadband null=显式关）
TagProps     { history:bool=false, deadband?:f64, desc?, unit?, owner_inst:Sys }  // 模板默认（effective = 模板 ∪ 覆盖）
Discovery    { devid, tag, first_ts, last_ts, count, sample_value }               // lux `discoveries`（M-4 发现队列）
CtlMessage   { instance:InstId, devid, cmd, data:<JSON 文本> }
```

- `app_code` 一经发布**锁定不改**（持久化在 lux `instances`，改名破坏已部署实例）
- 各插件 `app_config` 与模型 `addr` 的协议语义见各插件文档（CLAUDE.md「验证规则」段）
- **元数据唯一来源**：设备/标签元数据只能出自 devmodels+devreg（决策 2026-08-25）；实例只绑定设备，采集实现不得自行创建真实设备与标签

## 6. 已知限制与完备性

当前 API 定位为**单管理员调试/运维**（对标 Lite_IOT）。要支撑「管理员 + 多用户前端系统」尚有缺口（无授权层、无用户自服务、无批量/分页、命令无回执、无 `/healthz`、错误格式不统一等；历史查询已由 §4.18 提供 raw+downsample 单 series 面，多 series 批量/分页仍缺），详见 API 完备性评估（`api-completeness-assessment.md`，已归档，git 历史 66945dd 可溯）。**可观测性已具备**：`/metrics`（Prometheus）+ `/api/v1/inst/stats`（per-instance JSON）+ `/api/v1/inst/trace`（报文 trace）+ `/api/v1/logs/recent`（日志快照）+ `/api/v1/alarms`（告警清单，§4.12）+ `/api/v1/events`（SSE 实时事件流，§4.13）六端点覆盖指标/诊断/日志/告警/实时推送。

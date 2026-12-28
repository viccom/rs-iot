# rs-iot 架构详解（模块职责 / 存储布局 / 环境依赖）

> **状态**：活文档（随模块结构演进；改动 `src/` 顶层模块或 lux 表布局时同步本文）
>
> 本文是 `AGENTS.md`「项目地图」的展开版。AGENTS.md 保留数据流图与扩展点（高频速查），
> 本文承载模块职责明细、lux Hash 布局、环境依赖细节。
> 分层与依赖方向的**审查结论**见 §四（2026-10-27 架构审查）。

## 一、数据流与双总线（速览）

```
── 数据上行 ─────────────────────────────────────────────────────────
N × Source(dataSim/selfMonitor/sidecar/modbus/opcua/s7/eip/luaClient/luaTransform) ─► hub(mpsc 512)
  ─► pipeline dispatcher(按 devid FNV-1a 分片) ─► N worker(Processor + 攒批 50ms)
  ─► rtdata 内存 lux runtime（Memory + Ephemeral，不落盘）rtdata:<devid>
  读出口：GET /api/v1/rtdatas · SSE /rtdatas/subscribe(ksub 缺省) · luaNorth 北向(pull) · luaClient ctx:get_value/get_device

── 控制下行（CtlRegistry，多源写入口 → 实例 cmd_rx）───────────────────
MQTT <hwid>/command ─┐
POST /api/v1/command/send ─┼─► CtlRegistry.try_send(64) ─► 实例 Source::run 的 cmd_rx ─► handle_write
未来北向 UA Server/DA/Modbus slave/104 ─┘
管理面：REST :8790 (axum + JWT) ─► InstanceManager（动态启停）/ send_ctl
```

**关键不变量**：rtdata 内存 runtime 的 `rtdata:*` 是南北向唯一交汇点（single source of truth；与持久配置库分离，进程重启后清空、采集恢复后重建）；单 Source 启停不影响管道；
写命令必经 CtlRegistry（channel 满丢弃，不阻塞数据面）。

## 二、模块职责（`src/`，按数据流顺序）

**模块职责**（`src/`，按数据流顺序）：

| 模块 | 职责 |
|---|---|
| `lib.rs` | 库入口。`run_app_with_shutdown` 编排全链路：配置 lux 启动 → rtdata 内存 lux 启动 → identity bootstrap（并清理旧配置库遗留 `rtdata:*`）→ hub/InstanceManager/默认 luaNorth 北向实例(mqtt-pub-default，T8 迁移)/pipeline/axum 全部挂到 `CancellationToken`；关闭序为先关 rtdata（不 SAVE）再 SAVE+关闭配置 lux |
| `main.rs` | CLI 入口（run / install / uninstall / service 子命令），clap 解析 |
| `config.rs` | `AppConfig`：toml 加载，缺失字段走 Default（api_port 8790 / lux 6390 / mqtt 5s / rtdata max_memory_mb 512） |
| `error.rs` | `RsIotError`（thiserror + `#[non_exhaustive]`）+ `TResult<T>` 别名 |
| `types.rs` | 数据模型 + newtype ID（见编码约定）；另承载**跨层共享载荷**（`InstState`/`LogEntry`——事件总线生产方与消费方同用，定义在任一方都会造成模块环，判据见 §四） |
| `host.rs` | `HostContext`（配置 `lux` client + `rtdata_lux` 内存 client + hwid + shutdown + `CtlRegistry` 命令路由表 + `BridgeRegistry` 外部连接分发 + `archive_counters()` 历史计数窄快照），注入每个插件 task；字段按"插件面 / manager 专用 / sidecar 专用"分组（见 struct 文档） |
| `model/` | **设备模型注册表域（物模型，M-1 起；决策 2026-08-25 元数据唯一来源）**：`types.rs`（DeviceModel/TagTemplate/DeviceEntry/TagOverride 三态覆盖/DeviceBinding + serde；平台可选 `provenance`/`comm_profiles`/`business_fields`/`semantic`）、`addr.rs`（参数化地址 resolve 纯函数：`{name}` 占位符 + `+N` 整数偏移）、`effective.rs`（模板默认∪覆盖合并 + 顶层 unit/desc 垫底）、`validate.rs`（结构自校验 + 引用完整性：模型存在/params 齐/覆盖 tag∈模型 + provenance/semantic/平台数组字段校验）、`store.rs`（lux `devmodels`/`devreg` CRUD + 删除引用守卫 + update 引用预检 + `set_models_batch` 批量写 + 平台托管只读闸 + **进程内注册表写锁串行化读-判-写**）、`sync.rs`（**P1 平台同步：原始 JSON canonical hash 复核 + apply 只增不改 + adopt 替换式收编 + detach/retire/status**）、`migrate.rs`（旧内联点表一次性迁移）、`cache.rs`（effective 物化缓存，写路径刷新）、`expand.rs`（装配期绑定展开，M-2）、`discovery.rs`（**发现引擎 M-4：pipeline 出口未建模标签→`discoveries` 队列（effective O(1) 比对 + once-set 热路径 + per-entry 60s 节流聚合 + LRU 5000 摊还逐出 + glob_match）+ clear/sweep/adopt 对账）——REST 面 `routes_model.rs`/`routes_devreg.rs`（**过渡路径 `/api/v1/devreg*`，M-2 接管 `/api/v1/devices` 系；含 P2 `devreg/retarget` 批量改绑/升级（幂等 skipped）**）+ `routes_sync.rs`（`/api/v1/sync/*` 五端点）+ `routes_discovery.rs`（队列/清除/adopt 一键建模）+ `routes_tag.rs`（**M-4 改造：effective 视图 + devreg.overrides 三态写入 + legacy-export**；旧 `db/tag_registry.rs` tags CRUD 已随 tags 表退役删除）+ `POST /api/v1/migrate/inline-devices` |
| `plugin/` | `traits.rs`（Source/Sink/Processor 契约；Source 出口 `tx` 为 `SampleSender`，`sample_sender.rs` D-OWN-1 归属登记包装）、`registry.rs`（inventory 静态注册）、`instance.rs`（生命周期管理 + `send_ctl` 写命令投递 + **M3 supervisor：task 异常退出标 Failed + 告警**）、`builtin/` 内置插件目录——**每个子目录一个插件，注册名以各模块 `Source/Sink::name()` 为准，清单不在本文维护**（看 `ls src/plugin/builtin/` 或根 README 特性节）。本文只记两条架构事实：**北向 Sink 唯一**（`lua_north`，MQTT 兼容迁移的默认实例），其余内置插件全是南向 Source；**外部进程经 `sidecar_client` bridge 接入**，与内置同构进 hub（lux 永不对外暴露）。各协议 feature 门见 decisions/2026-08-26 与 decisions/2026-08-07-feature-gating-protocols.md；另 `src/ticker.rs`（采集 ticker jitter helper：FNV-1a 确定性相位错峰，`pipeline::route` 复用同算法 pub(crate)） |
| `pipeline.rs` | dispatcher（hub 唯一消费者，按 devid FNV-1a 分片）+ N worker（各持 `rtdata_lux` client 独立 session Mutex，攒批 50ms → `db::rtdata::write_batch` B 形态 HSET 多对；discovery 仍写配置 `lux`；worker panic 由 dispatcher join 检测补 gauge + 计死亡；退出 best-effort flush + cancel 级联 + join） |
| `rtdata_watch.rs` | RtdataWatchService：ksubscribe("rtdata:*") 消费 + per-devid 单调版本表 + epoch 重同步 + Lagged 退避 + supervise 自愈——`/rtdatas/subscribe` ksub 读源底座（`[rtdata].sub_impl` ksub/poll 双读源；2026-12-19 从 `api/` 移出为顶层常驻服务） |
| `history/` | 历史时序存储写/读路径（旁路，Chronix 引擎）：**写**——`rows.rs` fan_out 白名单过滤（effective() L3）/有界 channel（满即丢+计数）/N writer 8MiB 栈 + deadband/批内去重/lane 防混型；`chronix.rs` 资源边界映射 + `insert_batch`（PerBatch）+ partial insert 记账，第 6 字段列 `v_quality`（QLY：仅非 Good 写，紧凑串 `good`/`uncertain`/`bad[:reason]`）；**读**——`mod.rs` HistoryReader trait 族（无条件编译）+ `chronix.rs` ChronixReader raw/downsample/last_value（schema 动态列、SQL 转义、`time_bucket` origin=query start；三条读路径均排除 `v_quality` 并回读质量），REST 面 `src/api/routes_history.rs`（`GET /api/v1/history`，点可选 `quality`、stats `last_quality`，见 docs/reference/rest-api.md §4.18）；**治理**——`rows.rs` 写错误五型分桶（WriteErrorKind，Σkind==errors）+ 死区评估计数、`mod.rs` HistoryTelemetry trait（11 字段 `HistoryEngineStats`）+ `chronix.rs` impl、`lib.rs` 8MiB 专线 init（陷阱 4）；三层开关 L1 feature `history` 默认 off / L2 `[history].enabled` / L3 `TagProps.history`，见 `docs/designs/2026-12-03-history-chronix-migration-design.md`、`docs/designs/2026-12-26-quality-flag-design.md` |
| `transform/` | `passthrough`（恒定使用）/ `rhai`（feature `transform`，**已出 default、冻结 deprecated** Q7：不接线不投入，pipeline 恒 Passthrough，数据加工走 luaTransform） |
| `db/` | `build_lux_config` / `shutdown_lux`（配置 runtime，先 SAVE）、`build_rtdata_lux_config` / `shutdown_rtdata_lux`（rtdata 内存 runtime，不 SAVE）、启动时旧 `rtdata:*` 清理（`rtdata::purge_all`）、`identity::bootstrap`（幂等建 admin）、`rtdata::write_batch`（B 形态：聚合 devid → 逐 devid HSET 多对，per-devid 容错单 devid 失败不丢整批；`write` 单 Sample test-only 兼容入口；`purge_all`/`delete_device`）、`dbsize_total`（两库键数合计）、`ext_token::issue/verify/revoke`（外部插件 token，hmac_sha256） |
| `api/` | axum 路由 + JWT 中间件（auth.rs）+ 各 routes_*.rs （**核心不内嵌前端**，2026-12-28 决策；管理台 v2 由 `crates/rsiot-gateway` 编译期嵌入 `frontend-v2/dist` 提供，v1 归档 `frontend-v1/`，见 `docs/ops/frontend-v2-cutover.md`）；`routes_history.rs` 历史读端点（§4.18）、`routes_rtdata_subscribe.rs` 订阅薄路由（ksub 读源经顶层 `rtdata_watch.rs`）、`routes_metrics/`（render.rs+mod.rs）Phase 3 治理 family——archived_tags/series/内存水位/死区评估与削减率/写错误五桶分型（spawn_blocking 采 telemetry，仅引擎 ok 输出，§4.10） |
| `service/` | Windows Service（`windows-service` dispatch）/ systemd unit 生成 |
| `hwid.rs` | `eiot` 前缀 + sha256(CPU brand + ARCH) 取 8 位，每机稳定 |

## 三、存储与运行环境

**双 lux runtime 布局**：
- **配置 runtime**（`Tiered + EverySecond/250ms`，`cfg.lux.data_dir`，RESP 6390）：持久化配置与元数据——`users` / `passwords`(bcrypt) / `groups` / `instances` / `devices` / `children` / `accesskey` / `ext_tokens`(外部插件 token: field=instId, value=JSON{token_hash,created_at}) / `devmodels`（设备模型：field=model_id，value=DeviceModel JSON{params, tags[参数化地址+模板默认 props]，可选 provenance/comm_profiles/business_fields/semantic——provenance 存在即平台托管只读}，M-1/P1） / `devreg`（全局设备注册表：field=devid，value=DeviceEntry JSON{model 引用, params, overrides 三态覆盖}；删除级联解绑实例引用+dev2inst+rtdata） / `discoveries`（发现队列：field=tag_key，value=Discovery JSON{devid,tag,first_ts,last_ts,count,sample_value}；M-4 发现引擎出口——pipeline flush 未建模标签 + lua/sidecar 校验闸拒收点登记（D-M4；effective O(1) 比对 + 60s 节流聚合 + LRU 5000 + seen_modeled 随 effective 快照修剪），人工 adopt 一键建模，见 `src/model/discovery.rs`） / `tags`（**已退役 M-4**：Phase 1a 运行时属性卡被 devreg.overrides 吸收（D-M3）；遗留数据经 `GET /api/v1/tags/legacy-export` 只读导出过渡一个版本，见 designs/2026-08-25-device-model-registry-plan.md）/ `alarms`（活跃告警：field=key，value=`{level,source,message,ts,count,first_ts}`）+ `alarm_acks`（确认态独立表：field=key，value=`{by,ts}`；ALM-T1——独立表避开 fire 的 RMW 覆盖竞态，clear 级联删）/ `stat:<inst>` / `luakv:<inst>`。
- **rtdata runtime**（`Memory + Ephemeral`，无 RESP/HTTP、无 WAL/快照、不落盘）：`rtdata:<devId>`（field=`<devid>.<tag>`，value=`[ts, localTime, value]` 或质量四元组 `[ts, localTime, value, [quality, reason?]]` JSON，最新值缓存；QLY——非 Good 质量带第 4 位，质量与第 1 位 ts 同源，坏质量不删值走 RMW 保留旧值）。**有界内存**：`[rtdata].max_memory_mb` 默认 512 MiB（1..=1_048_576），映射 lux `NoEviction`——超限拒绝写入并保留已有最新值，不静默淘汰设备数据。重启清空；删除设备/实例与 `POST /api/v1/purge scope=rtdata` 同步清理；`RtdataWatchService` 的 `ksubscribe("rtdata:*")` 绑定此 runtime。

**环境依赖**：
- `lux = { path = "../lux" }` — 需 lux 源码在 rs-iot **同级目录**（任何机器/盘符均可；clone `https://github.com/lux-db/lux.git` 到同级 + 按 `docs/ops/lux-upstream-sync-strategy.md` §四恢复全部本地补丁（该表为唯一权威源），或直接从私人 fork `https://git.metme.top/viccom/lux.git` 拉取含补丁的 main；CI 经 GitHub 私有镜像 `viccom/lux` 检出，见该文档 §九.5）。修改 lux 会直接影响本项目的编译与行为（EmbeddedClient 无 Debug、`ServerConfig` 无 Builder 等特性已被本项目代码 `expect` 依赖）。
- **lux 写路径错误检测**：`EmbeddedClient::execute` 返回**原始 RESP 字节**，命令级失败（参数错误 / WRONGTYPE / NoEviction `-OOM`）仍是 `Ok(Bytes)`（首字节 `-`）——裸 `execute` + `.is_err()`/`?` 会把写失败误记为成功（曾导致 rtdata OOM 写入被当成功、API 谎报 200）。**约束**：不取返回值的写命令统一走 `db::execute_write`（RESP 错误转 `Err(RsIotError::Lux(LuxError::Command(_)))`）；需要返回值的读写用 `execute_value`（自带 `EmbeddedValue::Error → Err`）；禁止新增裸 `execute` 写调用点。回归测试 `db::tests::resp_error_extracts_command_level_errors`、`db::rtdata::batch_tests::execute_write_surfaces_resp_command_error`。
- **配置 lux durability 显式选 `EverySecond`**（`src/db/mod.rs` `build_lux_config`，`sync_interval=250ms`）：不依赖 lux 0.37.1 起改为 `AlwaysSync` 的库默认值（rtdata 此前与配置同库时，按设备逐条 HSET 会被 `AlwaysSync` 放大成 ~500 fsync/s、掉到 ~5 万点/秒；现已拆到独立内存 runtime）。`EverySecond` 仍先写 WAL 再 apply、后台每 250ms fsync：进程 kill -9 可由 OS 页缓存 WAL 回放，仅整机断电最多丢一个同步窗口（≤250ms）。250ms 在隔离实测中吞吐与 1s 档持平（~1.4–1.5M 点/秒），但最大单轮耗时从 1322ms 降到 700ms。回归测试 `db::tests::build_lux_config_uses_every_second_durability`；bench 示例的 `build_cfg` 同步该策略。
- **rtdata 与持久配置解耦**（`src/db/mod.rs` `build_rtdata_lux_config` / `shutdown_rtdata_lux`）：lux durability 是 runtime 级全局策略，同库无法只让 rtdata 不持久化；独立 `Memory + Ephemeral` runtime（`enable_resp=false` / `http_port=0` / `save_interval=0` / 加密状态路径置空）去掉 WAL 与快照。实测 WAL 放大 66.67 字节/点、磁盘 ~90–97 MB/s 对应 ~1.4–1.5M 点/秒，而 `Memory + Ephemeral` 隔离写路径（4 并发 client）~4.40M 点/秒（tiered 对照 ~1.67M）。落地后 `bench_pipeline_e2e`（100 devid×250 点、4 worker、10s）：ksub 默认档 mean **2,785,031** 点/秒（min 1,795,500 / max 3,966,750），poll 档 mean **3,025,562** 点/秒（max 4,751,500），`write_fail=0`；对比改造前同 bench poll（mean 1,722,344）约 1.76x。**写入/通知上限（P1-2/P1-3）**：`write_batch` 流式按点数（16,384）/字节（4 MiB）切块发 HSET，避免整批点对同时物化；`publish_rtdata_notify` 按点数（1,024）/字节（128 KiB）把一批聚合结果拆成多个有界 `Rtdata` 事件（不丢点，EventBus ring 单槽体积有界）。**重启语义**：rtdata 清空、采集恢复后自动填充；配置/模型/实例持久保留。**陷阱**：lux `SAVE` 在 Ephemeral 下仍会写 `lux.dat`，rtdata handle 只能走 `shutdown_rtdata_lux`（不 SAVE）。旧版留在配置库的 `rtdata:*` 启动时一次清理。回归测试 `db::tests::build_rtdata_lux_config_is_ephemeral_memory_without_listeners`、`tests/rtdata_isolation_e2e.rs`。
- `chronix = { path = "../chronix-fork/crates/chronix", version = "=0.11.0", default-features = false, features = ["sql"], optional = true }` — 历史时序存储同为**同级目录** path 依赖（本地 fork，尚无 GitHub 远端）；仅 feature `history` 引入——`--features history` 缺它**不编译**；默认/裁剪构建（feature off）**不需要**该目录。
- **lux 上游同步**：rs-iot 非 lux 维护方（无 PR 权限），以"克隆官方源 + 本地小补丁"跟随上游；同步流程、rebase 冲突决策、风险点与应急恢复见 `docs/ops/lux-upstream-sync-strategy.md`。
- `D:\Go_Codes\Lite_IOT` — 对标参考实现，新功能常按"Lite_IOT 的 X 模块"定位。
- 端口：配置 lux RESP 6390（避开本机 redis 6379；rtdata 内存 runtime 无监听端口）、REST 8790、MQTT 公共 broker broker.emqx.io:1883（开发验证用）。
- 日志：`tracing` + `tracing-subscriber` + `tracing-appender`（tokio-rs 官方）。终端输出始终开启；**`[log].dir` 默认 `./logs`（开箱即落盘，M3）**，daily 轮转 `rs-iot.log.YYYY-MM-DD` + **保留期清理**（`max_days` 默认 7 按天删旧 / `max_size_mb` 默认 0 不限，>0 按总大小删最旧；cleanup task 启动跑一次 + 每 1h，跳过当天活动日志）。**退出 flush**（`init_tracing` 返回 `WorkerGuard`，main/service 持有到退出 drop；service `process::exit` 前显式 drop）。级别优先 `RUST_LOG`，缺省 `[log].level`（默认 info）；显式 `dir=""` 关闭文件层。opcua/modbus 采集/连接/读写均有 `[opcuaClient]`/`[modbusClient]` 前缀日志。

### 3.1 插件级容量实测（2026-12-18，release `0560eb0`）

**口径**：真实 `dataSim` / `luaClient` 插件（`period=1s`）经完整生产链路
（Source → hub 512 → dispatcher → 8 worker → rtdata 内存 runtime），非 bench 直推。
隔离实例（历史/MQTT 关闭、`sub_impl=ksub`、8 worker），16 核 / 31 GiB；每轮预热
10–15s、测量 30s（扩展档 45s）。指标取 `/metrics` 差分（`samples_out`=Source 出口、
`pipeline_processed`=已写 rtdata；**两族计数单位都是 Sample 条数，换算点/秒须乘每
Sample 点数**），负载取进程 CPU/RSS 与 `/proc/loadavg`。**可复现工装**：
`scripts/capacity-bench/`（`just bench-capacity-smoke` / `just bench-capacity`，
场景矩阵、口径、踩坑清单与逐轮 `result.json` 见其 README）。

| 场景（设备×点位） | 供给点/秒 | 入库点/秒（min/median/max） | CPU 均值/峰 | RSS 峰值 | hub 峰值 | 单拍耗时 | 值变化 |
|---|---:|---:|---:|---:|---:|---:|---:|
| dataSim 1000×100 | 100,000 | 98,968（98,136/99,042/99,990） | 0.29/0.37 核 | 2.0 GiB | 0/512 | 74 ms | 90/100 |
| dataSim 100×1000 | 100,000 | 99,075（98,273/99,201/99,992） | 0.30/0.35 核 | 2.0 GiB | 0/512 | 18 ms | 1000/1000 |
| dataSim 100×10000 | 1,000,000 | 992,513（854,455/991,381/1,119,778） | 3.40/3.92 核 | 4.6 GiB | 0/512 | 226 ms | 10000/10000 |
| lua 1000×100 | 100,000 | 99,006（98,438/99,032/99,834） | 1.43/1.52 核 | 2.0 GiB | 0/512 | 97 ms | 100/100 |
| lua 100×1000 | 100,000 | 102,165（24,777/99,209/195,310） | 1.50/1.72 核 | 2.2 GiB | 0/512 | 214 ms | 1000/1000 |
| dataSim 2×(100×10000) | 2,000,000 | 1,039,105（722,577/1,019,983/1,429,855） | 4.43/5.76 核 | 6.3 GiB | 507/512 | 1865 ms | 8565/10000 |
| dataSim 4×(100×10000) | 4,000,000 | 1,075,342（510,135/1,109,936/1,878,216） | 6.37/8.14 核 | 8.9 GiB | 0/512 | 4780 ms | 0/10000 |

**结论**：
- **磁盘已不是瓶颈**：rtdata 与配置完全隔离后，配置库 `lux.dat` 全程约 2 MiB；4M+ 实时点走 `Memory + Ephemeral`，零 WAL/快照。供给超过容量时 CPU 峰 8.1 核（16 核未打满）、load 8.2，瓶颈在 pipeline→rtdata 写入段（每设备每拍一次 `HSET` 多对，单命令 10k 对偏重），不是持久化。
- **dataSim 横向扩展天花板 ≈ 1.0–1.1M 点/秒**：单实例 100×10000 稳态约 99.3 万点/秒；再加实例（2x/4x，供给 2M/4M）hub 饱和到 507–511/512，稳态仍停在约 104–108 万点/秒——超容量供给只堆积背压，不增吞吐。
- **Lua 100k 档余量充足**：1000×100 与 100×1000 均稳定约 1 轮/秒、CPU 1.4–1.5 核；同为 100k 总量，点位向单设备集中（100×1000）单拍耗时从 97ms 升到 214ms（校验闸与逐点 `string.format` 的单设备复杂度随点数上升）。
- **ksub watcher 在高事件率下持续 Lagged**：1000 设备单拍 1000 次 HSET 突发即可打满 lux `CHANNEL_CAPACITY=64` 广播通道，触发 epoch 全量重同步（正确性由重同步兜底，日志告警可达数百条/分钟）。**已修复**（lux 补丁 `ksubscribe_with_capacity` + watcher 4096 容量订阅与批量排空消费，详见 §3.2），修复后同场景 0 次 Lagged。

**复测方法**：隔离实例起 `rs-iot --config bench.toml`（`api_port`/`lux.port` 独立、`[history] enabled=false`、`[mqtt] host=""`、`[rtdata] sub_impl="ksub"`），脚本化工装建模/建例/采样：`devmodel/set` + `devreg/set`（大量设备建议直接 RESP 批量 HSET 后重启，避免 `set_device` 每次全量刷新 effective 缓存的 O(N²) 开销）、`inst/set` + `startinst`，预热后按秒采样 `/metrics` 差分与 `/proc/<pid>/stat`。

> 2026-12-18 工装化收口：上述手工步骤已由 `scripts/capacity-bench/bench.py` 固化
> （自动起停隔离实例、批量建模、按秒采样、REST 读回校验）；其中「RESP 批量 HSET 后
> **重启**」改为「再调一次 `devreg/set` 触发 effective reload」——免重启且等效。
> 两条新踩坑已写入工装 README：rtdata 是独立内存 runtime **无 RESP 口**，验证走
> `GET /api/v1/rtdatas`；`luaClient` 必填 `app_config.endpoint`（压测用占位端点）。

### 3.1.1 修复后复测（2026-12-18，release `56cefcc`：rtdata 分块 + RESP 错误检测）

同机同口径（隔离实例、`period=1s`、预热 15s + 采样 30s），用 `scripts/capacity-bench`
实跑（下表含首轮手工复测与工装复验，均 `write_fail=0`、`dropped=0`、
`worker_deaths=0`、`hub` 稳态 0、日志 **0 次 Lagged**）：

| 场景（设备×点位） | 供给点/秒 | 入库点/秒（mean / min / max） | CPU 均值/峰 | RSS 峰值 | vs §3.1 基线 |
|---|---:|---:|---:|---:|---|
| dataSim 1000×100 | 100,000 | 100,020 / 100,000 / 100,100 | 0.34/0.38 核 | 2.7 GiB | 98,968（噪声内） |
| dataSim 100×10000 | 1,000,000 | 1,002,000 / 1,000,000 / 1,010,000 | 3.42/3.80 核 | 2.94 GiB | 992,513（噪声内） |
| dataSim 100×10000（工装复验） | 1,000,000 | 1,031,000 / 540,000 / 1,690,000 | 3.43/4.15 核 | 2.81 GiB | 一致；逐秒抖动见注 |
| lua 1000×100 | 100,000 | 103,353 / 94,700 / 150,000 | 1.35/1.42 核 | 3.0 GiB | 99,006（噪声内） |
| lua 100×1000 | 100,000 | 100,200 / 100,000 / 101,000 | 1.52/1.64 核 | 3.1 GiB | 102,165（噪声内） |
| lua 500×1000 | 500,000 | 429,967 / 285,000 / 512,000 | 3.13/3.51 核 | 3.4 GiB | 428,259（一致） |
| lua 1000×1000 | 1,000,000 | 434,733 / 106,000 / 768,000 | 3.10/4.11 核 | 3.7 GiB | 448,908（噪声内） |

**结论**：
- **无性能回退**：七档吞吐相对 §3.1/§3.2 基线差异在 **-3.2% ~ +4.4%**，均在采样/调度
  抖动内；dataSim 单实例仍稳态约 1.0M 点/秒，Lua 单 VM 天花板仍约 43–45 万点/秒。
- **P1-2 内存收益的实测信号**：dataSim 100×10000 的 RSS 峰值 **2.94 GiB**（基线同档
  4.6 GiB，**-36%**），与"流式分块写入、峰值只与单块成正比"方向一致。注意是**单次
  对比、非同机 A/B 交替**，归因未验证。
- 逐秒 min/max 的宽幅抖动（如 54 万~169 万）来自 1s 采样窗口与 `period=1s` 拍边界的
  相位不对齐，稳态均值仍是每拍满载；基线同现象（如 lua 100×1000 min 24,777 /
  max 195,310）。**判读只看 mean/median**。
- 本轮未复测 dataSim 2×/4× 与 lua 4 实例横向扩展档，其"超容量供给不增吞吐"
  （约 104–108 万点/秒）与"Lua 近线性扩展"（约 99.5 万点/秒）结论沿用 §3.1/§3.2。

### 3.2 Lua 容量边界与横向扩展（2026-12-18，同机同口径）

单 `luaClient` 实例一个 Lua VM，`collect()` 串行执行（每设备每点：因果链运算 +
`string.format` 构造 tag + 返回 table → 宿主逐设备校验闸 → 组 Sample 推 hub）。
固定 `period=1s`、每点每轮变化，供给超过单 VM 上限时轮速下降（周期漂移），吞吐封顶：

| 场景（设备×点位） | 供给点/秒 | 入库点/秒 | 实际轮速（目标 1/s） | CPU 均值/峰 | RSS 峰值 | 单拍耗时 |
|---|---:|---:|---:|---:|---:|---:|
| lua 1000×100 | 100,000 | 99,006 | 0.99 | 1.43/1.52 核 | 2.0 GiB | 97 ms |
| lua 100×1000 | 100,000 | 102,165 | 1.02 | 1.50/1.72 核 | 2.2 GiB | 214 ms |
| lua 500×1000 | 500,000 | **428,259** | 0.86 | 3.18/3.44 核 | 3.2 GiB | 1076 ms |
| lua 1000×1000 | 1,000,000 | **448,908** | 0.45 | 3.32/4.22 核 | 4.1 GiB | 2168 ms |
| lua 250×2000 | 500,000 | 285,662 | 0.57 | 2.93/3.68 核 | 5.0 GiB | 1711 ms |
| lua 500×2000 | 1,000,000 | 284,620 | 0.28 | 2.94/3.69 核 | 6.1 GiB | 3585 ms |
| lua 100×5000 | 500,000 | 123,785 | 0.26 | 2.37/3.88 核 | 6.5 GiB | 3788 ms |
| **lua 4 实例 ×（250×1000）** | **1,000,000** | **995,345** | **0.99 / 实例** | 9.0（进程合计） | 6.7 GiB | 596–707 ms |

**结论**：
- **单 VM 吞吐天花板 ≈ 45 万点/秒**（1000 点/设备形态）。50 万点/秒供给（500×1000）只能跑到 0.86 轮/秒 ≈ 43 万点/秒——**单实例达不到稳定 50 万**；100 万供给时吞吐不再增长（44.9 万），只是轮速掉到 0.45。
- **点位形态影响显著**：同为 50 万供给，500×1000 跑 43 万点/秒，250×2000 只剩 28.6 万，100×5000 只剩 12.4 万——单设备点数越多，`string.format` 构造 tag 的字符串开销与校验闸的 O(tags²) 扫描占比越大。**设备数多、单设备点数少（≤1000）是 Lua 仿真的高效形态**。
- **横向扩展近线性**：4 个独立 `luaClient` 实例（各 250×1000，独立 VM/独立设备集）合计 **99.5 万点/秒、每实例 0.99 轮/秒**，4 VM 并行各占约 1 核（进程合计 9 核含 8 pipeline worker）。**要达到 50 万–100 万点/秒的 Lua 仿真，按 25 万点/实例切分多个实例即可**；单实例多 VM（一个实例内并行 collect）是后续优化方向，当前未实现。
- 全部轮次 `write_fail=0`、`dropped_samples=0`、`gate_rejected=0`、watcher Lagged=0。

**与 simulator-v2 的差异说明**：simulator-v2 的 99 万点/秒是「仿真内核 + Lua 因果模型」一体化设计（每设备一个轻量 VM、批量 set_value 直写共享内存、无逐设备 REST 校验闸），而 rs-iot 的 luaClient 是「采集器」定位——脚本返回值要过模型校验闸、组 Sample、经 hub/pipeline 入库，路径更长。两者口径不同（simulator-v2 测的是仿真产生速率，rs-iot 测的是采集→入库端到端），**不应直接对比**；rs-iot 的 45 万/实例是含入库的端到端数字。

### 3.3 rtdataWatch 订阅滞后修复（2026-12-18）

**根因**：lux 的 ksubscribe 广播通道容量是硬编码 `CHANNEL_CAPACITY=64`（`lux/src/pubsub.rs`）。`rtdata:*` 的 key 事件频率 = 每拍 HSET 的设备数（1000 设备 → 单拍 1000 个事件突发），而 watcher 消费循环一次调度只处理一条，64 深通道在一轮调度内即被打满 → `Lagged` → epoch+1 全量重同步 → 全部 SSE 连接 `Dirty::Full` 全量重读。退避闸门（Task 15）只降低重铺频率，不消除 Lagged 本身；修复前单次压测会话（多档累计）实测 455 次 Lagged，告警刷屏且 SSE 持续全量重读。

**修复**（两层，均在 2026-12-18 落地）：
- **lux 本地补丁**：`Broker::ksubscribe_with_capacity(pattern, cap)` + `EmbeddedClient::ksubscribe_with_capacity`（原 `ksubscribe` 保持 64 缺省不变，零行为变化；容量只在**新建**通道时生效，已有通道复用其缓冲）。
- **rs-iot watcher**：`RtdataWatchService::watch_loop` 改用容量 4096 订阅（可吸收约 4000 设备/拍的突发），且消费循环改**批量排空**——一次 `recv` 醒来后 `try_recv` 循环取干积压再逐条 `mark`（每条一次锁内版本 +1，无 await），把"每事件一次调度"变成"每批一次调度"。批内再遇 Lagged 走原退避/重铺路径（正确性不变）。

**验证**：同机同口径复测——lua 1000×100（修复前同一会话累计 455 次 Lagged）与 dataSim 100×10000（修复前高频 Lagged）两档均 **0 次 Lagged、0 次重同步**，吞吐不变（Lua 99,006 → 98,997 点/秒，噪声内）。单测 `ksubscribe_with_capacity_sizes_new_pattern_channel` / `ksubscribe_with_capacity_keeps_existing_channel_buffer` 锚定 lux 侧行为；`rtdata_watch` 13 单测 + subscribe/watch/isolation e2e 全绿。

## 四、分层与依赖方向（2026-11-01 实测；机械门禁 `just layers`）

> **2026-10-27 版本曾断言"依赖矩阵严格单向、无环、无反向依赖"——实测不成立**：
> 按 `crate::X` 类型引用建图（排除注释与 `#[cfg(test)] mod` 段），生产段是一个
> 10 模块强连通分量（config/db/error/event_bus/history/host/io_trace/log_ringbuffer/
> model/plugin）。根因是三条**类型级回边**——共享载荷类型定义在消费方模块，
> 当时只核了函数调用，漏了类型引用。三条回边已于 2026-11-01 切掉，并把"无环"
> 从文档承诺变成机械门禁（`scripts/check_layers.py`，`just check` 内置）。

**实测分层**（切断回边后的最长路径；`just layers` 可复现）：

| 层 | 模块 |
|---|---|
| L0 | error, hwid, process_metrics, run, service, ticker, types |
| L1 | config, event_bus, log_cleanup |
| L2 | db, io_trace, log_ringbuffer |
| L3 | history |
| L4 | host, model |
| L5 | plugin |
| L6 | api, lib, pipeline, transform |

与直觉的差异（读代码时按实测层理解，别按旧版文档）：`host` **不是**底层——
`HostContext` 持有 `HistoryHandle`/`EventBus`/`TraceRegistry`，是能力门面，必然在
history 之上；`pipeline` 与 `api` 同为顶层编排者；`model` 在 db/history 之上。
（2026-12-19 死代码审查订正：`model` 对 `history` 的唯一引用
`cache::reload → history::on_effective_reloaded → reconcile_cardinality` 是 D7 后的
空链，已删除——`model` 现在只依赖 `db`。）

**三条已切回边**（判据：纯数据 + 无逻辑 + 无本 crate 依赖 → 上移 `types.rs`）：

| 回边 | 原位置 | 现位置 | 兼容 |
|---|---|---|---|
| `error -> model` | `model::validate::ModelError` | `error::ModelError` | `validate` 保留 `pub use` |
| `event_bus -> plugin` | `plugin::instance::InstState` | `types::InstState` | `instance` 保留 `pub use` |
| `event_bus -> log_ringbuffer` | `log_ringbuffer::LogEntry` | `types::LogEntry` | `log_ringbuffer` 保留 `pub use` |

新增跨层载荷时照此判据：纯数据、无逻辑、无本 crate 依赖 → `types.rs`；否则由消费方
定义 DTO、生产方转换（宁可多一次转换，不要再造回边）。

**门禁规则**（`scripts/check_layers.py`）：
1. 生产段模块图无环：任一强连通分量 > 1 即失败，打印环上的互相引用边与首处 file:line；
2. 禁止越层引用：`api` 只经 `plugin::lua_core::manage` 触达 Lua 引擎（不得引用
   loader/stdlib/stdlib_sync/reload 内部）；`plugin` 不得依赖 `history`（历史三计数
   走 `HostContext::archive_counters` 窄快照）；`history`/`db`/`model`/`plugin`
   不得反向依赖 `api`。

**已确认的良好实践**：
- **双总线降维**：N 协议 × M 出口 的 N×M 耦合收敛为 N+M；
- **channel 背压全显式**：hub 512（send 背压）/ CtlRegistry 64（try_send 满丢+计数）/ event broadcast 256（Lagged 自弃）/ history 有界（满即丢+计数）；
- **大文件带大测试**：`writer.rs`/`contract.rs`/`modbus_client` 约一半行数是内联测试，生产段 unwrap/expect 全库仅 26 处；
- **依赖倒置用在刀刃上**：插件边界（Source/Sink/Processor）、history 读/遥测（`HistoryReader`/`HistoryTelemetry` trait 无条件编译，Chronix 类型不出 `history/chronix.rs`）、Lua 管理面（`lua_core::manage` 是 api 唯一入口）、启动钩子（`plugin::bootstrap` inventory：selfMonitor 模型预注册 / 默认 luaNorth / bridge acceptor 由插件自注册，`lib.rs` 不再点名内置插件内部，P2-4）；
- **配置按值传递**：插件层只引用 `AppConfig`/`LuxConfig`/`MqttConfig` 三个类型，无全局配置读取。

已知技术债（P2，按改进价值排序）：
1. **api 层仍承担部分领域逻辑**：Lua 脚本资产存储（`routes_lua.rs` 版本化写入/
   回滚/路径白名单仍在 handler 侧）；`users`/`groups` 已于 2026-12-19 收拢到
   `db::users`/`db::groups`（`instances` 于 P2-2 收拢 `db::instances`），
   `RtdataWatchService` 已移出 `api/` 为顶层 `rtdata_watch.rs`，api 只留订阅薄路由；
2. **客户端 run 循环骨架复制粘贴**（opcua/s7/eip/modbus 等 13 个协议插件各 ~100 行同构）——
   `client_driver` 仍未抽；stat 键名漂移已于 P2-3 统一为 `reconnect_count`（`stat_tracker` 单测扫源码守卫）；
3. **`effective` 快照经 OnceLock 被 pipeline 热路径/history/discovery/api 四方隐式扇入**——
   不在 HostContext/AppState 里，模块图不可见（门禁也看不见：它是全局函数调用，不是 `crate::X` 引用）；
   P2-1 已把批量写路径收成 `store::set_devices`（整批一次 reload，消除万点级 O(n²)），全局快照本身未动；
4. **`HostContext`(10 字段) 与 `AppState`(16 字段) 双上下文重复装配** 4 个共享字段
   （lux/rtdata_lux/hwid/metrics/trace_registry + 同一 EventBus）——改造成本受 107 处测试构造点约束，
   需先抽 `HostContext::for_test` 再收窄；
5. **`db/` 三层混居**（基础设施 / 存储原语 / 领域服务，见 `src/db/mod.rs` 头注）；
   `db/dev_registry.rs` 命名错位（管 `dev2inst` 归属表而非 `devreg` 设备注册表）。

**进程级单例（`OnceLock`）登记**（编码约定：新增须在此登记并说明测试间是否需复位；
存量 5 处——`model/cache`、`model/discovery`、`history/engine`、`db/secrets`、
`process_metrics`——见 AGENTS.md「进程级单例」条目，本表自 2026-12-26 起登记新增项）：

| 单例 | 用途 | 测试间复位 |
|---|---|---|
| `integration::providers()`（`PROVIDERS`） | 内置集成 provider 注册表（不可变 `&'static dyn Provider` 列表，V2B-11） | 不需要（纯静态，无运行态） |
| `integration::mole::MoleProvider::manifest()`（`MANIFEST`） | mole 反代集成清单（不可变，V2B-12） | 不需要（纯静态） |
| `integration::vnt2::Vnt2Provider::manifest()`（`MANIFEST`） | vnt2 组网集成清单（不可变，V2B-13） | 不需要（纯静态） |
| `netop::managed`（`MANAGER`） | mole client 受管子进程监督单例（T3：进程句柄、退避状态、配置指纹；仅 `lua-http` 构建） | 需要（集成测试以 `managed::shutdown_all()` 复位运行态；纯静态无状态时不涉及） |
| `netop::lifecycle`（`AUTO_START_CANCEL`） | auto_start 退避重试的取消信号（手动 `disable` / 关闭配置时取消；仅 `lua-http` 构建） | 不需要（单进程单次启动；重复调用会覆盖槽位） |
| `netop::mutation_guard()`（`LOCK`） | 集成写路径（`PUT config` / `actions` / `auto_start`）进程内串行锁（覆盖层 RMW 与动作不交错） | 不需要（纯锁无运行态） |

> 完整优化评估（含 9 项议题的实施顺序、成本与"不建议做"清单）见
> [2026-10-27-architecture-optimization-review.md](designs/2026-10-27-architecture-optimization-review.md)；
> 分层耦合专项（三条回边证据链、HostContext 字段使用分布、Lua 管理面）见
> [2026-11-01-layering-coupling-review.md](designs/2026-11-01-layering-coupling-review.md)。

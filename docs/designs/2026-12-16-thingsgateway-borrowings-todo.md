# ThingsGateway 借鉴项评估与 rs-iot TODO

> **状态**：implemented（T1.1–T1.5 与 T2.1–T2.5 均已落地；v2 后置项见各表）
> **日期**：2026-12-16
> **实施**：2026-12-16：T1.1–T1.5 采集组配置/按组到期调度/per-group 指标（按 D1–D5 推荐默认值）；T2.1 共享比较器，T2.2 Modbus/OPC UA/EIP 回读 + S7/MELSEC 收敛，T2.3 FINS/DLMS 回读 + 协议语义说明，T2.4 WriteAcl 门禁 + 迁移兼容，T2.5 回读指标（失败/超时分类/耗时进 `/inst/stats` 的 `extra`）
> **代码**：`src/plugin/collect_group.rs`、`src/plugin/write_verify.rs`、`src/model/expand.rs`、`src/model/migrate.rs`、`src/api/routes_inst.rs`、`src/api/routes_metrics/render.rs`、`src/plugin/builtin/modbus_client/mod.rs`、`src/plugin/builtin/opcua_client/mod.rs`、`src/plugin/builtin/eip_client/mod.rs`、`src/plugin/builtin/s7_client/mod.rs`、`src/plugin/builtin/melsec_client/mod.rs`、`src/plugin/builtin/fins_client/mod.rs`、`src/plugin/builtin/dlms_client/mod.rs`、`src/plugin/builtin/iec104_client/mod.rs`、`src/plugin/builtin/iec101_client/mod.rs`、`src/plugin/builtin/ethercat_client/plan.rs`、`frontend/src/lib/pluginSchemas.ts`、`frontend/src/components/monitor/InstanceForm.vue`
> **测试**：`src/plugin/collect_group.rs`（调度/解析/校验单测）、`src/api/routes_metrics/render.rs`（per-group family 渲染单测）、`src/plugin/write_verify.rs`（8 单测，含 `VerifyMetrics`）、`src/model/expand.rs`（WriteAcl 单测）、`src/model/migrate.rs`（迁移 rw 单测）、`frontend/src/lib/collectGroups.test.ts`（组指标展示行单测）、`tests/modbus_write_verify_e2e.rs`（5 e2e，含回读指标 extra 断言）、`tests/collect_group_e2e.rs`（多组不同周期）、`tests/metrics_e2e.rs`（per-group family HTTP）、`tests/opcua_subscription_e2e.rs`、`tests/eip_client_e2e.rs`、`tests/s7_e2e.rs`、`tests/melsec_client_sim_e2e.rs`、`tests/fins_client_sim_e2e.rs`、`tests/dlms_client_sim_e2e.rs`、`tests/iec104_client_sim_e2e.rs`、`tests/iec101_client_sim_e2e.rs`
> **遗留**：无（v2 后置：region 级 group、per-tag `RpcWriteCheck`、`write_verify` 指标进 `/metrics`）

## 1. 结论

两项都值得借鉴，但都不是“把 ThingsGateway 的实现直接搬过来”的改造：

- **TODO-1（按设备打包 + 按包独立调度）**：rs-iot 的 Modbus/S7/EIP 已经做到“按设备打包、按轮询序列批量读”，缺的是**按包/组的独立到期时间**和统一配置/指标语义。它不与 `Source`/`inventory`/`InstanceManager`/hub 契约硬冲突，但必须保持**单实例单会话串行 I/O**；不能把一个实例拆成多个并发读写同一 PLC 连接的 task。冲突等级：**中**。
- **TODO-2（写入后回读校验，对标 `RpcWriteCheck`）**：rs-iot 已有写回执链路（F-2）和 S7/MELSEC 的 `verify_write` 先例，核心不需要改 `CtlRegistry`；真正的冲突在**写权限模型**：模型里的 `TagRw` 目前对内置插件不生效，且迁移设备默认 `rw=r`，直接开始强制 `TagRw` 会把历史可写点变成只读。冲突等级：**低-中**（回读本身低，`TagRw` 落地需要兼容方案）。
- 不建议照抄 ThingsGateway 的精确 `Equals` 比较。浮点、位写、PLC 回写、工程量缩放都需要类型化容差和位掩码；否则现场会出现“写成功但回读不一致”的大量误报。

## 2. 现状基线

### 2.1 采集实例、采集组与打包

- rs-iot 当前的“采集组”实际就是 `InstConfig`：一个实例绑定多台 `DeviceBinding`（`src/types.rs:294`），`app_config` 只有一个 `period`，每个插件在 `Source::run`（`src/plugin/traits.rs:25`）里自建一个 ticker。
- `DeviceBinding.bind` 是 `BTreeMap<String, String>`，目前前端只编辑 `slave_id`（`frontend/src/components/monitor/InstanceForm.vue`）。它已经是“实例级、设备级协议参数”的既有扩展面，适合承载 group/interval，而不必先动物模型。
- **按设备打包已存在**：
  - Modbus：`SlavePlan` 按设备/slave 聚合，`merge_regions` 合并寄存器区间，`build_poll_order` 生成一轮轮询序列（`src/plugin/builtin/modbus_client/mod.rs:148`、`:162`、`:217`）。
  - S7：`DevPoints` 按设备分 batch/singles，`max_items_per_request` 按协商 PDU 分片（`src/plugin/builtin/s7_client/mod.rs:430`）。
  - EIP：`Targets.batch` 按设备收集，`collect_batch` 按字节预算分块（`src/plugin/builtin/eip_client/mod.rs:319`）。
  - OPC UA 订阅：跨 devid 扁平进**一个** subscription，共用一个 publishing interval；per-item sampling interval 只是服务端提示（`src/plugin/builtin/opcua_client/subscription.rs:206`、`:223`、`:345`）。
- **按包独立调度不存在**：Modbus/S7/EIP/OPC UA 轮询都是“一个实例一个 `period`，一个 tick 内顺序处理所有设备/区间”。例如 Modbus 的 `period`/ticker 在 `src/plugin/builtin/modbus_client/mod.rs:573`、`:577`，S7 在 `src/plugin/builtin/s7_client/mod.rs:1530`，EIP 在 `src/plugin/builtin/eip_client/mod.rs:1226`。
- `StatTracker` 目前把“一次采集轮询”记为一个 `tick_ok`/`tick_fail`（`src/plugin/stat_tracker.rs:77`、`:90`）。改成按包调度后，这个指标语义会变化。

### 2.2 写命令链

现状已经具备一条完整的写回执链：

`POST /api/v1/command/send` → `CtlMessage` → `CtlRegistry::send`（`src/host.rs:133`）→ 实例 `cmd_rx` → 插件 `handle_write` → `CtlRegistry::finish_write`（`src/host.rs:111`）。REST 在 12s 窗口内等待结果（`src/api/routes_command.rs:30`），返回 200/422/504；未声明回执能力的实例保持“投递即 200”。

各插件写能力（T2.3 实施后）：

| 插件 | 写后回读 | 现状 |
|---|---|---|
| S7 | **有**，`verify_write` 缺省 true | `src/plugin/builtin/s7_client/mod.rs:1948`；写成功后再按同地址读回比对，浮点相对误差 1e-6 |
| MELSEC | **有**，`verify_write` 缺省 true | `src/plugin/builtin/melsec_client/mod.rs:47`、`:772`；`write_verify_fail_count` 进 stat |
| Modbus | **有**（T2.2，`verify_write` 缺省 false） | 写成功后按同 func/addr/type 读回并比较（`src/plugin/builtin/modbus_client/mod.rs`）；`tests/modbus_write_verify_e2e.rs` 覆盖一致/不一致/超时/关闭 |
| OPC UA | **有**（T2.2，`verify_write` 缺省 false） | 写成功后按同 NodeId/index_range 读回并比较（`src/plugin/builtin/opcua_client/mod.rs`）；e2e 见 `tests/opcua_subscription_e2e.rs` |
| EIP | **有**（T2.2，`verify_write` 缺省 false） | 写成功后按同 CIP 路径读回并比较（`src/plugin/builtin/eip_client/mod.rs`）；e2e 见 `tests/eip_client_e2e.rs`；位写/BOOL 数组元素仍是库内读-改-写 |
| FINS | **有**（T2.3，`verify_write` 缺省 false） | 写成功后按同 area/word/bit 读回并比较（`src/plugin/builtin/fins_client/mod.rs`）；e2e 见 `tests/fins_client_sim_e2e.rs` |
| DLMS | **有**（T2.3，`verify_write` 缺省 false） | 写成功后按同 OBIS 属性读回并比较（`src/plugin/builtin/dlms_client/mod.rs`）；e2e 见 `tests/dlms_client_sim_e2e.rs` |
| IEC104 | 协议级确认，不是回读 | 等待对端 `ActCon` 后才算成功；不额外读监视方向 |
| IEC101 | 不主动回读 | 设计已明确：101 的读回依赖 GI/自发，不能假定对端立即上送（见 `docs/designs/2026-12-14-iec101-pmu-southbound-plugins-plan.md`） |
| EtherCAT | 无显式回读 | SDO 写入经总线请求-应答后即回执（`src/plugin/builtin/ethercat_client/client.rs` 的 `forward_write`）；PDO 写依赖下一周期刷新，不应承诺立即回读 |
| selfMonitor | 无回读，语义不同 | 软设备写入内存后经下一上报周期回显；写通路自检语义见 `docs/designs/2026-08-21-self-monitor-device-plan.md`，不适用设备回读 |
| luaClient | 脚本自定 | `on_write` 由 Lua 脚本实现（`src/plugin/builtin/lua_client/mod.rs:349`）；是否回读取决于脚本，核心不强制也不应伪造 |
| PMU | 不支持写 | 测量流协议，写命令一律拒（`src/plugin/builtin/pmu_client/mod.rs:536`） |

因此 TODO-2 不是“从零实现”，而是把 S7/MELSEC 的插件级 `verify_write` 提升为跨插件的一致语义，并明确各协议的例外。

**T2.5 回读指标**：`VerifyMetrics`（`src/plugin/write_verify.rs`）由各插件写路径记录、`run()` 在处理完写命令后写入 `/inst/stats` 的 `extra`：

- `write_verify_fail_count`：回读校验失败累计（不一致 / 读回失败 / 超时）；
- `write_verify_timeout_count`：其中读回超时的累计（超时分类）；
- `write_verify_duration_ms`：最近一次回读耗时（毫秒，含成功与失败）。

仅当实例开启 `verify_write` 且实际发生回读时写入；`extra` 目前不进 `/metrics`（是否提升为 Prometheus family 按埋点规范单独立项）。

**适用范围收敛**：跨插件统一的 `verify_write` 只对**“变量型、写后可读回”的协议**成立——Modbus、OPC UA、S7、EIP、MELSEC、FINS、DLMS。IEC104/IEC101 是命令-确认型，EtherCAT 的 PDO 是周期刷新型，selfMonitor 是软设备，luaClient 是脚本自定，PMU 无写路径。**不要给这些协议硬套同一个布尔开关**；它们“写入已生效”各有独立判据。

### 2.3 `TagRw` 现状（T2.4 后）

- 模型侧有 `TagTemplate.rw`（`src/model/types.rs:62`、`:75`），默认 `R`（只读）。
- T2.4 新增 `model::expand::WriteAcl` 与 `expand_with_acl`：绑定展开时从 `model.tags[].rw` 构建 `devid → tag → rw` 表，不改 `DeviceSpec`/`ChildSpec` 线格式（sidecar v2 与既有测试零扰动）。协议插件装配期把 `rw` 带入各自 `WriteIndex`，写入口在 `resolve_tag`/`resolve_addr` 对显式 `rw=r` 返回错误；未登记的合成点表/旧原始地址按兼容策略放行。
- 迁移路径（`src/model/migrate.rs`）不再统一写 `R`，而是按旧行为生成可写默认：Modbus `holding`/`coil` → `Rw`，`input`/`discrete` → `R`；其他地址类/纯软 → `Rw`，避免历史迁移设备升级后突然只读。
- 发现引擎 adopt 仍按最小权限写 `R`（`src/api/routes_discovery.rs:113`），由用户人工改成 `rw=rw` 后才可写。
- 例外（已写入各插件模块头）：selfMonitor 为代码内显式白名单（watchdog/note/report_period）；luaClient 由脚本 `on_write` 自行决定；sidecar 由 ConfigPush 下发 `tags[].rw`、外部插件执行；PMU 无写路径；IEC104/IEC101 以 `ActCon` 为业务确认、不走统一回读。

## 3. TODO-1：采集组 + 按包独立调度

### 3.1 目标语义

建议把“采集组”定义为：

- 一个实例下可有多个 group；每个 group 有 `group_id`、设备集合、`interval_ms`（或秒）。
- 默认 group = 实例 `app_config.period`，保证既有配置零迁移。
- 优先级：group 配置 > 设备级配置 > 实例 `period`。
- group 的“包”先按协议插件的自然读单元定义：Modbus 为 `Region`，S7 为 batch/singles，EIP 为 batch chunk，OPC UA 轮询为按设备的 read chunk；不要强行在核心层抽象一个跨协议的二进制包。
- 同一 group 内仍按协议现有顺序/轮询策略执行；不同 group 只影响**到期时间**，不表示并行 I/O。

### 3.2 冲突矩阵

| 面 | 冲突判断 | 说明 |
|---|---|---|
| `Source` trait | **无硬冲突** | `run` 内可以持有多个 due timer；不需要给每个 group 一个 `Source` 实例，也不需要改 `inventory` 注册 |
| `InstanceManager` | **无硬冲突** | 启停仍按实例；改 group 配置仍需 `inst/set` + 重启实例，符合现有“修改后需重启生效”约定 |
| hub / `SampleSender` | **无冲突** | 仍按 devid 发 `Sample`；group 只影响采集时刻，不改变上行总线 |
| 指标 | **有语义冲突** | `tick_ok/tick_fail` 目前是“一轮采集”。按 group 后需新增 per-group 指标，或把 tick 重定义为“一个到期包”；`/inst/stats`、`/metrics` 和既有测试都要同步 |
| 串行/半双工协议 | **强约束** | Modbus RTU、IEC101、DLMS 等共享一条会话；group 不能并行，必须用**单 I/O worker + 到期队列**，否则会出现请求/响应串扰 |
| OPC UA 订阅 | **部分冲突** | 一个 subscription 只有一个 publishing interval；per-item sampling interval 可设，但不能保证客户端精确按 group 回调。订阅模式只能做“尽力而为”，精确 group 调度只适用于轮询模式 |
| luaClient / luaTransform / sidecar | **不可强制** | 调度权在 Lua 脚本或外部进程；核心可以下发配置，但不能保证它们按 group 执行。需要能力声明或文档明确“仅内置轮询插件保证” |
| 配置面 | **需要新增** | 当前只有 `InstConfig.app_config.period` 与 `DeviceBinding.bind.slave_id`；没有 group/interval 字段 |
| 前端 / REST | **需要新增** | `pluginSchemas.ts` 每个插件只有一个 `period` 输入；`InstanceForm.vue` 只编辑 `slave_id`，需要 group/interval 编辑面或 JSON 兜底 |

### 3.3 推荐落地顺序

| ID | TODO | 验收 |
|---|---|---|
| T1.1 | 定 group 配置面：优先 `DeviceBinding.bind` 的 `collect_group`/`interval_ms`（字符串，解析期校验）；v1 先做设备级 group，region 级 group 后置（**已完成**） | 既有 `slave_id`/`period` 配置零迁移；sidecar v3 原样下发 `bind` |
| T1.2 | Modbus 试点：把 `poll_order` 改成按 group due-time 的单一 I/O 调度器；保留 `poll_strategy` 作为组内顺序；写命令优先于读包（**已完成**） | 多设备不同 interval 的 e2e；RTU 串行无请求串扰；stop 3s 内退出 |
| T1.3 | S7/EIP 接入同一语义：按设备/组切 batch，仍在单会话内串行（**已完成**） | 不同 group 的采集频率可观测；既有单 period 测试不变 |
| T1.4 | OPC UA 轮询按 group 定时；订阅模式只支持 per-item sampling interval，文档标注“非精确 group”（**已完成**） | 轮询 e2e + 订阅回归 |
| T1.5 | 指标与前端：新增 per-group 计数/最后耗时；`InstanceForm` 支持 group/interval（**已完成**） | `/inst/stats` 与 `/metrics` 有稳定字段；前端可编辑 |

**T1.x 实施状态（2026-12-16，按 D1–D5 推荐默认值）**：

- T1.1：`src/plugin/collect_group.rs` 提供 `resolve_groups` / `validate_bindings` / `GroupScheduler`；`bind.collect_group`（缺省 `default`，≤64 字符）与 `bind.interval_ms`（10ms–24h，同组冲突拒绝）；`routes_inst::set` 对内置轮询插件保存期校验（**2026-12-27 起无条件校验所有实例**——原先按 `GROUPED_APP_CODES` 白名单只校验当时 6 个插件，扩展后漏登记会静默失效，改为无条件 + 删白名单，见 `routes_inst.rs` 注释）；sidecar 协议文档登记保留键。
- T1.2：Modbus 改成单 task 按组到期队列（`GroupScheduler`），组内仍按 `poll_strategy` 排 `group_polls`；`select!` 加 `biased`（写命令优先于组到期读包）；连接失败用冷却截止代替阻塞 sleep（不挡其它组/写命令）。
- T1.3：S7 每组过滤 `DevPoints`、EIP 每组预分流 `Targets`；仍在单会话内串行。
- T1.4：OPC UA 轮询模式按组到期调度；订阅模式保留实例级 ticker 心跳/看门狗，不是精确 group（订阅只有一个 publishing interval）。
- T1.5：`GroupScheduler::sync_extra` 写 stat `extra.collect_groups`（`interval_ms`/`tick_count`/`fail_count`/`last_duration_ms`）；`/metrics` 新增 `rs_iot_instance_group_{tick_total,fail_total,last_duration_ms,interval_ms}`（带 `group` 标签，`tests/metrics_e2e.rs` 经真实 HTTP 路由验证）；实例级 `tick/fail` 保留为各组汇总；`InstanceForm.vue` 增加 `collect_group`/`interval_ms` 编辑框与保存前校验；`Collectors.vue` 运行详情展示 per-group 表格（组/周期/成功/失败/最近耗时，`frontend/src/lib/collectGroups.ts` + 单测），保存采集组变更后提示重启。

**明确不做**：不在 v1 把 interval 放进 `TagProps`。`expand` 当前刻意不把 props 传给插件，`TagProps` 又被历史/发现/effective 多路消费；把采集周期塞进去会同时改模型、effective、sidecar 和六个插件，超出“先记录”的范围。设备级 group 不够用时再单独立项。

## 4. TODO-2：写后回读校验（对标 `RpcWriteCheck`）

### 4.1 目标语义

- 写入成功后，按**同一设备/同一地址/同一类型**从设备读回，再与写入值比较；比较通过才 `finish_write(Ok)`。
- 比较必须类型化：
  - 整数/布尔/字符串/raw：精确比较；
  - 浮点：相对误差（S7 已有 1e-6）或可配置绝对/相对容差；
  - 位写：只比较目标位，不比较整寄存器（Modbus holding bit、S7 bool、EIP 位路径）；
  - 多寄存器/多字写：按写入 span 解码后逐点比较。
- 回读源必须是**设备**，不能读 lux `rtdata`：rtdata 是 pipeline 的最终值，存在攒批 50ms 和旧值窗口，不能证明设备已接受写入。
- 回读失败/超时与写入失败分开归类：写入已发出但回读不一致 → 422；回读超时 → 422 或 504，但错误文本必须说明“写入已发出、结果未知”。

### 4.2 冲突矩阵

| 面 | 冲突判断 | 说明 |
|---|---|---|
| `CtlRegistry` / `WriteAcks` | **兼容** | `handle_write` 已返回 `Result`，回读只是在 `Ok(())` 之前多做一次设备读；`finish_write` 接口不变 |
| REST 12s 窗口 | **需要预算** | 写 + 回读必须落在 12s 内；慢速 RTU/多寄存器写可能不够，需要 per-request timeout 或调整窗口 |
| 插件 trait | **兼容** | 回读是插件私有逻辑，不需要给 `Source` 增加新方法；但建议抽一个共享的类型化比较 helper，避免 S7/MELSEC/Modbus/OPC UA 各写一份 |
| 采集/写入并发 | **强约束** | 当前 `handle_write` 与采集 tick 共用 `&mut session`；如果 TODO-1 改成多 timer，回读必须走同一个 I/O arbiter，不能和采集读并发 |
| `TagRw` | **已处理（T2.4）** | 原缺口是内置插件不检查 `rw` 且迁移默认 `R`；T2.4 已用 `WriteAcl` + 迁移兼容关闭：协议插件写索引带 `rw`，`rw=r` 拒绝，迁移设备默认 `Rw`；selfMonitor/lua/sidecar 例外已文档化 |
| sidecar | **能力下放** | ConfigPush 已带 `rw`；外部插件可实现回读，但 rs-iot 核心无法强制。文档写清“外部插件自行实现，核心只保证回执语义” |
| 协议差异 | **需要逐协议声明** | Modbus/OPC UA/EIP/FINS/DLMS 可读回；S7/MELSEC 已有；IEC104 用 `ActCon`，IEC101 不主动回读。不能用一个 `verify_write=true` 覆盖所有协议 |
| 每条命令的 override | **建议后置** | 给 `CtlMessage` 加 `verify` 会波及 REST、MQTT、bridge 协议和所有插件；v1 先做实例/设备级配置 |

### 4.3 推荐落地顺序

| ID | TODO | 验收 |
|---|---|---|
| T2.1 | 抽共享的 `write verify` 纯函数：类型化比较、浮点容差、位掩码、raw/string 精确（**已完成**） | 单测覆盖 int/float/bool/bit/string/raw；无设备 I/O |
| T2.2 | Modbus/OPC UA/EIP 接入回读；S7/MELSEC 改用同一 helper（保留各自默认 true）（**已完成**） | 写成功 + 回读一致；人为写错值/断连/超时 → 422/504；既有 S7/MELSEC 测试不回归 |
| T2.3 | FINS/DLMS 接入；IEC104 明确 `ActCon` 即业务确认，可选监视方向回读；IEC101 明确不主动回读；EtherCAT/selfMonitor/luaClient/PMU 明确不走统一回读（**已完成**） | 各协议 e2e 断言“对端真的生效”或“协议确认语义” |
| T2.4 | `TagRw` 兼容：把 `rw` 带入插件写索引；迁移设备先按协议地址/点位类型生成可写默认，或提供一次性迁移；不得让历史 `rw=R` 静默锁死（**已完成**） | 新建 `rw=rw` 可写；`rw=r` 拒写；迁移设备写入回归 |
| T2.5 | 指标：`write_verify_fail_count`、`write_verify_timeout_count`、`write_verify_duration_ms`（**已完成**） | `/inst/stats` 的 `extra` 可见（现状 `extra` 不进 `/metrics`；是否提升为 Prometheus family 需按埋点规范单独立项） |

**默认值建议**：S7/MELSEC 保持 `verify_write=true`（兼容现状）；Modbus/OPC UA/EIP/FINS/DLMS 先按实例级 `verify_write=false` 落地，验证稳定后再评估是否默认开启。真正的 per-tag `RpcWriteCheck` 作为 T2.4/T2.5 的后续增强，不要求 v1 一次到位。

**实施状态（2026-12-16）**：T2.1–T2.5 与 T1.1–T1.5 均已实施（T1.x 按 D1–D5 推荐默认值）。

**回读失败的处理纪律**：回读不一致时设备可能已处于“部分写入”状态（多寄存器写部分生效、或 PLC 程序改写了值）。回执必须是 `Err` 且文本带“写入已发出、读回不一致、期望值/实际值”；**不得自动回滚**——工业现场自动回滚可能引发二次事故，是否补偿由上层业务决定。

## 5. 两项的交互

两项最终都会改同一个插件的 I/O 循环，必须一起设计边界：

- 推荐每个实例一个 `IoSession` + 一个到期队列：采集包和写命令都是事件；写命令优先；回读是写命令的子步骤。
- 不要为每个 group 建一个独立 task 直接拿 `&mut session`。Rust 借用会阻止编译，但更危险的是绕过借用检查后出现 RTU/TCP 请求-响应串扰。
- 如果 v1 不做多 group，只在单 tick 内按 due-time 跳过未到期包，也能获得大部分收益；这比“每组一个 task”简单，且与现有 `select!`/`stop` 语义兼容。
- `AsyncReadWriteLock`（ThingsGateway）的“写优先/占空比”思想可以借鉴，但 rs-iot 当前单 task `select!` 已经天然串行；是否引入显式锁由 T1.2 的调度器形态决定，不要为了对标而增加一层锁。

## 6. 需要先裁决的问题

| ID | 问题 | 推荐默认（2026-12-16 已采用） |
|---|---|---|
| D1 | group 配置放哪里 | v1 放 `DeviceBinding.bind`（`collect_group`/`interval_ms`），不动模型；v2 再评估 region/tag 级 |
| D2 | group 粒度 | v1 设备级；region 级只在 Modbus 试点通过后做 |
| D3 | 回读默认值/容差 | S7/MELSEC 保持 true；其他插件先 false；浮点默认相对 1e-6，可配 |
| D4 | `TagRw` 何时硬门禁 | 先迁移/补齐 `rw`，再启用；不得直接打开导致历史设备只读 |
| D5 | tick 指标 | 新增 per-group 指标，保留实例级 tick 作为兼容汇总 |

## 7. 证据与验证状态

- **已验证（v1 源码评估）**：`Source` 单实例单 task、Modbus/S7/EIP 按设备打包、单 period ticker、F-2 写回执、S7/MELSEC `verify_write`、`TagRw` 在 `expand` 中被丢弃、迁移默认 `R`、sidecar ConfigPush 带 `rw`。证据见本文各节 file:line。
- **已验证（2026-12-16 实施后）**：
  - 后端单测：`cargo test -j 2 --lib`（默认 features）→ 775 passed / 9 ignored；协议 feature 集（`lua,modbus,opcua,s7,eip,melsec,fins,dlms`）→ 911 passed / 5 ignored。
  - 端到端：`tests/collect_group_e2e.rs`（Modbus fast 200ms / slow 1000ms 两组频率差 + `extra.collect_groups`）、`tests/opcua_subscription_e2e.rs`（订阅 2 例 + 轮询分组 1 例，需 `opcua-e2e` feature）、`tests/metrics_e2e.rs` 3（含 per-group family HTTP 断言）、`tests/modbus_write_verify_e2e.rs` 5、`tests/modbus_multi_slave_e2e.rs` 5、`tests/s7_e2e.rs` 4、`tests/eip_client_e2e.rs` 2、`tests/melsec_client_sim_e2e.rs` 8、`tests/fins_client_sim_e2e.rs` 10、`tests/dlms_client_sim_e2e.rs` 6、`tests/e2e_modbus_full_e2e.rs` 3（1 ignored）、`tests/lua_modbus_e2e.rs` 1。
  - 质量门禁：`cargo fmt --all`、`git diff --check`、`cargo clippy`（default / `lua` 最小 / 协议集 / `--all-features` / `--workspace`）无新增警告、`python3 scripts/check_docs.py`、`python3 scripts/check_layers.py` 全过。
  - 前端：`npx vitest run` 214 passed（含 `collectGroups.test.ts` 3 例）；`npm run build`（vue-tsc + vite）通过。
- **不可达**：本机没有 ThingsGateway 的 .NET SDK，无法运行 ThingsGateway 对照；没有现场 PLC/电表，无法实测厂商写回读差异（PLC 改写值、模拟量缩放、位写回读）与真实 PLC 下的 group 调度抖动；S7/EIP 的多组调度由共享 `GroupScheduler` 单测与分组辅助单测覆盖，未做独立多组 e2e（既有单组 e2e 全过）；Modbus/OPC UA 有独立多组 e2e。
- **下一步**：无；v2 后置项（region 级 group、per-tag `RpcWriteCheck`、`write_verify` 指标进 `/metrics`）按需单独立项。

## 8. 复审发现与遗留风险（2026-12-16）

本节是对本文 v1 的自我复审结论，逐条已回写到上文；未回写的作为遗留风险登记。

### 8.1 已修正

| 项 | v1 的问题 | 修正 |
|---|---|---|
| 插件写能力表 | 漏 EtherCAT、selfMonitor、luaClient、PMU | 已补齐四行，并收敛统一回读的适用范围 |
| 指标出口 | T2.5 写“Prometheus 命名符合规范”，暗示会进 `/metrics` | 更正为 `extra` 只在 `/inst/stats` 可见；`/metrics` 的 `render_instances` 只输出 tick/fail/duration/ts 四族，不透出 `extra` |
| EIP 行号 | `Targets` 写成 `:321` | 更正为 `src/plugin/builtin/eip_client/mod.rs:319` |

### 8.2 仍未关闭的架构风险

| ID | 风险 | 影响 | 处置 |
|---|---|---|---|
| R1 | `TagRw` 对内置插件完全未生效，且 `expand` 到 `DeviceSpec` 时丢弃 `rw` | 写权限只是元数据/前端提示，不是硬约束 | **已关闭（T2.4）**：`WriteAcl` + 协议插件写索引 + 迁移兼容（`migrate.rs` 生成 `Rw`）；selfMonitor/lua/sidecar 例外已文档化 |
| R2 | 发现引擎 adopt 出来的 tag 是 `rw=R`（`src/api/routes_discovery.rs:113`） | 采纳后的点默认只读（最小权限）；需人工改 `rw=rw` 才可写 | **按设计保留**：迁移设备不受影响（T2.4 迁移默认 `Rw`）；发现采纳点保持最小权限，API/模型页可人工改 `rw` |
| R3 | `group`/`interval` 放进 `DeviceBinding.bind` 后，sidecar v3 会把它原样下发给外部插件 | 外部插件可能误把 `interval_ms` 当作自己的协议参数 | **已处理（T1.1）**：按 D1 采用 `collect_group`/`interval_ms` 键名并在外部插件协议文档声明为宿主保留键（原样下发，外部应忽略） |
| R4 | 多 group 的 due-time 调度会让 `tick_ok/tick_fail` 的语义从“一轮”变成“一个包”，`/metrics` 的 `rs_iot_instance_tick_total` 斜率随之变化 | 现有告警规则/看板可能误判 | **已关闭（T1.5）**：保留实例级 tick 作为兼容汇总（每组一次汇总），per-group 指标走 `extra.collect_groups` 与新增 family，旧 family 口径不变 |
| R5 | 写 + 回读可能超过 REST 12s 窗口（慢速 RTU、多寄存器、PLC 响应慢） | 504 但设备已写入，调用方误判失败后重试造成重复写 | 回读超时错误文本必须声明“写入已发出、结果未知”；必要时让回读预算 = 剩余窗口的一部分，而不是独立全额超时 |
| R6 | TODO-1 与 TODO-2 都改同一 `run` 循环；若分别实施，第二次改动要重做第一次的调度结构 | 返工与回归风险 | **已按序完成**：T2.1–T2.5 先落地，T1.2 随后把组调度接入同一 `run` 循环（回读仍是写命令子步骤） |

### 8.3 架构符合性结论

- **符合**：两项都不新增跨模块回边，不违反 `docs/architecture.md` §四的分层门禁——改动面收敛在 `plugin/builtin/*`（采集/写路径）、`model/expand.rs`（透传 `rw`）与 `host.rs`（仅可能加比较 helper），`api`/`pipeline`/`history` 不需要感知。
- **符合**：不破坏双总线不变量——lux rtdata 仍是唯一数据交汇点，写命令仍必经 `CtlRegistry`，group 只影响采集时刻。
- **需要克制**：不要为了对标 ThingsGateway 引入 `AsyncReadWriteLock`、全局事件总线或插件级 `Channel` 概念。rs-iot 的单 task `select!` 已经提供串行化；新增锁或全局状态会放大 `docs/architecture.md` 已登记的 `GlobalData` 式技术债。
- **风险可控的前提**：按 §6 的 D1–D5 裁决后再动代码，且实施顺序按 R6 锁定。任一前提不满足时，建议只做 T2.1/T2.2（纯写路径增强，零调度风险），把 TODO-1 继续留在 backlog。

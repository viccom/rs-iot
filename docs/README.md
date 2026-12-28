# rs-iot 文档索引

> 本文件是 `docs/` 的唯一索引。新增/移动/改名/归档文档必须同步更新本表（规范见 [conventions/documentation.md](conventions/documentation.md)）。
>
> 状态标记：**已实施** = implemented（头部块含实施 commit/代码/测试）；**部分实施** = partially-implemented（头部块列明遗留）；**待实施** = accepted；**讨论中** = draft；**活文档** = 随代码演进持续维护。单篇文档的实施详情（commit/代码/测试/遗留）以其头部块为准。
>
> 历史归档：2026-08-17 归档 30 个过时文档（git 66945dd）；2026-08-19 六类分域重组（`plans/` 已于 2026-10-27 正式并入 `designs/`，check_docs 禁止其复活）（`plan-*` 平铺与 `superpowers/specs/`、`plans/` 并入下述结构）。

## 主题链路视图（决策 → 设计 → 代码 → 测试 → 文档）

按功能主题看全链路，一眼定位"每个功能的来龙去脉与实施状态"：

| 主题 | 决策（why） | 设计（build） | 代码 | 测试 | 指南/参考 |
|---|---|---|---|---|---|
| 南向协议接入 | [feature 裁剪](decisions/2026-08-07-feature-gating-protocols.md)（已实施） | [eipClient](designs/2026-08-17-eip-client-design.md)（已实施·真机待验） | `src/plugin/builtin/{opcua,modbus,s7,eip}_client/` | `tests/{s7,modbus_multi_slave,eip_client,feature_gate}_e2e.rs` | AGENTS.md 验证规则节 |
| EtherCAT 南向采集 | — | [EtherCAT 插件设计](designs/2026-12-13-ethercat-integration-design.md)（**已实施**，T0–T9） | `src/plugin/builtin/ethercat_client/` + `src/model/migrate.rs`（`ADDR_VALUE_APPS`） | `tests/ecat_client_relay_e2e.rs`（32 例，含故障注入）+ `tests/ecat_kickcat_diff.rs`（C++ 主站差分 1 例）+ 插件内 121 单测 | [plugin-development-guide](guides/plugin-development-guide.md) §2.3/§12 |
| 南向协议扩容（104/FINS/MELSEC/DLMS） | — | [开发计划](designs/2026-12-10-southbound-protocol-plugins-plan.md)（**已实施**）→ [实施计划](designs/2026-12-10-southbound-protocol-plugins-implementation-plan.md)（**已实施**，T0–T13）+ [阶段 0 探针结论](designs/2026-12-10-southbound-protocol-probe-findings.md)（**已实施**）+ [库选型结论](designs/2026-12-10-southbound-protocol-library-selection.md)（**已实施**） | `src/model/migrate.rs`（`ADDR_VALUE_APPS` 已登记）；已落地 `src/plugin/builtin/melsec_client/`（读写）、`fins_client/`（UDP/TCP 读写）`dlms_client/`（关联/with-list/写）与 `iec104_client/`（总召/读投递/写回执/生命周期） | `src/model/migrate.rs` 内嵌用例；已落地 `tests/melsec_client_sim_e2e.rs`（6 例）+ `tests/fins_client_sim_e2e.rs`（8 例）+ `tests/dlms_client_sim_e2e.rs`（3 例）+ `tests/iec104_client_sim_e2e.rs`（4 例）+ `tests/plugin_nonblocking_probe.rs`（4 例） | [plugin-development-guide](guides/plugin-development-guide.md) §4 + §4.13 |
| 采集调度与写安全 | — | [ThingsGateway 借鉴评估](designs/2026-12-16-thingsgateway-borrowings-todo.md)（**已实施**：T1.1–T1.5、T2.1–T2.5） | `src/plugin/collect_group.rs`、`src/plugin/write_verify.rs`、`src/model/expand.rs`、`src/model/migrate.rs`、`src/plugin/builtin/modbus_client/mod.rs`、`src/plugin/builtin/opcua_client/mod.rs` | `tests/collect_group_e2e.rs`、`tests/modbus_write_verify_e2e.rs`、`tests/opcua_subscription_e2e.rs`、`tests/eip_client_e2e.rs`、`tests/fins_client_sim_e2e.rs`、`tests/dlms_client_sim_e2e.rs` | `docs/reference/external-plugin-protocol.md` |
| 协议面缺口（DL-T 645 / 北向 Slave / S7 模拟量） | [PPI/MPI 独立协议决策](decisions/2026-12-16-s7-ppi-mpi-separate-protocol.md)（已实施） | [协议面 TODO](designs/2026-12-16-s7-analog-dlt645-northbound-modbus-todo.md)（**部分实施**：T3.1a/b/c + T3.2a–f 已落地；T3.3 北向 Slave 待实施） | 已落地 `src/plugin/builtin/dlt645_client/`（feature `dlt645`）、`src/plugin/builtin/s7ppi_client/`（feature `s7ppi`）、`src/plugin/builtin/s7_client/address.rs`（提示 + PI/PQ 只读） | `tests/{dlt645_e2e,dlt645_sim_e2e,s7ppi_e2e,s7ppi_sim_e2e}.rs` + 非阻塞探针 | `docs/guides/plugin-development-guide.md` |
| Lua 脚本系统 | [扩展策略](decisions/2026-08-07-plugin-extension-strategy.md)（已实施） | [采集系统](designs/2026-08-06-lua-script-collector-design.md)（已实施）→ [平台演进](designs/2026-08-18-lua-script-system-evolution-design.md)（已实施·阶段 A/B/C）→ [托管包消费端 P2](designs/2026-12-24-lua-package-consumer-p2.md)（已实施） | `src/plugin/lua_core/` + `src/plugin/lua_core/packages/` + `src/plugin/builtin/{lua_client,lua_north,lua_transform}/` | `tests/lua_*_e2e.rs` + `tests/lua_packages_e2e.rs` + lua_core 内单测 | [lua-script-guide](guides/lua-script-guide.md) |
| 外部插件 bridge | [扩展策略](decisions/2026-08-07-plugin-extension-strategy.md)（已实施） | —（[协议规约](reference/external-plugin-protocol.md)即设计） | `src/plugin/builtin/sidecar_client/` | `tests/sidecar_e2e.rs` | [开发指南](guides/external-plugin-dev-guide.md)、`examples/ext-plugin-*` |
| 插件内核演进 | [扩展策略](decisions/2026-08-07-plugin-extension-strategy.md)（已实施） | [plugin-kernel-evolution](designs/2026-11-04-plugin-kernel-evolution-design.md)（讨论中） | 目标 `src/plugin/{descriptor,runtime,catalog}.rs`（未实施） | 随实施建立 | [plugin-development-guide](guides/plugin-development-guide.md) |
| 可观测性（M4+P1） | — | [packet-trace](designs/2026-08-10-packet-trace-design.md)（部分实施）· [log-ringbuffer](designs/2026-08-10-log-ringbuffer-design.md)（已实施） | `src/io_trace.rs`、`src/log_ringbuffer.rs`、`src/api/routes_{metrics,trace,logs}.rs` | `tests/{trace,log,metrics}_e2e.rs` | [埋点规范](conventions/instrumentation-conventions.md)、[rest-api](reference/rest-api.md) §4.10+ |
| AI 网关集成 | [技术选型](decisions/2026-08-12-gateway-tech-selection.md)（已实施） | [v3 设计](designs/2026-08-11-ai-agent-integration-v3-design.md)（已实施）→ [分层演进](designs/2026-08-18-multi-system-gateway-design.md)（**待实施**） | `crates/rsiot-gateway/`、`crates/rsiot-mcp/` | gateway/mcp crate 内单测 | [部署指南](ops/deploy-gateway-and-mcp.md)、[reasonix 版本兼容](ops/reasonix-version-compat.md)（v1.25.3 基线 / v2.35.0 实测 / v2.58.1 代码核对） |
| 设备模型注册表（物模型） | [元数据唯一来源决策](decisions/2026-08-25-device-model-registry.md)（已实施） | [四期实施计划](designs/2026-08-25-device-model-registry-plan.md)（**已实施**·M-1~M-4 全并） | M-1~M-4 全并入（`src/model/` 九模块 + 六插件模型驱动 + lua/sidecar v2 + 发现引擎 + tags 退役 + 前端四面板） | `tests/model_registry_e2e.rs` + `tests/tag_effective_e2e.rs` + `tests/history_bi_e2e.rs` | 决策文档附录 · 决策文档 §3 业界对标 |
| 设备模型平台协同（消费侧） | [消费侧决策](decisions/2026-12-22-device-model-platform-sync.md)（**部分实施**：P0–P3 契约级已落地，T3.3 现场验收待） | [分期实施计划](designs/2026-12-22-device-model-platform-sync-plan.md)（**部分实施**·P0–P2 + T3.1/T3.2 已完成） | `src/model/sync.rs`、`src/api/routes_sync.rs`、`src/model/types.rs`、`src/model/store.rs`、`src/api/routes_model.rs`、`crates/rsiot-mcp/src/server.rs` | `tests/model_sync_e2e.rs`、`tests/model_sync_projection_e2e.rs`、`tests/fixtures/sync_projection.json`、`tests/model_registry_e2e.rs` | 契约权威源：`device-model-platform` 仓库 `docs/designs/2026-12-22-platform-architecture.md` §四 |
| 反向代理（mole 编排） | [反代 ADR](decisions/2026-12-25-reverse-proxy-mole-orchestration.md)（**待实施**：反代=独立程序 mole client + rs-iot 只做编排；server 复用 px 现网；默认关零变化） | [分期实施计划](designs/2026-12-25-reverse-proxy-mole-orchestration-plan.md)（**部分实施**·P0 + P1 写路径 + T3 受管进程/auto_start + R1.6 真实联调 + P2 的 R2.1/R2.3 已落地→R2.5 现场验收 blocked；含 T1–T5 裁决） | `src/netop/` + `src/integration/` + `src/api/routes_integration.rs`（P0 + P1 + T3 受管进程） | P0：`src/netop/` 单测 + `tests/integration_e2e.rs`；P1 写路径与 T3 进程监督按裁决暂不补自动化用例（T3 已做替身冒烟）；R1.6 真实 mole server/client 联调通过（2026-12-26，含网关反代闭环 HTTP 200） | 跨仓：mole server/client API（文字引用）；[运维手册](ops/mole-reverse-proxy.md)；[前端设计标准](designs/2026-12-24-frontend-design-system.md) |
| 历史时序存储（Chronix） | [迁移设计](designs/2026-12-03-history-chronix-migration-design.md)（**已实施 P0–P5**；D1–D10、§20 fork 证据） | [旧 tsink 总设计](designs/2026-08-24-history-storage-master-plan.md)（**已被取代**：历史文档，引擎已由 Chronix 取代） | `src/history/chronix.rs` + `src/api/routes_history.rs` + `src/history/rows.rs` | `tests/history_*_e2e.rs` + `tests/history_chronix_*_e2e.rs` | `docs/ops/history-100k-tuning.md` |
| 历史时序存储（Chronix） | [Linux 稳定性阶段报告](designs/2026-12-05-history-chronix-linux-stability-report.md)（**部分实施**：B0–B5 通过；后续长稳/RSS/compaction 治理见收敛计划） |  |  |  |  |
| 历史时序存储（Chronix） | [混跑内存治理与段数收敛计划](designs/2026-12-05-history-chronix-memory-and-segment-convergence-plan.md)（**部分实施**：S0–S4 与 S1-a/S3-3/S3-4b 已实施；80k/s profile A 2h 通过；30 天/profile B/WAL 1GiB 待验证） |  |  |  |  |
| 历史时序存储（Chronix） | [数据建模与调参设计](designs/2026-12-09-history-chronix-data-model-and-tuning-design.md)（**部分实施 v3**：批 A/B 的 flush 解耦、`shard_duration`/`max_unflushed_age` 与反压观测已落地；读 shape 基线已采集；last_value 已接入） |  |  |  |  |
| 历史时序存储（Chronix） | [优化方案与实施计划](designs/2026-12-09-history-chronix-optimization-plan.md)（**部分实施**：批次 A/B/C/F 已完成；D 10h 验收未通过，根因修复见收敛计划；E2/E3 待执行） |  |  |  |  |
| 历史时序存储（Chronix） | [compaction 收敛性修复计划](designs/2026-12-11-history-chronix-compaction-convergence-plan.md)（**评审**：D 未通过的根因 = 同层混尺寸让 compaction 反复重写大段，卡死对只是症状；S+C+A，T0–T8；**已批准、未动代码**） |  |  |  |  |  |
| 管理台前端 v2（AUV2） | [设计标准](designs/2026-12-24-frontend-design-system.md)（**已实施**） | [实现计划](designs/2026-12-26-admin-ui-v2-implementation-plan.md)（**已实施** T0–T14）→ [审查修复](designs/2026-12-27-frontend-v2-review-fix-list.md)（**已实施** RV-01–RV-40） | `frontend-v2/` | Vitest 256 + Playwright 83（+1 条网关验收，需 `GW_BASE`）+ `vue-tsc`/`vite build`（2026-12-28） | [切换记录](ops/frontend-v2-cutover.md)（2026-12-28 已切换，v1 归档 `frontend-v1/`） |
| 现场部署与测试 | — | — | `field-kit/` | `field-kit` e2e 脚本 | [field-e2e-windows](ops/field-e2e-windows.md) |

## guides/ — 开发与使用指南（怎么用/怎么开发）

| 文档 | 说明 | 状态 |
|---|---|---|
| [plugin-development-guide.md](guides/plugin-development-guide.md) | 插件体系权威规范：Source/Sink/Processor、命名/目录、测试门槛（review PR 准绳） | 活文档 |
| [lua-script-guide.md](guides/lua-script-guide.md) | luaClient 动态脚本采集：协议解析、ctx API L1-L6、沙箱护栏 | 活文档 |
| [external-plugin-dev-guide.md](guides/external-plugin-dev-guide.md) | 外部南向插件从零开发总纲：三条扩展路径选型 + bridge 接入 | 活文档 |
| [testing-and-verification.md](guides/testing-and-verification.md) | 测试与验证手册：`just check` 门禁、按改动面选验证集、协议真机 e2e、前端 rust-embed 陷阱 | 活文档 |

## reference/ — 接口参考（是什么）

| 文档 | 说明 | 状态 |
|---|---|---|
| [rest-api.md](reference/rest-api.md) | 管理 API 全表：JWT 鉴权、/api/v1 路由、lux 持久层 | 活文档 |
| [external-plugin-protocol.md](reference/external-plugin-protocol.md) | sidecarClient bridge 二进制协议规约 v3（帧格式/鉴权/握手/ConfigPush v2+v3 载荷/凭证） | 活文档 |

## conventions/ — 规范约束（必须遵守）

| 文档 | 说明 | 状态 |
|---|---|---|
| [task-tracking.md](conventions/task-tracking.md) | 任务登记、跟踪与执行规范：不建独立台账（一篇文档=一个任务域）、任务号文档局部（跨文档写 `<文档名>#T3`）或声明全仓唯一前缀、生命周期六阶段与回写义务、Agent 30 秒入口、执行/汇报约定、`just docs` 校验清单与反模式 | 有效 |
| [documentation.md](conventions/documentation.md) | 文档管理规范：分域/命名/元数据/实施块/索引/归档流程 + 校验脚本 | 有效 |
| [instrumentation-conventions.md](conventions/instrumentation-conventions.md) | 实例指标埋点宪法（M4）：核心 6 字段、extra 扩展、Prometheus 命名 | 活文档 |

## decisions/ — 决策记录（为什么选 X，ADR）

| 文档 | 说明 | 状态 |
|---|---|---|
| [2026-08-07-plugin-extension-strategy.md](decisions/2026-08-07-plugin-extension-strategy.md) | 插件扩展策略：动态库 vs SDK crate vs sidecar → 走 sidecar+lua | 已实施 |
| [2026-08-07-feature-gating-protocols.md](decisions/2026-08-07-feature-gating-protocols.md) | 内置协议 Cargo feature 裁剪（方案 B）评估与实施 | 已实施 |
| [2026-08-12-gateway-tech-selection.md](decisions/2026-08-12-gateway-tech-selection.md) | API Gateway 技术选型调研：axum 0.8 + reqwest 手写反代（全部 file:line 引证） | 已实施 |
| [2026-08-24-history-storage-tsink-selection.md](decisions/2026-08-24-history-storage-tsink-selection.md) | 历史时序存储选型：tsink 内嵌（fork 自管）+ 独立 server 形态实测对比 + 单机 10 万点位级定位 | 已实施（选型已落地，Phase 1b/2/3 实施） |
| [2026-08-25-device-model-registry.md](decisions/2026-08-25-device-model-registry.md) | 设备模型注册表（物模型）：元数据唯一来源原则（宪法级）+ 全局设备实体 + tags 表吸收 + 严格校验 | 已实施 |
| [2026-08-26-default-compile-surface.md](decisions/2026-08-26-default-compile-surface.md) | 默认编译面收敛：default=[lua,lua-http,opcua,modbus]，s7/eip/transform 显式启用 | 已实施 |
| [2026-08-31-n5-longrun-degradation-fixes.md](decisions/2026-08-31-n5-longrun-degradation-fixes.md) | 长跑退化 n5 修复决策：长时运行下采集/管道/告警域的退化修复取舍 | 已实施 |
| [2026-08-27-model-extension-slot.md](decisions/2026-08-27-model-extension-slot.md) | 设备模型开放扩展槽（extra）与 `x_` 键契约：前向兼容信封 + 宿主不解释 + 外置应用定位边界 | 已实施 |
| [2026-11-01-upstream-library-fork-policy.md](decisions/2026-11-01-upstream-library-fork-policy.md) | 上游库缺陷处置策略：三层（插件规避 / 最小 fork / 上游 PR）；tokio-s7 fork 4 补丁（S-1/S-4/S-5/S-9）、rust-ethernet-ip 先规避+PR、async-opcua/tokio-modbus 不 fork；含 `[patch.crates-io]` 形态、CI 适配、治理与退出条件 | **已实施**（fork 已接入 832c8e2；CI 可达性/上游 PR 待办） |
| [2026-12-16-s7-ppi-mpi-separate-protocol.md](decisions/2026-12-16-s7-ppi-mpi-separate-protocol.md) | S7-200 的 PPI/MPI 串口属独立协议、不并入 s7Client：依赖库（tokio-s7/snap7-client）均 TCP-only，Rust 侧仅 `rs-snap7` 一个 PPI 实现（1 contributor、零真机验证 ⇒ 仅作参考实现，不依赖/fork）；AI/AQ/SM 继续配置期拒绝但提示改给可落地替代（IW/QW 过程映像、PLC 侧搬运 DB/V、CP243-1 或 Modbus 网关）；PI/PQ(0x80) 只读不受本决策限制。含跨语言证据表、**移植 simulator-v2 自研 clean-room codec** 的首选出路（`s7ppiClient`，feature `s7ppi`）、以及「真机 或 simulator-v2 `s7ppi` 从站插件级互通」的触发条件 | **已实施**（决策即边界，代码后果随 T3.1a/T3.1b 落地；2026-12-16 第二轮修订 §3/§4/§5；同日第三轮以 `s7ppiClient` 落地 T3.1c） |
| [2026-08-31-n5-longrun-degradation-fixes.md](decisions/2026-08-31-n5-longrun-degradation-fixes.md) | N5 长跑退化修复执行决策：锁解耦竞态自愈加固/payload 损坏语义放宽/输出段预算/tiering 风险登记 | 已实施（D-N5-3 登记不做） |
| [2026-12-24-lua-package-p0-trust-params.md](decisions/2026-12-24-lua-package-p0-trust-params.md) | Lua 托管包 P0：按目录源绑定验签公钥（`[[lua_package_catalog_trust]]`，命中不合并全局钥 + publisher 白名单）；`app_config.params` 运行期注入（`ctx:cfg`/`ctx:params`，manifest 默认值 + 启动期校验）；Hub 上传期能力静态校验与 `import?dry_run` 冒烟门禁 | **已实施** |
| [2026-12-25-reverse-proxy-mole-orchestration.md](decisions/2026-12-25-reverse-proxy-mole-orchestration.md) | 内嵌反向代理走**独立程序 + rs-iot 编排**（server 复用 px 现网 mole）：反代 client 不编入 rs-iot 二进制（私有协议+跨语言→钉死风险），rs-iot 只做进程监督/配置下发/状态采集/前端面；隧道权威源在 mole server，子域名用 server 泛域名规则派生；默认关、无配置零变化；暴露 admin 的安全前置为开工条件；反代与 vnt2 组网边界澄清 | **待实施**（实施由分期计划承载：P0/P1/T3/R1.6/R2.1/R2.3 已落地） |
| [2026-12-28-core-drops-embedded-frontend.md](decisions/2026-12-28-core-drops-embedded-frontend.md) | 核心程序不再内嵌前端：`rs-iot` 只做核心功能 + REST/SSE API（删除早期 `/apitest`、`/scada` 两页与静态服务）；前端（管理台及以后各版本）不嵌进核心，由网关/独立前端服务提供（当前 `rsiot-gateway` 嵌入 `frontend-v2/dist`）；`gateway` 定位为 API Gateway + 前端宿主 + AI 助手入口，接入方式后续在 gateway 侧演进 | **已实施** |
| [2026-12-26-vnt2-integration.md](decisions/2026-12-26-vnt2-integration.md) | vnt2 组网编排（V2B-13）：vnt2 作为集成注册表第二个 provider（薄委托 `vnt2_web` 本地管理 API，不建独立域）；配置 `[vnt2]` 文件 ⊕ lux 覆盖层；无 check-update 动作（vnt2_web 无接口）；远程组网管理归 vnts2 平台，rs-iot 只编排节点本地面；默认关、loopback 门禁、secret 只写不回显 | **待实施**（ADR accepted；provider 已随 V2B-13 同批落地） |
| [2026-12-22-device-model-platform-sync.md](decisions/2026-12-22-device-model-platform-sync.md) | rs-iot 消费设备模型平台：`devmodels` 可托管只读、`devreg` 永远全本地；版本物化 `model_code@revision` 且同步只增不改；设备默认 pin、新建取最新已发布、升级走显式 retarget；只消费平台命名投影的编译产物（不消费平台 schema）；只读闸覆盖 `devmodel/*` 与 `discovery/adopt`；新增字段全可选故存量零迁移。契约权威源在 `device-model-platform` 仓库 | **部分实施** |

## designs/ — 设计定稿（怎么做，日期命名）

| 文档 | 说明 | 状态 |
|---|---|---|
| [2026-12-26-frontend-v2-round2-backend-adaptation.md](designs/2026-12-26-frontend-v2-round2-backend-adaptation.md) | 前端 v2 二轮原型后端改造与接口适配清单（`V2B`）：逐视图核对现有路由，登记设备模型元数据扩展、模型/脚本 clone、消费投影持久化、错误语义统一、`devreg/batch`（后置）、脚本摘要/validate/统一 reload、外部集成注册表与 mole/vnt2 provider 等改造项；区分仅前端适配的契约点（`app_type` 映射、日志 level 阈值、版本 ts、trace→SSE packet、各类 join）与 P0–P3 分期 | **部分实施**（P0 全部 + P1 的 V2B-7/8/9、V2B-11、V2B-12 P0/P1/T3 + P2 的 V2B-6/10/13/14/16/17 与市场能力位已落地；V2B-15 本地导出/打包已落地、云端发布 blocked；AUV2 前端页面已落地 2026-12-26） |
| [2026-12-25-reverse-proxy-mole-orchestration-plan.md](designs/2026-12-25-reverse-proxy-mole-orchestration-plan.md) | 反向代理（mole 编排）分期实施计划（P0–P3）：把反代 ADR 的落地分解为 P0 编排骨架+状态采集+只读前端页（零外部副作用）、P1 隧道下发+子域名生成+一键开关、P2 安全硬化+现场验收+ops；含 T1–T5 五项待定裁决（T1 写路径走 server REST API + access token、T2 新增 `src/netop/` 独立域、T3 委托优先自管兜底、T4 clientId 部署期显式配置、T5 v0 单租户）、C-1~C-13 代码/部署事实与 R1~R6 风险 | **部分实施**（P0 R0.1–R0.6 + P1 R1.1–R1.4 + T3 受管进程/auto_start + R1.6 真实联调 + P2 R2.1/R2.3 已落地；R0.7/R1.5 前端已随 AUV2 落地；R2.5 现场验收 blocked） |
| [2026-12-25-frontend-v2-backend-gaps-todo.md](designs/2026-12-25-frontend-v2-backend-gaps-todo.md) | 前端 v2 后端适配缺口 TODO：以原型视图为索引逐项对照路由表，登记 G1–G8（告警确认/过滤、日志按实例过滤、`TagProps.rw` 可写声明、实时质量位、插件 schema 下发、脚本目录浏览、设备模型目录浏览/拉取、告警缺设备维度）；含已具备端点清单、每项落地要点与分期（P0：G1+G2） | **已实施**（G1–G8 全部落地：告警 ack/filter/`devid`、日志实例过滤、`/tags` 暴露 `rw`、实时质量位 QLY、`/plugins` schema、`/lua/packages/catalog`、`/devmodel/{catalog,pull}`） |
| [2026-12-26-quality-flag-design.md](designs/2026-12-26-quality-flag-design.md) | 数据质量戳（Quality）设计与接口草案（`QLY`）：定案方案 A——质量作为**旁挂维度**贯穿采样/实时/历史（`Sample.quality` + rtdata cell 追加第 4 位 + Chronix `v_quality` 列），全程纯加法不改 `SampleValue`/cell 前三位/设备模型；含三仓对照、全模块破坏面实测（`Sample` 60 处字面量、cell 6 处消费者全正向索引零严格长度判定、历史 raw 读路径 `v_` 前缀枚举是唯一实质风险）、D1–D7 决策、接口草案与 T-Q1–T-Q6 可编译改动清单 | **已实施**（T-Q1–T-Q6 全部落地：`Sample.quality`、OPC UA 透传、rtdata 四元组+RMW、pipeline/SSE/history 带质量、Chronix `v_quality` 列与三条读路径修复、sidecar `DataUp` 可选 `q`、v1 前端四元组类型、rest-api/协议/架构文档、v2 原型质量列） |
| [2026-12-25-alarm-p0-ack-and-query-todo.md](designs/2026-12-25-alarm-p0-ack-and-query-todo.md) | 告警 P0 ADR + 接口草案：`ack` 与 `clear` 语义分离（确认后仍活跃，重复 fire 不清 ack）；ack 状态独立 Hash `alarm_acks`（规避 fire 整包读改写覆盖人动的竞态，备选 B/C 否决）；记录增 `first_ts`（旧记录回退 `ts`，零迁移）；`GET /alarms` 增 `level/source/ack/q/limit` 过滤 + `POST /alarms/ack`（幂等、保留最早确认人）；SSE 增 `ack` 动作与 `first_ts/ack_by/ack_ts`；含 D1–D7 决策、错误码矩阵、T1–T5 分期与验收 | **已实施**（T1–T5 全部落地：`first_ts`+`alarm_acks`、过滤+ack 端点、`AlarmAction::Ack`+帧字段、v1 `onAlarm` 兼容修复；T5 v2 告警页 2026-12-27 对接） |
| [2026-12-24-frontend-design-system.md](designs/2026-12-24-frontend-design-system.md) | rs-iot 体系前端设计标准 v1：一套令牌、Console/Runtime 两变体；基线取 DMP/Hub 深蓝令牌（含对比度实算）；组件规则；rs-iot 管理台信息架构 v2（补脚本商店、平台同步、告警页、**外部集成 / 集成插件页**）；附[重构原型](designs/2026-12-24-admin-ui-redesign-prototype.html)（mock 数据） | **已实施**（2026-12-26 AUV2 落地；2026-12-27 RV-01–RV-40 + CLOSE-1 收口） |
| [2026-12-27-frontend-v2-review-fix-list.md](designs/2026-12-27-frontend-v2-review-fix-list.md) | frontend-v2 深度审查 BUG 跟踪修复单（`AUV2-RV`）：P0 契约/配置白名单、P1 写命令/空值/外部绑定/重复 ID/401/localStorage/超时/竞态/泄漏，P2/P3 正确性、SSE/性能/脱敏/测试缺口逐项修复与复验 | **已实施**（RV-01–RV-40 全部修复；244 单测 + 82 e2e + 真实后端复验全绿，2026-12-27） |
| [2026-12-26-admin-ui-v2-implementation-plan.md](designs/2026-12-26-admin-ui-v2-implementation-plan.md) | rs-iot 管理台 v2 前端实现计划（`AUV2`）：以 2026-12-24 原型为唯一视觉/交互基线，独立工程 `frontend-v2/`（与 v1 平级）+ 阶段 B 切换；Vue3/TS/Pinia/Vitest/Playwright；TDD 任务表 T0–T14、并行写集、API 映射、约束/预裁决、跨会话 Agent 交接协议与启动指令 | **已实施**（T0–T14 全部完成，2026-12-26；阶段 B 切换为部署动作，见计划 §11 D-04） |
| [2026-12-24-lua-package-p0-plan.md](designs/2026-12-24-lua-package-p0-plan.md) | Lua 托管包 P0 分期实施计划（P0.1 信任域绑定 / P0.2 参数运行期注入 / P0.3 能力校验与冒烟 / P0.4 文档示例）：任务、验收与 2026-12-24 联调验证记录 | **已实施**（P0.1–P0.4；Hub 已部署、示例 1.1.0 已发布并 sync） |
| [2026-12-24-lua-package-consumer-p2.md](designs/2026-12-24-lua-package-consumer-p2.md) | Lua 托管包消费端 P2：`.luapkg` 目录/离线导入、sidecar、只读闸、缓存/回滚/detach/remove、签名目录 sync、兼容预检与安全边界 | 已实施 |
| [2026-12-22-device-model-platform-sync-plan.md](designs/2026-12-22-device-model-platform-sync-plan.md) | 设备模型平台消费侧分期实施计划（P0–P3）：`Provenance`/`semantic` 字段与 `model_id = code@revision` 约定、`sync/apply|adopt|detach|retire|status` 契约与 409/400 矩阵、只读闸（含 `discovery/adopt`）、P0 零行为变化→P1 闸门与同步→P2 前端只读态与批量 retarget→P3 平台真实 bundle golden 与语义/平台元数据透出；平台侧契约只引用不复述；含 C-1~C-10 代码事实、R1~R6 风险与兼容性判据 | **部分实施**（P0–P2 + T3.1/T3.2 已完成；T3.3 现场人工验收待） |
| [2026-12-18-lua-capacity-and-multi-vm-todo.md](designs/2026-12-18-lua-capacity-and-multi-vm-todo.md) | Lua 仿真容量边界与单实例多 VM 优化 TODO：实测单 luaClient（单 VM 串行 collect）吞吐天花板 ≈45 万点/秒（1000 点/设备形态；500×1000 供给仅 0.86 轮/秒），点位向单设备集中显著劣化（100×5000 仅 12.4 万），多实例近线性（4×250×1000 ≈99.5 万/秒）；瓶颈定位（校验闸 `Vec<TagSnap>` O(tags²)、逐点 `string.format`、单 VM 串行）；登记 T-L1 单实例多 VM（`vm_shards` 按 devid 分片、mlua `send` feature 已启用、热加载广播替换、IO 共享需核实）、T-L2 校验闸 O(tags)、T-L3 tag 名预生成、T-L4 分片部署指引；含 non-goals（不引多线程 Lua 依赖、不改 Source 契约、不追 simulator-v2 口径） | **待实施**（仅登记，未动代码） |
| [2026-12-16-s7-analog-dlt645-northbound-modbus-todo.md](designs/2026-12-16-s7-analog-dlt645-northbound-modbus-todo.md) | 协议面缺口 TODO（第二轮 ThingsGateway 借鉴评估）：S7 模拟量区 AI/AQ 经跨语言调研证实属 S7-200 PPI 串口区码（`snap7-client` 的 TCP 区域表无 0x06/0x07）；T3.1a 修提示 + T3.1b PIW/PQW=0x80 只读 + **T3.1c 独立插件 `s7ppiClient`** 已落地，批量读合并仍待；**T3.2a–f DL/T 645-2007 独立插件 `dlt645Client`（feature `dlt645`）与 simulator-v2 `dlt645` 从站已落地**：自研 frame/DI/link、串口+TCP、WriteAcl/verify_write，进程内 mock e2e 6 例 + 跨仓真从站 e2e 5 例（33 点 DI 格式全矩阵与异常路径）；T3.3 北向 Modbus TCP/RTU Slave 待实施；含冲突核对、D1–D6 裁决与验收 | **部分实施**（T3.1a/T3.1b/T3.1c + T3.2a–f 已落地；T3.3 待实施） |
| [2026-12-16-thingsgateway-borrowings-todo.md](designs/2026-12-16-thingsgateway-borrowings-todo.md) | ThingsGateway 借鉴项评估与实施：按设备打包/按组到期独立调度（`bind.collect_group`/`interval_ms`、共享 `GroupScheduler`、per-group 指标进 `extra` + `/metrics`、前端编辑）、写后回读校验（对标 `RpcWriteCheck`）；逐项对照 `Source` 单实例单 task、采集组配置面、单会话串行 I/O、`CtlRegistry` 写回执、S7/MELSEC 既有 `verify_write`、`TagRw` 迁移兼容；含冲突矩阵、D1–D5 与验证状态；T1.1–T1.5 与 T2.1–T2.5 均已实施 | **已实施** |
| [2026-12-14-iec101-pmu-southbound-plugins-plan.md](designs/2026-12-14-iec101-pmu-southbound-plugins-plan.md) | IEC 60870-5-101 与 PMU 南向采集插件方案：101 复用 `iec60870` 0.6 的 sans-I/O `Cs101Link::primary`（自管 Protocol 循环 + `tokio-serial`，读写/总召/对时/SBO）；PMU 零依赖自研 GB/T 26865.2 V3 codec（CRC16、20B 头、CMD/CFG-1/DATA、双管道、坏帧重同步）；含 2026-12-14 两轮实测探针（101 在合法 profile COT2/CA1/IOA3 下 240 帧全解码、总召 ActCon→COT20→ActTerm 跑通，据此**撤销**第一稿误判的 simulator「头不合规」修复项；PMU CFG-1 344B/DATA 34B 已解码）、D1–D10 裁决、simulator 前置：S1 已完成 dc4cc5b，S0/S2 已撤销、T0a–T8 TDD 任务、e2e 矩阵与验收命令 | **已实施**（2026-12-14：101 e2e 9 例（含 30s 压测 + 帧级 golden）、PMU e2e 6 例（含 30s 长跑）、非阻塞探针 2 例；交付与验证见方案 §十一） |
| [2026-12-13-ethercat-integration-design.md](designs/2026-12-13-ethercat-integration-design.md) | EtherCAT 南向采集插件设计 v2（范围已收窄）：协议栈**复用 ethercrab 0.7.1**（纯 Rust，进程内直用，不自研协议库、不做侧车与 IPC、simulator 不做 EtherCAT 仿真）；端对端唯一对端 = `../Protocol-Research/KickCAT` 从站仿真（pin `cb853f8`，CeCILL-C 仅测试不链接进产品）；含 ethercrab **数据读写缺口清单 G1–G7**（位级 PDO 打包、>4B SDO normal/segmented 读写、segmented upload 头长 bug、ESI 映射来源、类型覆盖、错误分类、停机与邮箱竞态、看门狗）、点表 schema（`ecat:{slave}:{i|o}:{byte}[.{bit}]` + `sdo:` 通道 + 六道校验闸）、Lane A/B/C 测试通道（无 root 的 relay 为默认）、「KickCAT 能力 → 我方处置」对标矩阵与可证伪的差分对测定义、T0–T9 实施状态 | **已实施**（2026-12-13；T0–T9 全执行：插件主体 + relay + 32 例 e2e（含 §6.3.5 故障注入）+ C++ 主站差分；Lane A 未跑、CI EtherCAT job 未远端实跑，见文档 §11）
| [2026-12-11-history-chronix-compaction-convergence-plan.md](designs/2026-12-11-history-chronix-compaction-convergence-plan.md) | Chronix compaction 收敛性修复计划：10h 未通过的根因再定位——同层混尺寸使 601 个候选任务中 308 个成为“大段 + 1 个小跟班”、占 97.6% 内存足迹，单轮只服务 1 个组、吞吐塌约 10 倍；卡死对（compaction 失败 2,934）只是症状。方案 S+C+A：只合并 id 相邻且尺寸相近的段、软目标 T=C/2 + 硬上限 C、相邻两段超限即终态（另加拒绝备忘）；含 planner 完整代码、测试清单、T0–T8 与停点、模型推演数据（未验证） | **待实施**（2026-12-11 已批准：S+C+A、R=4；T0–T8 按序执行，每段停点汇报；未动代码） |
| [2026-12-10-southbound-protocol-plugins-implementation-plan.md](designs/2026-12-10-southbound-protocol-plugins-implementation-plan.md) | 南向四协议采集插件（iec104/melsec/dlms/fins）实施计划：框架约束 C-1~C-11 与库约束 L-1~L-14 逐条对源码核实（含 `iec104` 库 drop 后接收任务常驻的实测缺陷）、四插件点表语法与配置、测试策略（simulator 真对端为协议层唯一权威，2026-12-12 修订取消手写 mock）、T0–T13 的 TDD 任务清单（每任务写明预期失败输出）；已走通 T0–T13（TDD + 编译面 + simulator e2e + 不阻塞 worker 探针 + 收尾门禁） | **已实施**（T0–T13 全部执行：`ADDR_VALUE_APPS` 先红后绿；四依赖/五 feature 与 chronix 关闭验证通过；melsec 读写路径 32 单测与 simulator e2e 6 用例全绿（含 4E）；fins UDP/TCP 读写、双字序与停机 23 单测 + simulator e2e 8 用例全绿；dlms 关联/with-list/写/重关联 13 单测 + simulator e2e 3 用例全绿；iec104 ASDU/总召/读投递/写回执/生命周期 20 单测 + simulator e2e 4 用例全绿；四插件不阻塞 worker 探针 4 用例全绿；运行时默认/插件档自检通过；代码未提交） |
| [2026-12-10-southbound-protocol-library-selection.md](designs/2026-12-10-southbound-protocol-library-selection.md) | 南向协议客户端库选型结论：FINS（生态唯一 `omron-fins`）/ DLMS（4 候选，`spodes-rs` 因 GPL-3.0 排除，选 `dlms-cosem-kit`）生态均无现成 async 客户端；但两条 sans-I/O 路线已实测跑通——FINS 复用库的纯字节编解码 + 自建 tokio 传输（UDP 与 TCP）、DLMS 用库的 sans-I/O `ClientSession` + 自建 tokio 传输（含 with-list 批量读）；库选型不变，改变的只是用法 | **已实施**（2026-12-10；探针验证，未入库代码） |
| [2026-12-10-southbound-protocol-probe-findings.md](designs/2026-12-10-southbound-protocol-probe-findings.md) | 阶段 0 协议探针实测结论：四客户端库对 simulator 服务端的连接·读·写·回读；逐协议库限制（104 无总召方法且 `Asdu::parse` 不适用系统命令；FINS/DLMS 为同步 API；写入受已映射 extent 限制；DLMS `access` 默认只读）与跨协议共性约束；含 MELSEC 实为 async 库的更正 | **已实施**（2026-12-10；探针验证，未入库代码） |
| [2026-12-10-southbound-protocol-plugins-plan.md](designs/2026-12-10-southbound-protocol-plugins-plan.md) | 南向工业协议采集插件开发计划（上位）：缺口分析（simulator 已备 10 协议服务端，rs-iot 缺对应客户端）、开发规范要点、裁决项 D1–D9、四阶段排期、明确划界（不做 101/BACnet/DNP3/OPC DA）；逐协议实施见实施计划 | **已实施**（2026-12-12 四协议全部落地；明细见实施计划） |
| [2026-12-09-history-chronix-optimization-plan.md](designs/2026-12-09-history-chronix-optimization-plan.md) | rs-iot + Chronix 优化方案与实施计划：批次 A–F（flush 解耦/反压观测/读 shape 基准/10h 重跑验收/WAL 三档+jemalloc 部署+profile B/last_value），每批含 RED→GREEN 与停点；含退出判据；取代收敛计划 §8.4 的处理顺序 | **部分实施**（A–C、F 已落地；D 的 10h 验收已跑但未通过：`max_group` 190、compaction 失败 2,934，根因见 §8.9/§8.10，修复见收敛性修复计划；E2/E3 待执行） |
| [2026-12-09-history-chronix-data-model-and-tuning-design.md](designs/2026-12-09-history-chronix-data-model-and-tuning-design.md) | Chronix 数据建模与调参设计（v3）：应用场景驱动的 measurement 粒度/shard/flush/compaction 设计、剪枝四层次与读放大公式、写反压的真实边界、size-tiered Tiny 层"不毕业"机制与 flush 阈值下界公式、TDengine"一设备一表"对照与借鉴矩阵、10h 80k/s 长跑 `max_group=184` 实证、`[history]` 参数外置提案、按依赖排序的改进路线 | **部分实施**（批 A/B flush 解耦、参数外置与反压观测已落地；读 shape 基线已采集；last_value 已接入） |
| [2026-12-05-history-chronix-linux-stability-report.md](designs/2026-12-05-history-chronix-linux-stability-report.md) | Chronix Linux 稳定性阶段报告：功能迁移、隔离 staging、30min/2h 长稳、RSS/compaction 观测与遗留项 | **部分实施**（B0–B5 通过；长稳治理见收敛计划） |
| [2026-12-05-history-chronix-memory-and-segment-convergence-plan.md](designs/2026-12-05-history-chronix-memory-and-segment-convergence-plan.md) | Chronix 混跑内存治理与段数收敛：RSS 超预算根因、全局资源治理、生产/压力双 profile、S1-b 条件触发、S3-4b 长期段数门禁；含 DEV-1…DEV-18、长期风险分级与可复现测试入口 | **部分实施**（S0–S4 已实施；80k/s 2h 通过；30 天/profile B/WAL 1GiB 待验证） |
| [2026-12-03-history-chronix-migration-design-review.md](designs/2026-12-03-history-chronix-migration-design-review.md) | Chronix 迁移设计审查：6 个 P0 + 10 个 P1 + 事实勘误；**v2 已逐条关闭**，附复核矩阵 | **评审：已关闭** |
| [2026-12-03-history-chronix-migration-design.md](designs/2026-12-03-history-chronix-migration-design.md) | 历史引擎迁移到 Chronix v2：D1–D10 决策、schema/转义/桶/partial insert/cardinality、配置/遥测/错误矩阵、P0–P5 任务与门禁；§20.6–20.9 记录 fork P0 复核、P4 e2e 与 P5 切换 | **已实施（P0 十条门禁全过；P1–P5 完成）** |
| [2026-12-03-history-engine-replacement-research.md](designs/2026-12-03-history-engine-replacement-research.md) | 历史引擎替换选型调研：Rust 嵌入式 / 外部独立 / ReductStore 专项；结论已被 Chronix fork 裁决取代 | **已被取代：Chronix fork（2026-12-04）** |
| [2026-08-06-lua-script-collector-design.md](designs/2026-08-06-lua-script-collector-design.md) | Lua 脚本采集系统完整设计（luaClient，M10） | 已实施 |
| [2026-08-10-packet-trace-design.md](designs/2026-08-10-packet-trace-design.md) | 报文 trace 开关（P1 子系统 2，阶段 1） | **部分实施**（阶段 2 后置） |
| [2026-08-10-log-ringbuffer-design.md](designs/2026-08-10-log-ringbuffer-design.md) | 日志 ring buffer（P1 子系统 3） | 已实施 |
| [2026-08-11-ai-agent-integration-v3-design.md](designs/2026-08-11-ai-agent-integration-v3-design.md) | AI Agent 集成 v3：独立 API Gateway 程序（v1/v2 已归档） | 已实施 |
| [2026-08-17-eip-client-design.md](designs/2026-08-17-eip-client-design.md) | eipClient：罗克韦尔 AB EtherNet/IP 南向插件（rust-ethernet-ip 1.2.0） | 已实施（真机待验） |
| [2026-08-18-multi-system-gateway-design.md](designs/2026-08-18-multi-system-gateway-design.md) | 多系统网关分层：gateway-core 通用引擎 + rsiot-gateway 薄组装 | **待实施** |
| [2026-08-18-lua-script-system-evolution-design.md](designs/2026-08-18-lua-script-system-evolution-design.md) | Lua 脚本系统演进：多角色脚本平台 v0.8（阶段 A/B/C/D 已实施） | **已实施**（A/B/C/D 全部已合入 master，2026-10-27 核实） |
| [2026-08-19-lua-script-system-stage-a-plan.md](designs/2026-08-19-lua-script-system-stage-a-plan.md) | 阶段 A 实施计划：13 task TDD（lua_core/护栏/stdlib/manifest/源仓） | **已实施** |
| [2026-08-20-lua-script-system-stage-b-plan.md](designs/2026-08-20-lua-script-system-stage-b-plan.md) | 阶段 B 实施计划：12 task（luaNorth/Sink 接线/mqtt-north 契约/secret/cloud 配方/透传 spike-2） | **已实施** |
| [2026-08-20-lua-script-system-stage-c-plan.md](designs/2026-08-20-lua-script-system-stage-c-plan.md) | 阶段 C 实施计划：9 task（luaTransform 订阅型/EventBus 带值/subscribe 过滤/自环防护/on_timer/rhai 冻结） | **已实施**（已合入 master） |
| [2026-08-21-alarm-minimal-loop-design.md](designs/2026-08-21-alarm-minimal-loop-design.md) | 告警最小闭环设计（Q12 独立 spec：fire/clear 跨角色能力 + lux alarms + SSE/REST，不建独立角色壳） | **已实施**（随阶段 D 已合入 master） |
| [2026-08-21-lua-stage-d-plan.md](designs/2026-08-21-lua-stage-d-plan.md) | 阶段 D 实施计划（评估收窄：安全最小集 M3+TLS/告警 Q12/清偿批/串口 open 异步安全/upstream 发布准备） | **已实施**（已合入 master） |
| [2026-08-21-api-doc-frontend-gap-closure-plan.md](designs/2026-08-21-api-doc-frontend-gap-closure-plan.md) | REST 文档与前端 UI 缺口补齐计划（5 端点文档/apitest 按钮/secret·stdlib·写命令三 UI + vitest） | **已实施**（已合入 master `736333f`） |
| [2026-08-21-self-monitor-device-plan.md](designs/2026-08-21-self-monitor-device-plan.md) | rs-iot 自监控设备计划（selfMonitor：rsiot 设备 20 只读+3 可写标签（2026-08-30 起；原 17 只读）/删 sim1 demo/hwid 覆盖键） | **已实施**（已合并 master，2026-10-27 核实） |
| [2026-08-21-device-ownership-design.md](designs/2026-08-21-device-ownership-design.md) | 设备归属模型设计（dev2inst 软关联/SampleSender 拦截/级联闭环 + lux 非 loopback 强制认证 + secrets AEAD + devices 死表废弃） | **部分实施**（T1-T4 归属闭环已实施） |
| [2026-08-21-device-ownership-plan.md](designs/2026-08-21-device-ownership-plan.md) | 设备归属 + lux/RESP 收口 + secrets 加密实施计划（8 task） | **已实施**（已合并 master，2026-10-27 核实） |
| [2026-08-23-startinst-double-start-plan.md](designs/2026-08-23-startinst-double-start-plan.md) | startinst 唯一启动守卫实施计划（活跃态二次启动 409，修幽灵双任务） | 已实施 |
| [2026-08-23-rtdata-subscribe-plan.md](designs/2026-08-23-rtdata-subscribe-plan.md) | 实时数据订阅接口实施计划（OPC UA 式：snapshot 全量 + 周期 datachange，SSE，外部客户端） | 已实施 |
| [2026-08-24-history-storage-master-plan.md](designs/2026-08-24-history-storage-master-plan.md) | 历史时序存储总设计（历史文档）：三层开关/ADR 全表 D1-D11/Phase 1b-5 路线/tsink 语义陷阱/fork backlog/实测基线附录 | **已被取代**（tsink 引擎已由 Chronix 取代；保留 Phase 1b–3 实施记录） |
| [2026-08-25-device-model-registry-plan.md](designs/2026-08-25-device-model-registry-plan.md) | 设备模型注册表实施计划（devmodels/devreg/discoveries + 四期 M-1~M-4 TDD + 现状处置清单 + 新会话执行指引） | 已实施（M-1~M-4 全并） |
| [2026-08-24-tag-registry-plan.md](designs/2026-08-24-tag-registry-plan.md) | 标签/设备元数据统一存储实施计划（Tag Registry：lux tags 表 + 三路径登记 + REST，历史存储前置地基） | 已实施（tags 表已于 M-4 退役，演进见 [2026-08-25-device-model-registry-plan.md](designs/2026-08-25-device-model-registry-plan.md)） |
| [2026-08-25-history-write-path-plan.md](designs/2026-08-25-history-write-path-plan.md) | 历史写路径实施计划（Phase 1b：tsink path 依赖/L1-L3 三层开关/engine D6 组装/单写线程 deadband+去重+lane/四门禁 e2e 验收记录） | **已实施**（master aedd1cf，2026-08-25；四门禁全过） |
| [2026-08-25-history-read-subscribe-plan.md](designs/2026-08-25-history-read-subscribe-plan.md) | 历史读路径+KSUB 订阅升级实施计划（Phase 2：/api/v1/history raw+downsample/503 矩阵/RtdataWatchService dirty-set/双 impl 等价） | **已实施**（feat/history-read-sub，2026-08-25） |
| [2026-08-26-history-review-fix-plan.md](designs/2026-08-26-history-review-fix-plan.md) | 历史存储 Phase 1/2/3 审查修复计划（High×5 + Medium×11 全修，Low×17 延后登记） | **已实施**（2026-08-26 收口） |
| [2026-08-26-nonbreaking-quality-batch-plan.md](designs/2026-08-26-nonbreaking-quality-batch-plan.md) | 非破坏性质量修复包（B1-B7，审计后续） | **已实施**（2026-08-26 收口） |
| [2026-08-26-p0-p1-bugfix-plan.md](designs/2026-08-26-p0-p1-bugfix-plan.md) | P0+P1 九项 BUG 修复计划（P0×1 + P1×8） | **已实施**（2026-08-26 收口） |
| [2026-08-26-schema-compile-tagkey-plan.md](designs/2026-08-26-schema-compile-tagkey-plan.md) | C1-C3：schema 默认值单源 / 默认编译面收敛 / tag_key 串扰修复 | **已实施**（2026-08-26 收口） |
| [2026-08-29-history-100k-improvement-plan.md](designs/2026-08-29-history-100k-improvement-plan.md) | tsink 10 万点容量与可靠性治理总账（R2-R5 四轮 + N5-N9；含 pressure 工件结论） | **已实施**（结论见 §五-K） |
| [2026-09-01-history-round3-chunk-passthrough-plan.md](designs/2026-09-01-history-round3-chunk-passthrough-plan.md) | tsink R3：chunk 直通（恢复吞吐 + N7 收口） | **已实施**（结论见 08-29 总账 §五-G） |
| [2026-09-02-history-round4-n8-flush-verify-race-plan.md](designs/2026-09-02-history-round4-n8-flush-verify-race-plan.md) | tsink R4：N8 flush verify 对 compaction 替换的容忍语义 | **已实施**（结论见 08-29 总账 §五-I） |
| [2026-09-03-history-round5-p3-watermark-eviction-plan.md](designs/2026-09-03-history-round5-p3-watermark-eviction-plan.md) | tsink R5：P3 水位粗判（消维护拍全量扫） | **已实施**（结论见 08-29 总账 §五-K） |
| [2026-10-27-architecture-optimization-review.md](designs/2026-10-27-architecture-optimization-review.md) | 架构优化评估（9 项议题：依赖可复现/丢数据总账/bind 类型化/effective 扇入/热路径/api 分层/协议骨架/配置面/Sample 分配）+ 实施顺序与"不建议做"清单 | **部分实施**（2026-11-25 落地第 2、5 项：主链路守恒账、write_batch 去 clone；其余 7 项待裁决） |
| [2026-10-27-external-plugin-config-push-v3-design.md](designs/2026-10-27-external-plugin-config-push-v3-design.md) | 外部插件配置下发升级（ConfigPush v3）：补 `app_config`/`devices[].bind` 两层下发 + 版本集合协商 + 凭证解析下发 + 不变量与不做什么清单 | **已实施**（批次 1+2；批次 3 可选未做） |
| [2026-08-26-history-phase3-governance-plan.md](designs/2026-08-26-history-phase3-governance-plan.md) | 历史存储 Phase 3 余项收口实施计划（治理 metrics 7 新 family/HistoryTelemetry 内存水位/前端历史查询面板/init_failed+栈溢出双 e2e/浏览器嵌入实测七项+2 bug 修复） | **已实施**（feat/history-phase3，2026-08-26） |
| [2026-08-26-history-review-fix-plan.md](designs/2026-08-26-history-review-fix-plan.md) | 历史存储 Phase 1/2/3 审查修复计划（High×5 + Medium×11 全修；Low×17 延后 backlog） | **已实施**（2026-08-26，b81ce26 收口） |
| [2026-08-26-nonbreaking-quality-batch-plan.md](designs/2026-08-26-nonbreaking-quality-batch-plan.md) | 非破坏性质量修复包（审计后续 B1-B7：写失败可见性/默认端口等） | **已实施**（2026-08-26，8605980 验收回填） |
| [2026-08-26-p0-p1-bugfix-plan.md](designs/2026-08-26-p0-p1-bugfix-plan.md) | P0+P1 九项 BUG 修复计划（routes_lua minimal 门控 + 八项修复） | **已实施**（2026-08-26，27dd53b 验收回填） |
| [2026-08-26-schema-compile-tagkey-plan.md](designs/2026-08-26-schema-compile-tagkey-plan.md) | schema 默认值单源 / 默认编译面收敛 / tag_key 串扰修复（C1-C3） | **已实施**（2026-08-26，3a25959 验收回填） |
| [2026-08-27-model-extension-slot-design.md](designs/2026-08-27-model-extension-slot-design.md) | 设备模型域扩展性设计（DeviceModel/TagTemplate 开放扩展槽）：flatten 语义/wire 形态/`x_` 键契约与毕业机制/报警外置与存储梯度定位边界/场景驱动演进路线 | **已实施**（扩展槽+键契约+读透出面：REST 校验/MCP 两读工具/前端只读展示） |
| [2026-10-30-screen-versioning-design.md](designs/2026-10-30-screen-versioning-design.md) | 画面/主题文档版本管理与并发控制（routes_meta 演进）：`sv:` 键族 + 内容判重 + if_version 乐观锁 + rollback + SSE screen 事件 + embedded 无事务的失败矩阵 | **已实施**（166fe25/40698d4；2026-10-30 复审修复：锁序/回滚 no-op/错误路径） |
| [2026-10-30-screen-versioning-plan.md](designs/2026-10-30-screen-versioning-plan.md) | 画面/主题版本管理实施计划（P0 第 1 轮 TDD 任务表 A1~A9 + 开工基线漂移记录） | **已实施**（166fe25/40698d4：11 组测试 + §6 六实测全符） |
| [2026-11-01-layering-coupling-review.md](designs/2026-11-01-layering-coupling-review.md) | 分层耦合专项：实测 10 模块强连通分量 → 切三条类型回边（InstState/LogEntry/ModelError 上移）+ 分层门禁 `scripts/check_layers.py` + plugin→history / api→lua_core 收口 | **已实施**（2026-11-01） |
| [2026-11-01-plugin-audit-fix-plan.md](designs/2026-11-01-plugin-audit-fix-plan.md) | 内置插件审查修复跟踪（10 插件 28 项真 BUG：四协议 I/O 超时/RTU 串扰/eip 位寻址+panic/luaTransform 饿死/luaNorth 等待环/静默写 0 拒写/sidecar 日志与注册竞态等）+ 定性不修清单 | **已实施**（A~H 八批 + 门禁全绿） |
| [2026-11-01-protocol-semantics-audit.md](designs/2026-11-01-protocol-semantics-audit.md) | 协议插件协议语义审查台账（Modbus/OPC UA/S7/EtherNet/IP 73 条）：逐条定级 + 框架/插件/上游库归责 + 库源码与探针证据；含 HMI 写通道失效、S7 重连风暴与写应答丢弃、EIP 批量失败不重连、OPC UA 60s 阻塞等 | **已实施**（a27328b/a4b6c1b；未闭环项见 §9.2） |
| [2026-11-04-plugin-kernel-evolution-design.md](designs/2026-11-04-plugin-kernel-evolution-design.md) | 插件内核演进（轻量·优雅·可演进）：统一 descriptor/runtime/catalog；schema 配置、sidecar 2.1、托管进程、SDK/conformance、能力与健康面 | **讨论中**（draft；P0-P2 未实施。2026-11-25 部分裁决：WASM、runtime trait、能力闭集、SDK 不做，其余目标待裁决） |

## ops/ — 部署与运维（怎么跑起来）

| 文档 | 说明 | 状态 |
|---|---|---|
| [mole-reverse-proxy.md](ops/mole-reverse-proxy.md) | mole 反代编排运维手册：部署清单、双 token 语义（server_token=REST / node_token=接入）、安全门禁、故障处置、真实联调记录（R1.6） | 活文档 |
| [history-100k-tuning.md](ops/history-100k-tuning.md) | 10 万点位历史链调优：参数配方、门禁判据、优雅关停与积压治理 | 活文档 |
| [deploy-gateway-and-mcp.md](ops/deploy-gateway-and-mcp.md) | AI 集成三件套（gateway/mcp/reasonix）现场部署 | 活文档（gateway 单 crate；分层设计未实施） |
| [reasonix-version-compat.md](ops/reasonix-version-compat.md) | reasonix 版本兼容性权威源：v1.25.3（field-kit 基线）/ v2.35.0（端到端实测）/ v2.58.1（代码核对）——兼容面/断裂面/各版本部署差异 | 活文档 |
| [field-e2e-windows.md](ops/field-e2e-windows.md) | Windows 真实工厂级测试场完整手册（配套 `field-kit/`） | 活文档 |
| [lux-upstream-sync-strategy.md](ops/lux-upstream-sync-strategy.md) | lux 上游同步与本地补丁维护策略、风险与应急恢复；CI 可达性（GitHub 私有镜像 `viccom/lux`、检出布局、只读 deploy key `LUX_DEPLOY_KEY`） | 活文档 |
| [iot-demo-limit-alarms.md](ops/iot-demo-limit-alarms.md) | iot-demo 限值报警（limit_alarm transform）运维说明：数据流、阈值表、启动对账、实例复建与历史读阻塞处置 | 活文档 |
| [frontend-v2-cutover.md](ops/frontend-v2-cutover.md) | 前端 v2 阶段 B 切换记录（AUV2-CLOSE-2）：v1 回退备份、gateway rust-embed 切换、验收/回滚/v1 归档步骤与实施记录；含 CLOSE-1 日志窗口与市场 B 级裁决记录 | 活文档（2026-12-28 已执行） |
| [releases/2026-08-20-lua-stage-a.md](ops/releases/2026-08-20-lua-stage-a.md) | 发布说明：Lua 阶段 A（机制地基）——升级必读/新能力/已知限制 | 已发布 |
| [releases/2026-08-20-lua-stage-b.md](ops/releases/2026-08-20-lua-stage-b.md) | 发布说明：Lua 阶段 B（北向突破）——luaNorth/secret/cloud 配方/透传 | 已发布（已合并 master，2026-10-27 核实） |
| [releases/2026-08-21-lua-stage-c.md](ops/releases/2026-08-21-lua-stage-c.md) | 发布说明：Lua 阶段 C（数据加工）——luaTransform/EventBus 带值/自环防护/rhai 冻结 | 已发布（已合并 master，2026-10-27 核实） |
| [releases/2026-08-21-lua-stage-d.md](ops/releases/2026-08-21-lua-stage-d.md) | 发布说明：Lua 阶段 D（安全与告警）——M3 回显遮蔽/TLS 选项/告警最小闭环/串口 open 行为变化 | 已发布（已合并 master，2026-10-27 核实） |
| [releases/2026-08-21-self-monitor.md](ops/releases/2026-08-21-self-monitor.md) | 发布说明：rs-iot 自监控设备——rsiot 设备 20 只读+3 可写标签（2026-08-30 起；原 17 只读）/sim1 demo 移除（升级注意）/hwid 覆盖键 | 已发布（已合并 master，2026-10-27 核实） |
| [releases/2026-08-22-device-ownership.md](ops/releases/2026-08-22-device-ownership.md) | 发布说明：设备归属模型——dev2inst 软关联/级联闭环/非 loopback 强制认证（升级必读）/secrets 加密/devices 死表提示 | 已发布（已合并 master，2026-10-27 核实） |

## docs 根级

- [architecture.md](architecture.md)：架构详解（数据流/模块职责/lux 布局/环境依赖/2026-10-27 审查结论）——AGENTS.md 项目地图的展开版
- [conventions/documentation.md](conventions/documentation.md)：文档宪法（分域/命名/状态机/索引/校验）

## docs 之外的文档

- 根 [README.md](../README.md)：项目门面（特性/构建/里程碑）；[AGENTS.md](../AGENTS.md)：AI 协作指令 + 项目地图（引用本索引大部分文档）
- 代码就近 README：[examples/lua-scripts/](../examples/lua-scripts/README.md)、[examples/ext-plugin-python/](../examples/ext-plugin-python/README.md)、[examples/ext-plugin-opcda-go/](../examples/ext-plugin-opcda-go/README.md)、[field-kit/](../field-kit/README.md)、[scripts/capacity-bench/](../scripts/capacity-bench/README.md)（插件级容量压测工具箱）、[scripts/history-bench/](../scripts/history-bench/README.md)（Chronix 历史引擎压测）
- [frontend-v2/README.md](../frontend-v2/README.md)：管理台 v2 工程说明；待补：`crates/rsiot-mcp`、`crates/rsiot-gateway` 各自的 README

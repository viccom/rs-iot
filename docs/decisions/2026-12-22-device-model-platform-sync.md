# rs-iot 消费设备模型平台：托管只读、版本物化与 pin

> **状态**：partially-implemented（P0–P2 与 P3 契约级测试已落地；T3.3 真实部署人工联调待现场）
> **日期**：2026-12-22
> **实施**：2026-12-23 完成 P0（`Provenance`/`semantic`/`comm_profiles`/`business_fields`、校验、存量零迁移）、P1（`set_models_batch`、`model/sync.rs`、`routes_sync` 五端点、只读闸、`model_sync_e2e`）与 P2（前端只读态/徽标/外链、`devreg/retarget`、批量升级向导与重启提示）；同日深度审查修复：`devmodel/update` 拒绝 provenance 注入、进程内注册表写锁串行化读-判-写、`retarget` 幂等 `skipped`、平台 `source_url`、前端统一错误体解析与组件级测试；P3 完成 T3.1 跨仓投影 golden（平台 TestApp 实际 bundle 快照 → rs-iot apply/status e2e）与 T3.2 MCP 平台元数据原样透传测试
> **代码**：`src/model/types.rs`、`src/model/validate.rs`、`src/model/store.rs`、`src/model/sync.rs`、`src/api/routes_sync.rs`、`src/api/routes_model.rs`、`src/api/routes_discovery.rs`、`src/api/routes_devreg.rs`、`src/api/mod.rs`、`crates/rsiot-mcp/src/server.rs`、`frontend/src/lib/devmeta.ts`、`frontend/src/stores/devreg.ts`、`frontend/src/components/devmeta/ModelForm.vue`、`frontend/src/views/DeviceModels.vue`
> **测试**：`tests/model_sync_e2e.rs`、`tests/model_sync_projection_e2e.rs`、`tests/fixtures/sync_projection.json`、`tests/model_registry_e2e.rs`、`src/model/types.rs` / `src/model/validate.rs` / `src/model/store.rs` / `src/model/sync.rs` 内单测、`crates/rsiot-mcp/src/server.rs` 内契约测试、`frontend/src/lib/devmeta.test.ts`、`frontend/src/stores/devreg.test.ts`、`frontend/src/components/devmeta/ModelForm.test.ts`、`frontend/src/views/DeviceModels.test.ts`
> **遗留**：P3 T3.3 真实部署人工验收（平台同步器 CLI 下发真实 bundle、现场 `sync/status` 核对）；其余已落地
> **关联**：[元数据唯一来源决策](2026-08-25-device-model-registry.md)（本决策在其宪法原则内划出「平台托管」子集，不推翻它）、[扩展槽决策](2026-08-27-model-extension-slot.md)（`x_` 透传是平台扩展字段的承载面）、[分期实施计划](../designs/2026-12-22-device-model-platform-sync-plan.md)
> **契约权威源**：平台仓库 `device-model-platform` 的 `docs/designs/2026-12-22-platform-architecture.md` §四（bundle 格式、版本规则、投影裁剪、错误码语义）。本文只定 **rs-iot 消费侧**的行为；两边冲突时以平台契约为准，并回改本文。

## 1. 问题

外部设备模型平台（型号库）已经立项。rs-iot 作为消费方，要回答三个问题：

1. **两个出生地怎么不打架**——平台与 rs-iot 都能改模型时，谁是主？
2. **rs-iot 会不会被平台绑死**——现场断网、平台下线、或用户根本不用平台时，rs-iot 还能不能独立建模、独立运行？
3. **存量配置怎么办**——已落在 lux 的 `devmodels` / `devreg` 要么原样可用，要么有确定的升级路径。

平台的内部决策（型号库定位、身份体系、版本触发、投影编译）不在本文重复，见平台仓库的决策与架构文档。

## 2. 决策

**D1 权威边界：`devmodels` 可托管，`devreg` 永远全本地。**
- 平台同步过来的 `DeviceModel` 在 rs-iot 内**只读**（改不了、删不了）。
- rs-iot 自己建的模型**完全可编辑**，行为与今天逐字节一致。
- `DeviceEntry`（devreg）**永远本地**：建设备、绑实例、改现场参数都不需要平台。
- 推论：rs-iot 的独立性不依赖平台；平台挂了不影响采集（模型已物化在 lux）。

**D2 版本物化：`model_id = <model_code>@<revision>`，同步只增不改。**
- 平台的一个已发布版本 → rs-iot 的一个独立 `model_id`（如 `acme-dtz341@3`）。
- 同一 `model_code` 的 v2 与 v3 在 rs-iot 内**并存**，互不影响。
- 同步端点**只做插入**，永不改写已有版本——从结构上保证「同步不会改掉一台正在采集的设备的点表」。
- 旧版本由平台发 `retire` 清理，rs-iot 用现有引用守卫拒绝删还在用的。
- `DeviceModel` 新增可选字段 `provenance`、`comm_profiles`、`business_fields`；`TagTemplate` 新增可选 `semantic`。全部 `serde(default, skip_serializing_if = "Option::is_none")`，平台 wire 已知字段落具名字段、不落 `extra`（`extra` 仍只允许 `x_*`）。
- `provenance.source_url` 由平台配置 `server.public_url` 时写入（`/api/v1/models/<model_code>`），rs-iot 只做 http(s) 安全校验与展示；未配置则省略。

**D3 pin 语义：设备引用具体版本，新建默认取最新已发布。**
- `DeviceEntry.model` 指向 `model_code@revision`，不指向「最新」。
- 新建设备时默认填「该 `model_code` 的最新已发布 revision」，用户可改。
- 升级 = 显式把设备从旧版本指向新版本（retarget），可批量、可灰度、可回滚；**不存在隐式 float**。

**D4 只消费编译产物，不消费平台 schema。**
- 平台侧定义并版本化命名投影（如 `rs-iot-edge@3`）；rs-iot 只声明订阅哪个，不自己写过滤规则。
- 投影内容 = 有 addr 的 tag + `data_type/rw/props` + `params` + `semantic` + 通讯默认参数；资料、业务扩展、条码规则不下发。
- 需要随模型走的扩展走 `extra` 的 `x_` 键透传（既有机制），宿主不解释。
- 好处：平台 schema 怎么演进都不影响 rs-iot；`模型版本 + 投影版本 → rs-iot devmodel JSON` 是确定性的，多站点可逐字节对齐、可审计、可复现。
- **hash 口径**：`content_hash` 由平台对编译模型 JSON（去 provenance）计算；同步器与 rs-iot 入口对**原始 bundle JSON** 复核，rs-iot 不基于本地 `DeviceModel` 重序列化重算（本地缺省字段会补 `null`、`TagProps` 多字段），`provenance.content_hash` 原样保存用于幂等/冲突比较。
- envelope `attachments`（资料 / profile 定义）不进入 rs-iot V1；rs-iot 只消费 `models[]`。

**D5 端点与闸门。**
- 新增 `POST /api/v1/sync/apply`（幂等、只增）、`sync/adopt`（收编存量）、`sync/detach`（脱管转本地）、`sync/retire`（删未引用版本）、`GET /api/v1/sync/status`（回读）。
- `sync/adopt` 为**替换式收编**：仅对已存在且 `model_id == source_id@revision` 的本地记录，用平台 bundle 模型替换并挂 provenance（先校验原始 JSON hash + 引用设备仍合法）；旧本地 id 不原地改名，迁移走平台模型 + 显式 `devreg/retarget`（P2）。
- 既有写端点加闸：`devmodel/set` 拒绝携带 provenance 的请求体；`devmodel/update` 目标为平台托管 → 409、请求体携带 provenance 的本地模型更新 → 400；`devmodel/delete` 遇平台托管记录 → 409；`discovery/adopt` 写平台托管模型 → 409（否则发现队列会绕过只读闸）。
- 注册表写路径持进程内异步写锁串行化「读-判-写」：apply 的幂等/不可变判定、adopt 的引用预检、retire/detach 的托管状态判定、create-only 与 retarget 不再与并发请求交错；跨进程仍由 lux 最终一致。
- 冲突一律显式：同 id 的本地记录未被 `adopt` 前，同步绝不覆盖。

**D6 兼容：新增字段全部 `serde(default)` + 空不序列化，存量零迁移。**
- 存量 JSON 没有 `provenance`/`comm_profiles`/`business_fields`/`semantic` → 读入即「本地记录」→ 完全可编辑；写回不产生任何新键，wire 逐字节不变。
- 唯一的「迁移」是**可选的收编**：平台建 `code@revision` 模型 → 同步 → 同 id 本地记录用 `adopt` 替换收编（或新 id 直接 `apply` + `devreg/retarget`）。不做这步，rs-iot 照常独立运行。
- **回滚**：旧二进制把新字段收进 `extra`，读/展开继续可用；写平台模型会被旧 `validate_model` 的 `x_` 键检查安全拒绝；旧二进制没有只读闸，平台同步启用期间不要回滚旧二进制做写入。

**D7 条码不在 rs-iot 职责内。**
- 设备条码 / 序列号的解析与检索属平台与现场工具；rs-iot 只接收「已定位到的模型 + 现场参数」，不做扫码识别。

## 3. 边界与职责矩阵

| 数据 / 操作 | 平台托管 | 本地可写 | 说明 |
|---|---|---|---|
| `DeviceModel`（含 tags / params / props） | 只读 | — | 型号库是跨项目资产 |
| `DeviceEntry`（devid / params / overrides） | — | 可写 | **全本地**，平台不管设备个体 |
| `DeviceBinding.bind` / `app_config` | — | 可写 | unit id / IP / 串口是现场参数 |
| 采集实例建 / 启 / 停 | — | 可写 | 运行时生命周期 |
| 本地自建模型与设备 | — | 可写 | rs-iot 独立可用 |
| 模型版本升级（retarget） | — | 可写 | 显式批量，见 D3 |

## 4. 备选与否决

| 备选 | 否决理由 |
|---|---|
| 平台直接读写 rs-iot 的 lux | 耦合死；多站点 / 离线场景解不开；破坏「唯一出生地」 |
| rs-iot 消费平台 schema（而非编译产物） | 平台 schema 演进会绑死 rs-iot 版本 |
| 设备引用 float 到最新版本 | 平台发新版会静默改变现场点表，工业现场不可接受 |
| 同步就地更新已有版本 | 会改写正在采集的设备的点表 |
| 平台与 rs-iot 双写（都能改） | 直接违反元数据唯一出生地（2026-08-25 宪法原则） |
| `DeviceEntry` 也由平台托管 | 平台不管设备个体；且会把只读面扩大一倍、现场改参数都要走平台 |

## 5. 兼容性与不破坏性声明

- **存量零迁移**：`provenance` 缺省即本地；老数据读入、编辑、写回全程不产生新键。
- **不碰的核心路径**：`tag_key`、pipeline、rtdata、`model::expand`、`model::cache`（同步后复用既有 `reload` 刷新 effective）。
- **可逆**：`detach` 把任意平台托管模型转回本地可编辑副本；平台不可用时可整站脱管继续运行。
- **不引入运行时平台依赖**：同步是配置面的一次写入，不是运行时调用。

## 6. 重新评估的触发条件

- 平台需要**双向**（如发现队列回平台建模）→ 新决策，不在本决策内。
- 需要「换型号不改画面」的**语义别名层**（rtdata / SSE 层）→ 独立立项；本期只落 `semantic` 字段的透传。
- 平台要管**设备个体** → 推翻 D1，必须新决策。
- 出现第二个模型来源（厂商云 / 对等同步）→ 扩展 `provenance.source`，闸门逻辑按 source 分策略。

## 7. 关联文档

- 实施计划（P0–P3 任务、契约引用、错误矩阵）：[2026-12-22-device-model-platform-sync-plan.md](../designs/2026-12-22-device-model-platform-sync-plan.md)
- 元数据唯一来源原则：[2026-08-25-device-model-registry.md](2026-08-25-device-model-registry.md)
- 扩展槽与 `x_` 键契约：[2026-08-27-model-extension-slot.md](2026-08-27-model-extension-slot.md)
- 平台侧决策与契约：`device-model-platform` 仓库 `docs/decisions/2026-12-22-platform-scope-identity-versioning.md` 与 `docs/designs/2026-12-22-platform-architecture.md`


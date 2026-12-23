# 设备模型平台消费侧分期实施计划（P0–P3）

> **状态**：partially-implemented（P0–P2 与 P3 契约级测试已落地；T3.3 真实部署人工联调待现场）
> **日期**：2026-12-22
> **实施**：2026-12-23 完成 P0 + P1（字段/校验/批量写入/同步端点/只读闸/e2e）与 P2（前端只读态/徽标/外链 + `devreg/retarget` + 批量升级向导/重启提示）；深度审查修复：update provenance 注入闸、注册表写锁、retarget 幂等 `skipped`、平台 `source_url`、统一错误体解析、组件级测试；P3 完成 T3.1 平台真实 bundle 快照 golden 与 T3.2 MCP 平台元数据透传测试
> **代码**：`src/model/types.rs`、`src/model/validate.rs`、`src/model/store.rs`、`src/model/sync.rs`、`src/api/routes_sync.rs`、`src/api/routes_model.rs`、`src/api/routes_discovery.rs`、`src/api/routes_devreg.rs`、`src/api/mod.rs`、`crates/rsiot-mcp/src/server.rs`、`frontend/src/lib/devmeta.ts`、`frontend/src/stores/devreg.ts`、`frontend/src/components/devmeta/ModelForm.vue`、`frontend/src/views/DeviceModels.vue`
> **测试**：`tests/model_sync_e2e.rs`、`tests/model_sync_projection_e2e.rs`、`tests/fixtures/sync_projection.json`、`tests/model_registry_e2e.rs`、`src/model/types.rs` / `src/model/validate.rs` / `src/model/store.rs` / `src/model/sync.rs` 内单测、`crates/rsiot-mcp/src/server.rs` 内契约测试、`frontend/src/lib/devmeta.test.ts`、`frontend/src/stores/devreg.test.ts`、`frontend/src/components/devmeta/ModelForm.test.ts`、`frontend/src/views/DeviceModels.test.ts`
> **遗留**：P3 T3.3 真实部署人工验收（平台同步器 CLI 下发真实 bundle、现场 `sync/status` 核对）；其余已落地
> **决策**：[2026-12-22-device-model-platform-sync.md](../decisions/2026-12-22-device-model-platform-sync.md)（D1–D7，执行不再议）
> **契约权威源**：平台仓库 `device-model-platform` 的 `docs/designs/2026-12-22-platform-architecture.md` §四。本计划不复述平台义务，只写 rs-iot 侧的实现与验收。
> **规范**：[`plugin-development-guide.md`](../guides/plugin-development-guide.md) §4（模型展开链路）、[`documentation.md`](../conventions/documentation.md)（文档义务）

**Goal:** 让 rs-iot 在保持「独立可用、存量零迁移」的前提下，消费设备模型平台的型号库：平台版本物化为 `model_code@revision` 且只增不改、平台托管模型只读、`devreg` 全本地、设备默认 pin。

**Architecture:** 新增 `model/sync.rs`（原始 JSON hash 校验 / apply / adopt / detach / retire / status）+ `api/routes_sync.rs`（端点薄委托）；`DeviceModel` 加可选 `provenance`/`comm_profiles`/`business_fields`、`TagTemplate` 加可选 `semantic`；既有写端点加只读闸；前端加只读态与批量升级。不碰 pipeline / rtdata / expand / cache 的既有路径。

**Tech Stack:** 既有栈（axum 0.8 / lux EmbeddedClient / serde_json / Vue3 + vitest），零新增依赖。

---

## 一、结论先行（裁决表）

| # | 裁决 | 依据 |
|---|---|---|
| D1 | `devmodels` 可托管只读，`devreg` 全本地 | rs-iot 独立可用，不依赖平台 |
| D2 | `model_id = <model_code>@<revision>`，同步只增不改 | 从结构上杜绝「同步改写运行中点表」 |
| D3 | 设备默认 **pin**；新建取最新已发布 revision | 平台发新版不得静默改变现场点表 |
| D4 | 只消费平台**命名投影**的编译产物 | 平台 schema 演进不绑死 rs-iot |
| D5 | 只读闸覆盖 `devmodel/*` 与 `discovery/adopt` | 发现队列是唯一能绕过模型写闸的既有路径 |
| D6 | 新增字段全部可选 + 空不序列化 | 存量 JSON 逐字节不变，零迁移 |

## 二、代码事实（逐项核对）

| # | 事实 | 证据 | 对本计划的约束 |
|---|---|---|---|
| C-1 | `DeviceModel` 无来源标记；`store::set_model` 是 upsert | `src/model/store.rs:69` | 需新增 `provenance`；同步路径不能复用 upsert 语义覆盖已有版本 |
| C-2 | `update_model` 已有引用设备预检（params 齐 / 覆盖 tag ∈ tags） | `src/model/store.rs:41` | retire / retarget 直接复用这套校验 |
| C-3 | `delete_model` 已有 `referencing_devices` 守卫 | `src/model/store.rs:134` | retire 直接复用，不新写 |
| C-4 | `valid_id` 禁空白与 `. * { } ,`，**允许 `@`** | `src/model/validate.rs:17` | 平台 `model_code` 必须 slug 化（不能含 `.`），revision 用整数 |
| C-5 | `set_model` 每条都全量 `cache::reload`；设备侧已有批量写避免 O(n²) | `src/model/store.rs:73`、`src/model/store.rs:176` | 同步必须提供 `set_models_batch`：先全部校验、逐条 HSET、最后 reload 一次 |
| C-6 | 点表在**实例启动时**展开（`expand_binding`） | `src/model/expand.rs:66` | retarget 换版本后，运行中的实例必须重启才按新点表采集 |
| C-7 | `discovery/adopt` 直接改写目标模型 | `src/api/routes_discovery.rs:94` | 必须加闸，否则绕过只读 |
| C-8 | `devmodel/set` 是 create-only（重名 409） | `src/api/routes_model.rs:50` | 平台记录只能经 `sync/apply` 创建 |
| C-9 | 前端 `ModelForm` 是整包编辑、`DeviceModels` 有删除按钮 | `frontend/src/components/devmeta/ModelForm.vue`、`frontend/src/views/DeviceModels.vue` | 需按 provenance 禁用编辑 / 删除并加徽标 |
| C-10 | `extra` 已 flatten 透传、读改写不丢未知键 | `src/model/types.rs:40` | 平台扩展字段零成本随模型走，无需新机制 |

## 三、数据模型

### 3.1 `Provenance`（新增，`src/model/types.rs`）

```rust
/// 来源与治理：仅平台托管记录携带；None = 本地记录（完全可编辑）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Provenance {
    /// 来源系统标识，当前固定 "platform"。
    pub source: String,
    /// 平台模型编码（全局唯一、永不复用、slug 化）。
    pub source_id: String,
    /// 平台人类可读版本（如 "1.4.0"），仅展示。
    pub source_version: String,
    /// 平台单调修订号；model_id 的版本段取此值。
    pub source_revision: u64,
    /// 消费投影标识（如 "rs-iot-edge@3"）。
    pub projection: String,
    /// 同步时刻（Unix 秒）。
    pub synced_at: i64,
    /// 模型规范化 JSON 的 sha256（不含 provenance），不可变性校验用。
    pub content_hash: String,
    /// 平台档案页链接（可选，前端「查看档案」用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
}
```

挂载（既有字段全部不动）：

```rust
pub struct DeviceModel {
    // …既有字段不动…
    /// 平台托管标记；None = 本地记录（可编辑），Some = 只读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Provenance>,
    /// 平台通讯档案数组（只保存/透传，不参与运行时装配）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comm_profiles: Option<serde_json::Value>,
    /// 平台业务扩展字段数组（只保存/透传，不参与运行时装配）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_fields: Option<serde_json::Value>,
}

pub struct TagTemplate {
    // …既有字段不动…
    /// 品类级语义点 id（如 "meter.voltage_a"）；平台投影下发，rs-iot 只透传不解释。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic: Option<String>,
}
```

### 3.2 `model_id` 约定（同步端点拥有，本地模型不受约束）

```text
model_id = <model_code>@<revision>
例：acme-dtz341@3
```

- `model_code` 必须满足 `valid_id`（C-4）——不能含 `.`，建议 `厂商-型号` slug。
- `revision` 为 `u64`，同一 `model_code` 内单调递增、不复用。
- 同步端点校验 `model_id == format!("{}@{}", source_id, source_revision)`，不符 → 400。
- `sync/adopt` 只接受平台形态 id（`code@revision`）且本地已存在同 id 记录；旧本地 id（如 `vx_dtz341`）不原地改名。

### 3.3 wire 形态

```jsonc
// 本地模型（与今天逐字节一致，无 provenance 键）
{ "model_id": "m1", "tags": [ { "name": "ua", "data_type": "f32", "addr": "holding:0:f32" } ] }

// 平台托管模型
{
  "model_id": "acme-dtz341@3",
  "vendor": "ACME", "model_no": "DTZ341", "category": "电表",
  "params": ["base"],
  "tags": [ { "name": "ua", "data_type": "f32", "addr": "holding:{base}:f32",
              "rw": "r", "semantic": "meter.voltage_a" } ],
  "comm_profiles": [],
  "business_fields": [],
  "provenance": {
    "source": "platform", "source_id": "acme-dtz341", "source_version": "1.4.0",
    "source_revision": 3, "projection": "rs-iot-edge@3",
    "synced_at": 1734835200, "content_hash": "sha256:…"
  }
}
```

## 四、同步契约（rs-iot 侧）

### 4.1 端点

| 方法 | 路径 | 语义 |
|---|---|---|
| POST | `/api/v1/sync/apply` | 幂等插入一个 bundle；只增不改 |
| POST | `/api/v1/sync/adopt` | 替换式收编：同 id 本地记录 ← 平台 bundle 模型 + provenance |
| POST | `/api/v1/sync/detach` | 摘掉 provenance → 转本地可编辑副本 |
| POST | `/api/v1/sync/retire` | 删除未被设备引用的平台版本 |
| GET | `/api/v1/sync/status` | 回读各托管记录的 `source_id/revision/projection/synced_at` |
| POST | `/api/v1/devreg/retarget` | 批量把设备从旧版本指向新版本（P2，本地操作；已在目标模型的设备幂等 `skipped`，源/目标缺失 404） |

鉴权：复用既有 JWT / `X-Access-Key`；建议为平台签发专用 access key，不新增鉴权面。

两条补充语义：

- **`adopt` 是替换式收编**：请求携带平台 bundle 中该模型的完整 JSON；rs-iot 对原始 JSON 复核 `content_hash`、校验结构、校验引用设备在新模型下仍合法（params 齐套 / overrides ∈ tags），全部通过后用平台模型替换本地同 id 记录并挂 provenance。替换后内容与平台一致，后续 `apply` 同 hash → `skipped`。
- **`detach` 保留 `model_id` 不变**（仍是 `code@revision`），只摘掉 `provenance`：设备引用不断裂，记录转为本地可编辑副本。
- **hash 复核位置**：同步器与 rs-iot 入口均对原始 bundle JSON（去 provenance）按 canonical JSON 复核 `content_hash`；rs-iot 不基于本地 `DeviceModel` 重序列化重算（缺省字段会补 `null`，口径不同）。

### 4.2 `sync/apply` 规则

请求：

```json
{ "projection": "rs-iot-edge@3",
  "models": [ { "model_id": "acme-dtz341@3", "provenance": { "...": "..." } } ] }
```

响应：

```json
{ "applied": ["acme-dtz341@3"], "skipped": [], "conflicts": [] }
```

逐条判定（**先全量校验，任一冲突整批拒绝、不落盘**）：

| 情况 | 结果 |
|---|---|
| 原始 JSON 的 `content_hash` 复核不符 | 400 `validation_failed`（整批拒绝） |
| 记录不存在 | 写入（`applied`） |
| 已存在且 `content_hash` 相同 | 跳过（`skipped`，幂等） |
| 已存在但 `content_hash` 不同 | 409 `immutability_violation` |
| 已存在且**无** provenance（本地记录） | 409 `local_collision`（需先 `adopt`） |
| `model_id` 与 `source_id@revision` 不符 | 400 |
| 结构校验失败（`validate_model`） | 400 |

写入：全部通过后 `set_models_batch`（逐条 HSET + 一次 `cache::reload`）。

### 4.3 只读闸

| 端点 | 条件 | 结果 |
|---|---|---|
| `POST /devmodel/set` | body 含 `provenance` | 400（只能经同步端点创建） |
| `POST /devmodel/update` | 目标有 `provenance` | 409 `platform_managed` |
| `POST /devmodel/update` | body 含 `provenance`（目标为本地） | 400（只能经同步端点写入） |
| `POST /devmodel/delete` | 目标有 `provenance` | 409 `platform_managed` |
| `POST /discovery/adopt` | 目标模型有 `provenance` | 409 `platform_managed` |
| `devreg/set\|delete` | — | **不设闸**（devreg 全本地） |

闸门在 store 层（`update_model`/`delete_model`）兜底，REST 层映射 409 JSON，避免其他内部调用绕过。

## 五、平台侧契约（不在本仓定义）

bundle 格式、版本单调、发布不可变、投影裁剪、`model_code` slug 约束、错误码语义——全部以平台仓库 `device-model-platform` 的 `docs/designs/2026-12-22-platform-architecture.md` §四为准。本仓只实现消费侧；契约变更走平台侧 ADR，并同步回改本文 §四。

## 六、分期任务

### P0 — 来源标记与语义字段（零行为变化，可独立合并）

**实施状态**：已完成（2026-12-23）。

| 任务 | 文件 | 改动 | 预期失败测试 |
|---|---|---|---|
| T0.1 | `src/model/types.rs` | 新增 `Provenance`；`DeviceModel.provenance/comm_profiles/business_fields`、`TagTemplate.semantic`（均可选、空不序列化） | 本地模型序列化不含新键且逐字节不变；平台模型往返保真 |
| T0.2 | `src/model/validate.rs` | `validate_model` 校验 provenance（字段非空、`revision>0`、`model_id==source_id@revision`、`content_hash` 前缀）；`semantic` 字符集 | 缺字段 / ID 不符 / 非法 semantic → Err |

验证：`cargo test -j 2 --lib model::`；`just check`。

### P1 — 只读闸与同步端点

**实施状态**：已完成（2026-12-23）。

| 任务 | 文件 | 改动 | 预期失败测试 |
|---|---|---|---|
| T1.1 | `src/model/store.rs` | 新增 `set_models_batch`（先校验、逐条 HSET、末尾一次 reload） | 两条模型写入只 reload 一次 |
| T1.2 | `src/model/sync.rs` | 原始 JSON hash 复核 + `apply_bundle` / `adopt` / `detach` / `retire` / `status` + 单测 | 幂等 / 409 矩阵 / 替换式 adopt / detach / retire 引用守卫 |
| T1.3 | `src/api/routes_sync.rs`、`src/api/mod.rs` | 五个端点薄委托 + 路由注册 | 未注册 → 404 |
| T1.4 | `src/api/routes_model.rs`、`src/api/routes_discovery.rs`、`src/model/store.rs` | 只读闸（store 层兜底） | 平台记录 update/delete/adopt → 409；set 带 provenance → 400 |
| T1.5 | `tests/model_sync_e2e.rs` | 全链路：apply → GET 带 provenance → 409 矩阵 → 重复 apply 幂等 → adopt → detach → retire → status | 逐条断言状态码与载荷 |
| T1.6 | `docs/reference/rest-api.md`、`docs/architecture.md` | 新增同步端点章节；`model/` 模块行补 `sync.rs` | `just docs` |

验证：`cargo test -j 2 --lib model::` + `cargo test -j 2 --test model_sync_e2e` + `just check`。

### P2 — 前端只读态与版本升级

**实施状态**：已完成（2026-12-23）。

| 任务 | 文件 | 改动 | 预期失败测试 |
|---|---|---|---|
| T2.1 | `frontend/src/lib/devmeta.ts` | `provenance` 类型 + `isPlatformManaged()` | 类型测试 |
| T2.2 | `frontend/src/components/devmeta/ModelForm.vue`、`frontend/src/views/DeviceModels.vue` | 只读态（禁编辑 / 删除）+ 徽标（来源 / 版本 / 同步时间）+「查看档案」外链 | vitest：平台记录按钮禁用 |
| T2.3 | `src/api/routes_devreg.rs` | `POST /devreg/retarget`：校验目标版本存在 + 逐台 `validate_device_entry`，整批 409 带明细 | 参数不齐 → 409 |
| T2.4 | `frontend/src/views/DeviceModels.vue` | 批量升级向导 +「需重启实例才生效」提示（C-6） | vitest |

验证：`cd frontend && npm run test -- --run` + `npm run build` + `just check`。

### P3 — 投影契约与语义点

| 任务 | 文件 | 改动 | 预期失败测试 |
|---|---|---|---|
| T3.1 | `tests/fixtures/sync_projection.json` | 平台 TestApp 实际 `rs-iot-edge@3` bundle 快照 → rs-iot models 的 golden（`tests/model_sync_projection_e2e.rs` 走真实 `sync::apply_bundle`） | 已完成：逐字节比对 + apply/status + 二次 apply `skipped` |
| T3.2 | `crates/rsiot-mcp/src/server.rs` 契约测试 | `semantic`/`provenance`/`comm_profiles`/`business_fields`/`x_` 随 `rsiot_list_devmodels` 原样透出 | 已完成：字段断言 + query 编码断言 |
| T3.3 | 联调 | 平台首个真实投影下发 + `sync/status` 核对 | **契约级已完成**：平台真实 bundle 快照经 rs-iot 写入/回读验证；真实部署的人工下发验收待现场 |

验证：`cargo test -j 2 --test model_sync_projection_e2e` + `cargo test -j 2 -p rsiot-mcp list_devmodels` + `just check`。fixture 仅在平台投影契约有意变更时重生成，并同时审查两仓 golden 断言。

## 七、测试策略与验收门禁

- **纯函数层**：`sync.rs` 的 apply 判定矩阵全分支单测（不存在 / 相同 hash / 不同 hash / 本地冲突 / ID 不符 / 结构非法）。
- **e2e**：`model_sync_e2e.rs` 覆盖五端点 + 只读闸 + 幂等 + retire 引用守卫；`model_registry_e2e.rs` 补闸门用例。
- **前端**：vitest 覆盖只读态与 retarget 向导。
- **门禁**：每期 `just check`（fmt + docs + layers + clippy 四档 + 单测 / 裁剪档 e2e）；前端另跑 `npm run test -- --run` 与 `npm run build`。
- **兼容性判据**：P0 合并后，取一份存量 `devmodels` JSON 做读入→写回，断言**逐字节相同**。
- **hash 口径**：rs-iot 与平台共用同一 canonical JSON 规则（键排序、数组保序、无空白）；测试用同一 fixture 锁定 `sha256` 值；apply/adopt 入口对原始 JSON 复核。

## 八、风险登记

| # | 风险 | 缓解 |
|---|---|---|
| R1 | 同步非事务：写入中途失败留下部分状态 | 先全量校验再写；`apply` 幂等，重跑即收敛 |
| R2 | 平台编码含 `.` 导致 `model_id` 非法 | 契约里要求 slug 化；`apply` 直接 400 拒绝 |
| R3 | retarget 后运行中实例不自动按新点表展开 | 前端明确提示「需重启实例」；不自动重启（会打断采集） |
| R4 | `semantic` 无法单独实现「换型号不改画面」 | 本期只透传；运行时别名层另立项 |
| R5 | 平台长期不可用 | `detach` 可整站脱管，转本地继续运行 |
| R6 | 双向同步（发现队列回平台）未定 | 不在本期；触发时按决策 §6 新立 ADR |

## 九、执行指引

1. 先读：决策文档 D1–D7 → 本计划 §二代码事实 → `src/model/{types,store,validate}.rs`。
2. 按 P0→P1→P2→P3 顺序，每期独立 worktree、独立合并（跨 ≥5 文件，遵循仓库 worktree 约定）。
3. 每任务 TDD：先写失败测试 → 实现 → 绿 → `just check`。
4. P0 合并前必须做存量 JSON 逐字节比对（§七）。
5. 红线：不碰 `tag_key` / pipeline / rtdata / `expand`；不引入运行时平台依赖；不做双写。


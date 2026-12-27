# 告警 P0：确认态、首次触发与查询过滤 TODO

> **状态**：implemented（T1–T5 全部落地；T5 v2 前端告警页对接 2026-12-27）
> **日期**：2026-12-25
> **实施**：ALM-T1–T4（2026-12-25）——数据层（`first_ts` + `alarm_acks`）、REST（过滤 + `/alarms/ack`）、事件（`AlarmAction::Ack` + 帧字段）、兼容与文档（含 v1 `onAlarm` 修 ack 误判）；ALM-T5（2026-12-27）——`frontend-v2` 告警页 ack/批量确认/first_ts/等级与确认态筛选/SSE 增量
> **代码**：`src/db/alarms.rs`（`AlarmRecord.first_ts`/`AlarmAck`/`ack`/`list_acks`/clear 级联）、`src/api/routes_alarm.rs`（`ListQuery` 过滤 + `ack` handler）、`src/event_bus.rs`（`AlarmAction::Ack` + `first_ts`/`ack_by`/`ack_ts`）、`src/history/alarm.rs`（帧回填）、`src/plugin/lua_core/api/alarm.rs`、`src/api/mod.rs`（路由）；T5：`frontend-v2/src/views/AlarmsView.vue`、`frontend-v2/src/lib/alarmsModel.ts`、`frontend-v2/src/api/alarms.ts`
> **测试**：`src/db/alarms.rs` 3 例（first_ts 稳定/旧记录回退/ack 幂等+级联）；`tests/alarm_e2e.rs` 4 例（过滤矩阵、非法参数 400、ack 端点 + ack 过滤、SSE 仅首次 ack 发帧）；前端 vitest `onAlarm ack 帧` 1 例 + `frontend-v2` `alarmsModel.test.ts` / `e2e/alarms.spec.ts`
> **遗留**：无（告警历史表、规则引擎、通知渠道不在本篇范围，见 §7 非目标）
> **任务前缀**：ALM

## 0. 结论（TL;DR）

在**不改动**「判定归脚本、宿主只存只推」这条边界的前提下，给告警补三样前端 v2 已经画出来、但后端还没有的东西：

1. **确认态（ack）**：`ack` 与 `clear` 语义分离——`ack` = 人已看到、告警继续活跃；`clear` = 结束、移出清单。
2. **首次触发时间** `first_ts`：现在只存最后一次 `ts` 与累计 `count`，前端「首次触发」列无处取数。
3. **查询过滤**：`level` / `source` / `ack` / `q` / `limit`，无参调用保持全量（向后兼容）。

三者都是**加法**：新增字段全部 `serde(default)`，旧记录零迁移；新增 `AlarmAction::Ack` 变体。**唯一的兼容坑**在 v1 前端——它的 `onAlarm` 是「`clear` 之外全按 fire」，ack 帧会被误当 fire（不崩，但面板闪），必须在同一改动里改一行（见 §2 D5 与 T4）。

## 1. 背景与现状（代码事实）

- 存储：lux Hash `alarms`，field = 告警键，value = JSON `{level, source, message, ts, count}`；同键再 fire 是**整包覆盖写** + `count+1`；`clear` 是 `HDEL`（幂等）；重启后保留（`src/db/alarms.rs`）。
- 上限：`ALARM_MAX_KEYS = 1000`，新键超限返回 `Capped`（既有键更新不受限）。
- 脚本面：`ctx:fire_event(key, level, message)` / `ctx:clear_event(key)`，三种角色全注入；每实例 20/s 频控；同键 1s 抖动窗口内重复 fire 不重发 SSE（`count` 仍递增）。
- 事件：`EventPayload::Alarm{action, key, level, source, message, ts}`，`action ∈ {fire, clear}`，SSE `event: alarm`。
- REST：`GET /api/v1/alarms`（全量、按 `ts` 倒序）、`DELETE /api/v1/alarms?key=`（幂等 + 发 Clear 帧）。**触发无 REST 端点**。
- **告警有两个生产者**，都写同一张 `alarms` Hash，本篇的 ack/过滤对两者一视同仁：
  1. **脚本面** `ctx:fire_event` / `clear_event`（判定权在脚本，宿主不猜）；
  2. **内建系统告警** `src/history/alarm.rs`：历史丢弃水位（`rsiot.history_drop`，warn）与引擎僵尸（`rsiot.history_closed`，error），`source = "rsiot"`，由独立 5s 周期任务判定——不依赖现场脚本，是"脚本没写告警也能报"的兜底。
  注意内建告警**只 fire 不自动 clear**（工业惯例：告警消除需人知悉，走 REST 清除），所以 ack 对它的价值更大——持续故障会长期占屏。
- 审计：fire/clear 各落一条 key 级 `tracing::info!`，不落 message 全文。

**缺口**：没有 ack 状态与端点；记录里没有 `first_ts`；`list` 不支持任何过滤。前端 v2 告警页的「确认 / 批量确认 / 首次触发 / 按等级筛选」四项里，只有「按等级筛选」能靠前端过滤兜住。

## 2. 决策（ADR）

### D1 `ack` 与 `clear` 分离，且 `ack` 不阻止后续 fire

- `ack` 只表示「有人已看到」，告警**留在活跃清单**，`count` 继续随 fire 增长。
- 重复 fire **不清除** ack：持续告警每拍都会 fire，若每次 fire 都重置确认态，确认功能等于没有。
- `clear` 移除整条记录，ack 随之消失；清除后再次 fire 是新的生命周期，需要重新确认。
- **不提供 unack**：P0 不做（无明确场景；需要时另议）。

### D2 ack 状态独立 Hash `alarm_acks`，不写进 `alarms` 的 JSON

**问题**：`fire` 是 `HGET → 改 → HSET` 的整包读改写。若 ack 落在 `HGET` 与 `HSET` 之间，`HSET` 会把 ack 字段覆盖掉——**确认丢失且用户无感知**。`count` 已有同类竞态并在注释里被接受为「非正确性数据」，但 ack 是人的动作，丢了不能接受。

**选项**：

| 方案 | 做法 | 评价 |
|---|---|---|
| **A（采纳）** | 新增 Hash `alarm_acks`（field=key，value=`{by, ts}`），fire 完全不碰它 | 无竞态；clear 时级联 `HDEL`；list 时按 key 合并。多一张表，但字段极小 |
| B（否决） | ack 字段写进 `AlarmRecord`，fire 读改写时保留 | 仍有覆盖竞态；且每条记录都背上两个常空字段 |
| C（否决） | 在 `alarms` 上加「子字段」 | lux Hash 的 field 就是 key，没有子字段；只能整包重写，回到 B |

**代价**：list 需要两次 `HGETALL` + 一次按 key 合并（n ≤ 1000，可忽略）；clear 必须级联，否则 ack 变孤儿（T1 用测试锁死）。

### D3 记录增 `first_ts`，只在新键时写

- `AlarmRecord` 增 `first_ts`，`#[serde(default)]`；新键写入时 `first_ts = ts`，已有键 fire 时保持不变。
- `AlarmItem` 同步输出 `first_ts`；**旧记录无该字段 → 读取时回退 `ts`**（`first_ts.or(ts)`），不要求迁移。
- 同键并发首次 fire 可能让 `first_ts` 取到两个几乎相同的值之一——可接受（不涉及正确性）。

### D4 查询过滤：无参 = 全量，保持向后兼容

`GET /api/v1/alarms?level=&source=&ack=&q=&limit=`

- `level`：逗号分隔多选，取值必须 ∈ `info|warn|error`，非法值 **400**（显式报错优于静默忽略）。
- `source`：实例 ID 精确匹配。
- `ack`：`true|false`；缺省 = 全部。
- `q`：对 `key` 与 `message` 做大小写不敏感子串匹配。
- `limit`：默认 200，夹到 `[1, 1000]`（与 `ALARM_MAX_KEYS` 对齐）；非数字 → 400。
- 排序不变：`ts` 倒序。

### D5 SSE 增 `ack` 动作，只在状态变化时发帧

- `AlarmAction` 增 `Ack`；`EventPayload::Alarm` 增 `first_ts`、`ack_by`、`ack_ts`（`Option`，缺省 `None`）。
- 首次 ack → 发 `Ack` 帧；重复 ack（幂等命中）→ **不发帧**，避免前端闪屏。
- `clear` 帧语义不变（沿用条目原 `source`）。
- **已知兼容坑（核对代码所得）**：v1 前端 `frontend/src/stores/monitor.ts` 的 `onAlarm` 只判 `action === 'clear'`，**其余动作一律按 fire 处理**——新增 `ack` 帧会让 v1 面板把该告警重新 upsert 并置顶（不崩，但会闪）。必须在同一改动里把 v1 改成「非 fire 即忽略」（`clear` 之后加一行 `if (e.action !== 'fire') return`），不能只靠后端加变体。

### D6 权限与审计沿用 clear 的口径

- 鉴权与 `DELETE /alarms` 同级（JWT 或 accesskey）。**平台当前没有角色模型**（见 Lua 演进设计遗留清单），P0 不引入角色判断，登记为已知取舍：能清告警的人就能确认告警。
- 审计：`tracing::info!("[alarm] ack key={} by={}（via {}）")`，与 clear 同形态，**key 级不落 message**（防日志洪水）。

### D7 非目标（本篇不做）

- 告警历史时序表（fire/clear/ack 全生命周期归档）→ P1。
- 规则引擎 / 模板 / 分级路由：判定仍归脚本，宿主不猜。
- 通知渠道（邮件/短信/webhook）：脚本可用现有 http 能力自组。
- 批量清除、unack、告警抑制/静默窗口：P0 不做。

## 3. 接口草案

### 3.1 数据模型

```rust
// lux Hash `alarms`（value JSON）——新增 1 个字段，旧记录缺省
struct AlarmRecord {
    level: String,     // info | warn | error
    source: String,    // 实例 ID（宿主注入，脚本不可伪造）
    message: String,
    ts: String,        // 最后一次 fire（ISO8601）
    count: u64,        // 累计触发次数
    first_ts: String,  // 新增：首次 fire（旧记录无 → 读时回退 ts）
}

// 新增 lux Hash `alarm_acks`（field = key，value JSON）
struct AlarmAck {
    by: String,        // user_id 或 "accesskey"
    ts: String,        // 首次 ack 时间（ISO8601）
}

// REST / SSE 输出
struct AlarmItem {
    key: String,
    level: String,
    source: String,
    message: String,
    ts: String,
    first_ts: String,          // 新增
    count: u64,
    ack_by: Option<String>,    // 新增
    ack_ts: Option<String>,    // 新增
}
```

### 3.2 `GET /api/v1/alarms`（扩展，向后兼容）

```http
GET /api/v1/alarms?level=error,warn&source=cx_gas&ack=false&q=flow&limit=200
```

```json
[
  {
    "key": "dev_gm1.cx_flow_when_closed",
    "level": "error",
    "source": "cx_gas",
    "message": "阀门关闭但流量 26.707 m³/h（关阀仍流，疑似旁通/阀门内漏）",
    "ts": "2026-12-25T22:54:03+08:00",
    "first_ts": "2026-12-25T21:41:08+08:00",
    "count": 4,
    "ack_by": null,
    "ack_ts": null
  }
]
```

无参调用 → 全量（形状只增不减）。

### 3.3 `POST /api/v1/alarms/ack`（新增）

```http
POST /api/v1/alarms/ack
Content-Type: application/json

{"keys": ["dev_gm1.cx_flow_when_closed", "dev_em2.cx_power_mismatch"]}
```

```json
{"status": "ok", "acknowledged": 1, "unchanged": 1, "missing": 0}
```

- `acknowledged`：本次首次确认的条数；`unchanged`：已确认过、本次幂等命中；`missing`：key 不在活跃清单。
- **幂等**：已 ack 再 ack → 200，不改 `by`/`ts`（保留**最早**确认人与时间，审计语义是「第一次有人响应」）。
- `missing` 不报错（与 clear 的幂等语义一致）；`keys` 为空数组 → 400。
- 单条确认复用同一端点（`keys` 长度为 1），不另开 `/ack?key=`。

### 3.4 `DELETE /api/v1/alarms?key=`（不变）

语义不变：`HDEL alarms` + 级联 `HDEL alarm_acks` + 发 Clear 帧 + 审计。**ack 不阻止 clear**——运维仍可直接清除。

### 3.5 SSE `event: alarm`（增字段与动作）

```json
{"action":"ack","key":"dev_gm1.cx_flow_when_closed","level":"error","source":"cx_gas",
 "message":"…","ts":"2026-12-25T22:55:00+08:00","first_ts":"…","ack_by":"admin","ack_ts":"…"}
```

- `action` 取值由 `fire|clear` 扩为 `fire|clear|ack`。
- `ack_by`/`ack_ts` 仅在 `ack` 帧与 `fire`/`clear` 帧里回填当前值（`Option`）。

### 3.6 错误码与兼容性

| 场景 | 码 | body |
|---|---|---|
| 正常（含空清单） | 200 | `[]` / `{status:"ok",…}` |
| `level` 含非法值 | 400 | `{"error":"invalid level: xxx"}` |
| `limit` 非数字 | 400 | `{"error":"invalid limit"}` |
| `keys` 缺失或为空 | 400 | `{"error":"keys required"}` |
| ack 的 key 不存在 | 200 | `missing` 计数 +1（幂等） |
| lux 故障 | 500 | 文本 |

**兼容性**：新增字段全部可选/带缺省，旧 JSON 可直接反序列化；无参 `GET` 行为不变；新增 SSE 动作只影响「穷举 match」的消费者（本仓前端按字符串分支，需在 T4 核对容错）。

## 4. 与前端 v2 的对应

| v2 告警页元素 | 依赖 |
|---|---|
| 等级列 P1/P3/P4 | 后端仍只有 `info/warn/error`；P 编号是 HMI 展示口径（`scripts/limit-alarm/main.lua` 注释约定 error→P1、warn→P3、info→P4），映射留在前端 |
| 筛选 chips（全部/P1/P3/P4） | `?level=` 多选 |
| 键 / 消息 / 来源 / 次数 | 现有字段 |
| **首次触发** | `first_ts` |
| **确认 / 批量确认** | `POST /alarms/ack` |
| 清除 | 现有 `DELETE` |

## 5. 分期任务

| 任务 | 内容 | 依赖 |
|---|---|---|
| **T1 数据层** | `AlarmRecord.first_ts`（default，新键写、旧键保持）；新增 `alarm_acks` Hash 与 `ack()` / `list_acks()`；`clear_with_event` 级联删 ack | — |
| **T2 REST** | `list` 支持 5 个过滤参数与 400 矩阵；新增 `POST /alarms/ack`（幂等 + 审计） | T1 |
| **T3 事件** | `AlarmAction::Ack`；`EventPayload::Alarm` 增 `first_ts`/`ack_by`/`ack_ts`；仅首次 ack 发帧 | T1 |
| **T4 兼容与文档** | 旧记录反序列化测试；`docs/reference/rest-api.md` 告警节；`docs/guides/lua-script-guide.md` 告警节补 ack 语义；**修 v1 `frontend/src/stores/monitor.ts` 的 `onAlarm`：`clear` 之后忽略一切非 `fire` 动作**（否则 ack 帧被当作 fire，面板闪动） | T2/T3 |

**实施状态**：T1–T4 已完成（2026-12-25，`ALM-T1`–`T4`）。T1：`AlarmRecord.first_ts`（`serde(default)`，新键写、旧键保持，读取回退 `ts`）+ 独立 `alarm_acks` Hash + `ack()`/`get_ack()`/`list_acks()` + `clear` 级联删 ack + `list` 合并 ack。T2：`GET /alarms` 五过滤参数（level 多选/source/ack/q/limit）与 400 矩阵 + `POST /alarms/ack`（幂等、审计、`acknowledged/unchanged/missing` 计数）。T3：`AlarmAction::Ack` + `EventPayload::Alarm` 增 `first_ts`/`ack_by`/`ack_ts`（fire/clear/ack 三动作回填）+ 仅首次 ack 发帧。T4：v1 `onAlarm` 改「非 fire 不 upsert」（ack 只更新确认态、清 `clear` 外动作忽略）+ rest-api/lua-script-guide/architecture 文档 + 索引/AGENTS 回写。
| **T5 v2 前端对接** | 告警页接 ack/批量 ack/first_ts/过滤（随 v2 前端实施，不在本仓后端任务内） | T2 |

建议顺序：T1 → T2 → T3 → T4，T5 随 v2 前端排期。T1–T3 预计 ≤1 天，T4 半天。

## 6. 验收

**单元测试**（`src/db/alarms.rs`）：
- 新键 fire 写入 `first_ts`；已有键 fire 保持 `first_ts` 不变、`ts` 更新。
- 旧 JSON（无 `first_ts`）反序列化成功，读取回退 `ts`。
- ack 首次写入；重复 ack 幂等（`by`/`ts` 不变）；`clear` 后 ack 一并消失。
- `list` 合并 ack：有/无 ack 两种形状。

**e2e**（`tests/alarm_e2e.rs` 扩展）：
- 过滤矩阵：`level` 多选、`source`、`ack=true|false`、`q`、`limit` 夹取；非法 `level` → 400。
- ack 后 `GET` 回 `ack_by`/`ack_ts`；重复 ack 返回 `unchanged`；ack 不存在的 key 返回 200 + `missing`。
- SSE：首次 ack 收到 `Ack` 帧，重复 ack 不收帧；clear 后 ack 帧携带的 `ack_*` 为空。
- 清除后 ack 从 `alarm_acks` 消失（级联无孤儿）。

**门禁**：`cargo test -p rs-iot --features lua`、`cargo clippy --all-features -- -D warnings`、`just check`（含 `scripts/check_docs.py`）。

## 7. 风险与开放问题

- **R1 孤儿 ack**：clear 漏删会让 `alarm_acks` 留下永久条目。缓解：级联在 `clear_with_event` 单点完成 + 测试锁定。
- **R2 SSE 新动作**：本仓 v1 `onAlarm` 是「`clear` 之外全按 fire」（`frontend/src/stores/monitor.ts`），新增 `ack` 帧会被误当 fire → 面板把该告警重新置顶。不崩但会闪，必须在 T4 一并修（改后端不改前端等于埋坑）。
- **R3 容量**：`alarm_acks` 与 `alarms` 同为 1000 键上限，单条约 100 B，量级可忽略。
- **Q1** 是否需要「取消确认」？P0 不做。
- **Q2** 是否需要批量清除？前端目前只有批量确认，P0 不做。
- **Q3** ack 是否应阻止 clear？结论：不阻止（运维兜底优先）。

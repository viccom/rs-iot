# 数据质量戳（Quality）设计与接口草案

> **状态**：implemented（T-Q1–T-Q6 全部落地）
> **日期**：2026-12-26
> **实施**：2026-12-26 `QLY-T-Q1`（`Sample.quality` 字段 + `Quality`/`TagQuality` 类型 + 57 处字面量，零行为变化）+ `QLY-T-Q2`（OPC UA StatusCode 透传）+ `QLY-T-Q3`（rtdata cell 第 4 位：方案 A RMW 保留旧值 + 质量；SSE 订阅 diff 键纳入质量）+ `QLY-T-Q4`（pipeline 聚合带质量、SSE `RtdataSample.quality`、history `HistoryRow.quality`）+ `QLY-T-Q5`（Chronix `v_quality` 列 + raw/last_value/downsample 三条读路径的污染修复 + `HistoryPoint.quality` + REST `quality`/`last_quality`）+ `QLY-T-Q6`（sidecar `DataUp` 可选 `q`/`reason`、v1 `RtdataCell` 四元组类型与 SSE 合入、rest-api/外部插件协议/架构文档、v2 原型质量列接真值）
> **代码**：`src/types.rs`（`Quality`/`TagQuality`/`Sample.quality`/`Quality::as_str`）；`src/plugin/builtin/opcua_client/{convert,mod,subscription}.rs`；`src/db/rtdata.rs`（cell 四元组 + 坏质量 RMW `flush_rmw`）；`src/api/routes_rtdata_subscribe.rs`（diff 键纳入质量）；`src/pipeline.rs`（`RtdataSample` 聚合质量，后写覆盖含清除）、`src/event_bus.rs`（`RtdataSample.quality`）、`src/history/rows.rs`（`HistoryRow.quality`）；`src/history/chronix.rs`（`v_quality` 列 + `encode_quality`/`decode_quality` + 三条读路径排除质量列）、`src/history/mod.rs`（`HistoryPoint.quality`）、`src/api/routes_history.rs`（`quality` 可选键 / `last_quality`）；`src/plugin/builtin/sidecar_client/mod.rs`（`DataUpSample.q/reason` → `Sample.quality`）；`frontend/src/types.ts`（`QualityLevel`/`QualityCell`/`RtdataCell` 四元组/`RtdataSample.quality`）、`frontend/src/stores/monitor.ts`（SSE 合入质量）、`frontend/src/components/monitor/RtdataPanel.vue`
> **测试**：`cargo test --features history --lib` 916 passed / 0 failed（T-Q5 新增：`mixed_quality_rows_round_trip_without_polluting_values`、`last_value_keeps_sample_when_quality_column_exists`、`history_batch_and_stats_expose_optional_quality`；反向验证已做——去掉排除条件即重现字符串值被 `bad:BadTimeout` 污染）；T-Q6 新增 `sidecar_client::tests::{decode_dataup_carries_optional_quality,decode_rejects_unknown_quality_token}` + `sidecar_e2e::sidecar_dataup_and_command_roundtrip` 质量四元组断言；前端 `vitest run` 20 文件 230 用例全过（含 `onRtdataNotify 带 quality 时 cell 扩为四元组`）；`history_bi_e2e`(9)、`history_write_e2e`(2)、`history_dataflow_e2e`(2) 全过；`cargo clippy --all-features --all-targets -D warnings` 零错误
> **遗留**：无（T-Q1–T-Q6 全部落地）；Lua `ctx:set_quality` 与非质量协议映射为 P2（见 §8）
> **任务前缀**：QLY
> **关联**：[前端 v2 后端缺口](2026-12-25-frontend-v2-backend-gaps-todo.md) G4；[前端设计标准](2026-12-24-frontend-design-system.md) §10.5

## 0. 结论（TL;DR）

采集侧的点级**质量戳**（good / uncertain / bad + reason）当前在 rs-iot 完全缺失：OPC UA 插件其实读到了 StatusCode，但在 `data_value_to_sample` 处**压扁成 `SampleValue::Null`**，信息丢在插件边界；rtdata cell 只有 `[ts, localTime, value]`，前端只能用"时间戳新鲜度"猜 good/stale——把**可信度**和**新鲜度**两个正交维度混成了一个。

本 ADR 定案 **方案 A**：质量作为**旁挂维度**贯穿采样 → 实时 → 历史，全程**纯加法**，不新增旁路存储键、不加 `SampleValue` 变体、不改 cell 前三位。

| 层 | 改动 | 实测破坏面 |
|---|---|---|
| 采样 `Sample` | 加 `quality: BTreeMap<String, TagQuality>`（空 = 全 good） | **57** 处字面量编译报错（45 src + 12 tests），**编译器全报** |
| 实时 cell | `[ts, localTime, value]` → `[ts, localTime, value, q]`（`q` 可缺省） | **0 处严格长度判定**，6 处消费者全正向索引 |
| 历史列 | 加第 6 个字段列 `v_quality` | 需修 raw 读路径（`v_` 前缀枚举），见 §4.3 |
| `SampleValue` | **不动**（保留 `Null` = "本拍无值"原义） | 868 + 114 处零改动 |
| 设备模型 | **不动**（质量是运行时属性，非型号属性） | 0 |

## 1. 背景

### 1.1 三仓对照（2026-12-26 核对）

| 仓 | 质量模型 |
|---|---|
| **simulator-v2** | `DataValue { value, quality: good\|uncertain\|bad (+reason), source_ts, server_ts }`；脚本 `ctx:set_quality`；D37 协议投影（OPC UA StatusCode / IEC104 QDS；**无质量协议不伪造字段**）；D63 episode 去重告警 |
| **device-model-platform** | **无质量字段**（`TagTemplate` 只有 name/semantic/data_type/unit/rw/addr_template/props{history,deadband}/desc）——正确边界：型号库不描述"此刻可不可信" |
| **rs-iot** | 只有 `SampleValue::Null`（注释写"坏质量"），无独立质量字段 |

### 1.2 rs-iot 现状（代码事实，逐条 file:line）

1. `Sample { hwid, devid, values: BTreeMap<String, SampleValue>, timestamp }`——**无质量位**（`src/types.rs:99`）。
2. OPC UA 把所有非 Good（Bad + Uncertain）统一转 `Null`：`data_value_to_sample` 首行 `if data_value_bad_status(dv).is_some() { return SampleValue::Null }`（`src/plugin/builtin/opcua_client/convert.rs:18-25`）；StatusCode 仅在 `mod.rs:1196-1217` 打一条 60s 限频 warn，不进数据。
3. 其它插件读失败同样投 `Null`：modbus（`mod.rs:404`）、s7（`mod.rs:1851`）、dlt645（`mod.rs:738`）、fins/melsec/iec104 同构。
4. rtdata 写路径遇 `Null` **直接 continue**——保留上次有效值与旧时间戳（`src/db/rtdata.rs:139`）。
5. rtdata cell = `[ts, localTime, value]` 三元组（`src/db/rtdata.rs:142`）。
6. 历史写路径 `lane_of(Null) == 5` → `nonfinite_skipped` 跳过（`src/history/chronix.rs:618`）；Chronix 五字段 `v_f64/v_i64/v_u64/v_bool/v_str`（`chronix.rs:1127-1135`）。
7. 前端 v1 **无质量概念**；hmi 的 `ah-quality-badge` 是连接状态级别（`hmi-studio-v2/src/lib/synthetic.ts:106` `qualityOfStream` 按 online/auth-failed 映射），非点级。

### 1.3 为什么必须做

v2 实时表有一列「质量」，现状只能靠时间戳新鲜度推导。这会把两个维度混同：一个 `bad` 质量但仍在刷新的值会被显示成 good。工业场景下这是**错误的安全信号**。

## 2. 决策

### D1 质量是独立维度，与值/时间戳正交

- 质量描述「这个值可信到什么程度」（设备/协议说的）；新鲜度描述「多久没更新」（时间说的）。二者都保留，前端分列展示。
- 坏质量**不删值**：rtdata 沿用现有"坏值不覆盖"行为（值 + 值时间戳保持上次有效），质量单独更新并自带 `quality_ts`。这样前端可显示「值 47.6 kW（12:03:01）· 质量 bad（12:05:33 BadTimeout）」，而不是坏质量一出现值就从界面消失。

### D2 三档 + 可选 reason，与 simulator-v2 对齐

`Quality ∈ { good, uncertain, bad }`（小写，对齐 simulator-v2 D15），可选 `reason: String`（如 OPC UA 的 `BadTimeout`）。跨仓一致，前端一套枚举。

### D3 `SampleValue` 不加变体

`SampleValue` 是 `#[serde(untagged)]`（`src/types.rs:111-113`），直接决定 rtdata/SSE/Lua/外部协议线形状。加变体牵动 868 处构造/match + 114 处 `Null` 判定，且 `Null` 的语义（"本拍无值"）本身仍成立。**质量并存而非合并**。

### D4 实时 cell 追加第 4 位，不新开旁路键

曾评估旁路 `rtdata_q:<devid>`（方案 B），**否决**，理由是实测：全仓 **0 处严格长度判定**，6 处 cell 消费者**全部正向索引** `[0]`/`[2]` + `>= 3` 守卫（见 §4.2 证据表）。追加尾部位是安全加法，还省掉旁路键的一致性维护成本。

`q` 形状（**R3 裁决后定稿**）：`[quality_str, reason?]`，其中：
- 质量位**不设独立时间戳**——与 cell 第 1 位 `ts` 同源（采集时刻，见 §9 R3）。初版草案的 `quality_ts`（"质量最后一次变化时刻"）已否决（需额外进程内状态）；将来要精确到变化时刻时在写路径加 per-(devid,tag) 上次质量表即可，cell 形状不变；
- `reason` 可选，缺省省略（如 `["bad"]` / `["bad","BadTimeout"]`）；
- **`q` 缺省即 good**：`[ts, localTime, value]`（长度 3）仍合法，读侧 `cell.get(3)` 为 `None` → good。老写入路径零改动，新写入路径可选写第 4 位。

### D5 历史加 `v_quality` 字段列，但**必须改 raw 读路径**

这是**唯一有实质破坏风险的改动**（见 §4.3）：
- 写侧：`insert_history_rows` 加第 6 个字段列 `v_quality`（`String`），`Tags`/`Fields` 都是 Chronix 支持的列，旧行该列为 null → 读时按 good。
- 读侧 **必须改**：`select_history_rows`（raw 路径）按 `field.name().starts_with("v_")` 枚举**所有** `v_` 列，取第一个非 Null 当值（`chronix.rs:1063-1072`）。加了 `v_quality` 后它会被当成值取出——**必须显式排除 `v_quality`**（改成"按 lane 确定的唯一 `v_*` 列"，或排除名单）。
- `select_downsample_rows` 的 `fields` 来自 `ColumnRole::Field`（`chronix.rs:864-870`），`v_quality` 也会进入聚合候选；`min/max/count` 会对字符串列操作 → 必须把 `v_quality` 标为 **非 Field 列**（如 `ColumnRole::Tag`），或显式从聚合候选剔除。

### D6 设备模型不动

质量是运行时属性。`device-model-platform` 的 `TagTemplate` 不加质量字段；rs-iot 的 `TagProps` 也**不加**（tag-registry 计划已把 `quality` 列为 P2 遗留，本次仍不做——质量是每拍的值，不是标签的静态属性）。

### D7 无质量协议不伪造（对齐 simulator-v2 D37）

Modbus/S7/EIP/MELSEC/FINS/PMU/DLMS 无质量字段：
- 读成功 → good（缺省，不写 q）；
- 读失败/异常 → bad（现在投 `Null`，映射为 bad + reason）；
- **不造 uncertain**（没有依据）。

## 3. 数据模型

```rust
// src/types.rs —— 新增，Sample 加一个字段
/// 点级质量（小写三档，对齐 simulator-v2 D15）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Quality { Good, Uncertain, Bad }

/// 带原因的质量（`reason` 如 OPC UA StatusCode 名；缺省省略）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TagQuality {
    pub q: Quality,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub struct Sample {
    pub hwid: Hwid,
    pub devid: String,
    pub values: BTreeMap<String, SampleValue>,
    pub timestamp: i64,
    /// 点级质量，**空表 = 全部 good**。key 与 values 同口径（"tag" 或 "devId.tag"）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub quality: BTreeMap<String, TagQuality>,
}

// src/db/rtdata.rs —— cell 第 4 位（可选）
// [ts, localTime, value]                    → 全 good（长度 3 合法）
// [ts, localTime, value, [q, quality_ts, reason?]]  → 显式质量（长度 4）
```

**为什么 `Sample.quality` 用 `skip_serializing_if`**：`Sample` derive 了 `Serialize/Deserialize`，加字段会进 wire 形状（虽然`Sample`当前只走内存 channel，不上 wire——`grep "Sample.*to_string\|to_value" src` 零命中，实测确认）。加 `default + skip_serializing_if` 保证旧路径（若有未来序列化）零影响。

## 4. 摸排：逐个模块的破坏面（全部实测）

### 4.1 `Sample` 构造点 = 57 处（45 src + 12 tests）

精确口径（词边界，排除 `RssSample`/`DataUpSample`/`RtdataSample`）：

```
rg -n '(?<![A-Za-z])Sample \{' src tests --pcre2 | wc -l   # 57
rg -c '(?<![A-Za-z])Sample \{' src --pcre2   # 45（逐文件计数）
rg -c '(?<![A-Za-z])Sample \{' tests --pcre2 # 12
```

> 注：早期草案写的「60 处」是 `grep -v RtdataSample` 口径，**含 `tests/history_chronix_profile_a_soak.rs` 的 `RssSample` 3 处误命中**；以本节的 57 为准。

src 分布：`lua_north/contract.rs` 5、`db/rtdata.rs` 5、`pipeline.rs` 3、`model/discovery.rs` 3、`sample_sender.rs` 2、`lua_core/api/tests.rs` 2、`opcua_client/mod.rs` 2、`lua_client/tests.rs` 2、`history/rows.rs` 2，其余（`types.rs`/`transform/rhai.rs`/`lua_core/api/mod.rs`/`sidecar_client`/`self_monitor`/`s7ppi`/`s7`/`pmu`/`modbus`/`melsec`/`lua_client`/`iec104`/`iec101`/`fins`/`ethercat`/`eip`/`dlt645`/`dlms`/`data_sim`）各 1。

tests 分布：`history_write_e2e.rs` 2、`history_dataflow_e2e.rs` 2，其余（`lua_transform_e2e`/`rtdata_subscribe_e2e`/`rtdata_isolation_e2e`/`model_registry_e2e`/`history_iot_adapter_bench`/`history_chronix_mixed_load_e2e`/`history_chronix_app_e2e`/`history_chronix_100k_e2e`）各 1。

全部是同样的 4 字段字面量（抽样核对 `lua_client/mod.rs:461`、`data_sim/mod.rs:108`、`opcua_client/mod.rs:1258` 形状一致）。

**破坏面**：结构体加字段 → 60 处编译报错 `missing field quality`。**编译器全报出来**，机械补 `quality: BTreeMap::new()`（或 `..Default::default()`——但 `Sample` 无 `Default`，要么加要么全补）。这是**最干净的破坏类型**：编译期暴露，零静默。

### 4.2 实时 cell 消费者 = 6 处，全部正向索引

| 消费者 | 读法 | 追加第 4 位的影响 |
|---|---|---|
| `src/plugin/builtin/lua_north/compat.rs:533-537` | `cell.len() >= 3` → `cell[0]`/`cell[2]` | 无 |
| `src/plugin/builtin/lua_north/contract.rs:694-697` | `a.len() >= 3` → `cell[0]`/`cell[2]` | 无 |
| `src/plugin/lua_core/api/mod.rs:962-964` | `arr.get(2)` | 无 |
| `src/api/routes_rtdata_subscribe.rs:74-78` | `cell.get(2)` | 无 |
| `hmi-studio-v2/src/lib/sse.ts:33` | `cell[2]` | 无 |
| `hmi-studio-v2/src/mock-backend/server.ts:282` | `cell[2]` | 无 |

**关键实测**：`grep -rn "len() == 3\|length === 3" src crates tests frontend/src hmi-studio-v2/src` → 唯一命中是 `hmi-studio-v2/src/twin/spec-validate.ts:24` 的 `pos3()`，那是**三维坐标**校验，与 rtdata cell 无关。**零处严格长度判定** → 追加尾部位向后兼容。

### 4.3 历史读路径 = 唯一有实质风险的改动

| 函数 | 行为 | 加 `v_quality` 后 |
|---|---|---|
| `insert_history_rows`（`chronix.rs:1126`） | `match row.value` → 单字段 `fields!` | 加 `v_quality` 字段——纯加法 |
| `select_history_rows`（raw，`chronix.rs:1016`） | **枚举所有 `v_` 前缀列**，取第一个非 Null（`1063-1072`） | ⚠️ **会把 `v_quality` 当值**——必须排除 |
| `select_downsample_rows`（`chronix.rs:849`） | `fields` = `ColumnRole::Field` 列，`min/max/count` 遍历 | ⚠️ `v_quality` 进候选 → 对字符串列聚合——必须标非 Field 列 |
| `lane_of`/`numeric`（`chronix.rs:441,452`） | 按 `SampleValue` 分类 | 无（`v_quality` 是独立列，不参与 lane） |
| `history/stats`（`routes_history.rs:456-475`） | 读 `p.value` 算 last/min/max/avg | 无（只要 raw 路径修好） |
| `history/batch` | 同 select | 无（同上） |

**这是本设计唯一需要"改既有逻辑"而非"加东西"的地方**，必须配套测试（见 §7 T-Q5）。

### 4.4 其余模块 = 零改动

| 模块 | 为何安全 |
|---|---|
| `pipeline.rs`（聚合/分片） | 只按 `.devid` 路由、`.values` 聚合（`383-397`）；质量需**同步聚合**（见 T-Q2） |
| `SampleSender`（归属登记） | 只读 `.devid`（`sample_sender.rs`） |
| `rtdata_watch` | **只 bump 版本号，不解析 cell 内容**（`rtdata_watch.rs:264-320`） |
| SSE `rtdata` 帧 | `RtdataSample.values` 独立字段，加 `quality` 是新增可选键（`event_bus.rs:26-38`） |
| MCP `rsiot_read_tags` | **纯透传**，不解析 cell（`rsiot-mcp/src/server.rs:424`） |
| 前端 v1 `monitor.ts` | `applyRtdataSamples` 用 `[s.ts, localTime, String(v)]` 自造三元组（`monitor.ts:212-233`），不读 lux cell 第 4 位；需新增质量渲染 |
| 前端 v1 `RtdataCell` 类型 | `[number, string, string\|number]`（`types.ts:109`）需扩为 4 元 |
| `history/rows.rs` fan_out | 从 `Sample` 取 `.values`/`.devid`/`.timestamp`；**需带上 `.quality`**（见 T-Q4） |
| sidecar 协议 `DataUp` | `{devid, samples:[{tag,value,ts}]}`——加可选 `q` 是协议扩展（见 T-Q6） |
| `transform/rhai.rs` | 造 Sample 但不带质量 → 缺省 good |
| `model/discovery.rs` | 用 Sample 只取 `.values`/`.devid` |
| `simulator-v2` / `device-model-platform` | 不消费 rs-iot 数据面（实测 grep 零命中） |

## 5. 接口草案

### 5.1 实时 `GET /api/v1/rtdatas`

cell 变长：`[ts, localTime, value]` 或 `[ts, localTime, value, [q, reason?]]`（质量与 cell[0] `ts` 同源，R3 裁决）。
- **不加查询参数**（`[3]` 一直在，前端直接读；方案 A 相比方案 B 省掉 `?with_quality=1`）。
- 可选优化：`?omit_quality=1` 省带宽（P2，非必需）。

### 5.2 SSE `rtdata` 帧（`RtdataSample`）

```json
{"devid":"dev_em1","values":{"active_power":47.6},"ts":1735000000,
 "quality":{"active_power":{"q":"bad","reason":"BadTimeout"}}}
```
`quality` 为可选键，缺失 = 全 good（旧消费者忽略）。

### 5.3 SSE `rtdatas/subscribe`（ksub / poll 双读源）

`points` cell 同样变长；diff 键为 `(cell[2] 值串, cell[3] 质量)` 复合键（**Q1 裁决，T-Q3 已落地**）——值没变但质量变坏/恢复也触发 `datachange`。

### 5.4 历史 `GET /api/v1/history` / `/history/batch`

`HistoryPoint` 加可选 `quality: Option<String>`（`good|uncertain|bad[:reason]`，缺失 = good）：
```json
{"ts":1735000000,"value":47.6,"quality":"bad:BadTimeout"}   // 旧行 quality 缺失 = good
```
`history/stats` 的 `last` 可带质量；`min/max/avg/sum` 仍只算数值 lane（不含质量列）。

### 5.5 外部插件协议（新增可选字段，向后兼容）

`DataUp` 的 sample 加可选 `q`：
```
{devid, samples:[{tag, value, ts, q?:"good|uncertain|bad", reason?:"..."}]}
```
旧外部插件不发 `q` → 缺省 good。

## 6. 可编译改动清单（T-Q1–T-Q6）

> 「可编译」指：每步完成后 `cargo build` / `cargo test` 通过，不是"一次全改完才编译"。

### T-Q1 `Sample.quality` 字段 + 57 处字面量（P0，~2h）
- `src/types.rs`：加 `Quality`（`Good`/`Uncertain`/`Bad`，`rename_all=lowercase`）与 `TagQuality { q, reason: Option<String> }`；`Sample` 加 `quality: BTreeMap<String, TagQuality>`（`#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]`）。
- **57 处字面量**机械补 `quality: BTreeMap::new()`：`src/` 45 处 + `tests/` 12 处（清单见 §4.1 的可复现命令）。
- ⚠️ `Sample` **未派生 `Default`**（`src/types.rs:99` 只有 `Debug, Clone, Serialize, Deserialize`）——要么给它加 `Default`（`Hwid` 需满足），要么 57 处逐一手工补 `quality: BTreeMap::new()`。建议后者（改动最小、无连带）。
- 验收：`cargo build` + `cargo test --lib` 绿；无行为变化。

### T-Q2 OPC UA StatusCode 透传（P0，~2h）

**实施状态**：已完成（2026-12-26，`QLY-T-Q2`）。`data_value_to_quality` 三态映射（Good→None、Bad→`Some(Bad, 状态名)`、Uncertain→`Some(Uncertain)`、无 value→`Some(Bad, "NoValue")`），轮询批量读与订阅聚合两路径同步落 `Sample.quality`，Good 不写条目（缺省语义）。
- `src/plugin/builtin/opcua_client/convert.rs`：新增 `data_value_to_quality(dv) -> Option<TagQuality>`（Good/无 status → None；Bad → `Some(Bad + reason=StatusCode名)`；Uncertain → `Some(Uncertain)`）。
- `opcua_client/mod.rs:1196-1217`：坏质量点**同时**插 `values[field]=Null`（沿用）**和** `quality[field]=...`。
- `mod.rs:428` 订阅路径同样处理。
- 验收：新增单测断言 Bad/Uncertain/无 status 三态；e2e 对 simulator-v2 的 OPC UA 从站验证透传。
- **注意**：`data_value_to_sample` 保持原签名不动（避免 5 处调用点连锁），新增独立函数。

### T-Q3 rtdata cell 追加第 4 位（P0，~3h）

**实施状态**：已完成（2026-12-26，`QLY-T-Q3`，方案 A）。rddata 写路径：有效值走原 HSET（无质量三元组、有质量四元组）；坏质量点（`Null` + 有质量条目）走 `flush_rmw`——按 devid 一次 `HMGET` 取旧 cell、拼 `[旧 ts, 旧 localTime, 旧值, [q, reason?]]`、一次 HSET（D1：坏质量不删值）。无旧 cell 时跳过（不写孤质量）。SSE 订阅 diff 键纳入质量（Q1）。
- `src/db/rtdata.rs:142`：`let cell = to_string(&(ts, local_time, val_str, quality_opt))`——`quality_opt = sample.quality.get(tag).map(|q| [q.q_str(), q_ts, reason])`。
- **R3 已决：质量位 `ts` 用采集时刻**（与 cell 第 1 位 `ts` 同源，即 `sample.timestamp`），不做"仅质量变化时更新"的进程内 last-quality 表。理由：实现简单、可测、无额外状态；前端"质量何时变坏"的精度损失记入已知简化（§8/§9）。将来要精确到变化时刻时，只需在写路径加一张 `per-(devid,tag)` 上次质量表，cell 形状不变。
- **Q1 已决：质量变化要推**。`routes_rtdata_subscribe.rs` 的 diff 键从 `cell[2]`（值串）改为 `(cell[2], quality_str)` 元组——`value_str` 改为返回 `"{value}\u{1}{quality}"` 之类的复合键，或在 `value_str` 旁新增 `diff_key(cell)`；「值没变但质量变坏」也触发一帧 datachange。
- 验收：单测断言 cell 长度 3（无质量）与 4（有质量）；旧断言 `cell[2] == "42.5"`（`rtdata_isolation_e2e.rs:291`）不变；新增「值不变、质量 good→bad ⇒ 推一帧」的订阅 e2e。

### T-Q4 pipeline/SSE 带质量（P0，~2h）

**实施状态**：已完成（2026-12-26，`QLY-T-Q4`）。`RtdataSample.quality`（可选键，空 = 全 good）+ pipeline 聚合按 dev 同 tag 后写覆盖（**含清除**：后一拍无质量条目则移除前拍 bad）+ `HistoryRow.quality` 由 fan_out 从 `sample.quality` 取值填入。
- `src/pipeline.rs:325` `RtdataSample` 聚合：`quality` 与 `values` 同步按 dev 聚合（同 tag 后写覆盖）。
- `src/event_bus.rs:26` `RtdataSample` 加 `quality: BTreeMap<String, TagQuality>`（`serde(default)`）。
- `src/history/rows.rs`：`HistoryRow` 加 `quality: Option<TagQuality>`；`fan_out`（`rows.rs:335`）从 `sample.quality.get(tag)` 取值填入。
- 验收：SSE 帧带 quality；历史行带质量。

### T-Q5 Chronix `v_quality` 列 + **读路径修复**（P1，~4h，风险最高）
- `src/history/chronix.rs:1126` `insert_history_rows`：加 `v_quality` 字段（`String`，缺省不写）。
- **`select_history_rows`（`1063-1072`）**：把"枚举所有 `v_` 列"改为**排除 `v_quality`**（或按已记录的 lane 取唯一 `v_*` 列）。
- **`select_downsample_rows`（`849-870`）**：`v_quality` 标非 `ColumnRole::Field`（或显式从 `fields` 剔除）。
- `HistoryPoint`（`src/history/mod.rs:40`）加 `quality: Option<String>`。
- `routes_history.rs`：`history` 响应加 `quality`；`stats` 的 `last` 带质量。
- 验收：**必须**新增回归测试——写含质量的点 + 写不含质量的点 → 混合读 → 断言值不被 `v_quality` 污染、质量正确回读（这是本设计的关键回归锁）。

**实施状态**：已完成（2026-12-26，`QLY-T-Q5`）。`v_quality` 紧凑串编码 `good`/`uncertain`/`bad[:reason]`；三条读路径排除质量列：`select_history_rows` 显式排除 `v_quality` 索引、`select_downsample_rows` 从聚合候选剔除、`point_to_history`（`last_value`）跳过 `v_quality` 防止 `v_str` 点的值被质量串顶替。REST：`/history` 与 `/history/batch` 的点加可选 `quality` 键（good 省略），`/history/stats` 加 `last_quality`（`last` 保持纯数值）。回归锁覆盖 float/str 两 lane、schema 增长两方向、`count`/`avg` 聚合与 `last_value`。

### T-Q6 前端/协议收尾（P1–P2）
- 前端 v1 `RtdataCell` 类型扩 4 元（`types.ts:109`）；v2 原型质量列接真值。
- `docs/reference/rest-api.md`：`/rtdatas` cell 形状、`/history` quality 字段、SSE 帧。
- `docs/reference/external-plugin-protocol.md`：`DataUp` 可选 `q` 字段。
- `docs/architecture.md` §存储布局：rtdata cell 与 Chronix 列更新。
- 外部插件（`sidecar_client/mod.rs:89` `DataUpSample`）加可选 `q`。

**实施状态**：已完成（2026-12-26，`QLY-T-Q6`）。`DataUpSample` 加 `q: Option<Quality>` + `reason: Option<String>`（非法 `q` 整帧拒收，缺省/good 不写条目）；`by_ts` 合并时同步聚合质量进 `Sample.quality`；v1 `RtdataCell` 扩为 `[ts, localTime, value, QualityCell?]`、SSE `applyRtdataSamples` 仅在非 good 时写第 4 位；三份参考文档与 v2 原型质量列同步（原型/设计标准文件仍为待评审工作区改动，未随本提交入库）。

### T-Q7 深度审查修复（2026-12-25，`QLY-T-Q7`）

对 T-Q1–T-Q6 全部提交做深度审查后修复三处缺陷（均含反向验证的回归测试）：
- **P0-1 批内后写覆盖**（`src/db/rtdata.rs`）：同批"先坏后好"时，旧实现先 `flush_pending`（好值 HSET）再 `flush_rmw`（用旧 cell 拼四元组）——rmw 后执行会把本批更晚写入的有效值回滚成"旧值 + 坏质量"。改为 `RmwPairs = HashMap<(devid, field), qcell>`，有效值写入前 `rmw.remove((devid, field))`，使坏质量 RMW 与值 HSET 的最终结果等价于按输入顺序后写覆盖。回归：`write_batch_intra_batch_bad_then_good_keeps_good_value`、`write_batch_intra_batch_good_then_bad_keeps_value_with_quality`、`write_batch_cross_chunk_bad_then_good_keeps_good`。
- **P0-2 前端 SSE 合入坏质量值**（`frontend/src/stores/monitor.ts`）：SSE `rtdata` 帧对坏质量点带 `values[tag]=null`（`SampleValue::Null`），旧合入用 `String(null)="null"` 覆盖 `cell[2]`，有效值从界面消失。改为 `null` 值时保留 `cell[2]`、仅更新第 4 位质量（同后端 RMW 语义）；无旧值时跳过（不写孤质量）。类型 `RtdataSample.values` 加 `null`。回归：`onRtdataNotify null 值（坏质量点）不覆盖有效值，只更新质量位`。
- **P0-3 OPC UA 轮询全坏设备投递**（`src/plugin/builtin/opcua_client/mod.rs`）：旧 F-9 逻辑 `dev_good==0 → continue` 跳过整设备，最该报坏的场景在 rtdata/history/SSE 全部静默。改为仍投递携带 `quality` 的 Sample（值全 `Null`；rtdata 走 RMW 保留旧值 + 更新质量位、history 因值为 `Null` 自然跳过、SSE/前端拿到质量）；`round_status` 的 `tick_fail` 健康信号不变。回归：`opcua_polling_all_bad_quality_still_delivers_marker`（真实 OPC UA server，点表指向不存在节点）。

## 7. 验收

| 任务 | 测试 |
|---|---|
| T-Q1 | `cargo build` 全绿；60 处字面量编译通过 |
| T-Q2 | OPC UA Bad/Uncertain/Good 三态单测；对 simulator-v2 从站 e2e |
| T-Q3 | cell 长度 3/4 两形态单测；旧 `cell[2]` 断言不破 |
| T-Q4 | SSE 帧带 quality；`RtdataSample` round-trip |
| T-Q5 | **混合读写回归**：含质量行 + 无质量行混合读，值不被 `v_quality` 污染；`min/max/avg` 数值 lane 不受影响；`HistoryPoint.quality` 回读正确 |
| T-Q6 | 前端类型编译；rest-api/protocol 文档 `just docs` 绿 |

门禁统一：`cargo test --lib`、`cargo test --tests --no-default-features --features lua -- --test-threads=4`、`cargo clippy --all-targets -- -D warnings`、`just check`。

## 8. 非目标与 P2

- **不改** `SampleValue`（D3）；**不改** cell 前三位（D4）；**不改**设备模型（D6）。
- **P2**：Lua `ctx:set_quality`（对齐 simulator-v2，让脚本判定不确定质量）；无质量协议的更细映射（Modbus 超时 vs CRC 错）；`quality_ts` 精确到"质量变化时刻"（T-Q3 先退化用采集时刻）；`?omit_quality=1`；告警与质量的联动（质量 bad 触发告警）。

## 9. 风险与开放问题

- **R1（最高）**：`select_history_rows` 的 `v_` 前缀枚举是"隐式假设只有一个 v_ 列"。加 `v_quality` 打破该假设，**必须**同 PR 修读路径 + 加回归测试，否则历史值会被质量串污染（静默、且只在有质量行时出现）。
- **R2**：`select_downsample_rows` 对字符串列做 `min/max` 在部分 SQL 引擎可用、部分报错——必须显式排除而非依赖引擎行为。
- **R3（已决，2026-12-26）**：质量位 `ts` 用**采集时刻**（`sample.timestamp` 同源），不做变化时刻精确化。已知简化：前端看到的是"该质量值所属采集拍"，不是"质量首次变坏的时刻"；连续坏质量的每一拍 `quality_ts` 会前进。要精确时在写路径加 per-(devid,tag) 上次质量表即可，cell 形状不变。
- **Q1（已决，2026-12-26）**：SSE 订阅 diff **纳入质量**——diff 键从值串改为 `(值, 质量)` 复合键，「值没变但质量变坏」也推 datachange。
- **Q2**：`v_quality` 用字符串列还是整数码（省空间）。倾向前端可读的字符串（与 simulator-v2 对齐），存储成本可忽略。
- **R4（已修，2026-12-25）**：`write_batch` 的坏质量 RMW 与值 HSET 的固定 flush 顺序破坏"批内后写覆盖"（先坏后好会把好值回滚成坏质量）。已按 `(devid, field)` 后写覆盖修复，见 T-Q7 P0-1。
- **R5（已修，2026-12-25）**：SSE 直合入用 `"null"` 覆盖有效值（后端坏质量点是 `Null` 值 + 质量条目）。已改为保留值、只更新质量位，见 T-Q7 P0-2。
- **R6（已修，2026-12-25）**：OPC UA 轮询"全坏设备"跳过整设备，质量在最该可见处静默。已改为仍投递质量标记，见 T-Q7 P0-3。

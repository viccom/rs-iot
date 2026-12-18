# Lua 仿真容量边界与单实例多 VM 优化 TODO

> **状态**：accepted（待实施——本文只登记边界结论与优化方向，当前不动代码）
> **日期**：2026-12-18
> **实施**：未实施（容量实测已完成，结论落 `docs/architecture.md` §3.2；本文件为后续优化登记）
> **代码**：现状 `src/plugin/builtin/lua_client/mod.rs`（单 VM 串行 `collect`）、`src/plugin/lua_core/api/mod.rs`（校验闸 `Vec<TagSnap>` 线性扫描）、`src/plugin/lua_core/engine.rs`（沙箱 VM 构造）
> **测试**：容量基线见 `docs/architecture.md` §3.2（lua 1000×100 / 500×1000 / 1000×1000 / 250×2000 / 500×2000 / 100×5000 / 4×250×1000）
> **遗留**：T-L1 单实例多 VM、T-L2 校验闸 O(tags²)、T-L3 tag 名构造开销、T-L4 多实例分片部署指引——均未实施

## 1. 背景：实测边界（2026-12-18，16 核 / 31 GiB，release `983910c`）

单 `luaClient` 实例 = 一个 Lua VM，`collect()` 串行执行。固定 `period=1s`、每点每轮变化：

| 形态（设备×点位） | 供给点/秒 | 入库点/秒 | 轮速（目标 1/s） | CPU 均值 | 单拍耗时 |
|---|---:|---:|---:|---:|---:|
| 1000×100 | 100,000 | 99,006 | 0.99 | 1.43 核 | 97 ms |
| 500×1000 | 500,000 | **428,259** | 0.86 | 3.18 核 | 1076 ms |
| 1000×1000 | 1,000,000 | **448,908** | 0.45 | 3.32 核 | 2168 ms |
| 250×2000 | 500,000 | 285,662 | 0.57 | 2.93 核 | 1711 ms |
| 100×5000 | 500,000 | 123,785 | 0.26 | 2.37 核 | 3788 ms |
| **4 实例 ×（250×1000）** | 1,000,000 | **995,345** | **0.99 / 实例** | 9.0 核（进程） | 596–707 ms |

**结论**：单 VM 吞吐天花板 ≈ **45 万点/秒**（1000 点/设备形态），供给再大只掉轮速不增吞吐；
点位向单设备集中会显著劣化（100×5000 仅 12.4 万）；**多实例近线性**（4×250×1000 ≈ 99.5 万）。
rtdata 与配置 lux 已完全隔离（配置库 `lux.dat` 全程约 2 MiB），磁盘不是瓶颈。

## 2. 瓶颈定位（代码事实）

单轮 `collect` 的成本链（`src/plugin/builtin/lua_client/mod.rs`）：

1. **脚本侧**：每点一次 `string.format` 构造 tag 名 + 因果链运算，返回嵌套 table（脚本写法相关，非框架成本）。
2. **`call_collect`**（`mod.rs:567`）：`outer.pairs()` 遍历设备 → `parse_table_to_sample_map`（`mod.rs:616`）逐点 `lua_value_to_sample` + `BTreeMap<String, SampleValue>` 插入（每点一次 String 分配）。
3. **校验闸 `gate_collect`**（`mod.rs:65`）：对每个上报 tag 做 `dev.tags.iter().any(|t| t.name == tag)`（`mod.rs:88`）——`DeviceSnap.tags` 是 `Vec<TagSnap>`（`src/plugin/lua_core/api/mod.rs:55`），**O(tags²)/设备**。1000 点/设备时每设备 100 万次字符串比较，是单设备点数增多时劣化的主因之一。
4. **推 hub**：每设备一个 `Sample`，`send_with_deadline` 逐设备 await（`mod.rs:430` 附近）。

其中 2、3 是框架成本，1 是脚本成本。**单 VM 下这三段串行，无法用多核**；多实例之所以近线性，正是因为绕开了单 VM 串行。

## 3. TODO 项

### T-L1 单实例多 VM（并行 collect）— P2，收益最大

**目标**：一个 `luaClient` 实例内按设备分片跑 N 个 Lua VM，`collect` 并行执行后合并推 hub，使单实例吞吐随 VM 数近线性提升（对标多实例的实测线性）。

**设计思路**：
- `mlua` 已启用 `send` feature（`Cargo.toml:157`），`Lua` 可跨 `tokio::spawn` 移动——不需要专用线程或 `spawn_blocking`。
- 实例配置新增 `app_config.vm_shards`（缺省 1 = 现状零变化）；`>1` 时按 `devid` FNV 分片（复用 `pipeline::route` 同款算法），每分片一个 VM，各持独立 `acc` 状态（脚本状态天然按设备隔离，分片不破坏因果模型）。
- 每拍 `join_all` 各分片的 `call_collect`，合并 `Vec<(devid, values)>` 后走现有校验闸与推 hub 路径（闸与 hub 逻辑不变）。
- **热加载语义**：`Evt::Reload` 当前是单 VM 替换（`mod.rs:334` `let mut lua = lua`）；多 VM 下须广播式替换（逐分片 `reload_vm`，失败回退旧 VM 的语义按分片独立），`vm_restart_count` 计总数。
- **IO 引擎**：`IoEngine` 是 mpsc request/response（`spawn_io_task`），多 VM 共享一个 IO task 理论可行，但需核实 `ctx:request` 的多在飞请求匹配语义（当前单 VM 下无并发在飞）；若不支持，按分片各建 IO 引擎（连接数 ×N，需评估对端连接限制）。

**风险与冲突核对**：
- 不动 `Source` trait / `InstanceManager` / hub / pipeline——仍是一个实例一个 task，只在 task 内并行，符合「单实例单 task」架构约束。
- `StatTracker` 语义：`tick_ok/fail` 仍按「一轮」计（合并后计一次），不随 VM 数变化。
- 内存：每 VM 独立 Lua 堆（`mem_limit_mb` 按 VM 计），N 个分片 = N×内存上限，需在配置校验里提示。
- 脚本副作用：`on_init`/`kv_set`/`ctx:log` 等带副作用的回调会按分片执行 N 次——**必须在文档明示**，`vm_shards>1` 时脚本须幂等；`ctx:kv_*` 是实例级共享（lux `luakv:<inst>`），多 VM 并发写同一 key 有竞态，需在指南中约束。

**验收**：1000×1000 形态下 `vm_shards=4` 吞吐 ≥ 150 万点/秒（单 VM 44.9 万的 3 倍以上，留合并开销余量）；轮速 ≥0.9；`write_fail=0`、`dropped=0`、`gate_rejected=0`；热加载与 e2e 全绿。

### T-L2 校验闸 O(tags²) → O(tags) — P2，低风险高收益

**目标**：消除单设备点数增多时的平方劣化（100×5000 形态的 12.4 万点/秒有相当部分耗在此）。

**方案**：`DeviceSnap` 增补 `tag_set: HashSet<String>`（或 `HashMap<String, ()>`，`model_snapshot` 构建时一次性生成，`src/plugin/lua_core/api/mod.rs:63`），`gate_collect`（`lua_client/mod.rs:65`）与 `api/mod.rs:186`/`:221` 的 `note_rejected` 路径改用 `contains`。`tags: Vec<TagSnap>` 保留（`ctx:tags` API 的顺序输出不变）。

**风险**：纯查询结构替换，无行为变化；`model_snapshot` 构建成本 +O(tags) 一次性。单测锚定「1000 点设备校验 1000 个 tag 的比较次数」即可。

**验收**：100×5000 形态入库点/秒较基线提升 ≥30%（基线 12.4 万）；功能 e2e 全绿。

### T-L3 tag 名构造开销 — P3，脚本侧为主

`string.format("p%05d", i)` 每点每轮一次，是脚本侧最大单项开销之一（1000 点/设备 × 1000 设备 = 100 万次/拍）。方向：
- **指南层**（零代码）：在 `docs/guides/lua-script-guide.md` 增补「大点表脚本优化」——tag 名预生成到模块级 table（`local NAMES = {} for i=1,N do NAMES[i]=string.format(...) end`），`collect` 内只做 `t[NAMES[i]] = v`。预期可省掉每拍 100 万次 format。
- **框架层**（可选）：`ctx:tags(devid)` 已返回点表，但同步 API 不能预生成名字；无额外框架改动需求。

**验收**：同脚本改用预生成 tag 名后，1000×1000 单 VM 吞吐提升 ≥15%（基线 44.9 万）。

### T-L4 多实例分片部署指引 — P3，纯文档

在 `docs/guides/lua-script-guide.md` 或运维文档增补「Lua 大规模仿真部署建议」：按约 **25 万点/实例** 切分多个 `luaClient` 实例（各绑独立设备集），实测 4 实例可达约 100 万点/秒；说明单实例 45 万/秒天花板与形态影响（单设备点数 ≤1000 为高效区）。

## 4. 明确不做（non-goals）

- **不引入多线程 Lua 运行时依赖**（如 LuaJIT threads / 外部 worker 进程）：T-L1 用现有 `mlua` + tokio 即可，不新增依赖。
- **不改 `Source` trait 或 hub/pipeline 契约**：并行限制在实例 task 内部。
- **不做 simulator-v2 式「仿真内核直写共享内存」改造**：rs-iot 的 luaClient 定位是采集器（脚本输出须经校验闸与入库管线），与 simulator-v2 的仿真内核口径不同，不追求其 99 万/秒数字。

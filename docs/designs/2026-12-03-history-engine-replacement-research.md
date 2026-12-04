# rs-iot 历史引擎替换选型调研（2026-12-03）

> **状态**：superseded（research-complete；**已被 [Chronix 迁移设计](2026-12-03-history-chronix-migration-design.md) 的 fork 裁决取代（2026-12-04）**）
> **范围**：为 rs-iot 替换内嵌 tsink 历史引擎做两方向调研——① Rust 生态嵌入式引擎；② 外部独立时序数据库。另含 ReductStore 专项深挖。
> **输入**：主会话契约实测 + 三路只读子智能体调研（嵌入式 / 外部独立 / ReductStore）
> **证据分级**：`[已验证]` = 本轮命令或代码实测；`[未验证]` = 引用的公开资料或子智能体结论，需 POC 确认
> **关联**：[tsink 选型决策](../decisions/2026-08-24-history-storage-tsink-selection.md)｜[历史总设计](2026-08-24-history-storage-master-plan.md)｜[REST 契约](../reference/rest-api.md) §4.18

## 0. 结论

1. **Rust 生态没有成熟到可直接替换 tsink 的嵌入式 TSDB。** 最接近的是 tsink 本身、Chronix 0.11、Alopex Skulk 0.4，后两者均为 2026 年 pre-1.0、下载量 <600，只能做 POC。
2. **外部独立引擎是当前唯一低风险路径；首选 GreptimeDB standalone。** 单 Rust 二进制、Apache-2.0、本地 WAL、SQL `date_bin` 可精确映射 rs-iot 的桶起点语义，且未见 tsink 式“元数据重写与查询共用一把锁”。
3. **ReductStore 不适配。** 它是面向 blob 的时间索引对象存储：无服务端六聚合、每数值点约 45–51B 元数据、无法无 HTTP 嵌入，替代 tsink 不成立。
4. **tsink 的问题是设计问题，不是补丁问题。** 探针已证明读侧故障根因是 catalog 指纹重算独占可见性栅栏，但 checkpoint 路径与高 RSS 区间未覆盖，且段数无界增长的上游驱动力未修。
5. **CnosDB 技术上可作备选，但 AGPL-3.0 是硬门槛。** 二进制 85 MiB、空闲 RSS 48.6 MB（实测），有 `time_window(start_time)` + gapfill、倒排索引、TTL 与 singleton 模式；但 AGPL-3.0、DataFusion 27 fork（2023）、Linux 发行物停在 2025-09，商业分发前必须法务确认。
6. **三平台（Windows/Linux/macOS）约束下，CnosDB 因无 macOS 官方包应移出短名单。** 官方发行物齐全的是 GreptimeDB、VictoriaMetrics、Prometheus、QuestDB（macOS 需自备 JDK）、IoTDB（JVM）。

## 1. 硬约束

| 约束 | 内容 | 来源 |
|---|---|---|
| 写负载 | 100,001 series × 100k pts/s（bench 拓扑）；现网仅 154 series | `AGENTS.md`、`bench/history-100k/` |
| 读负载 | 200 QPS；p99 < 500 ms | 同 bench 判据 |
| 查询契约 | 半开窗、六聚合 `min/max/avg/sum/count/last`、固定桶 `interval`、`limit` 取最旧 n | `docs/reference/rest-api.md` §4.18 |
| 持久化 | 崩溃不丢秒级数据（WAL-first） | 历史引擎验收线 |
| 部署 | 边缘单机，资源受限；单进程/单 sidecar | `AGENTS.md` |
| 许可 | 宽松许可（MIT/Apache/BSD），无功能墙 | 选型门槛 |
| 存量数据 | **不要了**，测试阶段直接清空（2026-12-03 用户裁决） | 会话指令 |
| 接口兼容 | REST 契约与前端尽量不动 | 同上 |

## 2. 现状根因（tsink）

`[已验证]` 同拓扑同负载 30 分钟对比（`bench/history-100k/out/REPORT-20261203-110856.md` §9.1 与探针轮 152744）：

| 指标 | 基线轮 | 探针轮（栅栏内指纹重算置空） |
|---|---|---|
| 栅栏长持有 | 143 次（最差 25.2 s） | 0 次 |
| 读失败 | 5,030（1.4%） | 0 |
| 读 p99 / p50 | 4,633 / 23.6 ms | 2,115 / 9.6 ms |
| 写吞吐 / 丢失 | 99,897 pts/s / 224,375 行 | 99,993 pts/s / 0 |

根因定位：`tsink_fork` 的 `registry_catalog.rs:1039` 在可见性写栅栏内做 O(段数×series) 指纹重算，持锁时间随段数线性增长。

`[已验证]` 探针已回退，`tsink_fork` 工作树干净（HEAD `fceb679`），无半成品。

**为什么仍判定“不彻底”**（上一轮结论，本轮未推翻）：

- 12:23 轮只有 106 段却出现 10 次长持锁、最差 34.3 s，探针解释不了；checkpoint 路径（每 100 笔 delta 全量重写 catalog 主文件）未动。
- 探针轮 RSS 峰值 9.9 GiB，未覆盖基线末期的 16.9–17.5 GiB 高 RSS 区间。
- 段数无界增长（L0 471，判据 ≤20）的驱动力是压实预算受限，rs-iot 未透传任何压实旋钮。

## 3. 方向 1：Rust 嵌入式引擎

`[未验证]`（子智能体基于 crates.io/lib.rs/GitHub 检索，未逐一编译压测）：

| 候选 | 版本/日期/下载 | 能力 | 主要缺口 | 分 |
|---|---|---|---|---|
| tsink | 0.10.2 / 2026-04-30；6.7k | 嵌入、WAL-first、`select_many`、六聚合 | 目标规模无公开证据；即现引擎 | 4 |
| Chronix | 0.11.0 / 2026-11-27；548 | 嵌入、WAL-first、SQL/PromQL、`time_bucket`、rollup 六聚合 | pre-1.0、零社区、无规模证据 | 3 |
| Alopex Skulk | 0.4.0 / 2026-07-31；126 | 嵌入、WAL-first ACK、SQL-TS `TIME_BUCKET`、约 180k pts/s WAL ACK | v0.5 才有 downsampling；默认需 Nim parser | 3 |
| Ugnos | 0.6.0 / 2026-03-10；1.3k | 嵌入、WAL/snapshot/segment、PromQL-like、TTL | 需显式 `flush()` 才保证持久化；无 SQL | 2 |
| 其他（Timon/Sonnerie/Timslite/redb 等） | — | KV/列式/工具库 | 无时序索引、降采样与 WAL-first 写路径 | ≤2 |

**结论**：严格按“成熟 + 可嵌入 + WAL-first + 100k series/100k pts/s 已验证”，没有任何候选满足。`Chronix`、`Alopex Skulk` 功能面最接近，可作为 2 周 POC；不建议直接替换。

## 4. 方向 2：外部独立时序数据库

`[未验证]`（公开资料；无候选公布本工况 p99）：

| 候选 | 形态/内存 | 写入 | 查询映射 | 持久化/TTL | 许可 | 分 |
|---|---|---|---|---|---|---|
| **GreptimeDB** | Rust 单机；内存池/扫描上限可配 | 285k rows/s @8C/16G；2M series | SQL `date_bin(interval,ts,start)` + 六聚合，`/v1/sql` | 本地 WAL；库/表 TTL | Apache-2.0 | **4.5** |
| **VictoriaMetrics** | Go 单静态二进制；缓存/查询内存可限 | 1.5M samples/s、50M series（未给硬件） | `query_range` + MetricsQL `*_over_time`，桶/ts 需适配 | 定期落盘；kill -9 可恢复，最后几秒可能丢 | Apache-2.0 | **4.0** |
| **QuestDB** | JVM；最低 8GB/推荐 32GB | 8.59M rows/s @32C/256G | SQL `SAMPLE BY`；`ALIGN TO FIRST OBSERVATION` 语义需适配 | 默认 nosync，可改 adaptive（最多丢 50ms） | Apache-2.0 | **3.5** |
| CnosDB | Rust 单机/分布式；`-m` 设内存池；空载 RSS 48.6MB（实测） | 无公开 100k/s 组合证据 | SQL `time_window(ts, interval, slide, start_time)` + gapfill | WAL 默认 `sync=false`；数据库级 TTL | **AGPL-3.0** | 3.5（许可合格时 4.0） |
| Apache IoTDB | JVM 多进程（ConfigNode/DataNode） | 官方称数千万点/s（无硬件） | SQL `GROUP BY TIME` + 六聚合 | WAL + TTL | Apache-2.0 | 3.0 |
| Prometheus | Go 单二进制 | 无吞吐承诺 | PromQL `query_range`，需 remote-write receiver | WAL + 2h block | Apache-2.0 | 2.5 |
| TimescaleDB | PG extension | 131k rows/s @8C/16G | `time_bucket` 精确 | PG WAL；retention 属 TSL | Apache-2 + TSL | 2.0 |
| InfluxDB 3 Core | 单进程 | GA 无可靠 100k 数据 | SQL `DATE_BIN` | WAL + Parquet；查询 72h 墙 | MIT/Apache-2 | 1.5 |

**首选 GreptimeDB standalone**：唯一同时满足单 Rust 二进制、Apache-2.0、本地 WAL、SQL 精确桶起点、内存可限、无 tsink 式全局 catalog 写锁的候选。**风险**：v1.0 GA 较年轻；目标工况 p99、compaction 争用、30 天磁盘与 WAL replay 均未验证，必须 POC。

**备选**：VictoriaMetrics（最成熟，但可能丢最后几秒）、QuestDB（吞吐高，但 JVM 内存与 8GB 起步不适合小边缘盒子）。

### 4.1 体积与内存：GreptimeDB 到底重不重

`[已验证]` 发布物体积（GitHub Releases v1.3.2，2026-11-30）：

| 平台 | 压缩包 |
|---|---|
| linux-amd64 | 174.9 MiB |
| linux-arm64 | 174.9 MiB |
| darwin-arm64 | 159.2 MiB |
| windows-amd64 | 194.4 MiB |

`[已验证]` Linux 包解包后的实际二进制：**605 MiB**（`file` 为 x86-64 ELF；`strip` 后 **439 MiB**）。压缩包 174.9 MiB；macOS arm64 包 159.2 MiB 是用户看到的 159 MB 来源。**磁盘体积 ≠ 运行内存**，但 605 MiB 的未裁剪二进制对边缘设备的 flash/升级包确实是负担。

`[已验证]` 空闲内存实测（本机 31 GiB，默认配置，启动 20s）：**RSS 136 MiB**，VSZ 820 MiB。

`[已验证]` 作为对照，VictoriaMetrics v1.157.0 linux-amd64：**二进制 28 MiB（静态链接）**，空闲 RSS **28.2 MB**（启动 12s）。如果“体积/资源”是第一约束，VM 比 GreptimeDB 小一个数量级；代价是可能丢最后几秒（`-inmemoryDataFlushInterval` 可调）与 MetricsQL 桶语义适配。

`[已验证]` GreptimeDB 的内存几乎全部可配（`config/config.md` v1.3.2）：

| 配置 | 默认 | 说明 |
|---|---|---|
| `query.memory_pool_size` | 0（不限） | 聚合/排序/join/扫描合并；**边缘部署必须显式设**，如 `512MB` 或 `20%` |
| `region_engine.mito.scan_memory_limit` | 25% | 扫描内存上限，支持绝对值/百分比 |
| `global_write_buffer_size` | 1/8 内存，上限 1GB | 全局写缓冲 |
| `sst_meta_cache_size` / `page_cache_size` | 1/8 内存（前者上限 512MB） | 可设 0 关闭 |
| `vector_cache_size` / `selector_result_cache_size` 等 | 1/16 内存，上限 512MB | 可设 0 关闭 |

结论：**空载 RSS 约 136 MiB，运行内存可配**；磁盘体积是主要短板（605 MiB → strip 后仍有 439 MiB）。构建侧可通过裁剪 feature + LTO 缩小二进制，但需自行维护构建链，`[未验证]`。

### 4.2 CnosDB 专项（2026-12-03 追加）

仓库：`../tsdb-research/cnosdb`（浅克隆，HEAD `14c13e3`，2026-10-24）。

`[已验证]` 代码与运行实测：

| 维度 | 事实 |
|---|---|
| 许可 | **AGPL-3.0**（`LICENSE.md`；GitHub API `license.spdx_id = AGPL-3.0`） |
| 形态 | Rust workspace；`cnosdb run -M singleton` 可单进程运行，也支持 query/tskv/分布式部署 |
| 二进制 | amd64 `.deb` 34.0 MiB，解包后 `/usr/bin/cnosdb` **85.0 MiB（89.1 MB）**；`cnosdb-cli` 16.3 MiB；strip 后体积不变 |
| 空闲内存 | `-M singleton -c 2 -m 1` 启动 12s 后 **RSS 48.6 MB**（本机实测） |
| 存储引擎 | `tskv`：WAL（zstd，默认 `sync=false`）+ mem cache（默认 128MB）+ TSM 列式文件 + 分层 compaction + 前向/倒排索引 |
| 查询引擎 | DataFusion **27.0.0** 的 CnosDB fork（`branch=27.0.0`，`Cargo.lock` 锁到 `37f57fe5`） |
| 时间窗口 | `time_window(ts, interval, slide, start_time)`，支持显式起点；另有 `time_window_gapfill` / `interpolate` / `locf` |
| 接口 | `POST /api/v1/sql`、`/api/v1/write`（line protocol）、Prom/OpenTSDB、Flight SQL、TCP |
| TTL | 数据库级 `WITH TTL`，默认无限 |
| 内存治理 | `-m/--memory`（GB）→ `GreedyMemoryPool`；CLI 默认 **16G**，会覆盖配置文件，边缘部署必须显式传小值 |
| 其他默认 | `enable_report = true`（24h 遥测），需关闭 |
| 活跃度 | 1,754 stars / 315 forks / 84 open issues；最后 push 2026-10-23；v2.5.0（2026-10-23）只发了 Windows 包，Linux deb 停在 2.4.3.4（2025-09-26） |

**评估**：

- 技术面是完整 TSDB，不是玩具：倒排索引、列式 TSM、分层 compaction、WAL、TTL、gapfill 都在，窗口起点语义也比 VictoriaMetrics 好适配。
- 体积与空载内存明显小于 GreptimeDB 发布包（89 MB / 48.6 MB），对边缘盒子更友好。
- **AGPL-3.0 是决定性风险**：rs-iot 若作为产品分发或对外提供网络服务，AGPL 的源码提供义务与商业授权边界必须先过法务；这比性能和体积都优先。
- **跨平台缺口**：官方发行物只有 Windows zip 与 Linux deb/rpm，**没有 macOS 包**；三平台要求下需自行在 macOS 构建（Rust 源码可编译，但无官方产物/验证）。
- **维护风险**：DataFusion 27 是 2023 年版本；Linux 发行物一年多未更新；单机模式可用但项目重心在分布式。
- **默认内存不安全**：CLI 默认 16G 覆盖配置，且 GreedyMemoryPool 不感知 cgroup；部署脚本必须显式 `-m`。

### 4.3 跨平台可用性（Windows / Linux / macOS）

`[已验证]` 官方发行物（GitHub Releases，2026-12-03 查询）：

| 引擎 | Windows | Linux | macOS（Intel/ARM） | 形态 | 许可 |
|---|---|---|---|---|---|
| **GreptimeDB** | ✓ amd64 | ✓ amd64/arm64 | ✓ amd64/arm64 | 单二进制 | Apache-2.0 |
| **VictoriaMetrics** | ✓ amd64 | ✓ amd64 | ✓ amd64/arm64 | 单二进制 | Apache-2.0 |
| Prometheus | ✓ amd64/arm64 | ✓ 多架构 | ✓ amd64/arm64 | 单二进制，需 remote-write | Apache-2.0 |
| QuestDB | ✓ rt-windows（自带 JRE） | ✓ rt-linux | △ 仅 `no-jre-bin` + 自备 JDK，无原生 macOS 包 | JVM | Apache-2.0 |
| Apache IoTDB | ✓ 需 JDK | ✓ 需 JDK | ✓ 需 JDK | JVM 多进程 | Apache-2.0 |
| CnosDB | ✓ zip | ✓ deb/rpm | ✗ **无官方包** | 单二进制 | AGPL-3.0 |
| InfluxDB 3 Core | ✗ 官方仅 Linux/macOS | ✓ | ✓ | 单二进制 | MIT/Apache-2 |
| TimescaleDB | ✗ 无 Windows 原生包 | ✓ | △ 需自行编译 PG 扩展 | PG extension | Apache-2 + TSL |
| Rust 嵌入（tsink/Chronix/Alopex） | ✓ 可编译 | ✓ | ✓ | 库，无 sidecar | MIT/Apache |

**结论**：满足“三平台都有官方发行物”的只有 **GreptimeDB、VictoriaMetrics、Prometheus、QuestDB（macOS 需自备 JDK）、IoTDB（JVM）**。CnosDB 因 macOS 无官方产物 + AGPL，在三平台约束下应移出短名单；除非接受 macOS 自行构建且法务认可 AGPL。

**部署注意**：Windows 上没有 warden（本机是 Linux 进程守护），sidecar 需注册为 Windows Service（NSSM/WinSW）或由 rs-iot 自管；如果不想在 Windows 上引入额外服务，只有嵌入式 Rust 方案能保持零 sidecar。

### 4.4 VictoriaMetrics 源码级适配评估（2026-12-03）

仓库：`../tsdb-research/VictoriaMetrics`（Go，HEAD `c97a16e`，2026-12-02）。**Go 无法嵌入 Rust 进程**，只能 sidecar + HTTP。

**写入面**（三选一，按工作量从低到高）：

| 方式 | 端点 | 代价 |
|---|---|---|
| Prometheus 文本导入 | `POST /api/v1/import/prometheus` | 无新依赖，`metric{devid="x"} value ts_ms`；每行一条，100k/s 需实测 |
| Influx line protocol | `POST /write?db=...` | 无新依赖；默认指标名会变成 `measurement_field`，需 `-influxSkipSingleField` |
| Remote write | `POST /api/v1/write` | 需加 `prost` + `snap`（protobuf+snappy），吞吐最好 |

**查询面**（六聚合可直接映射）：

| rs-iot | MetricsQL |
|---|---|
| `min/max/avg/sum/count` | `min_over_time(m[I])` / `max_over_time` / `avg_over_time` / `sum_over_time` / `count_over_time` |
| `last` | `last_over_time(m[I])` |
| raw 点 | `GET /api/v1/export?match[]=m&start=ms&end=ms`（流式 JSON lines，可提前停止实现 `limit` 取最旧 n） |
| 整窗 stats | `/api/v1/query` 六次，或一条 `union(label_set(min_over_time...,"agg","min"), ...)` |

**已核对的语义差异（最关键）**：

- tsink 桶：`origin=start`，桶 `[bucket_start, bucket_end)`，空桶跳过（`tsink_fork/src/query_aggregation.rs:578-630`）。
- VM 窗口：`(t-window, t]`，左开右闭（`app/vmselect/promql/rollup.go:770-786`）；空桶返回 NaN 并在响应前删除（`app/vmselect/prometheus/prometheus.go` `removeEmptyValuesAndTimeseries`）——空桶行为与 tsink 一致。
- **映射方法**：把评估时间设为 `bucket_end - 1ms`，窗口 `[I]`，即覆盖 `[bucket_start, bucket_end)`；再把返回时间戳改写回 `bucket_start`。
- **必须 `nocache=1`**：默认启用结果缓存时，VM 会把 start/end 对齐到 step 的整数倍（`app/vmselect/promql/eval.go:78-112`），会破坏 rs-iot 以查询起点为桶原点的语义。
- `query_range` **没有 `limit` 参数**（`app/vmselect/prometheus/prometheus.go:981-1100`）；`limit` 取最旧 n 需客户端截断或走 `/api/v1/export` 早停。

**实测到的风险（POC 必查）**：

1. **写入到可查有约 5s 延迟**：`import/prometheus` 返回 204、`vm_rows_added_to_storage_total=1`，但 1–3s 内查询为空，约 6s 后才可见；`-inmemoryDataFlushInterval=100ms`、`-search.latencyOffset=0`、`-search.disableCache` 均未消除。根因未定位。对 200ms 刷新的 BI/实时曲线是硬伤，必须 POC 定位或接受 5s 滞后。
2. **持久化不是 WAL-first**：默认 `-inmemoryDataFlushInterval=5s`（`app/vmstorage/main.go:59`），kill -9 最多丢 5s；调到 1s 仍有秒级丢失，不满足“崩溃不丢秒级”的原验收线。
3. 历史补录：`-maxBackfillAge` 默认等于 retention（`app/vmstorage/main.go:34-36`），30 天内乱序可入；超出拒绝。

**工作量估算（最小路径）**：

| 改动 | 规模 |
|---|---|
| 新增 `src/history/vm/` 适配器（写文本导入、query_range/export、stats、错误映射） | ~800–1,200 行 |
| `src/history/engine.rs` / `writer.rs` 替换（删 tsink 内部实现约 5.1K 行） | 净减 |
| `[history]` 配置 21 → ~7 键（url/retention/batch/timeout/flush/latency/内存） | ~150 行 |
| 遥测：34 个 `rs_iot_history_*` 指标名重新定义（保留 REST/前端契约） | ~250 行 |
| 单测 + e2e 适配（REST 契约不变，19 项可复用） | ~400–600 行 |
| **合计** | **约 1.5–2.3K 行、2–3 周（含 POC）** |

**结论**：VM 的适配面比 GreptimeDB 小（六聚合一一对应、无需 SQL 方言、文本导入零新依赖），但有两个必须 POC 否决/接受的硬风险：约 5s 写入可见延迟、非 WAL-first 的秒级丢失。若这两点不可接受，VM 再小也不能选。

### 4.5 M3DB 源码级评估（2026-12-03）

仓库：`../tsdb-research/m3`（Go，HEAD `ea708d3`，2026-10-19；Apache-2.0；4.9k stars）。

**形态**：`m3dbnode` 一体化进程（dbnode + coordinator + 内嵌 etcd，`config/m3db/local-etcd/generated.yaml`），另有 `m3query`、`m3aggregator` 等独立组件。不是单二进制边缘组件，是一套分布式 TSDB。

**存储与查询（代码事实）**：

| 项 | 事实 |
|---|---|
| WAL | commitlog：默认 `flushEvery=1s`、block `15m`（`src/dbnode/persist/fs/commitlog/options.go:43-50`）；fsync 可选 |
| 块/保留 | namespace 块默认 2h；示例 retention `48h`（`config/m3db/local-etcd/generated.yaml:6`） |
| 内存 | series cache 默认 LRU（`src/dbnode/storage/series/policy.go:46`）；官方建议进程只占宿主内存 30–50%、禁 swap（`site/content/operational_guide/kernel_configuration.md:43`） |
| 写入 | Prometheus remote write handler（`src/query/api/v1/handler/prometheus/remote/write.go`），protobuf+snappy；无文本导入端点 |
| 聚合 | `src/query/functions/temporal/aggregation.go:35-56` 含 `avg_over_time`/`last_over_time` 等，PromQL 语义 |

**适配代价**：客户端形态与 VM 类似（remote write + query_range），但要额外管理 namespace/topology/etcd；必须新增 `prost`+`snap`。估算 1.2–1.8K 行 + 运维脚本，3–4 周。

**否决点**：

- **Windows 无官方支持**：构建目标只有 `linux/amd64`、`linux/arm64`（`Makefile:39-40`），文档只提供 Linux/macOS 二进制；三平台要求下直接出局。
- 资源模型面向服务器集群（30–50% 宿主内存、禁 swap），与边缘盒子目标冲突。
- 官方明确不建议直接集成其库（`COMPATIBILITY.md`：“Users are not encouraged to integrate libraries from m3db/m3 directly”）。

### 4.6 FlashDB 源码级评估（2026-12-03）

仓库：`../tsdb-research/flashdb`（C99，HEAD `6c722f1`，2026-11-16；Apache-2.0）。

**定位**：面向 MCU 片内/片外 flash 的嵌入式 KV + 时序日志库，不是服务端 TSDB。

**TSDB 数据结构（代码事实）**：

- 每个 TSDB 是**一条追加日志**：`struct log_idx_data` 只有 `status_table`、`time`、`log_len`、`log_addr`（`src/fdb_tsdb.c:119-135`），**没有 series key / tag / 倒排索引**。
- 时间戳 `fdb_time_t` 默认 int32（可选 64 位，`inc/fdb_def.h:107-109`）。
- 查询 `fdb_tsl_iter_by_time` 从最老扇区开始**顺序扫描**日志（`src/fdb_tsdb.c:691`），按时间范围回调；复杂度 O(日志量)。
- 无聚合、无 SQL、无 HTTP、无并发写；API 只有 append/iterate/count/clean（`inc/flashdb.h:62-71`）。

**适配代价**：Rust 需 FFI 绑定 + 自建序列化；要支持 `(devid, tag)` 多序列，只能“一序列一个 TSDB”或把序列编码进 blob，两者都不可行；六聚合与 `limit` 全部要在 rs-iot 侧重写。工作量 >4–6 周且仍达不到 100k/s。

**结论**：FlashDB 是固件级存储，不是 rs-iot 历史引擎的候选；仅当 rs-iot 未来跑在 MCU + 裸 flash 上才有意义。

### 4.7 本轮新增候选汇总

| 候选 | 语言/形态 | 三平台 | 六聚合 | 100k/s 证据 | 结论 |
|---|---|---|---|---|---|
| M3DB | Go，分布式一体化 | Linux/macOS，**无 Windows** | PromQL 有 | 面向大规模集群，无本工况证据 | 出局（跨平台 + 过重） |
| FlashDB | C，嵌入式日志库 | 可编译（文件/FAL 模式） | **无** | 无（MCU 级） | 出局（数据模型不匹配） |

### 4.8 Chronix 源码级评估（2026-12-03）

仓库：`../tsdb-research/chronix`（Rust 2024，HEAD `aa663c8`，2026-11-27；**MIT OR Apache-2.0**）。crates.io 0.11.0，创建于 2026-09-05，548 次下载，0 star，作者 1 人。

**工程规模**：13 个 crate（core/encoding/engine/query/analytics/security/streaming/chronix/chronixd + 冻结的集群层）；`src` 内 1,425 个测试；criterion benches、fuzz、deny.toml、CHANGELOG 齐全；依赖 DataFusion 55 / Arrow 59 / Parquet 59，全 Rust。

**嵌入 API（对 rs-iot 最关键）**：

- `Chronix::open_small(dir)`（512MB–1GB 边缘预设）或 `ChronixConfig::builder()`；`Chronix` 是廉价可克隆句柄，`Send + Sync`。
- `insert(&Point)` / `insert_batch(&[Point])`；`Point` = `SeriesKey(name + tags)` + `fields!{}` + **纳秒时间戳**。
- `sql(&str)` 同步；在 multi-thread tokio 运行时内自动 `block_in_place`，另有 `sql_async()`（`crates/chronix/src/db/accessors.rs:105-126`）。axum handler 可直接用 `sql_async`。
- 无 sidecar、无 HTTP、无序列化层——直接替换 `src/history/engine.rs` 的实现。

**WAL / 持久化（代码事实）**：

- `FsyncPolicy::{PerWrite, PerBatch(default), Periodic}`（`crates/chronix-core/src/config.rs:17-30`）。
- `insert_batch` 把一批点写成**一条 WAL 记录**，`PerBatch` 下返回前完成 fsync；文档明确“written 指 WAL append 成功”（`crates/chronix/src/db/write.rs:53-110`）→ **WAL-first ACK**。
- `small` 预设为 `Periodic(5s)` 省 flash（`config.rs:650-690`）；rs-iot 必须显式改成 `PerBatch` 才能满足“崩溃不丢秒级”。
- segment 写入：temp file → `fsync` → `rename` → 父目录 `fsync`（`crates/chronix-engine/src/segment/writer.rs:405-449`）。

**并发/锁模型（tsink 病的对照）**：

- 显式全序：catalog(1) → blooms(2) → tombstones(3) → rollup_registry(4)，debug 构建检测逆序并 panic（`crates/chronix/src/lock_order.rs:1-40`）。
- 已修复同类问题：不在 catalog 读锁内做 sidecar I/O，而是取快照 + segment lease（`crates/chronix/src/db/lifecycle.rs:615-630` 的注释明确写了“持读锁会阻塞所有 catalog.write()”）。
- WAL 为单 writer + group commit（`crates/chronix-engine/src/wal/writer.rs:394-420`），基准显示单 writer 607K points/s，不构成 100k/s 瓶颈。

**查询语义**：

| rs-iot | Chronix SQL |
|---|---|
| 六聚合 | `min/max/avg/sum/count(value)` + `last(value, _time)`（`crates/chronix/src/sql/functions/aggregates.rs:123`） |
| 固定桶 | `time_bucket(width, _time[, tz])`（上游 Chronix `../tsdb-research/chronix/crates/chronix/src/sql/functions/time_bucket.rs`） |
| raw + 取最旧 n | `SELECT ... ORDER BY _time LIMIT n`（DataFusion 原生） |
| 半开窗 | `WHERE _time >= $start AND _time < $end` |
| 空桶 | GROUP BY 只返回非空组，与 tsink 跳过空桶一致 |

**唯一语义差异**：Chronix 的 `time_bucket` 以 epoch/日历为锚，**没有 origin 参数**；rs-iot 以查询 `start` 为桶原点。做法：在 Rust 里算 `offset = start % interval`，查询写成 `time_bucket(I, _time - offset) + offset`（或直接用 DataFusion 的 `date_bin(I, _time, start)`）。

**性能/资源（作者基准，未复测）**：`sustained_ingestion` 607K points/s（单 writer）、`concurrent_ingestion/4` 2.10M points/s、`insert_batch/10000` 599K points/s；`small` 预设内存预算约 48MB，README 称网关预设堆峰值 <25MiB。相对 rs-iot 的 100k pts/s 有 6–20 倍余量。

**跨平台**：默认特性为 `analytics + sql + field-encryption`，依赖 arrow/datafusion/parquet/fs2/parking_lot，均为纯 Rust；server/TLS/streaming/object-store 特性默认关闭。Windows/Linux/macOS 可编译。

**风险**：

1. **成熟度/巴士因子**：2026-09 创建、0 star、单作者、0.11；0.9→0.10→0.11 在两周内连续 breaking change。rs-iot 需要锁版本并承担跟版成本。
2. 乱序窗口：live insert 只允许 ±2 个 shard（默认 shard 1h），更早的补录必须走 `backfill()`（`config.rs:832`、`db/write.rs:88-105`）。
3. 100,001 series / 200 QPS / 30 天的 p99 与 compaction 行为没有公开证据，必须 POC。
4. 引擎自己的指标与 tsink 的 34 个 `rs_iot_history_*` 语义不同，遥测仍需重定义（但可直接读引擎 stats，无需抓 sidecar）。

**工作量估算（最小路径）**：

| 改动 | 规模 |
|---|---|
| 拟新增 `src/history/chronix.rs`（open/insert_batch/SQL 构造/raw/stats/batch/错误映射） | ~400–700 行 |
| 替换 `engine.rs`/`writer.rs`（删 tsink 内部实现约 5.1K 行） | 净减 |
| `[history]` 21 → ~8 键；遥测重定义 | ~300 行 |
| 单测 + e2e 适配（19 项 REST 契约不变） | ~300–500 行 |
| **合计** | **约 1–1.5K 行、1.5–2 周（含 POC）** |

**结论**：Chronix 是目前唯一同时满足“嵌入式（无 sidecar）、三平台纯 Rust、WAL-first（PerBatch）、100k/s 有余量、MIT/Apache-2.0”的候选，适配成本也最低。代价是把历史引擎押在一个 3 个月、单作者、pre-1.0 的项目上；建议先做 3–5 天 POC（100k series 写入、200 QPS p99、kill -9、桶边界、30 天 compaction），通过后再替换，并锁死版本。

## 5. ReductStore 专项

`[已验证]`（子智能体代码级核对，HEAD `3df6dd4`，v1.22.0）：

- **数据模型**：Bucket→Entry→Block→Record；entry 即 series，labels 无索引（查询逐条过滤）。
- **无服务端聚合**：`QueryEntry` 无 agg/downsample；`$each_n/$each_t/$limit` 只是抽样/截断，不存在六聚合。BI 查询需把整窗原始点拉回 rs-iot 自算——正是换引擎要消灭的成本。
- **数值点开销大**：`Record` 元数据约 27B，加真实 epoch 估算 45–51B/点，为 8B 载荷的 5–6 倍；默认 1024 条/块、新块预分配 64MB。
- **不能无 HTTP 嵌入**：bucket/entry 入口 `pub(crate)`，`axum` + `tokio full` 为无条件依赖。
- **并发结构同样危险**：每 entry 一把 `AsyncRwLock<BlockManager>`，写路径持锁跨 WAL/块元数据落盘。
- **持久化**：WAL 追加只有 write+CRC，无 ACK 前 fsync；不能按“掉电零丢失”验收。

**结论**：不适配；仅可作为 blob 旁路存储，不能替代 tsink 历史引擎。

## 6. 迁移契约面（决定工作量）

`[已验证]`（HEAD `8dd6645`）：

| 契约 | 现状 | 迁移影响 |
|---|---|---|
| feature gate | `history = ["dep:tsink"]`，不在 default（`Cargo.toml:169/186`）；不编译时零 tsink 依赖 | 替换只动 `src/history/` |
| `HistoryReader::select` | 1 个方法：半开窗 + downsample + limit | 核心，1 个实现 |
| `HistoryTelemetry` | 6 个方法：内存水位/预算/series/五分量内存/准入缺口/seal+catalog 门控 | 强 tsink 语义耦合，需重新定义 |
| REST | `/history`、`/history/stats`、`/history/batch`；空窗 200、参数 400、引擎/超时 503（四态 reason） | 对外契约必须原样保留 |
| `/metrics` | 当前 `render.rs` 有 34 个唯一 `rs_iot_history_*` 指标名（文档 §4.10 仍写 26，已漂移） | 需按新引擎重定义，或保留兼容名 |
| `[history]` 配置 | 21 个键（`src/config.rs:221`），含 `seal_min_points`/`catalog_persist_secs`/`chunk_points` 等 tsink 内部机制外露 | 大部分需删除或改语义 |
| e2e 锚定 | `history_read_e2e.rs` + `history_bi_e2e.rs` 共 19 个测试 | 作为迁移验收基线 |

**关键判断**：REST 契约与前端可以不动；`HistoryTelemetry` 与 21 个配置键不能“硬贴”到新引擎上，否则就是指标撒谎。迁移应显式分成“契约层不变 + 引擎适配层重写 + 遥测/配置重新定义”。

## 7. 推荐与下一步

**建议路线（待裁决）**：

- **A（推荐）**：GreptimeDB standalone 作为 sidecar，先做 2 周 POC；通过后重写 `src/history/` 适配层。
- **B（并行备选）**：Chronix / Alopex Skulk 各 1 周嵌入式 POC，仅在 A 的 p99/资源不达标时启用。
- **C（不推荐）**：继续硬化 tsink；用户已明确不再投入。
- **D（许可合格时）**：CnosDB singleton 作为更轻的 sidecar 候选；先过 AGPL 法务门，再做与 A 相同的 POC。体积/空载内存优于 GreptimeDB，但 DataFusion 版本与 Linux 发行物维护落后。

**关于 GreptimeDB 体积**：如果 605 MiB 不可接受，可先尝试自行构建（裁剪 feature + `lto = "fat"` + `strip`），目标压到 100–200 MiB；这属于构建链工作，需在 POC 里验证功能裁剪是否影响 SQL/WAL，`[未验证]`。

**POC 必测（验收判据）**：

1. 100,001 series × 100k pts/s × 30 天等价数据量下的写吞吐、RSS、磁盘增长、compaction 争用；
2. 200 QPS 历史读的 p50/p95/p99，目标 p99 < 500 ms；
3. `kill -9` 丢点窗口与 WAL replay 时长；
4. 六聚合 + 固定桶起点、半开窗、空窗、参数 400、引擎/超时 503 的逐条对照；
5. batch ≤32、条间并发 4 的端到端时延。

**30 天数据量**：100k pts/s × 86400 × 30 ≈ 2.59×10¹¹ 点；压缩后磁盘占用必须由 POC 实测，`[未验证]`。

## 8. 未验证项

- 所有外部引擎在本工况（100,001 series、100k pts/s、200 QPS、30 天）的 p99 与 compaction 行为；
- GreptimeDB 单机在 30 天数据量下的磁盘放大与查询内存峰值；
- VictoriaMetrics 的秒级丢点窗口在 rs-iot 崩溃验收下是否可接受；
- Chronix / Alopex Skulk 的 API 稳定性与 100k series 表现；
- 新引擎对 `HistoryTelemetry` 六方法的可替代实现程度。
- CnosDB 在 100k series/100k pts/s 下的写吞吐、查询 p99、compaction 与 WAL sync=true 的代价；
- CnosDB singleton 模式的长期稳定性（项目重心在分布式）；
- GreptimeDB 裁剪构建后的二进制体积与 RSS 下限。

## 9. 参考

- GreptimeDB：<https://github.com/GreptimeTeam/greptimedb>｜<https://docs.greptime.com/user-guide/protocols/http/>
- VictoriaMetrics：<https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/>
- QuestDB：<https://questdb.com/docs/concepts/durability/>
- ReductStore：<https://github.com/reductstore/reductstore>（本地 `../tsdb-research/reductstore`，HEAD `3df6dd4`）
- tsink：<https://github.com/aidlx/tsink>｜本仓 `../tsink_fork`
- Chronix：<https://github.com/hupe1980/chronix>｜Alopex Skulk：<https://github.com/alopex-db/alopex-skulk>

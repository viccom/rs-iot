# Chronix Linux 稳定性阶段报告（2026-12-05）

> **状态**：partially-implemented（Chronix 隔离版功能与 30 分钟混跑已通过；2 小时长稳因 RSS 增长主动停止）
> **日期**：2026-12-05
> **实施**：2026-12-05，当前工作树（未 commit；B0–B5 完成，B6 未通过）；D8 旧 tsink 目录检测已落地
> **代码**：`src/history/chronix.rs`、`src/api/routes_history.rs`、`src/api/routes_metrics/render.rs`、`src/api/routes_sys.rs`、`src/config.rs`、`src/lib.rs`
> **测试**：`tests/history_init_failed_e2e.rs`、`tests/history_chronix_full_app_e2e.rs`、`tests/history_chronix_app_e2e.rs`、`tests/history_chronix_mixed_load_e2e.rs`、`tests/history_chronix_100k_e2e.rs`、`tests/history_chronix_read_load_e2e.rs`、`tests/history_kill_recovery_e2e.rs`
> **遗留**：2h/6h soak、混合负载 RSS 治理、compaction 内存预算、原生 Windows/macOS runtime、线上替换裁决

## 1. 范围与硬边界

- **只做 Linux**；Windows/macOS 只保留编译级支持，本阶段不追原生 runtime。
- **旧 tsink 历史数据不迁移**；线上 rs-iot 继续运行 `20261202-8dd6645` 的 tsink 版本，不替换。
- Chronix staging 使用独立 `data/chronix-staging/{history,lux}`、REST `21000`、lux `21001`，不写 `data/history`/`data/lux`。
- 指标以稳定性优先；指标略低可接受，不追 190 QPS。
- 未 commit/push/建分支。

## 2. 已完成成果

### 2.1 功能迁移

- `history` feature 已唯一指向本地 `../chronix-fork`，tsink 运行时代码/依赖/测试引用已移除。
- 写路径保留白名单、有界 channel、N writer、deadband、lane、批内去重、未来/回卷时间戳过滤与 partial insert 记账。
- 读路径保留 raw、六种降采样、半开窗、limit、`/history/stats`、`/history/batch`、400/503/超时语义。
- 生命周期包含 8MiB init 深栈线程、Chronix close、WAL PerBatch、kill -9 恢复和 fail-soft `init_failed`。
- D8 已补齐：`data_dir` 直属子项命中 `.tsink.lock`、`wal-*.log`、`delta-*.bin` 即拒绝启动历史引擎，避免与旧 tsink 文件混写。

### 2.2 隔离验证

- staging release 冷构建 `24m45s`。
- staging 启动后 `history.engine=ok`，空历史查询返回 200；进程只打开 `data/chronix-staging` 路径。
- D8 注入 `.tsink.lock` 后：`engine=init_failed`、`/metrics` 无 history family、`/history` 返回 503，主 app 继续运行。
- 线上 tsink PID 全程保持 `2132074`，未停止、未替换。

### 2.3 功能门禁

```text
cargo test -j 2 --features history
764 passed; 9 ignored; 0 failed

cargo clippy -j 2 --features history --all-targets -- -D warnings
exit 0

cargo fmt --all --check
python3 scripts/check_docs.py
exit 0
```

历史 e2e 覆盖 read、BI、write、dataflow、visibility、cardinality、init_failed、init_stack、kill_recovery、app、full app，均 0 failed。

## 3. 性能与长稳结果

### 3.1 30 分钟混跑（B5，通过）

16k 段起点；50 读 + 50 写 ×100k/s；25% flush 阈值；c8/c8；5ms group commit；qp2：

| 指标 | 结果 |
|---|---:|
| QPS | 185.5 |
| p99 | 475.1 ms |
| rows/s | 234,978 |
| 写错误 | 0 |
| 接受写入 | 179,976,000 / 1800s |
| 段数 | 11,510 |

结论：按“稳定性优先、指标略低可接受”，B5 通过；190 QPS 差额不再作为阻塞条件。

### 3.2 2 小时长稳（B6，未通过）

从 11.5k 段状态接续，运行到第 **37 分钟**时 RSS 约 **10.8G 且仍上升**，为避免 OOM 主动 SIGTERM 停止（rc=143）；没有完整的 2h JSON，也未进入 6h。

| 探针 | RSS | 结果 |
|---|---|---:|
| 只读 50 并发 5min | 0.88G → 1.09G 后稳定 | 200 QPS / p99 233ms / 0 错误 |
| 写入 50×100 5min | 0.67G → 2.35G 后稳定 | 99,380/s / 0 错误 |
| 混跑 5min | 1.34G → 6.2G 后平台 | 184 QPS / p99 482ms；有一次 350 批错误 |
| 混跑 30min | 6.2G → 7.3G | 174.4 QPS / p99 557ms / 220,956 rows/s / 0 错误 |

## 4. 不足与风险

1. **混跑 RSS 不受 4GiB accounted 预算约束**：纯读约 1.1G、纯写约 2.35G，读写+compaction 组合可到 6–10G；根因尚未定位到单一分配点。
2. **长稳未通过**：2h 未完成，6h 未开始；不能据此宣称生产稳定。
3. **混跑存在尾部错误波动**：5min 探针曾出现 350 次批错误，30min 探针为 0，需要可重复性验证。
4. **compaction 追赶与内存叠加**：段数在 11k–14k 区间波动，compaction 与读查询同时占用内存/CPU。
5. **未替换线上**：当前 rs-iot 仍是 tsink 构建；Chronix 版本只是 staging 证据。
6. **平台边界**：Windows/macOS 只有编译级支持；无原生 runtime 门禁。
7. **CI history 档**：fork 尚无 GitHub 远端，CI history 仍不可用。

## 5. 下一阶段优化方向（按优先级）

### P0：混跑内存治理（阻塞项）

- 建立进程 RSS、accounted 内存、segment cache、memtable、DataFusion 查询工作集的分项采样。
- 评估查询准入：限制同时执行的 SQL 查询数（客户端仍可 50 并发，内部排队），避免 50 个查询同时扩张。
- 评估 compaction 内存预算：限制单批输入/输出内存，必要时在混跑时降低 compaction 并发。
- 目标：30min 混跑 RSS 有稳定平台；2h 无 OOM、无持续单调增长、0 批错误。

### P1：compaction/段数收敛

- 做有界增量 compaction 或全局 I/O 预算；不再采用 work-stealing（30 分钟高压已实证导致写错误）。
- 观察段数、磁盘、flush 阈值、compaction 队列深度；目标是段数不随运行时长无界增长。

### P2：故障恢复与观测

- 覆盖大 WAL 的 kill -9 → replay 时间、重启后查询、目录锁冲突、`init_failed`。
- `/metrics`/`/sysstatus` 增加 RSS 与查询/compaction 内存分项，避免只看 accounted 预算。
- 明确 RSS 门槛与告警；不在内存超限时继续宣称 healthy。

### P3：平台与发布边界

- Linux 2h 稳定后再考虑 6h。
- Windows/macOS 原生 runtime 另行验收；不在本阶段混入。
- 只有 2h 稳定且用户再次批准后才做线上替换评审；旧 tsink 数据和线上版本保持不动。

## 6. 当前结论

Chronix 版本的**功能面**已基本恢复，D8 安全闸和隔离 staging 已验证；**30 分钟性能**在放宽指标后通过。当前唯一阻塞是**混跑长稳内存水位**，因此不进入线上替换、不跑 6h、不把 2h 结果写成通过。

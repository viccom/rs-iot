//! 数据管道：dispatcher 按 devid hash 把 Sample 路由到 N 个 worker，
//! 每 worker 持独立 `rtdata_lux` client，攒批窗口 50ms → `rtdata::write_batch` → rtdata 内存 lux。
//!
//! worker 是消费者侧 fan-out，与 Source 解耦（单 Source 启停不影响）。
//! lux 不动、Source trait / Sample 结构不动。
//!
//! 背压链：Source `tx: mpsc::Sender<Sample>`（send 背压）→ hub（512）→ dispatcher
//! → worker channel（256）→ worker 攒批 → lux。dispatcher `send().await` 阻塞即
//! 背压传导至 hub，hub 满则 Source send 阻塞，形成端到端背压。
//!
//! HOL blocking：dispatcher 串行路由，某 worker channel 满(256)时 send 阻塞，其他空闲
//! worker 暂时饿死(head-of-line)。量级不瓶颈(路由 ~300ns/sample，远快于 lux 写)；lux
//! SAVE 期间全 worker 变慢会触发全局背压(端到端背压特性，非 bug)。

use crate::db;
use crate::event_bus::{now_iso8601, EventPayload, RtdataSample};
use crate::history;
use crate::host::HostContext;
use crate::model;
use crate::plugin::traits::Processor;
use crate::process_metrics::ProcessMetrics;
use crate::ticker::fnv1a_64;
use crate::types::{Sample, SampleValue};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// devid → worker idx（FNV-1a 64bit，复用 `ticker::fnv1a_64`）。
///
/// 同 devid 恒映射同 worker（同设备数据落同一 lux field，无并发写竞争）；
/// 不同 devid 散布到 [0, n) 多 worker（负载分摊）。`n.max(1)` 防 0 除。
fn route(devid: &str, n: usize) -> usize {
    (fnv1a_64(devid) as usize) % n.max(1)
}

/// 解析 worker 数：`requested > 0` 直接用；否则按 CPU 并行度自动，上限 8
/// （工业边缘机核数有限，过多 worker 抢 lux session 与调度无益）。
fn auto_workers(requested: usize) -> usize {
    if requested > 0 {
        return requested;
    }
    let cpu = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    cpu.min(8)
}

/// 启动 dispatcher + N worker。dispatcher 持有 `hub_rx`，按 devid 路由。
///
/// dispatcher 是 hub 的唯一消费者（背压传导点）；每 worker 独占一个 lux session
/// 与攒批 buffer。dispatcher 退出后先 `token.cancel()` 级联 cancel 所有 worker
/// （同时处理卡 `flush.tick` 与卡 `rx.recv` 的 worker），再 `drop(worker_txs)`
/// 让 worker 的 `rx.recv()` 返 None，最后 3s timeout join 每个 worker task
/// （防 worker 卡 lux 写）。
pub async fn run(
    ctx: HostContext,
    mut hub_rx: mpsc::Receiver<Sample>,
    processor: Arc<dyn Processor>,
    workers: usize,
    token: CancellationToken,
) {
    let n = auto_workers(workers);
    tracing::info!("[pipeline] starting {n} worker(s)");
    ctx.metrics.set_workers_active(n);

    let (worker_txs, worker_tasks): (Vec<mpsc::Sender<Sample>>, Vec<_>) = (0..n)
        .map(|_| {
            let (wtx, wrx) = mpsc::channel::<Sample>(256);
            let ctx_w = ctx.clone();
            let proc_w = processor.clone();
            let rtdata_lux_w = ctx.rtdata_lux.clone(); // clone: 独立 session Mutex，共享 rtdata store
            let token_w = token.child_token();
            let task = tokio::spawn(worker_run(ctx_w, wrx, proc_w, rtdata_lux_w, token_w));
            (wtx, task)
        })
        .unzip();

    // dead[idx]=true: 该 worker channel 已关闭，dispatcher 跳过后续 send（防忙循环 + 日志洪水）。
    let mut dead: Vec<bool> = vec![false; n];

    // dispatcher: 唯一 hub_rx 消费者，路由 + 背压 send。
    loop {
        tokio::select! {
            _ = token.cancelled() => {
                tracing::info!("[pipeline] dispatcher cancelled");
                break;
            }
            sample = hub_rx.recv() => {
                let s = match sample {
                    Some(s) => s,
                    None => {
                        tracing::info!("[pipeline] hub closed");
                        break;
                    }
                };
                ctx.metrics.hub_depth(hub_rx.len());
                let idx = route(&s.devid, n);
                // 投递 + 记账见 dispatch_one（返回 false = 取消中，跳外层 loop）。
                if !dispatch_one(&ctx.metrics, &worker_txs[idx], &mut dead, idx, s, &token).await
                {
                    break;
                }
            }
        }
    }
    // 退出：先 cancel 父 token（级联所有 worker child token，同时处理卡 flush.tick 与
    // 卡 rx.recv 的 worker——两条 break 分支统一走此路径），再 drop worker_txs
    // （让仍在 rx.recv() 的 worker 立即返 None），最后 3s timeout join。
    token.cancel();
    drop(worker_txs);
    for (i, t) in worker_tasks.into_iter().enumerate() {
        match tokio::time::timeout(Duration::from_secs(3), t).await {
            Ok(Ok(())) => tracing::info!("[pipeline] worker {i} joined"),
            Ok(Err(e)) if e.is_panic() => {
                // worker panic:task 内未调 worker_exited,补 gauge 减 + 计死亡数(I2 修复:
                // 原 abort 抢占 + 无 panic 检测,gauge 永久偏 + 无死亡计数)。
                ctx.metrics.worker_exited();
                ctx.metrics.worker_died();
                tracing::error!("[pipeline] worker {i} panic: {e}");
            }
            Ok(Err(e)) => tracing::warn!("[pipeline] worker {i} join error: {e}"),
            Err(_) => tracing::warn!("[pipeline] worker {i} join timeout(仍 detach 运行)"),
        }
    }
    tracing::info!("[pipeline] stopped");
}

/// dispatcher 向分片 worker 投递一个 Sample，并按结果记入主链路守恒账（丢弃口径的
/// 单一实现点）。返回 `false` = pipeline 取消中（调用方退出循环）。
///
/// 三种去向：
/// - `dead[idx]` 已置位：该 worker 已退出、分片停入库，样本丢弃计
///   `samples_dropped_dead_worker`（首次关闭已告警，这里只计数不再刷日志）；
/// - 发送失败：worker channel 刚关闭的这一个样本丢弃计 `samples_dropped_closed`，并标
///   `dead`（后续该 idx 不再 send，防忙循环）；
/// - 发送成功：样本交给 worker，之后由 `pipeline_processed` / `pipeline_write_fail` 接手。
///
/// 取消打断的那一次 send 不计数（仅关停瞬间，样本随 future 丢弃）。
async fn dispatch_one(
    metrics: &ProcessMetrics,
    worker_tx: &mpsc::Sender<Sample>,
    dead: &mut [bool],
    idx: usize,
    s: Sample,
    token: &CancellationToken,
) -> bool {
    if dead[idx] {
        metrics.samples_dropped_dead_worker();
        return true;
    }
    // select! 包 send(I3):原裸 send().await 在 worker channel 满(256)时阻塞,
    // 外层 select! 的 cancelled 分支无法观测直到 channel 腾空。内层 select! 让
    // cancel 时立即中断 send(返回 false),提升取消响应。
    tokio::select! {
        _ = token.cancelled() => false,
        send_res = worker_tx.send(s) => {
            if send_res.is_err() {
                // worker channel 关闭（worker 已退出）→ 标 dead，后续该 idx 跳过 send。
                dead[idx] = true;
                metrics.samples_dropped_closed();
                tracing::error!("[pipeline] worker {idx} closed (devid 分片停入库)");
            }
            true
        }
    }
}

/// 单 worker：攒批窗口 50ms → `write_batch`。所有 lux 错误 catch 降级，不 propagate。
///
/// **Processor 契约**：`process(s)` 在 select! recv 分支内 await，cancel 延迟 = process 时长。
/// 故 `process` 须非阻塞/快速；慢逻辑(脚本 eval/重 CPU)应内部 `spawn_blocking`，否则阻塞
/// worker 线程 + 取消不安全(Rhai 同步 `eval_with_scope` 即此隐患，见 `transform/rhai.rs`；
/// 本框架不强制，由 Processor 实现负责)。
///
/// 攒批：`tokio::time::interval` 50ms flush ticker（首个立即 tick 跳过）；recv 与
/// flush 在 select! 中竞争——有数据则攒入 buf，到窗口则批量写。失败仅 warn（≥1s
/// 间隔去重，防 lux 挂时 N×20 warn/s 洪水）+ `pipeline_write_fail`（每次都计，计数器
/// 准确），buf 照常 clear（丢这批，不阻塞后续）。
///
/// 退出路径：select! 的 `token.cancelled` 与 `rx.recv() == None` 两分支都 break，
/// 出循环后先 best-effort flush 残留 buf,再调一次 `worker_exited()`。
/// 正常 shutdown 丢失窗口 = flush(≤50ms) + worker channel(≤256/worker) + hub(≤512)积压;
/// 最新值语义下旧数据过期可接受。对称:`set_workers_active(n)` + n×`worker_exited()`
/// 不下溢;panic 路径 task 内未调 worker_exited,由 dispatcher join 检测补调(见 `run` 退出段)。
async fn worker_run(
    ctx: HostContext,
    mut rx: mpsc::Receiver<Sample>,
    processor: Arc<dyn Processor>,
    rtdata_lux: lux::EmbeddedClient,
    token: CancellationToken,
) {
    let mut buf: Vec<Sample> = Vec::new();
    // 上次 write_batch 失败告警时刻；None=未失败过。≥1s 才再 warn（防洪水），计数器仍每次计。
    let mut last_fail_warn: Option<Instant> = None;
    let mut flush = tokio::time::interval(Duration::from_millis(50));
    flush.tick().await; // 跳过首个立即 tick
    loop {
        tokio::select! {
            _ = token.cancelled() => break,
            s = rx.recv() => match s {
                Some(s) => {
                    if let Some(p) = processor.process(s).await {
                        buf.push(p);
                    }
                }
                None => break,
            },
            _ = flush.tick() => {
                flush_batch(&ctx, &rtdata_lux, &mut buf, &mut last_fail_warn).await;
            }
        }
    }
    // 退出前 best-effort flush 残留 buf。丢失窗口见上方 worker_run doc(flush ≤50ms
    // + worker channel 256/worker + hub 512 积压)。
    if !buf.is_empty() {
        flush_batch(&ctx, &rtdata_lux, &mut buf, &mut last_fail_warn).await;
    }
    ctx.metrics.worker_exited();
    tracing::info!("[pipeline] worker exited");
}

/// 攒批写出 + 降级：`write_batch` 成功计 `processed_batch(n)+batch()`，失败计
/// `write_fail()` + warn（≥1s 去重）。无论成败 `buf.clear()`。
async fn flush_batch(
    ctx: &HostContext,
    rtdata_lux: &lux::EmbeddedClient,
    buf: &mut Vec<Sample>,
    last_fail_warn: &mut Option<Instant>,
) {
    if buf.is_empty() {
        return;
    }
    let n = buf.len();
    match db::rtdata::write_batch(rtdata_lux, buf).await {
        Ok(outcome) => {
            ctx.metrics.pipeline_processed_batch(n);
            ctx.metrics.pipeline_batch();
            let n_failed = outcome.n_failed();
            if n_failed > 0 {
                // I1:per-devid 容错,部分 devid 写失败(其余成功,不丢整批)。记失败数 + warn。
                ctx.metrics.pipeline_write_fail_n(n_failed);
                maybe_warn(
                    last_fail_warn,
                    &format!("write_batch {n_failed} devid 写失败(其余成功)"),
                );
            }
            // 旁路消费者只消费**确认入库**的样本（failed_devids 过滤）——未写进 lux 的值
            // 若继续下传，会进发现队列误报、归档进历史引擎造成历史与实时分叉、推幽灵值给 SSE
            // （审查 P1：原实现把全量 buf 喂给三个旁路）。全部成功时走零拷贝借用路径。
            let written_owned;
            let written: &[Sample] = if outcome.all_ok() {
                buf
            } else {
                written_owned = outcome.take_successful(buf);
                &written_owned
            };
            // 发现引擎出口接线（M-4 T1，决策 D-M3；fail-soft 同 Phase 1a 取舍3）：
            // 未建模 (devid,tag) 进 discoveries 队列——已建模 once-set 命中纯内存，
            // 稳态零 lux 交互；失败仅 warn，next flush 重试。
            if let Err(e) =
                model::discovery::note_once(&ctx.lux, written, &model::cache::effective()).await
            {
                tracing::warn!("[discovery] note_once 失败(下批重试): {e}");
            }
            // 历史归档旁路（Phase 1b，P6 无条件编译）：flush 出口 fan_out 白名单
            // 过滤 + 满即丢 try_send，写入在独立 writer 线程——handle 为 None
            // （feature off / L2 关 / 初始化失败 fail-soft）时零开销，主链路
            // 不受旁路影响。effective 取进程级全局快照（reload/写路径刷新）。
            if let Some(h) = &ctx.history {
                history::fan_out(written, &model::cache::effective(), h);
            }
            // rtdata 变更通知（批次级聚合，模块 M2b）：先按 dev 聚合带最新值，再按
            // 点数/字节预算拆成多个有界事件（P1-3）；dev_ids/samples 去重 + 旧版
            // RTDATA_NOTIFY_MAX_DEVS 设备截断保留，count 仍标真实 Sample 条数总量。
            // 无 SSE/订阅消费者时直接跳过聚合。
            publish_rtdata_notify(ctx, written);
        }
        Err(e) => {
            // prep 错(serde_json cell 编码等),整批未写。
            ctx.metrics.pipeline_write_fail();
            maybe_warn(last_fail_warn, &format!("write_batch prep 错: {e}"));
        }
    }
    buf.clear();
}

/// 单个 rtdata 通知事件最多携带的设备数（超出的设备仍按旧语义截断）。
const RTDATA_NOTIFY_MAX_DEVS: usize = 50;
/// 单个 rtdata 通知事件最多携带的点数（P1-3：限制 EventBus ring 单槽体积）。
const RTDATA_NOTIFY_MAX_POINTS: usize = 1_024;
/// 单个 rtdata 通知事件的最大近似字节数（key/value + BTreeMap/String 固定开销）。
const RTDATA_NOTIFY_MAX_BYTES: usize = 128 * 1024;
/// 每个通知点的固定开销估算（BTreeMap 节点 + String 头等）。
const RTDATA_NOTIFY_POINT_OVERHEAD_BYTES: usize = 64;

/// 一批 `buf` 聚合后拆分出的单个有界通知事件。
#[derive(Debug)]
struct RtdataNotifyChunk {
    dev_ids: Vec<String>,
    count: usize,
    samples: Vec<RtdataSample>,
}

#[derive(Default)]
struct NotifyChunkBuilder {
    dev_ids: Vec<String>,
    samples: Vec<RtdataSample>,
    points: usize,
    bytes: usize,
}

impl NotifyChunkBuilder {
    fn is_empty(&self) -> bool {
        self.points == 0 && self.samples.is_empty()
    }

    fn push_dev(&mut self, devid: &str) {
        if !self.dev_ids.iter().any(|d| d == devid) {
            self.dev_ids.push(devid.to_string());
        }
    }

    fn push_sample(
        &mut self,
        devid: &str,
        ts: i64,
        values: BTreeMap<String, SampleValue>,
        quality: BTreeMap<String, crate::types::TagQuality>,
    ) {
        self.push_dev(devid);
        self.samples.push(RtdataSample {
            devid: devid.to_string(),
            values,
            quality,
            ts,
        });
    }

    fn finish(self, count: usize) -> RtdataNotifyChunk {
        RtdataNotifyChunk {
            dev_ids: self.dev_ids,
            count,
            samples: self.samples,
        }
    }
}

/// 通知载荷点的近似字节数（不分配；数字按 JSON 最大宽度保守估算）。
fn estimate_notify_point_bytes(devid: &str, tag: &str, value: &SampleValue) -> usize {
    let value_bytes = match value {
        SampleValue::Null => 4,
        SampleValue::Bool(_) => 5,
        SampleValue::Int(_) | SampleValue::UInt(_) => 20,
        SampleValue::Float(_) => 24,
        SampleValue::Str(s) => s.len().saturating_add(2),
    };
    devid
        .len()
        .saturating_add(tag.len())
        .saturating_add(value_bytes)
        .saturating_add(RTDATA_NOTIFY_POINT_OVERHEAD_BYTES)
}

/// 聚合一批 Sample 为**有界**的 Rtdata 事件分块（Q6 带值扩展 + P1-3）。
///
/// 语义：
/// - 同批同 dev 合并为一个 `RtdataSample`——同 tag 后写覆盖（与 `write_batch`
///   的 HSET 同 field 覆盖语义一致），不同 tag 保留；
/// - `ts` 取该 dev 本批最后一笔 `Sample.timestamp`（buf 顺序）；
/// - dev 按首次出现序去重，唯一 dev 数截断到 `RTDATA_NOTIFY_MAX_DEVS`；
/// - 每个事件分块限制在 `RTDATA_NOTIFY_MAX_POINTS` / `RTDATA_NOTIFY_MAX_BYTES`
///   内；单个 dev 点位超过预算时可拆到多个分块（`samples` 内同 dev 可有多个
///   子集），所有选中 dev 的点位仍会全部送达，不因内存保护丢点；
/// - 每个分块的 `dev_ids` 与 `samples` 同步（按该分块实际设备去重）；
/// - `count` 仍是整批真实 Sample 条数（未截断；多 tag 的 Sample 记 1）。
fn aggregate_rtdata_chunks(buf: &[Sample]) -> Vec<RtdataNotifyChunk> {
    if buf.is_empty() {
        return Vec::new();
    }
    let count = buf.len();
    let mut selected: Vec<&str> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for s in buf {
        if selected.len() >= RTDATA_NOTIFY_MAX_DEVS {
            break;
        }
        if seen.insert(s.devid.as_str()) {
            selected.push(s.devid.as_str());
        }
    }

    // 单趟聚合（O(buf)，与旧实现同阶）：只对截断线内的 dev 保存**引用**，
    // 不克隆整批点值；按 buf 顺序后写覆盖。
    // (值引用表, 质量引用表, ts)：质量表只存**本批该 dev 最新**的 tag 质量项，
    // 与 values 同口径（tag 后写覆盖）。
    type LatestDev<'a> = (
        BTreeMap<&'a str, &'a SampleValue>,
        BTreeMap<&'a str, &'a crate::types::TagQuality>,
        i64,
    );
    let mut latest_by_dev: std::collections::HashMap<&str, LatestDev<'_>> =
        std::collections::HashMap::new();
    for s in buf {
        if !seen.contains(s.devid.as_str()) {
            continue;
        }
        let entry = latest_by_dev.entry(s.devid.as_str()).or_default();
        entry.2 = s.timestamp; // 每笔更新，循环结束即该 dev 本批最后一笔
        for (tag, value) in &s.values {
            entry.0.insert(tag.as_str(), value);
            // 质量与值**同步后写覆盖**：本拍该 tag 有质量 → 记；无 → 清除前拍条目
            // （无条目 = good，"后一拍变好"必须能覆盖前拍 bad）。
            match s.quality.get(tag) {
                Some(q) => {
                    entry.1.insert(tag.as_str(), q);
                }
                None => {
                    entry.1.remove(tag.as_str());
                }
            }
        }
    }

    let mut chunks = Vec::new();
    let mut cur = NotifyChunkBuilder::default();
    for devid in selected {
        let (latest, latest_q, ts) = latest_by_dev.remove(devid).unwrap_or_default();
        if latest.is_empty() {
            cur.push_sample(devid, ts, BTreeMap::new(), BTreeMap::new());
            continue;
        }

        let mut values: BTreeMap<String, SampleValue> = BTreeMap::new();
        let mut quality: BTreeMap<String, crate::types::TagQuality> = BTreeMap::new();
        let mut dev_in_chunk = false;
        for (tag, value) in latest {
            let point_bytes = estimate_notify_point_bytes(devid, tag, value);
            if !cur.is_empty()
                && (cur.points >= RTDATA_NOTIFY_MAX_POINTS
                    || cur.bytes.saturating_add(point_bytes) > RTDATA_NOTIFY_MAX_BYTES)
            {
                if !values.is_empty() {
                    cur.push_sample(
                        devid,
                        ts,
                        std::mem::take(&mut values),
                        std::mem::take(&mut quality),
                    );
                }
                chunks.push(cur.finish(count));
                cur = NotifyChunkBuilder::default();
                dev_in_chunk = false;
            }
            if !dev_in_chunk {
                cur.push_dev(devid);
                dev_in_chunk = true;
            }
            values.insert(tag.to_string(), value.clone());
            // 质量与值同步：仅该 tag 本批有质量条目时带上（缺省 good 不写）。
            if let Some(q) = latest_q.get(tag) {
                quality.insert(tag.to_string(), (*q).clone());
            }
            cur.points += 1;
            cur.bytes = cur.bytes.saturating_add(point_bytes);
            if cur.points >= RTDATA_NOTIFY_MAX_POINTS || cur.bytes >= RTDATA_NOTIFY_MAX_BYTES {
                cur.push_sample(
                    devid,
                    ts,
                    std::mem::take(&mut values),
                    std::mem::take(&mut quality),
                );
                chunks.push(cur.finish(count));
                cur = NotifyChunkBuilder::default();
                dev_in_chunk = false;
            }
        }
        if !values.is_empty() {
            cur.push_sample(devid, ts, values, quality);
        }
    }
    if !cur.is_empty() {
        chunks.push(cur.finish(count));
    }
    chunks
}

/// 发一批 rtdata 变更通知（按 dev 聚合带最新值 + 分块限制 payload 过大）。
///
/// 无消费者时跳过聚合；有消费者时把 `buf` 拆成 1..N 个有界 `Rtdata` 事件，
/// 每个事件都带该分块的 `dev_ids` / `samples` 与整批 `count`。不丢点，
/// EventBus ring 不会因单槽超大载荷被放大到不可控内存。
fn publish_rtdata_notify(ctx: &HostContext, buf: &[Sample]) {
    if ctx.event_tx.receiver_count() == 0 {
        return;
    }
    let ts = now_iso8601();
    for chunk in aggregate_rtdata_chunks(buf) {
        ctx.event_tx.publish(EventPayload::Rtdata {
            dev_ids: chunk.dev_ids,
            count: chunk.count,
            // Arc 包裹：broadcast 逐接收者 Clone 降为引用计数。
            samples: std::sync::Arc::new(chunk.samples),
            ts: ts.clone(),
        });
    }
}

/// 限流 warn:首次或距上次 ≥1s 才记(防 lux 挂时 N×20 warn/s 洪水)。
fn maybe_warn(last: &mut Option<Instant>, msg: &str) {
    let now = Instant::now();
    let should = last
        .map(|t| now.duration_since(t) >= Duration::from_secs(1))
        .unwrap_or(true);
    if should {
        tracing::warn!("[pipeline] {msg}");
        *last = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 同 devid 恒映射同 worker；不同 devid 散布到多 worker（确定性路由）。
    #[test]
    fn route_devid_to_worker_deterministic() {
        let n = 4;
        let w_a1 = route("devA", n);
        let w_a2 = route("devA", n);
        assert_eq!(w_a1, w_a2, "同 devid 必同 worker");
        assert!(w_a1 < n);
        let workers: std::collections::HashSet<usize> =
            ["d0", "d1", "d2", "d3", "d4", "d5", "d6", "d7"]
                .iter()
                .map(|d| route(d, n))
                .collect();
        assert!(workers.len() >= 2, "应散布到多 worker");
    }

    /// n=0 不 panic（`.max(1)` 防御），落到 worker 0（避免 0 除 panic）。
    #[test]
    fn route_zero_workers_does_not_panic() {
        let idx = route("devA", 0);
        assert_eq!(idx, 0);
    }

    /// requested>0 直接用；0 走自动（CPU 并行度，上限 8）。
    #[test]
    fn auto_workers_respects_requested_and_caps() {
        assert_eq!(auto_workers(1), 1);
        assert_eq!(auto_workers(16), 16);
        let auto = auto_workers(0);
        let cpu = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        assert_eq!(auto, cpu.min(8));
    }

    /// route 与 ticker::fnv1a_64 共用同一算法（DRY 锁定：任一方改算法此测试拦漂移）。
    #[test]
    fn route_uses_ticker_fnv1a() {
        // route(d, n) = fnv1a_64(d) % n  →  fnv1a_64(d) = route(d, n) + k*n。
        // 取 n=1：route(d, 1) 恒 0，故 fnv1a_64(d) 必 = route(d, large) % large 的同源。
        // 直接跨模块比对：route(d, n) == (fnv1a_64(d) as usize) % n。
        for d in ["devA", "d0", "d1", "d2", "d3", "d4", "d5", "d6", "d7"] {
            for n in [1usize, 2, 4, 8] {
                assert_eq!(
                    route(d, n),
                    (fnv1a_64(d) as usize) % n.max(1),
                    "route({d}, {n}) 必须等于 fnv1a_64({d}) % {n}"
                );
            }
        }
    }

    // ---- aggregate_rtdata（Q6 带值扩展，C 阶段 T1）----

    use crate::event_bus::RtdataSample;
    use crate::types::{Hwid, SampleValue};
    use std::collections::BTreeMap;

    /// 测试辅助：构造 Sample（单 dev 多 tag，ts 显式）。
    fn smp(devid: &str, ts: i64, pts: &[(&str, SampleValue)]) -> Sample {
        Sample {
            hwid: Hwid::from("h"),
            devid: devid.to_string(),
            values: pts
                .iter()
                .map(|(t, v)| (t.to_string(), v.clone()))
                .collect(),
            timestamp: ts,
            quality: BTreeMap::new(),
        }
    }

    /// pipeline 单测用的进程内 lux（照 sample_sender tests 的 `test_client`；保活方式同）。
    async fn test_lux(tag: &str) -> lux::EmbeddedClient {
        let cfg = crate::config::AppConfig {
            lux: crate::config::LuxConfig {
                port: 0,
                data_dir: std::env::temp_dir()
                    .join(format!("pl-{tag}-{}", std::process::id()))
                    .to_str()
                    .unwrap()
                    .to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let handle = lux::run_with_config(crate::db::build_lux_config(&cfg))
            .await
            .expect("lux");
        let client = handle.client();
        // lux ≥0.37.1：ServerHandle drop 即停机——helper 只回 client，须 forget 保活。
        std::mem::forget(handle);
        client
    }

    /// dispatcher 丢弃记账分桶：刚关闭的 channel 上那一个样本计 closed 并标 dead；
    /// 标 dead 之后的样本计 dead_worker；健康分片送达且不计丢弃。
    #[tokio::test]
    async fn dispatch_one_accounts_drops_by_bucket() {
        use std::sync::atomic::Ordering;
        let m = ProcessMetrics::new();
        let token = CancellationToken::new();
        let mut dead = vec![false; 2];

        let (closed_tx, closed_rx) = mpsc::channel::<Sample>(4);
        drop(closed_rx);
        assert!(dispatch_one(&m, &closed_tx, &mut dead, 0, smp("a", 1, &[]), &token).await);
        assert_eq!(
            m.samples_dropped_closed_count.load(Ordering::Relaxed),
            1,
            "关闭 channel 上的第一个样本计 closed"
        );
        assert!(dead[0], "关闭即标 dead");
        assert!(dispatch_one(&m, &closed_tx, &mut dead, 0, smp("a", 2, &[]), &token).await);
        assert_eq!(
            m.samples_dropped_dead_worker_count.load(Ordering::Relaxed),
            1,
            "标 dead 后的样本计 dead_worker"
        );
        assert_eq!(m.samples_dropped_closed_count.load(Ordering::Relaxed), 1);

        let (live_tx, mut live_rx) = mpsc::channel::<Sample>(4);
        assert!(dispatch_one(&m, &live_tx, &mut dead, 1, smp("b", 1, &[]), &token).await);
        assert_eq!(live_rx.recv().await.unwrap().devid, "b", "健康分片照常送达");
        assert!(!dead[1]);
    }

    /// 取消打断的 send：返回 false 且不计数（仅关停瞬间；被卡住的是满 channel）。
    #[tokio::test]
    async fn dispatch_one_cancelled_returns_false_without_counting() {
        use std::sync::atomic::Ordering;
        let m = ProcessMetrics::new();
        let token = CancellationToken::new();
        let (tx, _rx) = mpsc::channel::<Sample>(1);
        tx.send(smp("x", 0, &[])).await.unwrap(); // 占满，令被测 send 挂起
        token.cancel();
        let mut dead = vec![false; 1];
        assert!(!dispatch_one(&m, &tx, &mut dead, 0, smp("a", 1, &[]), &token).await);
        assert!(!dead[0]);
        assert_eq!(
            m.samples_dropped_closed_count.load(Ordering::Relaxed)
                + m.samples_dropped_dead_worker_count.load(Ordering::Relaxed),
            0
        );
    }

    /// 主链路守恒账（架构评估 §3.2 验收判据的单元形态）：
    /// `samples_out − processed == dropped_dead_worker + dropped_closed`。
    /// 场景：唯一分片的 worker 已退出，出口发出的样本全部落丢弃桶。
    #[tokio::test]
    async fn main_link_conservation_when_worker_dead() {
        use crate::plugin::sample_sender::SampleSender;
        use std::sync::atomic::Ordering;
        let lux = test_lux("conservation").await;
        let metrics = Arc::new(ProcessMetrics::new());
        let (hub_tx, mut hub_rx) = mpsc::channel::<Sample>(64);
        let ss = SampleSender::new(hub_tx, lux, "inst-t".into(), metrics.clone());
        let (worker_tx, worker_rx) = mpsc::channel::<Sample>(8);
        drop(worker_rx); // worker 已退出的等价物：接收端消失
        let mut dead = vec![false];
        let token = CancellationToken::new();

        const N: u64 = 5;
        let sender = tokio::spawn(async move {
            for i in 0..N {
                ss.send(smp("dev", i as i64, &[("t", SampleValue::Int(i as i64))]))
                    .await
                    .expect("hub 开着");
            }
        });
        for _ in 0..N {
            let s = hub_rx.recv().await.expect("hub 收到");
            assert!(dispatch_one(&metrics, &worker_tx, &mut dead, 0, s, &token).await);
        }
        sender.await.unwrap();

        let closed = metrics.samples_dropped_closed_count.load(Ordering::Relaxed);
        let dead_worker = metrics
            .samples_dropped_dead_worker_count
            .load(Ordering::Relaxed);
        let out = metrics.samples_out_count.load(Ordering::Relaxed);
        assert_eq!(
            (closed, dead_worker),
            (1, N - 1),
            "第一个样本撞上刚关闭的 channel，其余落在已死的分片"
        );
        assert_eq!(out, N);
        assert_eq!(
            out - metrics.pipeline_processed_count.load(Ordering::Relaxed),
            closed + dead_worker,
            "samples_out − processed == 丢弃之和"
        );
    }

    /// QLY-T-Q4：`RtdataSample.quality` 与 values 同步按 dev 聚合（同 tag 后写覆盖），
    /// 且无质量的点不进质量表（缺省 good）。
    #[test]
    fn aggregate_rtdata_chunks_carries_quality() {
        use crate::types::{Quality, TagQuality};
        let mut s1 = smp("d1", 100, &[("t1", SampleValue::Float(1.0))]);
        s1.quality.insert(
            "t1".to_string(),
            TagQuality::with_reason(Quality::Bad, "BadTimeout"),
        );
        // 同 dev 后一拍：t1 质量变好（无条目 = good）→ 覆盖上一拍的 bad。
        let s2 = smp("d1", 300, &[("t1", SampleValue::Float(9.0))]);
        let buf = [s1, s2];
        let chunks = aggregate_rtdata_chunks(&buf);
        let samples = &chunks[0].samples;
        let d1 = samples.iter().find(|x| x.devid == "d1").expect("d1");
        assert!(
            d1.quality.is_empty(),
            "后一拍 t1 无质量条目 → 覆盖前拍 bad，质量表为空"
        );
        // 反向：后一拍带质量 → 质量表有该 tag。
        let s3 = smp("d1", 100, &[("t1", SampleValue::Float(1.0))]);
        let mut s4 = smp("d1", 300, &[("t1", SampleValue::Float(9.0))]);
        s4.quality
            .insert("t1".to_string(), TagQuality::new(Quality::Uncertain));
        let buf2 = [s3.clone(), s4];
        let chunks2 = aggregate_rtdata_chunks(&buf2);
        let d1b = chunks2[0]
            .samples
            .iter()
            .find(|x| x.devid == "d1")
            .expect("d1");
        assert_eq!(
            d1b.quality.get("t1").map(|q| q.q),
            Some(Quality::Uncertain),
            "后一拍质量生效"
        );
        let _ = s3;
    }

    /// 同批同 dev 合并为一个 RtdataSample：同 tag 后写覆盖、不同 tag 保留、
    /// ts 取该 dev 本批最后一笔 Sample.timestamp；count 仍是 buf 真实 Sample 条数
    /// （Sample 条数，与旧 dev_ids 实现的 buf.len() 语义一致，未截断）。
    #[test]
    fn aggregate_rtdata_chunks_merge_same_dev_last_write_wins() {
        let buf = [
            smp(
                "d1",
                100,
                &[("t1", SampleValue::Float(1.0)), ("t2", SampleValue::Int(2))],
            ),
            smp("d2", 200, &[("t1", SampleValue::Bool(true))]),
            smp(
                "d1",
                300,
                &[
                    ("t1", SampleValue::Float(9.0)),
                    ("t3", SampleValue::Str("s".into())),
                ],
            ),
        ];
        let chunks = aggregate_rtdata_chunks(&buf);
        assert_eq!(chunks.len(), 1, "小批应落在单个有界分块");
        let chunk = &chunks[0];
        assert_eq!(chunk.count, 3, "count 为 buf 真实 Sample 条数（未截断）");
        assert_eq!(chunk.dev_ids, vec!["d1".to_string(), "d2".to_string()]);
        assert_eq!(chunk.samples.len(), 2, "同 dev 合并为一个 RtdataSample");
        let samples = &chunk.samples;
        // d1：t1 后写覆盖为 9.0，t2/t3 保留；ts 取 d1 最后一笔（300）。
        assert_eq!(samples[0].devid, "d1");
        assert_eq!(samples[0].ts, 300);
        let expect: BTreeMap<String, SampleValue> = [
            ("t1".to_string(), SampleValue::Float(9.0)),
            ("t2".to_string(), SampleValue::Int(2)),
            ("t3".to_string(), SampleValue::Str("s".to_string())),
        ]
        .into_iter()
        .collect();
        assert_eq!(samples[0].values, expect, "同 tag 后写覆盖，不同 tag 保留");
        // d2 未被覆盖：ts 与值原样。
        assert_eq!(samples[1].devid, "d2");
        assert_eq!(samples[1].ts, 200);
        assert_eq!(samples[1].values.get("t1"), Some(&SampleValue::Bool(true)));
        assert!(aggregate_rtdata_chunks(&[]).is_empty(), "空 buf 不产生事件");
    }

    /// 唯一 dev 数 > RTDATA_NOTIFY_MAX_DEVS 时截断：samples 与 dev_ids **同步**截断
    /// （同前 50 个 dev、按下标对齐），count 仍记真实 Sample 条数总量（截断 dev 的点也计入）。
    #[test]
    fn aggregate_rtdata_chunks_truncate_devs_in_sync() {
        let buf: Vec<Sample> = (0..60)
            .map(|i| smp(&format!("d{i}"), 100 + i, &[("t", SampleValue::Int(i))]))
            .collect();
        let chunks = aggregate_rtdata_chunks(&buf);
        assert_eq!(chunks.len(), 1, "60 个单点设备应落在同一个设备上限分块");
        let chunk = &chunks[0];
        assert_eq!(
            chunk.dev_ids.len(),
            RTDATA_NOTIFY_MAX_DEVS,
            "dev_ids 截断 50"
        );
        assert_eq!(
            chunk.samples.len(),
            RTDATA_NOTIFY_MAX_DEVS,
            "samples 同步截断 50"
        );
        assert_eq!(chunk.count, 60, "count 仍是真实 Sample 条数总量（未截断）");
        // 两字段按 dev 首次出现序对齐（同下标同 dev）。
        for (i, (d, s)) in chunk.dev_ids.iter().zip(chunk.samples.iter()).enumerate() {
            assert_eq!(d, &s.devid, "dev_ids[{i}] 与 samples[{i}].devid 必须对齐");
            assert_eq!(d, &format!("d{i}"), "dev 首次出现顺序保留");
        }
        // 截断掉的 dev 不出现在 samples（d50..d59 全部丢弃）。
        assert!(
            chunk.samples.iter().all(|s| s.devid.as_str() != "d50"),
            "超限 dev 不入 samples"
        );
    }

    /// P1-3：单批点数超过通知预算时必须拆成多个有界事件，且所有点仍送达消费者
    /// （前端 SSE / luaTransform on_rtdata 不因内存保护而丢点）。
    #[tokio::test]
    async fn publish_rtdata_notify_splits_large_batch_into_bounded_events() {
        use crate::event_bus::{EventBus, EventPayload};
        use crate::host::{BridgeRegistry, CtlRegistry};
        use crate::io_trace::TraceRegistry;

        let lux = test_lux("notify-split").await;
        let bus = EventBus::new(64);
        let mut rx = bus.subscribe();
        let metrics = Arc::new(ProcessMetrics::new());
        let ctx = HostContext {
            lux: lux.clone(),
            rtdata_lux: lux,
            hwid: Hwid::from("h"),
            shutdown: CancellationToken::new(),
            ctl_registry: CtlRegistry::new(metrics.clone()),
            bridge_registry: BridgeRegistry::new(),
            metrics,
            trace_registry: TraceRegistry::new(),
            event_tx: bus,
            history: None,
        };
        let mut values = BTreeMap::new();
        for i in 0..5_000 {
            values.insert(format!("t{i}"), SampleValue::Int(i));
        }
        let buf = [Sample {
            hwid: Hwid::from("h"),
            devid: "devA".into(),
            values,
            timestamp: 1,
            quality: BTreeMap::new(),
        }];

        publish_rtdata_notify(&ctx, &buf);

        let mut events = 0usize;
        let mut total_points = 0usize;
        while let Ok(payload) = rx.try_recv() {
            if let EventPayload::Rtdata {
                dev_ids,
                count,
                samples,
                ..
            } = payload
            {
                events += 1;
                let chunk_points: usize = samples.iter().map(|s| s.values.len()).sum();
                assert!(
                    chunk_points <= RTDATA_NOTIFY_MAX_POINTS,
                    "单事件点数超过预算: {chunk_points}"
                );
                total_points += chunk_points;
                assert_eq!(count, 1, "count 仍为该批原始 Sample 条数");
                assert!(!dev_ids.is_empty(), "每个分块事件都应带 dev_ids");
            }
        }
        assert!(
            events >= 2,
            "5000 点必须拆成多个有界事件，当前只有 {events} 个"
        );
        assert_eq!(total_points, 5_000, "分块不得丢点");
    }

    /// serde 形状锁：Rtdata 序列化 JSON 同时含新字段 samples（元素 {devid, values, ts}，
    /// SampleValue untagged——值直接是 JSON 数字/布尔/字符串）与兼容字段 dev_ids/count
    /// （前端旧消费零破坏）。EventPayload 无 Deserialize，用 to_value 断言字段。
    #[test]
    fn rtdata_payload_json_keeps_compat_fields_and_adds_samples() {
        let values: BTreeMap<String, SampleValue> = [
            ("temp".to_string(), SampleValue::Float(1.5)),
            ("on".to_string(), SampleValue::Bool(true)),
        ]
        .into_iter()
        .collect();
        let payload = EventPayload::Rtdata {
            dev_ids: vec!["d1".to_string()],
            count: 7,
            samples: std::sync::Arc::new(vec![RtdataSample {
                devid: "d1".to_string(),
                values,
                quality: BTreeMap::new(),
                ts: 123,
            }]),
            ts: "t".to_string(),
        };
        let v = serde_json::to_value(&payload).unwrap();
        assert_eq!(v["kind"], "rtdata", "SSE tag 序列化保持");
        assert_eq!(
            v["dev_ids"],
            serde_json::json!(["d1"]),
            "兼容字段 dev_ids 不丢"
        );
        assert_eq!(v["count"], serde_json::json!(7), "兼容字段 count 不丢");
        assert_eq!(v["ts"], serde_json::json!("t"), "兼容字段 ts 不丢");
        assert_eq!(v["samples"][0]["devid"], "d1");
        assert_eq!(
            v["samples"][0]["values"]["temp"],
            serde_json::json!(1.5),
            "SampleValue untagged：浮点直接序列化为 JSON 数字"
        );
        assert_eq!(
            v["samples"][0]["values"]["on"],
            serde_json::json!(true),
            "布尔同理"
        );
        assert_eq!(v["samples"][0]["ts"], serde_json::json!(123));
    }
}

//! Profile A Chronix soak（手动，默认 ignored）。
//!
//! 形状：154 series、50 写者、100k rows/s、50 读者、250 QPS、读者每次
//! 1000 点。走真实的 `HistoryHandle -> Chronix writer` 与
//! `HistoryReader`，绕开 rs-iot `Sample.timestamp` 的秒级分辨率，以便用
//! 与 POC profile A 相同的毫秒级 series 复用形态做长稳。
//!
//! 运行：
//! `RSIOT_CHRONIX_SOAK_SECS=7200 cargo test -j 2 --features history --test
//! history_chronix_profile_a_soak -- --ignored --nocapture`

#![cfg(feature = "history")]

use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rs_iot::config::{HistoryCompactionStrategy, HistoryConfig};
use rs_iot::history::chronix::{insert_history_rows, ChronixEngine};
use rs_iot::history::rows::HistoryRow;
use rs_iot::history::{HistoryQuery, HistoryReader};
use rs_iot::types::SampleValue;

use chronix::prelude::AggFn;

const SERIES: usize = 154;
const WRITERS: usize = 50;
const READERS: usize = 50;
const DEFAULT_READ_QPS: u64 = 250;
const READ_ROWS_PER_QUERY: usize = 1_000;
const SEED_POINTS: usize = 1_000;
/// 同时执行的 SQL 扫描数上限（§1「查询并发」行）。
/// 定义处与门禁共用同一个常量，避免改了配置忘了改判据。
const MAX_ACTIVE_QUERIES: usize = 8;
/// 门禁：单个 `(shard, measurement)` 组内的最大活动段数。
///
/// 2026-12-10 用户裁决由 8 放宽到 32。8 是写反压的拐点
/// （`backpressure_delay_ms` 在 `4 × count_trigger` 之后开始 sleep），不是
/// 读写 SLA；17 时实测 live p99 约 270–340ms。SLA 由 p99/吞吐/错误/RSS
/// 门禁守，本项是「compaction 是否追得上」的领先指标：32 对 80k/s 的
/// 实测峰 17 留约 2 倍余量，逼近 32 时 p99 门禁应先红。
const MAX_SEGMENTS_PER_GROUP: u64 = 32;
const DEFAULT_SECS: u64 = 7_200;
const MIB: u64 = 1024 * 1024;
/// Multi-series seed used by the `single` and `agg` read shapes.
const MULTI_TAGS: usize = 10;
const MULTI_DEVIDS: usize = 20;
/// The live shape reads the newest 10 minutes of the writer frontier.
const LIVE_WINDOW_MS: i64 = 10 * 60 * 1000;
/// Keep the existing seed workload as the primary read stream and probe the
/// other shapes every N queries. This preserves the historical 200k rows/s
/// seed gate while still collecting shape-specific p99 samples.
const SHAPE_PROBE_EVERY: u64 = 50;
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn tag_name(index: usize) -> String {
    format!("tag{index:03}")
}

/// Wall-clock microseconds between two batches of one writer.
fn tick_interval_us(owned_tags: usize, write_rate: u64) -> u64 {
    (owned_tags as u64 * 500 * 100_000 / write_rate).max(1)
}

/// Timestamp (ms) carried by every row of one writer tick.
fn tick_timestamp_ms(write_base: i64, tick: u64, owned_tags: usize, write_rate: u64) -> i64 {
    write_base + (tick * tick_interval_us(owned_tags, write_rate) / 1000) as i64
}

/// The synthetic clock must advance at the wall-clock rate at every write rate.
///
/// The tick timestamp is what makes the `live` shape's window mean "the last
/// ten minutes": if it runs slow, the window holds more than ten minutes of
/// data and every live latency is measured on a denser window than the
/// configuration claims. It used to be `tick × owned_tags / 2` ms, which is
/// the tick interval only at 100k rows/s — at 80k/s the clock ran at 0.8x.
#[test]
fn writer_timestamps_advance_at_the_wall_clock_rate() {
    for (owned_tags, write_rate) in [(3_u64, 100_000_u64), (3, 80_000), (4, 80_000), (3, 10_000)] {
        let interval_us = tick_interval_us(owned_tags as usize, write_rate);
        let ticks = 1_000_000_u64;
        let advanced_ms = (tick_timestamp_ms(0, ticks, owned_tags as usize, write_rate)
            - tick_timestamp_ms(0, 0, owned_tags as usize, write_rate))
            as u64;
        let expected_ms = ticks * interval_us / 1000;
        assert!(
            advanced_ms.abs_diff(expected_ms) <= 1,
            "owned={owned_tags} rate={write_rate}: {advanced_ms}ms advanced over {ticks} ticks, \
             expected {expected_ms}ms"
        );
    }
}

/// Read shapes exercised by the profile-A soak.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadShape {
    Seed,
    Live,
    Single,
    Agg,
}

impl ReadShape {
    const ALL: [Self; 4] = [Self::Seed, Self::Live, Self::Single, Self::Agg];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Seed => "seed",
            Self::Live => "live",
            Self::Single => "single",
            Self::Agg => "agg",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Seed => 0,
            Self::Live => 1,
            Self::Single => 2,
            Self::Agg => 3,
        }
    }
}

/// Parse `RSIOT_CHRONIX_SOAK_READ_SHAPES`; missing/empty means all shapes.
///
/// Unknown tokens are rejected instead of silently broadening the run: a typo
/// in a benchmark shape should fail before the 30-minute clock starts.
fn parse_read_shapes(raw: Option<&str>) -> Vec<ReadShape> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return ReadShape::ALL.to_vec();
    };
    let mut out = Vec::new();
    for token in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let shape = match token {
            "seed" => ReadShape::Seed,
            "live" => ReadShape::Live,
            "single" => ReadShape::Single,
            "agg" => ReadShape::Agg,
            _ => panic!(
                "unknown RSIOT_CHRONIX_SOAK_READ_SHAPES entry '{token}'; expected seed,live,single,agg"
            ),
        };
        if !out.contains(&shape) {
            out.push(shape);
        }
    }
    if out.is_empty() {
        ReadShape::ALL.to_vec()
    } else {
        out
    }
}

fn shape_for_query(
    primary_seed: bool,
    probe_shapes: &[ReadShape],
    selected_shapes: &[ReadShape],
    query_index: u64,
) -> ReadShape {
    if primary_seed {
        if query_index == 0
            || probe_shapes.is_empty()
            || !query_index.is_multiple_of(SHAPE_PROBE_EVERY)
        {
            ReadShape::Seed
        } else {
            let probe = ((query_index / SHAPE_PROBE_EVERY) - 1) as usize % probe_shapes.len();
            probe_shapes[probe]
        }
    } else {
        selected_shapes[query_index as usize % selected_shapes.len()]
    }
}

/// Nearest-rank percentile over an unsorted duration sample.
fn percentile_duration(mut values: Vec<Duration>, percentile: usize) -> Duration {
    if values.is_empty() {
        return Duration::ZERO;
    }
    values.sort_unstable();
    let index = (values.len() * percentile / 100).min(values.len() - 1);
    values[index]
}

/// Per-shape latency/returned-row aggregate. Latency samples are mutexed
/// because the monitor thread reads them while reader threads append.
#[derive(Default)]
struct ShapeMetrics {
    latencies: Mutex<Vec<Duration>>,
    queries: AtomicU64,
    rows_returned: AtomicU64,
}

impl ShapeMetrics {
    fn record(&self, elapsed: Duration, rows: u64) {
        self.queries.fetch_add(1, Ordering::Relaxed);
        self.rows_returned.fetch_add(rows, Ordering::Relaxed);
        self.latencies
            .lock()
            .expect("read shape latency lock")
            .push(elapsed);
    }

    fn percentile(&self, percentile: usize) -> Duration {
        let values = self
            .latencies
            .lock()
            .expect("read shape latency lock")
            .clone();
        percentile_duration(values, percentile)
    }

    fn p50(&self) -> Duration {
        self.percentile(50)
    }

    fn p99(&self) -> Duration {
        self.percentile(99)
    }
}

fn shape_p99_ms(metrics: &[std::sync::Arc<ShapeMetrics>], shape: ReadShape) -> f64 {
    metrics
        .get(shape.index())
        .map_or(0.0, |m| m.p99().as_secs_f64() * 1_000.0)
}

#[test]
fn read_shape_selection_parses_and_deduplicates() {
    assert_eq!(parse_read_shapes(None), ReadShape::ALL.to_vec());
    assert_eq!(
        parse_read_shapes(Some("seed, live,seed")),
        vec![ReadShape::Seed, ReadShape::Live]
    );
    assert_eq!(
        parse_read_shapes(Some("single,agg")),
        vec![ReadShape::Single, ReadShape::Agg]
    );
}

#[test]
fn percentile_duration_uses_nearest_rank() {
    let values = vec![
        Duration::from_millis(10),
        Duration::from_millis(30),
        Duration::from_millis(20),
        Duration::from_millis(40),
        Duration::from_millis(50),
    ];
    assert_eq!(percentile_duration(values, 50), Duration::from_millis(30));
    assert_eq!(percentile_duration(vec![], 99), Duration::ZERO);
}

#[test]
fn read_shape_schedule_starts_with_seed_and_probes_deterministically() {
    let probes = [ReadShape::Live];
    assert_eq!(
        shape_for_query(true, &probes, &[ReadShape::Seed, ReadShape::Live], 0),
        ReadShape::Seed
    );
    assert_eq!(
        shape_for_query(true, &probes, &[ReadShape::Seed, ReadShape::Live], 9),
        ReadShape::Seed
    );
    assert_eq!(
        shape_for_query(true, &probes, &[ReadShape::Seed, ReadShape::Live], 50),
        ReadShape::Live
    );
    assert_eq!(
        shape_for_query(false, &[], &[ReadShape::Single, ReadShape::Agg], 1),
        ReadShape::Agg
    );
}

#[test]
fn aggregate_shape_finds_multi_series_measurement() {
    let stamp = now_ms();
    let dir = std::env::temp_dir().join(format!("chronix-read-shape-agg-{stamp}"));
    let cfg = HistoryConfig {
        enabled: true,
        data_dir: dir.to_string_lossy().into_owned(),
        memory_limit_mb: 64,
        ..HistoryConfig::default()
    };
    let mut engine = ChronixEngine::open(&cfg).expect("open agg test engine");
    let base = now_ms() - 60_000;
    let rows: Vec<HistoryRow> = (0..20)
        .flat_map(|dev| {
            (0..10).map(move |point| HistoryRow {
                devid: format!("mdev{dev:02}"),
                hwid: "soakhw".into(),
                tag: "tag000".into(),
                ts_ms: base + point,
                value: SampleValue::Float(point as f64),
                deadband: None,
                quality: None,
            })
        })
        .collect();
    let inserted = insert_history_rows(engine.db(), &rows).expect("insert agg rows");
    assert_eq!(inserted.rejected(), 0);
    engine.db().flush().expect("flush agg rows");

    let plan = engine
        .db()
        .query()
        .measurement("tag000")
        .range(
            base.saturating_mul(1_000_000),
            (base + 10).saturating_mul(1_000_000),
        )
        .field("v_f64")
        .aggregate(AggFn::Count)
        .build()
        .expect("build agg plan");
    let batch = engine.db().execute(&plan).expect("execute agg plan");
    assert!(batch.num_rows() > 0, "aggregate returned an empty batch");
    engine.close().expect("close agg test engine");
    let _ = std::fs::remove_dir_all(dir);
}

fn rss_parts() -> (u64, u64, u64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    parse_rss_parts(&status)
}

/// `smaps_rollup` 里的匿名脏页（字节）——区分「活跃分配」与「分配器保留」。
///
/// `Pss_Dirty`/`Anonymous` 随分配器归还页面下降，`RssAnon` 只有页面真被还掉才降。
/// 两者分开看，才能判断一轮 compaction 之后的残留是活跃对象还是 allocator high-water。
fn anon_dirty_bytes() -> (u64, u64) {
    parse_anon_dirty(&std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default())
}

/// [`anon_dirty_bytes`] 的纯解析部分（kB → 字节），可单测。
fn parse_anon_dirty(text: &str) -> (u64, u64) {
    let mut dirty = 0;
    let mut anonymous = 0;
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(value) = rest
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<u64>().ok())
        else {
            continue;
        };
        match key.trim() {
            "Pss_Dirty" => dirty = value.saturating_mul(1024),
            "Anonymous" => anonymous = value.saturating_mul(1024),
            _ => {}
        }
    }
    (dirty, anonymous)
}

/// 从 `/proc/self/status` 文本里取 `VmRSS`/`RssAnon`/`RssFile`（字节）。
///
/// 拆成纯函数是为了能单测：整条 RSS 门禁的判读都建立在这三行解析上，
/// 解析错一个单位（kB→B）就会让 6 GiB 阈值静默失效。
fn parse_rss_parts(status: &str) -> (u64, u64, u64) {
    let mut rss = 0;
    let mut anon = 0;
    let mut file = 0;
    for line in status.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Ok(value) = rest
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .parse::<u64>()
        else {
            continue;
        };
        match key {
            "VmRSS" => rss = value.saturating_mul(1024),
            "RssAnon" => anon = value.saturating_mul(1024),
            "RssFile" => file = value.saturating_mul(1024),
            _ => {}
        }
    }
    (rss, anon, file)
}

/// 一轮 compaction 结束之后的 RSS 采样点，单位 (分钟, MiB)。
///
/// `compaction_inflight` 由整轮 pass 一次性登记、结束时归零，所以它为 0 就是
/// 「这一轮已经做完」的安静点，适合用来量常驻水位而不是 pass 内峰值。
fn pass_troughs(samples: &[RssSample]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let mut prev_inflight = 0_u64;
    for s in samples {
        if prev_inflight > 0 && s.compaction_inflight == 0 && s.elapsed_s > 300 {
            out.push((s.elapsed_s as f64 / 60.0, s.rss as f64 / MIB as f64));
        }
        prev_inflight = s.compaction_inflight;
    }
    out
}

/// 最小二乘斜率（MiB/min）。样本不足返回 `None`，表示「未测」。
///
/// 返回 `Option` 而不是 0.0：0.0 是「已测量且没有增长」的有效结论，
/// 让它兼作「没测到」会使一个只跑了几分钟、谷值样本不足的运行
/// 在增长门禁上**假绿**。调用方必须显式处理 `None`。
fn rss_slope_mib_per_min(troughs: &[(f64, f64)]) -> Option<f64> {
    if troughs.len() < 4 {
        return None;
    }
    let n = troughs.len() as f64;
    let mean_t = troughs.iter().map(|p| p.0).sum::<f64>() / n;
    let mean_r = troughs.iter().map(|p| p.1).sum::<f64>() / n;
    let den: f64 = troughs
        .iter()
        .map(|p| (p.0 - mean_t) * (p.0 - mean_t))
        .sum();
    if den == 0.0 {
        return None;
    }
    let num: f64 = troughs
        .iter()
        .map(|p| (p.0 - mean_t) * (p.1 - mean_r))
        .sum();
    Some(num / den)
}

#[test]
fn rss_gate_parsing_and_slope_are_computed_correctly() {
    // 单位：/proc 用 kB，门禁阈值用 MiB/GiB —— 解析必须乘 1024。
    let status = "VmRSS:\t  2048 kB\nRssAnon:\t 1024 kB\nRssFile:\t 1024 kB\n";
    let (rss, anon, file) = parse_rss_parts(status);
    assert_eq!((rss, anon, file), (2_097_152, 1_048_576, 1_048_576));
    assert_eq!(rss, anon + file, "VmRSS 应等于 anon + file");

    // 缺行/坏值不 panic，按 0 处理。
    assert_eq!(parse_rss_parts("VmRSS:\t n/a kB\n"), (0, 0, 0));

    let sample = |elapsed_s: u64, rss_mib: u64, inflight: u64| RssSample {
        elapsed_s,
        rss: rss_mib * MIB,
        anon: 0,
        file: 0,
        segments: 0,
        max_group: 0,
        active_queries: 0,
        query_inflight: 0,
        compaction_inflight: inflight,
        flush_inflight: 0,
        frozen_memtable: 0,
        memtable: 0,
        interner: 0,
        wal_buffer: 0,
        catalog: 0,
        tag_index: 0,
        blooms: 0,
        known_series: 0,
        anon_dirty: 0,
        anon_anonymous: 0,
        compaction_pending_tasks: 0,
        compaction_deferred_tasks: 0,
        compaction_last_duration_ms: 0,
        compaction_tasks_completed_total: 0,
        compaction_task_failures_total: 0,
        compaction_unmergeable_pairs: 0,
        compaction_refused_tasks_pending: 0,
        compaction_running: false,
        backpressure_active: false,
        compaction_working_set: 0,
    };
    let samples = vec![
        sample(290, 500, 1), // 在途，且早于 300s 预热窗
        sample(300, 600, 0), // 在途刚归零，但 t<=300 仍被预热窗排除
        sample(310, 700, 5), // pass 开始
        sample(320, 900, 0), // pass 结束 -> 谷值 900
        sample(920, 800, 5),
        sample(930, 950, 0), // -> 谷值 950
        sample(1520, 700, 5),
        sample(1530, 880, 0), // -> 谷值 880（回落，说明是锯齿不是泄漏）
    ];
    let troughs = pass_troughs(&samples);
    assert_eq!(
        troughs.iter().map(|p| p.1).collect::<Vec<_>>(),
        vec![900.0, 950.0, 880.0],
        "只应采集 pass 结束点，且跳过 300s 预热窗"
    );
    assert!((troughs[0].0 - 320.0 / 60.0).abs() < 1e-9, "横轴单位是分钟");

    // 样本不足 -> `None`（未测）。必须是 `None` 而不是 `Some(0.0)`：
    // 后者是「测过且没增长」，会让门禁对短运行假绿。
    assert_eq!(rss_slope_mib_per_min(&troughs[..2]), None);
    assert_eq!(
        rss_slope_mib_per_min(&[]),
        None,
        "完全没有谷值样本时也必须是未测"
    );
    // 时间戳全相同 -> 无法拟合，同样是未测而不是 0。
    let same_t: Vec<(f64, f64)> = vec![(5.0, 100.0), (5.0, 200.0), (5.0, 300.0), (5.0, 400.0)];
    assert_eq!(rss_slope_mib_per_min(&same_t), None);

    let rising: Vec<(f64, f64)> = (0..6).map(|i| (i as f64, i as f64 * 100.0)).collect();
    assert!(
        (rss_slope_mib_per_min(&rising).expect("rising slope") - 100.0).abs() < 1e-9,
        "每分钟 +100 MiB 的泄漏应被识别为斜率 100"
    );
    let flat: Vec<(f64, f64)> = (0..6).map(|i| (i as f64, 1000.0)).collect();
    // smaps_rollup 同样是 kB；缺行/坏值按 0，不 panic。
    let smaps = "Rss:  2048 kB\nPss_Dirty:  512 kB\nAnonymous: 1024 kB\n";
    assert_eq!(parse_anon_dirty(smaps), (512 * 1024, 1024 * 1024));
    assert_eq!(parse_anon_dirty(""), (0, 0));
    assert_eq!(parse_anon_dirty("Pss_Dirty: n/a kB\n"), (0, 0));
    assert!(
        rss_slope_mib_per_min(&flat)
            .expect("flat slope is measured")
            .abs()
            < 1e-9,
        "平坦谷值斜率应为 0"
    );
}

/// 增长门禁的口径本身必须有测试：一次 2h 浸泡代价太高，
/// 判据写错只能靠肉眼发现，而肉眼正是这次要替换掉的东西。
#[test]
fn generation_drift_is_flat_for_a_resetting_sawtooth_and_rises_for_a_leak() {
    // 两代 shard，每代都从 ~600 MiB 起填到 1200 MiB 然后被 rollover 打回。
    // 全程 RSS 斜率明显为正，但跨代际**最低水位**没有抬升 ⇒ 不是泄漏。
    let troughs: Vec<(f64, f64)> = [
        (0.0, 600.0),
        (15.0, 800.0),
        (30.0, 1000.0),
        (45.0, 1200.0),
        (60.0, 600.0),
        (75.0, 800.0),
        (90.0, 1000.0),
        (105.0, 1200.0),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        generation_floors(&troughs, 300.0),
        vec![600.0, 600.0],
        "1200 -> 600 的回落必须被认成 rollover 边界，从而另起一代"
    );
    let drift = generation_drift_mib_per_hour(&troughs).expect("two generations");
    assert!(
        drift.abs() < 1e-9,
        "每代起点相同的锯齿必须读作零增长，实测 {drift}"
    );

    // 同一形状，但第二代整体抬高 250 MiB ⇒ 必须是正的漂移，
    // 且数值等于 (250 MiB) / (105 min) 换算到小时。
    //
    // 抬 250 而不是 300：切代靠「谷值回落 > `drop_mib`」判定，代际边界处
    // 的实测回落是 1200 − 600 = 600 MiB。抬高第二代会把可见回落减到
    // 600 − Δ，Δ >= 300 就不再切代，于是**测不出**漂移（退化成单代 -> None）。
    // 这是该口径的固有灵敏度上限：每代增长必须小于
    // (rollover 回落幅度 − drop_mib)，本负载约 300 MiB/代（= ~300 MiB/h），
    // 高于 400 MiB/h 的门禁阈值 ⇒ 门禁窗口内可分。已写进函数注释。
    let leaking: Vec<(f64, f64)> = troughs
        .iter()
        .map(|&(t, v)| if t >= 60.0 { (t, v + 250.0) } else { (t, v) })
        .collect();
    let drift = generation_drift_mib_per_hour(&leaking).expect("two generations");
    assert!(
        (drift - 250.0 * 60.0 / 105.0).abs() < 1e-9,
        "漂移必须按时间归一化到 MiB/h，期望 {:.2}，实测 {drift:.2}",
        250.0 * 60.0 / 105.0
    );

    // 灵敏度上限的**反向**验证：抬 300 MiB 会让回落刚好等于 drop_mib
    // 而不再切代 ⇒ 必须是 None（未测），绝不能报成「零增长」。
    let blinded: Vec<(f64, f64)> = troughs
        .iter()
        .map(|&(t, v)| if t >= 60.0 { (t, v + 300.0) } else { (t, v) })
        .collect();
    assert_eq!(
        generation_drift_mib_per_hour(&blinded),
        None,
        "看不到代际边界时必须报未测，而不是把一整代当成零漂移"
    );

    // 只有一代（没跑到 rollover）⇒ 未测，不能报 0。
    let single: Vec<(f64, f64)> = troughs.iter().filter(|p| p.0 < 60.0).copied().collect();
    assert_eq!(
        generation_drift_mib_per_hour(&single),
        None,
        "单个代际无法判断跨代漂移，必须是 None 而不是 Some(0)"
    );

    // 幅度小于 drop_mib 的抖动不得另起一代，否则 compaction 的正常回落
    // 会被当成 rollover，把泄漏稀释掉。
    let noisy: Vec<(f64, f64)> = (0..6)
        .map(|i| (f64::from(i) * 15.0, 1000.0 + f64::from(i % 2) * 100.0))
        .collect();
    assert_eq!(
        generation_floors(&noisy, 300.0).len(),
        1,
        "±100 MiB 的锯齿不该切代"
    );
}

/// 按 shard 代际切分谷值序列，返回每代的**最低**常驻水位（MiB）。
///
/// profile A 的 RSS 平台由「当前 shard 的 memtable 填充度」主导，shard 每
/// `shard_duration`（当前 1h）轮换一次并把水位整体打回，所以单看 RSS 曲线
/// 必然是锯齿。只有在**同一代际的最低点**之间比较，才是「释放完之后还剩多少」
/// 这个我们真正关心的量；跨代际比较时还要把时间归一化，否则短跑因为
/// 只覆盖了陡的填充段而显得增长很快（实测 30min 档 452–465 MiB/h、
/// 2h 档 64–171 MiB/h，同一负载只因窗口长短差 3–7 倍）。
///
/// 判定「代际边界」用的是谷值序列上的**大幅回落**（> `drop_mib`），
/// 与 rollover 打回水位的实测幅度一致；只保留至少含 2 个谷值的代际。
///
/// **固有灵敏度上限**：代际边界处的可见回落 = rollover 回落 − 该代的增长，
/// 所以每代增长必须小于 (rollover 回落 − `drop_mib`) 才切得出代、才量得出漂移。
/// 本负载 rollover 实测回落 600–700 MiB、`drop_mib` = 300 ⇒ 可检阈值约
/// 300 MiB/代（≈300 MiB/h），低于 400 MiB/h 的门禁阈值，因此门禁窗口内可分；
/// 再慢的泄漏本门禁抓不到，由「峰值 ≤ 6 GiB」那条兜底。
/// 切不出两代时返回 `None`（未测），不会假报零漂移。
fn generation_floors(troughs: &[(f64, f64)], drop_mib: f64) -> Vec<f64> {
    if troughs.len() < 2 {
        return Vec::new();
    }
    let mut generations: Vec<Vec<f64>> = vec![vec![troughs[0].1]];
    for (prev, next) in troughs.iter().zip(troughs.iter().skip(1)) {
        if prev.1 - next.1 > drop_mib {
            generations.push(Vec::new());
        }
        generations
            .last_mut()
            .expect("always at least one generation")
            .push(next.1);
    }
    generations
        .into_iter()
        .filter(|g| g.len() >= 2)
        .map(|g| g.into_iter().fold(f64::INFINITY, f64::min))
        .collect()
}

/// 跨代际的常驻水位漂移，单位 MiB/h；不足两个代际 ⇒ `None`（未测）。
fn generation_drift_mib_per_hour(troughs: &[(f64, f64)]) -> Option<f64> {
    let floors = generation_floors(troughs, 300.0);
    if floors.len() < 2 {
        return None;
    }
    let span_min = troughs.last()?.0 - troughs.first()?.0;
    if span_min <= 0.0 {
        return None;
    }
    Some((floors.last()? - floors.first()?) * 60.0 / span_min)
}

#[derive(Clone, Copy, Debug)]
struct RssSample {
    elapsed_s: u64,
    rss: u64,
    anon: u64,
    file: u64,
    segments: u64,
    max_group: u64,
    active_queries: u64,
    query_inflight: u64,
    compaction_inflight: u64,
    /// 当前 chunk 的瞬时工作集；`compaction_inflight` 是整轮已提交量。
    compaction_working_set: u64,
    flush_inflight: u64,
    frozen_memtable: u64,
    memtable: u64,
    interner: u64,
    wal_buffer: u64,
    catalog: u64,
    tag_index: u64,
    blooms: u64,
    known_series: u64,
    anon_dirty: u64,
    anon_anonymous: u64,
    compaction_pending_tasks: u64,
    compaction_deferred_tasks: u64,
    compaction_last_duration_ms: u64,
    compaction_tasks_completed_total: u64,
    compaction_task_failures_total: u64,
    compaction_unmergeable_pairs: u64,
    compaction_refused_tasks_pending: u64,
    compaction_running: bool,
    backpressure_active: bool,
}

#[test]
#[ignore = "manual profile A 2h soak; run with --ignored --nocapture"]
fn chronix_profile_a_2h_soak() {
    let secs = std::env::var("RSIOT_CHRONIX_SOAK_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_SECS);
    let write_rate = std::env::var("RSIOT_CHRONIX_SOAK_WRITE_RATE")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(100_000);
    let read_qps = std::env::var("RSIOT_CHRONIX_SOAK_READ_QPS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_READ_QPS);
    let stamp = now_ms();
    let dir = std::env::var("RSIOT_CHRONIX_SOAK_DIR").unwrap_or_else(|_| {
        format!(
            "{}/data/chronix-staging/profile-a-{stamp}",
            env!("CARGO_MANIFEST_DIR")
        )
    });
    let csv_path = std::env::var("RSIOT_CHRONIX_SOAK_CSV")
        .unwrap_or_else(|_| format!("/tmp/rsiot-chronix-profile-a-{stamp}.csv"));
    let read_shapes = Arc::new(parse_read_shapes(
        std::env::var("RSIOT_CHRONIX_SOAK_READ_SHAPES")
            .ok()
            .as_deref(),
    ));
    let shape_metrics: Arc<Vec<Arc<ShapeMetrics>>> = Arc::new(
        (0..ReadShape::ALL.len())
            .map(|_| Arc::new(ShapeMetrics::default()))
            .collect(),
    );
    let cfg = HistoryConfig {
        enabled: true,
        data_dir: dir.clone(),
        memory_limit_mb: 4_096,
        flush_threshold_percent: std::env::var("RSIOT_CHRONIX_SOAK_FLUSH_PERCENT")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|v| (5..=30).contains(v))
            .unwrap_or(15),
        writer_threads: 16,
        batch_max_rows: std::env::var("RSIOT_CHRONIX_SOAK_BATCH_MAX")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(8_192),
        channel_capacity: 1_048_576,
        flush_concurrency: 8,
        compaction_concurrency: std::env::var("RSIOT_CHRONIX_SOAK_COMPACTION_CONCURRENCY")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(12),
        compaction_count_trigger: std::env::var("RSIOT_CHRONIX_SOAK_COMPACTION_TRIGGER")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|v| (2..=32).contains(v))
            .unwrap_or(2),
        compaction_strategy: match std::env::var("RSIOT_CHRONIX_SOAK_COMPACTION_STRATEGY")
            .as_deref()
        {
            Ok("twcs") => HistoryCompactionStrategy::Twcs,
            Ok("size-tiered") => HistoryCompactionStrategy::SizeTiered,
            _ => HistoryCompactionStrategy::Hybrid,
        },
        compaction_size_tier_threshold: std::env::var(
            "RSIOT_CHRONIX_SOAK_COMPACTION_SIZE_TIER_THRESHOLD",
        )
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| (2..=32).contains(v))
        .unwrap_or(4),
        compaction_max_input_bytes: std::env::var("RSIOT_CHRONIX_SOAK_COMPACTION_MAX_INPUT_BYTES")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(256 * 1024 * 1024),
        compaction_max_inflight_bytes: std::env::var(
            "RSIOT_CHRONIX_SOAK_COMPACTION_MAX_INFLIGHT_BYTES",
        )
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(2 * 1024 * 1024 * 1024),
        maintenance_interval_secs: std::env::var("RSIOT_CHRONIX_SOAK_MAINTENANCE_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| (1..=3_600).contains(v))
            .unwrap_or(10),
        max_unflushed_age_secs: std::env::var("RSIOT_CHRONIX_SOAK_MAX_UNFLUSHED_AGE_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| *v <= 3_600)
            .unwrap_or(60),
        compaction_pass_budget_secs: std::env::var("RSIOT_CHRONIX_SOAK_PASS_BUDGET_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| *v <= 3_600)
            .unwrap_or(120),
        compaction_max_tasks_per_pass: std::env::var("RSIOT_CHRONIX_SOAK_COMPACTION_MAX_TASKS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|v| *v <= 4096)
            .unwrap_or(0),
        wal_group_commit_delay_ms: 5,
        max_active_queries: MAX_ACTIVE_QUERIES,
        query_parallelism: 1,
        ..HistoryConfig::default()
    };
    if std::env::var("RSIOT_CHRONIX_SOAK_TRACE").as_deref() == Ok("1") {
        let filter = std::env::var("RSIOT_CHRONIX_SOAK_LOG")
            .unwrap_or_else(|_| "chronix=debug,chronix_engine=debug,rs_iot=info".to_string());
        let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
    }
    println!(
        "profile-a dir={dir} csv={csv_path} secs={secs} write_rate={write_rate} \
         read_qps={read_qps}"
    );
    let mut engine = ChronixEngine::open(&cfg).expect("Chronix open");
    let handle = engine.handle().expect("writer handle");

    // One seeded 1000-point window per series. This is the read working set;
    // it is deliberately separate from the live write timestamps.
    // Keep the read working set in its own sealed shard: mixing it with the
    // live write shard makes each query compete with compaction of the very
    // same segments, which is a different workload than the POC profile A.
    let seed_base = now_ms() - 4 * 3_600_000 - 60_000;
    let mut rows =
        Vec::with_capacity(SERIES * SEED_POINTS + MULTI_TAGS * MULTI_DEVIDS * SEED_POINTS);
    for series in 0..SERIES {
        for offset in 0..SEED_POINTS {
            rows.push(HistoryRow {
                devid: "soakdev".into(),
                hwid: "soakhw".into(),
                tag: tag_name(series),
                ts_ms: seed_base + offset as i64,
                value: SampleValue::Float(offset as f64),
                deadband: None,
                quality: None,
            });
        }
    }
    // A 20-devid measurement is the contrast case for the ×D read amplification:
    // `single` asks for one of these series while `seed` has only one series per
    // measurement. The extra rows stay in the same sealed seed shard.
    for tag in 0..MULTI_TAGS {
        for dev in 0..MULTI_DEVIDS {
            let devid = format!("mdev{dev:02}");
            for offset in 0..SEED_POINTS {
                rows.push(HistoryRow {
                    devid: devid.clone(),
                    hwid: "soakhw".into(),
                    tag: tag_name(tag),
                    ts_ms: seed_base + offset as i64,
                    value: SampleValue::Float(offset as f64),
                    deadband: None,
                    quality: None,
                });
            }
        }
    }
    let outcome = insert_history_rows(engine.db(), &rows).expect("seed insert");
    assert_eq!(outcome.rejected(), 0, "seed rows rejected");
    engine.db().flush().expect("seed flush");

    let reader: Arc<dyn HistoryReader> = engine.reader("soakhw");
    let telemetry = engine.telemetry();
    let stop = Arc::new(AtomicBool::new(false));
    let write_sent = Arc::new(AtomicU64::new(0));
    let send_fail = Arc::new(AtomicU64::new(0));
    let rows_read = Arc::new(AtomicU64::new(0));
    let read_errors = Arc::new(AtomicU64::new(0));
    let started = Instant::now();
    let end = started + Duration::from_secs(secs);
    let barrier = Arc::new(Barrier::new(WRITERS + READERS + 1));
    let write_base = now_ms() - 2 * 3_600_000;
    let live_frontier = Arc::new(AtomicI64::new(write_base));
    let agg_db = engine.db().clone();
    let monitor_csv_path = csv_path.clone();

    let rss_samples = Arc::new(Mutex::new(Vec::<RssSample>::new()));
    let monitor = {
        let stop = Arc::clone(&stop);
        let telemetry = Arc::clone(&telemetry);
        let samples = Arc::clone(&rss_samples);
        let read_shapes = Arc::clone(&read_shapes);
        let shape_metrics = Arc::clone(&shape_metrics);
        std::thread::spawn(move || {
            let mut csv = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&monitor_csv_path)
                .map(BufWriter::new)
                .ok();
            if let Some(file) = csv.as_mut() {
                let _ = writeln!(
                    file,
                    "elapsed_s,rss_mb,rss_anon_mb,rss_file_mb,segments,max_group,active_queries,\
                     query_inflight,compaction_inflight,flush_inflight,frozen_memtable,\
                     memtable_bytes,interner_bytes,wal_buffer_bytes,catalog_bytes,\
                     tag_index_bytes,blooms_bytes,known_series_bytes,\
                     anon_dirty_bytes,anonymous_bytes,\
                     compaction_pending_tasks,compaction_deferred_tasks,compaction_last_duration_ms,\
                     compaction_tasks_completed_total,compaction_task_failures_total,\
                     compaction_unmergeable_pairs,compaction_refused_tasks_pending,\
                     compaction_running,backpressure_active,compaction_working_set,\
                     read_shape_p99_ms_seed,read_shape_p99_ms_live,read_shape_p99_ms_single,read_shape_p99_ms_agg"
                );
            }
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(10));
                let (rss, anon, file) = rss_parts();
                let (dirty, anonymous) = anon_dirty_bytes();
                let stats = telemetry.stats();
                let sample = RssSample {
                    elapsed_s: started.elapsed().as_secs(),
                    rss,
                    anon,
                    file,
                    segments: stats.segments,
                    max_group: stats.max_segments_per_group,
                    active_queries: stats.active_queries,
                    query_inflight: stats.query_inflight_bytes,
                    compaction_inflight: stats.compaction_inflight_bytes,
                    compaction_working_set: stats.compaction_working_set_bytes,
                    flush_inflight: stats.flush_inflight_bytes,
                    frozen_memtable: stats.frozen_memtable_bytes,
                    memtable: stats.memtable_bytes,
                    interner: stats.interner_bytes,
                    wal_buffer: stats.wal_buffer_bytes,
                    catalog: stats.catalog_bytes,
                    tag_index: stats.tag_index_bytes,
                    blooms: stats.blooms_bytes,
                    known_series: stats.known_series_bytes,
                    anon_dirty: dirty,
                    anon_anonymous: anonymous,
                    compaction_pending_tasks: stats.compaction_pending_tasks,
                    compaction_deferred_tasks: stats.compaction_deferred_tasks,
                    compaction_last_duration_ms: stats.compaction_last_duration_ms,
                    compaction_tasks_completed_total: stats.compaction_tasks_completed_total,
                    compaction_task_failures_total: stats.compaction_task_failures_total,
                    compaction_unmergeable_pairs: stats.compaction_unmergeable_pairs,
                    compaction_refused_tasks_pending: stats.compaction_refused_tasks_pending,
                    compaction_running: stats.compaction_running,
                    backpressure_active: stats.compaction_backpressure_active,
                };
                if let Some(file) = csv.as_mut() {
                    let mut line = format!(
                        "{},{:.1},{:.1},{:.1},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                        sample.elapsed_s,
                        sample.rss as f64 / MIB as f64,
                        sample.anon as f64 / MIB as f64,
                        sample.file as f64 / MIB as f64,
                        sample.segments,
                        sample.max_group,
                        sample.active_queries,
                        sample.query_inflight,
                        sample.compaction_inflight,
                        sample.flush_inflight,
                        sample.frozen_memtable,
                        sample.memtable,
                        sample.interner,
                        sample.wal_buffer,
                        sample.catalog,
                        sample.tag_index,
                        sample.blooms,
                        sample.known_series,
                        sample.anon_dirty,
                        sample.anon_anonymous,
                        sample.compaction_pending_tasks,
                        sample.compaction_deferred_tasks,
                        sample.compaction_last_duration_ms,
                        sample.compaction_tasks_completed_total,
                        sample.compaction_task_failures_total,
                        sample.compaction_unmergeable_pairs,
                        sample.compaction_refused_tasks_pending,
                        u8::from(sample.compaction_running),
                        u8::from(sample.backpressure_active),
                        sample.compaction_working_set,
                    );
                    for shape in ReadShape::ALL {
                        let p99 = if read_shapes.contains(&shape) {
                            shape_p99_ms(&shape_metrics, shape)
                        } else {
                            -1.0
                        };
                        line.push_str(&format!(",{p99:.1}"));
                    }
                    let _ = writeln!(file, "{line}");
                    let _ = file.flush();
                }
                samples.lock().expect("rss samples lock").push(sample);
            }
            if let Some(file) = csv.as_mut() {
                let _ = file.flush();
            }
        })
    };

    let mut writer_joins = Vec::with_capacity(WRITERS);
    for writer in 0..WRITERS {
        let handle = handle.clone();
        let barrier = Arc::clone(&barrier);
        let write_sent = Arc::clone(&write_sent);
        let send_fail = Arc::clone(&send_fail);
        let live_frontier = Arc::clone(&live_frontier);
        let owned: Vec<String> = (writer..SERIES).step_by(WRITERS).map(tag_name).collect();
        writer_joins.push(std::thread::spawn(move || {
            let interval = Duration::from_micros(tick_interval_us(owned.len(), write_rate));
            let mut tick = 0_u64;
            let mut next = Instant::now();
            barrier.wait();
            while Instant::now() < end {
                let ts_ms = tick_timestamp_ms(write_base, tick, owned.len(), write_rate);
                live_frontier.fetch_max(ts_ms, Ordering::Relaxed);
                for tag in &owned {
                    let row = HistoryRow {
                        devid: "soakdev".into(),
                        hwid: "soakhw".into(),
                        tag: tag.clone(),
                        ts_ms,
                        value: SampleValue::Float(tick as f64),
                        deadband: None,
                        quality: None,
                    };
                    match handle.send(row) {
                        Ok(()) => {
                            write_sent.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(_) => {
                            send_fail.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                tick += 1;
                next += interval;
                let now = Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                } else {
                    next = now;
                }
            }
        }));
    }

    let mut reader_joins = Vec::with_capacity(READERS);
    for reader_index in 0..READERS {
        let reader = Arc::clone(&reader);
        let barrier = Arc::clone(&barrier);
        let rows_read = Arc::clone(&rows_read);
        let read_errors = Arc::clone(&read_errors);
        let read_shapes = Arc::clone(&read_shapes);
        let shape_metrics = Arc::clone(&shape_metrics);
        let live_frontier = Arc::clone(&live_frontier);
        let agg_db = agg_db.clone();
        reader_joins.push(std::thread::spawn(move || {
            let primary_seed = read_shapes.contains(&ReadShape::Seed);
            let probe_shapes: Vec<ReadShape> = read_shapes
                .iter()
                .copied()
                .filter(|shape| *shape != ReadShape::Seed)
                .collect();
            let mut series = reader_index;
            let mut query_index = 0_u64;
            let interval = Duration::from_millis(1_000 / (read_qps / READERS as u64).max(1));
            barrier.wait();
            while Instant::now() < end {
                let shape = shape_for_query(primary_seed, &probe_shapes, &read_shapes, query_index);
                let query_started = Instant::now();
                let result = match shape {
                    ReadShape::Seed => {
                        let q = HistoryQuery {
                            start_ms: seed_base,
                            end_ms: seed_base + SEED_POINTS as i64,
                            downsample: None,
                            limit: READ_ROWS_PER_QUERY,
                        };
                        reader
                            .select(&tag_name(series), "soakdev", &q)
                            .map(|points| points.len() as u64)
                    }
                    ReadShape::Live => {
                        let end_ms = live_frontier.load(Ordering::Relaxed);
                        let q = HistoryQuery {
                            start_ms: end_ms.saturating_sub(LIVE_WINDOW_MS),
                            end_ms,
                            downsample: None,
                            limit: READ_ROWS_PER_QUERY,
                        };
                        reader
                            .select(&tag_name(series), "soakdev", &q)
                            .map(|points| points.len() as u64)
                    }
                    ReadShape::Single => {
                        let q = HistoryQuery {
                            start_ms: seed_base,
                            end_ms: seed_base + SEED_POINTS as i64,
                            downsample: None,
                            limit: READ_ROWS_PER_QUERY,
                        };
                        let devid = format!(
                            "mdev{:02}",
                            (reader_index + query_index as usize) % MULTI_DEVIDS
                        );
                        reader
                            .select(&tag_name(series % MULTI_TAGS), &devid, &q)
                            .map(|points| points.len() as u64)
                    }
                    ReadShape::Agg => {
                        let plan = agg_db
                            .query()
                            .measurement(tag_name(series % MULTI_TAGS))
                            .range(
                                seed_base.saturating_mul(1_000_000),
                                (seed_base + SEED_POINTS as i64).saturating_mul(1_000_000),
                            )
                            .field("v_f64")
                            .aggregate(AggFn::Count)
                            .build()
                            .map_err(|error| error.to_string());
                        plan.and_then(|plan| {
                            agg_db
                                .execute(&plan)
                                .map(|batch| batch.num_rows() as u64)
                                .map_err(|error| error.to_string())
                        })
                    }
                };
                let elapsed = query_started.elapsed();
                match result {
                    Ok(rows) => {
                        rows_read.fetch_add(rows, Ordering::Relaxed);
                        shape_metrics[shape.index()].record(elapsed, rows);
                    }
                    Err(_) => {
                        read_errors.fetch_add(1, Ordering::Relaxed);
                        shape_metrics[shape.index()].record(elapsed, 0);
                    }
                }
                series = (series + 1) % SERIES;
                query_index += 1;
                std::thread::sleep(interval);
            }
        }));
    }

    barrier.wait();
    let remaining = end.saturating_duration_since(Instant::now());
    std::thread::sleep(remaining);
    for join in writer_joins {
        join.join().expect("writer join");
    }
    for join in reader_joins {
        join.join().expect("reader join");
    }
    let read_elapsed = started.elapsed();
    // Let the writer drain through its bounded channel.
    let drain_deadline = Instant::now() + Duration::from_secs(300);
    let expected = write_sent.load(Ordering::Relaxed);
    while engine.stats().written.load(Ordering::Relaxed) < expected {
        if engine.stats().errors.load(Ordering::Relaxed) > 0
            || engine.stats().dropped.load(Ordering::Relaxed) > 0
        {
            break;
        }
        assert!(Instant::now() < drain_deadline, "writer did not drain");
        std::thread::sleep(Duration::from_millis(50));
    }
    stop.store(true, Ordering::Relaxed);
    let _ = monitor.join();

    let elapsed = started.elapsed();
    let read_rows = rows_read.load(Ordering::Relaxed);
    let seed_selected = read_shapes.contains(&ReadShape::Seed);
    let seed_rows = shape_metrics[ReadShape::Seed.index()]
        .rows_returned
        .load(Ordering::Relaxed);
    let p99 = if seed_selected {
        shape_metrics[ReadShape::Seed.index()].p99()
    } else {
        ReadShape::ALL
            .iter()
            .filter(|shape| read_shapes.contains(*shape))
            .map(|shape| shape_metrics[shape.index()].p99())
            .max()
            .unwrap_or_default()
    };
    let stats = engine.stats();
    let written = stats.written.load(Ordering::Relaxed);
    let errors = stats.errors.load(Ordering::Relaxed);
    let dropped = stats.dropped.load(Ordering::Relaxed);
    let failures = send_fail.load(Ordering::Relaxed);
    let read_errors = read_errors.load(Ordering::Relaxed);
    let samples = rss_samples.lock().expect("rss samples lock").clone();
    let max_rss = samples.iter().map(|s| s.rss).max().unwrap_or(0);
    let max_group = samples.iter().map(|s| s.max_group).max().unwrap_or(0);
    // 「RSS 不持续增长」的可计算口径：只看一轮 compaction 结束（在途字节回到 0）之后的
    // 采样点，它们代表已释放掉的常驻水位。对它做最小二乘即得增长率（MiB/min）。
    let troughs = pass_troughs(&samples);
    let slope_mib_per_min = rss_slope_mib_per_min(&troughs);
    let trough_values: Vec<f64> = troughs.iter().map(|&(_, v)| v).collect();
    let rows_per_s = read_rows as f64 / read_elapsed.as_secs_f64().max(0.001);
    let seed_rows_per_s = seed_rows as f64 / read_elapsed.as_secs_f64().max(0.001);
    let trough_lo = trough_values.iter().copied().fold(f64::INFINITY, f64::min);
    let trough_hi = trough_values
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let trough_range = if trough_values.is_empty() {
        "n/a".to_string()
    } else {
        format!("{trough_lo:.1}..{trough_hi:.1} MiB")
    };
    let slope_text = match slope_mib_per_min {
        Some(s) => format!("{s:.2}MiB/min"),
        None => "unmeasured".to_string(),
    };
    // §1「查询并发」：同时执行的 SQL 扫描数必须由 `max_active_queries` 限制。
    // 观测到的 `active_queries` 峰值一旦超过配置值，说明准入闸门失效
    // （槽位在流被丢弃/panic 时没有归还），高并发读会把内存上限冲穿。
    // 标定：历史上全部 profile A 运行的峰值恰好 = 8 = 配置值，从未越线。
    let max_active_queries_observed = samples.iter().map(|s| s.active_queries).max().unwrap_or(0);
    assert!(
        max_active_queries_observed <= MAX_ACTIVE_QUERIES as u64,
        "同时执行的扫描数 {} 超过配置的 max_active_queries {} —— 准入闸门失效",
        max_active_queries_observed,
        MAX_ACTIVE_QUERIES
    );
    let max_deferred = samples
        .iter()
        .map(|s| s.compaction_deferred_tasks)
        .max()
        .unwrap_or(0);
    let compaction_failures = samples
        .iter()
        .map(|s| s.compaction_task_failures_total)
        .max();
    let max_unmergeable_pairs = samples
        .iter()
        .map(|s| s.compaction_unmergeable_pairs)
        .max()
        .unwrap_or(0);
    let max_refused_pending = samples
        .iter()
        .map(|s| s.compaction_refused_tasks_pending)
        .max()
        .unwrap_or(0);
    let write_rows_per_s = written as f64 / elapsed.as_secs_f64().max(0.001);
    let drift_mib_per_hour = generation_drift_mib_per_hour(&troughs);
    let drift_text = match drift_mib_per_hour {
        Some(d) => format!("{d:.1}MiB/h"),
        None => "unmeasured".to_string(),
    };
    for shape in ReadShape::ALL {
        if !read_shapes.contains(&shape) {
            continue;
        }
        let metrics = &shape_metrics[shape.index()];
        let queries = metrics.queries.load(Ordering::Relaxed);
        let returned = metrics.rows_returned.load(Ordering::Relaxed);
        let rows_per_query = if queries == 0 {
            0.0
        } else {
            returned as f64 / queries as f64
        };
        println!(
            "read-shape {} queries={queries} p50={:.1}ms p99={:.1}ms returned={returned} \
             rows/query={rows_per_query:.1} scan/returned=NOT_ASSESSED \
             (query_inflight_bytes is a global gauge; per-execution metrics are required)",
            shape.as_str(),
            metrics.p50().as_secs_f64() * 1_000.0,
            metrics.p99().as_secs_f64() * 1_000.0,
        );
    }
    println!(
        "profile-a result: elapsed={:.1}s written={written} sent={expected} errors={errors} \
         dropped={dropped} send_fail={failures} read_rows={read_rows} rows/s={rows_per_s:.0} \
         seed_rows={seed_rows} seed_rows/s={seed_rows_per_s:.0} \
         write_rows/s={write_rows_per_s:.0} p99={}ms read_errors={read_errors} max_rss={:.1}MiB max_group={max_group} \
         compaction_failures={compaction_failures:?} unmergeable_pairs_max={max_unmergeable_pairs} \
         refused_pending_max={max_refused_pending} max_deferred={max_deferred} \
         max_active_queries={max_active_queries_observed}/{MAX_ACTIVE_QUERIES} \
         rss_trough_slope={slope_text} rss_gen_drift={drift_text} trough_n={} trough_range={trough_range} \
         ts_span_s={:.1}",
        elapsed.as_secs_f64(),
        p99.as_millis(),
        max_rss as f64 / MIB as f64,
        trough_values.len(),
        (live_frontier.load(Ordering::Relaxed) - write_base) as f64 / 1000.0,
    );

    assert_eq!(errors, 0, "history writer errors");
    assert_eq!(dropped, 0, "history channel drops");
    assert_eq!(failures, 0, "HistoryHandle send failures");
    assert_eq!(read_errors, 0, "reader errors");
    assert_eq!(written, expected, "writer drain mismatch");
    // §1「compaction debt 有界」。失败的任务**不会**收敛段数，也不会让
    // `errors`/`dropped`/`send_fail` 变红——写入照样成功、查询照样返回，
    // 只是 `max_segments_per_group` 从此不再下降。这是唯一一个
    // 「引擎静默停止合并」的观测点，必须断言。
    // 标定：24 份历史 profile A CSV 里该计数**始终为 0**，所以这条断言
    // 对既有通过结论零风险；它挡的是未来把 `compaction_max_input_bytes`
    // 调低到 executor 会拒绝的量级时出现的整批 `InputTooLarge`
    // （见计划 §7 的单位不一致条目）。
    assert_eq!(
        compaction_failures.unwrap_or(0),
        0,
        "compaction 任务失败：段数从此不会收敛（pending/deferred 见 CSV）"
    );
    // §1「写 ≥99k/s」。必须拿**配置的目标速率**当分母来判，而不是只看
    // `written == expected`：`expected` 取的是 `write_sent`（装置**成功塞进**
    // channel 的行数），而装置是按 `write_rate` 定速 sleep 自己 paced 的，
    // 引擎再慢它也照样能塞——于是 `written == expected` 在引擎严重跟不上时
    // 仍然成立，这条断言实际上**只保证守恒，不保证吞吐**。
    //
    // 分母用 `elapsed`（含 drain 结束）而不是 `secs`：drain 时间算进去，
    // 引擎追不上就会被记成吞吐不足，是**偏保守**的口径。
    // 对照标定（同公式，已通过的两次运行）：
    //   c8  2h  575,376,065 / 7,204.2s = 79,866.8 rows/s = 目标的 99.83%
    //   3A 30m  143,884,129 / 1,805.8s = 79,678.9 rows/s = 目标的 99.60%
    // 取 99% 与 §1 的「写 ≥99k/s」（=100k 目标的 99%）一致，
    // 对 80k/s 档留出的余量约 0.6 个百分点。
    // Short smoke runs are dominated by the writer ramp-up and by the fixed
    // 60-100s seed/read setup, so their window-average cannot meet the 99%
    // steady-state gate. Keep the production/full gate strict; allow only the
    // explicitly opted-in smoke mode to print the number without asserting it.
    if std::env::var("RSIOT_CHRONIX_SOAK_ALLOW_SHORT").as_deref() == Ok("1") {
        eprintln!(
            "WARN: RSIOT_CHRONIX_SOAK_ALLOW_SHORT=1: skipping steady-state write threshold \
             (elapsed={:.1}s, window-average={write_rows_per_s:.0}/s)",
            elapsed.as_secs_f64()
        );
    } else {
        assert!(
            write_rows_per_s >= write_rate as f64 * 0.99,
            "write rows/s {write_rows_per_s:.0} < 99% of the configured target {write_rate} \
             (errors={errors} dropped={dropped} send_fail={failures})",
        );
    }
    if seed_selected {
        assert!(
            seed_rows_per_s >= 200_000.0,
            "seed read rows/s {seed_rows_per_s:.0} < 200000 (total {rows_per_s:.0})"
        );
    } else {
        eprintln!("WARN: seed shape not selected; 200k seed rows/s gate NOT_ASSESSED");
    }
    assert!(
        p99 < Duration::from_millis(500),
        "p99 {}ms >= 500ms",
        p99.as_millis()
    );
    assert!(
        max_rss <= 6 * 1024 * MIB,
        "max RSS {:.1} MiB > 6 GiB",
        max_rss as f64 / MIB as f64
    );
    assert!(
        max_group <= MAX_SEGMENTS_PER_GROUP,
        "max_segments_per_group {max_group} > {MAX_SEGMENTS_PER_GROUP}"
    );
    // §1「2h 混跑：RSS 无持续单调增长」。
    //
    // 口径 = 跨 shard 代际的**最低常驻水位**漂移（MiB/h），见
    // `generation_floors` 的注释。不用全程 RSS 斜率：shard 填充本身就是一条
    // 上升斜坡，rollover 才打回，所以短跑必然测出大斜率——实测同一负载
    // 30min 档 18.58 / 22.26 MiB/min，2h 档只有 3.70 / 2.91 MiB/min，
    // 差 6 倍，纯由窗口长短造成。用全程斜率做门禁会把健康运行判成泄漏
    // （100k/s 斜坡更陡，误判几乎是必然）。
    //
    // 阈值 400 MiB/h 的依据（由已通过的 2h 运行标定，非拍脑袋）：
    //   c8  2h 实测代际漂移  +64.3 MiB/h（谷值 +3.70 MiB/min）
    //   c16 2h 实测代际漂移 +170.5 MiB/h（谷值 +2.91 MiB/min）
    //   100k/s 比 80k/s 的填充快 25% ⇒ 合法上界外推 ≈ 213 MiB/h
    //   400 MiB/h = 合法上界的 ~1.9 倍余量；持续 2h 即 +800 MiB，
    //   再持续 6h 就吃掉 6 GiB 预算与 ~1 GiB 平台之间全部余量。
    //
    // **只在 ≥2h 的运行上断言**：§1 就是把这条判据挂在 2h 行（30min 行只要求
    // 「有稳定平台 + 峰值 ≤ 6 GiB」）。30min 窗口在数学上无法区分填充与泄漏
    // ——见上面的 6 倍窗口效应——所以短跑只**打印** `rss_gen_drift`，
    // 并在结果行标 NOT_ASSESSED，避免「30min 绿」被当成「增长门禁过」。
    //
    // 判据用**运行时长**而不是「最后一个谷值的时间戳」：后者在 2h 运行里
    // 只到 119min（预热 300s + pass 边界采样），按 120min 卡会把
    // 我们唯一两条已标定通过的 2h 运行一起判成未测。
    // 也**不能**只按「切得出 >=2 代」判定：30min 运行里 >300 MiB 的回落
    // 来自 compaction 大批回收而非 shard rollover（`shard_duration` = 1h），
    // 会被误认成代际边界，把初始陡段归一化后读出 +464 MiB/h 的假泄漏。
    // 只有窗口跨过一次真实 rollover（>= 2 个 `shard_duration`）才量得准。
    // 已用 3A 实证：那次运行 02:19:26→02:49:36，`shard_duration` = 1h
    // （`src/history/chronix.rs:154` 固定 3600s，按整点对齐）**没有跨过任何
    // shard 边界**，但谷值序列里仍出现 307 / 531 MiB 的回落
    // （t=20.9 / 26.8min）——那是 compaction 大批回收，会被误切成「代际」。
    const GROWTH_ASSESS_MINUTES: f64 = 120.0;
    let assessed_window = elapsed.as_secs_f64() / 60.0 >= GROWTH_ASSESS_MINUTES;
    if assessed_window {
        let drift = drift_mib_per_hour.expect(
            "RSS 增长门禁无法判定：跑满 2h 却凑不出 2 个 shard 代际的谷值，\
             说明 rollover/pass 结束点采集异常，需要单独排查而不是放行",
        );
        assert!(
            drift <= 400.0,
            "RSS 跨代际持续增长 {drift:.1} MiB/h > 400 MiB/h（合法标定上界 ~213，\
             谷值范围 {}，全程斜率 {slope_log}），疑似泄漏",
            trough_range,
            slope_log = match slope_mib_per_min {
                Some(v) => format!("{v:.2}"),
                None => "unmeasured".to_string(),
            }
        );
    } else {
        println!(
            "NOTE: rss_growth=NOT_ASSESSED —— 运行窗口 {window:.0}min < {GROWTH_ASSESS_MINUTES:.0}min，             不足以区分 shard 填充斜坡与泄漏；本次只验证 §1 30min 行的平台/峰值，             「无持续单调增长」需由 2h 运行判定（实测代际漂移 {drift_text}）",
            window = troughs.last().map_or(0.0, |p| p.0),
        );
    }

    engine.close().expect("close");
    println!("profile-a data={dir} csv={csv_path}");
}

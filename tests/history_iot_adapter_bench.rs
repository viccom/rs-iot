//! 物联网形态的 rs-iot 历史适配层压测（手动，默认 ignored）。
//!
//! 形状：100 台设备 × 1000 点位 = 100,000 series；每设备每 2 秒一次采样，
//! 合计约 50,000 行/秒。走真实 `fan_out -> HistoryHandle -> Chronix writer`
//! 与 `HistoryReader`，用于区分「Chronix 引擎原始能力」和「rs-iot 适配层 +
//! 真实查询接口」。
//!
//! 三个相位：
//! 1. 纯写 300 秒（可用 `RSIOT_IOT_BENCH_WRITE_SECS` 覆盖）；
//! 2. 纯查 60 秒，目标 200 QPS、50 并发、1 小时窗口；
//! 3. 混合 60 秒，50,000 行/秒写入 + 200 QPS 查询。
//!
//! 运行（结果目录由环境变量指定，测试结束默认保留）：
//! ```text
//! RSIOT_IOT_BENCH_DIR=/path/to/data \
//! RSIOT_IOT_BENCH_RESULT=/path/to/result.json \
//! cargo test --release -j 2 --features history \
//!   --test history_iot_adapter_bench -- --ignored --nocapture
//! ```
//! 默认保留结果目录；删目录需 `RSIOT_IOT_BENCH_KEEP=0`，清理已有非空目录需
//! 显式设置 `RSIOT_IOT_BENCH_CLEAN=1`。

#![cfg(feature = "history")]

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rs_iot::config::HistoryConfig;
use rs_iot::history::chronix::ChronixEngine;
use rs_iot::history::{fan_out, HistoryQuery, HistoryReader};
use rs_iot::types::{tag_key, Hwid, Sample, SampleValue, TagProps};

const DEVICES: usize = 100;
const TAGS_PER_DEVICE: usize = 1_000;
const SERIES: usize = DEVICES * TAGS_PER_DEVICE;
const WRITERS: usize = 50;
const DEVICES_PER_WRITER: usize = DEVICES / WRITERS;
const WRITE_RATE: u64 = 50_000;
const DEFAULT_WRITE_SECS: u64 = 300;
const READ_QPS: u64 = 200;
const READ_CONCURRENCY: usize = 50;
const DEFAULT_READ_SECS: u64 = 60;
const DEFAULT_MIXED_SECS: u64 = 60;
const QUERY_LIMIT: usize = 10_000;
const QUERY_WINDOW_MS: i64 = 3_600_000;
const QUERY_WINDOW_PRE_ROLL_MS: i64 = 1_800_000;
const QUERY_WINDOW_TAIL_MARGIN_MS: i64 = 60_000;
const HWID: &str = "iot-bench-hwid";

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}

fn keep_benchmark_dir(env_value: Option<&str>) -> bool {
    env_value != Some("0")
}

fn prepare_benchmark_dir(dir: &std::path::Path, allow_clean: bool) -> Result<(), String> {
    if dir.exists() {
        if !dir.is_dir() {
            return Err(format!(
                "benchmark path {} exists but is not a directory",
                dir.display()
            ));
        }
        let has_entries = fs::read_dir(dir)
            .map_err(|error| format!("read benchmark dir {}: {error}", dir.display()))?
            .next()
            .is_some();
        if has_entries {
            if !allow_clean {
                return Err(format!(
                    "refusing to remove non-empty benchmark dir {}; set RSIOT_IOT_BENCH_CLEAN=1 to allow",
                    dir.display()
                ));
            }
            fs::remove_dir_all(dir)
                .map_err(|error| format!("clean benchmark dir {}: {error}", dir.display()))?;
        }
    }
    fs::create_dir_all(dir)
        .map_err(|error| format!("create benchmark dir {}: {error}", dir.display()))
}

fn query_window_ms(data_start_ms: i64, data_end_ms: i64) -> (i64, i64) {
    let start_ms = data_start_ms - QUERY_WINDOW_PRE_ROLL_MS;
    let end_ms = (start_ms + QUERY_WINDOW_MS).max(data_end_ms + QUERY_WINDOW_TAIL_MARGIN_MS);
    (start_ms, end_ms)
}

fn dev_name(index: usize) -> String {
    format!("dev{index}")
}

fn tag_name(index: usize) -> String {
    format!("metric{index:04}")
}

fn rss_mb() -> f64 {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return 0.0;
    };
    status
        .lines()
        .find_map(|line| {
            let rest = line.strip_prefix("VmRSS:")?;
            let kb = rest.split_whitespace().next()?.parse::<f64>().ok()?;
            Some(kb / 1024.0)
        })
        .unwrap_or(0.0)
}

fn dir_size(path: &std::path::Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => dir_size(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}

fn percentile(mut values: Vec<u64>, p: usize) -> u64 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    let index = (values.len() * p / 100).min(values.len() - 1);
    values[index]
}

#[derive(Default, Clone)]
struct HistorySnapshot {
    written: u64,
    sent: u64,
    dropped: u64,
    errors: u64,
    ts_rejected: u64,
    len_rejected: u64,
    skipped: u64,
    deadbanded: u64,
    lane_mismatch: u64,
    nonfinite_skipped: u64,
    dup_ts_skipped: u64,
    stale_ts_dropped: u64,
}

fn snapshot(engine: &ChronixEngine) -> HistorySnapshot {
    let stats = engine.stats();
    HistorySnapshot {
        written: stats.written.load(Ordering::Relaxed),
        sent: stats.sent.load(Ordering::Relaxed),
        dropped: stats.dropped.load(Ordering::Relaxed),
        errors: stats.errors.load(Ordering::Relaxed),
        ts_rejected: stats.ts_rejected.load(Ordering::Relaxed),
        len_rejected: stats.len_rejected.load(Ordering::Relaxed),
        skipped: stats.skipped.load(Ordering::Relaxed),
        deadbanded: stats.deadbanded.load(Ordering::Relaxed),
        lane_mismatch: stats.lane_mismatch.load(Ordering::Relaxed),
        nonfinite_skipped: stats.nonfinite_skipped.load(Ordering::Relaxed),
        dup_ts_skipped: stats.dup_ts_skipped.load(Ordering::Relaxed),
        stale_ts_dropped: stats.stale_ts_dropped.load(Ordering::Relaxed),
    }
}

struct RssSampler {
    stop: Arc<AtomicBool>,
    peak_mb: Arc<AtomicU64>,
    join: std::thread::JoinHandle<()>,
}

impl RssSampler {
    fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let peak_mb = Arc::new(AtomicU64::new(0));
        let stop2 = Arc::clone(&stop);
        let peak2 = Arc::clone(&peak_mb);
        let join = std::thread::spawn(move || {
            while !stop2.load(Ordering::Relaxed) {
                let mb = (rss_mb() * 10.0) as u64;
                peak2.fetch_max(mb, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(500));
            }
        });
        Self {
            stop,
            peak_mb,
            join,
        }
    }

    fn finish(self) -> f64 {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.join.join();
        self.peak_mb.load(Ordering::Relaxed) as f64 / 10.0
    }
}

fn build_effective() -> HashMap<String, TagProps> {
    let mut effective = HashMap::with_capacity(SERIES);
    for device in 0..DEVICES {
        let devid = dev_name(device);
        for tag in 0..TAGS_PER_DEVICE {
            effective.insert(
                tag_key(&devid, &tag_name(tag)),
                TagProps {
                    history: true,
                    ..TagProps::default()
                },
            );
        }
    }
    effective
}

fn build_samples(hwid: &Hwid) -> Vec<Vec<Sample>> {
    let mut out = Vec::with_capacity(WRITERS);
    for writer in 0..WRITERS {
        let mut owned = Vec::with_capacity(DEVICES_PER_WRITER);
        for offset in 0..DEVICES_PER_WRITER {
            let device = writer + offset * WRITERS;
            let mut values = BTreeMap::new();
            for tag in 0..TAGS_PER_DEVICE {
                values.insert(
                    tag_name(tag),
                    SampleValue::Float((device * TAGS_PER_DEVICE + tag) as f64),
                );
            }
            owned.push(Sample {
                hwid: hwid.clone(),
                devid: dev_name(device),
                values,
                timestamp: 0,
                quality: BTreeMap::new(),
            });
        }
        out.push(owned);
    }
    out
}

fn wait_for_written(engine: &ChronixEngine, target: u64, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if engine.stats().written.load(Ordering::Relaxed) >= target {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct WriteResult {
    elapsed_s: f64,
    expected: u64,
    before: HistorySnapshot,
    after: HistorySnapshot,
    drained: bool,
}

fn run_write_phase(
    engine: &ChronixEngine,
    effective: &Arc<HashMap<String, TagProps>>,
    samples: &Arc<Vec<Vec<Sample>>>,
    base_sec: i64,
    seconds: u64,
    csv: Option<&std::path::Path>,
) -> WriteResult {
    let handle = engine.handle().expect("writer handle");
    let before = snapshot(engine);
    let barrier = Arc::new(Barrier::new(WRITERS + 1));
    let start = Instant::now();
    let end = start + Duration::from_secs(seconds);
    let mut joins = Vec::with_capacity(WRITERS);
    for writer in 0..WRITERS {
        let handle = handle.clone();
        let effective = Arc::clone(effective);
        let samples = Arc::clone(samples);
        let barrier = Arc::clone(&barrier);
        joins.push(std::thread::spawn(move || {
            let mut owned = samples[writer].clone();
            let mut next = Instant::now();
            let mut tick = 0u64;
            barrier.wait();
            while Instant::now() < end {
                let sample = &mut owned[tick as usize % DEVICES_PER_WRITER];
                sample.timestamp = base_sec + tick as i64;
                fan_out(std::slice::from_ref(sample), &effective, &handle);
                tick += 1;
                next += Duration::from_secs(1);
                let now = Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                } else {
                    next = now;
                }
            }
        }));
    }
    barrier.wait();
    let mut csv_file = csv.map(|path| {
        OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(path)
            .expect("open write csv")
    });
    if let Some(file) = csv_file.as_mut() {
        writeln!(file, "t_s,written,dropped,errors,rss_mb").expect("write csv header");
    }
    while Instant::now() < end {
        std::thread::sleep(Duration::from_secs(1));
        let cur = snapshot(engine);
        if let Some(file) = csv_file.as_mut() {
            writeln!(
                file,
                "{:.1},{},{},{},{:.1}",
                start.elapsed().as_secs_f64(),
                cur.written,
                cur.dropped.saturating_sub(before.dropped),
                cur.errors.saturating_sub(before.errors),
                rss_mb()
            )
            .expect("write csv row");
        }
    }
    for join in joins {
        join.join().expect("writer thread");
    }
    let elapsed_s = start.elapsed().as_secs_f64();
    let expected = WRITE_RATE * seconds;
    let drained = wait_for_written(engine, before.written + expected, Duration::from_secs(60));
    let after = snapshot(engine);
    WriteResult {
        elapsed_s,
        expected,
        before,
        after,
        drained,
    }
}

struct ReadResult {
    queries: u64,
    errors: u64,
    rows: u64,
    elapsed_s: f64,
    p50_us: u64,
    p95_us: u64,
    p99_us: u64,
    p999_us: u64,
    max_us: u64,
    first_error: Option<String>,
}

type PhaseWriterDeps<'a> = (
    &'a ChronixEngine,
    &'a Arc<HashMap<String, TagProps>>,
    &'a Arc<Vec<Vec<Sample>>>,
    i64,
);

fn run_read_phase(
    reader: Arc<dyn HistoryReader>,
    start_ms: i64,
    end_ms: i64,
    seconds: u64,
    writers: Option<PhaseWriterDeps<'_>>,
) -> ReadResult {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let barrier = Arc::new(Barrier::new(
        READ_CONCURRENCY + 1 + if writers.is_some() { WRITERS } else { 0 },
    ));
    let queries = Arc::new(AtomicU64::new(0));
    let errors = Arc::new(AtomicU64::new(0));
    let rows = Arc::new(AtomicU64::new(0));
    let first_error = Arc::new(std::sync::Mutex::new(None::<String>));
    let mut read_joins = Vec::with_capacity(READ_CONCURRENCY);
    for id in 0..READ_CONCURRENCY {
        let reader = Arc::clone(&reader);
        let queries = Arc::clone(&queries);
        let errors = Arc::clone(&errors);
        let rows = Arc::clone(&rows);
        let first_error = Arc::clone(&first_error);
        let barrier = Arc::clone(&barrier);
        read_joins.push(std::thread::spawn(move || {
            let mut latencies = Vec::new();
            let mut series = id;
            let interval = Duration::from_secs_f64(
                seconds as f64 / ((READ_QPS * seconds / READ_CONCURRENCY as u64).max(1) as f64),
            );
            let mut next = Instant::now();
            barrier.wait();
            while Instant::now() < deadline {
                let device = series % DEVICES;
                let tag = (series / DEVICES) % TAGS_PER_DEVICE;
                let q = HistoryQuery {
                    start_ms,
                    end_ms,
                    downsample: None,
                    limit: QUERY_LIMIT,
                };
                let began = Instant::now();
                match reader.select(&tag_name(tag), &dev_name(device), &q) {
                    Ok(points) => {
                        rows.fetch_add(points.len() as u64, Ordering::Relaxed);
                    }
                    Err(error) => {
                        errors.fetch_add(1, Ordering::Relaxed);
                        let mut slot = first_error.lock().expect("first error lock");
                        if slot.is_none() {
                            *slot = Some(error);
                        }
                    }
                }
                latencies.push(began.elapsed().as_micros().min(u64::MAX as u128) as u64);
                queries.fetch_add(1, Ordering::Relaxed);
                series = series.wrapping_add(READ_CONCURRENCY) % SERIES;
                next += interval;
                let now = Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                } else {
                    next = now;
                }
            }
            latencies
        }));
    }

    let write_joins = if let Some((engine, effective, samples, base_sec)) = writers {
        let handle = engine.handle().expect("mixed writer handle");
        let stop = Arc::new(AtomicBool::new(false));
        let barrier = Arc::clone(&barrier);
        let mut joins = Vec::with_capacity(WRITERS);
        for writer in 0..WRITERS {
            let handle = handle.clone();
            let effective = Arc::clone(effective);
            let samples = Arc::clone(samples);
            let stop = Arc::clone(&stop);
            let barrier = Arc::clone(&barrier);
            joins.push(std::thread::spawn(move || {
                let mut owned = samples[writer].clone();
                barrier.wait();
                let mut tick = 0u64;
                let mut next = Instant::now();
                while !stop.load(Ordering::Relaxed) {
                    let sample = &mut owned[tick as usize % DEVICES_PER_WRITER];
                    sample.timestamp = base_sec + tick as i64;
                    fan_out(std::slice::from_ref(sample), &effective, &handle);
                    tick += 1;
                    next += Duration::from_secs(1);
                    let now = Instant::now();
                    if next > now {
                        std::thread::sleep(next - now);
                    } else {
                        next = now;
                    }
                }
            }));
        }
        Some((stop, joins))
    } else {
        None
    };

    barrier.wait();
    let started = Instant::now();
    let mut latencies = Vec::new();
    for join in read_joins {
        latencies.extend(join.join().expect("reader thread"));
    }
    let elapsed_s = started.elapsed().as_secs_f64();
    if let Some((stop, joins)) = write_joins {
        stop.store(true, Ordering::Relaxed);
        for join in joins {
            join.join().expect("mixed writer thread");
        }
    }
    let first_error_text = first_error.lock().expect("first error lock").clone();
    ReadResult {
        queries: queries.load(Ordering::Relaxed),
        errors: errors.load(Ordering::Relaxed),
        rows: rows.load(Ordering::Relaxed),
        elapsed_s,
        p50_us: percentile(latencies.clone(), 50),
        p95_us: percentile(latencies.clone(), 95),
        p99_us: percentile(latencies.clone(), 99),
        p999_us: percentile(latencies.clone(), 999),
        max_us: latencies.into_iter().max().unwrap_or(0),
        first_error: first_error_text,
    }
}

#[test]
#[ignore = "manual IoT 100 devices x 1000 tags adapter benchmark; run with --ignored"]
fn history_iot_adapter_100dev_1000pts() {
    let write_secs = env_u64("RSIOT_IOT_BENCH_WRITE_SECS", DEFAULT_WRITE_SECS);
    let read_secs = env_u64("RSIOT_IOT_BENCH_READ_SECS", DEFAULT_READ_SECS);
    let mixed_secs = env_u64("RSIOT_IOT_BENCH_MIXED_SECS", DEFAULT_MIXED_SECS);
    let dir = std::env::var("RSIOT_IOT_BENCH_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::env::temp_dir().join(format!(
                "rsiot-iot-adapter-{}-{}",
                std::process::id(),
                now_secs()
            ))
        });
    let keep = keep_benchmark_dir(std::env::var("RSIOT_IOT_BENCH_KEEP").ok().as_deref());
    let allow_clean = std::env::var("RSIOT_IOT_BENCH_CLEAN").ok().as_deref() == Some("1");
    prepare_benchmark_dir(&dir, allow_clean).expect("prepare benchmark data dir");

    let cfg = HistoryConfig {
        enabled: true,
        data_dir: dir.to_string_lossy().into_owned(),
        memory_limit_mb: 4_096,
        row_group_size: 4_096,
        flush_threshold_percent: 25,
        flush_concurrency: 8,
        compaction_concurrency: 4,
        maintenance_interval_secs: 5,
        max_unflushed_age_secs: 60,
        writer_threads: 8,
        batch_max_rows: 8_192,
        channel_capacity: 1_048_576,
        query_parallelism: 2,
        max_active_queries: 8,
        wal_group_commit_delay_ms: 5,
        ..HistoryConfig::default()
    };
    let mut engine = ChronixEngine::open(&cfg).expect("open Chronix");
    let hwid = Hwid::new(HWID);
    let effective = Arc::new(build_effective());
    let samples = Arc::new(build_samples(&hwid));

    let rss = RssSampler::start();
    let phase_start = Instant::now();
    let base_sec = now_secs();
    let write_csv = std::env::var("RSIOT_IOT_BENCH_WRITE_CSV")
        .ok()
        .map(std::path::PathBuf::from);
    let write = run_write_phase(
        &engine,
        &effective,
        &samples,
        base_sec,
        write_secs,
        write_csv.as_deref(),
    );
    let write_elapsed_total = phase_start.elapsed().as_secs_f64();

    let reader = engine.reader(HWID);
    let data_start_ms = base_sec * 1_000;
    let data_end_ms =
        (base_sec + write_secs as i64 + mixed_secs as i64 + read_secs as i64 + 5) * 1_000;
    let (window_start_ms, window_end_ms) = query_window_ms(data_start_ms, data_end_ms);
    assert!(window_end_ms > data_end_ms, "query window must cover data");

    let read = run_read_phase(
        Arc::clone(&reader),
        window_start_ms,
        window_end_ms,
        read_secs,
        None,
    );
    let mixed_base_sec = now_secs();
    let mixed_before = snapshot(&engine);
    let mixed = run_read_phase(
        Arc::clone(&reader),
        window_start_ms,
        window_end_ms,
        mixed_secs,
        Some((&engine, &effective, &samples, mixed_base_sec)),
    );
    let mixed_expected = WRITE_RATE * mixed_secs;
    let mixed_drained = wait_for_written(
        &engine,
        mixed_before.written + mixed_expected,
        Duration::from_secs(60),
    );
    let mixed_after = snapshot(&engine);
    let rss_peak_mb = rss.finish();

    let close_started = Instant::now();
    drop(reader);
    engine.close().expect("close Chronix");
    let close_elapsed_s = close_started.elapsed().as_secs_f64();
    let final_snapshot = snapshot(&engine);
    let data_bytes = dir_size(&dir);

    let result = serde_json::json!({
        "scenario": "rs-iot history adapter, 100 devices x 1000 tags",
        "series": SERIES,
        "devices": DEVICES,
        "tags_per_device": TAGS_PER_DEVICE,
        "base_sec": base_sec,
        "mixed_base_sec": mixed_base_sec,
        "read_window": {
            "start": window_start_ms / 1_000,
            "end": window_end_ms / 1_000
        },
        "write": {
            "seconds": write_secs,
            "expected_rows": write.expected,
            "accepted_rows": write.after.written.saturating_sub(write.before.written),
            "sent": write.after.sent.saturating_sub(write.before.sent),
            "dropped": write.after.dropped.saturating_sub(write.before.dropped),
            "errors": write.after.errors.saturating_sub(write.before.errors),
            "ts_rejected": write.after.ts_rejected.saturating_sub(write.before.ts_rejected),
            "len_rejected": write.after.len_rejected.saturating_sub(write.before.len_rejected),
            "elapsed_s": write.elapsed_s,
            "total_elapsed_s": write_elapsed_total,
            "rows_per_s": write.after.written.saturating_sub(write.before.written) as f64 / write.elapsed_s.max(0.001),
            "drained": write.drained
        },
        "read": {
            "seconds": read_secs,
            "queries": read.queries,
            "qps": read.queries as f64 / read.elapsed_s.max(0.001),
            "rows": read.rows,
            "errors": read.errors,
            "p50_ms": read.p50_us as f64 / 1000.0,
            "p95_ms": read.p95_us as f64 / 1000.0,
            "p99_ms": read.p99_us as f64 / 1000.0,
            "p999_ms": read.p999_us as f64 / 1000.0,
            "max_ms": read.max_us as f64 / 1000.0,
            "first_error": read.first_error
        },
        "mixed": {
            "seconds": mixed_secs,
            "queries": mixed.queries,
            "qps": mixed.queries as f64 / mixed.elapsed_s.max(0.001),
            "query_errors": mixed.errors,
            "read_rows": mixed.rows,
            "p50_ms": mixed.p50_us as f64 / 1000.0,
            "p95_ms": mixed.p95_us as f64 / 1000.0,
            "p99_ms": mixed.p99_us as f64 / 1000.0,
            "p999_ms": mixed.p999_us as f64 / 1000.0,
            "max_ms": mixed.max_us as f64 / 1000.0,
            "write_expected_rows": mixed_expected,
            "write_accepted_rows": mixed_after.written.saturating_sub(mixed_before.written),
            "write_rows_per_s": mixed_after.written.saturating_sub(mixed_before.written) as f64 / mixed.elapsed_s.max(0.001),
            "write_errors": mixed_after.errors.saturating_sub(mixed_before.errors),
            "write_dropped": mixed_after.dropped.saturating_sub(mixed_before.dropped),
            "write_drained": mixed_drained
        },
        "final_stats": {
            "written": final_snapshot.written,
            "sent": final_snapshot.sent,
            "dropped": final_snapshot.dropped,
            "errors": final_snapshot.errors,
            "ts_rejected": final_snapshot.ts_rejected,
            "len_rejected": final_snapshot.len_rejected,
            "skipped": final_snapshot.skipped,
            "deadbanded": final_snapshot.deadbanded,
            "lane_mismatch": final_snapshot.lane_mismatch,
            "nonfinite_skipped": final_snapshot.nonfinite_skipped,
            "dup_ts_skipped": final_snapshot.dup_ts_skipped,
            "stale_ts_dropped": final_snapshot.stale_ts_dropped
        },
        "rss_peak_mb": rss_peak_mb,
        "close_elapsed_s": close_elapsed_s,
        "data_bytes": data_bytes,
        "data_dir": dir.to_string_lossy()
    });
    let text = serde_json::to_string_pretty(&result).expect("serialize result");
    println!("BENCH_RESULT\n{text}");
    if let Ok(path) = std::env::var("RSIOT_IOT_BENCH_RESULT") {
        fs::write(path, text).expect("write result json");
    }
    if !keep {
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn unique_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "rsiot-iot-bench-test-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn benchmark_dir_refuses_to_wipe_non_empty_without_explicit_clean() {
        let dir = unique_dir("refuse-clean");
        fs::create_dir_all(&dir).expect("create test dir");
        let marker = dir.join("keep.txt");
        fs::write(&marker, "keep").expect("write marker");

        let error = prepare_benchmark_dir(&dir, false).expect_err("must refuse cleanup");

        assert!(
            marker.exists(),
            "existing data must be preserved on refusal"
        );
        assert!(error.contains("RSIOT_IOT_BENCH_CLEAN=1"), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn benchmark_dir_removes_non_empty_when_clean_is_explicit() {
        let dir = unique_dir("allow-clean");
        fs::create_dir_all(&dir).expect("create test dir");
        let marker = dir.join("old.txt");
        fs::write(&marker, "old").expect("write marker");

        prepare_benchmark_dir(&dir, true).expect("explicit clean should succeed");

        assert!(dir.is_dir(), "clean must recreate the directory");
        assert!(!marker.exists(), "explicit clean must remove old files");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn benchmark_dir_accepts_a_new_path() {
        let dir = unique_dir("new");

        prepare_benchmark_dir(&dir, false).expect("new path should be accepted");

        assert!(dir.is_dir());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn benchmark_keep_defaults_to_true() {
        assert!(keep_benchmark_dir(None));
    }

    #[test]
    fn benchmark_keep_only_deletes_on_explicit_zero() {
        assert!(!keep_benchmark_dir(Some("0")));
    }

    #[test]
    fn query_window_keeps_one_hour_for_default_phases() {
        let (start_ms, end_ms) = query_window_ms(1_000_000, 1_425_000);

        assert_eq!((start_ms, end_ms), (-800_000, 2_800_000));
    }

    #[test]
    fn query_window_extends_for_long_phases() {
        let data_end_ms = 4_000_000;

        let (_, end_ms) = query_window_ms(1_000_000, data_end_ms);

        assert_eq!(end_ms, data_end_ms + QUERY_WINDOW_TAIL_MARGIN_MS);
    }
}

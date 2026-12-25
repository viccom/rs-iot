//! 手动 Chronix 读写混跑压测（默认 `#[ignore]`）。
//!
//! 50 个写生产者维持 100k rows/s，同时 50 个 reader 目标约 250 QPS（每查询
//! 1000 点 ⇒ ≥200k rows/s），验证稳态竞争下的写入零丢失与读取 p99。

#![cfg(feature = "history")]

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rs_iot::config::HistoryConfig;
use rs_iot::history::chronix::{insert_history_rows, ChronixEngine};
use rs_iot::history::fan_out;
use rs_iot::history::rows::HistoryRow;
use rs_iot::history::{HistoryQuery, HistoryReader};
use rs_iot::types::{tag_key, Hwid, Sample, SampleValue, TagProps};

const SEED_SERIES: usize = 1_000;
const SEED_POINTS: usize = 1_000;
const WRITERS: usize = 50;
const WRITER_TAGS: usize = 2_000;
const WRITER_CHUNKS: usize = 20;
const WRITER_CHUNK_TAGS: usize = WRITER_TAGS / WRITER_CHUNKS;
const READERS: usize = 50;
const READ_QPS: u64 = 250;
const READ_ROWS_PER_QUERY: usize = 1_000;
const DEFAULT_SECS: usize = 10;
const TICK_MS: u64 = 48;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn now_secs() -> i64 {
    now_ms() / 1_000
}

#[test]
#[ignore = "manual 50 writer + 50 reader mixed load; run with --ignored"]
fn chronix_mixed_100k_write_200k_read_rows() {
    let secs = std::env::var("RSIOT_CHRONIX_MIX_SECS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_SECS);
    let dir = std::env::temp_dir().join(format!(
        "rsiot-chronix-mixed-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let cfg = HistoryConfig {
        enabled: true,
        data_dir: dir.to_string_lossy().into_owned(),
        memory_limit_mb: 4_096,
        writer_threads: 16,
        batch_max_rows: 1_024,
        channel_capacity: 1_048_576,
        flush_concurrency: 8,
        compaction_concurrency: 8,
        wal_group_commit_delay_ms: 5,
        query_parallelism: 1,
        ..HistoryConfig::default()
    };
    let mut engine = ChronixEngine::open(&cfg).expect("Chronix open");
    let handle = engine.handle().expect("writer handle");

    // 1M read-side points; far enough from live write timestamps.
    let seed_base = now_ms() - 120_000;
    for chunk in 0..(SEED_POINTS / 8) {
        let mut rows = Vec::with_capacity(8 * SEED_SERIES);
        for offset in 0..8 {
            let ts = seed_base + (chunk * 8 + offset) as i64;
            for series in 0..SEED_SERIES {
                rows.push(HistoryRow {
                    devid: "readdev".into(),
                    hwid: "readhw".into(),
                    tag: format!("r{series:04}"),
                    ts_ms: ts,
                    value: SampleValue::Float((chunk + offset) as f64),
                    deadband: None,
                    quality: None,
                });
            }
        }
        let outcome = insert_history_rows(engine.db(), &rows).expect("seed insert");
        assert_eq!(outcome.rejected(), 0, "seed rejected rows");
    }
    let reader: Arc<dyn HistoryReader> = engine.reader("readhw");

    let mut effective = HashMap::with_capacity(WRITERS * WRITER_TAGS);
    for writer in 0..WRITERS {
        let devid = format!("w{writer:02}");
        for tag in 0..WRITER_TAGS {
            effective.insert(
                tag_key(&devid, &format!("t{tag:04}")),
                TagProps {
                    history: true,
                    ..TagProps::default()
                },
            );
        }
    }
    let effective = Arc::new(effective);
    let start_sec = now_secs();
    // Pre-register the 100k write series so the measured window is steady-state
    // mixed load, not a compressed cold-start schema/catalog build.
    let total_write_series = WRITERS * WRITER_TAGS;
    let mut seeded = 0;
    while seeded < total_write_series {
        let end = (seeded + 8_192).min(total_write_series);
        let mut rows = Vec::with_capacity(end - seeded);
        for index in seeded..end {
            let writer = index / WRITER_TAGS;
            let tag = index % WRITER_TAGS;
            rows.push(HistoryRow {
                devid: format!("w{writer:02}"),
                hwid: "writehw".into(),
                tag: format!("t{tag:04}"),
                ts_ms: (start_sec - 2) * 1_000,
                value: SampleValue::Float(0.0),
                deadband: None,
                quality: None,
            });
        }
        let outcome = insert_history_rows(engine.db(), &rows).expect("pre-seed write series");
        assert_eq!(outcome.rejected(), 0, "pre-seed rejected rows");
        seeded = end;
    }
    let barrier = Arc::new(Barrier::new(WRITERS + READERS + 1));
    let started = Instant::now();
    let end = started + Duration::from_secs(secs as u64);
    let mut writer_joins = Vec::with_capacity(WRITERS);
    let mut reader_joins = Vec::with_capacity(READERS);

    for writer in 0..WRITERS {
        let handle = handle.clone();
        let effective = Arc::clone(&effective);
        let barrier = Arc::clone(&barrier);
        writer_joins.push(std::thread::spawn(move || {
            let devid = format!("w{writer:02}");
            let hwid = Hwid::new("writehw");
            let mut samples = Vec::with_capacity(WRITER_CHUNKS);
            for chunk in 0..WRITER_CHUNKS {
                let mut values = BTreeMap::new();
                for offset in 0..WRITER_CHUNK_TAGS {
                    let tag = chunk * WRITER_CHUNK_TAGS + offset;
                    values.insert(format!("t{tag:04}"), SampleValue::Float(tag as f64));
                }
                samples.push(Sample {
                    hwid: hwid.clone(),
                    devid: devid.clone(),
                    values,
                    timestamp: start_sec,
                    quality: BTreeMap::new(),
                });
            }
            let ticks = secs * WRITER_CHUNKS;
            barrier.wait();
            for tick in 0..ticks {
                if Instant::now() >= end {
                    break;
                }
                let chunk = tick % WRITER_CHUNKS;
                let sample = &mut samples[chunk];
                sample.timestamp = start_sec + (tick / WRITER_CHUNKS) as i64;
                fan_out(std::slice::from_ref(sample), &effective, &handle);
                std::thread::sleep(Duration::from_millis(TICK_MS));
            }
        }));
    }

    for id in 0..READERS {
        let reader = Arc::clone(&reader);
        let barrier = Arc::clone(&barrier);
        reader_joins.push(std::thread::spawn(move || {
            let mut rows = 0usize;
            let mut durations = Vec::new();
            let mut series = id;
            barrier.wait();
            while Instant::now() < end {
                let q = HistoryQuery {
                    start_ms: seed_base,
                    end_ms: seed_base + SEED_POINTS as i64,
                    downsample: None,
                    limit: READ_ROWS_PER_QUERY,
                };
                let started = Instant::now();
                let points = reader
                    .select(&format!("r{series:04}"), "readdev", &q)
                    .expect("reader select");
                durations.push(started.elapsed());
                rows += points.len();
                series = (series + 1) % SEED_SERIES;
                std::thread::sleep(Duration::from_millis(1_000 / (READ_QPS / READERS as u64)));
            }
            (rows, durations)
        }));
    }

    barrier.wait();
    for join in writer_joins {
        join.join().expect("writer thread");
    }
    let mut read_rows = 0usize;
    let mut durations = Vec::new();
    for join in reader_joins {
        let (rows, mut d) = join.join().expect("reader thread");
        read_rows += rows;
        durations.append(&mut d);
    }
    let elapsed = started.elapsed();

    let expected_writes = (WRITERS * WRITER_TAGS * secs) as u64;
    let write_deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let written = engine
            .stats()
            .written
            .load(std::sync::atomic::Ordering::Relaxed);
        if written >= expected_writes {
            break;
        }
        assert!(
            Instant::now() < write_deadline,
            "writer did not drain: {written}/{expected_writes}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    durations.sort_unstable();
    let p99 = durations
        .get((durations.len() * 99 / 100).min(durations.len().saturating_sub(1)))
        .copied()
        .unwrap_or_default();
    let stats = engine.stats();
    let read_rows_per_sec = read_rows as f64 / elapsed.as_secs_f64();
    println!(
        "mixed load: writes={}/{} dropped={} errors={} reads={} read_rows/s={read_rows_per_sec:.0} \
         read_p99={:.1}ms elapsed={:.3}s",
        stats.written.load(std::sync::atomic::Ordering::Relaxed),
        expected_writes,
        stats.dropped.load(std::sync::atomic::Ordering::Relaxed),
        stats.errors.load(std::sync::atomic::Ordering::Relaxed),
        read_rows,
        p99.as_secs_f64() * 1_000.0,
        elapsed.as_secs_f64()
    );
    assert_eq!(
        stats.written.load(std::sync::atomic::Ordering::Relaxed),
        expected_writes
    );
    assert_eq!(stats.dropped.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert_eq!(stats.errors.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert!(read_rows_per_sec >= 200_000.0);
    assert!(p99 < Duration::from_millis(500));

    engine.close().expect("close");
    drop(handle);
    let _ = std::fs::remove_dir_all(dir);
}

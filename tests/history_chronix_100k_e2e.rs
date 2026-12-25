//! 手动 rs-iot 适配层 100k/s 压测（默认 `#[ignore]`）。
//!
//! 50 个生产者 × 100 点/50ms，每个 series 每秒一点，持续 10 秒 = 1,000,000 行。
//! 走真实 `fan_out -> HistoryHandle -> Chronix writer`，不直接调用引擎
//! `insert_batch`，用于区分 P0 原始引擎结论和适配层结论。

#![cfg(feature = "history")]

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rs_iot::config::HistoryConfig;
use rs_iot::history::chronix::ChronixEngine;
use rs_iot::history::fan_out;
use rs_iot::types::{tag_key, Hwid, Sample, SampleValue, TagProps};

const PRODUCERS: usize = 50;
const TAGS_PER_PRODUCER: usize = 2_000;
const DEFAULT_SECONDS: usize = 10;
const CHUNKS_PER_SECOND: usize = 20;
const CHUNK_SIZE: usize = TAGS_PER_PRODUCER / CHUNKS_PER_SECOND;
const TICK_INTERVAL_MS: u64 = 48;

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "manual 100k adapter load; run with --ignored"]
async fn chronix_adapter_100k_rows_per_second() {
    let seconds = std::env::var("RSIOT_CHRONIX_LOAD_SECS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_SECONDS);
    let ticks = seconds * CHUNKS_PER_SECOND;
    let expected = (PRODUCERS * TAGS_PER_PRODUCER * seconds) as u64;
    let dir = std::env::temp_dir().join(format!(
        "rsiot-chronix-100k-{}-{}",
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
        batch_max_rows: 8_192,
        channel_capacity: 1_048_576,
        flush_concurrency: 8,
        compaction_concurrency: 8,
        wal_group_commit_delay_ms: 5,
        ..HistoryConfig::default()
    };
    let mut engine = ChronixEngine::open(&cfg).expect("Chronix open");
    let handle = engine.handle().expect("writer handle");
    let hwid = Hwid::new("load-hwid");

    let mut effective = HashMap::with_capacity(PRODUCERS * TAGS_PER_PRODUCER);
    for producer in 0..PRODUCERS {
        let devid = format!("dev{producer:02}");
        for tag in 0..TAGS_PER_PRODUCER {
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
    let barrier = Arc::new(tokio::sync::Barrier::new(PRODUCERS + 1));
    let start_sec = now_secs();
    let mut joins = Vec::with_capacity(PRODUCERS);
    for producer in 0..PRODUCERS {
        let handle = handle.clone();
        let effective = Arc::clone(&effective);
        let barrier = Arc::clone(&barrier);
        let hwid = hwid.clone();
        joins.push(tokio::spawn(async move {
            let devid = format!("dev{producer:02}");
            let mut samples = Vec::with_capacity(CHUNKS_PER_SECOND);
            for chunk in 0..CHUNKS_PER_SECOND {
                let mut values = BTreeMap::new();
                for offset in 0..CHUNK_SIZE {
                    let tag = chunk * CHUNK_SIZE + offset;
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
            barrier.wait().await;
            for tick in 0..ticks {
                let chunk = tick % CHUNKS_PER_SECOND;
                let sample = &mut samples[chunk];
                sample.timestamp = start_sec + (tick / CHUNKS_PER_SECOND) as i64;
                fan_out(std::slice::from_ref(sample), &effective, &handle);
                if tick + 1 < ticks {
                    tokio::time::sleep(Duration::from_millis(TICK_INTERVAL_MS)).await;
                }
            }
        }));
    }

    barrier.wait().await;
    let started = Instant::now();
    for join in joins {
        join.await.expect("producer task");
    }
    let elapsed = started.elapsed();
    let producer_written = engine
        .stats()
        .written
        .load(std::sync::atomic::Ordering::Relaxed);
    println!(
        "producer phase: elapsed={:.3}s written_at_barrier_release={producer_written}",
        elapsed.as_secs_f64()
    );

    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let written = engine
            .stats()
            .written
            .load(std::sync::atomic::Ordering::Relaxed);
        if written >= expected {
            break;
        }
        if Instant::now() >= deadline {
            let stats = engine.stats();
            println!(
                "drain timeout: written={written} sent={} dropped={} errors={} stale={} \
                 ts_rejected={} dup={} skipped={} lane={} nonfinite={}",
                stats.sent.load(std::sync::atomic::Ordering::Relaxed),
                stats.dropped.load(std::sync::atomic::Ordering::Relaxed),
                stats.errors.load(std::sync::atomic::Ordering::Relaxed),
                stats
                    .stale_ts_dropped
                    .load(std::sync::atomic::Ordering::Relaxed),
                stats.ts_rejected.load(std::sync::atomic::Ordering::Relaxed),
                stats
                    .dup_ts_skipped
                    .load(std::sync::atomic::Ordering::Relaxed),
                stats.skipped.load(std::sync::atomic::Ordering::Relaxed),
                stats
                    .lane_mismatch
                    .load(std::sync::atomic::Ordering::Relaxed),
                stats
                    .nonfinite_skipped
                    .load(std::sync::atomic::Ordering::Relaxed),
            );
            panic!("writer did not drain: written={written}/{expected}");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let stats = engine.stats();
    let written = stats.written.load(std::sync::atomic::Ordering::Relaxed);
    let dropped = stats.dropped.load(std::sync::atomic::Ordering::Relaxed);
    let errors = stats.errors.load(std::sync::atomic::Ordering::Relaxed);
    let stale = stats
        .stale_ts_dropped
        .load(std::sync::atomic::Ordering::Relaxed);
    let ts_rejected = stats.ts_rejected.load(std::sync::atomic::Ordering::Relaxed);
    let elapsed_secs = elapsed.as_secs_f64();
    let rows_per_sec = written as f64 / elapsed_secs;
    println!(
        "chronix adapter load: written={written}/{expected} dropped={dropped} errors={errors} \
         stale={stale} ts_rejected={ts_rejected} elapsed={elapsed_secs:.3}s rows/s={:.0}",
        rows_per_sec
    );
    assert_eq!(
        written, expected,
        "adapter lost rows: written={written} expected={expected}"
    );
    assert!(
        rows_per_sec >= 99_000.0,
        "adapter sustained throughput below 99k rows/s: {rows_per_sec:.0}"
    );
    assert_eq!(dropped, 0, "channel drops in adapter load");
    assert_eq!(errors, 0, "writer errors in adapter load");
    assert_eq!(stale, 0, "unexpected stale timestamps");
    assert_eq!(ts_rejected, 0, "unexpected timestamp rejects");

    engine.close().expect("close");
    drop(handle);
    drop(engine);
    let _ = std::fs::remove_dir_all(dir);
}

//! 手动 rs-iot Chronix reader 并发压测（默认 `#[ignore]`）。
//!
//! 50 个 reader 线程并发查询 1000 个 series（各 1000 点），统计真实
//! `ChronixReader::select` 的 rows/s 与 p99，用于验证读取目标 ≥200k rows/s。

#![cfg(all(feature = "history-chronix", not(feature = "history")))]

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rs_iot::config::HistoryConfig;
use rs_iot::history::chronix::{insert_history_rows, ChronixEngine};
use rs_iot::history::rows::HistoryRow;
use rs_iot::history::{HistoryQuery, HistoryReader};
use rs_iot::types::SampleValue;

const SERIES: usize = 1_000;
const POINTS_PER_SERIES: i64 = 1_000;
const READERS: usize = 50;
const READ_SECS: u64 = 10;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[test]
#[ignore = "manual 50-reader load; run with --ignored"]
fn chronix_reader_50_concurrent_200k_rows_per_second() {
    let dir = std::env::temp_dir().join(format!(
        "rsiot-chronix-read-load-{}-{}",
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
        query_parallelism: 2,
        ooo_tolerance_shards: 2,
        ..HistoryConfig::default()
    };
    let mut engine = ChronixEngine::open(&cfg).expect("Chronix open");
    let base = now_ms() - 60_000;

    // 1M points, written in 8-timestamp chunks (8000 points/batch) to keep the
    // OOO window monotonic.
    let mut written = 0usize;
    for chunk in 0..(POINTS_PER_SERIES / 8) {
        let mut rows = Vec::with_capacity(8 * SERIES);
        for offset in 0..8 {
            let ts = base + chunk * 8 + offset;
            for series in 0..SERIES {
                rows.push(HistoryRow {
                    devid: "dev1".into(),
                    hwid: "hw1".into(),
                    tag: format!("m{series:04}"),
                    ts_ms: ts,
                    value: SampleValue::Float((chunk * 8 + offset) as f64),
                    deadband: None,
                });
            }
        }
        let outcome = insert_history_rows(engine.db(), &rows).expect("seed insert");
        assert_eq!(
            outcome.rejected(),
            0,
            "seed insert rejected {} rows",
            outcome.rejected()
        );
        written += outcome.accepted;
    }
    assert_eq!(written, SERIES * POINTS_PER_SERIES as usize);

    let reader: Arc<dyn HistoryReader> = engine.reader("hw1");
    let deadline = Instant::now() + Duration::from_secs(READ_SECS);
    let mut joins = Vec::with_capacity(READERS);
    for id in 0..READERS {
        let reader = Arc::clone(&reader);
        joins.push(std::thread::spawn(move || {
            let mut rows = 0usize;
            let mut durations = Vec::new();
            let mut series = id;
            while Instant::now() < deadline {
                let q = HistoryQuery {
                    start_ms: base,
                    end_ms: base + POINTS_PER_SERIES,
                    downsample: None,
                    limit: POINTS_PER_SERIES as usize,
                };
                let started = Instant::now();
                let points = reader
                    .select(&format!("m{series:04}"), "dev1", &q)
                    .expect("reader select");
                durations.push(started.elapsed());
                rows += points.len();
                series = (series + 1) % SERIES;
            }
            (rows, durations)
        }));
    }

    let started = Instant::now();
    let mut rows = 0usize;
    let mut durations = Vec::new();
    for join in joins {
        let (n, mut d) = join.join().expect("reader thread");
        rows += n;
        durations.append(&mut d);
    }
    let elapsed = started.elapsed();
    durations.sort_unstable();
    let p99 = durations
        .get((durations.len() * 99 / 100).min(durations.len().saturating_sub(1)))
        .copied()
        .unwrap_or_default();
    let rows_per_sec = rows as f64 / elapsed.as_secs_f64();
    println!(
        "chronix reader load: rows={rows} queries={} elapsed={:.3}s rows/s={rows_per_sec:.0} \
         p99={:.3}ms",
        durations.len(),
        elapsed.as_secs_f64(),
        p99.as_secs_f64() * 1_000.0
    );
    assert!(
        rows_per_sec >= 200_000.0,
        "reader throughput below 200k rows/s"
    );

    engine.close().expect("close");
    drop(engine);
    let _ = std::fs::remove_dir_all(dir);
}

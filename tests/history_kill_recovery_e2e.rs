//! 门禁三：kill 恢复零丢失（Chronix PerBatch）。
//!
//! 子进程打开 Chronix 后单次 `insert_history_rows` 写入 5000 行
//! （50 series × 100 点，互异 ms ts），确认返回 Ok 后立即
//! `std::process::abort()`——不 close、不排空，WAL 是唯一恢复边界。
//! 父测试同目录重开并用 `HistoryReader` 逐 series 查询，唯一 ts 总数必须
//! == 5000。

#![cfg(feature = "history")]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rs_iot::config::HistoryConfig;
use rs_iot::history::chronix::{insert_history_rows, ChronixEngine};
use rs_iot::history::rows::HistoryRow;
use rs_iot::history::HistoryQuery;
use rs_iot::types::SampleValue;

const CHILD_ENV: &str = "RSIOT_HISTORY_CRASH_CHILD";
const SERIES_COUNT: usize = 50;
const POINTS_PER_SERIES: usize = 100;
const TOTAL_ROWS: usize = SERIES_COUNT * POINTS_PER_SERIES;

fn unique_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after unix epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "rsiot-hist-kill-e2e-{tag}-{}-{nanos}",
        std::process::id()
    ))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after unix epoch")
        .as_millis() as i64
}

fn crash_cfg(dir: &Path) -> HistoryConfig {
    HistoryConfig {
        enabled: true,
        data_dir: dir.to_string_lossy().into_owned(),
        memory_limit_mb: 64,
        ..HistoryConfig::default()
    }
}

fn metric_name(s: usize) -> String {
    format!("cs{s:02}")
}

fn crash_rows() -> Vec<HistoryRow> {
    let base = now_ms();
    let mut rows = Vec::with_capacity(TOTAL_ROWS);
    for s in 0..SERIES_COUNT {
        for k in 0..POINTS_PER_SERIES {
            let seq = (s * POINTS_PER_SERIES + k) as i64;
            rows.push(HistoryRow {
                devid: "crashdev".into(),
                hwid: "crash-hw".into(),
                tag: metric_name(s),
                ts_ms: base + seq,
                value: SampleValue::Float(seq as f64),
                deadband: None,
                quality: None,
            });
        }
    }
    rows
}

#[test]
fn crash_child_mode() {
    let dir = std::env::var(CHILD_ENV).unwrap_or_default();
    if dir.is_empty() {
        return;
    }
    let cfg = crash_cfg(Path::new(&dir));
    let engine = ChronixEngine::open(&cfg).expect("child ChronixEngine::open");
    insert_history_rows(engine.db(), &crash_rows())
        .expect("child insert 5000 rows must ACK before abort");
    std::process::abort();
}

#[test]
fn gate3_kill_recovery_zero_loss() {
    let dir = unique_dir("recovery");

    let mut child = std::process::Command::new(std::env::current_exe().expect("current_exe"))
        .arg("--exact")
        .arg("crash_child_mode")
        .arg("-q")
        .env(CHILD_ENV, &dir)
        .spawn()
        .expect("spawn crash child");

    let deadline = Instant::now() + Duration::from_secs(60);
    let mut killed = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    child.kill().expect("kill timed-out child");
                    let _ = child.wait();
                    killed = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => panic!("try_wait: {e}"),
        }
    }

    let mut reopened = ChronixEngine::open(&crash_cfg(&dir))
        .expect("reopen after crash must succeed (WAL replay)");
    let reader = reopened.reader("crash-hw");
    let q = HistoryQuery {
        start_ms: 0,
        end_ms: now_ms() + 3_600_000,
        downsample: None,
        limit: POINTS_PER_SERIES + 1,
    };

    let mut total_unique_ts = 0usize;
    for s in 0..SERIES_COUNT {
        let pts = reader
            .select(&metric_name(s), "crashdev", &q)
            .expect("select after reopen");
        let unique_ts: HashSet<i64> = pts.iter().map(|p| p.ts_ms).collect();
        assert_eq!(
            unique_ts.len(),
            POINTS_PER_SERIES,
            "series {} must have 100 unique ts after recovery",
            metric_name(s)
        );
        total_unique_ts += unique_ts.len();
    }
    assert_eq!(
        total_unique_ts,
        TOTAL_ROWS,
        "kill recovery unique ts total must be 5000; terminated_by={}",
        if killed { "timeout-kill" } else { "abort" }
    );

    reopened.close().expect("reopen close");
    let _ = std::fs::remove_dir_all(&dir);
}

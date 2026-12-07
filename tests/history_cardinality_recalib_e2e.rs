//! Chronix cardinality 语义 e2e（D7）。
//!
//! D7 裁决：auto 模式统一使用 1,000,000 series 上限，不再按 effective
//! 白名单做运行期收紧；显式 `cardinality_limit>0` 仍作为运维硬上限生效。

#![cfg(feature = "history")]

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rs_iot::config::HistoryConfig;
use rs_iot::history::chronix::{insert_history_rows, ChronixEngine};
use rs_iot::history::rows::HistoryRow;
use rs_iot::types::SampleValue;

fn unique_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after unix epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "rsiot-hist-cardinality-{tag}-{}-{nanos}",
        std::process::id()
    ))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after unix epoch")
        .as_millis() as i64
}

fn cfg(dir: &Path, cardinality_limit: usize) -> HistoryConfig {
    HistoryConfig {
        enabled: true,
        data_dir: dir.to_string_lossy().into_owned(),
        memory_limit_mb: 64,
        cardinality_limit,
        writer_threads: 1,
        ..HistoryConfig::default()
    }
}

fn row(tag: &str, ts_ms: i64) -> HistoryRow {
    HistoryRow {
        devid: "card-dev".into(),
        hwid: "it-hwid".into(),
        tag: tag.into(),
        ts_ms,
        value: SampleValue::Float(1.0),
        deadband: None,
    }
}

fn write_one(engine: &ChronixEngine, tag: &str, ts_ms: i64) -> Result<(), String> {
    insert_history_rows(engine.db(), &[row(tag, ts_ms)])
        .map(|_| ())
        .map_err(|e| format!("{e:?}"))
}

#[test]
fn auto_cardinality_allows_whitelist_growth() {
    let dir = unique_dir("auto");
    let mut engine = ChronixEngine::open(&cfg(&dir, 0)).expect("open auto engine");

    let base = now_ms();
    for i in 0..100 {
        write_one(&engine, &format!("auto_tag_{i}"), base + i)
            .expect("auto mode must accept growth");
    }

    engine.close().expect("close");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn explicit_cardinality_limit_rejects_extra_series() {
    let dir = unique_dir("explicit");
    let mut engine = ChronixEngine::open(&cfg(&dir, 2)).expect("open explicit engine");

    let base = now_ms();
    write_one(&engine, "exp_1", base).expect("first series");
    write_one(&engine, "exp_2", base + 1).expect("second series");
    let err = write_one(&engine, "exp_3", base + 2).expect_err("third series must be rejected");
    assert!(
        err.to_lowercase().contains("cardinality"),
        "expected cardinality rejection, got: {err}"
    );

    engine.close().expect("close");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn auto_cardinality_is_fixed_at_one_million() {
    let effective = std::collections::HashMap::new();
    assert_eq!(
        rs_iot::history::engine::auto_cardinality(&effective),
        1_000_000
    );
}

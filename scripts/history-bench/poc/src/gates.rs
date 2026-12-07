use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chronix::prelude::*;
use clap::Args;

use crate::db::{self, Agg, HWID, PocConfig, QueryError, TAG_DEVID, TAG_HWID, Value};
use crate::util::{dir_size, now_ms, percentile};

#[derive(Debug, Args)]
pub struct FastArgs {
    /// Parent directory for the per-gate databases.
    #[arg(long)]
    pub dir: PathBuf,
}

#[derive(Debug, Args)]
pub struct RetentionArgs {
    #[arg(long)]
    pub dir: PathBuf,
}

fn gate_config(dir: &Path) -> PocConfig {
    let mut config = PocConfig::new(dir);
    config.memory_limit_mb = 128;
    config.shard_secs = 3600;
    config.maintenance_secs = 5;
    config
}

fn prepare_dir(dir: &Path) -> Result<()> {
    if dir.exists() {
        std::fs::remove_dir_all(dir).with_context(|| format!("clearing {}", dir.display()))?;
    }
    Ok(())
}

fn insert_complete(db: &Chronix, points: &[Point]) -> Result<()> {
    let result = db.insert_batch(points)?;
    if !result.is_complete() {
        bail!("partial insert: {:?}", result.rejected);
    }
    Ok(())
}

fn point(metric: &str, devid: &str, ts_ms: i64, name: &str, value: FieldValue) -> Result<Point> {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(name.to_string(), value);
    Ok(Point::new(
        db::series_key(metric, devid)?,
        fields,
        ts_ms
            .checked_mul(1_000_000)
            .ok_or_else(|| anyhow::anyhow!("timestamp overflow: {ts_ms}"))?,
    )?)
}

fn tsink_bucket(ts_ms: i64, origin_ms: i64, interval_ms: i64) -> i64 {
    let relative = i128::from(ts_ms) - i128::from(origin_ms);
    let bucket = i128::from(origin_ms)
        + relative.div_euclid(i128::from(interval_ms)) * i128::from(interval_ms);
    i64::try_from(bucket).expect("bucket fits i64 for the POC timestamps")
}

pub fn run_fast(args: &FastArgs) -> Result<()> {
    let gates: [(u8, &str, fn(&Path) -> Result<String>); 5] = [
        (4, "bucket-origin-vs-tsink", gate_bucket),
        (5, "type-matrix", gate_types),
        (6, "schema-growth", gate_schema_growth),
        (7, "sql-injection", gate_injection),
        (8, "missing-measurement", gate_missing_measurement),
    ];
    let mut failures = Vec::new();
    for (id, name, gate) in gates {
        let dir = args.dir.join(format!("gate{id}"));
        prepare_dir(&dir)?;
        match gate(&dir) {
            Ok(detail) => println!("GATE {id} PASS {name}: {detail}"),
            Err(error) => {
                println!("GATE {id} FAIL {name}: {error:#}");
                failures.push(id);
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        bail!("fast gates failed: {failures:?}")
    }
}

fn gate_bucket(dir: &Path) -> Result<String> {
    let config = gate_config(dir);
    let db = db::open(&config)?;
    let metric = "buckets";
    let devid = "b1";
    let origin_ms = 1_700_000_123_456_i64;
    let interval_ms = 60_000_i64;
    let end_ms = origin_ms + 600_000;

    let mut points = Vec::new();
    let mut ts = origin_ms;
    while ts < end_ms {
        points.push(point(
            metric,
            devid,
            ts,
            "v_f64",
            FieldValue::F64(ts as f64),
        )?);
        ts += 7_000;
    }
    insert_complete(&db, &points)?;

    let mut expected: BTreeMap<i64, (u64, f64)> = BTreeMap::new();
    for p in &points {
        let ts_ms = p.timestamp() / 1_000_000;
        let bucket = tsink_bucket(ts_ms, origin_ms, interval_ms);
        let entry = expected.entry(bucket).or_insert((0, 0.0));
        entry.0 += 1;
        entry.1 += ts_ms as f64;
    }
    for (_, (count, sum)) in expected.iter_mut() {
        *sum /= *count as f64;
    }

    let counts = db::downsample_query(
        &db,
        metric,
        devid,
        origin_ms,
        end_ms,
        interval_ms,
        Agg::Count,
        100_000,
    )?;
    if counts.len() != expected.len() {
        bail!(
            "bucket count mismatch: chronix={} expected={}",
            counts.len(),
            expected.len()
        );
    }
    for (got, (bucket, (count, _))) in counts.iter().zip(expected.iter()) {
        if got.bucket_ms != *bucket {
            bail!(
                "bucket origin mismatch: got {} expected {bucket}",
                got.bucket_ms
            );
        }
        match got.value {
            Some(Value::U64(actual)) if actual == *count => {}
            ref other => bail!("bucket {bucket} count mismatch: got {other:?} expected {count}"),
        }
    }

    let averages = db::downsample_query(
        &db,
        metric,
        devid,
        origin_ms,
        end_ms,
        interval_ms,
        Agg::Avg,
        100_000,
    )?;
    for (got, (bucket, (_, expected_avg))) in averages.iter().zip(expected.iter()) {
        if got.bucket_ms != *bucket {
            bail!(
                "avg bucket mismatch: got {} expected {bucket}",
                got.bucket_ms
            );
        }
        match got.value {
            Some(Value::F64(actual)) if (actual - expected_avg).abs() < 1e-6 => {}
            ref other => bail!("avg mismatch at {bucket}: got {other:?} expected {expected_avg}"),
        }
    }

    db.close()?;
    Ok(format!(
        "{} points, {} buckets, origin={}ms (not epoch aligned), interval={}ms",
        points.len(),
        counts.len(),
        origin_ms,
        interval_ms
    ))
}

fn gate_types(dir: &Path) -> Result<String> {
    let config = gate_config(dir);
    let db = db::open(&config)?;
    let base = 1_700_100_000_000_i64;

    let raw_metric = "types_raw";
    let raw_points = vec![
        point(raw_metric, "t1", base, "v_f64", FieldValue::F64(1.25))?,
        point(raw_metric, "t1", base + 1_000, "v_i64", FieldValue::I64(-7))?,
        point(raw_metric, "t1", base + 2_000, "v_u64", FieldValue::U64(42))?,
        point(
            raw_metric,
            "t1",
            base + 3_000,
            "v_bool",
            FieldValue::Bool(true),
        )?,
        point(
            raw_metric,
            "t1",
            base + 4_000,
            "v_str",
            FieldValue::String("hello".into()),
        )?,
    ];
    insert_complete(&db, &raw_points)?;
    let rows = db::raw_query_full(&db, raw_metric, "t1", base, base + 10_000, 100)?;
    if rows.len() != 5 {
        bail!("raw type matrix expected 5 rows, got {}", rows.len());
    }
    let expected = [
        Value::F64(1.25),
        Value::I64(-7),
        Value::U64(42),
        Value::Bool(true),
        Value::Str("hello".into()),
    ];
    for (row, expected) in rows.iter().zip(expected.iter()) {
        if row.values.len() != 1 {
            bail!(
                "row at {} has {} non-null fields",
                row.ts_ms,
                row.values.len()
            );
        }
        if row.values[0].1 != *expected {
            bail!(
                "raw type mismatch at {}: got {:?} expected {expected:?}",
                row.ts_ms,
                row.values[0].1
            );
        }
    }
    let count_all = db::downsample_query(
        &db,
        raw_metric,
        "t1",
        base,
        base + 10_000,
        3_600_000,
        Agg::Count,
        10,
    )?;
    match count_all.first().and_then(|p| p.value.clone()) {
        Some(Value::U64(5)) => {}
        other => bail!("count over five typed rows: got {other:?}"),
    }

    let str_metric = "str_only";
    insert_complete(
        &db,
        &[
            point(
                str_metric,
                "s1",
                base,
                "v_str",
                FieldValue::String("b".into()),
            )?,
            point(
                str_metric,
                "s1",
                base + 1_000,
                "v_str",
                FieldValue::String("a".into()),
            )?,
            point(
                str_metric,
                "s1",
                base + 2_000,
                "v_str",
                FieldValue::String("c".into()),
            )?,
        ],
    )?;
    let str_min = db::downsample_query(
        &db,
        str_metric,
        "s1",
        base,
        base + 10_000,
        3_600_000,
        Agg::Min,
        10,
    )?;
    match str_min.first().and_then(|p| p.value.clone()) {
        Some(Value::Str(value)) if value == "a" => {}
        other => bail!("Str+min expected \"a\", got {other:?}"),
    }
    let str_last = db::downsample_query(
        &db,
        str_metric,
        "s1",
        base,
        base + 10_000,
        3_600_000,
        Agg::Last,
        10,
    )?;
    match str_last.first().and_then(|p| p.value.clone()) {
        Some(Value::Str(value)) if value == "c" => {}
        other => bail!("Str+last expected \"c\", got {other:?}"),
    }

    let bool_metric = "bool_only";
    insert_complete(
        &db,
        &[
            point(bool_metric, "b1", base, "v_bool", FieldValue::Bool(false))?,
            point(
                bool_metric,
                "b1",
                base + 1_000,
                "v_bool",
                FieldValue::Bool(true),
            )?,
        ],
    )?;
    let bool_last = db::downsample_query(
        &db,
        bool_metric,
        "b1",
        base,
        base + 10_000,
        3_600_000,
        Agg::Last,
        10,
    )?;
    match bool_last.first().and_then(|p| p.value.clone()) {
        Some(Value::Bool(true)) => {}
        other => bail!("Bool+last expected true, got {other:?}"),
    }
    let bool_avg = db::downsample_query(
        &db,
        bool_metric,
        "b1",
        base,
        base + 10_000,
        3_600_000,
        Agg::Avg,
        10,
    );
    match bool_avg {
        Err(QueryError::BadRequest(_)) => {}
        other => bail!("Bool+avg expected bad request, got {other:?}"),
    }
    let bool_min = db::downsample_query(
        &db,
        bool_metric,
        "b1",
        base,
        base + 10_000,
        3_600_000,
        Agg::Min,
        10,
    );
    match bool_min {
        Err(QueryError::BadRequest(_)) => {}
        Ok(ref points) => println!("  note: Bool+min is supported by Chronix: {points:?}"),
        Err(error) => bail!("Bool+min unexpected error: {error}"),
    }

    let num_metric = "num_only";
    insert_complete(
        &db,
        &[
            point(num_metric, "n1", base, "v_f64", FieldValue::F64(1.5))?,
            point(
                num_metric,
                "n1",
                base + 1_000,
                "v_f64",
                FieldValue::F64(2.5),
            )?,
            point(
                num_metric,
                "n1",
                base + 2_000,
                "v_f64",
                FieldValue::F64(3.5),
            )?,
        ],
    )?;
    let num_count = db::downsample_query(
        &db,
        num_metric,
        "n1",
        base,
        base + 10_000,
        3_600_000,
        Agg::Count,
        10,
    )?;
    match num_count.first().and_then(|p| p.value.clone()) {
        Some(Value::U64(3)) => {}
        other => bail!("count expected U64(3), got {other:?}"),
    }
    let num_avg = db::downsample_query(
        &db,
        num_metric,
        "n1",
        base,
        base + 10_000,
        3_600_000,
        Agg::Avg,
        10,
    )?;
    match num_avg.first().and_then(|p| p.value.clone()) {
        Some(Value::F64(value)) if (value - 2.5).abs() < 1e-9 => {}
        other => bail!("avg expected 2.5, got {other:?}"),
    }

    db.close()?;
    Ok("five raw types + Str min/last + Bool last/avg + count U64 + avg F64".into())
}

fn gate_schema_growth(dir: &Path) -> Result<String> {
    let config = gate_config(dir);
    let db = db::open(&config)?;
    let metric = "growth";
    let base = 1_700_200_000_000_i64;

    insert_complete(
        &db,
        &[point(metric, "g1", base, "v_f64", FieldValue::F64(1.5))?],
    )?;
    let before = db::raw_query_full(&db, metric, "g1", base, base + 10_000, 10)?;
    if before.len() != 1 || before[0].values != vec![("v_f64".into(), Value::F64(1.5))] {
        bail!("initial raw read wrong: {before:?}");
    }

    insert_complete(
        &db,
        &[point(
            metric,
            "g1",
            base + 1_000,
            "v_bool",
            FieldValue::Bool(true),
        )?],
    )?;
    let fields = db::schema_field_types(&db, metric).context("schema after growth")?;
    if !fields.iter().any(|(name, _)| name == "v_f64")
        || !fields.iter().any(|(name, _)| name == "v_bool")
    {
        bail!("schema did not grow to both columns: {fields:?}");
    }

    let after = db::raw_query_full(&db, metric, "g1", base, base + 10_000, 10)?;
    if after.len() != 2 {
        bail!("expected 2 rows after growth, got {}", after.len());
    }
    if after[0].values != vec![("v_f64".into(), Value::F64(1.5))] {
        bail!("first row changed after growth: {after:?}");
    }
    if after[1].values != vec![("v_bool".into(), Value::Bool(true))] {
        bail!("bool row not visible after growth: {after:?}");
    }

    let count = db::downsample_query(
        &db,
        metric,
        "g1",
        base,
        base + 10_000,
        3_600_000,
        Agg::Count,
        10,
    )?;
    match count.first().and_then(|p| p.value.clone()) {
        Some(Value::U64(2)) => {}
        other => bail!("downsample count after growth: got {other:?}"),
    }
    let last = db::downsample_query(
        &db,
        metric,
        "g1",
        base,
        base + 10_000,
        3_600_000,
        Agg::Last,
        10,
    )?;
    if last.len() != 1 {
        bail!(
            "downsample last after growth returned {} buckets",
            last.len()
        );
    }
    let min = db::downsample_query(
        &db,
        metric,
        "g1",
        base,
        base + 10_000,
        3_600_000,
        Agg::Min,
        10,
    )?;
    match min.first().and_then(|p| p.value.clone()) {
        Some(Value::F64(1.5)) => {}
        other => bail!("downsample min after growth: got {other:?}"),
    }

    db.close()?;
    Ok("f64 -> bool growth: raw and downsample both keep working".into())
}

fn gate_injection(dir: &Path) -> Result<String> {
    let config = gate_config(dir);
    let db = db::open(&config)?;
    let metric = "inj\"m;--";
    let devid = "a' OR '1'='1";
    let base = 1_700_300_000_000_i64;
    insert_complete(
        &db,
        &[point(metric, devid, base, "v_f64", FieldValue::F64(7.0))?],
    )?;
    insert_complete(
        &db,
        &[point(
            metric,
            "normal",
            base,
            "v_f64",
            FieldValue::F64(9.0),
        )?],
    )?;
    let injected = db::raw_query(&db, metric, devid, base, base + 10_000, 10)?;
    if injected != vec![(base, Value::F64(7.0))] {
        bail!("injected tag value changed query semantics: {injected:?}");
    }
    let normal = db::raw_query(&db, metric, "normal", base, base + 10_000, 10)?;
    if normal != vec![(base, Value::F64(9.0))] {
        bail!("normal series was affected by injection probe: {normal:?}");
    }

    let nul = SeriesKey::new(metric, tags! { TAG_DEVID => "a\0b", TAG_HWID => HWID });
    if nul.is_ok() {
        bail!("NUL in tag value was accepted");
    }
    let long = "x".repeat(300);
    let overlong = SeriesKey::new(metric, tags! { TAG_DEVID => long, TAG_HWID => HWID });
    if overlong.is_ok() {
        bail!("overlong tag value was accepted");
    }

    db.close()?;
    Ok("metric with quote/semicolon and devid with quote + SQL OR payload stays isolated; NUL/overlong rejected".into())
}

fn gate_missing_measurement(dir: &Path) -> Result<String> {
    let config = gate_config(dir);
    let db = db::open(&config)?;
    let metric = "does_not_exist";
    if db.schema(metric).is_some() {
        bail!("missing measurement unexpectedly has a schema");
    }
    let raw = db::raw_query(&db, metric, "x", 0, i64::MAX, 10)?;
    if !raw.is_empty() {
        bail!("raw query on missing measurement returned {raw:?}");
    }
    let down = db::downsample_query(&db, metric, "x", 0, i64::MAX, 60_000, Agg::Count, 10)?;
    if !down.is_empty() {
        bail!("downsample on missing measurement returned {down:?}");
    }
    let direct = db.sql("SELECT * FROM \"does_not_exist\"");
    let direct_error = match direct {
        Ok(_) => bail!("direct SQL on missing measurement unexpectedly succeeded"),
        Err(error) => error.to_string(),
    };
    db.close()?;
    Ok(format!(
        "schema None -> empty raw/downsample; direct SQL would fail: {direct_error}"
    ))
}

pub fn run_retention(args: &RetentionArgs) -> Result<()> {
    let dir = &args.dir;
    prepare_dir(dir)?;
    let mut config = gate_config(dir);
    config.shard_secs = 10;
    config.retention_secs = Some(60);
    config.maintenance_secs = 1;
    let db = db::open(&config)?;
    let metric = "retention";
    let devid = "r1";
    let now = now_ms();
    let old_start = now - 600_000;

    let mut old_points = Vec::new();
    for i in 0..60 {
        old_points.push(point(
            metric,
            devid,
            old_start + i * 1_000,
            "v_f64",
            FieldValue::F64(i as f64),
        )?);
    }
    let backfilled = db.backfill(&old_points)?;
    if !backfilled.is_complete() {
        bail!("old backfill was partial: {:?}", backfilled.rejected);
    }

    let recent_start = now - 30_000;
    let mut recent_points = Vec::new();
    for i in 0..30 {
        recent_points.push(point(
            metric,
            devid,
            recent_start + i * 1_000,
            "v_f64",
            FieldValue::F64(1_000.0 + i as f64),
        )?);
    }
    insert_complete(&db, &recent_points)?;
    db.flush()?;
    db.compact()?;
    let size_before = dir_size(dir)?;

    let retention = db.enforce_retention(Duration::from_secs(60))?;

    let old_rows = db::raw_query(&db, metric, devid, old_start, old_start + 60_000, 1_000)?;
    if !old_rows.is_empty() {
        bail!("retention left {} old rows", old_rows.len());
    }
    let recent_rows = db::raw_query(&db, metric, devid, recent_start, now + 10_000, 1_000)?;
    if recent_rows.is_empty() {
        bail!("retention removed recent rows");
    }

    let mut latencies = Vec::new();
    for _ in 0..200 {
        let started = Instant::now();
        let rows = db::raw_query(&db, metric, devid, recent_start, now + 10_000, 1_000)?;
        if rows.is_empty() {
            bail!("post-retention latency probe returned no rows");
        }
        latencies.push(u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX));
    }
    latencies.sort_unstable();
    let p99_us = percentile(&latencies, 0.99);

    db.close()?;
    let size_after = dir_size(dir)?;
    if size_after >= size_before {
        bail!(
            "retention did not shrink the directory: before={size_before} after={size_after} result={retention:?}"
        );
    }
    if retention.shards_dropped == 0 && retention.segments_deleted == 0 {
        bail!("retention reported nothing dropped: {retention:?}");
    }
    if p99_us >= 500_000 {
        bail!("post-retention read p99 {p99_us}us >= 500ms");
    }
    println!(
        "RETENTION PASS scaled(10s shard / 60s retention): shards={} segments={} reclaimed={}B dir {} -> {}; recent_rows={} p99={}us",
        retention.shards_dropped,
        retention.segments_deleted,
        retention.bytes_freed,
        size_before,
        size_after,
        recent_rows.len(),
        p99_us
    );
    Ok(())
}

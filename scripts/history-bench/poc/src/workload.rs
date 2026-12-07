use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chronix::DbError;
use chronix::arrow::array::{Array, Int64Array, UInt64Array};
use chronix::prelude::*;
use clap::Args;
use serde::{Deserialize, Serialize};

use crate::db::{self, Agg, PocConfig};
use crate::rss;
use crate::util::{XorShift64, dir_size, now_ms, now_ns, percentile};

const MIB: u64 = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchMeta {
    pub series: usize,
    pub measurements: usize,
    pub devices: usize,
    pub points: u64,
    pub start_ms: i64,
    pub end_ms: i64,
    pub writers: usize,
    pub target_rate: u64,
}

#[derive(Debug, Args)]
pub struct WriteArgs {
    #[arg(long)]
    pub dir: PathBuf,
    #[arg(long, default_value_t = 100_001)]
    pub series: usize,
    #[arg(long, default_value_t = 1000)]
    pub measurements: usize,
    #[arg(long, default_value_t = 100)]
    pub devices: usize,
    #[arg(long, default_value_t = 100_000)]
    pub rate: u64,
    #[arg(long, default_value_t = 1800)]
    pub duration_secs: u64,
    #[arg(long, default_value_t = 4)]
    pub writers: usize,
    #[arg(long, default_value_t = 5_000)]
    pub batch_size: usize,
    /// Allow a batch to reuse series with distinct timestamps. This models a
    /// production shape with few series and many samples per second.
    #[arg(long, default_value_t = false)]
    pub allow_series_reuse: bool,
    #[arg(long, default_value_t = 4096)]
    pub memory_limit_mb: usize,
    /// Memtable flush threshold as a percentage of the memory budget (5..=30).
    #[arg(long, default_value_t = 10)]
    pub flush_threshold_percent: usize,
    #[arg(long, default_value_t = 4)]
    pub flush_concurrency: usize,
    #[arg(long, default_value_t = 4)]
    pub compaction_concurrency: usize,
    /// Delay before a WAL group-commit leader flushes/fsyncs (0 = immediate).
    #[arg(long, default_value_t = 0)]
    pub wal_group_commit_delay_us: u64,
    #[arg(long, default_value_t = 1024)]
    pub wal_size_mb: usize,
    #[arg(long)]
    pub csv: Option<PathBuf>,
    #[arg(long)]
    pub meta: Option<PathBuf>,
    #[arg(long)]
    pub clean: bool,
    #[arg(long)]
    pub gate1: bool,
    /// Retry TransientOverload batches instead of counting a whole-batch failure.
    #[arg(long)]
    pub retry_transient: bool,
    /// Host-side flush ticker interval (seconds). 0 = rely on Chronix maintenance only.
    #[arg(long, default_value_t = 0)]
    pub flush_ticker_secs: u64,
}

#[derive(Default)]
struct WriteCounters {
    accepted: AtomicU64,
    rejected: AtomicU64,
    errors: AtomicU64,
    batches: AtomicU64,
    insert_us_total: AtomicU64,
    insert_us_max: AtomicU64,
    first_ts_ms: AtomicU64,
    last_ts_ms: AtomicU64,
    accounted_peak: AtomicU64,
}

pub fn run_write(args: &WriteArgs) -> Result<()> {
    if args.writers == 0 || args.batch_size == 0 {
        bail!("writers and batch_size must be non-zero");
    }
    let min_series_per_writer = args.series / args.writers;
    if !args.allow_series_reuse && args.batch_size > min_series_per_writer {
        bail!(
            "batch_size={} exceeds the per-writer series range {}; \
             a batch would overwrite the same series at one timestamp, so the \
             accepted-point rate would overstate unique series coverage",
            args.batch_size,
            min_series_per_writer
        );
    }
    if args.dir.exists() && args.clean {
        std::fs::remove_dir_all(&args.dir)
            .with_context(|| format!("clearing {}", args.dir.display()))?;
    }
    std::fs::create_dir_all(&args.dir)?;

    let mut config = PocConfig::new(&args.dir);
    config.memory_limit_mb = args.memory_limit_mb;
    config.flush_threshold_percent = args.flush_threshold_percent.clamp(5, 30);
    config.wal_size_mb = args.wal_size_mb;
    config.cardinality_limit = 0;
    config.flush_concurrency = args.flush_concurrency;
    config.compaction_concurrency = args.compaction_concurrency;
    config.wal_group_commit_delay_us = args.wal_group_commit_delay_us;
    config.maintenance_secs = 60;
    let db = Arc::new(db::open(&config)?);

    let mut identities = Vec::with_capacity(args.series);
    for measurement in 0..args.measurements {
        for device in 0..args.devices {
            identities.push((db::metric_name(measurement), db::device_name(device)));
        }
    }
    let base = args.measurements * args.devices;
    while identities.len() < args.series {
        let index = identities.len();
        identities.push(("chk".to_string(), format!("chk_dead_{}", index - base)));
    }
    identities.truncate(args.series);
    let series_keys: Vec<SeriesKey> = identities
        .iter()
        .map(|(metric, devid)| db::series_key(metric, devid))
        .collect::<Result<_>>()?;
    let series_keys = Arc::new(series_keys);
    let counters = Arc::new(WriteCounters::default());
    counters.first_ts_ms.store(u64::MAX, Ordering::Relaxed);
    let stop = Arc::new(AtomicBool::new(false));
    let started_at = Instant::now();
    let deadline = started_at + Duration::from_secs(args.duration_secs);

    let progress = {
        let db = Arc::clone(&db);
        let counters = Arc::clone(&counters);
        let stop = Arc::clone(&stop);
        let csv_path = args.csv.clone();
        std::thread::spawn(move || monitor_write(db, counters, stop, csv_path, started_at))
    };

    let flush_ticker = if args.flush_ticker_secs > 0 {
        let db = Arc::clone(&db);
        let stop = Arc::clone(&stop);
        let flushes = Arc::new(AtomicU64::new(0));
        let slow_ms = Arc::new(AtomicU64::new(0));
        let counters_out = Arc::clone(&flushes);
        let slow_out = Arc::clone(&slow_ms);
        let every = Duration::from_secs(args.flush_ticker_secs);
        let handle = std::thread::spawn(move || {
            let mut next = Instant::now() + every;
            while !stop.load(Ordering::Relaxed) {
                let now = Instant::now();
                if now < next {
                    std::thread::sleep(next - now);
                }
                next = Instant::now() + every;
                let began = Instant::now();
                match db.flush() {
                    Ok(results) => {
                        let took = began.elapsed();
                        counters_out.fetch_add(1, Ordering::Relaxed);
                        let ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
                        slow_out.fetch_max(ms, Ordering::Relaxed);
                        if took > every {
                            println!(
                                "flush-ticker slow: {:?} segments={} next tick already due",
                                took,
                                results.len()
                            );
                        }
                    }
                    Err(error) => println!("flush-ticker error: {error}"),
                }
            }
        });
        Some((handle, flushes, slow_ms))
    } else {
        None
    };

    let mut handles = Vec::new();
    for writer in 0..args.writers {
        let start = writer * args.series / args.writers;
        let end = (writer + 1) * args.series / args.writers;
        if start == end {
            continue;
        }
        let db = Arc::clone(&db);
        let keys = Arc::clone(&series_keys);
        let counters = Arc::clone(&counters);
        let stop = Arc::clone(&stop);
        let batch_size = args.batch_size;
        let retry_transient = args.retry_transient;
        let target_per_writer = args.rate as f64 / args.writers as f64;
        let interval = Duration::from_secs_f64(batch_size as f64 / target_per_writer.max(1.0));
        handles.push(std::thread::spawn(move || -> Result<()> {
            let mut sequence = 0_u64;
            let range_len = (end - start) as u64;
            let mut next = Instant::now();
            while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
                let ts_ns = now_ns();
                let ts_ms = ts_ns / 1_000_000;
                let mut points = Vec::with_capacity(batch_size);
                for offset in 0..batch_size as u64 {
                    let index = start + ((sequence + offset) % range_len) as usize;
                    points.push(Point::new(
                        keys[index].clone(),
                        fields! { "v_f64" => (sequence + offset) as f64 },
                        ts_ns.saturating_add(offset as i64),
                    )?);
                }
                counters
                    .first_ts_ms
                    .fetch_min(ts_ms as u64, Ordering::Relaxed);
                counters
                    .last_ts_ms
                    .fetch_max(ts_ms as u64, Ordering::Relaxed);
                let insert_started = Instant::now();
                let mut attempts = 0_u32;
                let result = loop {
                    match db.insert_batch(&points) {
                        Err(error)
                            if retry_transient
                                && matches!(&error, DbError::TransientOverload { .. })
                                && attempts < 600 =>
                        {
                            attempts += 1;
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        other => break other,
                    }
                };
                match result {
                    Ok(result) => {
                        counters
                            .accepted
                            .fetch_add(result.accepted as u64, Ordering::Relaxed);
                        counters
                            .rejected
                            .fetch_add(result.rejected.len() as u64, Ordering::Relaxed);
                        counters.batches.fetch_add(1, Ordering::Relaxed);
                        let elapsed_us =
                            u64::try_from(insert_started.elapsed().as_micros()).unwrap_or(u64::MAX);
                        counters
                            .insert_us_total
                            .fetch_add(elapsed_us, Ordering::Relaxed);
                        counters
                            .insert_us_max
                            .fetch_max(elapsed_us, Ordering::Relaxed);
                        if !result.rejected.is_empty() {
                            eprintln!(
                                "writer {writer} partial insert: accepted={} rejected={} first={:?}",
                                result.accepted,
                                result.rejected.len(),
                                result.rejected.first()
                            );
                        }
                    }
                    Err(error) => {
                        let errors = counters.errors.fetch_add(1, Ordering::Relaxed) + 1;
                        eprintln!("writer {writer} insert error #{errors}: {error}");
                        if errors >= 20 {
                            stop.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
                sequence += batch_size as u64;
                next += interval;
                let now = Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                } else {
                    next = now;
                }
            }
            Ok(())
        }));
    }

    for handle in handles {
        match handle.join() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                stop.store(true, Ordering::Relaxed);
                return Err(error);
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                bail!("a writer thread panicked");
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    let samples = progress.join().unwrap_or_default();
    let ticker_summary = if let Some((handle, flushes, slow_ms)) = flush_ticker {
        let _ = handle.join();
        serde_json::json!({
            "flush_ticker_secs": args.flush_ticker_secs,
            "flushes": flushes.load(Ordering::Relaxed),
            "slowest_flush_ms": slow_ms.load(Ordering::Relaxed),
        })
    } else {
        serde_json::json!({"flush_ticker_secs": 0})
    };

    let elapsed = started_at.elapsed().as_secs_f64();
    let accepted = counters.accepted.load(Ordering::Relaxed);
    let rejected = counters.rejected.load(Ordering::Relaxed);
    let errors = counters.errors.load(Ordering::Relaxed);
    let stats = db.statistics();
    let disk_before_close = dir_size(&args.dir)?;
    let close_started = Instant::now();
    db.close()?;
    let close_elapsed = close_started.elapsed().as_secs_f64();

    let mut steady = samples.clone();
    if steady.len() > 4 {
        steady = steady[3..steady.len() - 1].to_vec();
    }
    steady.sort_unstable();
    let p1_rate = percentile(&steady, 0.01);
    let min_rate = steady.first().copied().unwrap_or(0);
    let avg_rate = if elapsed > 0.0 {
        accepted as f64 / elapsed
    } else {
        0.0
    };
    let first_ts_ms = match counters.first_ts_ms.load(Ordering::Relaxed) {
        u64::MAX => 0,
        value => value as i64,
    };
    let last_ts_ms = counters.last_ts_ms.load(Ordering::Relaxed) as i64;
    let meta = BenchMeta {
        series: args.series,
        measurements: args.measurements,
        devices: args.devices,
        points: accepted,
        start_ms: first_ts_ms,
        end_ms: last_ts_ms + 1_000,
        writers: args.writers,
        target_rate: args.rate,
    };
    if let Some(path) = &args.meta {
        std::fs::write(path, serde_json::to_vec_pretty(&meta)?)
            .with_context(|| format!("writing meta {}", path.display()))?;
    }

    let summary = serde_json::json!({
        "accepted": accepted,
        "rejected": rejected,
        "errors": errors,
        "batches": counters.batches.load(Ordering::Relaxed),
        "elapsed_s": elapsed,
        "avg_rate": avg_rate,
        "p1_rate_1s": p1_rate,
        "min_rate_1s": min_rate,
        "rss_peak_mb": rss::peak_rss_bytes() as f64 / MIB as f64,
        "accounted_peak_mb": counters.accounted_peak.load(Ordering::Relaxed) as f64 / MIB as f64,
        "segments": stats.segment_count,
        "series": stats.series_count,
        "measurements": stats.measurement_count,
        "wal_sequence": stats.wal_sequence,
        "disk_bytes_before_close": disk_before_close,
        "close_elapsed_s": close_elapsed,
        "ticker": ticker_summary,
        "meta": meta,
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);

    if args.gate1 {
        if avg_rate < 99_000.0 {
            bail!("GATE 1 FAIL: average write rate {avg_rate:.0}/s < 99,000/s");
        }
        if errors != 0 {
            bail!("GATE 1 FAIL: {errors} whole-batch write errors");
        }
        if rejected != 0 {
            bail!("GATE 1 FAIL: {rejected} rejected points");
        }
        let accounted = counters.accounted_peak.load(Ordering::Relaxed);
        if accounted > args.memory_limit_mb as u64 * MIB {
            bail!(
                "GATE 1 FAIL: accounted memory {} MiB exceeds {} MiB budget",
                accounted / MIB,
                args.memory_limit_mb
            );
        }
        let rss_peak = rss::peak_rss_bytes();
        if rss_peak > args.memory_limit_mb as u64 * MIB + 2 * 1024 * MIB {
            bail!(
                "GATE 1 FAIL: RSS peak {} MiB exceeds budget {} MiB + 2 GiB overhead",
                rss_peak / MIB,
                args.memory_limit_mb
            );
        }
        println!(
            "GATE 1 PASS: avg={avg_rate:.0}/s p1={p1_rate}/s min={min_rate}/s errors={errors} rejected={rejected}"
        );
    }
    Ok(())
}

#[derive(Debug, Args)]
pub struct SqlArgs {
    #[arg(long)]
    pub dir: PathBuf,
    #[arg(long)]
    pub sql: String,
    #[arg(long, default_value_t = 1024)]
    pub memory_limit_mb: usize,
}

pub fn run_sql(args: &SqlArgs) -> Result<()> {
    let mut config = PocConfig::new(&args.dir);
    config.memory_limit_mb = args.memory_limit_mb;
    config.read_only = true;
    let db = db::open(&config)?;
    let started = Instant::now();
    let batches = db.sql(&args.sql)?;
    let elapsed = started.elapsed();
    println!(
        "elapsed_ms={:.3} batches={} rows={}",
        elapsed.as_secs_f64() * 1000.0,
        batches.len(),
        batches.iter().map(|batch| batch.num_rows()).sum::<usize>()
    );
    println!(
        "{}",
        chronix::arrow::util::pretty::pretty_format_batches(&batches)?
    );
    db.close()?;
    Ok(())
}

#[derive(Debug, Args)]
pub struct BuilderArgs {
    #[arg(long)]
    pub dir: PathBuf,
    #[arg(long, default_value = "metric0000")]
    pub metric: String,
    #[arg(long, default_value = "dev0")]
    pub devid: String,
    #[arg(long)]
    pub start_ms: i64,
    #[arg(long)]
    pub end_ms: i64,
    #[arg(long, default_value_t = 10_000)]
    pub limit: usize,
    #[arg(long, default_value_t = 1024)]
    pub memory_limit_mb: usize,
}

pub fn run_builder(args: &BuilderArgs) -> Result<()> {
    let mut config = PocConfig::new(&args.dir);
    config.memory_limit_mb = args.memory_limit_mb;
    config.read_only = true;
    let db = db::open(&config)?;
    let plan = db
        .query()
        .measurement(&args.metric)
        .tag(db::TAG_DEVID, &args.devid)
        .tag(db::TAG_HWID, db::HWID)
        .range(args.start_ms * 1_000_000, args.end_ms * 1_000_000)
        .limit(args.limit)
        .build()?;
    let started = Instant::now();
    let batch = db.execute(&plan)?;
    let elapsed = started.elapsed();
    println!(
        "elapsed_ms={:.3} rows={}",
        elapsed.as_secs_f64() * 1000.0,
        batch.num_rows()
    );
    println!(
        "{}",
        chronix::arrow::util::pretty::pretty_format_batches(&[batch])?
    );
    db.close()?;
    Ok(())
}

#[derive(Debug, Args)]
pub struct SegmentInfoArgs {
    #[arg(long)]
    pub dir: PathBuf,
}

pub fn run_segment_info(args: &SegmentInfoArgs) -> Result<()> {
    use chronix::chronix_engine::segment::metadata::roles;
    use chronix::chronix_engine::segment::reader::SegmentReader;

    let segments_dir = args.dir.join("segments");
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(&segments_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) == Some("csx") {
            paths.push(path);
        }
    }
    paths.sort();
    for path in paths {
        let reader = SegmentReader::open(&path)?;
        let row_groups = reader.row_group_count();
        let mut rows = 0_usize;
        for rg in 0..row_groups {
            if let Some(blocks) = reader.row_group_blocks(rg) {
                if let Some(first) = blocks.first() {
                    rows = rows.saturating_add(first.value_count as usize);
                }
            }
        }
        println!(
            "file={} row_groups={} rows={} columns={}",
            path.file_name().and_then(|v| v.to_str()).unwrap_or("?"),
            row_groups,
            rows,
            reader.column_metadata().len()
        );
        for column in reader.column_metadata() {
            if column.role != roles::TAG {
                continue;
            }
            let blooms = column
                .row_group_blooms
                .as_ref()
                .map(|items| {
                    let total: usize = items.iter().map(Vec::len).sum();
                    (items.len(), total)
                })
                .unwrap_or((0, 0));
            let global = column.bloom_filter.as_ref().map_or(0, Vec::len);
            println!(
                "  tag={} rg_blooms={} rg_bloom_bytes={} global_bloom_bytes={}",
                column.name, blooms.0, blooms.1, global
            );
            if column.name == "devid" {
                if let Some(items) = &column.row_group_blooms {
                    let hits = items
                        .iter()
                        .filter(|bloom| {
                            !bloom.is_empty()
                                && chronix::chronix_engine::segment::bloom::bloom_filter_contains(
                                    bloom, "dev0",
                                )
                        })
                        .count();
                    println!("  dev0_rg_bloom_hits={hits}");
                }
            }
        }
        for rg in [0, row_groups / 2, row_groups.saturating_sub(1)] {
            if let Ok(batch) = reader.read_row_group(rg) {
                if let Ok(index) = batch.schema().index_of("devid") {
                    if let Some(array) = batch
                        .column(index)
                        .as_any()
                        .downcast_ref::<chronix::arrow::array::StringArray>()
                    {
                        let mut distinct = std::collections::HashSet::new();
                        for row in 0..array.len() {
                            if !array.is_null(row) {
                                distinct.insert(array.value(row));
                            }
                        }
                        println!(
                            "  rg={rg} rows={} distinct_devid={}",
                            batch.num_rows(),
                            distinct.len()
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Debug, Args)]
pub struct SegmentReadArgs {
    #[arg(long)]
    pub file: PathBuf,
    #[arg(long, default_value = "dev0")]
    pub devid: String,
    #[arg(long)]
    pub start_ms: i64,
    #[arg(long)]
    pub end_ms: i64,
    #[arg(long)]
    pub no_tags: bool,
    #[arg(long)]
    pub no_time: bool,
}

pub fn run_segment_read(args: &SegmentReadArgs) -> Result<()> {
    use chronix::chronix_engine::segment::reader::SegmentReader;

    let reader = SegmentReader::open(&args.file)?;
    let tags = [("devid", args.devid.as_str()), ("hwid", db::HWID)];
    let tag_predicates: &[(&str, &str)] = if args.no_tags { &[] } else { &tags };
    let time_range = if args.no_time {
        None
    } else {
        Some((args.start_ms * 1_000_000, args.end_ms * 1_000_000))
    };
    let started = Instant::now();
    let batch = reader.read_projected_with_zone_maps(
        &["devid", "hwid", "v_f64"],
        time_range,
        tag_predicates,
        &[],
    )?;
    println!(
        "file={} row_groups={} rows={} elapsed_ms={:.3} tags={} time={}",
        args.file.display(),
        reader.row_group_count(),
        batch.num_rows(),
        started.elapsed().as_secs_f64() * 1000.0,
        !args.no_tags,
        !args.no_time
    );
    Ok(())
}

fn monitor_write(
    db: Arc<Chronix>,
    counters: Arc<WriteCounters>,
    stop: Arc<AtomicBool>,
    csv_path: Option<PathBuf>,
    started_at: Instant,
) -> Vec<u64> {
    let mut csv = csv_path.and_then(|path| {
        File::create(path)
            .map_err(|error| eprintln!("cannot create CSV: {error}"))
            .ok()
    });
    if let Some(file) = &mut csv {
        let _ = writeln!(
            file,
            "elapsed_s,total,rate_1s,rss_mb,rss_anon_mb,rss_file_mb,memtable_mb,frozen_memtable_mb,interner_mb,wal_buffer_mb,catalog_mb,tag_index_mb,blooms_mb,known_series_mb,max_group_segments,active_queries,query_inflight_mb,compaction_inflight_mb,flush_inflight_mb,segments,series,wal_seq,disk_mb,errors,rejected"
        );
    }
    let mut last_total = 0_u64;
    let mut samples = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_secs(1));
        let total =
            counters.accepted.load(Ordering::Relaxed) + counters.rejected.load(Ordering::Relaxed);
        let delta = total.saturating_sub(last_total);
        last_total = total;
        samples.push(delta);
        let stats = db.statistics();
        counters
            .accounted_peak
            .fetch_max(stats.resident_memory_bytes() as u64, Ordering::Relaxed);
        let rss_mb = rss::rss_bytes() as f64 / MIB as f64;
        let anon_mb = rss::anon_bytes() as f64 / MIB as f64;
        let file_mb = rss::file_bytes() as f64 / MIB as f64;
        println!(
            "t={:>4}s total={total} rate={delta}/s rss={rss_mb:.0}MiB anon={anon_mb:.0}MiB file={file_mb:.0}MiB memtable={:.0}MiB frozen={:.0}MiB interner={:.0}MiB walbuf={:.0}MiB max_group={} active_q={} segments={} series={} wal_seq={}",
            started_at.elapsed().as_secs(),
            stats.memtable_memory_bytes as f64 / MIB as f64,
            stats.frozen_memtable_bytes as f64 / MIB as f64,
            stats.interner_memory_bytes as f64 / MIB as f64,
            stats.wal_buffer_bytes as f64 / MIB as f64,
            stats.max_segments_per_group,
            stats.active_queries,
            stats.segment_count,
            stats.series_count,
            stats.wal_sequence,
        );
        if let Some(file) = &mut csv {
            let _ = writeln!(
                file,
                "{},{},{},{:.1},{:.1},{:.1},{:.1},{:.1},{:.1},{:.1},{:.1},{:.1},{:.1},{:.1},{},{},{:.1},{:.1},{:.1},{},{},{},{:.1},{},{}",
                started_at.elapsed().as_secs(),
                total,
                delta,
                rss_mb,
                anon_mb,
                file_mb,
                stats.memtable_memory_bytes as f64 / MIB as f64,
                stats.frozen_memtable_bytes as f64 / MIB as f64,
                stats.interner_memory_bytes as f64 / MIB as f64,
                stats.wal_buffer_bytes as f64 / MIB as f64,
                stats.catalog_memory_bytes as f64 / MIB as f64,
                stats.tag_index_bytes as f64 / MIB as f64,
                stats.blooms_bytes as f64 / MIB as f64,
                stats.known_series_bytes as f64 / MIB as f64,
                stats.max_segments_per_group,
                stats.active_queries,
                stats.query_inflight_bytes as f64 / MIB as f64,
                stats.compaction_inflight_bytes as f64 / MIB as f64,
                stats.flush_inflight_bytes as f64 / MIB as f64,
                stats.segment_count,
                stats.series_count,
                stats.wal_sequence,
                db.disk_usage_bytes() as f64 / MIB as f64,
                counters.errors.load(Ordering::Relaxed),
                counters.rejected.load(Ordering::Relaxed),
            );
        }
    }
    samples
}

#[derive(Debug, Args)]
pub struct ReadArgs {
    #[arg(long)]
    pub dir: PathBuf,
    #[arg(long, default_value_t = 200)]
    pub qps: u64,
    #[arg(long, default_value_t = 60)]
    pub duration_secs: u64,
    #[arg(long, default_value_t = 16)]
    pub concurrency: usize,
    #[arg(long, default_value_t = 600_000)]
    pub window_ms: i64,
    #[arg(long, default_value_t = 10_000)]
    pub limit: usize,
    #[arg(long)]
    pub meta: Option<PathBuf>,
    /// Write one CSV row per second; the header includes RSS and in-flight
    /// query/compaction/flush accounting.
    #[arg(long)]
    pub csv: Option<PathBuf>,
    #[arg(long, default_value_t = 4096)]
    pub memory_limit_mb: usize,
    /// Memtable flush threshold as a percentage of the memory budget (5..=30).
    #[arg(long, default_value_t = 10)]
    pub flush_threshold_percent: usize,
    #[arg(long)]
    pub gate2: bool,
    /// Co-run a steady writer at this many points/s against the same DB (0 = read only).
    #[arg(long, default_value_t = 0)]
    pub write_rate: u64,
    /// Concurrent writers when write_rate > 0.
    #[arg(long, default_value_t = 4)]
    pub write_writers: usize,
    /// Points per co-running writer batch. 0 keeps the legacy
    /// `min(500, writer_series_range)` shape.
    #[arg(long, default_value_t = 0)]
    pub write_batch_size: usize,
    #[arg(long, default_value_t = 4)]
    pub flush_concurrency: usize,
    #[arg(long, default_value_t = 4)]
    pub compaction_concurrency: usize,
    /// DataFusion partitions per query (1 = serial).
    #[arg(long, default_value_t = 2)]
    pub query_parallelism: usize,
    /// Bound simultaneously materialised scans (0 = unlimited).
    #[arg(long, default_value_t = 0)]
    pub max_active_queries: usize,
    #[arg(long, default_value_t = 0)]
    pub wal_group_commit_delay_us: u64,
    /// Stop issuing reads after this many seconds (0 = run to duration).
    #[arg(long, default_value_t = 0)]
    pub stop_read_at_secs: u64,
    /// Stop the co-running writer after this many seconds (0 = run to duration).
    #[arg(long, default_value_t = 0)]
    pub stop_write_at_secs: u64,
}

pub fn run_read(args: &ReadArgs) -> Result<()> {
    if args.concurrency == 0 {
        bail!("concurrency must be non-zero");
    }
    let (meta, range_start_ms, range_end_ms) = match &args.meta {
        Some(path) => {
            let meta: BenchMeta = serde_json::from_slice(&std::fs::read(path)?)?;
            let start = meta.start_ms;
            let end = meta.end_ms;
            (meta, start, end)
        }
        None => {
            let start = now_ms() - 1_800_000;
            let end = now_ms();
            (
                BenchMeta {
                    series: db::MEASUREMENTS * db::DEVICES + 1,
                    measurements: db::MEASUREMENTS,
                    devices: db::DEVICES,
                    points: 0,
                    start_ms: start,
                    end_ms: end,
                    writers: 0,
                    target_rate: 0,
                },
                start,
                end,
            )
        }
    };
    let mut config = PocConfig::new(&args.dir);
    config.memory_limit_mb = args.memory_limit_mb;
    config.flush_threshold_percent = args.flush_threshold_percent.clamp(5, 30);
    config.maintenance_secs = 60;
    config.flush_concurrency = args.flush_concurrency;
    config.compaction_concurrency = args.compaction_concurrency;
    config.query_parallelism = args.query_parallelism.max(1);
    config.max_active_queries = args.max_active_queries;
    config.wal_group_commit_delay_us = args.wal_group_commit_delay_us;
    let db = Arc::new(db::open(&config)?);

    let write_stop = Arc::new(AtomicBool::new(false));
    let write_accepted = Arc::new(AtomicU64::new(0));
    let write_rejected = Arc::new(AtomicU64::new(0));
    let write_errors = Arc::new(AtomicU64::new(0));
    let write_batch_size = args.write_batch_size;
    let writer_handles = if args.write_rate > 0 {
        let mut keys = Vec::new();
        for m in 0..meta.measurements {
            for d in 0..meta.devices {
                keys.push(db::series_key(&db::metric_name(m), &db::device_name(d))?);
            }
        }
        let keys = Arc::new(keys);
        let mut hs = Vec::new();
        let per = args.write_rate / args.write_writers.max(1) as u64;
        for w in 0..args.write_writers {
            let start = w * keys.len() / args.write_writers;
            let end = (w + 1) * keys.len() / args.write_writers;
            if start == end {
                continue;
            }
            let db = Arc::clone(&db);
            let keys = Arc::clone(&keys);
            let stop = Arc::clone(&write_stop);
            let accepted = Arc::clone(&write_accepted);
            let rejected = Arc::clone(&write_rejected);
            let errs = Arc::clone(&write_errors);
            hs.push(std::thread::spawn(move || {
                let range_len = end - start;
                let batch = if write_batch_size > 0 {
                    write_batch_size
                } else {
                    500_usize.min(range_len)
                };
                let interval =
                    Duration::from_secs_f64(batch as f64 / (per.max(batch as u64)) as f64);
                let mut seq = 0_u64;
                let mut next = Instant::now();
                while !stop.load(Ordering::Relaxed) {
                    let ts_ns = now_ns();
                    let mut points = Vec::with_capacity(batch);
                    for o in 0..batch as u64 {
                        let key = &keys[start + ((seq + o) as usize % range_len)];
                        if let Ok(p) = Point::new(
                            key.clone(),
                            fields! { "v_f64" => (seq + o) as f64 },
                            ts_ns.saturating_add(o as i64),
                        ) {
                            points.push(p);
                        }
                    }
                    match db.insert_batch(&points) {
                        Ok(r) => {
                            accepted.fetch_add(r.accepted as u64, Ordering::Relaxed);
                            rejected.fetch_add(r.rejected.len() as u64, Ordering::Relaxed);
                        }
                        Err(e) => {
                            errs.fetch_add(1, Ordering::Relaxed);
                            let _ = e;
                        }
                    }
                    seq += batch as u64;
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
        hs
    } else {
        Vec::new()
    };

    let stop = Arc::new(AtomicBool::new(false));
    let errors = Arc::new(AtomicU64::new(0));
    let completed = Arc::new(AtomicU64::new(0));
    let rows_read = Arc::new(AtomicU64::new(0));
    let first_error_logged = Arc::new(AtomicBool::new(false));
    let started_at = Instant::now();
    let deadline = started_at + Duration::from_secs(args.duration_secs);
    let monitor_stop = Arc::new(AtomicBool::new(false));
    let monitor = {
        let db = Arc::clone(&db);
        let completed = Arc::clone(&completed);
        let errors = Arc::clone(&errors);
        let rows_read = Arc::clone(&rows_read);
        let write_accepted = Arc::clone(&write_accepted);
        let write_rejected = Arc::clone(&write_rejected);
        let write_errors = Arc::clone(&write_errors);
        let stop = Arc::clone(&monitor_stop);
        let csv_path = args.csv.clone();
        std::thread::spawn(move || {
            monitor_read(
                db,
                completed,
                errors,
                rows_read,
                write_accepted,
                write_rejected,
                write_errors,
                stop,
                csv_path,
                started_at,
            )
        })
    };
    if args.stop_read_at_secs > 0 {
        let stop = Arc::clone(&stop);
        let after = Duration::from_secs(args.stop_read_at_secs);
        std::thread::spawn(move || {
            std::thread::sleep(after);
            stop.store(true, Ordering::Relaxed);
        });
    }
    if args.stop_write_at_secs > 0 {
        let stop = Arc::clone(&write_stop);
        let after = Duration::from_secs(args.stop_write_at_secs);
        std::thread::spawn(move || {
            std::thread::sleep(after);
            stop.store(true, Ordering::Relaxed);
        });
    }
    let closed_loop = args.qps == 0;
    let per_thread = if closed_loop {
        u64::MAX
    } else {
        args.qps.saturating_mul(args.duration_secs) / args.concurrency as u64
    };
    let duration_secs = args.duration_secs;
    let requested_window_ms = args.window_ms;

    let mut handles = Vec::new();
    for thread_index in 0..args.concurrency {
        let db = Arc::clone(&db);
        let stop = Arc::clone(&stop);
        let errors = Arc::clone(&errors);
        let completed = Arc::clone(&completed);
        let rows_read = Arc::clone(&rows_read);
        let first_error_logged = Arc::clone(&first_error_logged);
        let window_ms = requested_window_ms
            .max(1)
            .min((range_end_ms - range_start_ms).max(1));
        let limit = args.limit;
        let mut rng = XorShift64::new(0x9E37_79B9_7F4A_7C15 ^ (thread_index as u64 + 1));
        handles.push(std::thread::spawn(move || -> Vec<u64> {
            let mut latencies = Vec::new();
            let interval = if closed_loop || per_thread == 0 {
                Duration::ZERO
            } else {
                Duration::from_secs_f64(duration_secs as f64 / per_thread as f64)
            };
            let mut next = Instant::now();
            let mut issued = 0_u64;
            while issued < per_thread {
                if Instant::now() >= deadline || stop.load(Ordering::Relaxed) {
                    break;
                }
                issued += 1;
                let measurement = rng.below(meta.measurements as u64) as usize;
                let device = rng.below(meta.devices as u64) as usize;
                let metric = db::metric_name(measurement);
                let devid = db::device_name(device);
                let span = (range_end_ms - range_start_ms - window_ms).max(1);
                let window_end = range_start_ms + window_ms + rng.below(span as u64) as i64;
                let window_start = window_end - window_ms;
                let queried_at = Instant::now();
                let result = if rng.below(10) < 7 {
                    db::raw_query(&db, &metric, &devid, window_start, window_end, limit)
                        .map(|rows| rows.len() as u64)
                } else {
                    db::downsample_query(
                        &db,
                        &metric,
                        &devid,
                        range_start_ms,
                        range_end_ms,
                        60_000,
                        Agg::Count,
                        100_000,
                    )
                    .map(|points| points.len() as u64)
                    .map_err(anyhow::Error::from)
                };
                match result {
                    Ok(rows) => {
                        rows_read.fetch_add(rows, Ordering::Relaxed);
                    }
                    Err(error) => {
                        if !first_error_logged.swap(true, Ordering::Relaxed) {
                            eprintln!("first query error: {error}");
                        }
                        errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
                completed.fetch_add(1, Ordering::Relaxed);
                latencies.push(u64::try_from(queried_at.elapsed().as_micros()).unwrap_or(u64::MAX));
                if !closed_loop {
                    next += interval;
                    let now = Instant::now();
                    if next > now {
                        std::thread::sleep(next - now);
                    } else {
                        next = now;
                    }
                }
            }
            latencies
        }));
    }

    let mut latencies = Vec::new();
    for handle in handles {
        latencies.extend(handle.join().unwrap_or_default());
    }
    if args.stop_read_at_secs > 0 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if !remaining.is_zero() {
            std::thread::sleep(remaining);
        }
    }
    stop.store(true, Ordering::Relaxed);
    write_stop.store(true, Ordering::Relaxed);
    for handle in writer_handles {
        let _ = handle.join();
    }
    monitor_stop.store(true, Ordering::Relaxed);
    let _ = monitor.join();
    latencies.sort_unstable();
    let elapsed = started_at.elapsed().as_secs_f64();
    let count = completed.load(Ordering::Relaxed);
    let error_count = errors.load(Ordering::Relaxed);
    let total_rows = rows_read.load(Ordering::Relaxed);
    let stats = db.statistics();
    let summary = serde_json::json!({
        "queries": count,
        "rows": total_rows,
        "errors": error_count,
        "write_rate_target": args.write_rate,
        "write_accepted": write_accepted.load(Ordering::Relaxed),
        "write_rejected": write_rejected.load(Ordering::Relaxed),
        "write_errors": write_errors.load(Ordering::Relaxed),
        "elapsed_s": elapsed,
        "achieved_qps": count as f64 / elapsed.max(0.001),
        "rows_per_s": total_rows as f64 / elapsed.max(0.001),
        "rows_per_query": total_rows as f64 / count.max(1) as f64,
        "p50_us": percentile(&latencies, 0.50),
        "p95_us": percentile(&latencies, 0.95),
        "p99_us": percentile(&latencies, 0.99),
        "p999_us": percentile(&latencies, 0.999),
        "max_us": latencies.last().copied().unwrap_or(0),
        "segments": stats.segment_count,
        "series": stats.series_count,
        "measurements": stats.measurement_count,
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);
    db.close()?;

    if args.gate2 {
        let achieved = count as f64 / elapsed.max(0.001);
        let p99 = percentile(&latencies, 0.99);
        if error_count != 0 {
            bail!("GATE 2 FAIL: {error_count} query errors");
        }
        if achieved < 190.0 {
            bail!("GATE 2 FAIL: achieved {achieved:.0} QPS < 190");
        }
        if p99 >= 500_000 {
            bail!("GATE 2 FAIL: p99 {p99}us >= 500ms");
        }
        if args.write_rate > 0 {
            let accepted = write_accepted.load(Ordering::Relaxed);
            let rejected = write_rejected.load(Ordering::Relaxed);
            let write_errors = write_errors.load(Ordering::Relaxed);
            let write_rate = accepted as f64 / elapsed.max(0.001);
            if write_errors != 0 || rejected != 0 {
                bail!("GATE 2 MIXED FAIL: write_errors={write_errors}, rejected={rejected}");
            }
            if write_rate < 99_000.0 {
                bail!("GATE 2 MIXED FAIL: write accepted {write_rate:.0}/s < 99000/s");
            }
            println!("GATE 2 MIXED PASS: write {write_rate:.0}/s, accepted={accepted}, rejected=0");
        }
        println!(
            "GATE 2 PASS: {achieved:.0} QPS, p99={}us, errors={error_count}",
            p99
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn monitor_read(
    db: Arc<Chronix>,
    completed: Arc<AtomicU64>,
    errors: Arc<AtomicU64>,
    rows_read: Arc<AtomicU64>,
    write_accepted: Arc<AtomicU64>,
    write_rejected: Arc<AtomicU64>,
    write_errors: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    csv_path: Option<PathBuf>,
    started_at: Instant,
) {
    let mut csv = csv_path.and_then(|path| {
        File::create(path)
            .map_err(|error| eprintln!("cannot create CSV: {error}"))
            .ok()
    });
    if let Some(file) = &mut csv {
        let _ = writeln!(
            file,
            "elapsed_s,queries,rows_read,qps_1s,rows_s_1s,write_accepted,write_errors,write_rejected,rss_mb,rss_anon_mb,rss_file_mb,active_queries,query_inflight_mb,compaction_inflight_mb,flush_inflight_mb,frozen_memtable_mb,max_group_segments,tag_index_mb,blooms_mb,known_series_mb,leased,segments,series,errors"
        );
    }
    let mut last_queries = 0_u64;
    let mut last_rows = 0_u64;
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_secs(1));
        let queries = completed.load(Ordering::Relaxed);
        let rows = rows_read.load(Ordering::Relaxed);
        let dq = queries.saturating_sub(last_queries);
        let dr = rows.saturating_sub(last_rows);
        last_queries = queries;
        last_rows = rows;
        let stats = db.statistics();
        let rss_mb = rss::rss_bytes() as f64 / MIB as f64;
        let anon_mb = rss::anon_bytes() as f64 / MIB as f64;
        let file_mb = rss::file_bytes() as f64 / MIB as f64;
        println!(
            "t={:>4}s qps={dq}/s rows={dr}/s rss={rss_mb:.0}MiB anon={anon_mb:.0}MiB file={file_mb:.0}MiB active_q={} q_bytes={}MiB c_bytes={}MiB f_bytes={}MiB frozen={:.0}MiB max_group={} segments={}",
            started_at.elapsed().as_secs(),
            stats.active_queries,
            stats.query_inflight_bytes as f64 / MIB as f64,
            stats.compaction_inflight_bytes as f64 / MIB as f64,
            stats.flush_inflight_bytes as f64 / MIB as f64,
            stats.frozen_memtable_bytes as f64 / MIB as f64,
            stats.max_segments_per_group,
            stats.segment_count,
        );
        if let Some(file) = &mut csv {
            let _ = writeln!(
                file,
                "{},{},{},{},{},{},{},{},{:.1},{:.1},{:.1},{},{:.1},{:.1},{:.1},{:.1},{},{:.1},{:.1},{:.1},{},{},{},{}",
                started_at.elapsed().as_secs(),
                queries,
                rows,
                dq,
                dr,
                write_accepted.load(Ordering::Relaxed),
                write_errors.load(Ordering::Relaxed),
                write_rejected.load(Ordering::Relaxed),
                rss_mb,
                anon_mb,
                file_mb,
                stats.active_queries,
                stats.query_inflight_bytes as f64 / MIB as f64,
                stats.compaction_inflight_bytes as f64 / MIB as f64,
                stats.flush_inflight_bytes as f64 / MIB as f64,
                stats.frozen_memtable_bytes as f64 / MIB as f64,
                stats.max_segments_per_group,
                stats.tag_index_bytes as f64 / MIB as f64,
                stats.blooms_bytes as f64 / MIB as f64,
                stats.known_series_bytes as f64 / MIB as f64,
                stats.leased_segments,
                stats.segment_count,
                stats.series_count,
                errors.load(Ordering::Relaxed),
            );
        }
    }
}

#[derive(Debug, Args)]
pub struct CrashChildArgs {
    #[arg(long)]
    pub dir: PathBuf,
    #[arg(long)]
    pub ack_file: PathBuf,
    #[arg(long, default_value_t = 1_000)]
    pub batch_size: usize,
    /// Memory budget while generating the WAL. Large enough to keep the
    /// memtable below its flush threshold while the WAL grows.
    #[arg(long, default_value_t = 4096)]
    pub memory_limit_mb: usize,
    /// Memtable flush threshold percentage (5..=30).
    #[arg(long, default_value_t = 25)]
    pub flush_threshold_percent: usize,
    /// Maximum size of one WAL file.
    #[arg(long, default_value_t = 128)]
    pub wal_size_mb: usize,
    /// Background maintenance interval; a long interval keeps flush from
    /// advancing the WAL floor while the WAL is being built.
    #[arg(long, default_value_t = 5)]
    pub maintenance_secs: u64,
}

pub fn run_crash_child(args: &CrashChildArgs) -> Result<()> {
    let mut config = PocConfig::new(&args.dir);
    config.memory_limit_mb = args.memory_limit_mb;
    config.flush_threshold_percent = args.flush_threshold_percent;
    config.wal_size_mb = args.wal_size_mb;
    config.maintenance_secs = args.maintenance_secs;
    config.query_parallelism = 1;
    let db = db::open(&config)?;
    let key = db::series_key("crash", "crash")?;
    // The crash benchmark writes one point per millisecond on one series.
    // A one-hour lookback only holds 3.6M points; the large-WAL tiers need
    // tens of millions, so start far enough back that even a 1 GiB run stays
    // inside the engine's future-timestamp window.
    let start_ns = now_ns() - 30 * 24 * 3_600_000_000_000_i64;
    let mut ack = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&args.ack_file)?;
    let mut sequence = 0_u64;
    let mut last_progress = Instant::now();
    loop {
        let mut points = Vec::with_capacity(args.batch_size);
        for offset in 0..args.batch_size as u64 {
            let ts_ns = start_ns
                .checked_add(
                    i64::try_from((sequence * args.batch_size as u64 + offset) * 1_000_000)
                        .unwrap_or(i64::MAX),
                )
                .ok_or_else(|| anyhow::anyhow!("crash timestamp overflow"))?;
            points.push(Point::new(
                key.clone(),
                fields! { "v_u64" => sequence },
                ts_ns,
            )?);
        }
        match db.insert_batch(&points) {
            Ok(result) if result.is_complete() => {
                writeln!(
                    ack,
                    "{sequence} {} {}",
                    result.accepted,
                    result.rejected.len()
                )?;
                ack.sync_data()?;
            }
            Ok(result) => {
                writeln!(
                    ack,
                    "ERR {sequence} partial accepted={} rejected={:?}",
                    result.accepted, result.rejected
                )?;
                ack.sync_data()?;
                bail!(
                    "partial insert at sequence {sequence}: {:?}",
                    result.rejected
                );
            }
            Err(error) => {
                writeln!(ack, "ERR {sequence} {error}")?;
                ack.sync_data()?;
                return Err(error.into());
            }
        }
        sequence += 1;
        if last_progress.elapsed() >= Duration::from_secs(1) {
            println!(
                "crash-child sequence={sequence} points={}",
                sequence.saturating_mul(args.batch_size as u64)
            );
            let _ = std::io::stdout().flush();
            last_progress = Instant::now();
        }
    }
}

#[derive(Debug, Args)]
pub struct CrashVerifyArgs {
    #[arg(long)]
    pub dir: PathBuf,
    #[arg(long)]
    pub ack_file: PathBuf,
    #[arg(long, default_value_t = 8)]
    pub kill_after_secs: u64,
    /// Kill after the WAL directory reaches this many MiB (0 = use seconds).
    #[arg(long, default_value_t = 0)]
    pub kill_after_wal_mb: usize,
    #[arg(long, default_value_t = 1_000)]
    pub batch_size: usize,
    #[arg(long, default_value_t = 4096)]
    pub memory_limit_mb: usize,
    #[arg(long, default_value_t = 25)]
    pub flush_threshold_percent: usize,
    #[arg(long, default_value_t = 128)]
    pub wal_size_mb: usize,
    #[arg(long, default_value_t = 5)]
    pub maintenance_secs: u64,
    /// Verify an already-generated WAL directory without spawning/killing a
    /// child. Useful when a large replay succeeded but verification failed
    /// for a verifier limit rather than a data problem.
    #[arg(long, default_value_t = false)]
    pub verify_existing: bool,
}

pub fn run_crash_verify(args: &CrashVerifyArgs) -> Result<()> {
    let mut child_peak_rss_bytes = 0_u64;
    let status_text;
    if args.verify_existing {
        if !args.dir.exists() || !args.ack_file.exists() {
            bail!("--verify-existing needs both the data directory and ACK file");
        }
        status_text = "reused".to_string();
    } else {
        if args.dir.exists() {
            std::fs::remove_dir_all(&args.dir)?;
        }
        std::fs::create_dir_all(&args.dir)?;
        if args.ack_file.exists() {
            std::fs::remove_file(&args.ack_file)?;
        }
        let exe = std::env::current_exe()?;
        let mut child = std::process::Command::new(exe)
            .arg("crash-child")
            .arg("--dir")
            .arg(&args.dir)
            .arg("--ack-file")
            .arg(&args.ack_file)
            .arg("--batch-size")
            .arg(args.batch_size.to_string())
            .arg("--memory-limit-mb")
            .arg(args.memory_limit_mb.to_string())
            .arg("--flush-threshold-percent")
            .arg(args.flush_threshold_percent.to_string())
            .arg("--wal-size-mb")
            .arg(args.wal_size_mb.to_string())
            .arg("--maintenance-secs")
            .arg(args.maintenance_secs.to_string())
            .spawn()
            .context("spawning crash child")?;
        if args.kill_after_wal_mb == 0 {
            std::thread::sleep(Duration::from_secs(args.kill_after_secs));
        } else {
            let wal_started = Instant::now();
            let target = args.kill_after_wal_mb as u64 * MIB;
            loop {
                child_peak_rss_bytes = child_peak_rss_bytes.max(process_peak_rss_bytes(child.id()));
                let wal_bytes = directory_bytes(&args.dir.join("wal"))?;
                if wal_bytes >= target {
                    println!(
                        "crash-verify: WAL reached {} MiB after {:?}",
                        wal_bytes / MIB,
                        wal_started.elapsed()
                    );
                    break;
                }
                if let Some(status) = child.try_wait()? {
                    bail!("crash child exited before the WAL target: {status:?}");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        child_peak_rss_bytes = child_peak_rss_bytes.max(process_peak_rss_bytes(child.id()));
        child.kill().context("kill -9 crash child")?;
        status_text = child.wait()?.to_string();
    }
    let wal_bytes = directory_bytes(&args.dir.join("wal"))?;

    let ack_file = File::open(&args.ack_file)?;
    let mut acked = BTreeMap::new();
    for line in BufReader::new(ack_file).lines() {
        let line = line?;
        let mut parts = line.split_whitespace();
        let Ok(sequence) = parts.next().unwrap_or_default().parse::<u64>() else {
            continue;
        };
        let accepted = parts
            .next()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        let rejected = parts
            .next()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        acked.insert(sequence, (accepted, rejected));
    }
    if acked.is_empty() {
        bail!("crash child ACKed no batches; status={status_text}");
    }
    for (sequence, (accepted, rejected)) in &acked {
        if *accepted != args.batch_size as u64 || *rejected != 0 {
            bail!(
                "ACKed batch {sequence} is not complete: accepted={accepted} rejected={rejected}"
            );
        }
    }

    let mut config = PocConfig::new(&args.dir);
    config.read_only = true;
    config.memory_limit_mb = args.memory_limit_mb;
    config.flush_threshold_percent = args.flush_threshold_percent;
    // The verification aggregate streams every replayed row. Its cap is a
    // correctness guard on normal queries, not a recovery-time memory limit;
    // keep it above the 1 GiB WAL tier while the per-query pool still spills.
    config.max_query_result_bytes = Some(usize::MAX);
    // Verification opens the directory read-only and runs a full-DB
    // `GROUP BY v_u64` aggregate. Under the §8 mapping a 256 MiB budget
    // yields a 38 MiB per-query pool, which a parallel-flush DB (more,
    // smaller segments to merge) can exceed on a wide GROUP BY. The read
    // is a one-shot check, not the production query path, so give it a
    // budget that fits; this does not touch what durability is judged on.
    config.memory_limit_mb = 4096;
    let open_started = Instant::now();
    let db = db::open(&config)?;
    let open_elapsed = open_started.elapsed();
    let replayed = db.wal_replayed_records();
    let query_started = Instant::now();
    let batches =
        db.sql("SELECT v_u64, count(*) AS c FROM \"crash\" GROUP BY v_u64 ORDER BY v_u64")?;
    let query_elapsed = query_started.elapsed();
    let mut present: BTreeMap<u64, u64> = BTreeMap::new();
    for batch in &batches {
        let sequence_index = batch
            .schema()
            .index_of("v_u64")
            .context("missing v_u64 column")?;
        let count_index = batch.schema().index_of("c").context("missing c column")?;
        let sequences = batch
            .column(sequence_index)
            .as_any()
            .downcast_ref::<UInt64Array>()
            .context("v_u64 is not UInt64")?;
        let counts = batch
            .column(count_index)
            .as_any()
            .downcast_ref::<Int64Array>()
            .context("count is not Int64")?;
        for row in 0..batch.num_rows() {
            present.insert(sequences.value(row), counts.value(row) as u64);
        }
    }
    let mut missing = Vec::new();
    for (sequence, _) in &acked {
        match present.get(sequence) {
            Some(count) if *count == args.batch_size as u64 => {}
            Some(count) => missing.push((*sequence, format!("count={count}"))),
            None => missing.push((*sequence, "absent".into())),
        }
    }
    if !missing.is_empty() {
        bail!(
            "GATE 3 FAIL: {} ACKed batches missing/partial after kill -9: {:?}",
            missing.len(),
            &missing[..missing.len().min(10)]
        );
    }
    db.close()?;
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "wal_bytes": wal_bytes,
            "wal_mib": wal_bytes as f64 / MIB as f64,
            "child_peak_rss_mib": child_peak_rss_bytes as f64 / MIB as f64,
            "replay_open_ms": open_elapsed.as_secs_f64() * 1_000.0,
            "verification_query_ms": query_elapsed.as_secs_f64() * 1_000.0,
            "ready_ms": (open_elapsed + query_elapsed).as_secs_f64() * 1_000.0,
            "parent_peak_rss_mib": rss::peak_rss_bytes() as f64 / MIB as f64,
            "replayed_records": replayed,
            "acked_batches": acked.len(),
            "child_status": status_text.clone(),
        }))?
    );
    println!(
        "GATE 3 PASS: kill -9 after {}s, {} ACKed batches, all {} ACKed batches complete after WAL replay (replayed_records={replayed}, child_status={status_text})",
        args.kill_after_secs,
        acked.len(),
        acked.len()
    );
    Ok(())
}

fn directory_bytes(path: &std::path::Path) -> Result<u64> {
    let mut total = 0_u64;
    let Ok(entries) = std::fs::read_dir(path) else {
        return Ok(0);
    };
    for entry in entries.flatten() {
        let metadata = entry.metadata()?;
        if metadata.is_file() {
            total = total.saturating_add(metadata.len());
        }
    }
    Ok(total)
}

fn process_peak_rss_bytes(pid: u32) -> u64 {
    let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
        return 0;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let Some(value) = rest.split_whitespace().next() else {
                return 0;
            };
            return value
                .parse::<u64>()
                .map_or(0, |kib| kib.saturating_mul(1024));
        }
    }
    0
}

#[derive(Debug, Args)]
pub struct StatsArgs {
    #[arg(long)]
    pub dir: PathBuf,
}

pub fn run_stats(args: &StatsArgs) -> Result<()> {
    let mut config = PocConfig::new(&args.dir);
    config.read_only = true;
    let db = db::open(&config)?;
    let stats = db.statistics();
    let disk = db.disk_usage_bytes();
    let replayed = db.wal_replayed_records();
    let dir_bytes = dir_size(&args.dir)?;
    println!("{}", serde_json::to_string_pretty(&stats)?);
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "disk_usage_bytes": disk,
            "directory_bytes": dir_bytes,
            "wal_replayed_records": replayed,
        }))?
    );
    db.close()?;
    Ok(())
}

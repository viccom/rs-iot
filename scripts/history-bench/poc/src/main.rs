mod db;
mod gates;
mod rss;
mod util;
mod workload;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "chronix-poc",
    about = "P0 gate harness for the rs-iot Chronix migration"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// §16.1: sustained 100k points/s write benchmark.
    WriteBench(workload::WriteArgs),
    /// §16.2: 200 QPS read benchmark.
    ReadBench(workload::ReadArgs),
    /// §16.3 child: write PerBatch batches until killed.
    CrashChild(workload::CrashChildArgs),
    /// §16.3 parent: kill -9 the child and verify every ACKed batch.
    CrashVerify(workload::CrashVerifyArgs),
    /// §16.4-§16.8: bucket, type, schema-growth, injection, missing-measurement gates.
    GatesFast(gates::FastArgs),
    /// §16.9 scaled retention/compaction gate.
    Retention(gates::RetentionArgs),
    /// Print Chronix statistics for a data directory.
    Stats(workload::StatsArgs),
    /// Run one SQL statement and print the result (diagnostics/EXPLAIN).
    Sql(workload::SqlArgs),
    /// Run the query-builder path for one series (diagnostics).
    Builder(workload::BuilderArgs),
    /// Print segment row-group counts and tag bloom presence.
    SegmentInfo(workload::SegmentInfoArgs),
    /// Read one segment with tag/time predicates (diagnostics).
    SegmentRead(workload::SegmentReadArgs),
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::WriteBench(args) => workload::run_write(&args),
        Command::ReadBench(args) => workload::run_read(&args),
        Command::CrashChild(args) => workload::run_crash_child(&args),
        Command::CrashVerify(args) => workload::run_crash_verify(&args),
        Command::GatesFast(args) => gates::run_fast(&args),
        Command::Retention(args) => gates::run_retention(&args),
        Command::Stats(args) => workload::run_stats(&args),
        Command::Sql(args) => workload::run_sql(&args),
        Command::Builder(args) => workload::run_builder(&args),
        Command::SegmentInfo(args) => workload::run_segment_info(&args),
        Command::SegmentRead(args) => workload::run_segment_read(&args),
    }
}

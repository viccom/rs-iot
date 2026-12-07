# chronix-poc

P0/§16 gate harness for the rs-iot history-engine migration design
(`rs-iot/docs/designs/2026-12-03-history-chronix-migration-design.md`).

This crate is vendored under `rs-iot/scripts/history-bench/poc/` so the
reproducibility harness travels with the repository. It links the maintained
fork at `../../../../chronix-fork/crates/chronix` (`=0.11.0`, upstream base
`aa663c8`) with
`default-features = false, features = ["sql"]`, and exercises the engine through the same shapes the
adapter will use (SQL escaping, `db.schema()` dynamic columns, 4-argument
`time_bucket`, PerBatch writes, partial-insert accounting).

## Build

```sh
cargo build --release -j 2
```

The release build on the 16-core / 31 GiB dev box took **20m44s** with
`lto = "thin"`, `codegen-units = 1`, `-j 2`. Incremental re-links of this
binary take ~7m30s.

## Gates (§16 mapping)

The authoritative P0 results and evidence are in `P0-REPORT.md`.

| Gate | Command |
|---|---|
| 1. 100,001 series × 100k pts/s × 30 min | 4 writers: `write-bench --series 100001 --rate 100000 --duration-secs 1800 --writers 4 --batch-size 5000 ... --gate1`; 50 writers: same with `--writers 50 --batch-size 100 --compaction-concurrency 4 --wal-group-commit-delay-us 5000` |
| 2. 200 QPS read, p99 < 500 ms | `./target/release/chronix-poc read-bench --dir out/fork-c4-50w-b100-d5ms --qps 200 --duration-secs 60 --concurrency 50 --window-ms 3600000 --meta out/fork-c4-50w-b100-d5ms-meta.json --gate2` |
| 2b. 30-min mixed stress (extra) | `read-bench --dir out/fork-c4-50w-b100-d5ms-mixed30 --qps 200 --duration-secs 1800 --concurrency 50 --window-ms 3600000 --meta out/fork-c4-50w-b100-d5ms-meta.json --write-rate 100000 --write-writers 50 --flush-concurrency 4 --compaction-concurrency 4 --wal-group-commit-delay-us 5000 --gate2` (copy the read dataset first; see `P0-REPORT.md`) |
| 3. kill -9, PerBatch ACKed batches survive | `./target/release/chronix-poc crash-verify --dir out/crash --ack-file out/crash.ack --kill-after-secs 8` |
| 4–8. bucket/type/schema/injection/missing | `./target/release/chronix-poc gates-fast --dir out/gates` |
| 9. retention/compaction (scaled) | `./target/release/chronix-poc retention --dir out/retention` |
| 10. Win/macOS/Linux `cargo check` | `cargo check -j 2`; `cargo xwin check --target x86_64-pc-windows-msvc -j 2`; `cargo check --target x86_64-apple-darwin -j 2` |

## Implementation notes

- `write-bench` refuses `batch_size > series / writers`: such a batch
  overwrites the same series at one timestamp, so `accepted` would overstate
  unique series coverage. The formal 50-writer gate uses disjoint per-writer
  ranges and batch 100 (1,000 batches/s); batch 2,000 is the c1 audit shape.
- Boundary measured separately: 50 writers × 100 points (50 ms window, 1,000
  batches/s) without tuning sustains about **93.6k/s** on this disk (3k write
  IOPS, 85% util, CPU only 0.63). With `compaction_concurrency=4` and
  `wal_group_commit_delay=5ms` the same 30-minute workload reaches **99,830/s**
  and 6,563 segments. The delay defaults to 0 in the engine; it is an explicit
  tuning knob.

- 30-minute mixed result on a clean 6,563-segment start after the catalog index
  and batch-registration commits: writes **99,986/s**, **0 errors / 0 rejected**,
  reads **243,086 rows/s**, **191.9 QPS**, p99 **420.6 ms** — mixed SLA PASS.
  A start from 15k segments still degrades (170.3 QPS / 573 ms), which is the
  remaining segment-equilibrium boundary. See `P0-REPORT.md` and
  `../../../../chronix-fork/FORK.md`.

- Memory mapping follows design §8: 35 % memtable, 10 % flush threshold,
  25 % segment cache, 15 % per-query, 10 % max result. Gate 1 used a 4 GiB
  POC budget so the engine, not the adapter, is measured.
- `--flush-threshold-percent` (5..=30, default 10) overrides the memtable flush
  threshold. Starting from the 16k-segment `batch-c8` dataset, a 30-minute
  50-reader + 50-writer run at 25 % reached 184.9 QPS / p99 491 ms / 12,003
  segments / 0 write errors; 30 % caused 16,591 write errors. See P0-REPORT.md
  appendix and rs-iot design §20.10.
- SQL identifiers/literals go through `sql_ident`/`sql_str`; timestamps are
  naive UTC `TIMESTAMP 'YYYY-MM-DDTHH:MM:SS.mmm'` because Chronix stores
  `Timestamp(Nanosecond, None)` and the `time_bucket` UDF signature matches
  that type exactly.
- `downsample_query` first calls `db.schema(metric)`: `None` returns an empty
  result without executing SQL. Field columns are read from the schema so a
  missing `v_bool`/`v_str` column is never referenced.
- Retention is scaled: 10 s shards / 60 s retention stand in for 1 h shards /
  30 days. The assertions are the same: old shards drop, recent reads work,
  the directory shrinks, and read p99 stays far below 500 ms.
- `out/` is generated benchmark data and is not meant for source control.

#!/usr/bin/env bash
# Profile B: POC write/read shape, 1001 measurements / 100001 series.
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

duration=1800
read_duration=1800
rate=100000
read_qps=200
series=100001
measurements=1001
writers=50
batch=100
flush_percent=25
compaction_concurrency=4
tag=profile-b
output=""
allow_glibc=0
while [[ $# -gt 0 ]]; do
    case "$1" in
        --quick) duration=300; read_duration=300; shift ;;
        --duration) duration=$2; shift 2 ;;
        --read-duration) read_duration=$2; shift 2 ;;
        --rate) rate=$2; shift 2 ;;
        --read-qps) read_qps=$2; shift 2 ;;
        --series) series=$2; shift 2 ;;
        --measurements) measurements=$2; shift 2 ;;
        --writers) writers=$2; shift 2 ;;
        --batch) batch=$2; shift 2 ;;
        --flush-percent) flush_percent=$2; shift 2 ;;
        --compaction-concurrency) compaction_concurrency=$2; shift 2 ;;
        --tag) tag=$2; shift 2 ;;
        --out) output=$2; shift 2 ;;
        --allow-glibc) allow_glibc=1; shift ;;
        -h|--help)
            cat <<'EOF'
Usage: run-profile-b.sh [options]
  --quick       300s write + 300s mixed read
  --duration N  write duration seconds (default 1800)
  --read-duration N mixed read duration seconds (default 1800)
  --series N --measurements N --writers N --batch N
  --flush-percent N --compaction-concurrency N
EOF
            exit 0 ;;
        *) die "unknown arg: $1" ;;
    esac
done

JEMALLOC_LIB=$(find_jemalloc || true)
if [[ -z "$JEMALLOC_LIB" && "$allow_glibc" -eq 0 ]]; then
    die "jemalloc not found; set JEMALLOC_LIB or use --allow-glibc"
fi
[[ -n "$output" ]] || output="$OUT_ROOT/$(date +%Y%m%d-%H%M%S)-$tag"
mkdir -p "$output/data" "$output/logs"
LOG_DIR="$output/logs"
write_manifest "$output" "$tag"

if [[ -n "$JEMALLOC_LIB" && "$allow_glibc" -eq 0 ]]; then
    export LD_PRELOAD="$JEMALLOC_LIB"
    export MALLOC_CONF=${MALLOC_CONF:-dirty_decay_ms:3000,muzzy_decay_ms:3000}
fi
export CARGO_TARGET_DIR="$TARGET_DIR"
export CARGO_PROFILE_DEV_DEBUG=line-tables-only

echo "building vendored POC (first release build can take ~20 min)"
run_in_dir "$POC_DIR" cargo build --release -j 2
BIN="$TARGET_DIR/release/chronix-poc"
[[ -x "$BIN" ]] || die "POC binary not found at $BIN"

echo "profile B write: series=$series measurements=$measurements writers=$writers batch=$batch"
set +e
"$BIN" write-bench \
    --dir "$output/data" --series "$series" --measurements "$measurements" \
    --rate "$rate" --duration-secs "$duration" --writers "$writers" \
    --batch-size "$batch" --memory-limit-mb 4096 \
    --flush-threshold-percent "$flush_percent" --flush-concurrency 8 \
    --compaction-concurrency "$compaction_concurrency" \
    --wal-group-commit-delay-us 5000 --wal-size-mb 1024 \
    --clean --gate1 --csv "$output/write.csv" --meta "$output/write-meta.json" \
    2>&1 | tee "$output/write.log"
write_rc=${PIPESTATUS[0]}
set -e

read_rc=1
if [[ "$write_rc" -eq 0 ]]; then
    echo "profile B mixed read: qps=$read_qps duration=${read_duration}s"
    set +e
    "$BIN" read-bench \
        --dir "$output/data" --qps "$read_qps" --duration-secs "$read_duration" \
        --concurrency 50 --window-ms 3600000 --meta "$output/write-meta.json" \
        --csv "$output/read.csv" --gate2 \
        --write-rate "$rate" --write-writers "$writers" --write-batch-size "$batch" \
        --flush-concurrency 8 --compaction-concurrency "$compaction_concurrency" \
        --wal-group-commit-delay-us 5000 \
        2>&1 | tee "$output/read.log"
    read_rc=${PIPESTATUS[0]}
    set -e
fi

echo "write_rc=$write_rc read_rc=$read_rc"
[[ "$write_rc" -eq 0 && "$read_rc" -eq 0 ]]

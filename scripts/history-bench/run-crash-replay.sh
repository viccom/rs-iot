#!/usr/bin/env bash
# POC crash replay: generate a WAL, kill -9 the child, reopen and verify ACKs.
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

wal_mb=128
wal_size_mb=1024
memory_mb=4096
flush_percent=25
tag=crash-replay
output=""
allow_large=0
while [[ $# -gt 0 ]]; do
    case "$1" in
        --wal-mb) wal_mb=$2; shift 2 ;;
        --wal-size-mb) wal_size_mb=$2; shift 2 ;;
        --memory-mb) memory_mb=$2; shift 2 ;;
        --flush-percent) flush_percent=$2; shift 2 ;;
        --tag) tag=$2; shift 2 ;;
        --out) output=$2; shift 2 ;;
        --allow-large-wal) allow_large=1; shift ;;
        -h|--help)
            cat <<'EOF'
Usage: run-crash-replay.sh [options]
  --wal-mb N             kill after N MiB of WAL (default 128)
  --allow-large-wal      required for >=512 MiB; 512 MiB already showed ~10.26 GiB replay peak
  --wal-size-mb N        max single WAL file size (default 1024)
  --memory-mb N          engine memory budget (default 4096)
EOF
            exit 0 ;;
        *) die "unknown arg: $1" ;;
    esac
done

if [[ "$wal_mb" -ge 512 && "$allow_large" -eq 0 ]]; then
    die "refusing >=512 MiB WAL without --allow-large-wal (known replay memory risk)"
fi
[[ -n "$output" ]] || output="$OUT_ROOT/$(date +%Y%m%d-%H%M%S)-$tag"
mkdir -p "$output/data" "$output/logs"
LOG_DIR="$output/logs"
write_manifest "$output" "$tag"
export CARGO_TARGET_DIR="$TARGET_DIR"
export CARGO_PROFILE_DEV_DEBUG=line-tables-only

echo "building vendored POC"
run_in_dir "$POC_DIR" cargo build --release -j 2
BIN="$TARGET_DIR/release/chronix-poc"
[[ -x "$BIN" ]] || die "POC binary not found at $BIN"

echo "crash replay: kill after WAL ${wal_mb} MiB, memory ${memory_mb} MiB"
set +e
"$BIN" crash-verify \
    --dir "$output/data" --ack-file "$output/ack.txt" \
    --kill-after-wal-mb "$wal_mb" --batch-size 1000 \
    --memory-limit-mb "$memory_mb" --flush-threshold-percent "$flush_percent" \
    --wal-size-mb "$wal_size_mb" --maintenance-secs 5 \
    2>&1 | tee "$output/crash.log"
rc=${PIPESTATUS[0]}
set -e
echo "crash_replay_rc=$rc"
exit "$rc"

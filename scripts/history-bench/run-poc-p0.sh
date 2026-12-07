#!/usr/bin/env bash
# Run the vendored Chronix POC gates (fast/retention/crash; optionally 30m load).
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

full=0
output=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --full) full=1; shift ;;
        --out) output=$2; shift 2 ;;
        -h|--help)
            cat <<'EOF'
Usage: run-poc-p0.sh [--full] [--out DIR]
  default: gates-fast + retention + short crash-verify
  --full: additionally run the 30-minute 100k/s write gate and 60s read gate
EOF
            exit 0 ;;
        *) die "unknown arg: $1" ;;
    esac
done
[[ -n "$output" ]] || output="$OUT_ROOT/$(date +%Y%m%d-%H%M%S)-poc-p0"
mkdir -p "$output" "$output/logs"
LOG_DIR="$output/logs"
write_manifest "$output" "poc-p0"
export CARGO_TARGET_DIR="$TARGET_DIR"
export CARGO_PROFILE_DEV_DEBUG=line-tables-only

echo "building vendored POC"
run_in_dir "$POC_DIR" cargo build --release -j 2
BIN="$TARGET_DIR/release/chronix-poc"
[[ -x "$BIN" ]] || die "POC binary not found at $BIN"

fail=0
run_step gates-fast "$BIN" gates-fast --dir "$output/gates" || fail=1
run_step retention "$BIN" retention --dir "$output/retention" || fail=1
run_step crash-short "$BIN" crash-verify --dir "$output/crash" \
    --ack-file "$output/crash.ack" --kill-after-secs 8 || fail=1
if [[ "$full" -eq 1 ]]; then
    run_step write-30m "$BIN" write-bench \
        --dir "$output/write-30m" --series 100001 --measurements 1000 \
        --rate 100000 --duration-secs 1800 --writers 50 --batch-size 100 \
        --memory-limit-mb 4096 --flush-threshold-percent 25 \
        --flush-concurrency 8 --compaction-concurrency 4 \
        --wal-group-commit-delay-us 5000 --wal-size-mb 1024 \
        --clean --gate1 --csv "$output/write-30m.csv" \
        --meta "$output/write-30m-meta.json" || fail=1
    run_step read-60s "$BIN" read-bench \
        --dir "$output/write-30m" --qps 200 --duration-secs 60 \
        --concurrency 50 --window-ms 3600000 --meta "$output/write-30m-meta.json" \
        --gate2 --csv "$output/read-60s.csv" || fail=1
fi
exit "$fail"

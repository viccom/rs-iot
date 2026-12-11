#!/usr/bin/env bash
# Profile A soak: rs-iot embedded Chronix, 154 series, 50 writers + 50 readers.
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

duration=7200
rate=80000
read_qps=250
tag=profile-a
allow_glibc=0
output=""
trace=0
while [[ $# -gt 0 ]]; do
    case "$1" in
        --quick) duration=60; shift ;;
        --duration) duration=$2; shift 2 ;;
        --rate) rate=$2; shift 2 ;;
        --read-qps) read_qps=$2; shift 2 ;;
        --tag) tag=$2; shift 2 ;;
        --out) output=$2; shift 2 ;;
        --trace) trace=1; shift ;;
        --allow-glibc) allow_glibc=1; shift ;;
        -h|--help)
            cat <<'EOF'
Usage: run-profile-a.sh [options]
  --quick             60s smoke instead of 2h
  --duration SECS     soak duration (default 7200)
  --rate ROWS/S       write rate (default 80000; use 100000 for headroom probe)
  --read-qps N        reader QPS (default 250)
  --out DIR           result directory (default $RSIOT_HISTORY_BENCH_OUT/<timestamp>-profile-a)
  --tag NAME          result label
  --trace              enable Chronix debug tracing
  --allow-glibc       allow running without jemalloc (not equivalent to the passing 2h)
EOF
            exit 0 ;;
        *) die "unknown arg: $1" ;;
    esac
done

JEMALLOC_LIB=$(find_jemalloc || true)
if [[ -z "$JEMALLOC_LIB" && "$allow_glibc" -eq 0 ]]; then
    die "jemalloc not found; set JEMALLOC_LIB or use --allow-glibc (not equivalent to the accepted 2h run)"
fi
[[ -n "$output" ]] || output="$OUT_ROOT/$(date +%Y%m%d-%H%M%S)-$tag"
mkdir -p "$output/data" "$output/logs"
LOG_DIR="$output/logs"
write_manifest "$output" "$tag"

export CARGO_TARGET_DIR="$TARGET_DIR"
export CARGO_PROFILE_DEV_DEBUG=line-tables-only
export RSIOT_CHRONIX_SOAK_SECS="$duration"
export RSIOT_CHRONIX_SOAK_WRITE_RATE="$rate"
export RSIOT_CHRONIX_SOAK_READ_QPS="$read_qps"
export RSIOT_CHRONIX_SOAK_DIR="$output/data"
export RSIOT_CHRONIX_SOAK_CSV="$output/profile-a.csv"
export RSIOT_CHRONIX_SOAK_FLUSH_PERCENT=15
export RSIOT_CHRONIX_SOAK_BATCH_MAX=8192
# Keep the established profile defaults, but allow an explicit drill to make
# compaction deliberately lag so the backpressure column is exercised.
export RSIOT_CHRONIX_SOAK_COMPACTION_CONCURRENCY="${RSIOT_CHRONIX_SOAK_COMPACTION_CONCURRENCY:-8}"
export RSIOT_CHRONIX_SOAK_COMPACTION_TRIGGER="${RSIOT_CHRONIX_SOAK_COMPACTION_TRIGGER:-4}"
export RSIOT_CHRONIX_SOAK_MAX_UNFLUSHED_AGE_SECS="${RSIOT_CHRONIX_SOAK_MAX_UNFLUSHED_AGE_SECS:-60}"
export RSIOT_CHRONIX_SOAK_COMPACTION_STRATEGY=size-tiered
# Keep the drill knobs addressable from the shell. `SOAK_TRACE`/`SOAK_LOG`
# must be exported before the test process starts; the test only installs a
# tracing subscriber when `SOAK_TRACE=1`. The 10h run's 2,934 compaction
# failures left no reason in the log because neither was set.
export RSIOT_CHRONIX_SOAK_TRACE="${RSIOT_CHRONIX_SOAK_TRACE:-1}"
export RSIOT_CHRONIX_SOAK_LOG="${RSIOT_CHRONIX_SOAK_LOG:-chronix=warn,chronix_engine=warn}"
export RSIOT_CHRONIX_SOAK_SIZE_TIER_THRESHOLD="${RSIOT_CHRONIX_SOAK_SIZE_TIER_THRESHOLD:-2}"
export RSIOT_CHRONIX_SOAK_COMPACTION_SIZE_TIER_THRESHOLD="$RSIOT_CHRONIX_SOAK_SIZE_TIER_THRESHOLD"
export RSIOT_CHRONIX_SOAK_COMPACTION_MAX_TASKS=192
export RSIOT_CHRONIX_SOAK_PASS_BUDGET_SECS=300
export RSIOT_CHRONIX_SOAK_MAINTENANCE_SECS=5

# Short smoke is for wiring/observability only. The full 2h run must keep the
# strict steady-state write gate enabled.
if [[ "$duration" -lt 300 ]]; then
    export RSIOT_CHRONIX_SOAK_ALLOW_SHORT=1
fi

echo "profile A: rate=$rate duration=${duration}s read_qps=$read_qps"
echo "out=$output"
echo "data=$output/data"
echo "csv=$RSIOT_CHRONIX_SOAK_CSV"
echo "jemalloc=${JEMALLOC_LIB:-<glibc fallback>}"

echo "building profile A release test binary"
set +e
(cd "$RSIOT_ROOT" && cargo test --release -j 2 --features history \
    --test history_chronix_profile_a_soak --no-run --message-format=json) \
    > "$output/build.json" 2> "$output/build.log"
build_rc=$?
set -e
if [[ "$build_rc" -ne 0 ]]; then
    tail -n 30 "$output/build.log"
    echo "build_rc=$build_rc"
    exit "$build_rc"
fi
BIN=$(python3 - "$output/build.json" <<'PY'
import json, sys
for line in open(sys.argv[1], errors="replace"):
    try:
        obj = json.loads(line)
    except Exception:
        continue
    target = obj.get("target") or {}
    if obj.get("executable") and target.get("name") == "history_chronix_profile_a_soak":
        print(obj["executable"])
PY
)
[[ -n "$BIN" && -x "$BIN" ]] || die "could not find profile A test binary in $output/build.json"

if [[ -n "$JEMALLOC_LIB" && "$allow_glibc" -eq 0 ]]; then
    export LD_PRELOAD="$JEMALLOC_LIB"
    export MALLOC_CONF=${MALLOC_CONF:-dirty_decay_ms:3000,muzzy_decay_ms:3000}
fi
echo "binary=$BIN"
set +e
"$BIN" --ignored --nocapture 2>&1 | tee "$output/profile-a.log"
test_rc=${PIPESTATUS[0]}
set -e

gate_rc=0
if [[ -s "$RSIOT_CHRONIX_SOAK_CSV" ]]; then
    gate_args=("$RSIOT_CHRONIX_SOAK_CSV" "$output/profile-a.log")
    [[ "$duration" -lt 300 ]] && gate_args+=(--allow-short)
    python3 "$TOOLS_DIR/offline_gates.py" "${gate_args[@]}" \
        > "$output/offline-gates.txt" 2>&1 || gate_rc=$?
    tail -n 30 "$output/offline-gates.txt"
else
    echo "WARN: no CSV produced; offline gates not run" | tee "$output/offline-gates.txt"
    gate_rc=1
fi

echo "test_rc=$test_rc gate_rc=$gate_rc"
[[ "$test_rc" -eq 0 && "$gate_rc" -eq 0 ]]

#!/usr/bin/env bash
# Shared paths and helpers for the Chronix history-bench harness.
# This file is sourced by the run-*.sh scripts; it does not perform work itself.

set -euo pipefail

HISTORY_BENCH_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
RSIOT_ROOT=$(cd "$HISTORY_BENCH_DIR/../.." && pwd)
IOT_ROOT=$(cd "$RSIOT_ROOT/.." && pwd)
FORK_ROOT=${CHRONIX_FORK_DIR:-$IOT_ROOT/chronix-fork}
LUX_ROOT=${LUX_DIR:-$IOT_ROOT/lux}
POC_DIR="$HISTORY_BENCH_DIR/poc"
TOOLS_DIR="$HISTORY_BENCH_DIR/tools"
# Keep benchmark artifacts inside the workspace; the user's home directory is
# not a result store.
OUT_ROOT=${RSIOT_HISTORY_BENCH_OUT:-$IOT_ROOT/chronix-test-artifacts/history-bench-runs}
TARGET_DIR=${CARGO_TARGET_DIR:-$RSIOT_ROOT/target}

die() {
    echo "ERROR: $*" >&2
    exit 1
}

need_file() {
    [[ -e "$1" ]] || die "missing $1"
}

need_cmd() {
    command -v "$1" >/dev/null 2>&1 || die "missing command: $1"
}

find_jemalloc() {
    if [[ -n "${JEMALLOC_LIB:-}" ]]; then
        [[ -f "$JEMALLOC_LIB" ]] && { printf '%s\n' "$JEMALLOC_LIB"; return 0; }
        return 1
    fi
    local candidate
    for candidate in \
        /lib/x86_64-linux-gnu/libjemalloc.so.2 \
        /usr/lib/x86_64-linux-gnu/libjemalloc.so.2 \
        /usr/local/lib/libjemalloc.so.2; do
        [[ -f "$candidate" ]] && { printf '%s\n' "$candidate"; return 0; }
    done
    if command -v ldconfig >/dev/null 2>&1; then
        candidate=$(ldconfig -p 2>/dev/null | awk '/libjemalloc\.so\.2/{print $NF; exit}')
        [[ -n "$candidate" && -f "$candidate" ]] && { printf '%s\n' "$candidate"; return 0; }
    fi
    return 1
}

write_manifest() {
    local out_dir=$1
    local name=${2:-run}
    mkdir -p "$out_dir"
    {
        echo "name=$name"
        echo "timestamp=$(date -Is)"
        echo "host=$(hostname 2>/dev/null || true)"
        echo "uname=$(uname -a 2>/dev/null || true)"
        echo "nproc=$(nproc 2>/dev/null || true)"
        echo "rustc=$(rustc --version 2>/dev/null || true)"
        echo "cargo=$(cargo --version 2>/dev/null || true)"
        echo "python3=$(python3 --version 2>/dev/null || true)"
        echo "rsiot_commit=$(git -C "$RSIOT_ROOT" rev-parse HEAD 2>/dev/null || true)"
        echo "chronix_commit=$(git -C "$FORK_ROOT" rev-parse HEAD 2>/dev/null || echo unavailable)"
        echo "lux_commit=$(git -C "$LUX_ROOT" rev-parse HEAD 2>/dev/null || echo unavailable)"
        echo "target_dir=$TARGET_DIR"
        echo "jemalloc=${JEMALLOC_LIB:-}"
        echo "--- memory ---"
        free -h 2>/dev/null || true
        echo "--- disk ($out_dir) ---"
        df -h "$out_dir" 2>/dev/null || true
        echo "--- block devices ---"
        lsblk -d -o NAME,ROTA,SIZE,TRAN,MODEL 2>/dev/null || true
    } > "$out_dir/manifest.txt"
}

run_step() {
    local label=$1
    shift
    local log="$LOG_DIR/$label.log"
    mkdir -p "$LOG_DIR"
    if "$@" >"$log" 2>&1; then
        echo "[PASS] $label"
        tail -n 2 "$log" | sed 's/^/    /'
        return 0
    fi
    local rc=$?
    echo "[FAIL] $label (rc=$rc) log=$log"
    tail -n 25 "$log" | sed 's/^/    /'
    return "$rc"
}

run_in_dir() {
    local dir=$1
    shift
    (cd "$dir" && "$@")
}

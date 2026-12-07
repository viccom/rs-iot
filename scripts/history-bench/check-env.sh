#!/usr/bin/env bash
# Fail-fast environment check for the Chronix history harness.
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

allow_glibc=0
check_ports=0
while [[ $# -gt 0 ]]; do
    case "$1" in
        --allow-glibc) allow_glibc=1; shift ;;
        --ports) check_ports=1; shift ;;
        -h|--help)
            sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
            exit 0 ;;
        *) die "unknown arg: $1" ;;
    esac
done

need_cmd rustc
need_cmd cargo
need_cmd git
need_cmd python3
need_file "$RSIOT_ROOT/Cargo.toml"
need_file "$FORK_ROOT/crates/chronix/Cargo.toml"
need_file "$LUX_ROOT/Cargo.toml"
need_file "$RSIOT_ROOT/tests/history_chronix_profile_a_soak.rs"
need_file "$RSIOT_ROOT/tests/history_chronix_full_app_e2e.rs"

need_rust=1.95
have_rust=$(rustc --version | awk '{print $2}')
if ! printf '%s\n%s\n' "$need_rust" "$have_rust" | sort -V -C; then
    die "rustc $have_rust < required $need_rust (chronix 0.11 requires >=1.95)"
fi

JEMALLOC_LIB=$(find_jemalloc || true)
if [[ -z "$JEMALLOC_LIB" && "$allow_glibc" -eq 0 ]]; then
    die "jemalloc not found; install libjemalloc2 or set JEMALLOC_LIB (use --allow-glibc only for quick/fallback runs)"
fi

echo "repo:        $RSIOT_ROOT"
echo "fork:        $FORK_ROOT"
echo "lux:         $LUX_ROOT"
echo "rustc:       $have_rust"
echo "jemalloc:    ${JEMALLOC_LIB:-<glibc fallback>}"
echo "target:      $TARGET_DIR"
echo "out root:    $OUT_ROOT"
echo "cpu/mem:     $(nproc) vCPU / $(free -h | awk 'NR==2{print $2}')"

if [[ "$check_ports" -eq 1 ]]; then
    for port in 21000 21001; do
        if ss -ltn "( sport = :$port )" 2>/dev/null | grep -q LISTEN; then
            echo "WARN: port $port already listening" >&2
        else
            echo "port $port: free"
        fi
    done
fi

echo "OK: environment prerequisites present"

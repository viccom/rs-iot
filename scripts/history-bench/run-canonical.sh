#!/usr/bin/env bash
# Canonical compile/test/clippy/fmt/docs gates for the Chronix history path.
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

quick=0
output=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --quick) quick=1; shift ;;
        --out) output=$2; shift 2 ;;
        -h|--help)
            cat <<'EOF'
Usage: run-canonical.sh [--quick] [--out DIR]
  default: chronix lib + engine catalog + full fork triple + rs-iot lib
           + clippy + fmt + docs (+ doc symbol audit)
  --quick: skip the long fork triple, keep the targeted/critical gates
EOF
            exit 0 ;;
        *) die "unknown arg: $1" ;;
    esac
done
[[ -n "$output" ]] || output="$OUT_ROOT/$(date +%Y%m%d-%H%M%S)-canonical"
mkdir -p "$output" "$output/logs"
LOG_DIR="$output/logs"
write_manifest "$output" "canonical"
export CARGO_TARGET_DIR="$TARGET_DIR"
export CARGO_PROFILE_DEV_DEBUG=line-tables-only

fail=0
run_step chronix-lib run_in_dir "$FORK_ROOT" cargo test -j 2 -p chronix --lib || fail=1
run_step engine-catalog run_in_dir "$FORK_ROOT" cargo test -j 2 -p chronix-engine --lib index::catalog || fail=1
if [[ "$quick" -eq 0 ]]; then
    run_step fork-triple run_in_dir "$FORK_ROOT" cargo test -j 2 \
        -p chronix-core -p chronix-engine -p chronix || fail=1
fi
run_step rsiot-lib run_in_dir "$RSIOT_ROOT" cargo test -j 2 --features history --lib || fail=1
run_step clippy run_in_dir "$RSIOT_ROOT" cargo clippy -j 2 --all-features --all-targets -- -D warnings || fail=1
run_step fmt-rsiot run_in_dir "$RSIOT_ROOT" cargo fmt --all --check || fail=1
run_step fmt-fork run_in_dir "$FORK_ROOT" cargo fmt --all --check || fail=1
run_step docs run_in_dir "$RSIOT_ROOT" python3 scripts/check_docs.py || fail=1
if [[ -x "$TOOLS_DIR/doc_symbol_audit.sh" ]]; then
    run_step doc-symbols bash "$TOOLS_DIR/doc_symbol_audit.sh" \
        rs-iot/docs/designs/2026-12-05-history-chronix-memory-and-segment-convergence-plan.md || fail=1
fi
echo "canonical_results=$output fail=$fail"
exit "$fail"

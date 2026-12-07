#!/usr/bin/env bash
# One-command smoke: environment + quick canonical gates + 60s profile A.
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

out=$OUT_ROOT/$(date +%Y%m%d-%H%M%S)-quick
bash "$HISTORY_BENCH_DIR/check-env.sh"
bash "$HISTORY_BENCH_DIR/run-canonical.sh" --quick --out "$out/canonical"
bash "$HISTORY_BENCH_DIR/run-profile-a.sh" --quick --out "$out/profile-a"
echo "quick smoke complete: $out"

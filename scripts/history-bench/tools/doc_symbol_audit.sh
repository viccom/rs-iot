#!/bin/bash
# Audit design docs: every identifier and absolute path they cite must be real.
#
# Why this exists: three separate times this migration cited a test or function
# name that did not exist in the code (renamed-away names), and once cited a soak
# data directory whose trailing digits were wrong. Prose review does not catch
# either; only resolving them against the tree does.
#
# Usage: doc_symbol_audit.sh [doc...]      (paths relative to the repo parent)
# Exit 1 if anything is unresolved. A gate that cannot fail is decoration -- the
# same defect DEV-4 found in the soak's RSS-growth check.
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd) || exit 2
PARENT=$(dirname "$ROOT")
cd "$PARENT" || exit 2

# The gate tools live outside the repo on purpose (they are throwaway harness
# code the plan cites by name), but they are real source and their symbols must
# resolve -- `strip_comments` was reported MISSING until this scope entry was
# added. Whitelisting a symbol that merely lives out of scope would have
# disabled the check for every future tool helper.
SCOPE=(chronix-fork/crates rs-iot/src rs-iot/tests
       rs-iot/scripts/history-bench/poc/src rs-iot/scripts/history-bench/tools)

# Three categories, deliberately NOT merged -- they mean different things.
#  NONCODE  = real things that are not Rust symbols in SCOPE: test *target* file
#             names, external APIs, metric/label names, shell variables.
#  RETIRED  = identifiers the doc quotes ON PURPOSE as "this name is gone / was
#             renamed". Only belongs here if the doc carries a nearby
#             '已改名 / 不存在 / →' annotation. When you rename again: put the OLD
#             name here AND keep that annotation.
#  PENDING  = artifacts a queued stage has not produced yet. Citing them is only
#             honest because the doc says "尚未开始" in words. Drain this list as
#             stages land -- leaving it populated quietly disables the check.
#  RETIRED_PATHS = absolute paths the doc quotes ON PURPOSE as "this file does not
#             exist / was my mistake". Same rule as RETIRED: requires a nearby
#             "不存在 / 假的 / 已删" annotation in the doc.
NONCODE='mallinfo2|stats_print|nproc|justfile|machine_profile|query_memory_budget|chronix_legacy_compaction|execution_results|monitor_write|memory_used_bytes|history_read_e2e|history_write_e2e|read_under_maintenance|restart_invariants|write_after_freeze|replay_memory_bound|profile_a_soak|dev9_check|offline_gates|doc_symbol_audit|pgscan_direct|allocstall[a-z0-9_]*|pswpin|pswpout|oom_kill|memory_events|vmstat|smaps_rollup|rc_[a-z0-9_]+|guard|rssgate_note|redundant_locals|useless_vec|unused_imports'
RETIRED='estimated_decoded_bytes|decoded_bytes_of|split_by_decoded_bytes|split_by_input_bytes|insert_gate|the_input_cap_is_budgeted_on_decoded_bytes_not_compressed_size|a_cap_smaller_than_one_segment_still_emits_every_segment|a_cap_too_small_for_the_group_never_emits_no_op_single_segment_tasks|a_split_group_keeps_at_least_two_segments_in_every_task|chronix_app_fanout_to_rest_history'
RETIRED_PATHS='/tmp/run_stage10_15k\.sh|/tmp/chronix-fork-(fulltest|clippy)-s3-20261205\.log|/tmp/chronix-dev1239-20261207-041151\.patch|/tmp/chronix-dev12-20261207-004929\.patch|/tmp/rsiot-dev12-20261207-004929\.patch|/tmp/chronix-pre-s3-3d-20261206-141234\.patch|/tmp/rsiot-pre-s3-3d-20261206-141234\.patch'
RETIRED_DIRS='profile-a-1796470624109|profile-a-1796482036774|profile-a-1796485211336|profile-a-1796487023592|profile-a-1796495326097|profile-a-1796497789824|profile-a-1796500266143|profile-a-1796508288567|profile-a-1796510105305|profile-a-1796526502756|profile-a-1796534417420|profile-a-1796535721096|profile-a-1796539984979|profile-a-1796540603919|profile-a-1796559488046|profile-a-1796561311462|profile-a-1796571454140|profile-a-1796581166494|profile-a-1796582976499|profile-a-1796584786251'
PENDING_PATHS='/tmp/s4c-rssgate\.log|/tmp/s4c-gendrift\.log|/tmp/s4c-config\.log|/tmp/s4c-rclippy\.log|/tmp/s4c-rfmt\.log|/tmp/stage4c[^ ]*|/tmp/s5-[^ ]*'
# PENDING_SYMBOLS = identifiers a design PROPOSES but the code does not have yet.
# Citing one is honest only while the doc says "未开始" in words; drain this list
# as the proposal lands. Current entries: the 2026-12-09 data-model design's
# proposed [history] keys (§9.2), one proposed metric (§10.2) and one formula variable (§4.1),
# all unimplemented.
PENDING_SYMBOLS='max_unflushed_age_secs|memtable_memory_percent|segment_cache_percent|per_query_memory_percent|query_result_percent|compaction_backpressure_threshold|rs_iot_history_engine_compaction_backpressure_active|bytes_per_point'

missing=0
for D in "${@:-rs-iot/docs/designs/2026-12-05-history-chronix-memory-and-segment-convergence-plan.md}"; do
  [ -r "$D" ] || { echo "  UNREADABLE DOC $D"; missing=$((missing+1)); continue; }

  ids=$(grep -ohE '`[a-z][a-z0-9_]{8,}(\(\))?`' "$D" | tr -d '`' | sed 's/()$//' | sort -u)
  for id in $ids; do
    case "$id" in *$'\n'*) ;; esac
    printf '%s\n' "$id" | grep -qE "^($NONCODE)$" && continue
    printf '%s\n' "$id" | grep -qE "^($RETIRED)$" && continue
    printf '%s\n' "$id" | grep -qE "^($PENDING_SYMBOLS)$" && { echo "  PENDING SYMBOL $id"; continue; }
    grep -rqs --exclude-dir=target --exclude-dir=.git -- "$id" "${SCOPE[@]}" && continue
    # Test targets and modules live only as file names, never as a string inside
    # a file -- check each candidate separately (`ls a b` exits non-zero if
    # EITHER is missing, so a multi-argument ls can never "find" one file).
    found=0
    for cand in "rs-iot/tests/$id.rs" "rs-iot/src/$id.rs" \
                "chronix-fork/crates/$id/lib.rs" "tsdb-research/chronix-poc/src/$id.rs"; do
      [ -e "$cand" ] && { found=1; break; }
    done
    if [ "$found" -eq 0 ]; then
      for cand in rs-iot/src/*/"$id".rs chronix-fork/crates/*/src/"$id".rs \
                  chronix-fork/crates/*/src/*/"$id".rs; do
        [ -e "$cand" ] && { found=1; break; }
      done
    fi
    [ "$found" -eq 1 ] && continue
    echo "  MISSING SYMBOL $id"
    missing=$((missing+1))
  done

  paths=$(grep -ohE "/tmp/[A-Za-z0-9._*{}-]+\.(csv|log|patch|py|sh|tar\.gz)" "$D" | sort -u)
  for f in $paths; do
    case "$f" in "/tmp/...patch") continue ;; esac   # wildcard in prose
    printf '%s\n' "$f" | grep -qE "^($RETIRED_PATHS)$" && { echo "  RETIRED PATH $f"; continue; }
    printf '%s\n' "$f" | grep -qE "^($PENDING_PATHS)$" && { echo "  PENDING $f"; continue; }
    [ -e "$f" ] || { echo "  MISSING PATH $f"; missing=$((missing+1)); }
  done

  dirs=$(grep -ohE "profile-a-[0-9]{10,}" "$D" | sort -u)
  for d in $dirs; do
    printf '%s\n' "$d" | grep -qE "^($RETIRED_DIRS)$" && { echo "  RETIRED DIR $d"; continue; }
    [ -d "rs-iot/data/chronix-staging/$d" ] || { echo "  MISSING DIR $d"; missing=$((missing+1)); }
  done
done

echo "doc_symbol_audit: missing=$missing"
[ "$missing" -eq 0 ]

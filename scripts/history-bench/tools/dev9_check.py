#!/usr/bin/env python3
"""Report whether DEV-9's footprint basis took effect, and whether it bound.

DEV-9 changed `compaction_inflight` from compressed bytes (~8 MiB/pass measured
on profile A) to the estimated decoded working set (~700-1700 MiB). This prints
the observed magnitude plus the truncation signals, so a 30-min run cannot be
mistaken for evidence about binding.
"""
import csv, statistics as st, sys

# A missing/unreadable CSV is a HARNESS failure, not a benign "no data" case:
# silently exiting 0 let stage6 sail past the one check that reports whether
# DEV-9's new basis took effect (DEV-13). Distinguish the exit codes so the
# caller can tell "no argument" (2) from "no CSV" (3) from "CSV without the
# column/samples" (1).
if len(sys.argv) < 2:
    print("  dev9_check: usage: dev9_check.py <csv> [tag] [budget]", file=sys.stderr)
    raise SystemExit(2)
path, tag, budget = (sys.argv[1:] + ["", "", ""])[:3]
MB = 1048576.0
try:
    rows = list(csv.DictReader(open(path)))
except OSError as exc:
    print("  dev9_check: CANNOT READ %s: %s" % (path, exc), file=sys.stderr)
    raise SystemExit(3)
if not rows or "compaction_inflight" not in rows[0]:
    print("  dev9_check: no inflight column in %s (empty or pre-DEV-9 CSV?)" % path,
          file=sys.stderr)
    raise SystemExit(1)
run_only = [x for x in rows if x["compaction_running"] == "1"]
g = [float(x["compaction_inflight"]) / MB for x in run_only]
defr = [int(float(x["compaction_deferred_tasks"])) for x in rows]
pend = [int(float(x["compaction_pending_tasks"])) for x in rows]
grp = [int(float(x["max_group"])) for x in rows]
if not g:
    print("  dev9_check: %s had no in-pass samples (compaction_running never 1)" % tag,
          file=sys.stderr)
    raise SystemExit(1)
# Basis discriminator. The two bases differ by ~134x for the same work
# (compressed ~1.4 B/row vs footprint 188 B/row), so the 100 MiB cut point sits
# between them. Known fragility: a footprint-basis pass over only ~154 tiny
# groups (>= ~1000 rows/segment) could land near 55 MiB and read as "old".
# Profile A measured 8 MiB (3B, old) vs >=296 MiB (predicted new), so 100 MiB
# keeps ~37x headroom above old and ~3x below the predicted new minimum.
# If this ever reports COMPRESSED for a post-DEV-9 binary, do not trust the
# label -- read the raw number printed on the line above.
basis = "FOOTPRINT (new)" if st.median(g) > 100 else "COMPRESSED (old)"
print("  dev9_check[%s budget=%s]" % (tag, budget))
print("    inflight during pass: median %.0f MiB max %.0f MiB  => basis=%s" % (
    st.median(g), max(g), basis))
print("    deferred: max %d  nonzero_samples=%d/%d" % (
    max(defr), sum(1 for d in defr if d > 0), len(defr)))
print("    pending tasks: median %.0f max %d" % (st.median(pend), max(pend)))
print("    max_group: median %d max %d" % (st.median(grp), max(grp)))
if st.median(g) <= 100:
    print("    WARNING: still reporting compressed bytes -- DEV-9 not in this binary")

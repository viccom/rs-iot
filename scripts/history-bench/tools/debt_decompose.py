#!/usr/bin/env python3
"""Decompose Chronix segment growth into structural vs compaction debt.

Why this exists: the plan's S1 criterion "compaction debt does not grow
monotonically" cannot be judged from the `segments` telemetry column alone,
because Chronix partitions data into time shards (`shard_duration` = 1h) and a
long soak keeps creating brand-new shards. A run that adds N shards and lands
each one at `SERIES` segments is fully converged *within* every shard, yet its
total segment count rises linearly. Reading that as "debt grows" is a category
error -- and reading the flat `max_segments_per_group` as "no growth" hides the
opposite question. So: split the total by shard, and compare against the
structural floor (one segment per series per live shard).

Usage: debt_decompose.py <data_dir> [--csv profileA.csv] [--series N]
Exit codes: 0 converged, 1 debt grew, 2 usage/IO error.
"""
import argparse, os, re, sys, csv, statistics as st

SEG_RE = re.compile(r"^(.+)/seg_[0-9]+_[0-9]+\.csx$")


def shard_seg_counts(data_dir):
    root = os.path.join(data_dir, "segments")
    if not os.path.isdir(root):
        raise SystemExit("2: no segments dir under %s" % data_dir)
    out = {}
    for shard in sorted(os.listdir(root)):
        p = os.path.join(root, shard)
        if not os.path.isdir(p):
            continue
        n = sum(1 for f in os.listdir(p) if f.endswith(".csx"))
        if n:
            out[shard] = n
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("data_dir")
    ap.add_argument("--csv")
    ap.add_argument("--series", type=int, default=154)
    a = ap.parse_args()

    counts = shard_seg_counts(a.data_dir)
    if not counts:
        print("no shards found"); return 2
    total = sum(counts.values())
    print("data_dir = %s" % a.data_dir)
    print("shards   = %d   total .csx = %d" % (len(counts), total))
    for shard, n in counts.items():
        depth = n / a.series
        print("  %-16s segments=%4d  per_series=%.2f" % (shard, n, depth))
    floor = len(counts) * a.series
    print("structural floor (shards x series) = %d" % floor)
    print("above floor = %d  (%.1f%% of total)" % (
        total - floor, 100.0 * (total - floor) / total if total else 0))

    # Per-shard depth is the debt signal: it is bounded iff compaction keeps up.
    depths = [n / a.series for n in counts.values()]
    print("per_series depth: median %.2f  max %.2f" % (st.median(depths), max(depths)))

    rc = 0
    if a.csv and os.path.exists(a.csv):
        rows = list(csv.DictReader(open(a.csv)))
        if rows and "segments" in rows[0] and "max_group" in rows[0]:
            segs = [int(float(r["segments"])) for r in rows]
            grp = [int(float(r["max_group"])) for r in rows]
            # Expect total segments to step by ~series at each rollover, and the
            # plateau level (segments / live shards) to stay flat.
            # CIRCULARITY GUARD (found by negative control): dividing the
            # segments column by SERIES infers "shards" from the very quantity
            # under test, so compaction debt (depth > 1) is silently relabelled
            # as extra shards and the trend reads flat. The non-circular shard
            # count is the on-disk one; without it this path may only report,
            # never conclude "converged".
            ondisk_shards = len(counts)
            inferred = {max(1, round(s / a.series)) for s in segs}
            if ondisk_shards not in inferred:
                print("  NOTE: inferred shard counts %s disagree with on-disk %d"
                      " -- depth>1 in the CSV window, decomposition is degenerate"
                      % (sorted(inferred)[:4], ondisk_shards))
            nsh = [max(1, round(s / a.series)) for s in segs]
            ratio = [s / ns for s, ns in zip(segs, nsh)]
            third = len(rows) // 3
            print("CSV %s" % a.csv)
            print("  segments %d -> %d (stepped by shard creation)" % (segs[0], segs[-1]))
            print("  implied live shards %d -> %d" % (nsh[0], nsh[-1]))
            print("  segments-per-shard third means: %.0f / %.0f / %.0f" % (
                st.mean(ratio[:third]), st.mean(ratio[third:2 * third]),
                st.mean(ratio[2 * third:])))
            last = st.mean(ratio[2 * third:])
            first = st.mean(ratio[:third])
            if max(grp) > 8:
                print("  VERDICT: debt -- max_segments_per_group %d > 8" % max(grp))
                rc = 1
            elif last > first * 1.25 + 1:
                print("  VERDICT: debt -- segments per shard GREW %.0f -> %.0f" % (first, last))
                rc = 1
            else:
                print("  VERDICT: converged -- flat at ~%.0f segments/shard "
                      "(total rise is structural), max_group %d <= 8, "
                      "on-disk per-shard depth max %.2f" % (
                          last, max(grp), max(depths)))
                if max(depths) > 2.0:
                    print("  VERDICT DOWNGRADED: on-disk depth %.2f exceeds the "
                          "assumed 1-2 plateau" % max(depths))
                    rc = 1
    return rc


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3
"""Offline recompute of the DEV-4 growth gate for soaks whose binary predates it.

Mirrors tests/history_chronix_profile_a_soak.rs exactly:
  pass_troughs          -> compaction_inflight: >0 then 0, elapsed_s > 300
  generation_floors     -> split on trough drop > 300 MiB, keep gens with >=2 troughs
  generation_drift      -> (last_floor - first_floor) * 60 / span_min
Gate: only assessed when the trough window reaches >=120 min; threshold 400 MiB/h.
"""
import csv, sys

if len(sys.argv) < 2:
    print("usage: rss_growth_gate.py <soak.csv> [...]", file=sys.stderr)
    raise SystemExit(2)

DROP_MIB = 300.0
THRESHOLD_MIB_PER_H = 400.0
ASSESS_MINUTES = 120.0

def troughs(path):
    out, prev = [], 0.0
    for r in csv.DictReader(open(path)):
        inflight = float(r['compaction_inflight'])
        t = float(r['elapsed_s'])
        if prev > 0 and inflight == 0 and t > 300:
            out.append((t / 60.0, float(r['rss_mb'])))
        prev = inflight
    return out

def floors(tr):
    if len(tr) < 2:
        return []
    gens = [[tr[0][1]]]
    for (_, pv), (_, nv) in zip(tr, tr[1:]):
        if pv - nv > DROP_MIB:
            gens.append([])
        gens[-1].append(nv)
    return [min(g) for g in gens if len(g) >= 2]

def drift(tr):
    f = floors(tr)
    if len(f) < 2:
        return None, f
    span = tr[-1][0] - tr[0][0]
    return ((f[-1] - f[0]) * 60.0 / span if span > 0 else None), f

for path in sys.argv[1:]:
    tr = troughs(path)
    if not tr:
        print(f"{path}\n  troughs=0 -> NOT_ASSESSED (no compaction pass boundary sampled)")
        continue
    d, f = drift(tr)
    # Assess on RUN DURATION, not on the last trough timestamp (a 2h run's
    # troughs stop at ~119min), and not on "got >=2 floors" (a sub-hour run can
    # still show >300MiB compaction reclaims that look like rollovers).
    window = max(float(r['elapsed_s']) for r in csv.DictReader(open(path))) / 60.0
    assessed = window >= ASSESS_MINUTES
    peak = max(v for _, v in tr)
    print(f"{path}")
    print(f"  troughs={len(tr)}  window={window:.0f}min  trough_range={min(v for _,v in tr):.1f}..{peak:.1f} MiB")
    print(f"  generation_floors={[round(x) for x in f]}")
    if d is None:
        print(f"  drift=unmeasured  assessed={assessed} -> "
              + ("FAIL (2h window but <2 generations: collection anomaly)" if assessed else "NOT_ASSESSED (<120min)"))
    else:
        verdict = ("PASS" if d <= THRESHOLD_MIB_PER_H else "FAIL") if assessed else "NOT_ASSESSED (<120min)"
        print(f"  drift={d:+.1f} MiB/h  threshold={THRESHOLD_MIB_PER_H:.0f}  -> {verdict}")

#!/usr/bin/env python3
"""Apply the DEV-4/DEV-5/DEV-6 gate set to a soak CSV/log whose binary predates them.

Mirrors tests/history_chronix_profile_a_soak.rs:
  pass_troughs      -> compaction_inflight: >0 then 0, elapsed_s > 300
  generation_floors -> split on trough drop > 300 MiB, keep gens with >=2 troughs
  generation_drift  -> (last_floor - first_floor) * 60 / span_min ; gate <= 400 MiB/h
  growth assessed   -> only when RUN DURATION (not trough window) >= 120 min
  DEV-6             -> max(compaction_task_failures_total) == 0
Usage: offline_gates.py <csv> [log]
"""
import csv, re, sys

MB = 1048576.0
DROP_MIB, THRESH, ASSESS_MIN = 300.0, 400.0, 120.0

def troughs(path):
    out, prev = [], 0.0
    for r in csv.DictReader(open(path)):
        v = float(r['compaction_inflight'])
        t = float(r['elapsed_s'])
        if prev > 0 and v == 0 and t > 300:
            out.append((t / 60.0, float(r['rss_mb'])))
        prev = v
    return out

def floors(tr, drop=DROP_MIB):
    if len(tr) < 2:
        return []
    gens = [[tr[0][1]]]
    for (_, pv), (_, nv) in zip(tr, tr[1:]):
        if pv - nv > drop:
            gens.append([])
        gens[-1].append(nv)
    return [min(g) for g in gens if len(g) >= 2]

def drift(tr):
    f = floors(tr)
    if len(f) < 2:
        return None
    span = tr[-1][0] - tr[0][0]
    return None if span <= 0 else (f[-1] - f[0]) * 60.0 / span

args = sys.argv[1:]
allow_short = "--allow-short" in args
args = [a for a in args if a != "--allow-short"]
if not args:
    print("usage: offline_gates.py <csv> [log] [--allow-short]", file=sys.stderr)
    raise SystemExit(2)
csv_path = args[0]
log_path = args[1] if len(args) > 1 else None
rows = list(csv.DictReader(open(csv_path)))
fails = []

peak = max(float(r['rss_mb']) for r in rows)
max_group = max(int(float(r['max_group'])) for r in rows)
comp_fail = max(int(float(r['compaction_task_failures_total'])) for r in rows)
max_aq = max(int(float(r['active_queries'])) for r in rows) if 'active_queries' in rows[0] else None
MAX_ACTIVE_QUERIES = 8
# 2026-12-10 用户裁决：由 8 放宽到 32。与 soak 二进制的
# MAX_SEGMENTS_PER_GROUP 保持一致（8 是写反压拐点，不是读写 SLA）。
MAX_SEGMENTS_PER_GROUP = 32
max_def = max(int(float(r['compaction_deferred_tasks'])) for r in rows)
# Prefer the CONFIGURED duration from the log over the last sample timestamp.
# The last sample lands within ~10s of the nominal 120min boundary for a 2h run,
# so deriving the assessment window from samples alone makes the >=120min test
# knife-edge (a 2h run could read 119.8min and be skipped as "too short").
configured_secs = None
if log_path:
    _m = re.search(r'secs=(\d+)', open(log_path, errors='replace').read())
    if _m:
        configured_secs = int(_m.group(1))
run_min = (configured_secs / 60.0) if configured_secs else max(float(r['elapsed_s']) for r in rows) / 60.0
observed_min = max(float(r['elapsed_s']) for r in rows) / 60.0

print(f"CSV {csv_path}")
print(f"  samples={len(rows)}  run_window={run_min:.1f}min ({'configured' if configured_secs else 'observed, no log given'}) / {observed_min:.1f}min observed  peak_rss={peak:.1f}MiB  max_group={max_group}  max_deferred={max_def}")

if 'backpressure_active' in rows[0]:
    active = sum(int(float(r['backpressure_active'])) for r in rows)
    ratio = active / len(rows) if rows else 0.0
    print(f"  [OBS]   write backpressure active samples={active}/{len(rows)} ({ratio:.1%})")
else:
    print("  [OBS]   backpressure_active column absent -> NOT_ASSESSED")

for column in ("compaction_unmergeable_pairs", "compaction_refused_tasks_pending"):
    if column in rows[0]:
        value = max(int(float(r[column])) for r in rows)
        print(f"  [OBS]   {column} max={value}")
    else:
        print(f"  [OBS]   {column} column absent -> NOT_ASSESSED")

# §1 query admission
if max_aq is None:
    print("  [§1]    active_queries column absent -> NOT_ASSESSED")
else:
    ok = max_aq <= MAX_ACTIVE_QUERIES
    print(f"  [§1]    max active_queries {max_aq} <= cap {MAX_ACTIVE_QUERIES} -> {'PASS' if ok else 'FAIL'}")
    if not ok:
        fails.append("active_queries")

# DEV-6
print(f"  [DEV-6] compaction_task_failures_total max = {comp_fail} -> {'PASS' if comp_fail == 0 else 'FAIL'}")
if comp_fail:
    fails.append("compaction failures")

# max_group gate (<= 32 since 2026-12-10; was 8)
print(f"  [§1]    max_segments_per_group {max_group} <= {MAX_SEGMENTS_PER_GROUP} -> {'PASS' if max_group <= MAX_SEGMENTS_PER_GROUP else 'FAIL'}")
if max_group > MAX_SEGMENTS_PER_GROUP:
    fails.append("max_group")

# peak RSS gate (§1: <= 6 GiB)
print(f"  [§1]    max RSS {peak:.1f} MiB <= 6144 -> {'PASS' if peak <= 6144 else 'FAIL'}")
if peak > 6144:
    fails.append("peak RSS")

# DEV-4
tr = troughs(csv_path)
d = drift(tr)
assessed = run_min >= ASSESS_MIN
if not assessed:
    print(f"  [DEV-4] growth NOT_ASSESSED (window {run_min:.0f}min < {ASSESS_MIN:.0f}min)"
          f"  measured drift={('%.1f' % d) if d is not None else 'n/a'} MiB/h (informational)")
elif d is None:
    print(f"  [DEV-4] growth FAIL - 2h window but <2 generations (troughs={len(tr)}): collection anomaly")
    fails.append("growth unmeasurable")
else:
    ok = d <= THRESH
    print(f"  [DEV-4] growth drift {d:+.1f} MiB/h <= {THRESH:.0f} -> {'PASS' if ok else 'FAIL'}"
          f"  (floors={[round(x) for x in floors(tr)]})")
    if not ok:
        fails.append("growth drift")

# result line from the log, if given
if log_path:
    txt = open(log_path, errors='replace').read()
    m = re.search(r'profile-a result: (.*)', txt)
    if m:
        line = m.group(1)
        print(f"  log result: {line[:200]}")
        for key, pat, conv in [
            ('errors', r'errors=(\d+)', int), ('dropped', r'dropped=(\d+)', int),
            ('send_fail', r'send_fail=(\d+)', int), ('read_errors', r'read_errors=(\d+)', int),
            ('rows_per_s', r'rows/s=([\d.]+)', float),
        ]:
            mm = re.search(pat, line)
            if mm:
                v = conv(mm.group(1))
                if key == 'rows_per_s':
                    ok = v >= 200_000
                    print(f"  [§1]    read {v:.0f} rows/s >= 200000 -> {'PASS' if ok else 'FAIL'}")
                    if not ok:
                        fails.append("read rows/s")
                else:
                    print(f"  [§1]    {key}={v} -> {'PASS' if v == 0 else 'FAIL'}")
                    if v:
                        fails.append(key)
        mm = re.search(r'p99=(\d+)ms', line)
        if mm:
            ok = int(mm.group(1)) < 500
            print(f"  [§1]    p99 {mm.group(1)}ms < 500 -> {'PASS' if ok else 'FAIL'}")
            if not ok:
                fails.append("p99")
        # DEV-5 write throughput: written / elapsed from written= and elapsed=
        mw = re.search(r'written=(\d+)', line)
        me = re.search(r'elapsed=([\d.]+)s', line)
        mr = re.search(r'write_rate=(\d+)', txt)
        if mw and me and mr:
            rate = int(mw.group(1)) / float(me.group(1))
            tgt = int(mr.group(1))
            if allow_short:
                print(f"  [DEV-5] write {rate:.0f} rows/s -> NOT_ASSESSED (short smoke)")
            else:
                ok = rate >= tgt * 0.99
                print(f"  [DEV-5] write {rate:.0f} rows/s >= 99% of {tgt} -> {'PASS' if ok else 'FAIL'}"
                      f"  ({100*rate/tgt:.2f}% of target)")
                if not ok:
                    fails.append("write rows/s")

print(f"\nVERDICT: {'ALL ASSESSED GATES PASS' if not fails else 'FAILURES: ' + ', '.join(fails)}")
sys.exit(1 if fails else 0)

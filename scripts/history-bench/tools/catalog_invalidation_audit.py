#!/usr/bin/env python3
"""Prove that every SegmentCatalog mutation invalidates the group-max cache.

DEV-17's cache is keyed on `manifest_seq`. It is only sound if EVERY code path
that can change the set of segments, or an entry's `state`, bumps that counter.
A path that forgets is not a crash -- it is write backpressure quietly reading a
stale number forever, i.e. a safety valve that never opens. This audit is the
pre-compile check for exactly that, because the failure mode is silent.

Exit 0 = every mutator bumps the counter (or is the replay applier, whose
caller bumps it). Exit 1 = a mutator was found that does not.
"""
import re, sys
from pathlib import Path

repo = Path(__file__).resolve().parents[3]
path = sys.argv[1] if len(sys.argv) > 1 else str(
    repo.parent / "chronix-fork/crates/chronix-engine/src/index/catalog.rs")
src = open(path).read()
lines = src.split("\n")

# Split into functions: crude but adequate -- top-level `fn` at 4-space indent.
funcs = []
i = 0
while i < len(lines):
    m = re.match(r'^    (?:pub(\([^)]*\))? )?(?:const )?fn (\w+)', lines[i])
    if m:
        start, name, depth, j = i, m.group(2), 0, i
        while j < len(lines):
            depth += lines[j].count("{") - lines[j].count("}")
            if depth <= 0 and j > start:
                break
            j += 1
        funcs.append((name, start + 1, "\n".join(lines[start:j + 1])))
        i = j
    i += 1

# The cached value is a pure function of `self.segments` (the scan reads
# all_segments(), which walks self.segments). So the soundness invariant is
# exactly: any fn that changes self.segments -- by adding/removing an entry OR
# by changing an entry's `state` -- must bump manifest_seq.
# The *derived* indexes (by_measurement, segment_measurement) are NOT inputs to
# the scan, so functions touching only those must not be flagged: an earlier
# version of this audit matched `entries.push(` generically and reported two
# false positives (upsert_measurement_index, remove_from_measurement_index).
MUTATES = re.compile(
    r'self\.segments\s*\.\s*(?:entry|values_mut|get_mut|insert|remove|clear)'
    r'|self\.segments\[[^\]]*\]'
    r'|shard_entries\.(?:retain|push)'
    r'|for entries in self\.segments\.values_mut\(\)'
    r'|entries\[\d*\w*\]\.state\s*=\s*SegmentState'
)
BUMPS = re.compile(r'append_manifest|manifest_seq\s*(?:\+=|=)')


def strip_comments(text):
    """Drop `//` comment lines before matching.

    Negative control caught this: `soft_delete_segment` documents
    "If append_manifest fails, the in-memory state remains unchanged", and that
    prose matched `append_manifest`, so the audit called a neutered function
    "BUMP". A guard that reads comments as code passes for the wrong reason --
    which is the exact DEV-11/DEV-13 failure class this file exists to catch.
    """
    return "\n".join(
        ln for ln in text.split("\n") if not ln.lstrip().startswith("//")
    )


mutators = [(n, l, strip_comments(b)) for (n, l, b) in funcs
            if MUTATES.search(strip_comments(b))]
bad = []
print("functions that touch segment storage: %d" % len(mutators))
for name, lineno, body in mutators:
    bumps = bool(BUMPS.search(body))
    is_replay_applier = name == "apply_manifest_entry"
    # apply_manifest_entry never appends (it IS the replay of an already
    # appended record); its caller replay_manifest bumps once per record.
    ok = bumps or is_replay_applier
    tag = "BUMP" if bumps else ("REPLAY-APPLIER (caller bumps)" if is_replay_applier else "NO BUMP")
    print("  %-40s :%-5d %s" % (name, lineno, tag))
    if not ok:
        bad.append((name, lineno))

# and the reverse direction: does anything bump without mutating? harmless, note it.
print("\ncallers of apply_manifest_entry:")
for idx, l in enumerate(lines, 1):
    if "apply_manifest_entry(" in l and "fn apply_manifest_entry" not in l:
        print("  :%d %s" % (idx, l.strip()[:90]))
print("\ncallers of append_manifest (count): %d" % src.count("append_manifest("))
print("where manifest_seq moves:")
for idx, l in enumerate(lines, 1):
    if "manifest_seq" in l and re.search(r'manifest_seq\s*(\+=|=)', l) and "cache" not in l:
        print("  :%d %s" % (idx, l.strip()[:90]))

if bad:
    print("\nFAIL: %d mutator(s) never bump manifest_seq -> cache can go stale: %s"
          % (len(bad), bad))
    sys.exit(1)
print("\nOK: every segment mutator bumps manifest_seq (or is the replay applier)")

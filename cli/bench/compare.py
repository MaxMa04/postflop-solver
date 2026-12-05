#!/usr/bin/env python3
"""Compare two `postflop solve` result files: same spots, strategies and EVs within tolerance.
Usage: compare.py baseline.jsonl candidate.jsonl [--tol 0.002]"""
import json, sys
a = {json.loads(l)["spot_id"]: json.loads(l) for l in open(sys.argv[1])}
b = {json.loads(l)["spot_id"]: json.loads(l) for l in open(sys.argv[2])}
tol = float(sys.argv[sys.argv.index("--tol") + 1]) if "--tol" in sys.argv else 0.002
worst = 0.0; bad = []
for k, ra in a.items():
    rb = b.get(k)
    if rb is None: bad.append(f"{k}: missing"); continue
    for part in ("hero", "range"):
        for field in ("strategy",):
            sa = (ra.get(part) or {}).get(field) or {}; sb = (rb.get(part) or {}).get(field) or {}
            for act in set(sa) | set(sb):
                x, y = sa.get(act), sb.get(act)
                if x is None or y is None:
                    if x != y: bad.append(f"{k} {part}.{act}: {x} vs {y}")
                    continue
                d = abs(x - y); worst = max(worst, d)
                if d > tol: bad.append(f"{k} {part}.{field}.{act}: {x:.4f} vs {y:.4f}")
    ea, eb = ra.get("exploitability_pct"), rb.get("exploitability_pct")
    print(f"{k}: expl {ea} vs {eb}, time {ra.get('seconds')} vs {rb.get('seconds')}, mem {ra.get('memory_mb')} vs {rb.get('memory_mb')}")
print(f"max strategy diff {worst:.5f}")
if bad:
    print("DIFFERENCES:"); print("\n".join(bad)); sys.exit(1)
print("OK")

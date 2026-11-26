#!/usr/bin/env python3
"""Compare two `unkernel-bench/v1` result files.

    ./scripts/bench/compare.sh before.json after.json

Prints the median of every metric in both runs, the absolute and relative
change, and refuses to compare runs that are not comparable: different
subjects, a differing artifact SHA-256, or `meta.contended` set on either side
(an explicitly contended run is still shown, but marked).

Metrics recorded with an `error` field are listed as unavailable rather than
compared - a missing number is never treated as zero.
"""

import json
import sys


def load(path):
    with open(path, encoding="utf-8") as fh:
        return json.load(fh)


def fmt(value, unit):
    if value is None:
        return "-"
    if unit in ("ns", "per_sec", "ns/task"):
        if abs(value) >= 1e6:
            return f"{value/1e6:.2f}M"
        if abs(value) >= 1e3:
            return f"{value/1e3:.2f}k"
        return f"{value:.1f}"
    return f"{value:.1f}"


def main(argv):
    if len(argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    a, b = load(argv[1]), load(argv[2])

    problems = []
    if a.get("subject") != b.get("subject"):
        problems.append(f"subject differs: {a.get('subject')} vs {b.get('subject')}")
    sha_a = a.get("meta", {}).get("artifact", {}).get("sha256")
    sha_b = b.get("meta", {}).get("artifact", {}).get("sha256")
    if sha_a != sha_b:
        problems.append(f"artifact differs: {sha_a or '-'} vs {sha_b or '-'}")
    for name, doc in ((argv[1], a), (argv[2], b)):
        if doc.get("meta", {}).get("contended"):
            problems.append(f"{name} was recorded as contended")

    bench_a = {r["name"]: r for r in a.get("benchmarks", [])}
    bench_b = {r["name"]: r for r in b.get("benchmarks", [])}

    print(f"A: {argv[1]}  ({a.get('run_id')})")
    print(f"B: {argv[2]}  ({b.get('run_id')})")
    print()
    header = f"{'metric':<28}{'unit':<8}{'A median':>12}{'B median':>12}{'delta':>12}{'rel':>10}"
    print(header)
    print("-" * len(header))

    for name in list(bench_a) + [n for n in bench_b if n not in bench_a]:
        ra, rb = bench_a.get(name), bench_b.get(name)
        unit = (ra or rb).get("unit", "")
        if ra is None or rb is None:
            print(f"{name:<28}{unit:<8}{'only in ' + ('B' if ra is None else 'A'):>46}")
            continue
        if "error" in ra or "error" in rb:
            print(f"{name:<28}{unit:<8}{'error in ' + ('B' if 'error' in rb else 'A'):>46}")
            continue
        ma = ra.get("stats", {}).get("median")
        mb = rb.get("stats", {}).get("median")
        if ma is None or mb is None:
            print(f"{name:<28}{unit:<8}{'no median':>46}")
            continue
        delta = mb - ma
        rel = (delta / ma * 100.0) if ma else float("nan")
        print(
            f"{name:<28}{unit:<8}{fmt(ma, unit):>12}{fmt(mb, unit):>12}"
            f"{fmt(delta, unit):>12}{rel:>9.1f}%"
        )

    if problems:
        print()
        print("NOT COMPARABLE:")
        for p in problems:
            print(f"  - {p}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

#!/usr/bin/env python3
"""Compares js/micro.js between shells: micro.py OURS OTHER [OTHER...] [--only NAME] [--over 1.5]

Prints the geometric mean of ours/other and every operation where ours takes more than `--over`
times as long as the first other one.
"""

import argparse
import math
import pathlib
import subprocess

SCRIPT = pathlib.Path(__file__).parent / "js" / "micro.js"


def run(shell, only):
    text = subprocess.run([shell, SCRIPT, *([only] if only else [])], capture_output=True, text=True).stdout
    rows = [line.split(" ", 1) for line in text.splitlines()]
    return {name: float(value) for name, value in rows if not value.startswith("ERR")}


parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("shells", nargs="+")
parser.add_argument("--only")
parser.add_argument("--over", type=float, default=1.5)
args = parser.parse_args()
ours, *others = (run(shell, args.only) for shell in args.shells)
for shell, other in zip(args.shells[1:], others):
    ratios = [ours[name] / other[name] for name in ours if other.get(name)]
    print(f"geometric mean ours/{shell}: {math.exp(sum(map(math.log, ratios)) / len(ratios)):.2f}")
rows = [(name, value, [value / other[name] if other.get(name) else math.nan for other in others]) for name, value in ours.items()]
for name, value, ratios in sorted(rows, key=lambda row: -(row[2][0] if row[2] and row[2][0] == row[2][0] else 0)):
    if args.only or not ratios or ratios[0] > args.over:
        print(f"{name:12} {value:10.3f} us " + " ".join(f"{ratio:8.2f}x" for ratio in ratios))

#!/usr/bin/env python3
"""Loads Lodestone's 50 live sites with two builds of `lode-shell` and compares their CPU time.

    live.py SITES.TXT OURS BOA OUTPUT_DIR

SITES.TXT is Lodestone's tests/sites-live/sites.txt. Both builds load a site at the same time, so
that they get the same page. The time is the whole process's: layout, decoding and network
included. This visits public sites; each run loads every page once per build.
"""

import os
import pathlib
import subprocess
import sys
import threading


def load(shell, url, name, results, key):
    with open(f"{name}.log", "wb") as log:
        process = subprocess.Popen(
            [shell, "--wait", "5000", "--allow-network", "--enable-javascript", "--events"]
            + ["--width", "1280", "--height", "800", "--png", f"{name}.png", url],
            stdout=subprocess.DEVNULL,
            stderr=log,
        )
        timer = threading.Timer(60, process.kill)
        timer.start()
        _, status, usage = os.wait4(process.pid, 0)
        process.returncode = status
        timer.cancel()
    text = pathlib.Path(f"{name}.log").read_text(errors="replace")
    stopped = "deadline exceeded" in text
    results[key] = usage.ru_utime + usage.ru_stime, stopped, status


def main():
    sites, ours, boa, output = sys.argv[1:]
    os.makedirs(output, exist_ok=True)
    totals = {"ours": [0.0, 0], "boa": [0.0, 0]}
    loaded = 0
    print("| Site | ours, s | Boa, s | stopped |\n|---|---:|---:|---|")
    for line in open(sites):
        if line.startswith("#") or "|" not in line:
            continue
        ident, _, url, _ = (part.strip() for part in line.split("|", 3))
        results = {}
        threads = [
            threading.Thread(
                target=load, args=(shell, url, f"{output}/{ident}-{key}", results, key)
            )
            for key, shell in (("ours", ours), ("boa", boa))
        ]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        if max(cpu for cpu, _, _ in results.values()) < 0.1:
            print(f"| {url} | no page | no page | |", flush=True)
            continue
        loaded += 1
        for key, (cpu, stopped, _) in results.items():
            totals[key][0] += cpu
            totals[key][1] += stopped
        note = ", ".join(
            key + (f" (status {status})" if status else "")
            for key, (_, stopped, status) in results.items()
            if stopped or status
        )
        print(
            f"| {url} | {results['ours'][0]:.2f} | {results['boa'][0]:.2f} | {note} |", flush=True
        )
    print(f"\n{loaded} sites gave a page; totals {totals}")


if __name__ == "__main__":
    main()

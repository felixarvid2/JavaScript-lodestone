#!/usr/bin/env python3
"""Where the CPU time of live pages goes: the engine, or Lodestone around it.

    profile_sites.py SITES OUT NAME=SHELL [NAME=SHELL] [--only ID,...] [--perf PERF]

Loads every page of SITES (`id | category | url | ...`) once per shell, the shells at the same time,
under `perf record`. Build the shells with `RUSTFLAGS="-Cforce-frame-pointers=yes"`. A sample belongs
to the innermost frame that is the engine's or Lodestone's; what both call (the allocator, `core`,
hash tables) goes to the caller. Lodestone's work is `dom` when a script waits for it, else `host`; a
`called` line sums what one function that scripts call costs with everything below it.
"""

import argparse
import collections
import json
import pathlib
import re
import subprocess
import threading

ENGINE = re.compile(
    r"\b(oxide_core|oxide_regexp|quickjs_oxide|boa_engine|boa_parser|boa_ast|boa_gc|boa_string|"
    r"boa_interner|regress)::"
)
HOST = re.compile(r"\b(lode_[a-z_]+|lodestone|lode)::")
COMPILE = re.compile(
    r"quickjs_oxide::(engine::compiler|engine::code|source)|vm::compile::|compile_for_core|boa_parser|boa_ast|"
    r"boa_interner|boa_engine::(bytecompiler|script::Script>::parse)|ByteCompiler"
)
COLLECT = re.compile(r"heap::gc::|::(collect|mark_from_roots|sweep\w*|mark_shapes|safepoint_slow)\b|\bboa_gc::")
REGEXP = re.compile(r"\b(oxide_regexp|regress)::")


def symbols(binary):
    """The demangled names by the ones `perf` prints."""
    plain = subprocess.run(["nm", binary], capture_output=True, text=True).stdout.splitlines()
    nice = subprocess.run(["nm", "-C", binary], capture_output=True, text=True).stdout.splitlines()
    pairs = zip(plain, nice)
    return {a.split()[2]: b.split(None, 2)[2] for a, b in pairs if len(a.split()) > 2}


def group(names):
    """The group of one stack, innermost frame first."""
    for name in names:
        engine, host = ENGINE.search(name), HOST.search(name)
        if engine and (not host or engine.start() < host.start()):
            if REGEXP.search(name):
                return "regexp"
            if COLLECT.search(name):
                return "collect"
            return "compile" if COMPILE.search(name) else "run"
        if host:
            # Work of Lodestone that a script waits for, or the page's own.
            return "dom" if any(ENGINE.search(outer) and not HOST.search(outer) for outer in names) else "host"
    return "unknown"


def entry(frames):
    """The function of Lodestone that a script called: the outermost one inside the engine."""
    inside = None
    for name in frames:
        if ENGINE.search(name) and not HOST.search(name):
            return inside
        if HOST.search(name):
            inside = name
    return None


def profile(perf, data, names):
    text = subprocess.run(
        [perf, "script", "-i", str(data), "-F", "ip,sym"], capture_output=True, text=True, errors="replace"
    ).stdout
    groups, hot = collections.Counter(), collections.Counter()
    for stack in text.split("\n\n"):
        frames = [line.split(None, 1)[1].split("+0x")[0].strip() for line in stack.splitlines() if " " in line.strip()]
        if frames:
            frames = [names.get(frame, frame) for frame in frames]
            kind = group(frames)
            groups[kind] += 1
            owner = next((f for f in frames if ENGINE.search(f) or HOST.search(f)), frames[0])
            hot[f"{kind} {owner[:110]}"] += 1
            if kind == "dom" and (called := entry(frames)):
                hot[f"called {called[:110]}"] += 1
    return groups, hot


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("sites", type=pathlib.Path)
    parser.add_argument("out", type=pathlib.Path)
    parser.add_argument("shells", nargs="+")
    parser.add_argument("--only")
    parser.add_argument("--perf", default="perf")
    parser.add_argument("--rate", type=int, default=250)
    parser.add_argument("--keep", action="store_true", help="keep the samples")
    parser.add_argument("--top", type=int, default=40, help="functions to list")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    shells = dict(shell.split("=", 1) for shell in args.shells)
    names = {name: symbols(shell) for name, shell in shells.items()}
    only = args.only and set(args.only.split(","))
    totals = {name: collections.Counter() for name in shells}
    hots = {name: collections.Counter() for name in shells}
    results = (args.out / "results.jsonl").open("w")

    def load(name, site, url, row):
        data = args.out / f"{site}-{name}.perf"
        command = [args.perf, "record", "-q", "-F", str(args.rate), "-e", "cpu-clock", "-g", "-o", str(data)]
        command += [shells[name], "--wait", "5000", "--allow-network", "--enable-javascript", "--events"]
        command += ["--width", "1280", "--height", "800", "--png", str(args.out / f"{site}-{name}.png"), url]
        with (args.out / f"{site}-{name}.log").open("wb") as log:
            try:
                subprocess.run(command, stdout=subprocess.DEVNULL, stderr=log, timeout=90)
            except subprocess.TimeoutExpired:
                row[name] = None
                return
        groups, hot = profile(args.perf, data, names[name])
        if not args.keep:
            data.unlink(missing_ok=True)
        row[name] = {kind: round(count / args.rate, 3) for kind, count in groups.items()}
        text = (args.out / f"{site}-{name}.log").read_text(errors="replace")
        row[name]["stopped"] = text.count("deadline exceeded")
        totals[name].update(groups)
        hots[name].update(hot)

    for line in args.sites.read_text().splitlines():
        if line.startswith("#") or "|" not in line:
            continue
        site, _, url, _ = (part.strip() for part in line.split("|", 3))
        if only and site not in only:
            continue
        row = {}
        threads = [threading.Thread(target=load, args=(name, site, url, row)) for name in shells]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        results.write(json.dumps([site, row]) + "\n")
        results.flush()
        print(site, row, flush=True)
    for name in shells:
        engine = sum(totals[name][kind] for kind in ("compile", "run", "collect", "regexp")) / args.rate
        print(name, {kind: round(n / args.rate, 1) for kind, n in totals[name].items()}, f"engine {engine:.1f} s")
        for function, count in hots[name].most_common(args.top):
            print(f"  {count / args.rate:6.2f} s {function}")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Benchmarks this engine against Lodestone's Boa and QuickJS. See README.md."""

import argparse
import hashlib
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tarfile
import urllib.request
from pathlib import Path

BENCH = Path(__file__).resolve().parent
EXT = Path(os.environ.get("BENCH_EXT", "/home/user/ext"))
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", BENCH / "target"))
LODESTONE = BENCH / "vendor" / "lodestone"
BINDINGS = LODESTONE / "crates/lode-js/src/dom"
OCTANE_URL = "https://github.com/chromium/octane"
OCTANE_REV = "570ad1ccfe86e3eecba0636c8f932ac08edec517"
ENGINES = ["ours", "boa", "quickjs"]
NAMES = {"ours": "ours", "boa": "Boa (patched)", "quickjs": "QuickJS (C)"}
OCTANE = {
    "Richards": ["richards"],
    "DeltaBlue": ["deltablue"],
    "Crypto": ["crypto"],
    "RayTrace": ["raytrace"],
    "EarleyBoyer": ["earley-boyer"],
    "RegExp": ["regexp"],
    "Splay": ["splay"],
    "NavierStokes": ["navier-stokes"],
    "PdfJS": ["pdfjs"],
    "Mandreel": ["mandreel"],
    "Gameboy": ["gbemu-part1", "gbemu-part2"],
    "CodeLoad": ["code-load"],
    "Box2D": ["box2d"],
    "Typescript": ["typescript", "typescript-input", "typescript-compiler"],
    # zlib is left out: it needs a shell's `read`, and with a stub no engine ends within 60 s.
}
OCTANE_RUN = """
var __out = "";
BenchmarkSuite.config.doWarmup = undefined;
BenchmarkSuite.config.doDeterministic = undefined;
BenchmarkSuite.RunSuites({
  NotifyResult: function (name, result) { __out += name + "=" + result + "\\n"; },
  NotifyError: function (name, error) { __out += name + "!" + error + "\\n"; },
  NotifyScore: function () {}
});
"""


# --- setup and build ---------------------------------------------------------

def setup(args):
    LODESTONE.parent.mkdir(exist_ok=True)
    if args.lodestone:
        if LODESTONE.is_symlink():
            LODESTONE.unlink()
        LODESTONE.symlink_to(Path(args.lodestone).resolve())
    if not (LODESTONE / "third_party/boa/boa_engine").is_dir():
        sys.exit("run: run.py setup --lodestone /path/to/Lodestone")
    octane = EXT / "octane"
    if not (octane / "base.js").exists():
        octane.mkdir(parents=True, exist_ok=True)
        for cmd in (["init", "-q"], ["fetch", "-q", "--depth", "1", OCTANE_URL, OCTANE_REV],
                    ["checkout", "-q", "FETCH_HEAD"]):
            subprocess.run(["git", "-C", str(octane), *cmd], check=True)
    fetch_corpus()


def corpus_files():
    """(label, path) of every file the manifest names."""
    for package in json.loads((BENCH / "corpus.json").read_text()):
        slug = package["package"].replace("@", "").replace("/", "-")
        for name in package["files"]:
            label = f"{package['package']}@{package['version']}/{name}"
            yield label, EXT / "corpus" / f"{slug}-{package['version']}" / name


def fetch_corpus():
    root = EXT / "corpus"
    for package in json.loads((BENCH / "corpus.json").read_text()):
        slug = package["package"].replace("@", "").replace("/", "-")
        out = root / f"{slug}-{package['version']}"
        if all((out / name).exists() for name in package["files"]):
            continue
        archive = root / "tgz" / f"{slug}-{package['version']}.tgz"
        archive.parent.mkdir(parents=True, exist_ok=True)
        if not archive.exists():
            print("fetching", package["url"], file=sys.stderr)
            urllib.request.urlretrieve(package["url"], archive)
        if hashlib.sha256(archive.read_bytes()).hexdigest() != package["sha256"]:
            sys.exit(f"run: sha256 mismatch: {archive}")
        with tarfile.open(archive) as tar:
            members = {m.name.split("/", 1)[-1]: m for m in tar.getmembers() if m.isfile()}
            for name in package["files"]:
                # Only the listed names are written, never a path from the archive.
                path = out / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(tar.extractfile(members[name]).read())


def build():
    subprocess.run(["cargo", "build", "--release", "-j2"], cwd=BENCH, check=True,
                   env={**os.environ, "CARGO_TARGET_DIR": str(TARGET)})


# --- measuring ---------------------------------------------------------------

def measure(engine, *task, memory=False, timeout=120):
    """One process, one measurement."""
    binary = TARGET / "release" / ("lode-bench-mem" if memory else "lode-bench")
    try:
        done = subprocess.run([binary, engine, *map(str, task)], capture_output=True,
                              timeout=timeout)
    except subprocess.TimeoutExpired:
        return {"ok": False, "error": f"timeout after {timeout} s"}
    lines = done.stdout.decode("utf-8", "replace").strip().splitlines()
    if done.returncode == 0 and lines:
        return json.loads(lines[-1], strict=False)
    tail = done.stderr.decode("utf-8", "replace").strip().splitlines()[-3:]
    return {"ok": False, "error": f"exit {done.returncode}: {' '.join(tail)}"}


def one_line(text, limit=200):
    return " ".join(str(text).split())[:limit].replace("|", "\\|")


def table(header, rows):
    lines = ["| " + " | ".join(header) + " |",
             "|" + "---|" + "---:|" * (len(header) - 1)]
    lines += ["| " + " | ".join(str(c) for c in row) + " |" for row in rows]
    return "\n".join(lines) + "\n"


def spread(values, scale=1.0, digits=1):
    """min / median."""
    return f"{min(values) / scale:.{digits}f} / {statistics.median(values) / scale:.{digits}f}"


def mib(value):
    return f"{value / (1 << 20):.2f}"


def progress(*text):
    print(*text, file=sys.stderr, flush=True)


def octane(args, out):
    source = EXT / "octane"
    reps = args.reps or (1 if args.quick else 2)
    work = TARGET / "bench-work"
    work.mkdir(parents=True, exist_ok=True)
    scores, errors = {}, []
    programs = list(OCTANE)[:3] if args.quick else list(OCTANE)
    for program in programs:
        script = work / f"{program}.js"
        parts = [(source / f"{n}.js").read_text("utf-8") for n in ["base", *OCTANE[program]]]
        script.write_text("\n;\n".join(parts) + OCTANE_RUN, "utf-8")
        # The engines take turns, so that a machine that slows down meanwhile slows them all.
        failed = set()
        for engine in list(ENGINES) * reps:
            if engine in failed:
                continue
            progress("octane", program, engine)
            result = measure(engine, "script", script)
            if not result["ok"]:
                errors.append((program, engine, result["error"]))
                failed.add(engine)
                continue
            for line in result["out"].splitlines():
                if "=" in line.split("!")[0]:
                    name, score = line.split("=", 1)
                    scores.setdefault(name, {}).setdefault(engine, []).append(float(score))
                else:
                    errors.append((program, engine, line))
                    failed.add(engine)
    rows = []
    for name, by_engine in scores.items():
        med = {e: statistics.median(v) for e, v in by_engine.items()}
        cells = [f"{med[e]:.0f}" if e in med else "fail" for e in ENGINES]
        ratio = lambda other: (f"{med['ours'] / med[other]:.2f}x"
                               if "ours" in med and other in med else "-")
        rows.append([name, *cells, ratio("boa"), ratio("quickjs")])
    out.append(f"## Octane (score, higher is better; median of {reps})\n")
    out.append(table(["program", *[NAMES[e] for e in ENGINES], "ours/Boa", "ours/QuickJS"], rows))
    if errors:
        out.append("Failures:\n")
        out += [f"- {p}, {NAMES[e]}: {one_line(msg)}" for p, e, msg in errors]
        out.append("")


def parse(args, out):
    reps = args.reps or (1 if args.quick else 3)
    files = list(corpus_files())
    if args.quick:
        files = files[::10]
    sizes = {label: path.stat().st_size for label, path in files}
    times, peaks, errors = {}, {}, {}
    for index, (label, path) in enumerate(files):
        progress(f"parse {index + 1}/{len(files)}", label)
        for engine in ENGINES:
            values = []
            for _ in range(reps):
                result = measure(engine, "parse", path)
                if not result["ok"]:
                    errors[engine, label] = result["error"]
                    break
                values.append(result["cpu_us"])
            else:
                times[engine, label] = values
                result = measure(engine, "parse", path, memory=True)
                if result["ok"]:
                    peaks[engine, label] = result["heap_peak"]
                else:
                    errors[engine, label] = "memory run: " + result["error"]
    lazy = {}
    for label, path in files:
        results = [measure("ours", "parse-lazy", path) for _ in range(reps)]
        if all(r["ok"] for r in results):
            lazy[label] = [r["cpu_us"] for r in results]
        else:
            errors["ours", label + " (lazy)"] = next(r["error"] for r in results if not r["ok"])
    common = [l for l, _ in files
              if all((e, l) in times and (e, l) in peaks for e in ENGINES)]
    total = sum(sizes.values()) / 1e6
    out.append(f"## Parse and compile ({len(files)} files, {total:.1f} MB; {reps} timed runs each)\n")
    out.append(f"Totals over the {len(common)} files all three engines compile. "
               "CPU is the sum over files of each file's min and median.\n")
    rows = []
    for e in ENGINES:
        rows.append([
            NAMES[e],
            f"{sum(min(times[e, l]) for l in common) / 1e6:.3f}",
            f"{sum(statistics.median(times[e, l]) for l in common) / 1e6:.3f}",
            mib(sum(peaks[e, l] for l in common)),
            mib(max((peaks[e, l] for l in common), default=0)),
            sum(1 for engine, _ in errors if engine == e),
        ])
    out.append(table(["engine", "CPU s (min)", "CPU s (median)", "peak MiB, summed",
                      "peak MiB, worst file", "errors"], rows))
    if all(l in lazy for l in common):
        out.append("As a page's script, with functions waiting for their first call, ours takes "
                   f"{sum(min(lazy[l]) for l in common) / 1e6:.3f} s (min), "
                   f"{sum(statistics.median(lazy[l]) for l in common) / 1e6:.3f} s (median).\n")
    out.append("Largest files (CPU ms min; peak MiB):\n")
    rows = []
    for label in sorted(common, key=lambda l: -sizes[l])[:8]:
        rows.append([label, f"{sizes[label] / 1e6:.2f}",
                     *[f"{min(times[e, label]) / 1e3:.0f}; {mib(peaks[e, label])}"
                       for e in ENGINES]])
    out.append(table(["file", "MB", *[NAMES[e] for e in ENGINES]], rows))
    for e in ENGINES:
        failed = [(l, m) for (engine, l), m in errors.items() if engine == e]
        if failed:
            out.append(f"Errors, {NAMES[e]}:\n")
            out += [f"- {label}: {one_line(msg)}" for label, msg in failed]
            out.append("")


def startup(args, out):
    reps = args.reps or (1 if args.quick else 7)
    n, m = (20, 3) if args.quick else (500, 10)
    rows, failures = [], []
    for e in ENGINES:
        progress("startup", e)
        plain = [measure(e, "startup", n) for _ in range(reps)]
        bind = [measure(e, "bindings", BINDINGS, m) for _ in range(reps)]
        mem = measure(e, "startup", 1, memory=True)
        bind_mem = measure(e, "bindings", BINDINGS, 1, memory=True)
        bad = [r for r in [*plain, *bind, mem, bind_mem] if not r["ok"]]
        if bad:
            failures.append(f"- {NAMES[e]}: {one_line(bad[0]['error'])}")
            continue
        failures += [f"- {NAMES[e]}: {one_line(f)}" for f in bind[0]["failed"]]
        rows.append([
            NAMES[e],
            spread([r["cpu_us"] for r in plain], 1e3, 3),
            mib(mem["heap_kept"]),
            spread([r["cpu_us"] for r in bind], 1e3, 1),
            mib(bind_mem["heap_peak"]),
            "-" if e == "quickjs" else mib(bind_mem["heap_kept"]),
        ])
    files = [p for p in BINDINGS.rglob("*.js")]
    out.append(f"## Context start-up (CPU ms, min / median of {reps} processes)\n")
    out.append(f"Start: runtime + context + `eval(\"1+1\")` + drop, mean of {n}. Bindings: parse and "
               f"compile (not run) Lodestone's {len(files)} binding scripts "
               f"({sum(p.stat().st_size for p in files) / 1e3:.0f} kB) in a fresh context.\n")
    out.append(table(["engine", "start ms", "start heap MiB", "bindings compile ms",
                      "bindings peak MiB", "bindings kept MiB"], rows))
    if failures:
        out.append("Failures:\n")
        out += failures + [""]


def calls(args, out):
    reps = args.reps or (1 if args.quick else 5)
    n = 1_000_000
    rows = []
    for e in ENGINES:
        cells = [NAMES[e]]
        for task in ("js2native", "native2js"):
            progress(task, e)
            results = [measure(e, task, n) for _ in range(reps)]
            bad = [r for r in results if not r["ok"]]
            cells.append(one_line(bad[0]["error"]) if bad
                         else spread([r["cpu_us"] for r in results], 1e3))
        rows.append(cells)
    out.append(f"## One million calls (CPU ms, min / median of {reps})\n")
    out.append(table(["engine", "JS to native", "native to JS"], rows))


# --- report ------------------------------------------------------------------

def header(args, load):
    cpu = next((l.split(":", 1)[1].strip() for l in Path("/proc/cpuinfo").read_text().splitlines()
                if l.startswith("model name")), platform.machine())
    rev = subprocess.run(["git", "-C", str(BENCH), "rev-parse", "--short", "HEAD"],
                         capture_output=True, text=True).stdout.strip()
    boa = subprocess.run(["git", "-C", str(LODESTONE), "rev-parse", "--short", "HEAD"],
                         capture_output=True, text=True).stdout.strip()
    preliminary = args.quick or load > 1.5
    title = "# Benchmark" + (" (PRELIMINARY: do not quote)" if preliminary else "")
    return (f"{title}\n\n{cpu}, {os.cpu_count()} cores, load {load:.1f} at start; "
            f"engine {rev}, Lodestone {boa}{'; --quick' if args.quick else ''}.\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command",
                        choices=["setup", "build", "octane", "parse", "startup", "calls", "all"])
    parser.add_argument("--quick", action="store_true", help="a smoke run of each part")
    parser.add_argument("--reps", type=int, help="repetitions instead of each part's default")
    parser.add_argument("--lodestone", help="setup: the Lodestone checkout")
    args = parser.parse_args()
    if args.command == "setup":
        return setup(args)
    if args.command == "build":
        return build()
    load = os.getloadavg()[0]  # before the build raises it
    setup(args)
    build()
    parts = {"octane": octane, "parse": parse, "startup": startup, "calls": calls}
    wanted = parts if args.command == "all" else {args.command: parts[args.command]}
    out = [header(args, load)]
    for part in wanted.values():
        part(args, out)
    report = "\n".join(out)
    path = BENCH / "results" / f"{args.command}{'-quick' if args.quick else ''}.md"
    path.parent.mkdir(exist_ok=True)
    path.write_text(report, "utf-8")
    print(report)
    progress("written to", path)


if __name__ == "__main__":
    main()

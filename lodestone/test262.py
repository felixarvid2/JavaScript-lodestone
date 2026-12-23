"""Run every non-fixture JS test from a pinned test262 checkout on ljs-conformance.

Adapted from Lodestone's tests/conformance/test262.py (the runner behind its Boa
baseline): same cases, limits and checks, so the pass counts are comparable.
Run with TZ=UTC; test262.json next to this file is the baseline (--record).
"""
import argparse
import collections
import functools
import json
import multiprocessing
import os
from pathlib import Path
import re
import resource
import signal
import subprocess
from urllib.parse import quote

import yaml

HERE = Path(__file__).resolve().parent
REV = "2d7b22ad527737bf5017469aacffb5fa7ba19c60"
BASE = HERE / "test262.json"


def variants(flags):
    if "module" in flags:
        return ["module"]
    if "raw" in flags or "noStrict" in flags:
        return ["sloppy"]
    if "onlyStrict" in flags:
        return ["strict"]
    return ["sloppy", "strict"]


def url(path):
    return "https://test262.invalid/" + quote(path.as_posix())


@functools.lru_cache(maxsize=32)
def fixtures(directory):
    files = {p: p.read_bytes() for p in (ROOT / directory).glob("*_FIXTURE*")}
    # A fixture may import a test beside it.
    for data in list(files.values()):
        for name in re.findall(rb"from '\./([\w.-]+\.js)'", data):
            sibling = ROOT / directory / name.decode()
            if sibling.is_file():
                files.setdefault(sibling, sibling.read_bytes())
    return {url(p.relative_to(ROOT)): contents(data) for p, data in files.items()}


def contents(data):
    """A fixture's bytes for JSON: a string if they are UTF-8, else a list."""
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError:
        return list(data)


def cases(path):
    file = ROOT / path
    source = file.read_bytes().decode("utf-8")
    front = re.search(r"/\*---(.*?)---\*/", source, re.S)
    if not front:
        raise ValueError(f"{path}: missing metadata")
    meta = yaml.load(front[1], Loader=yaml.CSafeLoader)
    flags = meta.get("flags", [])
    includes = [] if "raw" in flags else ["assert.js", "sta.js"]
    if "async" in flags:
        includes.append("doneprintHandle.js")
    includes.extend(meta.get("includes", []))
    harness = [LIB[name] for name in includes]
    files = fixtures(path.parent) if "module" in flags or "import(" in source else {}
    if files:
        files = {**files, url(path): source}  # for a test that imports itself
    for mode in variants(flags):
        code = source
        if mode == "strict":
            code = '"use strict";\n' + code
        yield mode, dict(source=code, url=url(path), harness=harness, files=files,
                         module=mode == "module", **{"async": "async" in flags},
                         can_block="CanBlockIsFalse" not in flags,
                         **meta.get("negative", {}))


def timeout(*_):
    raise TimeoutError()


def init(root, binary):
    global ROOT, LIB, BINARY, PROC, LEFT
    ROOT, BINARY, PROC, LEFT = root, binary, None, 0
    LIB = {p.relative_to(ROOT / "harness").as_posix(): p.read_text(encoding="utf-8")
           for p in (ROOT / "harness").rglob("*.js")}
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    resource.setrlimit(resource.RLIMIT_AS, (1536 << 20, 1536 << 20))
    signal.signal(signal.SIGALRM, timeout)


def stop():
    global PROC
    if PROC:
        PROC.kill()
        PROC.wait()
        PROC.stdin.close()
        PROC.stdout.close()
        PROC = None


def execute(case):
    global PROC, LEFT
    if LEFT == 0:
        stop()
    if PROC is None:
        # Each thread's own malloc arena reserves address space, which the
        # limit of `init` counts: agents would exhaust it.
        PROC = subprocess.Popen([BINARY], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                env=dict(os.environ, MALLOC_ARENA_MAX="2"))
        LEFT = 128
    LEFT -= 1
    if "$262.agent" in case["source"]:
        LEFT = 0  # an agent thread may outlive its case
    data = json.dumps(case, ensure_ascii=False).encode() + b"\n"
    try:
        signal.alarm(30)
        PROC.stdin.write(data)
        PROC.stdin.flush()
        answer = PROC.stdout.readline()
        if not answer:
            raise BrokenPipeError()
        error = json.loads(answer)["error"]
        return ("FAIL", error) if error is not None else ("PASS", "")
    except TimeoutError:
        stop()
        return "TIMEOUT", "host exceeded 30s"
    except BrokenPipeError:
        stop()
        return "CRASH", "host exited"
    finally:
        signal.alarm(0)


def run(path):
    return [(path.as_posix(), mode, *execute(case)) for mode, case in cases(path)]


def directory(name):
    return "/".join(name.split("/")[1:-1][:2])


def retry(name):
    """Whether a case stopped by the host's one-second deadline passes with a longer one."""
    path, mode = name.rsplit(" ", 1)
    case = next(case for variant, case in cases(Path(path)) if variant == mode)
    return name, *execute({**case, "deadline": 10})


def check(current, baseline, slow):
    """`slow` are the cases that pass given more time: how fast this machine is decides whether
    they meet the deadline, so here they count as passes. A wrong answer never does."""
    problems = []
    adjustments = collections.Counter(directory(name) for name in slow)
    if current["revision"] != baseline["revision"] or current["files"] != baseline["files"]:
        problems.append("suite changed")
    for key in current["groups"].keys() | baseline["groups"].keys():
        new = collections.Counter(current["groups"].get(key, {}))
        old = collections.Counter(baseline["groups"].get(key, {}))
        if (new.total() != old.total() or new["PASS"] + adjustments[key] < old["PASS"]
                or new["CRASH"] > old["CRASH"] or new["TIMEOUT"] > old["TIMEOUT"]):
            problems.append(f"{key}: {dict(old)} -> {dict(new)}")
    for case in sorted(set(current.get("aborts", [])) - set(baseline.get("aborts", []))):
        problems.append(f"new crash or timeout: {case}")
    if problems:
        raise SystemExit("\n".join(sorted(problems)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", type=Path)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--output", type=Path, default=Path("test262-results.jsonl"))
    parser.add_argument("--record", action="store_true")
    parser.add_argument("--baseline", type=Path, default=BASE)
    args = parser.parse_args()
    root = args.suite.resolve()
    sha = subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip()
    if sha != REV:
        raise SystemExit(f"expected test262 at {REV}, got {sha}")
    paths = sorted(p.relative_to(root) for p in (root / "test").rglob("*.js")
                   if not p.name.endswith("_FIXTURE.js"))
    counts = collections.defaultdict(collections.Counter)
    total = collections.Counter()
    aborts = []
    deadlines = set()
    if not paths:
        raise SystemExit("empty suite")
    with args.output.open("w", encoding="utf-8") as out, multiprocessing.Pool(
            args.jobs, initializer=init, initargs=(root, args.binary.resolve())) as pool:
        for index, batch in enumerate(pool.imap(run, paths, chunksize=12), 1):
            for name, mode, status, reason in batch:
                group = directory(name)
                counts[group][status] += 1
                total[status] += 1
                if status == "FAIL" and reason == "script deadline exceeded":
                    deadlines.add(f"{name} {mode}")
                if status in ("CRASH", "TIMEOUT"):
                    aborts.append(f"{name} {mode} {status}")
                print(json.dumps([name, mode, status, reason]), file=out)
            if index % 2000 == 0:
                print(index, total, flush=True)
        print(len(paths), total, flush=True)
        slow = set()
        for name, status, reason in pool.imap_unordered(retry, sorted(deadlines)):
            print("Past the deadline:", name, "passes in 10 s" if status == "PASS" else reason)
            if status == "PASS":
                slow.add(name)
    current = {"revision": REV, "files": len(paths), "groups": counts, "totals": total,
               "aborts": aborts}
    if args.record:
        args.baseline.write_text(json.dumps(current, sort_keys=True, indent=2) + "\n")
    else:
        check(current, json.loads(args.baseline.read_text()), slow)


if __name__ == "__main__":
    main()

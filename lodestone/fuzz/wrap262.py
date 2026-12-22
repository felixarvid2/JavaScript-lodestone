#!/usr/bin/env python3
"""Runs test262 tests inside another construct and reports crashes and new failures.

    wrap262.py TEST262 QJS MODE DIRS [--step N] [--offset K] [--jobs J] [--qjs-arg A]...

MODE is one of the names in WRAP; DIRS a comma-separated list under test/. A test is reported as
CRASH when the engine panics or throws an InternalError, and as DIFF when it fails here but passes
as written. `plain --qjs-arg=--gc-stress=1`, with a `--features gc-stress` build, finds missed roots.
"""

import argparse
import concurrent.futures as futures
import json
import pathlib
import re
import subprocess
import tempfile


def text(source):
    return json.dumps(source).replace("\u2028", "\\u2028").replace("\u2029", "\\u2029")


WRAP = {
    "plain": lambda s: s,
    "eval": lambda s: f"(function(){{eval({text(s)})}})();",
    "with": lambda s: f"with({{zz_:1}}){{eval({text(s)})}}",
    "function": lambda s: f"Function({text(s)})();",
    "arrow": lambda s: f"(()=>{{{s}\n}})();",
    "generator": lambda s: f"[...(function*(){{{s}\n}})()];",
    "async": lambda s: f"(async function(){{{s}\n}})()"
    ".catch(e=>{print('Test262:AsyncTestFailure:'+e)});",
    "try": lambda s: "(function(){for(let q_=0;q_<2;q_++){try{let z_=()=>q_;"
    f"{s}\n}}finally{{q_++}}}}}})();",
}


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("test262", type=pathlib.Path)
    parser.add_argument("qjs")
    parser.add_argument("mode", choices=WRAP)
    parser.add_argument("dirs")
    parser.add_argument("--step", type=int, default=1)
    parser.add_argument("--offset", type=int, default=0)
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--qjs-arg", action="append", default=[])
    args = parser.parse_args()

    harness = args.test262 / "harness"
    common = "".join(
        (harness / name).read_text() for name in ("assert.js", "sta.js", "doneprintHandle.js")
    )
    tests = args.test262 / "test"
    paths = sorted(
        path
        for directory in args.dirs.split(",")
        for path in (tests / directory).rglob("*.js")
        if "_FIXTURE" not in path.name
    )[args.offset :: args.step]

    def run(source, directory, path):
        script = pathlib.Path(directory) / f"{abs(hash(path))}.js"
        script.write_text(source)
        command = [args.qjs, *args.qjs_arg, str(script)]
        try:
            done = subprocess.run(
                command, capture_output=True, text=True, errors="replace", timeout=10
            )
        except subprocess.TimeoutExpired:
            return False, "timeout"
        finally:
            script.unlink()
        output = done.stdout + done.stderr
        return done.returncode == 0 and "AsyncTestFailure" not in output, output

    def check(path, directory):
        source = path.read_text(errors="replace")
        front = re.search(r"/\*---(.*?)---\*/", source, re.S)
        front = front.group(1) if front else ""
        if re.search(r"negative:|module|raw", front) or "$262" in source:
            return None
        listed = re.search(r"includes:\s*\[(.*?)\]", front, re.S)
        includes = (
            [name.strip() for name in listed.group(1).split(",")]
            if listed
            else re.findall(r"^\s+-\s+(\S+\.js)\s*$", front, re.M)
        )
        prelude = common + "".join((harness / name).read_text() for name in includes)
        strict = '"use strict";' if "onlyStrict" in front else ""
        plain = f"{strict}{prelude}\n;{source}"
        wrapped = (
            plain if args.mode == "plain" else f"{prelude}\n;" + WRAP[args.mode](strict + source)
        )
        passed, output = run(wrapped, directory, path)
        if passed:
            return None
        if "panicked" in output or "InternalError" in output:
            return "CRASH", output.strip()[-300:]
        if args.mode != "plain" and run(plain, directory, path)[0]:
            return "DIFF", next((line for line in output.splitlines() if line), "")
        return None

    with tempfile.TemporaryDirectory() as directory, futures.ThreadPoolExecutor(args.jobs) as pool:
        for path, result in zip(paths, pool.map(lambda path: check(path, directory), paths)):
            if result:
                print(result[0], path.relative_to(tests), result[1], flush=True)
    print("ran", len(paths))


if __name__ == "__main__":
    main()

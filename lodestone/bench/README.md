# Benchmark: ours, Boa and QuickJS

One machine, one build profile (`lto = "fat"`, one codegen unit), one process per measurement.
Engines: this repository, Boa 0.22.0 with Lodestone's patches (features as in `lode-js`) and
QuickJS in C through `rquickjs` 0.15. This is a separate Cargo project, so the engine never
depends on Boa or C.

## Setup (once)

```sh
python3 lodestone/bench/run.py setup --lodestone /path/to/Lodestone
```

It links `vendor/lodestone` to that checkout (gitignored), clones Octane at a fixed revision into
`/home/user/ext/octane` and downloads the corpus into `/home/user/ext/corpus` (`BENCH_EXT` moves
both). Needs a C compiler for QuickJS.

## Run

```sh
python3 lodestone/bench/run.py all          # the full run, on a quiet machine
python3 lodestone/bench/run.py all --quick  # smoke test of each part
```

Parts: `octane`, `parse`, `startup`, `calls`; `--reps N` changes the repetitions. The report is
printed and written to `results/<part>.md` (gitignored). It is marked preliminary for `--quick`
or when the load average is above 1.5 at the start. A full run takes about 10 minutes on a 4-core
machine.

`live.py` compares two builds of `lode-shell` on Lodestone's 50 live sites; see its docstring.
`profile_sites.py` does the same under `perf` and splits the time between the engine and Lodestone.

## What is measured

- **Octane**: each program in its own process, 60 s limit, the program's own score (wall clock). zlib is left out (it
  needs a shell's `read`; with a stub no engine ends in time).
- **Parse and compile**: the files of `corpus.json` (production browser bundles from npm, pinned by
  version and sha256), classic scripts, not run. It stands in for Lodestone's live-site corpus.
- **Start-up**: runtime, context and `eval("1+1")`; then parse and compile of the `.js` files under
  Lodestone's `crates/lode-js/src/dom` (not run: they need host objects).
- **Calls**: a million from a JavaScript loop to a native `add`, and a million from Rust to a
  JavaScript `add`.

CPU time is the process CPU clock around the measured part only. Heap figures come from a second
binary, `lode-bench-mem`, that counts allocations (QuickJS uses the same allocator there); timing
runs use the system allocator.

## Caveats

- Compile without running: ours uses the Test262 worker's `compile_script`; Boa
  `Script::parse` + `codeblock`; `rquickjs` has no safe equivalent, so QuickJS gets `throw 0;` in
  front of the script, which also instantiates the top-level declarations and copies the source.
- Boa's recursion and stack limits are raised for Octane.
- QuickJS keeps nothing after `throw 0`, so its retained size after compiling is not reported.

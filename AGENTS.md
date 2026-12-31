# Working in this repository

The JavaScript engine for [Lodestone](https://github.com/felixarvid2/Lodestone), continued from
quickjs-oxide 0.5.0. Read [docs/PLAN.md](docs/PLAN.md) (goal, phases, gates) first, then
[docs/architecture.md](docs/architecture.md). Before touching the heap or a builtin, read the
rooting rule in [core/README.md](core/README.md): a missed root is the most common bug here.

## Layout

`core/` heap, bytecode, loop, builtins · `regexp/` regular expressions and Unicode ·
`src/engine/compiler` front end and lowering · `src/engine/api` embedding API ·
`apps/cli` the `qjs` shell · `lodestone/` what Lodestone needs: conformance host, comparison and
benchmark tools. Upstream's own guides are in `docs/upstream/`; its benchmark rules there do not
apply here.

## Rules

- `unsafe` is forbidden in every crate. Do not add dependencies without a reason in the commit.
- ECMA-262 decides behaviour, not QuickJS. Lodestone needs `with`, direct `eval`,
  `Symbol.species` and `Symbol.unscopables`; upstream left them out by decision, we do not.
- Do not copy code from browser engines (LibJS, V8, JavaScriptCore, SpiderMonkey). Techniques are
  fine. Tests may be copied with their licence notice. The owner's exception: code of Sanderling's
  `js/` (BSD-3-Clause) may be adapted, named in the file's header and in `NOTICE`. Its `engine/` is
  under MPL 2.0: leave that.
- Keep licence headers and `NOTICE` for code that came from upstream.
- The loop function `run_at` is sensitive: put rare work out of line.

## Checks before a commit

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p quickjs-oxide-core --features gc-stress   # heap, builtin or VM changes
```

Pass counts in `lodestone/test262.json` may only go up. Performance claims need numbers from
`lodestone/bench`, measured with nothing else running.

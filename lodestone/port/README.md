# Lodestone on this engine

`lodestone.patch` makes Lodestone (`de3e87f`) use this engine through
[`lodestone/boa`](../boa), which has the API of `boa_engine`. It expects this repository at
`third_party/javascript-lodestone` in Lodestone (the submodule of [the plan](../../docs/PLAN.md), or a
link while trying it out) and Rust 1.97 or later:

```sh
git submodule add https://github.com/felixarvid2/JavaScript-lodestone third_party/javascript-lodestone
git am third_party/javascript-lodestone/lodestone/port/lodestone.patch
```

Not in the patch: removing `third_party/boa`, the submodule checkout in the CI jobs and the
documents. What the port changes in `lode-js` is mostly code that is no longer needed, such as the walk over Boa's syntax tree for module requests and the base frame that
caught exceptions.

`crates/lode-js/build.rs` compiles the bindings' JavaScript to images
([docs/code-images.md](../../docs/code-images.md)) that the engine loads instead of parsing the
source for every page. An image of another engine version is passed over and the source compiled,
so a stale one costs time, not correctness. About 15 kB of short scripts written inline in Rust are
still compiled at start.

To run the ported tests:

```sh
cargo test -p lode-js
```

# Lodestone on this engine

`lodestone.patch` makes Lodestone (`cce2a67`) use this engine through
[`lodestone/boa`](../boa), which has the API of `boa_engine`. Apply it with `git am`; the two paths
under `[patch.crates-io]` in `Cargo.toml` and the engine's Rust version (1.97 or later) are the only
things that depend on where this repository is checked out.

It is kept here so that the work is not lost: Lodestone itself is unchanged. What the port changes
in `lode-js` is mostly code that is no longer needed, such as the walk over Boa's syntax tree for
module requests and the base frame that caught exceptions.

`crates/lode-js/build.rs` compiles the bindings' JavaScript to images
([docs/code-images.md](../../docs/code-images.md)) that the engine loads instead of parsing the
source for every page. An image of another engine version is passed over and the source compiled,
so a stale one costs time, not correctness. About 15 kB of short scripts written inline in Rust are
still compiled at start.

To run the ported tests, with this repository at the path the patch names:

```sh
cargo test -p lode-js
```

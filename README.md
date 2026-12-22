# JavaScript-lodestone

En JavaScript-motor i säker Rust för webbläsarmotorn
[Lodestone](https://github.com/felixarvid2/Lodestone). Den ska ersätta Boa där.

Motorn är en fork av [quickjs-oxide](https://github.com/pocket-nexus/quickjs-oxide)
(MIT), importerad med historik från commit `d0bd0da8` (version 0.5.0, 2026-12-21).
Uppströms README finns i [docs/upstream/README.md](docs/upstream/README.md) och
licenserna i [LICENSE](LICENSE), [NOTICE](NOTICE) och [LICENSES](LICENSES).

- Plan och faser: [docs/PLAN.md](docs/PLAN.md)
- Så är motorn uppbyggd: [docs/architecture.md](docs/architecture.md) och [core/README.md](core/README.md)

## Bygg och testa

```sh
cargo build --release
cargo test --workspace
target/release/qjs -e 'console.log(1 + 1)'
```

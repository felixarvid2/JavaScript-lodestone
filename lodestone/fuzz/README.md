# Differential and robustness fuzzing

Seeded generators of small programs, run in Node (22) and in `qjs`, with the output compared.

```sh
cargo build --release -p quickjs-oxide-cli
python3 lodestone/fuzz/run.py lodestone/fuzz/g_sem.py target/release/qjs 0 100   # seeds 0..10000
python3 lodestone/fuzz/deep.py target/release/qjs                                # crashes and hangs only
```

`run.py GEN QJS FIRST LAST` runs batches FIRST..LAST of 100 cases; case `seed` is
`gen(random.Random(seed))`. For missed roots, point it at a script that runs a `--features
gc-stress` build with `--gc-stress=1` (slow: use few batches; a timeout is not a finding).

| generator | covers |
|---|---|
| `g_arr.py` | Array and TypedArray methods with observable arguments, order of operations |
| `g_obj.py` | Object, Reflect, JSON, Map, Set, Symbol, Date; `TZ=...` changes the zone |
| `g_sem.py` | classes, destructuring, `with`, `eval`, arguments, templates, `finally` |
| `g_async.py` | async functions, generators and async generators: order of microtasks |
| `g_destr.py` | literals against assignment patterns (the parser guesses which) |
| `g_dense.py` | string slices, dense array paths, typed element access |
| `g_cond.py` | conditions in conditions (`&&`, `||`, `?:`, `?.`, `??`, `typeof`) in loops, `switch` and `try` |
| `g_eval.py` | direct and indirect `eval`, `Function`, `with`; closures over their lexicals |

## test262 in other places, and compile times

`wrap262.py` runs test262's tests inside a direct `eval`, a `with`, an arrow function, a generator
or a `try` in a loop, and compares with the test as written. Most DIFFs are tests that rely on
global `var`s, a leading `"use strict"` or `yield` as a name; a CRASH is always a bug.

```sh
python3 lodestone/fuzz/wrap262.py ~/test262 target/release/qjs eval language,annexB --step 5
cargo build --release -p quickjs-oxide-cli --features gc-stress --target-dir target/gc
python3 lodestone/fuzz/wrap262.py ~/test262 target/gc/release/qjs plain language,built-ins \
    --step 5 --qjs-arg=--gc-stress=1
```

`scaling.py` compiles some fifty forms at growing lengths and prints those that grow too fast.

## Differences to expect

Not bugs, or implementation-defined; the generators remove most of them. Lines that only differ in
these can be skipped:

- error messages; the order in which `has` traps of a `with` object run (V8 asks fewer times);
- sort comparator calls (`qjs` skips identical values), printing of lone surrogates, property
  order of built-ins, non-decimal `toString(radix)` of non-integers, locale methods;
- V8 departs from the specification where: a typed array is the prototype of the receiver of a
  write; `return(rejected)` or `throw()` reaches `yield*`; a strict-mode call is assigned to; a
  pattern is applied to `undefined`; `resize` runs inside a value's `valueOf`.

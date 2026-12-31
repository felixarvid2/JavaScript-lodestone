# Deviation ledger

This ledger lists where quickjs-oxide departs from QuickJS 2026-06-04, as
described in [compatibility](compatibility.md). ECMA-262 and Test262 are the
source of truth; QuickJS 2026-06-04 is the reference only where the
specification leaves a behavior to the implementation or the host. A
departure is therefore one of two kinds:

- an **approved target deviation** below: a behavior that differs from both
  QuickJS by the maintainer's decision, or that follows the specification
  where pinned
  QuickJS fails a Test262 variant;
- a **specification departure of QuickJS**, registered in
  [`quickjs-spec-departures.tsv`](../dev-support/quickjs-spec-departures.tsv)
  as `QUICKJS-SPEC-NNN` (see [below](#quickjs-specification-departures)):
  quickjs-oxide follows the specification clause where QuickJS does not.

Each entry covers exactly the observable behavior and test variants it names;
any other mismatch with QuickJS where the specification leaves the behavior
open, and any mismatch with the specification, is a defect.

## Approved target deviations

Upstream decided on 2026-10-16 to leave out `with`, direct `eval`,
`Symbol.unscopables` and realms (its `TARGET-*` entries). This fork implements
all four and `Symbol.species`, so those entries are gone.
[`dropped-variants.tsv`](../dev-support/test262/dropped-variants.tsv) keeps
upstream's list of the Test262 variants that need the features; they are
expected to pass here.

### EVAL-ASSIGNMENT-ORDER-001

- Status: known defect, as in QuickJS.
- Surface: `x = (eval("var x = 2"), 1)` in a sloppy function whose own `x`
  comes only from that `eval`.
- Behavior: the assignment writes the new local `x`. ECMA-262 resolves the
  left side before the right side runs, so it should write the outer `x`.
  Assignments inside an authored `with` do resolve first.
- Evidence: Test262 `language/expressions/{assignment,compound-assignment}`,
  the 13 files `S11.13.*_A6*`.

### POW-ROUNDING-001

- Status: approved target; `**` and `Math.pow` use the pinned `libm` on every
  platform, where QuickJS uses the platform's `pow`.
- Behavior: in 20 of the oracle's 1,421 power cases the two give neighbouring
  doubles, never more. Neither is always the correctly rounded one:
  with x = 1 - 2^-53, `x ** -1` (`1.0000000000000002`, glibc `1`) and
  `x ** 0.5` are correct here, `x ** 1.5` and `2 ** 1.5`
  (`2.82842712474619`, glibc `2.8284271247461903`) are not. ECMA-262 leaves the
  precision of Number::exponentiate to the implementation.
- Evidence: `number_power_matrix_matches_pinned_quickjs`.

### ECMASCRIPT-WEAKREF-LIFETIME-001

- Status: approved target; kept-object execution scopes and ordinary argument
  ownership transfer are implemented.
- Surface: WeakRef target liveness, FinalizationRegistry cleanup scheduling, and
  observable argument lifetimes during function calls.
- Authority: the maintainer explicitly directed that ECMAScript govern this
  behavior. Pinned QuickJS is a comparison implementation for its weak-reference
  results and argv-copy conditions.
- Required behavior: WeakRef construction and successful dereferencing keep
  targets alive through the current synchronous execution sequence via the
  effect of `AddToKeptObjects`. The host schedules `ClearKeptObjects` at an
  appropriate completed-execution boundary. Nested calls, parameter writes,
  and explicit GC must preserve this guarantee. FinalizationRegistry cleanup
  callbacks must not interrupt synchronous ECMAScript execution.
- Call ownership: preserve observable arguments values, mapped bindings,
  closure/eval access, rest values and suspended state. Ordinary calls may
  transfer argument ownership without a second original-argument owner.
  Neither universal retention until return nor immediate collection of dead
  values is a language requirement.
- Baseline evidence: pinned QuickJS evaluates
  `new WeakRef({}).deref() === undefined` to `true`. Rust returns the required
  `false`, with coverage for object and symbol targets, explicit GC, nested
  execution scopes, errors, panic cleanup and job dispatch.
  `Runtime::with_execution_turn` groups multiple embedding entries when the
  host requires one synchronous execution sequence. Job dispatch is rejected
  during an active turn and leaves the pending FIFO entry queued.
- Acceptance: cover construction and repeated successful dereferencing within
  one synchronous execution, nested host re-entry and GC, permitted clearing
  boundaries, asynchronous cleanup, and arguments/closure aliasing. Across a
  permitted clearing boundary, collection is permitted but optional.
- Specification: [WeakRef](https://tc39.es/ecma262/multipage/managing-memory.html#sec-weak-ref-objects),
  [liveness and execution](https://tc39.es/ecma262/multipage/executable-code-and-execution-contexts.html#sec-liveness),
  [ClearKeptObjects](https://tc39.es/ecma262/multipage/executable-code-and-execution-contexts.html#sec-clear-kept-objects).

### TEST262-ARROW-FOR-HEAD-001

- Status: approved target deviation.
- Approved by: review under the repository maintainer's standing delegation of
  Feature Parity implementation judgment.
- Surface: early-error parsing of an arrow expression in a classic `for`
  statement head created through the `Function` constructor.
- Exact Test262 keys:
  - `test/staging/sm/statements/arrow-function-in-for-statement-head.js` in the
    `sloppy` variant;
  - the same path in the `strict` variant.
- Upstream anchor: the pinned release's `test262_errors.txt` records both
  variants at `arrow-function-in-for-statement-head.js:13` because no
  `SyntaxError` is thrown.
- Rationale: retain the Rust parser's Test262-conforming early `SyntaxError`
  instead of reproducing this pinned QuickJS known failure. The constructed
  function body is parsed independently, so the same target difference is
  observable from both outer Test262 variants.
- Compatibility impact: source relying on pinned QuickJS accepting
  `for (x => 0 in 1;;) break;` through `Function` is rejected by Rust. The
  deviation does not broaden which arrow or `for` forms are rejected beyond
  this invalid grammar family.

Minimal probe:

```js
try {
  Function("for (x => 0 in 1;;) break;");
  print("accepted");
} catch (error) {
  print(error.name);
}
```

From the repository root:

```sh
./target/oracle/quickjs-2026-06-04/qjs -e 'try{Function("for (x => 0 in 1;;) break;");print("accepted")}catch(e){print(e.name)}'
cargo run --quiet --locked --bin qjs -- -e 'try{Function("for (x => 0 in 1;;) break;");print("accepted")}catch(e){print(e.name)}'
```

Pinned QuickJS prints `accepted`; Rust prints `SyntaxError`.

## Extensions

Explicit resource management (`using`, `Symbol.dispose`,
`Symbol.asyncDispose`, `DisposableStack`) is beyond QuickJS 2026-06-04. The
oracle probe of `Symbol` leaves the two symbols out of the keys it compares.

## QuickJS specification departures

Where pinned QuickJS departs from a clause of ECMA-262, quickjs-oxide follows
the clause. Each such behavior is registered in
[`quickjs-spec-departures.tsv`](../dev-support/quickjs-spec-departures.tsv)
with an identifier `QUICKJS-SPEC-NNN`, the clause, a summary and, where one
exists, the Test262 test that reaches it. The 75 entries cover, among others,
BigInt decrement outside `int64`, a bound function's prototype and
`toString`, the order of `Object.defineProperties`, the Proxy invariants and
traps, the Promise combinators, the Atomics, `ArrayBuffer`, `DataView` and
typed-array check orders, spread and `for await` iterator handling, the
iterator helpers, the async generator driver, `await` in the parameters of
nested arrows, `Error.prototype.stack` as an
accessor, for-in over keys added during
the loop, global declaration instantiation, `Math.sumPrecise`,
`BigInt.asIntN`/`asUintN`, and the RegExp and String protocols.

Entries 090 to 099 add what QuickJS does not have, from proposals where
ECMA-262 has no clause yet: `import defer` and `import source`,
`Atomics.waitAsync`, `Promise.allKeyed` and `allSettledKeyed`, `Iterator.zip`,
`zipKeyed`, `chunks`, `windows`, `includes` and `join`, and the legacy
`RegExp` static properties; and they correct `Promise.try`, two sloppy `if`
function declarations of one name, colonless keys in object patterns, `source`
of an escaped line terminator and the `this` of a call to a function declared
by `eval`.

Every oracle case or fixture whose QuickJS output differs for one of these
reasons is attributed to its entry, in
[`oracle-attributions.tsv`](../dev-support/oracle-attributions.tsv) or the
`deviation` column of
[`quickjs-fixture-gates.tsv`](../dev-support/quickjs-fixture-gates.tsv), and
the oracle runner requires such a case to still differ from QuickJS.
`check-oracle-registry.py` requires every registry entry to be attributed and
every attribution to name a registry entry or a ledger entry.

What the specification leaves open follows QuickJS and is not a departure:
error message text and `stack`, the printer, the creation order of the
intrinsics' properties, the sort comparator's call sequence, for-in order
within its constraints, NaN bit patterns and resource limits (argument
counts, string length, nesting and recursion depths).

Two parser rules that are not departures: in sloppy code a call as the target
of `=`, `op=`, `++`, `--` or `for`-`in`/`of` (Annex B's web-compatible rule)
throws a `ReferenceError` when it runs; with `&&=`, `||=`, `??=`, in patterns
and in strict code it stays an early `SyntaxError`, as QuickJS has it
everywhere.

## Error stacks

An error keeps the text of the backtrace it was made with out of reach of
scripts, and reads it through the `Error.prototype.stack` accessor
(QUICKJS-SPEC-070): errors have no own `stack` property, the getter gives
`undefined` on an object that is not an error, and the setter takes strings
only and defines an ordinary own property. Deleting `err.stack` therefore
leaves the backtrace readable.

As pages expect of a browser, and unlike QuickJS:

- `Error.captureStackTrace(object, constructorOpt)` gives `object` an own,
  writable, non-enumerable `stack` of the running frames, without those from
  the innermost activation of `constructorOpt` inwards.
- `Error.stackTraceLimit` bounds the lines. It starts at 64, not V8's 10, and
  a value that is not a number counts as 64; above 10,000 counts as 10,000.
- The text starts with a `Name: message` line, as in V8: what
  `Error.prototype.toString` would give when the error is made (or
  `captureStackTrace` is called), read from data properties alone, without
  running code. A name set after construction does not change it. The lines
  below it are QuickJS's, each ending in a newline. The printer leaves the
  line out, since it prints `name` and `message` itself.

A frame that called into Rust, which ran JavaScript again, has its line and
column for calls, `new`, spread, property reads (dotted or computed), dotted
property writes, `+`, `instanceof`, iteration, destructuring, `super`
properties and suspension. Elsewhere (the other operators and computed
writes) the line has the file alone, unless the error is thrown through the
frame, which places it: recording the instruction there would grow the
interpreter loop.

## Error messages

The specification leaves the messages open. Without an embedder (`qjs`, the
oracle tests) they are QuickJS's. With one installed, as Lodestone's facade
does, they are worded as browsers word them, since scripts match on them:
`g.patch is not a function`, `Cannot read properties of undefined (reading
'x')`, `o.list is not iterable`.

- `core/src/vm/wording.rs` holds the words. Most errors are thrown with
  QuickJS's text and translated by its table; those that show a value or name
  an expression make their own (`error::worded`).
- A value is shown without running any JavaScript, so accessors and proxies
  are not asked.
- The name is what the source has at the instruction's position
  (`naming.rs`), read when the error is made; a program that throws nothing
  pays nothing. Where the instruction has no position of its own, as in
  `let [x] = q`, the message says what the value is: `number 5 is not
  iterable (cannot read property Symbol(Symbol.iterator))`.
- `lodestone/boa/engine/tests/messages.rs` compares 246 with Node 22's. Known
  to differ: many syntax errors, and spread of something not iterable in a
  call's arguments.

## Open specification departures

quickjs-oxide still matches pinned QuickJS in these areas where QuickJS
departs from the specification. Each is a defect to be returned to its
clause.

| Area | Behavior shared with QuickJS |
| --- | --- |
| scoping | `catch` and parameter scopes, binding patterns |
| Annex B | block-level functions; a global `var` beside a masked global lexical |
| syntax | early errors and accepted forms around `async` methods, class bodies and directives |
| TDZ | the error kind a function-body lexical write throws |
| early errors | a top-level lexical beside a function of the same name (16.1.1); `delete a?.#x` |
| templates | a template calls the patchable `String.prototype.concat` (13.2.8.6) |
| references | `(a?.#m)()` loses its receiver; `null[k] = v` converts `k` before `ToObject`; a strict write to a sloppy function's name binding |
| lexer | `08.1_2`; `for (async <!-- …` |
| `%ThrowTypeError%` | it returns `undefined` when its receiver is a sloppy ordinary function, so `(function () {}).caller` is `undefined` (10.2.4.1, 17.1) |
| `Function.prototype.toString` of a built-in | prints the function's current own `name` instead of its `[[InitialName]]` (20.2.3.5) |

## Open implementation frontiers

- Deeply nested source throws a catchable `SyntaxError: stack overflow`, and
  the runtime continues afterward. QuickJS stops when its parser exceeds a
  one-MiB C stack budget, so its limit depends on C frame sizes and shifts by
  a few percent with the compiler that builds it. The Rust parser charges each
  recursive grammar edge a weight calibrated to one QuickJS reference build
  (`src/engine/compiler/stack_guard.rs`), and a token-edge stack check stops
  productions that carry no weight. Single-production chains such as
  parentheses, arrays, blocks or arrows therefore throw within that margin of
  QuickJS. Chains that interleave several productions (a function body inside
  a call argument, a method body inside an object literal, class heritage,
  class element and default-parameter heads) are the sum of their edge
  weights and can throw at a different depth than QuickJS. QuickJS also names
  the production where its check trips, for example
  `missing formal parameter`, where Rust reports `stack overflow`. The `qjs`
  CLI evaluates on a 32 MiB (release) thread so that release builds reach
  these depths.
- `JSON.parse`, its reviver walk and JSON modules throw a catchable
  `stack overflow` past fixed nesting budgets: 10,891 containers around a leaf
  for parsing (`SyntaxError`) and 3,630 for the reviver (`InternalError`).
  QuickJS checks its one-MiB C stack instead, so its limits shift with the
  compiler that builds it, fall as the caller's stack deepens, and differ
  between reviver kinds and module import paths. The budgets match a top-level
  call on the reference build; under 500 JavaScript frames, QuickJS stops near
  6,850 and 2,280. Far beyond the budget, QuickJS reports the overflow one
  token earlier. Parsing also samples the host stack, so a thread too small
  for the budget throws earlier rather than overflowing.
- `JSON.stringify` throws the stack overflow error past 100,000 open
  containers, so that a `toJSON` that nests a new object for ever ends.

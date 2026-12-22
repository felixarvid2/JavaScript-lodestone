# Deviation ledger

This ledger lists where quickjs-oxide departs from QuickJS 2026-06-04, as
described in [compatibility](compatibility.md). ECMA-262 and Test262 are the
source of truth; QuickJS 2026-06-04 is the reference only where the
specification leaves a behavior to the implementation or the host. A
departure is therefore one of two kinds:

- an **approved target deviation** below: a behavior that differs from both
  QuickJS and, for the `TARGET-*` entries, the specification, by the
  maintainer's decision, or that follows the specification where pinned
  QuickJS fails a Test262 variant;
- a **specification departure of QuickJS**, registered in
  [`quickjs-spec-departures.tsv`](../dev-support/quickjs-spec-departures.tsv)
  as `QUICKJS-SPEC-NNN` (see [below](#quickjs-specification-departures)):
  quickjs-oxide follows the specification clause where QuickJS does not.

Each entry covers exactly the observable behavior and test variants it names;
any other mismatch with QuickJS where the specification leaves the behavior
open, and any mismatch with the specification, is a defect.

## Approved target deviations

The `TARGET-*` entries record features upstream decided on 2026-10-16 the
engine does not implement. This fork has since implemented `with`, direct
`eval`, `Symbol.unscopables` and `Symbol.species`; the variants named after them in the evidence
below pass here. Their Test262 evidence is
[`dropped-variants.tsv`](../dev-support/test262/dropped-variants.tsv):
the 1,369 variants (D) that pass with the four features and fail without
them, each with its reason. Of these, 27 pass anyway (negative `with` tests
whose expected early error the front end gives either way) and are not
deviations; the other 1,342 fail by decision.

### EVAL-ASSIGNMENT-ORDER-001

- Status: known defect, as in QuickJS.
- Surface: `x = (eval("var x = 2"), 1)` in a sloppy function whose own `x`
  comes only from that `eval`.
- Behavior: the assignment writes the new local `x`. ECMA-262 resolves the
  left side before the right side runs, so it should write the outer `x`.
  Assignments inside an authored `with` do resolve first.
- Evidence: Test262 `language/expressions/{assignment,compound-assignment}`,
  the 13 files `S11.13.*_A6*`.

### TARGET-REALMS-001

- Status: approved target deviation (2026-10-17).
- Surface: realms.
- Authority: the maintainer's decision of 2026-10-16.
- Required behavior: one realm per runtime. No API creates a second context on a
  runtime (`Context::new` returns the runtime's one realm, and a request for
  another is `RuntimeError::Unsupported`); `$262.createRealm` throws `TypeError:
  realms are not supported`. Isolation uses separate runtimes.
- Baseline evidence: [`dropped-variants.tsv`](../dev-support/test262/dropped-variants.tsv)
  lists 488 variants of reason `realm`.
- Acceptance: `$262.createRealm()` under the Test262 host throws a `TypeError`
  with that message. The variants of reason `realm` fail by decision and are
  excluded from the Test262 metric's difference list; any other variant that
  fails is a defect.
- Specification:
  [Realms](https://tc39.es/ecma262/multipage/executable-code-and-execution-contexts.html#sec-code-realms).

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

## QuickJS specification departures

Where pinned QuickJS departs from a clause of ECMA-262, quickjs-oxide follows
the clause. Each such behavior is registered in
[`quickjs-spec-departures.tsv`](../dev-support/quickjs-spec-departures.tsv)
with an identifier `QUICKJS-SPEC-NNN`, the clause, a summary and, where one
exists, the Test262 test that reaches it. The 49 entries cover, among others,
BigInt decrement outside `int64`, a bound function's prototype and
`toString`, the order of `Object.defineProperties`, the Proxy invariants and
traps, the Promise combinators, the Atomics, `ArrayBuffer`, `DataView` and
typed-array check orders, spread and `for await` iterator handling, the
iterator helpers, the async generator driver, `Error.prototype.stack` as an
accessor, for-in over keys added during
the loop, global declaration instantiation, `Math.sumPrecise`,
`BigInt.asIntN`/`asUintN`, and the RegExp and String protocols.

Every oracle case or fixture whose QuickJS output differs for one of these
reasons is attributed to its entry, in
[`oracle-attributions.tsv`](../dev-support/oracle-attributions.tsv) or the
`deviation` column of
[`quickjs-fixture-gates.tsv`](../dev-support/quickjs-fixture-gates.tsv), and
the oracle runner requires such a case to still differ from QuickJS.
`check-oracle-registry.py` requires every registry entry to be attributed and
every attribution to name a registry entry or a `TARGET-*` ledger entry.

What the specification leaves open follows QuickJS and is not a departure:
error message text and `stack`, the printer, the creation order of the
intrinsics' properties, the sort comparator's call sequence, for-in order
within its constraints, NaN bit patterns and resource limits (argument
counts, string length, nesting and recursion depths).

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
- The text has no `Name: message` line first, as in Firefox and Safari.

A frame that called into Rust, which ran JavaScript again, has its line and
column for calls, `new`, spread, property reads (dotted or computed), dotted
property writes, `+`, `instanceof`, iteration, destructuring, `super`
properties and suspension. Elsewhere (the other operators and computed
writes) the line has the file alone, unless the error is thrown through the
frame, which places it: recording the instruction there would grow the
interpreter loop.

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
| templates | a template calls the patchable `String.prototype.concat` and converts after every substitution is evaluated (13.2.8.6) |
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

# Test262: vår baslinje mot Boas

Samma metod som Lodestone mäter Boa med: svit `2d7b22ad`, 54 110 filer, 103 968 varianter,
ny runtime per fall, samma `$262` och `print`, en sekunds skripttid, `TZ=UTC`.

| Körning | PASS | FAIL | CRASH | Andel PASS |
|---|---:|---:|---:|---:|
| Vår motor (`lodestone/test262.json`) | 82 394 | 21 572 | 2 | 79,25 % |
| Boa, sparad baslinje i Lodestone | 82 490 | 21 451 | 27 | 79,34 % |
| Boa, byggd och körd om här | 83 498 | 20 443 | 27 | 80,31 % |

Mot den sparade baslinjen ligger vi 96 under. Dagens Lodestone-kod ger Boa 1 008 fler
än den sparade filen (nästan allt i `annexB`; orsaken är inte utredd), så mot den är vi 1 104 under.
Test för test: Boa klarar 2 823 varianter som vi fallerar, vi klarar 1 719 som Boa fallerar.

Skillnader mot referensvärden: vi har inte dess gränser för källstorlek, nästling, loopvarv (1 miljon)
och rekursion (256). Motorns egna gränser gäller i stället.

## Kör om

```sh
git init /home/user/ext/test262 && cd /home/user/ext/test262   # utanför repot
git fetch --depth 1 https://github.com/tc39/test262 2d7b22ad527737bf5017469aacffb5fa7ba19c60
git checkout FETCH_HEAD && cd -
cargo build --release -p ljs-conformance     # bygg bara det paketet
TZ=UTC python3 lodestone/test262.py /home/user/ext/test262 target/release/ljs-conformance --jobs 2
```

Kräver PyYAML. Utan `--record` kontrolleras att ingen kataloggrupp har blivit sämre.

## Kataloger där vi är sämre än Boas sparade baslinje

33 grupper, netto -2375. Nettotal per grupp; enskilda test kan gå åt båda hållen.

| Katalog | Vi | Boa | Skillnad | Varianter |
|---|---:|---:|---:|---:|
| `language/expressions` | 21014 | 21446 | -432 | 21563 |
| `language/statements` | 17692 | 17925 | -233 | 18234 |
| `built-ins/TypedArray` | 2372 | 2602 | -230 | 2890 |
| `language/eval-code` | 224 | 452 | -228 | 454 |
| `intl402/DateTimeFormat` | 0 | 168 | -168 | 494 |
| `intl402/NumberFormat` | 0 | 154 | -154 | 506 |
| `intl402/ListFormat` | 0 | 130 | -130 | 162 |
| `built-ins/Array` | 5783 | 5911 | -128 | 6139 |
| `intl402/Segmenter` | 0 | 124 | -124 | 158 |
| `intl402/RelativeTimeFormat` | 0 | 106 | -106 | 160 |
| `intl402/Collator` | 0 | 82 | -82 | 132 |
| `intl402/PluralRules` | 0 | 76 | -76 | 116 |
| `built-ins/Atomics` | 434 | 498 | -64 | 796 |
| `intl402` | 0 | 40 | -40 | 44 |
| `intl402/Intl` | 0 | 34 | -34 | 132 |
| `built-ins/Promise` | 1256 | 1286 | -30 | 1466 |
| `built-ins/Error` | 110 | 130 | -20 | 186 |
| `language/rest-parameters` | 22 | 42 | -20 | 42 |
| `built-ins/SharedArrayBuffer` | 192 | 206 | -14 | 210 |
| `built-ins/Proxy` | 525 | 534 | -9 | 607 |
| `built-ins/Symbol` | 150 | 158 | -8 | 192 |
| `intl402/DisplayNames` | 0 | 8 | -8 | 114 |
| `intl402/Date` | 16 | 22 | -6 | 24 |
| `intl402/Number` | 6 | 12 | -6 | 14 |
| `language/identifier-resolution` | 16 | 21 | -5 | 22 |
| `intl402/String` | 14 | 18 | -4 | 38 |
| `language/directive-prologue` | 58 | 62 | -4 | 62 |
| `staging/explicit-resource-management` | 8 | 12 | -4 | 105 |
| `intl402/Array` | 2 | 4 | -2 | 4 |
| `intl402/BigInt` | 10 | 12 | -2 | 22 |
| `staging/source-phase-imports` | 0 | 2 | -2 | 4 |
| `language/function-code` | 280 | 281 | -1 | 281 |
| `language/types` | 206 | 207 | -1 | 211 |

## Kataloger där vi är bättre

24 grupper, netto +2279.

| Katalog | Vi | Boa | Skillnad | Varianter |
|---|---:|---:|---:|---:|
| `built-ins/RegExp` | 3698 | 2860 | +838 | 3792 |
| `annexB/language` | 836 | 205 | +631 | 895 |
| `annexB/built-ins` | 388 | 78 | +310 | 458 |
| `built-ins/Uint8Array` | 128 | 12 | +116 | 140 |
| `built-ins/ArrayBuffer` | 350 | 266 | +84 | 444 |
| `built-ins/DataView` | 930 | 870 | +60 | 1120 |
| `built-ins/WeakMap` | 279 | 246 | +33 | 281 |
| `built-ins/String` | 2466 | 2433 | +33 | 2473 |
| `staging/sm` | 2228 | 2196 | +32 | 2631 |
| `built-ins/Math` | 654 | 624 | +30 | 654 |
| `built-ins/Function` | 867 | 844 | +23 | 893 |
| `built-ins/Iterator` | 1008 | 988 | +20 | 1446 |
| `language/line-terminators` | 82 | 68 | +14 | 82 |
| `built-ins/WeakSet` | 168 | 154 | +14 | 170 |
| `language/module-code` | 594 | 585 | +9 | 604 |
| `language/literals` | 1040 | 1033 | +7 | 1041 |
| `staging/built-ins` | 16 | 12 | +4 | 16 |
| `built-ins/decodeURIComponent` | 112 | 108 | +4 | 112 |
| `built-ins/WeakRef` | 56 | 52 | +4 | 58 |
| `built-ins/FinalizationRegistry` | 92 | 88 | +4 | 94 |
| `built-ins/decodeURI` | 110 | 107 | +3 | 110 |
| `staging/Uint8Array` | 2 | 0 | +2 | 2 |
| `built-ins/Number` | 678 | 676 | +2 | 680 |
| `built-ins/ArrayIteratorPrototype` | 46 | 44 | +2 | 48 |

## Orsaker till våra fel

Varje fel räknas en gång. Indelningen bygger på felmeddelande, `features:` och testets källkod,
i den ordningen, så en enstaka variant kan höra hemma på en annan rad. Summa 21 574.

| Orsak | Våra fel | Varav Boa klarar |
|---|---:|---:|
| Temporal saknas | 13 562 | 0 |
| Intl saknas | 2 536 | 944 |
| `using` / `await using`, `DisposableStack`, `SuppressedError` | 810 | 62 |
| Värden: `$262.detachArrayBuffer` saknas | 638 | 0 |
| Direkt `eval` körs som indirekt | 552 | 534 |
| Realms (`$262.createRealm`) | 511 | 0 |
| `Symbol.species` läses inte | 502 | 502 |
| `import defer` / source phase (förslag) | 405 | 290 |
| `with` (inkl. `unscopables`) | 339 | 322 |
| Värden: `$262.agent` saknas | 224 | 0 |
| `Array.fromAsync` | 194 | 0 |
| `await-dictionary` (`Promise.allKeyed`) | 174 | 0 |
| `joint-iteration` (`Iterator.zip`) | 154 | 0 |
| `iterator-chunking` | 146 | 0 |
| ShadowRealm | 124 | 0 |
| `immutable-arraybuffer` | 123 | 2 |
| Äkta buggar och småsaker (nedan) | 119 | 35 |
| `Atomics.waitAsync` | 92 | 92 |
| `iterator-includes` | 80 | 0 |
| `error-stack-accessor` | 66 | 40 |
| Värden: `$262.IsHTMLDDA` | 54 | 0 |
| Decorators | 42 | 0 |
| `legacy-regexp` | 38 | 0 |
| Värden: `evalScript` är indirekt `eval` (som i Boa-körningen) | 18 | 0 |
| Värden: `$262.gc` | 17 | 0 |
| Värden: `Atomics.wait` får inte blockera | 14 | 0 |
| `json-modules` (fixturerna skickas inte) | 14 | 0 |
| `iterator-helpers` | 12 | 0 |
| `import-text` | 7 | 0 |
| `promise-try` | 4 | 0 |
| Mätmetoden: bara `_FIXTURE`-filer skickas till värden (samma för Boa) | 3 | 0 |

## Arbetslista: äkta buggar och småsaker

Allt som inte hör till en saknad funktion ovan. Det blev 19 kluster, inte 30: fler finns inte i resten.
Sorterat efter hur mycket vi tappar mot Boa.

| Arbete | Fel | Boa klarar | Exempel (under `test/`) |
|---|---:|---:|---|
| Funktionens length räknar rest-mönster: (...[a]) ger 1, ska ge 0 | 20 | 20 | `language/rest-parameters/expected-argument-count-binding-pattern-arrow-function.js` |
| Modul: export { "sträng" } from (arbitrary-module-namespace-names) | 4 | 4 | `language/module-code/export-expname-from-star-string.js` |
| for(let ..) tappar kopian per varv vid continue (closures ser slutvärdet) | 4 | 4 | `language/statements/for/scope-body-lex-boundary-continue-outer.js` |
| Privata fält på icke-utbyggbara objekt ska ge TypeError | 3 | 3 | `language/statements/class/elements/private-class-field-on-nonextensible-objects.js` |
| Lexikalisk regex: \z \A \Z (regexp-buffer-boundaries) | 16 | 2 | `built-ins/RegExp/buffer-boundaries/syntax/v-mode.js` |
| Parsern: mallsträng följd av / i en arrow-parameters standardvärde | 2 | 2 | `language/expressions/arrow-function/dflt-params-template-literal-division.js` |
| Iterator.prototype.join saknas | 32 | 0 | `built-ins/Iterator/prototype/join/closes-on-contents-coercion-exception.js` |
| Function.prototype.caller / arguments.callee.caller (äldre, utanför ECMA-262) | 12 | 0 | `staging/sm/Function/function-caller-restrictions.js` |
| Tilldelning till anropsuttryck f() = x ska vara ReferenceError vid körning, inte SyntaxError (Annex B) | 7 | 0 | `annexB/language/expressions/assignmenttargettype/callexpression-as-for-in-lhs.js` |
| continue mot yttre etikett i en etikettkedja: a: b: for(..) continue a | 4 | 0 | `language/statements/continue/labeled-continue-label-set-nested.js` |
| Annex B: funktion i block mot arguments/tidigare funktion | 3 | 0 | `annexB/language/function-code/block-decl-func-skip-arguments.js` |
| Array.prototype.sort läser och skriver index 0 när length = 1 | 2 | 0 | `built-ins/Array/prototype/sort/precise-length-1-no-access.js` |
| Date: skripttidsgräns (DST-uppslag för långsamt) | 2 | 0 | `staging/sm/Date/dst-offset-caching-5-of-8.js` |
| String.prototype.replace kraschar processen vid enorm ersättning (minnesallokering) | 2 | 0 | `staging/sm/String/replace-math.js` |
| super-uppslag i fel ordning (superPropOrdering) | 2 | 0 | `staging/sm/class/superPropOrdering.js` |
| Strikt läge: x = (this.x = 5) med okänt x ska ge ReferenceError | 1 | 0 | `language/identifier-resolution/assign-to-global-undefined.js` |
| Parameteruttryck: var arguments skuggar inte rätt | 1 | 0 | `staging/sm/Function/arguments-parameter-shadowing.js` |
| Klasskod ska vara strikt (strictExecution) | 1 | 0 | `staging/sm/class/strictExecution.js` |
| Generatorsyntax som ska avvisas accepteras | 1 | 0 | `staging/sm/generators/syntax.js` |

## Arbetslista: delarna av de stora luckorna

| Arbete | Fel | Boa klarar | Exempel (under `test/`) |
|---|---:|---:|---|
| syntax `import.defer()` / `import.source()` (Boa klarar den) | 293 | 288 | `language/expressions/dynamic-import/catch/nested-arrow-import-catch-import-defer-specifier-tostring-abrupt-rejects.js` |
| species: `TypedArray.prototype` | 246 | 246 | `built-ins/TypedArray/prototype/filter/BigInt/callbackfn-called-before-ctor.js` |
| direkt eval: `arguments`-krockar ska ge SyntaxError | 192 | 192 | `language/eval-code/direct/arrow-fn-a-following-parameter-is-named-arguments-arrow-func-declare-arguments-assign-incl-def-param-arrow-arguments.js` |
| `with`-satsen | 160 | 155 | `language/statements/with/12.10-0-1.js` |
| species: `Array.prototype` (ArraySpeciesCreate) | 134 | 134 | `built-ins/Array/prototype/concat/create-ctor-non-object.js` |
| `with` i övriga test (mest sammansatt tilldelning) | 142 | 130 | `built-ins/Proxy/has/call-with.js` |
| `Atomics.waitAsync` | 92 | 92 | `built-ins/Atomics/waitAsync/bad-range.js` |
| direkt eval: lokala variabler och `this` syns inte | 69 | 68 | `annexB/language/eval-code/direct/func-block-decl-eval-func-init.js` |
| direkt eval: `super` | 68 | 68 | `language/eval-code/direct/super-prop-method.js` |
| species: RegExp (`split`, `matchAll`) | 58 | 58 | `built-ins/RegExp/prototype/Symbol.matchAll/species-constructor-get-constructor-throws.js` |
| `using`-deklarationer | 94 | 44 | `language/statements/using/Symbol.dispose-method-called-with-correct-this.js` |
| `Error.prototype.stack` som accessor | 66 | 40 | `built-ins/Error/prototype/stack/getter-data-property-shadows.js` |
| direkt eval: privata namn (`#x`) | 38 | 38 | `language/expressions/class/elements/arrow-body-private-direct-eval-err-contains-arguments.js` |
| `Symbol.unscopables` | 37 | 37 | `language/expressions/arrow-function/unscopables-with-in-nested-fn.js` |
| species: `ArrayBuffer`/`SharedArrayBuffer.slice` | 34 | 34 | `built-ins/ArrayBuffer/prototype/slice/species-constructor-is-not-object.js` |
| direkt eval: `new.target` | 32 | 32 | `language/eval-code/direct/new.target-fn.js` |
| species: `Promise.prototype.then`/`finally` | 30 | 30 | `built-ins/Promise/prototype/finally/rejected-observable-then-calls-PromiseResolve.js` |
| direkt eval: strikt läge ärvs inte | 28 | 28 | `language/arguments-object/10.5-1-s.js` |
| direkt eval: `arguments` i klassfält ska ge SyntaxError | 12 | 12 | `language/expressions/class/elements/arrow-body-direct-eval-err-contains-arguments.js` |
| `await using` | 178 | 6 | `language/statements/await-using/block-local-use-before-initialization-in-prior-statement.js` |
| värden: `$262.detachArrayBuffer` (bara testvärden, liten insats) | 638 | 0 | `built-ins/ArrayBuffer/prototype/byteLength/detached-buffer.js` |
| realms: `$262.createRealm` (beslut: en realm per runtime) | 511 | 0 | `annexB/built-ins/RegExp/legacy-accessors/index/this-cross-realm-constructor.js` |

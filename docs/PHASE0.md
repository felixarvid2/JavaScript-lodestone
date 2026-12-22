# Fas 0: resultat

Mätt 2026-12-22 på samma maskin för alla motorer (4 kärnor, inget annat igång). Boa är 0.22.0 med
Lodestones lagningar, byggd som i `lode-js`. Hur mätningarna görs står i
[`lodestone/bench/README.md`](../lodestone/bench/README.md).

## Slutsats

**Valet av quickjs-oxide håller.** Inget av kraven i fas 0 föll. @@SLUTSATS@@

## Kraven i grind 1

| Krav (PLAN avsnitt 4) | Resultat | Läge |
|---|---|---|
| Octane, varje program minst 4x Boa | @@OCT@@ | @@OCTL@@ |
| Parsa och kompilera skript, högst 15 s | @@PARSE@@ | @@PARSEL@@ |
| Motorns CPU-tid på de 50 sajterna högst hälften | Inte mätt: sajterna nås inte härifrån. Se sidorna nedan. | Återstår |
| Starta en sidkontext, högst hälften | @@START@@ | Klart |
| Test262, minst 82 490 och inga nya krascher | @@T262@@ | Klart |

## Mätningar

### Octane

@@OCTTAB@@

### Skript från npm

@@PARSETAB@@

Skripten är produktionspaket från npm, låsta i `lodestone/bench/corpus.json`. De ersätter de 4 460
skripten från livesajterna, som inte är sparade någonstans jag når.

### Start av kontext

@@STARTTAB@@

### Hela sidor i `lode-shell`

CPU-tid för hela processen, median av fem:

@@PAGETAB@@

@@PAGETXT@@

## Vad som gjordes

- **Språket.** `with`, direkt `eval`, `Symbol.species`, `Symbol.unscopables`, flera realms, `using`,
  `import defer` och `import source`, `Array.fromAsync`, `Atomics.waitAsync`, `Iterator.zip` med
  flera. Kvar av test262 är nästan bara `Temporal`, `Intl` och förslag på tidigt stadium.
- **Fasaden** i `lodestone/boa` har Boas API. `lode-js` går igenom sina 784 egna tester och 81
  integrationstester på vår motor. Ändringen i Lodestone ligger som en patch i `lodestone/port`;
  Lodestones eget repo är orört.
- **Lat kompilering.** Funktioner kompileras vid första anropet. Bindningarnas skript kompileras när
  Lodestone byggs och laddas färdiga.
- **Robusthet.** Djup nästling, minnestak och avbrott testas i `tests/hostile_scripts.rs`. Långa
  inbyggda anrop kan nu avbrytas, vilket varken Boa eller forken klarade.
- **Fuzzning mot Node** (cirka 220 000 program) och test262 inlindat i `eval`, `with` och
  generatorer hittade ett tjugotal fel, alla rättade utom dem i listan nedan. Verktygen ligger i
  `lodestone/fuzz`.

## Vad mätningarna ändrade i planen

- **Skräpsamling med generationer** ger lite på sidor: 1–2 % av skripttiden går dit. Den flyttas
  efter DOM-vägarna i fas 3.
- **CodeLoad** är det enda Octane-programmet under 4x. Det mäter kompilering av kod som körs en
  gång, och Boa är där bara @@CLX@@ gånger långsammare.
- **Mest kvar att vinna på sidor ligger i Lodestone**, inte i motorn: levande samlingar
  (`childNodes`, `getElementsByTagName`) byggs om vid varje ändring, så att en slinga över dem blir
  kvadratisk.

## Kända brister

| Brist | Betydelse |
|---|---|
| `throw` ut ur `for await` väntar inte på `return()` | Anropet görs, men i fel ordning mot andra jobb |
| Skrivning till en `const` före dess rad ger `TypeError` i stället för `ReferenceError` | Bara felets sort |
| Funktioner med fler än cirka 250 parametrar kompileras inte | Syns bara i genererad kod |
| Regex som `/(\|a){99999999999}/` kan ta mycket minne utan minnestak | Lodestone sätter tak |
| Realms frigörs först med sin runtime | Lodestone har en runtime per dokument |
| Kod från `eval` och korta skript körs cirka 35 % långsammare än annan kod | Påverkar sidor med mycket `eval` |
| `Array.prototype.concat` och liknande går igenom varje index i en gles array med längd nära 2³² | Kan avbrytas |

## Kvar till grind 1

1. Mät de 50 livesajterna i Lodestone med båda motorerna.
2. Kör Lodestones hela testsvit och 100-sidorstestet på vår motor.
3. Porta `crates/lode-js/examples/gate.rs` och de cirka 15 kB korta skript som fortfarande kompileras
   vid start.
4. Kompilering på bakgrundstråd (fas 2).
5. Lägg motorn som submodul i Lodestone och låt CI bygga båda motorerna.

## Utkast till D21 i Lodestone

> ## D21: Our own JavaScript engine
>
> Date: 2026-12-22
>
> **Context.** Boa costs more than half of the CPU time on the live sites (D20), and its patches
> only remove the worst cases. JavaScript-lodestone is a fork of quickjs-oxide, MIT-licensed and
> written in safe Rust without code from any browser engine.
>
> **Decision.** `lode-js` moves to JavaScript-lodestone through `lodestone/boa`, a crate with
> `boa_engine`'s API, when gate 1 of its plan is met. Until then Boa stays the default, and takes
> security and crash fixes only.
>
> **Alternatives.** Stay with Boa: @@D21@@. An engine from scratch: three to five months for the
> same result. LibJS: code from another browser engine, which the README rules out.
>
> **Consequences.** We own an engine of about 130,000 lines. Upstream's fixes are taken one by one.
> D11 is replaced when the gate is met; the patched copy of Boa (D20) goes two weeks later.

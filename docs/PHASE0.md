# Fas 0: resultat

Mätt 2026-12-22 på samma maskin för alla motorer (4 kärnor, inget annat igång). Boa är 0.22.0 med
Lodestones lagningar, byggd som i `lode-js`. Hur mätningarna görs står i
[`lodestone/bench/README.md`](../lodestone/bench/README.md).

## Slutsats

**Valet av quickjs-oxide håller.** Mot Boa kör motorn de flesta beräkningar 4–12 gånger snabbare,
kompilerar skript som en sida gör 5 gånger snabbare och startar en sidkontext på en tredjedel av tiden.
Grind 1 var inte godkänd då ([GATE1.md](GATE1.md) har läget efter det): två delresultat i Octane
ligger under 4x, och på livesajterna är bara hela processens tid mätt, inte motorns egen.

## Kraven i grind 1

| Krav (PLAN avsnitt 4) | Resultat | Läge |
|---|---|---|
| Octane, varje program minst 4x Boa | 10 av 15 delresultat klart över 4x. `PdfJS`, `Box2D` och `SplayLatency` ligger på 3,9–4,0x, inom mätfelet. `CodeLoad` (2,5–2,7x) och `MandreelLatency` (1,7–1,8x) ligger under. | **Inte klart** |
| Parsa och kompilera skript, högst 15 s | Omräknat till 66 MB: 4 s lat, 11 s med allt kompilerat (Boa 22 s). Mätt på 29,5 MB från npm. | Klart på ersättningen |
| Motorns CPU-tid på de 50 sajterna högst hälften | Hela processen 108 mot 158 s, det skripten orsakar cirka 96 mot 146 s (0,65x). Motorns egen del är uppskattad till 0,3–0,4x, inte mätt. | **Återstår att mäta** |
| Starta en sidkontext, högst hälften | 14–17 ms mot 39–49 ms i väntetid; 77 mot 195 miljoner instruktioner | Klart |
| Test262, minst 82 490 och inga nya krascher | 87 485, inga krascher | Klart |

## Mätningar

### Octane

Median av fem omgångar. Sista kolumnen är en fristående körning med två omgångar.

| Program | Vår | Boa | QuickJS (C) | Vår/Boa | Vår/QuickJS | Vår/Boa, andra körningen |
|---|---:|---:|---:|---:|---:|---:|
| Richards | 1073 | 185 | 517 | 5.80x | 2.08x | 6.15x |
| DeltaBlue | 1197 | 143 | 524 | 8.37x | 2.28x | 7.90x |
| Crypto | 1523 | 192 | 648 | 7.93x | 2.35x | 9.35x |
| RayTrace | 1852 | 265 | 1156 | 6.99x | 1.60x | 6.44x |
| EarleyBoyer | 2422 | 303 | 1303 | 7.99x | 1.86x | 8.45x |
| RegExp | 922 | 77 | 304 | 12.04x | 3.03x | 10.62x |
| Splay | 3053 | 546 | 2410 | 5.59x | 1.27x | 5.29x |
| SplayLatency | 4200 | 1047 | 5957 | 4.01x | 0.71x | 4.01x |
| NavierStokes | 2735 | 511 | 1814 | 5.35x | 1.51x | 4.46x |
| PdfJS | 3287 | 814 | 3331 | 4.04x | 0.99x | 3.87x |
| Mandreel | 1010 | 184 | 630 | 5.49x | 1.60x | 6.04x |
| MandreelLatency | 2080 | 1235 | 4663 | 1.68x | 0.45x | 1.82x |
| Gameboy | 6709 | 1246 | 5523 | 5.38x | 1.21x | 5.07x |
| CodeLoad | 10384 | 3888 | 15143 | 2.67x | 0.69x | 2.53x |
| Box2D | 4486 | 1134 | 2852 | 3.96x | 1.57x | 4.00x |
| Typescript | 12225 | fail | 7439 | - | 1.64x | - |

Typescript faller i Boa med `RangeError: bad length for array`. Maskinen är delad, så poängen svänger
mer än kvoterna; kvoterna skiljer upp till 20 % mellan körningarna.

### Skript från npm

CPU-tid för 67 filer, minsta av tre:

| Motor | CPU, s | Minnestopp, summa MiB |
|---|---:|---:|
| Vår, lat (så som en sida gör) | 1,35 | inte mätt |
| Vår, allt på en gång | 3,40 | 453 |
| Boa | 7,07 | 1 095 |
| QuickJS (C) | 1,88 | 253 |

Vår motor kompilerar alla 69 filerna, Boa 67.

Skripten är produktionspaket från npm, låsta i `lodestone/bench/corpus.json`. De ersätter de 4 460
skripten från livesajterna, som inte är sparade någonstans jag når.

### Start av kontext

| | Vår | Boa |
|---|---:|---:|
| Motor utan dokument, ms | 1,6–2,1 | 8,2–9,1 |
| Kontext med dokument och bindningar, ms | 14–17 | 39–49 |
| Samma, miljoner instruktioner | 77 | 195 |

Tre körningar vardera av `examples/start.rs` i `lode-js`. Motorn helt utan värd startar på 0,26 ms
(Boa 0,23, QuickJS 0,12).

### Hela sidor i `lode-shell`

CPU-tid för hela processen, median av fem:

| Sida | Vår, s | Boa, s | Klar med Boa? |
|---|---:|---:|---|
| Tom | 0,04 | 0,08 | ja |
| React | 0,33 | 1,17 | nej, 1 s-gränsen |
| Vue | 0,46 | 1,19 | nej, 1 s-gränsen |
| jQuery | 0,46 | 1,20 | nej, 1 s-gränsen |
| D3 | 0,37 | 1,28 | nej, 1 s-gränsen |
| Laddning av flera bibliotek | 0,78 | 2,64 | ja |
| Bara DOM-anrop | 0,65 | 1,16 | nej, 1 s-gränsen |

Sidorna är egna testsidor med riktiga bibliotek, inte livesajter. Där Boa stoppas av Lodestones
tidsgräns är skillnaden större än siffrorna visar. Utan tidsgräns (`examples/page.rs`, en körning) tar
skripten 0,50–0,79 s hos oss och 1,5–3,1 s med Boa, alltså 1,9–5,2 gånger så lång tid. React-sidan går inte att köra där.

### De 50 livesajterna

`lode-shell` med och utan vår motor, båda samtidigt mot samma sajt, en laddning var
(`lodestone/bench/live.py`):

| | Vår | Boa |
|---|---:|---:|
| Sajter som gav en sida | 43 | 43 |
| CPU-tid, hela processen | 107,8 s | 158,4 s |
| Samma, minus sidorna utan JavaScript (12,3 s) | 95,5 s | 146,2 s |
| Sajter där skripten stoppades vid tidsgränsen | 6 | 10 |
| Krascher | 0 | 0 |

- Sju sajter, bland annat BBC och Le Monde, gav ingen sida till någon av motorerna.
- Processens tid innehåller också stilberäkning och layout som skripten tvingar fram. Den delen är lika
  med båda motorerna och dominerar på NRK, Wikipedia och Apple, där skillnaden är 0–17 %.
- Vår motor hinner köra mer skript innan tidsgränsen, vilket kostar tid som Boa slipper. Det gäller
  bland annat SVT, Al Jazeera, react.dev och Dictionary.com.
- Störst skillnad: Steam 7,3 mot 21,0 s, go.dev 0,95 mot 2,56 s, Al Jazeera 1,4 mot 3,9 s.
- Kubernetes ligger vid tidsgränsen med båda motorerna och stoppas ibland i den ena, ibland i den andra.
- Uppskattningen av motorns del utgår från att parser, interpreter och skräpsamling är hälften av
  processen med Boa (Lodestones profil) och att resten är lika stor. Den ska ersättas av en profil.

## Vad som gjordes

- **Språket.** `with`, direkt `eval`, `Symbol.species`, `Symbol.unscopables`, flera realms, `using`,
  `import defer` och `import source`, `Array.fromAsync`, `Atomics.waitAsync`, `Iterator.zip` med
  flera. Kvar av test262 är nästan bara `Temporal`, `Intl` och förslag på tidigt stadium.
- **Fasaden** i `lodestone/boa` har Boas API. `lode-js` går igenom sina 784 egna tester och 81
  integrationstester på vår motor. Ändringen i Lodestone låg som en patch i `lodestone/port` tills
  den gick in där.
- **Lat kompilering.** Funktioner kompileras vid första anropet. Bindningarnas skript kompileras när
  Lodestone byggs och laddas färdiga.
- **Robusthet.** Djup nästling, minnestak och avbrott testas i `tests/hostile_scripts.rs`. Långa
  inbyggda anrop kan nu avbrytas, vilket varken Boa eller forken klarade.
- **Fuzzning mot Node** och test262 inlindat i `eval`, `with` och generatorer hittade fel som
  test262 missar. De är rättade utom dem i listan nedan. Verktygen ligger i `lodestone/fuzz`.
- **Missade rötter.** 20 000 test262-tester kördes med skräpsamling vid varje allokering. Det ena
  fel som hittades är rättat.

## Vad mätningarna ändrade i planen

- **Skräpsamling med generationer** ger lite på sidor: 1–2 % av skripttiden går dit. Den flyttas
  efter DOM-vägarna i fas 3.
- **CodeLoad** är det enda programmet klart under 4x (utöver delmåttet `MandreelLatency`). Det mäter
  kompilering av kod som körs en gång, och Boa är där bara 2,5–2,7 gånger långsammare.
- **Långa pauser** (`MandreelLatency`) är svagare än i QuickJS: 0,45x. Orsaken är inte utredd.
- **Mest kvar att vinna på sidor ligger i Lodestone**, inte i motorn: levande samlingar
  (`childNodes`, `getElementsByTagName`) byggs om vid varje ändring, så att en slinga över dem blir
  kvadratisk, och stilberäkning som skripten tvingar fram.

## Kända brister

| Brist | Betydelse |
|---|---|
| `throw` ut ur `for await` väntar inte på `return()` | Anropet görs, men i fel ordning mot andra jobb |
| Skrivning till en `const` före dess rad ger `TypeError` i stället för `ReferenceError` | Bara felets sort |
| Funktioner med fler än cirka 250 parametrar kompileras inte | Syns bara i genererad kod |
| Regex som `/(\|a){99999999999}/` kan ta mycket minne utan minnestak | Motorn har ett tak (`HeapLimits`), men Lodestone använder det inte ännu |
| Realms frigörs först med sin runtime | Lodestone har en runtime per dokument |
| Funktionsanrop i kod från `eval` och i skript under 1 kB kostar cirka 65 % mer | Påverkar sidor med mycket `eval` |
| `Array.prototype.concat` och liknande går igenom varje index i en gles array med längd nära 2³² | Kan avbrytas |

## Kvar till grind 1

1. Profilera de 50 livesajterna, så att motorns egen del kan skiljas från DOM och layout. `perf` finns
   inte i den här miljön.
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
> **Alternatives.** Stay with Boa: mostly 4–12 times slower on Octane,
> 5 times slower to compile a page's scripts, 158 s of CPU against 108 on the live sites, and four
> of five library pages miss the 1 s deadline. An engine from scratch: three to five months for the
> same result. LibJS: code from another browser engine, which the README rules out.
>
> **Consequences.** We own an engine of about 130,000 lines. Upstream's fixes are taken one by one.
> D11 is replaced when the gate is met; the patched copy of Boa (D20) goes two weeks later.

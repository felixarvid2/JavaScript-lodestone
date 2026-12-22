# Grind 1: resultat

Mätt 2026-12-22 på samma maskin för alla motorer (4 kärnor, 2,1 GHz). Boa är 0.22.0 med Lodestones
lagningar. Fas 0 står i [PHASE0.md](PHASE0.md); hur mätningarna görs i
[`lodestone/bench/README.md`](../lodestone/bench/README.md).

## Kraven

| Krav (PLAN avsnitt 4) | Resultat | Läge |
|---|---|---|
| Octane, varje program minst 4x Boa | Lägst är Box2D, 4,02x. | Klart |
| Parsa och kompilera skript, högst 15 s | 66 MB: 4 s lat, 11 s med allt kompilerat (Boa 22 s). Omräknat från 29,5 MB från npm, eftersom de 4 460 skripten från livesajterna inte finns sparade. | Klart på ersättningen |
| Motorns CPU-tid på livesajterna högst hälften | 22,0 mot 64,7 s: 0,34x | Klart |
| Starta en sidkontext, högst hälften | 14–17 mot 39–49 ms | Klart |
| Test262, minst 82 490 och inga nya krascher | 87 481, inga krascher | Klart |

Lodestones testsvit går igenom på motorn (8 207 tester på `main` vid 6077ace, inga fel), liksom
100-sidorstestet med interaktioner och arbetsflöden. Av 464 WPT-tester är inget sämre än med Boa, och
1 553 fler deltester godkänns (5 296 mot 3 743).

## Octane

Median av fem omgångar på `main` vid b992a3bc. Motorerna körs turvis, så att en störning drabbar alla
lika; poängen i sig svänger upp till 40 % på den här delade maskinen, även för QuickJS.

| Program | Vår | Boa | QuickJS | Mot Boa | Mot QuickJS |
|---|---:|---:|---:|---:|---:|
| Richards | 985 | 177 | 558 | 5,56x | 1,77x |
| DeltaBlue | 1402 | 184 | 605 | 7,62x | 2,32x |
| Crypto | 1410 | 189 | 640 | 7,46x | 2,20x |
| RayTrace | 1735 | 266 | 1314 | 6,52x | 1,32x |
| EarleyBoyer | 2349 | 259 | 1185 | 9,07x | 1,98x |
| RegExp | 717 | 69 | 259 | 10,42x | 2,77x |
| Splay | 3314 | 537 | 2001 | 6,17x | 1,66x |
| SplayLatency | 4771 | 1002 | 6089 | 4,76x | 0,78x |
| NavierStokes | 2609 | 508 | 1812 | 5,14x | 1,44x |
| PdfJS | 3350 | 664 | 3072 | 5,05x | 1,09x |
| Mandreel | 1176 | 172 | 656 | 6,84x | 1,79x |
| MandreelLatency | 5921 | 1160 | 5309 | 5,10x | 1,12x |
| Gameboy | 7458 | 1383 | 6225 | 5,39x | 1,20x |
| CodeLoad | 17838 | 3799 | 15962 | 4,70x | 1,12x |
| Box2D | 4163 | 1036 | 2583 | 4,02x | 1,61x |
| Typescript | 10384 | faller | 7624 | – | 1,36x |

Typescript faller i Boa med `RangeError: bad length for array`.

Marginalen är liten för Box2D. Tre hela mätningar gjordes samma dag:

| Mätning | Lägst mot Boa |
|---|---|
| Motorn vid 27388128, en motor i taget | Box2D 4,24x |
| b992a3bc, en motor i taget, störd maskin | PdfJS 3,97x (QuickJS tappade 35 % samtidigt) |
| b992a3bc, motorerna turvis (tabellen) | Box2D 4,02x |

## Livesajterna

CPU-tid för 42 sajter som gav en sida, delad med `lodestone/bench/profile_sites.py`:

| | Vår, s | Boa, s |
|---|---:|---:|
| Köra skript | 10,7 | 21,2 |
| Kompilera | 9,5 | 29,4 |
| Skräpsamling | 1,3 | 13,6 |
| Reguljära uttryck | 0,5 | 0,5 |
| **Motorn** | **22,0** | **64,7** |
| Resten av Lodestone | 84,6 | 77,8 |

Resten är större med vår motor för att fler skript hinner köra klart: 4 sajter stoppas av tidsgränsen,
mot 9 med Boa.

## Vad som är långsammast nu

Innan Lodestones del blev snabbare var motorn ungefär en fjärdedel av en sidas CPU-tid, och efter
det en tredjedel. En oändligt snabb motor skulle alltså göra hela sidor högst 1,5 gånger snabbare.
Interpretern ligger nära vad en interpreter kan nå (664 instruktioner per varv i anropstestet,
QuickJS 546). Större vinster fanns på två ställen.

### Inbyggda funktioner som gjorde arbete i onödan

| | Före | Efter |
|---|---:|---:|
| `Uint8Array.indexOf` | 267 µs | 0,60 µs |
| `Uint8Array.fill` | 28,3 µs | 0,19 µs |
| `Array.fill` | 33,9 µs | 1,6 µs |
| `Array.with` | 14,9 µs | 1,8 µs |
| `Set.union` | 50 µs | 6,3 µs |
| `Array.join` | 117 µs | 19 µs |
| Tömma en stor `Set` eller `Map` framifrån | 33 s | 0,1 s |
| `String.lastIndexOf` | | 62–77x snabbare |
| `String.startsWith` | | 23–28x |
| `String.indexOf` | | 11–16x |
| `Date`, avläsning | | 15x |
| `new Date` | | 8,5x |

### Stil och layout i Lodestone

Ändringarna ligger i Lodestones repo ([#705](https://github.com/felixarvid2/Lodestone/pull/705)),
inte här. Det som gjordes i onödan:

- Toningar och förflyttningar av `::before` och `::after` gick genom en hel layout.
- En ny stilmall, ett inkommet typsnitt eller ett ändrat formulärfält räknade om hela dokumentet.
- Varje del av en sida som laddades gav en egen uppdatering.

CPU-tid på 42 livesajter, med och utan ändringarna, båda med vår motor och samtidigt mot samma sajt:

| | Utan | Med | |
|---|---:|---:|---:|
| Hela sidan | 116,4 s | 84,2 s | 1,38x |
| Lodestones del | 91,5 s | 55,1 s | 1,66x |
| Motorn | 24,7 s | 28,9 s | |

Varje sajt laddades en gång med fast väntetid. Sidorna hinner köra mer skript på den tiden nu, så
motorns del växer. Lodestones del blev billigare på 38 av 42 sajter.

Summan av skärmuppdateringarnas väggtid gick från 43,6 s till 18–22 s i fyra körningar. Den svänger
med vilka annonser och animationer sajterna visar.

## Kända brister

| Brist | Betydelse |
|---|---|
| Långsammare än QuickJS vid grindens mätning: `eval` 8x, `new Function` 4,5x, `BigInt` 4x, `replace` med text 4x, `with` 3x | Ovanligt på sidor. Sedan dess kör samma `eval` och `new Function` igen med ungefär en tiondel av instruktionerna, och `BigInt` räknar med 30 % färre |
| Kvar i Test262: `Temporal` (cirka 13 400 körningar), `Intl` (2 600), `ShadowRealm` (124), dekoratorer | Ovanligt på sidor |

Rättat sedan grinden: `JSON.parse` med slut på stack ger `RangeError`, och skräpsamling under
anropet kan inte längre ta en funktion som kompileras vid första anropet (det var därför två
tester i fasaden föll med samling vid varje allokering). Fasadens `native_recursion_limit` sparas
fortfarande bara, vilket nu står i dess README: motorns egen stackgräns gäller.

Listan i PHASE0.md gäller i övrigt fortfarande.

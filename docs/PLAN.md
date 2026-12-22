# Plan: JavaScript-motor för Lodestone

Skriven 2026-12-22. Ägaren valde B samma dag: forken av quickjs-oxide.

**Status: fas 0 är klar och valet av B är bekräftat.** Fas 1a och 1b och det mesta av fas 2 är
gjorda i förväg. Resultat, mätningar och vad som återstår till grind 1 står i
[PHASE0.md](PHASE0.md). Avsnitten nedan är planen som den skrevs, med rättningar där arbetet
visade något annat.

## 1. Kort version

- **Börja inte från en tom fil.** Forka quickjs-oxide (MIT, helt säker Rust) och gör den till vår.
  På Octane-programmen är den 5–11 gånger snabbare än Boa redan i dag.
- **Skriv inte om bindningarna.** Lägg ett tunt lager med Boas API ovanpå motorn, så att
  de 36 000 raderna i `lode-js` fungerar mot båda motorerna under övergången.
- **Kompilera funktioner först när de anropas.** Parsning är en av de två största motorkostnaderna
  på riktiga sajter. Det här är viktigare än en JIT för hur snabbt sidor laddar.
- **JIT sist, och bara om mätningen motiverar den.** LibJS visar att den ger mycket i tunga
  appar, men Lodestones sandlåda förbjuder i dag körbart minne.
- **Uppskattad tid till att kunna byta ut Boa:** 4–6 veckor i den takt Lodestone har haft.
  Från tom fil är min uppskattning 3–5 månader.

Siffrorna i avsnitt 2–4 är från före fas 0: Lodestones egna mätningar, projektens publicerade
resultat och läsning av källkoden. De nya mätningarna står i PHASE0.md.

## 2. Val av startpunkt

| | A. Från noll | B. Forka quickjs-oxide | C. Forka LibJS |
|---|---|---|---|
| Kod dag 1 | 0 rader | cirka 118 000 rader, tester borträknade | cirka 163 000 rader, plus JIT (104 000) och Flap (55 000) |
| Licens | egen | MIT | BSD-2-Clause |
| `unsafe` | vi väljer | förbjudet i alla crates | cirka 1 300 rader nämner `unsafe` bara i huvudcraten |
| Fart | okänd | ungefär som QuickJS, ingen JIT | JIT ingår |
| Beroenden | inga | få, alla i Rust | delar av skräpsamlaren och all ICU-koppling är C++ |
| Oberoende av andra webbläsarmotorer | ja | ja, det är ingen webbläsarmotor | **nej**, det är Ladybirds motor |
| Största risk | tar längst tid | språkluckor, ungt projekt | tungt att lossa, stort att äga |

**Rekommendation: B.** Lodestones README säger att projektet inte återanvänder kod från andra
webbläsarmotorer. C bryter det löftet, B gör det inte. B löser dessutom två av de tre brister som
[JS_GATE.md](https://github.com/felixarvid2/Lodestone/blob/main/docs/design/JS_GATE.md) hittade i Boa:

| Brist i Boa | quickjs-oxide |
|---|---|
| Kan inte avbryta skript utifrån | Har avbrott från annan tråd. Långa inbyggda anrop avbryts dock fortfarande inte. |
| Inget minnestak | Har tak för heapen och ger `OutOfMemory` |
| Rekursiv parser kan spräcka stacken | Har tak för nästling, testat i fas 0 |

Det här är alltså ingen ny idé i projektet. Lodestones jämförelse från 2026-12-21 pekar redan ut
quickjs-oxide som första alternativ om Boas fart blir ett hinder.

Fas 0 är också en kontroll av valet. Faller B på något av kraven där väljer vi A, och återanvänder
då dess regex-motor och Unicode-tabeller.

### Vad quickjs-oxide saknade

| Lucka | Läge |
|---|---|
| `with` gav syntaxfel | Klart |
| Direkt `eval` kördes som indirekt | Klart |
| `Symbol.species` och `Symbol.unscopables` lästes inte | Klart |
| En realm per runtime | Klart: hur många som helst |
| Värdobjekt spårades inte av skräpsamlaren | Klart, i fasaden |
| Hela skriptet kompilerades direkt | Klart: funktioner kompileras vid första anropet |
| Krävde Rust 1.99 | Klart: bygger med 1.97, som Lodestone |
| `Intl` och `Temporal` | Saknas. Lodestone har ett eget `Intl` i JavaScript som fungerar på båda motorerna. |

## 3. Vad LibJS har gjort

Jag läste Ladybirds källkod (commit `d4e8aa87`, 2026-12-22) och deras månadsbrev för 2026.
LibJS är inte längre en C++-motor. Under 2026 flyttade de parsern, körmiljön och kärnan i
skräpsamlaren till Rust.

| När | Vad de gjorde | Publicerad effekt |
|---|---|---|
| Feb | Parser och bytecode till Rust med AI-agenter: 25 000 rader på cirka 2 veckor | Samma utdata byte för byte, 0 regressioner i test262 |
| Mars | Interpreter i assembler, ny regex-motor | Octane 1,37x totalt, Octanes regex-test cirka 6x |
| Mars | Parsning på bakgrundstrådar | – |
| April | Cache för `for-in`-nycklar | Speedometer 2: 67,7 → 73,6 |
| Maj | Bytecode-cache på disk, skräpsamling i små steg | "Hundratals MB" mindre på stora sajter |
| Okt | Optimerande JIT | Octane 4,7x. Speedometer 3: 5,9 → 8,6, inklusive annat arbete den månaden |
| Nov | Ny parser, funktioner kompileras vid första anropet | Google Docs skriptpaket: 2,6 s → 0,4 s och 2,5 GB → 0,3 GB |
| Nov | Strängar med en byte per tecken där det går | Mindre minne. De hade först gått över till enbart UTF-16. |

### Det vi tar efter

Vi tar tekniken, inte koden.

1. **Lat kompilering.** Källan parsas en gång för att hitta fel. Funktioner kompileras vid första
   anropet, och inre funktioner hoppas då över med hjälp av det första passet.
2. **Bytecode utan pekare till heapen.** Då kan den byggas på en annan tråd, delas mellan
   kontexter och sparas på disk.
3. **Cache vid varje egenskapsåtkomst.** Samma cache blir senare JIT:ens underlag.
4. **Direkta DOM-getters.** Motorn läser fältet direkt i stället för att anropa Rust-funktionen.
5. **Generationer utan att flytta objekt.** Överlevande objekt behåller sin markering, så nästa
   samling kan hoppa över dem.
6. **En enda JIT-nivå.** De har interpreter och optimerande JIT, ingen nivå däremellan.
7. **Jämför två motorer i drift.** Gamla och nya kedjan kördes parallellt tills de gav samma svar.

### Det vi låter bli

- **Assemblerinterpretern.** Deras byggverktyg Flap är 55 000 rader. En interpreter i vanlig Rust
  når QuickJS-nivå, så det räcker långt.
- **Att göra saker flera gånger.** De bytte parser två gånger under året och strängformat två
  gånger. Vi bygger lat kompilering och båda strängformaten från början.

## 4. Hur vi får hög hastighet

### Var tiden går

Lodestones mätning på 50 riktiga sajter, efter Boa-lagningarna i PR #666, totalt 151 s CPU:

| Del | Sekunder | Vad som hjälper |
|---|---:|---|
| Interpreter och inbyggda funktioner | 32,1 | Bättre interpreter, fas 1 |
| Parsning | 29,9 | Lat kompilering, bakgrundstråd, fas 2 |
| DOM-arbete från skript, mest stilberäkning | 23,9 | Mest arbete i Lodestone, inte här |
| Skräpsamling | 13,7 | Generationer, fas 3 |
| Regex | 0,8 | Klart |
| Övrigt | cirka 51 | Ligger utanför motorn |

Motorn står för cirka 76 av 151 s. **Även en oändligt snabb motor gör alltså sidladdningen högst
ungefär dubbelt så snabb.** Därför kommer JIT sist: den hjälper appar som kör länge, inte laddning.

### Åtgärder i ordning efter nytta

1. **Byt interpreter.** Poäng i Octane enligt Lodestones mätning, högre är bättre:

   | Program | Boa | quickjs-oxide | QuickJS (C) |
   |---|---:|---:|---:|
   | Richards | 142 | 1327 | 615 |
   | DeltaBlue | 136 | 1488 | 622 |
   | RayTrace | 231 | 2171 | 1152 |
   | Splay | 607 | 3172 | 2332 |
   | NavierStokes | 372 | 2000 | 1607 |

2. **Kompilera bindningarnas skript en gång.** Varje ny kontext parsar hundratals kB av Lodestones
   egen JavaScript. Parsning och kompilering var 83 procent av laddningen i testet med 16 ramar.
   Bygg den till färdig bytecode när Lodestone byggs. quickjs-oxide har redan ett format för det.
3. **Lat kompilering**, enligt avsnitt 3.
4. **Kompilera på bakgrundstråd** medan sidan laddas.
5. **Snabba vägar till DOM**: getters, `classList`, `childNodes` och liknande.
6. **Skräpsamling med generationer.** quickjs-oxide har en färdig design men inget bygge.
   *Rättning efter fas 0:* på verkliga sidor är skräpsamlingen bara 1–2 % av skripttiden i den här
   motorn, så det här ligger lågt tills en sida visar motsatsen.
7. **Bytecode-cache på disk** för andra besöket. Cachen måste vara låst till motorversion och ursprung,
   och får aldrig kunna skrivas av en renderare.
8. **JIT**, om grind 2 säger ja.

### Mål

| Mått | Krav för att byta ut Boa | Mål efter fas 3 |
|---|---|---|
| Octane, varje program | minst 4x Boa | minst 5x Boa |
| Parsa och kompilera 4 460 skript från livesajterna | högst 15 s (Boa lagad: 22,3 s) | högst 5 s |
| Motorns CPU-tid på de 50 sajterna | högst hälften av Boas | högst en tredjedel |
| Starta en sidkontext | högst hälften av Boas | högst en femtedel |
| Test262 i Lodestones körning | minst 82 490 godkända, inga nya krascher | minst 86 000 |

Målen efter fas 3 är uppskattningar och justeras när fas 0 har gett riktiga siffror.

## 5. Hur vi blir klara fortare

1. **Forka i stället för att skriva.** Det ger parser, körmiljö, regex och cirka 81 000 godkända
   test262-fall (projektets egen siffra) direkt.
2. **Boa-formad adapter.** Bindningarna använder bara 78 olika importer från Boa. Adaptern gör att
   samma kod kan byggas mot båda motorerna med en flagga. Bindningarna kan flyttas till det
   snabba API:et efteråt, en fil i taget.
3. **Facit finns redan.** Kör samma skript i Boa, vår motor och QuickJS i CI. Skiljer de sig åt
   är det en färdig buggrapport.
4. **Låna tester.** test262 och LibJS cirka 2 000 egna testfiler (BSD-2-Clause). Tester är inte
   motorkod, men licensraderna ska behållas.
5. **Dela upp efter test262-mapp.** Varje mapp har ett golv som bara får höjas. Det ger små,
   oberoende uppgifter som DeepSeek och andra agenter kan ta parallellt. De svåra delarna
   (heap, interpreter, parser, JIT) har en ägare i taget.
6. **Egen repo med korta testvarv.** Mål: under 5 minuter för de vanliga kontrollerna. Hela
   test262 och livesajterna körs per PR respektive varje natt.
7. **Skjut upp det ingen saknar i dag.** `Intl`, `Temporal`, trådade `Atomics`, WebAssembly och JIT.
8. **Blockera inte M6.** Boa är standard tills grind 1 är godkänd. Den patchade kopian får bara
   säkerhets- och kraschlagningar när fas 1 har börjat.

## 6. Faser

Tiderna är uppskattningar. De bygger på Lodestones takt (cirka 16 000 rader per dag med alla agenter)
och på LibJS två veckor för parsern. De förutsätter att ungefär hälften av agenterna jobbar här.

| Fas | Innehåll | Tid | Klart när |
|---|---|---|---|
| **0. Start och kontroll** | Importera forken med historik och licenser. CI, test262, Octane och skripten från livesajterna. Testa djup nästling, minnestak och avbrott. | 2–4 dagar | Siffrorna i avsnitt 4 är mätta på samma maskin, och valet av B är bekräftat |
| **1a. Adapter** | Boa-formad fasad, spårade värdobjekt, moduler, jobbkö | 2–3 veckor | `lode-js` egna tester går igenom på båda motorerna |
| **1b. Språkluckor** | `with`, direkt `eval`, `species`, `unscopables` | 1–2 veckor, parallellt | Test262 når Boas nivå |
| **2. Parser** | Lat kompilering, tak för nästling, bakgrundstråd, färdig bytecode för bindningarna | 3–4 veckor, parallellt | Målen för parsning och start är nådda |
| **Grind 1: byt motor** | Alla krav i avsnitt 4, plus Lodestones hela testsvit och 100-sidorstestet utan försämring | **vecka 4–6** | Ägaren godkänner bytet |
| **3. Fart i webbläsaren** | Generationer, direkta DOM-getters, disk-cache, `Intl` för datum och tal | 3–4 veckor | Målen efter fas 3 är nådda |
| **Grind 2: JIT eller inte** | Mät Speedometer och de tyngsta sajterna | 1–2 dagar | Skriftligt beslut |
| **4. JIT** | Se nedan | 2–3 månader | Minst 3x på Octane, inga skillnader mot interpretern i fuzzning |

Byter vi i slutet av januari eller början av februari 2027 hinner motorn med i M6 (april–juni 2027).

### Om JIT

- Lodestones sandlåda blockerar körbart minne (`crates/lode-sandbox/src/lib.rs`, regeln för
  `PROT_EXEC`). En JIT kräver att den regeln luckras upp. Det är ett säkerhetsbeslut för ägaren.
- LibJS skickar kompileringen till bakgrundstrådar. Ett säkrare alternativ är en separat process som
  kompilerar, så att renderaren bara får läsa och köra färdig kod. Det utreds först.
- Kodgenerator: Cranelift som första val. Licensen är redan tillåten och vi slipper skriva
  registerallokering. LibJS egen JIT är 104 000 rader.
- Heapen använder 32-bitars index, inte pekare. LibJS lagrar också förskjutningar från en fast
  bas, så upplägget går att förena med en JIT om heapen får en fast adress.
- All `unsafe` läggs i en egen crate. Resten av motorn behåller `forbid(unsafe_code)`.

## 7. Uppbyggnad

Forkens egna mappar är kvar, så att rättningar uppifrån går att hämta. Allt som bara Lodestone
behöver ligger i `lodestone/`.

```
JavaScript-lodestone/
  core/                 värden, heap, bytecode, interpreter, inbyggda funktioner
  regexp/               regex och Unicode-tabeller
  src/engine/compiler   lexer, parser, lat kompilering
  src/engine/api        API för den som bäddar in motorn
  apps/cli              kommandot qjs
  lodestone/boa         fasaden med Boas API, tas bort när bindningarna är flyttade
  lodestone/port        ändringen som får Lodestone att använda motorn
  lodestone/conformance test262
  lodestone/bench       Octane, skript från npm, start av kontext, anrop
```

En JIT i fas 4 får en egen crate, den enda med `unsafe`.

**Koppling till Lodestone:** en git-submodul med sökvägsberoenden. Lodestones `deny.toml` tillåter inte
beroenden direkt från git, och en submodul låser versionen till en bestämd commit.

**Licens:** egen kod under MIT OR Apache-2.0 som Lodestone. Forkad kod behåller MIT och sina
licensfiler (quickjs-oxide, QuickJS, Unicode, libm).

## 8. Risker

| Risk | Hantering |
|---|---|
| quickjs-oxides siffror stämmer inte för våra skript | Mäts i fas 0, innan något annat byggs |
| Direkt `eval` och `with` stör den snabba variabeluppslagningen | Bara funktioner som använder dem får den långsamma vägen |
| Fasaden döljer fartvinsten | Mät anropskostnaden i fas 1a. Flytta de hetaste bindningarna först. |
| Projektet uppströms går åt ett annat håll | Vi äger forken. Hämta enstaka rättningar, inga stora sammanslagningar. |
| Två motorer att underhålla | Högst till grind 1. Boa tas bort två veckor efter bytet. |
| Fler agenter i samma filer | En ägare per crate, samordnas i Lodestones issue #618 |

## 9. Första veckan

Punkterna 1–5 är gjorda, se [PHASE0.md](PHASE0.md). Punkt 6, beslutet som D21 i Lodestone, är
ägarens. Ett utkast finns sist i PHASE0.md. Det ersätter D11 först när grind 1 är godkänd.

## 10. Källor

- Lodestone: `docs/design/JS_GATE.md`, `docs/COMPETITIVE_ENGINE_PLAN.md` avsnitt 5.1,
  `docs/DECISIONS.md` (D11, D18), `tests/conformance/test262.json`, samt
  `docs/design/JS_ENGINE_COMPARISON.md` och D20 i
  [PR #666](https://github.com/felixarvid2/Lodestone/pull/666), som inte var mergad när planen skrevs.
- LibJS: [källkoden](https://github.com/LadybirdBrowser/ladybird/tree/master/Libraries/LibJS),
  `JIT/ARCHITECTURE.md`, [Adopting Rust](https://ladybird.org/posts/adopting-rust/) och månadsbreven för
  [mars](https://ladybird.org/newsletter/2026-03-31/),
  [april](https://ladybird.org/newsletter/2026-04-30/),
  [maj](https://ladybird.org/newsletter/2026-05-31/),
  [oktober](https://ladybird.org/newsletter/2026-10-31/) och
  [november](https://ladybird.org/newsletter/2026-11-30/).
- [quickjs-oxide](https://github.com/pocket-nexus/quickjs-oxide), commit `d0bd0da8`:
  `docs/architecture.md`, `docs/deviations.md`, `docs/heap.md`, `docs/planned.md`.

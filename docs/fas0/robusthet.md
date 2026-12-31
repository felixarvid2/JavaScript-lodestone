# Robusthet mot fientliga skript

Mål: ett sidskript ska varken kunna hänga eller avbryta processen när
inbäddaren har satt ett avbrott (deadline) och ett heaptak. Kontrolleras av
`tests/hostile_scripts.rs`: drygt 130 program, vart och ett med 200 ms deadline
och 256 MiB tak, i en barnprocess med 2 GiB adressrymd. Varje program ska vara
tillbaka inom 2 s (8 s i debugbygge) med avbrott eller fel, och runtimen ska gå
att använda efteråt.

## Före och efter

Sonderat med releasebygge. "Hänger" betyder över 15 s, "abort" att allokatorn
avslutade processen.

| Sond | Före | Efter |
|---|---|---|
| Array-metoder på glesa eller array-lika (`indexOf`, `sort`, `reverse`, `splice`, `copyWithin`, `shift`, `every`, `find`, ...) | hänger eller 10–12 s | avbrott efter ca 200 ms |
| `join`, `toLocaleString`, `flat` | abort (2 GiB) | fel inom tidsgränsen |
| Strängsökning med lång nål (`indexOf`, `includes`) | ca 10 s | avbrott |
| `split`, `replaceAll`, `String.raw`, mallsträng + sökning, `encodeURI` | abort | minnesfel eller avbrott |
| `JSON.stringify` (enorm, delad), `JSON.parse` i slinga | abort eller hänger | minnesfel eller avbrott |
| Katastrofal regexp `/(a+)+$/` | hänger | avbrott |
| Global `replace`/`split` med regexp, enormt mönster | abort | minnesfel |
| Typade arrayer (`fill`, `sort`, `indexOf`, `set`, `map`, `join`, `toHex`) | hänger eller abort | avbrott eller minnesfel |
| Mängdoperationer på stora `Set` | hänger | avbrott |
| BigInt (`/`, `toString`, `parse`, `*`, `**` i slinga) | hänger | avbrott; en enskild operation är under 1 s |
| `eval`/`Function` på enorm källtext | abort | minnesfel |
| `Atomics.wait` utan timeout | hänger | **oförändrat**, se nedan |

Inga utfall i test262 ändrades (15 827 körda filer under de berörda katalogerna,
utan modul-, async- och negativa tester; samma resultat före och efter).

## Hur

- `error::tick` räknar en native-slingas steg mot samma nedräkning som
  interpretatorns bakåthopp. `run_at` är orörd.
- `VmStack::work` tidigarelägger nästa poll efter dyrt massarbete (kopior,
  BigInt-produkter, regexpsökningar).
- `error::scratch`/`reserve` prövar tillfälliga Rust-buffertar mot heaptaket
  innan de allokeras.
- Regexpmotorn får inbäddarens avbrott och en gräns för backtrackstacken.
  Efter 65 536 steg i ett försök antecknar den vad den prövat (`regexp/src/tried.rs`),
  så att mönster som `/^(a+)+$/` inte längre fördubblar tiden för varje bokstav.
- BigInt: långdivision med Knuths algoritm D, textkonvertering i 64-bitarsbitar.

## Kvar

- `Atomics.wait` blockerar utan att se avbrottet. En webbläsares huvudtråd ska
  anropa `set_can_block(false)`.
- Inbäddarens egen `Context::eval`/`compile` begränsar inte källans storlek, och
  kompilering kan inte avbrytas. Inbäddaren får begränsa skriptstorleken.
- Tillfälliga buffertar prövas mot taket men debiteras inte. Flera samtidiga kan
  ge en topp på några gånger taket (heapen plus varje buffert).
- Vissa allokeringar är fortfarande ofelbara inom en prövad storlek eller
  begränsade av heapens storlek: nyckellistor för stora objekt, sorteringens
  kopia, kompilatorns träd, utskrift av stora värden.
- En enskild operation över en sträng eller buffert (kopia, skiftlägesbyte,
  normalisering, rope-utplattning, `TypedArray.reverse`) och skräpsamlingen
  avbryts inte mitt i. De är begränsade av taket.
- Ett avbrott mitt i `splice`, `unshift` eller `copyWithin` lämnar arrayen
  delvis flyttad, som när en setter kastar. `sort` och de täta snabbvägarna för
  `reverse` och `shift` lämnar aldrig en halv array.

## Kostnad

Inga benchmarkar är körda (maskinen delas). Möjligt påverkade snabbvägar:

- Array-natives elementhjälpare, iteratorsteg och spread: en minskning och ett
  hopp per element.
- Varje regexpkörning: en tick, en gränssättning, ett avbrottsclosure.
- Strängnatives: en gren per kopia; `split` bygger resultatet direkt.
- Under heaptak: en operation vars tillfälliga kopia inte ryms under taket ger nu
  minnesfel. En latin1-sträng på 100 MB kräver 200 MB för `indexOf` eftersom den
  kopieras till UTF-16. `eval` nekas över ca 8 M tecken och regexpmönster över ca
  2 M tecken vid 256 MiB.

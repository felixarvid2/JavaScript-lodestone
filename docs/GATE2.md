# Grind 2: JIT eller inte

Mätt 2026-12-23 på samma maskin som [grind 1](GATE1.md) (4 kärnor, 2,1 GHz), med motorn vid f2143794.
Det här är underlaget. **Beslutet är ägarens och är inte fattat**: en JIT kräver `unsafe` i en egen
crate och att Lodestones sandlåda släpper igenom körbart minne.

## Frågan

Hur mycket snabbare blir Lodestone om JavaScript-koden körs som maskinkod i stället för i
interpretern? Svaret begränsas av hur stor del av tiden som går åt till att köra JavaScript. Resten
(stil, layout, DOM, målning, kompilering) blir inte snabbare av en JIT.

## Var tiden går

Andel av huvudtrådens tid, samplad med `perf`. Speedometer 3.1 är viktat så att varje delprov räknas
lika. Sajterna är 44 av de 50 inspelade sidorna, de som gav prover.

| | Speedometer 3.1 | Sajterna |
|---|---:|---:|
| Interpreterns loop | 21,2 % | 15,5 % |
| Motorns hjälpfunktioner (egenskaper, anrop, omvandlingar) | 19,0 % | 18,5 % |
| Stil | 17,2 % | 13,9 % |
| Layout | 11,5 % | 11,1 % |
| DOM och HTML | 8,3 % | 4,3 % |
| Bindningarna mellan DOM och motorn | 9,3 % | – |
| Inbyggda funktioner | 4,0 % | 2,9 % |
| Kompilera skript | 3,0 % | 13,4 % |
| Målning | 2,7 % | 9,1 % |
| Skräpsamling | 1,7 % | – |
| Övrigt, och det som saknas ovan (–) | 2,1 % | 11,3 % |

## Vad en JIT som mest kan ge

En JIT gör loopen snabbare och en del av hjälpfunktionerna. Tabellen räknar som om den gjorde **båda**
så många gånger snabbare, utan att kosta något att kompilera. Verkligheten blir lägre.

| Loop och hjälpfunktioner | Speedometer 3.1 | Sajterna |
|---|---:|---:|
| 3x snabbare | 1,40x | 1,29x |
| 5x snabbare | 1,53x | 1,37x |
| Oändligt snabba | 1,83x | 1,52x |

För sajterna är taket särskilt generöst. Där körs det mesta av koden några få gånger, och sådan kod
hinner aldrig bli värd att översätta till maskinkod.

LibJS fick Speedometer 3 från 5,9 till 8,6 (1,46x) den månad deras JIT kom, och då ingår annat arbete.
Det stämmer med tabellen.

## Hur långt det är kvar

Speedometer 3.1, geometriskt medelvärde av delproven i samma mätprogram:

| | Tid |
|---|---:|
| Lodestone före den här omgången | 219–221 ms |
| Lodestone nu | 202–206 ms |
| Lodestone nu, byggd med profil (PGO) | 187 ms |
| Chromium | 46 ms |

Lodestones mål för M10 är högst dubbla Chromiums tid, alltså omkring 92 ms. En JIT räcker inte dit
ensam: även med 5x blir det omkring 130 ms. Målet kräver båda, och ordningen är fri.

## Vad annat arbete ger

| Åtgärd | Vinst | Kostnad |
|---|---|---|
| Den här omgångens arbete i stil, DOM och motor | Speedometer −9 % | gjort |
| Bygga utgåvor med profil | Speedometer −9 %, CPU-tid på sajterna −4 % | klart att använda, `tools/pgo.py` i Lodestone |
| Kompilera funktioner i förväg på en annan tråd | högst cirka 10 % av huvudtråden på sajterna | dagar. Bara omkring 30 % av de lata funktionerna anropas under laddningen, så urvalet måste vara bra |
| HTTP/2 | första bilden −13 %, laddning −12 % (uppskattat på inspelningarna) | veckor, uppskjutet av Lodestones D10 |
| JIT | se ovan | 2–3 månader, en crate med `unsafe` och en svagare sandlåda |

## Rekommendation

**Vänta med JIT.** Skälen:

1. Mer än hälften av tiden ligger utanför det en JIT kan göra snabbare, på Speedometer och ännu mer på
   sajterna.
2. Det finns billigare vinster kvar som inte rör säkerheten.
3. En JIT är den enda åtgärden som försvagar sandlådan. Det priset bör betalas när det ger mest,
   alltså när resten är litet.

Ta upp frågan igen när loopen och hjälpfunktionerna tillsammans är över 55 % av huvudtråden på
Speedometer, eller när en webbapp som någon använder är långsam av just JavaScript. I dag är andelen
40 %.

## Om svaret ändå blir ja

- Utred först en separat process som kompilerar, så att renderaren bara läser och kör färdig kod.
- Börja med en enda nivå, utan optimering som måste kunna backas, för funktioner med loopar.
  Cacherna vid varje egenskapsåtkomst finns redan och är dess underlag.
- Fuzza varje program mot interpretern från första dagen. Kravet i planen står kvar: inga skillnader.

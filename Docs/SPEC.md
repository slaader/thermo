# Thermo specifikace aplikace pro monitoring Macu

Verze 1.0 · 5. listopadu 2026 · Podklad pro implementaci

Aktuální implementace **0.4.0 build 54**: [layout a chování](LAYOUT-0.4.md), [ověření](../Reports/v0.4/verification.md), [README](../README.md). Nejnovější rozhodnutí nahrazují původní návrh vlastních widgetových oken: produkce používá WidgetKit a správu více Maců.

Archiv implementace 0.2: [aktuální layout a chování](LAYOUT-0.2.md), [výsledky ověření](../Reports/v0.2/verification.md). Starší cílové funkce níže jsou návrhem; přesný dodaný rozsah uvádí README a protokol.

Thermo je nativní macOS aplikace, která průběžně ukazuje teploty, vytížení CPU a GPU a souvislosti mezi zátěží aplikací a zahříváním. Běží v menu baru a poskytuje rozbalovací přehled, podrobné okno a samostatně připnutelné panely na ploše. Primárním strojem pro ověření je uživatelův Mac Studio s Apple Silicon a 36 CPU jádry. Počet a typy jader se zjišťují za běhu.

Povinné chování je měření čtyřikrát za sekundu, kompaktní graf všech jader v menu baru a historie v panelu se sloupci po deseti sekundách. Rozpad času konkrétního jádra podle aplikací je požadovaná funkce. Jeho dostupnost v samostatné aplikaci musí ověřit první technická etapa; do té doby se nesmí nahrazovat domnělým přiřazením aplikací k jádrům.

## Rozhodnutí a rozsah první verze

| Oblast | Požadavek |
| --- | --- |
| Živé měření | Jeden společný cyklus každých 250 ms, tedy 4 Hz. Platí i při zavřeném přehledu. |
| Historie | Jeden sloupec představuje desetisekundový interval. Obsahuje obvykle 40 vzorků. |
| Všechna jádra nahoře | Jeden kompaktní graf v menu baru; jeden sloupec představuje jedno jádro. |
| Teplotní ikona | Pět historických sloupců, škála 40–100 °C. Jeden sloupec je interval 10 s. |
| CPU a GPU | Dvě samostatně plněné poloviny kruhu, každá s vlastní škálou 0–100 %. |
| Detail jádra | Historie a podíly aplikací, systému, nečinnosti a nepřiřazeného času za stejný interval. |
| Detail aplikace | CPU celkem, ekvivalent jader, nejvytíženější vlákna a jejich historie, pokud je zdroj zpřístupňuje. |
| Vysvětlení teplot | Naměřená fakta, pravděpodobná souvislost a konkrétní návrh ověření změny. |
| Uložení | Lokální data a lokální nastavení. Základní provoz nevyžaduje účet ani cloud. |

První verze zahrnuje CPU, GPU, teploty čipu a dostupných komponent, ventilátory, paměť, swap, SSD a procesy. Vizuálně navazuje na dodané reference: tmavé zaoblené karty, výrazné hodnoty, fialová pro CPU a tyrkysová pro GPU. Podporuje i světlý vzhled a vysoký kontrast.

Síťový dashboard, ovládání ventilátorů, automatické ukončování aplikací, řízení FPS jiné aplikace a cloudové AI vysvětlování jsou mimo první verzi. Doporučení v detailu jsou informativní a nemění nastavení hry ani systému.

## Význam živých hodnot a historických sloupců

### Čas měření

Sběrač používá monotónní čas. Hodnota CPU vyjadřuje rozdíl čítačů mezi dvěma skutečnými odečty; první odečet vytvoří základ a ještě nemá procento. Časová změna nebo uspání Macu nesmí vytvořit falešný skok. Po probuzení vznikne nový základ.

Čtyři odečty za sekundu jsou cílová frekvence. Záznam vždy obsahuje skutečný začátek a konec intervalu. Při zpoždění se nepředstírá, že měření trvalo přesně 250 ms, a chybějící odečty se nedoplňují nulami.

UI přebírá nejnovější snímek nejvýše čtyřikrát za sekundu. Změny všech ukazatelů vycházejí ze stejné časové osy; jednotlivé panely nezakládají vlastní měřicí smyčky.

### Sloupec historie

Každý sloupec pokrývá interval 10 s. U CPU a časového rozdělení aplikací se počítají podíly z celkového naměřeného času, u teplot časově vážený průměr platných odečtů. Průměry se nevytvářejí prostým průměrováním procent z různě dlouhých intervalů.

- Dokončený sloupec je uzavřený desetisekundový interval.
- Pravý, právě vznikající sloupec se doplňuje každých 250 ms a má jemně odlišený podklad.
- Tooltip ukáže začátek, konec, skutečné pokrytí dat, průměr a maximum. U teploty také minimum a zdroj čidla.
- Maximum teploty zůstává dostupné i tehdy, když krátká špička v průměru zanikne.
- Chybějící interval je mezera. Částečný interval má stav „Neúplná data“.
- Výchozí podrobný graf má 30 sloupců, tedy 5 minut. Změna časového výřezu zachovává desetisekundové sloupce; delší záznam se posouvá po časové ose.

V teplotní ikoně se zobrazuje pět intervalů: čtyři uzavřené a jeden právě vznikající. To je nejvýše 50 s historie. Aktuální číslo vedle ikony odpovídá poslednímu platnému odečtu, nikoli průměru celého sloupce.

### Teplotní škála

Graf teplot používá pevnou škálu 40–100 °C. Vodorovné orientační úrovně jsou 40, 52, 64, 76, 88 a 100 °C. Nejde o oficiální bezpečnostní limity komponent. Hodnota mimo rozsah zůstává v čísle a tooltipu skutečná; graf ji ořízne ke spodní nebo horní hraně a označí překročení rozsahu.

Tepelný stav „V normě“, „Zvýšená zátěž“, „Vysoká zátěž“ a „Kritická zátěž“ vychází z hlášení macOS. Neodvozuje se pouze z teplotní barvy nebo z hranice 100 °C. [Tepelné stavy macOS](https://developer.apple.com/documentation/foundation/processinfo/thermalstate-swift.enum)

## CPU jádra a význam procent

Celkové CPU je časově vážený průměr vytížení dostupných jader. Procento představuje obsazený čas, nikoli procento teoretického výpočetního výkonu heterogenního čipu.

V procesu znamená 100 % CPU ekvivalent jednoho plně využitého jádra. Například 290 % CPU odpovídá přibližně 2,9 jádra a na 36jádrovém CPU přibližně 8,1 % celkového času CPU. Pro uživatele se primárně zobrazí „2,9 jádra“, v detailu také obě procenta s uvedeným základem.

Vedle celkového CPU je vždy dostupná hodnota nejvytíženějšího jádra. Nízký průměr nesmí skrýt jedno jádro zatížené na 100 %. U aplikace se samostatně ukazuje nejvytíženější vlákno. Vlákno může mezi jádry přecházet; nesmí se trvale označit jako vlastník konkrétního jádra.

### Rozpad konkrétního jádra podle aplikací

Příklad pro jeden interval 10 s, ve kterém je přiřazen celý čas jádra:

| Jádro 7 | Čas | Podíl celé kapacity jádra |
| --- | --- | --- |
| Legion TD 2 | 8,0 s | 80 % |
| Zen | 1,5 s | 15 % |
| Systém mimo přiřazené procesy | 0,3 s | 3 % |
| Nečinnost | 0,2 s | 2 % |
| Celkem | 10,0 s | 100 % |

Podíl aplikace se počítá jako její přiřazený běhový čas na vybraném jádru dělený délkou intervalu. Nejde o podíl pouze z obsazeného času. Obsazenost uvedeného jádra je 98 %. Režim přepočtu na podíl z aktivního času není ve výchozím UI potřeba.

Práce v režimu jádra účtovaná běžícímu procesu se podruhé nepřidává do řádku „Systém“. Sběrač musí mít jednoznačné, vzájemně se nepřekrývající účetnictví. Nedostupný proces nebo ztracená událost se vykáže jako „Nepřiřazeno“. Tato položka se nesmí přesunout do nečinnosti.

Procenta jsou za zvolené okno. Seznam může kvůli zaokrouhlení doplnit desetinné místo; nezaokrouhlený součet nesmí překročit délku intervalu. Agregace aplikace zahrnuje její prokazatelně přiřazené pomocné procesy. Neznámé vazby zůstanou samostatnými procesy.

### Jak získat vazbu mezi jádrem a aplikací

Běžné čítače celkového CPU, jader a procesů se dají odečítat po 250 ms. Samy neobsahují úplnou historii, který proces běžel na kterém jádru. Požadovaný rozpad potřebuje zdroj identifikující CPU, proces a vlákno v čase. Apple Instruments tyto údaje používá při profilování; dostupnost vlastního dlouhodobě běžícího sběrače musí ověřit technická etapa. [Vzorkování v Instruments](https://developer.apple.com/tutorials/instruments/determining-execution-frequency), [System Trace](https://developer.apple.com/videos/play/wwdc2016/411/)

Publikace naměřených podílů zůstává na 4 Hz. Podklad může být událostní: sběrač průběžně účtuje přepnutí vláken a každých 250 ms vydá součet. Takové události nejsou další překreslování UI ani další čtení teplotních čidel.

Od verze 0.13 běží událostní sběrač jen na vyžádání (viditelné okno tohoto Macu nebo živý vzdálený divák) a 15 s poté; důvod a důsledky popisuje README, oddíl „Rozpad na vyžádání“. Čítače CPU, jader, čidla a data pro Home Hub se měří stále.

Pokud je zdrojem statistické profilování, UI označí výsledek jako „Odhad ze vzorků“ a uloží počet vzorků. Pouhé čtyři okamžité snímky za sekundu poskytují v celém desetisekundovém intervalu nanejvýš přibližně 40 pozorování na jádro. Podíly po 2,5 procentního bodu se v takovém případě nesmějí prezentovat jako přesné účtování běhového času. Problém pravidelného vzorkování a výběrového zkreslení musí vyřešit ověřovací etapa.

## Menu bar

Výchozí konfigurace má tři samostatně vypínatelné skupiny. Dvě původní ikony zůstávají a doplňuje je kompaktní graf všech jader.

```text
┌──────────────────────────────────────────────────────────────────────────┐
│  …ostatní položky…  [▂▃▄▅▆ 82°]  [CPU/GPU ◉]  [▁▂▇▁▅… všechna jádra] │
└──────────────────────────────────────────────────────────────────────────┘
                      historie      dvě škály       současné vytížení
                      5 × 10 s      0–100 %          1 sloupec = 1 jádro
```

### Teplotní skupina

Pět sloupců historie s volitelným číslem ve °C. Výchozí zdroj je nejteplejší ověřeně namapované fyzické CPU nebo GPU čidlo; pokud takový zdroj není spolehlivě dostupný, nabídne se výběr dostupného zdroje. Souhrnné nebo virtuální hodnoty lze vybrat, ale jsou takto pojmenované a nemíchají se s fyzickými čidly do jednoho průměru.

Kliknutí otevře přehled zaměřený na teplotu. Tooltip uvede čidlo, poslední teplotu, tepelný stav a čas posledního platného odečtu. Orientační šířka je 50–76 bodů podle zapnutí čísla.

### Kruhová skupina CPU a GPU

Pravá polovina od 12 do 6 hodin patří CPU, levá od 6 do 12 hodin GPU. Každá polovina má samostatnou škálu 0–100 %. CPU je fialové a GPU tyrkysové. Tooltip obsahuje obě čísla a význam GPU metriky. Chybějící GPU údaj má odlišený prázdný stav, nikoli 0 %.

Kliknutí otevře vytížení. Orientační šířka je 26–32 bodů. Kruh nezobrazuje součet procent CPU a GPU.

### Skupina všech CPU jader

Jeden sloupec na jedno dostupné logické jádro. Sloupce se řadí podle stabilního pořadí topologie, nesortují se každých 250 ms podle zátěže. Rozhraní uvádí typy jader přesně podle zjištěné topologie; nepředpokládá univerzální názvy E a P pro každou generaci.

Pro 36 jader je cílem přibližně 3 body na sloupec, mezera 1 bod a celková šířka kolem 150 bodů. Mezi zjištěnými skupinami jader lze vložit větší mezeru. Výška používá škálu 0–100 % obsazeného času. Číselná hodnota v tooltipu odpovídá poslednímu platnému intervalu 250 ms.

Kliknutí na skupinu otevře přehled všech jader. Přesný výběr konkrétního jádra se provádí až v panelu, kde má dostatečně velký cíl. Při nedostatku místa nabídne nastavení skrytí skupiny nebo přechod na dva souhrnné typy jader. Aplikace nesmí bez označení vydávat agregaci více jader za jednotlivá jádra.

Implementace používá nativní položky status baru. Polohy a skrývání se řídí možnostmi macOS. [NSStatusItem](https://developer.apple.com/documentation/appkit/nsstatusitem)

## Rozbalovací přehled

Výchozí šířka je 720 bodů, vnitřní odsazení 16 bodů a mezery 12 bodů. Obsah se přizpůsobí dostupnému prostoru obrazovky. Hlavička a navigace zůstávají viditelné; delší obsah může nativně rolovat. Detail vybraného prvku nahradí tělo panelu a obsahuje tlačítko Zpět, aby se popover neprodlužoval bez omezení.

```text
┌─────────────────────────────────────────────────────────┐
│ Thermo      Mac Studio            Připnout  Okno  Volby │
│ Přehled     Jádra     Aplikace     Historie               │
├────────────────────────────┬────────────────────────────┤
│ TEPLOTA                    │ CPU / GPU                  │
│ 70 °C · zdroj čidla         │ CPU 14 %      GPU 99 %    │
│ historie 30 × 10 s          │ nejvytíženější jádro 100 %│
├────────────────────────────┴────────────────────────────┤
│ VŠECHNA JÁDRA    stabilní pořadí · každý ukazatel 0–100 %│
│ 01 ▁ 02 ▂ 03 ▇ 04 ▄ …                                   │
├──────────────────┬──────────────────┬───────────────────┤
│ Paměť            │ Ventilátory      │ SSD               │
│ využití / tlak   │ obě RPM          │ teplota           │
├──────────────────┴──────────────────┴───────────────────┤
│ CO MŮŽE ZAHŘÍVAT MAC                                    │
│ aplikace         ekvivalent jader   nejvytíženější vlákno│
│ Legion TD 2      2,9                100 %                │
│ …                                                     →│
├─────────────────────────────────────────────────────────┤
│ 4 Hz    historie 10 s/sloupec     stav dostupnosti dat    │
└─────────────────────────────────────────────────────────┘
```

Čísla ve wireframech jsou pouze příklady. Název čidla a označení metodiky zůstávají dohledatelné u hodnoty. Výběr historického intervalu přepne všechny související hodnoty na tento interval a zobrazí pás „Historický výběr“. Tlačítko „Živě“ vrátí aktuální stav.

## Přehled všech jader a detail jádra

V panelu je každý ukazatel jádra samostatné tlačítko s číslem, typem a aktuálním procentem. V rozšířeném okně má každé jádro vlastní kartu s historií 30 × 10 s. Pro 36 jader a okno široké přibližně 1120 bodů je výchozí uspořádání šest sloupců a šest řádků; jeden historický sloupec stále představuje 10 s. Při menší šířce ubývají sloupce karet, nikoli jádra.

Po kliknutí na jádro se zobrazí:

```text
┌─────────────────────────────────────────────────────────┐
│ ← Jádra        Jádro 07 · zjištěný typ         98 %      │
│ [Živě]   interval 10:20:00–10:20:10                      │
├─────────────────────────────────────────────────────────┤
│ HISTORIE JÁDRA · každý sloupec = 10 s                    │
│ ▁▂▄▃▆▇█▆…                                               │
├─────────────────────────────────────────────────────────┤
│ ROZDĚLENÍ ČASU VYBRANÉHO JÁDRA                          │
│ Legion TD 2       ████████████████        80 %    8,0 s  │
│ Zen               ███                     15 %    1,5 s  │
│ Systém            ▌                        3 %    0,3 s  │
│ Nečinnost         ▍                        2 %    0,2 s  │
│ Nepřiřazeno                                0 %    0,0 s  │
├─────────────────────────────────────────────────────────┤
│ Metoda: událostní / vzorkovaný odhad / nedostupné        │
│ Pokrytí dat · délka intervalu · poslední odečet          │
└─────────────────────────────────────────────────────────┘
```

Řádek aplikace otevře její detail se zachováním jádra a časového okna jako filtru. U vzorkovaného výsledku jsou podíly doplněné znakem přibližnosti a počtem pozorování. Nedostupná atribuce zobrazí vysvětlení a případnou akci k zapnutí podporovaného sběrače. Samotná historie vytížení jádra zůstane funkční.

U velmi krátkého nebo neúplného výběru se nesmí přidávat neodůvodněná desetinná místa. Přesnost zobrazení vychází z metodiky a množství dat, nikoli z požadavku vyplnit tabulku čísly.

## Detail aplikace a vysvětlení zahřívání

Hlavička obsahuje ikonu, název, běžící instanci procesu a součet prokazatelně souvisejících procesů. Zobrazuje se vytížení v ekvivalentu jader, procento vůči jednomu jádru, podíl celého CPU a nejvytíženější vlákno. Nejvýše osm nejvytíženějších vláken má vlastní řádek; další jsou dostupná rozbalením. Názvy vláken jsou doplňující a nemusí být dostupné.

Detail může obsahovat rozdělení běhového času aplikace mezi jádra pouze tehdy, když je k dispozici příslušná atribuce. Procenta GPU konkrétní aplikace se zobrazují pouze z ověřeného zdroje. Globální aktivita GPU se nesmí přepsat jako aktivita vybrané hry.

Vysvětlení má tři krátké části:

1. **Naměřeno:** například aplikace využívá 2,9 jádra; celý GPU je aktivní 99 % času; jeho odhad příkonu vzrostl.
2. **Souvislost:** aktivita hry časově souvisí s růstem teploty. Pokud chybí přímá atribuce GPU, použije se formulace „pravděpodobně přispívá“.
3. **Co vyzkoušet:** například omezení FPS, pozastavení videa nebo dokončení kompilace a následné porovnání podobných intervalů.

CPU, GPU, ventilátory a teploty se porovnávají na společné časové ose. Růst teploty může následovat až po zvýšení příkonu; vysvětlení proto počítá se zpožděním. Podíl běhového času na jádru není podíl vyprodukovaného tepla. Samotných 100 % jednoho vlákna je možný příznak omezení výkonu, nikoli důkaz jeho příčiny.

## Panely na ploše a rozšířené okno

Živé panely jsou samostatná připnutelná okna aplikace. Zachovají pozici a velikost pro každou sestavu monitorů, volitelně zůstávají nad ostatními okny a mají zámek proti nechtěnému přesunu. Kliknutí na hodnotu otevře odpovídající detail.

| Panel | Výchozí velikost v bodech | Obsah |
| --- | --- | --- |
| Teplota | 460 × 220 | Vybrané čidlo, aktuální teplota, stav macOS, 30 desetisekundových sloupců. |
| CPU a GPU | 240 × 220 | Dvojitý půlkruh, obě procenta, příkon a nejvytíženější jádro. |
| Všechna jádra | 460 × 300 | Kompaktní přehled všech jader s možností otevřít jejich historie. |
| Co zahřívá Mac | 460 × 260 | Aplikace, ekvivalent jader, vytížené vlákno, odkaz na vysvětlení. |
| Paměť | 240 × 220 | Využití, tlak, swap a dostupná teplotní čidla. |
| Chlazení | 240 × 220 | Ventilátory, aktuální a maximální otáčky, režim a tepelný stav. |
| SSD | 240 × 220 | Teplota a dostupná aktivita disku. |

Standardní WidgetKit může později poskytovat periodické přehledy, ale není základem živého měření 4 Hz. Obnovování těchto widgetů plánuje systém. [Obnovování WidgetKit](https://developer.apple.com/documentation/widgetkit/keeping-a-widget-up-to-date)

Rozšířené okno má výchozí velikost 1120 × 780 bodů, minimum přibližně 900 × 640 a navigaci Přehled, Jádra, Aplikace, Historie a Nastavení. Slouží zejména pro souběžné historie všech jader a pro porovnání delších časových výřezů.

## Vizuální pravidla a ovládání

- Systémové písmo macOS; hlavní hodnoty přibližně 30–36 bodů, text 13–14, sekundární údaje nejméně 11. Číselné hodnoty používají tabulární číslice.
- Zaoblení hlavních karet 18–22 bodů, vnitřní odsazení 16, mezery 12. Tmavý i světlý vzhled mají odpovídající kontrast.
- CPU je fialové, GPU tyrkysové, teplota růžová. Tepelný stav má vlastní text a symbol, aby význam nestál pouze na barvě.
- V rozpadu jádra mají aplikace stabilní barvy v rámci vybrané relace, doplněné názvem a procentem. Systém, nečinnost a nepřiřazený čas mají stálé neutrální odlišení.
- Grafy mají jednotky, časový interval a dostupný popis pro VoiceOver. Vybrané jádro ani aplikace neztratí výběr při obnově dat.
- Tab otevře ovládací prvky, Enter otevře detail a Escape zavře popover nebo vrátí z detailu. Snížený pohyb vypne animované přechody.
- Panely se neobnovují blikáním celého obsahu. Řádky procesů se nepřeskládávají při každém odečtu; hodnoty se mění 4 Hz, pořadí nejvýše jednou za sekundu. Připnutý nebo vybraný řádek zůstává stabilní.

## Architektura a zdroje dat

Nativní aplikace používá SwiftUI pro obsah, AppKit pro status bar a připnutá okna, Swift Concurrency pro sběr a SQLite pro agregovanou historii. Vznikne jeden sdílený sběrač, který předává neměnné snímky UI. Výpočetně náročné profilování a ukládání neběží na hlavním vlákně.

```mermaid
flowchart LR
    OS[macOS čítače a čidla] --> C[Sběrač 4 Hz]
    A[Sběrač atribuce podle jader] --> C
    C --> Q[Kontrola kvality a agregace 10 s]
    Q --> U[Menu bar a živé panely]
    Q --> R[Krátká historie v paměti]
    Q --> D[SQLite historie]
    R --> E[Detail jádra a aplikace]
    D --> E
```

| Metrika | Navržený zdroj a pravidlo |
| --- | --- |
| Celkové CPU a jádra | Rozdíly systémových čítačů CPU. Všechny souhrny mají stejnou metodiku. |
| CPU aplikace | Rozdíly časových čítačů procesu; identita obsahuje PID i čas spuštění. |
| Vlákna | Dostupné čítače vybraného procesu nebo profilovací zdroj; nepřístupné údaje zůstávají nedostupné. |
| Aplikace na jádru | Samostatný adaptér událostí plánování nebo statistického profilování; povinná ověřovací etapa. |
| GPU | Ověřený adaptér systémových metrik; odlišit aktivní čas od jiných definic využití. |
| Teploty a ventilátory | Adaptér IOKit a SMC s mapováním pro konkrétní čip. Každá položka má jednotku, původ a validitu. |
| Tepelný stav | ProcessInfo thermalState. |
| Paměť a swap | Systémové paměťové statistiky a tlak; využití paměti se nevydává za tepelnou zátěž. |
| Příkon | Ověřený zdroj systémových odhadů. Nedostupnost příkonu neblokuje základní CPU a teploty. |

Úspěšné použití Instruments není samo o sobě důkazem, že totožný sběr půjde provozovat bez Xcode uvnitř distribuované aplikace. Adaptér musí projít ověřením na cílovém macOS. Případná pomocná služba s vyššími oprávněními se instaluje jednorázovým standardním postupem macOS. Aplikace nesmí požadovat vypnutí SIP nebo opakované zadávání hesla při každém odečtu.

První distribuční forma je přímá nativní aplikace pro Apple Silicon. Cílem je podepsaný a notarizovaný balíček; dostupnost všech profilovacích oprávnění při této distribuci se ověřuje před uzavřením technického návrhu.

## Datový kontrakt a historie

Každé měření má čas začátku a konce, identitu zařízení a startu systému, jednotku, zdroj, platnost a čas posledního skutečně platného údaje. Identita jádra obsahuje ID systému a zjištěný typ. Identita procesu obsahuje PID a čas spuštění; opakovaně použitý PID nesmí spojit dvě různé aplikace.

Minimální struktury jsou:

| Struktura | Podstatná pole |
| --- | --- |
| Snapshot | monotónní začátek a konec, číslo vzorku, souhrn CPU, GPU, teploty, ventilátory, paměť, kvalita. |
| CoreSample | ID a typ jádra, obsazený a nečinný čas, procento zatížení, kvalita. |
| AppCpuSample | identita procesu a aplikace, user a system čas, ekvivalent jader, případně vlákna. |
| CoreAttribution | ID jádra, proces, vlákno nebo agregace, běhový čas či počet vzorků, metoda a pokrytí. |
| HistoryBucket | začátek, délka 10 s, uzavřenost, platná délka, součty časů, teplotní průměr a extrémy. |

Stavy kvality jsou „Platné“, „Neúplné“, „Zastaralé“, „Nepodporované“ a „Odepřený přístup“. Záznam atribuce navíc uvádí „Událostní účtování“, „Odhad ze vzorků“ nebo „Nedostupné“. Neúplná data a nejistota metodiky jsou dvě různé vlastnosti.

Odečítání čidla 4 Hz nezaručuje, že se jeho fyzická hodnota aktualizuje 4 Hz. Sběrač uchová původní čas zdroje, pokud je dostupný; jinak nesmí čas interní obnovy čidla vymýšlet. Neplatné sentinelové hodnoty, například chybové záporné teploty, se vyřadí podle pravidel adaptéru, nikoli univerzálním zákazem všech záporných hodnot.

Výchozí retence je 5 minut syrových snímků 4 Hz v paměti, 24 hodin desetisekundových agregací na disku a volitelně až 7 dní. Syrový profilovací proud se standardně dlouhodobě neukládá. Součty podle jádra a aplikace se ukládají řídce; nepřiřazený čas zachovává informaci o chybějícím pokrytí. Limit historie je 250 MB, s odstraněním nejstarších intervalů. CSV export obsahuje jednotky, interval, metodu i kvalitu.

Při pádu služba obnoví uzavřené intervaly ze SQLite; rozpracovaný interval může být označený jako neúplný. Výpadek ukládání neblokuje aktuální přehled a zobrazuje se ve stavu historie.

## Provozní stavy a nastavení

První spuštění zjistí hardware a dostupné zdroje. Uživatel vybere čidlo teplotní ikony a viditelné skupiny menu baru. Pokud přidání pomocné služby vyžaduje oprávnění, vysvětlení přímo uvede, kterou požadovanou metriku zpřístupní. Běžné CPU a teploty mají fungovat nezávisle na úspěchu atribuce podle jader.

Nastavení obsahuje viditelnost a pořadí skupin menu, volitelné číslo teploty, čidlo, vzhled, spuštění při přihlášení, zobrazené panely, retenci, export a diagnostiku zdrojů. Výchozí frekvence 4 Hz a interval historie 10 s jsou jednotné pro všechny pohledy.

Zamítnutý přístup nevyvolává opakující se dialog. Nedostupný adaptér nabídne postup nápravy a zachová ostatní metriky. Změna topologie vytvoří novou generaci mapování jader. Uspání vytváří mezeru v historii. Historický údaj má svůj čas a nikdy se netváří jako živý.

## Výkonové cíle

Následující hodnoty jsou akceptační cíle k měření, nikoli dosud dosažené výsledky.

| Oblast | Cíl na referenčním Mac Studio |
| --- | --- |
| Základní sběrač | Medián spotřeby CPU nejvýše 2 % jednoho jádra za 30 minut ustáleného provozu. |
| Sběrač s atribucí | Cíl mediánu nejvýše 5 % jednoho jádra; zvlášť měřit ztracené události a dopad na hru. |
| Kadence | Nejméně 95 % intervalů mezi 200 a 350 ms mimo uspání; skutečná délka je vždy uložená. |
| UI | Zobrazení nového snímku do 500 ms na 95. percentilu při běžné zátěži. |
| Paměť | Cíl do 150 MB pro aplikaci a pomocnou službu v základním nastavení. |
| Disk | Dávkový zápis uzavřených intervalů, žádné zapisování všech čidel na disk každých 250 ms. |
| Renderování | Jen viditelné pohledy; zavřený panel nezastaví sběr a nepřidává zbytečné vykreslování. |

Překročení rozpočtu se musí vyřešit optimalizací nebo výslovnou změnou rozsahu. Aplikace nesmí potichu snížit dohodnutou kadenci ani zamlčet chybějící atribuci.

## Implementační etapy a podmínky dokončení

### Ověření sběru a atribuce

Nejprve vznikne malý nativní ověřovací sběrač, který zkontroluje dostupnost všech zdrojů, 4Hz kadenci, identifikaci aplikací na konkrétních jádrech, oprávnění a dopad na výkon. Výstupem je matrice podporovaných metrik, použitá metodika a záznam porovnání s referenčním profilerem.

Pokud se průběžná atribuce podle jader nepodaří získat nebo nesplní přijatelnou režii, tato funkce zůstává nesplněná. Výsledný produkt se nesmí označit jako dokončený podle této specifikace jen proto, že ukazuje zvlášť CPU procesů a CPU jader. Před další implementací se předloží konkrétní varianta omezeného nebo diagnostického režimu.

### Sběr metrik a agregace

Následuje společná časová osa, zdroje CPU a čidel, validita, ring buffer a desetisekundové agregace. Testy ověří čítače, časová okna, výpadky, restart procesů a uspání.

### Menu bar a podrobnosti

Vzniknou tři skupiny menu, přehled, všechny jádrové historie, výběr jádra a aplikace, vysvětlení zátěže a propojení stejného časového výběru napříč pohledy.

### Panely historie a distribuce

Dokončí se připnutá okna, nastavení, retence, CSV export, přihlášení po startu a podepsaný balíček. Následuje dlouhodobý provoz na referenčním Macu a kontrola všech provozních stavů.

## Akceptační scénáře

1. **Jedno vlákno naplno:** zkušební aplikace zaměstná jedno vlákno. Thermo ukáže přibližně jeden ekvivalent jádra a současně nízký průměr celého vícejádrového CPU. Migrace vlákna nesmí vytvořit falešné trvalé přiřazení.
2. **Více aplikací na jádru:** pro zvolený interval a jádro se rozpad porovná se stejnou časovou oblastí v referenčním profileru. Tolerance odpovídá použité metodice; čistý událostní záznam má cíl odchylky nejvýše 3 procentní body u významných podílů. Vzorkovaný odhad má vlastní doloženou toleranci a není vydáván za událostní přesnost.
3. **Desetisekundový interval:** při 2 s plné zátěže a 8 s nečinnosti je obsazenost jádra přibližně 20 %, nikoli 100 % nebo průměr posledních několika odečtů.
4. **Součet atribuce:** aplikace, systém, nečinnost a nepřiřazený čas jsou vzájemně disjunktní a dávají délku zvoleného intervalu. Počet ztracených událostí snižuje pokrytí, nikoli zvyšuje nečinnost.
5. **Časová konzistence:** aplikace, jádro, teplota a příkon v detailu sdílejí stejné časové okno. Přepnutí na historii je vždy viditelné.
6. **Menu všech jader:** na 36jádrovém stroji je 36 sloupců ve stabilním pořadí. Tooltip a detail ukazují odpovídající jádro. Změna počtu jader nezpůsobí chybné přiřazení historie.
7. **Čidla:** nedostupné, zastaralé a chybové hodnoty se nezobrazují jako 0 °C nebo 0 %. Vybrané souhrnné čidlo je jasně pojmenované.
8. **CPU a GPU kruh:** CPU 20 % a GPU 100 % vyplní pětinu CPU poloviny a celou GPU polovinu. Hodnoty se nesčítají.
9. **Uspání a restart:** vznikne mezera a nový základ čítačů. PID použitý novým procesem se nesloučí se starým procesem.
10. **Oprávnění a výpadek adaptéru:** UI vysvětlí dostupnost příslušné funkce, ostatní metriky pokračují a opakovaně nevyžadují oprávnění.
11. **Vysvětlení tepla:** obecná aktivita GPU není vydávána za naměřenou aktivitu konkrétní aplikace; procenta CPU času nejsou procenta tepla.
12. **Dlouhý provoz:** nejméně 24 hodin se střídáním hry, běžné práce, zavřeného panelu, více monitorů a uspání bez neomezeného růstu paměti nebo databáze.

## Stav návrhu a návaznost

Hotový je produktový a technický návrh, nikoli nativní aplikace. Interaktivní návrh používá modelová data. Pro implementaci jsou závazné novější intervaly 250 ms a 10 s a upřesněný kompaktní graf všech jader. Původní varianta sloupců po 12 s je nahrazena.

Otevřené technické otázky jsou konkrétní zdroj dlouhodobé atribuce aplikací podle jader, potřebná oprávnění, mapování fyzických a souhrnných teplotních čidel a dosažitelná režie. Řeší je první implementační etapa; uživatelské rozložení a požadovaná kadence jsou určeny touto specifikací.

## Interaktivní návrh

Vizuální návrh doplňuje wireframy a zkouší ovládání menu, přehledu všech jader a modelového rozpadu času vybraného jádra. Hodnoty jsou ukázkové, sběr dat není připojený. Při implementaci platí časování, rozložení obrazovek a pravidla této specifikace; prototyp slouží k ověření vzhledu a interakcí.

[Otevřít lokální klikací návrh](../Design/index.html)

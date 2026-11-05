# Thermo — čtyři návrhy nativních widgetů

Stav: schválený návrh z 5. 11. 2026; všechny čtyři varianty implementované v 0.5.0. Aktuální ověření a omezení: [report](../Reports/v0.5/verification.md). Všechny varianty používají nativní WidgetKit, skutečné jméno Macu, viditelné stáří snímku, systémový světlý/tmavý vzhled a kliknutí do Thermo. Nemění se 4Hz sběr v aplikaci. Každý nový typ má mít vlastní WidgetKit `kind`, aby se neměnily konfigurace současného ThermoMonitor.

| Varianta | Velikost | Hlavní obsah | Kliknutí |
|---|---|---|---|
| Všechny Macy | M/L | Jeden řádek na Mac: jméno, nejvyšší dostupná CPU/GPU teplota, malý teplotní trend, pomocná zátěž CPU a vlastní stáří dat | Otevře zvolený Mac |
| Příkon v čase | M/L, podrobný L | Velká hodnota W, CPU/GPU/ANE, pětiminutová skládaná historie; 1 sloupec = 10 s | Otevře detail příkonu a jeho zdroje |
| Velká čísla | S/M | S: jedna velká teplota nebo CPU; M: obě hodnoty vedle sebe, minimum dalších prvků | Otevře zvolený Mac a metriku |
| Procesy za 30 s | M/L | Top 3/5 procesů podle přesného obsazeného CPU času za 30 s před snímkem, stálé barvy, volitelně průměr jader nebo CPU sekundy | Otevře proces a jeho rozpad po jádrech |

## Všechny Macy

M: dva Macy; L: přibližně čtyři řádky a případné „další“. Konfigurace vybírá všechny nebo konkrétní hostitele, identitou zůstává UUID. Cache se přečte jednou na hostitele a počet je omezený současným limitem 16 včetně lokálního Macu. Chybějící senzor není nula. Počet Maců není tvrzením o okamžité dosažitelnosti; offline/stará data se odlišují podle vlastního last-seen každého hostitele.

## Příkon v čase

Název je Příkon čipu (odhad), nikoli TDP. Na Studiu i mini byly ověřeny CPU/GPU/ANE a combined power z powermetrics; údaje jsou odhady podsystémů a nepokrývají celý Mac ze zásuvky. Nejsou vhodné jako přesné srovnání různých strojů. Pro celý Mac by se samostatně ověřil skutečný systémový senzor nebo externí wattmetr.

Implementovaný zdroj běží samostatně 1 Hz; nevytváří nový proces při každém měření. Původní čítače i rozpad zůstávají 4 Hz. Přímé IOReport čtení na obou strojích vracelo neplatné nulové CPU rails; používá se pevně omezený powermetrics. Režie je změřená v reportu. Současný privilegovaný agent se nesmí rozšířit o obecné spouštění příkazů; případné přidání zdroje bude mít pevné operace a argumenty.

Data: samostatné CPU/GPU/ANE/combined W, čas skutečného měření, časové pokrytí, zdroj a příznak odhadu; nepřítomný nebo zastaralý zdroj je nedostupný, nikoli nula. Historické sloupce obsahují časově vážené desetisekundové průměry. Žádné procento TDP bez ověřeného hardwarového limitu.

## Velká čísla

Prioritou je čitelnost: teplota v °C a CPU v procentech celé CPU kapacity. Menší pomocné texty pouze jméno, pětisekundové průměrování a stáří snímku. Velikost S lze konfigurovat zvlášť pro teplotu nebo CPU, M zobrazí dvojici. Zátěž procesu se zde nemíchá s procenty celého CPU.

## Procesy za 30 s

Zdroj vypočítá přesný 30s ledger z událostí plánovače a vyexportuje top pět procesů. Dnešní 5s rolling tabulka se nesmí přejmenovat na 30 s ani průměrovat na klientovi jako náhrada zdrojového okna. Přenos a widget cache dostanou malé volitelné pole; starší hostitel zobrazí nedostupnost.

Identita procesu obsahuje PID i čas vzniku, barva odpovídá aplikaci a thermo-trace zůstává žlutý. Průměr jader = známý CPU čas / rozpětí zdrojového okna (mezery tedy nezvyšují průměr); 1,00 znamená jedno plně vytížené jádro. Součet CPU sekund může být větší než 30 sekund při souběhu na více jádrech. Při neúplném okně se ukáže pokrytí a známé minimum. Pořadí se určí ze stejného zdrojového snímku a při dalším snímku se může změnit.

Popisek jasně znamená 30 sekund před pořízením snímku. WidgetKit neurčuje obnovování na každých 30 sekund; živé hodnoty jsou v aplikaci. Kliknutí na proces vyžaduje rozšíření dnešního deep linku o identitu procesu, s ověřením při otevření, protože proces už mohl skončit.

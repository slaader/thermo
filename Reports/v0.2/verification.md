# Thermo 0.2.0 · build 12 — ověření

5. listopadu 2026. Release build je nainstalovaný v `/Applications/Thermo.app` a běží s hlavním přehledem a čtyřmi widgety. Zdrojový kód, instalovaná aplikace a rozbalený ZIP mají shodné hashe; podpis ad hoc prošel `codesign --verify --deep --strict`. [Manifest](build-manifest.json).

## Výsledek paměti a CPU

Paměť je **phys_footprint** nástroje Apple `footprint`, včetně vlastněných grafických prostředků. RSS není stejná metrika a nemá se s ní porovnávat. Dřívější GUI mělo přibližně 417 MiB; počáteční nativní canvas této iterace stále zabíral 470–510 MiB. Krátké předběžné číslo 64 MiB se nepotvrdilo a bylo nahrazeno delším měřením.

| Režim posledního buildu | GUI | Sběrač | Součet |
| --- | ---: | ---: | ---: |
| Přehled + 4 widgety | 60.2 MiB | 50.0 MiB | 110.2 MiB |
| Pouze menu bar | 31.1 MiB | 37.3 MiB | 68.3 MiB |

[Otevřený panel — footprint](footprint-build12-final-open.txt), [menu bar — footprint](footprint-build12-menu.txt). Hodnoty jsou snímky běžícího systému. V delším smíšeném testu sběrač držel až přibližně 102 MiB po zátěži a mnoha nových vláknech; jeho ktrace metadata se uvolňují s koncem relace. Kombinovaný footprint tam byl přibližně 160–166 MiB. Historie GUI je omezená, sběrač se běžně obnovuje po hodině.

| CPU, 100 % = jedno jádro | GUI | Sběrač | Součet | Podíl 36jádrového stroje |
| --- | ---: | ---: | ---: | ---: |
| Přehled + 4 widgety, 60 s | 7.93 % | 6.96 % | 14.89 % | 0.41 % |
| Pouze menu bar, 60 s | 7.63 % | 4.51 % | 12.13 % | 0.34 % |

[Poslední otevřený panel](performance-build12-final-open.json), [menu bar](performance-build12-menu.json). Starší měření stejného režimu menu baru bylo 16.05 % jednoho jádra: nynější součet je přibližně o 24 % nižší. Běhy nebyly identickým replayem ostatní zátěže systému; jde o praktické srovnání. Čtyři nové widgety mají vlastní cenu, proto se netvrdí nižší CPU v každém pohledu.

Příčina velké paměťové režie byla v naměřených grafických prostředcích z přímého AppKit kreslení. Finální canvas používá znovu použitý BGRA/sRGB CGBitmapContext, hotový CGImage v CALayer a nativní subviews pro ovládání. Explicitní sRGB v kontextu a okně odstranilo nákladnou konverzi barev při commitu. Jeden sběrač sdílí všechna okna; čidla jsou na oddělené sériové frontě. Retence rolling dat je nejvýše 120 rámců / 30 s, textový cache je omezený.

## 4 Hz a přesnost

Poslední otevřený panel měl p95 kadence **250.689 ms**, nula ztracených CPU vzorků, nula vynechaných hardwarových odečtů a nula chyb rozpadu. Stejné nulové počty měl menu-only test při všech zavřených panelech; měření se tedy skrytím UI nezastaví. [Živý stav](final-live-state.json).

Přímý desetisekundový test helperu dodal **40 přesných intervalů po 250 000 000 ns**. U všech **1 440 kombinací jádro × interval** se součet procesů, systému, přerušení, nečinnosti a neznámého času přesně rovnal 250 000 000 ns. Žádný drop, discontinuity, ABI error ani overflow. Publikace měla 3.949 Hz a p95 262.33 ms; zdrojové řezy jsou přesně 4 Hz, doručení podléhá plánování systému. Nejde o hard realtime. [Přímá validace](live-trace-4hz-validation.json).

Nativní, binární a rolling testy prošly: mimo jiné přesných 80/20 na jádru, IRQ a neznámý čas, identity PID + vznik procesu, 1/10s okna, mezery, evikce, stabilní řazení, přesná kompakce pozdních intervalů a omezený restart. [Výstupy](unit-test-results.txt). Předchozí srovnání stejného záznamu s Instruments je zachováno v Reports; algoritmus účtování helperu se v této verzi neměnil, změnila se perioda sběru.

## Zátěž, lifecycle a UI

- 35 s všech 36 CPU jader: 100 % CPU, bez chyby rozpadu a bez ztraceného CPU vzorku. Utility fronta čidel ve starším buildu 10 vynechala dva odečty, takže tento gate původně neprošel. Po změně na userInitiated opakovaný build 11 test prošel s **0 hardware_missed**. [Opravený test](stress-cpu-build11.json). Renderer byl předtím sledován 10 minut; toto opakované potvrzení QoS trvalo 35 s, nikoli 10 minut.
- Metal GPU test 35 s: maximum 81 %, bez chyb rozpadu. [Výsledek](stress-gpu-final.json).
- Jedno vlákno 35 s: ekvivalent přibližně jednoho jádra v 1s rolling okně, i při migraci mezi jádry. [Výsledek](stress-single-1s-final.json). První 35s pokus s 30s oknem byl neprůkazný, protože diagnostický snímek zachytil rozběh průměru; není vydáván za úspěšný test.
- Desetiminutový běh rendereru a 20× zavření/otevření hlavního panelu i detailu jádra: paměť GUI po cyklech klesala zpět, bez trvale držených dalších canvasů. [Timeline](soak-build10.json). Nulový SMC gate v tomto starším běhu neprošel, viz oprava výše.
- Finální build 12: 50 rychlých přepnutí trace, simulované uspání/probuzení sběrače a 8s expirace relace; generace 1 → 7, nejvýše jeden helper, nula chyb a žádný osiřelý proces po konci GUI. [Lifecycle](lifecycle-build12.json), [cleanup](lifecycle-cleanup-build12.json).
- Nativně proklikáno: 1/10/30 s, podržení pořadí, PID řazení, výběr procesu a stejná barva na jádrech, historický 10s interval, Živě, vypnutí a obnovení rozpadu bez starých živých čísel, pin panelu i widgetu, nabídka a reset pozic widgetů. Na konci zůstávají čtyři widgety, 10s rolling, řazení rolling a vybraný žlutý `thermo-trace`.
- Skutečné nativní okno posledního buildu bylo vizuálně zkontrolováno: ostrý a správně orientovaný text, správné pozice tlačítek a grafů. Smoke PNG zachycují canvas bez nativních subviews. Obrazové 1×/2× testy ikon při 100% fixture prošly včetně prázdné okrajové pixelové řady. [Smoke](Screenshots-final/smoke.json), [canvas](Screenshots-final/main.png).

## Review

Proběhla úvodní konzultace a **šest skutečných kol Claude Opus 5.5** přes CLI s vypnutými nástroji. JSON záznamy mají model `claude-opus-5-5`. Připomínky k duplicitní agregaci, neaktuálním hodnotám bez trace, řazení, retenci, lifecycle a renderování byly zapracovány. Poslední drobné úpravy zachovávají systémový font přímým bridge NSFont → CTFont a přijímají první kliknutí na neaktivním canvasu.

[Poslední review](claude-review-final.md): **READY, bez P0/P1**, po dokončení závěrečného probe, vizuální a ZIP kontroly. Tyto tři kontroly následně prošly. Reviewer četl zdroj a naše měření; aplikaci sám nespouštěl. Drobné nepovinné návrhy nejsou vydávány za povinné blokující chyby.

## Přesný rozsah a neověřené případy

Na tomto Macu je nativně zjištěno 12 Super a 24 Performance CPU jader; GPU má 80 jader, zátěž je souhrnný údaj ovladače. Per-GPU-core ani per-process GPU data se nepředstírají. Desktop widgety jsou živé panely Thermo, nikoli WidgetKit rozšíření.

Fyzické tažení widgetů se automatizací nepodařilo ověřit: CUA vracelo `windowNotFoundAtPosition` i pro připnutý panel na hlavním displeji. Nativní cesta `performDrag` je implementovaná a má acceptsFirstMouse; tento konkrétní vstup zůstává pro ruční ověření. Neproběhlo skutečné systémové uspání, fyzický přesun mezi 1×/2× displeji, změna OS vzhledu ani 24hodinový soak. Zdroj obsahuje invalidaci při změně backing scale a vzhledu.

Přesný rozpad zůstává lokálním experimentem přes soukromé ktrace, ověřeným pouze na Darwin 27.2.0 a existujícím sudo -n. Bez zdroje zůstává veřejné měření a poctivé označení nedostupnosti. Před distribucí je potřeba standardní podepsaný helper a širší kompatibilita. Historie se po restartu neuchovává.

# Thermo ověření sběru a rozpadu jader

5. listopadu 2026 · Mac Studio · 36 logických CPU · macOS 27.2 · Darwin 27.2.0 · Apple Silicon

Funkční proveditelnost první etapy je potvrzena. Nativní sběrač udržuje kadenci 4 Hz a událostní adaptér poskytuje rozdělení běhového času procesů na konkrétních jádrech. Výsledek byl porovnán s nezávislými procesovými čítači i s Instruments nad shodným kernelovým záznamem. Současná implementace jsou příkazové nástroje; integrace menu baru a pomocné služby je další etapa.

## Měření 4 Hz

| Režim | Počet vzorků za 60 s | Skutečná frekvence | Medián intervalu | 95. percentil | Vynechání |
| --- | --- | --- | --- | --- | --- |
| Všechna jádra | 240 | 3,99965 Hz | 249,999 ms | 254,583 ms | 0 |
| Jádra a procesové čítače | 240 | 3,99948 Hz | 249,998 ms | 254,186 ms | 0 |

Ve všech měřených intervalech byla kadence uvnitř rozmezí 200–350 ms. Není to hardwarové real-time časování; snímky uchovávají skutečné časy odečtů.

## Živý rozpad aplikací na jádrech

Za 30 s vzniklo 120 snímků obsahujících všech 36 jader. Sběrač zpracoval 3,012,725 událostí. Ztracené události: 0; porušená návaznost přepnutí vláken: 0; chyby kontrolovaného ABI: 0. Každý ze 4320 intervalů jádra měl součet přesně 250 ms.

Po první sekundě zahřívací fáze byl ve zvoleném testu přiřazen celý čas. Start záznamu před zjištěním aktuálního vlastníka jádra zůstává výslovně nepřiřazený. Hardwarová přerušení jsou oddělená od času přerušené aplikace; nečinnost se ověřuje příznakem idle vlákna nebo událostí plánovače.

Skutečná publikační frekvence byla 3,99959 Hz. 95. percentil intervalu publikace byl 284,298 ms, maximum 291,023 ms. Data představují přesné čtvrtsekundové časové výřezy, i když přenos dávek událostí přináší malé kolísání okamžiku publikace.

## Ověření přesnosti

Kontrolovaná jednovláknová aplikace během shodného výřezu 28,75 s spotřebovala podle procesového čítače 21,029463 s CPU. Součet času přiřazeného téže aplikaci přes všechna jádra byl 20,937620 s. Rozdíl činí 0,319 procentního bodu kapacity jednoho jádra. Nastavený 80% pracovní cyklus není referenční pravda: skutečný běh ovlivňuje plánovač, proto se porovnávají oba měřené zdroje.

Samostatný soubor ktrace byl zpracován naším adaptérem a také importován do Instruments System Trace. Ve shodném časovém výřezu 1–9 s se porovnalo 1422 dvojic jádro–proces, z toho 22 s alespoň 1% podílem. Maximální odchylka významných podílů byla menší než 0,001 procentního bodu; tolerance specifikace je 3 procentní body. Tato shoda ověřuje interpretaci plánovacích událostí vůči Instruments, nikoli přesnost fyzického měření času na úrovni nanosekund.

Analyzátor vytvořil 3 úplné desetisekundové sloupce pro všechna jádra. Součet podílů každého sloupce byl znovu ověřen. [Historie po 10 s](per-core-history-10s.json), [porovnání s Instruments](instruments-comparison.json).

## Režie a stav rozpočtů

| Měření | Medián CPU jednoho jádra | Průměr CPU jednoho jádra | Maximální RSS |
| --- | --- | --- | --- |
| Samotná jádra, 60 s | 0,069 % | 0,070 % | 2,27 MiB |
| Jádra a všechny dostupné procesové čítače, 60 s | 2,385 % | 2,345 % | 2,47 MiB |
| Událostní rozpad, 30 s | 2,913 % | 5,120 % | 43,05 MiB |

Krátký následný test s doplněnou identitou procesu měl medián 3,600 % CPU jednoho jádra. Startup profilovací knihovny zvyšuje průměr krátkých běhů. Jedná se o oddělená měření jednotlivých nástrojů, nikoli o změřenou režii celé budoucí aplikace.

Medián samotného sběru jader splňuje cíl 2 % a medián událostního sběrače cíl 5 %. Samostatné hromadné čtení procesových čítačů cíl 2 % mírně překračuje. V integrovaném režimu lze CPU procesů odvozovat z existující atribuce a neduplikovat celý procesový sběr; tuto integraci a dlouhodobý rozpočet je potřeba teprve změřit.

## Testy a zbývající práce

Automatické nativní testy pokrývají výpočet CPU, nulový pohyb čítače, přetečení 32bitových čítačů, převod Mach času proti getrusage, sdílení jádra 80/20, oddělení přerušení, nepřiřazený čas, různé identity procesu a přeplnění tabulky. Kontrola reálných dat ověřila součty všech jader i desetisekundovou agregaci. Lokální klikací návrh byl otestován se zablokovanými síťovými požadavky včetně přepínání obou pohledů a detailu jádra.

Pro produkční verzi zbývá podepsaná pomocná služba s řízeným životním cyklem, integrace grafického UI, 24hodinový provoz, testy exec a opakovaného použití PID a měření při hraní. Privátní rozhraní libktrace je zatím povolené jen pro ověřený Darwin 27.2.0. Stabilita na jiné verzi macOS ani distribuční oprávnění tímto ověřením nejsou potvrzené.

Sběrač dočasně využívá globální kernelovou profilovací relaci, takže musí spolupracovat s dalšími profilery a umět měření uvolnit. Po skončení testů bylo ověřeno obnovení běžného pozadí tailspind. Nebyla instalována trvalá root služba ani změněna ochrana SIP.

## Opravený přístup k návrhu

[Lokální klikací návrh](../Design/index.html) je samostatný soubor s vloženými závislostmi. Nevyžaduje Page, přihlášení ani síť. Původní čtyři přiložené reference jsou zachované v `Design/References`. Návrh stále obsahuje modelová data; skutečná naměřená data jsou v této zprávě a souborech JSON.

## Zdroje implementačního ověření

- [Apple XNU plánovač](https://github.com/apple-oss-distributions/xnu/blob/main/osfmk/kern/sched_prim.c) — význam událostí přepnutí vláken.
- [Apple XNU procesové statistiky](https://github.com/apple-oss-distributions/xnu/blob/main/osfmk/kern/bsd_kern.c) — časové jednotky čítačů a informace o vláknech.
- [Apple testy ktrace](https://github.com/apple-oss-distributions/xnu/blob/main/tests/ktrace/kdebug_tests.c) — použití událostních callbacků.
- Místní manuál ktrace a přímé měření na referenčním Macu.

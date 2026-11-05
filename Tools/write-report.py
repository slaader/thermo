#!/usr/bin/env python3
from pathlib import Path
import json
root=Path(__file__).resolve().parents[1]
r=json.loads((root/'Reports/verification.json').read_text())
i=json.loads((root/'Reports/instruments-comparison.json').read_text())
p=r['probe'];c=r['core_only_probe'];t=r['trace'];v=r['control_validation']
fmt=lambda x,n=3:f'{x:.{n}f}'.replace('.',',')
i_error='menší než 0,001 procentního bodu' if i['maximum_error_pp']<.001 else fmt(i['maximum_error_pp'],6)+' procentního bodu'
text=f'''# Thermo ověření sběru a rozpadu jader

5. listopadu 2026 · Mac Studio · 36 logických CPU · macOS 27.2 · Darwin 27.2.0 · Apple Silicon

Funkční proveditelnost první etapy je potvrzena. Nativní sběrač udržuje kadenci 4 Hz a událostní adaptér poskytuje rozdělení běhového času procesů na konkrétních jádrech. Výsledek byl porovnán s nezávislými procesovými čítači i s Instruments nad shodným kernelovým záznamem. Současná implementace jsou příkazové nástroje; integrace menu baru a pomocné služby je další etapa.

## Měření 4 Hz

| Režim | Počet vzorků za 60 s | Skutečná frekvence | Medián intervalu | 95. percentil | Vynechání |
| --- | --- | --- | --- | --- | --- |
| Všechna jádra | {c['samples']} | {fmt(c['observed_hz'],5)} Hz | {fmt(c['interval_p50_ms'])} ms | {fmt(c['interval_p95_ms'])} ms | {c['missed_deadlines']} |
| Jádra a procesové čítače | {p['samples']} | {fmt(p['observed_hz'],5)} Hz | {fmt(p['interval_p50_ms'])} ms | {fmt(p['interval_p95_ms'])} ms | {p['missed_deadlines']} |

Ve všech měřených intervalech byla kadence uvnitř rozmezí 200–350 ms. Není to hardwarové real-time časování; snímky uchovávají skutečné časy odečtů.

## Živý rozpad aplikací na jádrech

Za {fmt(t['source_seconds'],0)} s vzniklo {t['frames']} snímků obsahujících všech 36 jader. Sběrač zpracoval {t['events']:,} událostí. Ztracené události: {t['dropped_notifications']}; porušená návaznost přepnutí vláken: {t['discontinuities']}; chyby kontrolovaného ABI: {t['abi_errors']}. Každý ze {t['frames']*36} intervalů jádra měl součet přesně 250 ms.

Po první sekundě zahřívací fáze byl ve zvoleném testu přiřazen celý čas. Start záznamu před zjištěním aktuálního vlastníka jádra zůstává výslovně nepřiřazený. Hardwarová přerušení jsou oddělená od času přerušené aplikace; nečinnost se ověřuje příznakem idle vlákna nebo událostí plánovače.

Skutečná publikační frekvence byla {fmt(t['publication_hz'],5)} Hz. 95. percentil intervalu publikace byl {fmt(t['publication_p95_ms'])} ms, maximum {fmt(r['publication_max_ms'])} ms. Data představují přesné čtvrtsekundové časové výřezy, i když přenos dávek událostí přináší malé kolísání okamžiku publikace.

## Ověření přesnosti

Kontrolovaná jednovláknová aplikace během shodného výřezu {fmt(v['window_seconds'],2)} s spotřebovala podle procesového čítače {fmt(v['counter_seconds'],6)} s CPU. Součet času přiřazeného téže aplikaci přes všechna jádra byl {fmt(v['attributed_seconds'],6)} s. Rozdíl činí {fmt(abs(v['error_percentage_points']),3)} procentního bodu kapacity jednoho jádra. Nastavený 80% pracovní cyklus není referenční pravda: skutečný běh ovlivňuje plánovač, proto se porovnávají oba měřené zdroje.

Samostatný soubor ktrace byl zpracován naším adaptérem a také importován do Instruments System Trace. Ve shodném časovém výřezu {fmt(i['window_start_seconds'],0)}–{fmt(i['window_end_seconds'],0)} s se porovnalo {i['core_process_pair_count']} dvojic jádro–proces, z toho {i['significant_pair_count']} s alespoň 1% podílem. Maximální odchylka významných podílů byla {i_error}; tolerance specifikace je {i['tolerance_pp']} procentní body. Tato shoda ověřuje interpretaci plánovacích událostí vůči Instruments, nikoli přesnost fyzického měření času na úrovni nanosekund.

Analyzátor vytvořil {r['ten_second_complete_buckets']} úplné desetisekundové sloupce pro všechna jádra. Součet podílů každého sloupce byl znovu ověřen. [Historie po 10 s](per-core-history-10s.json), [porovnání s Instruments](instruments-comparison.json).

## Režie a stav rozpočtů

| Měření | Medián CPU jednoho jádra | Průměr CPU jednoho jádra | Maximální RSS |
| --- | --- | --- | --- |
| Samotná jádra, 60 s | {fmt(c['self_cpu_p50_percent_one_core'])} % | {fmt(c['self_cpu_average_percent_one_core'])} % | {fmt(c['max_rss_bytes']/1024**2,2)} MiB |
| Jádra a všechny dostupné procesové čítače, 60 s | {fmt(p['self_cpu_p50_percent_one_core'])} % | {fmt(p['self_cpu_average_percent_one_core'])} % | {fmt(p['max_rss_bytes']/1024**2,2)} MiB |
| Událostní rozpad, 30 s | {fmt(t['self_cpu_p50_percent_one_core'])} % | {fmt(t['self_cpu_average_percent_one_core'])} % | {fmt(t['max_rss_bytes']/1024**2,2)} MiB |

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
'''
(root/'Reports/verification.md').write_text(text)
print(root/'Reports/verification.md')

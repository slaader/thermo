#!/usr/bin/env python3
from pathlib import Path
import json,hashlib,datetime,re
r=Path(__file__).resolve().parents[1]
def load(name):return json.loads((r/'Reports'/name).read_text())
def cpu(name):
 x=load(name);a=x['processes'].get('Thermo',{}).get('average_cpu_percent_one_core',0);h=x['processes'].get('thermo-trace',{}).get('average_cpu_percent_one_core',0)
 return a,h,x
cases=[('První build · panel otevřený','performance-build1-open.json'),('Po prvním review · panel otevřený','performance-round1-open.json'),('Build 3 · panel otevřený','performance-final-open.json'),('Build 3 · menu bar','performance-final-menu.json'),('Build 3 · CPU zátěž','performance-final-cpu-load.json'),('Build 3 · GPU zátěž','performance-final-gpu-load.json')]
rows=[]
for title,file in cases:
 if not (r/'Reports'/file).exists():continue
 a,h,x=cpu(file);rows.append(f'| {title} | {x["wall_seconds"]:.0f} s | {a:.2f} % | {h:.2f} % | {a+h:.2f} % | {(a+h)/36:.3f} % |')
last=load('performance-final-menu.json')['app_diagnostics'];inst=load('instruments-current.json');wire=load('wire-validation.json');life=load('lifecycle-final.json');crash=load('crash-cleanup-final.json')
sha=hashlib.sha256(Path('/Applications/Thermo.app/Contents/MacOS/Thermo').read_bytes()).hexdigest()
foot=[]
for mode in ['background','open']:
 p=r/'Reports'/f'footprint-final-{mode}.txt'
 if p.exists():
  found=re.findall(r'Thermo \[\d+\].*?^    phys_footprint:\s+(\d+) B',p.read_text(),re.M|re.S)
  if found:foot.append(f'- Aplikace, {"menu bar před prvním otevřením panelu" if mode=="background" else "otevřený panel"}: {int(found[0])/1048576:.1f} MiB fyzického footprintu.')
text=f'''# Thermo 0.1.0 (3) — ověření prvního funkčního buildu

Ověřeno na uživatelově Mac Studiu, Apple M5 Ultra, 36 CPU jader, 256 GiB, macOS 27.2 / Darwin 27.2.0. Aplikace je nainstalovaná v `/Applications/Thermo.app`; bundle v projektu obsahuje stejný spustitelný soubor. Architektura arm64, lokální ad hoc podpis, `codesign --verify --deep --strict` prošel. Není to distribuční notarizovaná verze.

SHA-256 GUI: `{sha}`.

## Hotové chování

Tři nativní menu skupiny, společný sběr 4 Hz, živý panel, teploty a OS thermal state, CPU souhrn i všechna jádra, GPU údaj ovladače, RAM/SSD/ventilátory, historie po 10 s a přibližně 5 minut v paměti. Kliknutí na jádro otevře skutečný časový rozpad procesů včetně nečinnosti, systému, přerušení a nepřiřazeného času. Detail procesu vysvětluje naměřený CPU čas a zachovává rozlišení mezi faktem a možnou souvislostí s teplotou.

Ovládání přehledu, připnutí/odepnutí, procesu, živého/historického výběru, přepnutí atribuce a zavření/nového otevření bylo ověřeno přes nativní UI. Kontrola samotného renderu vytvořila tmavé i světlé snímky. Snímky jsou v [Screenshots-final](Screenshots-final/overview.png); příklady obsahují i vlastní zátěžové procesy.

## Dvě review

Skutečný `claude-opus-5-5` provedl dvě samostatná read-only review zaměřená na performance. Opravy se po každém kole sestavily a nainstalovaly. [První review](Reviews/claude-opus-5.5-round1.md), [druhé review](Reviews/claude-opus-5.5-round2.md), [přehled zapracování](Reviews/changes.md). JSON soubory potvrzují použitý model a úspěšné dokončení. Claude neprováděl instalaci ani změny oprávnění.

Největší změny jsou binární transport, menší množství kopírovaného stavu, omezená historie, levnější event hot path, znovupoužití grafiky a textových stylů, správný EOF, restart se zpožděním, společná časová mřížka a oprava pozdních rámců. Zůstalo čtení všech zařazených čidel 4× za sekundu.

## Přesnost a zátěž

- Základní CLI měření: 240 vzorků za 60 s. Finální aplikace po alespoň třech minutách běhu v menu baru: p95 intervalu {last['cadence_p95_ms']:.3f} ms, maximum {last.get('cadence_max_ms',0):.3f} ms, evidované vynechané odečty {last['missed']}, chyby rozpadu {last['trace_errors']}.
- Součet každého jádra v rámci je přesně 250 ms. Aktuální kontrola součtů v 10s intervalech: největší rozdíl {last['attribution_sum_max_error_ns']:.0f} ns. Neznámý čas není nečinnost.
- Replay {wire['frames']} rámců: binární a JSON výstup mají přesně stejné časy každého `(jádro, PID, instance procesu, kategorie)`. Přenos je {wire['binary_bytes']:,} oproti {wire['json_bytes']:,} B.
- Nezávislé zpracování stejného záznamu Instruments: {inst['core_process_pair_count']} párů jádro/PID, z toho {inst['significant_pair_count']} s podílem alespoň 1 %. Největší odchylka {inst['maximum_error_pp']:.9f} procentního bodu. Jde o ověření interpretace stejného záznamu, ne fyzikální přesnost nanosekund.
- 36 vlastních CPU workerů po 35 s: naměřeno 99,9 % celkového CPU a 100 % na jádrech, bez přidané chyby rozpadu nebo vynechání.
- Samostatná Metal zátěž po 35 s: zaznamenáno 79 % GPU při nízkém CPU, bez přidané chyby/vynechání. Údaj GPU byl skutečně ověřen zátěží.
- Jednovláknový proces po 35 s: nalezen jako přibližně jedno jádro při nízkém celkovém CPU. Vlákno migrovalo, takže nemusí existovat jedno konkrétní jádro trvale na 100 %.

Testy vlastního C účetnictví ověřují jednotky Mach času vůči `getrusage`, přetečení čítačů, nerozlišitelný nulový posun, 80/20, IRQ, neznámý čas, identitu a overflow. Skutečný Swift parser se testuje na 80/20 i chybné délky, typy, indexy, verzi, flags a součty. Další testy pokrývají pozdní rámec po kompakci, backoff po krátkých relacích a evidenci výpadků delších než 1 s.

## Režie

Procenta v prostředních sloupcích znamenají **jedno CPU jádro = 100 %**. Poslední sloupec přepočítává součet aplikace a helperu na celou 36jádrovou kapacitu. Jsou to CPU-time delty, nikoli screenshot okamžitého procenta. RSS je uložen v jednotlivých JSON záznamech.

| Scénář | Délka | GUI | Helper | Celkem jednoho jádra | Celého 36jádrového CPU |
|---|---:|---:|---:|---:|---:|
'''+ '\n'.join(rows)+f'''

Podmínky desktopu se mezi běhy měnily. Čísla ukazují měřený rozsah, ne izolované kauzální zrychlení každé opravy. Sudo relay měl při ověření zanedbatelný CPU čas; další systémová režie, například WindowServer a kernel tracing účtovaný jiným procesům, není v tomto součtu úplně zahrnutá. Zátěžové testy byly krátké; dvouhodinové a 24hodinové měření zbývá.

Poslední diagnostika SMC: {last['smc_thread_cpu_ms']:.3f} ms CPU na odečet proti {last['sensor_ms']:.3f} ms celkového čekání. Samotné I/O tedy není správné vykazovat jako stejnou CPU spotřebu. Čítač kadence nově zaznamenává i prodlevy delší než 1 s, přestože takový CPU delta vzorek vyřadí.

## Paměť

'''+ '\n'.join(foot)+'''

`footprint` zahrnuje i grafické alokace mimo mapovaný adresní prostor. Při analýze otevřeného panelu tvořilo přibližně 339 MiB zhruba 402MiB footprintu právě unmapped graphics; tuto paměť nesmíme skrývat uváděním samotného RSS. Helper se v měřeních držel přibližně v desítkách MiB. Původní cíl 80 MiB a 2/4 % jednoho jádra není ve všech režimech splněn. Zvlášť otevřený panel má větší paměťový footprint. Dlouhodobé chování grafických cache zůstává k ověření.

## Životní cyklus a oprávnění

'''+f'''Finální testovací binárka zvládla 50 rychlých přepnutí požadovaného stavu, simulované zastavení/obnovení sběrače a obnovení časově omezené relace; výsledná generace {life['trace_generation']}, chyby ledgeru {life['trace_errors']}. Kratší limit 8 s prošel stejnou cestou jako produkční 3600 s. Skutečné uspání systému ani celé hodinové čekání tento test nenahrazuje.

Násilné ukončení finální GUI binárky uvolnilo i všechny zachycené potomky za {crash['seconds']:.3f} s. Následné spuštění nového sběrače uspělo. Tracer jiné aplikace se nenásilně neresetuje. Bylo ověřeno existující NOPASSWD pravidlo pro tento Mac; aplikace žádné pravidlo nevytvořila a neinstaluje trvalou službu.

## Meze první verze

Rozpad používá privátní ktrace a je omezený na ověřený Darwin. Pro širší distribuci zbývá standardní podepsaný helper, ověření dalších systémů, exec/PID churn a delší zátěžové/spánkové testy. Historie je v paměti. Samostatné karty jako oddělené widgety, per-thread detail a SQLite ještě nejsou implementované. Výpis je po procesech; všechny pomocné procesy nejsou automaticky seskupené do jednoho názvu aplikace. Historický výběr platí pro detail jádra, horní přehled zůstává živý.
'''
(r/'Reports/build-verification.md').write_text(text)
print('Wrote Reports/build-verification.md')

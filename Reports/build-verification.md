# Thermo 0.1.0 (3) — ověření prvního funkčního buildu

Ověřeno na uživatelově Mac Studiu, Apple M5 Ultra, 36 CPU jader, 256 GiB, macOS 27.2 / Darwin 27.2.0. Aplikace je nainstalovaná v `/Applications/Thermo.app`; bundle v projektu obsahuje stejný spustitelný soubor. Architektura arm64, lokální ad hoc podpis, `codesign --verify --deep --strict` prošel. Není to distribuční notarizovaná verze.

SHA-256 GUI: `bd82230027cceb585b3cadea9506ed982e2c186ce4f4211381aae5a4b1897e12`.

## Hotové chování

Tři nativní menu skupiny, společný sběr 4 Hz, živý panel, teploty a OS thermal state, CPU souhrn i všechna jádra, GPU údaj ovladače, RAM/SSD/ventilátory, historie po 10 s a přibližně 5 minut v paměti. Kliknutí na jádro otevře skutečný časový rozpad procesů včetně nečinnosti, systému, přerušení a nepřiřazeného času. Detail procesu vysvětluje naměřený CPU čas a zachovává rozlišení mezi faktem a možnou souvislostí s teplotou.

Ovládání přehledu, připnutí/odepnutí, procesu, živého/historického výběru, přepnutí atribuce a zavření/nového otevření bylo ověřeno přes nativní UI. Kontrola samotného renderu vytvořila tmavé i světlé snímky. Snímky jsou v [Screenshots-final](Screenshots-final/overview.png); příklady obsahují i vlastní zátěžové procesy.

## Dvě review

Skutečný `claude-opus-5-5` provedl dvě samostatná read-only review zaměřená na performance. Opravy se po každém kole sestavily a nainstalovaly. [První review](Reviews/claude-opus-5.5-round1.md), [druhé review](Reviews/claude-opus-5.5-round2.md), [přehled zapracování](Reviews/changes.md). JSON soubory potvrzují použitý model a úspěšné dokončení. Claude neprováděl instalaci ani změny oprávnění.

Největší změny jsou binární transport, menší množství kopírovaného stavu, omezená historie, levnější event hot path, znovupoužití grafiky a textových stylů, správný EOF, restart se zpožděním, společná časová mřížka a oprava pozdních rámců. Zůstalo čtení všech zařazených čidel 4× za sekundu.

## Přesnost a zátěž

- Základní CLI měření: 240 vzorků za 60 s. Finální aplikace po alespoň třech minutách běhu v menu baru: p95 intervalu 250.069 ms, maximum 251.320 ms, evidované vynechané odečty 0, chyby rozpadu 0.
- Součet každého jádra v rámci je přesně 250 ms. Aktuální kontrola součtů v 10s intervalech: největší rozdíl 0 ns. Neznámý čas není nečinnost.
- Replay 40 rámců: binární a JSON výstup mají přesně stejné časy každého `(jádro, PID, instance procesu, kategorie)`. Přenos je 333,452 oproti 948,420 B.
- Nezávislé zpracování stejného záznamu Instruments: 1422 párů jádro/PID, z toho 22 s podílem alespoň 1 %. Největší odchylka 0.000000163 procentního bodu. Jde o ověření interpretace stejného záznamu, ne fyzikální přesnost nanosekund.
- 36 vlastních CPU workerů po 35 s: naměřeno 99,9 % celkového CPU a 100 % na jádrech, bez přidané chyby rozpadu nebo vynechání.
- Samostatná Metal zátěž po 35 s: zaznamenáno 79 % GPU při nízkém CPU, bez přidané chyby/vynechání. Údaj GPU byl skutečně ověřen zátěží.
- Jednovláknový proces po 35 s: nalezen jako přibližně jedno jádro při nízkém celkovém CPU. Vlákno migrovalo, takže nemusí existovat jedno konkrétní jádro trvale na 100 %.

Testy vlastního C účetnictví ověřují jednotky Mach času vůči `getrusage`, přetečení čítačů, nerozlišitelný nulový posun, 80/20, IRQ, neznámý čas, identitu a overflow. Skutečný Swift parser se testuje na 80/20 i chybné délky, typy, indexy, verzi, flags a součty. Další testy pokrývají pozdní rámec po kompakci, backoff po krátkých relacích a evidenci výpadků delších než 1 s.

## Režie

Procenta v prostředních sloupcích znamenají **jedno CPU jádro = 100 %**. Poslední sloupec přepočítává součet aplikace a helperu na celou 36jádrovou kapacitu. Jsou to CPU-time delty, nikoli screenshot okamžitého procenta. RSS je uložen v jednotlivých JSON záznamech.

| Scénář | Délka | GUI | Helper | Celkem jednoho jádra | Celého 36jádrového CPU |
|---|---:|---:|---:|---:|---:|
| První build · panel otevřený | 30 s | 16.84 % | 15.44 % | 32.28 % | 0.897 % |
| Po prvním review · panel otevřený | 60 s | 10.12 % | 6.98 % | 17.10 % | 0.475 % |
| Build 3 · panel otevřený | 60 s | 7.28 % | 6.76 % | 14.04 % | 0.390 % |
| Build 3 · menu bar | 60 s | 6.11 % | 9.94 % | 16.05 % | 0.446 % |
| Build 3 · CPU zátěž | 38 s | 4.44 % | 5.96 % | 10.40 % | 0.289 % |
| Build 3 · GPU zátěž | 38 s | 4.70 % | 4.81 % | 9.51 % | 0.264 % |

Podmínky desktopu se mezi běhy měnily. Čísla ukazují měřený rozsah, ne izolované kauzální zrychlení každé opravy. Sudo relay měl při ověření zanedbatelný CPU čas; další systémová režie, například WindowServer a kernel tracing účtovaný jiným procesům, není v tomto součtu úplně zahrnutá. Zátěžové testy byly krátké; dvouhodinové a 24hodinové měření zbývá.

Poslední diagnostika SMC: 7.168 ms CPU na odečet proti 68.517 ms celkového čekání. Samotné I/O tedy není správné vykazovat jako stejnou CPU spotřebu. Čítač kadence nově zaznamenává i prodlevy delší než 1 s, přestože takový CPU delta vzorek vyřadí.

## Paměť

- Aplikace, menu bar před prvním otevřením panelu: 30.9 MiB fyzického footprintu.
- Aplikace, otevřený panel: 417.3 MiB fyzického footprintu.

`footprint` zahrnuje i grafické alokace mimo mapovaný adresní prostor. Při analýze otevřeného panelu tvořilo přibližně 339 MiB zhruba 402MiB footprintu právě unmapped graphics; tuto paměť nesmíme skrývat uváděním samotného RSS. Helper se v měřeních držel přibližně v desítkách MiB. Původní cíl 80 MiB a 2/4 % jednoho jádra není ve všech režimech splněn. Zvlášť otevřený panel má větší paměťový footprint. Dlouhodobé chování grafických cache zůstává k ověření.

## Životní cyklus a oprávnění

Finální testovací binárka zvládla 50 rychlých přepnutí požadovaného stavu, simulované zastavení/obnovení sběrače a obnovení časově omezené relace; výsledná generace 8, chyby ledgeru 0. Kratší limit 8 s prošel stejnou cestou jako produkční 3600 s. Skutečné uspání systému ani celé hodinové čekání tento test nenahrazuje.

Násilné ukončení finální GUI binárky uvolnilo i všechny zachycené potomky za 0.312 s. Následné spuštění nového sběrače uspělo. Tracer jiné aplikace se nenásilně neresetuje. Bylo ověřeno existující NOPASSWD pravidlo pro tento Mac; aplikace žádné pravidlo nevytvořila a neinstaluje trvalou službu.

## Meze první verze

Rozpad používá privátní ktrace a je omezený na ověřený Darwin. Pro širší distribuci zbývá standardní podepsaný helper, ověření dalších systémů, exec/PID churn a delší zátěžové/spánkové testy. Historie je v paměti. Samostatné karty jako oddělené widgety, per-thread detail a SQLite ještě nejsou implementované. Výpis je po procesech; všechny pomocné procesy nejsou automaticky seskupené do jednoho názvu aplikace. Historický výběr platí pro detail jádra, horní přehled zůstává živý.

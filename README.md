# Thermo 0.1.0 · build 3

První funkční nativní aplikace pro monitoring Mac Studia. Je nainstalovaná v `/Applications/Thermo.app`. Obsahuje menu bar, živý panel, teploty, CPU po jádrech, GPU, historii a experimentální rozpad času jádra podle procesů.

- [Výsledky buildu, testů a performance](Reports/build-verification.md)
- [Review Claude Opus 5.5 — první kolo](Reports/Reviews/claude-opus-5.5-round1.md)
- [Review Claude Opus 5.5 — druhé kolo](Reports/Reviews/claude-opus-5.5-round2.md)
- [Specifikace](Docs/SPEC.md)
- [Původní offline klikací návrh](Design/index.html)

## Používání

Po spuštění jsou v menu baru tři skupiny: pět teplotních sloupců a aktuální teplota, dvě nezávislé poloviny CPU/GPU kruhu a kompaktní graf všech CPU jader. Jeden sloupec posledního grafu znamená jedno jádro. Kliknutí otevře nebo skryje přehled.

V panelu klikni na jádro pro jeho historii a rozdělení času. Kliknutí na historický sloupec vybere desetisekundový interval pro detail jádra. Horní živé karty zůstávají aktuální. Tlačítko **Živě** vrací detail do současnosti. Řádek procesu otevře vysvětlení zátěže; z detailu se vrací kliknutím do jeho karty. **Připnout** drží panel nad ostatními okny. **Zavřít** zavře panel a měření pokračuje v menu baru. **Ukončit** ukončí i pomocný sběrač.

Teplota, CPU čítače, GPU a dostupná vedlejší čidla se čtou 4× za sekundu. Historie má sloupce po 10 sekundách a uchovává přibližně posledních 5 minut v paměti. Časové podíly jsou vztažené k celé kapacitě jádra, včetně nečinnosti, systému, přerušení a nepřiřazeného času. U procesu 100 % znamená ekvivalent jednoho plně použitého jádra; vlákno přitom může migrovat mezi jádry.

Teplotní škála 40–100 °C je zobrazovací rozsah. Nižší hodnoty se číselně zobrazí a graf označí oříznutí. Tepelný stav pochází z macOS. Teplotní skupiny Tp/Tg/Tm jsou empirické mapování SMC na ověřeném stroji, nikoli veřejný příslib Apple pro všechny Macy. GPU procento je údaj ovladače `Device Utilization %`; neříká, který proces GPU používá. Vysvětlení tepla neslibuje měření wattů nebo procenta tepla konkrétní aplikace.

## Oprávnění a rozsah

Základní měření nepotřebuje root. Podrobný rozpad používá dočasný `thermo-trace` spuštěný přes existující oprávnění `sudo -n`. Na tomto Macu bylo ověřeno existující pravidlo NOPASSWD. Aplikace nic nepřidává do sudoers, nevytváří službu, nemění SIP, ventilátory ani nastavení napájení. Zavření řídicí roury při konci nebo pádu aplikace ukončí pomocný proces. Relace se po hodině obnovuje; chyby mají omezený restart se zpožděním. Jiný foreground profiler může ktrace obsadit a aplikace ho neresetuje.

Experimentální rozhraní ktrace je ověřené a omezené na Darwin 27.2.0. Na jiném systému zůstane základní měření a rozpad se odmítne. Bez dostupného oprávnění panel vypíše nedostupnost a používá procesové čítače bez vymyšlené vazby na jádra. Před distribucí dalším uživatelům je potřeba dokončit standardní podepsaný privilegovaný helper a ověřit další systémy.

Tento první build ještě nemá SQLite, oddělené widgety pro jednotlivé karty, detail nejvytíženějších vláken, automatické spouštění při přihlášení ani seskupování všech helperů do názvu nadřazené aplikace. Historie po restartu zmizí. Uzavřené intervaly drží 12 nejvýznamnějších aplikací na jádro; drobné položky se zachováním součtu seskupí jako Ostatní. Dlouhodobé testy 2–24 hodin a skutečné uspání/probuzení stroje zatím nebyly provedeny. Původní rozpočet režie a 80 MiB paměti není v této verzi plně splněný; naměřené hodnoty jsou v protokolu.

## Build a testy

Vyžaduje Apple Silicon a Xcode Command Line Tools. Sestavení je release (`-O`), lokálně podepsané ad hoc.

```sh
Tools/build-app.sh
python3 Tools/test-native.py
python3 Tools/test-wire.py
```

Výsledná aplikace je `Build/Thermo.app`. Bundle obsahuje GUI a samostatný helper. Pro instalaci ukonči běžící Thermo a zkopíruj bundle do Applications.

CLI nástroje zůstávají dostupné pro reprodukci:

```sh
.build/release/thermo-probe --seconds 60 --no-processes
sudo .build/release/thermo-trace --seconds 30
```

`--binary --aligned-boundaries --control-stdin` je interní varianta GUI transportu. `Tools/compare-wire.py` porovnává binární a JSON replay stejného záznamu; `Tools/compare-instruments.py` porovnává stejné CPU/PID intervaly s exportem Instruments.

`Tools/measure-app.py` čte CPU-time a RSS procesů. Pro fyzickou paměť použij `footprint`, protože RSS neobsahuje všechny grafické alokace. Diagnostika se zapisuje po 30 sekundách lokálně do `~/Library/Application Support/Thermo/Diagnostics/state.json`. Uvádí kadenci, platnost, součty a CPU čas jednotlivých fází. Čas dekódování zahrnuje ingest; jejich hodnoty se nesčítají.

`--background`, `--smoke-test`, `--lifecycle-test`, `THERMO_SMOKE_DIR` a `THERMO_TRACE_SECONDS` slouží místnímu ověřování. Poslední proměnná dovoluje testovat stejnou logiku hodinového obnovení na kratším intervalu; produkční výchozí hodnota je 3600 s. Lifecycle test simuluje zastavení/obnovení sběrače a nemění systémový spánek.

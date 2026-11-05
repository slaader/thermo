# Thermo 0.2.0 · build 12

Nativní monitor Mac Studia, nainstalovaný v `/Applications/Thermo.app`. Čte teploty, CPU a GPU **4× za sekundu** a nabízí experimentální přesný rozpad času jednotlivých CPU jader podle procesů.

- [Výsledky a omezení verze 0.2](Reports/v0.2/verification.md)
- [Závěrečné review Claude Opus 5.5](Reports/v0.2/claude-review-final.md)
- [Specifikace](Docs/SPEC.md)
- [Původní offline klikací návrh](Design/index.html) — starší návrh, aktuální UI je v aplikaci.

## Používání

Menu bar obsahuje teplotní historii (5 sloupců, každý 10 sekund), kruh se dvěma nezávislými polovinami CPU/GPU a graf všech CPU jader (jeden sloupec = jedno jádro). Kliknutím otevřeš nebo zavřeš přehled. Ikony mají správnou velikost na 1× i 2× displeji.

CPU jsou seskupená podle skutečné topologie. Na tomto M5 Ultra je **12 Super a 24 Performance jader**, samostatně GPU s **80 jádry celkem**. Názvy pocházejí z macOS; aplikace si typ neodvozuje z pořadí jader. GPU zobrazuje souhrnnou zátěž ovladače, nikoli vymyšlené vytížení jednotlivých GPU jader nebo aplikací.

Přepínač **1 / 10 / 30 s** určuje klouzavé okno pro obsazený čas CPU a procesy. Tabulku **Procesy** lze řadit kliknutím na Proces, Živě, rolling hodnotu a PID; další kliknutí obrátí pořadí. Hodnoty se obnovují 4 Hz, pořadí každých 5 sekund. Při pohybu myši nad tabulkou se pořadí podrží, stejně jako pomocí **Podržet řazení**. Graf u procesu ukazuje posledních 60 sekund v samostatné škále. Číslo **1,00** znamená jedno plně využité jádro; na 36jádrovém stroji je to přibližně 2,78 % celku.

Kliknutí na proces zvýrazní jeho čas stejnou barvou na všech CPU jádrech a v menu baru. `thermo-trace` má žlutou. **Všechny procesy** výběr zruší. Proces může během intervalu migrovat mezi jádry: barvy ukazují naměřený čas, ne trvalé přiřazení aplikace k jádru.

Klikni na jádro pro rolling rozpad včetně nečinnosti, systému, přerušení a nepřiřazeného času. Historie CPU dole má sloupce po 10 sekundách, přibližně 5 minut. Kliknutí na sloupec vybere přesný uzavřený interval; **Živě** vrátí rolling detail. V uzavřené historii se zachovává 12 nejvýznamnějších aplikací na jádro, zbytek je Ostatní se zachováním celkového součtu.

**Připnout** drží hlavní panel nad okny i po přepnutí do jiné aplikace. Nabídka **Widgety na plochu** otevře samostatné CPU, GPU, teplotní a procesové widgety. Přesouvají se za volnou plochu záhlaví, ukládají polohu a mají vlastní připnutí a zavření. Standardně leží nad plochou; připnuté jsou nad běžnými okny. Nabídka aplikace umí obnovit pozice oken. Jsou to živé panely Thermo, které vyžadují běžící aplikaci, aby mohly zachovat 4 Hz.

## Přesnost a oprávnění

Veškeré měření pokračuje 4 Hz i se zavřenými panely; zastaví se pouze nepotřebné kreslení. CPU čítače, teploty a GPU se čtou přes systémová rozhraní, čidla SMC na oddělené sériové frontě. Jeden sdílený sběrač obsluhuje všechna okna. Rolling historie používá celočíselné nanosekundy a omezený zásobník 120 čtvrtsekundových rámců. Neúplný interval je označený: časové pokrytí a úspěšné přiřazení času jsou dvě odlišné metriky. Znak ≥ znamená známé minimum; chybějící data se nevydávají za nečinnost.

Základní měření nepotřebuje root. Přesný rozpad používá dočasný `thermo-trace` přes existující `sudo -n`. Thermo nepřidává pravidla do sudoers, nevytváří službu, nemění SIP, ventilátory ani napájení. Pomocný proces skončí při zavření řídicí roury, včetně pádu GUI. Relace se běžně po hodině obnovuje. Cizí obsazený ktrace se neresetuje.

Experimentální soukromé rozhraní ktrace je ověřené a omezené na **Darwin 27.2.0**. Na jiném systému zůstane základní měření, rozpad se odmítne. Bez oprávnění používá panel procesové čítače bez nepravdivé vazby na jádra. Před distribucí je potřeba standardní podepsaný privilegovaný helper a ověření dalších systémů. Lokální build má podpis ad hoc.

Škála 40–100 °C je zobrazovací rozsah; tepelné hodnocení pochází z macOS. Skupiny čidel jsou empiricky ověřené na tomto stroji. Zátěž procesu vysvětluje možný zdroj tepla, ale neměří jeho watty ani procento produkovaného tepla. GPU procento znamená `Device Utilization %` z ovladače.

Historie je pouze v paměti. Nejde o automatické spouštění při přihlášení, slučování helperů do nadřazené aplikace ani měření jednotlivých GPU jader. Dlouhodobý provoz 24 hodin a skutečné systémové uspání nebyly součástí tohoto ověření.

## Build a testy

Vyžaduje Apple Silicon a Xcode Command Line Tools. Výchozí release build používá lokální podpis ad hoc.

```sh
Tools/build-app.sh
python3 Tools/test-native.py
python3 Tools/test-wire.py
python3 Tools/test-rolling.py
```

Výsledek je `Build/Thermo.app`. Diagnostika se každých 30 sekund zapisuje lokálně do `~/Library/Application Support/Thermo/Diagnostics/state.json`. `Tools/measure-app.py` měří CPU-time a RSS; pro skutečnou paměť používej `footprint`, který zahrnuje také grafické prostředky. Procenta CPU v reportech mají 100 % = jedno jádro.

Interní přepínače `--background`, `--no-widgets`, `--smoke-test`, `--lifecycle-test`, `THERMO_SMOKE_DIR` a `THERMO_TRACE_SECONDS` slouží ověřování. Poslední proměnná zkracuje test běžné hodinové obnovy; výchozí hodnota je 3600 sekund. Lifecycle test simuluje zastavení a probuzení sběrače, nikoli spánek celého Macu.

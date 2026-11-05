# Thermo 0.4.0 · build 58

Nativní monitor pro Mac Studio a Mac mini. CPU, teploty a dostupné GPU čítače sbírá **4× za sekundu**; přesný obsazený čas CPU jader přiřazuje procesům z událostí plánovače.

- [Oprava volby metriky, build 58](Reports/widget-metrics-build58/verification.md)
- [Čtyři návrhy dalších widgetů](Docs/WIDGET-VARIANTS-DRAFT.md)
- [Ověření a známá omezení](Reports/v0.4/verification.md)
- [Review Claude Opus 5.5](Reports/v0.4/opus-review2.md)
- [Specifikace](Docs/SPEC.md)

## Ovládání

V horní liště vybereš Mac, přidáš hostitele nebo přepneš CZ/EN. U vzdáleného Macu je červené **Odebrat {host}** s potvrzením. Odebrání odvolá přístup tohoto připojení, pokud je Mac dostupný; jeho sběrač zůstává spuštěný. Lokální Mac odebrat nelze.

**Přidat hostitele** přijímá hostname nebo SSH alias, krátké uživatelské jméno a přihlašovací heslo cílového Macu. Musí být zapnutý macOS Vzdálený přístup a účet musí být přihlášený v grafické relaci. Použij účet správce; Thermo instaluje systémový sběrač vidící procesy všech uživatelů. S existujícím SSH klíčem a již povolenou instalací přes sudo může být heslo prázdné. Heslo se použije při nastavení a neukládá se. Neznámý SSH klíč vyžaduje ověření otisku; změněný klíč se odmítne. Vlastní ProxyJump/HostKeyAlias může vyžadovat předchozí ověření přes běžné SSH.

Menu bar obsahuje pět teplotních sloupců po 10 sekundách, CPU/GPU kruh a kompaktní graf všech CPU jader. CPU se seskupují podle skutečné topologie: Studio má 12 Super a 24 Performance jader, mini 10 Performance a 4 Efficiency. GPU je oddělené, včetně celkové zátěže, rolling hodnoty, historie a teploty. Pro vytížení jednotlivých GPU jader ani přiřazení GPU procesům zatím není ověřený zdroj; Thermo jej nenahrazuje odhadem.

Lokální panel má rolling okna **1 / 5 / 10 / 30 s**. Vzdálený panel přenáší průběžné hodnoty 4 Hz a přesné rolling okno 5 s. Jeden sloupec historie je 10 s. **1,00 jádra = 100 % jednoho jádra**, nikoli celého CPU. Kliknutí na proces jej zvýrazní stejnou barvou ve všech jádrech; thermo-trace je žlutý. Kliknutí na jádro otevře časový rozpad včetně nečinnosti, systému, přerušení a nepřiřazeného času. Procesy mohou mezi jádry migrovat.

Tabulku lze řadit podle procesu, živé nebo rolling hodnoty a PID. Hodnoty se mění 4 Hz, pořadí každých 5 s. Nad tabulkou se pořadí podrží, totéž umí **Podržet řazení**. Procesové grafy zachycují 60 s ve vlastní škále. Uzavřená historie jádra ponechává 12 hlavních aplikací; Ostatní zachová přesný součet.

## Nativní widgety

Pravý klik na plochu → **Upravit widgety → Thermo**. Velikosti S/M/L; každý widget má vlastní Mac a metriku. Výběr Macu potvrď Done. Oprava přepínání studio/mini byla ověřena uživatelem i diagnostikou skutečného timeline malého widgetu.

WidgetKit aktualizuje **snímky**, četnost řídí macOS. Živá aplikace a menu měří 4 Hz; widget tuto četnost neslibuje. Ukazuje stáří a po 40 minutách označí stará data. Kliknutím otevře vybraný Mac v Thermo. Widget neprovádí síťové ani privilegované operace a čte jen vyhrazenou cache. Starý ThermoWidgetProbe je vyřazený.

## Sběrač, síť a soukromí

Základní čítače a čidla běží bez root. Přesný CPU rozpad poskytuje malý systémový LaunchDaemon pro autorizované UID, který spouští pouze rootem vlastněný a SHA-256 ověřený thermo-trace s pevnými argumenty. Lokální UNIX socket povoluje jen dané UID, není rozhraním ke spouštění příkazů. Globální zámek dovoluje jednu relaci Thermo ktrace; cizí ktrace se neresetuje. Pomocný proces skončí po odpojení aplikace, daemon čeká bez aktivního sběru.

Instalace nemění sudoers, SIP, TCC, SSH ani nastavení ventilátorů. Nemusí ukládat heslo ani přidávat NOPASSWD. Heslo se předává v paměti přes jednorázový askpass a šifrované SSH; běžné paměťové kopie nelze garantovaně vynulovat. Po nastavení se používá samostatný odvolatelný přístupový token.

Síťová služba používá TLS 1.3, pin certifikátu a klientský token na portu 49286. Přijímá jen místní/soukromé adresy a autentizované klienty. Aktivní panel dostává 4 Hz; pro vzdálené widgety stačí snímek po 30 s. Párování a soukromé klíče zůstávají v soukromém adresáři uživatele, bez uživatelského export/import dialogu.

Experimentální soukromé ktrace ABI je ověřené a omezené na **Darwin 27.2.0 a 25.6.0**. Jiné systémy mají čítače bez neověřeného rozpadu. Lokální build má podpis ad hoc, bez Developer ID/notarizace; WidgetKit má pouze čtecí výjimku pro vlastní vyhrazenou cache. Teplota a CPU čas vysvětlují souvislosti, neměří přímo watty ani procento produkovaného tepla.

Aplikace se spouští při přihlášení přes uživatelský LaunchAgent. Rolling zásobník má nejvýše 120 rámců a historie omezené počty vlastníků. Diagnostika 0600 se zapisuje po 30 s. Historie a snímky nejsou dlouhodobým archivem. Dlouhodobý 24hodinový běh a skutečný systémový spánek nebyly součástí tohoto ověření.

## Build a ověření

Vyžaduje Apple Silicon a Xcode.

```sh
Tools/build-app.sh
Tools/install-local.sh
swift test -c release
python3 Tools/test-native.py
python3 Tools/test-wire.py
python3 Tools/test-rolling.py
```

Výsledek: `Build/Thermo.app`. Lokální instalační skript používá existující oprávnění sudo; interaktivní instalaci jiného Macu obsluhuje formulář. Pro odstranění systémového sběrače daného účtu slouží `sudo /bin/zsh -f Tools/uninstall-collector.sh`; hlavní aplikaci pak ukonči a odstraň její uživatelský LaunchAgent.

`Tools/measure-app.py` měří CPU time a RSS, `footprint` měří fyzickou paměť včetně grafických prostředků; čísla nelze zaměňovat. CPU 100 % zde znamená jedno jádro. Přepínače `--smoke-test`, `--lifecycle-test`, `--network-test`, `--subscription-cycle` a `--askpass-self-test` slouží ověřování. Diagnostické reporty widgetu lze zapnout jeho defaults klíčem widgetDiagnostics; běžně jsou vypnuté.

Ikona vznikla pomocí vestavěného ImageGen v režimu nové generace. [Prompt](App/Assets/icon-prompt.txt), [původní PNG](App/Assets/Thermo-icon-master.png), nativní AppIcon.icns a velikosti iconset jsou ve zdrojích.

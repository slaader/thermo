# Thermo 0.9.0 · build 104

Nativní monitor pro Mac Studio a Mac mini. CPU, teploty a dostupné GPU čítače sbírá **4×, 2× nebo 1× za sekundu** (volba **měření** vedle průměru); přesný obsazený čas CPU jader přiřazuje procesům z událostí plánovače (vždy 250 ms rámce).

- [RAM v % a GB ve větších widgetech, build 91](Reports/widget-memory-build91/verification.json)
- [Ikona widgetu a úplný produkt Xcode, build 90](Reports/widget-icon-build90/verification.json)
- [Stabilita 4 Hz, dlouhé běhy a ověření buildu 86](Reports/stability-2026-11-06/verification.json)
- [Čtyři nové widgety, příkon a ověření 0.5.0](Reports/v0.5/verification.md)
- [Oprava volby metriky, build 58](Reports/widget-metrics-build58/verification.md)
- [Schválený návrh čtyř nových widgetů](Docs/WIDGET-VARIANTS-DRAFT.md)
- [Ověření a známá omezení](Reports/v0.4/verification.md)
- [Review Claude Opus 5.5](Reports/v0.4/opus-review2.md)
- [Specifikace](Docs/SPEC.md)
- [Příkazová řádka `thermo`](Docs/CLI.md) · [Aktualizace](Docs/UPDATES.md) · [Verzování](Docs/VERSIONING.md) · [Changelog](CHANGELOG.md)

## Platformy a instalátory

Jedno repo, jedna verze a jedno číslo buildu pro všechny platformy (`Config/Version.txt`, `Config/BuildNumber.txt`); jedno vydání = jeden tag `v<verze>`. Každá platforma má vlastní instalátor a vlastní cestu ve zdroji aktualizací:

| Platforma | Zdroj kódu | Instalátor | Vydání | Zdroj aktualizací |
| --- | --- | --- | --- | --- |
| macOS (Apple Silicon) | `Sources/` (Swift) | `Tools/install-local.sh`, `Tools/build-app.sh` | `Tools/publish-release.sh` | `<feed>/stable.json` (kořen, kvůli starším Macům) |
| Windows 11 x64 | `ports/` (Rust + Tauri) | `ports/installer/` (MSI, služba `ThermoCollector`), [Docs/WINDOWS-INSTALL.md](Docs/WINDOWS-INSTALL.md) | `Tools/publish-windows-release.sh` | `<feed>/windows/stable.json` |
| Linux (Debian 12+/Ubuntu 22.04+, amd64), bez GUI | `ports/` (Rust: `thermo-linux`, `thermo-sys` Linux) | `ports/installer/linux/build-deb.sh` (`.deb`, služba systemd `thermo.service`), [Docs/LINUX-INSTALL.md](Docs/LINUX-INSTALL.md) | `Tools/publish-linux-release.sh` | `<feed>/linux/stable.json` |

Architektura portů: [Docs/PORTS.md](Docs/PORTS.md), distribuce: [Docs/GITHUB-DISTRIBUTION.md](Docs/GITHUB-DISTRIBUTION.md).

## Fokus procesu, frekvence měření a disky (0.9)

**Klik na proces** v tabulce přepne karty CPU, GPU, Paměť a Jádra jen na tento proces (nad kartami je pruh s jeho jménem). CPU ukazuje průměr za zvolené okno v % jednoho jádra (jako Monitor aktivity), podíl z celého CPU, nejvytíženější jádro, kroužek „teď“ a 10minutový graf. GPU ukazuje čas ve frontách GPU (odhad), podíl na přiřazeném GPU čase a graf. Paměť ukazuje fyzickou stopu procesu (sloupec Paměť v Monitoru aktivity), podíl z RAM a graf. Jádra ukazují průměr procesu po skupinách. Opětovný klik nebo **Všechny procesy** vrátí celý Mac. Graf začíná výběrem (CPU se doplní z 60s mini grafu). Paměť lze číst u procesů přihlášeného uživatele; u systémových procesů Thermo napíše proč chybí. Vzdálený Mac posílá paměť vybraného procesu od verze 0.9.

**Měření 4 / 2 / 1 Hz** určuje, jak často tento Mac čte CPU čítače, čidla, GPU a paměť, kreslí okno a menu bar a plní data pro Home Hub. Rozpad plánovače zůstává na 250 ms rámcích, takže přiřazení procesům a jádrům i okna 1/5/10/30 s zůstávají přesná. Data pro Home Hub: sekundové hodnoty jsou vážené časem, průměry se frekvencí nemění; při 2 Hz / 1 Hz jsou sekundová maxima jen z 2 / 1 vzorku (při 1 Hz maximum = průměr sekundy). Minutové průměry se nemění. Home Hub nepotřebuje úpravu.

**Rozpad na vyžádání (od 0.13).** Rozpad plánovače (která aplikace běží na kterém jádru) se měří jen tehdy, když ho někdo vidí: je otevřené a nezakryté okno Thermo s tímto Macem, nebo se na tento Mac živě dívá Thermo na jiném Macu. Sběrač `thermo-trace` stojí 10–25 % jednoho jádra bez ohledu na frekvenci měření, protože mu jádro systému předává každé přepnutí vlákna (na studiu 170–310 tisíc událostí za sekundu); frekvence 4 / 2 / 1 Hz na to nemá vliv. Po zavření okna běží ještě 15 s a pak se zastaví; po otevření naběhne do sekundy a okna 1/5/10/30 s se plní od té chvíle. Důsledky: historie jader nemá rozpad podle aplikací za dobu, kdy se nikdo nedíval (zatížení jader a celkové hodnoty se měří dál z čítačů), a widget **Procesy za 30 s** mezitím čte čítače procesů, které jsou dostupné jen pro procesy přihlášeného uživatele, takže v něm chybí systémové procesy (widget to uvádí). Home Hub rozpad nepoužívá a nic se pro něj nemění. **Nastavení → Obecné → Měřit rozpad pořád** vrátí původní chování; ze skriptu `defaults write cz.sgdovin.Thermo traceAlways -bool true`.

**Centrum aktualizací (od 0.16).** Klik na ikonu aktualizace vpravo nahoře v hlavním okně (nebo **Zkontrolovat aktualizace…** v nabídce aplikace, **Aktualizovat počítače…** v Nastavení → Hostitelé) zkontroluje zdroj aktualizací a ukáže tento Mac i každý spárovaný Mac s jeho verzí Thermo. Macy, které jsou za verzí ze zdroje, jsou předem zaškrtnuté; zaškrtnutí můžeš měnit po jednom. Tlačítko říká **Aktualizovat** (jeden), **Aktualizovat vybrané (n)** nebo **Aktualizovat vše (n)**, když jsou zaškrtnuté všechny Macy, které aktualizaci potřebují. Ostatní Macy se požádají první (žádost `update` z 0.14: každý instaluje jen podepsané verze ze svého zdroje, žádost neobsahuje verzi, adresu ani klíč), tento Mac se aktualizuje poslední, protože jeho restart okno zavře. U každého řádku je vidět průběh („ptám se…“, odpověď, „aktualizováno na …“, jakmile se Mac připojí s novou verzí). Thermo pro Windows nebo Linux má vlastní zdroj, proto se jen nabídne k dotazu (nezaškrtnutý). Mac se starším Thermo než 0.14 žádost nezná a musí se jednou aktualizovat ručně (`thermo update`). **Nastavení → Obecné → Aktualizace:** „Instalovat nové verze automaticky“ (vypnuto; kontrola 2 min po spuštění a pak po 4 hodinách) a „Moje ostatní počítače tu smí spustit aktualizaci“ (zapnuto). Podrobnosti v [Docs/UPDATES.md](Docs/UPDATES.md).

**Menu procesu (od 0.16).** Pravé tlačítko (nebo Control-klik) na řádek tabulky procesů: **Podrobnosti…** (cesta, rodič, uživatel, čas spuštění, argumenty, vlákna, čas CPU, paměť), **Zvýraznit proces**, **Kopírovat** (název, PID, cestu, příkazový řádek). U procesů tohoto Macu navíc **Přenést do popředí** a **Skrýt** (aplikace), **Zobrazit ve Finderu**, **Vzorek procesu (3 s)** (`/usr/bin/sample`, uloží se do `~/Library/Logs/Thermo`), **Ukončit…**, **Vynutit ukončení…**, **Pozastavit…** / **Pokračovat**. Každá akce se nejdřív ujistí, že PID pořád patří stejnému procesu (stejný čas spuštění), takže nikdy nezasáhne proces, který PID mezitím dostal. Proces jiného uživatele (root, `_windowserver` …) jde ukončit jen po zadání hesla správce, stejně jako v Monitoru aktivity; kořenový pomocník aktualizací se k tomu nepoužívá. `kernel_task`, `launchd`, `WindowServer`, `loginwindow` a samotné Thermo menu neukončí. Proces jiného Macu (od 0.17) jde **Ukončit** nebo **Vynutit ukončení**, jen když to ten Mac dovolí: Nastavení → Obecné → „Moje ostatní počítače tu smí ukončovat moje procesy“ (výchozí **vypnuto**). I pak jen procesy přihlášeného uživatele toho Macu, nikdy root ani systémové; ten Mac si PID, čas spuštění i vlastníka ověří sám, zapíše to do logu a ukáže v hlavním okně. Pozastavit/Pokračovat zůstává jen pro tento Mac.

**Disky:** od 3 disků dva sloupce s kompaktními řádky; vejde se 6 disků, další ukáže „+N další“.

## Ovládání

V horní liště vybereš Mac, přidáš hostitele nebo přepneš CZ/EN. U vzdáleného Macu je červené **Odebrat {host}** s potvrzením. Odebrání odvolá přístup tohoto připojení, pokud je Mac dostupný; jeho sběrač zůstává spuštěný. Lokální Mac odebrat nelze.

**Nastavení → Hostitelé → Přidat hostitele** přijímá hostname nebo SSH alias, krátké uživatelské jméno a přihlašovací heslo cílového Macu. Musí být zapnutý macOS Vzdálený přístup a účet musí být přihlášený v grafické relaci. Použij účet správce; Thermo instaluje systémový sběrač vidící procesy všech uživatelů. S existujícím SSH klíčem a již povolenou instalací přes sudo může být heslo prázdné. Heslo se použije při nastavení a neukládá se. Neznámý SSH klíč vyžaduje ověření otisku; změněný klíč se odmítne. Vlastní ProxyJump/HostKeyAlias může vyžadovat předchozí ověření přes běžné SSH.

Menu bar obsahuje pět teplotních sloupců po 10 sekundách, CPU/GPU kruh a kompaktní graf všech CPU jader. CPU se seskupují podle skutečné topologie: Studio má 12 Super a 24 Performance jader, mini 10 Performance a 4 Efficiency. GPU je oddělené, včetně celkové zátěže, rolling hodnoty, historie a teploty. Pro vytížení jednotlivých GPU jader ani přiřazení GPU procesům zatím není ověřený zdroj; Thermo jej nenahrazuje odhadem.

Lokální panel má rolling okna **1 / 5 / 10 / 30 s**. Vzdálený panel přenáší průběžné hodnoty 4 Hz a přesné rolling okno 5 s. Jeden sloupec historie je 10 s. **1,00 jádra = 100 % jednoho jádra**, nikoli celého CPU. Kliknutí na proces jej zvýrazní stejnou barvou ve všech jádrech; thermo-trace je žlutý. Kliknutí na jádro otevře časový rozpad včetně nečinnosti, systému, přerušení a nepřiřazeného času. Procesy mohou mezi jádry migrovat.

Tabulku lze řadit podle procesu, živé nebo rolling hodnoty a PID. Hodnoty se mění 4 Hz, pořadí každých 5 s. Nad tabulkou se pořadí podrží, totéž umí **Podržet řazení**. Procesové grafy zachycují 60 s ve vlastní škále. Uzavřená historie jádra ponechává 12 hlavních aplikací; Ostatní zachová přesný součet.

## Nativní widgety

Vedle původního Thermo přibyly samostatné typy:

- **Všechny Macy** (M/L): teploty, CPU, trend a stáří každého hostitele; lze vybrat všechny nebo konkrétní Macy.
- **Příkon v čase** (M/L): odhad CPU + GPU + ANE ve W, průměr 5 s a historie 5 minut po 10 s. Klik otevře živý detail. Je to příkon čipu, nikoli TDP ani příkon celého Macu ze zásuvky.
- **Velká čísla** (S/M): jedna velká teplota nebo CPU; ve střední velikosti také dvojice. Hodnoty jsou průměry 5 s.
- **Procesy za 30 s** (M/L): top 3/5 podle přesného známého CPU času v posledních 30 s **před snímkem**. Přepnutí mezi průměrem jader a CPU sekundami; klik přenáší PID i čas vzniku. Proces, který už skončil, se nezamění za jiný se stejným PID.

První experimentální verze nových widgetů používala výběr Macu přes AppEntity; macOS jej zde neukládal správně. Pole Mac nyní ukládá čitelný stabilní klíč, například mini; soukromá tabulka jej převádí na UUID. Starší UUID zůstávají čitelná. Pro zobrazení názvu v editoru je nutné starou volbu jednou znovu vybrat. Klíč se nepoužije pro jiný Mac ani po odebrání či přejmenování hostitele.

Pravý klik na plochu → **Upravit widgety → Thermo**. Velikosti S/M/L; každý widget má vlastní Mac a metriku. Výběr Macu potvrď Done. Oprava přepínání studio/mini byla ověřena uživatelem i diagnostikou skutečného timeline malého widgetu.

Střední a velké přehledové widgety, Všechny Macy a střední Velká čísla zobrazují také **RAM v % a obsazené / celkové GB** (1 GB = 2^30 = 1 073 741 824 bajtů, stejně jako v Monitoru aktivity). Obsazeno = aplikační paměť + pevná (wired) + komprimovaná, tedy „Využitá paměť“ z Monitoru aktivity. Jde o stav paměti při pořízení snímku; CPU/GPU procenta dál znamenají vytížení. Starší hostitel bez tohoto údaje jej vynechá.

WidgetKit kreslí **snímky**, ne živý graf. Od 0.15.3 si běžící Thermo po každém novém snímku (zhruba každých 25 s) řekne macOS o překreslení widgetů, takže widget tohoto Macu ukazuje hodnoty staré nejvýše asi půl minuty a widget jiného Macu nejvýše asi minutu (ten posílá snímek po 30 s); dřív je macOS překresloval sám jednou za 30 minut. Jedno překreslení tří widgetů stojí asi 0,2 s CPU, proto se o ně nežádá častěji, a pravidelné překreslení se nežádá, když displej spí. `defaults write cz.sgdovin.Thermo widgetRefreshSeconds -float 60` nastaví nejmenší rozestup (10–1800 s; `0` pravidelné překreslování vypne a zůstane půlhodinový rozvrh systému); překreslení odchází s prvním novým snímkem po uplynutí rozestupu, takže 60 znamená u jednoho Macu asi 75 s. Změna se projeví do půl minuty. Živá aplikace a menu měří 4 Hz; widget tuto četnost neslibuje. Ukazuje stáří snímku a po 40 minutách označí stará data (například když Thermo neběží). Kliknutím otevře vybraný Mac v Thermo. Widget neprovádí síťové ani privilegované operace a čte jen vyhrazenou cache. Starý ThermoWidgetProbe je vyřazený.

## Účty pro připojení (build 93)

Ostatní Thermo a Home Hub se k Macu přihlašují **uživatelským jménem a heslem** vytvořeným v Thermo → **Nastavení → Uživatelé a zařízení** (každý účet se rozbalí na svá zařízení, s adresou a tlačítkem Odebrat) (nebo `Thermo --add-account <jméno>`, heslo ze stdin). Heslo se uloží jen jako otisk PBKDF2-SHA256 v `Sharing/accounts.json` (0600). Po přihlášení klient dostane token a ukládá jen ten. Nové přihlášení nahradí starší token téhož zařízení (stejný účet, název a adresa); dva stroje se stejným názvem (například dva Home Huby) si tokeny navzájem neruší, na jeden účet a název jich platí nejvýše čtyři. Přidat hostitele = adresa + jméno + heslo; při prvním připojení Thermo ukáže otisk certifikátu druhého Macu a heslo odešle až po potvrzení. Chybné heslo prodlužuje čekání 1 s → 5 min. Odebrání účtu nebo změna hesla ukončí jeho připojení do 15 s. CLI: `--list-accounts`, `--remove-account`, `--login-host`, `--login-test`, `--sharing-info` (otisk), `--revoke-legacy-pairings`.

## Sběrač, síť a soukromí

Základní čítače a čidla běží bez root. Přesný CPU rozpad poskytuje malý systémový LaunchDaemon pro autorizované UID, který spouští pouze rootem vlastněný a SHA-256 ověřený thermo-trace s pevnými argumenty. Lokální UNIX socket povoluje jen dané UID, není rozhraním ke spouštění příkazů. Globální zámek dovoluje jednu relaci Thermo ktrace; cizí ktrace se neresetuje. Pomocný proces skončí po odpojení aplikace, daemon čeká bez aktivního sběru. Příkon má vlastní per-UID daemon `cz.sgdovin.Thermo.power.501` a socket `501-power.sock`; spouští pouze systémový `/usr/bin/powermetrics` s pevnými samplery CPU/GPU/ANE a intervalem 1 s. Má samostatný globální zámek a heartbeat; při pádu aplikace po 5 s bez heartbeat ukončí vlastní podproces (3 s na SIGTERM, potom SIGKILL; s tolerancí řídicí smyčky). Instalátor ověřuje obě služby a při chybě obnoví předchozí instalaci.

Instalace nemění sudoers, SIP, TCC, SSH ani nastavení ventilátorů. Nemusí ukládat heslo ani přidávat NOPASSWD. Heslo se předává v paměti přes jednorázový askpass a šifrované SSH; běžné paměťové kopie nelze garantovaně vynulovat. Po nastavení se používá samostatný odvolatelný přístupový token.

Síťová služba používá TLS 1.3, pin certifikátu a klientský token na portu 49286. Přijímá jen místní/soukromé adresy a autentizované klienty. Aktivní panel dostává 4 Hz; pro vzdálené widgety stačí snímek po 30 s. Párování a soukromé klíče zůstávají v soukromém adresáři uživatele, bez uživatelského export/import dialogu.

Experimentální soukromé ktrace ABI je ověřené a omezené na **Darwin 27.2.0 a 25.6.0**. Jiné systémy mají čítače bez neověřeného rozpadu. Lokální build má podpis ad hoc, bez Developer ID/notarizace; WidgetKit má pouze čtecí výjimku pro vlastní vyhrazenou cache. Teplota a CPU čas vysvětlují souvislosti, samy neudávají procento produkovaného tepla. Samostatný zdroj příkonu poskytuje odhad wattů CPU/GPU/ANE.

Sběrač vyprazdňuje systémové události po 50 ms, měřené intervaly zůstávají přesně 250 ms. Nepoužívané trasování koprocesorů je vypnuté. Běžná relace je nepřetržitá po dobu připojení aplikace; nemá hodinové obnovení. Aplikace se připojuje jen na vyžádání (viz Rozpad na vyžádání). Chyba zápisu ukončí proud a starší událost nesmí změnit již započítaný čas jádra.

Po odmítnutí opožděného nebo neplatného rámce se rozpad automaticky znovu připojí s omezeným backoffem. Watchdog odpojí odmlčený zdroj; chybějící čas zůstává nepřiřazený. Aplikace se spouští při přihlášení přes uživatelský LaunchAgent. Rolling zásobník má nejvýše 120 rámců a historie omezené počty vlastníků. Diagnostika 0600 se zapisuje po 30 s. Historie a snímky nejsou dlouhodobým archivem. Dlouhodobý 24hodinový běh a skutečný systémový spánek nebyly součástí tohoto ověření.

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

Editor widgetu vykresluje macOS; Thermo dodává názvy a volby. Ikona používá nativní soubor ThermoAppIcon.icns vložený přímo do prostředků hlavního cíle Xcode. Je přítomná a podepsaná už v původním produktu Xcode, aby se při jeho automatické registraci nenabízel neúplný balíček. Doplněk přebírá ikonu z aplikace. Původní Icon Composer zdroj zůstává archivovaný ve zdrojích bez členství v sestavovaných cílech. Po aktualizaci si instalovaná aplikace jednou obnoví vlastní registraci a načte ikonu přes veřejná API mimo měřicí fronty. Úspěšná registrace na obou Macích je ověřená. Barevnou ikonu v systémové galerii na Studiu potvrdil uživatel po jednorázové obnově starých položek v uživatelské cache ikon. Shodná grafika fungovala i v nezávislém kontrolním widgetu; ten je po ověření vyřazený. Podrobná evidence a meze ověření jsou v reportu buildu 90.

Ikona vznikla pomocí vestavěného ImageGen v režimu nové generace. [Prompt](App/Assets/icon-prompt.txt), [původní PNG](App/Assets/Thermo-icon-master.png), nativní ThermoAppIcon.icns a velikosti iconset jsou ve zdrojích.

Sestavovací cache lze přesunout mimo pracovní adresář pomocí THERMO_SPM_SCRATCH a THERMO_XCODE_DERIVED_DATA. V této relaci to vyřešilo zablokované generování dSYM v pracovním adresáři bez změny runtime nebo oprávnění.

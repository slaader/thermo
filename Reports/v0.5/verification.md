# Thermo 0.5.0 · build 72 — ověření

Build 72 je nainstalovaný a spuštěný na Macu Studiu i Macu Mini. Oba Macy jsou ověřené podle vlastní identity hostitele, nikoli jen DNS aliasu. Původní 4 Hz sběr CPU/teplot/GPU a skutečný procesový rozpad po jednotlivých CPU jádrech zůstává zachovaný.

| Nový nativní widget | Velikost | Data |
|---|---|---|
| Všechny Macy | M/L | 2/4 řádky, teplota, CPU, trend, stáří každého Macu; všechny nebo vybrané hostitele |
| Příkon v čase | M/L | Odhad CPU + GPU + ANE ve W; časově vážený průměr 5 s, 30 desetisekundových sloupců |
| Velká čísla | S/M | Samostatná teplota/CPU nebo dvojice; průměry 5 s |
| Procesy za 30 s | M/L | Top 3/5 podle přesného známého CPU času za 30 s před snímkem, průměr jader nebo CPU sekundy |

Každá varianta má vlastní WidgetKit kind. Původní ThermoMonitor i jeho konfigurace zůstávají zachované. WidgetKit zobrazuje snímky a obnovu řídí macOS (navržený timeline 30 min, označení starých dat po 40 min); 4 Hz platí pro sběr a živou aplikaci. Cache má limit64 KiB a zápisy nejvýše po25 s na hostitele; vzdálené pozadí přenáší snímky po30 s. Počáteční/konfigurační reloady jsou sloučené, zotavení metrik má cooldown.

Výběr nových widgetů přes AppEntity v prvním testu skutečně nefungoval. Nové viditelné pole ukládá přímo UUID do sourceID:String? s nil výchozí hodnotou; skryté experimentální entity se při výběru ignorují. Uživatel potvrdil Mini po Done. Ve finálním buildu také skutečné WidgetCenter konfigurace i timeline uvádějí stejné ID Mini a renderedHostName=mini. Viz [diagnostika](widget70-diagnostics.json). Jednou je potřeba vybrat Mac do nového pole; následné aktualizace tento výběr zachovávají.

## Měření a kontrolní zátěž

- Průběžný 60 s obousměrný přenos: 4,0007Hz Mini → Studio a 4,0003Hz Studio → Mini; bez výpadků a bez chyby součtů procesového času v jádrech.
- Další průběžný 35 s test s výběrem konkrétního PID: 3,9992 / 4,0003 Hz, všechny přijaté snímky měly skutečný rozpad, součty bez chyby.
- Jednovláknová 45 s řízená zátěž: Studio nezávislý rusage průměr0,7694 jádra, Top30 průměr0,7641; Mini0,7290 versus0,7256. CPU čas procesu se rovnal součtu jeho časů po jednotlivých jádrech. Proces migroval mezi23/7 jádry v posledním5 s intervalu. Průměr jader1,00 znamená100% jednoho jádra.
- Top30 na obou zdrojích měl plné30 s pokrytí; čas není přejmenované5 s okno. V neúplném intervalu se označuje známé minimum. Test zachování30 s zásoby při UI okně5 s prošel.
- CPU příkon při této zátěži byl24,42W na Studiu a3,49W na Mini. Jde o odhad podsystému, nikoli srovnávací benchmark ani celý Mac ze zásuvky. GPU/ANE mají vlastní složky; TDP se neodvozuje.
- Odkaz na živý proces byl otevřen v instalované aplikaci a skutečně zvýraznil thermo-trace žlutě v tabulce i jádrech. Odkaz obsahuje hostitele, PID a čas vzniku; neprovádí žádnou procesovou akci. U již skončeného procesu nemusí být v aktuálním okně žádný čas. Vzdálený panel si ponechává své5 s okno.

Podklady: [kontrolní zátěž](controlled-load-verification.json), [Studio → Mini](network-studio-to-mini.json), [Mini → Studio](network-mini-to-studio.json), [finální test Mini](network-load-mini.json), [finální test Studio](network-load-studio.json).

## Pětiminutový závěrečný test buildu72

Po cílených testech výpadků a novém spuštění následoval300s přenos v obou směrech. Oba přijímače dostaly1200 validních snímků, frekvence4,00009Hz /3,99989Hz, bez síťového výpadku a bez chyby součtu jádrových časů. Mini poskytovalo skutečný rozpad ve všech1200 snímcích. Studio mělo jednu epizodu zdrojového zpoždění1061ms: devět snímků korektně nemělo rozpad, aplikace se sama připojila znovu a pokračovala. Čerstvost dat nebyla uvolněná; příčina samotného občasného zpoždění privátního ktrace zdroje není prokázaná. Základní měření pokračovalo4Hz, mezery jsou označené.

Po dokončení jsou oba zdroje aktivní, validace sdílených snímků i účetní chyby jsou nulové. [Zdroj Studio](sustained-studio.json), [zdroj Mini](sustained-mini.json), [stav Studio](final-state-studio.json), [stav Mini](final-state-mini.json). P95 síťového intervalu256,1 /258,8ms, nejvyšší pozorované stáří66 /43ms. Tyto intervaly zahrnují přenos; nejsou záměnou za časy jednotlivých událostí plánovače.

## Příkon a zotavení

Samostatný root LaunchDaemon power.501 spouští pouze pevný systémový /usr/bin/powermetrics se samplery CPU/GPU/ANE, intervalem1 s a výstupem plist. Přímý neprivilegovaný IOReport prototyp na obou strojích poskytoval nulové CPU rails, proto nebyl použit. GUI ani widget nemají root; původní ktrace job běží odděleně. Per-UID UNIX socket0600 kontroluje UID, globální zámek brání duplicitnímu sběru.

Na obou strojích prošly: BUSY pro druhého klienta, chybějící heartbeat, SIGKILL agentu bez osiřelého powermetrics, odmítnutí jiného kontrolního bajtu, ukončení po odpojení a následné zotavení aplikace. Heartbeat timeout je5 s, potom SIGTERM s limitem3s a tolerancí řídicí smyčky; naměřené ukončení8,11 /8,06s. Viz [Studio](lifecycle-studio.json), [Mini](lifecycle-mini.json).

Instalátor používá zsh-f, rootem vlastněné soukromé ověřené kopie, čeká na staré procesy, odstraňuje jejich staré sockety a před potvrzením vyžaduje oba nové živé joby i správné sockety. Umí obnovit původní binárky, plisty a předchozí loaded/disabled stav. Úmyslně vyvolané selhání bootstrapu na Studiu skončilo očekávaným kódem43 a obnovilo obě služby, binárky i sockety; soukromá záloha byla uklizená. Viz [test rollbacku](rollback-studio.json).

## Oprava zotavení po dlouhém běhu

Kontrola buildu70 po několika minutách odhalila starší chybu: odmítnutí rámce staršího než1s zavřelo socket a odstranilo EOF callback, takže se už nenaplánovalo nové připojení. Krátké předchozí testy tuto cestu nezachytily. Build72 používá společnou cestu failTrace s explicitním opětovným připojením, omezeným backoffem a watchdogem odmlčeného zdroje. Generace socketu vyřadí již zařazené staré callbacky. Limit čerstvosti, 250ms intervaly i přesné součty zůstaly zachované.

Na obou Macích prošel skutečný test72: přerušení GUI na1,5s vyvolalo odmítnutí rámců starých1521/1629ms a samostatné3s pozastavení sběrače vyvolalo watchdog. V obou případech se rozpad obnovil s novou generací. Dvě očekávané chyby v diagnostice testu jsou úmyslně vyvolané; chyby validace sdílených dat i součtů byly nulové. [Studio](trace-recovery-studio.json), [Mini](trace-recovery-mini.json).

Další regresní test reprodukuje legální vážený100% průměr jako100,00000000000001. Odvozená CPU/GPU historie normalizuje pouze chybu zaokrouhlení do1e-7; hodnoty100,1 neboNaN stále odmítá a síťový validátor zůstává striktní. Soukromá diagnostika může při chybě uložit poslední odmítnutý snímek (adresář700, soubor600).

Opravu navíc zkontroloval Opus5.5: [review zotavení](opus-recovery.md), [závěrečné posouzení](opus-recovery-final.md), verdikt **No blocking production issue found.**

## Výkon a paměť

60 s finální měření při zavřeném panelu. CPU100% zde znamená jedno jádro. Paměť je fyzický footprint z přesných JSON bajtů, nikoli RSS; textový výpis footprint značí MiB zkratkou MB. Dřívější převod tohoto textového výpisu byl nepřesný.

| Komponenta | Studio: CPU jednoho jádra | Studio: fyzická MiB | Mini: CPU jednoho jádra | Mini: fyzická MiB |
|---|---:|---:|---:|---:|
| Aplikace | 10.86% | 39.8 | 9.74% | 26.8 |
| Rozpad po jádrech | 17.75% | 99.2 | 7.57% | 64.4 |
| Příkon | 6.36% | 5.3 | 2.81% | 4.4 |
| Oba agenti | 0.02% | 3.5 | 0.02% | 2.4 |
| Celkem bez WidgetKit | 34.98% | 147.5 | 20.14% | 97.8 |

Celkem odpovídá asi 0.97% CPU kapacity Studia a 1.44% Mini. Vlastní WidgetKit extension s přidanými widgety na Studiu měl při samostatném měření buildu70 dalších13,3MiB; sdílený systémový compositor se celé aplikaci nepřiřazuje. Ktrace footprint závisí na aktivitě systému: dřívější měření v tomto běhu mělo celkem asi129MiB oproti jinému měření159MiB. Čísla z různých zátěží nejsou důkazem přesné úspory mezi verzemi.

Finální P95 kadence: Studio 251.9 ms, Mini 256.9 ms. Během tohoto60s měření bez chyb dekódování příkonu, trace nebo validace síťových snímků. Režie příkonu je samostatně viditelná; 4 Hz CPU sběr nebyl omezen kvůli widgetům. Viz [výkon v JSON](performance.json).

## Review a další kontroly

Použit byl skutečný Claude Opus5.5 přes model claude-opus-5-5. Proběhla konzultace návrhu, dvě implementační kontroly a zaměřené následné kontroly. Zapracováno: nezávislý lokální přívod widgetových dat, Top30 agregace1 Hz, časování sloučených power zpráv, stárnutí a mezery historie, omezené parsování, diagnostika, odstranění zděděného lockFD v power procesu, rollback instalace, výběr hostitele, sdílené čtení kontextu Fleet a slučování reloadů. Již existující30 s retence a validace indexu barev byly ověřené, nebylo potřeba je nahrazovat. AppEnum/AppEntity návrh byl odmítnut pro prokázanou chybu ukládání na tomto systému; přímé stabilní String volby byly následně přijaty reviewerem.

Závěrečný verdikt: **No blocking issue.** [Finální review](opus-acceptance.md), [první review](opus-review1.md), [druhé review](opus-review2.md), [instalátor](opus-review-final.md), [widgety](opus-widgets-final.md).

Prošlo13 ThermoCore testů, nativní účetnictví včetně80/20 a chybějícího času, skutečný binární decoder, rolling zásobník/řazení a wire testy. Podpisy obou instalovaných aplikací prošly deep/strict; nainstalovaná verze72 i WidgetKit plugin byly ověřeny na obou strojích. Finální zdrojové GUI a binárky odpovídají buildu.

Nativní SwiftUI/AppKit render všech velikostí běžel na obou Macích nad skutečnou lokální i vzdálenou cache. To nenahrazuje celý systémový scheduler WidgetKit. Výběr Mini v galerii na Studiu je potvrzený uživatelem i skutečným SDK timeline; umístění widgetů do galerie na Mini nebylo vizuálně ovládané. Dlouhodobý24 h provoz, skutečný systémový spánek a jiný uživatelský účet nebyly součástí testu. Podpis je lokální ad hoc. Rozpad jednotlivých GPU jader stále nemá ověřený zdroj a není simulován.

Home Hub: záznamy studio-thermo a mini-thermo aktualizované na0.5.0 build72 včetně power jobu/socketu. Zápisy byly publikované a obě verze znovu ověřené v katalogu Services.

## Rendery z reálných dat

![Všechny Macy](/Users/sgdovin/Documents/Codex/2026-11-05/muz/outputs/Thermo/Reports/v0.5/screenshots/fleet-medium.png)

![Příkon](/Users/sgdovin/Documents/Codex/2026-11-05/muz/outputs/Thermo/Reports/v0.5/screenshots/power-studio-medium.png)

![Velká čísla](/Users/sgdovin/Documents/Codex/2026-11-05/muz/outputs/Thermo/Reports/v0.5/screenshots/numbers-mini-medium.png)

![Procesy](/Users/sgdovin/Documents/Codex/2026-11-05/muz/outputs/Thermo/Reports/v0.5/screenshots/processes-studio-large.png)


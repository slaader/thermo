# Thermo 0.4.0 · build 54 — ověření

Nainstalováno na Mac Studio i Mac mini v `/Applications/Thermo.app`. Oba Macy mají nativní WidgetKit doplněk, uživatelský LaunchAgent a systémový sběrač autorizovaný pro UID 501. Výsledky jsou z 5. listopadu 2026.

## Změny

- Opravené přepínání Macu ve widgetu: primitivní UUID v konfiguraci, neměnná data timeline a kontrola identity snímku. Uživatel výslovně potvrdil **„Po Done ukazuje mini“**. [Skutečný timeline malého widgetu](widget-mini-selection.json) má konfiguraci, zdroj dat i vykreslený host shodně mini.
- Hlavní okno má výběr Macu, Přidat hostitele, CZ/EN a červené Odebrat {host}. Odebrání vyžaduje potvrzení. Dropdown widgetů a připnutí byly z hlavního okna odstraněny.
- Formulář hostname / username / password automaticky instaluje a páruje druhý Mac přes SSH; párovací soubory nejsou součástí uživatelského postupu. Heslo se neukládá. Nativní potvrzení ověřuje dosud neznámý SSH klíč.
- Nová aplikace má [ikonu](../../App/Assets/Thermo-icon-master.png) v nativním ICNS včetně všech velikostí. Vznikla vestavěným ImageGen, nová generace podle [promptu](../../App/Assets/icon-prompt.txt). ThermoWidgetProbe byl odregistrován; na Studiu je registrovaná pouze instalovaná produkční extenze, nikoli produkt Xcode.
- Oddělená topologie CPU a GPU, rolling hodnoty a procesové barvy zůstávají zachované. Vzdálená data mají okno 5 s, aktivní přenos 4 Hz, historie sloupce po 10 s.

## Výkon a paměť

Minutové měření obou Maců s ukrytým panelem, běžícími ikonami, čidly a skutečným rozpadem 4 Hz. Měření běželo na buildu 52; buildy 53–54 přidaly ověření připravenosti instalátoru a doplnily překlady, algoritmy měření a optimalizace zůstaly stejné. CPU 100 % v následující tabulce znamená **jedno jádro**.

| Metrika | Studio, 36 CPU | mini, 14 CPU |
|---|---:|---:|
| GUI, fyzický footprint | 43,7 MiB | 30,4 MiB |
| thermo-trace, footprint | 86,6 MiB | 72,3 MiB |
| čekající systémový agent | 1,7 MiB | 1,2 MiB |
| Celkem, footprint | **131,9 MiB** | **103,9 MiB** |
| CPU GUI, průměr | 10,14 % jádra | 9,92 % jádra |
| CPU trace, průměr | 23,05 % jádra | 6,91 % jádra |
| Přibližný podíl celé CPU kapacity | 0,92 % | 1,20 % |
| P95 intervalu čítačů | 251,37 ms | 257,47 ms |
| Chyby trace / zmeškané čítače / neplatné sdílené snímky | 0 / 0 / 0 | 0 / 0 / 0 |

Footprint zahrnuje grafické prostředky; RSS je odlišná metrika a je v přiložených JSON. Čísla jsou bodové/minutové pozorování při daném zatížení systému, nikoli zaručený limit. Otevřený panel má další grafickou paměť a CPU. Bodová kontrola nainstalovaného buildu 54 s otevřeným panelem na Studiu: GUI **78,6 MiB**, všechny tři procesy **168,0 MiB** ([záznam](footprint-studio-open-panel-build54.json)); jde o přímější srovnání s původně hlášeným otevřeným GUI kolem 417 MB. [Studio výkon](performance-studio-final.json), [mini výkon](performance-mini-final.json), [Studio footprint](footprint-studio-final.json), [mini footprint](footprint-mini-final.json).

Optimalizace zachovávají 4 Hz: uzavřená historie se používá z cache, obnovují se jen změněné intervaly, staré položky se odstraňují jednou za 10 s, dekodér neprovádí dvojí kopii rámců, ukrytý panel nesestavuje nepotřebné procesové grafy. Rolling zásobník je omezený na 120 rámců.

## Ověřené scénáře

- Sedm testů ThermoCore, nativní účtování CPU 80/20, rolling okna a přesné součty, chybějící intervaly, stabilní řazení, omezená retence a skutečný binární dekodér včetně rámců s nenulovým začátkem Data slice: všechny prošly.
- Obousměrný TLS přenos se skutečným rozpadem jader a nulou chyb součtů. Samostatné testy trvaly 60 s Studio→mini a 30 s mini→Studio; závěrečné 30s testy buildu 54 jsou přiložené samostatně.
- Opakovaná aktualizace sběrače na mini: tři cykly bez chyby. Instalátor čeká na ukončení starého daemona a ověřuje připravenost nového socketu. Ukončený agent nemaže socket novějšího procesu.
- Dočasně obsazený port 49286: po uvolnění se služba obnovila bez ručního zásahu, příjemce získal 111 platných snímků bez chyb součtů. První snímek při zotavení mohl být starší; test není měřením ustáleného jitteru.
- Odpojení GUI ukončí jeho trace dítě. Záměrně nečtený lokální socket uvolnil sběrač po 8,9 s včetně naplnění bufferu. Další souběžný klient dostal BUSY, jinému UID byl přístup odmítnut.
- Jednorázový askpass s testovacím heslem: chybný nonce odmítnut, správný právě jednou, opakování odmítnuto. Reálné nastavení mini bylo testováno existujícím SSH klíčem a již povolenou správou přes sudo; skutečné přihlášení heslem nebylo prováděno.
- Odvolání vlastního přístupu potvrdil server a původní token byl následně odmítnut. Nové připojení a párování se podařilo obnovit.
- Vizuálně ověřeno hlavní okno na Studiu, vzdálené mini, přepnutí EN→CZ, červené Odebrat mini a zrušení potvrzení bez odebrání. Formulář byl otevřen a zrušen. AppKit renderovací smoke testy obou Maců prošly, včetně velikostí ikon 1×/2×, topologie a dostupného rozpadu. Nativní galerii přímo na mini nebylo možné vizuálně ověřit, protože není zapnuté Sdílení obrazovky; to se neměnilo.
- Podpisy aplikace a WidgetKit doplňku ověřeny na obou Macích. Ověřena instalovaná verze 54.

## Review Claude Opus 5.5

Skutečný model `claude-opus-5-5` byl konzultován před implementací ([SSH návrh](opus-onboarding-input.md), [root agent](opus-root-agent-input.md)). Následovala dvě kola [review 1](opus-review1.md) a [review 2](opus-review2.md), opravy, [závěrečný audit](opus-final.md), [vyjasnění omezeného zápisu do lokálního socketu](opus-writer.md) a [audit opravy aktualizace](opus-upgrade.md). Závěr posledního auditu: žádný zbývající P0/P1, „Ship it.“

Zapracováno zejména: root shell bez uživatelských startup souborů, soukromé root kopie ověřené hashí, obnova ostatních per-UID agentů po změně sdílených binárek, přesné chybové kódy, rušení spojování bez dodatečného přidání hostitele, omezení SIGPIPE a životnosti subprocessů, ochrana před starým procesem při aktualizaci, omezení instalačních záloh a ladicího zápisu widgetů.

## Praktická omezení

WidgetKit určuje četnost obnovování snímků; nativní widgety neslibují 4 Hz. GPU má skutečné souhrnné vytížení, teplotu a rolling historii; ověřený zdroj pro jednotlivá GPU jádra nebo procesy není k dispozici. Ktrace je experimentální soukromé ABI omezené na Darwin 27.2.0 a 25.6.0; ostatní systémy zachovají základní čítače. Build je lokální ad hoc bez Developer ID/notarizace. Žádný 24hodinový test ani skutečný systémový spánek nebyl prováděn. Procesový CPU čas není měřením podílu produkovaného tepla.

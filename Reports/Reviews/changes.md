# Dvě kola review a oprav

Obě review provedl skutečný model `claude-opus-5-5` přes místní Claude Code. Soubory JSON vedle tohoto dokumentu obsahují potvrzení `modelUsage`, výsledek a `is_error: false`. První review trvalo 519 s, druhé 164 s. Claude dostal zdrojové soubory a naměřený kontext; neměl nástroje pro změny projektu. Opravy provedl Codex, po každém kole vznikl nový release build a instalace.

## První kolo → build 2

| Připomínka | Výsledek |
|---|---|
| Ověřit release a odlišit CPU od čekání na čidla | Release byl použit od prvního buildu. Doplněny thread-CPU časy SMC, GPU, systému, dekódování, ingestu a kreslení. |
| JSON a alokace řetězcových klíčů | Binární protokol s rámováním, verzí, kontrolou mezí a internováním jmen uvnitř rámce. Typovaný OwnerKey. |
| Kopírování 36 map při každém vzorku | Stav agregace zůstal na sériové frontě. UI dostává souhrny a rozpad pouze vybraného jádra. |
| Dlouhodobá paměť pod procesovým churnem | Omezený otevřený interval; uzavřené intervaly drží 12 největších aplikací a explicitní Ostatní, součty zůstávají celé. |
| Trvalé zastavení po chybě nebo hodině | Požadovaný stav, generační token, odmítání pozdních dat po stopu, opakování s omezeným zpožděním a trvalé odmítnutí nepodporované verze/oprávnění. |
| Sleep/wake, chybná návaznost intervalů | Uvolnění relace při sleep, nový základ a vyčištění historie při wake. Čtvrtsekundové rámce jsou zarovnané s 10s intervaly. |
| Náklady event hot path | Cache běžícího a IRQ vlastníka, záporná cache po rámci, čištění před naplněním tabulky, řidší čtení validačního času, rychlý převod Mach času a kolekce po 100 ms. |
| Opakované kreslení status views | Standardní NSStatusBarButton s předem rasterizovaným obrázkem. |
| EOF, SIGPIPE a konec aplikace | Řídicí roura, ignorování SIGPIPE a úklid při zavření/pádu. |
| Diagnostika a fallback procesy | Zápis po 30 s, procesové čítače jen při viditelném panelu, reset při změně režimu a odmítnutí dlouhého delta intervalu. |

## Druhé kolo → build 3

| Připomínka | Výsledek |
|---|---|
| Pozdní rámec znovu oživí proces již sloučený do Ostatní | Kompakce čeká na watermark nebo timeout. Nová malá aplikace v již zkompaktovaném intervalu se přičte k Ostatní. Testuje skutečná metoda merge. |
| Chybový restart obchází backoff, kumulativní čítač ho resetuje | Oddělený příznak odmítnutí a politika restartů. Reset až po 240 zdravých rámcích jedné relace; test 1/2/4/8/16/32/60 s. Úmyslný stop není chyba. |
| Čerstvost měřená až po čekání na frontě | Čas přijetí vzniká v I/O callbacku a předává se parseru. |
| Hodinové obnovení závislé na sudo timestampu | Pro tento Mac ověřeno existující NOPASSWD pravidlo. Nic se neměnilo. Obnovení zkoušeno přes stejnou cestu s kratší dobou. Pro distribuci zbývá standardní helper. |
| Nečitelný SMC typ | Typ a velikost se filtrují před zařazením do opakovaného čtení. |
| Zbytečná rasterizace a špatný vzhled menu ikon | Render klíč obsahuje kvantizované hodnoty a vzhled skutečného tlačítka. Shodné pixely se nevytvářejí znovu. |
| Textové alokace při kreslení | Cache fontů, stylů a barev; jednoduché sloupce se kreslí obdélníky. Panel se neobnovuje při zakrytí a při zavření se uvolní jeho okno. |
| Opakované callbacky na EOF | Oba readability handlery se při prázdných datech ihned vypnou. |
| Teplotní historie nekliká při zvoleném jádru | Společný seznam hit regionů se maže jednou na začátku draw. Ověřeno skutečným kliknutím v CUA. |
| Maximum teploty připisované staršímu intervalu | Střed skutečného odečtu určuje interval maxima. Průměr používá sample-and-hold mezi časovými značkami čidel. |

Nebylo převzato snížení vedlejších čidel na 1 Hz ani měření pouze malé sady teplot. Všechna zařazená čidla zůstala na 4 Hz, aby se zachovala požadovaná frekvence a význam maxima. To omezuje dosažitelnou režii. Rovněž nebyla omezena IRQ atribuce, protože by se změnil význam rozpadu času jádra. Doporučení na dvouhodinové testy a skutečné uspání se uvádějí jako zbývající validační práce, nikoli jako splněná měření.

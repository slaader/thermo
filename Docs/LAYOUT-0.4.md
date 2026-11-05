# Thermo 0.4 — aktuální rozhraní

Hlavní obsah je široký 980 bodů a vysoký 900 bodů. Na menší obrazovce se posouvá uvnitř nativního scroll view. Zavírání je standardním tlačítkem macOS. V hlavním okně není připnutí ani dropdown widgetů.

| Oblast | Obsah |
|---|---|
| Horní lišta | Mac, Přidat hostitele, CZ/EN, červené Odebrat {host} pouze pro vzdálený Mac |
| Stav pod lištou | host, rolling okno, počet CPU, četnost a stáří vzdálených dat |
| Tři karty | CPU obsazený čas / souhrn GPU / teplota čipu |
| Dvě skupiny CPU | skutečné názvy typů, jeden sloupec na jádro, barevné podíly procesů |
| Kontext | vybraný proces nebo vysvětlení barev, Všechny procesy |
| Čas a řazení | 1/5/10/30 s lokálně, 5 s pro vzdálená data, Podržet řazení, pokrytí |
| Procesy | proces a barva, živá hodnota, rolling hodnota, 60s graf, PID |
| Spodní stav | čidla/paměť lokálně, stav vzdáleného přenosu, četnost a stáří rozpadu |

Výběr procesu zvýrazňuje stejnou identitu PID+čas vzniku v jádrech; PID samotné se znovu používá. Kliknutí na jádro otevírá samostatný detail, rolling podíly a 10sekundovou historii. Kliknutí na historii vybere uzavřený časový interval. Detail GPU ukazuje ověřené souhrnné údaje a zřetelně uvádí nedostupnost zdroje pro jednotlivá jádra.

Přidat hostitele otevře nativní formulář hostname / uživatelské jméno / zabezpečené heslo. Text vysvětluje potřebu účtu správce a viditelnost procesů všech uživatelů. Heslo se neukládá. Cizí SSH klíč se potvrzuje podle otisku. Při dokončení se ověří příjem 5s živého měření a vybere nový Mac; Zrušit nedovolí pozdější automatické přidání.

Odebrání má nativní potvrzení se jménem Macu. Odvolává toto připojení, pokud je Mac dostupný, a odstraňuje místní položku. Cílovou aplikaci a její sběrač neodinstaluje. Lokální Mac zůstává vždy přítomný.

Nativní WidgetKit poskytuje S/M/L. Každý widget má vlastní UUID Macu a metriku Přehled / CPU / GPU / Teplota. Snímky mají viditelné stáří, po 40 minutách označení starých dat. Četnost určuje macOS; živá aplikace a vzdálený panel měří 4 Hz. Historický sloupec znamená 10 s, hodnoty vzdáleného snímku průměr za posledních 5 s v okamžiku pořízení.

[Ověření a naměřené hodnoty](../Reports/v0.4/verification.md), [snímek skutečného AppKit rendereru](../Reports/v0.4/ui-studio.png).

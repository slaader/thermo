# Thermo 0.2 — dodané rozložení

## Menu bar

Teplota 66 × 18 bodů: 5 historických sloupců po 10 s a aktuální číslo. CPU/GPU 30 × 18 bodů: nezávislé poloviny kruhu. CPU jádra `(počet × 4 + 4) × 18` bodů: jeden sloupec na jádro, po výběru procesu barevný podíl jeho rolling času. Všechny bitmapy respektují 1×/2× backing scale bez dvojitého zvětšování.

## Hlavní panel 980 × 866 bodů

| Svislá poloha | Obsah |
| --- | --- |
| 0–72 | Název, tepelný stav, Rozpad, Widgety na plochu, Připnout, Zavřít. |
| 84–211 | Teplota čipu včetně CPU/GPU čidel; obsazený CPU čas; samostatná GPU karta. |
| 223–389 | Dvě skupiny skutečné CPU topologie. M5 Ultra: 12 Super, 24 Performance. Popisky mají logické ID + 1, jejich pořadí nezaměňuje typ jader. |
| 397–422 | Vybraný proces se stálou barvou nebo legenda; zrušení výběru. |
| 429–458 | 1/10/30 s, Podržet řazení, oddělené časové a atribuční pokrytí. |
| 474–792 | Procesy: název, Živě, rolling ekvivalent jader, 60sekundový průběh, PID. Řazení kliknutím, obrácení dalším kliknutím, posun kolečkem. |
| 810–866 | RAM/SSD čidla, paměť, ventilátory a stav sběru. |

CPU bary zobrazují obsazený čas v rámci celé kapacity jádra. Bez výběru ukazují nejvýznamnější procesy; drobné se agregují. Výběr zvýrazní konkrétní PID + identitu procesu na všech jádrech. Neznámý čas je označený otazníkem a šrafováním. ≥ znamená minimum ze známého času. Rolling zůstává přesný i přes migraci vlákna mezi jádry.

Řazení se aktualizuje každých 5 sekund, čísla 4 Hz. Nad tabulkou se pořadí podrží automaticky; lze ho podržet i ručně. Hodnoty blízké o 0,02 ekvivalentu jádra mají stabilní pořadí. Každý sparkline má vlastní vertikální škálu; číselné sloupce jsou určeny pro porovnání procesů.

## Samostatné panely

| Panel | Velikost v bodech | Obsah |
| --- | --- | --- |
| CPU | 360 × 292 | Typy a všechna CPU jádra, sdílené rolling okno a výběr procesu. |
| GPU | 360 × 246 | Souhrnná zátěž, rolling hodnota, 10s historie. |
| Teplota | 360 × 246 | Čip, CPU/GPU teplota, stav, 10s historie. |
| Procesy | 440 × 320 | Posouvatelný kompaktní seznam s rolling hodnotou a výběrem procesu. |
| Detail jádra | 600 × 476 | Podíly CPU času a klikací 10s historie. Živě vrací aktuální rolling interval. |

Widgety sdílejí sběrač a stav. Mají vlastní pin, close a uloženou polohu, volné záhlaví pro přesun. Standardní úroveň je nad ikonami plochy; připnutí je nad běžnými okny. Reset pozic je v nabídce Thermo. Jde o živé panely aplikace, nikoli WidgetKit rozšíření s omezenou frekvencí aktualizace.

## Vykreslování a paměť

Každý viditelný canvas má znovu použitý CGBitmapContext ve formátu BGRA/sRGB v nativním rozlišení displeje. CALayer dostává hotový obraz bez animace; nativní ovládací prvky jsou samostatné subviews. To obchází naměřenou velkou grafickou režii přímého AppKit kreslení. Zavřené panely uvolní canvas a bitmapu; zakryté panely se nepřekreslují. Sběr 4 Hz pokračuje. Vlastníci a rolling rámce mají omezenou retenci, textový cache má limit 1,5 MB.

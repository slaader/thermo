# Oprava metrik widgetu — build 58

Nainstalováno na Studiu i mini, lokální podpis ad hoc ověřen. Nezměnily se sběrače, porty ani oprávnění. Původní měření CPU/teplot/GPU pokračuje 4 Hz.

## Příčina a oprava

Ve skutečné uložené konfiguraci WidgetKit i v timeline provideru vracel dosavadní parametr AppEnum metriku `overview`, přestože uživatel v editoru vybíral jiné metriky. Samotný vykreslovací kód měl pro každou metriku odlišné zobrazení. Přesná vnitřní příčina selhání uložení/deserializace původního AppEnum nebyla prokázána.

Nové pole `display` používá primitivní String s omezeným výběrem a jediným převodem na kanonickou metriku. Původní pole zůstává skryté pro kompatibilitu. Nové pole nemá implicitně vnucený výsledek; chybí-li, respektuje se původní konfigurace. Názvy voleb Přehled / CPU jádra / GPU / Teplota jsou neměnné uložené klíče. Resolver přijímá i anglické a původní interní hodnoty. Název metriky je nově přímo v záhlaví widgetu.

## Ověření

- Uživatel potvrdil: **„Ano, teplota se zobrazí“** po volbě Teplota a Done.
- Skutečná uložená konfigurace i finální timeline buildu 58 navíc obsahují `display=CPU jádra`, staré `metric=overview`, výslednou metriku `cpu` a `isPreview=false`. Explicitní volba přežila aktualizaci 56→58; prázdné staré konfigurace zůstaly Přehled. Reporty jsou uložené samostatně podle snapshot/timeline, aby náhled galerie nepřepsal důkaz konfigurace na ploše.
- Osm testů ThermoCore prošlo, včetně všech čtyř voleb metriky, přednosti explicitní volby, chybějící volby a kompatibilního fallbacku.
- Kontrola přenosu mezi Macy: 48 platných trace snímků / 12 s, 4,0008 Hz, 0 chyb součtů, 0 přechodů Offline. Telemetrické algoritmy se neměnily; celý minutový benchmark nebyl zbytečně opakován.
- Ladicí zápis a dotaz na konfigurace jsou běžně vypnuté. Ověřeno zapnutí i vypnutí přes preferences vlastního sandboxu, finálně `widgetDiagnostics=false`.
- Skutečný Claude Opus 5.5 provedl cílené review. Zapracováno zejména odstranění výchozí hodnoty, která by při migraci mohla přebít starší volbu. Neměnné čitelné String klíče jsou vědomý kompromis: u dřívějšího `IntentItem(UUID,title:name)` nativní editor zobrazoval samotné UUID. Závěrečné review označilo postup za přijatelný bez podstatné blokující chyby.
- Home Inventory i publikovaný katalog Services ověřují `studio-thermo` a `mini-thermo`, verze 0.4.0 build 58. Uloženy jsou pouze umístění přístupových údajů, žádné jejich hodnoty.

## Další návrhy

Čtyři nové widgety jsou návrhy, nikoli vydané funkce: [specifikace návrhů](../../Docs/WIDGET-VARIANTS-DRAFT.md). Náhledy používají ilustrační hodnoty. Zobrazení názvu Macu místo UUID v editoru zůstává samostatnou kosmetickou položkou; identita hostitele se neměnila.

Pro graf ve wattech byla na obou Macích ověřena dostupnost odhadů `cpu_power`, `gpu_power`, `ane_power`, `combined_power` z powermetrics. Textový výstup potvrzuje jednotky mW, pro UI se přepočtou na W. Nejde o TDP ani o příkon celého Macu ze zásuvky. Pole byla ověřena pouze krátkým čtením; v aplikaci nyní neběží nový trvalý power sampler. Při požadavku 250 ms byly skutečné intervaly na Studiu přibližně 299–321 ms, proto návrh příkonu počítá se samostatným 1Hz zdrojem a viditelnou kvalitou „odhad“, zachovávajícím ostatní sběr 4 Hz.

Nativní widgety nadále zobrazují snímky podle rozpočtu WidgetKit; Top procesy za 30 s znamená okno před pořízením snímku, nikoli třicetisekundovou periodu obnovy.

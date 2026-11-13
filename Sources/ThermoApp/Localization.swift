import AppKit
import ThermoCore

enum L {
 static var language:String{UserDefaults.standard.string(forKey:"language")=="en" ? "en":"cs"}
 static func set(_ language:String){UserDefaults.standard.set(language=="en" ? "en":"cs",forKey:"language");try? PrivateFiles.write(JSONEncoder().encode(language=="en" ? "en":"cs"),to:WidgetFiles.directory.appendingPathComponent("language.json"))}
 private static let cache=NSCache<NSString,NSString>()
 static func text(_ value:String)->String{
  guard language=="en" else{return value}
  if let existing=cache.object(forKey:value as NSString){return existing as String}
  var result=value
  for (cs,en) in translations{
   // "Proces" → "Process" must not turn an already English "Process" into "Processs".
   if en.count>cs.count,en.hasPrefix(cs){
    let rest=NSRegularExpression.escapedPattern(for:String(en.dropFirst(cs.count)))
    result=result.replacingOccurrences(of:NSRegularExpression.escapedPattern(for:cs)+"(?!"+rest+")",with:NSRegularExpression.escapedTemplate(for:en),options:.regularExpression)
   }else{result=result.replacingOccurrences(of:cs,with:en)}
  }
  cache.countLimit=1600;cache.totalCostLimit=600_000;cache.setObject(result as NSString,forKey:value as NSString,cost:(value.utf8.count+result.utf8.count)*2)
  return result
 }
 private static let translations:[(String,String)]=[
  ("¹ Jádra: 1,00 = 100 % jednoho jádra · grafy mají vlastní škálu · ≥ = známé minimum · kliknutí zvýrazní proces.","¹ Cores: 1.00 = 100% of one core · graphs use individual scales · ≥ = known minimum · click to highlight a process."),
  ("Klikni na proces · kolečko posouvá","Click a process · scroll to browse"),("CPU a GPU · aktualizace 4 Hz","CPU and GPU · 4 Hz updates"),
  ("Klikni pravým tlačítkem na plochu","Right-click the desktop"),("Upravit widgety","Edit Widgets"),
  ("Vytížení jednotlivých GPU jader: zdroj není dostupný","Per-core GPU load: no source available"),
  ("Barevné části = čas procesů · šedá = volná kapacita · ? = nepřiřazeno. Klikni na jádro pro detail.","Colors show process time · gray is idle · ? is unknown. Click a core for details."),
  ("Historie CPU čítačů · 10 s / sloupec · kliknutím vybereš rozpad","CPU history · 10 s per bar · click for process breakdown"),
  ("Interval ještě není uzavřený · historický rozpad zatím není dostupný","This interval is still open · historical breakdown is pending"),
  ("Obnoveno po restartu aplikace · rozpad procesů se neukládá","Restored after an app restart · the process breakdown is not saved"),
  ("Aktuální rozpad není dostupný. Historie zůstává k dispozici.","Live attribution is unavailable. History is retained."),
  ("rozpad po jádrech není dostupný","per-core attribution unavailable"),("stejná barva na všech jádrech","same color across all cores"),
  ("podíl celé kapacity jádra","share of full core capacity"),("Časové pokrytí","Time coverage"),("historický interval","historical interval"),
  ("Všechny procesy","All processes"),("Podržet řazení","Hold order"),("Přidat hostitele","Add host"),("Odebrat hostitele","Remove host"),
  ("Přidat Mac","Add Mac"),("Tento Mac nelze odebrat","This Mac cannot be removed"),("Hostitel","Host"),("tento Mac","this Mac"),
  ("Uživatelské jméno","Username"),("Heslo účtu","Account password"),("Připojit a nastavit","Connect and set up"),("Zrušit","Cancel"),("Odebrat","Remove"),
  ("CPU · OBSAZENÝ ČAS","CPU · BUSY TIME"),("TEPLOTA ČIPU","CHIP TEMPERATURE"),("OBSAZENÝ ČAS","BUSY TIME"),("PROCESY","PROCESSES"),
  ("Nejvyšší jádro:","Busiest core:"),("Nejvyšší", "Highest"),("Teplota GPU:","GPU temperature:"),("Teplota", "Temperature"),
  ("Nyní · čítače CPU · bez rozpadu","Live · CPU counters · no attribution"),("Bez rozpadu · čítače CPU nyní","No attribution · live counters"),
  ("historie 10 s","10 s history"),("rozpad aktivní","attribution active"),("rozpad před","attribution age"),("jader celkem","cores total"),
  ("CPU jader","CPU cores"),("CPU jádra","CPU cores"),(" jader"," cores"),("Jádro ","Core "),("jednoho jádra","of one core"),("Jádra:","Cores:"),
  ("Známý čas · 60 s","Known time · 60 s"),("řazení po","ranked every"),("podrženo","held"),("Sbírám první interval…","Collecting initial interval…"),
  ("Proces","Process"),("Živě","Live"),("nyní","live"),("přiřazeno","attributed"),("Nepřiřazeno","Unattributed"),("Nečinnost","Idle"),("Přerušení","Interrupts"),
  ("Ostatní procesy","Other processes"),("Ostatní aplikace","Other applications"),("Systém","System"),("Chybějící interval","Missing interval"),
  ("Načítání topologie…","Loading topology…"),("Načítání vybraného procesu…","Loading selected process…"),("Připojování…","Connecting…"),
  ("Stará data · čekání na hostitele","Stale data · waiting for host"),("Snímek pro widget · průměr 5 s","Widget snapshot · 5 s average"),
  ("průměr 5 s","5 s average"),("stáří ","age "),("V normě","Normal"),("Zvýšená teplota","Warm"),("Vysoká tepelná zátěž","High thermal load"),("Kritická tepelná zátěž","Critical thermal load"),
  ("Paměť ","Memory "),("ventilátory","fans"),("ot./min","RPM"),("Pokrytí","Coverage"),("rozpad nedostupný","attribution unavailable"),
  ("Přehled","Overview"),("Zavřít","Close"),("Hotovo","Done"),("Detail GPU","GPU details"),("detail jádra","core details"),("detail GPU","GPU details"),
  ("Otevřít Thermo","Open Thermo"),("Ukončit Thermo","Quit Thermo"),("Obnovit pozice oken","Reset window positions"),("Nativní widgety…","Native widgets…"),("Okno","Window"),
  ("Zapnout / vypnout rozpad tohoto Macu","Toggle this Mac’s attribution"),("Sběrač nelze spustit","Collector cannot start"),("Spouštění rozpadu…","Starting attribution…"),
  ("Rozpad: události plánovače · experimentální","Attribution: scheduler events · experimental"),("Čekání na aktuální rozpad…","Waiting for current attribution…"),("Rozpad je vypnutý","Attribution is off"),("Rozpad se spustí po otevření okna","Breakdown starts when a window opens"),
  ("Nyní","Live"),("Průměr","Average")
 ]
}

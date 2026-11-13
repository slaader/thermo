// Czech by default, English on request — the Mac's strings (Sources/ThermoApp/Localization.swift
// and the tr(cs,en) pairs in Views.swift, Settings.swift, AccountsUI.swift).

let language: "cs" | "en" = "cs";
const cache = new Map<string, string>();

export function setLanguage(value: string): boolean {
  const next = value === "en" ? "en" : "cs";
  if (next === language) return false;
  language = next;
  cache.clear();
  document.documentElement.lang = next;
  return true;
}
export const isEnglish = (): boolean => language === "en";
export const tr = (cs: string, en: string): string => (language === "en" ? en : cs);

/** Mac L.text: substring translation of Czech UI text, cached. */
export function text(value: string): string {
  if (language !== "en") return value;
  const hit = cache.get(value);
  if (hit !== undefined) return hit;
  let result = value;
  for (const [pattern, en] of patternsFor()) result = result.replace(pattern, en);
  if (cache.size > 1600) cache.clear();
  cache.set(value, result);
  return result;
}

// Whole-word matches only: the Mac's plain substring replace turns an already English "Process"
// into "Processs" (it contains "Proces").
const escape = (s: string): string => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
let compiled: [RegExp, string][] | undefined;
const patternsFor = (): [RegExp, string][] =>
  (compiled ??= translations.map(([cs, en]) => [new RegExp(`(?<![\\p{L}])${escape(cs)}(?![\\p{L}])`, "gu"), en.replace(/\$/g, "$$$$")]));

const translations: [string, string][] = [
  ["¹ Jádra: 1,00 = 100 % jednoho jádra · grafy mají vlastní škálu · ≥ = známé minimum · kliknutí zvýrazní proces.", "¹ Cores: 1.00 = 100% of one core · graphs use individual scales · ≥ = known minimum · click to highlight a process."],
  ["Klikni na proces · kolečko posouvá", "Click a process · scroll to browse"], ["CPU a GPU · aktualizace 4 Hz", "CPU and GPU · 4 Hz updates"],
  ["Vytížení jednotlivých GPU jader: zdroj není dostupný", "Per-core GPU load: no source available"],
  ["Barevné části = čas procesů · šedá = volná kapacita · ? = nepřiřazeno. Klikni na jádro pro detail.", "Colors show process time · gray is idle · ? is unknown. Click a core for details."],
  ["Historie CPU čítačů · 10 s / sloupec · kliknutím vybereš rozpad", "CPU history · 10 s per bar · click for process breakdown"],
  ["Interval ještě není uzavřený · historický rozpad zatím není dostupný", "This interval is still open · historical breakdown is pending"],
  ["Aktuální rozpad není dostupný. Historie zůstává k dispozici.", "Live attribution is unavailable. History is retained."],
  ["rozpad po jádrech není dostupný", "per-core attribution unavailable"], ["stejná barva na všech jádrech", "same color across all cores"],
  ["podíl celé kapacity jádra", "share of full core capacity"], ["Časové pokrytí", "Time coverage"], ["historický interval", "historical interval"],
  ["Všechny procesy", "All processes"], ["Podržet řazení", "Hold order"], ["Přidat hostitele", "Add host"], ["Odebrat hostitele", "Remove host"],
  ["Hostitel", "Host"], ["Uživatelské jméno", "Username"], ["Zrušit", "Cancel"], ["Odebrat", "Remove"],
  ["CPU · OBSAZENÝ ČAS", "CPU · BUSY TIME"], ["TEPLOTA ČIPU", "CHIP TEMPERATURE"], ["OBSAZENÝ ČAS", "BUSY TIME"], ["PROCESY", "PROCESSES"],
  ["Nejvyšší jádro:", "Busiest core:"], ["Nejvyšší", "Highest"], ["Teplota GPU:", "GPU temperature:"], ["Teplota", "Temperature"],
  ["Nyní · čítače CPU · bez rozpadu", "Live · CPU counters · no attribution"],
  ["historie 10 s", "10 s history"], ["rozpad aktivní", "attribution active"], ["jader celkem", "cores total"],
  ["CPU jader", "CPU cores"], ["CPU jádra", "CPU cores"], [" jader", " cores"], ["Jádro ", "Core "], ["jednoho jádra", "of one core"], ["Jádra:", "Cores:"],
  ["Známý čas · 60 s", "Known time · 60 s"], ["řazení po", "ranked every"], ["podrženo", "held"], ["Sbírám první interval…", "Collecting initial interval…"],
  ["Proces", "Process"], ["Živě", "Live"], ["nyní", "live"], ["přiřazeno", "attributed"], ["Nepřiřazeno", "Unattributed"], ["Nečinnost", "Idle"], ["Přerušení", "Interrupts"],
  ["Ostatní procesy", "Other processes"], ["Ostatní aplikace", "Other applications"], ["Systém", "System"],
  ["Načítání topologie…", "Loading topology…"], ["Načítání vybraného procesu…", "Loading selected process…"], ["Připojování…", "Connecting…"],
  ["průměr 5 s", "5 s average"], ["stáří ", "age "], ["V normě", "Normal"],
  ["Paměť ", "Memory "], ["ventilátory", "fans"], ["Pokrytí", "Coverage"], ["rozpad nedostupný", "attribution unavailable"],
  ["Přehled", "Overview"], ["Zavřít", "Close"], ["Hotovo", "Done"],
  ["Otevřít Thermo", "Open Thermo"], ["Ukončit Thermo", "Quit Thermo"], ["Okno", "Window"],
  ["Nyní", "Live"], ["Průměr", "Average"],
];

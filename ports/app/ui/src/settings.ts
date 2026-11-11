// Settings window: the Mac's tabs (Settings.swift, 0.12.1): Obecné, Hostitelé, Uživatelé a zařízení.
// Phase 1: sampling, language, glass, login item and tray icons work; hosts, accounts, the
// per-core breakdown switch and updates are laid out with the Mac strings but not wired yet.

import { api, applyChrome, inTauri, type AppSettings } from "./bridge";
import { setLanguage, tr } from "./i18n";
import { captionButtons, dragRegion, el, icons, segmented, svg } from "./widgets";

let settings: AppSettings = await api.getSettings();
setLanguage(settings.language);
if (!inTauri) document.documentElement.classList.add("preview");
applyChrome(settings);
type Tab = "general" | "hosts" | "users";
let tab: Tab = (new URLSearchParams(location.search).get("tab") as Tab) || "general";

const shell = el("div", { className: "settings" });
document.body.append(shell);

function check(label: string, checked: boolean, onChange: (v: boolean) => void, disabled = false): HTMLLabelElement {
  const input = el("input", { type: "checkbox", checked, disabled });
  input.addEventListener("change", () => onChange(input.checked));
  return el("label", { className: "check" }, input, el("span", { textContent: label }));
}
const note = (s: string) => el("p", { className: "note", textContent: s });
const h2 = (s: string) => el("h2", { textContent: s });
const save = (patch: Partial<AppSettings>) => void api.setSettings(patch);

function general(): HTMLElement {
  const pane = el("div", { className: "pane" });
  const language = el("select", { className: "picker" }, el("option", { value: "cs", textContent: "Čeština" }), el("option", { value: "en", textContent: "English" }));
  language.value = settings.language;
  language.addEventListener("change", () => save({ language: language.value }));
  const iconStyle = segmented([[tr("5 sloupců historie", "5 history columns"), false], [tr("aktuální číslo", "current number"), true]], settings.temperatureNumber, (v) => save({ temperatureNumber: v }));
  pane.append(
    h2(tr("Měření tohoto PC", "Sampling on this PC")),
    segmented([["4 Hz", 4], ["2 Hz", 2], ["1 Hz", 1]], settings.sampleHz, (v) => save({ sampleHz: v })),
    note(tr("Jak často toto PC měří CPU, GPU, teploty a paměť. Nižší = Thermo bere méně CPU. Rozpad procesů má vždy 4 Hz. Ostatní hostitelé mají vlastní nastavení; měření vybraného hostitele je vidět v řádku pod horní lištou.",
      "How often this PC measures CPU, GPU, temperatures and memory. Lower = less CPU for Thermo. The process breakdown always runs at 4 Hz. Other hosts have their own setting; the selected host's rate is shown in the line under the top bar.")),
    h2(tr("Jazyk", "Language")), language,
    note(tr("Platí pro okna i nabídku ikon v oznamovací oblasti.", "Applies to the windows and the notification-area menu.")),
    h2(tr("Vzhled", "Appearance")),
    check(tr("Průhledné pozadí (Mica)", "Translucent background (Mica)"), settings.glass, (v) => save({ glass: v })),
    note(tr("Vypnuto: neprůhledná okna a karty, jako glassDisabled na Macu. Tmavý a světlý vzhled se řídí systémem.", "Off: opaque windows and cards, like glassDisabled on the Mac. Dark and light follow the system.")),
    h2(tr("Ikony v oznamovací oblasti", "Notification-area icons")),
    el("div", { className: "row" },
      check(tr("Teplota", "Temperature"), settings.trayTemperature, (v) => save({ trayTemperature: v })),
      check(tr("CPU/GPU kruh", "CPU/GPU ring"), settings.trayLoad, (v) => save({ trayLoad: v })),
      check(tr("Všechna jádra", "All cores"), settings.trayCores, (v) => save({ trayCores: v }))),
    el("div", { className: "row" }, el("span", { textContent: tr("Ikona teploty:", "Temperature icon:") }), iconStyle),
    note(tr("Ikona teploty: 5 sloupců po 10 s na škále 40–100 °C, nebo aktuální teplota číslem (16 px ikona neunese obojí). Kruh: pravá polovina CPU, levá GPU, každá 0–100 %; tečkovaná polovina = údaj chybí. Jádra: jeden sloupec na logické CPU, CCD 0 nahoře, CCD 1 dole. Windows 11 nové ikony skrývá do přetečení – přetáhni je na hlavní panel.",
      "Temperature icon: 5 columns of 10 s on a 40–100 °C scale, or the current temperature as a number (a 16 px icon cannot hold both). Ring: right half CPU, left half GPU, each 0–100 %; a dotted half = no value. Cores: one column per logical CPU, CCD 0 on top, CCD 1 below. Windows 11 hides new icons in the overflow – drag them to the taskbar.")),
    h2(tr("Spuštění", "Startup")),
    check(tr("Spouštět Thermo po přihlášení", "Start Thermo when I sign in"), settings.autostart, (v) => void api.setAutostart(v)),
    note(tr("Thermo se spustí jen v oznamovací oblasti, bez okna (klíč Run v HKCU).", "Thermo starts in the notification area only, without a window (HKCU Run key).")),
    h2(tr("Rozpad po jádrech", "Per-core breakdown")),
    check(tr("Měřit rozpad pořád, i když se nikdo nedívá", "Keep measuring the breakdown when nobody is watching"), false, () => {}, true),
    note(tr("Vypnuto: rozpad (která aplikace běží na kterém jádru) se měří jen při otevřeném okně Thermo, tady nebo na jiném počítači. Zatím nepřipojeno – data dodává simulátor.",
      "Off: the breakdown (which app runs on which core) is measured only while a Thermo window is open, here or on another computer. Not wired yet – data comes from the simulator.")),
    h2(tr("Aktualizace", "Updates")),
    check(tr("Instalovat nové verze automaticky", "Install new versions automatically"), false, () => {}, true),
    check(tr("Moje ostatní počítače tu smí spustit aktualizaci", "Let my other computers start an update here"), true, () => {}, true),
    note(tr("Aktualizace přijdou s podepsaným instalátorem (fáze 3).", "Updates arrive with the signed installer (phase 3).")),
  );
  return pane;
}

function hosts(): HTMLElement {
  const pane = el("div", { className: "pane" });
  const table = el("table", { className: "grid" });
  table.append(el("tr", {}, ...[tr("Hostitel", "Host"), tr("Adresa", "Address"), "Thermo", tr("Stav", "Status"), ""].map((s) => el("th", { textContent: s }))));
  pane.append(
    el("h1", { textContent: tr("Počítače, které toto PC sleduje", "Computers this PC watches") }),
    note(tr("Přidaný hostitel se objeví ve výběru vlevo nahoře v hlavním okně. Odebráním se u něj, je-li dostupný, odvolá i přístup tohoto PC.",
      "An added host appears in the picker at the top left of the main window. Removing it also revokes this PC's access there, if it is reachable.")),
    el("div", { className: "row" },
      el("button", { className: "btn", type: "button", disabled: true, textContent: tr("Aktualizovat všechny…", "Update all…") }),
      el("div", { className: "spacer-flex" }),
      el("button", { className: "btn", type: "button", disabled: true, textContent: tr("＋ Přidat hostitele…", "＋ Add host…") })),
    el("div", { className: "card" }, table, el("div", { className: "empty", textContent: tr("Zatím žádný hostitel. Přidat Mac nebo PC s Thermo půjde ve fázi 2.", "No hosts yet. Adding a Mac or PC running Thermo arrives in phase 2.") })),
  );
  return pane;
}

function users(): HTMLElement {
  const pane = el("div", { className: "pane" });
  const table = el("table", { className: "grid" });
  table.append(el("tr", {}, ...[tr("Účet / zařízení", "Account / device"), tr("Vytvořeno / naposledy", "Created / last seen"), tr("Připojeno z", "Connected from"), ""].map((s) => el("th", { textContent: s }))));
  pane.append(
    el("h1", { textContent: tr("Účty pro připojení k tomuto PC", "Accounts for connecting to this PC") }),
    note(tr("Ostatní Thermo a Home Hub se k tomuto PC přihlásí jménem a heslem a dostanou token. Hesla se ukládají jen jako otisk (PBKDF2).",
      "Other Thermos and Home Hub sign in to this PC with a username and password and receive a token. Passwords are stored only as a hash (PBKDF2).")),
    el("div", { className: "card" },
      el("div", { className: "row" }, el("span", { textContent: tr("Otisk tohoto PC – ověř ho při přidávání hostitele", "This PC's fingerprint – compare it when adding the host") }), el("div", { className: "spacer-flex" }),
        el("button", { className: "btn small", type: "button", disabled: true, textContent: tr("Kopírovat", "Copy") })),
      el("div", { className: "placeholder", textContent: tr("Sdílení se zapne vytvořením prvního účtu", "Sharing turns on with the first account") })),
    el("div", { className: "row" }, el("div", { className: "spacer-flex" }), el("button", { className: "btn", type: "button", disabled: true, textContent: tr("＋ Přidat účet", "＋ Add account") })),
    el("div", { className: "card" }, table, el("div", { className: "empty", textContent: tr("Zatím žádný účet.\nVytvoř účet pro Home Hub nebo pro Thermo na jiném počítači.", "No accounts yet.\nCreate one for Home Hub or for Thermo on another computer.") })),
  );
  return pane;
}

function render(): void {
  const bar = el("div", { className: "titlebar" }, el("span", { className: "title", textContent: tr("Thermo · Nastavení", "Thermo · Settings") }), el("div", { className: "spacer" }), captionButtons({ maximize: false }));
  dragRegion(bar);
  const tabs = el("div", { className: "tabs" });
  const entries: [Tab, string, string][] = [["general", tr("Obecné", "General"), icons.gear], ["hosts", tr("Hostitelé", "Hosts"), icons.host], ["users", tr("Uživatelé a zařízení", "Users & devices"), icons.users]];
  for (const [id, title, icon] of entries) {
    const b = el("button", { type: "button", className: id === tab ? "on" : "" }, svg(icon), el("span", { textContent: title }));
    b.addEventListener("click", () => { tab = id; render(); });
    tabs.append(b);
  }
  const pane = tab === "general" ? general() : tab === "hosts" ? hosts() : users();
  shell.replaceChildren(bar, tabs, pane);
  document.title = tr("Thermo · Nastavení", "Thermo · Settings");
}
render();

await api.onSettings((next) => {
  const languageChanged = setLanguage(next.language);
  const changed = JSON.stringify(next) !== JSON.stringify(settings);
  settings = next;
  applyChrome(next);
  if (languageChanged || changed) {
    const scroll = shell.querySelector(".pane")?.scrollTop ?? 0;
    render();
    const pane = shell.querySelector(".pane");
    if (pane) pane.scrollTop = scroll;
  }
});
requestAnimationFrame(() => void api.ready());

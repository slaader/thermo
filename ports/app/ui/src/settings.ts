// Settings window: the Mac's tabs (Settings.swift, 0.12.1): Obecné, Hostitelé, Uživatelé a zařízení.
// Hosts = HostForm.swift + Settings → Hosts (sign in with the fingerprint confirmation, remove);
// Users & devices = AccountsUI.swift (accounts, devices per account, change password, sign out).
// Updates (phase 3b): check now (asks before installing), automatic installs, remote requests, feed.

import { api, applyChrome, inTauri, type AccountRow, type AppSettings, type HostsState, type SharingState, type UpdateState } from "./bridge";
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
    check(tr("Spustit při přihlášení", "Start at sign-in"), settings.autostart, (v) => void api.setAutostart(v)),
    note(tr("Thermo se spustí jen v oznamovací oblasti, bez okna (klíč Run v HKCU).", "Thermo starts in the notification area only, without a window (HKCU Run key).")),
    h2(tr("Rozpad po jádrech", "Per-core breakdown")),
    check(tr("Měřit rozpad pořád, i když se nikdo nedívá", "Keep measuring the breakdown when nobody is watching"), settings.traceAlways, (v) => save({ traceAlways: v }), settings.source === "simulator"),
    note(tr("Vypnuto: rozpad (která aplikace běží na kterém jádru) se měří jen při otevřeném okně Thermo, tady nebo na jiném počítači, a ještě 15 s potom. Měří ho služba ThermoCollector (ETW); bez ní běží jen čítače CPU.",
      "Off: the breakdown (which app runs on which core) is measured only while a Thermo window is open, here or on another computer, and for 15 s after. The ThermoCollector service measures it (ETW); without it only CPU counters run.")),
    h2(tr("Sdílení měření", "Shared measurements")),
    check(tr("Posílat příkon (RAPL + GPU) a rozpočet paměti GPU ostatním počítačům", "Send power (RAPL + GPU) and the GPU memory budget to other computers"), settings.sendExtendedSources, (v) => save({ sendExtendedSources: v })),
    note(tr("Zapni až budou všechny Macy, které toto PC sledují, mít Thermo 0.15 nebo novější. Starší Thermo pro Mac takový snímek celý odmítne.",
      "Turn on once every Mac watching this PC runs Thermo 0.15 or newer. An older Thermo for Mac rejects such a snapshot entirely.")),
    h2(tr("Aktualizace", "Updates")),
    updateRow(),
    check(tr("Instalovat nové verze automaticky", "Install new versions automatically"), settings.autoUpdate, (v) => save({ autoUpdate: v })),
    note(tr("Kontrola 2 minuty po spuštění a pak každé 4 hodiny; zapnuto = nalezenou verzi nainstaluje bez ptaní. Verze, která neprošla kontrolou po instalaci, se vrátí a už se nenabídne.",
      "Checked 2 minutes after start, then every 4 hours; on = a newer version is installed without asking. A version that fails its check after the install is rolled back and not offered again.")),
    check(tr("Moje ostatní počítače tu smí spustit aktualizaci", "Let my other computers start an update here"), settings.remoteUpdates, (v) => save({ remoteUpdates: v })),
    note(tr("Centrum aktualizací na jiném počítači požádá toto PC o jeho vlastní kontrolu a instalaci (vlastní zdroj, klíče a pravidla).",
      "The update center on another computer asks this PC to run its own check and install (its own feed, keys and rules).")),
    check(tr("Moje ostatní počítače tu smí ukončovat moje procesy", "Let my other computers quit my processes here"), settings.remoteProcessControl, (v) => save({ remoteProcessControl: v }), settings.source === "simulator"),
    note(tr("Vypnuto (výchozí): žádost o ukončení procesu z jiného počítače se odmítne. Zapnuto: jen procesy uživatele, pod kterým běží Thermo, nikdy procesy jiných uživatelů, systému ani spuštěné jako správce; Windows potřebné procesy a Thermo nikdy. Toto PC si PID, čas spuštění i vlastníka ověří samo, zapíše to do thermo.log a ukáže v hlavním okně. Ukončit úlohu požádá okna aplikace o zavření; proces bez okna se tak neukončí, to umí jen Vynutit ukončení.",
      "Off (the default): a request from another computer to quit a process is refused. On: only processes of the user Thermo runs as, never another user's, the system's or ones running as administrator; never the processes Windows needs, or Thermo. This PC checks the PID, the start time and the owner itself, logs it in thermo.log and shows it in the main window. End Task asks the app's windows to close; a process without a window is not ended that way, only Force End does that.")),
    feedRow(),
  );
  return pane;
}

let updateState: UpdateState | null = null;
const updateLine = el("span", { className: "muted" });
function describeUpdate(u: UpdateState | null): string {
  if (!u) return "";
  const last = u.lastCheck?.checkedAt ? tr(` · naposledy ${new Date(u.lastCheck.checkedAt).toLocaleString()}`, ` · last ${new Date(u.lastCheck.checkedAt).toLocaleString()}`) : "";
  switch (u.state) {
    case "checking": return tr("Kontroluji aktualizace…", "Checking for updates…");
    case "available": return tr(`K dispozici: ${u.detail}`, `Available: ${u.detail}`);
    case "updating": return tr(`Aktualizuji na ${u.detail}…`, `Updating to ${u.detail}…`);
    case "error": return tr(`Chyba aktualizace: ${u.detail}`, `Update error: ${u.detail}`);
    default: return (u.feed ? tr("Zdroj: ", "Feed: ") + u.feed : tr("Aktualizace nejsou nastavené", "Updates are not configured")) + last;
  }
}
/** Settings → Hosts → Update Computers…: the update center in the main window (Mac 0.16). */
function updateComputersButton(): HTMLElement {
  const b = el("button", { className: "btn", type: "button", textContent: tr("Aktualizovat počítače…", "Update Computers…") });
  b.addEventListener("click", () => void api.centerShow());
  return b;
}
function updateRow(): HTMLElement {
  const button = el("button", { type: "button", textContent: updateState?.menu ?? tr("Zkontrolovat aktualizace…", "Check for Updates…") });
  button.disabled = updateState?.state === "checking" || updateState?.state === "updating";
  button.addEventListener("click", async () => { updateState = await api.updateCheck(); updateLine.textContent = describeUpdate(updateState); });
  updateLine.textContent = describeUpdate(updateState);
  return el("div", { className: "row" }, button, updateLine);
}
function feedRow(): HTMLElement {
  const input = el("input", { type: "text", className: "wide", value: settings.updateFeedURL ?? "", placeholder: tr("výchozí zdroj aktualizací", "default update feed") });
  input.addEventListener("change", () => save({ updateFeedURL: input.value.trim() }));
  return el("div", { className: "row" }, el("span", { textContent: tr("Zdroj (https:// nebo file://):", "Feed (https:// or file://):") }), input);
}
void api.updateState().then((u) => { updateState = u; updateLine.textContent = describeUpdate(u); });
if (inTauri) {
  const { listen } = await import("@tauri-apps/api/event");
  await listen<UpdateState>("update-state", (e) => { updateState = e.payload; updateLine.textContent = describeUpdate(e.payload); });
}

const status = el("p", { className: "note status" });
function say(textValue: string, error = false): void { status.textContent = textValue; status.classList.toggle("error", error); }
const errorText = (e: unknown): string => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));

function relative(time?: number | null): string {
  if (!time) return tr("zatím nikdy", "never yet");
  const d = Math.max(0, Date.now() / 1000 - time);
  if (d < 60) return tr("právě teď", "just now");
  if (d < 3600) { const m = Math.floor(d / 60); return tr(`před ${m} min`, `${m} min ago`); }
  if (d < 86400) { const h = Math.floor(d / 3600); return tr(`před ${h} h`, `${h} h ago`); }
  if (d < 172800) return tr("včera", "yesterday");
  if (d < 14 * 86400) { const n = Math.floor(d / 86400); return tr(`před ${n} dny`, `${n} days ago`); }
  const w = Math.floor(d / (7 * 86400)); return tr(`před ${w} týdny`, `${w} weeks ago`);
}

// MARK: Hosts (HostForm.swift: sign in to Thermo on the other computer with a Thermo account)
let hostsState: HostsState | undefined;
interface PendingPin { address: string; pin: string; fingerprint: string }
let pending: PendingPin | undefined;
let adding = false;

function hosts(): HTMLElement {
  const pane = el("div", { className: "pane" });
  const table = el("table", { className: "grid" });
  table.append(el("tr", {}, ...[tr("Hostitel", "Host"), tr("Adresa", "Address"), "Thermo", tr("Stav", "Status"), ""].map((x) => el("th", { textContent: x }))));
  const list = hostsState?.hosts ?? [];
  for (const h of list) {
    const remove = el("button", { className: "btn small danger", type: "button", textContent: tr("Odebrat", "Remove") });
    remove.addEventListener("click", () => {
      const ok = confirm(tr(`Odebrat ${h.name}?\n\nHostitel bude odebrán z této aplikace. Je-li dostupný, odvolá se i přístup tohoto připojení. Sběrač na druhém počítači zůstane spuštěný.`,
        `Remove ${h.name}?\n\nThe host will be removed from this app. If reachable, Thermo will also revoke this connection's access. The collector on the other computer keeps running.`));
      if (!ok) return;
      remove.disabled = true; say(tr("Odebírám…", "Removing…"));
      api.hostRemove(h.hostID).then((r) => { say(r.revoked ? tr(`${h.name} odebrán; přístup odvolán.`, `${h.name} removed; access revoked.`) : tr(`${h.name} odebrán (nedostupný – token tam zůstává platný).`, `${h.name} removed (unreachable – its token stays valid there).`)); return reloadHosts(); })
        .catch((e) => { remove.disabled = false; say(errorText(e), true); });
    });
    const version = h.appVersion ? `${h.appVersion}${h.appBuild ? ` (${h.appBuild})` : ""}` : "—";
    table.append(el("tr", {}, el("td", { textContent: h.name }), el("td", { textContent: h.hostname }), el("td", { textContent: version }),
      el("td", { className: h.connected ? "ok" : "muted", textContent: (h.connected ? "● " : "○ ") + (h.state || "—") }), el("td", { className: "actions" }, remove)));
  }
  // The add form (Mac: Přidat hostitele… sheet).
  const form = el("div", { className: "card form" });
  const address = el("input", { type: "text", placeholder: "192.168.50.10", value: pending?.address ?? "" });
  const username = el("input", { type: "text", placeholder: tr("účet vytvořený v Thermo na druhém počítači", "account created in Thermo on the other computer") });
  const password = el("input", { type: "password", placeholder: tr("heslo účtu Thermo", "Thermo account password") });
  const connect = el("button", { className: "btn primary", type: "button", textContent: pending ? tr("Důvěřovat a připojit", "Trust and connect") : tr("Připojit", "Connect") });
  const cancel = el("button", { className: "btn", type: "button", textContent: tr("Zrušit", "Cancel") });
  const field = (label: string, input: HTMLElement) => el("label", { className: "field" }, el("span", { textContent: label }), input);
  form.append(
    el("h2", { textContent: tr("Připojit další počítač v místní síti", "Connect another computer on your network") }),
    field(tr("Adresa (IP nebo název)", "Address (IP or name)"), address),
    field(tr("Uživatelské jméno", "Username"), username),
    field(tr("Heslo", "Password"), password),
    note(tr("Účet vytvoříš na druhém počítači v Thermo → Uživatelé a zařízení. Při prvním připojení se zobrazí otisk; heslo se odešle až po jeho potvrzení. Heslo se neukládá, uloží se jen token.",
      "Create the account on the other computer in Thermo → Users & devices. On first connect its fingerprint is shown; the password is sent only after you confirm it. The password is not saved, only a token.")));
  if (pending) {
    form.append(el("div", { className: "pin" },
      el("strong", { textContent: tr("Důvěřovat tomuto počítači?", "Trust this computer?") }),
      el("div", { className: "mono", textContent: `${pending.address}\n${pending.fingerprint}` }),
      note(tr("Porovnej s otiskem v Thermo na druhém počítači → Uživatelé a zařízení (Mac: Nastavení → Uživatelé).", "Compare with the fingerprint in Thermo on the other computer → Users & devices (Mac: Settings → Users)."))));
  }
  form.append(el("div", { className: "row" }, el("div", { className: "spacer-flex" }), cancel, connect));
  cancel.addEventListener("click", () => { pending = undefined; adding = false; password.value = ""; say(""); render(); });
  connect.addEventListener("click", () => {
    const host = address.value.trim(), user = username.value.trim().toLowerCase(), secret = password.value;
    if (!host || !user || !secret) { say(tr("Zkontroluj adresu, uživatelské jméno a heslo.", "Check the address, username and password."), true); return; }
    connect.disabled = true;
    if (!pending || pending.address !== host) {
      // Step 1: read the fingerprint; nothing is sent.
      say(tr("Čtu otisk…", "Reading the fingerprint…"));
      api.hostFetchPin(host).then((r) => {
        if (r.changed) { say(tr("Otisk se změnil. Připojení bylo zastaveno, heslo nebylo odesláno.", "The fingerprint changed. Connection stopped; the password was not sent."), true); connect.disabled = false; return; }
        pending = { address: host, pin: r.pin, fingerprint: r.fingerprint };
        const keep = { u: username.value, p: password.value };
        say(""); render();
        const pane2 = shell.querySelector<HTMLElement>(".form");
        const inputs = pane2?.querySelectorAll("input");
        if (inputs && inputs.length >= 3) { (inputs[1] as HTMLInputElement).value = keep.u; (inputs[2] as HTMLInputElement).value = keep.p; }
      }).catch((e) => { say(errorText(e), true); connect.disabled = false; });
      return;
    }
    // Step 2: the user confirmed this pin; the password goes only over a connection to it.
    say(tr("Přihlašuji…", "Signing in…"));
    const pin = pending.pin;
    api.hostAdd(host, pin, user, secret).then((r) => {
      password.value = ""; pending = undefined; adding = false;
      say(tr(`${r.name} přidán. Najdeš ho ve výběru hostitele v hlavním okně.`, `${r.name} added. It is in the host picker of the main window.`));
      return reloadHosts();
    }).catch((e) => { password.value = ""; say(errorText(e), true); connect.disabled = false; });
  });
  const add = el("button", { className: "btn", type: "button", textContent: tr("＋ Přidat hostitele…", "＋ Add host…"), disabled: hostsState?.canShare === false });
  add.addEventListener("click", () => { adding = true; render(); });
  pane.append(
    el("h1", { textContent: tr("Počítače, které toto PC sleduje", "Computers this PC watches") }),
    note(tr("Přidaný hostitel se objeví ve výběru vlevo nahoře v hlavním okně. Odebráním se u něj, je-li dostupný, odvolá i přístup tohoto PC.",
      "An added host appears in the picker at the top left of the main window. Removing it also revokes this PC's access there, if it is reachable.")),
    el("div", { className: "row" },
      updateComputersButton(),
      el("div", { className: "spacer-flex" }), add),
    el("div", { className: "card" }, table, list.length ? "" : el("div", { className: "empty", textContent: tr("Zatím žádný hostitel. Přidej Mac nebo PC s Thermo.", "No hosts yet. Add a Mac or PC running Thermo.") })),
    adding || pending ? form : "", status);
  return pane;
}
async function reloadHosts(): Promise<void> { hostsState = await api.hosts(); if (tab === "hosts") render(); }

// MARK: Users & devices (AccountsUI.swift)
let sharingState: SharingState | undefined;
type Mode = { kind: "none" } | { kind: "add" } | { kind: "change"; name: string };
let mode: Mode = { kind: "none" };
const expanded = new Set<string>();

function users(): HTMLElement {
  const pane = el("div", { className: "pane" });
  const st = sharingState;
  const accounts = st?.accounts ?? [];
  const real = accounts.filter((a) => !a.orphan);
  const copy = el("button", { className: "btn small", type: "button", textContent: tr("Kopírovat", "Copy"), disabled: !st?.fingerprint });
  copy.addEventListener("click", () => { void navigator.clipboard?.writeText((st?.fingerprint ?? "").replace(/\n/g, " ")); say(tr("Otisk zkopírován.", "Fingerprint copied.")); });
  const sharingLine = el("div", { className: "row" },
    check(tr("Sdílet toto PC v místní síti (TCP 49286)", "Share this PC on the local network (TCP 49286)"), !!st?.enabled, (v) => {
      api.setSharing(v).then((next) => { sharingState = next; render(); }).catch((e) => say(errorText(e), true));
    }, !st || !!st.unavailable),
    el("span", { className: st?.running ? "ok" : "muted", textContent: st?.running ? tr(`● Sdílení zapnuté · ${st.connections} připojení teď`, `● Sharing on · ${st.connections} connections now`) : (accounts.length ? tr("○ Sdílení vypnuté", "○ Sharing off") : tr("○ Sdílení se zapne vytvořením prvního účtu", "○ Sharing turns on with the first account")) }));
  const add = el("button", { className: "btn", type: "button", textContent: tr("＋ Přidat účet", "＋ Add account"), disabled: !!st?.unavailable });
  add.addEventListener("click", () => { mode = { kind: "add" }; say(""); render(); });
  const table = el("table", { className: "grid" });
  table.append(el("tr", {}, ...[tr("Účet / zařízení", "Account / device"), tr("Vytvořeno / naposledy", "Created / last seen"), tr("Zařízení", "Devices"), tr("Připojeno z", "Connected from"), ""].map((x) => el("th", { textContent: x }))));
  for (const a of accounts) rows(table, a);
  pane.append(
    el("h1", { textContent: tr("Účty pro připojení k tomuto PC", "Accounts for connecting to this PC") }),
    note(tr("Ostatní Thermo a Home Hub se k tomuto PC přihlásí jménem a heslem a dostanou token. Hesla se ukládají jen jako otisk (PBKDF2).",
      "Other Thermos and Home Hub sign in to this PC with a username and password and receive a token. Passwords are stored only as a hash (PBKDF2).")),
    el("div", { className: "card" },
      el("div", { className: "row" }, el("span", { className: "muted", textContent: tr("Otisk tohoto PC – ověř ho při přidávání hostitele", "This PC's fingerprint – compare it when adding the host") }), el("div", { className: "spacer-flex" }), copy),
      el("div", { className: "mono", textContent: st?.fingerprint ?? (st?.unavailable ? tr("Sdílení není v tomto režimu dostupné (simulátor).", "Sharing is not available in this mode (simulator).") : "—") })),
    sharingLine,
    el("div", { className: "row" }, el("strong", { textContent: tr(`Účty (${real.length})`, `Accounts (${real.length})`) }), el("div", { className: "spacer-flex" }), add),
    el("div", { className: "card" }, table, accounts.length ? "" : el("div", { className: "empty", textContent: tr("Zatím žádný účet.\nVytvoř účet pro Home Hub nebo pro Thermo na jiném počítači.", "No accounts yet.\nCreate one for Home Hub or for Thermo on another computer.") })),
    mode.kind !== "none" ? accountForm(accounts) : "", status);
  return pane;
}

function rows(table: HTMLTableElement, a: AccountRow): void {
  const open = expanded.has(a.username);
  const toggle = el("button", { className: "disclosure", type: "button", textContent: a.devices.length ? (open ? "▾" : "▸") : "" });
  toggle.addEventListener("click", () => { if (open) expanded.delete(a.username); else expanded.add(a.username); render(); });
  const live = a.devices.filter((d) => d.addresses.length).length;
  if (a.orphan) {
    table.append(el("tr", {}, el("td", {}, toggle, el("strong", { className: "warn", textContent: tr("Bez účtu", "Without account") })), el("td"), el("td", { className: "muted", textContent: String(a.devices.length) }),
      el("td", { className: live ? "ok" : "muted", textContent: live ? `● ${live}` : "—" }), el("td")));
  } else {
    const change = el("button", { className: "btn small", type: "button", textContent: tr("Změnit heslo", "Change password") });
    change.addEventListener("click", () => { mode = { kind: "change", name: a.username }; say(""); render(); });
    const remove = el("button", { className: "btn small danger", type: "button", textContent: tr("Odebrat", "Remove") });
    remove.addEventListener("click", () => {
      if (!confirm(tr(`Odebrat účet ${a.username}?\n\nPřístup ztratí všechna zařízení přihlášená tímto účtem (${a.devices.length}). Připojení okamžitě skončí.`,
        `Remove account ${a.username}?\n\nAll devices signed in with this account (${a.devices.length}) lose access. Their connections end immediately.`))) return;
      api.removeAccount(a.username).then(() => { say(tr(`Účet ${a.username} byl odebrán.`, `Account ${a.username} was removed.`)); if (mode.kind === "change" && mode.name === a.username) mode = { kind: "none" }; return reloadSharing(); })
        .catch(() => say(tr("Účet nelze odebrat.", "The account could not be removed."), true));
    });
    table.append(el("tr", {}, el("td", {}, toggle, el("strong", { textContent: a.username })), el("td", { className: "muted", textContent: new Date(a.created * 1000).toLocaleDateString() }),
      el("td", { className: "muted", textContent: String(a.devices.length) }), el("td", { className: live ? "ok" : "muted", textContent: live ? tr("● ano", "● yes") : "—" }),
      el("td", { className: "actions" }, change, remove)));
  }
  if (!open) return;
  for (const d of a.devices) {
    const why = d.note ? " · " + (d.note === "pairing" ? tr("párovací soubor", "pairing file") : tr(`smazaný účet ${d.note.slice(8)}`, `removed account ${d.note.slice(8)}`)) : "";
    const out = el("button", { className: "btn small danger", type: "button", textContent: tr("Odebrat", "Remove") });
    out.addEventListener("click", () => {
      const msg = a.orphan ? tr("Zařízení ztratí přístup. Znovu se připojí jen přes účet.", "The device loses access. It can only reconnect with an account.")
        : tr(`Zařízení ztratí přístup a musí se znovu přihlásit heslem účtu ${a.username}. Ostatní zařízení zůstanou přihlášená.`, `The device loses access and must sign in again with the ${a.username} password. Other devices stay signed in.`);
      if (!confirm(tr(`Odebrat zařízení ${d.label}?`, `Remove device ${d.label}?`) + "\n\n" + msg)) return;
      api.revokeDevice(d.tokenHash).then((ok) => { say(ok ? tr(`Zařízení ${d.label} bylo odebráno.`, `Device ${d.label} was removed.`) : tr("Zařízení nelze odebrat.", "The device could not be removed."), !ok); return reloadSharing(); })
        .catch(() => say(tr("Zařízení nelze odebrat.", "The device could not be removed."), true));
    });
    const connected = d.addresses.length > 0;
    table.append(el("tr", { className: "device" }, el("td", { className: d.note ? "muted indent" : "indent", textContent: d.label + why }),
      el("td", { className: "muted", textContent: connected ? tr("teď", "now") : relative(d.lastSeen) }), el("td"),
      el("td", { className: connected ? "ok" : "muted", textContent: connected ? "● " + d.addresses.join(", ") : "—" }), el("td", { className: "actions" }, out)));
  }
}

function accountForm(accounts: AccountRow[]): HTMLElement {
  const form = el("div", { className: "card form" });
  const changing = mode.kind === "change" ? mode.name : undefined;
  const username = el("input", { type: "text", placeholder: "homehub", value: changing ?? "", disabled: !!changing });
  const password = el("input", { type: "password" });
  const confirmField = el("input", { type: "password" });
  const submit = el("button", { className: "btn primary", type: "button", textContent: changing ? tr("Změnit heslo", "Change password") : tr("Vytvořit účet", "Create account") });
  const cancel = el("button", { className: "btn", type: "button", textContent: tr("Zrušit", "Cancel") });
  const field = (label: string, input: HTMLElement, hint?: string) => el("label", { className: "field" }, el("span", { textContent: label }), input, hint ? el("small", { className: "muted", textContent: hint }) : "");
  const count = changing ? accounts.find((a) => a.username === changing)?.devices.length ?? 0 : 0;
  form.append(
    el("h2", { textContent: changing ? tr(`Změnit heslo – ${changing}`, `Change password – ${changing}`) : tr("Nový účet", "New account") }),
    field(tr("Uživatelské jméno", "Username"), username, changing ? undefined : tr("Malá písmena, číslice, . _ - (nejvýše 32)", "Lowercase letters, digits, . _ - (max 32)")),
    el("div", { className: "two" },
      field(changing ? tr("Nové heslo (nejméně 8 znaků)", "New password (at least 8 characters)") : tr("Heslo (nejméně 8 znaků)", "Password (at least 8 characters)"), password),
      field(changing ? tr("Nové heslo znovu", "Confirm new password") : tr("Heslo znovu", "Confirm password"), confirmField)),
    note(changing ? tr(`Po změně se odhlásí všechna zařízení přihlášená účtem ${changing} (teď ${count}). Na nich je potřeba se přihlásit novým heslem.`, `After the change all devices signed in as ${changing} (now ${count}) are signed out and must sign in with the new password.`)
      : tr("Jeden účet může používat víc zařízení (service account). Každé dostane vlastní token, který jde odhlásit zvlášť.", "One account can be used by several devices (service account). Each gets its own token that can be signed out separately.")),
    el("div", { className: "row" }, el("div", { className: "spacer-flex" }), cancel, submit));
  cancel.addEventListener("click", () => { mode = { kind: "none" }; render(); });
  submit.addEventListener("click", () => {
    const name = username.value.trim().toLowerCase(), secret = password.value;
    if (!/^[a-z0-9._-]{1,32}$/.test(name)) { say(tr("Jméno: malá písmena, číslice, . _ - (nejvýše 32).", "Username: lowercase letters, digits, . _ - (max 32)."), true); return; }
    if ([...secret].length < 8 || [...secret].length > 256) { say(tr("Heslo musí mít 8–256 znaků.", "The password must have 8–256 characters."), true); return; }
    if (secret !== confirmField.value) { say(tr("Hesla se neshodují.", "Passwords do not match."), true); return; }
    const existed = accounts.some((a) => !a.orphan && a.username === name);
    if (!changing && existed) { say(tr(`Účet ${name} už existuje. Heslo změníš tlačítkem Změnit heslo v jeho řádku.`, `Account ${name} already exists. Use Change password in its row.`), true); return; }
    password.value = ""; confirmField.value = ""; submit.disabled = true; say(tr("Ukládám…", "Saving…"));
    api.setAccount(name, secret).then((r) => {
      mode = { kind: "none" }; expanded.add(name);
      say(r.existed ? tr("Heslo změněno; zařízení tohoto účtu byla odhlášena.", "Password changed; this account's devices were signed out.") : tr(`Účet ${name} je připravený. Sdílení je zapnuté.`, `Account ${name} is ready. Sharing is on.`));
      return reloadSharing();
    }).catch(() => { submit.disabled = false; say(tr("Účet nelze uložit (nejvýše 32 účtů).", "The account could not be saved (at most 32 accounts)."), true); });
  });
  return form;
}
async function reloadSharing(): Promise<void> { sharingState = await api.sharing(); if (tab === "users") render(); }

function render(): void {
  const bar = el("div", { className: "titlebar" }, el("span", { className: "title", textContent: tr("Thermo · Nastavení", "Thermo · Settings") }), el("div", { className: "spacer" }), captionButtons({ maximize: false }));
  dragRegion(bar);
  const tabs = el("div", { className: "tabs" });
  const entries: [Tab, string, string][] = [["general", tr("Obecné", "General"), icons.gear], ["hosts", tr("Hostitelé", "Hosts"), icons.host], ["users", tr("Uživatelé a zařízení", "Users & devices"), icons.users]];
  for (const [id, title, icon] of entries) {
    const b = el("button", { type: "button", className: id === tab ? "on" : "" }, svg(icon), el("span", { textContent: title }));
    b.addEventListener("click", () => { tab = id; say(""); render(); void refreshData(); });
    tabs.append(b);
  }
  const pane = tab === "general" ? general() : tab === "hosts" ? hosts() : users();
  // Keep what the user is typing: a periodic refresh does not rebuild an open form.
  shell.replaceChildren(bar, tabs, pane);
  document.title = tr("Thermo · Nastavení", "Thermo · Settings");
}
render();

async function refreshData(): Promise<void> {
  if (tab === "hosts") hostsState = await api.hosts();
  if (tab === "users") sharingState = await api.sharing();
  const typing = !!shell.querySelector(".form") && (mode.kind !== "none" || adding || !!pending);
  if (!typing && tab !== "general") render();
}
void refreshData();
setInterval(() => void refreshData(), 3000);
await api.onHosts((h) => { hostsState = h; if (tab === "hosts" && !adding && !pending) render(); });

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

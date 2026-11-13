// Main window: header (host picker, Settings…, CZ/EN, sampling, average window, caption buttons)
// over the dashboard canvas, scaled like the Mac ZoomView (logical 1200 pt wide, 0.6–1.75×).

import { api, applyChrome, inTauri, prefersDark, type AppSettings, type HostsState } from "./bridge";
import { DASHBOARD, Dashboard } from "./dashboard";
import { Painter, Theme } from "./draw";
import { setLanguage, text, tr } from "./i18n";
import { Presentation, type Selected } from "./model";
import { FocusWatch, NOTE_MS, goneNote, hostIsMac } from "./focusgone";
import { captionButtons, dragRegion, el, icons, segmented, svg } from "./widgets";
import { closeCenter, centerIsOpen, openCenter } from "./center";
import { ask, copyText, showMenu, showPanel } from "./popup";
import type { DetailsView, RunResult } from "./bridge";
import type { RowTarget } from "./dashboard";
import { ownerKey, parseWire, type CoreHistory, type SharedSnapshot } from "./wire";

const params = new URLSearchParams(location.search);
let settings: AppSettings = await api.getSettings();
if (params.get("lang")) settings.language = params.get("lang")!;
if (params.get("glass")) settings.glass = params.get("glass") !== "0";
setLanguage(settings.language);
if (!inTauri) document.documentElement.classList.add("preview");
applyChrome(settings);

// MARK: header
const bar = el("div", { className: "titlebar" });
const picker = el("select", { className: "picker", title: tr("Hostitel", "Host") });
const settingsButton = el("button", { className: "btn", type: "button" }, svg(icons.gear), el("span"));
settingsButton.addEventListener("click", () => void api.openWindow("settings"));
const language = segmented([["CZ", "cs"], ["EN", "en"]], settings.language, (v) => void api.setSettings({ language: v }));
const rateLabel = el("span", { className: "label" });
const rate = segmented([["4 Hz", 4], ["2 Hz", 2], ["1 Hz", 1]], settings.sampleHz, (v) => void api.setSettings({ sampleHz: v }));
const avgLabel = el("span", { className: "label" });
const windows = segmented([["1 s", 1], ["5 s", 5], ["10 s", 10], ["30 s", 30]], settings.windowSeconds, (v) => void api.setSettings({ windowSeconds: v }));
// The update icon (Mac 0.16): opens the update center; a dot while a newer version is known.
const updateButton = el("button", { className: "icon-btn update-btn", type: "button" }, svg(icons.update));
updateButton.addEventListener("click", () => { if (centerIsOpen()) closeCenter(); else void openCenter(updateButton, settings.platform); });
bar.append(picker, settingsButton, language, el("div", { className: "spacer" }), rateLabel, rate, avgLabel, windows, updateButton, captionButtons({ maximize: true }));
dragRegion(bar);
let hosts: HostsState = await api.hosts();
picker.addEventListener("change", () => {
  if (picker.value === "add") { picker.value = hosts.selected; void api.openWindow("settings"); return; }
  void api.selectHost(picker.value).then((h) => { hosts = h; texts(); });
});

// MARK: canvas + native controls over it
const stage = el("div", { id: "stage" });
const canvas = el("canvas");
const overlay = el("div", { id: "overlay" });
const hold = el("label", { className: "check" });
const holdBox = el("input", { type: "checkbox" });
const holdText = el("span");
hold.append(holdBox, holdText);
const allProcesses = el("button", { className: "btn small", type: "button" });
overlay.append(hold, allProcesses);
stage.append(canvas, overlay);
document.body.append(bar, stage);

const ctx = canvas.getContext("2d", { alpha: true })!;
const painter = new Painter(ctx);
const presentation = new Presentation();
let latest: SharedSnapshot | undefined;
let needsDraw = true;
const dash = new Dashboard(painter, { sort: "rolling", ascending: false, freeze: false }, {
  select: (sel) => select(sel),
  core: (id) => selectCore(id),
  changed: () => schedule(),
  pawnio: () => void api.openPawnIO(),
});
function versionLabel(): string {
  const ps = latest?.portStatus;
  const source = ps?.source === "remote"
    ? tr("vzdálený hostitel", "remote host") + (ps.appVersion ? ` · Thermo ${ps.appVersion}${ps.appBuild ? ` (build ${ps.appBuild})` : ""}` : "")
    : settings.source === "simulator" || !inTauri ? tr("simulátor", "simulator")
    : ps?.source === "service" ? tr("sběrač ThermoCollector", "ThermoCollector service")
    : ps?.source === "inProcess" ? tr("čítače bez služby", "counters, no service") : "…";
  return `Thermo ${settings.version} (${inTauri ? settings.platform : "preview"} · ${source})`;
}
dash.versionLabel = versionLabel();
dash.onRowGrow = () => layoutOverlay();

function texts(): void {
  settingsButton.lastElementChild!.textContent = tr("Nastavení…", "Settings…");
  updateButton.title = tr("Aktualizace Thermo…", "Thermo updates…");
  rateLabel.textContent = tr("měření", "sampling");
  avgLabel.textContent = tr("průměr", "average");
  holdText.textContent = text("Podržet řazení");
  allProcesses.textContent = text("Všechny procesy");
  const localName = (hosts.selected === "local" ? latest?.host.name : undefined) ?? hosts.local.name;
  picker.replaceChildren(
    el("option", { value: "local", textContent: `${localName} · ${tr("toto PC", "this PC")}` }),
    ...hosts.hosts.map((h) => el("option", { value: h.hostID, textContent: h.name })),
    el("option", { value: "add", textContent: tr("＋ Přidat hostitele…", "＋ Add host…") }));
  picker.value = hosts.hosts.some((h) => h.hostID === hosts.selected) ? hosts.selected : "local";
}
texts();

holdBox.addEventListener("change", () => { dash.state.freeze = holdBox.checked; refresh(); });
allProcesses.addEventListener("click", () => select(undefined));

function select(sel?: Selected): void {
  presentation.select(sel);
  void api.selectProcess(sel ? { pid: sel.pid, birth: sel.birth } : undefined);
  refresh();
}

let historyTimer: number | undefined;
async function loadCoreHistory(): Promise<void> {
  const id = presentation.selectedCore;
  if (id === undefined) return;
  const textValue = await api.coreHistory(id);
  if (textValue && presentation.selectedCore === id) { presentation.coreHistory = parseWire<CoreHistory>(textValue); refresh(); }
}
function selectCore(id?: number): void {
  presentation.selectedCore = id;
  presentation.coreHistory = undefined;
  clearInterval(historyTimer);
  if (id !== undefined) { void loadCoreHistory(); historyTimer = window.setInterval(() => void loadCoreHistory(), 5000); }
  refresh();
}

/** Re-derive the view from the last snapshot (selection or core changed) and redraw. */
function refresh(): void {
  if (latest) dash.update(presentation.view(withSelection(latest)));
  schedule();
}

/** The browser preview replays a fixture: pretend the source honoured the selection. */
function withSelection(s: SharedSnapshot): SharedSnapshot {
  const sel = presentation.selected;
  if (inTauri || !sel || s.selections.some((i) => ownerKey(i) === sel.key)) return s;
  return { ...s, selections: [{ pid: sel.pid, birth: sel.birth, kind: "application" }] };
}

// MARK: layout (ZoomView)
let zoom = 1, offsetX = 0, logicalHeight = DASHBOARD.height;
function layout(): void {
  const w = stage.clientWidth, h = stage.clientHeight;
  const contentH = DASHBOARD.height - DASHBOARD.header;
  zoom = Math.min(Math.max(Math.min(w / DASHBOARD.width, h / contentH), 0.6), 1.75);
  const lw = w / zoom;
  offsetX = Math.max(0, (lw - DASHBOARD.width) / 2);
  logicalHeight = h / zoom + DASHBOARD.header;
  const dpr = window.devicePixelRatio || 1;
  canvas.width = Math.round(w * dpr);
  canvas.height = Math.round(h * dpr);
  layoutOverlay();
  schedule();
}
function layoutOverlay(): void {
  overlay.style.height = `${logicalHeight}px`;
  overlay.style.transform = `translate(${offsetX * zoom}px, ${-DASHBOARD.header * zoom}px) scale(${zoom})`;
  const grow = dash.rowGrow;
  Object.assign(hold.style, { left: "880px", top: `${680 + grow}px`, height: "24px" });
  Object.assign(allProcesses.style, { left: "1036px", top: `${679 + grow}px`, width: "132px" });
}
new ResizeObserver(layout).observe(stage);

function schedule(): void {
  if (needsDraw) return;
  needsDraw = true;
  requestAnimationFrame(draw);
}
function draw(): void {
  needsDraw = false;
  const dpr = window.devicePixelRatio || 1;
  const theme = new Theme(prefersDark(), document.documentElement.classList.contains("glass"));
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  if (!theme.glass) { ctx.fillStyle = theme.background; ctx.fillRect(0, 0, canvas.width, canvas.height); }
  const s = dpr * zoom;
  ctx.setTransform(s, 0, 0, s, s * offsetX, -DASHBOARD.header * s);
  dash.render(theme, logicalHeight);
}

// MARK: input
function logical(e: MouseEvent): [number, number] {
  const r = canvas.getBoundingClientRect();
  return [(e.clientX - r.left) / zoom - offsetX, (e.clientY - r.top) / zoom + DASHBOARD.header];
}
let lastTip = "";
canvas.addEventListener("mousemove", (e) => {
  const [x, y] = logical(e);
  if (dash.pointerMove(x, y)) refresh();
  const tip = dash.tooltip(x, y);
  if (tip !== lastTip) { lastTip = tip; canvas.title = tip; }
  canvas.style.cursor = dash.isClickable(x, y) ? "pointer" : "default";
});
canvas.addEventListener("mouseleave", () => { if (dash.pointerLeave()) refresh(); });
canvas.addEventListener("contextmenu", (e) => {
  e.preventDefault();
  const [x, y] = logical(e);
  const target = dash.rowAt(x, y);
  if (target) void processMenu(e.clientX, e.clientY, target);
});
canvas.addEventListener("mousedown", (e) => { if (e.button === 0) { const [x, y] = logical(e); dash.click(x, y); } });
canvas.addEventListener("wheel", (e) => {
  const [x, y] = logical(e);
  if (dash.wheel(x, y, e.deltaY, e.deltaMode === 0)) { e.preventDefault(); schedule(); }
}, { passive: false });
addEventListener("keydown", (e) => {
  if (e.key !== "Escape") return;
  if (dash.coreID !== undefined) { dash.closeBubble(); schedule(); } else if (presentation.selected) select(undefined);
});
matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => { applyChrome(settings); schedule(); });

// MARK: data
/** The selected host has no data yet (Rust `Remotes::pending_json`): its name and state only. */
interface Pending { pending: true; host: { id: string; name: string }; portStatus?: { state?: string; stateEn?: string } }
function showPending(p: Pending): void {
  if (latest) { presentation.select(undefined); selectCore(undefined); presentation.coreHistory = undefined; }
  latest = undefined;
  dash.note = undefined;
  focusWatch.reset();
  const state = tr(p.portStatus?.state ?? "", p.portStatus?.stateEn ?? p.portStatus?.state ?? "") || tr("Připojování…", "Connecting…");
  dash.clear(`${p.host.name || tr("Hostitel", "Host")} · ${state}`);
  texts();
  schedule();
}
/** Drops a focus whose process ended (confirmed by its identity, after a grace) — see focusgone.ts. */
const focusWatch = new FocusWatch();
let noteTimer: number | undefined;
function watchFocus(s: SharedSnapshot): void {
  const v = dash.view;
  const f = v?.focus;
  const gone = !!f && v?.selectedReady === true && f.memoryState === "gone";
  const endedAt = focusWatch.observe(presentation.selected?.key, gone, performance.now(), Date.now());
  if (endedAt === undefined || !f) return;
  const en = settings.language === "en";
  dash.note = { text: goneNote(f.name, f.pid, endedAt, hostIsMac(s.host.os), en), until: performance.now() + NOTE_MS };
  select(undefined);
  clearTimeout(noteTimer);
  noteTimer = window.setTimeout(() => schedule(), NOTE_MS + 50);
}
function accept(textValue: string): void {
  const raw = parseWire<SharedSnapshot | Pending>(textValue);
  if ("pending" in raw && raw.pending) { showPending(raw); return; }
  const s = raw as SharedSnapshot;
  dash.pending = undefined;
  const hostChanged = s.host.id !== latest?.host.id || s.host.name !== latest?.host.name;
  if (hostChanged && latest) { presentation.select(undefined); selectCore(undefined); presentation.coreHistory = undefined; }
  latest = s;
  if (hostChanged) texts();
  dash.versionLabel = versionLabel();
  dash.update(presentation.view(withSelection(s)));
  watchFocus(s);
  schedule();
}
await api.onSettings((next) => {
  settings = next;
  const languageChanged = setLanguage(next.language);
  applyChrome(next);
  language.set(next.language); rate.set(next.sampleHz); windows.set(next.windowSeconds);
  const hostChanged = hosts.selected !== next.selectedHost;
  hosts.selected = next.selectedHost;
  // Another host: never keep showing the previous one's measurements until its data arrives.
  if (hostChanged && latest && latest.host.id !== next.selectedHost) {
    const name = hosts.hosts.find((h) => h.hostID === next.selectedHost)?.name ?? hosts.local.name;
    showPending({ pending: true, host: { id: next.selectedHost, name } });
  }
  if (languageChanged || hostChanged) texts();
  refresh();
});
await api.onHosts((h) => { hosts = h; texts(); });
if (!inTauri) { const first = await api.latest(); if (first) accept(first); }
await api.onSnapshot(accept);
needsDraw = false;
layout();

// MARK: process menu (Mac 0.16/0.17; entries and texts from crate::procmenu)
const NOTICE_MS = 8000;
let noticeTimer: number | undefined;
function notice(textValue: string): void {
  dash.note = { text: textValue, until: performance.now() + NOTICE_MS };
  schedule();
  clearTimeout(noticeTimer);
  noticeTimer = window.setTimeout(() => schedule(), NOTICE_MS + 50);
}
const uptime = (seconds: number): string => {
  if (!Number.isFinite(seconds) || seconds < 0) return "—";
  const s = Math.floor(seconds);
  if (s >= 86400) return `${Math.floor(s / 86400)} d ${Math.floor((s % 86400) / 3600)} h`;
  if (s >= 3600) return `${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} min`;
  return s >= 60 ? `${Math.floor(s / 60)} min` : `${s} s`;
};
function timeText(us: string): string {
  const ms = Number(us) / 1000;
  if (!Number.isFinite(ms) || ms <= 0) return "—";
  return `${new Date(ms).toLocaleString(settings.language === "en" ? "en-GB" : "cs-CZ")} · ${uptime((Date.now() - ms) / 1000)}`;
}
async function handle(r: RunResult, t: RowTarget, host: string): Promise<void> {
  if (r.notice) notice(r.notice);
  if (r.ask) { const id = await ask(r.ask); if (id) await run(id, t, host); }
  if (r.recheck) { const { ms, id } = r.recheck; window.setTimeout(() => void api.processRun(id, t.pid, t.birth, t.name, host).then((x) => handle(x, t, host)), ms); }
}
async function run(id: string, t: RowTarget, host: string): Promise<void> {
  await handle(await api.processRun(id, t.pid, t.birth, t.name, host), t, host);
}
async function details(t: RowTarget, host: string): Promise<void> {
  const v: DetailsView = await api.processDetails(t.pid, t.birth, t.name);
  if (v.gone) { if (v.notice) notice(v.notice); return; }
  const lines: [string, string][] = (v.lines ?? []).map(([k, value]) => [k, typeof value === "string" ? value : timeText(value.time)]);
  const row = t.row;
  if (row) {
    lines.push(["CPU", tr("živě", "live") + ` ${row.liveCores.toFixed(2)} · ` + (row.hasRolling ? row.rollingCores.toFixed(2) : "—") + tr(" jader", " cores")]);
    if (row.gpuPercent !== undefined) lines.push(["GPU", `${row.gpuPercent.toFixed(1)} %`]);
    if (host !== "local" && row.memoryBytes !== undefined) lines.push([tr("Paměť", "Memory"), `${(row.memoryBytes / 2 ** 30).toFixed(2)} GB`]);
  }
  const buttons = [{ label: tr("Kopírovat vše", "Copy All"), run: () => void copyText(lines.map(([k, x]) => `${k}: ${x}`).join("\n")) }];
  if (v.path) buttons.push({ label: tr("Otevřít umístění souboru", "Open File Location"), run: () => void run("reveal", t, host) });
  showPanel(v.title ?? t.name, lines, buttons);
}
async function processMenu(clientX: number, clientY: number, t: RowTarget): Promise<void> {
  const host = hosts.selected;
  const focused = presentation.selected?.key === t.key;
  const spec = await api.processMenu(t.pid, t.birth, t.name, t.kind, focused);
  showMenu(clientX, clientY, spec.title, spec.items, (item) => void (async () => {
    if (item.id === "details") return details(t, host);
    if (item.id === "highlight") { select(focused ? undefined : { key: t.key, pid: t.pid, birth: t.birth, name: t.name }); return; }
    const confirm = "confirm" in item ? item.confirm : undefined;
    const id = confirm ? await ask(confirm) : item.id;
    if (id) await run(id, t, host);
  })());
}
await api.onProcessNotice(notice);

// MARK: update center (also opened by the tray item and Settings)
await api.onOpenCenter(() => void openCenter(updateButton, settings.platform));
await api.onUpdateState((u) => updateButton.classList.toggle("has-update", u.state === "available"));
void api.updateState().then((u) => updateButton.classList.toggle("has-update", u.state === "available"));
if (await api.centerPending()) void openCenter(updateButton, settings.platform);

// Automation hook (screenshots, UI tests over the DevTools protocol): same effect as clicking.
Object.assign(globalThis, {
  thermoTest: {
    select(name: string | null): boolean {
      if (!name) { select(undefined); return true; }
      const owner = latest?.owners.find((o) => o.name === name && o.identity.kind === "application");
      if (owner) select({ key: ownerKey(owner.identity), pid: owner.identity.pid, birth: owner.identity.birth, name: owner.name });
      return !!owner;
    },
    core(id: number | null): void {
      if (id === null) { if (dash.coreID !== undefined) dash.closeBubble(); }
      else { dash.coreID = id; dash.selectedHistory = undefined; selectCore(id); }
      schedule();
    },
    history(offset: number): void { const h = dash.view?.history; if (h?.length) { dash.selectedHistory = h[Math.max(0, h.length - 1 - offset)].id; schedule(); } },
    /** Opens the right-click menu of the row with this process name (UI tests). */
    menu(name: string): boolean {
      const row = dash.view?.rolling.processes.find((p) => p.name === name);
      if (!row) return false;
      void processMenu(200, 200, { key: row.key, pid: row.pid, birth: row.birth, name: row.name, kind: "application", row });
      return true;
    },
    center(): void { void openCenter(updateButton, settings.platform); },
  },
});

// Preview states for screenshots: ?select=<name>&core=<n>&history=1
if (!inTauri) {
  const name = params.get("select"), core = params.get("core");
  setTimeout(() => {
    if (name && latest) {
      const owner = latest.owners.find((o) => o.name === name && o.identity.kind === "application");
      if (owner) select({ key: ownerKey(owner.identity), pid: owner.identity.pid, birth: owner.identity.birth });
    }
    if (core !== null) { dash.coreID = Number(core); selectCore(Number(core)); }
  }, 600);
}
requestAnimationFrame(() => void api.ready());

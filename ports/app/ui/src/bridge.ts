// Talks to the Rust side (Tauri commands and events). Outside Tauri (`npm run dev` in a browser)
// it replays a recorded simulator fixture (ui/dev/frames.json, see sim.rs record_dev_fixture), so
// the UI can be developed and screenshotted on any machine.

import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

export interface AppSettings {
  language: string; sampleHz: number; windowSeconds: number; glass: boolean;
  trayTemperature: boolean; trayLoad: boolean; trayCores: boolean; temperatureNumber: boolean;
  traceAlways: boolean; sendExtendedSources: boolean; selectedHost: string;
  autostart: boolean; platform: string; version: string; source: string;
  autoUpdate: boolean; remoteUpdates: boolean; remoteProcessControl: boolean; updateFeedURL: string;
}

/** What the right-click menu may offer (crate::process::process_menu). */
export interface ProcessMenuInfo {
  local: boolean;
  /** This PC: the simulator has no real processes. */
  unsupported?: boolean; alive?: boolean;
  name?: string; path?: string | null; commandLine?: string | null;
  hasWindow?: boolean; suspended?: boolean; ownedByUs?: boolean; elevated?: boolean; user?: string | null;
  /** notAProcess | protected | thermo | unverified */
  refusal?: string | null;
  /** Another host. */
  host?: string; platform?: string; supported?: boolean;
}
/** "Show details…" of a process of this PC (crate::process::process_details). */
export interface ProcessDetails {
  alive?: boolean; unsupported?: boolean;
  pid?: number; name?: string; parentPid?: number | null; parentName?: string | null;
  user?: string | null; elevated?: boolean | null; path?: string | null; commandLine?: string | null;
  started?: string; threads?: number; handles?: number; cpuSeconds?: number;
  privateWorkingSet?: number; workingSet?: number; suspended?: boolean; windows?: number; session?: number;
}
/** done | gone | noWindow | denied | refused | cancelled | failed */
export interface ActionResult { result: string; message?: string | null }
export type ProcessActionName = "quit" | "forceQuit" | "suspend" | "resume";

/** The update center (crate::center). */
export interface CenterLine {
  id: string; name: string; isLocal: boolean; platform: string; installed?: string | null;
  status: "available" | "upToDate" | "unknown" | "tooOld" | "offline" | "blocked"; note?: string | null;
  selectable: boolean; preselected: boolean; selected: boolean;
  progress: null | { kind: "asking" | "answered" | "installing" | "finished"; text?: string; ok?: boolean; started?: boolean };
}
export interface CenterState {
  local: { kind: "checking" | "available" | "upToDate" | "refused" | "failed" | "unconfigured"; feedBuild?: number; reason?: string };
  offered?: string | null; running: boolean; checking: boolean; lines: CenterLine[];
  action: { kind: "none" | "update" | "updateAll" | "updateSelected"; count: number }; localTicked: boolean;
}

/** Settings → Updates (crate::updates): the update control's state. */
export interface UpdateState {
  state: "idle" | "checking" | "available" | "updating" | "error"; detail: string; menu: string;
  feed?: string | null; lastCheck?: { status?: string; checkedAt?: string; available?: string; installed?: string } | null;
}

/** Settings → Hosts and the main window's host picker. */
export interface HostRow {
  hostID: string; name: string; hostname: string; port: number; pin: string;
  state: string; connected: boolean; appVersion?: string | null; appBuild?: number | null; age?: number | null;
}
export interface HostsState { local: { name: string; label: string }; selected: string; hosts: HostRow[]; canShare: boolean }

/** Settings → Users & devices (thermo_core::overview). */
export interface DeviceRow { tokenHash: string; label: string; lastSeen?: number | null; addresses: string[]; note?: string }
export interface AccountRow { username: string; created: number; devices: DeviceRow[]; orphan: boolean }
export interface SharingState {
  unavailable?: boolean; error?: string;
  enabled: boolean; running: boolean; connections: number; pin?: string | null; fingerprint?: string | null;
  hostID?: string; accounts: AccountRow[]; extendedSources?: boolean;
}
export interface Selection { pid: number; birth: string }

export const inTauri = "__TAURI_INTERNALS__" in window;

const defaults: AppSettings = {
  language: "cs", sampleHz: 4, windowSeconds: 10, glass: true, trayTemperature: true, trayLoad: true, trayCores: true,
  temperatureNumber: false, traceAlways: false, sendExtendedSources: false, selectedHost: "local",
  autostart: false, platform: "browser", version: "0.15.0", source: "simulator",
  autoUpdate: false, remoteUpdates: true, remoteProcessControl: false, updateFeedURL: "",
};
// Preview data for the update center (browser only).
const previewCenter: CenterState = {
  local: { kind: "available", feedBuild: 121 }, offered: "0.18.0 (build 121)", running: false, checking: false,
  action: { kind: "updateAll", count: 2 }, localTicked: true,
  lines: [
    { id: "local", name: "win", isLocal: true, platform: "windows", installed: "0.17.1 (build 120)", status: "available", selectable: true, preselected: true, selected: true, progress: null },
    { id: "pc2", name: "gaming-pc", isLocal: false, platform: "windows", installed: "0.17.1 (build 120)", status: "available", selectable: true, preselected: true, selected: true, progress: null },
    { id: "studio", name: "studio", isLocal: false, platform: "mac", installed: "0.17.0 (build 119)", status: "unknown", selectable: true, preselected: false, selected: false, progress: null },
    { id: "mini", name: "mini", isLocal: false, platform: "mac", installed: "0.15.3 (build 117)", status: "offline", selectable: false, preselected: false, selected: false, progress: null },
  ],
};
// Preview data for the Settings panes (browser only; the app never uses it).
const previewHosts: HostsState = {
  local: { name: "win", label: "toto PC" }, selected: "local", canShare: true,
  hosts: [{ hostID: "FD4E8D33-F145-4F22-B390-29F0FBBDA878", name: "studio", hostname: "192.168.50.151", port: 49286, pin: "9165fc28…", state: "Připojeno", connected: true, appVersion: "0.14.0", appBuild: 113, age: 0.1 }],
};
const now = Date.now() / 1000;
const previewSharing: SharingState = {
  enabled: true, running: true, connections: 1, pin: "4db94710…",
  fingerprint: "4DB9 4710 DD60 6286 669F 89C6 33D0 10A6\nA6A8 276F B1CE C796 3E18 74F2 8E5D 570F", hostID: "3A1B9A2B-CC57-4D1D-9738-E4621167EC2B",
  accounts: [
    { username: "homehub", created: now - 86400 * 3, orphan: false, devices: [{ tokenHash: "a".repeat(64), label: "homehub", lastSeen: now - 120, addresses: [] }] },
    { username: "studio-test", created: now - 600, orphan: false, devices: [{ tokenHash: "b".repeat(64), label: "thermo-studio", lastSeen: now, addresses: ["192.168.50.151"] }] },
  ],
};

// MARK: browser preview
interface Fixture { frames: string[]; history: string[] }
let fixture: Promise<Fixture> | undefined;
const loadFixture = (): Promise<Fixture> => (fixture ??= fetch("/dev/frames.json").then((r) => r.json() as Promise<Fixture>));
const mockSettingsListeners: ((s: AppSettings) => void)[] = [];
function mockSettings(): AppSettings {
  try { return { ...defaults, ...JSON.parse(localStorage.getItem("thermo.settings") ?? "{}") }; } catch { return { ...defaults }; }
}

export const api = {
  async latest(): Promise<string | null> {
    if (inTauri) return invoke<string | null>("latest");
    const f = await loadFixture();
    return f.frames[0] ?? null;
  },
  async coreHistory(core: number): Promise<string | null> {
    if (inTauri) return invoke<string | null>("core_history", { core });
    const f = await loadFixture();
    return f.history[core] ?? null;
  },
  async selectProcess(sel?: Selection): Promise<void> {
    if (inTauri) await invoke("select_process", { pid: sel?.pid ?? null, birth: sel?.birth ?? null });
  },
  async getSettings(): Promise<AppSettings> {
    if (inTauri) return invoke<AppSettings>("get_settings");
    return mockSettings();
  },
  async setSettings(patch: Partial<AppSettings>): Promise<AppSettings> {
    if (inTauri) return invoke<AppSettings>("set_settings", { patch });
    const next = { ...mockSettings(), ...patch };
    try { localStorage.setItem("thermo.settings", JSON.stringify(next)); } catch { /* preview only */ }
    mockSettingsListeners.forEach((l) => l(next));
    return next;
  },
  async setAutostart(enabled: boolean): Promise<AppSettings> {
    if (inTauri) return invoke<AppSettings>("set_autostart", { enabled });
    return api.setSettings({ autostart: enabled });
  },
  async openWindow(name: "main" | "settings" | "flyout"): Promise<void> {
    if (inTauri) await invoke("open_window", { name });
    else window.open(name === "main" ? "/index.html" : "/settings.html");
  },
  async ready(): Promise<void> { if (inTauri) await invoke("ui_ready"); },

  // Hosts this PC watches.
  async hosts(): Promise<HostsState> { return inTauri ? invoke<HostsState>("hosts_list") : previewHosts; },
  async selectHost(host: string): Promise<HostsState> { return inTauri ? invoke<HostsState>("select_host", { host }) : previewHosts; },
  async hostFetchPin(address: string): Promise<{ pin: string; fingerprint: string; known: boolean; changed: boolean }> {
    return invoke("host_fetch_pin", { address });
  },
  async hostAdd(address: string, pin: string, username: string, password: string): Promise<{ hostID: string; name: string }> {
    return invoke("host_add", { address, pin, username, password });
  },
  async hostRemove(host: string): Promise<{ revoked: boolean }> { return invoke("host_remove", { host }); },
  async onHosts(callback: (h: HostsState) => void): Promise<void> {
    if (inTauri) await listen<HostsState>("hosts", (e) => callback(e.payload));
  },

  // Sharing, accounts and devices of this PC.
  async sharing(): Promise<SharingState> {
    return inTauri ? invoke<SharingState>("sharing_overview") : previewSharing;
  },
  async setSharing(enabled: boolean): Promise<SharingState> { return invoke("sharing_set", { enabled }); },
  async setAccount(username: string, password: string): Promise<{ existed: boolean }> { return invoke("account_set", { username, password }); },
  async removeAccount(username: string): Promise<boolean> { return invoke("account_remove", { username }); },
  async revokeDevice(hash: string): Promise<boolean> { return invoke("device_revoke", { hash }); },
  async quit(): Promise<void> { if (inTauri) await invoke("quit"); },
  async updateState(): Promise<UpdateState> {
    return inTauri ? invoke<UpdateState>("update_state") : { state: "idle", detail: "", menu: "Zkontrolovat aktualizace…", feed: null, lastCheck: null };
  },
  /** Settings → Updates: opens the update center in the main window. */
  async updateCheck(): Promise<UpdateState> { return invoke<UpdateState>("update_check"); },

  // The update center (crate::center).
  async centerPending(): Promise<boolean> { return inTauri ? invoke<boolean>("update_center_pending") : new URLSearchParams(location.search).has("center"); },
  async centerOpen(): Promise<CenterState> { return inTauri ? invoke<CenterState>("update_center_open") : previewCenter; },
  async centerState(): Promise<CenterState> { return inTauri ? invoke<CenterState>("update_center_state") : previewCenter; },
  async centerToggle(id: string, on: boolean): Promise<CenterState> {
    if (inTauri) return invoke<CenterState>("update_center_toggle", { id, on });
    const l = previewCenter.lines.find((x) => x.id === id); if (l) l.selected = on; return previewCenter;
  },
  async centerRun(): Promise<CenterState> { return inTauri ? invoke<CenterState>("update_center_run") : previewCenter; },
  async centerShow(): Promise<void> { if (inTauri) await invoke("update_center_show"); },
  async onOpenCenter(callback: () => void): Promise<void> { if (inTauri) await listen("open-update-center", () => callback()); },
  async onUpdateState(callback: (u: UpdateState) => void): Promise<void> { if (inTauri) await listen<UpdateState>("update-state", (e) => callback(e.payload)); },

  // The process menu (crate::process).
  async processMenu(pid: number, birth: string, name: string, kind?: string): Promise<ProcessMenuInfo> {
    return inTauri ? invoke<ProcessMenuInfo>("process_menu", { pid, birth, name, kind: kind ?? null }) : { local: true, unsupported: true };
  },
  async processDetails(pid: number, birth: string): Promise<ProcessDetails> {
    return inTauri ? invoke<ProcessDetails>("process_details", { pid, birth }) : { unsupported: true };
  },
  async processAction(pid: number, birth: string, name: string, action: ProcessActionName): Promise<ActionResult> {
    return invoke<ActionResult>("process_action", { pid, birth, name, actionRaw: action });
  },
  async processActionElevated(pid: number, birth: string, name: string, action: ProcessActionName): Promise<ActionResult> {
    return invoke<ActionResult>("process_action_elevated", { pid, birth, name, actionRaw: action });
  },
  async processAlive(pid: number, birth: string): Promise<boolean> { return inTauri ? invoke<boolean>("process_alive", { pid, birth }) : false; },
  async processFront(pid: number, birth: string): Promise<ActionResult> { return invoke<ActionResult>("process_front", { pid, birth }); },
  async processReveal(pid: number, birth: string): Promise<ActionResult> { return invoke<ActionResult>("process_reveal", { pid, birth }); },
  async remoteProcessAction(host: string, pid: number, birth: string, name: string, action: "quit" | "forceQuit"): Promise<{ text: string; state?: string | null }> {
    return invoke("remote_process_action", { host, pid, birth, name, actionRaw: action });
  },
  async onProcessNotice(callback: (text: string) => void): Promise<void> { if (inTauri) await listen<string>("process-notice", (e) => callback(e.payload)); },
  /** The CPU card's PawnIO hint: https://pawnio.eu in the default browser. */
  async openPawnIO(): Promise<void> { if (inTauri) await invoke("open_pawnio"); else window.open("https://pawnio.eu"); },

  /** Snapshot JSON text at the sample rate (parse with parseWire). */
  async onSnapshot(callback: (text: string) => void): Promise<void> {
    if (inTauri) {
      const channel = new Channel<string>();
      channel.onmessage = callback;
      await invoke("subscribe", { channel });
      return;
    }
    const f = await loadFixture();
    let i = 0;
    const hz = Number(new URLSearchParams(location.search).get("hz") ?? 4);
    setInterval(() => { i = (i + 1) % f.frames.length; callback(f.frames[i]); }, 1000 / hz);
  },
  async onSettings(callback: (s: AppSettings) => void): Promise<void> {
    if (inTauri) { await listen<AppSettings>("settings", (e) => callback(e.payload)); return; }
    mockSettingsListeners.push(callback);
  },
  async onFlyoutShown(callback: () => void): Promise<void> {
    if (inTauri) await listen("flyout-shown", () => callback());
  },

  minimize(): void { if (inTauri) void getCurrentWindow().minimize(); },
  toggleMaximize(): void { if (inTauri) void getCurrentWindow().toggleMaximize(); },
  close(): void { if (inTauri) void getCurrentWindow().close(); else window.close(); },
  hide(): void { if (inTauri) void getCurrentWindow().hide(); },
  async isMaximized(): Promise<boolean> { return inTauri ? getCurrentWindow().isMaximized() : false; },
  onResized(callback: () => void): void { if (inTauri) void getCurrentWindow().onResized(() => callback()); },
};

/** Theme: system light/dark (the Mac follows the system appearance), `?theme=` overrides in preview. */
export function prefersDark(): boolean {
  const forced = new URLSearchParams(location.search).get("theme");
  if (forced) return forced !== "light";
  return matchMedia("(prefers-color-scheme: dark)").matches;
}

export function applyChrome(settings: AppSettings): void {
  const root = document.documentElement;
  root.classList.toggle("glass", settings.glass && (settings.platform === "windows" || !inTauri));
  root.classList.toggle("opaque", !(settings.glass && (settings.platform === "windows" || !inTauri)));
  root.dataset.theme = prefersDark() ? "dark" : "light";
}

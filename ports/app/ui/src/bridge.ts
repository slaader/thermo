// Talks to the Rust side (Tauri commands and events). Outside Tauri (`npm run dev` in a browser)
// it replays a recorded simulator fixture (ui/dev/frames.json, see sim.rs record_dev_fixture), so
// the UI can be developed and screenshotted on any machine.

import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

export interface AppSettings {
  language: string; sampleHz: number; windowSeconds: number; glass: boolean;
  trayTemperature: boolean; trayLoad: boolean; trayCores: boolean; temperatureNumber: boolean;
  autostart: boolean; platform: string; version: string;
}
export interface Selection { pid: number; birth: string }

export const inTauri = "__TAURI_INTERNALS__" in window;

const defaults: AppSettings = {
  language: "cs", sampleHz: 4, windowSeconds: 10, glass: true, trayTemperature: true, trayLoad: true, trayCores: true,
  temperatureNumber: false, autostart: false, platform: "browser", version: "0.15.0",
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
  async quit(): Promise<void> { if (inTauri) await invoke("quit"); },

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

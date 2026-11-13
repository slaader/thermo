// The update center panel (Mac 0.16 UpdateCenterView), under the update icon of the main window.
// The state and the round live in Rust (crate::center); this draws it and refreshes once a second
// while open, as the Mac popover does.

import { api, type CenterLine, type CenterState } from "./bridge";
import { tr } from "./i18n";
import { el } from "./widgets";

let panel: HTMLElement | undefined;
let timer: number | undefined;
let platform = "windows";

const platformName = (p: string): string => (p === "mac" ? "Mac" : p === "linux" ? "Linux" : "Windows");

function status(l: CenterLine, c: CenterState): [string, string] {
  let text = "", color = "muted";
  switch (l.status) {
    case "available":
      text = (l.isLocal ? tr("aktualizovat na ", "update to ") : tr("je k dispozici ", "available: ")) + (c.offered ?? "?"); color = "accent"; break;
    case "upToDate": text = "✓ " + tr("aktuální", "up to date"); color = "ok"; break;
    case "unknown":
      text = l.platform !== platform && ["mac", "windows", "linux"].includes(l.platform)
        ? tr(`Thermo pro ${platformName(l.platform)} · ověří si vlastní zdroj aktualizací`, `Thermo for ${platformName(l.platform)} · checks its own update feed`)
        : tr("nelze porovnat · ověří si vlastní zdroj aktualizací", "cannot compare · checks its own update feed");
      break;
    case "tooOld": text = tr("Thermo starší než 0.14 nejde požádat · aktualizuj ho jednou na tom počítači (thermo update)", "Thermo older than 0.14 cannot be asked · update it once on that computer (thermo update)"); break;
    case "offline": text = tr("offline", "offline") + (l.installed ? tr(" · naposledy ", " · last seen with ") + l.installed : ""); break;
    case "blocked":
      text = c.local.kind === "unconfigured" ? tr("aktualizace nejsou na tomto PC nastavené", "updates are not set up on this PC")
        : c.local.kind === "failed" ? tr("kontrola selhala: ", "check failed: ") + (l.note || "?")
        : l.note || tr("nenainstaluje se", "will not install");
      color = "warn"; break;
  }
  if (l.isLocal && c.checking) { text = tr("kontroluji zdroj aktualizací…", "checking the update feed…"); color = "muted"; }
  else if (c.checking && l.status === "unknown" && l.platform === platform) text = tr("čeká na kontrolu zdroje…", "waiting for the feed check…");
  const p = l.progress;
  if (p?.kind === "asking") { text = tr("ptám se…", "asking…"); color = "muted"; }
  else if (p?.kind === "answered") { text = p.text ?? ""; color = p.started ? "accent" : p.ok ? "ok" : "warn"; }
  else if (p?.kind === "installing") { text = tr("instaluji · Thermo se na chvíli zavře a znovu otevře", "installing · Thermo closes for a moment and reopens"); color = "accent"; }
  else if (p?.kind === "finished") { text = "✓ " + (p.text ?? ""); color = "ok"; }
  return [text, color];
}

function subtitle(c: CenterState): string {
  const offered = c.offered ?? "?";
  switch (c.local.kind) {
    case "checking": return tr("Kontroluji, co je nového…", "Checking what is new…");
    case "available": return tr("Je k dispozici nová verze ", "A new version is available: ") + offered;
    case "upToDate": return tr("Nejnovější verze: ", "Newest version: ") + offered;
    case "refused": return tr("Zdroj nabízí ", "The feed offers ") + offered;
    case "failed": return tr("Zdroj aktualizací teď nejde ověřit", "The update feed cannot be checked right now");
    default: return tr("Aktualizace nejsou na tomto PC nastavené", "Updates are not set up on this PC");
  }
}

function render(c: CenterState): void {
  if (!panel) return;
  const rows = c.lines.map((l) => {
    const box = el("input", { type: "checkbox", checked: l.selected, disabled: !l.selectable || c.running || c.checking });
    box.addEventListener("change", () => void api.centerToggle(l.id, box.checked).then(render));
    const [text, color] = status(l, c);
    const busy = l.progress?.kind === "asking" || l.progress?.kind === "installing" || (l.progress?.kind === "answered" && l.progress.started) || (l.isLocal && c.checking);
    return el("div", { className: "line" },
      el("label", { className: "check name" }, box, el("span", { textContent: l.name + (l.isLocal ? tr(" (toto PC)", " (this PC)") : "") })),
      el("span", { className: "version", textContent: l.installed ?? "—" }),
      el("div", { className: `status ${color}` }, ...(busy ? [el("span", { className: "spin" })] : []), el("span", { textContent: text })));
  });
  const go = el("button", { type: "button", className: "btn primary" });
  const a = c.action;
  go.textContent = c.running ? tr("Aktualizuji…", "Updating…")
    : a.kind === "updateAll" ? tr(`Aktualizovat vše (${a.count})`, `Update All (${a.count})`)
    : a.kind === "updateSelected" ? tr(`Aktualizovat vybrané (${a.count})`, `Update Selected (${a.count})`)
    : tr("Aktualizovat", "Update");
  go.disabled = c.running || c.checking || a.kind === "none";
  go.addEventListener("click", () => void api.centerRun().then(render));
  const close = el("button", { type: "button", className: "btn", textContent: tr("Zavřít", "Close") });
  close.addEventListener("click", () => closeCenter());
  const hint = c.localTicked && !c.running && c.lines.length > 1
    ? [el("p", { className: "note", textContent: tr("Toto PC se aktualizuje až po ostatních — jeho restart zavře toto okno.", "This PC updates after the others — its restart closes this window.") })] : [];
  if (c.notice) hint.push(el("p", { className: "note warn", textContent: c.notice }));
  panel.replaceChildren(
    el("h3", { textContent: tr("Aktualizace Thermo", "Thermo updates") }),
    el("p", { className: "sub", textContent: subtitle(c) }),
    el("div", { className: "lines" }, ...rows),
    ...hint,
    el("div", { className: "buttons" }, close, go));
}

export function centerIsOpen(): boolean { return !!panel; }

let anchorButton: HTMLElement | undefined;
// Transient like the Mac's popover: a click elsewhere closes it (a round keeps running).
addEventListener("mousedown", (e) => {
  const target = e.target as Node;
  if (panel && !panel.contains(target) && !anchorButton?.contains(target) && !document.querySelector(".shade")?.contains(target)) closeCenter();
}, true);

export function closeCenter(): void {
  panel?.remove();
  panel = undefined;
  clearInterval(timer);
  timer = undefined;
}

/** Opens the panel under `anchor` (the title bar's update icon) and checks the feed. */
export async function openCenter(anchor: HTMLElement, thisPlatform: string): Promise<void> {
  platform = thisPlatform === "macos" ? "mac" : thisPlatform === "linux" ? "linux" : "windows";
  anchorButton = anchor;
  if (!panel) {
    panel = el("div", { className: "center-panel" });
    const r = anchor.getBoundingClientRect();
    panel.style.top = `${r.bottom + 6}px`;
    panel.style.right = `${Math.max(8, innerWidth - r.right - 8)}px`;
    document.body.append(panel);
    panel.addEventListener("keydown", (e) => { if (e.key === "Escape") closeCenter(); });
  }
  render(await api.centerOpen());
  clearInterval(timer);
  timer = window.setInterval(() => { if (panel) void api.centerState().then(render); }, 1000);
}

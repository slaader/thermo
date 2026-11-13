// Tray flyout — the Mac popover equivalent (SPEC "Rozbalovací přehled", compacted to the Windows
// flyout width): CPU/GPU rings in the tray colors, temperature with 30 × 10 s history on the fixed
// 40–100 °C scale and its guide levels, all cores in topology order, top processes, memory line.
// Opens above the taskbar next to the clicked icon and hides when it loses focus.

import { api, applyChrome, inTauri, prefersDark, type AppSettings } from "./bridge";
import { Painter, Theme, maxY, rect, type R } from "./draw";
import { setLanguage, tr } from "./i18n";
import { Presentation, type View } from "./model";
import { accent, finite, gib, gpuColor, pct, processPalette, rgba, temperatureColor, temp } from "./palette";
import { el, icons, svg } from "./widgets";
import { parseWire, type SharedSnapshot } from "./wire";

const params = new URLSearchParams(location.search);
let settings: AppSettings = await api.getSettings();
if (params.get("lang")) settings.language = params.get("lang")!;
setLanguage(settings.language);
if (!inTauri) document.documentElement.classList.add("preview");
applyChrome(settings);

const root = el("div", { className: "flyout" });
const host = el("div", { className: "host" });
const open = el("button", { className: "btn small", type: "button" }, svg(icons.open), el("span"));
const gear = el("button", { className: "icon-btn", type: "button" }, svg(icons.gear));
open.addEventListener("click", () => { void api.openWindow("main"); api.hide(); });
gear.addEventListener("click", () => { void api.openWindow("settings"); api.hide(); });
const canvas = el("canvas");
root.append(el("header", {}, host, open, gear), canvas);
document.body.append(root);
// Browser preview: headless Chrome has a minimum window width; emulate the 380 × 600 flyout frame.
if (!inTauri && params.get("frame")) {
  const [fw, fh] = params.get("frame")!.split("x").map(Number);
  Object.assign(root.style, { right: "auto", bottom: "auto", width: `${fw}px`, height: `${fh}px` });
}
const ctx = canvas.getContext("2d")!;
const p = new Painter(ctx);
const presentation = new Presentation();
let view: View | undefined;
let scheduled = false;
let cardHits: R[] = [];

function texts(): void {
  open.lastElementChild!.textContent = tr("Otevřít Thermo", "Open Thermo");
  gear.title = tr("Nastavení…", "Settings…");
}
texts();

function schedule(): void {
  if (scheduled || document.hidden) return;
  scheduled = true;
  requestAnimationFrame(draw);
}

function card(t: Theme, r: R): void {
  if (t.glass) { p.box(r, t.glassCard, 12); p.strokeRound(rect(r.x + 0.5, r.y + 0.5, r.w - 1, r.h - 1), t.glassStroke, 11.5); }
  else p.box(r, t.card, 12);
  cardHits.push(r);
}

function ring(t: Theme, cx: number, cy: number, value: number, color: readonly [number, number, number], caption: string): void {
  p.arc(cx, cy, 30, 0, 360, t.track, 8);
  if (finite(value) && value > 0) p.arc(cx, cy, 30, -90, -90 + (360 * Math.min(100, value)) / 100, rgba(color), 8, true);
  const textValue = finite(value) && value >= 0 ? value.toFixed(0) : "—";
  const w = p.textWidth(textValue, 20, 600);
  p.label(textValue, cx - w / 2 - 4, cy - 13, 20, t.ink, 600, w + 4);
  p.label("%", cx + w / 2 - 2, cy - 2, 9, t.muted, 400, 12);
  const cw = p.textWidth(caption, 10, 600);
  p.label(caption, cx - cw / 2, cy + 38, 10, t.muted, 600, cw + 4);
}

function draw(): void {
  scheduled = false;
  const dpr = window.devicePixelRatio || 1;
  const W = canvas.clientWidth, H = canvas.clientHeight;
  if (canvas.width !== Math.round(W * dpr) || canvas.height !== Math.round(H * dpr)) { canvas.width = Math.round(W * dpr); canvas.height = Math.round(H * dpr); }
  const t = new Theme(prefersDark(), document.documentElement.classList.contains("glass"));
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, W, H);
  cardHits = [];
  const v = view;
  if (!v) { p.label(tr("Připojování…", "Connecting…"), 4, 4, 12, t.muted); return; }
  host.textContent = v.hostName;
  const ws = v.windowSeconds;

  // CPU / GPU
  let y = 0;
  const top = rect(0, y, W, 132);
  card(t, top);
  p.label(tr("CPU / GPU", "CPU / GPU"), 14, y + 10, 11, t.muted, 600, 160);
  p.label(tr(`teď · průměr ${ws} s`, `now · ${ws} s average`), W - 174, y + 11, 10, t.muted, 400, 160, true);
  ring(t, 58, y + 66, v.cpu, accent, "CPU");
  ring(t, 150, y + 66, v.gpu, gpuColor, "GPU");
  const peak = Math.max(-1, ...(v.traceAvailable ? v.rolling.cores.map((c) => c.busy) : v.coresLive));
  const rows: [string, string][] = [
    [tr(`CPU ${ws} s`, `CPU ${ws} s`), (v.traceAvailable && v.rolling.attributionCoverage < 0.9999 ? "≥ " : "") + pct(v.traceAvailable ? v.rolling.cpu : v.cpu)],
    [tr(`GPU ${ws} s`, `GPU ${ws} s`), pct(v.gpuRolling)],
    [tr("Nejvyšší jádro", "Busiest core"), pct(peak)],
  ];
  rows.forEach(([name, value], i) => {
    p.label(name, 206, y + 38 + i * 22, 11, t.muted, 400, 90);
    p.label(value, W - 84, y + 38 + i * 22, 12, t.ink, 600, 70, true);
  });

  // Temperature: hottest sensor, 30 × 10 s on 40–100 °C with guide levels 40/52/64/76/88/100.
  y = maxY(top) + 8;
  const tc = rect(0, y, W, 146);
  card(t, tc);
  p.label(tr("TEPLOTA", "TEMPERATURE"), 14, y + 10, 11, t.muted, 600, 120);
  p.label(temp(v.hottest), 14, y + 26, 24, finite(v.hottest) ? t.ink : t.muted, 600, 100);
  const detail = [`GPU ${temp(v.gpuTemp)}` + (finite(v.hotspot) ? ` · hotspot ${temp(v.hotspot)}` : ""),
    finite(v.cpuTemp) ? `CPU ${temp(v.cpuTemp)}`
      : v.s.portStatus?.source !== "remote" && v.s.portStatus?.cpuTemperatureNeedsPawnIO ? tr("CPU: potřebuje ovladač PawnIO (pawnio.eu)", "CPU: needs the PawnIO driver (pawnio.eu)")
      : tr("CPU: čidlo nedostupné", "CPU: sensor unavailable")];
  p.label(detail[0], 112, y + 28, 11, t.ink, 400, W - 126, true);
  p.label(detail[1], 112, y + 44, 11, t.muted, 400, W - 126, true);
  const graph = rect(30, y + 66, W - 44, 56);
  for (const level of [40, 52, 64, 76, 88, 100]) {
    const gy = maxY(graph) - (graph.h * (level - 40)) / 60;
    p.box(rect(graph.x, gy, graph.w, 0.5), t.track, 0);
    p.label(`${level}`, 8, gy - 6, 9, t.muted, 400, 20);
  }
  const bins = v.history, cw = (graph.w - 29 * 2) / 30;
  for (let i = 0; i < 30; i++) {
    const index = i - (30 - bins.length), b = bins[index];
    const x = graph.x + i * (cw + 2);
    const open = b !== undefined && index === bins.length - 1;
    if (open) p.box(rect(x, graph.y, cw, graph.h), rgba(temperatureColor, 0.12), 1);
    if (!b || !finite(b.temperature)) continue;
    const h = Math.max(1, (graph.h * Math.min(1, Math.max(0, (b.temperature - 40) / 60))));
    p.box(rect(x, maxY(graph) - h, cw, h), rgba(temperatureColor, open ? 0.55 : 1), 1);
  }
  p.label(tr("40–100 °C · 10 s / sloupec · vpravo právě plněný", "40–100 °C · 10 s per bar · rightmost still filling"), 14, maxY(tc) - 18, 9, t.muted, 400, W - 28);

  // All cores, stable topology order, one bar per logical CPU.
  y = maxY(tc) + 8;
  const groups = v.groups;
  const coreCard = rect(0, y, W, 28 + groups.length * 46);
  card(t, coreCard);
  p.label(tr("VŠECHNA JÁDRA", "ALL CORES"), 14, y + 10, 11, t.muted, 600, 140);
  p.label(tr("teď · 0–100 %", "now · 0–100 %"), W - 134, y + 11, 10, t.muted, 400, 120, true);
  groups.forEach((g, gi) => {
    const gy = y + 28 + gi * 46;
    p.label(g.name, 14, gy + 12, 10, t.muted, 600, 40);
    const x0 = 58, cols = g.ids.length, gap = 3, w = (W - x0 - 14 - (cols - 1) * gap) / cols;
    g.ids.forEach((id, i) => {
      const r = rect(x0 + i * (w + gap), gy, w, 36);
      p.box(r, t.track, 3);
      const value = v.coresLive[id];
      if (value >= 0) { const h = (r.h * Math.min(100, value)) / 100; p.box(rect(r.x, maxY(r) - h, r.w, h), rgba(accent), 2); }
    });
  });

  // Top processes by the rolling window.
  y = maxY(coreCard) + 8;
  const pc = rect(0, y, W, Math.max(60, H - y - 22));
  card(t, pc);
  p.label(tr("PROCESY", "PROCESSES"), 14, y + 10, 11, t.muted, 600, 120);
  p.label(tr(`jádra · ${ws} s`, `cores · ${ws} s`), W - 170, y + 11, 10, t.muted, 400, 100, true);
  p.label("GPU", W - 58, y + 11, 10, t.muted, 400, 44, true);
  const list = [...v.rolling.processes].sort((a, b) => b.rollingCores - a.rollingCores || b.liveCores - a.liveCores);
  const count = Math.max(0, Math.floor((pc.h - 34) / 20));
  list.slice(0, count).forEach((row, i) => {
    const ry = y + 30 + i * 20, color = processPalette[row.color];
    p.box(rect(14, ry + 5, 8, 8), rgba(color), 4);
    p.label(row.name, 28, ry, 12, t.ink, 500, W - 190);
    p.label((v.traceAvailable ? row.rollingCores : row.liveCores).toFixed(2), W - 170, ry, 12, rgba(color), 600, 100, true);
    p.label(row.gpuPercent !== undefined ? `${row.gpuPercent.toFixed(1)} %` : "—", W - 58, ry, 12, row.gpuPercent !== undefined ? rgba(gpuColor) : t.muted, 400, 44, true);
  });

  const m = v.memoryTotal > 0 ? `${tr("Paměť", "Memory")} ${gib(v.memoryUsed)} / ${gib(v.memoryTotal)}` : "";
  const disks = v.disks.filter((d) => finite(d.temperature)).map((d) => `${d.mount.slice(0, 2)} ${temp(d.temperature)}`).join(" · ");
  p.label([m, disks, tr(`měření ${v.sampleHz} Hz`, `sampling ${v.sampleHz} Hz`)].filter(Boolean).join(" · "), 4, H - 16, 10, t.muted, 400, W - 8);
}

canvas.addEventListener("click", (e) => {
  const r = canvas.getBoundingClientRect(), x = e.clientX - r.left, y = e.clientY - r.top;
  if (cardHits.some((h) => x >= h.x && y >= h.y && x < h.x + h.w && y < h.y + h.h)) { void api.openWindow("main"); api.hide(); }
});
canvas.style.cursor = "pointer";
addEventListener("keydown", (e) => { if (e.key === "Escape") api.hide(); });
document.addEventListener("visibilitychange", () => schedule());
new ResizeObserver(() => schedule()).observe(canvas);

function accept(textValue: string): void {
  const s = parseWire<SharedSnapshot>(textValue);
  view = presentation.view(s);
  schedule();
}
await api.onSettings((next) => { settings = next; if (setLanguage(next.language)) texts(); applyChrome(next); schedule(); });
await api.onFlyoutShown(() => schedule());
if (!inTauri) { const first = await api.latest(); if (first) accept(first); }
await api.onSnapshot(accept);
requestAnimationFrame(() => void api.ready());

// Main window canvas: port of MonitorCanvas.dashboard() and its cards (Views.swift, 0.8–0.14 layout).
// One canvas in the Mac's logical coordinates (1200 × 992 pt); y < 48 is the DOM header strip.
// Redrawn only when a new snapshot arrives or the user interacts.

import { Painter, Theme, inside, maxX, maxY, midX, rect, type R } from "./draw";
import { tr } from "./i18n";
import type { BreakdownRow, CoreMetric, Focus, ProcessMetric, ProcessSort, Selected, View } from "./model";
import { activeNote, hostIsMac, type Note } from "./focusgone";
import { ProcessOrder } from "./model";
import {
  accent, badTint, blendBlack, bytesTB, cpuTint, finite, gib, gpuTint, loadTint, memText, memTint, niceCeil, okTint, pct,
  processColor, processPalette, rgba, systemBlue, tempTint, warnTint, type RGB,
} from "./palette";

export const DASHBOARD = { width: 1200, height: 992, header: 48 };
const FULL_ROW = 56, COMPACT_ROW = 37;

export interface DashState { sort: ProcessSort; ascending: boolean; freeze: boolean }
export interface DashCallbacks {
  select(p?: Selected): void;
  core(id?: number): void;
  changed(): void;
  /** The CPU card's PawnIO link (a missing driver on this PC). */
  pawnio?(): void;
}
/** The process under the pointer, for the right-click menu. */
export interface RowTarget { key: string; pid: number; birth: string; name: string; kind: string; row?: ProcessMetric }

function diskLayout(count: number, height: number) {
  const columns = count >= 3 && count * FULL_ROW > Math.max(0, height) ? 2 : 1;
  const minimum = columns === 1 ? FULL_ROW : COMPACT_ROW;
  const needed = Math.max(1, Math.ceil(count / columns)), fit = Math.max(1, Math.floor(Math.max(0, height) / minimum));
  const rows = Math.min(needed, fit);
  const rowHeight = columns === 1 ? FULL_ROW : Math.min(FULL_ROW, Math.max(0, height) / rows);
  return { columns, rows, rowHeight, tight: columns > 1 && rowHeight < 44 };
}

type Series = [number, number | undefined][];

export class Dashboard {
  view?: View;
  coreID?: number;
  selectedHistory?: number;
  hover = false;
  rowGrow = 0;
  onRowGrow?: (grow: number) => void;
  private order = new ProcessOrder();
  private rows: ProcessMetric[] = [];
  private rowHits: [R, ProcessMetric | BreakdownRow][] = [];
  private coreHits: [R, number][] = [];
  private headerHits: [R, ProcessSort][] = [];
  private historyHits: [R, number][] = [];
  private tipHits: [R, string][] = [];
  private linkHits: [R, () => void][] = [];
  private bubbleRowHits: [R, BreakdownRow][] = [];
  private bubbleRect?: R; private bubbleClose?: R; private bubbleLive?: R;
  private lastInteraction = -Infinity;
  private scrollOffset = 0; private scrollRemainder = 0;
  private visibleRows = 8;
  private tableRect = rect(20, 510, 940, 312);
  private disksRect = rect(0, 0, 0, 0); private diskScroll = 0; private diskScrollMax = 0;
  private bigCPU = -1; private bigGPU = -1; private bigAt = -Infinity; private bigSeconds = 0;
  private selectedColor: RGB = accent;
  private t!: Theme;

  constructor(private p: Painter, public state: DashState, private cb: DashCallbacks) {}

  /** New data: re-rank rows (at most every 5 s, never while held). */
  update(view: View): void {
    this.view = view;
    // A selected history column that aged out of the 30 shown returns the bubble to live.
    if (this.selectedHistory !== undefined && !view.history.some((h) => h.id === this.selectedHistory)) this.selectedHistory = undefined;
    const effective: ProcessSort = !view.traceAvailable && this.state.sort === "rolling" ? "live" : this.state.sort;
    const frozen = this.state.freeze || this.hover || view.time < this.lastInteraction + 1000;
    this.rows = this.order.rows(view.rolling.processes, effective, this.state.ascending, view.time, frozen);
    this.scrollOffset = Math.min(this.scrollOffset, Math.max(0, this.rows.length - 1));
  }

  private get windowS(): number { return this.view?.windowSeconds ?? 10; }
  private get focus(): Focus | undefined {
    const v = this.view;
    return v?.focus && v.selected && v.focus.key === v.selected.key ? v.focus : undefined;
  }
  private card(r: R): void {
    if (this.t.glass) {
      this.p.box(r, this.t.glassCard, 18);
      this.p.strokeRound(rect(r.x + 0.5, r.y + 0.5, r.w - 1, r.h - 1), this.t.glassStroke, 17.5);
    } else this.p.box(r, this.t.card, 18);
  }

  render(theme: Theme, height: number): void {
    this.t = theme;
    this.rowHits = []; this.coreHits = []; this.headerHits = []; this.historyHits = []; this.tipHits = []; this.linkHits = [];
    const v = this.view;
    if (!v) { this.p.label(this.pending ?? tr("Připojování…", "Connecting…"), 20, 58, 12, theme.muted); return; }
    this.resolveSelectedColor();
    const t = theme, p = this.p;
    const groups = v.groups;
    const parts = [v.hostName];
    if (groups.length) parts.push(`${v.coreCount} CPU (` + groups.map((g) => `${g.ids.length} ${g.name}`).join(" + ") + ")");
    if (v.gpuCores) parts.push(`${v.gpuCores} GPU`);
    if (v.memoryTotal > 0) parts.push(v.windows ? `${gib(v.memoryTotal)} RAM` : tr(`${gib(v.memoryTotal)} sjednocené paměti`, `${gib(v.memoryTotal)} unified memory`));
    parts.push(tr(`měření ${v.sampleHz} Hz`, `sampling ${v.sampleHz} Hz`));
    const f = this.focus;
    const mac = hostIsMac(v.s.host.os);
    const note = activeNote(this.note, performance.now());
    // A banner line (process ended, process menu results) wins over the focus line for its 8–10 s.
    if (note) p.label(note, 20, 56, 12, t.ink, 600, 820);
    else if (f) {
      const textValue = tr("Zobrazen jen proces ", "Showing only process ") + f.name + ` · PID ${f.pid} · ` +
        (mac ? tr("klik na řádek znovu nebo „Všechny procesy“ = celý Mac", "click the row again or “All processes” = whole Mac")
          : tr("klik na řádek znovu nebo „Všechny procesy“ = celé PC", "click the row again or “All processes” = whole PC"));
      p.box(rect(20, 57, 10, 10), rgba(processPalette[f.color]), 5);
      p.label(textValue, 36, 55, 12, t.ink, 600, 800);
    }
    else p.label(parts.join(" · "), 20, 58, 11, t.muted, 400, 820);
    if (v.selected && !v.selectedReady) p.label(tr("Načítání vybraného procesu…", "Loading selected process…"), 850, 58, 11, t.muted, 400, 330, true);
    else {
      // Mac: "<connection state> · stáří n s" for another host (orange when over 2 s).
      const ps = v.s.portStatus;
      if (ps?.source === "remote" && ps.remoteAge !== undefined) {
        const state = (tr(ps.state ?? "", ps.stateEn ?? ps.state ?? "")) || tr("Připojování…", "Connecting…");
        p.label(`${state} · ${tr("stáří", "age")} ${ps.remoteAge.toFixed(1).replace(".", tr(",", "."))} s`, 850, 58, 11, ps.remoteAge > 2 ? "rgb(255,159,10)" : t.muted, 400, 330, true);
      }
    }
    this.refreshBigNumbers();
    const extra = Math.max(0, height - DASHBOARD.height);
    const disks = v.disks.length, diskRows = disks <= 4 ? disks : Math.ceil(disks / 2);
    const grow = Math.min(extra, Math.max(0, 44 + 6 + diskRows * FULL_ROW - 276));
    if (grow !== this.rowGrow) { this.rowGrow = grow; this.onRowGrow?.(grow); }
    if (f) {
      this.cpuFocusCard(rect(20, 84, 368, 284), f);
      this.gpuFocusCard(rect(416, 84, 368, 284), f);
      this.memoryFocusCard(rect(812, 84, 368, 572 + grow), f);
    } else {
      this.cpuCard(rect(20, 84, 368, 284));
      this.gpuCard(rect(416, 84, 368, 284));
      this.memoryCard(rect(812, 84, 368, 572 + grow));
    }
    this.coresCard(rect(20, 380, 368, 276 + grow));
    this.disksCard(rect(416, 380, 368, 276 + grow));
    this.tableRect = rect(20, 668 + grow, 1160, 276 + extra - grow);
    this.processTable(this.tableRect);
    this.footer(954 + extra);
    if (this.coreID !== undefined) this.coreBubble(this.coreID);
    else { this.bubbleClose = this.bubbleRect = this.bubbleLive = undefined; this.bubbleRowHits = []; }
  }

  private refreshBigNumbers(): void {
    const v = this.view!;
    const now = v.time, refresh = Math.min(5, Math.max(1, this.windowS)) * 1000;
    const cpu = v.traceAvailable ? v.rolling.cpu : v.cpu;
    if (this.bigCPU < 0 || this.bigSeconds !== this.windowS || now >= this.bigAt + refresh || now < this.bigAt) {
      this.bigCPU = cpu; this.bigGPU = v.gpuRolling; this.bigAt = now; this.bigSeconds = this.windowS;
    }
  }

  private pill(textValue: string, right: number, y: number, color: RGB, tip?: string): number {
    const c = this.t.dark ? color : blendBlack(color, 0.45);
    const w = this.p.textWidth(textValue, 11, 600) + 18, r = rect(right - w, y, w, 20);
    this.p.box(r, rgba(c, 0.16), 10);
    this.p.strokeRound(rect(r.x + 0.5, r.y + 0.5, r.w - 1, r.h - 1), rgba(c, 0.55), 9.5);
    this.p.label(textValue, r.x + 9, y + 3, 11, rgba(c), 600, w);
    if (tip) this.tipHits.push([r, tip]);
    return r.x;
  }
  private mutedPill(textValue: string, right: number, y: number, tip: string): number {
    const w = this.p.textWidth(textValue, 11, 600) + 18, r = rect(right - w, y, w, 20);
    this.p.strokeRound(rect(r.x + 0.5, r.y + 0.5, r.w - 1, r.h - 1), this.t.mutedA(0.5), 9.5);
    this.p.label(textValue, r.x + 9, y + 3, 11, this.t.muted, 600, w);
    this.tipHits.push([r, tip]);
    return r.x;
  }
  /** "Temperature: install PawnIO ↗": a missing PawnIO driver on this PC, linked to pawnio.eu. */
  private linkPill(textValue: string, right: number, y: number, tip: string, action: () => void): number {
    const c = this.t.dark ? accent : blendBlack(accent, 0.3);
    const w = this.p.textWidth(textValue, 11, 600) + 18, r = rect(right - w, y, w, 20);
    this.p.box(r, rgba(c, 0.14), 10);
    this.p.strokeRound(rect(r.x + 0.5, r.y + 0.5, r.w - 1, r.h - 1), rgba(c, 0.6), 9.5);
    this.p.label(textValue, r.x + 9, y + 3, 11, rgba(c), 600, w);
    this.tipHits.push([r, tip]);
    this.linkHits.push([r, action]);
    return r.x;
  }
  private header(title: string, r: R, temp: number | undefined, watts: number | undefined, unavailable?: string, needsPawnIO = false): number {
    this.p.label(title, r.x + 18, r.y + 16, 12, this.t.muted, 600, 120);
    let right = maxX(r) - 16;
    if (finite(watts)) {
      const s = `${watts.toFixed(1)} W`, w = this.p.textWidth(s, 11);
      this.p.label(s, right - w - 2, r.y + 19, 11, this.t.muted, 400, 70);
      right -= w + 12;
    }
    if (finite(temp)) right = this.pill(`${temp.toFixed(0)} °C`, right, r.y + 16, tempTint(temp)) - 6;
    else if (needsPawnIO && this.cb.pawnio) {
      const open = this.cb.pawnio.bind(this.cb);
      right = this.linkPill(tr("Teplota: nainstaluj PawnIO ↗", "Temperature: install PawnIO ↗"), right, r.y + 16,
        tr("Teplota CPU potřebuje bezplatný, open-source a podepsaný ovladač PawnIO, který Thermo neinstaluje. Klikni pro stažení z pawnio.eu; po instalaci ho Thermo samo najde do 30 s, bez restartu.",
          "CPU temperature needs the free, open-source, signed PawnIO driver, which Thermo does not install. Click to get it from pawnio.eu; once it is installed Thermo picks it up within 30 s, no restart."), open) - 6;
    } else if (unavailable) right = this.mutedPill("— °C", right, r.y + 16, unavailable) - 6;
    return right;
  }
  private ring(cx: number, cy: number, radius: number, value: number, color: RGB, caption?: string): void {
    const t = this.t, p = this.p;
    p.arc(cx, cy, radius, 0, 360, t.track, 9);
    if (finite(value) && value > 0) p.arc(cx, cy, radius, -90, -90 + (360 * Math.min(100, value)) / 100, rgba(color), 9, true);
    const textValue = finite(value) && value >= 0 ? value.toFixed(0) : "—";
    const w = p.textWidth(textValue, 24, 600);
    p.label(textValue, cx - w / 2 - 5, cy - 15, 24, t.ink, 600, w + 4);
    p.label("%", cx + w / 2 - 3, cy - 3, 10, t.muted, 400, 14);
    if (caption) { const cw = p.textWidth(caption, 9, 600); p.label(caption, cx - cw / 2, cy + radius + 8, 9, t.muted, 600, cw + 4); }
  }
  private bigValue(v: number, x: number, y: number, ge = false): void {
    const textValue = (ge ? "≥" : "") + (finite(v) && v >= 0 ? v.toFixed(0) : "—");
    this.p.label(textValue, x, y, 46, this.t.ink, 600, 200);
    this.p.label("%", x + this.p.textWidth(textValue, 46, 600) + 4, y + 32, 14, this.t.muted, 400, 20);
  }
  /** 10-minute line chart of trend points, plotted by time. */
  private trendChart(r: R, values: Series, peak: Series | undefined, color: RGB, maximum: number, ticks: number[], tickText: (x: number) => string,
    limit?: number, limitText?: string, extra: [Series, string, boolean][] = []): void {
    const t = this.t, p = this.p, v = this.view!;
    const plot = rect(r.x + 30, r.y, r.w - 30, r.h - 18);
    for (const tick of ticks) {
      const y = maxY(plot) - plot.h * (tick / maximum);
      p.box(rect(plot.x, y, plot.w, 0.5), t.track, 0);
      p.label(tickText(tick), r.x, y - 7, 9, t.muted, 400, 28);
    }
    const end = (v.trends.length ? v.trends[v.trends.length - 1].t : v.s.sampleUnix) + 10, start = end - 600;
    const pts = (series: Series): [number, number][] => series.flatMap(([tt, val]) => finite(val)
      ? [[plot.x + plot.w * ((tt + 5 - start) / 600), maxY(plot) - plot.h * (Math.min(maximum, Math.max(0, val)) / maximum)] as [number, number]] : []);
    const main = pts(values);
    if (main.length > 1) {
      const ctx = p.ctx;
      ctx.beginPath(); ctx.moveTo(main[0][0], maxY(plot));
      for (const q of main) ctx.lineTo(q[0], q[1]);
      ctx.lineTo(main[main.length - 1][0], maxY(plot)); ctx.closePath();
      ctx.fillStyle = rgba(color, 0.16); ctx.fill();
    }
    if (limit !== undefined) {
      const y = maxY(plot) - plot.h * (Math.min(maximum, limit) / maximum);
      p.line([[plot.x, y], [maxX(plot), y]], t.muted, 1, [2, 3]);
      if (limitText) p.label(limitText, plot.x + 6, y - 15, 9, t.muted, 400, 160);
    }
    if (peak) p.line(pts(peak), rgba(color, 0.55), 1, [3, 3]);
    for (const [series, c, dashed] of extra) p.line(pts(series), c, 1.6, dashed ? [3, 3] : []);
    p.line(main, rgba(color), 1.6);
    if (!main.length) p.label(tr("Sbírám první body grafu…", "Collecting the first chart points…"), plot.x + 10, plot.y + plot.h / 2 - 8, 11, t.muted, 400, plot.w - 20);
    p.label("−10 min", plot.x, maxY(plot) + 4, 9, t.muted, 400, 60);
    p.label("−5 min", midX(plot) - 16, maxY(plot) + 4, 9, t.muted, 400, 60);
    p.label(tr("teď", "now"), maxX(plot) - 30, maxY(plot) + 4, 9, t.muted, 400, 30, true);
  }
  private legend(items: [string, string, boolean][], x: number, y: number): void {
    let cx = x;
    for (const [textValue, c, dashed] of items) {
      if (dashed) for (let i = 0; i < 3; i++) this.p.box(rect(cx + i * 5, y + 7, 3, 1.5), c, 0);
      else this.p.box(rect(cx, y + 6, 13, 2.5), c, 1);
      this.p.label(textValue, cx + 18, y, 10, this.t.muted, 400, 200);
      cx += this.p.textWidth(textValue, 10) + 34;
    }
  }
  private cpuTemperatureReason(): string {
    return this.view!.windows
      ? tr("Teplota CPU není dostupná: Ryzen ji bez ovladače jádra (PawnIO) nehlásí. Thermo ji neodhaduje.",
        "CPU temperature unavailable: Ryzen does not report it without a kernel driver (PawnIO). Thermo does not guess it.")
      : tr("Teplota CPU není dostupná.", "CPU temperature unavailable.");
  }

  private cpuCard(r: R): void {
    this.card(r);
    const t = this.t, v = this.view!, p = this.p;
    this.header("CPU", r, v.cpuTemp, v.s.power?.values?.cpu ?? v.s.localPower?.cpu ?? undefined, this.cpuTemperatureReason(),
      v.s.portStatus?.source !== "remote" && v.s.portStatus?.cpuTemperatureNeedsPawnIO === true);
    this.bigValue(this.bigCPU, r.x + 18, r.y + 40, v.traceAvailable && v.rolling.attributionCoverage < 0.9999);
    p.label(v.traceAvailable ? tr(`průměr ${this.windowS} s`, `average ${this.windowS} s`) : tr("teď · čítače CPU", "now · CPU counters"), r.x + 18, r.y + 100, 11, t.muted, 400, 200);
    const peakCore = v.traceAvailable ? Math.max(-1, ...v.rolling.cores.map((c) => c.busy)) : Math.max(-1, ...v.coresLive);
    p.label(tr("Nejvyšší jádro ", "Busiest core ") + pct(peakCore), r.x + 18, r.y + 122, 12, t.ink, 500, 220);
    const g = v.groups;
    p.label(`${v.coreCount} ` + tr("jader", "cores") + (g.length ? " · " + g.map((x) => `${x.ids.length} ${x.name}`).join(" + ") : ""), r.x + 18, r.y + 142, 11, t.muted, 400, 240);
    this.ring(maxX(r) - 70, r.y + 96, 38, v.cpu, loadTint(v.cpu), tr("TEĎ", "NOW"));
    this.trendChart(rect(r.x + 14, r.y + 166, r.w - 30, 88), v.trends.map((x) => [x.t, x.cpu]), v.trends.map((x) => [x.t, x.cpuPeak]), cpuTint, 100, [0, 50, 100], (x) => x.toFixed(0));
    this.legend([[tr("průměr (bod 10 s)", "average (10 s point)"), rgba(cpuTint), false], [tr("špička 1 s", "1 s peak"), rgba(cpuTint, 0.6), true]], r.x + 44, maxY(r) - 24);
  }
  private gpuCard(r: R): void {
    this.card(r);
    const t = this.t, v = this.view!, p = this.p;
    const right = this.header("GPU", r, v.gpuTemp, v.s.power?.values?.gpu ?? v.s.localPower?.gpu ?? undefined);
    if (finite(v.hotspot)) this.pill(`hotspot ${v.hotspot.toFixed(0)} °C`, right, r.y + 16, tempTint(v.hotspot),
      tr("Nejteplejší místo čipu GPU (junction)", "Hottest spot of the GPU die (junction)"));
    this.bigValue(this.bigGPU, r.x + 18, r.y + 40);
    p.label(tr(`průměr ${this.windowS} s`, `average ${this.windowS} s`), r.x + 18, r.y + 100, 11, t.muted, 400, 200);
    const last = v.trends[v.trends.length - 1];
    p.label(tr("Nejvyšší 1 s ", "Peak 1 s ") + (last?.gpuPeak !== undefined ? pct(last.gpuPeak) : "—"), r.x + 18, r.y + 122, 12, t.ink, 500, 220);
    const m = v.memoryBreakdown;
    const held = m?.gpuHeld !== undefined ? tr("drží ", "holds ") + gib(m.gpuHeld) + (m.gpuActive !== undefined ? ` (${gib(m.gpuActive)}${tr(" aktivně", " active")})` : "") : undefined;
    p.label([v.gpuCores ? `${v.gpuCores} ` + tr("jader", "cores") : undefined, held].filter(Boolean).join(" · "), r.x + 18, r.y + 142, 11, t.muted, 400, 255);
    this.ring(maxX(r) - 70, r.y + 96, 38, v.gpu, loadTint(v.gpu), tr("TEĎ", "NOW"));
    this.trendChart(rect(r.x + 14, r.y + 166, r.w - 30, 88), v.trends.map((x) => [x.t, x.gpu]), v.trends.map((x) => [x.t, x.gpuPeak]), gpuTint, 100, [0, 50, 100], (x) => x.toFixed(0));
    this.legend([[tr("průměr (bod 10 s)", "average (10 s point)"), rgba(gpuTint), false], [tr("špička 1 s", "1 s peak"), rgba(gpuTint, 0.6), true]], r.x + 44, maxY(r) - 24);
  }
  private memoryCard(r: R): void {
    this.card(r);
    const t = this.t, v = this.view!, p = this.p, m = v.memoryBreakdown;
    const total = v.memoryTotal, used = v.memoryUsed;
    const gpuMemory = m?.gpuHeld !== undefined || m?.gpuLimit !== undefined;
    p.label(tr("PAMĚŤ", "MEMORY"), r.x + 18, r.y + 16, 12, t.muted, 600, 120);
    const right = maxX(r) - 16;
    if (m?.pressure !== undefined) {
      const i = Math.min(2, Math.max(0, m.pressure));
      this.pill([tr("tlak normální", "pressure normal"), tr("tlak zvýšený", "pressure elevated"), tr("tlak kritický", "pressure critical")][i], right, r.y + 16, [okTint, warnTint, badTint][i]);
    }
    const share = total > 0 ? (used / total) * 100 : -1;
    const cx = r.x + 78, cy = r.y + 108, radius = 50;
    p.arc(cx, cy, radius, 0, 360, t.track, 10);
    if (share > 0) {
      let start = -90;
      const held = m?.gpuHeld ?? 0, apps = used - held;
      for (const [part, color] of [[held, gpuTint], [Math.max(0, apps), memTint]] as [number, RGB][]) {
        if (!(part > 0 && total > 0)) continue;
        const sweep = 360 * (part / total);
        p.arc(cx, cy, radius, start, start + sweep, rgba(color), 10);
        start += sweep;
      }
    }
    const usedText = (used / 1073741824).toFixed(0), w = p.textWidth(usedText, 24, 600);
    p.label(usedText, cx - w / 2 - 8, cy - 15, 24, t.ink, 600, w + 4);
    p.label("GB", cx + w / 2 - 6, cy - 3, 10, t.muted, 400, 20);
    p.label(share >= 0 ? tr(`${share.toFixed(0)} % z ${gib(total)}`, `${share.toFixed(0)} % of ${gib(total)}`) : "—", r.x + 30, r.y + 172, 11, t.muted, 400, 120);
    const swapName = v.windows ? tr("stránkovací soubor", "page file") : "swap";
    const rows: [string, string, string, number][] = gpuMemory ? [
      [tr("obsazeno", "used"), gib(used), t.ink, 0], [tr("GPU drží", "GPU holds"), gib(m?.gpuHeld), rgba(gpuTint), 10],
      [tr("z toho aktivně", "of which active"), gib(m?.gpuActive), t.muted, 22], [tr("aplikace a systém", "apps and system"), gib(m?.gpuHeld !== undefined ? Math.max(0, used - m.gpuHeld) : undefined), rgba(memTint), 10],
      ["", "", t.ink, 0], [tr("k dispozici", "available"), gib(Math.max(0, total - used)), t.ink, 0],
      [tr("GPU ještě unese", "GPU can still take"), gib(m?.gpuLimit !== undefined && m?.gpuHeld !== undefined ? Math.max(0, m.gpuLimit - m.gpuHeld) : undefined), t.ink, 0],
      [swapName, gib(m?.swapUsed), t.ink, 0],
    ] : [
      [tr("obsazeno", "used"), gib(used), rgba(memTint), 0], [tr("k dispozici", "available"), gib(Math.max(0, total - used)), t.ink, 0],
      ["", "", t.ink, 0], [swapName, gib(m?.swapUsed), t.ink, 0],
    ];
    let y = r.y + 50;
    for (const [name, value, color, indent] of rows) {
      if (!name) { y += 8; continue; }
      p.label(name, r.x + 166 + indent, y, 12, color === t.ink ? t.muted : color, 400, 130);
      p.label(value, maxX(r) - 96, y, 12, color === t.muted ? t.muted : t.ink, 600, 80, true);
      y += 20;
    }
    const bar = rect(r.x + 18, r.y + 226, r.w - 36, 12);
    p.box(bar, t.track, 4);
    if (total > 0) {
      const held = m?.gpuHeld ?? 0, active = Math.min(m?.gpuActive ?? 0, held), apps = Math.max(0, used - held);
      let x = bar.x;
      for (const [part, color] of [[active, rgba(gpuTint)], [held - active, rgba(gpuTint, 0.45)], [apps, rgba(memTint)]] as [number, string][]) {
        if (!(part > 0)) continue;
        const pw = bar.w * (part / total);
        p.box(rect(x, bar.y, pw, bar.h), color, 2); x += pw;
      }
      if (m?.gpuLimit !== undefined) {
        const lx = bar.x + bar.w * (m.gpuLimit / total);
        p.box(rect(lx, bar.y - 4, 1.5, bar.h + 8), t.ink, 0);
        p.label(tr("limit GPU ", "GPU limit ") + gib(m.gpuLimit), Math.max(bar.x, lx - 124), bar.y - 16, 9, t.muted, 400, 120, true);
      }
      p.label("0", bar.x, maxY(bar) + 4, 9, t.muted, 400, 20);
      p.label(gib(total), maxX(bar) - 60, maxY(bar) + 4, 9, t.muted, 400, 60, true);
    }
    this.legend(gpuMemory
      ? [[tr("GPU aktivně", "GPU active"), rgba(gpuTint), false], [tr("GPU nečinné", "GPU idle"), rgba(gpuTint, 0.45), false], [tr("aplikace a systém", "apps and system"), rgba(memTint), false]]
      : [[tr("obsazeno", "used"), rgba(memTint), false], [tr("volno", "free"), t.track, false]], r.x + 18, r.y + 258);
    const maxGB = Math.max(1, total / 1073741824);
    const gb = (b?: number): number | undefined => (b === undefined ? undefined : b / 1073741824);
    const pressure = m?.pressure ?? 0;
    const parts: [string, number | undefined, string][] = [
      [v.windows ? tr("nestránkovaná", "non-paged") : tr("pevná (wired)", "wired"), v.windows ? (m?.wired ?? v.s.nonPagedBytes) : m?.wired, t.ink],
      [tr("komprimovaná", "compressed"), m?.compressed, pressure >= 2 ? rgba(badTint) : pressure === 1 ? rgba(warnTint) : t.ink],
      [v.windows ? tr("mezipaměť (pohotovostní)", "standby cache") : tr("mezipaměť souborů", "file cache"), m?.cached, t.ink],
    ];
    const partW = (r.w - 36) / 3;
    parts.forEach(([name, value, color], i) => {
      const x = r.x + 18 + i * partW;
      p.label(name, x, r.y + 284, 10, t.muted, 400, partW - 6);
      p.label(gib(value), x, r.y + 298, 13, color, 600, partW - 6);
    });
    const extraSeries: [Series, string, boolean][] = gpuMemory
      ? [[v.trends.map((x) => [x.t, gb(x.gpuHeld)]), rgba(gpuTint), false], [v.trends.map((x) => [x.t, gb(x.gpuActive)]), rgba(gpuTint, 0.7), true]] : [];
    this.trendChart(rect(r.x + 14, r.y + 330, r.w - 30, r.h - 358), v.trends.map((x) => [x.t, gb(x.memoryUsed)]), undefined, memTint, maxGB,
      [0, maxGB / 2, maxGB], (x) => x.toFixed(0), gb(m?.gpuLimit), m?.gpuLimit !== undefined ? tr("limit GPU ", "GPU limit ") + gib(m.gpuLimit) : undefined, extraSeries);
    this.legend(gpuMemory
      ? [[tr("obsazeno", "used"), rgba(memTint), false], [tr("GPU drží", "GPU holds"), rgba(gpuTint), false], [tr("GPU aktivně", "GPU active"), rgba(gpuTint, 0.7), true]]
      : [[tr("obsazeno (bod 10 s)", "used (10 s point)"), rgba(memTint), false]], r.x + 44, maxY(r) - 22);
  }

  // MARK: process focus (0.9): the selected process replaces the whole-machine numbers.
  private focusTitle(title: string, f: Focus, r: R): void {
    this.p.box(rect(r.x + 18, r.y + 19, 9, 9), rgba(processPalette[f.color]), 4.5);
    this.p.label(title + " · " + f.name, r.x + 33, r.y + 16, 12, this.t.ink, 600, r.w - 150);
  }
  private cpuFocusCard(r: R, f: Focus): void {
    this.card(r);
    const t = this.t, v = this.view!, p = this.p, color = processPalette[f.color];
    this.focusTitle("CPU", f, r);
    const cores = Math.max(1, v.coreCount);
    const average = f.rollingCores ?? f.liveCores;
    this.bigValue((average ?? -1) * 100, r.x + 18, r.y + 40, v.traceAvailable && v.rolling.attributionCoverage < 0.9999);
    p.label(f.rollingCores !== undefined ? tr(`průměr ${this.windowS} s · 100 % = 1 jádro`, `average ${this.windowS} s · 100 % = 1 core`) : tr("posledních 1 s · 100 % = 1 jádro", "last 1 s · 100 % = 1 core"), r.x + 18, r.y + 100, 11, t.muted, 400, 220);
    p.label(tr("Z celého CPU ", "Of the whole CPU ") + (average !== undefined ? pct((average / cores) * 100) : "—"), r.x + 18, r.y + 122, 12, t.ink, 500, 220);
    const busiest = v.traceAvailable && v.selected?.key === f.key && v.rolling.cores.length
      ? v.rolling.cores.reduce((a, b) => (b.selectedPercent > a.selectedPercent ? b : a)) : undefined;
    p.label(busiest ? tr(`Nejvíc na jádře ${busiest.id + 1}: `, `Most on core ${busiest.id + 1}: `) + pct(busiest.selectedPercent) : tr("Rozpad po jádrech není dostupný", "Per-core breakdown not available"), r.x + 18, r.y + 142, 11, t.muted, 400, 240);
    this.ring(maxX(r) - 70, r.y + 96, 38, f.liveCores !== undefined ? (f.liveCores / cores) * 100 : -1, color, tr("TEĎ · CELÉ CPU", "NOW · WHOLE CPU"));
    const pts: Series = f.trend.map((x) => [x.t, x.cpu !== undefined ? x.cpu * 100 : undefined]);
    const peaks: Series = f.trend.map((x) => [x.t, x.cpuPeak !== undefined ? x.cpuPeak * 100 : undefined]);
    const top = niceCeil(Math.max(0, ...peaks.map((x) => x[1] ?? 0)), 10);
    this.trendChart(rect(r.x + 14, r.y + 166, r.w - 30, 88), pts, peaks, color, top, [0, top / 2, top], (x) => x.toFixed(0));
    this.legend([[tr("proces, % jádra (bod 10 s)", "process, % of a core (10 s point)"), rgba(color), false], [tr("špička", "peak"), rgba(color, 0.6), true]], r.x + 44, maxY(r) - 24);
  }
  private gpuFocusCard(r: R, f: Focus): void {
    this.card(r);
    const t = this.t, v = this.view!, p = this.p, color = processPalette[f.color];
    this.focusTitle("GPU", f, r);
    if (f.gpuPercent === undefined) {
      p.label(tr("Zdroj GPU času po procesech není dostupný.", "Per-process GPU time is not available."), r.x + 18, r.y + 60, 12, t.muted, 400, r.w - 36);
      return;
    }
    this.bigValue(f.gpuPercent, r.x + 18, r.y + 40);
    p.label(v.windows ? tr(`vytížení GPU enginů · průměr ${this.windowS} s`, `GPU engine load · ${this.windowS} s average`) : tr(`čas ve frontách GPU · průměr ${this.windowS} s`, `GPU queue time · ${this.windowS} s average`), r.x + 18, r.y + 100, 11, t.muted, 400, 220);
    const share = finite(v.gpuAttributedPercent) && v.gpuAttributedPercent > 0.05 ? (f.gpuPercent / v.gpuAttributedPercent) * 100 : undefined;
    p.label(tr("Podíl na GPU času ", "Share of GPU time ") + (share !== undefined ? `${Math.min(100, share).toFixed(0)} %` : "—"), r.x + 18, r.y + 122, 12, t.ink, 500, 220);
    p.label(tr("GPU celkem teď ", "Whole GPU now ") + pct(v.gpu) + (v.windows ? tr(" · 100 % = celé GPU", " · 100 % = whole GPU") : tr(" · odhad, 100 % = 1 GPU-s za s", " · estimate, 100 % = 1 GPU-s per s")), r.x + 18, r.y + 142, 11, t.muted, 400, 250);
    this.ring(maxX(r) - 70, r.y + 96, 38, f.gpuNow ?? -1, color, tr("TEĎ · 1 s", "NOW · 1 s"));
    const pts: Series = f.trend.map((x) => [x.t, x.gpu]);
    const top = niceCeil(Math.max(0, ...pts.map((x) => x[1] ?? 0)), 10);
    this.trendChart(rect(r.x + 14, r.y + 166, r.w - 30, 88), pts, undefined, color, top, [0, top / 2, top], (x) => x.toFixed(0));
    this.legend([[v.windows ? tr("proces, vytížení GPU (bod 10 s)", "process, GPU load (10 s point)") : tr("proces, čas ve frontách GPU (bod 10 s)", "process, GPU queue time (10 s point)"), rgba(color), false]], r.x + 44, maxY(r) - 24);
  }
  private memoryFocusCard(r: R, f: Focus): void {
    this.card(r);
    const t = this.t, v = this.view!, p = this.p, color = processPalette[f.color];
    this.focusTitle(tr("PAMĚŤ", "MEMORY"), f, r);
    const total = v.memoryTotal, used = v.memoryUsed;
    const cx = r.x + 78, cy = r.y + 108, radius = 50;
    p.arc(cx, cy, radius, 0, 360, t.track, 10);
    const share = f.memory !== undefined && total > 0 ? (f.memory / total) * 100 : -1;
    if (share > 0) p.arc(cx, cy, radius, -90, -90 + (360 * Math.max(0.6, Math.min(100, share))) / 100, rgba(color), 10, true);
    const [value, unit] = f.memory !== undefined ? memText(f.memory) : ["—", ""];
    const w = p.textWidth(value, 24, 600);
    p.label(value, cx - w / 2 - 8, cy - 15, 24, t.ink, 600, w + 4);
    p.label(unit, cx + w / 2 - 6, cy - 3, 10, t.muted, 400, 24);
    p.label(share >= 0 ? tr(`${share.toFixed(1)} % z ${gib(total)}`, `${share.toFixed(1)} % of ${gib(total)}`) : "—", r.x + 30, r.y + 172, 11, t.muted, 400, 120);
    const note = {
      ok: undefined,
      denied: v.windows ? tr("Windows nepovolil čtení paměti procesu (chráněný proces).", "Windows denied access to this process's memory (a protected process).")
        : tr("macOS nepovolil čtení paměti procesu (např. systém nebo jiný uživatel).", "macOS denied access to this process's memory (for example, a system process or another user)."),
      olderHost: tr("Paměť procesu pošle až Thermo 0.9 na hostiteli.", "Process memory needs Thermo 0.9 on the host."),
      gone: tr("Proces už neběží.", "The process is no longer running."),
      unverified: tr("Identitu procesu se nepodařilo ověřit; paměť nelze bezpečně přiřadit.", "The process identity could not be verified; memory cannot be attributed safely."),
    }[f.memoryState];
    const host = v.windows ? "PC" : "Mac";
    const rows: [string, string][] = [
      [tr("paměť procesu", "process memory"), f.memory !== undefined ? gib(f.memory) : "—"],
      [tr("z celkové paměti", "of all memory"), share >= 0 ? `${share.toFixed(1)} %` : "—"], ["", ""],
      [tr(`${host} obsazeno`, `${host} used`), gib(used)], [tr(`${host} k dispozici`, `${host} available`), gib(Math.max(0, total - used))],
    ];
    let y = r.y + 50;
    for (const [name, val] of rows) {
      if (!name) { y += 8; continue; }
      p.label(name, r.x + 166, y, 12, t.muted, 400, 130);
      p.label(val, maxX(r) - 96, y, 12, t.ink, 600, 80, true);
      y += 20;
    }
    if (note) p.wrapped(note, r.x + 166, r.y + 150, 10, t.muted, 190, 3);
    else p.wrapped(v.windows ? tr("= soukromá pracovní sada (sloupec Paměť ve Správci úloh)", "= private working set (Memory column in Task Manager)") : tr("= sloupec Paměť v Monitoru aktivity", "= Memory column in Activity Monitor"), r.x + 166, r.y + 150, 10, t.muted, 190, 2);
    const bar = rect(r.x + 18, r.y + 226, r.w - 36, 12);
    p.box(bar, t.track, 4);
    if (share > 0) p.box(rect(bar.x, bar.y, Math.max(2, (bar.w * Math.min(100, share)) / 100), bar.h), rgba(color), 3);
    p.label("0", bar.x, maxY(bar) + 4, 9, t.muted, 400, 20);
    p.label(gib(total), maxX(bar) - 60, maxY(bar) + 4, 9, t.muted, 400, 60, true);
    const peakBytes = Math.max(0, ...f.trend.map((x) => x.memory ?? 0), f.memory ?? 0);
    const useGB = peakBytes >= 1073741824, divisor = useGB ? 1073741824 : 1048576;
    const top = niceCeil(peakBytes / divisor, useGB ? 1 : 10);
    this.trendChart(rect(r.x + 14, r.y + 284, r.w - 30, r.h - 312), f.trend.map((x) => [x.t, x.memory !== undefined ? x.memory / divisor : undefined]), undefined, color, top,
      [0, top / 2, top], (x) => x.toFixed(top < 10 ? 1 : 0));
    this.legend([[tr("paměť procesu", "process memory") + (useGB ? " (GB)" : " (MB)"), rgba(color), false]], r.x + 44, maxY(r) - 22);
  }

  // MARK: cores
  private resolveSelectedColor(): void {
    const v = this.view!, sel = v.selected;
    if (!sel) { this.selectedColor = accent; return; }
    if (v.focus && v.focus.key === sel.key) { this.selectedColor = processPalette[v.focus.color]; return; }
    const row = v.rolling.processes.find((r) => r.key === sel.key);
    this.selectedColor = row ? processPalette[row.color] : accent;
  }
  private coreBar(id: number, r: R): void {
    const t = this.t, v = this.view!, p = this.p;
    const metric: CoreMetric | undefined = v.traceAvailable ? v.rolling.cores.find((c) => c.id === id) : undefined;
    const value = v.selected && !v.traceAvailable ? -1 : metric?.busy ?? v.coresLive[id] ?? -1;
    p.box(r, this.coreID === id ? rgba(accent, 0.2) : t.track, 5);
    const graph = rect(r.x + 3, r.y + 4, r.w - 6, r.h - 20);
    let y = maxY(graph);
    if (metric) {
      if (v.selected && v.selectedReady) {
        const selected = metric.selectedPercent, other = Math.max(0, metric.busy - selected);
        for (const [q, color] of [[selected, rgba(this.selectedColor)], [other, rgba(accent, 0.26)]] as [number, string][]) {
          const h = (graph.h * Math.min(100, Math.max(0, q))) / 100;
          p.box(rect(graph.x, y - h, graph.w, h), color, 1); y -= h;
        }
      } else {
        const top = metric.segments.slice(0, 3);
        for (const s of top) {
          const h = (graph.h * s.percent) / 100;
          p.box(rect(graph.x, y - h, graph.w, h), s.kind === "application" ? rgba(processPalette[s.color]) : t.muted, 1); y -= h;
        }
        const rest = Math.max(0, metric.busy - top.reduce((a, s) => a + s.percent, 0));
        const h = (graph.h * rest) / 100;
        p.box(rect(graph.x, y - h, graph.w, h), rgba(accent, 0.4), 1); y -= h;
      }
      if (metric.unknown > 0.1) {
        const h = (graph.h * Math.min(100, metric.unknown)) / 100;
        const missing = rect(graph.x, Math.max(graph.y, y - h), graph.w, Math.min(h, y - graph.y));
        const ctx = p.ctx;
        ctx.save(); ctx.beginPath(); ctx.rect(missing.x, missing.y, missing.w, missing.h); ctx.clip();
        ctx.strokeStyle = t.mutedA(0.5); ctx.lineWidth = 0.7; ctx.beginPath();
        for (let o = -graph.h; o <= graph.w + graph.h; o += 5) { ctx.moveTo(graph.x + o, graph.y); ctx.lineTo(graph.x + o + graph.h, maxY(graph)); }
        ctx.stroke(); ctx.restore();
        p.label("?", midX(r) - 4, r.y + 3, 11, t.muted, 600, 10);
      }
    } else if (value >= 0) {
      const h = (graph.h * value) / 100;
      p.box(rect(graph.x, maxY(graph) - h, graph.w, h), rgba(accent), 1);
    }
    p.label(`${id + 1}`, r.x + 3, maxY(r) - 15, 9, t.muted, 400, r.w - 4);
    this.coreHits.push([r, id]);
  }
  private coresCard(r: R): void {
    this.card(r);
    const t = this.t, v = this.view!, p = this.p, f = this.focus;
    const showFocus = !!f && v.selected?.key === f.key && v.traceAvailable;
    if (f) p.label(tr("JÁDRA · ", "CORES · ") + f.name, r.x + 18, r.y + 16, 12, rgba(processPalette[f.color]), 600, 200);
    else p.label(tr("JÁDRA", "CORES"), r.x + 18, r.y + 16, 12, t.muted, 600, 100);
    p.label(tr(`okno ${this.windowS} s · klik = detail jádra`, `window ${this.windowS} s · click = core detail`), r.x + (f ? 224 : 120), r.y + 17, 10, t.muted, 400, r.w - (f ? 242 : 138), true);
    if (!v.groups.length) { p.label(tr("Načítání topologie…", "Loading topology…"), r.x + 18, r.y + 50, 12, t.muted); return; }
    let y = r.y + 44;
    const inner = r.w - 32, cols = 12, gap = 4;
    for (const group of v.groups) {
      const rows = Math.ceil(group.ids.length / cols), h = 30 + rows * 48;
      const sub = rect(r.x + 16, y, inner, h);
      p.box(sub, t.dark ? `rgba(255,255,255,${t.glass ? 0.045 : 0.04})` : "rgba(0,0,0,0.035)", 10);
      const ids = new Set(group.ids), values = v.rolling.cores.filter((c) => ids.has(c.id));
      const loads = v.traceAvailable ? values.map((c) => c.busy) : group.ids.map((id) => v.coresLive[id]).filter((x) => x >= 0);
      const avg = f ? (showFocus && values.length ? values.reduce((a, c) => a + c.selectedPercent, 0) / values.length : -1)
        : loads.length ? loads.reduce((a, b) => a + b, 0) / loads.length : -1;
      p.label(`${group.name} · ${group.ids.length} ` + tr("jader", "cores"), sub.x + 10, sub.y + 8, 12, t.ink, 600, 200);
      p.label((v.traceAvailable && values.some((c) => c.unknown > 0.01) ? "≥" : "") + pct(avg), maxX(sub) - 90, sub.y + 8, 12, showFocus ? rgba(this.selectedColor) : rgba(cpuTint), 600, 80, true);
      const w = (sub.w - 20 - (cols - 1) * gap) / cols;
      group.ids.forEach((id, i) => this.coreBar(id, rect(sub.x + 10 + (i % cols) * (w + gap), sub.y + 30 + Math.floor(i / cols) * 48, w, 44)));
      y += h + 8;
    }
    if (f && !v.traceAvailable) p.label(tr("Rozpad po jádrech teď není dostupný.", "Per-core breakdown is not available now."), r.x + 18, maxY(r) - 22, 10, t.muted, 400, r.w - 36);
    else p.label(f ? tr("Barva = vybraný proces · světlá = ostatní · ? = nepřiřazeno · % = průměr procesu na jádro", "Color = selected process · light = others · ? = unknown · % = process average per core")
      : tr("Barvy = čas procesů · šedá = volno · ? = nepřiřazeno", "Colors = process time · gray = idle · ? = unknown"), r.x + 18, maxY(r) - 22, 10, t.muted, 400, r.w - 36);
  }

  // MARK: disks
  private disksCard(r: R): void {
    this.card(r);
    const t = this.t, v = this.view!, p = this.p;
    p.label(tr("DISKY", "DISKS"), r.x + 18, r.y + 16, 12, t.muted, 600, 100);
    p.label(tr("obnova 15 s", "refresh 15 s"), maxX(r) - 120, r.y + 17, 10, t.muted, 400, 104, true);
    this.disksRect = r; this.diskScrollMax = 0;
    if (!v.disks.length) { p.label(tr("Načítám disky…", "Loading disks…"), r.x + 18, r.y + 50, 12, t.muted, 400, r.w - 36); return; }
    const layout = diskLayout(v.disks.length, r.h - 44 - 6);
    const totalRows = Math.ceil(v.disks.length / layout.columns);
    this.diskScrollMax = Math.max(0, totalRows - layout.rows); this.diskScroll = Math.min(this.diskScroll, this.diskScrollMax);
    if (this.diskScrollMax > 0) {
      const below = Math.max(0, v.disks.length - (this.diskScroll + layout.rows) * layout.columns), above = this.diskScroll * layout.columns;
      p.label((above > 0 ? `↑${above} ` : "") + (below > 0 ? `↓${below} ` : "") + tr("· posuň", "· scroll"), maxX(r) - 230, r.y + 17, 10, t.muted, 400, 100, true);
    }
    const gap = 14, colW = (r.w - 36 - gap * (layout.columns - 1)) / layout.columns;
    v.disks.slice(this.diskScroll * layout.columns, (this.diskScroll + layout.rows) * layout.columns).forEach((d, i) => {
      const col = i % layout.columns, row = Math.floor(i / layout.columns);
      this.diskCell(d, rect(r.x + 18 + col * (colW + gap), r.y + 44 + row * layout.rowHeight, colW, layout.rowHeight), layout.columns > 1, layout.tight);
    });
  }
  private diskCell(d: View["disks"][number], c: R, compact: boolean, tight: boolean): void {
    const t = this.t, p = this.p, y = c.y;
    const temp = d.temperature;
    const usedPct = d.total > 0 ? (d.used / d.total) * 100 : 0;
    const drive = /^[A-Za-z]:\\?$/.test(d.mount) ? d.mount.slice(0, 2) : undefined;
    const volume = drive ?? (d.mount === "/" ? undefined : d.mount.split("/").filter(Boolean).pop());
    const title = volume ?? d.name;
    if (compact) {
      const size = bytesTB(d.total), sw = p.textWidth(size, 10) + 4;
      p.label(title, c.x, y, tight ? 11 : 12, t.ink, 600, c.w - sw - 6);
      p.label(size, maxX(c) - sw, y + (tight ? 1 : 2), 10, t.muted, 400, sw, true);
    } else {
      const tw = Math.min(170, p.textWidth(title, 13, 600));
      p.label(title, c.x, y, 13, t.ink, 600, 170);
      p.label((volume !== undefined ? d.name + " · " : "") + bytesTB(d.total), c.x + tw + 8, y + 1, 11, t.muted, 400, Math.max(40, c.w - tw - 8 - 96));
      if (finite(temp)) this.pill(`SSD ${temp.toFixed(0)} °C`, maxX(c) + 2, y - 2, tempTint(temp));
      else this.mutedPill("— °C", maxX(c) + 2, y - 2, tr("Disk nehlásí teplotu.", "The disk does not report a temperature."));
    }
    const bar = rect(c.x, y + (tight ? 15 : compact ? 18 : 21), c.w, tight ? 6 : compact ? 7 : 9);
    p.box(bar, t.track, compact ? 3 : 4);
    if (d.total > 0) {
      let x = bar.x;
      const parts: [number, string][] = d.dataUsed !== undefined ? [[d.dataUsed, rgba(systemBlue)], [d.systemUsed ?? 0, rgba(systemBlue, 0.5)]] : [[d.used, rgba(systemBlue)]];
      for (const [part, color] of parts) { if (!(part > 0)) continue; const w = bar.w * (part / d.total); p.box(rect(x, bar.y, w, bar.h), color, 2); x += w; }
    }
    if (compact) {
      let line = tr(`${usedPct.toFixed(0)} % · volno ${bytesTB(d.free)}`, `${usedPct.toFixed(0)} % · free ${bytesTB(d.free)}`);
      if (finite(temp)) line += ` · ${temp.toFixed(0)} °C`;
      p.label(line, c.x, maxY(bar) + (tight ? 1 : 3), 10, finite(temp) && temp > 60 ? rgba(tempTint(temp)) : t.muted, 400, c.w);
    } else {
      let line = tr(`obsazeno ${usedPct.toFixed(0)} % · ${bytesTB(d.used)} z ${bytesTB(d.total)}`, `used ${usedPct.toFixed(0)} % · ${bytesTB(d.used)} of ${bytesTB(d.total)}`);
      if (d.dataUsed !== undefined) line += ` · Data ${bytesTB(d.dataUsed)} · ` + tr("systém ", "system ") + bytesTB(d.systemUsed ?? 0);
      line += ` · ${d.fs}`;
      p.label(line, c.x, y + 35, 10, t.muted, 400, c.w);
    }
  }

  // MARK: process table
  private processTable(r: R): void {
    this.card(r);
    const t = this.t, v = this.view!, p = this.p;
    p.label(tr("PROCESY", "PROCESSES"), r.x + 18, r.y + 16, 12, t.muted, 600, 120);
    p.label(`${this.rows.length} · ` + tr("řazení po 5 s", "sorted every 5 s") + (this.hover || this.state.freeze ? tr(" · podrženo", " · held") : ""), r.x + 110, r.y + 17, 10, t.muted, 400, 300);
    const x0 = r.x + 18, liveX = r.x + 380, rollX = r.x + 480, gpuX = r.x + 580, memX = r.x + 690, sparkX = r.x + 810, pidX = maxX(r) - 90;
    const effective: ProcessSort = !v.traceAvailable && this.state.sort === "rolling" ? "live" : this.state.sort;
    const headers: [string, number, number, ProcessSort | undefined][] = [
      [tr("Proces", "Process"), x0, 300, "name"], [(v.traceAvailable ? tr("Živě", "Live") : "CPU 1 s") + "¹", liveX, 95, "live"],
      [`CPU ${this.windowS} s¹`, rollX, 95, "rolling"], [`GPU ${this.windowS} s²`, gpuX, 105, "gpu"], [tr("Paměť³", "Memory³"), memX, 110, "memory"],
      ["CPU · 60 s", sparkX, 150, undefined], ["PID", pidX, 60, "pid"],
    ];
    for (const [title, x, w, sort] of headers) {
      const suffix = sort && sort === effective ? (this.state.ascending ? " ↑" : " ↓") : "";
      p.label(title + suffix, x, r.y + 46, 11, t.muted, 600, w);
      if (sort) this.headerHits.push([rect(x, r.y + 41, w, 24), sort]);
    }
    const top = r.y + 72, rowHeight = 24, count = Math.max(0, Math.floor((r.h - 100) / rowHeight));
    this.visibleRows = Math.max(1, count);
    const start = Math.min(this.scrollOffset, Math.max(0, this.rows.length - count));
    const ge = v.traceAvailable && v.rolling.attributionCoverage < 0.9999 ? "≥" : "";
    this.rows.slice(start, start + count).forEach((row, i) => {
      const y = top + i * rowHeight, hit = rect(r.x + 8, y - 1, r.w - 16, 23);
      if (v.selected?.key === row.key) p.box(hit, t.selection, 5);
      const color = processPalette[row.color];
      p.box(rect(x0, y + 5, 8, 8), rgba(color), 4);
      p.label(row.name, x0 + 16, y, 12, t.ink, 500, liveX - x0 - 24);
      p.label(ge + row.liveCores.toFixed(2), liveX, y, 12, t.ink, 400, 90);
      p.label(row.hasRolling ? ge + row.rollingCores.toFixed(2) : "—", rollX, y, 12, rgba(color), 600, 90);
      p.label(row.gpuPercent !== undefined ? `${row.gpuPercent.toFixed(1)} %` : "—", gpuX, y, 12, row.gpuPercent === undefined ? t.muted : rgba(gpuTint), 600, 90);
      p.label(row.memoryBytes !== undefined ? memText(row.memoryBytes).join(" ") : "—", memX, y, 12, row.memoryBytes === undefined ? t.muted : rgba(memTint), 600, 100);
      p.sparkline(row.spark, rect(sparkX, y + 2, pidX - sparkX - 24, 17), color, t.track);
      p.label(`${row.pid}`, pidX, y, 11, t.muted, 400, 70, true);
      this.rowHits.push([hit, row]);
    });
    if (!this.rows.length) p.label(tr("Sbírám první interval…", "Collecting the first interval…"), x0, top + 12, 12, t.muted, 400, r.w - 36);
    p.label(v.windows
      ? tr("¹ jádra: 1,00 = 100 % jednoho jádra · ≥ = známé minimum · ² vytížení GPU enginů procesu, 100 % = celé GPU · ³ soukromá pracovní sada teď, — = chráněný proces · klik na řádek zvýrazní proces",
        "¹ cores: 1.00 = 100 % of one core · ≥ = known minimum · ² GPU engine load of the process, 100 % = whole GPU · ³ private working set now, — = protected process · click a row to highlight the process")
      : tr("¹ jádra: 1,00 = 100 % jednoho jádra · ≥ = známé minimum · ² čas ve frontách GPU (odhad), 100 % = jedna GPU-sekunda za sekundu · ³ fyzická paměť teď, — = cizí proces · klik na řádek zvýrazní proces",
        "¹ cores: 1.00 = 100 % of one core · ≥ = known minimum · ² GPU queue time (estimate), 100 % = one GPU-second per second · ³ physical memory now, — = another user's process · click a row to highlight the process"),
    x0, maxY(r) - 22, 10, t.muted, 400, r.w - 36);
  }

  private footer(y: number): void {
    const t = this.t, v = this.view!, p = this.p;
    const cpuHz = this.focus ? (v.traceAvailable ? 4 : 1) : v.sampleHz;
    const cpuText = v.traceAvailable ? tr(`CPU/GPU = průměr ${this.windowS} s`, `CPU/GPU = ${this.windowS} s average`) : tr(`CPU = teď · GPU = průměr ${this.windowS} s`, `CPU = now · GPU = ${this.windowS} s average`);
    const parts = [cpuText + tr(" · paměť = teď", " · memory = now"),
      tr(`CPU teď = ${cpuHz === 4 ? "250 ms" : cpuHz === 2 ? "0,5 s" : "1 s"}`, `CPU now = ${cpuHz === 4 ? "250 ms" : cpuHz === 2 ? "0.5 s" : "1 s"}`),
      tr("grafy 10 min · bod 10 s", "charts 10 min · 10 s points"), tr("disky 15 s", "disks 15 s")];
    p.label(parts.join(" · "), 20, y, 10, t.muted, 400, 1000);
    const ps = v.s.portStatus;
    const status = ps?.traceStatus ? tr(ps.traceStatus, ps.traceStatusEn ?? ps.traceStatus) : "";
    const trace = v.traceAvailable ? tr("rozpad aktivní", "breakdown active") + tr(` · přiřazeno ${(v.rolling.attributionCoverage * 100).toFixed(0)} %`, ` · attributed ${(v.rolling.attributionCoverage * 100).toFixed(0)} %`)
      : status || tr("Rozpad není dostupný na zdroji", "Breakdown not available at the source");
    p.label(trace, 20, y + 20, 10, t.muted, 400, 800);
    p.label(this.versionLabel, 700, y + 20, 10, t.muted, 400, 480, true);
  }
  versionLabel = "Thermo";
  /** "Process … ended at HH:MM — showing the whole PC/Mac." for 10 s after an auto-return. */
  note?: Note;
  /** Shown instead of a dashboard while the selected host has no data (name · connection state). */
  pending?: string;
  /** Drop the shown host's data (another host was selected). */
  clear(pending?: string): void { this.view = undefined; this.pending = pending; this.closeBubble(); }

  // MARK: core detail bubble
  closeBubble(): void {
    this.coreID = undefined; this.selectedHistory = undefined;
    this.bubbleClose = this.bubbleRect = this.bubbleLive = undefined; this.bubbleRowHits = [];
    this.cb.core(undefined);
  }
  private coreBubble(id: number): void {
    const r = rect(30, 500, 470, 400), t = this.t, p = this.p, ctx = p.ctx;
    ctx.save();
    ctx.shadowBlur = 24; ctx.shadowOffsetY = 6; ctx.shadowColor = "rgba(0,0,0,0.45)";
    p.box(r, t.dark ? "rgba(33,33,33,0.98)" : "rgba(252,252,252,0.98)", 16);
    ctx.restore();
    this.historyHits = [];
    const first = this.rowHits.length;
    this.detailBody(r, id);
    this.bubbleRowHits = this.rowHits.slice(first).map(([h, row]) => [h, row as BreakdownRow]);
    this.rowHits.length = first;
    this.bubbleRect = r;
    const close = rect(maxX(r) - 34, r.y + 10, 24, 24);
    p.label("✕", close.x + 6, close.y + 3, 13, t.muted, 600, 20);
    this.bubbleClose = close;
    if (this.selectedHistory !== undefined) {
      const live = rect(maxX(r) - 118, r.y + 12, 76, 22);
      p.box(live, rgba(cpuTint, 0.2), 11);
      p.label(tr("● Živě", "● Live"), live.x + 12, live.y + 3, 12, t.dark ? rgba(cpuTint) : t.ink, 600, 60);
      this.bubbleLive = live;
    } else this.bubbleLive = undefined;
  }
  private detailBody(r: R, coreID: number): void {
    const t = this.t, v = this.view!, p = this.p;
    const historical = this.selectedHistory !== undefined ? v.history.find((h) => h.id === this.selectedHistory) : undefined;
    const title = historical ? tr(`Jádro ${coreID + 1} · historický interval 10 s`, `Core ${coreID + 1} · historical 10 s interval`)
      : v.traceAvailable ? tr(`Jádro ${coreID + 1} · ${this.windowS} s rolling`, `Core ${coreID + 1} · ${this.windowS} s rolling`) : tr(`Jádro ${coreID + 1} · rozpad nedostupný`, `Core ${coreID + 1} · breakdown unavailable`);
    p.label(title, r.x + 16, r.y + 12, 17, t.ink, 600, r.w - 140);
    p.label(historical ? (historical.compacted ? `Pokrytí ${historical.traceCovered.toFixed(2)} / 10 s · podíl celé kapacity jádra` : "Interval ještě není uzavřený · historický rozpad zatím není dostupný")
      : v.traceAvailable ? `Časové pokrytí ${(v.rolling.coverage * 100).toFixed(1)} % · podíl celé kapacity jádra` : "Aktuální rozpad není dostupný. Historie zůstává k dispozici.", r.x + 16, r.y + 42, 11, t.muted, 400, r.w - 32);
    let entries: BreakdownRow[];
    let denominator: number;
    if (historical && historical.attribution) { entries = [...historical.attribution].sort((a, b) => b.ns - a.ns); denominator = 10; }
    else { entries = v.traceAvailable && v.selectedCore === coreID ? v.rolling.selectedRows : []; denominator = v.rolling.spanSeconds; }
    if (entries.length > 9) {
      const categories = entries.filter((e) => e.kind !== "application" && e.kind !== "other");
      const apps = entries.filter((e) => e.kind === "application"), count = Math.max(0, 8 - categories.length);
      let rest = entries.filter((e) => e.kind === "other").reduce((a, e) => a + e.ns, 0);
      rest += apps.slice(count).reduce((a, e) => a + e.ns, 0);
      entries = [...categories, ...apps.slice(0, count)];
      if (rest > 0) entries.push({ key: "-2:0:other", pid: -2, birth: "0", name: "Ostatní procesy", kind: "other", ns: rest });
      entries.sort((a, b) => b.ns - a.ns);
    }
    const names: Record<string, string> = { idle: "Nečinnost", system: "Systém", interrupt: "Přerušení", unattributed: "Nepřiřazeno" };
    entries.slice(0, 9).forEach((row, i) => {
      const y = r.y + 75 + i * 26, q = (row.ns / Math.max(1, denominator * 1e9)) * 100;
      const color = row.kind === "application" ? rgba(processPalette[processColor(row.pid, row.birth, row.name)]) : t.muted;
      p.label((names[row.kind] ?? row.name) + (row.pid > 0 && row.kind === "application" ? ` · ${row.pid}` : ""), r.x + 16, y, 12, t.ink, 400, r.w * 0.52);
      const meter = rect(r.x + r.w * 0.55, y + 5, r.w * 0.25, 8);
      p.box(meter, t.track, 2);
      if (finite(q) && q >= 0) p.box(rect(meter.x, meter.y, (meter.w * Math.min(100, q)) / 100, meter.h), color, 2);
      p.label(pct(q), maxX(r) - 85, y, 12, color, 600, 70);
      if (row.kind === "application") this.rowHits.push([rect(r.x + 8, y, r.w - 16, 24), row]);
    });
    if (!entries.length) p.label(v.traceAvailable ? tr("Sbírám první interval…", "Collecting the first interval…") : "", r.x + 16, r.y + 80, 12, t.muted, 400, r.w - 32);
    // 30 × 10 s history of this core; the rightmost, still filling column has its own background.
    const bins = v.history, w = (r.w - 32 - 29 * 3) / 30, graph = rect(r.x + 16, maxY(r) - 58, r.w - 32, 32);
    for (let i = 0; i < 30; i++) {
      const cell = rect(graph.x + i * (w + 3), graph.y, w, graph.h);
      const index = i - (30 - bins.length);
      const b = bins[index];
      const open = b !== undefined && index === bins.length - 1;
      p.box(cell, open ? rgba(accent, 0.16) : t.track, 1);
      if (!b) continue;
      const load = b.coreLoad;
      if (finite(load)) {
        const h = Math.max(1, (cell.h * Math.max(0, Math.min(100, load))) / 100);
        p.box(rect(cell.x, maxY(cell) - h, w, h), rgba(accent, open ? 0.55 : 1), 1);
      }
      this.historyHits.push([cell, b.id]);
      const start = new Date(b.id * 10000), end = new Date((b.id + 1) * 10000);
      const fmt = (d: Date) => d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit", second: "2-digit" });
      this.tipHits.push([cell, `${fmt(start)}–${fmt(end)} · ${tr("jádro", "core")} ${coreID + 1}: ${pct(load)}` + (open ? tr(" · neúplný, plní se", " · incomplete, filling") : "")]);
      if (this.selectedHistory === b.id) p.strokeRound(rect(cell.x - 1, cell.y - 1, cell.w + 2, cell.h + 2), t.ink, 0, 1);
    }
    p.label("Historie CPU čítačů · 10 s / sloupec · kliknutím vybereš rozpad", r.x + 16, maxY(r) - 22, 10, t.muted, 400, r.w - 32);
  }

  // MARK: input (logical coordinates)
  tooltip(x: number, y: number): string {
    for (let i = this.tipHits.length - 1; i >= 0; i--) if (inside(this.tipHits[i][0], x, y)) return this.tipHits[i][1];
    return "";
  }
  pointerMove(x: number, y: number): boolean {
    const was = this.hover;
    this.hover = inside(this.tableRect, x, y);
    return was !== this.hover;
  }
  pointerLeave(): boolean { const was = this.hover; this.hover = false; return was; }
  isClickable(x: number, y: number): boolean {
    if (this.coreID !== undefined && inside(this.bubbleRect, x, y)) {
      return inside(this.bubbleClose, x, y) || inside(this.bubbleLive, x, y) || this.historyHits.some((h) => inside(h[0], x, y)) || this.bubbleRowHits.some((h) => inside(h[0], x, y));
    }
    return [this.coreHits, this.headerHits, this.rowHits, this.linkHits].some((hits) => hits.some((h) => inside(h[0], x, y)));
  }
  /** The process row (table or core-detail bubble) under the pointer, for the right-click menu. */
  rowAt(x: number, y: number): RowTarget | undefined {
    if (this.coreID !== undefined && inside(this.bubbleRect, x, y)) {
      const b = this.bubbleRowHits.find((h) => inside(h[0], x, y))?.[1];
      return b ? { key: b.key, pid: b.pid, birth: b.birth, name: b.name, kind: b.kind, row: this.rows.find((r) => r.key === b.key) } : undefined;
    }
    const hit = this.rowHits.find((h) => inside(h[0], x, y))?.[1];
    if (!hit || !("liveCores" in hit)) return undefined;
    this.lastInteraction = performance.now();
    return { key: hit.key, pid: hit.pid, birth: hit.birth, name: hit.name, kind: "application", row: hit };
  }
  click(x: number, y: number): void {
    this.lastInteraction = performance.now();
    const v = this.view;
    if (this.coreID !== undefined && inside(this.bubbleRect, x, y)) {
      if (inside(this.bubbleClose, x, y)) this.closeBubble();
      else if (inside(this.bubbleLive, x, y)) this.selectedHistory = undefined;
      else {
        const hh = this.historyHits.find((h) => inside(h[0], x, y));
        const br = this.bubbleRowHits.find((h) => inside(h[0], x, y));
        if (hh) this.selectedHistory = hh[1];
        else if (br) this.toggleProcess(br[1].key, br[1].pid, br[1].birth, br[1].name);
      }
      this.cb.changed();
      return;
    }
    const link = this.linkHits.find((h) => inside(h[0], x, y));
    if (link) { link[1](); return; }
    const core = this.coreHits.find((h) => inside(h[0], x, y));
    if (core) {
      if (this.coreID === core[1]) this.closeBubble();
      else { this.selectedHistory = undefined; this.coreID = core[1]; this.cb.core(core[1]); }
      this.cb.changed();
      return;
    }
    const header = this.headerHits.find((h) => inside(h[0], x, y));
    if (header) {
      if (this.state.sort === header[1]) this.state.ascending = !this.state.ascending;
      else { this.state.sort = header[1]; this.state.ascending = header[1] === "name" || header[1] === "pid"; }
      if (v) this.update(v);
      this.cb.changed();
      return;
    }
    const row = this.rowHits.find((h) => inside(h[0], x, y));
    if (row) { const m = row[1]; this.toggleProcess(m.key, m.pid, m.birth, m.name); this.cb.changed(); }
  }
  private toggleProcess(key: string, pid: number, birth: string, name?: string): void {
    const same = this.view?.selected?.key === key;
    this.cb.select(same ? undefined : { key, pid, birth, name });
  }
  wheel(x: number, y: number, deltaY: number, pixels: boolean): boolean {
    if (this.diskScrollMax > 0 && inside(this.disksRect, x, y)) {
      this.scrollRemainder += -deltaY / (pixels ? 24 : 1);
      const delta = Math.trunc(this.scrollRemainder); this.scrollRemainder -= delta;
      this.diskScroll = Math.max(0, Math.min(this.diskScrollMax, this.diskScroll - delta));
      return true;
    }
    if (!inside(this.tableRect, x, y)) return false;
    this.scrollRemainder += -deltaY / (pixels ? 24 : 1);
    const delta = Math.trunc(this.scrollRemainder); this.scrollRemainder -= delta;
    this.scrollOffset = Math.max(0, Math.min(Math.max(0, this.rows.length - this.visibleRows), this.scrollOffset - delta));
    this.lastInteraction = performance.now();
    return true;
  }
}

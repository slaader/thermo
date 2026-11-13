// SharedSnapshot → what the views draw. A port of RemotePresentation.snapshot (SharedMapping.swift),
// Snapshot.applyMonitoringData (MonitoringData.swift), RemotePresentation.focus (ProcessFocus.swift),
// ProcessFocusTrend (ThermoCore/ProcessFocus.swift) and ProcessOrder (Rolling.swift).

import { finite, processColor } from "./palette";
import { ownerKey } from "./wire";
import type { CoreHistory, DiskSpace, HistoryReading, MemoryBreakdown, OwnerIdentity, SharedSnapshot, TrendPoint } from "./wire";

export interface Segment { key: string; kind: string; name: string; color: number; percent: number }
export interface CoreMetric { id: number; busy: number; unknown: number; segments: Segment[]; selectedPercent: number }
export interface ProcessMetric {
  key: string; pid: number; birth: string; name: string; color: number;
  liveCores: number; rollingCores: number; spark: (number | null)[]; hasRolling: boolean;
  gpuPercent?: number; memoryBytes?: number;
}
export interface BreakdownRow { key: string; pid: number; birth: string; name: string; kind: string; ns: number }
export interface FocusPoint { t: number; cpu?: number; cpuPeak?: number; gpu?: number; memory?: number }
export type MemoryState = "ok" | "denied" | "olderHost" | "gone" | "unverified";
export interface Focus {
  key: string; pid: number; birth: string; name: string; color: number;
  liveCores?: number; rollingCores?: number; gpuPercent?: number; gpuNow?: number;
  memory?: number; memoryState: MemoryState; trend: FocusPoint[];
}
export interface HistoryBin {
  id: number; cpu?: number; gpu?: number; temperature?: number;
  /** Load of the selected core and its owner breakdown (from CoreHistory). */
  coreLoad?: number; attribution?: BreakdownRow[]; compacted: boolean; traceCovered: number;
}
/** The focused process. `name` is remembered at focus time, so the banner never degrades to
 *  "PID n · PID n" once the host stops listing it. */
export interface Selected { key: string; pid: number; birth: string; name?: string }

export interface View {
  s: SharedSnapshot;
  hostName: string; windows: boolean;
  windowSeconds: number; sampleHz: number; traceAvailable: boolean;
  /** Live load per core, -1 = no value. */
  coresLive: number[]; cpu: number;
  gpu: number; gpuRolling: number;
  cpuTemp?: number; gpuTemp?: number; hotspot?: number; hottest?: number;
  groups: { name: string; ids: number[] }[]; coreCount: number; gpuCores?: number;
  rolling: {
    cores: CoreMetric[]; processes: ProcessMetric[]; selectedRows: BreakdownRow[];
    spanSeconds: number; coverage: number; attributionCoverage: number; cpu: number;
  };
  history: HistoryBin[]; trends: TrendPoint[];
  memoryBreakdown?: MemoryBreakdown; memoryUsed: number; memoryTotal: number;
  disks: DiskSpace[];
  gpuAttributedPercent?: number;
  selected?: Selected; selectedReady: boolean; selectedCore?: number;
  focus?: Focus;
  /** Monotonic ms of this view, for the 5 s re-ranking and the big numbers. */
  time: number;
}

class Stat {
  sum = 0; weight = 0; max = -Infinity;
  add(v: number | undefined, w = 1): void {
    if (!finite(v)) return;
    this.sum += v * w; this.weight += w; if (v > this.max) this.max = v;
  }
  get mean(): number | undefined { return this.weight > 0 ? this.sum / this.weight : undefined; }
  get peak(): number | undefined { return this.weight > 0 ? this.max : undefined; }
}

/** 10-minute trend of the selected process; starts at the selection (seeded from the 60 s sparkline). */
class FocusTrend {
  owner?: string;
  private bins = new Map<number, { cpu: Stat; gpu: Stat; memory: Stat }>();
  private newest?: number;
  reset(owner?: string): void { this.owner = owner; this.bins.clear(); this.newest = undefined; }
  add(owner: string, unix: number, cores?: number, gpu?: number, memory?: number, weight = 1): void {
    if (!finite(unix) || unix <= 0 || !(weight > 0)) return;
    if (owner !== this.owner) this.reset(owner);
    const id = Math.floor(unix / 10);
    if (this.newest !== undefined && id < this.newest - 1) { this.bins.clear(); this.newest = undefined; }
    let b = this.bins.get(id);
    if (!b) { b = { cpu: new Stat(), gpu: new Stat(), memory: new Stat() }; this.bins.set(id, b); }
    b.cpu.add(finite(cores) && cores >= 0 ? cores : undefined, weight);
    b.gpu.add(finite(gpu) && gpu >= 0 ? gpu : undefined, weight);
    b.memory.add(memory, weight);
    if (this.newest === undefined || id > this.newest) {
      this.newest = id;
      for (const k of [...this.bins.keys()]) if (k <= id - 60) this.bins.delete(k);
    }
  }
  seed(owner: string, end: number, perSecond: (number | null)[]): void {
    this.reset(owner);
    perSecond.forEach((v, i) => { if (v !== null) this.add(owner, end - (perSecond.length - 1 - i), v); });
  }
  get points(): FocusPoint[] {
    return [...this.bins.keys()].sort((a, b) => a - b).map((k) => {
      const b = this.bins.get(k)!;
      return { t: k * 10, cpu: b.cpu.mean, cpuPeak: b.cpu.peak, gpu: b.gpu.mean, memory: b.memory.mean };
    });
  }
}

export class Presentation {
  selected?: Selected;
  selectedCore?: number;
  coreHistory?: CoreHistory;
  private sparks = new Map<string, Map<number, [number, number]>>();
  private lastSample?: number;
  private focusTrend = new FocusTrend();

  select(p?: Selected): void { this.selected = p; }

  view(s: SharedSnapshot): View {
    const sampleHz = s.sampleHz ?? 4;
    const selected = this.selected;
    const ready = !selected || s.selections.some((id) => ownerKey(id) === selected.key);
    const span = s.spanNS;
    const cores: CoreMetric[] = [];
    const selectedRows: BreakdownRow[] = [];
    let busySum = 0, unknownSum = 0;
    for (const core of s.cores) {
      let busy = 0, unknown = 0, highlight = 0;
      const segments: Segment[] = [];
      for (const share of core.shares) {
        const o = s.owners[share.owner];
        if (!o) continue;
        const key = ownerKey(o.identity), kind = o.identity.kind;
        const p = span > 0 ? (share.ns / span) * 100 : 0;
        if (kind === "unattributed") unknown += p;
        else if (kind !== "idle") {
          busy += p;
          segments.push({ key, kind, name: o.name, color: processColor(o.identity.pid, o.identity.birth, o.name), percent: p });
        }
        if (selected && key === selected.key) highlight += p;
        if (core.id === this.selectedCore) selectedRows.push({ key, pid: o.identity.pid, birth: o.identity.birth, name: o.name, kind, ns: share.ns });
      }
      if (!s.traceAvailable) { busy = (core.rolling ?? 0) * core.sampleCoverage; unknown = (1 - core.sampleCoverage) * 100; }
      busySum += busy; unknownSum += unknown;
      segments.sort((a, b) => b.percent - a.percent);
      cores.push({ id: core.id, busy, unknown, segments, selectedPercent: ready ? highlight : 0 });
    }

    // Per-second sparkline buckets (60 s), one sample per source interval; longer gaps stay holes.
    const bucket = Math.max(0, Math.floor(s.sampleContinuous)), oldest = bucket - 59;
    const dt = this.lastSample === undefined ? 0 : s.sampleContinuous - this.lastSample;
    const focusWeight = this.lastSample === undefined ? 1 / sampleHz : dt > 0 && dt < 1.6 ? dt : 0;
    this.lastSample = s.sampleContinuous;
    for (const [key, history] of this.sparks) {
      for (const k of history.keys()) if (k < oldest) history.delete(k);
      if (history.size === 0) this.sparks.delete(key);
    }
    const gpuWindow = s.gpuWindows?.find((w) => w.seconds === (s.gpuWindowSeconds ?? s.windowSeconds));
    const gpuRows = gpuWindow?.consumers ?? s.gpuConsumers ?? [];
    const gpuByOwner = new Map(gpuRows.map((r) => [ownerKey(r.owner), r.percent]));
    const processes: ProcessMetric[] = [];
    for (const p of s.processes) {
      const o = s.owners[p.owner];
      if (!o) continue;
      const key = ownerKey(o.identity);
      let history = this.sparks.get(key);
      if (!history) { history = new Map(); this.sparks.set(key, history); }
      if (dt > 0 && dt < 1.6) {
        const cur = history.get(bucket) ?? [0, 0];
        history.set(bucket, [cur[0] + p.live * dt, cur[1] + dt]);
      }
      const spark: (number | null)[] = [];
      for (let i = 0; i < 60; i++) {
        const v = history.get(bucket - (59 - i));
        spark.push(v && v[1] >= 0.7 ? v[0] / v[1] : null);
      }
      processes.push({
        key, pid: o.identity.pid, birth: o.identity.birth, name: o.name,
        color: processColor(o.identity.pid, o.identity.birth, o.name),
        liveCores: p.live, rollingCores: p.rolling, spark, hasRolling: s.traceAvailable,
        gpuPercent: gpuByOwner.get(key) ?? p.gpuPercent, memoryBytes: p.memoryBytes,
      });
    }
    // A GPU consumer the CPU list does not carry still gets a row, with zero CPU.
    const listed = new Set(processes.map((p) => p.key));
    for (const c of gpuRows) {
      const key = ownerKey(c.owner);
      if (c.percent > 0 && !listed.has(key)) {
        processes.push({
          key, pid: c.owner.pid, birth: c.owner.birth, name: c.name, color: processColor(c.owner.pid, c.owner.birth, c.name),
          liveCores: 0, rollingCores: 0, spark: new Array(60).fill(null), hasRolling: s.traceAvailable, gpuPercent: c.percent,
        });
      }
    }

    const coreCount = s.host.cores || s.cores.length || 1;
    const history: HistoryBin[] = s.history.map((h: HistoryReading) => ({
      id: h.id, cpu: h.cpu, gpu: h.gpu, temperature: h.temperature, compacted: false, traceCovered: 0,
    }));
    const ch = this.coreHistory;
    if (ch && ch.core === this.selectedCore) {
      for (const entry of ch.bins) {
        const b = history.find((h) => h.id === entry.id);
        if (!b) continue;
        b.coreLoad = entry.load;
        b.attribution = entry.shares.map((r) => {
          const o = entry.owners[r.owner];
          return { key: ownerKey(o.identity), pid: o.identity.pid, birth: o.identity.birth, name: o.name, kind: o.identity.kind, ns: r.ns };
        });
        b.compacted = entry.shares.length > 0;
        b.traceCovered = entry.coveredNS / 1e9;
      }
    }

    const coresLive = s.cores.map((c) => (finite(c.live) ? c.live : -1));
    const validLive = coresLive.filter((v) => v >= 0);
    const m = s.memoryBreakdown;
    const view: View = {
      s, hostName: s.host.name, windows: /windows/i.test(s.host.os),
      windowSeconds: s.windowSeconds, sampleHz, traceAvailable: s.traceAvailable,
      coresLive, cpu: validLive.length === coresLive.length && validLive.length > 0 ? validLive.reduce((a, b) => a + b, 0) / validLive.length : NaN,
      gpu: finite(s.gpu) ? s.gpu : NaN, gpuRolling: finite(s.gpuRolling) ? s.gpuRolling : NaN,
      cpuTemp: s.cpuTemperature, gpuTemp: s.gpuTemperature, hotspot: s.gpuHotspotTemperature,
      hottest: [s.cpuTemperature, s.gpuTemperature].filter(finite).reduce<number | undefined>((a, b) => (a === undefined || b > a ? b : a), undefined),
      groups: s.host.groups, coreCount, gpuCores: s.host.gpuCores,
      rolling: {
        cores, processes, selectedRows: selectedRows.sort((a, b) => b.ns - a.ns),
        spanSeconds: span / 1e9, coverage: span > 0 ? s.traceCoveredNS / span : 0,
        attributionCoverage: 1 - unknownSum / coreCount / 100, cpu: busySum / coreCount,
      },
      history, trends: s.trends ?? [],
      memoryBreakdown: m, memoryUsed: m?.used ?? s.memory?.usedBytes ?? 0, memoryTotal: m?.total ?? s.memory?.totalBytes ?? 0,
      disks: s.disks ?? [], gpuAttributedPercent: gpuWindow?.attributedPercent ?? s.gpuAttributedPercent,
      selected, selectedReady: ready, selectedCore: this.selectedCore, time: performance.now(),
    };
    if (selected && ready) {
      view.focus = this.focus(s, selected, processes, focusWeight);
    } else this.focusTrend.reset(undefined);
    return view;
  }

  private focus(s: SharedSnapshot, selected: Selected, metrics: ProcessMetric[], weight: number): Focus {
    const index = s.owners.findIndex((o) => ownerKey(o.identity) === selected.key);
    const row = index >= 0 ? s.processes.find((p) => p.owner === index) : undefined;
    const name = index >= 0 ? s.owners[index].name : selected.name || `PID ${selected.pid}`;
    const owner = (id: OwnerIdentity): boolean => ownerKey(id) === selected.key;
    const window = s.gpuWindows?.find((w) => w.seconds === s.windowSeconds);
    const gpu = window ? (window.consumers.find((c) => owner(c.owner))?.percent ?? 0) : s.gpuWindowSeconds === s.windowSeconds ? row?.gpuPercent : undefined;
    const now = s.gpuWindows?.find((w) => w.seconds === 1);
    const gpuNow = now ? (now.consumers.find((c) => owner(c.owner))?.percent ?? 0) : undefined;
    if (this.focusTrend.owner !== selected.key) {
      const metric = metrics.find((m) => m.key === selected.key);
      if (metric) this.focusTrend.seed(selected.key, s.sampleUnix, metric.spark);
      else this.focusTrend.reset(selected.key);
    }
    if (weight > 0) this.focusTrend.add(selected.key, s.sampleUnix, row?.live, gpuNow, row?.memoryBytes, weight);
    let birth = 0n;
    try { birth = BigInt(selected.birth); } catch { /* invalid stays 0 */ }
    const state: MemoryState = row?.memoryBytes !== undefined ? "ok"
      : s.sampleHz === undefined ? "olderHost"
      : birth === 0n || birth >> 63n !== 0n ? "unverified"
      : row === undefined ? "gone" : "denied";
    return {
      key: selected.key, pid: selected.pid, birth: selected.birth, name, color: processColor(selected.pid, selected.birth, name),
      liveCores: row?.live, rollingCores: s.traceAvailable ? row?.rolling : undefined, gpuPercent: gpu, gpuNow,
      memory: row?.memoryBytes, memoryState: state, trend: this.focusTrend.points,
    };
  }
}

// MARK: process order — values change at the sample rate, the order at most every 5 s.

export type ProcessSort = "rolling" | "live" | "name" | "pid" | "gpu" | "memory";

function bucketOf(row: ProcessMetric, sort: ProcessSort): number | undefined {
  switch (sort) {
    case "rolling": return Math.round(row.rollingCores / 0.02);
    case "live": return Math.round(row.liveCores / 0.02);
    case "gpu": return row.gpuPercent === undefined ? undefined : Math.round(row.gpuPercent / 0.5);
    case "memory": return row.memoryBytes === undefined ? undefined : Math.round(row.memoryBytes / 1048576);
    default: return undefined;
  }
}

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
const birthLess = (a: string, b: string): boolean => (a.length !== b.length ? a.length < b.length : a < b);

export class ProcessOrder {
  private keys: string[] = [];
  private lastRank = -Infinity;
  private lastSort: ProcessSort = "rolling";
  private lastAscending = false;

  rows(input: ProcessMetric[], sort: ProcessSort, ascending: boolean, now: number, frozen: boolean): ProcessMetric[] {
    const lookup = new Map(input.map((r) => [r.key, r]));
    const unique = [...lookup.values()];
    this.keys = this.keys.filter((k) => lookup.has(k));
    const changed = sort !== this.lastSort || ascending !== this.lastAscending;
    if (this.keys.length === 0 || changed || (!frozen && now >= this.lastRank + 5000)) {
      const prior = new Map(this.keys.map((k, i) => [k, i]));
      const byPid = (a: ProcessMetric, b: ProcessMetric): number =>
        a.pid === b.pid ? (a.birth === b.birth ? 0 : birthLess(a.birth, b.birth) ? -1 : 1) : a.pid - b.pid;
      unique.sort((a, b) => {
        if (a.key === b.key) return 0;
        switch (sort) {
          case "name": {
            const n = collator.compare(a.name, b.name);
            if (n !== 0) return ascending ? n : -n;
            return byPid(a, b);
          }
          case "pid": return ascending ? byPid(a, b) : -byPid(a, b);
          default: {
            const bx = bucketOf(a, sort), by = bucketOf(b, sort);
            if ((bx === undefined) !== (by === undefined)) return bx !== undefined ? -1 : 1;
            if (bx !== undefined && by !== undefined && bx !== by) return ascending ? bx - by : by - bx;
            const p = prior.get(a.key) ?? Infinity, q = prior.get(b.key) ?? Infinity;
            if (p !== q) return p < q ? -1 : 1;
            return byPid(a, b);
          }
        }
      });
      this.keys = unique.map((r) => r.key);
      this.lastRank = now; this.lastSort = sort; this.lastAscending = ascending;
    } else {
      for (const r of unique) if (!this.keys.includes(r.key)) this.keys.push(r.key);
    }
    return this.keys.map((k) => lookup.get(k)!).filter(Boolean);
  }
}

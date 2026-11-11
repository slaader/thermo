// Canvas helpers mirroring Views.swift: label() with truncation and clipping, box() with the
// same corner rule, CanvasTheme colors. Coordinates are logical points with a top-left origin.

import { text } from "./i18n";
import { rgba, type RGB } from "./palette";

export const FONT = `"Segoe UI Variable Text", "Segoe UI", "SF Pro Text", system-ui, sans-serif`;

export interface R { x: number; y: number; w: number; h: number }
export const rect = (x: number, y: number, w: number, h: number): R => ({ x, y, w, h });
export const maxX = (r: R): number => r.x + r.w;
export const maxY = (r: R): number => r.y + r.h;
export const midX = (r: R): number => r.x + r.w / 2;
export const midY = (r: R): number => r.y + r.h / 2;
export const inside = (r: R | undefined, px: number, py: number): boolean =>
  !!r && px >= r.x && py >= r.y && px < r.x + r.w && py < r.y + r.h;

export type Color = string;

export class Theme {
  constructor(readonly dark: boolean, readonly glass: boolean) {}
  private gray = (x: number): Color => { const v = Math.round(x * 255); return `rgb(${v},${v},${v})`; };
  get background(): Color { return this.gray(this.dark ? 0.1 : 0.94); }
  get card(): Color { return this.gray(this.dark ? 0.145 : 1); }
  /** Glass card fill over Mica (the Mac draws NSGlassEffectView under a transparent canvas). */
  get glassCard(): Color { return this.dark ? "rgba(255,255,255,0.055)" : "rgba(255,255,255,0.62)"; }
  get glassStroke(): Color { return this.dark ? "rgba(255,255,255,0.075)" : "rgba(0,0,0,0.07)"; }
  get ink(): Color { return this.gray(this.dark ? 0.96 : 0.1); }
  get muted(): Color { return this.gray(this.dark ? 0.61 : 0.43); }
  get track(): Color {
    if (this.glass) return this.dark ? "rgba(255,255,255,0.09)" : "rgba(0,0,0,0.07)";
    return this.gray(this.dark ? 0.23 : 0.88);
  }
  get selection(): Color {
    if (this.glass) return this.dark ? "rgba(255,217,77,0.18)" : "rgba(255,204,26,0.22)";
    return this.dark ? "rgb(61,56,31)" : "rgb(255,242,199)";
  }
  mutedA(a: number): Color { return this.dark ? `rgba(156,156,156,${a})` : `rgba(110,110,110,${a})`; }
}

interface Layout { text: string; width: number }

export class Painter {
  private layouts = new Map<string, Layout>();
  constructor(public ctx: CanvasRenderingContext2D) {}

  font(size: number, weight = 400): string { return `${weight} ${size}px ${FONT}`; }

  textWidth(s: string, size: number, weight = 400): number {
    this.ctx.font = this.font(size, weight);
    return this.ctx.measureText(text(s)).width;
  }

  private layout(value: string, size: number, weight: number, width: number): Layout {
    const key = `${size}|${weight}|${Math.round(width)}|${value}`;
    const hit = this.layouts.get(key);
    if (hit) return hit;
    const ctx = this.ctx;
    ctx.font = this.font(size, weight);
    let t = value, w = ctx.measureText(t).width;
    if (w > width) {
      let lo = 0, hi = value.length;
      while (lo < hi) {
        const mid = Math.ceil((lo + hi) / 2);
        if (ctx.measureText(value.slice(0, mid) + "…").width <= width) lo = mid; else hi = mid - 1;
      }
      t = value.slice(0, lo).trimEnd() + "…";
      w = ctx.measureText(t).width;
    }
    const l = { text: t, width: w };
    if (this.layouts.size > 2400) this.layouts.clear();
    this.layouts.set(key, l);
    return l;
  }

  /** Mac label(): y is the top of the line; the text is clipped to (width × size·1.55). */
  label(value: string, x: number, y: number, size = 12, color: Color = "#fff", weight = 400, width = 900, alignRight = false): void {
    const l = this.layout(text(value), size, weight, width);
    const ctx = this.ctx;
    ctx.font = this.font(size, weight);
    ctx.fillStyle = color;
    ctx.textBaseline = "alphabetic";
    ctx.fillText(l.text, alignRight ? x + Math.max(0, width - l.width) : x, y + 1 + size * 0.95);
  }

  box(r: R, color: Color, radius = 12): void {
    if (!(r.w > 0 && r.h > 0)) return;
    const ctx = this.ctx;
    ctx.fillStyle = color;
    if (radius <= 2) { ctx.fillRect(r.x, r.y, r.w, r.h); return; }
    ctx.beginPath();
    ctx.roundRect(r.x, r.y, r.w, r.h, Math.min(radius, r.w / 2, r.h / 2));
    ctx.fill();
  }

  strokeRound(r: R, color: Color, radius: number, width = 1): void {
    const ctx = this.ctx;
    ctx.strokeStyle = color; ctx.lineWidth = width;
    ctx.beginPath(); ctx.roundRect(r.x, r.y, r.w, r.h, radius); ctx.stroke();
  }

  /** Arc in Mac degrees on a flipped canvas: 0° = 3 o'clock, -90° = 12 o'clock, clockwise. */
  arc(cx: number, cy: number, radius: number, from: number, to: number, color: Color, width: number, round = false): void {
    const ctx = this.ctx;
    ctx.beginPath();
    ctx.arc(cx, cy, radius, (from * Math.PI) / 180, (to * Math.PI) / 180, false);
    ctx.strokeStyle = color; ctx.lineWidth = width; ctx.lineCap = round ? "round" : "butt";
    ctx.stroke();
    ctx.lineCap = "butt";
  }

  line(points: [number, number][], color: Color, width: number, dash: number[] = []): void {
    if (points.length < 2) return;
    const ctx = this.ctx;
    ctx.beginPath(); ctx.moveTo(points[0][0], points[0][1]);
    for (const p of points.slice(1)) ctx.lineTo(p[0], p[1]);
    ctx.setLineDash(dash); ctx.strokeStyle = color; ctx.lineWidth = width; ctx.lineJoin = "round";
    ctx.stroke(); ctx.setLineDash([]);
  }

  /** Per-row sparkline with its own vertical scale (Mac sparkline()). */
  sparkline(values: (number | null)[], r: R, color: RGB, track: Color): void {
    this.box(r, track, 2);
    let maximum = 0.05;
    for (const v of values) if (v !== null && v > maximum) maximum = v;
    const step = r.w / Math.max(1, values.length);
    this.ctx.fillStyle = rgba(color);
    values.forEach((v, i) => {
      if (v === null) return;
      const h = Math.max(1, (v / maximum) * (r.h - 2));
      this.ctx.fillRect(r.x + i * step, maxY(r) - h, Math.max(1, step - 1), h);
    });
  }

  /** Greedy word wrap into at most `lines` labels. */
  wrapped(value: string, x: number, y: number, size: number, color: Color, width: number, lines: number): void {
    const rows: string[] = [];
    let current = "";
    for (const word of text(value).split(" ")) {
      const next = current ? `${current} ${word}` : word;
      if (this.textWidth(next, size) > width && current) { rows.push(current); current = word; } else current = next;
    }
    if (current) rows.push(current);
    rows.slice(0, lines).forEach((row, i) => this.label(row, x, y + i * (size + 4), size, color, 400, width));
  }
}

// Colors and number formats from Sources/ThermoApp/Views.swift (exact component values).

export type RGB = readonly [number, number, number];

const c = (r: number, g: number, b: number): RGB => [Math.round(r * 255), Math.round(g * 255), Math.round(b * 255)];

export const processPalette: RGB[] = [
  c(1, 0.78, 0.2), c(0.52, 0.49, 1), c(0.1, 0.77, 0.82), c(0.97, 0.39, 0.62),
  c(0.36, 0.78, 0.5), c(0.99, 0.53, 0.25), c(0.37, 0.64, 1), c(0.8, 0.48, 0.95),
];
export const accent = processPalette[1]; // purple CPU
export const gpuColor = processPalette[2]; // teal GPU
export const temperatureColor = processPalette[3]; // pink
// 0.8 dashboard tints.
export const cpuTint = c(1, 0.62, 0.42);
export const gpuTint = c(0.72, 0.61, 1);
export const memTint = c(0.31, 0.82, 0.77);
export const okTint = c(0.29, 0.87, 0.5);
export const warnTint = c(0.98, 0.8, 0.08);
export const badTint = c(0.97, 0.44, 0.44);
export const systemBlue: RGB = [10, 132, 255];
export const systemOrange: RGB = [255, 159, 10];

export const rgba = (rgb: RGB, a = 1): string => `rgba(${rgb[0]},${rgb[1]},${rgb[2]},${a})`;
export const loadTint = (p: number): RGB => (p > 85 ? badTint : p > 60 ? warnTint : okTint);
export const tempTint = (t: number): RGB => (t > 80 ? badTint : t > 60 ? warnTint : okTint);
export const blendBlack = (rgb: RGB, f: number): RGB => [rgb[0] * (1 - f), rgb[1] * (1 - f), rgb[2] * (1 - f)];

const colorCache = new Map<string, number>();
const MASK = (1n << 64n) - 1n;
/** Mac processColor(): stable palette index from PID + creation time; thermo-trace stays yellow. */
export function processColor(pid: number, birth: string, name: string): number {
  if (name === "thermo-trace" || name === "thermo-service.exe") return 0;
  const key = `${pid}:${birth}`;
  const hit = colorCache.get(key);
  if (hit !== undefined) return hit;
  let task: bigint;
  try { task = BigInt(birth) & MASK; } catch { task = 0n; }
  const pid32 = BigInt(pid >>> 0);
  let x = (task ^ ((pid32 * 0x9e3779b97f4a7c15n) & MASK)) & MASK;
  x ^= x >> 30n;
  x = (x * 0xbf58476d1ce4e5b9n) & MASK;
  x ^= x >> 27n;
  const index = 1 + Number(x % 7n);
  if (colorCache.size > 4096) colorCache.clear();
  colorCache.set(key, index);
  return index;
}

export const finite = (x: number | undefined | null): x is number => typeof x === "number" && Number.isFinite(x);
/** Mac pct(): "%.1f %%" with a dot (String(format:) is not localized). */
export const pct = (x: number | undefined | null): string => (finite(x) && x >= 0 ? `${x.toFixed(1)} %` : "—");
export const temp = (x: number | undefined | null): string => (finite(x) ? `${x.toFixed(0)} °C` : "—");
export function gib(b: number | undefined | null): string {
  if (!finite(b)) return "—";
  const g = b / 1073741824;
  return g >= 99.5 ? `${g.toFixed(0)} GB` : `${g.toFixed(1)} GB`;
}
export const bytesTB = (b: number): string => (b >= 1e12 ? `${(b / 1e12).toFixed(2)} TB` : `${(b / 1e9).toFixed(0)} GB`);
export function memText(b: number): [string, string] {
  const g = b / 1073741824;
  if (g >= 1) return [g >= 99.5 ? g.toFixed(0) : g.toFixed(1), "GB"];
  return [(b / 1048576).toFixed(0), "MB"];
}
/** 1-2-5 ceiling for auto-scaled process charts. */
export function niceCeil(x: number, minimum: number): number {
  const v = Math.max(minimum, Number.isFinite(x) ? x : minimum);
  const e = Math.pow(10, Math.floor(Math.log10(v)));
  const m = v / e;
  return (m <= 1 ? 1 : m <= 2 ? 2 : m <= 5 ? 5 : 10) * e;
}

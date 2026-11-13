// Wire types, written by hand from the Swift Codable structs (Sources/ThermoCore/Models.swift,
// Monitoring.swift, Readings.swift, WidgetExtras.swift). Field names and optionality match the Mac
// encoder: optional Swift properties are absent (not null) when nil.
//
// `birth` is a UInt64 (process creation time; on Windows a FILETIME ~1.3e17) and does not fit a JS
// number. `parseWire` keeps it as the exact decimal string from the JSON source text.

export type Birth = string;

export interface OwnerIdentity { pid: number; birth: Birth; kind: string }
export interface OwnerInfo { identity: OwnerIdentity; name: string }
export interface OwnerSlice { owner: number; ns: number }
export interface CoreGroupInfo { name: string; ids: number[] }

export interface HostInfo {
  id: string; name: string; model: string; os: string;
  cores: number; gpuCores?: number; groups: CoreGroupInfo[];
  traceCapability: string; gpuCoreCapability: string; gpuCoreReason: string;
}

export interface CoreReading { id: number; live?: number; rolling?: number; sampleCoverage: number; shares: OwnerSlice[] }
export interface ProcessReading { owner: number; live: number; rolling: number; gpuPercent?: number; memoryBytes?: number }
export interface HistoryReading { id: number; cpu?: number; gpu?: number; temperature?: number }
export interface MemoryReading { usedBytes: number; totalBytes: number }

export interface MemoryBreakdown {
  total: number; used: number;
  gpuHeld?: number; gpuActive?: number; gpuLimit?: number; gpuLimitSource?: string;
  swapUsed?: number; pressure?: number;
  compressed?: number; wired?: number; cached?: number; free?: number;
}

export interface TrendPoint {
  t: number; seconds: number;
  cpu?: number; cpuPeak?: number; gpu?: number; gpuPeak?: number;
  memoryUsed?: number; gpuHeld?: number; gpuActive?: number;
}

export interface GPUProcessReading { owner: OwnerIdentity; name: string; percent: number }
export interface GPUWindowReading { seconds: number; consumers: GPUProcessReading[]; attributedPercent: number }

export interface DiskSpace {
  name: string; mount: string; fs: string; total: number; free: number; used: number;
  physicalDevice?: string; dataUsed?: number; systemUsed?: number; temperature?: number;
}

export interface PowerValues { cpu: number; gpu: number; ane: number }
export interface PowerBin { id: number; values?: PowerValues; coveredSeconds: number }
export interface PowerSnapshot { source: string; estimated: boolean; values?: PowerValues; ageSeconds?: number; coveredSeconds: number; history: PowerBin[] }

export interface WidgetProcess { owner: OwnerInfo; cpuNS: number; color: number }
export interface ProcessWindow {
  windowSeconds: number; spanNS: number; coveredNS: number; unattributedNS: number;
  ageSeconds: number; rows: WidgetProcess[]; source?: string;
}

export interface SharedSnapshot {
  major: number; minor: number;
  host: HostInfo;
  session: string; sequence: number;
  sampleContinuous: number; sampleUnix: number;
  windowSeconds: number; spanNS: number; traceCoveredNS: number; traceEndContinuous?: number;
  attributionIncluded: boolean; traceAvailable: boolean;
  owners: OwnerInfo[]; cores: CoreReading[]; processes: ProcessReading[];
  selections: OwnerIdentity[]; processLimit: number;
  gpu?: number; gpuRolling?: number;
  cpuTemperature?: number; gpuTemperature?: number; temperatureRolling?: number;
  sensorCoverage: number; sensorAge?: number;
  history: HistoryReading[];
  power?: PowerSnapshot; topProcesses30?: ProcessWindow; memory?: MemoryReading;
  memoryBreakdown?: MemoryBreakdown; trends?: TrendPoint[];
  gpuConsumers?: GPUProcessReading[]; gpuAttributedPercent?: number;
  gpuWindowSeconds?: number; gpuWindows?: GPUWindowReading[];
  disks?: DiskSpace[];
  thermal: number;
  sampleHz?: number;
  /** UI-local (never on the wire): GPU junction sensor, °C. */
  gpuHotspotTemperature?: number;
  /** UI-local (never on the wire): one measured power component, when the wire's all-components
   *  `power` block cannot be formed (e.g. GPU power without a CPU RAPL counter). null = unavailable. */
  localPower?: { cpu?: number | null; gpu?: number | null };
  /** UI-local (never on the wire): Windows non-paged pool, bytes. */
  nonPagedBytes?: number;
  /** UI-local (never on the wire): where this snapshot came from and why a breakdown is missing. */
  portStatus?: PortStatus;
}

export interface PortStatus {
  /** "service" | "inProcess" | "none" (this PC), "remote" (another host). */
  source: string;
  traceStatus?: string; traceStatusEn?: string;
  cpuTemperatureReason?: string;
  /** The reason is a missing PawnIO driver (this PC only): the CPU card links to pawnio.eu. */
  cpuTemperatureNeedsPawnIO?: boolean;
  remoteAge?: number; connected?: boolean; state?: string; stateEn?: string;
  appVersion?: string | null; appBuild?: number | null;
}

export interface CoreHistoryBin { id: number; load?: number; coveredNS: number; owners: OwnerInfo[]; shares: OwnerSlice[] }
export interface CoreHistory { core: number; bins: CoreHistoryBin[] }
export interface DisksReply { observedAt: number; measuredAt?: number; disks: DiskSpace[] }

type Reviver = (this: unknown, key: string, value: unknown, context?: { source?: string }) => unknown;

/** JSON.parse that keeps every `birth` as its exact decimal text (JSON.parse source access). */
export function parseWire<T>(text: string): T {
  const reviver: Reviver = (key, value, context) =>
    key === "birth" ? (context?.source ?? String(value)) : value;
  return JSON.parse(text, reviver as (key: string, value: unknown) => unknown) as T;
}

export function ownerKey(id: OwnerIdentity): string {
  return `${id.pid}:${id.birth}:${id.kind}`;
}

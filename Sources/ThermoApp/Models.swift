import Foundation

struct OwnerKey: Hashable { let pid: Int; let task: UInt64; let kind: String }
struct Share: Decodable {
    let kind: String
    let pid: Int
    let task_id: UInt64
    let name: String
    let time_ns: UInt64
    var key: OwnerKey { OwnerKey(pid:pid,task:task_id,kind:kind) }
}
struct CoreShares: Decodable { let core_id: Int; let shares: [Share] }
struct TraceSourceMetrics:Decodable {
 let publishedNS,resolveNS,maxResolveNS,cacheMisses,cacheResets,events,previousWriteNS,cacheUsed:UInt64
 var processingQOS:UInt64=0,collectionQOS:UInt64=0
 var collectionInterval:UInt64?=nil,coprocessorEnabled:UInt64?=nil
}
struct TraceFrame: Decodable {
    let type: String
    let sequence: UInt64
    let start_ns: UInt64
    let end_ns: UInt64
    let cores: [CoreShares]
    let dropped_notifications: UInt64
    let discontinuities: UInt64
    var sourceMetrics:TraceSourceMetrics?=nil
    /// true = the source's per-core owner table overflowed earlier in its session (see Wire.decode).
    var tableOverflow:Bool?=nil
}
struct ProcessRow { let id: OwnerKey; let pid: Int; let name: String; var cores: Double; var valid = true; var gpuPercent: Double? = nil; var memoryBytes: UInt64? = nil }
struct BreakdownRow { let id: OwnerKey; let pid: Int; let name: String; let kind: String; var ns: UInt64 }
// Time-weighted percentages can round just above100 when second weights are
// accumulated. Keep wire validation strict, rounding only floating-point dust.
func boundedPercentMean(_ value:Double?)->Double? {
 guard let value,value.isFinite,value>=(-1e-7),value<=100+1e-7 else{return nil}
 return max(0,min(100,value))
}
struct HistoryBin {
    let id: UInt64
    var duration: Double = 0
    var cpu: [Double] = []
    var cpuWeight: [Double] = []
    var temperature: Double = 0
    var tempWeight: Double = 0
    var tempMax: Double = -.infinity
    var gpu: Double = 0
    var gpuWeight: Double = 0
    var attribution: [[OwnerKey: BreakdownRow]] = []
    var traceDuration: Double = 0
    var traceCovered: Double = 0
    var compacted = false
    /// Restored after an app restart: CPU, GPU and temperature are back, the process breakdown is not.
    var restored = false
    var temp: Double? { tempWeight > 0 ? temperature / tempWeight : nil }
    var gpuAverage: Double? { boundedPercentMean(gpuWeight > 0 ? gpu / gpuWeight : nil) }
    func load(_ core: Int?) -> Double? {
        if let core { return boundedPercentMean(cpu.indices.contains(core) && cpuWeight[core] > 0 ? cpu[core]/cpuWeight[core] : nil) }
        let valid = cpu.indices.filter { cpuWeight[$0] > 0 }
        return boundedPercentMean(valid.isEmpty ? nil : valid.reduce(0) { $0 + cpu[$1]/cpuWeight[$1] } / Double(valid.count))
    }
}

struct TraceRestartPolicy {
    private(set) var delay: Double = 1
    private(set) var sessionFrames = 0
    mutating func beginSession() { sessionFrames = 0 }
    /// A start on demand (window opened) is not a retry after a failure: begin with the short delay again.
    mutating func resetDelay() { delay = 1 }
    mutating func acceptedFrame() { sessionFrames += 1;if sessionFrames==240 { delay = 1 } }
    mutating func afterExit(failed: Bool) -> Double {
        if !failed { return 0.2 }
        let result = delay;delay = min(60,delay*2);return result
    }
}
extension HistoryBin {
    mutating func merge(_ frame: TraceFrame) {
        traceDuration += Double(frame.end_ns-frame.start_ns)/1e9
        for core in frame.cores {
            for share in core.shares {
                let fold = share.kind=="application" && attribution[core.core_id][share.key]==nil && (compacted || attribution[core.core_id].count>=2048)
                let key = fold ? OwnerKey(pid:-2,task:0,kind:"other") : share.key
                var row = attribution[core.core_id][key] ?? BreakdownRow(id:key,pid:fold ? -2 : share.pid,name:fold ? "Ostatní aplikace" : share.name,kind:fold ? "other" : share.kind,ns:0)
                row.ns += share.time_ns;attribution[core.core_id][key] = row
            }
        }
    }
}

struct CadenceStats {
    private(set) var intervals: [Double] = []
    private(set) var missed = 0
    private(set) var maximumMS = 0.0
    mutating func record(_ ns: UInt64, interval: UInt64 = 250_000_000) {
        let ms = Double(ns)/1e6;maximumMS = max(maximumMS,ms)
        intervals.append(ms);if intervals.count>2400 { intervals.removeFirst() }
        // Count a long stall even when CPU deltas are discarded as invalid.
        if ns>interval+interval/2 { missed += max(1,Int(ns/interval)-1) }
    }
    mutating func resetBaseline() { intervals.removeAll();maximumMS = 0 }
    var p95: Double { let values = intervals.sorted();return values.isEmpty ? 0 : values[Int(Double(values.count-1)*0.95)] }
}

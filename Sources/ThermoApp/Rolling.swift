import Foundation

struct ProcessMetric {
    let key: OwnerKey
    let name: String
    let color: Int
    let liveCores: Double
    let rollingCores: Double
    let spark: [Double?]
    var hasRolling = true
    var gpuPercent: Double? = nil
    /// Physical footprint in bytes; nil = not readable (another user's process) or an older host.
    var memoryBytes: UInt64? = nil
}
struct CoreSegment { let key: OwnerKey; let name: String; let color: Int; let percent: Double }
struct CoreMetric {
    let id: Int
    let busy: Double
    let unknown: Double
    let segments: [CoreSegment]
    let selectedPercent: Double
}
struct RollingSnapshot {
    var cores: [CoreMetric] = []
    var processes: [ProcessMetric] = []
    var selectedRows: [BreakdownRow] = []
    var seconds = 10.0
    var spanSeconds = 0.0
    var coverage = 0.0
    var attributionCoverage = 0.0
    var cpu = -1.0
    var selectedColor:Int?
}
private struct CompactShare { let core: Int32; let owner: UInt32; let ns: UInt64 }
private struct CompactFrame { let start: UInt64; let end: UInt64; let shares: [CompactShare] }
private struct OwnerMeta { let key: OwnerKey; var name: String; var color: Int; var references: Int }

func processColor(_ key: OwnerKey, name: String) -> Int {
    if name == "thermo-trace" { return 0 } // Yellow stays the same in table, cores and widgets.
    var x = key.task ^ UInt64(UInt32(truncatingIfNeeded:key.pid)) &* 0x9e3779b97f4a7c15
    x ^= x >> 30;x &*= 0xbf58476d1ce4e5b9;x ^= x >> 27
    return 1+Int(x%7)
}

// All operations run on the collector queue. Integer frames are never prorated:
// selectable windows (1/10/30s) are exact multiples of the source's 250ms grid.
final class RollingStore {
    private var frames: [CompactFrame] = []
    private var owners: [UInt32:OwnerMeta] = [:]
    private var ids: [OwnerKey:UInt32] = [:]
    private var nextID: UInt32 = 1
    private final class Window { var sums:[[UInt32:UInt64]]=[];var covered:UInt64=0;var start:UInt64=0 }
    private let windows:[UInt64:Window]=[1:Window(),5:Window(),10:Window(),30:Window()]
    private var sums:[[UInt32:UInt64]] {windows[seconds]!.sums}
    private var covered:UInt64 {windows[seconds]!.covered}
    private var anchor: UInt64 = 0
    private var seconds: UInt64 = 10
    private var sparkBuckets: [UInt64:[OwnerKey:UInt64]] = [:]
    private var sparkCoverage: [UInt64:UInt64] = [:]
    private var lastSparkBucket:UInt64?
    private var sparkPrefixes:[OwnerKey:[Double?]]=[:]
    private var memoKey:RenderKey?
    private var memo:RollingSnapshot?
    private struct RenderKey:Equatable {let frame:Int;let process:OwnerKey?;let core:Int?;let seconds:UInt64;let includeProcesses:Bool}
    private var sparkNames: [OwnerKey:(String,Int,UInt64)] = [:]
    private(set) var latestEnd: UInt64 = 0
    private(set) var acceptedFrames = 0
    private(set) var gaps = 0
    var retainedFrames: Int { frames.count }
    var retainedOwners: Int { owners.count }
    func reset() {
        frames.removeAll();owners.removeAll();ids.removeAll()
        for w in windows.values{w.sums=[];w.covered=0;w.start=0}
        anchor = 0;latestEnd = 0
        sparkBuckets.removeAll();sparkCoverage.removeAll();sparkNames.removeAll();sparkPrefixes.removeAll();lastSparkBucket=nil;memoKey=nil;memo=nil
    }
    func setWindow(_ value: Int) {seconds=UInt64([1,5,10,30].contains(value) ? value:10)}
    private func adjust(_ frame: CompactFrame,to window:Window,adding: Bool) {
        if adding {window.covered += frame.end-frame.start}else{window.covered -= frame.end-frame.start}
        for share in frame.shares {
            let core=Int(share.core),old=window.sums[core][share.owner] ?? 0
            if adding {window.sums[core][share.owner]=old+share.ns}
            else{precondition(old>=share.ns);let n=old-share.ns;if n==0{window.sums[core].removeValue(forKey:share.owner)}else{window.sums[core][share.owner]=n}}
        }
    }
    @discardableResult func ingest(_ frame: TraceFrame) -> Bool {
        guard frame.start_ns%250_000_000==0,frame.end_ns>frame.start_ns,frame.end_ns-frame.start_ns==250_000_000,
              frame.start_ns>=latestEnd,frame.cores.count>0,frame.cores.count<=64 else { return false }
        for (index,core) in frame.cores.enumerated() {
            var total:UInt64=0
            guard core.core_id==index else{return false}
            for share in core.shares {guard share.time_ns<=250_000_000,total<=250_000_000-share.time_ns else{return false};total += share.time_ns}
            guard total==250_000_000 else{return false}
        }
        if sums.isEmpty { for w in windows.values{w.sums=Array(repeating:[:],count:frame.cores.count)};anchor = frame.start_ns }
        guard sums.count==frame.cores.count else { return false }
        if latestEnd>0 && frame.start_ns>latestEnd { gaps += Int((frame.start_ns-latestEnd)/250_000_000) }
        var records: [CompactShare] = [];records.reserveCapacity(frame.cores.reduce(0) { $0+$1.shares.count })
        let bucket = frame.start_ns/1_000_000_000
        var spark = sparkBuckets.removeValue(forKey:bucket) ?? [:]
        for (coreIndex,core) in frame.cores.enumerated() {
            for share in core.shares {
                let id: UInt32
                if let known = ids[share.key] { id = known;if owners[id]?.name != share.name{owners[id]?.name=share.name;owners[id]?.color=processColor(share.key,name:share.name)} }
                else { id = nextID;nextID &+= 1;ids[share.key] = id;owners[id] = OwnerMeta(key:share.key,name:share.name,color:processColor(share.key,name:share.name),references:0) }
                owners[id]!.references += 1
                records.append(CompactShare(core:Int32(coreIndex),owner:id,ns:share.time_ns))
                if share.kind=="application" {
                    spark[share.key,default:0] += share.time_ns
                    sparkNames[share.key] = (share.name,processColor(share.key,name:share.name),bucket)
                }
            }
        }
        sparkBuckets[bucket] = spark;sparkCoverage[bucket,default:0] += 250_000_000
        latestEnd = frame.end_ns
        let compact = CompactFrame(start:frame.start_ns,end:frame.end_ns,shares:records)
        for (duration,w) in windows {
            let start=latestEnd>duration*1_000_000_000 ? latestEnd-duration*1_000_000_000:0
            for previous in frames where previous.start>=w.start && previous.start<start {adjust(previous,to:w,adding:false)}
            w.start=start;adjust(compact,to:w,adding:true)
        }
        frames.append(compact)
        let retention = latestEnd>30_000_000_000 ? latestEnd-30_000_000_000 : 0
        while let first = frames.first, first.end<=retention {
            for record in first.shares {
                owners[record.owner]!.references -= 1
                if owners[record.owner]!.references==0 { ids.removeValue(forKey:owners[record.owner]!.key);owners.removeValue(forKey:record.owner) }
            }
            frames.removeFirst()
        }
        // Covered absence is zero; a gap remains nil in the sparkline.
        if lastSparkBucket != bucket {
            let oldest = bucket>59 ? bucket-59 : 0
            sparkBuckets = sparkBuckets.filter { $0.key>=oldest };sparkCoverage = sparkCoverage.filter { $0.key>=oldest }
            sparkNames = sparkNames.filter { $0.value.2>=oldest };sparkPrefixes.removeAll();lastSparkBucket=bucket
        }
        acceptedFrames += 1;return true
    }
    var accountingErrorNS:UInt64 {windows.values.flatMap{w in w.sums.map{core in let n=core.values.reduce(UInt64(0),+);return n>w.covered ? n-w.covered:w.covered-n}}.max() ?? 0}
    func liveTotals()->[OwnerKey:Double]{
        guard let frame=frames.last else{return [:]};var totals:[OwnerKey:UInt64]=[:]
        for share in frame.shares{if let meta=owners[share.owner],meta.key.kind=="application"{totals[meta.key,default:0]+=share.ns}}
        return totals.mapValues{Double($0)/250_000_000}
    }
    func ledger(seconds:Int)->(rows:[[BreakdownRow]],span:UInt64,covered:UInt64) {
        let duration=UInt64([1,5,10,30].contains(seconds) ? seconds:5),w=windows[duration]!
        let span=latestEnd>anchor ? min(duration*1_000_000_000,latestEnd-anchor):0
        let rows=w.sums.map{core -> [BreakdownRow] in
            var a=core.compactMap{id,ns -> BreakdownRow? in guard let owner=owners[id] else{return nil};return BreakdownRow(id:owner.key,pid:owner.key.pid,name:owner.name,kind:owner.key.kind,ns:ns)}
            if span>w.covered{let key=OwnerKey(pid:-4,task:0,kind:"unattributed");a.append(BreakdownRow(id:key,pid:-4,name:"Chybějící interval",kind:"unattributed",ns:span-w.covered))}
            return a
        }
        return(rows,span,w.covered)
    }
    func closedHistory(id:UInt64) -> (rows:[[OwnerKey:BreakdownRow]],covered:Double) {
        let start=id*10_000_000_000,end=start+10_000_000_000
        var result=Array(repeating:[OwnerKey:BreakdownRow](),count:sums.count),coverage:UInt64=0
        for f in frames where f.start>=start && f.end<=end {
            coverage += f.end-f.start
            for share in f.shares {
                guard let owner=owners[share.owner] else{continue}
                let core=Int(share.core)
                var row=result[core][owner.key] ?? BreakdownRow(id:owner.key,pid:owner.key.pid,name:owner.name,kind:owner.key.kind,ns:0)
                row.ns += share.ns;result[core][owner.key]=row
            }
        }
        for core in result.indices {
            let all=result[core].values.sorted{$0.ns>$1.ns};var keep:[OwnerKey:BreakdownRow]=[:],apps=0,other:UInt64=0
            for row in all {
                if row.kind != "application" || apps<12 {keep[row.id]=row;if row.kind=="application"{apps += 1}}
                else{other += row.ns}
            }
            if other>0 {let key=OwnerKey(pid:-2,task:0,kind:"other");keep[key]=BreakdownRow(id:key,pid:-2,name:"Ostatní aplikace",kind:"other",ns:other)}
            if coverage<10_000_000_000 {let key=OwnerKey(pid:-4,task:0,kind:"unattributed");keep[key]=BreakdownRow(id:key,pid:-4,name:"Chybějící interval",kind:"unattributed",ns:10_000_000_000-coverage)}
            result[core]=keep
        }
        return(result,Double(coverage)/1e9)
    }
    func render(selectedProcess: OwnerKey?, selectedCore: Int?,includeProcesses:Bool=true) -> RollingSnapshot {
        let key=RenderKey(frame:acceptedFrames,process:selectedProcess,core:selectedCore,seconds:seconds,includeProcesses:includeProcesses)
        if key==memoKey,let memo{return memo}
        guard let last = frames.last,latestEnd>anchor else { return RollingSnapshot(seconds:Double(seconds)) }
        let span = min(seconds*1_000_000_000,latestEnd-anchor),denom = Double(span)
        var live: [OwnerKey:UInt64] = [:]
        for r in last.shares { if let meta = owners[r.owner],meta.key.kind=="application" { live[meta.key,default:0] += r.ns } }
        var totals: [OwnerKey:UInt64] = [:], metrics: [CoreMetric] = [], selected: [BreakdownRow] = []
        var busyTotal = 0.0,unknownTotal = 0.0
        for core in sums.indices {
            var busy: UInt64 = 0,unknown = span-covered,segments: [CoreSegment] = [],highlight: UInt64 = 0
            for (id,ns) in sums[core] {
                guard let meta = owners[id] else { continue }
                if meta.key.kind=="unattributed" { unknown += ns }
                else if meta.key.kind != "idle" { busy += ns }
                if meta.key.kind=="application" { totals[meta.key,default:0] += ns }
                if meta.key==selectedProcess { highlight += ns }
                if meta.key.kind != "idle" && meta.key.kind != "unattributed" {
                    segments.append(CoreSegment(key:meta.key,name:meta.name,color:meta.color,percent:Double(ns)/denom*100))
                }
                if core==selectedCore { selected.append(BreakdownRow(id:meta.key,pid:meta.key.pid,name:meta.name,kind:meta.key.kind,ns:ns)) }
            }
            if core==selectedCore && span>covered {
                let key = OwnerKey(pid:-4,task:0,kind:"unattributed")
                selected.append(BreakdownRow(id:key,pid:-4,name:"Chybějící interval",kind:"unattributed",ns:span-covered))
            }
            busyTotal += Double(busy)/denom*100;unknownTotal += Double(unknown)
            metrics.append(CoreMetric(id:core,busy:Double(busy)/denom*100,unknown:Double(unknown)/denom*100,segments:segments.sorted { $0.percent>$1.percent },selectedPercent:Double(highlight)/denom*100))
        }
        let latestBucket = (latestEnd-1)/1_000_000_000
        var processes: [ProcessMetric] = []
        for (key,info) in sparkNames where includeProcesses {
            // Keep recent idle processes visible with a genuine covered zero.
            var history:[Double?]
            if let prefix=sparkPrefixes[key] {history=prefix}
            else {
                history=[]
                for offset in (1..<60).reversed() {
                    guard latestBucket>=UInt64(offset) else {history.append(nil);continue}
                    let b=latestBucket-UInt64(offset)
                    if sparkCoverage[b]==1_000_000_000 {history.append(Double(sparkBuckets[b]?[key] ?? 0)/1e9)}else{history.append(nil)}
                }
                sparkPrefixes[key]=history
            }
            if let coverage=sparkCoverage[latestBucket],coverage>0 {history.append(Double(sparkBuckets[latestBucket]?[key] ?? 0)/Double(coverage))}else{history.append(nil)}
            processes.append(ProcessMetric(key:key,name:info.0,color:info.1,liveCores:Double(live[key] ?? 0)/250_000_000,rollingCores:Double(totals[key] ?? 0)/denom,spark:history))
        }
        let result=RollingSnapshot(cores:metrics,processes:processes,selectedRows:selected.sorted { $0.ns>$1.ns },seconds:Double(seconds),spanSeconds:Double(span)/1e9,coverage:Double(covered)/denom,attributionCoverage:1-unknownTotal/(denom*Double(sums.count)),cpu:busyTotal/Double(sums.count),selectedColor:selectedProcess.flatMap{ids[$0]}.flatMap{owners[$0]?.color})
        memoKey=key;memo=result;return result
    }
}

struct ScalarRolling {
    private var values: [(UInt64,UInt64,Double)] = []
    mutating func add(start: UInt64,end: UInt64,value: Double) {
        guard end>start, value.isFinite else { return };values.append((start,end,value))
        let cutoff = end>30_000_000_000 ? end-30_000_000_000 : 0
        values.removeAll { $0.1<=cutoff };if values.count>256 { values.removeFirst(values.count-256) }
    }
    func average(end:UInt64,seconds:Int) -> Double? {
        let start = end>UInt64(seconds)*1_000_000_000 ? end-UInt64(seconds)*1_000_000_000 : 0
        var weight = 0.0,sum = 0.0
        for (a,b,v) in values where b>start && a<end { let ns = Double(min(b,end)-max(a,start));sum += ns*v;weight += ns }
        return weight>0 ? sum/weight : nil
    }
}

enum ProcessSort: String, CaseIterable { case rolling, live, name, pid, gpu, memory }
struct ProcessOrder {
    private(set) var keys: [OwnerKey] = []
    private var lastRank: UInt64 = 0
    private var lastSort = ProcessSort.rolling
    private var lastAscending = false
    /// Sort value in buckets, so rows do not swap on noise: CPU 0.02 core, GPU 0.5 %, memory 1 MiB.
    /// nil = no value (GPU unused or memory unreadable); such rows always go last.
    static func bucket(_ row:ProcessMetric,_ sort:ProcessSort)->Double? {
        switch sort {
        case .rolling: return (row.rollingCores/0.02).rounded()
        case .live: return (row.liveCores/0.02).rounded()
        case .gpu: return row.gpuPercent.map { ($0/0.5).rounded() }
        case .memory: return row.memoryBytes.map { (Double($0)/1_048_576).rounded() }
        case .name,.pid: return nil
        }
    }
    mutating func rows(_ input:[ProcessMetric],sort:ProcessSort,ascending:Bool,now:UInt64,frozen:Bool) -> [ProcessMetric] {
        let lookup = Dictionary(input.map { ($0.key,$0) },uniquingKeysWith:{_,last in last})
        let unique=Array(lookup.values)
        keys.removeAll { lookup[$0]==nil }
        let changed = sort != lastSort || ascending != lastAscending
        if keys.isEmpty || changed || (!frozen && now>=lastRank+5_000_000_000) {
            let prior = Dictionary(uniqueKeysWithValues:keys.enumerated().map { ($0.element,$0.offset) })
            keys = unique.sorted { a,b in
                if a.key==b.key{return false}
                let comparison: Bool
                switch sort {
                case .name:
                    let nameOrder=a.name.localizedStandardCompare(b.name)
                    if nameOrder != .orderedSame{return ascending ? nameOrder == .orderedAscending : nameOrder == .orderedDescending}
                    comparison = a.key.pid==b.key.pid ? a.key.task<b.key.task : a.key.pid<b.key.pid
                case .pid: comparison = a.key.pid==b.key.pid ? a.key.task<b.key.task : a.key.pid<b.key.pid
                case .rolling,.live,.gpu,.memory:
                    let bx=Self.bucket(a,sort),by=Self.bucket(b,sort)
                    if (bx==nil) != (by==nil) { return bx != nil }
                    if let bx,let by,bx != by { return ascending ? bx<by : bx>by }
                    let p=prior[a.key] ?? Int.max,q=prior[b.key] ?? Int.max
                    if p != q{return p<q}
                    if a.key.task != b.key.task {return a.key.task<b.key.task}
                    return a.key.pid<b.key.pid
                }
                return ascending ? comparison : !comparison
            }.map(\.key)
            lastRank = now;lastSort = sort;lastAscending = ascending
        } else {
            let existing = Set(keys)
            keys.append(contentsOf:unique.filter { !existing.contains($0.key) }.sorted { $0.key.pid<$1.key.pid }.map(\.key))
        }
        return keys.compactMap { lookup[$0] }
    }
}

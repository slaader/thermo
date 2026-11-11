import Foundation

// Pull API data: 1-second readings (5-minute ring with a cursor), 1-minute rows on disk,
// and disk space. Averages and maxima are computed from every collector sample (4, 2 or 1 per second,
// see SampleRate); each sample is weighted by the time it covers, so averages do not depend on the rate.

// One collector sample. Missing values stay nil.
public struct Sample:Sendable {
 public var unix:Double
 /// Seconds this sample stands for (the collector interval: 0.25, 0.5 or 1). nil = 0.25 (older callers).
 public var weight:Double?
 public var cpu:Double?,gpu:Double?,cpuTemp:Double?,gpuTemp:Double?
 public var memUsed:UInt64?,memTotal:UInt64?
 public var power:Double?
 public var gpuMem:UInt64?        // bytes of unified memory the GPU holds ("In use system memory")
 public var gpuMemAlloc:UInt64?   // bytes of unified memory the GPU driver has allocated ("Alloc system memory")
 // Missing keys stay nil. Since 0.8 the sensor tracks availability separately so a measured zero is
 // preserved too (zero was already valid on the wire). Existing field names, units and meanings stay unchanged.
 public var memPressure:Int?      // MemoryPressure level 0 normal, 1 warning, 2 critical
 public var swapUsed:UInt64?      // bytes
 public init(unix:Double,weight:Double?=nil,cpu:Double?=nil,gpu:Double?=nil,cpuTemp:Double?=nil,gpuTemp:Double?=nil,memUsed:UInt64?=nil,memTotal:UInt64?=nil,power:Double?=nil,gpuMem:UInt64?=nil,memPressure:Int?=nil,swapUsed:UInt64?=nil,gpuMemAlloc:UInt64?=nil){self.unix=unix;self.weight=weight;self.cpu=cpu;self.gpu=gpu;self.cpuTemp=cpuTemp;self.gpuTemp=gpuTemp;self.memUsed=memUsed;self.memTotal=memTotal;self.power=power;self.gpuMem=gpuMem;self.memPressure=memPressure;self.swapUsed=swapUsed;self.gpuMemAlloc=gpuMemAlloc}
}
// Kernel memory pressure (kern.memorystatus_vm_pressure_level: 1 normal, 2 warning, 4 critical)
// mapped to an ordered level 0 normal, 1 warning, 2 critical, so "max" means "worst".
public enum MemoryPressure {
 public static let levels:ClosedRange<Int>=0...2
 public static func level(kernel raw:Int32)->Int?{switch raw{case 1:return 0;case 2:return 1;case 4:return 2;default:return nil}}
}
// Shared byte checks: GPU memory cannot exceed physical memory (when known); swap stays below 1 PiB.
func validBytes(_ x:UInt64?,within total:UInt64?)->Bool{x.map{$0<=Swift.min(total ?? 1<<50,1<<50)} ?? true}
public struct Reading:Codable,Sendable,Equatable {
 public var seq:UInt64=0
 public var t:Double          // Unix seconds at the start of this second
 public var n:Int             // collector samples in this second (normally 4 at 4 Hz, 2 at 2 Hz, 1 at 1 Hz)
 /// Optional since 0.9: seconds of sampled time in this second (normally 1). Older peers omit it.
 public var covered:Double?
 public var cpu:Double?,cpuMax:Double?
 public var gpu:Double?,gpuMax:Double?
 public var cpuTemp:Double?,cpuTempMax:Double?
 public var gpuTemp:Double?,gpuTempMax:Double?
 public var memUsed:UInt64?,memTotal:UInt64?
 public var power:Double?,powerMax:Double?   // Watts, CPU+GPU+ANE estimate
 // Optional since build 97; older peers omit them. Bytes, last value and maximum in the second.
 public var gpuMem:UInt64?,gpuMemMax:UInt64?
 // Optional since build 98. "Alloc system memory": unified memory the GPU driver has allocated (stays high
 // while a model is loaded but idle, unlike gpuMem, the active working set). Bytes, last value and maximum.
 public var gpuMemAlloc:UInt64?,gpuMemAllocMax:UInt64?
 public var memPressure:Int?   // worst MemoryPressure level (0...2) seen in the second
 public var swapUsed:UInt64?   // bytes, last value
 public init(t:Double,n:Int){self.t=t;self.n=n}
 public func validate()throws{
  func ok(_ x:Double?,_ r:ClosedRange<Double>)->Bool{x.map{$0.isFinite && r.contains($0)} ?? true}
  guard t.isFinite,t>0,(1...8).contains(n),ok(cpu,0...100),ok(cpuMax,0...100),ok(gpu,0...100),ok(gpuMax,0...100),
        ok(cpuTemp,(-30)...150),ok(cpuTempMax,(-30)...150),ok(gpuTemp,(-30)...150),ok(gpuTempMax,(-30)...150),ok(power,0...2000),ok(powerMax,0...2000),
        memTotal.map({$0>0 && $0<=1<<50}) ?? true,memUsed.map({$0<=(memTotal ?? 0)}) ?? true,
        validBytes(gpuMem,within:memTotal),validBytes(gpuMemMax,within:memTotal),gpuMem.map({$0<=(gpuMemMax ?? $0)}) ?? true,
        validBytes(gpuMemAlloc,within:memTotal),validBytes(gpuMemAllocMax,within:memTotal),gpuMemAlloc.map({$0<=(gpuMemAllocMax ?? $0)}) ?? true,
        memPressure.map(MemoryPressure.levels.contains) ?? true,validBytes(swapUsed,within:nil),ok(covered,0...2) else{throw WireError.invalid}
 }
 /// Weight of this second in minute rows: sampled time, or n quarter-seconds from peers before 0.9.
 var minuteWeight:Double{covered ?? Double(n)/4}
}
struct Stat:Sendable {
 var sum=0.0,weight=0.0,max:Double?=nil
 /// Smallest and largest value averaged (not `max`, which add(average:max:) takes from the maxima).
 private var low=Double.infinity,high = -Double.infinity
 mutating func add(_ x:Double?,weight w:Double=1){guard let x,x.isFinite else{return};sum+=x*w;weight+=w;max=Swift.max(max ?? x,x);low=Swift.min(low,x);high=Swift.max(high,x)}
 mutating func add(average x:Double?,max m:Double?,weight w:Double){guard let x,x.isFinite,w>0 else{return};sum+=x*w;weight+=w;low=Swift.min(low,x);high=Swift.max(high,x);if let m,m.isFinite{max=Swift.max(max ?? m,m)}}
 /// A weighted mean lies between its smallest and largest value, but with fractional weights (jittered
 /// 250 ms samples) sum/weight can land one ulp outside: 100 % for a whole second gave 100.00000000000001,
 /// which every 0...100 validator (this Mac's own included) rejects. Clamp that rounding back.
 var mean:Double?{weight>0 ? Swift.min(high,Swift.max(low,sum/weight)):nil}
}
public struct SecondAggregator:Sendable {
 private var second:Int64?
 private var n=0,covered=0.0,cpu=Stat(),gpu=Stat(),cpuTemp=Stat(),gpuTemp=Stat(),power=Stat()
 private var memUsed:UInt64?,memTotal:UInt64?
 private var gpuMem:UInt64?,gpuMemMax:UInt64?,gpuMemAlloc:UInt64?,gpuMemAllocMax:UInt64?,memPressure:Int?,swapUsed:UInt64?
 public init(){}
 // Returns the finished previous second when a sample starts a new one.
 public mutating func add(_ s:Sample)->Reading?{
  guard s.unix.isFinite,s.unix>0 else{return nil}
  let id=Int64(s.unix.rounded(.down))
  var done:Reading?
  if let current=second,id != current{
   if id>current{done=finish()}
   reset() // A clock step backwards drops the open second instead of mixing times.
  }
  // Weighted by covered time: a 1 Hz sample counts as much as four 250 ms samples.
  let w=s.weight.flatMap{$0.isFinite && $0>0 ? Swift.min($0,2):nil} ?? 0.25
  second=id;n+=1;covered+=w
  cpu.add(s.cpu,weight:w);gpu.add(s.gpu,weight:w);cpuTemp.add(s.cpuTemp,weight:w);gpuTemp.add(s.gpuTemp,weight:w);power.add(s.power,weight:w)
  if let used=s.memUsed,let total=s.memTotal,total>0,used<=total{memUsed=used;memTotal=total}
  if let g=s.gpuMem,validBytes(g,within:s.memTotal){gpuMem=g;gpuMemMax=max(gpuMemMax ?? g,g)}
  if let g=s.gpuMemAlloc,validBytes(g,within:s.memTotal){gpuMemAlloc=g;gpuMemAllocMax=max(gpuMemAllocMax ?? g,g)}
  if let p=s.memPressure,MemoryPressure.levels.contains(p){memPressure=max(memPressure ?? p,p)}
  if let w=s.swapUsed,validBytes(w,within:nil){swapUsed=w}
  return done
 }
 private mutating func reset(){n=0;covered=0;cpu=Stat();gpu=Stat();cpuTemp=Stat();gpuTemp=Stat();power=Stat();memUsed=nil;memTotal=nil;gpuMem=nil;gpuMemMax=nil;gpuMemAlloc=nil;gpuMemAllocMax=nil;memPressure=nil;swapUsed=nil}
 private func finish()->Reading?{
  guard let second,n>0 else{return nil}
  var r=Reading(t:Double(second),n:min(n,8));r.covered=Swift.min(2,(covered*1000).rounded()/1000)
  r.cpu=cpu.mean;r.cpuMax=cpu.max;r.gpu=gpu.mean;r.gpuMax=gpu.max
  r.cpuTemp=cpuTemp.mean;r.cpuTempMax=cpuTemp.max;r.gpuTemp=gpuTemp.mean;r.gpuTempMax=gpuTemp.max
  r.power=power.mean;r.powerMax=power.max;r.memUsed=memUsed;r.memTotal=memTotal
  // memTotal can be missing in a second where GPU memory was read; keep the reading valid.
  if let total=memTotal,(gpuMemMax ?? 0)>total{r.gpuMem=nil;r.gpuMemMax=nil}else{r.gpuMem=gpuMem;r.gpuMemMax=gpuMemMax}
  if let total=memTotal,(gpuMemAllocMax ?? 0)>total{r.gpuMemAlloc=nil;r.gpuMemAllocMax=nil}else{r.gpuMemAlloc=gpuMemAlloc;r.gpuMemAllocMax=gpuMemAllocMax}
  r.memPressure=memPressure;r.swapUsed=swapUsed
  return r
 }
}
public struct ReadingCursor:Codable,Sendable,Equatable {
 public var session:String
 public var seq:UInt64
 public init(session:String,seq:UInt64){self.session=session;self.seq=seq}
}
public struct ReadingRing:Sendable {
 public let capacity:Int
 public private(set) var items:[Reading]=[]
 private var nextSeq:UInt64=1
 public init(capacity:Int=300){self.capacity=max(1,capacity)}
 @discardableResult public mutating func append(_ r:Reading)->Reading{
  var stored=r;stored.seq=nextSeq;nextSeq+=1;items.append(stored)
  if items.count>capacity{items.removeFirst(items.count-capacity)}
  return stored
 }
 // gap = the client asked for readings this ring no longer has (or never had).
 public func since(_ after:UInt64?,max limit:Int)->(readings:[Reading],gap:Bool){
  let limit=max(1,limit)
  guard let after else{return (Array(items.suffix(limit)),false)}
  guard let oldest=items.first?.seq,let newest=items.last?.seq else{return ([],after>=nextSeq)}
  if after>newest{return ([],true)}
  let gap=after+1<oldest
  return (Array(items.lazy.filter{$0.seq>after}.prefix(limit)),gap)
 }
}
public struct DiskSpace:Codable,Sendable,Equatable {
 public var name:String
 public var mount:String
 public var fs:String
 public var total:UInt64
 public var free:UInt64
 public var used:UInt64
 // Optional since 0.8: physical BSD device, allocated data and remaining used space, bytes.
 public var physicalDevice:String?
 public var dataUsed:UInt64?,systemUsed:UInt64?
 public var temperature:Double? // Celsius; omitted without a verified per-device sensor.
 public init(name:String,mount:String,fs:String,total:UInt64,free:UInt64){self.name=name;self.mount=mount;self.fs=fs;self.total=total;self.free=min(free,total);self.used=total-min(free,total)}
 public func validate()throws{guard name.utf8.count<=256,mount.utf8.count<=1024,fs.utf8.count<=32,total<=1<<60,free<=total,used==total-free,
  physicalDevice.map({$0.utf8.count<=128}) ?? true,dataUsed.map({$0<=used}) ?? true,systemUsed.map({$0<=used}) ?? true,
  (dataUsed == nil && systemUsed == nil) || (dataUsed != nil && systemUsed != nil && dataUsed! == used-systemUsed!),
  temperature.map({$0.isFinite && (-30...150).contains($0)}) ?? true else{throw WireError.invalid}}
}
public struct MountInfo:Sendable {
 public var mount:String,device:String,fs:String,total:UInt64,free:UInt64,local:Bool
 public var readOnly:Bool,browsable:Bool,image:Bool
 public init(mount:String,device:String,fs:String,total:UInt64,free:UInt64,local:Bool,readOnly:Bool=false,browsable:Bool=true,image:Bool=false){self.mount=mount;self.device=device;self.fs=fs;self.total=total;self.free=free;self.local=local;self.readOnly=readOnly;self.browsable=browsable;self.image=image}
}
public enum DiskGrouping {
 static let ignoredFS:Set<String>=["devfs","devicefs","autofs","nullfs","fdesc","lifs","synthfs","tmpfs","bindfs"]
 static func hidden(_ mount:String)->Bool{mount.hasPrefix("/System/Volumes/") || mount.hasPrefix("/private/var/") || mount.contains("/CoreSimulator/") || mount.contains("/Cryptexes/") || mount=="/dev"}
 // APFS volumes share their container's space, so one row per container (for example disk3),
 // shown under its most visible mount ("/" first). Containers with only system mounts are skipped.
 public static func containerKey(_ m:MountInfo)->String{
  if m.fs=="apfs",let r=m.device.range(of:"^/dev/disk[0-9]+",options:.regularExpression){return String(m.device[r])}
  return m.device
 }
 public static func group(_ mounts:[MountInfo])->[(primary:MountInfo,mounts:[String])]{
  var groups:[String:[MountInfo]]=[:],order:[String]=[]
  // Real disks only: no network shares, virtual file systems, disk images, hidden or read-only mounts
  // ("/" is the read-only sealed system volume, so it stays).
  for m in mounts where m.local && !ignoredFS.contains(m.fs) && m.total>0 && !m.image && (m.mount=="/" || (m.browsable && !m.readOnly)){let k=containerKey(m);if groups[k]==nil{order.append(k)};groups[k,default:[]].append(m)}
  return order.compactMap{k in
   let all=groups[k]!,visible=all.filter{!hidden($0.mount)}
   guard let primary=visible.first(where:{$0.mount=="/"}) ?? visible.min(by:{$0.mount.count<$1.mount.count}) else{return nil}
   return (primary,visible.map(\.mount))
  }
 }
}
public struct MinuteRow:Codable,Sendable,Equatable {
 public var t:Double          // Unix seconds at the start of the minute
 public var seconds:Int       // seconds with data (coverage = seconds / 60)
 public var cpu:Double?,cpuMax:Double?
 public var gpu:Double?,gpuMax:Double?
 public var cpuTemp:Double?,cpuTempMax:Double?
 public var gpuTemp:Double?,gpuTempMax:Double?
 public var memUsed:UInt64?,memUsedMax:UInt64?,memTotal:UInt64?
 public var power:Double?,powerMax:Double?
 // Optional since build 97. GPU memory: mean of per-second values and maximum, bytes.
 public var gpuMem:UInt64?,gpuMemMax:UInt64?
 // Optional since build 98. GPU allocated memory ("Alloc system memory"): mean of per-second values and maximum, bytes.
 public var gpuMemAlloc:UInt64?,gpuMemAllocMax:UInt64?
 public var memPressureMax:Int?   // worst MemoryPressure level (0...2) in the minute
 public var swapUsed:UInt64?      // bytes, maximum in the minute
 public var disks:[DiskSpace]?
 public init(t:Double,seconds:Int){self.t=t;self.seconds=seconds}
 public func validate()throws{
  func ok(_ x:Double?,_ r:ClosedRange<Double>)->Bool{x.map{$0.isFinite && r.contains($0)} ?? true}
  guard t.isFinite,t>0,(1...61).contains(seconds),ok(cpu,0...100),ok(cpuMax,0...100),ok(gpu,0...100),ok(gpuMax,0...100),ok(cpuTemp,(-30)...150),ok(cpuTempMax,(-30)...150),
        ok(gpuTemp,(-30)...150),ok(gpuTempMax,(-30)...150),ok(power,0...2000),ok(powerMax,0...2000),(disks?.count ?? 0)<=32,
        memTotal.map({$0>0 && $0<=1<<50}) ?? true,validBytes(gpuMem,within:memTotal),validBytes(gpuMemMax,within:memTotal),gpuMem.map({$0<=(gpuMemMax ?? $0)}) ?? true,
        validBytes(gpuMemAlloc,within:memTotal),validBytes(gpuMemAllocMax,within:memTotal),gpuMemAlloc.map({$0<=(gpuMemAllocMax ?? $0)}) ?? true,
        memPressureMax.map(MemoryPressure.levels.contains) ?? true,validBytes(swapUsed,within:nil) else{throw WireError.invalid}
  try disks?.forEach{try $0.validate()}
 }
}
/// One day file of minute rows: JSON lines, appended in time order.
public enum MinuteLines {
 /// Appends the valid rows strictly newer than `after` to `result`, oldest first, until it holds `limit`
 /// rows. Returns true when at least one more such row was left out. Invalid or torn lines are skipped.
 /// A file that starts at or before `after` is read from its end, back to the first row that is not
 /// newer than `after`: a consumer polling with its last cursor costs one or two decoded rows instead
 /// of the whole day. A file that is newer throughout (backfill) is read forwards and stops at `limit`.
 public static func collect(from data:Data,after:Double?,limit:Int,into result:inout [MinuteRow])->Bool{
  let decoder=JSONDecoder()
  return data.withUnsafeBytes{(raw:UnsafeRawBufferPointer)->Bool in
   guard let base=raw.baseAddress else{return false}
   func row(_ start:Int,_ end:Int)->MinuteRow?{
    guard end>start,let row=try? decoder.decode(MinuteRow.self,from:Data(bytes:base+start,count:end-start)),(try? row.validate()) != nil else{return nil}
    return row
   }
   // Oldest valid row, and where the line after it starts.
   var next=0,oldest:MinuteRow?
   while next<raw.count,oldest==nil {
    var end=next;while end<raw.count && raw[end] != 10{end+=1}
    oldest=row(next,end);next=end+1
   }
   guard let oldest else{return false}
   if after.map({oldest.t>$0}) ?? true {
    if result.count>=limit{return true}
    result.append(oldest)
    while next<raw.count {
     var end=next;while end<raw.count && raw[end] != 10{end+=1}
     let line=row(next,end);next=end+1
     guard let line else{continue}
     if let after,line.t<=after{continue}
     if result.count>=limit{return true}
     result.append(line)
    }
    return false
   }
   guard let after else{return false}
   var newer:[MinuteRow]=[]   // newest first
   var end=raw.count
   while end>0 {
    var start=end;while start>0 && raw[start-1] != 10{start-=1}
    let line=row(start,end);end=start>0 ? start-1:0
    guard let line else{continue}
    if line.t<=after{break}
    newer.append(line)
    if result.count>=limit{return true}   // Only "is there one more row": the newest valid row answers that.
   }
   for line in newer.reversed(){if result.count>=limit{return true};result.append(line)}
   return false
  }
 }
}
public struct MinuteAggregator:Sendable {
 private var minute:Int64?,seconds=0
 private var cpu=Stat(),gpu=Stat(),cpuTemp=Stat(),gpuTemp=Stat(),power=Stat()
 private var memSum=0.0,memCount=0.0,memMax:UInt64?,memTotal:UInt64?
 private var gpuMemSum=0.0,gpuMemCount=0.0,gpuMemMax:UInt64?,gpuMemAllocSum=0.0,gpuMemAllocCount=0.0,gpuMemAllocMax:UInt64?,memPressureMax:Int?,swapMax:UInt64?
 public init(){}
 public mutating func add(_ r:Reading)->MinuteRow?{
  let id=Int64((r.t/60).rounded(.down))
  var done:MinuteRow?
  if let current=minute,id != current{if id>current{done=finish()};reset()}
  minute=id;seconds+=1
  let w=r.minuteWeight
  cpu.add(average:r.cpu,max:r.cpuMax,weight:w);gpu.add(average:r.gpu,max:r.gpuMax,weight:w);cpuTemp.add(average:r.cpuTemp,max:r.cpuTempMax,weight:w)
  gpuTemp.add(average:r.gpuTemp,max:r.gpuTempMax,weight:w);power.add(average:r.power,max:r.powerMax,weight:w)
  if let used=r.memUsed,let total=r.memTotal{memSum+=Double(used);memCount+=1;memMax=max(memMax ?? used,used);memTotal=total}
  if let g=r.gpuMem{gpuMemSum+=Double(g);gpuMemCount+=1;let m=max(r.gpuMemMax ?? g,g);gpuMemMax=max(gpuMemMax ?? m,m)}
  if let g=r.gpuMemAlloc{gpuMemAllocSum+=Double(g);gpuMemAllocCount+=1;let m=max(r.gpuMemAllocMax ?? g,g);gpuMemAllocMax=max(gpuMemAllocMax ?? m,m)}
  if let p=r.memPressure{memPressureMax=max(memPressureMax ?? p,p)}
  if let w=r.swapUsed{swapMax=max(swapMax ?? w,w)}
  return done
 }
 private mutating func reset(){seconds=0;cpu=Stat();gpu=Stat();cpuTemp=Stat();gpuTemp=Stat();power=Stat();memSum=0;memCount=0;memMax=nil;memTotal=nil
  gpuMemSum=0;gpuMemCount=0;gpuMemMax=nil;gpuMemAllocSum=0;gpuMemAllocCount=0;gpuMemAllocMax=nil;memPressureMax=nil;swapMax=nil}
 private func finish()->MinuteRow?{
  guard let minute,seconds>0 else{return nil}
  var row=MinuteRow(t:Double(minute)*60,seconds:min(seconds,61))
  row.cpu=cpu.mean;row.cpuMax=cpu.max;row.gpu=gpu.mean;row.gpuMax=gpu.max;row.cpuTemp=cpuTemp.mean;row.cpuTempMax=cpuTemp.max
  row.gpuTemp=gpuTemp.mean;row.gpuTempMax=gpuTemp.max;row.power=power.mean;row.powerMax=power.max
  if memCount>0{row.memUsed=UInt64(memSum/memCount);row.memUsedMax=memMax;row.memTotal=memTotal}
  if gpuMemCount>0,let top=gpuMemMax,validBytes(top,within:row.memTotal){row.gpuMem=min(UInt64(gpuMemSum/gpuMemCount),top);row.gpuMemMax=top}
  if gpuMemAllocCount>0,let top=gpuMemAllocMax,validBytes(top,within:row.memTotal){row.gpuMemAlloc=min(UInt64(gpuMemAllocSum/gpuMemAllocCount),top);row.gpuMemAllocMax=top}
  row.memPressureMax=memPressureMax;row.swapUsed=swapMax
  return row
 }
}
// Replies. observedAt is the server's Unix time when the reply was built.
public struct SamplesReply:Codable,Sendable {
 public var session:String
 public var observedAt:Double
 public var oldestSeq:UInt64?,newestSeq:UInt64?
 public var gap:Bool
 public var readings:[Reading]
 public init(session:String,observedAt:Double,oldestSeq:UInt64?,newestSeq:UInt64?,gap:Bool,readings:[Reading]){self.session=session;self.observedAt=observedAt;self.oldestSeq=oldestSeq;self.newestSeq=newestSeq;self.gap=gap;self.readings=readings}
 public func validate()throws{guard UUID(uuidString:session) != nil,observedAt.isFinite,readings.count<=600 else{throw WireError.invalid};try readings.forEach{try $0.validate()}}
}
public struct MinutesReply:Codable,Sendable {
 public var observedAt:Double
 public var rows:[MinuteRow]
 public var more:Bool
 public init(observedAt:Double,rows:[MinuteRow],more:Bool){self.observedAt=observedAt;self.rows=rows;self.more=more}
 public func validate()throws{guard observedAt.isFinite,rows.count<=720 else{throw WireError.invalid};try rows.forEach{try $0.validate()}}
}
public struct DisksReply:Codable,Sendable {
 public var observedAt:Double
 public var measuredAt:Double?
 public var disks:[DiskSpace]
 public init(observedAt:Double,measuredAt:Double?,disks:[DiskSpace]){self.observedAt=observedAt;self.measuredAt=measuredAt;self.disks=disks}
 public func validate()throws{guard observedAt.isFinite,disks.count<=32 else{throw WireError.invalid};try disks.forEach{try $0.validate()}}
}

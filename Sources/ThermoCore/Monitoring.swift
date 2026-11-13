import Foundation

/// Additional 0.8 memory detail. All sizes are bytes; unknown sensor values stay nil.
public struct MemoryBreakdown: Codable, Sendable, Equatable {
 public var total: UInt64, used: UInt64
 public var gpuHeld: UInt64?, gpuActive: UInt64?, gpuLimit: UInt64?
 public var gpuLimitSource: String?
 public var swapUsed: UInt64?, pressure: Int?
 public var compressed: UInt64?, wired: UInt64?, cached: UInt64?, free: UInt64?
 public init(total:UInt64, used:UInt64, gpuHeld:UInt64?=nil, gpuActive:UInt64?=nil, gpuLimit:UInt64?=nil, gpuLimitSource:String?=nil, swapUsed:UInt64?=nil, pressure:Int?=nil, compressed:UInt64?=nil, wired:UInt64?=nil, cached:UInt64?=nil, free:UInt64?=nil) {
  self.total=total;self.used=min(used,total);self.gpuHeld=gpuHeld.map{min($0,total)}
  self.gpuActive=gpuActive.map{min($0,self.gpuHeld ?? total)};self.gpuLimit=gpuLimit.map{min($0,total)};self.gpuLimitSource=gpuLimitSource
  self.swapUsed=swapUsed;self.pressure=pressure;self.compressed=compressed;self.wired=wired;self.cached=cached;self.free=free
 }
 public var appsAndSystem:UInt64?{gpuHeld.map{used > $0 ? used-$0:0}}
 public var available:UInt64{total-used}
 public var gpuAvailable:UInt64?{guard let limit=gpuLimit,let held=gpuHeld else{return nil};return limit>held ? limit-held:0}
 public var pressureName:String?{switch pressure{case 0:return "normal";case 1:return "warning";case 2:return "critical";default:return nil}}
 public func validate() throws {
  guard total>0,total<=1<<50,used<=total,[gpuHeld,gpuActive,gpuLimit,compressed,wired,cached,free].allSatisfy({validBytes($0,within:total)}),
        gpuActive.map({$0 <= (gpuHeld ?? total)}) ?? true,validBytes(swapUsed,within:nil),pressure.map(MemoryPressure.levels.contains) ?? true,
        gpuLimitSource.map(SourceLabel.valid) ?? true else{throw WireError.invalid}
 }
}

/// Driver counter at one AppUsage array index, scoped to one registry client and process birth.
public struct GPUCounter:Sendable {
 public var client:UInt64,channel:Int,owner:OwnerIdentity,name:String,nanoseconds:UInt64
 public init(client:UInt64,channel:Int,owner:OwnerIdentity,name:String,nanoseconds:UInt64){self.client=client;self.channel=channel;self.owner=owner;self.name=name;self.nanoseconds=nanoseconds}
}
public struct GPUProcessReading:Codable,Sendable,Equatable {
 public var owner:OwnerIdentity,name:String,percent:Double
 public init(owner:OwnerIdentity,name:String,percent:Double){self.owner=owner;self.name=OwnerInfo(identity:owner,name:name).name;self.percent=percent}
 public func validate()throws{guard owner.kind=="application",owner.pid>0,owner.pid<=Int(Int32.max),owner.birth>0,name.utf8.count<=256,!name.unicodeScalars.contains(where:CharacterSet.controlCharacters.contains),percent.isFinite,(0...1_000_000).contains(percent) else{throw WireError.invalid}}
}
/// Optional wire windows let a remote viewer use its own switch without changing 0.7 subscriptions.
public struct GPUWindowReading:Codable,Sendable,Equatable {
 public var seconds:Int,consumers:[GPUProcessReading],attributedPercent:Double
 public init(seconds:Int,consumers:[GPUProcessReading],attributedPercent:Double){self.seconds=seconds;self.consumers=consumers;self.attributedPercent=attributedPercent}
 public func validate()throws{guard [1,5,10,30].contains(seconds),consumers.count<=256,Set(consumers.map(\.owner)).count==consumers.count,attributedPercent.isFinite,(0...1_000_000).contains(attributedPercent) else{throw WireError.invalid};try consumers.forEach{try $0.validate()}}
}
/// At most 30 seconds of 1 Hz deltas. Never difference aggregate PID totals: client/queue removal
/// must not cancel another client's work. New clients and reset counters establish a baseline.
public struct GPUProcessWindow:Sendable {
 private struct Key:Hashable,Sendable {var client:UInt64,channel:Int,owner:OwnerIdentity}
 private struct Interval:Sendable {var start:Double,end:Double,values:[OwnerIdentity:(String,Double)]}
 private var previous:[Key:GPUCounter]=[:],intervals:[Interval]=[]
 private var previousTime:Double?,baseline:Double?
 public init(){}
 public mutating func add(_ counters:[GPUCounter],at time:Double){
  guard time.isFinite,time>=0 else{return}
  var next:[Key:GPUCounter]=[:]
  for c in counters where c.owner.birth>0 && c.owner.pid>0{next[Key(client:c.client,channel:c.channel,owner:c.owner)]=c}
  defer{previous=next;previousTime=time;intervals.removeAll{$0.end<=time-30}}
  guard let oldTime=previousTime,time>oldTime,time-oldTime<=2.5 else{intervals=[];baseline=time;return}
  var values:[OwnerIdentity:(String,Double)]=[:]
  for (key,c) in next {
   guard let old=previous[key],c.nanoseconds>=old.nanoseconds else{continue}
   let delta=Double(c.nanoseconds-old.nanoseconds)
   let prior=values[c.owner]?.1 ?? 0;values[c.owner]=(c.name,prior+delta)
  }
  intervals.append(Interval(start:oldTime,end:time,values:values))
 }
 public func query(at time:Double,seconds:Int)->[GPUProcessReading]{
  guard let last=previousTime,let baseline,time.isFinite,time>=last,time-last<=2.5 else{return []}
  // Sample-and-hold at the last actual scan; do not dilute a one-second value between scans.
  let end=last,start=max(baseline,end-Double(max(1,min(30,seconds)))),span=end-start
  guard span>0 else{return []}
  var sums:[OwnerIdentity:(String,Double)]=[:]
  for interval in intervals {
   let overlap=max(0,min(end,interval.end)-max(start,interval.start));guard overlap>0 else{continue}
   for (owner,value) in interval.values{let old=sums[owner]?.1 ?? 0;sums[owner]=(value.0,old+value.1*overlap/(interval.end-interval.start))}
  }
  return sums.compactMap{owner,value in let p=value.1/(span*1e9)*100;return p>0 ? GPUProcessReading(owner:owner,name:value.0,percent:p):nil}.sorted{$0.percent==$1.percent ? $0.owner.pid<$1.owner.pid:$0.percent>$1.percent}
 }
}

/// Independent ten-minute trends. Values are means of completed one-second readings. Peaks
/// are maxima of those one-second means, deliberately not maxima of the 250 ms samples.
public struct TrendPoint:Codable,Sendable,Equatable {
 public var t:Double,seconds:Int
 public var cpu:Double?,cpuPeak:Double?,gpu:Double?,gpuPeak:Double?
 public var memoryUsed:UInt64?,gpuHeld:UInt64?,gpuActive:UInt64?
 public init(t:Double,seconds:Int=0){self.t=t;self.seconds=seconds}
 public func validate()throws{guard t.isFinite,t>0,(1...10).contains(seconds),[cpu,cpuPeak,gpu,gpuPeak].allSatisfy({$0.map{$0.isFinite && (0...100).contains($0)} ?? true}),[memoryUsed,gpuHeld,gpuActive].allSatisfy({validBytes($0,within:nil)}) else{throw WireError.invalid}}
}
public struct TrendRing:Sendable {
 private struct Bin:Sendable {var point:TrendPoint;var cpu=Stat(),gpu=Stat(),memory=Stat(),held=Stat(),active=Stat()}
 private var bins:[Int64:Bin]=[:]
 private var lastSecond:Double?
 public init(){}
 public mutating func add(_ r:Reading){
  guard r.t.isFinite,r.t>0 else{return}
  if let lastSecond,r.t<lastSecond{bins=[:]}
  if lastSecond==r.t{return};lastSecond=r.t
  let id=Int64(floor(r.t/10));bins=bins.filter{$0.key>=id-59 && $0.key<=id}
  var b=bins[id] ?? Bin(point:TrendPoint(t:Double(id)*10))
  b.point.seconds+=1;b.cpu.add(r.cpu);b.gpu.add(r.gpu);b.memory.add(r.memUsed.map{Double($0)});b.held.add(r.gpuMemAlloc.map{Double($0)});b.active.add(r.gpuMem.map{Double($0)})
  b.point.cpu=b.cpu.mean;b.point.cpuPeak=b.cpu.max;b.point.gpu=b.gpu.mean;b.point.gpuPeak=b.gpu.max
  b.point.memoryUsed=b.memory.mean.map{UInt64($0)};b.point.gpuHeld=b.held.mean.map{UInt64($0)};b.point.gpuActive=b.active.mean.map{UInt64($0)};bins[id]=b
 }
 public var points:[TrendPoint]{bins.keys.sorted().compactMap{bins[$0]?.point}}
 /// Weighted state for restoring the chart after the app restarts (since 0.10).
 public var saved:SavedTrend{SavedTrend(lastSecond:lastSecond,bins:bins.keys.sorted().compactMap{k in bins[k].map{b in
  SavedTrendBin(id:k,seconds:b.point.seconds,cpu:SavedStat(b.cpu),gpu:SavedStat(b.gpu),memory:SavedStat(b.memory),held:SavedStat(b.held),active:SavedStat(b.active))}})}
 /// Replaces the ring with saved bins from the last ten minutes before `now`. Invalid input restores nothing.
 /// The restored last second is kept, so a reading the previous process already counted is not counted twice.
 @discardableResult
 public mutating func restore(_ s:SavedTrend,now:Double)->Bool{
  guard now.isFinite,now>0,(try? s.validate()) != nil else{return false}
  if let last=s.lastSecond,last>now+1{return false}   // the clock stepped back since the save
  let newest=Int64(floor(now/10))
  var restored:[Int64:Bin]=[:]
  for b in s.bins where b.id>=newest-59 && b.id<=newest{
   var bin=Bin(point:TrendPoint(t:Double(b.id)*10,seconds:b.seconds))
   bin.cpu=b.cpu.stat;bin.gpu=b.gpu.stat;bin.memory=b.memory.stat;bin.held=b.held.stat;bin.active=b.active.stat
   bin.point.cpu=bin.cpu.mean;bin.point.cpuPeak=bin.cpu.max;bin.point.gpu=bin.gpu.mean;bin.point.gpuPeak=bin.gpu.max
   bin.point.memoryUsed=bin.memory.mean.map{UInt64($0)};bin.point.gpuHeld=bin.held.mean.map{UInt64($0)};bin.point.gpuActive=bin.active.mean.map{UInt64($0)}
   restored[b.id]=bin
  }
  guard !restored.isEmpty else{return false}
  bins=restored;lastSecond=s.lastSecond;return true
 }
}

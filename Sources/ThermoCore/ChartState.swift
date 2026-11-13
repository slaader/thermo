import Foundation

// Saved chart state (since 0.10). The app writes it to History/charts.json every 10 s and on quit, and reads it
// once at start so the ten-minute charts survive a restart or an update. It only feeds the app's own charts:
// it never enters the 1 s readings ring served as `samples`, nor the minute files served as `minutes`.

/// A weighted mean and maximum, as the 10 s chart bins accumulate them.
public struct SavedStat:Codable,Sendable,Equatable {
 public var sum:Double,weight:Double,max:Double?
 /// The smallest and largest value averaged (Stat.low/high, since 0.15.1 the bounds its mean is clamped
 /// to). Absent in a file without them: the restored bounds are then the mean itself.
 public var low:Double?,high:Double?
 public init(sum:Double,weight:Double,max:Double?,low:Double?=nil,high:Double?=nil){self.sum=sum;self.weight=weight;self.max=max;self.low=low;self.high=high}
 init(_ s:Stat){sum=s.sum;weight=s.weight;max=s.max;low=s.weight>0 ? s.low:nil;high=s.weight>0 ? s.high:nil}
 /// Without low/high a restored Stat would keep ±infinity bounds and its mean would be -infinity.
 var stat:Stat{
  var s=Stat();s.sum=sum;s.weight=weight;s.max=max
  if weight>0{let m=sum/weight;s.low=low ?? m;s.high=high ?? m}
  return s
 }
 func validate()throws{
  guard sum.isFinite,weight.isFinite,weight>=0,weight<=1e6,max.map(\.isFinite) ?? true,weight>0 || (sum==0 && max==nil),
        low.map(\.isFinite) ?? true,high.map(\.isFinite) ?? true,(low ?? 0)<=(high ?? (low ?? 0)) else{throw WireError.invalid}
 }
}
public struct SavedTrendBin:Codable,Sendable,Equatable {
 public var id:Int64,seconds:Int
 public var cpu:SavedStat,gpu:SavedStat,memory:SavedStat,held:SavedStat,active:SavedStat
 public init(id:Int64,seconds:Int,cpu:SavedStat,gpu:SavedStat,memory:SavedStat,held:SavedStat,active:SavedStat){self.id=id;self.seconds=seconds;self.cpu=cpu;self.gpu=gpu;self.memory=memory;self.held=held;self.active=active}
}
/// The whole-Mac ten-minute trend (CPU, GPU, memory).
public struct SavedTrend:Codable,Sendable,Equatable {
 public var lastSecond:Double?
 public var bins:[SavedTrendBin]
 public init(lastSecond:Double?,bins:[SavedTrendBin]){self.lastSecond=lastSecond;self.bins=bins}
 public func validate()throws{
  guard bins.count<=60,Set(bins.map(\.id)).count==bins.count,lastSecond.map({$0.isFinite && $0>0}) ?? true else{throw WireError.invalid}
  for b in bins{
   guard b.id>0,(1...10).contains(b.seconds) else{throw WireError.invalid}
   try [b.cpu,b.gpu,b.memory,b.held,b.active].forEach{try $0.validate()}
   // Percent means and peaks stay in range so the restored points pass TrendPoint.validate.
   for s in [b.cpu,b.gpu]{if s.weight>0,!(0...100).contains(s.sum/s.weight) || !((s.max.map{(0...100).contains($0)}) ?? true){throw WireError.invalid}}
   for s in [b.memory,b.held,b.active]{if s.weight>0,!(0...Double(1<<50)).contains(s.sum/s.weight){throw WireError.invalid}}
  }
 }
}
public struct SavedFocusBin:Codable,Sendable,Equatable {
 public var id:Int64
 public var cpu:SavedStat,gpu:SavedStat,memory:SavedStat
 public init(id:Int64,cpu:SavedStat,gpu:SavedStat,memory:SavedStat){self.id=id;self.cpu=cpu;self.gpu=gpu;self.memory=memory}
}
/// The ten-minute trend of one process. Restored only for the same process (PID and start time).
public struct SavedFocus:Codable,Sendable,Equatable {
 public var owner:OwnerIdentity
 public var newest:Int64?
 public var bins:[SavedFocusBin]
 public init(owner:OwnerIdentity,newest:Int64?,bins:[SavedFocusBin]){self.owner=owner;self.newest=newest;self.bins=bins}
 public func validate()throws{
  guard owner.kind=="application",owner.pid>0,owner.birth>0,bins.count<=60,Set(bins.map(\.id)).count==bins.count else{throw WireError.invalid}
  for b in bins{
   guard b.id>0 else{throw WireError.invalid}
   try [b.cpu,b.gpu,b.memory].forEach{try $0.validate()}
   for s in [b.cpu,b.gpu,b.memory]{if s.weight>0,!(0...Double(1<<50)).contains(s.sum/s.weight){throw WireError.invalid}}
  }
 }
}

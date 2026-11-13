import Foundation

/// One 10-second point of the selected process (since 0.9). cpu in cores (1.0 = one core fully busy),
/// gpu in % of one GPU-second per second (queue-time estimate), memory = physical footprint in bytes.
public struct FocusPoint:Sendable,Equatable {
 public var t:Double
 public var cpu:Double?,cpuPeak:Double?,gpu:Double?,memory:UInt64?
 public init(t:Double,cpu:Double?=nil,cpuPeak:Double?=nil,gpu:Double?=nil,memory:UInt64?=nil){self.t=t;self.cpu=cpu;self.cpuPeak=cpuPeak;self.gpu=gpu;self.memory=memory}
}
/// 10-minute trend of the process selected in the dashboard. It exists only while a process is selected
/// and starts empty (or seeded from the 60 s sparkline) when the selection changes.
public struct ProcessFocusTrend:Sendable {
 private struct Bin:Sendable {var cpu=Stat(),gpu=Stat(),memory=Stat()}
 public private(set) var owner:OwnerIdentity?
 private var bins:[Int64:Bin]=[:]
 private var newest:Int64?
 public init(){}
 public mutating func reset(_ owner:OwnerIdentity?){self.owner=owner;bins=[:];newest=nil}
 public mutating func add(owner:OwnerIdentity,unix:Double,cores:Double?,gpu:Double?,memory:UInt64?,weight:Double=1){
  guard unix.isFinite,unix>0,weight.isFinite,weight>0 else{return}
  if owner != self.owner{reset(owner)}
  let id=Int64((unix/10).rounded(.down))
  if let newest,id<newest-1{bins=[:];self.newest=nil}   // clock stepped back: start over
  var b=bins[id] ?? Bin()
  b.cpu.add(cores.flatMap{$0.isFinite && $0>=0 ? $0:nil},weight:weight);b.gpu.add(gpu.flatMap{$0.isFinite && $0>=0 ? $0:nil},weight:weight);b.memory.add(memory.map{Double($0)},weight:weight)
  bins[id]=b
  if id>(newest ?? Int64.min){newest=id;bins=bins.filter{$0.key>id-60}}
 }
 /// Seeds CPU from per-second values (oldest first, the last one is the second that ends at `end`).
 public mutating func seed(owner:OwnerIdentity,end:Double,perSecond:[Double?]){
  reset(owner)
  for (i,v) in perSecond.enumerated(){guard let v else{continue};add(owner:owner,unix:end-Double(perSecond.count-1-i),cores:v,gpu:nil,memory:nil)}
 }
 /// Weighted state of the selected process for restoring it after the app restarts (since 0.10).
 public var saved:SavedFocus?{owner.map{o in SavedFocus(owner:o,newest:newest,bins:bins.keys.sorted().compactMap{k in bins[k].map{SavedFocusBin(id:k,cpu:SavedStat($0.cpu),gpu:SavedStat($0.gpu),memory:SavedStat($0.memory))}})}}
 /// Replaces the trend with saved bins of the same process from the last ten minutes before `now`.
 @discardableResult
 public mutating func restore(_ s:SavedFocus,now:Double)->Bool{
  guard now.isFinite,now>0,(try? s.validate()) != nil else{return false}
  let current=Int64((now/10).rounded(.down))
  if let n=s.newest,n>current+1{return false}   // the clock stepped back since the save
  var restored:[Int64:Bin]=[:]
  for b in s.bins where b.id>current-60 && b.id<=current{restored[b.id]=Bin(cpu:b.cpu.stat,gpu:b.gpu.stat,memory:b.memory.stat)}
  guard !restored.isEmpty else{return false}
  owner=s.owner;bins=restored;newest=restored.keys.max();return true
 }
 public var points:[FocusPoint]{bins.keys.sorted().compactMap{k in bins[k].map{b in FocusPoint(t:Double(k)*10,cpu:b.cpu.mean,cpuPeak:b.cpu.max,gpu:b.gpu.mean,memory:b.memory.mean.map{UInt64($0)})}}}
}
/// Name of the selected process (since 0.15.2). Once the process exits it is no longer listed anywhere, so
/// keep the name from the clicked row or the last snapshot that listed it instead of falling back to "PID n".
public struct FocusName:Sendable {
 private var owner:OwnerIdentity?,known:String?
 public init(){}
 public mutating func set(_ owner:OwnerIdentity?,name:String?){self.owner=owner;known=name.flatMap{$0.isEmpty ? nil:$0}}
 public mutating func resolve(_ owner:OwnerIdentity,seen:String?)->String{
  if self.owner != owner{set(owner,name:nil)}
  if let seen,!seen.isEmpty{known=seen}
  return known ?? "PID \(owner.pid)"
 }
}
/// Ends a process focus whose process has exited (since 0.15.2). Only a confirmed exit counts: the source
/// reported the (pid, birth) identity gone in at least two snapshots spanning `grace` seconds, with no other
/// state between. Unreadable (another user, unverified identity, older host) never ends the focus.
public struct FocusExit:Sendable {
 public static let grace=2.0
 private var owner:OwnerIdentity?,since:Double?,wall:Date?,count=0
 public init(){}
 /// `at` is monotonic seconds. Returns the time the process was first seen gone when the focus should end.
 public mutating func observe(owner:OwnerIdentity,gone:Bool,at:Double,now:Date=Date())->Date?{
  if self.owner != owner{self.owner=owner;since=nil;wall=nil;count=0}
  guard gone,at.isFinite else{since=nil;wall=nil;count=0;return nil}
  if let since,at>=since{count+=1}else{since=at;wall=now;count=1}
  guard count>=2,let since,at-since>=Self.grace,let wall else{return nil}
  self.owner=nil;self.since=nil;self.wall=nil;count=0;return wall
 }
}

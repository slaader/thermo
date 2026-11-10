import Foundation

/// Decides whether the scheduler trace should run (since 0.13).
///
/// The trace costs 10–25 % of one core on a busy Mac whatever the publication rate, because the kernel
/// hands over every context switch. So it runs only while something shows its per-core breakdown:
/// a visible panel of this Mac, or a live (250 ms) viewer on another Mac. `always` keeps it running as
/// before 0.13, for a per-core history without gaps.
public struct TraceDemand:Sendable,Equatable {
 /// The trace keeps running this long after the last consumer left, so a window that is closed and
 /// reopened, or briefly covered, does not restart the collector and empty its rolling windows.
 public static let lingerSeconds=15.0
 public var always=false
 public var visible=false
 public var remote=false
 public private(set) var lastNeeded:Double?
 public init(){}
 public var needed:Bool{always || visible || remote}
 /// `now` is a monotonic clock in seconds that keeps counting during sleep.
 public mutating func wanted(now:Double)->Bool{
  if needed{lastNeeded=now;return true}
  guard let last=lastNeeded else{return false}
  if now>=last,now-last<Self.lingerSeconds{return true}
  lastNeeded=nil;return false
 }
}

/// Top processes from cumulative per-process CPU counters, used for the 30 s window while the scheduler
/// trace is not running. The counters are readable only for the invoking user's own processes, so system
/// processes are not in the result; `ProcessWindow.source` says so to the widget.
public struct ProcessCounterWindow:Sendable {
 public struct Entry:Sendable,Equatable {
  public var pid:Int32,birth:UInt64,cpuNS:UInt64,name:String
  public init(pid:Int32,birth:UInt64,cpuNS:UInt64,name:String){self.pid=pid;self.birth=birth;self.cpuNS=cpuNS;self.name=name}
 }
 public struct Row:Sendable,Equatable {
  public var pid:Int32,birth:UInt64,name:String,cpuNS:UInt64
 }
 public struct Result:Sendable,Equatable {
  /// Length of the window the rows cover, at most `windowNS`.
  public var spanNS:UInt64
  /// Time of the newest scan (same clock as `add(at:)`).
  public var endNS:UInt64
  public var rows:[Row]
 }
 public static let windowNS:UInt64=30_000_000_000
 /// Scans closer together than this are not kept: seven scans cover the window.
 public static let spacingNS:UInt64=4_500_000_000
 private static let retainNS:UInt64=40_000_000_000,gapNS:UInt64=12_000_000_000
 private struct Key:Hashable,Sendable{var pid:Int32,birth:UInt64}
 private struct Scan:Sendable{var at:UInt64,cpu:[Key:UInt64]}
 private var scans:[Scan]=[]
 private var names:[Key:String]=[:]
 public init(){}
 public var latestNS:UInt64?{scans.last?.at}
 public var isEmpty:Bool{scans.isEmpty}
 public mutating func reset(){scans=[];names=[:]}
 public func due(at:UInt64)->Bool{guard let last=scans.last?.at else{return true};return at<last || at-last>=Self.spacingNS}
 /// Adds one scan of all readable processes. A scan that comes too soon is ignored; a clock that went
 /// backwards or a long pause starts a new window, because a delta across the pause is not a 30 s figure.
 public mutating func add(at:UInt64,entries:[Entry]){
  if let last=scans.last?.at{
   if at<=last || at-last>Self.gapNS{reset()}else if at-last<Self.spacingNS{return}
  }
  var cpu:[Key:UInt64]=[:];cpu.reserveCapacity(entries.count)
  for e in entries where e.pid>0 && e.birth>0{let key=Key(pid:e.pid,birth:e.birth);cpu[key]=e.cpuNS;names[key]=e.name}
  scans.append(Scan(at:at,cpu:cpu))
  scans.removeAll{at-$0.at>Self.retainNS}
  let alive=Set(scans.flatMap{$0.cpu.keys});names=names.filter{alive.contains($0.key)}
 }
 /// CPU time per process over the last 30 s (or over what has been scanned so far), biggest first.
 /// A process counts from its first to its last scan inside the window, so one that started or exited
 /// in between is a lower bound. When the scans span slightly more than 30 s the times are scaled to 30 s.
 public func top(limit:Int,cores:Int)->Result?{
  guard scans.count>=2,let latest=scans.last,cores>0 else{return nil}
  // Base: the newest scan at least a full window old, else the oldest one there is.
  let baseIndex=scans.lastIndex{latest.at-$0.at>=Self.windowNS} ?? 0
  let elapsed=latest.at-scans[baseIndex].at;guard elapsed>0 else{return nil}
  let span=min(elapsed,Self.windowNS),scale=Double(span)/Double(elapsed)
  var first:[Key:UInt64]=[:],last:[Key:UInt64]=[:]
  for scan in scans[baseIndex...]{for (key,value) in scan.cpu{if first[key]==nil{first[key]=value};last[key]=value}}
  let maximum=UInt64(cores)*span
  var rows:[Row]=[]
  for (key,end) in last{
   guard let begin=first[key],end>begin else{continue}
   let ns=min(maximum,UInt64(Double(end-begin)*scale));guard ns>0 else{continue}
   rows.append(Row(pid:key.pid,birth:key.birth,name:names[key] ?? "PID \(key.pid)",cpuNS:ns))
  }
  rows.sort{$0.cpuNS==$1.cpuNS ? $0.pid<$1.pid:$0.cpuNS>$1.cpuNS}
  var kept:[Row]=[],total:UInt64=0
  for row in rows.prefix(max(0,limit)){guard total<=maximum-row.cpuNS else{break};total+=row.cpuNS;kept.append(row)}
  return Result(spanNS:span,endNS:latest.at,rows:kept)
 }
}

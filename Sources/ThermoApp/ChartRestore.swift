import Foundation
import Darwin
import ThermoCore

// The ten-minute charts survive a restart or an update (since 0.10). Saved every 10 s and on quit to
// History/charts.json, read once at start, and ignored when older than ten minutes. Only the app's own
// charts are restored: the 1 s readings ring (`samples`) and the minute files (`minutes`) that Home Hub
// and remote viewers pull are never filled from this file.

/// Per-core 10 s bin without the process breakdown, which is not saved. Its id is on the monotonic clock,
/// so it is restored only within the same boot.
struct SavedHistoryBin:Codable,Equatable {
 var id:UInt64,duration:Double
 var cpu:[Double],cpuWeight:[Double]
 var temperature:Double,tempWeight:Double,tempMax:Double?
 var gpu:Double,gpuWeight:Double
 init(_ b:HistoryBin){id=b.id;duration=b.duration;cpu=b.cpu;cpuWeight=b.cpuWeight;temperature=b.temperature;tempWeight=b.tempWeight;tempMax=b.tempMax.isFinite ? b.tempMax:nil;gpu=b.gpu;gpuWeight=b.gpuWeight}
 func bin(cores:Int,closed:Bool)->HistoryBin{
  var b=HistoryBin(id:id,duration:duration,cpu:cpu,cpuWeight:cpuWeight,attribution:Array(repeating:[:],count:cores))
  b.temperature=temperature;b.tempWeight=tempWeight;b.tempMax=tempMax ?? -.infinity;b.gpu=gpu;b.gpuWeight=gpuWeight
  // A closed bin cannot get its breakdown back; say so instead of "interval not closed yet".
  if closed{b.compacted=true;b.traceDuration=10;b.restored=true}
  return b
 }
 func valid(cores:Int)->Bool{
  let numbers=[duration,temperature,tempWeight,gpu,gpuWeight]+cpu+cpuWeight+(tempMax.map{[$0]} ?? [])
  return cpu.count==cores && cpuWeight.count==cores && numbers.allSatisfy(\.isFinite) && duration>=0 && duration<=20 && tempWeight>=0 && gpuWeight>=0 && cpuWeight.allSatisfy{$0>=0}
 }
}

struct ChartState:Codable {
 static let version=1
 /// Older state is not shown: the charts cover ten minutes.
 static let maxAge=600.0
 var version=ChartState.version
 var savedAt:Double
 /// kern.bootsessionuuid; the per-core bins are only valid within one boot.
 var boot:String?
 var cores:Int
 var trend:SavedTrend
 var focus:SavedFocus?
 var bins:[SavedHistoryBin]

 static var bootSession:String?{
  var size=0;guard sysctlbyname("kern.bootsessionuuid",nil,&size,nil,0)==0,size>1,size<128 else{return nil}
  var bytes=[CChar](repeating:0,count:size);guard sysctlbyname("kern.bootsessionuuid",&bytes,&size,nil,0)==0 else{return nil}
  let value=String(cString:bytes);return value.isEmpty ? nil:value
 }
 /// Usable at `now`: same format, saved before now (allowing a little clock skew) and not too old.
 func fresh(now:Double)->Bool{version==ChartState.version && savedAt.isFinite && savedAt<=now+5 && now-savedAt<=ChartState.maxAge}
}

final class ChartStore {
 static var url:URL{MinuteStore.directory.appendingPathComponent("charts.json")}
 private let queue=DispatchQueue(label:"cz.thermo.chart-store",qos:.utility)
 private let url:URL
 init(url:URL=ChartStore.url){self.url=url}
 func load()->ChartState?{
  guard let attributes=try? FileManager.default.attributesOfItem(atPath:url.path),(attributes[.type] as? FileAttributeType) == .typeRegular,
        let size=attributes[.size] as? NSNumber,size.intValue<=4<<20,let data=try? Data(contentsOf:url) else{return nil}
  return try? JSONDecoder().decode(ChartState.self,from:data)
 }
 /// Atomic replace, 0600 in the 0700 History directory. `wait` is used on quit.
 func save(_ state:ChartState,wait:Bool=false){
  let work={[url] in
   guard let data=try? JSONEncoder().encode(state) else{return}
   do{
    try FileManager.default.createDirectory(at:url.deletingLastPathComponent(),withIntermediateDirectories:true,attributes:[.posixPermissions:0o700])
    try data.write(to:url,options:.atomic);_ = chmod(url.path,0o600)
   }catch{}
  }
  if wait{queue.sync(execute:work)}else{queue.async(execute:work)}
 }
}

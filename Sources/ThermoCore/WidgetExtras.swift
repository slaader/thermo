import Foundation
import CoreFoundation

public struct PowerValues:Codable,Sendable,Equatable {
 public var cpu:Double,gpu:Double,ane:Double
 public var total:Double{cpu+gpu+ane}
 public init(cpu:Double,gpu:Double,ane:Double){self.cpu=cpu;self.gpu=gpu;self.ane=ane}
 public func validate()throws{guard [cpu,gpu,ane,total].allSatisfy({$0.isFinite && (0...2000).contains($0)}) else{throw WireError.invalid}}
}
public struct PowerBin:Codable,Sendable {
 public var id:UInt64
 public var values:PowerValues?
 public var coveredSeconds:Double
 public init(id:UInt64,values:PowerValues?,coveredSeconds:Double){self.id=id;self.values=values;self.coveredSeconds=coveredSeconds}
}
public struct PowerSnapshot:Codable,Sendable {
 /// "powermetrics" (estimated) on a Mac; a Windows or Linux host names its own source and may measure.
 public var source=PowerSnapshot.appleSource,estimated=true
 public var values:PowerValues?
 public var ageSeconds:Double?
 public var coveredSeconds=0.0
 public var history:[PowerBin]=[]
 public init(){}
 public static let appleSource="powermetrics"
 public var isAppleEstimate:Bool{source==Self.appleSource}
 /// ANE is an Apple Silicon component: shown for a Mac, or when another host reports a nonzero value.
 public var showsANE:Bool{isAppleEstimate || (values?.ane ?? 0)>0}
 public func validate()throws {
  guard SourceLabel.valid(source),ageSeconds.map({$0.isFinite && (0...86400).contains($0)}) ?? true,coveredSeconds.isFinite,(0...5.001).contains(coveredSeconds),history.count<=30,Set(history.map(\.id)).count==history.count else{throw WireError.invalid}
  try values?.validate()
  for bin in history{guard bin.coveredSeconds.isFinite,(0...10.001).contains(bin.coveredSeconds) else{throw WireError.invalid};try bin.values?.validate()}
 }
}
public struct PowerReading:Sendable {
 public var values:PowerValues,interval:Double
 public init(plist:Data)throws {
  guard plist.count<=262144,let d=try PropertyListSerialization.propertyList(from:plist,format:nil) as? [String:Any],let p=d["processor"] as? [String:Any] else{throw WireError.invalid}
  func number(_ x:Any?)->Double?{guard let n=x as? NSNumber,CFGetTypeID(n) != CFBooleanGetTypeID(),n.doubleValue.isFinite else{return nil};return n.doubleValue}
  guard let ns=number(d["elapsed_ns"]),(500_000_000...3_000_000_000).contains(ns),let cpu=number(p["cpu_power"]),let gpu=number(p["gpu_power"]),let ane=number(p["ane_power"]),let combined=number(p["combined_power"]) else{throw WireError.invalid}
  values=PowerValues(cpu:cpu/1000,gpu:gpu/1000,ane:ane/1000);interval=ns/1e9;try values.validate();guard abs(values.total-combined/1000)<=max(0.02,values.total*0.01) else{throw WireError.invalid}
 }
}
public struct PowerStreamDecoder {
 private var buffer=Data()
 /// Leading bytes of `buffer` already searched for the NUL that ends a plist. One plist arrives in
 /// many chunks; searching the whole buffer again on every chunk was most of this decoder's CPU time.
 private var searched=0
 public init(){}
 public mutating func append(_ data:Data)throws->[PowerReading]{
  guard data.count<=65536,buffer.count+data.count<=327680 else{throw WireError.oversized};buffer.append(data);var result:[PowerReading]=[]
  while true {
   let from=searched
   let end=buffer.withUnsafeBytes{raw->Int? in
    guard raw.count>from,let base=raw.baseAddress,let hit=memchr(base+from,0,raw.count-from) else{return nil}
    return base.distance(to:UnsafeRawPointer(hit))
   }
   guard let end else{searched=buffer.count;break}
   let start=buffer.startIndex,packet=buffer.subdata(in:start..<(start+end))
   buffer.removeSubrange(start...(start+end));searched=0
   if packet.contains(where:{![9,10,13,32].contains($0)}){result.append(try PowerReading(plist:packet))}
  }
  guard buffer.count<=262144 else{throw WireError.oversized};return result
 }
}
public struct PowerAccumulator {
 private struct Sample {var start:Double,end:Double,v:PowerValues}
 private struct Bin {var sums=PowerValues(cpu:0,gpu:0,ane:0),covered=0.0}
 private var recent:[Sample]=[],bins:[UInt64:Bin]=[:]
 private var lastEnd:Double?
 public init(){}
 public mutating func ingest(_ reading:PowerReading,end:Double){
  guard end.isFinite,end>=reading.interval,reading.interval>0,reading.interval<=3,(try? reading.values.validate()) != nil else{return}
  if let lastEnd,end<=lastEnd{return}
  let start=max(end-reading.interval,lastEnd ?? (end-reading.interval));guard start<end else{return};lastEnd=end
  recent.append(Sample(start:start,end:end,v:reading.values));recent.removeAll{$0.end<end-6};if recent.count>16{recent.removeFirst(recent.count-16)}
  var t=start
  while t<end{let id=UInt64(t/10),finish=min(end,Double(id+1)*10),dt=finish-t;var b=bins[id] ?? Bin();b.sums.cpu+=reading.values.cpu*dt;b.sums.gpu+=reading.values.gpu*dt;b.sums.ane+=reading.values.ane*dt;b.covered+=dt;bins[id]=b;t=finish}
  let newest=UInt64(end/10),oldest=newest>29 ? newest-29:0;for id in Array(bins.keys) where id<oldest{bins.removeValue(forKey:id)}
 }
 public func snapshot(now:Double)->PowerSnapshot {
  var result=PowerSnapshot();guard let end=lastEnd,now.isFinite else{return result};result.ageSeconds=min(86400,max(0,now-end))
  var sums=PowerValues(cpu:0,gpu:0,ane:0),covered=0.0
  for s in recent{let dt=max(0,min(end,s.end)-max(end-5,s.start));covered+=dt;sums.cpu+=s.v.cpu*dt;sums.gpu+=s.v.gpu*dt;sums.ane+=s.v.ane*dt}
  result.coveredSeconds=min(5,covered)
  if covered>=4.5,result.ageSeconds!<=3{result.values=PowerValues(cpu:sums.cpu/covered,gpu:sums.gpu/covered,ane:sums.ane/covered)}
  let last=UInt64(max(end,now)/10),first=last>29 ? last-29:0
  result.history=(first...last).map{id in guard let b=bins[id],b.covered>0 else{return PowerBin(id:id,values:nil,coveredSeconds:0)};return PowerBin(id:id,values:PowerValues(cpu:b.sums.cpu/b.covered,gpu:b.sums.gpu/b.covered,ane:b.sums.ane/b.covered),coveredSeconds:min(10,b.covered))}
  return result
 }
}
public struct WidgetProcess:Codable,Sendable {
 public var owner:OwnerInfo
 public var cpuNS:UInt64
 public var color:Int
 public init(owner:OwnerInfo,cpuNS:UInt64,color:Int){self.owner=owner;self.cpuNS=cpuNS;self.color=color}
}
public struct ProcessWindow:Codable,Sendable {
 public var windowSeconds=30
 public var spanNS:UInt64=0,coveredNS:UInt64=0,unattributedNS:UInt64=0
 public var ageSeconds=0.0
 public var rows:[WidgetProcess]=[]
 /// nil = scheduler trace (every process). "counters" = per-process CPU counters while the trace is not
 /// running (since 0.13): only the user's own processes, system processes are missing.
 public var source:String?
 public init(){}
 public var fromCounters:Bool{source=="counters"}
 public var knownMinimum:Bool{coveredNS<30_000_000_000 || unattributedNS>0}
 public func validate(cores:Int)throws {
  guard (1...64).contains(cores),windowSeconds==30,(source.map{$0.utf8.count<=16} ?? true),spanNS<=30_000_000_000,coveredNS<=spanNS,ageSeconds.isFinite,(0...86400).contains(ageSeconds),rows.count<=5,Set(rows.map{ $0.owner.identity }).count==rows.count else{throw WireError.invalid}
  var total:UInt64=0;let maximum=UInt64(cores)*coveredNS;guard unattributedNS<=UInt64(cores)*spanNS else{throw WireError.invalid}
  for r in rows{guard r.owner.identity.kind=="application",r.owner.identity.birth>0,(1...Int(Int32.max)).contains(r.owner.identity.pid),r.owner.name.utf8.count<=256,!r.owner.name.unicodeScalars.contains(where:CharacterSet.controlCharacters.contains),(0..<8).contains(r.color),r.cpuNS<=maximum,total<=maximum-r.cpuNS else{throw WireError.invalid};total+=r.cpuNS}
  guard total<=UInt64(cores)*spanNS-unattributedNS else{throw WireError.invalid}
 }
}
public struct ThermoRoute:Sendable {
 public var hostID:String,view:String,pid:Int?,birth:UInt64?
 public init?(url:URL){
  guard url.scheme=="thermo",url.host=="host",url.fragment==nil,url.user==nil,url.password==nil,url.port==nil,url.pathComponents.count==2,let id=UUID(uuidString:url.lastPathComponent)?.uuidString,let c=URLComponents(url:url,resolvingAgainstBaseURL:false) else{return nil}
  let q=c.queryItems ?? [];guard Set(q.map(\.name)).count==q.count,q.allSatisfy({["view","pid","birth"].contains($0.name)}) else{return nil}
  let values=Dictionary(uniqueKeysWithValues:q.map{($0.name,$0.value ?? "")});let v=values["view"] ?? "overview"
  guard ["overview","cpu","temperature","power","process"].contains(v) else{return nil};hostID=id;view=v
  if v=="process"{guard let p=values["pid"].flatMap(Int.init),(1...Int(Int32.max)).contains(p),let b=values["birth"].flatMap(UInt64.init),b>0 else{return nil};pid=p;birth=b}else{guard values["pid"]==nil,values["birth"]==nil else{return nil}}
 }
 public static func url(host:String,view:String="overview",owner:OwnerIdentity?=nil)->URL?{
  var c=URLComponents();c.scheme="thermo";c.host="host";c.path="/"+host;c.queryItems=[URLQueryItem(name:"view",value:view)];if let owner{c.queryItems! += [URLQueryItem(name:"pid",value:String(owner.pid)),URLQueryItem(name:"birth",value:String(owner.birth))]};return c.url.flatMap{ThermoRoute(url:$0)==nil ? nil:$0}
 }
}

/// Flat, additive widget-cache format. The legacy WidgetSample stays readable by
/// 0.7; optional 0.8 fields decode from that same JSON object without a migration.
@dynamicMemberLookup
public struct WidgetSnapshot:Codable,Sendable {
 public var base:WidgetSample
 public var memoryBreakdown:MemoryBreakdown?
 public var trends:[TrendPoint]?
 public var gpuConsumers:[GPUProcessReading]?
 public var gpuWindowSeconds:Int?
 public var disks:[DiskSpace]?
 public var cpuNow:Double?,gpuNow:Double?
 public var cpuTemperature:Double?,gpuTemperature:Double?,memoryTemperature:Double?
 public var averageSeconds:Int?
 public init(base:WidgetSample=WidgetSample()){self.base=base}
 public subscript<T>(dynamicMember keyPath:WritableKeyPath<WidgetSample,T>)->T {
  get{base[keyPath:keyPath]}
  set{base[keyPath:keyPath]=newValue}
 }
 public init(shared s:SharedSnapshot,sourceAge:Double=0,now:Date=Date()){
  base=WidgetSample();base.host=s.host;base.updatedAt=now.addingTimeInterval(-max(0,sourceAge))
  base.coreLoads=s.cores.map{c in c.rolling.map{$0*c.sampleCoverage}}
  let values=base.coreLoads.compactMap{$0};base.cpu=values.count==s.host.cores && !values.isEmpty ? values.reduce(0,+)/Double(values.count):nil
  base.gpu=s.gpuRolling;base.temperature=s.temperatureRolling
  base.cpuHistory=s.history.map(\.cpu);base.gpuHistory=s.history.map(\.gpu);base.temperatureHistory=s.history.map(\.temperature)
  base.power=s.power;base.topProcesses30=s.topProcesses30;base.memory=s.memory
  memoryBreakdown=s.memoryBreakdown
  if base.memory==nil,let m=memoryBreakdown{base.memory=MemoryReading(usedBytes:m.used,totalBytes:m.total)}
  trends=s.trends;disks=s.disks;averageSeconds=s.windowSeconds
  let window=s.gpuWindows?.first{$0.seconds==30}
  gpuConsumers=(window?.consumers ?? s.gpuConsumers).map{Array($0.sorted{$0.percent>$1.percent}.prefix(8))}
  gpuWindowSeconds=window?.seconds ?? s.gpuWindowSeconds
  let live=s.cores.compactMap(\.live)
  cpuNow=live.count==s.host.cores && !live.isEmpty ? live.reduce(0,+)/Double(live.count):nil
  // Never turn a stale sensor into a fresh-looking pill or ring.
  if (s.sensorAge ?? .infinity)<=2 {
   gpuNow=s.gpu;cpuTemperature=s.cpuTemperature;gpuTemperature=s.gpuTemperature
  }
 }
 private enum CodingKeys:String,CodingKey {case memoryBreakdown,trends,gpuConsumers,gpuWindowSeconds,disks,cpuNow,gpuNow,cpuTemperature,gpuTemperature,memoryTemperature,averageSeconds}
 public init(from decoder:Decoder)throws {
  base=try WidgetSample(from:decoder)
  let c=try decoder.container(keyedBy:CodingKeys.self)
  memoryBreakdown=try c.decodeIfPresent(MemoryBreakdown.self,forKey:.memoryBreakdown)
  trends=try c.decodeIfPresent([TrendPoint].self,forKey:.trends)
  gpuConsumers=try c.decodeIfPresent([GPUProcessReading].self,forKey:.gpuConsumers)
  gpuWindowSeconds=try c.decodeIfPresent(Int.self,forKey:.gpuWindowSeconds)
  disks=try c.decodeIfPresent([DiskSpace].self,forKey:.disks)
  cpuNow=try c.decodeIfPresent(Double.self,forKey:.cpuNow);gpuNow=try c.decodeIfPresent(Double.self,forKey:.gpuNow)
  cpuTemperature=try c.decodeIfPresent(Double.self,forKey:.cpuTemperature);gpuTemperature=try c.decodeIfPresent(Double.self,forKey:.gpuTemperature)
  memoryTemperature=try c.decodeIfPresent(Double.self,forKey:.memoryTemperature)
  averageSeconds=try c.decodeIfPresent(Int.self,forKey:.averageSeconds)
 }
 public func encode(to encoder:Encoder)throws {
  try base.encode(to:encoder)
  var c=encoder.container(keyedBy:CodingKeys.self)
  try c.encodeIfPresent(memoryBreakdown,forKey:.memoryBreakdown);try c.encodeIfPresent(trends,forKey:.trends)
  try c.encodeIfPresent(gpuConsumers,forKey:.gpuConsumers);try c.encodeIfPresent(gpuWindowSeconds,forKey:.gpuWindowSeconds)
  try c.encodeIfPresent(disks,forKey:.disks);try c.encodeIfPresent(cpuNow,forKey:.cpuNow);try c.encodeIfPresent(gpuNow,forKey:.gpuNow)
  try c.encodeIfPresent(cpuTemperature,forKey:.cpuTemperature);try c.encodeIfPresent(gpuTemperature,forKey:.gpuTemperature)
  try c.encodeIfPresent(memoryTemperature,forKey:.memoryTemperature);try c.encodeIfPresent(averageSeconds,forKey:.averageSeconds)
 }
 public func validate()throws {
  try base.validate();try memoryBreakdown?.validate()
  guard (trends?.count ?? 0)<=60,(gpuConsumers?.count ?? 0)<=8,(disks?.count ?? 0)<=32,
   Set(gpuConsumers?.map(\.owner) ?? []).count==(gpuConsumers?.count ?? 0),
   averageSeconds.map({[1,5,10,30].contains($0)}) ?? true,gpuWindowSeconds.map({[1,5,10,30].contains($0)}) ?? true,
   [cpuNow,gpuNow].allSatisfy({$0.map{$0.isFinite && (0...100).contains($0)} ?? true}),
   [cpuTemperature,gpuTemperature,memoryTemperature].allSatisfy({$0.map{$0.isFinite && (-30...150).contains($0)} ?? true}) else{throw WireError.invalid}
  try trends?.forEach{try $0.validate()};try gpuConsumers?.forEach{try $0.validate()};try disks?.forEach{try $0.validate()}
 }
 /// Widgets never use disk mount paths. Omit those long paths to retain all
 /// physical devices, all 60 trend points, and the existing 64 KiB reader limit.
 public func cacheData()throws->Data {
  try validate();var compact=self
  compact.disks=disks?.map{var row=$0;row.mount="";return row}
  let data=try JSONEncoder().encode(compact)
  guard data.count<=65536 else{throw WireError.oversized};return data
 }
}

public extension WidgetFiles {
 static func snapshot(id:String)->WidgetSnapshot? {
  guard UUID(uuidString:id) != nil,let data=try? boundedRead(directory.appendingPathComponent(id+".json")),
   let sample=try? JSONDecoder().decode(WidgetSnapshot.self,from:data),sample.host.id==id,(try? sample.validate()) != nil else{return nil}
  return sample
 }
}

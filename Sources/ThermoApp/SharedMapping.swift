import Foundation
import Darwin
import ThermoCore

extension OwnerKey {
 var identity:OwnerIdentity{OwnerIdentity(pid:pid,birth:task,kind:kind)}
 init(_ identity:OwnerIdentity){self.init(pid:identity.pid,task:identity.birth,kind:identity.kind)}
}
extension Telemetry {
 // Deliberately require root ownership through the complete parent chain.
 static func trustedHelper(_ path:String)->Bool{
  var current=path
  while current != "/"{var s=stat();guard lstat(current,&s)==0,s.st_uid==0,s.st_mode & 0o022==0,s.st_mode & S_IFMT != S_IFLNK else{return false};current=(current as NSString).deletingLastPathComponent}
  return true
 }
}
final class RemotePresentation {
 var selected:OwnerKey?
 private var focusName=FocusName()
 func select(_ key:OwnerKey?,name:String?){selected=key;focusName.set(key?.identity,name:name)}
 var selectedCore:Int?
 private var sparks:[OwnerKey:[UInt64:(Double,Double)]]=[:]
 private var lastSample:Double?
 private var coreHistory:CoreHistory?
 private var focusTrend=ProcessFocusTrend()
 func history(_ h:CoreHistory){coreHistory=h}
 func snapshot(_ s:SharedSnapshot,age:Double)->Snapshot{
  var v=Snapshot();v.power=s.power;v.topProcesses30=s.topProcesses30;v.hostName=s.host.name;v.remoteAge=age;v.sampleHz=s.sampleHz ?? 4;v.sourceStatus=age>2 ? "Stará data":"Živě · \(v.sampleHz) Hz · průměr 5 s";v.time=UInt64(ContinuousTime.now*1e9);v.sequence=Int(truncatingIfNeeded:s.sequence)
  v.traceAge=s.traceEndContinuous.map{max(0,s.sampleContinuous-$0)+age}
  v.cores=s.cores.map{$0.live ?? -1};v.hardware.cpu_temp=s.cpuTemperature ?? .nan;v.hardware.gpu_temp=s.gpuTemperature ?? .nan;v.hardware.gpu_percent=s.gpu ?? .nan;v.gpuRolling=s.gpuRolling ?? .nan;v.hardwareAge=s.sensorAge ?? .infinity;v.thermal=s.thermal
  v.hardware.memory_used=s.memory?.usedBytes ?? 0;v.hardware.memory_total=s.memory?.totalBytes ?? 0
  v.topology=HardwareTopology(groups:s.host.groups.enumerated().map{i,g in CPUGroup(name:g.name,code:g.name,cores:g.ids.map{CPUCoreInfo(id:$0,group:g.name,code:g.name,cluster:-1,die:-1,order:i)})},gpuCores:s.host.gpuCores,verified:true)
  v.traceAvailable=s.traceAvailable;v.traceStatus=s.traceAvailable ? "Rozpad plánovače · vzdálený hostitel":"Rozpad není dostupný na zdroji";v.traceDesired=true;v.selectedProcess=selected==nil || s.selections.contains(selected!.identity) ? selected:nil;v.selectedCore=selectedCore
  let span=Double(s.spanNS),ready=selected==nil || s.selections.contains(selected!.identity)
  var cores:[CoreMetric]=[],busySum=0.0,unknownSum=0.0,selectedRows:[BreakdownRow]=[]
  for core in s.cores{
   var busy=0.0,unknown=0.0,segments:[CoreSegment]=[],highlight=0.0
   for share in core.shares{let owner=s.owners[share.owner],key=OwnerKey(owner.identity);let pct=span>0 ? Double(share.ns)/span*100:0
    if key.kind=="unattributed"{unknown+=pct}else if key.kind != "idle"{busy+=pct;segments.append(CoreSegment(key:key,name:owner.name,color:processColor(key,name:owner.name),percent:pct))}
    if key==selected{highlight+=pct}
    if core.id==selectedCore{selectedRows.append(BreakdownRow(id:key,pid:key.pid,name:owner.name,kind:key.kind,ns:share.ns))}
   }
   if !s.traceAvailable{busy=(core.rolling ?? 0)*core.sampleCoverage;unknown=(1-core.sampleCoverage)*100}
   busySum+=busy;unknownSum+=unknown
   cores.append(CoreMetric(id:core.id,busy:busy,unknown:unknown,segments:segments.sorted{$0.percent>$1.percent},selectedPercent:ready ? highlight:0))
  }
  let bucket=UInt64(max(0,s.sampleContinuous)),oldest=bucket>59 ? bucket-59:0
  let dt=lastSample.map{s.sampleContinuous-$0} ?? 0
  let focusWeight=lastSample==nil ? 1/Double(v.sampleHz):dt>0 && dt<1.6 ? dt:0;lastSample=s.sampleContinuous
  sparks=sparks.mapValues{$0.filter{$0.key>=oldest}}.filter{!$0.value.isEmpty}
  var metrics:[ProcessMetric]=[]
  for p in s.processes{let o=s.owners[p.owner],key=OwnerKey(o.identity);var history=sparks[key] ?? [:]
   // One sample per source interval (0.25–1 s); longer gaps stay holes in the sparkline.
   if dt>0 && dt<1.6{let current=history[bucket] ?? (0,0);history[bucket]=(current.0+p.live*dt,current.1+dt)};sparks[key]=history
   let values=(0..<60).map{i -> Double? in guard Int64(bucket)>=Int64(59-i),let value=history[UInt64(Int64(bucket)-Int64(59-i))],value.1>=0.7 else{return nil};return value.0/value.1}
   metrics.append(ProcessMetric(key:key,name:o.name,color:processColor(key,name:o.name),liveCores:p.live,rollingCores:p.rolling,spark:values,hasRolling:s.traceAvailable,memoryBytes:p.memoryBytes))
  }
  v.rolling=RollingSnapshot(cores:cores,processes:metrics,selectedRows:selectedRows.sorted{$0.ns>$1.ns},seconds:5,spanSeconds:span/1e9,coverage:span>0 ? Double(s.traceCoveredNS)/span:0,attributionCoverage:1-unknownSum/Double(s.host.cores)/100,cpu:busySum/Double(s.host.cores))
  if !ready{v.traceStatus="Načítání vybraného procesu…"}
  v.history=s.history.map{h in var b=HistoryBin(id:h.id);if let g=h.gpu{b.gpu=g;b.gpuWeight=1};if let t=h.temperature{b.temperature=t;b.tempWeight=1};return b}
  if let h=coreHistory,h.core==selectedCore{for entry in h.bins{if let i=v.history.firstIndex(where:{$0.id==entry.id}){var b=v.history[i];b.cpu=Array(repeating:0,count:s.host.cores);b.cpuWeight=Array(repeating:0,count:s.host.cores);if let load=entry.load{b.cpu[h.core]=load;b.cpuWeight[h.core]=1};b.attribution=Array(repeating:[:],count:s.host.cores);for r in entry.shares{let o=entry.owners[r.owner],key=OwnerKey(o.identity);b.attribution[h.core][key]=BreakdownRow(id:key,pid:key.pid,name:o.name,kind:key.kind,ns:r.ns)};b.compacted = !entry.shares.isEmpty;b.traceDuration=10;b.traceCovered=Double(entry.coveredNS)/1e9;v.history[i]=b}}}
  v.applyMonitoringData(s,seconds:5)
  if let selected,ready,selected.kind=="application"{
   if focusTrend.owner != selected.identity,let metric=metrics.first(where:{$0.key==selected}){focusTrend.seed(owner:selected.identity,end:s.sampleUnix,perSecond:metric.spark)}
   v.focus=Self.focus(s,selected:selected,trend:&focusTrend,name:&focusName,weight:focusWeight)
  }else{focusTrend.reset(nil)}
  return v
 }
}

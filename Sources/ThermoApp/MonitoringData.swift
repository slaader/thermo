import Foundation
import Metal
import CThermo
import ThermoCore

struct GPUConsumer {
 let key:OwnerKey
 let name:String
 let color:Int
 let percent:Double
 var pid:Int{key.pid}
 init(_ reading:GPUProcessReading){key=OwnerKey(reading.owner);name=reading.name;color=processColor(key,name:name);percent=reading.percent}
 var reading:GPUProcessReading{GPUProcessReading(owner:key.identity,name:name,percent:percent)}
}
enum GPUProcessSampler {
 struct Result {var counters:[GPUCounter];var wallMS:Double;var cpuMS:Double}
 static func read()->Result? {
  let begin=thermo_now_ns(),cpu=thermo_thread_cpu_ns()
  var rows=[thermo_gpu_counter](repeating:thermo_gpu_counter(),count:8192)
  let n=thermo_read_gpu_processes(&rows,rows.count)
  guard n>=0 else{return nil}
  let counters=rows.prefix(Int(n)).map{value -> GPUCounter in
   var row=value
   let name=withUnsafePointer(to:&row.name){$0.withMemoryRebound(to:CChar.self,capacity:64){String(cString:$0)}}
   return GPUCounter(client:row.registry_id,channel:Int(row.channel),owner:OwnerIdentity(pid:Int(row.pid),birth:row.birth,kind:"application"),name:name,nanoseconds:row.gpu_ns)
  }
  return Result(counters:counters,wallMS:Double(thermo_now_ns()-begin)/1e6,cpuMS:Double(thermo_thread_cpu_ns()-cpu)/1e6)
 }
}
extension MemoryBreakdown {
 private static let recommendedGPUBytes:UInt64?=MTLCreateSystemDefaultDevice().map{UInt64($0.recommendedMaxWorkingSetSize)}
 static func capture(_ h:thermo_hardware)->MemoryBreakdown? {
  guard h.memory_detail_valid != 0,h.memory_total>0,h.memory_used<=h.memory_total else{return nil}
  let limit:UInt64,source:String
  if h.gpu_wired_limit>0{limit=h.gpu_wired_limit;source="sysctl"}
  else if let recommendedGPUBytes,recommendedGPUBytes>0{limit=recommendedGPUBytes;source="metalRecommended"}
  else{limit=h.memory_total/4*3;source="default75Percent"}
  return MemoryBreakdown(total:h.memory_total,used:h.memory_used,gpuHeld:h.gpu_memory_alloc_valid != 0 ? h.gpu_memory_alloc:nil,
   gpuActive:h.gpu_memory_used_valid != 0 ? h.gpu_memory_used:nil,gpuLimit:limit,gpuLimitSource:source,
   swapUsed:h.swap_valid != 0 ? h.swap_used:nil,pressure:MemoryPressure.level(kernel:h.memory_pressure),
   compressed:h.memory_detail_valid != 0 ? h.memory_compressed:nil,wired:h.memory_detail_valid != 0 ? h.memory_wired:nil,
   cached:h.memory_detail_valid != 0 ? h.memory_cached:nil,free:h.memory_detail_valid != 0 ? h.memory_free:nil)
 }
}

// Call from RemotePresentation.snapshot immediately before returning its Snapshot.
// Kept here so the lead can integrate with the unassigned SharedMapping.swift in one line.
extension Snapshot {
 mutating func applyMonitoringData(_ shared:SharedSnapshot,seconds:Int?=nil){
  memoryBreakdown=shared.memoryBreakdown;trends=shared.trends ?? [];disks=shared.disks ?? []
  gpuWindows=shared.gpuWindows ?? []
  let selected=gpuWindows.first{$0.seconds==(seconds ?? shared.gpuWindowSeconds ?? shared.windowSeconds)}
  let rows=selected?.consumers ?? shared.gpuConsumers ?? []
  gpuConsumers=rows.map(GPUConsumer.init);gpuAttributedPercent=selected?.attributedPercent ?? shared.gpuAttributedPercent
  gpuWindowSeconds=selected?.seconds ?? shared.gpuWindowSeconds ?? shared.windowSeconds
  if let m=memoryBreakdown{
   hardware.memory_used=m.used;hardware.memory_total=m.total;hardware.gpu_memory_alloc=m.gpuHeld ?? 0;hardware.gpu_memory_used=m.gpuActive ?? 0
   hardware.gpu_memory_alloc_valid=m.gpuHeld == nil ? 0:1;hardware.gpu_memory_used_valid=m.gpuActive == nil ? 0:1
   hardware.gpu_wired_limit=m.gpuLimit ?? 0;hardware.swap_used=m.swapUsed ?? 0;hardware.swap_valid=m.swapUsed == nil ? 0:1
   hardware.memory_pressure=m.pressure.map{[Int32(1),2,4][$0]} ?? 0
   hardware.memory_compressed=m.compressed ?? 0;hardware.memory_wired=m.wired ?? 0;hardware.memory_cached=m.cached ?? 0;hardware.memory_free=m.free ?? 0
  }
  let values=Dictionary(uniqueKeysWithValues:rows.map{(OwnerKey($0.owner),$0.percent)})
  for i in rolling.processes.indices{rolling.processes[i].gpuPercent=values[rolling.processes[i].key]}
 }
}

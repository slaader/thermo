import Foundation
import ThermoCore

/// The selected process as the CPU, GPU, Memory and Cores cards show it (since 0.9).
struct ProcessFocus {
 enum MemoryState {case ok,denied,olderHost,gone,unverified}
 let key:OwnerKey
 let name:String
 let color:Int
 /// Cores (1.0 = one core): last 250 ms trace frame (or the last 1 s counter scan without the breakdown).
 let liveCores:Double?
 /// Cores averaged over the dashboard window; nil without the scheduler breakdown.
 let rollingCores:Double?
 /// GPU queue time over the dashboard window and over the last second, % of one GPU-second per second.
 let gpuPercent:Double?
 let gpuNow:Double?
 let memory:UInt64?
 let memoryState:MemoryState
 let trend:[FocusPoint]
}

extension RemotePresentation {
 /// Focus values from a remote source's process list (the selected process is always included there).
 static func focus(_ s:SharedSnapshot,selected:OwnerKey,trend:inout ProcessFocusTrend,name known:inout FocusName,weight:Double=1)->ProcessFocus{
  let owner=selected.identity
  let index=s.owners.firstIndex{$0.identity==owner}
  let row=index.flatMap{i in s.processes.first{$0.owner==i}}
  let name=known.resolve(owner,seen:index.map{s.owners[$0].name})
  // Remote CPU attribution always uses 5 s, independently of the source's local dashboard window.
  let gpuWindow=s.gpuWindows?.first{$0.seconds==5}
  let gpu=gpuWindow.map{$0.consumers.first{$0.owner==owner}?.percent ?? 0} ?? (s.gpuWindowSeconds==5 ? row?.gpuPercent:nil)
  let gpuNow=s.gpuWindows?.first{$0.seconds==1}.map{w in w.consumers.first{$0.owner==owner}?.percent ?? 0}
  if trend.owner != owner{trend.reset(owner)}
  if weight>0{trend.add(owner:owner,unix:s.sampleUnix,cores:row?.live,gpu:gpuNow,memory:row?.memoryBytes,weight:weight)}
  let state:ProcessFocus.MemoryState=row?.memoryBytes != nil ? .ok : s.sampleHz==nil ? .olderHost : owner.birth==0 || owner.birth>>63 != 0 ? .unverified : row==nil ? .gone : .denied
  return ProcessFocus(key:selected,name:name,color:processColor(selected,name:name),liveCores:row?.live,rollingCores:s.traceAvailable ? row?.rolling:nil,gpuPercent:gpu,gpuNow:gpuNow,memory:row?.memoryBytes,memoryState:state,trend:trend.points)
 }
}

// The collector may refresh the dashboard at 1 Hz, but a process CPU trend must include every
// scheduler frame; treating the last 250 ms frame as a whole second aliases short CPU bursts.
extension ProcessFocusTrend {
 mutating func addCPU(_ frame:TraceFrame,selected:OwnerKey,unixEnd:Double){
  guard owner==selected.identity,frame.end_ns>frame.start_ns else{return}
  let duration=Double(frame.end_ns-frame.start_ns)/1e9
  var ns:UInt64=0;for core in frame.cores{for share in core.shares where share.key==selected{ns+=share.time_ns}}
  add(owner:selected.identity,unix:unixEnd-duration/2,cores:Double(ns)/1e9/duration,gpu:nil,memory:nil,weight:duration)
 }
}

// Standalone live collector smoke test. Compile with the data-layer app sources only.
// These stubs prevent all privileged-helper/network connections and production-state writes.
import Foundation
import ThermoCore
import CThermo

struct ShareSelection {var owners:[OwnerIdentity]=[]}
enum PrivateFiles {
 static let root=FileManager.default.temporaryDirectory.appendingPathComponent("thermo-data-smoke-"+UUID().uuidString).appendingPathComponent("Sharing")
 struct Config {var hostID=UUID().uuidString}
 static func load()->Config{Config()}
 static let computerName="Data smoke test"
}
final class PowerSampler {
 var onReading:((PowerReading,Double)->Void)?
 func start(){}
 func stop(){}
 func diagnostics()->[String:Any]{[:]}
}
@main struct TelemetrySmoke {
 static func focusTests(){
  let owner=OwnerIdentity(pid:42,birth:123,kind:"application"),key=OwnerKey(owner)
  // A CPU burst in the first frame of each second must survive a 1 Hz dashboard refresh.
  var trend=ProcessFocusTrend();trend.reset(owner)
  for i in 0..<40{
   let frame=TraceFrame(type:"attribution",sequence:UInt64(i),start_ns:UInt64(i)*250_000_000,end_ns:UInt64(i+1)*250_000_000,
    cores:[CoreShares(core_id:0,shares:[Share(kind:"application",pid:owner.pid,task_id:owner.birth,name:"worker",time_ns:i%4==0 ? 250_000_000:0)])],dropped_notifications:0,discontinuities:0)
   trend.addCPU(frame,selected:key,unixEnd:1000+Double(i+1)/4)
   // Only the GPU/memory part is sampled at the selected rate; it must not dilute CPU weights.
   if i%4==3{trend.add(owner:owner,unix:1000+Double(i)/4,cores:nil,gpu:0,memory:100,weight:1)}
  }
  precondition(trend.points.count==1 && trend.points[0].cpu==0.25 && trend.points[0].cpuPeak==1)
  var s=SharedSnapshot();s.sampleHz=1;s.sampleUnix=1000;s.sampleContinuous=100;s.selections=[owner]
  s.host.cores=1;s.owners=[OwnerInfo(identity:owner,name:"worker")];s.cores=[CoreReading(id:0,live:0,rolling:0,sampleCoverage:1,shares:[])]
  s.processes=[ProcessReading(owner:0,live:0,rolling:0,gpuPercent:80,memoryBytes:100)]
  s.gpuWindowSeconds=10;s.gpuWindows=[GPUWindowReading(seconds:5,consumers:[GPUProcessReading(owner:owner,name:"worker",percent:20)],attributedPercent:40),GPUWindowReading(seconds:1,consumers:[],attributedPercent:0)]
  let presentation=RemotePresentation();presentation.selected=key
  let first=presentation.snapshot(s,age:0)
  precondition(first.focus?.gpuPercent==20 && first.focus?.gpuNow==0 && first.focus?.memory==100)
  precondition(first.focus?.trend.count==1 && first.gpuAttributedPercent==40)
  s.processes=[];s.sampleHz=nil;s.sampleContinuous+=1;s.sampleUnix+=1
  precondition(presentation.snapshot(s,age:0).focus?.memoryState == .olderHost)
  s.sampleHz=1;s.sampleContinuous+=1;s.sampleUnix+=1
  precondition(presentation.snapshot(s,age:0).focus?.memoryState == .gone)
  s.processes=[ProcessReading(owner:0,live:0,rolling:0)];s.traceAvailable=false;s.sampleContinuous+=1;s.sampleUnix+=1
  precondition(presentation.snapshot(s,age:0).focus?.rollingCores==nil)
  presentation.selected=OwnerKey(pid:-1,task:0,kind:"system")
  precondition(presentation.snapshot(s,age:0).focus==nil)
 }
 static func main(){
  focusTests()
  let directory=PrivateFiles.root.deletingLastPathComponent()
  defer{try? FileManager.default.removeItem(at:directory)}
  let collector=Telemetry(diagnosticsDirectory:directory.appendingPathComponent("Diagnostics"))
  collector.setTrace(enabled:false)
  let checkSustained=ProcessInfo.processInfo.environment["THERMO_TEST_SUSTAINED"]=="1"
  let received=DispatchSemaphore(value:0)
  if checkSustained {
   collector.setSharing(true)
   collector.setShareDemand(false,snapshots:true,enabled:true)
   collector.onShared={s in
    guard let usage=s.sustainedProcesses else{return}
    precondition(!s.traceAvailable && !usage.memory.isEmpty && usage.memory.count<=3)
    let wire=try! JSONEncoder().encode(ServerMessage(type:"snapshot",snapshot:s))
    let copy=try! JSONDecoder().decode(ServerMessage.self,from:wire)
    precondition(copy.snapshot?.sustainedProcesses==usage)
    received.signal()
   }
  }
  var samples=0,shared=0,last:Snapshot?,windows=Set<Int>(),remoteMapped=false,selectedMemory=false,slowMemory=0,hiddenProcess=false,testHidden=false
  var ownBirth:UInt64=0,buffer=[thermo_process](repeating:thermo_process(),count:16384)
  let n=thermo_read_processes(&buffer,buffer.count)
  for p in buffer.prefix(max(0,Int(n))) where p.pid==getpid(){ownBirth=p.start_sec*1_000_000+p.start_usec}
  precondition(ownBirth>0)
  let own=OwnerIdentity(pid:Int(getpid()),birth:ownBirth,kind:"application")
  collector.setShareSelections(ShareSelection(owners:[own]));collector.setProcess(OwnerKey(own))
  collector.onSnapshot={s in
   samples+=1;last=s
   if s.gpuAttributedPercent != nil{windows.insert(s.gpuWindowSeconds)}
  }
  collector.onWidgetSnapshot={s in
   precondition((try? s.validate()) != nil);shared+=1
   if let row=s.processes.first(where:{s.owners[$0.owner].identity==own}),row.memoryBytes != nil{selectedMemory=true}
   if testHidden,let row=s.processes.first(where:{s.owners[$0.owner].identity==own}),s.owners[row.owner].name != "PID \(own.pid)"{hiddenProcess=true}
   if s.sampleHz==1,s.memory != nil{slowMemory+=1}
   var remote=RemotePresentation().snapshot(s,age:0)
   remote.applyMonitoringData(s,seconds:30)
   if s.memoryBreakdown != nil{precondition(remote.memoryBreakdown==s.memoryBreakdown);remoteMapped=true}
   if !(s.gpuWindows ?? []).isEmpty{precondition(remote.gpuWindowSeconds==30)}
  }
  collector.start()
  let start=Date()
  for seconds in [1,5,10,30]{
   collector.setWindow(seconds:seconds)
   RunLoop.current.run(until:Date().addingTimeInterval(3))
  }
  collector.setRate(hz:1)
  testHidden=true
  collector.setVisible(false)
  collector.setProcess(nil) // A remote selection alone must keep the fallback scan alive.
  RunLoop.current.run(until:Date().addingTimeInterval(4))
  if checkSustained {
   collector.setShareSelections(ShareSelection())
   // A slow subscriber alone should receive a complete window, with all panels hidden.
   RunLoop.current.run(until:start.addingTimeInterval(72))
   precondition(received.wait(timeout:.now()) == .success,"no sustained process summary on the slow shared stream")
  }
  collector.sleep();collector.wake()
  RunLoop.current.run(until:Date().addingTimeInterval(3))
  collector.setRate(hz:4)
  RunLoop.current.run(until:Date().addingTimeInterval(1))
  collector.stop()
  guard let last else{fatalError("no samples")}
  precondition(samples>=36 && shared>=8 && last.memoryBreakdown != nil && !last.trends.isEmpty && !last.disks.isEmpty && remoteMapped && selectedMemory && slowMemory>=3 && hiddenProcess)
  // AGX is optional on Intel Macs, but when available all four selected windows must arrive.
  if last.gpuAttributedPercent != nil{precondition(windows==Set([1,5,10,30]))}
  print("PASS: isolated live collector, samples=\(samples), shared=\(shared), trends=\(last.trends.count), disks=\(last.disks.count), GPU windows=\(windows.sorted()), duration=\(Date().timeIntervalSince(start)) s")
 }
}

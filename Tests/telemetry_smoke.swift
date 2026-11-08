// Standalone live collector smoke test. Compile with the data-layer app sources only.
// These stubs prevent all privileged-helper/network connections and production-state writes.
import Foundation
import ThermoCore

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
 static func main(){
  let directory=PrivateFiles.root.deletingLastPathComponent()
  defer{try? FileManager.default.removeItem(at:directory)}
  let collector=Telemetry(diagnosticsDirectory:directory.appendingPathComponent("Diagnostics"))
  collector.setTrace(enabled:false)
  var samples=0,shared=0,last:Snapshot?,windows=Set<Int>(),remoteMapped=false
  collector.onSnapshot={s in
   samples+=1;last=s
   if s.gpuAttributedPercent != nil{windows.insert(s.gpuWindowSeconds)}
  }
  collector.onWidgetSnapshot={s in
   precondition((try? s.validate()) != nil);shared+=1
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
  collector.stop()
  guard let last else{fatalError("no samples")}
  precondition(samples>=36 && shared>=8 && last.memoryBreakdown != nil && !last.trends.isEmpty && !last.disks.isEmpty && remoteMapped)
  // AGX is optional on Intel Macs, but when available all four selected windows must arrive.
  if last.gpuAttributedPercent != nil{precondition(windows==Set([1,5,10,30]))}
  print("PASS: isolated live collector, samples=\(samples), shared=\(shared), trends=\(last.trends.count), disks=\(last.disks.count), GPU windows=\(windows.sorted()), duration=\(Date().timeIntervalSince(start)) s")
 }
}

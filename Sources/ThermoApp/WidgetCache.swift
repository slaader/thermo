import Foundation
import WidgetKit
import ThermoCore

final class WidgetCache {
 private let queue=DispatchQueue(label:"cz.thermo.widget-cache",qos:.utility,autoreleaseFrequency:.workItem)
 private var last:[String:Double]=[:]
 private let localID:String
 private var hosts:[WidgetHost]
 init(localID:String,peers:[PeerInvite]){self.localID=localID;hosts=[WidgetHost(id:localID,name:PrivateFiles.computerName)]+peers.map{WidgetHost(id:$0.hostID,name:$0.name)};persistHosts();WidgetCenter.shared.reloadTimelines(ofKind:"ThermoMonitor")}
 func setPeers(_ peers:[PeerInvite]){queue.async{[self] in let old=Set(hosts.map(\.id));let wanted=Set([localID]+peers.map(\.hostID));for id in old.subtracting(wanted) where UUID(uuidString:id) != nil{try? FileManager.default.removeItem(at:WidgetFiles.directory.appendingPathComponent(id+".json"))};hosts=[WidgetHost(id:localID,name:PrivateFiles.computerName)]+peers.map{WidgetHost(id:$0.hostID,name:$0.name)};persistHosts();WidgetCenter.shared.reloadTimelines(ofKind:"ThermoMonitor")}}
 private func persistHosts(){do{try FileManager.default.createDirectory(at:WidgetFiles.directory,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700]);try PrivateFiles.write(JSONEncoder().encode(hosts),to:WidgetFiles.directory.appendingPathComponent("hosts.json"));try PrivateFiles.write(JSONEncoder().encode(localID),to:WidgetFiles.directory.appendingPathComponent("local-host.json"))}catch{}}
 func accept(_ s:SharedSnapshot,sourceAge:Double=0){queue.async{[self] in
  let now=ContinuousTime.now
  guard s.spanNS>=5_000_000_000 else{return}
  guard now-(last[s.host.id] ?? -.infinity)>=25 else{return}
  var w=WidgetSample();w.host=s.host;w.updatedAt=Date(timeIntervalSince1970:s.sampleUnix);w.coreLoads=s.cores.map{c in c.rolling.map{$0*c.sampleCoverage}};let values=w.coreLoads.compactMap{$0};w.cpu=values.count==s.host.cores ? values.reduce(0,+)/Double(values.count):nil;w.gpu=s.gpuRolling;w.temperature=s.temperatureRolling;w.cpuHistory=s.history.map(\.cpu);w.gpuHistory=s.history.map(\.gpu);w.temperatureHistory=s.history.map(\.temperature)
  // Use receiver-observed age rather than trusting the remote wall clock.
  w.updatedAt=Date().addingTimeInterval(-sourceAge)
  do{try w.validate();try FileManager.default.createDirectory(at:WidgetFiles.directory,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700]);let firstSnapshot = !FileManager.default.fileExists(atPath:WidgetFiles.directory.appendingPathComponent(s.host.id+".json").path);let data=try JSONEncoder().encode(w);guard data.count<=65536 else{return};try PrivateFiles.write(data,to:WidgetFiles.directory.appendingPathComponent(s.host.id+".json"));last[s.host.id]=now;if firstSnapshot{WidgetCenter.shared.reloadTimelines(ofKind:"ThermoMonitor")}

  }catch{}
 }}
}

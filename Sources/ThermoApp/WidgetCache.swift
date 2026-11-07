import Foundation
import WidgetKit
import os.log
import ThermoCore

final class WidgetCache {
 private let queue=DispatchQueue(label:"cz.thermo.widget-cache",qos:.utility,autoreleaseFrequency:.workItem)
 private var last:[String:Double]=[:]
 private var readyPower=Set<String>(),readyTop=Set<String>()
 private var lastReload:[String:Double]=[:]
 private func reloadOnGain(_ kind:String,now:Double){guard now-(lastReload[kind] ?? -.infinity)>=300 else{return};lastReload[kind]=now;WidgetCenter.shared.reloadTimelines(ofKind:kind)}
 static func reload(){for kind in ["ThermoMonitor","ThermoFleet","ThermoPower","ThermoBigNumbers","ThermoTopProcesses"]{WidgetCenter.shared.reloadTimelines(ofKind:kind)}}
 private var lastFullReload = -Double.infinity
 private var pendingReload:DispatchWorkItem?
 private func requestReload(){
  let now=ContinuousTime.now,delay=max(0,60-(now-lastFullReload))
  if delay>0{guard pendingReload==nil else{return};let work=DispatchWorkItem{[weak self] in guard let self else{return};pendingReload=nil;lastFullReload=ContinuousTime.now;Self.reload()};pendingReload=work;queue.asyncAfter(deadline:.now()+delay,execute:work)}else{lastFullReload=now;Self.reload()}
 }
 private let localID:String
 private var hosts:[WidgetHost]
 init(localID:String,peers:[PeerInvite]){self.localID=localID;hosts=[WidgetHost(id:localID,name:PrivateFiles.computerName)]+peers.map{WidgetHost(id:$0.hostID,name:$0.name)};queue.async{[self] in persistHosts();requestReload()}}
 func setPeers(_ peers:[PeerInvite]){queue.async{[self] in let old=Set(hosts.map(\.id));let wanted=Set([localID]+peers.map(\.hostID));for id in old.subtracting(wanted) where UUID(uuidString:id) != nil{try? FileManager.default.removeItem(at:WidgetFiles.directory.appendingPathComponent(id+".json"));last.removeValue(forKey:id);readyPower.remove(id);readyTop.remove(id)};hosts=[WidgetHost(id:localID,name:PrivateFiles.computerName)]+peers.map{WidgetHost(id:$0.hostID,name:$0.name)};persistHosts();requestReload()}}
 private func persistHosts(){do{
  try FileManager.default.createDirectory(at:WidgetFiles.directory,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700])
  try PrivateFiles.write(JSONEncoder().encode(hosts),to:WidgetFiles.directory.appendingPathComponent("hosts.json"))
  try PrivateFiles.write(JSONEncoder().encode(localID),to:WidgetFiles.directory.appendingPathComponent("local-host.json"))
  let projection=WidgetFiles.directory.appendingPathComponent("host-choices.json"),persistent=PrivateFiles.root.appendingPathComponent("widget-host-choices.json")
  let previous:[WidgetHostChoice]
  if FileManager.default.fileExists(atPath:persistent.path){previous=try JSONDecoder().decode([WidgetHostChoice].self,from:WidgetFiles.boundedRead(persistent))}
  else if FileManager.default.fileExists(atPath:projection.path){previous=try JSONDecoder().decode([WidgetHostChoice].self,from:WidgetFiles.boundedRead(projection))}
  else{guard !UserDefaults.standard.bool(forKey:"widgetHostChoicesInitialized") else{throw ThermoCore.WireError.invalid};previous=[]}
  let updated=try WidgetHostPicker.updated(previous,hosts:hosts),data=try JSONEncoder().encode(updated)
  if updated != previous || !FileManager.default.fileExists(atPath:persistent.path){try PrivateFiles.write(data,to:persistent)}
  UserDefaults.standard.set(true,forKey:"widgetHostChoicesInitialized")
  try PrivateFiles.write(data,to:projection)
 }catch{os_log("Thermo: widget host-label registry unavailable; unreadable persistent registry was not overwritten",type:.error)}}
 func accept(_ s:SharedSnapshot,sourceAge:Double=0){queue.async{[self] in
  let now=ContinuousTime.now
  guard s.spanNS>=5_000_000_000 else{return}
  guard now-(last[s.host.id] ?? -.infinity)>=25 else{return}
  var w=WidgetSample();w.host=s.host;w.updatedAt=Date(timeIntervalSince1970:s.sampleUnix);w.coreLoads=s.cores.map{c in c.rolling.map{$0*c.sampleCoverage}};let values=w.coreLoads.compactMap{$0};w.cpu=values.count==s.host.cores ? values.reduce(0,+)/Double(values.count):nil;w.gpu=s.gpuRolling;w.temperature=s.temperatureRolling;w.cpuHistory=s.history.map(\.cpu);w.gpuHistory=s.history.map(\.gpu);w.temperatureHistory=s.history.map(\.temperature);w.power=s.power;w.topProcesses30=s.topProcesses30;w.memory=s.memory
  // Use receiver-observed age rather than trusting the remote wall clock.
  w.updatedAt=Date().addingTimeInterval(-sourceAge)
  do{try w.validate();try FileManager.default.createDirectory(at:WidgetFiles.directory,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700]);let firstSnapshot = !FileManager.default.fileExists(atPath:WidgetFiles.directory.appendingPathComponent(s.host.id+".json").path);let data=try JSONEncoder().encode(w);guard data.count<=65536 else{return};try PrivateFiles.write(data,to:WidgetFiles.directory.appendingPathComponent(s.host.id+".json"));last[s.host.id]=now
   let powerReady=w.power?.values != nil,topReady=(w.topProcesses30?.coveredNS ?? 0)>=30_000_000_000
   if !powerReady{readyPower.remove(s.host.id)};if !topReady{readyTop.remove(s.host.id)}
   let gainedPower=powerReady && readyPower.insert(s.host.id).inserted,gainedTop=topReady && readyTop.insert(s.host.id).inserted
   if firstSnapshot{requestReload()}else{if gainedPower{reloadOnGain("ThermoPower",now:now)};if gainedTop{reloadOnGain("ThermoTopProcesses",now:now)}}

  }catch{}
 }}
}

import Foundation
import CoreGraphics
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
 /// Asks macOS to redraw the widgets after a snapshot changed, at most once per `widgetRefreshSeconds`
 /// (default 25 s, 0 = never). Without it a widget is redrawn only every 30 minutes.
 private var refresh=WidgetRefresh()
 @discardableResult private func refreshIfDue(now:Double)->Bool{
  refresh.interval=WidgetRefresh.interval(setting:UserDefaults.standard.object(forKey:"widgetRefreshSeconds"))
  guard refresh.due(now:now,displayOn:CGDisplayIsAsleep(CGMainDisplayID())==0) else{return false}
  // The pending full reload, if any, would redraw the same snapshot a moment later.
  pendingReload?.cancel();pendingReload=nil;lastFullReload=now;Self.reload();return true
 }
 /// The display woke: send what was held back while it slept, without waiting for the next snapshot.
 /// A second later, because the display can still report asleep when the notification arrives.
 func displayWoke(){queue.asyncAfter(deadline:.now()+1){[self] in refreshIfDue(now:ContinuousTime.now)}}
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
  let w=WidgetSnapshot(shared:s,sourceAge:sourceAge)
  do{try w.validate();try FileManager.default.createDirectory(at:WidgetFiles.directory,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700]);let firstSnapshot = !FileManager.default.fileExists(atPath:WidgetFiles.directory.appendingPathComponent(s.host.id+".json").path);let data=try w.cacheData();try PrivateFiles.write(data,to:WidgetFiles.directory.appendingPathComponent(s.host.id+".json"));last[s.host.id]=now
   let powerReady=w.power?.values != nil,topReady=(w.topProcesses30?.coveredNS ?? 0)>=30_000_000_000
   if !powerReady{readyPower.remove(s.host.id)};if !topReady{readyTop.remove(s.host.id)}
   let gainedPower=powerReady && readyPower.insert(s.host.id).inserted,gainedTop=topReady && readyTop.insert(s.host.id).inserted
   refresh.wrote()
   // The paced redraw covers every kind; the one-off reloads are for when it did not go out.
   if !refreshIfDue(now:now){if firstSnapshot{requestReload()}else{if gainedPower{reloadOnGain("ThermoPower",now:now)};if gainedTop{reloadOnGain("ThermoTopProcesses",now:now)}}}
  }catch{}
 }}
}

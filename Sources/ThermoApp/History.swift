import Foundation
import Darwin
import ThermoCore
import DiskArbitration

// Disk Arbitration supplies identity/media size, APFS supplies shared-container allocation.
// Slow metadata runs only on HistoryEngine.diskQueue, never the 4 Hz collector queue.
enum DiskSampler {
 static func read()->[DiskSpace]{
  var pointer:UnsafeMutablePointer<statfs>?
  let count=getmntinfo(&pointer,MNT_NOWAIT);guard count>0,let pointer else{return []}
  let session=DASessionCreate(kCFAllocatorDefault)
  var descriptions:[String:[String:Any]]=[:]
  func description(_ device:String)->[String:Any]{
   let bsd=device.hasPrefix("/dev/") ? String(device.dropFirst(5)):device
   if let cached=descriptions[bsd]{return cached}
   guard let session,let disk=DADiskCreateFromBSDName(kCFAllocatorDefault,session,bsd),let info=DADiskCopyDescription(disk) as? [String:Any] else{return [:]}
   descriptions[bsd]=info;return info
  }
  func whole(_ device:String)->String{device.replacingOccurrences(of:"^(/dev/)?(disk[0-9]+).*$",with:"$2",options:.regularExpression)}
  struct Container {var device:String,physical:String,total:UInt64,free:UInt64,data:UInt64}
  var containers:[String:Container]=[:]
  let apfs=BoundedProcess.run("/usr/sbin/diskutil",["apfs","list","-plist"],timeout:4,maxOutput:2<<20)
  if apfs.ok,!apfs.truncated,let plist=try? PropertyListSerialization.propertyList(from:Data(apfs.output.utf8),options:[],format:nil) as? [String:Any]{
   for c in plist["Containers"] as? [[String:Any]] ?? [] {
    guard let device=c["ContainerReference"] as? String,let stores=c["PhysicalStores"] as? [[String:Any]],stores.count==1,
          let store=stores.first?["DeviceIdentifier"] as? String else{continue}
    var data:UInt64=0
    for v in c["Volumes"] as? [[String:Any]] ?? [] {
     let roles=v["Roles"] as? [String] ?? []
     if roles.isEmpty || roles.contains("Data"){data+=(v["CapacityInUse"] as? NSNumber)?.uint64Value ?? 0}
    }
    containers[device]=Container(device:device,physical:whole(store),total:(c["CapacityCeiling"] as? NSNumber)?.uint64Value ?? 0,
      free:(c["CapacityFree"] as? NSNumber)?.uint64Value ?? 0,data:data)
   }
  }
  func physical(_ device:String)->String{let key=whole(device);return containers[key]?.physical ?? key}
  func image(_ device:String)->Bool{
   [description(device),description(physical(device))].contains{info in
    [kDADiskDescriptionDeviceModelKey,kDADiskDescriptionDeviceProtocolKey].contains{key in
     let value=(info[key as String] as? String ?? "").lowercased().replacingOccurrences(of:" ",with:"")
     return value.contains("diskimage") || value.contains("simulator")
    }
   }
  }
  var mounts:[MountInfo]=[]
  for i in 0..<Int(count){
   var s=pointer[i]
   func text<T>(_ value:inout T)->String{withUnsafePointer(to:&value){$0.withMemoryRebound(to:CChar.self,capacity:MemoryLayout<T>.size){String(cString:$0)}}}
   let size=UInt64(s.f_bsize),device=text(&s.f_mntfromname)
   guard device.hasPrefix("/dev/disk") else{continue}
   mounts.append(MountInfo(mount:text(&s.f_mntonname),device:device,fs:text(&s.f_fstypename),total:UInt64(s.f_blocks)*size,free:UInt64(s.f_bavail)*size,local:(s.f_flags & UInt32(MNT_LOCAL)) != 0,
    readOnly:(s.f_flags & UInt32(MNT_RDONLY)) != 0,browsable:(s.f_flags & UInt32(MNT_DONTBROWSE))==0,image:device.hasPrefix("/dev/disk") ? image(device):false))
  }
  let groups=DiskGrouping.group(mounts)
  var devices:[String:[MountInfo]]=[:]
  for group in groups{devices[physical(group.primary.device),default:[]].append(group.primary)}
  return devices.keys.sorted().prefix(32).compactMap{device in
   let visible=devices[device]!,primary=visible.first{$0.mount=="/"} ?? visible[0]
   let media=description(device),mediaSize=(media[kDADiskDescriptionMediaSizeKey as String] as? NSNumber)?.uint64Value
   let physicalContainers=containers.values.filter{$0.physical==device}
   var total:UInt64=0,free:UInt64=0,data:UInt64=0
   for c in physicalContainers{total+=c.total;free+=min(c.free,c.total);data+=min(c.data,c.total-min(c.free,c.total))}
   for m in visible where m.fs != "apfs" || containers[whole(m.device)]==nil{total+=m.total;free+=min(m.free,m.total);data+=m.total-min(m.free,m.total)}
   // Include partition table, recovery and other unmounted system space in System and other.
   total=max(total,mediaSize ?? 0);guard total>0 else{return nil};free=min(free,total);data=min(data,total-free)
   let model=(media[kDADiskDescriptionDeviceModelKey as String] as? String)?.trimmingCharacters(in:.whitespaces)
   let volume=(try? URL(fileURLWithPath:primary.mount).resourceValues(forKeys:[.volumeLocalizedNameKey]))?.volumeLocalizedName
   var row=DiskSpace(name:String((model?.isEmpty==false ? model!:(volume ?? device)).prefix(128)),mount:primary.mount,fs:primary.fs,total:total,free:free)
   let knownPhysical=primary.fs != "apfs" || !physicalContainers.isEmpty
   row.physicalDevice=knownPhysical ? device:nil
   if knownPhysical{row.dataUsed=data;row.systemUsed=row.used-data}
   // diskutil's optional NVMe SMART temperature is Kelvin. Unknown/proprietary keys stay nil.
   let smart=BoundedProcess.run("/usr/sbin/diskutil",["info","-plist",device],timeout:3,maxOutput:256<<10)
   if smart.ok,!smart.truncated,let info=try? PropertyListSerialization.propertyList(from:Data(smart.output.utf8),options:[],format:nil) as? [String:Any]{
    if let values=info["SMARTDeviceSpecificKeysMayVaryNotGuaranteed"] as? [String:Any],let kelvin=(values["TEMPERATURE"] as? NSNumber)?.doubleValue,(243.15...423.15).contains(kelvin){row.temperature=kelvin-273.15}
    if knownPhysical,(info["WholeDisk"] as? Bool)==true,let unpartitioned=(info["FreeSpace"] as? NSNumber)?.uint64Value,unpartitioned>0{
     row.free=min(row.total,row.free+min(unpartitioned,row.total-row.free));row.used=row.total-row.free
     row.dataUsed=min(data,row.used);row.systemUsed=row.used-row.dataUsed!
    }
   }
   return row
  }
 }
}

// Minute rows as JSON lines, one file per UTC day, kept for 8 days (Home Hub keeps the long history).
final class MinuteStore {
 static let keepDays=8
 static var directory:URL{PrivateFiles.root.deletingLastPathComponent().appendingPathComponent("History",isDirectory:true)}
 private let queue=DispatchQueue(label:"cz.thermo.history-store",qos:.utility)
 private static let day:DateFormatter={let f=DateFormatter();f.locale=Locale(identifier:"en_US_POSIX");f.timeZone=TimeZone(identifier:"UTC");f.dateFormat="yyyy-MM-dd";return f}()
 private var lastPrune=""
 private static func file(for t:Double)->URL{directory.appendingPathComponent("minutes-"+day.string(from:Date(timeIntervalSince1970:t))+".jsonl")}
 func append(_ row:MinuteRow){queue.async{[self] in
  do{
   try FileManager.default.createDirectory(at:Self.directory,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700])
   var line=try JSONEncoder().encode(row);line.append(10)
   let url=Self.file(for:row.t),fd=open(url.path,O_WRONLY|O_CREAT|O_APPEND|O_NOFOLLOW|O_CLOEXEC,0o600);guard fd>=0 else{return};defer{close(fd)}
   _ = line.withUnsafeBytes{write(fd,$0.baseAddress,$0.count)};fsync(fd)
   let today=Self.day.string(from:Date(timeIntervalSince1970:row.t));if today != lastPrune{lastPrune=today;prune(now:row.t)}
  }catch{}
 }}
 private func prune(now:Double){
  let cutoff="minutes-"+Self.day.string(from:Date(timeIntervalSince1970:now-Double(Self.keepDays)*86400))+".jsonl"
  let files=(try? FileManager.default.contentsOfDirectory(atPath:Self.directory.path)) ?? []
  for name in files where name.hasPrefix("minutes-") && name.hasSuffix(".jsonl") && name<cutoff{try? FileManager.default.removeItem(at:Self.directory.appendingPathComponent(name))}
 }
 // Rows strictly after `after` (oldest first), at most `limit`. A torn last line is skipped.
 func rows(after:Double?,limit:Int,completion:@escaping([MinuteRow],Bool)->Void){queue.async{
  let files=((try? FileManager.default.contentsOfDirectory(atPath:Self.directory.path)) ?? []).filter{$0.hasPrefix("minutes-") && $0.hasSuffix(".jsonl")}.sorted()
  let firstDay=after.map{"minutes-"+Self.day.string(from:Date(timeIntervalSince1970:$0))+".jsonl"}
  var result:[MinuteRow]=[],more=false
  for name in files where firstDay.map({name>=$0}) ?? true{
   guard let data=try? Data(contentsOf:Self.directory.appendingPathComponent(name),options:.mappedIfSafe),data.count<=16_000_000 else{continue}
   if MinuteLines.collect(from:data,after:after,limit:limit,into:&result){more=true;break}
  }
  completion(result,more)
 }}
}

// Lives on the telemetry queue. Fed with every 250 ms sample.
final class HistoryEngine {
 private var seconds=SecondAggregator(),ring=ReadingRing(capacity:300),minutes=MinuteAggregator()
 private var trendRing=TrendRing()
 var trends:[TrendPoint]{trendRing.points}
 func resetTrends(){seconds=SecondAggregator();trendRing=TrendRing()}
 var savedTrend:SavedTrend{trendRing.saved}
 /// Restores only the chart ring. The readings ring and the minute files are not touched.
 func restoreTrends(_ saved:SavedTrend,now:Double){trendRing.restore(saved,now:now)}
 private var disks:[DiskSpace]=[],disksAt:Double?
 let store=MinuteStore()
 private let queue:DispatchQueue
 private let diskQueue=DispatchQueue(label:"cz.thermo.disks",qos:.utility)
 private var diskTimer:DispatchSourceTimer?
 init(queue:DispatchQueue){
  self.queue=queue
  let t=DispatchSource.makeTimerSource(queue:diskQueue);t.schedule(deadline:.now()+1,repeating:15,leeway:.seconds(1))
  t.setEventHandler{[weak self] in let value=DiskSampler.read(),at=Date().timeIntervalSince1970;self?.queue.async{[weak self] in self?.disks=value;self?.disksAt=at}}
  diskTimer=t;t.resume()
 }
 deinit{diskTimer?.cancel()}
 func ingest(_ sample:Sample){
  guard let reading=seconds.add(sample) else{return}
  let stored=ring.append(reading);trendRing.add(stored)
  if var row=minutes.add(stored){row.disks=disks.isEmpty ? nil:disks;store.append(row)}
 }
 func samples(after:ReadingCursor?,session:String,limit:Int)->SamplesReply{
  let sameSession=after.map{$0.session==session} ?? true
  let (list,gap)=ring.since(sameSession ? after?.seq:nil,max:limit)
  return SamplesReply(session:session,observedAt:Date().timeIntervalSince1970,oldestSeq:ring.items.first?.seq,newestSeq:ring.items.last?.seq,gap:gap || !sameSession,readings:list)
 }
 func diskReply()->DisksReply{DisksReply(observedAt:Date().timeIntervalSince1970,measuredAt:disksAt,disks:disks)}
}

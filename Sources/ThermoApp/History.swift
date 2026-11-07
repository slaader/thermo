import Foundation
import Darwin
import ThermoCore
import DiskArbitration

// Disk space for every local container, read with getmntinfo/statfs (no sensors, no privileges).
enum DiskSampler {
 static func read()->[DiskSpace]{
  var pointer:UnsafeMutablePointer<statfs>?
  let count=getmntinfo(&pointer,MNT_NOWAIT);guard count>0,let pointer else{return []}
  var mounts:[MountInfo]=[]
  let session=DASessionCreate(kCFAllocatorDefault)
  // Disk images (installers, mounted .dmg) report the "Disk Image" device model or protocol.
  func image(_ device:String)->Bool{
   guard let session,device.hasPrefix("/dev/disk"),let disk=DADiskCreateFromBSDName(kCFAllocatorDefault,session,String(device.dropFirst(5))),let info=DADiskCopyDescription(disk) as? [String:Any] else{return false}
   return [kDADiskDescriptionDeviceModelKey,kDADiskDescriptionDeviceProtocolKey].contains{(info[$0 as String] as? String)?.trimmingCharacters(in:.whitespaces)=="Disk Image"}
  }
  for i in 0..<Int(count){
   var s=pointer[i]
   func text<T>(_ value:inout T)->String{withUnsafePointer(to:&value){$0.withMemoryRebound(to:CChar.self,capacity:MemoryLayout<T>.size){String(cString:$0)}}}
   let size=UInt64(s.f_bsize)
   mounts.append(MountInfo(mount:text(&s.f_mntonname),device:text(&s.f_mntfromname),fs:text(&s.f_fstypename),total:UInt64(s.f_blocks)*size,free:UInt64(s.f_bavail)*size,local:(s.f_flags & UInt32(MNT_LOCAL)) != 0,
    readOnly:(s.f_flags & UInt32(MNT_RDONLY)) != 0,browsable:(s.f_flags & UInt32(MNT_DONTBROWSE))==0,image:false))
   if let last=mounts.last,last.local,last.fs != "devfs"{mounts[mounts.count-1].image=image(last.device)}
  }
  return DiskGrouping.group(mounts).prefix(32).map{group in
   let url=URL(fileURLWithPath:group.primary.mount)
   let name=(try? url.resourceValues(forKeys:[.volumeLocalizedNameKey]))?.volumeLocalizedName ?? group.primary.mount
   return DiskSpace(name:String(name.prefix(128)),mount:group.primary.mount,fs:group.primary.fs,total:group.primary.total,free:group.primary.free)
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
  let decoder=JSONDecoder()
  outer: for name in files where firstDay.map({name>=$0}) ?? true{
   guard let data=try? Data(contentsOf:Self.directory.appendingPathComponent(name)),data.count<=16_000_000 else{continue}
   for line in data.split(separator:10){
    guard let row=try? decoder.decode(MinuteRow.self,from:line),(try? row.validate()) != nil else{continue}
    if let after,row.t<=after{continue}
    if result.count==limit{more=true;break outer}
    result.append(row)
   }
  }
  completion(result,more)
 }}
}

// Lives on the telemetry queue. Fed with every 250 ms sample.
final class HistoryEngine {
 private var seconds=SecondAggregator(),ring=ReadingRing(capacity:300),minutes=MinuteAggregator()
 private var disks:[DiskSpace]=[],disksAt:Double?
 let store=MinuteStore()
 private let queue:DispatchQueue
 private let diskQueue=DispatchQueue(label:"cz.thermo.disks",qos:.utility)
 private var diskTimer:DispatchSourceTimer?
 init(queue:DispatchQueue){
  self.queue=queue
  let t=DispatchSource.makeTimerSource(queue:diskQueue);t.schedule(deadline:.now()+1,repeating:60,leeway:.seconds(2))
  t.setEventHandler{[weak self] in let value=DiskSampler.read(),at=Date().timeIntervalSince1970;self?.queue.async{[weak self] in self?.disks=value;self?.disksAt=at}}
  diskTimer=t;t.resume()
 }
 deinit{diskTimer?.cancel()}
 func ingest(_ sample:Sample){
  guard let reading=seconds.add(sample) else{return}
  let stored=ring.append(reading)
  if var row=minutes.add(stored){row.disks=disks.isEmpty ? nil:disks;store.append(row)}
 }
 func samples(after:ReadingCursor?,session:String,limit:Int)->SamplesReply{
  let sameSession=after.map{$0.session==session} ?? true
  let (list,gap)=ring.since(sameSession ? after?.seq:nil,max:limit)
  return SamplesReply(session:session,observedAt:Date().timeIntervalSince1970,oldestSeq:ring.items.first?.seq,newestSeq:ring.items.last?.seq,gap:gap || !sameSession,readings:list)
 }
 func diskReply()->DisksReply{DisksReply(observedAt:Date().timeIntervalSince1970,measuredAt:disksAt,disks:disks)}
}

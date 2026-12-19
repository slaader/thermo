import Foundation
import Darwin

public enum WireError:Error {case invalid,oversized,version,replay}
/// Name of a measurement source on the wire (power `source`, `gpuLimitSource`): 1–32 ASCII letters, digits
/// or `+ . _ -`. A Mac sends powermetrics / sysctl / metalRecommended / default75Percent; since 0.15 a Mac
/// also accepts the names a Windows or Linux host sends (for example rapl+adl, wddm) instead of rejecting them.
public enum SourceLabel {
 public static func valid(_ s:String)->Bool{(1...32).contains(s.utf8.count) && s.unicodeScalars.allSatisfy{$0.isASCII && (CharacterSet.alphanumerics.contains($0) || "+._-".unicodeScalars.contains($0))}}
}
public enum ContinuousTime {
 private static let ratio:Double={var i=mach_timebase_info_data_t();mach_timebase_info(&i);return Double(i.numer)/Double(i.denom)/1e9}()
 public static var now:Double{Double(mach_continuous_time())*ratio}
}
public struct HostInfo:Codable,Sendable {
 public var id="",name="",model="",os=""
 public var cores=0
 public var gpuCores:Int?
 public var groups:[CoreGroupInfo]=[]
 public var traceCapability="noSource"
 public var gpuCoreCapability="noSource"
 public var gpuCoreReason="Tento ověřený zdroj neposkytuje vytížení jednotlivých GPU jader."
 public init(){}
}
public struct CoreGroupInfo:Codable,Sendable {
 public var name:String
 public var ids:[Int]
 public init(name:String,ids:[Int]){self.name=name;self.ids=ids}
}
public struct OwnerIdentity:Codable,Hashable,Sendable {
 public var pid:Int
 public var birth:UInt64
 public var kind:String
 public init(pid:Int,birth:UInt64,kind:String){self.pid=pid;self.birth=birth;self.kind=kind}
}
public struct OwnerInfo:Codable,Sendable {
 public var identity:OwnerIdentity
 public var name:String
 public init(identity:OwnerIdentity,name:String){self.identity=identity;self.name=String(name.prefix(64)).unicodeScalars.filter{!CharacterSet.controlCharacters.contains($0)}.map(String.init).joined()}
}
public struct OwnerSlice:Codable,Sendable {
 public var owner:Int
 public var ns:UInt64
 public init(owner:Int,ns:UInt64){self.owner=owner;self.ns=ns}
}
public struct CoreReading:Codable,Sendable {
 public var id:Int
 public var live:Double?
 public var rolling:Double?
 public var sampleCoverage:Double
 public var shares:[OwnerSlice]
 public init(id:Int,live:Double?,rolling:Double?,sampleCoverage:Double,shares:[OwnerSlice]){self.id=id;self.live=live;self.rolling=rolling;self.sampleCoverage=sampleCoverage;self.shares=shares}
}
public struct ProcessReading:Codable,Sendable {
 public var owner:Int
 public var live:Double
 public var rolling:Double
 public var gpuPercent:Double?
 /// Optional since 0.9: physical memory footprint in bytes. 0.9 sources send it only for processes a
 /// client selected; since 0.10 for every row. Always only when the source may read it (same user).
 public var memoryBytes:UInt64?
 public init(owner:Int,live:Double,rolling:Double,gpuPercent:Double?=nil,memoryBytes:UInt64?=nil){self.owner=owner;self.live=live;self.rolling=rolling;self.gpuPercent=gpuPercent;self.memoryBytes=memoryBytes}
}
public struct HistoryReading:Codable,Sendable {
 public var id:UInt64
 public var cpu:Double?
 public var gpu:Double?
 public var temperature:Double?
 public init(id:UInt64,cpu:Double?,gpu:Double?,temperature:Double?){self.id=id;self.cpu=cpu;self.gpu=gpu;self.temperature=temperature}
}
// Physical memory at capture time, distinct from CPU/GPU utilization.
public struct MemoryReading:Codable,Sendable {
 public let usedBytes:UInt64
 public let totalBytes:UInt64
 public init(usedBytes:UInt64,totalBytes:UInt64){self.usedBytes=usedBytes;self.totalBytes=totalBytes}
 public var percent:Double{totalBytes>0 ? Double(usedBytes)/Double(totalBytes)*100:0}
 public func validate()throws{guard totalBytes>0,totalBytes<=1<<50,usedBytes<=totalBytes else{throw WireError.invalid}}
}
public struct SharedSnapshot:Codable,Sendable {
 public var major=1,minor=4
 public var host=HostInfo()
 public var session=""
 public var sequence:UInt64=0
 public var sampleContinuous=0.0
 public var sampleUnix=0.0
 public var windowSeconds=5
 public var spanNS:UInt64=0
 public var traceCoveredNS:UInt64=0
 public var traceEndContinuous:Double?
 public var attributionIncluded=false
 public var traceAvailable=false
 public var owners:[OwnerInfo]=[]
 public var cores:[CoreReading]=[]
 public var processes:[ProcessReading]=[]
 public var selections:[OwnerIdentity]=[]
 public var processLimit=64
 public var gpu:Double?
 public var gpuRolling:Double?
 public var cpuTemperature:Double?
 public var gpuTemperature:Double?
 public var temperatureRolling:Double?
 public var sensorCoverage=0.0
 public var sensorAge:Double?
 public var history:[HistoryReading]=[]
 public var power:PowerSnapshot?
 public var topProcesses30:ProcessWindow?
 public var sustainedProcesses:SustainedProcesses?
 public var memory:MemoryReading?
 // Optional 0.8 data; legacy fields and their semantics are unchanged.
 public var memoryBreakdown:MemoryBreakdown?
 public var trends:[TrendPoint]?
 public var gpuConsumers:[GPUProcessReading]?
 public var gpuAttributedPercent:Double?
 public var gpuWindowSeconds:Int?
 public var gpuWindows:[GPUWindowReading]?
 public var disks:[DiskSpace]?
 public var thermal=0
 /// Optional since 0.9: the source's collector rate (4, 2 or 1 Hz). Older sources omit it (4 Hz).
 public var sampleHz:Int?
 public init(){}
 public static func finite(_ x:Double,min low:Double=0,max high:Double=100)->Double?{x.isFinite && x>=low && x<=high ? x:nil}
 public func validate(expectedHost:String?=nil)throws {
  guard major==1 else{throw WireError.version}
  guard UUID(uuidString:host.id) != nil,UUID(uuidString:session) != nil,expectedHost==nil || expectedHost==host.id,
        (1...64).contains(host.cores),host.name.utf8.count<=256,host.model.utf8.count<=256,host.os.utf8.count<=256,
        host.groups.count<=8,host.groups.flatMap(\.ids).count==host.cores,
        Set(host.groups.flatMap(\.ids))==Set(0..<host.cores),
        host.groups.allSatisfy({$0.name.utf8.count<=128}),
        host.gpuCores.map({(1...1024).contains($0)}) ?? true,
        [1,5,10,30].contains(windowSeconds),spanNS<=UInt64(windowSeconds)*1_000_000_000,traceCoveredNS<=spanNS,
        traceEndContinuous.map({$0.isFinite && $0>=0 && $0<=sampleContinuous+0.25}) ?? true,sampleContinuous.isFinite,sampleContinuous>=0,sampleUnix.isFinite,sampleUnix>0,
        cores.count==host.cores,owners.count<=1024,processes.count<=128,selections.count<=8,history.count<=30,
        sensorCoverage.isFinite,(0...1).contains(sensorCoverage),sensorAge.map({$0.isFinite && $0>=0 && $0<=86400}) ?? true
  else{throw WireError.invalid}
  func valid(_ x:Double?,_ range:ClosedRange<Double>)->Bool{x.map{$0.isFinite && range.contains($0)} ?? true}
  guard valid(gpu,0...100),valid(gpuRolling,0...100),valid(cpuTemperature,(-30)...150),valid(gpuTemperature,(-30)...150),valid(temperatureRolling,(-30)...150) else{throw WireError.invalid}
  try sustainedProcesses?.validate(cores:host.cores)
  try power?.validate();try topProcesses30?.validate(cores:host.cores);try memory?.validate();try memoryBreakdown?.validate()
  guard (trends?.count ?? 0)<=60,(gpuConsumers?.count ?? 0)<=256,(disks?.count ?? 0)<=32,
        (gpuWindows?.count ?? 0)<=4,Set(gpuWindows?.map(\.seconds) ?? []).count==(gpuWindows?.count ?? 0),
        Set(gpuConsumers?.map(\.owner) ?? []).count==(gpuConsumers?.count ?? 0),
        valid(gpuAttributedPercent,0...1_000_000),gpuWindowSeconds.map({[1,5,10,30].contains($0)}) ?? true,
        sampleHz.map(SampleRate.allowed.contains) ?? true,processes.allSatisfy({$0.memoryBytes.map{$0<=1<<50} ?? true}) else{throw WireError.invalid}
  try gpuWindows?.forEach{try $0.validate()};try trends?.forEach{try $0.validate()};try gpuConsumers?.forEach{try $0.validate()};try disks?.forEach{try $0.validate()}
  let kinds:Set<String>=["application","idle","system","interrupt","unattributed","other"]
  guard Set(owners.map(\.identity)).count==owners.count,
        owners.allSatisfy({$0.name.utf8.count<=256 && !$0.name.unicodeScalars.contains(where:CharacterSet.controlCharacters.contains) && kinds.contains($0.identity.kind) && (-8...Int(Int32.max)).contains($0.identity.pid)}),
        selections.allSatisfy({$0.kind=="application" && (0...Int(Int32.max)).contains($0.pid)}) else{throw WireError.invalid}
  for (index,core) in cores.enumerated() {
   guard core.id==index,valid(core.live,0...100),valid(core.rolling,0...100),core.sampleCoverage.isFinite,(0...1).contains(core.sampleCoverage),core.shares.count<=256 else{throw WireError.invalid}
   var sum:UInt64=0
   for row in core.shares{guard owners.indices.contains(row.owner),row.ns<=spanNS,sum<=spanNS-row.ns else{throw WireError.invalid};sum += row.ns}
   if attributionIncluded && traceAvailable{guard sum==spanNS else{throw WireError.invalid}}
  }
  guard processes.allSatisfy({owners.indices.contains($0.owner) && valid($0.gpuPercent,0...1_000_000) && $0.live.isFinite && $0.rolling.isFinite && (0...Double(host.cores)).contains($0.live) && (0...Double(host.cores)).contains($0.rolling)}),
        history.allSatisfy({valid($0.cpu,0...100) && valid($0.gpu,0...100) && valid($0.temperature,(-30)...150)}) else{throw WireError.invalid}
 }
}
public struct CoreHistoryBin:Codable,Sendable {
 public var id:UInt64
 public var load:Double?
 public var coveredNS:UInt64
 public var owners:[OwnerInfo]
 public var shares:[OwnerSlice]
 public init(id:UInt64,load:Double?,coveredNS:UInt64,owners:[OwnerInfo],shares:[OwnerSlice]){self.id=id;self.load=load;self.coveredNS=coveredNS;self.owners=owners;self.shares=shares}
}
public struct CoreHistory:Codable,Sendable {
 public var core:Int
 public var bins:[CoreHistoryBin]
 public init(core:Int,bins:[CoreHistoryBin]){self.core=core;self.bins=bins}
 public func validate(coreCount:Int)throws {
  guard (0..<coreCount).contains(core),bins.count<=30 else{throw WireError.invalid}
  for bin in bins {
   guard bin.coveredNS<=10_000_000_000,bin.owners.count<=64,bin.shares.count<=64,bin.load.map({$0.isFinite && (0...100).contains($0)}) ?? true else{throw WireError.invalid}
   var sum:UInt64=0
   for s in bin.shares{guard bin.owners.indices.contains(s.owner),s.ns<=10_000_000_000,sum<=10_000_000_000-s.ns else{throw WireError.invalid};sum += s.ns}
   guard sum==0 || sum==10_000_000_000 else{throw WireError.invalid}
  }
 }
}
public struct Subscription:Codable,Sendable {
 public var major=1,minor=0
 public var type="hello"
 public var token:String?
 public var selection:OwnerIdentity?
 public var cadenceMS=250
 public var windowSeconds=5
 public var core:Int?
 public var nonce:String?
 // Only in "login": account credentials and a short consumer label, never retained by the server.
 public var username:String?
 public var password:String?
 public var label:String?
 // "samples": readings after this cursor. "minutes": rows after this Unix time. Both: page size.
 public var after:ReadingCursor?
 public var afterMinute:Double?
 public var max:Int?
 // Only in "signal" (since 0.17): which process to quit; see SignalRequest.
 public var signal:SignalRequest?
 public init(){}
 public func validate()throws{
  guard major==1 else{throw WireError.version}
  let login=type=="login"
  guard login ? (token==nil && username != nil && password != nil && label != nil):(username==nil && password==nil && label==nil) else{throw WireError.invalid}
  guard username.map({$0.utf8.count<=32}) ?? true,password.map({$0.utf8.count<=256}) ?? true,label.map(AccountRules.validLabel) ?? true else{throw WireError.invalid}
  guard after.map({UUID(uuidString:$0.session) != nil}) ?? true,afterMinute.map({$0.isFinite && $0>=0}) ?? true,max.map({(1...720).contains($0)}) ?? true else{throw WireError.invalid}
  // cadenceMS 0 = pull-only: no pushed snapshots (Home Hub).
  // "update" (since 0.14): run your own update now; see UpdateReply.
  // "signal" (since 0.17): quit one process of this Mac's user; see SignalRequest.
  if type=="signal"{guard let signal else{throw WireError.invalid};try signal.validate()}else if signal != nil{throw WireError.invalid}
  guard ["hello","login","subscribe","history","ping","bye","revoke","samples","minutes","disks","update","signal"].contains(type),[0,250,30000].contains(cadenceMS),windowSeconds==5,
        token.map({$0.utf8.count<=128}) ?? true,nonce.map({$0.utf8.count<=64}) ?? true,
        core.map({(0..<64).contains($0)}) ?? true,
        selection.map({$0.kind=="application" && (0...Int(Int32.max)).contains($0.pid)}) ?? true else{throw WireError.invalid}
 }
}
public struct ServerMessage:Codable,Sendable {
 public var major=1
 public var type:String
 public var serverContinuous:Double?
 public var nonce:String?
 public var snapshot:SharedSnapshot?
 public var history:CoreHistory?
 // "token" reply to a successful login; the session is then authenticated.
 public var token:String?
 public var hostID:String?
 public var name:String?
 public var samples:SamplesReply?
 public var minutes:MinutesReply?
 public var disks:DisksReply?
 // Optional since 0.7.0 (build 99), sent in "ready": the server's app version (semver) and build.
 public var appVersion:String?
 public var appBuild:Int?
 // Reply to "update" (since 0.14).
 public var update:UpdateReply?
 // Reply to "signal" (since 0.17).
 public var signal:SignalReply?
 public init(type:String,serverContinuous:Double?=nil,nonce:String?=nil,snapshot:SharedSnapshot?=nil,history:CoreHistory?=nil,token:String?=nil,hostID:String?=nil,name:String?=nil,samples:SamplesReply?=nil,minutes:MinutesReply?=nil,disks:DisksReply?=nil){self.type=type;self.serverContinuous=serverContinuous;self.nonce=nonce;self.snapshot=snapshot;self.history=history;self.token=token;self.hostID=hostID;self.name=name;self.samples=samples;self.minutes=minutes;self.disks=disks}
}
public struct PeerInvite:Codable,Sendable {
 public var major=1
 public var hostID="",name="",hostname="",pin="",token=""
 public var port=49286
 public init(){}
 public func validate()throws{
  let hostOK = !hostname.isEmpty && hostname.utf8.count<=253 && hostname.unicodeScalars.allSatisfy{CharacterSet(charactersIn:"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.:-").contains($0)}
  guard major==1,UUID(uuidString:hostID) != nil,name.utf8.count<=256,hostOK,(1024...65535).contains(port),pin.count==64,pin.unicodeScalars.allSatisfy({CharacterSet(charactersIn:"abcdef0123456789").contains($0)}),
        let t=Data(base64Encoded:token),t.count==32 else{throw WireError.invalid}
 }
}
public struct WidgetSample:Codable,Sendable {
 public var major=1
 public var host=HostInfo()
 public var updatedAt=Date.distantPast
 public var cpu:Double?
 public var gpu:Double?
 public var temperature:Double?
 public var coreLoads:[Double?]=[]
 public var cpuHistory:[Double?]=[],gpuHistory:[Double?]=[],temperatureHistory:[Double?]=[]
 public var power:PowerSnapshot?
 public var topProcesses30:ProcessWindow?
 public var memory:MemoryReading?
 public init(){}
 public func validate()throws{
  try power?.validate();try topProcesses30?.validate(cores:host.cores);try memory?.validate()
  guard major==1,UUID(uuidString:host.id) != nil,(1...64).contains(host.cores),coreLoads.count==host.cores,host.groups.flatMap(\.ids).count==host.cores,Set(host.groups.flatMap(\.ids))==Set(0..<host.cores),host.name.utf8.count<=256,cpuHistory.count<=60,gpuHistory.count<=60,temperatureHistory.count<=60,
        updatedAt.timeIntervalSince1970.isFinite,
        (coreLoads+cpuHistory+gpuHistory+[cpu,gpu]).allSatisfy({$0.map{$0.isFinite && (0...100).contains($0)} ?? true}),
        (temperatureHistory+[temperature]).allSatisfy({$0.map{$0.isFinite && ((-30)...150).contains($0)} ?? true}) else{throw WireError.invalid}
 }
}
public struct WidgetHost:Codable,Sendable {
 public var id:String
 public var name:String
 public init(id:String,name:String){self.id=id;self.name=name}
}
public enum WidgetFiles {
 public static var directory:URL{
  let home=getpwuid(getuid()).map{String(cString:$0.pointee.pw_dir)} ?? NSHomeDirectory()
  return URL(fileURLWithPath:home).appendingPathComponent("Library/Application Support/Thermo/WidgetSnapshots",isDirectory:true)
 }
 public static func localHostID()->String?{guard let d=try? boundedRead(directory.appendingPathComponent("local-host.json")),let id=try? JSONDecoder().decode(String.self,from:d),UUID(uuidString:id) != nil else{return nil};return id}
 public static func preferredHost()->WidgetHost?{let all=hosts();return all.first{$0.id==localHostID()}}
 public static func hostChoices()->[WidgetHostChoice]{guard let data=try? boundedRead(directory.appendingPathComponent("host-choices.json")),let choices=try? JSONDecoder().decode([WidgetHostChoice].self,from:data),(try? WidgetHostPicker.validate(choices)) != nil else{return []};return choices}
 public static func activeHostChoices()->[WidgetHostChoice]{let choices=hostChoices();return hosts().map{host in choices.first{$0.id==host.id} ?? WidgetHostChoice(id:host.id,label:host.id)}}
 public static func resolvedHostID(configured:String?,local:String?,choices:[WidgetHostChoice]?=nil)->String?{WidgetHostPicker.resolve(configured,local:local,choices:choices ?? hostChoices())}
 public static func hosts()->[WidgetHost]{
  guard let d=try? boundedRead(directory.appendingPathComponent("hosts.json")),let a=try? JSONDecoder().decode([WidgetHost].self,from:d),a.count<=16 else{return []}
  return a.filter{UUID(uuidString:$0.id) != nil && $0.name.utf8.count<=256}
 }
 public static func sample(id:String)->WidgetSample?{
  guard UUID(uuidString:id) != nil,let d=try? boundedRead(directory.appendingPathComponent(id+".json")),let s=try? JSONDecoder().decode(WidgetSample.self,from:d),s.host.id==id,(try? s.validate()) != nil else{return nil};return s
 }
 public static func boundedRead(_ url:URL)throws->Data{
  let h=try FileHandle(forReadingFrom:url);defer{try? h.close()}
  let d=try h.read(upToCount:65_537) ?? Data();guard d.count<=65_536 else{throw WireError.oversized};return d
 }
}
public struct ClockReference:Sendable {
 public var localMidpoint:Double
 public var remoteTime:Double
 public init(sent:Double,received:Double,remote:Double){localMidpoint=sent+(received-sent)/2;remoteTime=remote}
 public func age(sampleRemote:Double,now:Double)->Double{max(0,(now-localMidpoint)-(sampleRemote-remoteTime))}
}
public struct SequenceGuard:Sendable {
 private var session=""
 private var sequence:UInt64?
 public init(){}
 @discardableResult public mutating func accept(session:String,sequence:UInt64)throws->Bool{
  guard UUID(uuidString:session) != nil else{throw WireError.invalid}
  let changed=session != self.session
  if !changed,let old=self.sequence,sequence<=old{throw WireError.replay}
  self.session=session;self.sequence=sequence;return changed
 }
}
public struct FrameCodec:Sendable {
 public static let maxFrame=1_048_576
 private var buffer=Data()
 public init(){}
 public static func packet(_ data:Data)throws->Data{
  guard !data.isEmpty,data.count<=maxFrame else{throw WireError.oversized}
  var n=UInt32(data.count).bigEndian
  var out=withUnsafeBytes(of:&n){Data($0)};out.append(data);return out
 }
 public mutating func append(_ data:Data,maxLength:Int=FrameCodec.maxFrame)throws->[Data]{
  guard data.count<=65_536,buffer.count<=maxLength+65_540-data.count else{throw WireError.oversized}
  buffer.append(data);var result:[Data]=[]
  while buffer.count>=4 {
   let n=buffer.prefix(4).reduce(0){($0<<8)|Int($1)}
   guard n>0,n<=maxLength else{throw WireError.oversized}
   guard buffer.count>=n+4 else{break}
   result.append(buffer.subdata(in:4..<(n+4)));buffer=buffer.subdata(in:(n+4)..<buffer.count)
  }
  return result
 }
}

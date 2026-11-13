// Golden fixtures for the Rust port (ports/crates/thermo-wire). Compiled together with
// Sources/ThermoCore/*.swift as module "ThermoCore" by Tools/gen-wire-fixtures.sh; nothing in
// Sources/ is modified.
//
//   thermo-wire-fixtures generate <dir>   write Swift-encoded fixtures, validation cases and probes
//   thermo-wire-fixtures verify <dir>     decode + validate every Rust-written <Type>.<name>.json in <dir>;
//                                         exit 1 if any fails
import Foundation
import CryptoKit

// ShareConfig lives in ThermoApp/Sharing.swift (AppKit, Network); this is a field-for-field copy.
struct ShareConfig:Codable {
 var hostID=UUID().uuidString
 var enabled=false
 var clients:[String:String]=[:]
 var peers:[PeerInvite]=[]
 var tokenSeen:[String:Double]?
 // PrivateFiles.load checks after decoding.
 func validate()throws{
  guard UUID(uuidString:hostID) != nil,clients.count<=32,(tokenSeen?.count ?? 0)<=64,(tokenSeen?.values.allSatisfy{$0.isFinite && $0>=0} ?? true),peers.count<=15,Set(peers.map(\.hostID)).count==peers.count,clients.allSatisfy({$0.key.count==64 && $0.key.allSatisfy{"abcdef0123456789".contains($0)} && $0.value.utf8.count<=256}) else{throw WireError.invalid}
  for p in peers{try p.validate();guard p.hostID != hostID else{throw WireError.invalid}}
 }
}

let hostID="0F8E6C3A-5B1D-4C2E-9A7F-112233445566"
let session="A1B2C3D4-E5F6-4711-8899-AABBCCDDEEFF"
let fixedSalt=Data((0..<16).map{UInt8($0*7+1)})

func host(cores:Int=4)->HostInfo{
 var h=HostInfo();h.id=hostID;h.name="Studio — Šimon’s \"Mac\" / 🔥";h.model="Mac15,14";h.os="macOS 27.2 (Build 27C5)";h.cores=cores;h.gpuCores=40
 let half=cores/2
 h.groups=[CoreGroupInfo(name:"Efficiency",ids:Array(0..<half)),CoreGroupInfo(name:"Performance",ids:Array(half..<cores))]
 h.traceCapability="schedulerEvents";h.gpuCoreCapability="noSource";return h
}
func owners()->[OwnerInfo]{[
 OwnerInfo(identity:OwnerIdentity(pid:4242,birth:1_762_600_000_123_456,kind:"application"),name:"Xcode"),
 OwnerInfo(identity:OwnerIdentity(pid:-1,birth:0,kind:"idle"),name:"Nečinnost"),
 OwnerInfo(identity:OwnerIdentity(pid:0,birth:0,kind:"system"),name:"kernel_task"),
 OwnerInfo(identity:OwnerIdentity(pid:-2,birth:0,kind:"other"),name:"Ostatní aplikace"),
 OwnerInfo(identity:OwnerIdentity(pid:777,birth:1_762_600_111_000_001,kind:"application"),name:"node /usr/bin \"x\""),
]}
func disk(_ name:String,_ total:UInt64,_ free:UInt64,full:Bool)->DiskSpace{
 var d=DiskSpace(name:name,mount:full ? "/":"/Volumes/Data",fs:full ? "apfs":"exfat",total:total,free:free)
 if full{d.physicalDevice="disk0";d.dataUsed=d.used-12_345_678_901;d.systemUsed=12_345_678_901;d.temperature=38.25}
 return d
}
func fullSnapshot()->SharedSnapshot{
 var s=SharedSnapshot();s.host=host();s.session=session;s.sequence=UInt64.max-7;s.sampleContinuous=123456.789012345;s.sampleUnix=1_762_870_000.25
 s.windowSeconds=5;s.spanNS=5_000_000_000;s.traceCoveredNS=4_750_000_000;s.traceEndContinuous=123456.5;s.attributionIncluded=true;s.traceAvailable=true
 s.owners=owners()
 s.cores=[]
 for i in 0..<4 {
  let live:Double?=i==3 ? nil:Double(i)*12.5+0.1
  let rolling:Double?=i==2 ? nil:1e-05*Double(i+1)
  let k=UInt64(i)
  let shares=[OwnerSlice(owner:0,ns:1_000_000_000+k),OwnerSlice(owner:1,ns:3_000_000_000-k),OwnerSlice(owner:2,ns:500_000_000),OwnerSlice(owner:3,ns:500_000_000)]
  s.cores.append(CoreReading(id:i,live:live,rolling:rolling,sampleCoverage:i==0 ? 1:0.75,shares:shares))
 }
 s.processes=[ProcessReading(owner:0,live:1.25,rolling:0.8125,gpuPercent:12.5,memoryBytes:1_234_567_890),ProcessReading(owner:4,live:0,rolling:0.000001)]
 s.selections=[OwnerIdentity(pid:4242,birth:1_762_600_000_123_456,kind:"application")]
 s.processLimit=64;s.gpu=33.333333333333336;s.gpuRolling=30;s.cpuTemperature=61.5;s.gpuTemperature=nil;s.temperatureRolling = -2.5;s.sensorCoverage=1;s.sensorAge=0.31
 s.history=[HistoryReading(id:12345,cpu:10,gpu:nil,temperature:55.5),HistoryReading(id:12346,cpu:nil,gpu:2.5,temperature:nil),HistoryReading(id:12347,cpu:99.99,gpu:100,temperature:150)]
 var p=PowerSnapshot();p.values=PowerValues(cpu:4.25,gpu:0.5,ane:0);p.ageSeconds=0.7;p.coveredSeconds=5
 p.history=[PowerBin(id:12345,values:PowerValues(cpu:3,gpu:1,ane:0.125),coveredSeconds:10),PowerBin(id:12346,values:nil,coveredSeconds:0)];s.power=p
 var w=ProcessWindow();w.spanNS=30_000_000_000;w.coveredNS=29_000_000_000;w.unattributedNS=1_000_000_000;w.ageSeconds=0.5
 w.rows=[WidgetProcess(owner:owners()[0],cpuNS:20_000_000_000,color:3),WidgetProcess(owner:owners()[4],cpuNS:1_500_000_000,color:7)];s.topProcesses30=w
 s.memory=MemoryReading(usedBytes:41_000_000_000,totalBytes:68_719_476_736)
 s.memoryBreakdown=MemoryBreakdown(total:68_719_476_736,used:41_000_000_000,gpuHeld:8_000_000_000,gpuActive:2_000_000_000,gpuLimit:51_539_607_552,gpuLimitSource:"sysctl",swapUsed:0,pressure:1,compressed:1_000_000,wired:3_000_000_000,cached:9_000_000_000,free:1_000_000_000)
 var t=TrendPoint(t:1_762_869_990,seconds:10);t.cpu=12.5;t.cpuPeak=40;t.gpu=nil;t.gpuPeak=nil;t.memoryUsed=41_000_000_000;t.gpuHeld=8_000_000_000;t.gpuActive=nil
 s.trends=[t,TrendPoint(t:1_762_870_000,seconds:1)]
 let consumer=GPUProcessReading(owner:owners()[0].identity,name:"Xcode",percent:12.5)
 s.gpuConsumers=[consumer];s.gpuAttributedPercent=12.5;s.gpuWindowSeconds=5
 s.gpuWindows=[GPUWindowReading(seconds:5,consumers:[consumer],attributedPercent:12.5),GPUWindowReading(seconds:30,consumers:[],attributedPercent:0)]
 s.disks=[disk("APPLE SSD AP2048Z",2_000_000_000_000,1_200_000_000_000,full:true),disk("Samsung T7",1_000_000_000_000,999_000_000_000,full:false)]
 s.thermal=1;s.sampleHz=2
 return s
}
func minimalSnapshot()->SharedSnapshot{
 var s=SharedSnapshot();var h=HostInfo();h.id=hostID;h.cores=1;h.groups=[CoreGroupInfo(name:"CPU",ids:[0])];s.host=h;s.session=session;s.sampleUnix=1
 s.cores=[CoreReading(id:0,live:nil,rolling:nil,sampleCoverage:0,shares:[])];return s
}
func reading(_ seq:UInt64,full:Bool)->Reading{
 var r=Reading(t:1_762_870_000+Double(seq),n:full ? 4:1);r.seq=seq
 if full{r.covered=1;r.cpu=12.345678901234567;r.cpuMax=50;r.gpu=0;r.gpuMax=0.5;r.cpuTemp=60.125;r.cpuTempMax=61;r.gpuTemp = -1.5;r.gpuTempMax=0
  r.memUsed=40_000_000_000;r.memTotal=68_719_476_736;r.power=12.5;r.powerMax=1999.5;r.gpuMem=1_000_000;r.gpuMemMax=2_000_000;r.gpuMemAlloc=3_000_000;r.gpuMemAllocMax=3_000_000;r.memPressure=2;r.swapUsed=1<<40}
 return r
}
func minuteRow(full:Bool)->MinuteRow{
 var m=MinuteRow(t:1_762_869_960,seconds:full ? 60:1)
 if full{m.cpu=10.5;m.cpuMax=88;m.gpu=1;m.gpuMax=2;m.cpuTemp=55;m.cpuTempMax=70;m.gpuTemp=50;m.gpuTempMax=51;m.memUsed=40_000_000_000;m.memUsedMax=41_000_000_000;m.memTotal=68_719_476_736
  m.power=7.5;m.powerMax=30;m.gpuMem=1;m.gpuMemMax=2;m.gpuMemAlloc=3;m.gpuMemAllocMax=4;m.memPressureMax=0;m.swapUsed=0;m.disks=[disk("APPLE SSD",2_000_000_000_000,1_000_000_000_000,full:true)]}
 return m
}
func history()->CoreHistory{
 let o=owners()
 return CoreHistory(core:2,bins:[CoreHistoryBin(id:12345,load:42.5,coveredNS:10_000_000_000,owners:[o[0],o[1],o[2]],shares:[OwnerSlice(owner:0,ns:4_000_000_000),OwnerSlice(owner:1,ns:5_500_000_000),OwnerSlice(owner:2,ns:500_000_000)]),
  CoreHistoryBin(id:12346,load:nil,coveredNS:0,owners:[],shares:[])])
}
func manifest()->UpdateManifest{
 UpdateManifest(version:"0.14.0",build:113,minimumOS:"15.0",url:"releases/113/Thermo-0.14.0-113.zip",sha256:String(repeating:"ab",count:32),size:5_242_880,
  helpers:.init(traceSha256:String(repeating:"01",count:32),agentSha256:String(repeating:"ef",count:32)),keys:[signingKey.publicKey.rawRepresentation.base64EncodedString()],
  source:.init(revision:"e44ddf9"+String(repeating:"0",count:33),dirty:false),notes:"### Added\n- Update All Macs \u{2014} \"quoted\" / slash",publishedAt:"2026-11-11T12:00:00Z")
}
let signingKey=try! Curve25519.Signing.PrivateKey(rawRepresentation:Data((0..<32).map{UInt8($0)}))
let otherKey=try! Curve25519.Signing.PrivateKey(rawRepresentation:Data((0..<32).map{UInt8(255-$0)}))

func encode<T:Encodable>(_ v:T)->Data{try! JSONEncoder().encode(v)}
func write(_ data:Data,_ dir:URL,_ name:String){try! data.write(to:dir.appendingPathComponent(name))}

// Validation cases: Swift's verdict for (mutated) values, which Rust must reproduce.
struct Case:Encodable {let type:String,name:String,json:String,verdict:String}
var cases:[Case]=[]
func verdict(_ body:()throws->Void)->String{do{try body();return "ok"}catch let e as WireError{return "\(e)"}catch let e as UpdateError{return "update:"+e.description}catch{return "error"}}
func addCase<T:Encodable>(_ type:String,_ name:String,_ v:T,_ check:(T)throws->Void){cases.append(Case(type:type,name:name,json:String(decoding:encode(v),as:UTF8.self),verdict:verdict{try check(v)}))}
func decodeVerdict<T:Decodable>(_ t:T.Type,_ data:Data,_ check:(T)throws->Void)->String{guard let v=try? JSONDecoder().decode(T.self,from:data) else{return "decode"};return verdict{try check(v)}}
/// Removes `key` from the top-level object (or the object at `path`) and records whether Swift still decodes it.
func addMissingKey<T:Codable>(_ type:String,_ v:T,_ keys:[String],_ check:@escaping(T)throws->Void){
 for key in keys{
  var obj=try! JSONSerialization.jsonObject(with:encode(v)) as! [String:Any];obj.removeValue(forKey:key)
  let data=try! JSONSerialization.data(withJSONObject:obj,options:[.sortedKeys])
  cases.append(Case(type:type,name:"missing-"+key,json:String(decoding:data,as:UTF8.self),verdict:decodeVerdict(T.self,data,check)))
 }
}

func generate(_ dir:URL)throws{
 try FileManager.default.createDirectory(at:dir,withIntermediateDirectories:true)
 let full=fullSnapshot(),minimal=minimalSnapshot()
 try full.validate(expectedHost:hostID);try minimal.validate()
 write(encode(full),dir,"SharedSnapshot.full.json");write(encode(minimal),dir,"SharedSnapshot.minimal.json")
 // Client → server.
 var hello=Subscription();hello.token=Data(repeating:9,count:32).base64EncodedString();hello.nonce="7D2C6B3A-1111-2222-3333-444455556666";hello.selection=full.selections[0];hello.cadenceMS=250
 var login=Subscription();login.type="login";login.username="homehub";login.password="correct horse battery";login.label="Thermo studio";login.cadenceMS=30000;login.nonce="N1"
 var subscribe=Subscription();subscribe.type="subscribe";subscribe.cadenceMS=30000
 var historyReq=Subscription();historyReq.type="history";historyReq.core=63
 var samples=Subscription();samples.type="samples";samples.after=ReadingCursor(session:session,seq:41);samples.max=300;samples.cadenceMS=0;samples.nonce="n-samples"
 var minutes=Subscription();minutes.type="minutes";minutes.afterMinute=1_762_869_900;minutes.max=720;minutes.cadenceMS=0
 var disks=Subscription();disks.type="disks";disks.cadenceMS=0
 var update=Subscription();update.type="update";update.nonce="u1"
 var signal=Subscription();signal.type="signal";signal.cadenceMS=0;signal.nonce="s1";signal.signal=SignalRequest(pid:4242,birth:1_763_000_000_123_456,action:.forceQuit)
 let ping:Subscription={var r=Subscription();r.type="ping";r.nonce="p";return r}()
 for (n,r) in [("hello",hello),("login",login),("subscribe",subscribe),("history",historyReq),("samples",samples),("minutes",minutes),("disks",disks),("update",update),("signal",signal),("ping",ping),("default",Subscription())]{try r.validate();write(encode(r),dir,"Subscription.\(n).json")}
 // Server → client.
 var ready=ServerMessage(type:"ready",serverContinuous:123456.7,nonce:hello.nonce);ready.appVersion="0.14.0";ready.appBuild=113
 let token=ServerMessage(type:"token",serverContinuous:1,nonce:"N1",token:Data(repeating:3,count:32).base64EncodedString(),hostID:hostID,name:"Studio")
 var samplesReply=SamplesReply(session:session,observedAt:1_762_870_100.5,oldestSeq:1,newestSeq:300,gap:true,readings:[reading(41,full:true),reading(42,full:false)])
 try samplesReply.validate()
 let emptySamples=SamplesReply(session:session,observedAt:1,oldestSeq:nil,newestSeq:nil,gap:false,readings:[])
 let minutesReply=MinutesReply(observedAt:1_762_870_100,rows:[minuteRow(full:true),minuteRow(full:false)],more:true);try minutesReply.validate()
 let disksReply=DisksReply(observedAt:1_762_870_100,measuredAt:1_762_870_090.5,disks:full.disks!);try disksReply.validate()
 var updateMsg=ServerMessage(type:"update",nonce:"u1");updateMsg.update=UpdateReply(state:.started,installedVersion:"0.13.0",installedBuild:112,offered:"0.14.0 (build 113)",message:nil)
 var busyUpdate=ServerMessage(type:"update",nonce:"u2");busyUpdate.update=UpdateReply(state:.busy)
 var signalMsg=ServerMessage(type:"signal",nonce:"s1");signalMsg.signal=SignalReply(state:.sent,name:"ChatGPT")
 var busySignal=ServerMessage(type:"signal",nonce:"s2");busySignal.signal=SignalReply(state:.busy)
 let msgs:[(String,ServerMessage)]=[("ready",ready),("token",token),("denied",ServerMessage(type:"denied",nonce:"x")),("pong",ServerMessage(type:"pong",serverContinuous:5,nonce:"p")),
  ("snapshot",ServerMessage(type:"snapshot",snapshot:full)),("snapshot-minimal",ServerMessage(type:"snapshot",snapshot:minimal)),("history",ServerMessage(type:"history",history:history())),
  ("samples",ServerMessage(type:"samples",nonce:"n-samples",samples:samplesReply)),("samples-empty",ServerMessage(type:"samples",samples:emptySamples)),("minutes",ServerMessage(type:"minutes",minutes:minutesReply)),
  ("disks",ServerMessage(type:"disks",disks:disksReply)),("update",updateMsg),("update-busy",busyUpdate),("signal",signalMsg),("signal-busy",busySignal),("busy",ServerMessage(type:"busy",nonce:"b")),("revoked",ServerMessage(type:"revoked")),("revoke-failed",ServerMessage(type:"revoke-failed"))]
 for (n,m) in msgs{write(encode(m),dir,"ServerMessage.\(n).json")}
 try history().validate(coreCount:4);write(encode(history()),dir,"CoreHistory.full.json")
 write(encode(samplesReply),dir,"SamplesReply.full.json");write(encode(minutesReply),dir,"MinutesReply.full.json");write(encode(disksReply),dir,"DisksReply.full.json")
 write(encode(reading(41,full:true)),dir,"Reading.full.json");write(encode(reading(1,full:false)),dir,"Reading.minimal.json")
 var line=encode(minuteRow(full:true));line.append(10);line.append(encode(minuteRow(full:false)));line.append(10);write(line,dir,"minutes-2025-11-11.jsonl")
 write(encode(UpdateReply(state:.refused,installedVersion:"0.14.0",installedBuild:113,offered:nil,message:"quarantined build")),dir,"UpdateReply.full.json")
 write(encode(SignalReply(state:.failed,name:"Činnost — ü",message:"Operation not permitted")),dir,"SignalReply.full.json")
 write(encode(SignalRequest(pid:2523,birth:1_763_000_000_123_456,action:.quit)),dir,"SignalRequest.full.json")
 // Updates.
 let m=manifest();try m.validate();let manifestBytes=encode(m);write(manifestBytes,dir,"UpdateManifest.full.json")
 let envelope=try UpdateSignature.seal(manifest:manifestBytes,keys:[signingKey,otherKey]);write(envelope,dir,"UpdateEnvelope.full.json")
 _ = try UpdateSignature.open(envelope:envelope,trustedKeys:[signingKey.publicKey.rawRepresentation.base64EncodedString()])
 var policy=UpdatePolicy();policy.see(113);policy.quarantine(112,reason:"health check failed",at:"2026-11-10T10:00:00Z");write(encode(policy),dir,"UpdatePolicy.full.json")
 // Accounts and config.
 var accounts=AccountFile()
 accounts.accounts=[AccountCrypto.record(username:"homehub",password:"correct horse battery",salt:fixedSalt,iterations:AccountRules.minimumIterations,created:1_762_870_000.123)!,
  AccountCrypto.record(username:"studio-2.lan",password:"Heslo s háčky ěščř 🔑",salt:Data(repeating:0xa5,count:16),iterations:AccountRules.iterations,created:1_700_000_000.5)!]
 try accounts.validate();write(encode(accounts),dir,"AccountFile.full.json");write(encode(AccountFile()),dir,"AccountFile.empty.json")
 var invite=PeerInvite();invite.hostID="11111111-2222-3333-4444-555555555555";invite.name="mini";invite.hostname="mini.home.sgdovin.xyz";invite.pin=String(repeating:"0123456789abcdef",count:4);invite.token=Data(repeating:1,count:32).base64EncodedString()
 try invite.validate();write(encode(invite),dir,"PeerInvite.full.json")
 var config=ShareConfig();config.hostID=hostID;config.enabled=true
 let tag=AccountRules.tokenTag(accounts.accounts[0],label:"Thermo studio")
 config.clients=[String(repeating:"a1",count:32):tag,String(repeating:"b2",count:32):"Párování 11. 11. 2026 10:00"];config.peers=[invite];config.tokenSeen=[String(repeating:"a1",count:32):1_762_870_000.5]
 try config.validate();write(encode(config),dir,"ShareConfig.full.json");var bare=ShareConfig();bare.hostID=hostID;write(encode(bare),dir,"ShareConfig.minimal.json")
 // Widget cache.
 var widget=WidgetSnapshot(shared:full,sourceAge:1.5,now:Date(timeIntervalSinceReferenceDate:784_563_200.25));widget.memoryTemperature=44
 try widget.validate();write(try widget.cacheData(),dir,"WidgetSnapshot.full.json")
 var legacy=WidgetSample();legacy.host=minimal.host;legacy.coreLoads=[nil];try legacy.validate();write(encode(legacy),dir,"WidgetSample.minimal.json")
 let choices=[WidgetHostChoice(id:hostID,label:"Studio"),WidgetHostChoice(id:"11111111-2222-3333-4444-555555555555",label:"mini (2)")];try WidgetHostPicker.validate(choices);write(encode(choices),dir,"WidgetHostChoices.full.json")

 // ---- Validation cases ----
 func snap(_ name:String,_ f:(inout SharedSnapshot)->Void){var s=fullSnapshot();f(&s);addCase("SharedSnapshot",name,s){try $0.validate(expectedHost:hostID)}}
 snap("valid"){_ in}
 snap("major2"){$0.major=2}
 snap("bad-session"){$0.session="nope"}
 snap("lowercase-host-uuid"){$0.host.id=hostID.lowercased()}
 snap("cores-65"){$0.host.cores=65}
 snap("group-missing-core"){$0.host.groups[1].ids.removeLast()}
 snap("group-duplicate-core"){$0.host.groups[1].ids[0]=0}
 snap("window-7"){$0.windowSeconds=7}
 snap("span-over-window"){$0.spanNS=5_000_000_001}
 snap("trace-covered-over-span"){$0.traceCoveredNS=5_000_000_001}
 snap("trace-end-future"){$0.traceEndContinuous=$0.sampleContinuous+0.26}
 snap("trace-end-edge"){$0.traceEndContinuous=$0.sampleContinuous+0.25}
 snap("sample-unix-zero"){$0.sampleUnix=0}
 snap("core-count-mismatch"){$0.cores.removeLast()}
 snap("core-id-order"){$0.cores[1].id=2}
 snap("core-live-101"){$0.cores[0].live=100.0000001}
 snap("coverage-1.1"){$0.cores[0].sampleCoverage=1.1}
 snap("shares-short"){$0.cores[0].shares[0].ns-=1}
 snap("shares-short-no-trace"){$0.cores[0].shares[0].ns-=1;$0.traceAvailable=false}
 snap("share-bad-owner"){$0.cores[0].shares[0].owner=99}
 snap("share-over-span"){$0.cores[0].shares=[OwnerSlice(owner:0,ns:5_000_000_001)]}
 snap("owner-dup"){$0.owners[4]=$0.owners[0]}
 snap("owner-kind"){$0.owners[1].identity.kind="daemon"}
 snap("owner-pid-low"){$0.owners[1].identity.pid = -9}
 snap("owner-control-name"){$0.owners[0].name="bad\u{200B}name"}
 snap("owner-tab-name"){$0.owners[0].name="tab\tname"}
 snap("selection-idle"){$0.selections[0].kind="idle"}
 snap("process-live-over-cores"){$0.processes[0].live=4.0001}
 snap("process-bad-owner"){$0.processes[0].owner = -1}
 snap("process-memory-1PiB"){$0.processes[0].memoryBytes=(1<<50)+1}
 snap("history-31"){$0.history=Array(repeating:$0.history[0],count:31)}
 snap("history-temp-151"){$0.history[0].temperature=151}
 snap("gpu-negative"){$0.gpu = -0.1}
 snap("cpu-temp-low"){$0.cpuTemperature = -30.1}
 snap("sensor-age-day"){$0.sensorAge=86400.5}
 snap("power-source-windows"){$0.power?.source="windows"}
 snap("power-not-estimated"){$0.power?.estimated=false}
 snap("power-covered-6"){$0.power?.coveredSeconds=6}
 snap("power-dup-bin"){$0.power?.history[1].id=12345}
 snap("power-too-high"){$0.power?.values=PowerValues(cpu:1500,gpu:600,ane:0)}
 snap("top30-color-8"){$0.topProcesses30?.rows[0].color=8}
 snap("top30-window-10"){$0.topProcesses30?.windowSeconds=10}
 snap("top30-over-cores"){$0.topProcesses30?.rows[0].cpuNS=116_000_000_001}
 snap("top30-source-long"){$0.topProcesses30?.source="counters-and-more!"}
 snap("top30-source-counters"){$0.topProcesses30?.source="counters"}
 snap("memory-used-over-total"){$0.memory=MemoryReading(usedBytes:2,totalBytes:1)}
 snap("breakdown-source"){$0.memoryBreakdown?.gpuLimitSource="windows"}
 // Since Mac 0.15.0 (6373f3e) a source is any SourceLabel: 1–32 ASCII letters, digits or + . _ -
 snap("power-source-rapl-adl-measured"){$0.power?.source="rapl+adl";$0.power?.estimated=false}
 snap("power-source-space"){$0.power?.source="rapl adl"}
 snap("power-source-empty"){$0.power?.source=""}
 snap("power-source-33"){$0.power?.source=String(repeating:"a",count:33)}
 snap("power-source-32"){$0.power?.source=String(repeating:"a",count:32)}
 snap("power-source-nonascii"){$0.power?.source="rápl"}
 snap("power-source-slash"){$0.power?.source="rapl/adl"}
 snap("breakdown-source-wddm"){$0.memoryBreakdown?.gpuLimitSource="wddm"}
 snap("breakdown-source-colon"){$0.memoryBreakdown?.gpuLimitSource="wddm:x"}
 snap("breakdown-pressure-3"){$0.memoryBreakdown?.pressure=3}
 snap("breakdown-active-over-held"){$0.memoryBreakdown?.gpuActive=9_000_000_000}
 snap("trend-seconds-0"){$0.trends?[1].seconds=0}
 snap("gpu-consumer-dup"){let c=$0.gpuConsumers![0];$0.gpuConsumers?.append(c)}
 snap("gpu-consumer-pid0"){$0.gpuConsumers?[0].owner.pid=0}
 snap("gpu-window-dup"){$0.gpuWindows?[1].seconds=5}
 snap("gpu-window-seconds-3"){$0.gpuWindowSeconds=3}
 snap("sample-hz-3"){$0.sampleHz=3}
 snap("disk-used-mismatch"){$0.disks?[0].used+=1}
 snap("disk-split-mismatch"){$0.disks?[0].systemUsed!+=1}
 snap("disk-split-half"){$0.disks?[0].dataUsed=nil}
 snap("disk-temp-151"){$0.disks?[0].temperature=151}
 snap("name-257"){$0.host.name=String(repeating:"x",count:257)}
 snap("name-256-bytes-multibyte"){$0.host.name=String(repeating:"š",count:128)}
 snap("name-257-bytes-multibyte"){$0.host.name=String(repeating:"š",count:128)+"x"}
 cases.append(Case(type:"SharedSnapshot",name:"wrong-host",json:String(decoding:encode(fullSnapshot()),as:UTF8.self),verdict:verdict{try fullSnapshot().validate(expectedHost:"11111111-2222-3333-4444-555555555555")}))
 addMissingKey("SharedSnapshot",minimal,["major","processLimit","thermal","history","selections","sensorCoverage","gpu"]){try $0.validate()}
 func sub(_ name:String,_ base:Subscription,_ f:(inout Subscription)->Void){var s=base;f(&s);addCase("Subscription",name,s){try $0.validate()}}
 sub("login-ok",login){_ in};sub("login-with-token",login){$0.token="x"};sub("login-no-label",login){$0.label=nil};sub("login-colon-label",login){$0.label="a:b"}
 sub("hello-with-password",hello){$0.password="x"};sub("username-33",login){$0.username=String(repeating:"u",count:33)};sub("password-257",login){$0.password=String(repeating:"p",count:257)}
 sub("type-unknown",hello){$0.type="nope"};sub("cadence-500",hello){$0.cadenceMS=500};sub("cadence-0",hello){$0.cadenceMS=0};sub("window-10",hello){$0.windowSeconds=10};sub("major2",hello){$0.major=2}
 sub("token-129",hello){$0.token=String(repeating:"t",count:129)};sub("nonce-65",hello){$0.nonce=String(repeating:"n",count:65)};sub("core-64",historyReq){$0.core=64}
 sub("selection-pid-neg",hello){$0.selection?.pid = -1};sub("after-bad-session",samples){$0.after?.session="x"};sub("after-minute-neg",minutes){$0.afterMinute = -1}
 sub("max-0",samples){$0.max=0};sub("max-721",minutes){$0.max=721};sub("max-720",minutes){$0.max=720}
 // "signal" (since 0.17): the target only on that request, and only a remote action with a known start time.
 sub("signal-ok",signal){_ in};sub("signal-quit",signal){$0.signal?.action="quit"};sub("signal-missing",signal){$0.signal=nil};sub("signal-on-update",update){$0.signal=signal.signal}
 sub("signal-on-hello",hello){$0.signal=signal.signal};sub("signal-suspend",signal){$0.signal?.action="suspend"};sub("signal-resume",signal){$0.signal?.action="resume"};sub("signal-unknown-action",signal){$0.signal?.action="kill"}
 sub("signal-action-17",signal){$0.signal?.action=String(repeating:"q",count:17)};sub("signal-pid-1",signal){$0.signal?.pid=1};sub("signal-pid-2",signal){$0.signal?.pid=2};sub("signal-pid-int32max",signal){$0.signal?.pid=Int(Int32.max)}
 sub("signal-pid-over-int32",signal){$0.signal?.pid=Int(Int32.max)+1};sub("signal-birth-0",signal){$0.signal?.birth=0};sub("signal-birth-bit63",signal){$0.signal?.birth=7|(1<<63)}
 sub("signal-cadence-250",signal){$0.cadenceMS=250}
 addMissingKey("Subscription",signal,["signal"]){try $0.validate()}
 addMissingKey("Subscription",ping,["major","minor","type","cadenceMS","windowSeconds","nonce"]){try $0.validate()}
 func rd(_ name:String,_ f:(inout Reading)->Void){var r=reading(41,full:true);f(&r);addCase("Reading",name,r){try $0.validate()}}
 rd("valid"){_ in};rd("n-0"){$0.n=0};rd("n-9"){$0.n=9};rd("covered-2.1"){$0.covered=2.1};rd("power-2001"){$0.powerMax=2001}
 rd("gpu-mem-over-max"){$0.gpuMem=3_000_000};rd("gpu-mem-over-total"){$0.gpuMemMax=68_719_476_737;$0.gpuMem=1};rd("mem-used-no-total"){$0.memTotal=nil}
 rd("pressure-3"){$0.memPressure=3};rd("swap-over-PiB"){$0.swapUsed=(1<<50)+1};rd("t-0"){$0.t=0};rd("gpu-mem-no-total"){$0.memTotal=nil;$0.memUsed=nil;$0.gpuMem=1<<50;$0.gpuMemMax=1<<50}
 func row(_ name:String,_ f:(inout MinuteRow)->Void){var r=minuteRow(full:true);f(&r);addCase("MinuteRow",name,r){try $0.validate()}}
 row("valid"){_ in};row("seconds-62"){$0.seconds=62};row("seconds-61"){$0.seconds=61};row("disks-33"){$0.disks=Array(repeating:$0.disks![0],count:33)};row("gpu-alloc-over-max"){$0.gpuMemAlloc=5}
 addMissingKey("MinuteRow",minuteRow(full:false),["t","seconds","cpu"]){try $0.validate()}
 addMissingKey("Reading",reading(1,full:false),["seq","t","n","covered"]){try $0.validate()}
 func hist(_ name:String,_ f:(inout CoreHistory)->Void){var h=history();f(&h);addCase("CoreHistory",name,h){try $0.validate(coreCount:4)}}
 hist("valid"){_ in};hist("core-4"){$0.core=4};hist("partial-sum"){$0.bins[0].shares[0].ns-=1};hist("load-101"){$0.bins[0].load=101};hist("covered-over"){$0.bins[0].coveredNS=10_000_000_001}
 func inv(_ name:String,_ f:(inout PeerInvite)->Void){var i=PeerInvite();i.hostID=hostID;i.name="x";i.hostname="mini.local";i.pin=String(repeating:"ab",count:32);i.token=Data(repeating:1,count:32).base64EncodedString();f(&i);addCase("PeerInvite",name,i){try $0.validate()}}
 inv("valid"){_ in};inv("pin-upper"){$0.pin=$0.pin.uppercased()};inv("port-1023"){$0.port=1023};inv("host-underscore"){$0.hostname="mini_server"};inv("host-ipv6"){$0.hostname="fe80::1"};inv("token-31"){$0.token=Data(repeating:1,count:31).base64EncodedString()};inv("token-unpadded"){$0.token=String($0.token.dropLast())}
 func acct(_ name:String,_ f:(inout AccountFile)->Void){var a=accounts;f(&a);addCase("AccountFile",name,a){try $0.validate()}}
 acct("valid"){_ in};acct("dup"){$0.accounts.append($0.accounts[0])};acct("weak"){$0.accounts[0].iterations=99_999};acct("salt-15"){$0.accounts[0].salt=Data(repeating:1,count:15).base64EncodedString()}
 acct("hash-upper"){$0.accounts[0].hash=$0.accounts[0].hash.uppercased()};acct("created-0"){$0.accounts[0].created=0};acct("major-2"){$0.major=2};acct("bad-name"){$0.accounts[0].username="Bad"}
 acct("33"){a in a.accounts=(0..<33).map{i in var r=a.accounts[0];r.username="u\(i)";return r}}
 func cfg(_ name:String,_ f:(inout ShareConfig)->Void){var c=config;f(&c);addCase("ShareConfig",name,c){try $0.validate()}}
 cfg("valid"){_ in};cfg("client-key-upper"){$0.clients=[String(repeating:"A1",count:32):"x"]};cfg("seen-negative"){$0.tokenSeen=["x":-1]};cfg("peer-self"){$0.peers[0].hostID=hostID};cfg("host-id-bad"){$0.hostID="x"}
 addMissingKey("ShareConfig",config,["enabled","clients","peers","tokenSeen","hostID"]){try $0.validate()}
 func upd(_ name:String,_ f:(inout UpdateReply)->Void){var u=UpdateReply(state:.upToDate,installedVersion:"0.14.0",installedBuild:113);f(&u);addCase("UpdateReply",name,u){try $0.validate()}}
 func sig(_ name:String,_ f:(inout SignalReply)->Void){var r=SignalReply(state:.sent,name:"notepad.exe");f(&r);addCase("SignalReply",name,r){try $0.validate()}}
 sig("valid"){_ in};sig("unknown-state"){$0.state="noWindow";$0.message="notepad.exe has no window to close"};sig("empty-state"){$0.state=""};sig("state-32"){$0.state=String(repeating:"s",count:32)};sig("state-33"){$0.state=String(repeating:"s",count:33)}
 sig("name-256"){$0.name=String(repeating:"n",count:256)};sig("name-257"){$0.name=String(repeating:"n",count:257)};sig("name-multibyte-257"){$0.name=String(repeating:"š",count:128)+"x"};sig("name-control"){$0.name="a\tb"}
 sig("message-1200"){$0.message=String(repeating:"m",count:1200)};sig("message-1201"){$0.message=String(repeating:"m",count:1201)};sig("message-newline"){$0.message="a\nb"};sig("message-zero-width"){$0.message="a\u{200B}b"}
 addMissingKey("SignalReply",SignalReply(state:.gone,name:"x",message:"y"),["state","name","message"]){try $0.validate()}
 upd("valid"){_ in};upd("unknown-state"){$0.state="exploded"};upd("empty-state"){$0.state=""};upd("build-neg"){$0.installedBuild = -1};upd("message-control"){$0.message="a\nb"};upd("state-33"){$0.state=String(repeating:"s",count:33)}
 func man(_ name:String,_ f:(inout UpdateManifest)->Void){var x=manifest();f(&x);addCase("UpdateManifest",name,x){try $0.validate()}}
 man("valid"){_ in};man("schema-3"){$0.schema=3};man("product"){$0.product="cz.sgdovin.Thermo.windows"};man("channel"){$0.channel="beta"};man("prerelease"){$0.version="0.15.0-beta.1"}
 man("version-bad"){$0.version="0.15"};man("build-0"){$0.build=0};man("os-bad"){$0.minimumOS="15.x"};man("url-dotdot"){$0.url="../x.zip"};man("url-https"){$0.url="https://github.com/o/r/releases/download/v0.15.0/T.zip"}
 man("url-http"){$0.url="http://x/y"};man("sha-upper"){$0.sha256=$0.sha256.uppercased()};man("size-0"){$0.size=0};man("size-big"){$0.size=512*1024*1024+1};man("keys-0"){$0.keys=[]}
 man("key-bad"){$0.keys=["AAAA"]};man("key-ff"){$0.keys=[Data(repeating:0xff,count:32).base64EncodedString()]};man("key-zero"){$0.keys=[Data(count:32).base64EncodedString()]};man("key-whitespace"){$0.keys=[" "+$0.keys[0]+"\n"]}
 man("dirty"){$0.source.dirty=true};man("revision-short"){$0.source.revision="abc"};man("notes-long"){$0.notes=String(repeating:"n",count:16*1024+1)}
 addMissingKey("UpdateManifest",manifest(),["notes","publishedAt","helpers"]){try $0.validate()}
 // Envelope cases: (envelope bytes base64, trusted keys) → verdict of UpdateSignature.open.
 struct EnvCase:Encodable{let name:String,envelope:String,trustedKeys:[String],verdict:String}
 var env:[EnvCase]=[]
 let trusted=signingKey.publicKey.rawRepresentation.base64EncodedString(),other=otherKey.publicKey.rawRepresentation.base64EncodedString(),stranger=Curve25519.Signing.PrivateKey().publicKey.rawRepresentation.base64EncodedString()
 func envCase(_ name:String,_ data:Data,_ keys:[String]){env.append(EnvCase(name:name,envelope:data.base64EncodedString(),trustedKeys:keys,verdict:verdict{_ = try UpdateSignature.open(envelope:data,trustedKeys:keys)}))}
 func mutate(_ f:(inout [String:Any])->Void)->Data{var o=try! JSONSerialization.jsonObject(with:envelope) as! [String:Any];f(&o);return try! JSONSerialization.data(withJSONObject:o)}
 envCase("valid",envelope,[trusted]);envCase("second-key",envelope,[other]);envCase("untrusted",envelope,[stranger]);envCase("no-keys",envelope,[])
 envCase("format",mutate{$0["format"]="x"},[trusted]);envCase("version-2",mutate{$0["version"]=2},[trusted]);envCase("no-signatures",mutate{$0["signatures"]=[]},[trusted])
 envCase("five-signatures",mutate{let s=($0["signatures"] as! [Any])[0];$0["signatures"]=Array(repeating:s,count:5)},[trusted])
 envCase("manifest-not-b64",mutate{$0["manifest"]="!!"},[trusted]);envCase("sig-short",mutate{$0["signatures"]=[["key":trusted,"signature":Data(count:63).base64EncodedString()]]},[trusted])
 envCase("tampered",mutate{$0["manifest"]=encode({var x=manifest();x.build=114;return x}()).base64EncodedString()},[trusted])
 envCase("not-json",Data("nope".utf8),[trusted]);envCase("too-large",Data(repeating:32,count:128*1024+1),[trusted])
 let unsignedInvalid=encode({var x=manifest();x.channel="beta";return x}())
 envCase("signed-invalid-manifest",try UpdateSignature.seal(manifest:unsignedInvalid,keys:[signingKey]),[trusted])
 envCase("trusted-key-whitespace",envelope,["  "+trusted+"\n"])
 write(try JSONEncoder().encode(env),dir,"envelope-cases.json")
 let enc=JSONEncoder();enc.outputFormatting=[.prettyPrinted,.sortedKeys];write(try enc.encode(cases),dir,"validation-cases.json")
 try writeProbes(dir)
}

struct Probe:Encodable{let input:String,result:String}
func writeProbes(_ dir:URL)throws{
 var probes:[String:[Probe]]=[:]
 func p(_ kind:String,_ inputs:[String],_ f:(String)->String){probes[kind]=inputs.map{Probe(input:$0,result:f($0))}}
 p("username",["abc","abc\n","abc\r\n","abc\n\n","abc\r","abc\u{2028}","abc\u{0085}","abc\u{000B}","\nabc","a-b.c_d","abc ","ábc","x:y",String(repeating:"a",count:32),String(repeating:"a",count:32)+"\n",String(repeating:"a",count:33),"0","_a"]){AccountRules.validUsername($0) ? "true":"false"}
 p("password",["12345678","1234567","12345678\n","1234567\u{7f}8","ěščřžýáí",String(repeating:"p",count:256),String(repeating:"p",count:257),"pass\u{200B}word"]){AccountRules.validPassword($0) ? "true":"false"}
 p("label",["x","a:b","tab\t","emoji 😀","zero\u{200B}width","rtl\u{202E}",String(repeating:"l",count:64),String(repeating:"l",count:65),"","ščř"]){AccountRules.validLabel($0) ? "true":"false"}
 p("base64",["AAAA","AAA","AA==","AA=","A A=","AAAA\n","QQ","QR==","QQ==","////","-_-_","AAAAAA=="]){Data(base64Encoded:$0).map{AccountCrypto.hex($0)} ?? "nil"}
 p("uuid",["0F8E6C3A-5B1D-4C2E-9A7F-112233445566","0f8e6c3a-5b1d-4c2e-9a7f-112233445566","{0F8E6C3A-5B1D-4C2E-9A7F-112233445566}","0F8E6C3A5B1D4C2E9A7F112233445566","0F8E6C3A-5B1D-4C2E-9A7F-11223344556","0F8E6C3A-5B1D-4C2E-9A7F-11223344556G"," 0F8E6C3A-5B1D-4C2E-9A7F-112233445566"]){UUID(uuidString:$0)?.uuidString ?? "nil"}
 p("semver",["0.14.0","1.2","01.2.3","1.2.3+b","1.2.3-","1.2.3-01","1.2.3-alpha.1","1.2.3--x","1.2.3-a.-5","999999.0.0","1000000.0.0","1.2.3-"+String(repeating:"a",count:33),"1.2.3-a..b"]){SemVer($0)?.description ?? "nil"}
 p("semver-order",["1.0.0-alpha<1.0.0-alpha.1","1.0.0-alpha.1<1.0.0-alpha.beta","1.0.0-beta.2<1.0.0-beta.11","1.0.0-rc.1<1.0.0","1.0.0<1.0.0","1.0.0-a.-5<1.0.0-a.1","1.0.0-a<1.0.0-B","0.13.9<0.14.0"]){s in let parts=s.components(separatedBy:"<");return SemVer(parts[0])!<SemVer(parts[1])! ? "true":"false"}
 p("url",["releases/1/T.zip","https://x/y.zip","https://","../x","./x","a//b","a/","/abs","http://x","a b","a?b","a#b","a\\b","c:/x","https://exa mple.org/x","https://example.org/ü.zip","https://[::1]/x"]){UpdateManifest.validURL($0) ? "true":"false"}
 p("os",["15","15.0","15.0.1","15.0.1.2","15.x","","15.-1","+15","15..1"]){UpdateManifest.osVersion($0).map{"\($0.majorVersion).\($0.minorVersion).\($0.patchVersion)"} ?? "nil"}
 p("publickey",[Data(repeating:0xff,count:32).base64EncodedString(),Data(count:32).base64EncodedString(),Data(count:31).base64EncodedString(),signingKey.publicKey.rawRepresentation.base64EncodedString()," "+signingKey.publicKey.rawRepresentation.base64EncodedString()+"\n","nope"]){UpdateSignature.publicKeys([$0]).count==1 ? "true":"false"}
 p("stamp",["1762870000.123","1700000000.5","1.0005","1762870000.1235","0.0004999"]){AccountRecord(username:"a",salt:"",iterations:1,hash:"",created:Double($0)!).stamp}
 p("pbkdf2",["password|salt|1","password|salt|2","correct horse battery|AQgPFh0kKzI5QEdOVVxjag==|100000","Heslo s háčky ěščř 🔑|paWlpaWlpaWlpaWlpaWlpQ==|600000"]){s in let x=s.components(separatedBy:"|");let salt=x[1]=="salt" ? Data("salt".utf8):Data(base64Encoded:x[1])!;return AccountCrypto.derive(password:x[0],salt:salt,iterations:Int(x[2])!).map(AccountCrypto.hex) ?? "nil"}
 p("fingerprint",[String(repeating:"0123456789abcdef",count:4),"abc"]){Fingerprint.display($0)}
 // Unicode Cc + Cf as Foundation sees it: ranges "lo-hi" in hex.
 var ranges:[String]=[],start:UInt32?=nil,last:UInt32=0
 for v in UInt32(0)...0x10FFFF{guard let u=Unicode.Scalar(v) else{continue};let c=CharacterSet.controlCharacters.contains(u)
  if c{if start==nil{start=v};last=v}else if let s=start{ranges.append(String(format:"%X-%X",s,last));start=nil}}
 if let s=start{ranges.append(String(format:"%X-%X",s,last))}
 probes["controlCharacters"]=ranges.map{Probe(input:$0,result:"true")}
 let e=JSONEncoder();e.outputFormatting=[.prettyPrinted,.sortedKeys];write(try e.encode(probes),dir,"probes.json")
}

// ---- Rust → Swift ----
struct AccountCase:Decodable{let file:AccountFile;let username:String;let password:String;let expect:Bool}
struct EnvelopeCase:Decodable{let envelope:String;let trustedKeys:[String];let expectBuild:Int}
func verify(_ dir:URL)->Int32{
 var failures=0,count=0
 let files=((try? FileManager.default.contentsOfDirectory(atPath:dir.path)) ?? []).filter{$0.hasSuffix(".json")}.sorted()
 for name in files{
  let type=String(name.split(separator:".")[0]),data=(try? Data(contentsOf:dir.appendingPathComponent(name))) ?? Data()
  let d=JSONDecoder()
  func run(_ body:()throws->Void){count+=1;do{try body();print("ok   \(name)")}catch{failures+=1;print("FAIL \(name): \(error)")}}
  switch type{
  case "SharedSnapshot":run{try d.decode(SharedSnapshot.self,from:data).validate()}
  case "Subscription":run{try d.decode(Subscription.self,from:data).validate()}
  case "ServerMessage":run{let m=try d.decode(ServerMessage.self,from:data);guard m.major==1 else{throw WireError.version};try m.snapshot?.validate();try m.samples?.validate();try m.minutes?.validate();try m.disks?.validate();try m.update?.validate();try m.signal?.validate();try m.history?.validate(coreCount:64)}
  case "CoreHistory":run{try d.decode(CoreHistory.self,from:data).validate(coreCount:64)}
  case "SamplesReply":run{try d.decode(SamplesReply.self,from:data).validate()}
  case "MinutesReply":run{try d.decode(MinutesReply.self,from:data).validate()}
  case "DisksReply":run{try d.decode(DisksReply.self,from:data).validate()}
  case "Reading":run{try d.decode(Reading.self,from:data).validate()}
  case "MinuteRow":run{try d.decode(MinuteRow.self,from:data).validate()}
  case "UpdateReply":run{try d.decode(UpdateReply.self,from:data).validate()}
  case "SignalReply":run{try d.decode(SignalReply.self,from:data).validate()}
  case "SignalRequest":run{try d.decode(SignalRequest.self,from:data).validate()}
  case "UpdateManifest":run{_ = try UpdateManifest.decode(data)}
  case "UpdatePolicy":run{_ = try d.decode(UpdatePolicy.self,from:data)}
  case "PeerInvite":run{try d.decode(PeerInvite.self,from:data).validate()}
  case "AccountFile":run{try d.decode(AccountFile.self,from:data).validate()}
  case "ShareConfig":run{try d.decode(ShareConfig.self,from:data).validate()}
  case "WidgetSnapshot":run{try d.decode(WidgetSnapshot.self,from:data).validate()}
  case "WidgetSample":run{try d.decode(WidgetSample.self,from:data).validate()}
  case "WidgetHostChoices":run{try WidgetHostPicker.validate(d.decode([WidgetHostChoice].self,from:data))}
  case "AccountVerify":run{let c=try d.decode(AccountCase.self,from:data);try c.file.validate();guard AccountCrypto.verify(password:c.password,record:c.file.record(c.username))==c.expect else{throw WireError.invalid}}
  case "EnvelopeOpen":run{let c=try d.decode(EnvelopeCase.self,from:data);let m=try UpdateSignature.open(envelope:Data(base64Encoded:c.envelope)!,trustedKeys:c.trustedKeys);guard m.build==c.expectBuild else{throw WireError.invalid}}
  default:print("skip \(name)")
  }
 }
 print("\(count-failures)/\(count) Rust-written files accepted by Swift")
 return failures==0 && count>0 ? 0:1
}

let args=CommandLine.arguments
guard args.count==3 else{fputs("usage: thermo-wire-fixtures generate|verify <dir>\n",stderr);exit(2)}
switch args[1]{
case "generate":do{try generate(URL(fileURLWithPath:args[2]));print("fixtures written to \(args[2])")}catch{fputs("generate failed: \(error)\n",stderr);exit(1)}
case "verify":exit(verify(URL(fileURLWithPath:args[2])))
default:exit(2)
}

import Foundation
import ThermoCore
import CThermo
import Darwin
import WidgetKit

// Legacy flag interface (kept verbatim; the LaunchAgent and test scripts depend on it).
// The subcommand interface in Commands.swift translates several commands to these flags.
enum ThermoCLI {
 /// True while any CLI path (legacy flag or subcommand) runs: no GUI alerts.
 static var active=false
 static func run(_ args:[String]=CommandLine.arguments)->Bool{
  func value(_ flag:String)->String?{guard let i=args.firstIndex(of:flag),i+1<args.count else{return nil};return args[i+1]}
  var mutationLock:Int32 = -1
  let mutating=["--add-host","--login-host","--revoke-legacy-pairings","--export-invite","--import-invite","--enable-sharing"].contains{args.contains($0)}
  if mutating{try? PrivateFiles.prepare();mutationLock=open(PrivateFiles.root.appendingPathComponent("instance.lock").path,O_CREAT|O_RDWR,0o600);guard mutationLock>=0,flock(mutationLock,LOCK_EX|LOCK_NB)==0 else{fputs("Thermo: před změnou párování přes CLI ukončete běžící aplikaci.\n",stderr);exit(2)}}
  defer{if mutationLock>=0{close(mutationLock)}}
  do{
   if args.contains("--reload-widgets"){WidgetCache.reload();RunLoop.current.run(until:Date().addingTimeInterval(1));return true}
   if args.contains("--askpass-self-test"){
    var template=Array("/tmp/thermo-askpass-test-XXXXXXXX".utf8CString);guard let path=mkdtemp(&template) else{throw SetupError.install};let directory=URL(fileURLWithPath:String(cString:path));defer{try? FileManager.default.removeItem(at:directory)}
    let secret=Data("test-only-credential".utf8),broker=try AskpassBroker(directory:directory,password:secret);defer{broker.stop()}
    func request(_ nonce:String)throws->(Int32,Data){let p=Process(),pipe=Pipe();p.executableURL=Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/thermo-askpass");p.environment=["THERMO_ASKPASS_SOCKET":broker.socketURL.path,"THERMO_ASKPASS_NONCE":nonce];p.standardOutput=pipe;p.standardError=FileHandle.nullDevice;try p.run();let bytes=pipe.fileHandleForReading.readDataToEndOfFile();p.waitUntilExit();return(p.terminationStatus,bytes)}
    let bad=try request(String(repeating:"0",count:64)),good=try request(broker.nonce),replay=try request(broker.nonce)
    let passed=bad.0 != 0 && bad.1.isEmpty && good.0==0 && good.1==secret+Data([10]) && replay.0 != 0 && replay.1.isEmpty
    print("askpass_wrong_nonce_valid_once_replay_rejected=\(passed)");exit(passed ? 0:3)
   }
   if let hostname=value("--add-host"),let username=value("--username"){
    let task=HostOnboarding(credentials:HostCredentials(hostname:hostname,username:username,password:Data()),clientID:PrivateFiles.load().hostID)
    task.onProgress={fputs($0+"\n",stderr)}
    task.start{result in do{let invite=try result.get();let hub=ShareHub(config:PrivateFiles.load());_ = try hub.importPeer(invite);print("Connected "+invite.name+" "+invite.hostID);exit(0)}catch{fputs(error.localizedDescription+"\n",stderr);exit(2)}}
    dispatchMain()
   }
   if let path=value("--export-invite"),let host=value("--hostname"){try ShareHub(config:PrivateFiles.load()).exportInvite(to:URL(fileURLWithPath:path),hostname:host,clientID:value("--client-id"));return true}
   if let path=value("--import-invite"){let invite=try JSONDecoder().decode(PeerInvite.self,from:WidgetFiles.boundedRead(URL(fileURLWithPath:path)));try invite.validate();var c=PrivateFiles.load();guard c.hostID != invite.hostID,c.peers.contains(where:{$0.hostID==invite.hostID}) || c.peers.count<15 else{throw ThermoCore.WireError.invalid};c.peers.removeAll{$0.hostID==invite.hostID};c.peers.append(invite);try PrivateFiles.save(c);return true}
   // Accounts: password is read from stdin, never from arguments. Safe while the app runs.
   if let user=value("--add-account"){guard let secret=readLine(strippingNewline:true) else{throw ThermoCore.WireError.invalid};try PrivateFiles.setAccount(username:user.lowercased(),password:secret);print("Account "+user.lowercased()+" saved");return true}
   if let user=value("--remove-account"){print(try PrivateFiles.removeAccount(user.lowercased()) ? "Account removed":"No such account");return true}
   if args.contains("--list-accounts"){print(String(data:try JSONSerialization.data(withJSONObject:try PrivateFiles.loadAccounts().accounts.map(\.username).sorted()),encoding:.utf8)!);return true}
   // One sensor read, as the collector ingests it (GPU memory, memory pressure, swap; diagnostics only).
   if args.contains("--sensors"){
    guard let sensors=thermo_sensors_create() else{throw ThermoCore.WireError.invalid};defer{thermo_sensors_destroy(sensors)}
    var h=thermo_hardware();thermo_sensors_read(sensors,&h)
    let pressure=MemoryPressure.level(kernel:h.memory_pressure)
    var info:[String:Any]=["gpuPercent":h.gpu_percent.isFinite ? h.gpu_percent:NSNull(),"gpuMem":h.gpu_memory_used_valid != 0 ? h.gpu_memory_used:NSNull(),"gpuMemAlloc":h.gpu_memory_alloc_valid != 0 ? h.gpu_memory_alloc:NSNull(),
                           "memPressure":pressure.map{$0 as Any} ?? NSNull(),"memPressureKernel":h.memory_pressure,"swapUsed":h.swap_valid != 0 ? h.swap_used:NSNull(),"memUsed":h.memory_used,"memTotal":h.memory_total]
    if let detail=MemoryBreakdown.capture(h){info["memoryBreakdown"]=try JSONSerialization.jsonObject(with:JSONEncoder().encode(detail));info["memoryBreakdownDerived"]=["appsAndSystem":detail.appsAndSystem as Any? ?? NSNull(),"available":detail.available,"gpuAvailable":detail.gpuAvailable as Any? ?? NSNull(),"pressureName":detail.pressureName as Any? ?? NSNull()]}
    if args.contains("--gpu-processes") {
     var window=GPUProcessWindow()
     if let first=GPUProcessSampler.read(){window.add(first.counters,at:Double(thermo_now_ns())/1e9);Thread.sleep(forTimeInterval:1)
      if let second=GPUProcessSampler.read(){let now=Double(thermo_now_ns())/1e9;window.add(second.counters,at:now);let rows=window.query(at:now,seconds:1)
       info["gpuConsumers"]=try JSONSerialization.jsonObject(with:JSONEncoder().encode(rows));info["gpuAttributedPercent"]=rows.reduce(0){$0+$1.percent};info["gpuSampleMS"]=second.wallMS;info["gpuSampleCPUms"]=second.cpuMS
      }
     }
    }
    print(String(data:try JSONSerialization.data(withJSONObject:info,options:[.sortedKeys]),encoding:.utf8)!);return true
   }
   if args.contains("--disks"){print(String(data:try JSONEncoder().encode(DiskSampler.read()),encoding:.utf8)!);return true}
   // Polls a paired host like Home Hub: "samples" after the last cursor every --interval s, then minutes and disks.
   if let id=value("--pull-test"){
    let c=PrivateFiles.load();guard let invite=c.peers.first(where:{$0.hostID==id}) else{throw ThermoCore.WireError.invalid}
    let seconds=min(3600,max(5,Double(value("--seconds") ?? "45") ?? 45)),interval=min(60,max(0.5,Double(value("--interval") ?? "15") ?? 15))
    let peer=RemotePeer(invite);var cursor:ReadingCursor?,last:Reading?,session=""
    var polls=0,readings=0,gaps=0,breaks=0,busy=0,failed=0,maxBatch=0,ages:[Double]=[]
    peer.start();peer.subscribe(selection:nil,active:false,core:nil)
    func poll(){var r=Subscription();r.type="samples";r.after=cursor;r.max=600
     peer.request(r){m in polls+=1
      guard let m else{failed+=1;return};if m.type=="busy"{busy+=1;return};guard let s=m.samples else{failed+=1;return}
      if s.gap && cursor != nil{gaps+=1}
      for x in s.readings{if s.session==session,let previous=last?.seq,x.seq != previous+1{breaks+=1};last=x}
      session=s.session;readings+=s.readings.count;maxBatch=max(maxBatch,s.readings.count)
      if let newest=s.readings.last{cursor=ReadingCursor(session:s.session,seq:newest.seq);ages.append(s.observedAt-newest.t)}
     }}
    let began=Date()
    let timer=DispatchSource.makeTimerSource(queue:.main);timer.schedule(deadline:.now()+2,repeating:interval);timer.setEventHandler{poll()};timer.resume()
    DispatchQueue.main.asyncAfter(deadline:.now()+seconds+2.5){
     timer.cancel()
     var m=Subscription();m.type="minutes";m.afterMinute=Date().timeIntervalSince1970-900;m.max=30
     peer.request(m){minutes in
      var d=Subscription();d.type="disks"
      peer.request(d){disks in
       peer.stop()
       let lastRow=minutes?.minutes?.rows.last
       let info:[String:Any]=["seconds":Date().timeIntervalSince(began),"polls":polls,"readings":readings,"max_batch":maxBatch,"gaps":gaps,"sequence_breaks":breaks,"busy":busy,"failed":failed,
        "max_newest_age_s":ages.max() ?? -1,"last_reading":last.flatMap{try? JSONSerialization.jsonObject(with:JSONEncoder().encode($0))} ?? NSNull(),
        "minute_rows_last_15m":minutes?.minutes?.rows.count ?? -1,"last_minute_row":lastRow.flatMap{try? JSONSerialization.jsonObject(with:JSONEncoder().encode($0))} ?? NSNull(),
        "disks":disks?.disks.map{d in d.disks.map{["name":$0.name,"mount":$0.mount,"total_gb":Double($0.total)/1e9,"free_gb":Double($0.free)/1e9,"used_gb":Double($0.used)/1e9]}} ?? []]
       print(String(data:(try? JSONSerialization.data(withJSONObject:info,options:[.sortedKeys,.prettyPrinted])) ?? Data(),encoding:.utf8) ?? "");exit(failed==0 && gaps==0 && breaks==0 ? 0:4)
      }
     }
    }
    dispatchMain()
   }
   // --login-test signs in without saving (own label, so it never replaces a real token).
   if let host=value("--login-host") ?? value("--login-test"),let user=value("--username"){
    let save=args.contains("--login-host"),task=AccountLogin(host:host),label=value("--label") ?? (save ? HostFormController.label():"login-test")
    task.fetchPin{result in
     switch result{
     case .failure(let error):fputs(error.localizedDescription+"\n",stderr);exit(2)
     case .success(let pin):
      guard let accepted=value("--accept-pin")?.lowercased().replacingOccurrences(of:" ",with:"") else{print("fingerprint "+pin);fputs("Compare it on the other Mac, then rerun with --accept-pin <fingerprint>.\n",stderr);exit(3)}
      guard accepted==pin else{fputs(AccountLoginError.pinChanged.localizedDescription+"\n",stderr);exit(2)}
      guard let secret=readLine(strippingNewline:true),!secret.isEmpty else{fputs("Password expected on stdin.\n",stderr);exit(2)}
      task.login(pin:pin,username:user.lowercased(),password:secret,label:label){result in
       switch result{
       case .failure(let error):fputs(error.localizedDescription+"\n",stderr);exit(2)
       case .success(let invite):
        if save{do{var c=PrivateFiles.load();guard c.hostID != invite.hostID,c.peers.contains(where:{$0.hostID==invite.hostID}) || c.peers.count<15 else{throw ThermoCore.WireError.invalid};c.peers.removeAll{$0.hostID==invite.hostID};c.peers.append(invite);try PrivateFiles.save(c)}catch{fputs("Could not save the host.\n",stderr);exit(2)}}
        print("Connected "+invite.name+" "+invite.hostID+(save ? "":" (test, not saved)"));exit(0)
       }
      }
     }
    }
    dispatchMain()
   }
   // After switching consumers to accounts: drop pre-account invite tokens (those without an acct: tag).
   if args.contains("--revoke-legacy-pairings"){var c=PrivateFiles.load();let before=c.clients.count;c.clients=c.clients.filter{AccountRules.parseTag($0.value) != nil};try PrivateFiles.save(c);print("Removed \(before-c.clients.count) legacy pairing token(s)");return true}
   if args.contains("--enable-sharing"){var c=PrivateFiles.load();c.enabled=true;try PrivateFiles.save(c);return true}
   if args.contains("--sharing-info"){let c=PrivateFiles.load();let info:[String:Any]=["host_id":c.hostID,"enabled":c.enabled,"authorized_clients":c.clients.count,"fingerprint":(try? TLSIdentity())?.pin ?? "","accounts":(try? PrivateFiles.loadAccounts())?.accounts.map(\.username).sorted() ?? [],"peers":c.peers.map{["host_id":$0.hostID,"name":$0.name,"hostname":$0.hostname]}];print(String(data:try JSONSerialization.data(withJSONObject:info,options:[.sortedKeys]),encoding:.utf8)!);return true}
   // Test hook (since 0.14): send the "update" request to one saved host and print what it answered.
   // This really starts that Mac's update when it has a newer build to install. A host known to be
   // older than 0.14 is not asked unless --force (an old Thermo drops the connection on the request).
   if let id=value("--ask-update"){
    let c=PrivateFiles.load();guard let invite=c.peers.first(where:{$0.hostID==id}) else{throw ThermoCore.WireError.invalid}
    let peer=RemotePeer(invite),force=args.contains("--force");var asked=false
    func finish(_ object:[String:Any],_ code:Int32)->Never{print(String(data:(try? JSONSerialization.data(withJSONObject:object,options:[.sortedKeys])) ?? Data(),encoding:.utf8) ?? "{}");exit(code)}
    peer.onVersion={version,build in
     guard !asked else{return};asked=true
     let supported=RemoteUpdate.supported(build:build),host:[String:Any]=["host_version":version ?? NSNull(),"host_build":build ?? NSNull()]
     guard supported != false || force else{finish(host.merging(["asked":false,"summary":RemoteUpdate.summary(reply:nil,supported:supported,english:true)]){a,_ in a},0)}
     var r=Subscription();r.type="update";r.cadenceMS=0
     peer.request(r,timeout:45){m in
      let u=m?.update
      finish(host.merging(["asked":true,"answered":u != nil,"state":u?.state ?? NSNull(),"offered":u?.offered ?? NSNull(),"message":u?.message ?? NSNull(),"installed_build":u?.installedBuild ?? NSNull(),"summary":RemoteUpdate.summary(reply:u,supported:force ? nil:supported,english:true)]){a,_ in a},u==nil ? 1:0)
     }
    }
    peer.start();peer.subscribe(selection:nil,active:false,core:nil)
    DispatchQueue.main.asyncAfter(deadline:.now()+20){if !asked{finish(["asked":false,"summary":"host not reachable"],1)}}
    dispatchMain()
   }
   if let id=value("--network-test"){
    let c=PrivateFiles.load();guard var invite=c.peers.first(where:{$0.hostID==id}) else{throw ThermoCore.WireError.invalid}
    if args.contains("--bad-token"){invite.token=try PrivateFiles.random(32).base64EncodedString()}
    if args.contains("--bad-pin"){invite.pin=String(repeating:"0",count:64)}
    let seconds=min(600,max(5,Double(value("--seconds") ?? "20") ?? 20)),peer=RemotePeer(invite),began=ContinuousTime.now
    var lastSnapshot:SharedSnapshot?,gpu:[Double]=[],rollingGPU:[Double]=[],ownerLoads:[Double]=[]
    var times:[Double]=[],ages:[Double]=[],bytes=0,trace=0,selectionReady=0,historyCount=0,sums=0,offlineTransitions=0,selected:OwnerIdentity?
    if let pid=value("--select-pid").flatMap(Int.init){selected=OwnerIdentity(pid:pid,birth:0,kind:"application")}
    peer.onSnapshot={s,age in
     let now=ContinuousTime.now;lastSnapshot=s;if let g=s.gpu{gpu.append(g)};if let g=s.gpuRolling{rollingGPU.append(g)};times.append(now);ages.append(age);bytes+=(try? JSONEncoder().encode(s).count) ?? 0;if s.traceAvailable{trace+=1};for core in s.cores where s.traceAvailable{if core.shares.reduce(UInt64(0),{$0+$1.ns}) != s.spanNS{sums+=1}}
     if let requested=selected,requested.birth==0,let found=s.owners.first(where:{$0.identity.pid==requested.pid && $0.identity.kind=="application"}){selected=found.identity;peer.subscribe(selection:found.identity,active:true,core:0)}
     if let selected,s.selections.contains(selected){selectionReady+=1;if let i=s.owners.firstIndex(where:{$0.identity==selected}),let p=s.processes.first(where:{$0.owner==i}){ownerLoads.append(p.rolling)}}
    }
    peer.onState={text in if text.hasPrefix("Offline"){offlineTransitions+=1};if args.contains("--verbose"){fputs(text+"\n",stderr)}};peer.onHistory={_ in historyCount+=1};peer.start();let cycling=args.contains("--subscription-cycle");peer.subscribe(selection:nil,active:!cycling,core:cycling ? nil:0);if cycling{for cycle in 0..<10{DispatchQueue.main.asyncAfter(deadline:.now()+Double(7+cycle*8)){peer.subscribe(selection:nil,active:true,core:nil)};DispatchQueue.main.asyncAfter(deadline:.now()+Double(8+cycle*8)){peer.subscribe(selection:nil,active:false,core:nil)}}}
    DispatchQueue.main.asyncAfter(deadline:.now()+seconds){
     peer.stop();if let path=value("--dump-last"),let lastSnapshot{try? PrivateFiles.write(JSONEncoder().encode(lastSnapshot),to:URL(fileURLWithPath:path))};let intervals=zip(times.dropFirst(),times).map{($0-$1)*1000}.sorted();let result:[String:Any]=["subscription_cycle":cycling,"offline_transitions":offlineTransitions,"duration_seconds":ContinuousTime.now-began,"samples":times.count,"source_trace_samples":trace,"hz":times.count>1 ? Double(times.count-1)/(times.last!-times.first!):0,"interval_p95_ms":intervals.isEmpty ? 0:intervals[Int(Double(intervals.count-1)*0.95)],"max_age_seconds":ages.max() ?? 0,"mean_snapshot_bytes":times.isEmpty ? 0:bytes/times.count,"selected_owner_samples":selectionReady,"core_history_responses":historyCount,"sum_errors":sums,"gpu_min":gpu.min() ?? -1,"gpu_max":gpu.max() ?? -1,"gpu_rolling_max":rollingGPU.max() ?? -1,"selected_owner_rolling_max":ownerLoads.max() ?? -1];print(String(data:try! JSONSerialization.data(withJSONObject:result,options:[.sortedKeys]),encoding:.utf8)!);exit(times.count>0 ? 0:3)
    };dispatchMain()
   }
  }catch{fputs("Thermo: operace selhala (neplatná data nebo nepřístupný soubor).\n",stderr);exit(2)}
  return false
 }
}

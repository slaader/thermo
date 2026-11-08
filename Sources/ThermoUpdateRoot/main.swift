import Foundation
import Darwin
import ThermoCore

// thermo-update-root: the only code an update runs as root (Docs/UPDATES.md, "Root installer").
//
// Installed once by Tools/install-local.sh (sudo) as root:wheel 0755 into
// /Library/PrivilegedHelperTools/cz.sgdovin.Thermo/, next to the trusted update keys
// (update-keys.txt) and a root-owned copy of install-collector.sh. It never executes or trusts
// anything from the downloaded bundle or a user-writable path:
//   install-helpers  verifies the signed envelope with the root-owned keys, copies the candidate
//                    helpers into root-owned staging, checks their SHA-256 against the arguments AND
//                    the signed manifest, keeps the active pair as the root-owned previous pair, then
//                    runs the root-owned install-collector.sh (which verifies the daemons start).
//   restore-helpers  makes the requested pair active again, only from the root-owned previous pair
//                    (or a no-op if it is already active), and verifies collector operation.
// A helper build lower than the highest one installed is refused (replayed old manifests).
//
//   thermo-update-root preflight
//   thermo-update-root status
//   thermo-update-root install-helpers --envelope <file> --trace <file> --agent <file>
//                                      --trace-sha <hex> --agent-sha <hex> --uid <uid>
//   thermo-update-root restore-helpers --trace-sha <hex> --agent-sha <hex> --uid <uid>
//   … [--sim-root <dir>]   simulation only: not as root, the directory must carry the marker
//                          .thermo-simulation-root; no launchd, the helpers are plain files.
//
// Exit: 0 ok · 2 usage · 3 refused (untrusted installation, signature, hash, downgrade) ·
//       4 collector install/verification failed · 5 requested pair not available · 6 busy

func isReg(_ s:stat)->Bool{s.st_mode & S_IFMT==S_IFREG}
func isLnk(_ s:stat)->Bool{s.st_mode & S_IFMT==S_IFLNK}
func isDir(_ s:stat)->Bool{s.st_mode & S_IFMT==S_IFDIR}
let realRoot="/Library/PrivilegedHelperTools/cz.sgdovin.Thermo"
func fail(_ code:Int32,_ s:String)->Never{FileHandle.standardError.write(Data(("thermo-update-root: "+s+"\n").utf8));exit(code)}
func say(_ s:String){print(s);fflush(stdout)}

var argv=Array(CommandLine.arguments.dropFirst())
guard let command=argv.first else{fail(2,"usage: preflight|status|install-helpers|restore-helpers (see Docs/UPDATES.md)")}
argv.removeFirst()
var opts:[String:String]=[:]
let allowed:[String:Set<String>]=["preflight":["--sim-root"],"status":["--sim-root"],
 "install-helpers":["--envelope","--trace","--agent","--trace-sha","--agent-sha","--uid","--sim-root"],
 "restore-helpers":["--trace-sha","--agent-sha","--uid","--sim-root","--collector"],
 "bootstrap-helpers":["--trace","--agent","--trace-sha","--agent-sha","--uid","--build","--collector","--sim-root"]]
guard let accepted=allowed[command] else{fail(2,"unknown command \(command)")}
while !argv.isEmpty{
 let k=argv.removeFirst()
 guard accepted.contains(k),!argv.isEmpty,opts[k]==nil else{fail(2,"unexpected argument \(k)")}
 opts[k]=argv.removeFirst()
}

// MARK: mode and trust
let simRoot=opts["--sim-root"]
let simulate=simRoot != nil
let root:String
if let s=simRoot{
 guard geteuid() != 0,getuid() != 0 else{fail(3,"--sim-root is refused when running as root")}
 guard let real=realpath(s,nil) else{fail(2,"no such directory \(s)")}
 root=String(cString:real);free(real)
 var st=stat()
 guard root.hasPrefix("/"),!root.hasPrefix("/Library"),!root.hasPrefix("/System"),!root.hasPrefix("/Applications"),
       lstat(root+"/.thermo-simulation-root",&st)==0,isReg(st),st.st_uid==getuid() else{fail(3,"\(root) is not a simulation root (missing .thermo-simulation-root)")}
}else{
 guard geteuid()==0 else{fail(3,"must run as root (sudo -n \(realRoot)/thermo-update-root …)")}
 root=realRoot
}
/// Every component root-owned, not group/other writable, no symlinks (same rule as thermo-agent).
func trusted(_ path:String,file:Bool=false)->Bool{
 if simulate{var st=stat();return lstat(path,&st)==0 && !isLnk(st) && st.st_uid==getuid() && st.st_mode & 0o022==0}
 var p=path
 while true{
  var st=stat()
  guard lstat(p,&st)==0,st.st_uid==0,st.st_mode & 0o022==0,!isLnk(st) else{return false}
  if p=="/"{return true}
  p=(p as NSString).deletingLastPathComponent;if p.isEmpty{p="/"}
 }
}
let keysFile=root+"/update-keys.txt",state=root+"/update"
/// Bootstrap context: the local install (Tools/install-bootstrap.sh, run as root through general sudo
/// by the user) runs a root-owned STAGED copy of this binary. Commands that act without a signed
/// manifest (bootstrap-helpers, --collector) are refused when this process is the binary the sudoers
/// rule allows (/Library/PrivilegedHelperTools/cz.sgdovin.Thermo/thermo-update-root), so the rule never
/// grants them. The executable path comes from the kernel (proc_pidpath).
func ownExecutable()->String?{
 var buf=[CChar](repeating:0,count:4*Int(MAXPATHLEN))
 guard proc_pidpath(getpid(),&buf,UInt32(buf.count))>0 else{return nil}
 return String(cString:buf)
}
let bootstrapContext:Bool={
 if simulate{return true}
 guard geteuid()==0,let exe=ownExecutable(),let real=realpath(exe,nil) else{return false}
 let path=String(cString:real);free(real)
 return path != realRoot+"/thermo-update-root" && trusted(path)
}()
let collectorScript:String={
 guard let c=opts["--collector"] else{return root+"/install-collector.sh"}
 guard bootstrapContext else{fail(3,"--collector is only accepted from the local install (bootstrap)")}
 return c
}()
let activeTrace=root+"/thermo-trace",activeAgent=root+"/thermo-agent"
guard trusted(root) else{fail(3,"\(root) is not a trusted root-owned directory")}

func hashFile(_ p:String)->String?{
 var st=stat();guard lstat(p,&st)==0,isReg(st) else{return nil}
 return (try? UpdateHash.file(URL(fileURLWithPath:p)))?.0
}
func activePair()->HelperPair?{
 guard let t=hashFile(activeTrace),let a=hashFile(activeAgent) else{return nil}
 return HelperPair(trace:t,agent:a)
}
func trustedKeys()->[String]{
 guard trusted(keysFile),let text=try? String(contentsOfFile:keysFile,encoding:.utf8) else{fail(3,"\(keysFile) is missing or not root-owned; rerun Tools/install-local.sh")}
 return text.split(separator:"\n").map{$0.trimmingCharacters(in:.whitespaces)}.filter{!$0.isEmpty && !$0.hasPrefix("#")}
}
/// Reads a file named by the (untrusted) caller without following symlinks or blocking on FIFOs.
func readCandidate(_ path:String,max:Int)->Data{
 let fd=open(path,O_RDONLY|O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC)
 guard fd>=0 else{fail(3,"cannot open \(path)")}
 defer{close(fd)}
 var st=stat()
 guard fstat(fd,&st)==0,isReg(st),st.st_size>0,st.st_size<=off_t(max) else{fail(3,"\(path) is not a regular file of at most \(max) bytes")}
 var data=Data(),buf=[UInt8](repeating:0,count:1<<16)
 while true{let n=read(fd,&buf,buf.count);if n<0{fail(3,"read \(path)")};if n==0{break};data.append(buf,count:n);if data.count>max{fail(3,"\(path) grew while reading")}}
 return data
}
func writeRootFile(_ path:String,_ data:Data,mode:mode_t){
 let fd=open(path,O_WRONLY|O_CREAT|O_EXCL|O_NOFOLLOW|O_CLOEXEC,mode)
 guard fd>=0 else{fail(4,"cannot create \(path)")}
 let ok=data.withUnsafeBytes{b->Bool in var o=0;while o<b.count{let n=write(fd,b.baseAddress!+o,b.count-o);if n<=0{return false};o+=n};return true}
 guard ok,fsync(fd)==0 else{close(fd);fail(4,"cannot write \(path)")}
 close(fd)
}
func makeDir(_ p:String){
 var st=stat()
 if lstat(p,&st)==0{guard isDir(st),trusted(p) else{fail(3,"\(p) is not trusted")};return}
 guard mkdir(p,0o700)==0 else{fail(4,"mkdir \(p)")}
}
func removeTree(_ p:String){try? FileManager.default.removeItem(atPath:p)}
func stage()->String{
 makeDir(state)
 var template=Array((state+"/stage.XXXXXXXX").utf8CString)
 guard let d=mkdtemp(&template) else{fail(4,"mkdtemp")}
 return String(cString:d)
}
func lockState()->Int32{
 makeDir(state)
 let fd=open(state+"/lock",O_CREAT|O_RDWR|O_NOFOLLOW|O_CLOEXEC,0o600)
 guard fd>=0,flock(fd,LOCK_EX|LOCK_NB)==0 else{fail(6,"another root helper operation is running")}
 return fd
}
func readFloor()->Int{(try? String(contentsOfFile:state+"/floor",encoding:.utf8)).flatMap{Int($0.trimmingCharacters(in:.whitespacesAndNewlines))} ?? 0}
/// Durable: file fsync'd (writeRootFile), renamed, directory fsync'd.
func writeFloor(_ b:Int){
 let tmp=state+"/floor.tmp";unlink(tmp);writeRootFile(tmp,Data("\(b)\n".utf8),mode:0o600)
 guard rename(tmp,state+"/floor")==0 else{fail(4,"rename floor")}
 let fd=open(state,O_RDONLY);if fd>=0{fsync(fd);close(fd)}
}
func pairArgs()->HelperPair{
 let p=HelperPair(trace:opts["--trace-sha"] ?? "",agent:opts["--agent-sha"] ?? "")
 guard p.isValid else{fail(2,"--trace-sha and --agent-sha need 64 lowercase hex digits")}
 return p
}
func targetUID()->uid_t{
 guard let s=opts["--uid"],let n=UInt32(s),n>=500,n<=2147483647 else{fail(2,"--uid needs a user id ≥ 500")}
 if !simulate{guard ProcessInfo.processInfo.environment["SUDO_UID"]==s else{fail(3,"--uid must be the invoking user (SUDO_UID)")}}
 else{guard n==getuid() else{fail(2,"--uid must be your own uid in simulation")}}
 return n
}
let simFail=simulate ? (ProcessInfo.processInfo.environment["THERMO_SIM_ROOT_FAIL"] ?? ""):""

/// Collector running for the user: both LaunchDaemons running (simulation: the files exist).
/// Simulation: persistent daemon state (<sim root>/daemons: running|stopped), so a crash between
/// stopping the collectors and replacing the binaries leaves them stopped, as launchd would.
func simDaemonsRunning()->Bool{((try? String(contentsOfFile:root+"/daemons",encoding:.utf8)) ?? "running").trimmingCharacters(in:.whitespacesAndNewlines) != "stopped"}
func simSetDaemons(_ running:Bool){
 let tmp=root+"/daemons.tmp";unlink(tmp)
 FileManager.default.createFile(atPath:tmp,contents:Data((running ? "running\n":"stopped\n").utf8),attributes:[.posixPermissions:0o600])
 _=rename(tmp,root+"/daemons")
}
func collectorRunning(_ uid:uid_t)->Bool{
 if simulate{return simFail != "verify" && activePair() != nil && simDaemonsRunning()}
 for mode in ["trace","power"]{
  let r=BoundedProcess.run("/bin/launchctl",["print","system/cz.sgdovin.Thermo.\(mode).\(uid)"],timeout:15,environment:["PATH":"/usr/bin:/bin:/usr/sbin:/sbin"])
  guard r.ok,r.output.contains("state = running") else{return false}
 }
 return true
}
/// Installs the pair staged in `dir` (root-owned copies, hashes already verified).
func installStaged(_ dir:String,_ pair:HelperPair,_ uid:uid_t,restoring:Bool=false)->Bool{
 if simulate{
  if simFail==(restoring ? "restore":"install"){return false}
  // Like install-collector.sh: boot out both collectors, replace the binaries, bootstrap again.
  simSetDaemons(false)
  crashPoint("bootout") // collectors down, binaries unchanged
  for (i,(name,dst)) in [("thermo-trace",activeTrace),("thermo-agent",activeAgent)].enumerated(){
   let tmp=dst+".new";unlink(tmp)
   guard (try? FileManager.default.copyItem(atPath:dir+"/"+name,toPath:tmp)) != nil,rename(tmp,dst)==0 else{return false}
   if i==0{crashPoint("install-trace")} // a mixed pair is active now
  }
  if simFail=="verify-after-install" && !restoring{return false} // installed, but the collector does not come up
  simSetDaemons(true)
  return activePair()==pair
 }
 guard trusted(collectorScript) else{fail(3,"\(collectorScript) is missing or not root-owned; rerun Tools/install-local.sh")}
 let r=BoundedProcess.run("/bin/zsh",["-f",collectorScript,dir+"/thermo-trace",pair.trace,dir+"/thermo-agent",pair.agent,String(uid)],timeout:180,
                          environment:["PATH":"/usr/bin:/bin:/usr/sbin:/sbin","SUDO_UID":String(uid),"LANG":"C"])
 if !r.ok{FileHandle.standardError.write(Data(r.output.suffix(4000).utf8))}
 return r.ok && activePair()==pair && collectorRunning(uid)
}
// MARK: root journal and store of verified pairs
//
// update/pairs/<trace>-<agent>/   root-owned copies of helper pairs that ran verified (content-addressed;
//                                 written to a .tmp directory, fsync'd, then renamed into place)
// update/journal.json             {"verified":[ids, newest first], "pending":{op, from, fromVerified, want, phase}}
//
// Every operation first records itself as pending (durably), snapshots the active pair into the store
// if the collector runs with it, installs, and only then commits (want + from become the newest
// verified pairs) and prunes. A crash at any point leaves the previously verified pair in the store and
// its id either in "verified" or in the pending record; the next operation folds a crashed pending
// record back into "verified". Nothing is ever deleted on a failure, and pruning never removes the
// active, the "from" or the two newest verified pairs.
let pairsDir=state+"/pairs",journalFile=state+"/journal.json"
func pairID(_ p:HelperPair)->String{p.trace+"-"+p.agent}
let simCrash=simulate ? (ProcessInfo.processInfo.environment["THERMO_SIM_ROOT_CRASH"] ?? ""):""
/// Test hook (simulation only): die like a killed process at a named point.
func crashPoint(_ name:String){if simCrash==name{FileHandle.standardError.write(Data("thermo-update-root: simulated crash at \(name)\n".utf8));exit(70)}}
struct Journal{
 var verified:[String]=[]
 var pending:[String:Any]?
}
func loadJournal()->Journal{
 guard let d=FileManager.default.contents(atPath:journalFile),let o=try? JSONSerialization.jsonObject(with:d) as? [String:Any] else{return Journal()}
 return Journal(verified:(o["verified"] as? [String]) ?? [],pending:o["pending"] as? [String:Any])
}
func saveJournal(_ j:Journal){
 var o:[String:Any]=["verified":j.verified];if let p=j.pending{o["pending"]=p}
 do{try UpdateTransaction.writeDurably(try JSONSerialization.data(withJSONObject:o,options:[.sortedKeys,.prettyPrinted]),to:URL(fileURLWithPath:journalFile))}
 catch{fail(4,"cannot write \(journalFile): \(error)")}
}
func storedPair(_ id:String)->HelperPair?{
 guard let t=hashFile(pairsDir+"/"+id+"/thermo-trace"),let a=hashFile(pairsDir+"/"+id+"/thermo-agent") else{return nil}
 let p=HelperPair(trace:t,agent:a);return pairID(p)==id ? p:nil
}
func fsyncDir(_ p:String){let fd=open(p,O_RDONLY);if fd>=0{fsync(fd);close(fd)}}
/// Copies the active pair into the store (no-op if already there).
func snapshot(_ pair:HelperPair){
 makeDir(pairsDir)
 let id=pairID(pair)
 if storedPair(id)==pair{return}
 let tmp=pairsDir+"/."+id+".tmp";removeTree(tmp);removeTree(pairsDir+"/"+id);makeDir(tmp)
 for (i,name) in ["thermo-trace","thermo-agent"].enumerated(){
  writeRootFile(tmp+"/"+name,readCandidate(root+"/"+name,max:32<<20),mode:0o700)
  if i==0{crashPoint("snapshot-copy")}
 }
 fsyncDir(tmp)
 guard storedPair(String(id))==nil,(try? FileManager.default.moveItem(atPath:tmp,toPath:pairsDir+"/"+id)) != nil else{fail(4,"cannot store the active helper pair")}
 fsyncDir(pairsDir)
 crashPoint("snapshot-rename")
 guard storedPair(id)==pair else{fail(4,"stored helper pair changed while copying (active helpers replaced meanwhile?)")}
}
/// Set when this process found an interrupted operation: the active pair may then be a mixed or
/// half-installed one, so it counts as verified only if it is already a known verified pair.
var recoveredCrash=false
/// The crashed operation's verified "from" pair, if it is still the active one (nothing was replaced yet).
var crashedFromStillActive:String?
func dedup(_ ids:[String])->[String]{var seen=Set<String>();return ids.filter{seen.insert($0).inserted}}
/// Under the lock, before any operation: migrate the old single previous pair, fold a crashed
/// operation's verified "from" pair back into the verified list, drop leftovers of staging.
func openJournal()->Journal{
 makeDir(state);makeDir(pairsDir)
 var j=loadJournal()
 if let legacy=Optional(state+"/previous"),let t=hashFile(legacy+"/thermo-trace"),let a=hashFile(legacy+"/thermo-agent"){
  let p=HelperPair(trace:t,agent:a),id=pairID(p)
  if storedPair(id)==nil{
   let tmp=pairsDir+"/."+id+".tmp";removeTree(tmp);makeDir(tmp)
   for name in ["thermo-trace","thermo-agent"]{writeRootFile(tmp+"/"+name,readCandidate(legacy+"/"+name,max:32<<20),mode:0o700)}
   fsyncDir(tmp);_=try? FileManager.default.moveItem(atPath:tmp,toPath:pairsDir+"/"+id);fsyncDir(pairsDir)
  }
  if storedPair(id)==p{j.verified=dedup(j.verified+[id]);saveJournal(j);removeTree(legacy)}
 }
 if let p=j.pending{
  FileHandle.standardError.write(Data("thermo-update-root: previous \(p["op"] ?? "?") was interrupted in phase \(p["phase"] ?? "?"); its pairs are kept\n".utf8))
  if (p["fromVerified"] as? Bool)==true,let from=p["from"] as? String{
   if storedPair(from) != nil{j.verified=dedup(Array(j.verified.prefix(1))+[from]+j.verified)}
   if activePair().map(pairID)==from{crashedFromStillActive=from}
  }
  j.pending=nil;saveJournal(j);recoveredCrash=true
 }
 for leftover in (try? FileManager.default.contentsOfDirectory(atPath:pairsDir)) ?? [] where leftover.hasPrefix("."){removeTree(pairsDir+"/"+leftover)}
 for leftover in (try? FileManager.default.contentsOfDirectory(atPath:state)) ?? [] where leftover.hasPrefix("stage."){removeTree(state+"/"+leftover)}
 return j
}
/// Makes `want` (staged in `dir`, verified copies) the active pair as one journaled operation.
/// `journal` comes from openJournal(), called once per command before staging (it removes stale
/// staging directories, so it must not run after this operation staged its files).
func transact(_ op:String,_ journal:Journal,_ dir:String,_ want:HelperPair,_ uid:uid_t,restoring:Bool,build:Int?=nil)->Bool{
 var j=journal
 let from=activePair()
 // In a local bootstrap the active pair is root-owned content installed by an earlier trusted
 // install, so it is kept restorable even if its collectors are not running right now.
 let fromVerified=from != nil && (collectorRunning(uid) || op=="bootstrap-helpers") && (!recoveredCrash || j.verified.contains(pairID(from!)) || crashedFromStillActive==pairID(from!))
 j.pending=["op":op,"want":pairID(want),"from":from.map(pairID) ?? "","fromVerified":fromVerified,"phase":"snapshot","startedAt":UpdateTransaction.now(),"build":build ?? 0]
 saveJournal(j);crashPoint("journal")
 if fromVerified,let from{snapshot(from)}
 j.pending?["phase"]="install";saveJournal(j)
 let ok=installStaged(dir,want,uid,restoring:restoring)
 crashPoint("installed")
 var keep=j.verified
 if fromVerified,let from{keep=dedup([pairID(from)]+keep)}
 if ok{
  // The new pair runs: keep a root-owned copy of it as well (a later restore may need it).
  snapshot(want)
  keep=dedup([pairID(want)]+keep)
 }
 j.verified=keep;j.pending=nil;saveJournal(j)
 crashPoint("committed")
 if ok{prune(j)}
 return ok
}
/// The requested pair is already active but its collectors are not healthy (e.g. install-collector.sh
/// was killed after booting them out and before replacing the binaries): reinstall the active pair,
/// which lives in the root-owned directory and is therefore trusted, as one journaled operation.
func reconcileActive(_ op:String,_ journal:Journal,_ want:HelperPair,_ uid:uid_t)->Bool{
 let dir=stage();defer{removeTree(dir)}
 for name in ["thermo-trace","thermo-agent"]{writeRootFile(dir+"/"+name,readCandidate(root+"/"+name,max:32<<20),mode:0o700)}
 guard hashFile(dir+"/thermo-trace")==want.trace,hashFile(dir+"/thermo-agent")==want.agent else{return false}
 FileHandle.standardError.write(Data("thermo-update-root: requested helpers are active but the collectors are not running; reinstalling them\n".utf8))
 return transact(op,journal,dir,want,uid,restoring:true)
}
/// Removes stored pairs that are neither active, nor among the three newest verified pairs.
func prune(_ j:Journal){
 let keep=Set(j.verified.prefix(3)+(activePair().map{[pairID($0)]} ?? []))
 var removed=0
 for id in (try? FileManager.default.contentsOfDirectory(atPath:pairsDir)) ?? [] where !id.hasPrefix(".") && !keep.contains(id){
  removeTree(pairsDir+"/"+id);removed+=1
  if removed==1{crashPoint("prune")}
 }
 var j=loadJournal();j.verified=j.verified.filter{storedPair($0) != nil};saveJournal(j)
}

switch command{
case "preflight":
 _=trustedKeys()
 if !simulate{guard trusted(collectorScript) else{fail(3,"\(collectorScript) is missing or not root-owned")}}
 say("ok")
case "status":
 let j=loadJournal()
 let o:[String:Any]=["active":activePair().map{["trace":$0.trace,"agent":$0.agent]} ?? NSNull(),"verified":j.verified,"pending":j.pending ?? NSNull(),"floor":readFloor(),"keys":trustedKeys().count]
 say(String(decoding:try! JSONSerialization.data(withJSONObject:o,options:[.sortedKeys]),as:UTF8.self))
case "install-helpers":
 let want=pairArgs(),uid=targetUID()
 let lock=lockState();defer{close(lock)}
 let journal=openJournal()
 // 1. The manifest is verified here with root-owned keys, independently of the caller.
 let envelope=readCandidate(opts["--envelope"] ?? "",max:UpdateEnvelope.maxBytes)
 let m:UpdateManifest
 do{m=try UpdateSignature.open(envelope:envelope,trustedKeys:trustedKeys())}catch{fail(3,"\(error)")}
 guard m.helpers.pair==want else{fail(3,"helper hashes differ from the signed manifest")}
 let floor=readFloor()
 guard m.build>=floor else{fail(3,"manifest build \(m.build) is older than helper build \(floor) already installed")}
 if activePair()==want{
  if m.build>floor{writeFloor(m.build)}
  if collectorRunning(uid){say("unchanged: helpers of build \(m.build) already active");exit(0)}
  guard reconcileActive("install-helpers",journal,want,uid) else{fail(4,"helpers already active but the collectors could not be restarted")}
  say("restarted: helpers of build \(m.build) reinstalled");exit(0)
 }
 // 2. Root-owned staging copies, verified against the signed hashes.
 let dir=stage();defer{removeTree(dir)}
 for (name,src,sha) in [("thermo-trace",opts["--trace"] ?? "",want.trace),("thermo-agent",opts["--agent"] ?? "",want.agent)]{
  let bytes=readCandidate(src,max:32<<20)
  guard UpdateHash.data(bytes)==sha else{fail(3,"\(name): SHA-256 differs from the signed manifest")}
  writeRootFile(dir+"/"+name,bytes,mode:0o700)
  guard hashFile(dir+"/"+name)==sha else{fail(3,"\(name): staged copy differs")}
 }
 // The accepted build becomes the floor durably BEFORE anything is replaced, so no interruption
 // can lose it (an install that then fails leaves a floor that only refuses older signed builds).
 if m.build>floor{writeFloor(m.build)}
 // 3. One journaled operation: the verified active pair is stored first, so a crash or failure
 //    anywhere leaves it restorable (install-collector.sh also restores it itself on failure).
 guard transact("install-helpers",journal,dir,want,uid,restoring:false,build:m.build) else{fail(4,"collector installation or verification failed; the previous helpers stay restorable")}
 say("installed helpers of build \(m.build)")
case "restore-helpers":
 let want=pairArgs(),uid=targetUID()
 let lock=lockState();defer{close(lock)}
 let j=openJournal()
 if activePair()==want{
  if collectorRunning(uid){say("unchanged: requested helpers already active");exit(0)}
  guard reconcileActive("restore-helpers",j,want,uid) else{fail(4,"requested helpers are active but the collectors could not be restarted")}
  say("restarted: requested helpers reinstalled");exit(0)
 }
 guard j.verified.contains(pairID(want)),storedPair(pairID(want))==want else{fail(5,"no root-owned verified copy of the requested helper pair (kept: the active and the newest verified pairs); reinstall that app with Tools/install-local.sh")}
 let dir=stage();defer{removeTree(dir)}
 for name in ["thermo-trace","thermo-agent"]{writeRootFile(dir+"/"+name,readCandidate(pairsDir+"/"+pairID(want)+"/"+name,max:32<<20),mode:0o700)}
 guard hashFile(dir+"/thermo-trace")==want.trace,hashFile(dir+"/thermo-agent")==want.agent else{fail(4,"stored copy changed while staging")}
 guard transact("restore-helpers",j,dir,want,uid,restoring:true) else{fail(4,"collector installation or verification failed while restoring; the stored pairs are unchanged, retry is possible")}
 say("restored helpers")
case "bootstrap-helpers":
 // Local install of the helpers of a trusted local bundle (no signed manifest): journaled like any
 // helper change, the active pair stays restorable, and the floor rises to the bundle's build.
 guard bootstrapContext else{fail(3,"bootstrap-helpers is only accepted from the local install (Tools/install-local.sh)")}
 let want=pairArgs(),uid=targetUID()
 guard let b=opts["--build"].flatMap({Int($0)}),(1...10_000_000).contains(b) else{fail(2,"--build needs the bundle's build number")}
 let lock=lockState();defer{close(lock)}
 let journal=openJournal()
 let dir=stage();defer{removeTree(dir)}
 for (name,src,sha) in [("thermo-trace",opts["--trace"] ?? "",want.trace),("thermo-agent",opts["--agent"] ?? "",want.agent)]{
  let bytes=readCandidate(src,max:32<<20)
  guard UpdateHash.data(bytes)==sha else{fail(3,"\(name): SHA-256 differs from the bundle's")}
  writeRootFile(dir+"/"+name,bytes,mode:0o700)
 }
 // Durable, under the lock, before anything is replaced; never lowers a higher floor.
 if b>readFloor(){writeFloor(b)}
 if activePair()==want && collectorRunning(uid){say("unchanged: helpers already active; floor \(readFloor())");exit(0)}
 guard transact("bootstrap-helpers",journal,dir,want,uid,restoring:false,build:b) else{fail(4,"collector installation or verification failed; the previous helpers stay restorable")}
 say("installed local helpers of build \(b); floor \(readFloor())")
default:fail(2,"unknown command \(command)")
}

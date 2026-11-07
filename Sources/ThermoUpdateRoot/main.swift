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
 "restore-helpers":["--trace-sha","--agent-sha","--uid","--sim-root"]]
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
let keysFile=root+"/update-keys.txt",collectorScript=root+"/install-collector.sh",state=root+"/update"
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
func writeFloor(_ b:Int){
 let tmp=state+"/floor.tmp";unlink(tmp);writeRootFile(tmp,Data("\(b)\n".utf8),mode:0o600)
 guard rename(tmp,state+"/floor")==0 else{fail(4,"rename floor")}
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
func collectorRunning(_ uid:uid_t)->Bool{
 if simulate{return simFail != "verify" && activePair() != nil}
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
  for (name,dst) in [("thermo-trace",activeTrace),("thermo-agent",activeAgent)]{
   let tmp=dst+".new";unlink(tmp)
   guard link(dir+"/"+name,tmp)==0 || (try? FileManager.default.copyItem(atPath:dir+"/"+name,toPath:tmp)) != nil,rename(tmp,dst)==0 else{return false}
  }
  return activePair()==pair
 }
 guard trusted(collectorScript) else{fail(3,"\(collectorScript) is missing or not root-owned; rerun Tools/install-local.sh")}
 let r=BoundedProcess.run("/bin/zsh",["-f",collectorScript,dir+"/thermo-trace",pair.trace,dir+"/thermo-agent",pair.agent,String(uid)],timeout:180,
                          environment:["PATH":"/usr/bin:/bin:/usr/sbin:/sbin","SUDO_UID":String(uid),"LANG":"C"])
 if !r.ok{FileHandle.standardError.write(Data(r.output.suffix(4000).utf8))}
 return r.ok && activePair()==pair && collectorRunning(uid)
}
/// Root-owned copy of the active pair (previous.new). It replaces the kept previous pair only after
/// the new pair is installed and verified, so a failed install or restore never loses a pair.
func snapshotActive(){
 let next=state+"/previous.new";removeTree(next)
 guard activePair() != nil else{return}
 makeDir(next)
 for name in ["thermo-trace","thermo-agent"]{writeRootFile(next+"/"+name,readCandidate(root+"/"+name,max:32<<20),mode:0o700)}
}
func commitSnapshot(){
 var st=stat()
 guard lstat(state+"/previous.new",&st)==0 else{return}
 removeTree(state+"/previous.old")
 if lstat(state+"/previous",&st)==0{guard rename(state+"/previous",state+"/previous.old")==0 else{fail(4,"rotate previous")}}
 guard rename(state+"/previous.new",state+"/previous")==0 else{fail(4,"rotate previous")}
 removeTree(state+"/previous.old")
}
func previousPair()->HelperPair?{
 guard let t=hashFile(state+"/previous/thermo-trace"),let a=hashFile(state+"/previous/thermo-agent") else{return nil}
 return HelperPair(trace:t,agent:a)
}

switch command{
case "preflight":
 _=trustedKeys()
 if !simulate{guard trusted(collectorScript) else{fail(3,"\(collectorScript) is missing or not root-owned")}}
 say("ok")
case "status":
 let o:[String:Any]=["active":activePair().map{["trace":$0.trace,"agent":$0.agent]} ?? NSNull(),"previous":previousPair().map{["trace":$0.trace,"agent":$0.agent]} ?? NSNull(),"floor":readFloor(),"keys":trustedKeys().count]
 say(String(decoding:try! JSONSerialization.data(withJSONObject:o,options:[.sortedKeys]),as:UTF8.self))
case "install-helpers":
 let want=pairArgs(),uid=targetUID()
 let lock=lockState();defer{close(lock)}
 // 1. The manifest is verified here with root-owned keys, independently of the caller.
 let envelope=readCandidate(opts["--envelope"] ?? "",max:UpdateEnvelope.maxBytes)
 let m:UpdateManifest
 do{m=try UpdateSignature.open(envelope:envelope,trustedKeys:trustedKeys())}catch{fail(3,"\(error)")}
 guard m.helpers.pair==want else{fail(3,"helper hashes differ from the signed manifest")}
 let floor=readFloor()
 guard m.build>=floor else{fail(3,"manifest build \(m.build) is older than helper build \(floor) already installed")}
 if activePair()==want{
  guard collectorRunning(uid) else{fail(4,"helpers already active but the collector is not running")}
  if m.build>floor{writeFloor(m.build)}
  say("unchanged: helpers of build \(m.build) already active");exit(0)
 }
 // 2. Root-owned staging copies, verified against the signed hashes.
 let dir=stage();defer{removeTree(dir)}
 for (name,src,sha) in [("thermo-trace",opts["--trace"] ?? "",want.trace),("thermo-agent",opts["--agent"] ?? "",want.agent)]{
  let bytes=readCandidate(src,max:32<<20)
  guard UpdateHash.data(bytes)==sha else{fail(3,"\(name): SHA-256 differs from the signed manifest")}
  writeRootFile(dir+"/"+name,bytes,mode:0o700)
  guard hashFile(dir+"/"+name)==sha else{fail(3,"\(name): staged copy differs")}
 }
 // 3. Snapshot the active pair, install (install-collector.sh restores the old pair itself on
 //    failure), and keep the snapshot as the previous pair only once the new pair runs.
 snapshotActive()
 guard installStaged(dir,want,uid) else{removeTree(state+"/previous.new");fail(4,"collector installation or verification failed; the previous helpers stay active")}
 commitSnapshot()
 writeFloor(max(floor,m.build))
 say("installed helpers of build \(m.build)")
case "restore-helpers":
 let want=pairArgs(),uid=targetUID()
 let lock=lockState();defer{close(lock)}
 if activePair()==want{
  guard collectorRunning(uid) else{fail(4,"requested helpers are active but the collector is not running")}
  say("unchanged: requested helpers already active");exit(0)
 }
 guard previousPair()==want else{fail(5,"no root-owned copy of the requested helper pair (only the pair replaced by the last update is kept); reinstall that app with Tools/install-local.sh")}
 let dir=stage();defer{removeTree(dir)}
 for name in ["thermo-trace","thermo-agent"]{writeRootFile(dir+"/"+name,readCandidate(state+"/previous/"+name,max:32<<20),mode:0o700)}
 guard hashFile(dir+"/thermo-trace")==want.trace,hashFile(dir+"/thermo-agent")==want.agent else{fail(4,"previous copy changed while staging")}
 snapshotActive() // becomes the previous pair, so a later roll forward can restore it
 guard installStaged(dir,want,uid,restoring:true) else{removeTree(state+"/previous.new");fail(4,"collector installation or verification failed while restoring; the kept pair is unchanged, retry is possible")}
 commitSnapshot()
 say("restored previous helpers")
default:fail(2,"unknown command \(command)")
}

import AppKit
import Foundation
import ThermoCore
import Darwin

// Update client (Docs/UPDATES.md).
//
// One coordinator owns Updates/update.lock from the feed check to the final health check or
// rollback: `thermo update apply|rollback` (and the GUI) only probe the lock, check for display,
// confirm, then start the coordinator (`Thermo update _run`) either inline (--no-detach) or as its
// own launchd job with a unique label, so it survives the bootout of the LaunchAgent. A competing
// invocation gets exit 5 (busy) and never touches another run's job. The coordinator recovers an
// interrupted transaction first (UpdateTransaction journal), then checks, downloads (streamed, byte
// caps, deadline), verifies, asks the root-owned installer for the helper step, and runs the
// app+helper transaction. Results go to Updates/runs/<run id>.json.

enum Updater {
 static let bundleID="cz.sgdovin.Thermo"
 static let productionApp="/Applications/Thermo.app"
 static let rootDir="/Library/PrivilegedHelperTools/cz.sgdovin.Thermo"
 static let rootInstaller=rootDir+"/thermo-update-root"
 static let simulationMarker=".thermo-simulation-root"
 static let simulationFlags=["--simulate","--test-fail-health","--test-health-hang","--test-no-sudo","--test-root-fail-install","--test-root-fail-restore","--test-root-fail-verify","--test-no-atomic-swap","--test-sudo-ticket-only","--test-sudo-honour-ticket"]
 static let localInstallSimOptions=["--test-bootstrap-fail"]
 static let simulationOptions=["--test-inject","--test-health-delay","--test-root-crash"]
 /// Hidden test hooks accepted by apply/rollback/_run (only with --simulate).
 static var testFlags:[String]{simulationFlags.filter{$0 != "--simulate"}+simulationOptions}

 struct Settings {
  var feed:URL?
  var keys:[String]=[]
  var simulate=false
  var prefix=URL(fileURLWithPath:"/Applications")
  var timeout:Double=60
  var feedOverride:String?
  var trustKeyArg:String?
  /// Lenient: used by status/doctor/GUI. `validated` enforces the rules for commands.
  init(args a:CLIArgs){
   let info=Bundle.main.infoDictionary ?? [:],d=UserDefaults.standard
   feedOverride=a.opt("--feed")
   let feedText=feedOverride ?? d.string(forKey:"updateFeedURL") ?? (info["ThermoUpdateFeedURL"] as? String) ?? ""
   feed=feedText.isEmpty ? nil:URL(string:feedText.hasSuffix("/") ? feedText:feedText+"/")
   keys=(info["ThermoUpdatePublicKeys"] as? [String]) ?? []
   simulate=a.flags.contains("--simulate")
   if let p=a.opt("--prefix"){prefix=URL(fileURLWithPath:(p as NSString).expandingTildeInPath).standardizedFileURL}
   if let k=a.opt("--trust-key"){let key=Settings.readKey(k);trustKeyArg=key;keys.append(key)}
   timeout=Double(a.opt("--timeout") ?? "60") ?? 60
  }
  static func readKey(_ k:String)->String{FileManager.default.fileExists(atPath:k) ? ((try? String(contentsOfFile:k,encoding:.utf8)) ?? "").trimmingCharacters(in:.whitespacesAndNewlines):k}
  static func validated(_ a:CLIArgs)throws->Settings{
   var s=Settings(args:a)
   if a.opt("--prefix") != nil && !s.simulate{throw CLIError.usage("--prefix is only allowed with --simulate")}
   if a.opt("--trust-key") != nil && !s.simulate{throw CLIError.usage("--trust-key is only allowed with --simulate")}
   for f in Updater.simulationFlags where f != "--simulate" && a.flags.contains(f) && !s.simulate{throw CLIError.usage("\(f) is only allowed with --simulate")}
   for o in Updater.simulationOptions where a.opt(o) != nil && !s.simulate{throw CLIError.usage("\(o) is only allowed with --simulate")}
   if let f=s.feedOverride{guard let u=URL(string:f),u.scheme=="https" || u.scheme=="file" else{throw CLIError.usage("--feed must be an https:// or file:// URL")}}
   guard s.timeout>=5 && s.timeout<=600 else{throw CLIError.usage("--timeout must be 5–600 s")}
   if s.simulate{
    guard let p=a.opt("--prefix") else{throw CLIError.usage("--simulate needs --prefix <dir> (a directory containing \(Updater.simulationMarker))")}
    s.prefix=try Updater.simulationPrefix(p)
   }
   return s
  }
  var home:URL{FileManager.default.homeDirectoryForCurrentUser}
  var app:URL{prefix.appendingPathComponent("Thermo.app")}
  var stateDir:URL{simulate ? prefix.appendingPathComponent(".thermo-updates"):home.appendingPathComponent("Library/Caches/cz.sgdovin.Thermo/Updates")}
  var backupDir:URL{simulate ? prefix.appendingPathComponent(".thermo-backup"):home.appendingPathComponent("Library/Caches/ThermoBuildTests")}
  var previous:URL{backupDir.appendingPathComponent("Thermo-previous.app")}
  /// Where the root helpers live (simulation: plain files under <prefix>/root).
  var helperRoot:String{simulate ? prefix.appendingPathComponent("root").path:Updater.rootDir}
  var log:URL{simulate ? stateDir.appendingPathComponent("update.log"):home.appendingPathComponent("Library/Logs/Thermo/update.log")}
  var envelopeURL:URL?{feed?.appendingPathComponent(UpdateFeed.entryPoint)}
  var journalURL:URL{stateDir.appendingPathComponent("state.json")}
  var policyURL:URL{stateDir.appendingPathComponent("policy.json")}
  var lockURL:URL{stateDir.appendingPathComponent("update.lock")}
  var runsDir:URL{stateDir.appendingPathComponent("runs")}
  var stagedDir:URL{stateDir.appendingPathComponent("staged")}
  var txnDir:URL{stateDir.appendingPathComponent("txn")}
  var failedDir:URL{stateDir.appendingPathComponent("failed")}
  var lastCheckURL:URL{stateDir.appendingPathComponent("last-check.json")}
  var labelPrefix:String{simulate ? "cz.sgdovin.Thermo.updater-sim.":"cz.sgdovin.Thermo.updater."}
 }

 // MARK: - simulation safety

 /// Real path of a dedicated simulation root: it must exist, carry the marker file and must not be,
 /// contain or lie inside a production location (checked by inode, so symlinks and firmlinks such
 /// as /System/Volumes/Data/Applications are caught too).
 static func simulationPrefix(_ raw:String)throws->URL{
  let expanded=(raw as NSString).expandingTildeInPath
  guard let rp=realpath(expanded,nil) else{throw CLIError.usage("--prefix \(raw) does not exist")}
  let real=String(cString:rp);free(rp)
  let home=FileManager.default.homeDirectoryForCurrentUser.path
  func id(_ p:String)->(dev_t,ino_t)?{var st=stat();return stat(p,&st)==0 ? (st.st_dev,st.st_ino):nil}
  let inside=["/Applications","/System","/Library","/usr","/bin","/sbin","/opt","/private/etc",home+"/Applications",home+"/Library"].compactMap(id)
  let exact=["/",home,"/private","/private/var","/private/tmp","/Users","/Volumes"].compactMap(id)
  var p=real
  while true{
   if let i=id(p){
    if inside.contains(where:{$0==i}){throw CLIError.usage("--prefix \(real) is inside a production location (\(p)); use a dedicated directory such as one from mktemp -d")}
    if p==real,exact.contains(where:{$0==i}){throw CLIError.usage("--prefix \(real) is not a dedicated simulation directory")}
   }
   if p=="/"{break}
   p=(p as NSString).deletingLastPathComponent;if p.isEmpty{p="/"}
  }
  var st=stat()
  guard lstat(real+"/"+simulationMarker,&st)==0,st.st_mode & S_IFMT==S_IFREG,st.st_uid==getuid() else{
   throw CLIError.usage("--prefix \(real) is not marked as a simulation root: create it with  touch '\(real)/\(simulationMarker)'")
  }
  for name in ["Thermo.app",".thermo-updates",".thermo-backup","root"]{
   if lstat(real+"/"+name,&st)==0,st.st_mode & S_IFMT==S_IFLNK{throw CLIError.usage("\(real)/\(name) is a symlink; refusing to simulate")}
  }
  if lstat(real+"/Thermo.app",&st)==0,let ap=realpath(real+"/Thermo.app",nil){
   let appReal=String(cString:ap);free(ap)
   if let a=id(appReal),let prod=id(productionApp),a==prod{throw CLIError.usage("\(real)/Thermo.app is the installed app")}
  }
  return URL(fileURLWithPath:real)
 }

 // MARK: - shared plumbing

 static func bundleVersion(_ app:URL)->InstalledVersion?{
  guard let info=NSDictionary(contentsOf:app.appendingPathComponent("Contents/Info.plist")) as? [String:Any],
        let b=(info["CFBundleVersion"] as? String).flatMap(Int.init) else{return nil}
  return InstalledVersion(version:info["CFBundleShortVersionString"] as? String ?? "?",build:b)
 }
 static func log(_ s:Settings,_ line:String){
  let f=ISO8601DateFormatter(),text="\(f.string(from:Date())) [\(getpid())] \(line)\n"
  try? FileManager.default.createDirectory(at:s.log.deletingLastPathComponent(),withIntermediateDirectories:true)
  if let h=try? FileHandle(forWritingTo:s.log){h.seekToEndOfFile();h.write(Data(text.utf8));try? h.close()}else{try? Data(text.utf8).write(to:s.log)}
 }
 static func readJSON(_ u:URL)->[String:Any]?{(try? Data(contentsOf:u)).flatMap{try? JSONSerialization.jsonObject(with:$0)} as? [String:Any]}
 static func writeJSON(_ o:[String:Any],_ u:URL){
  try? FileManager.default.createDirectory(at:u.deletingLastPathComponent(),withIntermediateDirectories:true)
  if let d=try? JSONSerialization.data(withJSONObject:Out.plain(o),options:[.sortedKeys,.prettyPrinted,.withoutEscapingSlashes]){try? UpdateTransaction.writeDurably(d,to:u)}
 }
 static func lastCheck(_ s:Settings=Settings(args:CLIArgs()))->[String:Any]?{readJSON(s.lastCheckURL)}
 static func lastResult(_ s:Settings=Settings(args:CLIArgs()))->[String:Any]?{readJSON(s.journalURL)}
 static func loadPolicy(_ s:Settings)->UpdatePolicy{(try? Data(contentsOf:s.policyURL)).flatMap{try? JSONDecoder().decode(UpdatePolicy.self,from:$0)} ?? UpdatePolicy()}
 static func savePolicy(_ s:Settings,_ p:UpdatePolicy){
  let e=JSONEncoder();e.outputFormatting=[.prettyPrinted,.sortedKeys]
  try? FileManager.default.createDirectory(at:s.stateDir,withIntermediateDirectories:true)
  if let d=try? e.encode(p){try? UpdateTransaction.writeDurably(d,to:s.policyURL)}
 }
 static func prepareState(_ s:Settings)throws{
  for d in [s.stateDir,s.runsDir,s.stagedDir,s.txnDir,s.failedDir,s.backupDir]{try FileManager.default.createDirectory(at:d,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700])}
 }
 /// The coordinator's lock. nil = held by someone else.
 static func tryLock(_ s:Settings)throws->Int32?{
  try prepareState(s)
  let fd=open(s.lockURL.path,O_CREAT|O_RDWR|O_NOFOLLOW|O_CLOEXEC,0o600)
  guard fd>=0 else{throw CLIError.failed("cannot open \(s.lockURL.path)",ExitCode.failure)}
  if flock(fd,LOCK_EX|LOCK_NB)==0{return fd}
  close(fd);return nil
 }
 static func probeLock(_ s:Settings)throws{
  guard let fd=try tryLock(s) else{throw CLIError.failed("another update, rollback or recovery is in progress (see 'thermo update status')",ExitCode.busy)}
  close(fd)
 }
 static func pendingJournal(_ s:Settings)->UpdateJournal?{UpdateTransaction.load(s.journalURL).flatMap{$0.pending ? $0:nil}}
 static func installedHelpers(_ s:Settings)->HelperPair?{
  guard let t=ThermoCommands.fileHash(s.helperRoot+"/thermo-trace"),let a=ThermoCommands.fileHash(s.helperRoot+"/thermo-agent") else{return nil}
  return HelperPair(trace:t,agent:a)
 }
 static func appHelpers(_ app:URL)->HelperPair?{
  guard let t=ThermoCommands.fileHash(app.path+"/Contents/Helpers/thermo-trace"),let a=ThermoCommands.fileHash(app.path+"/Contents/Helpers/thermo-agent") else{return nil}
  return HelperPair(trace:t,agent:a)
 }

 // MARK: - capped transfers

 /// Streams `url` with a byte cap (cancelled as soon as it is exceeded, including an announced
 /// Content-Length) and an overall deadline. Writes to `file` when given (removed on any failure),
 /// otherwise returns the bytes.
 final class Transfer:NSObject,URLSessionDataDelegate,@unchecked Sendable {
  let max:Int64,file:FileHandle?
  var data=Data(),count:Int64=0,failure:Error?
  let done=DispatchSemaphore(value:0)
  init(max:Int64,file:FileHandle?){self.max=max;self.file=file}
  func urlSession(_ session:URLSession,dataTask:URLSessionDataTask,didReceive response:URLResponse,completionHandler:@escaping(URLSession.ResponseDisposition)->Void){
   if let h=response as? HTTPURLResponse,h.statusCode != 200{failure=CLIError.failed("HTTP \(h.statusCode) for \(response.url?.absoluteString ?? "")",ExitCode.feedUnavailable);completionHandler(.cancel);return}
   if response.expectedContentLength>max{failure=CLIError.failed("\(response.url?.lastPathComponent ?? "response") announces \(response.expectedContentLength) bytes (limit \(max))",ExitCode.verificationFailed);completionHandler(.cancel);return}
   completionHandler(.allow)
  }
  func urlSession(_ session:URLSession,dataTask:URLSessionDataTask,didReceive chunk:Data){
   count+=Int64(chunk.count)
   if count>max{if failure==nil{failure=CLIError.failed("\(dataTask.originalRequest?.url?.lastPathComponent ?? "response") exceeds \(max) bytes",ExitCode.verificationFailed)};dataTask.cancel();return}
   if let file{do{try file.write(contentsOf:chunk)}catch{failure=error;dataTask.cancel()}}else{data.append(chunk)}
  }
  func urlSession(_ session:URLSession,task:URLSessionTask,didCompleteWithError error:Error?){
   if failure==nil,let error{failure=CLIError.failed("transfer failed: \(error.localizedDescription)",ExitCode.feedUnavailable)}
   done.signal()
  }
 }
 static func transfer(_ url:URL,max:Int64,to file:URL?=nil,deadline:Double)throws->Data{
  var handle:FileHandle?
  if let file{
   try? FileManager.default.removeItem(at:file)
   guard FileManager.default.createFile(atPath:file.path,contents:nil,attributes:[.posixPermissions:0o600]) else{throw CLIError.failed("cannot create \(file.path)",ExitCode.failure)}
   handle=try FileHandle(forWritingTo:file)
  }
  defer{try? handle?.close()}
  do{
   switch url.scheme{
   case "file":
    let fd=open(url.path,O_RDONLY|O_NONBLOCK|O_CLOEXEC)
    guard fd>=0 else{throw CLIError.failed("cannot open \(url.path)",ExitCode.feedUnavailable)}
    let h=FileHandle(fileDescriptor:fd,closeOnDealloc:true)
    var st=stat();guard fstat(fd,&st)==0,st.st_mode & S_IFMT==S_IFREG else{throw CLIError.failed("\(url.path) is not a regular file",ExitCode.feedUnavailable)}
    var data=Data(),n:Int64=0,started=Date()
    while let chunk=try h.read(upToCount:1<<20),!chunk.isEmpty{
     n+=Int64(chunk.count)
     guard n<=max else{throw CLIError.failed("\(url.lastPathComponent) exceeds \(max) bytes",ExitCode.verificationFailed)}
     guard Date().timeIntervalSince(started)<deadline else{throw CLIError.failed("\(url.lastPathComponent): deadline of \(Int(deadline)) s exceeded",ExitCode.feedUnavailable)}
     if let handle{try handle.write(contentsOf:chunk)}else{data.append(chunk)}
    }
    started=Date();return data
   case "https":
    let t=Transfer(max:max,file:handle)
    let cfg=URLSessionConfiguration.ephemeral;cfg.timeoutIntervalForRequest=30;cfg.timeoutIntervalForResource=deadline;cfg.requestCachePolicy = .reloadIgnoringLocalCacheData;cfg.urlCache=nil
    cfg.httpAdditionalHeaders=["User-Agent":"Thermo-Updater"]
    let session=URLSession(configuration:cfg,delegate:t,delegateQueue:nil)
    defer{session.invalidateAndCancel()}
    let task=session.dataTask(with:url);task.resume()
    if t.done.wait(timeout:.now()+deadline+5) == .timedOut{task.cancel();throw CLIError.failed("\(url.lastPathComponent): deadline of \(Int(deadline)) s exceeded",ExitCode.feedUnavailable)}
    if let f=t.failure{throw f}
    return t.data
   default:throw CLIError.usage("feed URLs must be file:// or https:// (got \(url.scheme ?? "none"))")
   }
  }catch{
   try? handle?.close();handle=nil
   if let file{try? FileManager.default.removeItem(at:file)}
   throw error
  }
 }

 // MARK: - check

 struct Check {
  var installed:InstalledVersion
  var manifest:UpdateManifest
  var decision:UpdateDecision
  var envelopeURL:URL
  var envelope:Data
  var offered:String{"\(manifest.version) (build \(manifest.build))"}
 }
 static func check(_ s:Settings,allowQuarantined:Bool=false)throws->Check{
  guard let url=s.envelopeURL else{throw CLIError.failed("updates are not configured: no feed URL (use --feed, or: defaults write cz.sgdovin.Thermo updateFeedURL <url>)",ExitCode.notConfigured)}
  guard !s.keys.isEmpty else{throw CLIError.failed("updates are not configured: this build embeds no trusted update key (Config/UpdatePublicKeys.txt)",ExitCode.notConfigured)}
  let installed=bundleVersion(s.app) ?? (s.simulate ? nil:bundleVersion(Bundle.main.bundleURL))
  guard let installed else{throw CLIError.failed("no Thermo.app in \(s.prefix.path)",ExitCode.failure)}
  let bytes:Data
  do{bytes=try transfer(url,max:Int64(UpdateEnvelope.maxBytes),deadline:30)}
  catch let e as CLIError{throw e}catch{throw CLIError.failed("cannot fetch \(url.absoluteString): \(error.localizedDescription)",ExitCode.feedUnavailable)}
  let m=try UpdateSignature.open(envelope:bytes,trustedKeys:s.keys)
  var policy=loadPolicy(s)
  let decision=UpdateDecision.evaluate(m,installed:installed,policy:policy,os:ProcessInfo.processInfo.operatingSystemVersion,allowQuarantined:allowQuarantined)
  if case .staleFeed=decision{}else{policy.see(m.build);savePolicy(s,policy)}
  let c=Check(installed:installed,manifest:m,decision:decision,envelopeURL:url,envelope:bytes)
  writeJSON(["checkedAt":ISO8601DateFormatter().string(from:Date()),"status":decision.name,"installed":"\(installed.version) (build \(installed.build))","available":c.offered,"version":m.version,"build":m.build,"notes":m.notes,"feed":url.absoluteString],s.lastCheckURL)
  return c
 }
 static func explain(_ c:Check)->String{
  switch c.decision{
  case .available:return "Update available."
  case .upToDate:return "Up to date."
  case .downgradeRefused:return "The feed offers an older build; downgrades are refused (use 'thermo update rollback')."
  case .requiresNewerOS(let v):return "The update requires macOS \(v) or newer."
  case .inconsistentVersion:return "Refused: a higher build with a lower version (publisher error)."
  case .staleFeed(let b):return "Refused: the feed offers build \(c.manifest.build) but already offered build \(b) (replayed or rolled-back feed)."
  case .quarantined:return "Build \(c.manifest.build) failed its health check here or was rolled back; it is not offered again (thermo update apply --allow-quarantined to retry)."
  }
 }
 static func exitCode(_ d:UpdateDecision)->Int32{
  switch d{case .available:return ExitCode.updateAvailable;case .inconsistentVersion,.staleFeed:return ExitCode.verificationFailed;default:return ExitCode.ok}
 }

 // MARK: - staging (download → verify → unpack → verify bundle)

 struct Staged{var app:URL;var dir:URL;var envelope:URL}
 static func stage(_ s:Settings,_ c:Check,say:(String)->Void)throws->Staged{
  let m=c.manifest,dir=s.stagedDir.appendingPathComponent(String(m.build))
  try? FileManager.default.removeItem(at:dir)
  try FileManager.default.createDirectory(at:dir,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700])
  let envelope=dir.appendingPathComponent("envelope.json");try c.envelope.write(to:envelope)
  guard let zipURL=URL(string:m.url,relativeTo:c.envelopeURL)?.absoluteURL,zipURL.scheme==c.envelopeURL.scheme || zipURL.scheme=="https" else{throw UpdateError.invalidManifest("bad url")}
  let zip=dir.appendingPathComponent("Thermo-\(m.version)-\(m.build).zip")
  say("Downloading \(zipURL.absoluteString) (\(m.size) bytes)");log(s,"download \(zipURL.absoluteString)")
  _=try transfer(zipURL,max:m.size,to:zip,deadline:max(300,Double(m.size)/250_000))
  try UpdateArchive.verify(zip,manifest:m);say("Archive size and SHA-256 verified");log(s,"archive verified sha256=\(m.sha256)")
  let unpacked=dir.appendingPathComponent("unpacked")
  let u=BoundedProcess.run("/usr/bin/ditto",["-x","-k",zip.path,unpacked.path],timeout:300)
  guard u.ok else{throw UpdateError.bundleMismatch("unzip failed: "+u.output)}
  try? FileManager.default.removeItem(at:zip)
  let items=try FileManager.default.contentsOfDirectory(atPath:unpacked.path).filter{$0 != "__MACOSX"}
  guard items==["Thermo.app"] else{throw UpdateError.bundleMismatch("archive must contain only Thermo.app (has \(items))")}
  let app=unpacked.appendingPathComponent("Thermo.app")
  try verifyBundle(app,manifest:m)
  say("Bundle \(m.version) (build \(m.build)) verified: identity, version, code signature, helpers, update keys");log(s,"bundle verified")
  return Staged(app:app,dir:dir,envelope:envelope)
 }
 static func verifyBundle(_ app:URL,manifest m:UpdateManifest)throws{
  var st=stat();guard lstat(app.path,&st)==0,st.st_mode & S_IFMT==S_IFDIR else{throw UpdateError.bundleMismatch("Thermo.app is not a directory")}
  guard let info=NSDictionary(contentsOf:app.appendingPathComponent("Contents/Info.plist")) as? [String:Any],info["CFBundleIdentifier"] as? String==bundleID else{throw UpdateError.bundleMismatch("bundle identifier")}
  guard bundleVersion(app)==InstalledVersion(version:m.version,build:m.build) else{throw UpdateError.bundleMismatch("Info.plist version/build differ from the manifest")}
  guard (info["ThermoSourceRevision"] as? String)==m.source.revision else{throw UpdateError.bundleMismatch("source revision differs from the manifest")}
  // The new build must trust update keys itself (exactly the set the manifest declares), or it could never update again.
  let embedded=(info["ThermoUpdatePublicKeys"] as? [String]) ?? []
  guard !embedded.isEmpty,embedded==m.keys else{throw UpdateError.bundleMismatch("embedded update keys differ from the manifest")}
  let cs=BoundedProcess.run("/usr/bin/codesign",["--verify","--deep","--strict",app.path],timeout:120)
  guard cs.ok else{throw UpdateError.bundleMismatch("codesign --verify failed: "+cs.output)}
  guard appHelpers(app)==m.helpers.pair else{throw UpdateError.bundleMismatch("helper hashes differ from the manifest")}
  guard FileManager.default.isExecutableFile(atPath:app.path+"/Contents/Helpers/thermo-update-root") else{throw UpdateError.bundleMismatch("bundle has no thermo-update-root")}
 }

 // MARK: - root installer

 static func simRootBinary(_ s:Settings)->String{
  let candidates=[s.helperRoot+"/thermo-update-root",Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/thermo-update-root").path,
                  URL(fileURLWithPath:CommandLine.arguments[0]).resolvingSymlinksInPath().deletingLastPathComponent().appendingPathComponent("thermo-update-root").path]
  return candidates.first{FileManager.default.isExecutableFile(atPath:$0)} ?? candidates[0]
 }
 /// Simulation stand-in for /Library/PrivilegedHelperTools/cz.sgdovin.Thermo: marker and, for
 /// update/rollback runs (seed), keys and on first use the helpers of the simulated installed app —
 /// what a real Mac has after install-local. Local installs and recovery never seed: there the root
 /// state is exactly what the transactions made it (it is compared with the state before).
 static func prepareSimulationRoot(_ s:Settings,seed:Bool=true)throws{
  let r=URL(fileURLWithPath:s.helperRoot),fm=FileManager.default
  try fm.createDirectory(at:r,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700])
  let marker=r.appendingPathComponent(simulationMarker)
  if !fm.fileExists(atPath:marker.path){fm.createFile(atPath:marker.path,contents:Data(),attributes:[.posixPermissions:0o600])}
  guard seed else{return}
  let keys=r.appendingPathComponent("update-keys.txt")
  if !fm.fileExists(atPath:keys.path){fm.createFile(atPath:keys.path,contents:Data((s.keys.joined(separator:"\n")+"\n").utf8),attributes:[.posixPermissions:0o644])}
  for name in ["thermo-trace","thermo-agent"]{
   let dst=r.appendingPathComponent(name),src=s.app.appendingPathComponent("Contents/Helpers/"+name)
   if !fm.fileExists(atPath:dst.path),fm.fileExists(atPath:src.path){try fm.copyItem(at:src,to:dst)}
  }
 }
 struct RootCall{var result:BoundedProcess.Result;var manual:String}
 /// Simulated sudo policy (simulation only):
 ///  "rule"   a sudoers NOPASSWD rule for the root installer (the supported configuration);
 ///  "none"   no rule, no ticket (--test-no-sudo);
 ///  "ticket" no rule, but a cached sudo ticket that is valid now and expires after two privileged
 ///           calls (--test-sudo-ticket-only), i.e. after preflight + install, before a rollback.
 /// Real calls always run `sudo -k -n`, which ignores cached tickets, so only a rule authorises them.
 /// --test-sudo-honour-ticket emulates the round-2 behaviour (`sudo -n`, ticket accepted) to show
 /// why: with a ticket the helpers get installed and the rollback then fails (exit 16).
 nonisolated(unsafe) static var simSudo="rule"
 nonisolated(unsafe) static var simHonourTicket=false
 nonisolated(unsafe) static var simTicketCalls=2
 /// A transaction that changes root helpers needs root for the install AND for a possible rollback.
 /// Both run `sudo -k -n <root installer>`: cached sudo tickets are ignored, so the preflight succeeds
 /// only if a sudoers rule allows the root installer without a password, and that rule cannot expire
 /// halfway through the transaction. Checked in the process that runs the transaction, before any
 /// change; matching helper hashes are not enough.
 static func requireRootAuthorisation(_ s:Settings,_ o:RunOptions,why:String)throws{
  if !s.simulate && !rootInstallerTrusted(){
   throw CLIError.failed("\(why), but the root-owned installer \(rootInstaller) is not installed. Run Tools/install-local.sh once on this Mac, then rerun.",ExitCode.rootStepRequired)
  }
  let pre=root(s,["preflight"],timeout:30)
  guard pre.result.ok else{
   log(s,"root preflight failed: \(pre.result.output)")
   throw CLIError.failed("""
    \(why), and no sudoers rule lets \(rootInstaller) run without a password ('sudo -k -n … preflight' failed; a cached sudo ticket does not count, because it could expire before a rollback). Nothing was changed.
    Install the rule once: rerun Tools/install-local.sh and accept the sudoers rule (or THERMO_INSTALL_SUDOERS=1), see Docs/UPDATES.md, "Root installer".
    """,ExitCode.rootStepRequired)
  }
 }
 static func root(_ s:Settings,_ args:[String],env:[String:String]=[:],timeout:Double=240)->RootCall{
  let manual="sudo "+([rootInstaller]+args).map(shellQuote).joined(separator:" ")
  if s.simulate{
   let denied=RootCall(result:.init(status:1,output:"sudo: a password is required (simulated)",timedOut:false),manual:manual+" (simulation)")
   switch simSudo{
   case "none":return denied
   case "ticket":
    // `sudo -k -n` ignores the ticket; only the emulated old behaviour uses it while it lasts.
    guard simHonourTicket,simTicketCalls>0 else{return denied}
    simTicketCalls-=1
   default:break
   }
   var e=["PATH":"/usr/bin:/bin:/usr/sbin:/sbin"];e.merge(env){$1}
   return RootCall(result:BoundedProcess.run(simRootBinary(s),args+["--sim-root",s.helperRoot],timeout:timeout,environment:e),manual:manual+" (simulation)")
  }
  return RootCall(result:BoundedProcess.run("/usr/bin/sudo",["-k","-n",rootInstaller]+args,timeout:timeout,environment:["PATH":"/usr/bin:/bin:/usr/sbin:/sbin"]),manual:manual)
 }
 static func applySimSudo(_ s:Settings,_ o:RunOptions){
  guard s.simulate else{return}
  simSudo=o.noSudo ? "none":o.ticketOnly ? "ticket":"rule";simHonourTicket=o.honourTicket;simTicketCalls=2
 }
 static func shellQuote(_ s:String)->String{s.allSatisfy{$0.isLetter || $0.isNumber || "-_./=:".contains($0)} ? s:"'"+s.replacingOccurrences(of:"'",with:"'\\''")+"'"}
 /// The supported configuration for helper-changing updates: a sudoers rule that allows exactly the
 /// root installer without a password (checked with `sudo -k -n`, so a cached ticket does not count).
 static func rootRuleInstalled()->Bool{
  rootInstallerTrusted() && BoundedProcess.run("/usr/bin/sudo",["-k","-n",rootInstaller,"preflight"],timeout:15,environment:["PATH":"/usr/bin:/bin:/usr/sbin:/sbin"]).ok
 }
 /// nil when both root collectors (trace and power LaunchDaemons for this user) are running.
 /// Simulation: the simulated root installer's persistent daemon state.
 static func collectorProblem(_ s:Settings)->String?{
  if s.simulate{
   guard installedHelpers(s) != nil else{return "collector helpers are not installed"}
   let state=((try? String(contentsOfFile:s.helperRoot+"/daemons",encoding:.utf8)) ?? "running").trimmingCharacters(in:.whitespacesAndNewlines)
   return state=="stopped" ? "collectors are stopped":nil
  }
  for mode in ["trace","power"]{
   let r=BoundedProcess.run("/bin/launchctl",["print","system/cz.sgdovin.Thermo.\(mode).\(getuid())"],timeout:15)
   guard r.ok else{return "\(mode) collector is not loaded"}
   guard r.output.contains("state = running") else{return "\(mode) collector is not running"}
  }
  return nil
 }
 /// Before a transaction: stopped collectors are reconciled through the root installer
 /// (restore-helpers of the active pair restarts them) when the sudoers rule allows it; otherwise the
 /// Mac is degraded and the update refuses with exit 17, changing nothing.
 static func ensureCollectors(_ s:Settings,say:(String)->Void)throws{
  guard let problem=collectorProblem(s) else{return}
  say("Collectors not healthy (\(problem)); restarting them through \(rootInstaller)")
  log(s,"collectors: \(problem); reconciling")
  if let pair=installedHelpers(s),root(s,["preflight"],timeout:30).result.ok{
   let r=root(s,["restore-helpers","--trace-sha",pair.trace,"--agent-sha",pair.agent,"--uid",String(getuid())])
   log(s,"reconcile: exit \(r.result.status) \(r.result.output.trimmingCharacters(in:.whitespacesAndNewlines))")
   if r.result.ok,collectorProblem(s)==nil{say("Collectors restarted");return}
  }
  throw CLIError.failed("the root collectors are not healthy (\(problem)) and could not be restarted (that needs the sudoers rule for \(rootInstaller); Tools/install-local.sh offers it, or run: sudo \(rootInstaller) restore-helpers …). Nothing was changed.",ExitCode.degraded)
 }
 static func rootInstallerTrusted()->Bool{
  var st=stat()
  return lstat(rootInstaller,&st)==0 && st.st_mode & S_IFMT==S_IFREG && st.st_uid==0 && st.st_mode & 0o022==0
 }

 // MARK: - live effects (launchd, health check, root installer)

 final class LiveEffects:UpdateEffects {
  let s:Settings,o:RunOptions
  /// The build being installed; test hooks (--test-fail-health/-health-hang/-health-delay) affect only it.
  let newBuild:Int?
  /// Local install: a bundle whose staged root tools (install-bootstrap.sh --restore) can restore
  /// helpers even without the root installer, using the terminal's sudo authorisation.
  let localBundle:String?
  /// Local install transaction: its id (tags the root-file backup), work directory (markers) and
  /// the root files before it.
  struct LocalTxn{var id:String;var work:URL;var rootFilesBefore:[String:String]?}
  let localTxn:LocalTxn?
  init(_ s:Settings,_ o:RunOptions,newBuild:Int?=nil,localBundle:String?=nil,localTxn:LocalTxn?=nil){self.s=s;self.o=o;self.newBuild=newBuild;self.localBundle=localBundle;self.localTxn=localTxn}
  var uid:String{String(getuid())}
  func log(_ line:String){Updater.log(s,"[\(o.runID.prefix(8))] "+line)}
  func stopAgent()throws{
   if s.simulate{log("simulate: skip launchctl bootout / process stop");return}
   _=BoundedProcess.run("/bin/launchctl",["bootout","gui/\(uid)/\(ThermoCommands.agentLabel)"],timeout:30)
   // Other Thermo GUI instances must not keep the old bundle mapped. CLI invocations (a subcommand
   // word as first argument, e.g. this coordinator or the waiting client) are left alone.
   let ps=BoundedProcess.run("/bin/ps",["-axo","pid=,args="],timeout:10).output
   var victims:[pid_t]=[]
   for line in ps.split(separator:"\n"){
    let t=line.trimmingCharacters(in:.whitespaces);guard let sp=t.firstIndex(of:" "),let pid=pid_t(t[..<sp]) else{continue}
    let args=String(t[t.index(after:sp)...])
    guard let r=args.range(of:"/Thermo.app/Contents/MacOS/Thermo"),pid != getpid(),pid != o.keepPID else{continue}
    let rest=args[r.upperBound...]
    guard rest.isEmpty || rest.hasPrefix(" -") else{continue}
    victims.append(pid)
   }
   for p in victims{kill(p,SIGTERM)}
   for _ in 0..<20{if victims.allSatisfy({kill($0,0) != 0}){break};usleep(250_000)}
   for p in victims where kill(p,0)==0{kill(p,SIGKILL)}
  }
  func startAgent()throws{
   if s.simulate{log("simulate: skip WidgetKit, LaunchServices and launchctl");return}
   let dest=s.app.path,label=ThermoCommands.agentLabel
   let widgets=BoundedProcess.run("/usr/bin/pgrep",["-f","^\(dest)/Contents/PlugIns/ThermoWidgets[.]appex/Contents/MacOS/ThermoWidgets([[:space:]]|$)"],timeout:10)
   for p in widgets.output.split(separator:"\n").compactMap({pid_t($0)}){kill(p,SIGTERM)}
   let agent=s.home.appendingPathComponent("Library/LaunchAgents/\(label).plist")
   if !FileManager.default.fileExists(atPath:agent.path) || o.mode=="install-local"{
    try FileManager.default.createDirectory(at:agent.deletingLastPathComponent(),withIntermediateDirectories:true)
    let job:[String:Any]=["Label":label,"ProgramArguments":[dest+"/Contents/MacOS/Thermo","--background","--no-widgets"],"RunAtLoad":true,"KeepAlive":false,"ProcessType":"Interactive","LimitLoadToSessionType":"Aqua"]
    try PropertyListSerialization.data(fromPropertyList:job,format:.xml,options:0).write(to:agent,options:.atomic)
    chmod(agent.path,0o600)
   }
   _=BoundedProcess.run("/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister",["-f",dest],timeout:60)
   if o.noStart{log("--no-start: LaunchAgent written, not started");return}
   _=BoundedProcess.run("/bin/launchctl",["enable","gui/\(uid)/\(label)"],timeout:15)
   if !BoundedProcess.run("/bin/launchctl",["bootstrap","gui/\(uid)",agent.path],timeout:30).ok{sleep(1);_=BoundedProcess.run("/bin/launchctl",["bootstrap","gui/\(uid)",agent.path],timeout:30)}
   _=BoundedProcess.run("/bin/launchctl",["kickstart","gui/\(uid)/\(label)"],timeout:30)
  }
  /// Every subprocess has a hard deadline and is killed with its process group on timeout.
  func health(_ want:InstalledVersion)->String?{
   let dest=s.app.path
   guard Updater.bundleVersion(s.app)?.build==want.build else{return "Info.plist build is \(Updater.bundleVersion(s.app)?.build ?? 0), expected \(want.build)"}
   let cs=BoundedProcess.run("/usr/bin/codesign",["--verify","--deep","--strict",dest],timeout:120)
   guard cs.ok else{return cs.timedOut ? "codesign --verify timed out":"code signature invalid"}
   let limit=min(30,s.timeout),testing=newBuild != nil && want.build==newBuild
   let v=o.healthHang && testing ? BoundedProcess.run("/bin/sh",["-c","/bin/sleep 7777 & /bin/sleep 7777; wait"],timeout:limit)
                      : BoundedProcess.run(dest+"/Contents/MacOS/Thermo",["version","--json"],timeout:limit)
   guard !v.timedOut else{return "'Thermo version --json' did not finish within \(Int(limit)) s (killed)"}
   guard v.ok,let d=v.output.data(using:.utf8),let j=try? JSONSerialization.jsonObject(with:d) as? [String:Any],(j["build"] as? Int)==want.build else{return "binary does not report build \(want.build)"}
   if o.healthDelay>0 && testing{log("test: holding the health check for \(o.healthDelay) s");Thread.sleep(forTimeInterval:o.healthDelay)}
   if o.failHealth && testing{return "failure injected (--test-fail-health)"}
   // The root collectors must run, whether or not this transaction changed the helpers.
   if let p=Updater.collectorProblem(s){return "collectors: \(p)"}
   if s.simulate || o.noStart{return nil}
   let deadline=Date().addingTimeInterval(s.timeout)
   var pid:Int32?
   while Date()<deadline{
    let st=ThermoCommands.agentState()
    if st.running,let p=st.pid{pid=Int32(p);break}
    usleep(500_000)
   }
   guard let pid else{return "agent not running within \(Int(s.timeout)) s"}
   let comm=BoundedProcess.run("/bin/ps",["-o","comm=","-p",String(pid)],timeout:10).output.trimmingCharacters(in:.whitespacesAndNewlines)
   guard comm==dest+"/Contents/MacOS/Thermo" else{return "agent pid \(pid) runs '\(comm)'"}
   sleep(5) // must survive start-up (instance lock, config load, sensors)
   guard kill(pid,0)==0 else{return "agent pid \(pid) exited during start-up"}
   log("health: build \(want.build), agent pid \(pid) running")
   return nil
  }
  var rootEnv:[String:String]{
   var e:[String:String]=[:]
   if !o.rootFail.isEmpty{e["THERMO_SIM_ROOT_FAIL"]=o.rootFail}
   return e
  }
  /// The simulated root crash (--test-root-crash) hits only the forward helper step, so the
  /// rollback that follows shows whether the interrupted root operation left the old pair restorable.
  var rootInstallEnv:[String:String]{var e=rootEnv;if !o.rootCrash.isEmpty{e["THERMO_SIM_ROOT_CRASH"]=o.rootCrash};return e}
  /// Runs the local install's ONE root step (install-bootstrap.sh from `bundle`) with `sudo -n`
  /// (simulation: directly, with --sim). Returns the result.
  func bootstrap(_ bundle:String,_ args:[String],forward:Bool=true)->BoundedProcess.Result{
   let script=bundle+"/Contents/Resources/install-bootstrap.sh"
   if s.simulate{
    if Updater.simSudo != "rule"{return .init(status:1,output:"sudo: a password is required (simulated)",timedOut:false)}
    var e=ProcessInfo.processInfo.environment;e.merge(forward ? rootInstallEnv:rootEnv){$1}
    if forward && !o.bootstrapFail.isEmpty{e["THERMO_BOOTSTRAP_FAIL"]=o.bootstrapFail}
    return BoundedProcess.run("/bin/zsh",["-f",script]+args+["--sim",s.prefix.path],timeout:300,environment:e)
   }
   guard let body=try? String(contentsOfFile:script,encoding:.utf8) else{return .init(status:1,output:"cannot read \(script)",timedOut:false)}
   return BoundedProcess.run("/usr/bin/sudo",["-n","/bin/zsh","-f","-c",body,"thermo-bootstrap"]+args,timeout:300,environment:["PATH":"/usr/bin:/bin:/usr/sbin:/sbin"])
  }
  func applyHelpers(_ j:UpdateJournal)throws{
   if j.origin=="local"{
    let work=URL(fileURLWithPath:j.swapTemp).deletingLastPathComponent()
    let app=j.candidate,keys=work.appendingPathComponent("update-keys.txt")
    // Durable marker BEFORE the root step: from now on an undo must go through --restore (root
    // files, sudoers and helpers), even if this process dies while the root step runs.
    try UpdateTransaction.writeDurably(Data(j.id.utf8),to:work.appendingPathComponent("root-step-attempt"))
    let embedded=(NSDictionary(contentsOfFile:app+"/Contents/Info.plist")?["ThermoUpdatePublicKeys"] as? [String]) ?? []
    try ("# Trusted Thermo update keys, installed by install-local from \(j.localSource ?? app)\n"+embedded.map{$0+"\n"}.joined()).write(to:keys,atomically:true,encoding:.utf8)
    func h(_ p:String)->String{ThermoCommands.fileHash(p) ?? ""}
    let r=bootstrap(app,["--bundle",app,"--trace-sha",h(app+"/Contents/Helpers/thermo-trace"),"--agent-sha",h(app+"/Contents/Helpers/thermo-agent"),
                         "--update-root-sha",h(app+"/Contents/Helpers/thermo-update-root"),"--collector-sha",h(app+"/Contents/Resources/install-collector.sh"),
                         "--keys",keys.path,"--keys-sha",h(keys.path),"--build",String(j.to.build),"--uid",uid,"--sudoers-user",o.sudoersUser,"--txn",j.id])
    if r.status==1,r.output.contains("a password is required"){
     // sudo refused before the script ran: the root step changed nothing.
     try? UpdateTransaction.writeDurably(Data(),to:work.appendingPathComponent("root-step-skipped"))
    }
    log("local root step: exit \(r.status) \(r.output.trimmingCharacters(in:.whitespacesAndNewlines).suffix(2000))")
    guard r.ok,let want=j.helpersAfter,Updater.installedHelpers(s)==want else{throw CLIError.failed("local root step failed (exit \(r.status)): \(r.output.trimmingCharacters(in:.whitespacesAndNewlines).suffix(600))",ExitCode.failure)}
    return
   }
   guard let want=j.helpersAfter else{return}
   // A rollback restores the root-owned previous pair; only an install brings new (signed) helpers.
   if j.mode == .rollback{
    if let problem=revertHelpers(to:want){throw CLIError.failed(problem,ExitCode.failure)}
    return
   }
   let app=URL(fileURLWithPath:j.candidate)
   let r=Updater.root(s,["install-helpers","--envelope",o.envelopePath,"--trace",app.path+"/Contents/Helpers/thermo-trace","--agent",app.path+"/Contents/Helpers/thermo-agent",
                         "--trace-sha",want.trace,"--agent-sha",want.agent,"--uid",uid],env:rootInstallEnv)
   log("root install-helpers: exit \(r.result.status) \(r.result.output.trimmingCharacters(in:.whitespacesAndNewlines))")
   guard r.result.ok,Updater.installedHelpers(s)==want else{throw CLIError.failed("root installer could not install the helpers (exit \(r.result.status)): \(r.result.output.trimmingCharacters(in:.whitespacesAndNewlines))",ExitCode.failure)}
  }
  func revertHelpers(to pair:HelperPair)->String?{
   if let lt=localTxn{return revertLocal(lt,pair)}
   // Nothing to restore (the pair is active and its collectors run): no root needed.
   if Updater.installedHelpers(s)==pair,Updater.collectorProblem(s)==nil{log("restore-helpers: pair already active and collectors running");return nil}
   // Local install: restore through a staged copy of the bundle's root tools (works even if the
   // root installer was never installed), with the terminal's sudo authorisation.
   if let b=localBundle,FileManager.default.fileExists(atPath:b+"/Contents/Resources/install-bootstrap.sh"){
    func h(_ p:String)->String{ThermoCommands.fileHash(p) ?? ""}
    let r=bootstrap(b,["--restore","--bundle",b,"--update-root-sha",h(b+"/Contents/Helpers/thermo-update-root"),"--collector-sha",h(b+"/Contents/Resources/install-collector.sh"),
                       "--trace-sha",pair.trace,"--agent-sha",pair.agent,"--uid",uid],forward:false)
    log("local restore-helpers: exit \(r.status) \(r.output.trimmingCharacters(in:.whitespacesAndNewlines).suffix(1000))")
    if r.ok,Updater.installedHelpers(s)==pair,Updater.collectorProblem(s)==nil{return nil}
   }
   let r=Updater.root(s,["restore-helpers","--trace-sha",pair.trace,"--agent-sha",pair.agent,"--uid",uid],env:rootEnv)
   log("root restore-helpers: exit \(r.result.status) \(r.result.output.trimmingCharacters(in:.whitespacesAndNewlines))")
   if r.result.ok,Updater.installedHelpers(s)==pair{return nil}
   return "root restore-helpers failed (exit \(r.result.status)); run: \(r.manual)"
  }
  /// Undo of a local install's root step. Once the root step may have run (durable attempt marker,
  /// not refused by sudo), only `install-bootstrap.sh --restore --txn <id>` can restore the complete
  /// previous root state (root installer, keys, collector script, sudoers rule) together with the
  /// helpers; success requires helpers, collectors AND root files to match the state before.
  func revertRootState()->String?{
   guard let lt=localTxn else{return nil}
   return revertLocal(lt,nil)
  }
  func revertLocal(_ lt:LocalTxn,_ pair:HelperPair?)->String?{
   let fm=FileManager.default
   let attempted=fm.fileExists(atPath:lt.work.appendingPathComponent("root-step-attempt").path) && !fm.fileExists(atPath:lt.work.appendingPathComponent("root-step-skipped").path)
   func coherent()->Bool{(pair==nil || (Updater.installedHelpers(s)==pair && Updater.collectorProblem(s)==nil)) && (lt.rootFilesBefore.map{Updater.rootFileHashes(s)==$0} ?? true)}
   if !attempted,coherent(){log("local undo: the root step never ran; nothing to restore");return nil}
   if let b=localBundle,fm.fileExists(atPath:b+"/Contents/Resources/install-bootstrap.sh"){
    func h(_ p:String)->String{ThermoCommands.fileHash(p) ?? ""}
    let r=bootstrap(b,["--restore","--bundle",b,"--update-root-sha",h(b+"/Contents/Helpers/thermo-update-root"),"--collector-sha",h(b+"/Contents/Resources/install-collector.sh"),
                       "--trace-sha",pair?.trace ?? "-","--agent-sha",pair?.agent ?? "-","--uid",uid,"--txn",lt.id],forward:false)
    log("local restore (root files, sudoers, helpers): exit \(r.status) \(r.output.trimmingCharacters(in:.whitespacesAndNewlines).suffix(1000))")
    if r.ok,coherent(){return nil}
   }
   // Without the terminal's sudo the helpers can at least be restored by rule, but the root files
   // cannot: stay pending until install-local runs again.
   if let pair{_=Updater.root(s,["restore-helpers","--trace-sha",pair.trace,"--agent-sha",pair.agent,"--uid",uid],env:rootEnv)}
   return "the local install's root step must be undone with sudo (root installer, trust keys, sudoers rule and helpers): run 'sudo -v', then Tools/install-local.sh again (it recovers first)"
  }
 }

 // MARK: - coordinator

 struct RunOptions {
  var mode="install"            // install | rollback | recover
  var runID=UUID().uuidString.lowercased()
  var expectBuild:Int?
  var expectCurrent:Int?
  var target:Int?
  var allowQuarantined=false
  var keepPID:Int32=0
  var faults=UpdateFaults()
  var faultText:String?
  var failHealth=false,healthHang=false,noSudo=false,ticketOnly=false,honourTicket=false,atomicSwap=true
  var healthDelay:Double=0
  var rootFail=""
  var rootCrash=""
  var label:String?
  var envelopePath=""
  // Local install (update _install-local)
  var localApp:String?
  var sudoersUser="-"
  var noRootStep=false,noStart=false
  var bootstrapFail=""
  init(){}
  init(args a:CLIArgs,mode:String)throws{
   self.mode=mode
   allowQuarantined=a.flags.contains("--allow-quarantined")
   failHealth=a.flags.contains("--test-fail-health");healthHang=a.flags.contains("--test-health-hang");noSudo=a.flags.contains("--test-no-sudo");ticketOnly=a.flags.contains("--test-sudo-ticket-only");honourTicket=a.flags.contains("--test-sudo-honour-ticket")
   atomicSwap = !a.flags.contains("--test-no-atomic-swap")
   rootFail=a.flags.contains("--test-root-fail-install") ? "install":a.flags.contains("--test-root-fail-restore") ? "restore":a.flags.contains("--test-root-fail-verify") ? "verify-after-install":""
   rootCrash=a.opt("--test-root-crash") ?? ""
   if let d=a.opt("--test-health-delay"){guard let v=Double(d),(0...600).contains(v) else{throw CLIError.usage("--test-health-delay needs 0–600 seconds")};healthDelay=v}
   if let f=a.opt("--test-inject"){guard let p=UpdateFaults.parse(f) else{throw CLIError.usage("--test-inject: crash-after:<step> or fail:<step>; steps: \(UpdateFaults.crashPoints.joined(separator:", "))")};faults=p;faultText=f}
   if let r=a.opt("--run-id"){guard r.count<=64,r.allSatisfy({$0.isLetter || $0.isNumber || $0=="-"}) else{throw CLIError.usage("bad --run-id")};runID=r}
   func int(_ k:String)throws->Int?{guard let v=a.opt(k) else{return nil};guard let n=Int(v),n>0 else{throw CLIError.usage("\(k) needs a build number")};return n}
   expectBuild=try int("--expect-build");expectCurrent=try int("--expect-current");target=try int("--to")
   keepPID=Int32(a.opt("--keep-pid") ?? "0") ?? 0
   localApp=a.opt("--app");sudoersUser=a.opt("--sudoers-user") ?? "-"
   noRootStep=a.flags.contains("--no-root-step");noStart=a.flags.contains("--no-start")
   bootstrapFail=a.opt("--test-bootstrap-fail") ?? ""
  }
  /// Arguments for `Thermo update _run` reproducing these options.
  func arguments(_ s:Settings)->[String]{
   var l=["update","_run","--run-id",runID,"--mode",mode,"--timeout",String(Int(s.timeout)),"--keep-pid",String(keepPID)]
   if let f=s.feedOverride{l+=["--feed",f]}
   if s.simulate{l+=["--simulate","--prefix",s.prefix.path];if let k=s.trustKeyArg{l+=["--trust-key",k]}}
   if let b=expectBuild{l+=["--expect-build",String(b)]};if let b=expectCurrent{l+=["--expect-current",String(b)]};if let b=target{l+=["--to",String(b)]}
   if allowQuarantined{l.append("--allow-quarantined")}
   if failHealth{l.append("--test-fail-health")};if healthHang{l.append("--test-health-hang")};if noSudo{l.append("--test-no-sudo")};if ticketOnly{l.append("--test-sudo-ticket-only")};if honourTicket{l.append("--test-sudo-honour-ticket")};if !atomicSwap{l.append("--test-no-atomic-swap")}
   if rootFail=="install"{l.append("--test-root-fail-install")};if rootFail=="restore"{l.append("--test-root-fail-restore")};if rootFail=="verify-after-install"{l.append("--test-root-fail-verify")}
   if !rootCrash.isEmpty{l+=["--test-root-crash",rootCrash]}
   if healthDelay>0{l+=["--test-health-delay",String(healthDelay)]};if let f=faultText{l+=["--test-inject",f]}
   if let label{l+=["--label",label]}
   return l
  }
 }
 struct RunResult{var result:String;var message:String;var code:Int32;var extra:[String:Any]=[:]}
 static func code(for result:String)->Int32{
  switch result{
  case "installed","restored","nothing_to_do","recovered":return ExitCode.ok
  case "rolled_back":return ExitCode.rolledBack
  case "rollback_incomplete","recovery_failed":return ExitCode.rollbackIncomplete
  case "degraded":return ExitCode.degraded
  case "busy":return ExitCode.busy
  case "root_step_required":return ExitCode.rootStepRequired
  default:return ExitCode.failure
  }
 }
 static func result(of j:UpdateJournal)->RunResult{
  RunResult(result:j.result ?? "failed",message:j.message,code:code(for:j.result ?? "failed"),extra:["from":j.from.build,"to":j.to.build,"mode":j.mode.rawValue,"transaction":j.id,"pending":j.pending])
 }

 /// The coordinator: holds the update lock for the whole run. Never throws; the result is also
 /// written to runs/<run id>.json.
 static func coordinate(_ s:Settings,_ o0:RunOptions,say:@escaping(String)->Void)->RunResult{
  var o=o0
  let r:RunResult
  applySimSudo(s,o)
  // A short bounded retry: another process may be probing the lock for a moment (the GUI's
  // reopen-outcome check, recovery on launch); a real concurrent run still holds it and yields busy.
  var lockFD:Int32?
  for attempt in 0..<20{if let fd=try? tryLock(s){lockFD=fd;break};if attempt<19{usleep(100_000)}}
  if let fd=lockFD{
   // An inline coordinator (terminal) must not be cut short by Ctrl-C or a closed terminal.
   let oldInt=signal(SIGINT,SIG_IGN),oldHup=signal(SIGHUP,SIG_IGN)
   defer{close(fd);signal(SIGINT,oldInt);signal(SIGHUP,oldHup)}
   log(s,"run \(o.runID) \(o.mode) started (simulate=\(s.simulate))")
   do{r=try coordinateLocked(s,&o,say:say)}
   catch let c as SimulatedCrash{
    // Test hook: die like a killed process, leaving the journal and lock state as they are.
    log(s,"run \(o.runID): simulated crash after \(c.point)");exit(70)
   }
   catch let e as CLIError{r=RunResult(result:e.code==ExitCode.rootStepRequired ? "root_step_required":e.code==ExitCode.degraded ? "degraded":"failed",message:e.description,code:e.code)}
   catch let e as UpdateError{r=RunResult(result:"verification_failed",message:e.description,code:ExitCode.verificationFailed)}
   catch{r=RunResult(result:"failed",message:"\(error)",code:ExitCode.failure)}
  }else{
   r=RunResult(result:"busy",message:"another update, rollback or recovery is in progress",code:ExitCode.busy)
  }
  // A run that never began a transaction never stopped Thermo, so no restarted app will consume a
  // reopen mark set for it (CLI --open / window open); clear it so a later launch does not reopen.
  if !s.simulate && r.result != "installed" && UpdateTransaction.load(s.journalURL)?.id != o.runID{UpdateMonitor.clearReopen(ifRun:o.runID)}
  var o2=r.extra;o2["runId"]=o.runID;o2["result"]=r.result;o2["message"]=r.message;o2["exitCode"]=Int(r.code);o2["simulate"]=s.simulate;o2["at"]=UpdateTransaction.now()
  writeJSON(o2,s.runsDir.appendingPathComponent(o.runID+".json"))
  log(s,"run \(o.runID): \(r.result) — \(r.message)")
  return r
 }
 private static func coordinateLocked(_ s:Settings,_ o:inout RunOptions,say:@escaping(String)->Void)throws->RunResult{
  try prepareState(s)
  if s.simulate{try prepareSimulationRoot(s,seed:o.mode=="install" || o.mode=="rollback")}
  cleanupStaleJobs(s,except:o.label)
  // Policy of the last transaction again (idempotent): covers a crash between its journal and policy.json.
  if let last=UpdateTransaction.load(s.journalURL){finalize(s,last)}
  // 1. An interrupted transaction is recovered before anything else.
  if let pending=pendingJournal(s){
   say("Recovering an interrupted \(pending.mode.rawValue) (\(pending.from.build) → \(pending.to.build), phase \(pending.phase.rawValue))")
   let local=pending.origin=="local" ? [pending.localSource,o.localApp].compactMap{$0}.first{FileManager.default.fileExists(atPath:$0)}:nil
   let lt=pending.origin=="local" ? LiveEffects.LocalTxn(id:pending.id,work:URL(fileURLWithPath:pending.swapTemp).deletingLastPathComponent(),rootFilesBefore:pending.rootFilesBefore):nil
   let t=UpdateTransaction(journalURL:s.journalURL,effects:LiveEffects(s,o,localBundle:local,localTxn:lt),journal:pending)
   t.atomicSwap=o.atomicSwap
   let j=try t.recover()
   finalize(s,j)
   cleanupTransaction(s,j)
   if j.pending || j.result=="rollback_incomplete"{return result(of:j)}
   say("Recovered: \(j.result ?? "?") — \(j.message)")
   if o.mode=="recover"{var r=result(of:j);if r.code==ExitCode.ok || j.result=="aborted" || j.result=="rolled_back"{r.result="recovered";r.code=ExitCode.ok};return r}
  }else if o.mode=="recover"{
   return RunResult(result:"nothing_to_do",message:"no interrupted transaction",code:ExitCode.ok)
  }
  if o.mode=="install-local"{return try installLocalLocked(s,o,say:say)}
  return o.mode=="rollback" ? try rollbackLocked(s,o,say:say):try installLocked(s,&o,say:say)
 }
 private static func installLocked(_ s:Settings,_ o:inout RunOptions,say:@escaping(String)->Void)throws->RunResult{
  let c=try check(s,allowQuarantined:o.allowQuarantined)
  guard c.decision == .available else{
   return RunResult(result:"nothing_to_do",message:"\(c.decision.name): "+explain(c)+" (installed build \(c.installed.build), feed build \(c.manifest.build))",code:exitCode(c.decision)==ExitCode.verificationFailed ? ExitCode.verificationFailed:ExitCode.ok)
  }
  if let want=o.expectBuild,want != c.manifest.build{throw CLIError.failed("the feed now offers build \(c.manifest.build), not the confirmed build \(want); run 'thermo update' again",ExitCode.failure)}
  try ensureCollectors(s,say:say)
  let staged=try stage(s,c,say:say)
  o.envelopePath=staged.envelope.path
  // 2. Root step needed? Decide, and verify root authorisation in THIS process, before any change.
  let installedNow=installedHelpers(s),after=c.manifest.helpers.pair
  // If the helpers already match the new build (installed out of band), the pair to restore on
  // rollback is the one the installed app needs (the root installer keeps it).
  let before=installedNow==after ? (appHelpers(s.app) ?? installedNow):(installedNow ?? appHelpers(s.app))
  if before != after{
   try requireRootAuthorisation(s,o,why:"this update changes the root collector helpers")
   say("Collector helpers change: the root-owned installer replaces them inside the transaction (sudoers rule verified)")
  }else{say("Collector helpers unchanged — no root step")}
  // 3. Transaction.
  let work=s.txnDir.appendingPathComponent(o.runID)
  try FileManager.default.createDirectory(at:work,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700])
  let candidate=work.appendingPathComponent("Thermo.app")
  guard Darwin.rename(staged.app.path,candidate.path)==0 else{throw CLIError.failed("cannot move the staged app into the transaction directory (\(String(cString:strerror(errno))))",ExitCode.failure)}
  let j=UpdateJournal(id:o.runID,mode:.install,from:c.installed,to:InstalledVersion(version:c.manifest.version,build:c.manifest.build),dest:s.app,candidate:candidate,workDir:work,
                      previous:s.previous,failedCopy:s.failedDir.appendingPathComponent("Thermo-\(c.manifest.build)-\(Int(Date().timeIntervalSince1970)).app"),
                      helpersBefore:before,helpersAfter:before==after ? nil:after,simulate:s.simulate)
  say("Installing \(c.offered)\(s.simulate ? " into \(s.prefix.path)":""); Thermo restarts")
  let t=UpdateTransaction(journalURL:s.journalURL,effects:LiveEffects(s,o,newBuild:c.manifest.build),journal:j)
  t.faults=o.faults;t.atomicSwap=o.atomicSwap
  let done=try t.run()
  finalize(s,done)
  cleanupTransaction(s,done)
  try? FileManager.default.removeItem(at:staged.dir)
  return verified(s,done)
 }
 private static func rollbackLocked(_ s:Settings,_ o:RunOptions,say:@escaping(String)->Void)throws->RunResult{
  guard let cur=bundleVersion(s.app) else{throw CLIError.failed("no Thermo.app in \(s.prefix.path)",ExitCode.failure)}
  guard let target=o.target else{throw CLIError.usage("rollback needs a target build")}
  if cur.build==target{return RunResult(result:"nothing_to_do",message:"build \(target) is already installed",code:ExitCode.ok)}
  if let e=o.expectCurrent,e != cur.build{throw CLIError.failed("the installed build is now \(cur.build), not \(e); run 'thermo update rollback' again",ExitCode.failure)}
  guard let prev=bundleVersion(s.previous) else{throw CLIError.failed("no previous copy at \(s.previous.path)",ExitCode.failure)}
  guard prev.build==target else{throw CLIError.failed("the previous copy is build \(prev.build), not \(target)",ExitCode.failure)}
  let cs=BoundedProcess.run("/usr/bin/codesign",["--verify","--deep","--strict",s.previous.path],timeout:120)
  guard cs.ok else{throw UpdateError.bundleMismatch("previous copy: codesign --verify failed")}
  try ensureCollectors(s,say:say)
  let installedNow=installedHelpers(s),after=appHelpers(s.previous)
  let before=installedNow != nil && installedNow==after ? (appHelpers(s.app) ?? installedNow):(installedNow ?? appHelpers(s.app))
  if let after,before != after{
   try requireRootAuthorisation(s,o,why:"build \(prev.build) needs different root collector helpers")
  }
  let work=s.txnDir.appendingPathComponent(o.runID)
  try FileManager.default.createDirectory(at:work,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700])
  let j=UpdateJournal(id:o.runID,mode:.rollback,from:cur,to:prev,dest:s.app,candidate:s.previous,workDir:work,previous:nil,failedCopy:nil,
                      helpersBefore:before,helpersAfter:after.flatMap{before==$0 ? nil:$0},simulate:s.simulate)
  say("Restoring \(prev.version) (build \(prev.build))")
  let t=UpdateTransaction(journalURL:s.journalURL,effects:LiveEffects(s,o,newBuild:prev.build),journal:j)
  t.faults=o.faults;t.atomicSwap=o.atomicSwap
  let done=try t.run()
  finalize(s,done)
  cleanupTransaction(s,done)
  return verified(s,done)
 }
 /// Local install (Tools/install-local.sh) as one journaled transaction: the same engine, journal
 /// and recovery as updates. The candidate is a staged copy of the local bundle; the helper step is
 /// the one root step (install-bootstrap.sh); the app goes in with RENAME_SWAP (RENAME_EXCL on a first
 /// install); any failure or interruption restores app and helpers, and the result is verified.
 private static func installLocalLocked(_ s:Settings,_ o:RunOptions,say:@escaping(String)->Void)throws->RunResult{
  guard let srcPath=o.localApp else{throw CLIError.usage("--app <Thermo.app> is required")}
  let src=URL(fileURLWithPath:(srcPath as NSString).expandingTildeInPath).standardizedFileURL
  guard let info=NSDictionary(contentsOf:src.appendingPathComponent("Contents/Info.plist")) as? [String:Any],info["CFBundleIdentifier"] as? String==bundleID,
        let to=bundleVersion(src) else{throw CLIError.failed("\(src.path) is not a Thermo.app",ExitCode.failure)}
  for f in ["Helpers/thermo-trace","Helpers/thermo-agent","Helpers/thermo-update-root","Resources/install-bootstrap.sh","Resources/install-collector.sh"]{
   guard FileManager.default.fileExists(atPath:src.path+"/Contents/"+f) else{throw CLIError.failed("\(src.path) has no Contents/\(f)",ExitCode.failure)}
  }
  let cs=BoundedProcess.run("/usr/bin/codesign",["--verify","--deep","--strict",src.path],timeout:120)
  guard cs.ok else{throw UpdateError.bundleMismatch("\(src.path): codesign --verify failed")}
  if let a=UpdateTransaction.inode(src.path),a==UpdateTransaction.inode(s.app.path){throw CLIError.usage("\(src.path) is the installed app")}
  let work=s.txnDir.appendingPathComponent(o.runID),candidate=work.appendingPathComponent("Thermo.app")
  try FileManager.default.createDirectory(at:work,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700])
  say("Staging \(src.path)")
  let d=BoundedProcess.run("/usr/bin/ditto",[src.path,candidate.path],timeout:300)
  guard d.ok,BoundedProcess.run("/usr/bin/codesign",["--verify","--deep","--strict",candidate.path],timeout:120).ok else{
   try? FileManager.default.removeItem(at:work);throw CLIError.failed("cannot stage the app (nothing was changed): \(d.output)",ExitCode.failure)
  }
  let from=bundleVersion(s.app) ?? InstalledVersion(version:"none",build:0)
  let before=installedHelpers(s),after=appHelpers(candidate)
  var j=UpdateJournal(id:o.runID,mode:.install,from:from,to:to,dest:s.app,candidate:candidate,workDir:work,previous:s.previous,
                      failedCopy:s.failedDir.appendingPathComponent("Thermo-local-\(to.build)-\(Int(Date().timeIntervalSince1970)).app"),
                      helpersBefore:before,helpersAfter:o.noRootStep ? nil:after,simulate:s.simulate)
  j.forceHelperStep=o.noRootStep ? nil:true;j.origin="local";j.localSource=src.path
  j.rootFilesBefore=o.noRootStep ? nil:rootFileHashes(s)
  say("Installing \(to.version) (build \(to.build))"+(j.isFresh ? " (first install)":" over \(from.version) (build \(from.build))")+(s.simulate ? " into \(s.prefix.path)":""))
  let t=UpdateTransaction(journalURL:s.journalURL,effects:LiveEffects(s,o,newBuild:to.build,localBundle:src.path,localTxn:o.noRootStep ? nil:.init(id:j.id,work:work,rootFilesBefore:j.rootFilesBefore)),journal:j)
  t.faults=o.faults;t.atomicSwap=o.atomicSwap
  let done=try t.run()
  cleanupTransaction(s,done)
  return verified(s,done)
 }
 /// Never report success or "restored" without checking the final state: app at dest, helper pair,
 /// collectors.
 static func verified(_ s:Settings,_ j:UpdateJournal)->RunResult{
  var r=result(of:j)
  guard !j.pending else{return r}
  var problems:[String]=[]
  let newIn=j.candidateInode.map{UpdateTransaction.inode(j.dest)==$0} ?? (bundleVersion(s.app)?.build==j.to.build)
  let ok=j.result=="installed" || j.result=="restored"
  if ok{
   if !newIn{problems.append("\(j.dest) is not the installed bundle")}
   if bundleVersion(s.app) != j.to{problems.append("\(j.dest) is not \(j.to.version) (build \(j.to.build))")}
   if let want=j.helpersAfter ?? j.helpersBefore,installedHelpers(s) != want{problems.append("root helpers do not match")}
   if j.origin=="local",j.rootFilesBefore != nil,let p=localRootFilesProblem(s){problems.append(p)}
  }else if ["aborted","rolled_back"].contains(j.result ?? ""){
   if j.isFresh{if FileManager.default.fileExists(atPath:j.dest){problems.append("\(j.dest) should not exist")}}
   else if let o=j.destInode,UpdateTransaction.inode(j.dest) != o{problems.append("\(j.dest) is not the previous bundle")}
   if let before=j.helpersBefore,installedHelpers(s) != before{problems.append("root helpers are not the previous pair")}
   if j.origin=="local",let rb=j.rootFilesBefore,rootFileHashes(s) != rb{problems.append("root installer, trust keys or sudoers rule are not the previous ones")}
  }
  if (j.helpersBefore != nil || ok),let c=collectorProblem(s){problems.append("collectors: \(c)")}
  if !problems.isEmpty{
   log(s,"final-state check failed after \(j.result ?? "?"): \(problems.joined(separator:"; "))")
   r.result="rollback_incomplete";r.code=ExitCode.rollbackIncomplete
   r.message="\(j.result ?? "?") reported, but the final state does not match: \(problems.joined(separator:"; ")). Rerun Tools/install-local.sh (or 'thermo update status')."
  }
  return r
 }
 /// Root files of the local install, by hash ("absent" when missing). The real sudoers rule is
 /// root-only readable, so only its presence is recorded there.
 static func rootFileHashes(_ s:Settings)->[String:String]{
  var h:[String:String]=[:]
  for f in ["thermo-update-root","update-keys.txt","install-collector.sh"]{h[f]=ThermoCommands.fileHash(s.helperRoot+"/"+f) ?? "absent"}
  let rule=s.simulate ? s.prefix.appendingPathComponent("sudoers.d/thermo-update").path:"/private/etc/sudoers.d/thermo-update"
  h["sudoers"]=s.simulate ? (ThermoCommands.fileHash(rule) ?? "absent"):(FileManager.default.fileExists(atPath:rule) ? "present":"absent")
  return h
 }
 /// After a local install: the root tools and the trusted keys are those of the installed app.
 static func localRootFilesProblem(_ s:Settings)->String?{
  let app=s.app.path,root=s.helperRoot
  if ThermoCommands.fileHash(root+"/thermo-update-root") != ThermoCommands.fileHash(app+"/Contents/Helpers/thermo-update-root"){return "root installer is not the installed app's"}
  if ThermoCommands.fileHash(root+"/install-collector.sh") != ThermoCommands.fileHash(app+"/Contents/Resources/install-collector.sh"){return "collector script is not the installed app's"}
  let trusted=((try? String(contentsOfFile:root+"/update-keys.txt",encoding:.utf8)) ?? "").split(separator:"\n").map{$0.trimmingCharacters(in:.whitespaces)}.filter{!$0.isEmpty && !$0.hasPrefix("#")}
  let embedded=(NSDictionary(contentsOfFile:app+"/Contents/Info.plist")?["ThermoUpdatePublicKeys"] as? [String]) ?? []
  return trusted==embedded ? nil:"root trust keys are not the installed app's"
 }
 /// The one place terminal policy (quarantine, stale-feed floor) is applied: normal completion,
 /// recovery and every coordinator start.
 static func finalize(_ s:Settings,_ j:UpdateJournal){
  var p=loadPolicy(s);let before=p;p.apply(j)
  if p != before{savePolicy(s,p);log(s,"policy after transaction \(j.id): quarantine \(p.quarantine.map{$0.build}), highest seen \(p.highestSeenBuild)")}
 }
 static func cleanupTransaction(_ s:Settings,_ j:UpdateJournal){
  guard !j.pending else{return}
  try? FileManager.default.removeItem(at:s.txnDir.appendingPathComponent(j.id))
  // Keep the two most recent failed copies.
  let failed=((try? FileManager.default.contentsOfDirectory(at:s.failedDir,includingPropertiesForKeys:[.creationDateKey])) ?? []).sorted{$0.lastPathComponent>$1.lastPathComponent}
  for old in failed.dropFirst(2){try? FileManager.default.removeItem(at:old)}
 }

 // MARK: - launching the coordinator

 static func runPlist(_ s:Settings,_ id:String)->URL{s.runsDir.appendingPathComponent(id+".plist")}
 /// Starts the coordinator as its own launchd job (unique label; never boots out another job).
 static func launchDetached(_ s:Settings,_ o:RunOptions)throws{
  try prepareState(s)
  guard let exe=Bundle.main.executablePath else{throw CLIError.failed("cannot locate the Thermo executable",ExitCode.failure)}
  var o=o;o.label=s.labelPrefix+o.runID
  let plist=runPlist(s,o.runID)
  let job:[String:Any]=["Label":o.label!,"ProgramArguments":[exe]+o.arguments(s),"RunAtLoad":true,"KeepAlive":["SuccessfulExit":false],"ThrottleInterval":10,
                        "ProcessType":"Interactive","StandardOutPath":s.log.path,"StandardErrorPath":s.log.path]
  try PropertyListSerialization.data(fromPropertyList:job,format:.xml,options:0).write(to:plist,options:.atomic)
  let domain="gui/\(getuid())"
  var r=BoundedProcess.run("/bin/launchctl",["bootstrap",domain,plist.path],timeout:30)
  if !r.ok{usleep(500_000);r=BoundedProcess.run("/bin/launchctl",["bootstrap",domain,plist.path],timeout:30)}
  guard r.ok else{throw CLIError.failed("launchctl bootstrap of the update coordinator failed: "+r.output,ExitCode.failure)}
  log(s,"run \(o.runID): coordinator job \(o.label!) started")
 }
 /// Finished coordinator jobs are unloaded by themselves; this removes leftovers of crashed ones.
 static func cleanupStaleJobs(_ s:Settings,except own:String?){
  let list=BoundedProcess.run("/bin/launchctl",["list"],timeout:15)
  guard list.ok else{return}
  for line in list.output.split(separator:"\n"){
   let cols=line.split(separator:"\t").map(String.init)
   guard cols.count==3,cols[2].hasPrefix(s.labelPrefix),cols[2] != own,cols[0]=="-" else{continue}
   let id=String(cols[2].dropFirst(s.labelPrefix.count))
   guard FileManager.default.fileExists(atPath:s.runsDir.appendingPathComponent(id+".json").path) else{continue}
   _=BoundedProcess.run("/bin/launchctl",["bootout","gui/\(getuid())/\(cols[2])"],timeout:15)
   try? FileManager.default.removeItem(at:runPlist(s,id))
  }
 }
 static func waitForRun(_ s:Settings,_ id:String,deadline:Double)->[String:Any]?{
  let file=s.runsDir.appendingPathComponent(id+".json"),end=Date().addingTimeInterval(deadline)
  while Date()<end{if let o=readJSON(file){return o};usleep(250_000)}
  return nil
 }
 static func confirm(_ a:CLIArgs,_ question:String)throws{
  if a.flags.contains("--yes"){return}
  guard isatty(0) != 0 else{throw CLIError.failed("not a terminal: add --yes to proceed without confirmation",ExitCode.actionRequired)}
  print(question+" [y/N] ",terminator:"");fflush(stdout)
  guard let r=readLine()?.lowercased(),r=="y" || r=="yes" else{throw CLIError.failed("cancelled",ExitCode.actionRequired)}
 }
 /// Inline (--no-detach) or detached run, then wait for and report the result.
 static func start(_ a:CLIArgs,_ s:Settings,_ o:RunOptions,say:@escaping(String)->Void)throws->Int32{
  var o=o;o.keepPID=getpid()
  if a.flags.contains("--no-detach"){
   let r=coordinate(s,o,say:say)
   return report(a,["runId":o.runID,"result":r.result,"message":r.message,"exitCode":Int(r.code)].merging(r.extra){$1})
  }
  do{try launchDetached(s,o)}catch{if !s.simulate{UpdateMonitor.clearReopen(ifRun:o.runID)};throw error}
  say("Coordinator started (run \(o.runID)); log: \(s.log.path)")
  if a.flags.contains("--no-wait"){if a.json{Out.json(["runId":o.runID,"result":"started"])};return ExitCode.ok}
  guard let r=waitForRun(s,o.runID,deadline:1800) else{
   if a.json{Out.json(["runId":o.runID,"result":"timeout"])};Out.err("no result from the coordinator yet; see 'thermo update status' and the log");return ExitCode.failure
  }
  return report(a,r)
 }
 static func report(_ a:CLIArgs,_ o:[String:Any])->Int32{
  let r=o["result"] as? String ?? "?"
  if a.json{Out.json(o)}else{print("Result: \(r) — \(o["message"] as? String ?? "")")}
  return Int32(o["exitCode"] as? Int ?? Int(code(for:r)))
 }

 // MARK: - commands

 static func checkCommand(_ a:CLIArgs)throws->Int32{
  let s=try Settings.validated(a),c=try check(s,allowQuarantined:a.flags.contains("--allow-quarantined"))
  if a.json{Out.json(["status":c.decision.name,"installed":["version":c.installed.version,"build":c.installed.build],"available":["version":c.manifest.version,"build":c.manifest.build,"notes":c.manifest.notes,"publishedAt":c.manifest.publishedAt,"minimumOS":c.manifest.minimumOS,"revision":c.manifest.source.revision],"feed":c.envelopeURL.absoluteString,"recovery_pending":pendingJournal(s) != nil])}
  else{
   Out.table([["Installed","\(c.installed.version) (build \(c.installed.build))"],["Available",c.offered+" · "+c.manifest.publishedAt]])
   print("\n"+explain(c)+(c.decision == .available ? "\n"+c.manifest.notes+"\nInstall with: thermo update":""))
   if pendingJournal(s) != nil{print("An interrupted update will be recovered first (thermo update status).")}
  }
  return exitCode(c.decision)
 }
 /// The helper pair the transaction would restore on rollback, as the coordinator computes it.
 static func rollbackPair(_ s:Settings,installed:HelperPair?,target:HelperPair?)->HelperPair?{
  installed != nil && installed==target ? (appHelpers(s.app) ?? installed):(installed ?? appHelpers(s.app))
 }
 /// Root needed: verify the sudoers rule here too, so the CLI exits 11 before starting anything.
 static func checkRootForCLI(_ s:Settings,_ o:RunOptions,target:HelperPair)throws{
  if s.simulate{try prepareSimulationRoot(s);applySimSudo(s,o)}
  let before=rollbackPair(s,installed:installedHelpers(s),target:target)
  guard before != target else{return}
  try requireRootAuthorisation(s,o,why:"this change replaces the root collector helpers")
 }
 static func applyCommand(_ a:CLIArgs)throws->Int32{
  let s=try Settings.validated(a)
  var o=try RunOptions(args:a,mode:"install")
  try probeLock(s)
  let say:(String)->Void={if !a.json{print($0)}}
  if let p=pendingJournal(s){say("An interrupted \(p.mode.rawValue) (\(p.from.build) → \(p.to.build)) will be recovered first.")}
  let c=try check(s,allowQuarantined:o.allowQuarantined)
  guard c.decision == .available else{
   if pendingJournal(s) != nil{o.mode="recover";return try start(a,s,o,say:say)}
   if a.json{Out.json(["result":"nothing_to_do","status":c.decision.name,"installed":c.installed.build,"available":c.manifest.build])}
   else{print("Nothing to install: \(explain(c)) (installed \(c.installed.version) build \(c.installed.build), feed \(c.offered)).")}
   return exitCode(c.decision)==ExitCode.verificationFailed ? ExitCode.verificationFailed:ExitCode.ok
  }
  say("Update \(c.installed.version) (build \(c.installed.build)) → \(c.offered)"+(s.simulate ? " [simulation into \(s.prefix.path)]":""))
  if !c.manifest.notes.isEmpty{say(c.manifest.notes)}
  // No confirmation (also on a terminal): `thermo update` installs a newer build when one exists.
  // --yes is still accepted for compatibility and changes nothing.
  o.expectBuild=c.manifest.build
  try checkRootForCLI(s,o,target:c.manifest.helpers.pair)
  // --open: the same reopen mark the window's update button sets, so the restarted app (a
  // --background LaunchAgent) opens its main window and reports the outcome.
  // Without --open the window comes back only if it was open before the update.
  if !s.simulate && (a.flags.contains("--open") || UpdateMonitor.mainWindowWasOpen){UpdateMonitor.markReopen(run:o.runID,build:c.manifest.build);say(a.flags.contains("--open") ? "The main window opens after the restart." : "The main window was open; it reopens after the restart (always: --open).")}
  return try start(a,s,o,say:say)
 }
 static func rollbackCommand(_ a:CLIArgs)throws->Int32{
  let s=try Settings.validated(a)
  var o=try RunOptions(args:a,mode:"rollback")
  try probeLock(s)
  guard let cur=bundleVersion(s.app) else{throw CLIError.failed("no Thermo.app in \(s.prefix.path)",ExitCode.failure)}
  if let t=o.target,t==cur.build{if a.json{Out.json(["result":"nothing_to_do","build":t])}else{print("Build \(t) is already installed; nothing to do.")};return ExitCode.ok}
  guard let prev=bundleVersion(s.previous) else{throw CLIError.failed("no previous copy at \(s.previous.path)",ExitCode.failure)}
  if let t=o.target,t != prev.build{throw CLIError.failed("the previous copy is build \(prev.build), not \(t)",ExitCode.failure)}
  // Rolling forward (the previous copy is newer, e.g. after an earlier rollback) needs an explicit --to.
  if prev.build>cur.build && o.target==nil{throw CLIError.failed("the previous copy (build \(prev.build)) is newer than the installed build \(cur.build); use 'thermo update rollback --to \(prev.build)' to go back to it",ExitCode.actionRequired)}
  o.target=prev.build;o.expectCurrent=cur.build
  if !a.json{print("Roll back \(cur.version) (build \(cur.build)) → \(prev.version) (build \(prev.build))"+(s.simulate ? " [simulation in \(s.prefix.path)]":""))}
  try confirm(a,"Restore \(prev.version) (build \(prev.build))?")
  let say:(String)->Void={if !a.json{print($0)}}
  if let target=appHelpers(s.previous){try checkRootForCLI(s,o,target:target)}
  return try start(a,s,o,say:say)
 }
 static func statusCommand(_ a:CLIArgs)throws->Int32{
  let s=a.flags.contains("--simulate") ? try Settings.validated(a):Settings(args:a)
  var recovery:[String:Any]?
  if let p=pendingJournal(s){
   if let fd=try? tryLock(s){
    close(fd)
    var o=RunOptions();o.mode="recover";o.keepPID=getpid()
    let r=coordinate(s,o){if !a.json{print($0)}}
    recovery=["result":r.result,"message":r.message]
    if !a.json{print("Recovery: \(r.result) — \(r.message)")}
   }else{recovery=["result":"in_progress","message":"\(p.mode.rawValue) \(p.from.build) → \(p.to.build) running (phase \(p.phase.rawValue))"]}
  }
  let last=lastCheck(s),journal=lastResult(s),policy=loadPolicy(s),pending=pendingJournal(s)
  let quarantine=policy.quarantine.map{"\($0.build) (\($0.reason))"}.joined(separator:", ")
  let collectors=collectorProblem(s)
  let code=pending?.result=="rollback_incomplete" ? ExitCode.rollbackIncomplete:collectors != nil ? ExitCode.degraded:ExitCode.ok
  if a.json{
   Out.json(["feed":s.envelopeURL?.absoluteString ?? NSNull(),"trusted_keys":s.keys.count,"last_check":last ?? NSNull(),"last_result":journal ?? NSNull(),"recovery":recovery ?? NSNull(),
             "pending":pending != nil,"quarantine":policy.quarantine.map{["build":$0.build,"reason":$0.reason,"at":$0.at]},"highest_seen_build":policy.highestSeenBuild,"log":s.log.path,
             "root_installer":s.simulate ? "simulated":(rootInstallerTrusted() ? rootInstaller:"not installed"),
             "collectors":collectors.map{"degraded: "+$0} ?? "running"])
   return code
  }
  Out.table([["Feed",s.envelopeURL?.absoluteString ?? "not configured"],["Trusted keys","\(s.keys.count)"],
             ["Root installer",s.simulate ? "simulated (\(s.helperRoot))":(rootInstallerTrusted() ? rootInstaller:"not installed (run Tools/install-local.sh)")],
             ["Last check",last.map{"\($0["status"] ?? "?") at \($0["checkedAt"] ?? "?"), offered \($0["available"] ?? "?")"} ?? "never"],
             ["Last transaction",journal.map{"\($0["mode"] ?? "?") \($0["from"].flatMap{($0 as? [String:Any])?["build"]} ?? "?")→\($0["to"].flatMap{($0 as? [String:Any])?["build"]} ?? "?") \($0["result"] ?? "running") (phase \($0["phase"] ?? "?")): \($0["message"] ?? "")"} ?? "none"],
             ["Pending recovery",pending.map{"yes — \($0.result ?? "interrupted"): \($0.message)"} ?? "no"],
             ["Collectors",collectors.map{"DEGRADED — \($0) (thermo update apply/rollback restart them with the sudoers rule)"} ?? "running"],
             ["Quarantined",quarantine.isEmpty ? "none":quarantine],["Log",s.log.path]])
  return code
 }
 /// Hidden: the client's own validation of a release, for publish-release.sh (exit 0, or 12 with the
 /// reason): the envelope verifies with the given keys, the manifest passes every client check
 /// (schema, product, channel, final semver, URL, hashes, keys, size limits) and, with --archive, the
 /// archive matches its signed size and SHA-256.
 static func validateFeedCommand(_ a:CLIArgs)throws->Int32{
  let envPath=try a.need("--envelope"),keysPath=try a.need("--keys")
  guard let text=try? String(contentsOfFile:keysPath,encoding:.utf8) else{throw CLIError.usage("cannot read \(keysPath)")}
  let keys=text.split(separator:"\n").map{$0.trimmingCharacters(in:.whitespaces)}.filter{!$0.isEmpty && !$0.hasPrefix("#")}
  let data=try transfer(URL(fileURLWithPath:envPath),max:Int64(UpdateEnvelope.maxBytes),deadline:30)
  let m=try UpdateSignature.open(envelope:data,trustedKeys:keys)
  if let b=a.opt("--expect-build"),Int(b) != m.build{throw UpdateError.invalidManifest("build \(m.build), expected \(b)")}
  if let archive=a.opt("--archive"){try UpdateArchive.verify(URL(fileURLWithPath:archive),manifest:m)}
  if a.json{Out.json(["build":m.build,"version":m.version,"url":m.url,"size":m.size])}else{print("valid: \(m.version) (build \(m.build)), \(m.url)")}
  return ExitCode.ok
 }
 /// Hidden: the local install transaction, run by Tools/install-local.sh from the bundle being
 /// installed, inline in the terminal (it holds the update lock like any update).
 static func installLocalCommand(_ a:CLIArgs)throws->Int32{
  let s=try Settings.validated(a)
  for opt in localInstallSimOptions where a.opt(opt) != nil && !s.simulate{throw CLIError.usage("\(opt) is only allowed with --simulate")}
  var o=try RunOptions(args:a,mode:"install-local");o.keepPID=getpid()
  guard o.localApp != nil else{throw CLIError.usage("--app <Thermo.app> is required")}
  if o.sudoersUser != "-",o.sudoersUser != NSUserName(){throw CLIError.usage("--sudoers-user must be you (\(NSUserName()))")}
  if s.simulate{try prepareState(s)}
  let r=coordinate(s,o){if !a.json{print($0)}}
  return report(a,["runId":o.runID,"result":r.result,"message":r.message,"exitCode":Int(r.code)].merging(r.extra){$1})
 }
 /// Hidden: the coordinator itself (`thermo update _run`), started by apply/rollback/the GUI.
 static func runCommand(_ a:CLIArgs)throws->Int32{
  let s=try Settings.validated(a)
  var o=try RunOptions(args:a,mode:a.opt("--mode") ?? "")
  guard ["install","rollback","recover"].contains(o.mode) else{throw CLIError.usage("--mode install|rollback|recover")}
  if o.mode=="rollback" && o.target==nil{throw CLIError.usage("rollback needs --to <build>")}
  o.label=a.opt("--label")
  if let l=o.label{guard l==s.labelPrefix+o.runID else{throw CLIError.usage("--label must be \(s.labelPrefix)<run id>")}}
  let resultFile=s.runsDir.appendingPathComponent(o.runID+".json")
  if let label=o.label{
   // Restarted by launchd after a crash: only recover (never re-run the update or re-inject
   // test faults); give up after a few attempts.
   let attempts=s.runsDir.appendingPathComponent(o.runID+".attempts")
   let n=((try? String(contentsOf:attempts,encoding:.utf8)).flatMap{Int($0)} ?? 0)+1
   try? String(n).write(to:attempts,atomically:true,encoding:.utf8)
   if n>1{o.faults=UpdateFaults();o.faultText=nil;o.mode="recover";log(s,"run \(o.runID): coordinator restarted after a crash (attempt \(n)); recovering")}
   if n>4{writeJSON(["runId":o.runID,"result":"recovery_failed","message":"coordinator crashed \(n-1) times","exitCode":Int(ExitCode.rollbackIncomplete)],resultFile);unload(s,label);return 0}
   if FileManager.default.fileExists(atPath:resultFile.path){unload(s,label);return 0}
  }
  let r=coordinate(s,o){log(s,"[\(o.runID.prefix(8))] "+$0)}
  if let label=o.label{unload(s,label);return 0}
  return r.code
 }
 /// A finished launchd coordinator removes its own job (this ends the process).
 static func unload(_ s:Settings,_ label:String){
  let id=String(label.dropFirst(s.labelPrefix.count))
  try? FileManager.default.removeItem(at:runPlist(s,id))
  try? FileManager.default.removeItem(at:s.runsDir.appendingPathComponent(id+".attempts"))
  _=BoundedProcess.run("/bin/launchctl",["bootout","gui/\(getuid())/\(label)"],timeout:15)
 }
 /// At app start: an interrupted transaction whose coordinator is gone is recovered in the background.
 static func recoverOnLaunchIfNeeded(){
  let s=Settings(args:CLIArgs())
  guard let p=pendingJournal(s),p.attempts<3,(try? tryLock(s)).flatMap({fd->Bool? in close(fd);return true}) ?? false else{return}
  var o=RunOptions();o.mode="recover"
  log(s,"app start: interrupted transaction \(p.id) found; starting recovery")
  try? launchDetached(s,o)
 }
}

// MARK: - GUI hook
/// What the GUI update control shows (toolbar icon in the main window + the app menu item).
enum UpdateUIState:Equatable{
 case idle
 case checking
 case available(String)   // offered "0.7.1 (build 100)"
 case updating(String)
 case error(String)
}

/// Polls the feed (2 min after launch, then every 4 h) and drives the toolbar icon and the
/// "Aktualizovat" menu item. Both call `userAction()`: check now, and if a newer build is offered
/// install it at once through the same coordinator as `thermo update` (no confirmation dialog);
/// otherwise post a brief non-modal message ("Thermo je aktuální" or the refusal reason).
final class UpdateMonitor {
 static let interval:TimeInterval=4*3600
 private(set) var available:Updater.Check?
 private(set) var state:UpdateUIState = .idle
 var busy:Bool{switch state{case .checking,.updating:return true;default:return false}}
 var onChange:(()->Void)?
 /// Brief non-modal message (popover at the toolbar icon, or a small HUD when the main window is closed).
 var onMessage:((String)->Void)?
 /// Asks the user whether to install the offered version now (Yes / Cancel); the closure reports the answer.
 var confirm:((Updater.Check,@escaping (Bool)->Void)->Void)?
 /// Set just before the coordinator starts from the GUI, so the relaunched app (a --background
 /// LaunchAgent) reopens the main window instead of seeming to vanish. Honoured for 30 min. The mark
 /// names the run and the expected build and is cleared only once the outcome is known, so it survives
 /// a failed health check: the candidate app and, after a rollback, the restored app both reopen.
 static let reopenKey="reopenMainAfterUpdate",reopenRunKey="reopenMainRunID",reopenBuildKey="reopenMainBuild"
 /// The app's own defaults domain, also when written by the `thermo` CLI (same bundle, separate process).
 static var reopenStore:UserDefaults{UserDefaults(suiteName:Updater.bundleID) ?? .standard}
 struct ReopenRequest{let run:String?;let build:Int?;let at:Double}
 static func reopenRequest()->ReopenRequest?{
  let d=reopenStore,at=d.double(forKey:reopenKey)
  guard at>0,Date().timeIntervalSince1970-at<1800 else{clearReopen();return nil}
  let build=d.integer(forKey:reopenBuildKey)
  return ReopenRequest(run:d.string(forKey:reopenRunKey).flatMap{$0.isEmpty ? nil:$0},build:build>0 ? build:nil,at:at)
 }
 /// Whether the main window is open, kept by the app (not changed when the app is stopped), so a
 /// `thermo update` from a terminal can bring the window back after the restart.
 static let mainWindowKey="mainWindowOpen"
 static let mainWindowPIDKey="mainWindowOpenPID"
 static let mainWindowStartKey="mainWindowOpenStart"
 /// Start time (µs) of a process; with the pid it identifies the process even if the pid is reused.
 static func processStart(_ pid:pid_t)->Int?{
  var info=proc_bsdinfo()
  guard proc_pidinfo(pid,PROC_PIDTBSDINFO,0,&info,Int32(MemoryLayout<proc_bsdinfo>.size))==Int32(MemoryLayout<proc_bsdinfo>.size) else{return nil}
  return Int(info.pbi_start_tvsec)*1_000_000+Int(info.pbi_start_tvusec)
 }
 static func setMainWindowOpen(_ open:Bool){
  reopenStore.set(open,forKey:mainWindowKey);reopenStore.set(open ? Int(getpid()):0,forKey:mainWindowPIDKey)
  reopenStore.set(open ? (processStart(getpid()) ?? 0):0,forKey:mainWindowStartKey)
 }
 /// Trusted only while the GUI process that recorded it still runs: after a crash or kill the stored
 /// value may still say "open" although no window exists (no lock probe: CLI commands share that lock).
 static var mainWindowWasOpen:Bool{
  guard reopenStore.bool(forKey:mainWindowKey) else{return false}
  let pid=pid_t(truncatingIfNeeded:reopenStore.integer(forKey:mainWindowPIDKey))
  guard pid>1,pid != getpid(),kill(pid,0)==0 || errno==EPERM else{return false}
  var path=[CChar](repeating:0,count:4096)
  guard proc_pidpath(pid,&path,UInt32(path.count))>0 else{return false}
  guard String(cString:path).hasSuffix("/Contents/MacOS/Thermo") else{return false}
  // Same pid and same start time: the recording GUI itself, not a later process that reused the pid.
  let start=reopenStore.integer(forKey:mainWindowStartKey)
  return start>0 && processStart(pid)==start
 }
 static func markReopen(run:String,build:Int){
  let d=reopenStore
  d.set(run,forKey:reopenRunKey);d.set(build,forKey:reopenBuildKey);d.set(Date().timeIntervalSince1970,forKey:reopenKey);d.synchronize()
 }
 static func clearReopen(ifRun run:String){if reopenStore.string(forKey:reopenRunKey)==run{clearReopen()}}
 static func clearReopen(){[reopenKey,reopenRunKey,reopenBuildKey].forEach{reopenStore.removeObject(forKey:$0)}}
 enum ReopenOutcome{case installed,notInstalled(String),unknown}
 /// The marked run's own result when it wrote one. Otherwise (the coordinator was interrupted and a
 /// recovery run finished the transaction) wait until no transaction is pending and no update holds
 /// the lock, then judge by what is installed: the expected build means the update is in place.
 static func reopenOutcome(_ r:ReopenRequest)->ReopenOutcome?{
  let s=Updater.Settings(args:CLIArgs())
  // "recovered" (the same run id finished by a recovery after a crash) may be either a completed
  // install or a rollback, so it is judged by the installed build like a missing result.
  if let run=r.run,let o=Updater.readJSON(s.runsDir.appendingPathComponent(run+".json")),let result=o["result"] as? String,result != "recovered"{return result=="installed" ? .installed : .notInstalled(result)}
  guard Updater.pendingJournal(s)==nil,(try? Updater.probeLock(s)) != nil else{return nil}
  guard let want=r.build,let have=AppVersion.current.build else{return .unknown}
  return have==want ? .installed : .notInstalled(L.language=="en" ? "previous version restored":"obnovena předchozí verze")
 }
 /// Separate from `queue` so feed checks never wait behind it. A mark without an outcome stays (it
 /// expires after 30 min), so a later launch (e.g. the app restored by a rollback) reports instead.
 private let reopenQueue=DispatchQueue(label:"cz.thermo.updates.reopen",qos:.utility)
 func reportReopenedRun(_ request:ReopenRequest){
  reopenQueue.async{[weak self] in
   var outcome:ReopenOutcome?
   let end=Date().addingTimeInterval(600)
   while outcome==nil && Date()<end{outcome=Self.reopenOutcome(request);if outcome==nil{sleep(2)}}
   DispatchQueue.main.async{guard let self,let outcome else{return}
    Self.clearReopen()
    let v=AppVersion.current,now="\(v.version ?? "?") (build \(v.build.map(String.init) ?? "?"))"
    switch outcome{
    case .installed:self.onMessage?((self.en ? "Thermo updated to ":"Thermo aktualizováno na ")+now)
    case .notInstalled(let why):self.onMessage?((self.en ? "The update did not finish (\(why)); Thermo runs ":"Aktualizace se nedokončila (\(why)); Thermo běží ve verzi ")+now)
    case .unknown:break
    }
   }
  }
 }
 /// Settings → General (since 0.14). `autoUpdate`, off by default: a newer build found by the periodic
 /// check is installed without asking. `remoteUpdates`, on by default: another of the user's Macs may
 /// ask this one to run its own update ("Update all Macs").
 static let autoKey="autoUpdate",remoteKey="remoteUpdates"
 static var autoInstall:Bool{UserDefaults.standard.bool(forKey:autoKey)}
 static var remoteAllowed:Bool{UserDefaults.standard.object(forKey:remoteKey) as? Bool ?? true}
 private var timer:Timer?
 private let queue=DispatchQueue(label:"cz.thermo.updates",qos:.utility)
 private var en:Bool{L.language=="en"}
 var configured:Bool{let s=Updater.Settings(args:CLIArgs());return s.feed != nil && !s.keys.isEmpty}
 func start(){
  queue.async{Updater.recoverOnLaunchIfNeeded()}
  guard configured else{return}
  DispatchQueue.main.asyncAfter(deadline:.now()+120){[weak self] in self?.periodic()}
  timer=Timer.scheduledTimer(withTimeInterval:Self.interval,repeats:true){[weak self] _ in self?.periodic()}
 }
 /// The scheduled check; with `autoUpdate` on it also installs what it found. A build that failed its
 /// health check is quarantined by the updater and no longer comes back as available, so this cannot loop.
 private func periodic(){
  check{[weak self] r in guard let self,Self.autoInstall,case .success(let c)=r,c.decision == .available else{return};self.installUnattended(c,why:"automatic")}
 }
 /// Installs without the confirmation dialog. The main window comes back only if it is open now.
 func installUnattended(_ c:Updater.Check,why:String){
  Updater.log(Updater.Settings(args:CLIArgs()),"gui: unattended install of \(c.offered) (\(why))")
  install(c,reopen:Self.reopenStore.bool(forKey:Self.mainWindowKey))
 }
 /// "Update all Macs" on another Mac. Answers what this Mac does, then does it; the request itself
 /// carries no version, URL or key, so this is the same check and install as a click here.
 func remoteRequest(_ done:@escaping(UpdateReply)->Void){
  let v=AppVersion.current
  func reply(_ state:UpdateReply.State,offered:String?=nil,message:String?=nil){done(UpdateReply(state:state,installedVersion:v.version,installedBuild:v.build,offered:offered,message:message))}
  guard Self.remoteAllowed else{reply(.disabled);return}
  guard configured else{reply(.unconfigured);return}
  guard !busy else{reply(.busy);return}
  check{[weak self] r in
   switch r{
   case .failure(let e):reply(.failed,message:Self.reason(e))
   case .success(let c):
    switch c.decision{
    case .available:reply(.started,offered:c.offered);self?.installUnattended(c,why:"asked by another Mac")
    case .upToDate:reply(.upToDate)
    default:reply(.refused,message:Updater.explain(c))
    }
   }
  }
 }
 private func set(_ s:UpdateUIState){state=s;Updater.log(Updater.Settings(args:CLIArgs()),"gui: update control \(s)");onChange?()}
 static func reason(_ e:Error)->String{
  if let c=e as? CLIError{return c.description}
  if let u=e as? UpdateError{return u.description}
  return e.localizedDescription
 }
 func check(_ done:((Result<Updater.Check,Error>)->Void)?){
  guard !busy else{return}
  set(.checking)
  queue.async{[weak self] in
   let r=Result{try Updater.check(Updater.Settings(args:CLIArgs()))}
   DispatchQueue.main.async{guard let self else{return}
    switch r{
    case .success(let c):self.available=c.decision == .available ? c:nil;self.set(c.decision == .available ? .available(c.offered):.idle)
    case .failure(let e):self.available=nil;self.set(.error(Self.reason(e)))
    }
    done?(r)}
  }
 }
 var menuTitle:String{
  switch state{
  case .available(let o):return (en ? "Update to ":"Aktualizovat na ")+o+"…"
  case .updating(let o):return (en ? "Updating to ":"Aktualizuji na ")+o+"…"
  case .checking:return en ? "Checking for Updates…":"Kontroluji aktualizace…"
  default:return en ? "Check for Updates…":"Zkontrolovat aktualizace…"
  }
 }
 var tooltip:String{
  switch state{
  case .idle:return en ? "Check for updates":"Zkontrolovat aktualizace"
  case .checking:return en ? "Checking for updates…":"Kontroluji aktualizace…"
  case .available(let o):return (en ? "Update to ":"Aktualizovat na ")+o
  case .updating(let o):return (en ? "Updating to ":"Aktualizuji na ")+o+"…"
  case .error(let r):return (en ? "Update error: ":"Chyba aktualizace: ")+r
  }
 }
 /// Toolbar icon and menu item.
 func userAction(){
  guard !busy else{return}
  guard configured else{
   let m=en ? "Updates are not configured (defaults write cz.sgdovin.Thermo updateFeedURL <url>)":"Aktualizace nejsou nastavené (defaults write cz.sgdovin.Thermo updateFeedURL <url>)"
   set(.error(m));onMessage?(m);return
  }
  check{[weak self] r in
   guard let self else{return}
   switch r{
   case .failure(let e):self.onMessage?((self.en ? "Update check failed: ":"Kontrola aktualizací selhala: ")+Self.reason(e))
   case .success(let c):
    switch c.decision{
    case .available:
     // Ask first; with no confirm handler (tests, headless) nothing is installed from a click.
     guard let confirm=self.confirm else{self.onMessage?(self.tooltip);return}
     confirm(c){[weak self] yes in if yes{self?.install(c,reopen:true)}}
    case .upToDate:self.onMessage?((self.en ? "Thermo is up to date":"Thermo je aktuální")+" — \(c.installed.version) (build \(c.installed.build))")
    // Quarantined builds, stale feeds etc. are refused for a reason; never present them as "up to date".
    default:self.onMessage?(Updater.explain(c))
    }
   }
  }
 }
 /// Starts the update coordinator right away. On success the coordinator restarts this
 /// LaunchAgent (ending this process); anything else is shown in the icon and a brief message.
 private func install(_ c:Updater.Check,reopen:Bool){
  set(.updating(c.offered))
  queue.async{[weak self] in
   let s=Updater.Settings(args:CLIArgs())
   var failure:String?
   do{
    try Updater.probeLock(s)
    var o=Updater.RunOptions();o.mode="install";o.expectBuild=c.manifest.build
    if reopen{Self.markReopen(run:o.runID,build:c.manifest.build)}
    try Updater.launchDetached(s,o)
    let r=Updater.waitForRun(s,o.runID,deadline:1800)
    let result=r?["result"] as? String ?? "timeout"
    if result != "installed"{failure="\(result): \(r?["message"] as? String ?? "see ~/Library/Logs/Thermo/update.log")"}
   }catch{failure=Self.reason(error)}
   DispatchQueue.main.async{guard let self else{return}
    self.available=nil
    if let failure{if reopen{Self.clearReopen()};self.set(.error(failure));self.onMessage?((self.en ? "Update not installed: ":"Aktualizace nebyla nainstalována: ")+failure)}
    else{self.set(.idle)}
   }
  }
 }
}

/// Update control in the top-right corner of the main window: an SF Symbol that shows the
/// UpdateMonitor state (rotating while checking/updating, accent + badge when an update is
/// available, red on error) with the details in its tooltip.
final class UpdateButton:NSView {
 private let icon=NSImageView()
 private let badge=CALayer()
 var onClick:(()->Void)?
 override var isFlipped:Bool{true}
 override init(frame:NSRect){
  super.init(frame:frame)
  wantsLayer=true
  icon.frame=bounds.insetBy(dx:4,dy:4);icon.autoresizingMask=[.width,.height]
  icon.symbolConfiguration=NSImage.SymbolConfiguration(pointSize:17,weight:.medium);icon.imageScaling = .scaleProportionallyUpOrDown
  addSubview(icon)
  badge.backgroundColor=NSColor.systemRed.cgColor;badge.cornerRadius=4.5;badge.frame=CGRect(x:bounds.width-11,y:2,width:9,height:9);badge.isHidden=true
  layer?.addSublayer(badge)
  setAccessibilityElement(true);setAccessibilityRole(.button)
 }
 required init?(coder:NSCoder){fatalError("not used")}
 override func mouseDown(with event:NSEvent){alphaValue=0.6}
 override func mouseUp(with event:NSEvent){
  alphaValue=1
  if bounds.contains(convert(event.locationInWindow,from:nil)){onClick?()}
 }
 override func accessibilityPerformPress()->Bool{onClick?();return true}
 override func resetCursorRects(){addCursorRect(bounds,cursor:.pointingHand)}
 func apply(_ state:UpdateUIState,tooltip:String){
  let symbol:String,tint:NSColor
  switch state{
  case .idle,.checking:symbol="arrow.triangle.2.circlepath";tint = .secondaryLabelColor
  case .available:symbol="arrow.down.circle.fill";tint = .controlAccentColor
  case .updating:symbol="arrow.triangle.2.circlepath";tint = .controlAccentColor
  case .error:symbol="exclamationmark.arrow.triangle.2.circlepath";tint = .systemRed
  }
  icon.image=NSImage(systemSymbolName:symbol,accessibilityDescription:tooltip)
  icon.contentTintColor=tint
  icon.removeAllSymbolEffects()
  switch state{
  case .checking,.updating:icon.addSymbolEffect(.rotate,options:.repeating)
  default:break
  }
  if case .available=state{badge.isHidden=false}else{badge.isHidden=true}
  toolTip=tooltip;setAccessibilityLabel(tooltip)
 }
}

/// Brief non-modal message: a transient popover at `anchor` when it is on screen, otherwise a small
/// HUD near the top right of the screen. Closes by itself after a few seconds.
enum TransientMessage {
 static func show(_ text:String,anchor:NSView?){
  let label=NSTextField(wrappingLabelWithString:text);label.font=NSFont.systemFont(ofSize:13);label.preferredMaxLayoutWidth=300
  let size=label.fittingSize,pad:CGFloat=12
  label.frame=NSRect(x:pad,y:pad,width:size.width,height:size.height)
  let content=NSView(frame:NSRect(x:0,y:0,width:size.width+2*pad,height:size.height+2*pad));content.addSubview(label)
  if let anchor,let w=anchor.window,w.isVisible,w.occlusionState.contains(.visible){
   let vc=NSViewController();vc.view=content
   let p=NSPopover();p.behavior = .transient;p.contentViewController=vc;p.contentSize=content.frame.size
   p.show(relativeTo:anchor.bounds,of:anchor,preferredEdge:.maxY)
   DispatchQueue.main.asyncAfter(deadline:.now()+4){p.performClose(nil)}
   return
  }
  let screen=NSScreen.main?.visibleFrame ?? NSRect(x:0,y:0,width:1440,height:900)
  let frame=NSRect(x:screen.maxX-content.frame.width-20,y:screen.maxY-content.frame.height-12,width:content.frame.width,height:content.frame.height)
  let panel=NSPanel(contentRect:frame,styleMask:[.borderless,.nonactivatingPanel],backing:.buffered,defer:false)
  panel.level = .floating;panel.isOpaque=false;panel.backgroundColor = .clear;panel.hasShadow=true;panel.ignoresMouseEvents=true;panel.isReleasedWhenClosed=false
  let fx=NSVisualEffectView(frame:content.frame);fx.material = .hudWindow;fx.state = .active;fx.wantsLayer=true;fx.layer?.cornerRadius=10;fx.addSubview(label)
  panel.contentView=fx;panel.orderFrontRegardless()
  DispatchQueue.main.asyncAfter(deadline:.now()+4){panel.orderOut(nil)}
 }
}

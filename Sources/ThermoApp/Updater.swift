import AppKit
import Foundation
import ThermoCore
import Darwin

// Update client (Docs/UPDATES.md): fetch + verify a signed manifest, download + verify the
// archive, stage and check the new bundle, run the root helper step when needed, then hand off
// to the NEW bundle's Resources/update-install.sh as a separate launchd job, which swaps the app,
// restarts the LaunchAgent, health-checks it and rolls back automatically on failure.

enum Updater {
 static let commonFlags=["--simulate"]
 static let applyFlags=["--simulate","--no-wait","--no-detach","--test-fail-health"]
 static let bundleID="cz.sgdovin.Thermo"
 static let defaultPrefix=URL(fileURLWithPath:"/Applications")

 struct Settings {
  var feed:URL?
  var channel:UpdateChannel = .stable
  var keys:[String]=[]
  var simulate=false
  var prefix=Updater.defaultPrefix
  var timeout:Double=60
  /// Lenient: used by status/doctor/GUI. `validated` enforces the rules for commands.
  init(args a:CLIArgs){
   let info=Bundle.main.infoDictionary ?? [:],d=UserDefaults.standard
   let feedText=a.opt("--feed") ?? d.string(forKey:"updateFeedURL") ?? (info["ThermoUpdateFeedURL"] as? String) ?? ""
   feed=feedText.isEmpty ? nil:URL(string:feedText.hasSuffix("/") ? feedText:feedText+"/")
   channel=UpdateChannel(rawValue:a.opt("--channel") ?? d.string(forKey:"updateChannel") ?? "stable") ?? .stable
   keys=(info["ThermoUpdatePublicKeys"] as? [String]) ?? []
   simulate=a.flags.contains("--simulate")
   if let p=a.opt("--prefix"){prefix=URL(fileURLWithPath:(p as NSString).expandingTildeInPath).standardizedFileURL}
   if let k=a.opt("--trust-key"){keys.append(Settings.readKey(k))}
   timeout=Double(a.opt("--timeout") ?? "60") ?? 60
  }
  static func readKey(_ k:String)->String{FileManager.default.fileExists(atPath:k) ? ((try? String(contentsOfFile:k,encoding:.utf8)) ?? "").trimmingCharacters(in:.whitespacesAndNewlines):k}
  static func validated(_ a:CLIArgs,installing:Bool)throws->Settings{
   let s=Settings(args:a)
   if let c=a.opt("--channel"),UpdateChannel(rawValue:c)==nil{throw CLIError.usage("--channel must be stable or beta")}
   if a.opt("--prefix") != nil && !s.simulate{throw CLIError.usage("--prefix is only allowed with --simulate")}
   if s.simulate && a.opt("--prefix")==nil{throw CLIError.usage("--simulate needs --prefix <dir> (never installs into /Applications)")}
   if installing && a.opt("--trust-key") != nil && !s.simulate{throw CLIError.usage("--trust-key is only allowed with --simulate when installing")}
   if a.flags.contains("--test-fail-health") && !s.simulate{throw CLIError.usage("--test-fail-health is only allowed with --simulate")}
   guard s.timeout>=5 && s.timeout<=600 else{throw CLIError.usage("--timeout must be 5–600 s")}
   return s
  }
  // Paths. Simulation keeps everything (state, staging, backup) under the prefix.
  var app:URL{prefix.appendingPathComponent("Thermo.app")}
  var root:URL{simulate ? prefix.appendingPathComponent(".thermo-updates"):FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Caches/cz.sgdovin.Thermo/Updates")}
  var backup:URL{simulate ? prefix.appendingPathComponent(".thermo-backup"):FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Caches/ThermoBuildTests")}
  var log:URL{FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs/Thermo/"+(simulate ? "update-simulate.log":"update.log"))}
  var label:String{simulate ? "cz.sgdovin.Thermo.updater-sim":"cz.sgdovin.Thermo.updater"}
  var manifestURL:URL?{feed?.appendingPathComponent(channel.rawValue+"/manifest.json")}
 }

 struct Check {
  var installed:InstalledVersion
  var manifest:UpdateManifest
  var decision:UpdateDecision
  var manifestURL:URL
  var offered:String{"\(manifest.version) (build \(manifest.build))"}
 }

 // MARK: - shared plumbing
 static func bundleVersion(_ app:URL)->InstalledVersion?{
  guard let info=NSDictionary(contentsOf:app.appendingPathComponent("Contents/Info.plist")) as? [String:Any],
        let b=(info["CFBundleVersion"] as? String).flatMap(Int.init) else{return nil}
  return InstalledVersion(version:info["CFBundleShortVersionString"] as? String ?? "?",build:b)
 }
 static func log(_ s:Settings,_ line:String){
  let f=ISO8601DateFormatter(),text="\(f.string(from:Date())) [client \(getpid())] \(line)\n"
  try? FileManager.default.createDirectory(at:s.log.deletingLastPathComponent(),withIntermediateDirectories:true)
  if let h=try? FileHandle(forWritingTo:s.log){h.seekToEndOfFile();h.write(Data(text.utf8));try? h.close()}else{try? Data(text.utf8).write(to:s.log)}
 }
 static func fetch(_ url:URL,max:Int)throws->Data{
  switch url.scheme{
  case "file":
   let attrs=try FileManager.default.attributesOfItem(atPath:url.path)
   guard ((attrs[.size] as? NSNumber)?.intValue ?? .max)<=max else{throw CLIError.failed("\(url.lastPathComponent) too large",ExitCode.feedUnavailable)}
   return try Data(contentsOf:url)
  case "https":
   var out:Result<Data,Error> = .failure(CLIError.failed("timeout",ExitCode.feedUnavailable))
   let sem=DispatchSemaphore(value:0)
   var req=URLRequest(url:url,cachePolicy:.reloadIgnoringLocalCacheData,timeoutInterval:30);req.setValue("Thermo-Updater",forHTTPHeaderField:"User-Agent")
   URLSession.shared.dataTask(with:req){d,r,e in
    if let e{out = .failure(e)}else if let h=r as? HTTPURLResponse,h.statusCode != 200{out = .failure(CLIError.failed("HTTP \(h.statusCode) for \(url.absoluteString)",ExitCode.feedUnavailable))}
    else if let d,d.count<=max{out = .success(d)}else{out = .failure(CLIError.failed("response too large",ExitCode.feedUnavailable))}
    sem.signal()}.resume()
   sem.wait();return try out.get()
  default:throw CLIError.usage("feed must be file:// or https:// (got \(url.scheme ?? "none"))")
  }
 }
 static func download(_ url:URL,to dest:URL,max:Int64)throws{
  try? FileManager.default.removeItem(at:dest)
  switch url.scheme{
  case "file":try FileManager.default.copyItem(at:url,to:dest)
  case "https":
   var failure:Error?;let sem=DispatchSemaphore(value:0)
   URLSession.shared.downloadTask(with:URLRequest(url:url,cachePolicy:.reloadIgnoringLocalCacheData,timeoutInterval:120)){tmp,r,e in
    if let e{failure=e}else if let h=r as? HTTPURLResponse,h.statusCode != 200{failure=CLIError.failed("HTTP \(h.statusCode) for \(url.absoluteString)",ExitCode.feedUnavailable)}
    else if let tmp{do{try FileManager.default.moveItem(at:tmp,to:dest)}catch{failure=error}}
    sem.signal()}.resume()
   sem.wait();if let failure{throw failure}
  default:throw CLIError.usage("archive URL must be file:// or https://")
  }
 }
 static func check(_ s:Settings)throws->Check{
  guard let murl=s.manifestURL else{throw CLIError.failed("updates are not configured: no feed URL (use --feed, or: defaults write cz.sgdovin.Thermo updateFeedURL <url>)",ExitCode.notConfigured)}
  guard !s.keys.isEmpty else{throw CLIError.failed("updates are not configured: this build embeds no trusted update key (Config/UpdatePublicKeys.txt)",ExitCode.notConfigured)}
  let installed=bundleVersion(s.app) ?? (s.simulate ? nil:bundleVersion(Bundle.main.bundleURL))
  guard let installed else{throw CLIError.failed("no Thermo.app in \(s.prefix.path)",ExitCode.failure)}
  let bytes:Data,sig:Data
  do{bytes=try fetch(murl,max:UpdateManifest.maxBytes);sig=try fetch(murl.deletingPathExtension().appendingPathExtension("sig"),max:512)}
  catch let e as CLIError{throw e}catch{throw CLIError.failed("cannot fetch \(murl.absoluteString): \(error.localizedDescription)",ExitCode.feedUnavailable)}
  let m=try UpdateSignature.open(manifest:bytes,signature:sig,trustedKeys:s.keys)
  let c=Check(installed:installed,manifest:m,decision:UpdateDecision.evaluate(m,installed:installed,channel:s.channel,os:ProcessInfo.processInfo.operatingSystemVersion),manifestURL:murl)
  record(s,c);return c
 }
 static func describe(_ d:UpdateDecision)->String{switch d{
  case .upToDate:return "up-to-date";case .available:return "available";case .downgradeRefused:return "downgrade-refused"
  case .requiresNewerOS:return "requires-newer-macos";case .inconsistentVersion:return "inconsistent-version";case .wrongChannel:return "wrong-channel"}}
 static func record(_ s:Settings,_ c:Check){
  let o:[String:Any]=["checkedAt":ISO8601DateFormatter().string(from:Date()),"status":describe(c.decision),"installed":"\(c.installed.version) (build \(c.installed.build))","available":c.offered,"version":c.manifest.version,"build":c.manifest.build,"notes":c.manifest.notes,"channel":s.channel.rawValue,"feed":c.manifestURL.absoluteString]
  try? FileManager.default.createDirectory(at:s.root,withIntermediateDirectories:true)
  if let d=try? JSONSerialization.data(withJSONObject:o,options:[.sortedKeys,.prettyPrinted]){try? d.write(to:s.root.appendingPathComponent("last-check.json"),options:.atomic)}
 }
 static func readJSON(_ u:URL)->[String:Any]?{(try? Data(contentsOf:u)).flatMap{try? JSONSerialization.jsonObject(with:$0)} as? [String:Any]}
 static func lastCheck(_ s:Settings=Settings(args:CLIArgs()))->[String:Any]?{readJSON(s.root.appendingPathComponent("last-check.json"))}
 static func lastResult(simulated:Bool,_ s:Settings=Settings(args:CLIArgs()))->[String:Any]?{readJSON(s.root.appendingPathComponent("state.json"))}
 static func sh(_ path:String,_ args:[String],timeout:Double=120)->(Int32,String){
  let p=Process(),pipe=Pipe();p.executableURL=URL(fileURLWithPath:path);p.arguments=args;p.standardOutput=pipe;p.standardError=pipe;p.standardInput=FileHandle.nullDevice
  do{try p.run()}catch{return (-1,error.localizedDescription)}
  let killer=DispatchWorkItem{if p.isRunning{p.terminate()}};DispatchQueue.global().asyncAfter(deadline:.now()+timeout,execute:killer)
  let d=pipe.fileHandleForReading.readDataToEndOfFile();p.waitUntilExit();killer.cancel()
  return (p.terminationStatus,String(decoding:d,as:UTF8.self))
 }
 static func lock(_ s:Settings)throws->Int32{
  try FileManager.default.createDirectory(at:s.root,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700])
  let fd=open(s.root.appendingPathComponent("update.lock").path,O_CREAT|O_RDWR,0o600)
  guard fd>=0,flock(fd,LOCK_EX|LOCK_NB)==0 else{if fd>=0{close(fd)};throw CLIError.failed("another update is in progress",ExitCode.busy)}
  return fd
 }

 // MARK: - staging (download → verify → unpack → verify bundle → root step)
 struct Staged{var app:URL;var dir:URL;var rootStep:HelperPlan}
 static func stage(_ s:Settings,_ c:Check,progress:(String)->Void)throws->Staged{
  let m=c.manifest,dir=s.root.appendingPathComponent(String(m.build))
  try? FileManager.default.removeItem(at:dir)
  try FileManager.default.createDirectory(at:dir,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700])
  guard let zipURL=URL(string:m.url,relativeTo:c.manifestURL)?.absoluteURL else{throw UpdateError.invalidManifest("bad url")}
  let zip=dir.appendingPathComponent("Thermo-\(m.version)-\(m.build).zip")
  progress("Downloading \(zipURL.absoluteString)");log(s,"download \(zipURL.absoluteString)")
  do{try download(zipURL,to:zip,max:m.size)}catch let e as CLIError{throw e}catch{throw CLIError.failed("download failed: \(error.localizedDescription)",ExitCode.feedUnavailable)}
  try UpdateArchive.verify(zip,manifest:m);progress("Archive size and SHA-256 verified");log(s,"archive verified sha256=\(m.sha256)")
  let unpacked=dir.appendingPathComponent("unpacked")
  let (uc,uo)=sh("/usr/bin/ditto",["-x","-k",zip.path,unpacked.path])
  guard uc==0 else{throw UpdateError.bundleMismatch("unzip failed: "+uo)}
  let items=try FileManager.default.contentsOfDirectory(atPath:unpacked.path).filter{$0 != "__MACOSX"}
  guard items==["Thermo.app"] else{throw UpdateError.bundleMismatch("archive must contain only Thermo.app (has \(items))")}
  let app=unpacked.appendingPathComponent("Thermo.app")
  guard let info=NSDictionary(contentsOf:app.appendingPathComponent("Contents/Info.plist")) as? [String:Any],info["CFBundleIdentifier"] as? String==bundleID else{throw UpdateError.bundleMismatch("bundle identifier")}
  guard bundleVersion(app)==InstalledVersion(version:m.version,build:m.build) else{throw UpdateError.bundleMismatch("Info.plist version/build differ from the manifest")}
  let (cc,co)=sh("/usr/bin/codesign",["--verify","--deep","--strict",app.path])
  guard cc==0 else{throw UpdateError.bundleMismatch("codesign --verify failed: "+co)}
  let th=ThermoCommands.fileHash(app.path+"/Contents/Helpers/thermo-trace"),ah=ThermoCommands.fileHash(app.path+"/Contents/Helpers/thermo-agent")
  guard th==m.helpers.traceSha256,ah==m.helpers.agentSha256 else{throw UpdateError.bundleMismatch("helper hashes differ from the manifest")}
  guard FileManager.default.fileExists(atPath:app.path+"/Contents/Resources/update-install.sh") else{throw UpdateError.bundleMismatch("bundle has no update-install.sh")}
  progress("Bundle \(m.version) (build \(m.build)) verified: Info.plist, code signature, helper hashes");log(s,"bundle verified")
  let plan=HelperPlan.decide(manifest:m.helpers,installedTrace:ThermoCommands.fileHash(ThermoCommands.helperRoot+"/thermo-trace"),installedAgent:ThermoCommands.fileHash(ThermoCommands.helperRoot+"/thermo-agent"))
  if case .rootStepRequired(let t,let a)=plan{
   let what=[t ? "thermo-trace":nil,a ? "thermo-agent":nil].compactMap{$0}.joined(separator:", ")
   if s.simulate{progress("Root step needed (\(what) changed) — skipped in simulation");log(s,"simulate: root step would run for \(what)")}
   else{try rootStep(s,app:app,manifest:m,what:what,progress:progress)}
  }else{progress("Collector helpers unchanged — no root step");log(s,"helpers unchanged")}
  return Staged(app:app,dir:dir,rootStep:plan)
 }
 static func rootCommand(app:URL,m:UpdateManifest)->[String]{
  [app.path+"/Contents/Resources/install-collector.sh",app.path+"/Contents/Helpers/thermo-trace",m.helpers.traceSha256,app.path+"/Contents/Helpers/thermo-agent",m.helpers.agentSha256,String(getuid())]
 }
 static func rootStep(_ s:Settings,app:URL,manifest m:UpdateManifest,what:String,progress:(String)->Void)throws{
  // Same invocation as Tools/install-local.sh: script body via -c, never a prompt (sudo -n).
  let args=rootCommand(app:app,m:m),body=(try? String(contentsOfFile:args[0],encoding:.utf8)) ?? ""
  progress("Installing changed collector helpers (\(what)) with sudo -n");log(s,"root step: sudo -n for \(what)")
  let (code,out)=sh("/usr/bin/sudo",["-n","/bin/zsh","-f","-c",body,"thermo-collector"]+args.dropFirst())
  let ok=code==0 && ThermoCommands.fileHash(ThermoCommands.helperRoot+"/thermo-trace")==m.helpers.traceSha256 && ThermoCommands.fileHash(ThermoCommands.helperRoot+"/thermo-agent")==m.helpers.agentSha256
  if !ok{
   let cmd="sudo /bin/zsh -f "+args.map{"'"+$0.replacingOccurrences(of:"'",with:"'\\''")+"'"}.joined(separator:" ")
   log(s,"root step failed (\(code)): \(out.trimmingCharacters(in:.whitespacesAndNewlines))")
   throw CLIError.failed("this update changes the root collector helpers (\(what)) and passwordless sudo is not available.\nRun once in a terminal, then rerun 'thermo update':\n  \(cmd)",ExitCode.rootStepRequired)
  }
 }

 // MARK: - hand-off to the detached installer
 static func handoff(_ s:Settings,mode:String,app:URL,expected:InstalledVersion,detach:Bool,failHealth:Bool=false,keepPID:Int32=getpid())throws->String{
  let id=UUID().uuidString.lowercased(),fm=FileManager.default
  try fm.createDirectory(at:s.root,withIntermediateDirectories:true);try fm.createDirectory(at:s.backup,withIntermediateDirectories:true);try fm.createDirectory(at:s.log.deletingLastPathComponent(),withIntermediateDirectories:true)
  // Run a private copy: the bundle that holds the script is moved during the swap.
  let script=s.root.appendingPathComponent("update-install-\(id).sh")
  try fm.copyItem(at:app.appendingPathComponent("Contents/Resources/update-install.sh"),to:script)
  var argv=["/bin/zsh","-f",script.path,mode,"--app",app.path,"--prefix",s.prefix.path,"--backup",s.backup.path,"--updates",s.root.path,"--expected-build",String(expected.build),"--expected-version",expected.version,
            "--run-id",id,"--state",s.root.appendingPathComponent("state.json").path,"--log",s.log.path,"--timeout",String(Int(s.timeout)),"--keep-pid",String(keepPID),"--label",s.label]
  if s.simulate{argv.append("--simulate")};if failHealth{argv.append("--test-fail-health")}
  log(s,"handoff \(mode) run=\(id) detach=\(detach) script=\(script.path)")
  if !detach{let (code,out)=sh(argv[0],Array(argv.dropFirst()),timeout:s.timeout+120);if !out.isEmpty{fputs(out,stderr)};log(s,"inline installer exit \(code)");return id}
  // A separate launchd job survives the bootout of cz.sgdovin.Thermo (which kills the GUI and its children).
  let plist=s.root.appendingPathComponent("updater.plist")
  let job:[String:Any]=["Label":s.label,"ProgramArguments":argv,"RunAtLoad":true,"KeepAlive":false,"ProcessType":"Interactive","StandardOutPath":s.log.path,"StandardErrorPath":s.log.path]
  try PropertyListSerialization.data(fromPropertyList:job,format:.xml,options:0).write(to:plist,options:.atomic)
  let domain="gui/\(getuid())"
  _ = sh("/bin/launchctl",["bootout",domain+"/"+s.label])
  var (code,out)=sh("/bin/launchctl",["bootstrap",domain,plist.path])
  if code != 0{usleep(500_000);(code,out)=sh("/bin/launchctl",["bootstrap",domain,plist.path])}
  guard code==0 else{throw CLIError.failed("launchctl bootstrap of the installer failed: "+out,ExitCode.failure)}
  return id
 }
 static func wait(_ s:Settings,run id:String)->[String:Any]?{
  let state=s.root.appendingPathComponent("state.json"),deadline=Date().addingTimeInterval(s.timeout+90)
  while Date()<deadline{
   if let o=readJSON(state),o["runId"] as? String==id,let r=o["result"] as? String,r != "running"{return o}
   usleep(250_000)
  }
  return nil
 }
 static func confirm(_ a:CLIArgs,_ question:String)throws{
  if a.flags.contains("--yes"){return}
  guard isatty(0) != 0 else{throw CLIError.failed("not a terminal: add --yes to proceed without confirmation",ExitCode.actionRequired)}
  print(question+" [y/N] ",terminator:"");fflush(stdout)
  guard let r=readLine()?.lowercased(),r=="y" || r=="yes" else{throw CLIError.failed("cancelled",ExitCode.actionRequired)}
 }
 static func report(_ a:CLIArgs,_ o:[String:Any]?,json:[String:Any])->Int32{
  guard let o else{if a.json{Out.json(json.merging(["result":"timeout"]){$1})};Out.err("no result from the installer yet; see 'thermo update status' and the log");return ExitCode.failure}
  let r=o["result"] as? String ?? "?"
  if a.json{Out.json(json.merging(o){$1})}else{print("Installer: \(r) — \(o["message"] as? String ?? "")")}
  return r=="installed" || r=="restored" ? ExitCode.ok:r=="rolled_back" ? ExitCode.rolledBack:ExitCode.failure
 }

 // MARK: - commands
 static func checkCommand(_ a:CLIArgs)throws->Int32{
  let s=try Settings.validated(a,installing:false),c=try check(s)
  let st=describe(c.decision)
  if a.json{Out.json(["status":st,"installed":["version":c.installed.version,"build":c.installed.build],"available":["version":c.manifest.version,"build":c.manifest.build,"notes":c.manifest.notes,"publishedAt":c.manifest.publishedAt,"minimumOS":c.manifest.minimumOS],"channel":s.channel.rawValue,"manifest":c.manifestURL.absoluteString])}
  else{
   Out.table([["Installed","\(c.installed.version) (build \(c.installed.build))"],["Available",c.offered+" · "+s.channel.rawValue+" · "+c.manifest.publishedAt]])
   switch c.decision{
   case .available:print("\nUpdate available.\n"+c.manifest.notes+"\nInstall with: thermo update apply")
   case .upToDate:print("\nUp to date.")
   case .downgradeRefused:print("\nThe feed offers an older build; downgrades are refused (use 'thermo update rollback').")
   case .requiresNewerOS(let v):print("\nThe update requires macOS \(v) or newer.")
   case .inconsistentVersion:print("\nRefused: a higher build with a lower version (publisher error).")
   case .wrongChannel:print("\nRefused: the manifest is not for channel \(s.channel.rawValue).")
   }
  }
  switch c.decision{case .available:return ExitCode.updateAvailable;case .inconsistentVersion,.wrongChannel:return ExitCode.verificationFailed;default:return ExitCode.ok}
 }
 static func applyCommand(_ a:CLIArgs)throws->Int32{
  let s=try Settings.validated(a,installing:true)
  let fd=try lock(s);defer{close(fd)}
  let say:(String)->Void={if !a.json{print($0)}}
  let c=try check(s)
  guard c.decision == .available else{
   if a.json{Out.json(["result":"nothing-to-do","status":describe(c.decision),"installed":c.installed.build,"available":c.manifest.build])}else{print("Nothing to install: \(describe(c.decision)) (installed \(c.installed.version) build \(c.installed.build), feed \(c.offered)).")}
   return c.decision == .inconsistentVersion || c.decision == .wrongChannel ? ExitCode.verificationFailed:ExitCode.ok
  }
  say("Update \(c.installed.version) (build \(c.installed.build)) → \(c.offered)"+(s.simulate ? " [simulation into \(s.prefix.path)]":""))
  if !c.manifest.notes.isEmpty{say(c.manifest.notes)}
  try confirm(a,"Install \(c.offered)"+(s.simulate ? " into \(s.prefix.path)":" and restart Thermo")+"?")
  let staged=try stage(s,c,progress:say)
  let id=try handoff(s,mode:"install",app:staged.app,expected:InstalledVersion(version:c.manifest.version,build:c.manifest.build),detach:!a.flags.contains("--no-detach"),failHealth:a.flags.contains("--test-fail-health"))
  say("Installer started (run \(id)); log: \(s.log.path)")
  let base:[String:Any]=["runId":id,"from":c.installed.build,"to":c.manifest.build,"simulate":s.simulate]
  if a.flags.contains("--no-wait"){if a.json{Out.json(base.merging(["result":"started"]){$1})};return ExitCode.ok}
  return report(a,wait(s,run:id),json:base)
 }
 static func rollbackCommand(_ a:CLIArgs)throws->Int32{
  let s=try Settings.validated(a,installing:true)
  let fd=try lock(s);defer{close(fd)}
  let previous=s.backup.appendingPathComponent("Thermo-previous.app")
  guard let prev=bundleVersion(previous) else{throw CLIError.failed("no previous copy at \(previous.path)",ExitCode.failure)}
  let cur=bundleVersion(s.app)
  if !a.json{print("Roll back \(cur.map{"\($0.version) (build \($0.build))"} ?? "nothing") → \(prev.version) (build \(prev.build))"+(s.simulate ? " [simulation in \(s.prefix.path)]":""))}
  try confirm(a,"Restore \(prev.version) (build \(prev.build))?")
  // The installer script comes from the current install (≥0.7.0) or, failing that, from this binary's bundle.
  let source=FileManager.default.fileExists(atPath:s.app.path+"/Contents/Resources/update-install.sh") ? s.app:Bundle.main.bundleURL
  let id=try handoff(s,mode:"rollback",app:source,expected:prev,detach:!a.flags.contains("--no-detach"))
  if !a.json{print("Installer started (run \(id)); log: \(s.log.path)")}
  let base:[String:Any]=["runId":id,"from":cur?.build ?? 0,"to":prev.build,"simulate":s.simulate]
  if a.flags.contains("--no-wait"){if a.json{Out.json(base.merging(["result":"started"]){$1})};return ExitCode.ok}
  return report(a,wait(s,run:id),json:base)
 }
 static func statusCommand(_ a:CLIArgs)throws->Int32{
  let s=Settings(args:a),last=lastCheck(s),result=lastResult(simulated:s.simulate,s)
  if a.json{Out.json(["feed":s.feed?.absoluteString ?? NSNull(),"channel":s.channel.rawValue,"trusted_keys":s.keys.count,"last_check":last ?? NSNull(),"last_result":result ?? NSNull(),"log":s.log.path as String]);return ExitCode.ok}
  Out.table([["Feed",s.feed?.absoluteString ?? "not configured"],["Channel",s.channel.rawValue],["Trusted keys","\(s.keys.count)"],
             ["Last check",last.map{"\($0["status"] ?? "?") at \($0["checkedAt"] ?? "?"), offered \($0["available"] ?? "?")"} ?? "never"],
             ["Last install",result.map{"\($0["mode"] ?? "?") \($0["result"] ?? "?") at \($0["at"] ?? "?"): \($0["message"] ?? "")"} ?? "none"],["Log",s.log.path]])
  return ExitCode.ok
 }
}

// MARK: - GUI hook
/// Polls the feed (2 min after launch, then every 4 h) and drives the "Aktualizovat" menu item.
final class UpdateMonitor {
 static let interval:TimeInterval=4*3600
 private(set) var available:Updater.Check?
 private(set) var busy=false
 var onChange:(()->Void)?
 private var timer:Timer?
 private let queue=DispatchQueue(label:"cz.thermo.updates",qos:.utility)
 var configured:Bool{let s=Updater.Settings(args:CLIArgs());return s.feed != nil && !s.keys.isEmpty}
 func start(){
  guard configured else{return}
  DispatchQueue.main.asyncAfter(deadline:.now()+120){[weak self] in self?.check(nil)}
  timer=Timer.scheduledTimer(withTimeInterval:Self.interval,repeats:true){[weak self] _ in self?.check(nil)}
 }
 func check(_ done:((Result<Updater.Check,Error>)->Void)?){
  guard !busy else{return};busy=true
  queue.async{[weak self] in
   let r=Result{try Updater.check(Updater.Settings(args:CLIArgs()))}
   DispatchQueue.main.async{guard let self else{return};self.busy=false
    if case .success(let c)=r{self.available=c.decision == .available ? c:nil}
    self.onChange?();done?(r)}
  }
 }
 var menuTitle:String{
  let en=L.language=="en"
  if let c=available{return (en ? "Update to ":"Aktualizovat na ")+c.offered+"…"}
  return en ? "Check for Updates…":"Zkontrolovat aktualizace…"
 }
 /// Menu action: check when nothing is known, otherwise confirm and run the same apply path as the CLI.
 func userAction(){
  let en=L.language=="en"
  guard configured else{alert(en ? "Updates are not configured":"Aktualizace nejsou nastavené",en ? "Set the feed with: defaults write cz.sgdovin.Thermo updateFeedURL <url>":"Nastavte zdroj: defaults write cz.sgdovin.Thermo updateFeedURL <url>");return}
  guard let c=available else{
   check{[weak self] r in
    switch r{
    case .failure(let e):self?.alert(en ? "Update check failed":"Kontrola aktualizací selhala",String(describing:e))
    case .success(let c):if c.decision == .available{self?.userAction()}else{self?.alert(en ? "Thermo is up to date":"Thermo je aktuální","\(c.installed.version) (build \(c.installed.build))")}
    }
   };return
  }
  let a=NSAlert();a.messageText=(en ? "Update Thermo to ":"Aktualizovat Thermo na ")+c.offered+"?";a.informativeText=c.manifest.notes+(en ? "\n\nThermo restarts; a failed start is rolled back automatically.":"\n\nThermo se restartuje; neúspěšný start se automaticky vrátí.")
  a.addButton(withTitle:en ? "Update":"Aktualizovat");a.addButton(withTitle:en ? "Cancel":"Zrušit")
  NSApp.activate(ignoringOtherApps:true)
  guard a.runModal() == .alertFirstButtonReturn else{return}
  busy=true;onChange?()
  queue.async{[weak self] in
   let s=Updater.Settings(args:CLIArgs())
   do{
    let fd=try Updater.lock(s);defer{close(fd)}
    let fresh=try Updater.check(s);guard fresh.decision == .available else{throw CLIError.failed("nothing to install",ExitCode.ok)}
    let staged=try Updater.stage(s,fresh){Updater.log(s,"gui: "+$0)}
    _ = try Updater.handoff(s,mode:"install",app:staged.app,expected:InstalledVersion(version:fresh.manifest.version,build:fresh.manifest.build),detach:true)
    // The installer now boots out this LaunchAgent; nothing else to do here.
   }catch{
    DispatchQueue.main.async{self?.busy=false;self?.onChange?();self?.alert(en ? "Update failed":"Aktualizace selhala",String(describing:error))}
   }
  }
 }
 private func alert(_ title:String,_ text:String){
  let a=NSAlert();a.messageText=title;a.informativeText=text;NSApp.activate(ignoringOtherApps:true);a.runModal()
 }
}

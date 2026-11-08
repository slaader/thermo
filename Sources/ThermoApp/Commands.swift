import Foundation
import ThermoCore
import CThermo
import Darwin

// Subcommand CLI (Docs/CLI.md). `thermo <command> [<subcommand>] [options]`.
// Anything that starts with "-" (or no arguments at all) is left to the legacy flag parser in
// CLI.swift and then to the GUI, so `Thermo --background --no-widgets` keeps working unchanged.

struct CLICommand {
 let path:[String]
 let usage:String
 let summary:String
 var details:String=""
 /// Extra accepted flags/options not shown in the usage line (test hooks, internal use).
 var flags:[String]=[]
 var hidden=false
 let run:(CLIArgs)throws->Int32
 var spec:CLISpec{CLISpec(usage:usage,path:path,extra:flags)}
}

enum Out {
 /// Optionals inside `Any` (e.g. `x ?? NSNull()` picking the Optional overload) are not valid JSON
 /// objects for JSONSerialization; unwrap them recursively and map nil to null.
 static func plain(_ v:Any)->Any{
  let m=Mirror(reflecting:v)
  if m.displayStyle == .optional{return m.children.first.map{plain($0.value)} ?? NSNull()}
  if let d=v as? [String:Any]{return d.mapValues(plain)}
  if let a=v as? [Any]{return a.map(plain)}
  return v
 }
 static func json(_ raw:Any){
  let object=plain(raw)
  guard JSONSerialization.isValidJSONObject(object) else{err("internal error: output is not JSON-serialisable");return}
  if let d=try? JSONSerialization.data(withJSONObject:object,options:[.sortedKeys,.prettyPrinted,.withoutEscapingSlashes]),let s=String(data:d,encoding:.utf8){print(s)}
 }
 static func encodable<T:Encodable>(_ v:T){let e=JSONEncoder();e.outputFormatting=[.sortedKeys,.prettyPrinted,.withoutEscapingSlashes];if let d=try? e.encode(v),let s=String(data:d,encoding:.utf8){print(s)}}
 static func err(_ s:String){fputs("thermo: "+s+"\n",stderr)}
 static func gb(_ b:UInt64?)->String{b.map{String(format:"%.1f GB",Double($0)/1e9)} ?? "—"}
 // Memory in binary GB (2^30 B), the unit Activity Monitor, the main window and Home Hub use. Disks stay decimal.
 static func mem(_ b:UInt64?)->String{b.map{String(format:"%.1f GB",Double($0)/1073741824)} ?? "—"}
 static func pct(_ v:Double?)->String{v.map{String(format:"%.0f %%",$0)} ?? "—"}
 static func temp(_ v:Double?)->String{v.map{String(format:"%.0f °C",$0)} ?? "—"}
 static func table(_ rows:[[String]]){
  guard let n=rows.map(\.count).max() else{return}
  let w=(0..<n).map{c in rows.map{c<$0.count ? $0[c].count:0}.max() ?? 0}
  for r in rows{print(r.enumerated().map{$0.offset==r.count-1 ? $0.element:$0.element.padding(toLength:w[$0.offset],withPad:" ",startingAt:0)}.joined(separator:"  "))}
 }
 static func time(_ t:Double)->String{let f=DateFormatter();f.dateFormat="yyyy-MM-dd HH:mm:ss";return f.string(from:Date(timeIntervalSince1970:t))}
}

enum ThermoCommands {
 static let launcherDirs=["/opt/homebrew/bin","/usr/local/bin",NSHomeDirectory()+"/.local/bin"]
 static let agentLabel="cz.sgdovin.Thermo"
 static let helperRoot="/Library/PrivilegedHelperTools/cz.sgdovin.Thermo"

 /// nil = not a subcommand invocation (legacy flags or GUI).
 static func dispatch(_ argv:[String])->Int32?{
  let rest=Array(argv.dropFirst())
  if rest==["--version"] || rest==["-V"]{ThermoCLI.active=true;return guarded{try version(CLIArgs())}}
  if rest.first=="--help" || rest.first=="-h"{ThermoCLI.active=true;print(overview());return ExitCode.ok}
  guard let first=rest.first,!first.hasPrefix("-") else{return nil}
  ThermoCLI.active=true
  let args:CLIArgs
  do{args=try CLIArgs.parse(rest)}catch{Out.err("\(error)");return ExitCode.usage}
  if args.words.first=="help"{return help(Array(args.words.dropFirst()))}
  // Longest matching command path.
  guard let cmd=commands.filter({args.words.starts(with:$0.path)}).max(by:{$0.path.count<$1.path.count}) else{
   if args.words.count==1,commands.contains(where:{$0.path.first==first}){return help([first])}
   if commands.contains(where:{$0.path.first==first}){Out.err("unknown subcommand: "+args.words.joined(separator:" "));print(usageOf(group:first))}
   else{Out.err("unknown command: \(first)\nRun 'thermo help' for the list of commands.")}
   return ExitCode.usage
  }
  if args.flags.contains("--help"){return help(cmd.path)}
  var a=args;a.words=Array(args.words.dropFirst(cmd.path.count))
  // Strict: positional arity, flags and value options come from the usage line (plus hidden extras),
  // so `thermo update chekc` is a usage error (exit 2) before anything touches the network or disk.
  if let problem=cmd.spec.violation(a){
   Out.err(problem+" for '"+cmd.path.joined(separator:" ")+"'\nUsage: "+cmd.usage)
   return ExitCode.usage
  }
  return guarded{try cmd.run(a)}
 }
 static func guarded(_ f:()throws->Int32)->Int32{
  do{return try f()}
  catch let e as CLIError{Out.err(e.description);return e.code}
  catch let e as UpdateError{Out.err(e.description);return ExitCode.verificationFailed}
  catch{Out.err(error.localizedDescription);return ExitCode.failure}
 }

 // MARK: - command table
 static let commands:[CLICommand]=[
  CLICommand(path:["status"],usage:"thermo status [--json]",summary:"Installed version, LaunchAgent, collector helpers, sharing and update state",run:status),
  CLICommand(path:["doctor"],usage:"thermo doctor [--json]",summary:"Check the installation and print fixes; exit 1 if any check fails",run:doctor),
  CLICommand(path:["version"],usage:"thermo version [--json]",summary:"Version (semver) and build of this binary; also --version",run:version),
  CLICommand(path:["sensors"],usage:"thermo sensors [--json]",summary:"One local sensor read: GPU, memory pressure, swap, memory",details:"Same data as the legacy --sensors flag (which always prints JSON).",run:sensors),
  CLICommand(path:["disks"],usage:"thermo disks [--json]",summary:"Local disk space as reported to Home Hub",run:disks),
  CLICommand(path:["minutes"],usage:"thermo minutes [--last <minutes>] [--limit <n>] [--json]",summary:"Per-minute history rows stored on this Mac (default: last 15 minutes)",run:minutes),
  CLICommand(path:["samples"],usage:"thermo samples --host <id|name> [--limit <n>] [--json]",summary:"Latest 1 s readings from a paired Mac over the pull API",details:"1 s readings live only in the running collector's memory, so they are read over the network from a paired host (use the local Mac's own pairing to read it).",run:samples),
  CLICommand(path:["hosts","list"],usage:"thermo hosts list [--json]",summary:"Paired Macs this Mac shows",run:hostsList),
  CLICommand(path:["hosts","add"],usage:"thermo hosts add <hostname> --username <user>",summary:"Set up a Mac over SSH (password on stdin) and pair it",details:"Alias of --add-host <hostname> --username <user>. Quit Thermo first.",run:{try legacy(["--add-host",try $0.word(0,"hostname"),"--username",try $0.need("--username")])}),
  CLICommand(path:["hosts","login"],usage:"thermo hosts login <host> --username <user> [--accept-pin <fingerprint>] [--label <label>] [--test]",summary:"Sign in to a Mac with a connection account (password on stdin)",details:"Without --accept-pin prints the TLS fingerprint and exits 3. --test signs in without saving (alias of --login-test). Alias of --login-host.",flags:["--test"],run:hostsLogin),
  CLICommand(path:["hosts","remove"],usage:"thermo hosts remove <id|name>",summary:"Forget a paired Mac locally (does not revoke its token remotely; quit Thermo first)",run:hostsRemove),
  CLICommand(path:["hosts","test"],usage:"thermo hosts test <id|name> [--seconds <s>] [--select-pid <pid>] [--dump-last <file>] [--subscription-cycle] [--bad-token] [--bad-pin] [--verbose]",summary:"Live stream test against a paired Mac (JSON report); alias of --network-test",flags:["--subscription-cycle","--bad-token","--bad-pin"],run:{a in var l=["--network-test",try resolveHost(try a.word(0,"host"))];for o in ["--seconds","--select-pid","--dump-last"]{if let v=a.opt(o){l+=[o,v]}};l+=a.flags.intersection(["--subscription-cycle","--bad-token","--bad-pin","--verbose"]).sorted();return try legacy(l)}),
  CLICommand(path:["hosts","pull-test"],usage:"thermo hosts pull-test <id|name> [--seconds <s>] [--interval <s>]",summary:"Poll a paired Mac like Home Hub does (JSON report); alias of --pull-test",run:{a in var l=["--pull-test",try resolveHost(try a.word(0,"host"))];for o in ["--seconds","--interval"]{if let v=a.opt(o){l+=[o,v]}};return try legacy(l)}),
  CLICommand(path:["accounts","list"],usage:"thermo accounts list [--json]",summary:"Connection accounts other Macs and Home Hub sign in with",run:accountsList),
  CLICommand(path:["accounts","add"],usage:"thermo accounts add <username>",summary:"Create or reset an account; password is read from stdin (prompted on a terminal)",run:accountsAdd),
  CLICommand(path:["accounts","remove"],usage:"thermo accounts remove <username>",summary:"Delete an account",run:{a in let u=try a.word(0,"username").lowercased();guard try PrivateFiles.removeAccount(u) else{Out.err("no such account: "+u);return ExitCode.failure};print("Account "+u+" removed");return ExitCode.ok}),
  CLICommand(path:["sharing","info"],usage:"thermo sharing info [--json]",summary:"Sharing state, TLS fingerprint, accounts and peers",run:sharingInfo),
  CLICommand(path:["sharing","enable"],usage:"thermo sharing enable",summary:"Enable sharing (quit Thermo first); alias of --enable-sharing",run:{_ in try legacy(["--enable-sharing"])}),
  CLICommand(path:["sharing","export-invite"],usage:"thermo sharing export-invite <file> --hostname <name> [--client-id <id>]",summary:"Write a pairing invite file; alias of --export-invite",run:{a in var l=["--export-invite",try a.word(0,"file"),"--hostname",try a.need("--hostname")];if let c=a.opt("--client-id"){l+=["--client-id",c]};return try legacy(l)}),
  CLICommand(path:["sharing","import-invite"],usage:"thermo sharing import-invite <file>",summary:"Add a paired Mac from an invite file; alias of --import-invite",run:{a in try legacy(["--import-invite",try a.word(0,"file")])}),
  CLICommand(path:["sharing","revoke-legacy"],usage:"thermo sharing revoke-legacy",summary:"Drop pre-account pairing tokens; alias of --revoke-legacy-pairings",run:{_ in try legacy(["--revoke-legacy-pairings"])}),
  CLICommand(path:["widgets","reload"],usage:"thermo widgets reload",summary:"Ask WidgetKit to reload Thermo widgets; alias of --reload-widgets",run:{_ in try legacy(["--reload-widgets"])}),
  CLICommand(path:["debug","askpass-self-test"],usage:"thermo debug askpass-self-test",summary:"Askpass broker self-test; alias of --askpass-self-test",run:{_ in try legacy(["--askpass-self-test"])}),
  CLICommand(path:["update"],usage:"thermo update [--open] [--yes] [--feed <url>] [--timeout <s>] [--allow-quarantined] [--no-wait] [--no-detach] [--simulate --prefix <dir> --trust-key <key>] [--json]",summary:"Install the newer build if there is one (no confirmation); reopens the main window if it was open (--open: always); same as 'thermo update apply'",flags:Updater.testFlags,run:{try Updater.applyCommand($0)}),
  CLICommand(path:["update","check"],usage:"thermo update check [--feed <url>] [--allow-quarantined] [--simulate --prefix <dir> --trust-key <key>] [--json]",summary:"Ask the update feed for a newer build; exit 0 up to date, 10 available",run:{try Updater.checkCommand($0)}),
  CLICommand(path:["update","apply"],usage:"thermo update apply [--open] [--yes] [--feed <url>] [--timeout <s>] [--allow-quarantined] [--no-wait] [--no-detach] [--simulate --prefix <dir> --trust-key <key>] [--json]",summary:"Download, verify and install the newer build, then health-check it (auto-rollback)",details:"Never asks for confirmation; --yes is accepted for compatibility and changes nothing. The restarted app reopens its main window and reports the outcome if the window was open before the update; --open does that always (otherwise it restarts in the background, as at login). A coordinator holds the update lock from the check to the final health check; it runs as its own launchd job (or in this process with --no-detach). --allow-quarantined retries a build that failed here before.",flags:Updater.testFlags,run:{try Updater.applyCommand($0)}),
  CLICommand(path:["update","rollback"],usage:"thermo update rollback [--yes] [--to <build>] [--timeout <s>] [--no-wait] [--no-detach] [--simulate --prefix <dir>] [--json]",summary:"Restore the previous installed copy (a specific build with --to)",details:"Refuses to roll forward to a newer previous copy unless --to names it; rerunning a finished rollback with --to is a no-op.",flags:Updater.testFlags,run:{try Updater.rollbackCommand($0)}),
  CLICommand(path:["update","status"],usage:"thermo update status [--simulate --prefix <dir>] [--json]",summary:"Last check, last transaction, quarantine; recovers an interrupted update",run:{try Updater.statusCommand($0)}),
  CLICommand(path:["update","_validate-feed"],usage:"thermo update _validate-feed --envelope <file> --keys <file> [--archive <file>] [--expect-build <build>] [--json]",summary:"Internal: client-side validation of a release (publish-release.sh)",hidden:true,run:{try Updater.validateFeedCommand($0)}),
  CLICommand(path:["update","_install-local"],usage:"thermo update _install-local --app <Thermo.app> [--sudoers-user <user>] [--no-root-step] [--no-start] [--simulate --prefix <dir>] [--json]",summary:"Internal: the local install transaction (Tools/install-local.sh)",
             flags:Updater.testFlags+Updater.localInstallSimOptions+["--yes"],hidden:true,run:{try Updater.installLocalCommand($0)}),
  CLICommand(path:["update","_run"],usage:"thermo update _run",summary:"Internal: the update coordinator",
             flags:Updater.testFlags+["--simulate","--prefix","--trust-key","--feed","--timeout","--allow-quarantined","--run-id","--mode","--expect-build","--expect-current","--keep-pid","--to","--label"],hidden:true,run:{try Updater.runCommand($0)}),
 ]

 // MARK: - help
 static func overview()->String{
  var s="""
  Thermo \(Updater.bundleVersion(Bundle.main.bundleURL).map{"\($0.version) (build \($0.build))"} ?? "") — Mac temperature, CPU and GPU monitor

  Usage: thermo <command> [<subcommand>] [options]

  Commands:

  """
  var rows:[[String]]=[]
  for c in commands where !c.hidden{rows.append(["  "+c.path.joined(separator:" "),c.summary])}
  let w=rows.map{$0[0].count}.max() ?? 0
  s+=rows.map{$0[0].padding(toLength:w,withPad:" ",startingAt:0)+"  "+$0[1]}.joined(separator:"\n")
  s+="""


  Global options: --json (machine output), --help. Commands that change things accept --yes.
  Exit codes: 0 ok, 1 failure, 2 usage/invalid data, 3 action required, 4 check failed, 5 busy,
              10 update available, 11 root step required, 12 verification failed, 13 rolled back,
              14 feed unavailable, 15 updates not configured, 16 rollback/recovery incomplete,
              17 collectors degraded.
  Without a command the app starts (legacy flags such as --background still work).
  Run 'thermo help <command>' for details. Documentation: Docs/CLI.md.
  """
  return s
 }
 static func usageOf(group:String)->String{commands.filter{$0.path.first==group && !$0.hidden}.map{"  "+$0.usage}.joined(separator:"\n")}
 static func help(_ path:[String])->Int32{
  if path.isEmpty{print(overview());return ExitCode.ok}
  if let c=commands.first(where:{$0.path==path}){
   print("Usage: "+c.usage+"\n\n"+c.summary+(c.details.isEmpty ? "":"\n\n"+c.details))
   let subs=commands.filter{$0.path.count>path.count && $0.path.starts(with:path) && !$0.hidden}
   if !subs.isEmpty{print("\nSubcommands:\n"+subs.map{"  "+$0.usage}.joined(separator:"\n"))}
   return ExitCode.ok
  }
  let group=commands.filter{$0.path.starts(with:path) && !$0.hidden}
  guard !group.isEmpty else{Out.err("no help for: "+path.joined(separator:" "));return ExitCode.usage}
  print("Usage:\n"+group.map{"  "+$0.usage+"\n      "+$0.summary}.joined(separator:"\n"))
  return ExitCode.ok
 }

 // MARK: - helpers
 static func legacy(_ list:[String])throws->Int32{
  // Legacy handlers exit() themselves on failure (code 2) and for async operations.
  return ThermoCLI.run([CommandLine.arguments[0]]+list) ? ExitCode.ok:ExitCode.usage
 }
 static func resolveHost(_ key:String)throws->String{
  let peers=PrivateFiles.load().peers
  if let p=peers.first(where:{$0.hostID.lowercased()==key.lowercased()}){return p.hostID}
  let named=peers.filter{$0.name.lowercased()==key.lowercased() || $0.hostname.lowercased()==key.lowercased()}
  guard named.count==1 else{throw CLIError.usage(named.isEmpty ? "no paired host \(key) (see 'thermo hosts list')":"\(key) is ambiguous; use the host id")}
  return named[0].hostID
 }
 static func run(_ path:String,_ args:[String],timeout:Double=20)->(Int32,String){
  let p=Process(),pipe=Pipe();p.executableURL=URL(fileURLWithPath:path);p.arguments=args;p.standardOutput=pipe;p.standardError=FileHandle.nullDevice;p.standardInput=FileHandle.nullDevice
  do{try p.run()}catch{return (-1,"")}
  let killer=DispatchWorkItem{if p.isRunning{p.terminate()}};DispatchQueue.global().asyncAfter(deadline:.now()+timeout,execute:killer)
  let d=pipe.fileHandleForReading.readDataToEndOfFile();p.waitUntilExit();killer.cancel()
  return (p.terminationStatus,String(decoding:d,as:UTF8.self))
 }
 struct AgentState{var loaded=false,running=false;var pid:Int?;var program:String?}
 static func agentState(label:String=agentLabel)->AgentState{
  let (code,out)=run("/bin/launchctl",["print","gui/\(getuid())/\(label)"])
  var s=AgentState();guard code==0 else{return s};s.loaded=true
  for line in out.split(separator:"\n").map({$0.trimmingCharacters(in:.whitespaces)}){
   if line=="state = running"{s.running=true}
   if line.hasPrefix("pid = "){s.pid=Int(line.dropFirst(6))}
   if line.hasPrefix("program = "){s.program=String(line.dropFirst(10))}
  }
  return s
 }
 static func fileHash(_ path:String)->String?{(try? UpdateHash.file(URL(fileURLWithPath:path)))?.0}
 static func launcherPath()->String?{
  for d in launcherDirs{let p=d+"/thermo";if let t=try? FileManager.default.destinationOfSymbolicLink(atPath:p),t.hasSuffix("Thermo.app/Contents/Resources/thermo"){return p}}
  return nil
 }
 static func withMutationLock<T>(_ f:()throws->T)throws->T{
  try PrivateFiles.prepare()
  let fd=open(PrivateFiles.root.appendingPathComponent("instance.lock").path,O_CREAT|O_RDWR,0o600)
  guard fd>=0,flock(fd,LOCK_EX|LOCK_NB)==0 else{if fd>=0{close(fd)};throw CLIError.failed("Thermo is running; quit it first (launchctl bootout gui/\(getuid())/\(agentLabel))",ExitCode.busy)}
  defer{close(fd)}
  return try f()
 }

 // MARK: - commands
 static func version(_ a:CLIArgs)throws->Int32{
  let v=Updater.bundleVersion(Bundle.main.bundleURL)
  if a.json{Out.json(["version":v?.version ?? "","build":v?.build ?? 0,"bundle":Bundle.main.bundlePath,"executable":Bundle.main.executablePath ?? ""])}
  else{print("Thermo \(v?.version ?? "?") (build \(v?.build ?? 0))")}
  return ExitCode.ok
 }
 static func status(_ a:CLIArgs)throws->Int32{
  let installed=Updater.bundleVersion(URL(fileURLWithPath:"/Applications/Thermo.app")),running=Updater.bundleVersion(Bundle.main.bundleURL)
  let agent=agentState(),helpers=helperState(app:"/Applications/Thermo.app")
  let raw=try? Data(contentsOf:PrivateFiles.root.appendingPathComponent("config.json")),config=raw.flatMap{try? JSONDecoder().decode(ShareConfig.self,from:$0)}
  let accounts=(try? PrivateFiles.loadAccounts())?.accounts.count ?? 0
  let up=Updater.Settings(args:CLIArgs()),last=Updater.lastCheck(),result=Updater.lastResult()
  if a.json{
   var o:[String:Any]=[:]
   o["installed"]=installed.map{["version":$0.version,"build":$0.build,"path":"/Applications/Thermo.app"] as [String:Any]} ?? NSNull()
   o["binary"]=running.map{["version":$0.version,"build":$0.build,"path":Bundle.main.bundlePath] as [String:Any]} ?? NSNull()
   let agentInfo:[String:Any]=["label":agentLabel,"loaded":agent.loaded,"running":agent.running,"pid":agent.pid ?? NSNull(),"program":agent.program ?? NSNull()]
   o["agent"]=agentInfo;o["helpers"]=helpers
   let sharing:[String:Any]=["enabled":config?.enabled ?? false,"host_id":config?.hostID ?? "","peers":config?.peers.count ?? 0,"accounts":accounts]
   o["sharing"]=sharing
   let update:[String:Any]=["feed":up.envelopeURL?.absoluteString ?? NSNull(),"trusted_keys":up.keys.count,"last_check":last ?? NSNull(),"last_result":result ?? NSNull(),"pending_recovery":Updater.pendingJournal(up) != nil]
   o["update"]=update;o["launcher"]=launcherPath() ?? NSNull()
   Out.json(o)
   return ExitCode.ok
  }
  var rows:[[String]]=[]
  rows.append(["Installed",installed.map{"\($0.version) (build \($0.build)) /Applications/Thermo.app"} ?? "not installed in /Applications"])
  if Bundle.main.bundlePath != "/Applications/Thermo.app"{rows.append(["This binary",running.map{"\($0.version) (build \($0.build)) "+Bundle.main.bundlePath} ?? Bundle.main.bundlePath])}
  rows.append(["Agent",agent.running ? "running (pid \(agent.pid ?? 0))":agent.loaded ? "loaded, not running":"not loaded"])
  rows.append(["Helpers",helpers["state"] as? String ?? "?"])
  rows.append(["Sharing",config.map{($0.enabled ? "on":"off")+", \($0.peers.count) paired Mac(s), \(accounts) account(s)"} ?? "no configuration"])
  rows.append(["Updates",up.envelopeURL?.absoluteString ?? "not configured"])
  if let last,let st=last["status"] as? String{let offered=(last["available"] as? String).map{" · offered "+$0} ?? "";rows.append(["Last check","\(st) · "+(last["checkedAt"] as? String ?? "")+offered])}
  if let result{rows.append(["Last update","\(result["mode"] as? String ?? "?") \(result["result"] as? String ?? "running") · \(result["message"] as? String ?? "")"])}
  rows.append(["CLI",launcherPath() ?? "no thermo launcher on PATH (see Docs/CLI.md)"])
  Out.table(rows)
  return ExitCode.ok
 }
 static func helperState(app:String)->[String:Any]{
  let bt=fileHash(app+"/Contents/Helpers/thermo-trace"),ba=fileHash(app+"/Contents/Helpers/thermo-agent")
  let it=fileHash(helperRoot+"/thermo-trace"),ia=fileHash(helperRoot+"/thermo-agent")
  let state:String
  if it==nil && ia==nil{state="not installed"}else if bt==nil{state="installed (no app to compare)"}else if bt==it && ba==ia{state="installed, match the app"}else{state="installed, DIFFER from the app (rerun the installer)"}
  return ["state":state,"installed_trace_sha256":it ?? NSNull(),"installed_agent_sha256":ia ?? NSNull(),"app_trace_sha256":bt ?? NSNull(),"app_agent_sha256":ba ?? NSNull()]
 }
 static func doctor(_ a:CLIArgs)throws->Int32{
  var checks:[[String:String]]=[]
  func add(_ name:String,_ ok:Bool?,_ detail:String,_ fix:String=""){checks.append(["check":name,"result":ok==nil ? "warn":ok! ? "ok":"fail","detail":detail,"fix":fix])}
  let app="/Applications/Thermo.app",fm=FileManager.default
  let installed=Updater.bundleVersion(URL(fileURLWithPath:app))
  add("app installed",installed != nil,installed.map{"\($0.version) (build \($0.build))"} ?? "missing","Run Tools/install-local.sh with a built Thermo.app")
  if installed != nil{let (c,_)=run("/usr/bin/codesign",["--verify","--deep","--strict",app],timeout:60);add("code signature",c==0,c==0 ? "valid":"codesign --verify failed","Reinstall the app")}
  let plist=NSHomeDirectory()+"/Library/LaunchAgents/\(agentLabel).plist"
  let args=(NSDictionary(contentsOfFile:plist)?["ProgramArguments"] as? [String]) ?? []
  add("LaunchAgent plist",args.first==app+"/Contents/MacOS/Thermo",fm.fileExists(atPath:plist) ? args.joined(separator:" "):"missing","Rerun the installer")
  let agent=agentState()
  add("agent running",agent.running,agent.running ? "pid \(agent.pid ?? 0)":(agent.loaded ? "loaded, not running":"not loaded"),"launchctl kickstart gui/\(getuid())/\(agentLabel)")
  let h=helperState(app:app),hs=h["state"] as? String ?? ""
  add("collector helpers",hs.hasPrefix("installed, match") ? true:hs.hasPrefix("not") ? false:hs.hasPrefix("installed (") ? nil:false,hs,"Rerun Tools/install-local.sh (needs sudo -n) or 'thermo update apply'")
  let cfg=PrivateFiles.root.appendingPathComponent("config.json")
  if fm.fileExists(atPath:cfg.path){let ok=(try? JSONDecoder().decode(ShareConfig.self,from:Data(contentsOf:cfg))) != nil;add("sharing configuration",ok,cfg.path,"Restore config.json from a backup")}else{add("sharing configuration",nil,"not created yet (start Thermo once)")}
  let up=Updater.Settings(args:CLIArgs())
  add("update feed",up.feed==nil ? nil:true,up.feed?.absoluteString ?? "not configured","defaults write cz.sgdovin.Thermo updateFeedURL <url>, or Config/UpdateFeedURL.txt at build time")
  add("update keys",up.keys.isEmpty ? nil:true,"\(up.keys.count) trusted Ed25519 key(s) embedded","Add the public key to Config/UpdatePublicKeys.txt and rebuild")
  add("update root installer",Updater.rootInstallerTrusted() ? true:nil,Updater.rootInstallerTrusted() ? Updater.rootInstaller:"not installed (updates that change the collector helpers cannot run)","Run Tools/install-local.sh once on this Mac")
  if Updater.rootInstallerTrusted(){let rule=Updater.rootRuleInstalled();add("update sudo rule",rule ? true:nil,rule ? "sudo -k -n \(Updater.rootInstaller) works (sudoers rule)":"no sudoers rule: updates that change the collector helpers are refused (exit 11)","Rerun Tools/install-local.sh and accept the sudoers rule (THERMO_INSTALL_SUDOERS=1)")}
  if let p=Updater.pendingJournal(up){add("update transaction",false,"interrupted \(p.mode.rawValue) \(p.from.build)→\(p.to.build): \(p.result ?? p.phase.rawValue) \(p.message)","thermo update status (recovers it)")}
  add("thermo on PATH",launcherPath()==nil ? nil:true,launcherPath() ?? "no launcher","ln -s /Applications/Thermo.app/Contents/Resources/thermo /opt/homebrew/bin/thermo (or rerun the installer with THERMO_INSTALL_CLI=1)")
  let failed=checks.contains{$0["result"]=="fail"}
  if a.json{Out.json(["ok":!failed,"checks":checks])}
  else{Out.table(checks.map{[$0["result"]=="ok" ? "✓":$0["result"]=="warn" ? "!":"✗",$0["check"]!,$0["detail"]!]});for c in checks where c["result"] != "ok" && !(c["fix"] ?? "").isEmpty{print("  → \(c["check"]!): \(c["fix"]!)")}}
  return failed ? ExitCode.failure:ExitCode.ok
 }
 static func sensors(_ a:CLIArgs)throws->Int32{
  if a.json{return try legacy(["--sensors"])}
  guard let s=thermo_sensors_create() else{throw CLIError.failed("sensors unavailable",ExitCode.failure)};defer{thermo_sensors_destroy(s)}
  var h=thermo_hardware();thermo_sensors_read(s,&h)
  let pressure=MemoryPressure.level(kernel:h.memory_pressure)
  Out.table([["GPU",h.gpu_percent.isFinite ? Out.pct(h.gpu_percent):"—"],["GPU memory",h.gpu_memory_used>0 ? Out.mem(h.gpu_memory_used):"—"],["GPU allocated",h.gpu_memory_alloc>0 ? Out.mem(h.gpu_memory_alloc):"—"],
             ["Memory","\(Out.mem(h.memory_used)) / \(Out.mem(h.memory_total))"],["Memory pressure",pressure.map{["normal","warning","critical"][$0]} ?? "—"],["Swap",h.swap_valid != 0 ? Out.mem(h.swap_used):"—"],
             ["CPU temperature",h.cpu_temp.isFinite && h.cpu_temp>0 ? Out.temp(h.cpu_temp):"—"],["GPU temperature",h.gpu_temp.isFinite && h.gpu_temp>0 ? Out.temp(h.gpu_temp):"—"]])
  return ExitCode.ok
 }
 static func disks(_ a:CLIArgs)throws->Int32{
  let d=DiskSampler.read()
  if a.json{Out.encodable(d);return ExitCode.ok}
  Out.table([["NAME","MOUNT","FS","USED","FREE","TOTAL"]]+d.map{[$0.name,$0.mount,$0.fs,Out.gb($0.used),Out.gb($0.free),Out.gb($0.total)]})
  return ExitCode.ok
 }
 static func minutes(_ a:CLIArgs)throws->Int32{
  guard let last=Double(a.opt("--last") ?? "15"),last>0,let limit=Int(a.opt("--limit") ?? "1440"),limit>0 else{throw CLIError.usage("--last and --limit need positive numbers")}
  let sem=DispatchSemaphore(value:0);var rows:[MinuteRow]=[],more=false
  MinuteStore().rows(after:Date().timeIntervalSince1970-last*60,limit:min(limit,20_000)){rows=$0;more=$1;sem.signal()};sem.wait()
  if a.json{Out.encodable(rows);return ExitCode.ok}
  if rows.isEmpty{print("No minute rows in the last \(Int(last)) min (is Thermo running?)");return ExitCode.ok}
  Out.table([["MINUTE","S","CPU","CPU MAX","GPU","CPU °C","GPU °C","MEMORY","POWER"]]+rows.map{r in [Out.time(r.t),"\(r.seconds)",Out.pct(r.cpu),Out.pct(r.cpuMax),Out.pct(r.gpu),Out.temp(r.cpuTemp),Out.temp(r.gpuTemp),Out.mem(r.memUsed),r.power.map{String(format:"%.1f W",$0)} ?? "—"]})
  if more{print("(more rows; raise --limit)")}
  return ExitCode.ok
 }
 static func samples(_ a:CLIArgs)throws->Int32{
  let id=try resolveHost(try a.need("--host"))
  guard let limit=Int(a.opt("--limit") ?? "60"),(1...600).contains(limit) else{throw CLIError.usage("--limit must be 1–600")}
  guard let invite=PrivateFiles.load().peers.first(where:{$0.hostID==id}) else{throw CLIError.usage("no such host")}
  let peer=RemotePeer(invite);peer.start();peer.subscribe(selection:nil,active:false,core:nil)
  let json=a.json,began=Date()
  func attempt(){
   var r=Subscription();r.type="samples";r.max=600
   peer.request(r){m in
    guard let s=m?.samples else{
     if Date().timeIntervalSince(began)<15{DispatchQueue.main.asyncAfter(deadline:.now()+1){attempt()};return}
     Out.err("no reply from \(invite.name) within 15 s");exit(ExitCode.failure)
    }
    let readings=Array(s.readings.suffix(limit))
    if json{Out.encodable(readings)}
    else{Out.table([["TIME","N","CPU","GPU","CPU °C","GPU °C","MEMORY"]]+readings.map{x in [Out.time(x.t),"\(x.n)",Out.pct(x.cpu),Out.pct(x.gpu),Out.temp(x.cpuTemp),Out.temp(x.gpuTemp),Out.mem(x.memUsed)]})}
    peer.stop();exit(ExitCode.ok)
   }
  }
  DispatchQueue.main.asyncAfter(deadline:.now()+1){attempt()}
  dispatchMain()
 }
 static func hostsList(_ a:CLIArgs)throws->Int32{
  let peers=PrivateFiles.load().peers
  if a.json{Out.json(peers.map{["host_id":$0.hostID,"name":$0.name,"hostname":$0.hostname,"port":$0.port,"fingerprint":$0.pin]});return ExitCode.ok}
  if peers.isEmpty{print("No paired Macs.");return ExitCode.ok}
  Out.table([["ID","NAME","HOSTNAME","PORT"]]+peers.map{[$0.hostID,$0.name,$0.hostname,"\($0.port)"]})
  return ExitCode.ok
 }
 static func hostsLogin(_ a:CLIArgs)throws->Int32{
  var l=[a.flags.contains("--test") ? "--login-test":"--login-host",try a.word(0,"host"),"--username",try a.need("--username")]
  for o in ["--accept-pin","--label"]{if let v=a.opt(o){l+=[o,v]}}
  return try legacy(l)
 }
 static func hostsRemove(_ a:CLIArgs)throws->Int32{
  let id=try resolveHost(try a.word(0,"host"))
  return try withMutationLock{
   var c=PrivateFiles.load();let before=c.peers.count;c.peers.removeAll{$0.hostID==id};try PrivateFiles.save(c)
   print(before==c.peers.count ? "No such host":"Removed \(id) (its access token stays valid on that Mac until revoked there)");return ExitCode.ok
  }
 }
 static func accountsList(_ a:CLIArgs)throws->Int32{
  let names=try PrivateFiles.loadAccounts().accounts.map(\.username).sorted()
  if a.json{Out.json(names)}else if names.isEmpty{print("No accounts.")}else{names.forEach{print($0)}}
  return ExitCode.ok
 }
 static func accountsAdd(_ a:CLIArgs)throws->Int32{
  let user=try a.word(0,"username").lowercased()
  var secret:String?
  if isatty(0) != 0{secret=getpass("Password for \(user): ").map{String(cString:$0)}}else{secret=readLine(strippingNewline:true)}
  guard let secret,!secret.isEmpty else{throw CLIError.usage("password expected on stdin")}
  try PrivateFiles.setAccount(username:user,password:secret);print("Account "+user+" saved");return ExitCode.ok
 }
 static func sharingInfo(_ a:CLIArgs)throws->Int32{
  if a.json{return try legacy(["--sharing-info"])}
  let c=PrivateFiles.load()
  Out.table([["Sharing",c.enabled ? "on":"off"],["Host ID",c.hostID],["Fingerprint",(try? TLSIdentity())?.pin ?? "—"],["Authorized clients","\(c.clients.count)"],
             ["Accounts",((try? PrivateFiles.loadAccounts())?.accounts.map(\.username).sorted() ?? []).joined(separator:", ")],["Paired Macs",c.peers.map(\.name).joined(separator:", ")]])
  return ExitCode.ok
 }
}


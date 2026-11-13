import AppKit
import Darwin
import CThermo
import ThermoCore

// Right-click (or Control-click) on a row of the process table (since 0.16).
//
// Every host: details, highlight, copy. A process of this Mac also: bring to front, show in Finder,
// sample for 3 s, quit, force quit, suspend and resume. Each action first checks that the PID still
// belongs to the process the row was recorded with (same start time), so a reused PID is never hit.
// A process of another user (root, _windowserver, …) can be signalled only after the administrator
// password, the same as in Activity Monitor; Thermo's own root helper is never used for it.

/// What libproc says about a process of this Mac right now. nil fields: not readable (another user's
/// process) or not applicable.
struct ProcessDetails {
 var pid:Int,name:String
 var ppid:Int?,parentName:String?
 var uid:uid_t?,user:String?
 var path:String?
 var arguments:[String]?
 var started:Date?
 var threads:Int?
 var footprint:UInt64?
 var cpuSeconds:Double?
 var stopped=false,zombie=false
 var nice:Int32?
 var app:NSRunningApplication?
 var ownedByUs:Bool{uid==getuid()}

 /// kinfo_proc from sysctl: unlike proc_pidinfo it also answers for other users' processes.
 static func kinfo(_ pid:Int)->kinfo_proc?{
  guard pid>0,pid<=Int(Int32.max) else{return nil}
  var mib:[Int32]=[CTL_KERN,KERN_PROC,KERN_PROC_PID,Int32(pid)],info=kinfo_proc(),size=MemoryLayout<kinfo_proc>.stride
  guard sysctl(&mib,4,&info,&size,nil,0)==0,size>=MemoryLayout<kinfo_proc>.stride,info.kp_proc.p_pid==Int32(pid) else{return nil}
  return info
 }
 /// Start time in µs since 1970, the identity the collector records with each PID (pbi_start / p_starttime).
 static func start(_ pid:Int)->UInt64?{
  guard let k=kinfo(pid) else{return nil}
  let t=k.kp_proc.p_un.__p_starttime
  guard t.tv_sec>0 else{return nil}
  return UInt64(t.tv_sec)*1_000_000+UInt64(t.tv_usec)
 }
 /// nil when no process with this PID and start time exists any more.
 static func read(pid:Int,birth:UInt64,fallbackName:String)->ProcessDetails?{
  let p=pid_t(truncatingIfNeeded:pid)
  guard var k=kinfo(pid),let start=start(pid) else{return nil}
  guard birth==0 || birth>>63 != 0 || start==birth else{return nil}
  var d=ProcessDetails(pid:pid,name:fallbackName)
  let comm=withUnsafeBytes(of:&k.kp_proc.p_comm){String(decoding:$0.prefix{$0 != 0},as:UTF8.self)}
  d.ppid=Int(k.kp_eproc.e_ppid);d.uid=k.kp_eproc.e_ucred.cr_uid;d.nice=Int32(k.kp_proc.p_nice)
  d.stopped=k.kp_proc.p_stat==CChar(SSTOP);d.zombie=k.kp_proc.p_stat==CChar(SZOMB)
  d.started=Date(timeIntervalSince1970:Double(start)/1e6)
  // The full name (32 characters) is readable only for this user's processes; p_comm has 16.
  var info=proc_bsdinfo()
  if proc_pidinfo(p,PROC_PIDTBSDINFO,0,&info,Int32(MemoryLayout<proc_bsdinfo>.size))==Int32(MemoryLayout<proc_bsdinfo>.size){
   let full=withUnsafeBytes(of:&info.pbi_name){String(decoding:$0.prefix{$0 != 0},as:UTF8.self)}
   d.name=full.isEmpty ? (comm.isEmpty ? fallbackName:comm):full
  }else if !comm.isEmpty && !fallbackName.hasPrefix(comm){d.name=comm}
  if let uid=d.uid,let pw=getpwuid(uid){d.user=String(cString:pw.pointee.pw_name)}
  if let ppid=d.ppid,ppid>0{
   var buf=[CChar](repeating:0,count:256)
   if proc_name(pid_t(ppid),&buf,UInt32(buf.count))>0{d.parentName=String(cString:buf)}
   else if var parent=kinfo(ppid){d.parentName=withUnsafeBytes(of:&parent.kp_proc.p_comm){String(decoding:$0.prefix{$0 != 0},as:UTF8.self)}}
  }
  var path=[CChar](repeating:0,count:4096)
  if proc_pidpath(p,&path,UInt32(path.count))>0{d.path=String(cString:path)}
  var task=proc_taskinfo()
  if proc_pidinfo(p,PROC_PIDTASKINFO,0,&task,Int32(MemoryLayout<proc_taskinfo>.size))==Int32(MemoryLayout<proc_taskinfo>.size){
   d.threads=Int(task.pti_threadnum)
   d.cpuSeconds=Double(thermo_mach_to_ns(task.pti_total_user+task.pti_total_system))/1e9
  }
  var footprint:UInt64=0
  if thermo_process_memory(p,start,&footprint)==0{d.footprint=footprint}
  d.arguments=arguments(p)
  d.app=NSRunningApplication(processIdentifier:p)
  // Read last: if the PID was reused meanwhile, none of the above belongs to the row.
  guard Self.start(pid)==start else{return nil}
  return d
 }
 /// argv from KERN_PROCARGS2 (only for this user's processes); at most 64 arguments of 512 characters.
 private static func arguments(_ pid:pid_t)->[String]?{
  var mib:[Int32]=[CTL_KERN,KERN_PROCARGS2,pid],size=0
  guard sysctl(&mib,3,nil,&size,nil,0)==0,size>MemoryLayout<Int32>.size,size<=1<<20 else{return nil}
  var buf=[UInt8](repeating:0,count:size)
  guard sysctl(&mib,3,&buf,&size,nil,0)==0,size>MemoryLayout<Int32>.size else{return nil}
  let argc=Int(buf.withUnsafeBytes{$0.load(as:Int32.self)})
  var i=MemoryLayout<Int32>.size
  while i<size && buf[i] != 0{i+=1}        // executable path
  while i<size && buf[i]==0{i+=1}          // padding
  var out:[String]=[]
  while out.count<min(argc,64) && i<size{
   let begin=i;while i<size && buf[i] != 0{i+=1}
   out.append(String(String(decoding:buf[begin..<i],as:UTF8.self).prefix(512)));i+=1
  }
  return out.isEmpty ? nil:out
 }
}

/// NSMenuItem that runs a closure (the menu is built per click, so no selector per action).
final class ActionItem:NSMenuItem {
 private var handler:(()->Void)?
 convenience init(_ title:String,symbol:String?=nil,_ handler:(()->Void)?){
  self.init(title:title,action:handler==nil ? nil:#selector(fire),keyEquivalent:"")
  self.handler=handler;target=self;isEnabled=handler != nil
  if let symbol{image=NSImage(systemSymbolName:symbol,accessibilityDescription:nil)}
 }
 @objc private func fire(){handler?()}
}

extension AppDelegate {
 /// Built on each right-click. nil for rows that are not a process (idle time, kernel, "other").
 func processMenu(_ key:OwnerKey,_ name:String,_ rect:NSRect,_ canvas:MonitorCanvas)->NSMenu?{
  guard key.pid>0,key.kind=="application" else{return nil}
  let local=selectedHost==config.hostID
  let menu=NSMenu();menu.autoenablesItems=false
  let header=NSMenuItem(title:"",action:nil,keyEquivalent:"");header.isEnabled=false
  header.attributedTitle=NSAttributedString(string:"\(name) · PID \(key.pid)"+(local ? "":" · "+(config.peers.first{$0.hostID==selectedHost}?.name ?? "")),attributes:[.font:NSFont.boldSystemFont(ofSize:13)])
  menu.addItem(header)
  menu.addItem(ActionItem(tr("Podrobnosti…","Show Details…"),symbol:"info.circle"){[weak self,weak canvas] in guard let self,let canvas else{return};self.showProcessDetails(key,name,rect,canvas)})
  let focused=state.process==key
  menu.addItem(ActionItem(focused ? tr("Zobrazit všechny procesy","Show All Processes"):tr("Zvýraznit proces","Highlight Process"),symbol:focused ? "rectangle.stack":"scope"){[weak self] in self?.state.select(key,name:name);self?.panels.forEach{$0.canvas.needsDisplay=true}})
  let details=local ? ProcessDetails.read(pid:key.pid,birth:key.task,fallbackName:name):nil
  if local,let details{
   menu.addItem(.separator())
   if let app=details.app,app.activationPolicy == .regular{
    menu.addItem(ActionItem(tr("Přenést do popředí","Bring to Front"),symbol:"macwindow"){app.unhide();app.activate()})
    menu.addItem(ActionItem(app.isHidden ? tr("Zobrazit aplikaci","Unhide App"):tr("Skrýt aplikaci","Hide App"),symbol:"eye.slash"){if app.isHidden{app.unhide()}else{app.hide()}})
   }
   if let path=details.path{menu.addItem(ActionItem(tr("Zobrazit ve Finderu","Show in Finder"),symbol:"folder"){NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath:details.app?.bundleURL?.path ?? path)])})}
   if details.ownedByUs,!details.zombie{menu.addItem(ActionItem(tr("Vzorek procesu (3 s)","Sample Process (3 s)"),symbol:"waveform.path.ecg"){[weak self] in self?.sampleProcess(key,details.name)})}
  }
  let copy=NSMenuItem(title:tr("Kopírovat","Copy"),action:nil,keyEquivalent:""),sub=NSMenu();sub.autoenablesItems=false;copy.submenu=sub;copy.image=NSImage(systemSymbolName:"doc.on.doc",accessibilityDescription:nil)
  sub.addItem(ActionItem(tr("Název","Name")){Self.copy(name)})
  sub.addItem(ActionItem("PID"){Self.copy("\(key.pid)")})
  if let path=details?.path{sub.addItem(ActionItem(tr("Cestu","Path")){Self.copy(path)})}
  if let args=details?.arguments{sub.addItem(ActionItem(tr("Příkazový řádek","Command Line")){Self.copy(args.map(Self.shellQuoted).joined(separator:" "))})}
  menu.addItem(copy)
  menu.addItem(.separator())
  guard local else{addRemoteActions(menu,key,name);return menu}
  guard let details else{
   let note=NSMenuItem(title:tr("Proces už neběží","The process is no longer running"),action:nil,keyEquivalent:"");note.isEnabled=false;menu.addItem(note);return menu
  }
  // The row's name (trace exec name) and libproc's both count: either may be the protected one.
  let refusal=ProcessControl.refusal(pid:key.pid,birth:key.task,kind:key.kind,name:details.name,ownPID:Int(getpid())) ?? ProcessControl.refusal(pid:key.pid,birth:key.task,kind:key.kind,name:name,ownPID:Int(getpid()))
  let allowed=refusal==nil && !details.zombie
  func act(_ a:ProcessAction)->(()->Void)?{allowed ? {[weak self] in self?.confirmProcessAction(a,key,details)}:nil}
  menu.addItem(ActionItem(tr("Ukončit…","Quit…"),symbol:"xmark.circle",act(.quit)))
  menu.addItem(ActionItem(tr("Vynutit ukončení…","Force Quit…"),symbol:"xmark.octagon",act(.forceQuit)))
  if details.stopped{menu.addItem(ActionItem(tr("Pokračovat","Resume"),symbol:"play.circle",act(.resume)))}
  else{menu.addItem(ActionItem(tr("Pozastavit…","Suspend…"),symbol:"pause.circle",act(.suspend)))}
  if let refusal{
   let why:String
   switch refusal{
   case .protected:why=tr("macOS tento proces potřebuje — Thermo ho neukončí","macOS needs this process — Thermo does not quit it")
   case .thermo:why=tr("Thermo ukončíš z jeho menu","Quit Thermo from its own menu")
   case .unverified:why=tr("Čas startu není známý — PID nelze ověřit","Start time unknown — the PID cannot be verified")
   case .notAProcess:why=tr("Není to proces","Not a process")
   }
   let note=NSMenuItem(title:why,action:nil,keyEquivalent:"");note.isEnabled=false;menu.addItem(note)
  }else if !details.ownedByUs{
   let note=NSMenuItem(title:tr("Patří uživateli \(details.user ?? "?") — bude potřeba heslo správce","Belongs to \(details.user ?? "?") — needs an administrator password"),action:nil,keyEquivalent:"");note.isEnabled=false;menu.addItem(note)
  }
  return menu
 }

 static func copy(_ text:String){NSPasteboard.general.clearContents();NSPasteboard.general.setString(text,forType:.string)}
 static func shellQuoted(_ s:String)->String{
  let plain=CharacterSet.alphanumerics.union(CharacterSet(charactersIn:"-_./=:,@%+"))
  if !s.isEmpty && s.unicodeScalars.allSatisfy(plain.contains){return s}
  return "'"+s.replacingOccurrences(of:"'",with:"'\\''")+"'"
 }

 // MARK: Details

 func showProcessDetails(_ key:OwnerKey,_ name:String,_ rect:NSRect,_ canvas:MonitorCanvas){
  let local=selectedHost==config.hostID
  let row=latest.rolling.processes.first{$0.key==key}
  var lines:[(String,String)]=[]
  let dates=DateFormatter();dates.dateStyle = .medium;dates.timeStyle = .medium
  let birth=key.task>0 && key.task>>63==0 ? Date(timeIntervalSince1970:Double(key.task)/1e6):nil
  var path:String?
  if local{
   guard let d=ProcessDetails.read(pid:key.pid,birth:key.task,fallbackName:name) else{
    state.notice=(tr("Proces \(name) (PID \(key.pid)) už neběží.","Process \(name) (PID \(key.pid)) is no longer running."),ContinuousTime.now+6);canvas.needsDisplay=true;return
   }
   path=d.path
   lines.append((tr("Název","Name"),d.app?.localizedName.map{$0 == d.name ? $0:"\($0) (\(d.name))"} ?? d.name))
   lines.append(("PID","\(d.pid)"))
   if let ppid=d.ppid{lines.append((tr("Rodič","Parent"),(d.parentName.map{"\($0) · "} ?? "")+"PID \(ppid)"))}
   lines.append((tr("Uživatel","User"),(d.user ?? "?")+(d.uid.map{" (uid \($0))"} ?? "")))
   if let s=d.started{lines.append((tr("Spuštěn","Started"),dates.string(from:s)+" · "+ProcessControl.uptime(Date().timeIntervalSince(s))))}
   lines.append((tr("Stav","State"),d.zombie ? tr("ukončený (zombie)","exited (zombie)"):d.stopped ? tr("pozastavený","suspended"):tr("běží","running")))
   if let id=d.app?.bundleIdentifier{lines.append((tr("Aplikace","App"),id))}
   if let p=d.path{lines.append((tr("Cesta","Path"),p))}
   if let a=d.arguments,a.count>1{lines.append((tr("Argumenty","Arguments"),a.dropFirst().map(Self.shellQuoted).joined(separator:" ")))}
   if let t=d.threads{lines.append((tr("Vlákna","Threads"),"\(t)"))}
   if let n=d.nice,n != 0{lines.append(("nice","\(n)"))}
   if let c=d.cpuSeconds{lines.append((tr("Čas CPU celkem","Total CPU time"),ProcessControl.uptime(c)))}
   if let f=d.footprint{lines.append((tr("Paměť","Memory"),gib(f)))}
  }else{
   lines.append((tr("Název","Name"),name));lines.append(("PID","\(key.pid)"))
   lines.append((tr("Hostitel","Host"),config.peers.first{$0.hostID==selectedHost}?.name ?? "?"))
   if let birth{lines.append((tr("Spuštěn","Started"),dates.string(from:birth)+" · "+ProcessControl.uptime(Date().timeIntervalSince(birth))))}
  }
  if let row{
   lines.append(("CPU",tr("živě","live")+String(format:" %.2f · ",row.liveCores)+(row.hasRolling ? String(format:"%.2f",row.rollingCores):"—")+tr(" jader"," cores")))
   if let g=row.gpuPercent{lines.append(("GPU",String(format:"%.1f %%",g)))}
   if !local,let m=row.memoryBytes{lines.append((tr("Paměť","Memory"),gib(m)))}
  }
  let grid=NSGridView(numberOfColumns:2,rows:0);grid.rowSpacing=5;grid.columnSpacing=12
  for (k,v) in lines{
   let l=NSTextField(labelWithString:k);l.font = .systemFont(ofSize:11,weight:.semibold);l.textColor = .secondaryLabelColor;l.alignment = .right
   let value=NSTextField(wrappingLabelWithString:v);value.font = .systemFont(ofSize:12);value.isSelectable=true;value.preferredMaxLayoutWidth=360;value.maximumNumberOfLines=k==tr("Argumenty","Arguments") ? 6:3;value.lineBreakMode = .byCharWrapping
   grid.addRow(with:[l,value])
  }
  grid.column(at:0).xPlacement = .trailing;grid.rowAlignment = .firstBaseline
  let all=lines.map{"\($0.0): \($0.1)"}.joined(separator:"\n")
  let buttons=NSStackView();buttons.orientation = .horizontal;buttons.spacing=8
  let copyAll=NSButton(title:tr("Kopírovat vše","Copy All"),target:nil,action:nil);copyAll.bezelStyle = .rounded
  let copyHandler=ButtonHandler{Self.copy(all)};copyAll.target=copyHandler;copyAll.action=#selector(ButtonHandler.fire)
  buttons.addArrangedSubview(copyAll)
  var handlers=[copyHandler]
  if let path{
   let reveal=NSButton(title:tr("Zobrazit ve Finderu","Show in Finder"),target:nil,action:nil);reveal.bezelStyle = .rounded
   let h=ButtonHandler{NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath:path)])};reveal.target=h;reveal.action=#selector(ButtonHandler.fire);handlers.append(h)
   buttons.addArrangedSubview(reveal)
  }
  let stack=NSStackView(views:[grid,buttons]);stack.orientation = .vertical;stack.alignment = .leading;stack.spacing=14;stack.edgeInsets=NSEdgeInsets(top:14,left:16,bottom:14,right:16)
  let size=stack.fittingSize
  let vc=HandlerViewController(handlers);vc.view=stack;vc.preferredContentSize=size
  let p=NSPopover();p.behavior = .transient;p.contentViewController=vc;p.contentSize=size
  p.show(relativeTo:rect,of:canvas,preferredEdge:.maxY)
 }

 // MARK: Quit, force quit, suspend, resume

 func confirmProcessAction(_ action:ProcessAction,_ key:OwnerKey,_ d:ProcessDetails){
  if action == .resume{performProcessAction(.resume,key,d);return}
  let a=NSAlert(),title=d.app?.localizedName ?? d.name
  switch action{
  case .quit:
   a.messageText=tr("Ukončit „\(title)“ (PID \(d.pid))?","Quit “\(title)” (PID \(d.pid))?")
   a.informativeText=d.app != nil ? tr("Aplikace dostane stejný pokyn jako Ukončit v Docku a může se zeptat na uložení dokumentů. Vynutit ukončení ji zavře hned, neuložené změny se ztratí.","The app gets the same request as Quit in the Dock and may ask to save documents. Force Quit ends it at once; unsaved changes are lost."):tr("Proces dostane SIGTERM a může před koncem uložit svůj stav. Vynutit ukončení (SIGKILL) ho ukončí hned.","The process gets SIGTERM and may save its state before it ends. Force Quit (SIGKILL) ends it at once.")
   a.addButton(withTitle:tr("Ukončit","Quit"));a.addButton(withTitle:tr("Vynutit ukončení","Force Quit"));a.addButton(withTitle:tr("Zrušit","Cancel"))
  case .forceQuit:
   a.messageText=tr("Vynutit ukončení „\(title)“ (PID \(d.pid))?","Force quit “\(title)” (PID \(d.pid))?")
   a.informativeText=tr("Proces skončí okamžitě (SIGKILL). Neuložené změny se ztratí.","The process ends at once (SIGKILL). Unsaved changes are lost.")
   a.addButton(withTitle:tr("Vynutit ukončení","Force Quit"));a.addButton(withTitle:tr("Zrušit","Cancel"))
  case .suspend:
   a.messageText=tr("Pozastavit „\(title)“ (PID \(d.pid))?","Suspend “\(title)” (PID \(d.pid))?")
   a.informativeText=tr("Proces se zastaví (SIGSTOP) a nepoběží, dokud v tomto menu nezvolíš Pokračovat. Pozastavená aplikace nereaguje a ukazuje točící se kurzor.","The process stops (SIGSTOP) and does not run until you choose Resume in this menu. A suspended app does not respond and shows a spinning cursor.")
   a.addButton(withTitle:tr("Pozastavit","Suspend"));a.addButton(withTitle:tr("Zrušit","Cancel"))
  case .resume:return
  }
  if action != .quit{a.buttons.first?.hasDestructiveAction=true}
  let done:(NSApplication.ModalResponse)->Void={[weak self] r in
   guard let self else{return}
   if action == .quit{
    if r == .alertFirstButtonReturn{self.performProcessAction(.quit,key,d)}else if r == .alertSecondButtonReturn{self.performProcessAction(.forceQuit,key,d)}
   }else if r == .alertFirstButtonReturn{self.performProcessAction(action,key,d)}
  }
  if let w=main?.window,w.isVisible{a.beginSheetModal(for:w,completionHandler:done)}else{NSApp.activate(ignoringOtherApps:true);done(a.runModal())}
 }

 private func sameProcess(_ key:OwnerKey)->Bool{
  guard key.task>0,key.task>>63==0,let start=ProcessDetails.start(key.pid) else{return false}
  return start==key.task
 }
 func processNotice(_ text:String){state.notice=(text,ContinuousTime.now+8);panels.forEach{$0.canvas.needsDisplay=true}}

 func performProcessAction(_ action:ProcessAction,_ key:OwnerKey,_ d:ProcessDetails){
  let title=d.app?.localizedName ?? d.name,who="\(title) (PID \(d.pid))"
  guard sameProcess(key) else{processNotice(tr("Proces \(who) už neběží.","Process \(who) is no longer running."));return}
  var sent=false
  // An app of this user: the same requests as the Dock and the Force Quit window.
  if let app=d.app,d.ownedByUs,action == .quit || action == .forceQuit{sent=action == .quit ? app.terminate():app.forceTerminate()}
  if !sent{
   if kill(pid_t(truncatingIfNeeded:key.pid),action.signal)==0{sent=true}
   else if errno==ESRCH{processNotice(tr("Proces \(who) už neběží.","Process \(who) is no longer running."));return}
   else if errno==EPERM{askAdministrator(action,key,d);return}
   else{processNotice(tr("\(who): signál nelze poslat (\(String(cString:strerror(errno)))).","\(who): could not send the signal (\(String(cString:strerror(errno))))."));return}
  }
  Updater.log(Updater.Settings(args:CLIArgs()),"gui: process \(action.rawValue) pid \(key.pid) (\(d.name))")
  reportProcessAction(action,key,who)
 }
 private func reportProcessAction(_ action:ProcessAction,_ key:OwnerKey,_ who:String){
  switch action{
  case .quit:
   processNotice(tr("\(who) dostal pokyn k ukončení.","\(who) was asked to quit."))
   DispatchQueue.main.asyncAfter(deadline:.now()+4){[weak self] in
    guard let self,self.sameProcess(key) else{return}
    self.processNotice(tr("\(who) stále běží — případně zvol Vynutit ukončení v menu pravého tlačítka.","\(who) is still running — use Force Quit in the right-click menu if needed."))
   }
  case .forceQuit:processNotice(tr("\(who) byl ukončen.","\(who) was force quit."))
  case .suspend:processNotice(tr("\(who) je pozastavený — Pokračovat je v menu pravého tlačítka.","\(who) is suspended — Resume is in the right-click menu."))
  case .resume:processNotice(tr("\(who) zase běží.","\(who) is running again."))
  }
 }
 /// A process of another user: `/bin/kill` through the system's administrator prompt, only after the
 /// user agrees, and only if the PID still has the same start time when the password is entered.
 private func askAdministrator(_ action:ProcessAction,_ key:OwnerKey,_ d:ProcessDetails){
  let title=d.app?.localizedName ?? d.name,who="\(title) (PID \(d.pid))"
  guard let start=Self.psStart(key.pid),let command=ProcessControl.administratorCommand(pid:key.pid,expectedStart:start,action:action) else{
   processNotice(tr("Proces \(who) už neběží.","Process \(who) is no longer running."));return
  }
  let a=NSAlert()
  a.messageText=tr("„\(title)“ patří uživateli \(d.user ?? "?")","“\(title)” belongs to \(d.user ?? "?")")
  a.informativeText=tr("Thermo to může udělat jen s heslem správce. macOS se na něj zeptá v dalším okně.","Thermo can do this only with an administrator password. macOS asks for it in the next window.")
  a.addButton(withTitle:tr("Pokračovat…","Continue…"));a.addButton(withTitle:tr("Zrušit","Cancel"))
  let run:(NSApplication.ModalResponse)->Void={[weak self] r in
   guard let self,r == .alertFirstButtonReturn else{return}
   let source="do shell script \""+command.replacingOccurrences(of:"\\",with:"\\\\").replacingOccurrences(of:"\"",with:"\\\"")+"\" with administrator privileges"
   var error:NSDictionary?
   NSAppleScript(source:source)?.executeAndReturnError(&error)
   if let error{
    let code=error[NSAppleScript.errorNumber] as? Int ?? 0
    // -128: the user cancelled the password prompt.
    if code == -128{return}
    self.processNotice(self.sameProcess(key) ? tr("\(who): nepodařilo se (\(error[NSAppleScript.errorMessage] as? String ?? "\(code)")).","\(who): did not work (\(error[NSAppleScript.errorMessage] as? String ?? "\(code)")).") : tr("Proces \(who) už neběží.","Process \(who) is no longer running."))
    return
   }
   Updater.log(Updater.Settings(args:CLIArgs()),"gui: process \(action.rawValue) as administrator pid \(key.pid) (\(d.name))")
   self.reportProcessAction(action,key,who)
  }
  if let w=main?.window,w.isVisible{a.beginSheetModal(for:w){r in DispatchQueue.main.async{run(r)}}}else{run(a.runModal())}
 }
 /// `ps -o lstart=` in the C locale, trimmed: what the administrator command compares again.
 static func psStart(_ pid:Int)->String?{
  let p=Process();p.executableURL=URL(fileURLWithPath:"/bin/ps");p.arguments=["-o","lstart=","-p","\(pid)"];p.environment=["LC_ALL":"C","PATH":"/usr/bin:/bin"]
  let out=Pipe();p.standardOutput=out;p.standardError=FileHandle.nullDevice
  do{try p.run()}catch{return nil}
  let data=out.fileHandleForReading.readDataToEndOfFile();p.waitUntilExit()
  guard p.terminationStatus==0 else{return nil}
  let s=String(decoding:data,as:UTF8.self).trimmingCharacters(in:.whitespacesAndNewlines)
  return s.isEmpty ? nil:s
 }

 // MARK: Sample

 /// `/usr/bin/sample <pid> 3`: where the process spends its time, as Activity Monitor's Sample Process.
 /// The report goes to ~/Library/Logs/Thermo and opens in the default app for text.
 func sampleProcess(_ key:OwnerKey,_ name:String){
  guard sameProcess(key) else{processNotice(tr("Proces \(name) (PID \(key.pid)) už neběží.","Process \(name) (PID \(key.pid)) is no longer running."));return}
  let dir=FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs/Thermo",isDirectory:true)
  try? FileManager.default.createDirectory(at:dir,withIntermediateDirectories:true)
  let stamp=ISO8601DateFormatter.string(from:Date(),timeZone:.current,formatOptions:[.withFullDate,.withTime,.withDashSeparatorInDate]).replacingOccurrences(of:":",with:"")
  let safe=String(name.unicodeScalars.map{CharacterSet.alphanumerics.contains($0) ? Character($0):"-"}.prefix(40))
  let file=dir.appendingPathComponent("sample-\(safe)-\(key.pid)-\(stamp).txt")
  processNotice(tr("Vzorkuji \(name) (PID \(key.pid)) 3 s…","Sampling \(name) (PID \(key.pid)) for 3 s…"))
  DispatchQueue.global(qos:.userInitiated).async{[weak self] in
   let p=Process();p.executableURL=URL(fileURLWithPath:"/usr/bin/sample");p.arguments=["\(key.pid)","3","-mayDie","-file",file.path]
   p.standardOutput=FileHandle.nullDevice;let err=Pipe();p.standardError=err
   var ok=false,message=""
   do{try p.run();let e=err.fileHandleForReading.readDataToEndOfFile();p.waitUntilExit();ok=p.terminationStatus==0 && FileManager.default.fileExists(atPath:file.path);message=String(decoding:e.prefix(300),as:UTF8.self).trimmingCharacters(in:.whitespacesAndNewlines)}catch{message=error.localizedDescription}
   DispatchQueue.main.async{guard let self else{return}
    if ok{self.processNotice(tr("Vzorek uložen do ~/Library/Logs/Thermo.","Sample saved in ~/Library/Logs/Thermo."));NSWorkspace.shared.open(file)}
    else{self.processNotice(tr("Vzorek se nepodařil","Sampling failed")+(message.isEmpty ? ".":": "+message))}
   }
  }
 }
}

// MARK: Another Mac's processes (since 0.17)

extension AppDelegate {
 /// Quit / Force Quit on the selected remote Mac: only a Mac on 0.17 or later knows the request, and it
 /// decides itself (off by default there, only its user's processes, never the protected ones).
 func addRemoteActions(_ menu:NSMenu,_ key:OwnerKey,_ name:String){
  let hostID=selectedHost,host=config.peers.first{$0.hostID==hostID}?.name ?? "?"
  let platform=HostPlatform.classify(os:remoteOS[hostID])
  func note(_ s:String){let n=NSMenuItem(title:s,action:nil,keyEquivalent:"");n.isEnabled=false;menu.addItem(n)}
  guard RemoteProcessControl.supported(platform:platform,build:remoteVersions[hostID]?.build) else{
   switch platform{
   case .mac,.unknown:note(tr("Ukončení na \(host) potřebuje Thermo 0.17 tam","Quitting on \(host) needs Thermo 0.17 there"))
   case .windows:note(tr("Ukončení na \(host) potřebuje Thermo pro Windows build \(RemoteProcessControl.minimumPortBuild) nebo novější","Quitting on \(host) needs Thermo for Windows build \(RemoteProcessControl.minimumPortBuild) or newer there"))
   default:note(tr("Procesy tohoto hostitele odsud ukončit nejde","This host's processes cannot be quit from here"))
   }
   return
  }
  let refusal=ProcessControl.refusal(pid:key.pid,birth:key.task,kind:key.kind,name:name,ownPID:-1)
  func act(_ a:ProcessAction)->(()->Void)?{refusal==nil ? {[weak self] in self?.confirmRemoteAction(a,key,name,hostID,host)}:nil}
  menu.addItem(ActionItem(tr("Ukončit na \(host)…","Quit on \(host)…"),symbol:"xmark.circle",act(.quit)))
  menu.addItem(ActionItem(tr("Vynutit ukončení na \(host)…","Force Quit on \(host)…"),symbol:"xmark.octagon",act(.forceQuit)))
  switch refusal{
  case .protected?:note(tr("macOS tento proces potřebuje — Thermo ho neukončí","macOS needs this process — Thermo does not quit it"))
  case .unverified?:note(tr("Čas startu není známý — PID nelze ověřit","Start time unknown — the PID cannot be verified"))
  case .some:break
  case nil:note(tr("Musí být povoleno na \(host): Nastavení → Obecné","Must be allowed on \(host): Settings → General"))
  }
 }
 private func confirmRemoteAction(_ action:ProcessAction,_ key:OwnerKey,_ name:String,_ hostID:String,_ host:String){
  let a=NSAlert()
  if action == .quit{
   a.messageText=tr("Ukončit „\(name)“ (PID \(key.pid)) na \(host)?","Quit “\(name)” (PID \(key.pid)) on \(host)?")
   a.informativeText=HostPlatform.classify(os:remoteOS[hostID]) == .windows
    ? tr("\(host) požádá okna aplikace o zavření, stejně jako Ukončit úlohu ve Správci úloh; může se zeptat na uložení dokumentů — na obrazovce toho počítače. Proces bez okna takto neukončí. Vynutit ukončení ho zavře hned.","\(host) asks the app's windows to close, as End task in Task Manager does; it may ask to save documents — on that computer's screen. A process without a window is not ended that way. Force Quit ends it at once.")
    : tr("\(host) pošle aplikaci stejný pokyn jako Ukončit v Docku (jinému procesu SIGTERM); může se zeptat na uložení dokumentů — na obrazovce toho Macu. Vynutit ukončení ji zavře hned.","\(host) sends the app the same request as Quit in the Dock (another process gets SIGTERM); it may ask to save documents — on that Mac's screen. Force Quit ends it at once.")
   a.addButton(withTitle:tr("Ukončit","Quit"));a.addButton(withTitle:tr("Vynutit ukončení","Force Quit"));a.addButton(withTitle:tr("Zrušit","Cancel"))
  }else{
   a.messageText=tr("Vynutit ukončení „\(name)“ (PID \(key.pid)) na \(host)?","Force quit “\(name)” (PID \(key.pid)) on \(host)?")
   a.informativeText=HostPlatform.classify(os:remoteOS[hostID]) == .windows
    ? tr("Proces na \(host) skončí okamžitě. Neuložené změny se ztratí.","The process on \(host) ends at once. Unsaved changes are lost.")
    : tr("Proces na \(host) skončí okamžitě (SIGKILL). Neuložené změny se ztratí.","The process on \(host) ends at once (SIGKILL). Unsaved changes are lost.")
   a.addButton(withTitle:tr("Vynutit ukončení","Force Quit"));a.addButton(withTitle:tr("Zrušit","Cancel"));a.buttons.first?.hasDestructiveAction=true
  }
  let done:(NSApplication.ModalResponse)->Void={[weak self] r in
   guard let self else{return}
   if r == .alertFirstButtonReturn{self.sendRemoteSignal(action,key,name,hostID,host)}
   else if action == .quit && r == .alertSecondButtonReturn{self.sendRemoteSignal(.forceQuit,key,name,hostID,host)}
  }
  if let w=main?.window,w.isVisible{a.beginSheetModal(for:w,completionHandler:done)}else{NSApp.activate(ignoringOtherApps:true);done(a.runModal())}
 }
 private func sendRemoteSignal(_ action:ProcessAction,_ key:OwnerKey,_ name:String,_ hostID:String,_ host:String){
  let process="\(name) (PID \(key.pid))",platform=HostPlatform.classify(os:remoteOS[hostID])
  guard let peer=remotePeers[hostID] else{processNotice(RemoteProcessControl.summary(reply:nil,action:action,host:host,process:process,english:L.language=="en",platform:platform));return}
  var r=Subscription();r.type="signal";r.cadenceMS=0;r.signal=SignalRequest(pid:key.pid,birth:key.task,action:action)
  processNotice(tr("Posílám na \(host)…","Sending to \(host)…"))
  peer.request(r,timeout:10){[weak self] m in
   guard let self else{return}
   let reply=m?.signal ?? (m?.type=="busy" ? SignalReply(state:.busy):nil)
   Updater.log(Updater.Settings(args:CLIArgs()),"gui: asked \(host) to \(action.rawValue) pid \(key.pid) (\(name)): \(reply?.state ?? "no answer")")
   self.processNotice(RemoteProcessControl.summary(reply:reply,action:action,host:host,process:process,english:L.language=="en",platform:platform))
  }
 }
 /// The asked side: called on main for a "signal" request from another computer.
 func remoteSignal(_ r:SignalRequest,_ done:@escaping(SignalReply)->Void){
  let pid=pid_t(truncatingIfNeeded:r.pid),k=ProcessDetails.kinfo(r.pid)
  var name:String?=k.map{info in var info=info;return withUnsafeBytes(of:&info.kp_proc.p_comm){String(decoding:$0.prefix{$0 != 0},as:UTF8.self)}}
  var buf=[CChar](repeating:0,count:256)
  if proc_name(pid,&buf,UInt32(buf.count))>0{name=String(cString:buf)}
  let target=RemoteProcessControl.Target(start:ProcessDetails.start(r.pid),uid:k?.kp_eproc.e_ucred.cr_uid,name:name)
  func log(_ outcome:String){Updater.log(Updater.Settings(args:CLIArgs()),"gui: another computer asked to \(r.action) pid \(r.pid) (\(name ?? "?")): \(outcome)")}
  if let state=RemoteProcessControl.decide(r,allowed:defaults.bool(forKey:RemoteProcessControl.defaultsKey),ownPID:Int(getpid()),ownUID:getuid(),target:target){
   log(state.rawValue);done(SignalReply(state:state));return
  }
  guard let action=ProcessAction(rawValue:r.action) else{done(SignalReply(state:.refused));return}
  var sent=false
  if let app=NSRunningApplication(processIdentifier:pid){sent=action == .quit ? app.terminate():app.forceTerminate()}
  if !sent{
   if kill(pid,action.signal)==0{sent=true}
   else{let e=errno;log("kill failed: \(String(cString:strerror(e)))");done(SignalReply(state:e==ESRCH ? .gone:.failed,message:String(cString:strerror(e))));return}
  }
  log("sent");done(SignalReply(state:.sent,name:name))
  let who="\(name ?? "?") (PID \(r.pid))"
  processNotice(action == .forceQuit ? tr("Jiný počítač ukončil \(who).","Another computer force quit \(who)."):tr("Jiný počítač požádal \(who) o ukončení.","Another computer asked \(who) to quit."))
 }
}

/// Target for a button inside a popover built in code; kept alive by the popover's view controller.
final class ButtonHandler:NSObject {
 private let handler:()->Void
 init(_ handler:@escaping()->Void){self.handler=handler}
 @objc func fire(){handler()}
}
final class HandlerViewController:NSViewController {
 private let handlers:[ButtonHandler]
 init(_ handlers:[ButtonHandler]){self.handlers=handlers;super.init(nibName:nil,bundle:nil)}
 required init?(coder:NSCoder){fatalError("not used")}
 override func loadView(){view=NSView()}
}

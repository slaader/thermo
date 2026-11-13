import AppKit
import ThermoCore

/// The update center (since 0.16), opened by the update icon in the main window, the app menu item and
/// Settings → Hosts. It checks this Mac's feed, lists this Mac and every paired host with its Thermo
/// version, ticks the ones that are behind the feed, and updates the ticked ones: the other hosts are
/// asked first (the share request "update" of 0.14, so each installs from its own feed with its own
/// keys), this Mac installs last because its restart ends the round.
///
/// Whether another Mac is behind is read from what it reported when it connected (`ready`), against the
/// build this Mac's feed offers; all Macs read the same feed. A Windows or Linux host has its own feed and
/// build numbers, so it is listed as "checks its own feed" and not ticked by default.
final class UpdateCenterState {
 enum Progress:Equatable {
  case asking
  /// The host's reply. `started`: its install began; the line turns into "updated" when it reconnects
  /// with a newer build.
  case answered(String,ok:Bool,started:Bool)
  case installing
  case finished(String)
 }
 var local:UpdatePlan.LocalCheck?
 var check:Updater.Check?{didSet{offered=check?.offered}}
 /// "0.16.0 (build 118)": what the feed offers (kept apart from `check` for the offscreen preview).
 var offered:String?
 var candidates:[UpdateCandidate]=[]
 /// The user's own ticks; a line never touched follows `UpdateCandidate.preselected`.
 var choice:[String:Bool]=[:]
 var progress:[String:Progress]=[:]
 /// Build each asked host reported before the round, and when it said "started".
 var baseline:[String:Int]=[:],startedAt:[String:Double]=[:]
 var running=false
 var checking:Bool{local==nil}
 func isSelected(_ c:UpdateCandidate)->Bool{c.selectable && (choice[c.id] ?? c.preselected)}
 var action:UpdatePlan.Action{UpdatePlan.action(candidates,isSelected:isSelected)}
}

extension AppDelegate {
 private var en:Bool{L.language=="en"}

 /// Update icon, app menu, Settings → Hosts.
 @objc func openUpdateCenter(){
  // Also brings the main window in front of Settings, where the icon the popover points at lives.
  showMain()
  let c=center
  if !c.running{
   // A new look: forget finished answers, keep hosts that are still installing (up to 10 min).
   let now=ContinuousTime.now
   c.progress=c.progress.filter{id,p in if case .answered(_,_,true)=p,let t=c.startedAt[id],now-t<600{return true};return false}
   c.local=nil;c.check=nil;c.choice=[:]
   refreshCandidates()
   startCenterCheck(attempt:0)
  }
  DispatchQueue.main.async{[weak self] in self?.presentUpdateCenter()}
 }

 private func startCenterCheck(attempt:Int){
  guard updates.configured else{center.local = .unconfigured;refreshCandidates();return}
  if updates.busy{
   // A scheduled check or an install is running; its result is the same feed, so wait for it.
   if case .updating=updates.state{center.local = .failed(tr("instalace už běží","an install is already running"));refreshCandidates();return}
   guard attempt<60 else{center.local = .failed(tr("kontrola trvá příliš dlouho","the check is taking too long"));refreshCandidates();return}
   DispatchQueue.main.asyncAfter(deadline:.now()+1){[weak self] in self?.startCenterCheck(attempt:attempt+1)}
   return
  }
  updates.check{[weak self] r in
   guard let self else{return}
   switch r{
   case .failure(let e):self.center.local = .failed(UpdateMonitor.reason(e))
   case .success(let c):
    self.center.check=c
    switch c.decision{
    case .available:self.center.local = .available(feedBuild:c.manifest.build)
    case .upToDate:self.center.local = .upToDate(feedBuild:c.manifest.build)
    default:self.center.local = .refused(feedBuild:c.manifest.build,reason:Updater.explain(c))
    }
   }
   self.refreshCandidates()
  }
 }

 /// Rebuilds the lines from what is known now (peers connect, disconnect and report new builds while
 /// the center is open) and turns "started" into "updated" once a host is back with a newer build.
 func refreshCandidates(){
  let c=center,v=AppVersion.current,now=ContinuousTime.now
  let local=UpdatePlan.local(id:config.hostID,name:PrivateFiles.computerName,version:v.version,build:v.build,check:c.local ?? .failed(""))
  let peers=config.peers.map{p in
   UpdatePlan.Peer(id:p.hostID,name:p.name,online:remoteAt[p.hostID].map{now-$0<80} ?? false,os:remoteOS[p.hostID],version:remoteVersions[p.hostID]?.version,build:remoteVersions[p.hostID]?.build)
  }
  c.candidates=UpdatePlan.candidates(local:local,peers:peers,feedBuild:c.local?.feedBuild)
  for line in c.candidates where !line.isLocal{
   guard case .answered(_,_,true)?=c.progress[line.id],UpdatePlan.finished(before:c.baseline[line.id],now:line.build) else{continue}
   c.progress[line.id] = .finished((en ? "updated to ":"aktualizováno na ")+(line.installed ?? "?"))
  }
  if case .installing?=c.progress[config.hostID],case .error(let why)=updates.state{
   c.progress[config.hostID] = .answered((en ? "not installed: ":"nenainstalováno: ")+why,ok:false,started:false);c.running=false
  }
  centerView?.render()
 }

 func presentUpdateCenter(){
  guard let anchor=updateButton,anchor.window?.isVisible==true else{return}
  if let p=centerPopover,p.isShown{centerView?.render();return}
  let view=UpdateCenterView(state:center);centerView=view
  view.onToggle={[weak self] id,on in self?.toggleCenter(id,on)}
  view.onRun={[weak self] in self?.runUpdateRound()}
  view.onClose={[weak self] in self?.centerPopover?.performClose(nil)}
  let vc=NSViewController();vc.view=view
  let p=NSPopover();p.behavior = .transient;p.contentViewController=vc;p.animates=true
  view.onSize={[weak p] size in p?.contentSize=size}
  view.render()
  p.show(relativeTo:anchor.bounds,of:anchor,preferredEdge:.maxY)
  centerPopover=p
  centerTimer?.invalidate()
  centerTimer=Timer.scheduledTimer(withTimeInterval:1,repeats:true){[weak self] t in
   guard let self,let p=self.centerPopover,p.isShown else{t.invalidate();self?.centerTimer=nil;self?.centerView=nil;return}
   self.refreshCandidates()
  }
 }

 /// Called from the checkbox's own action: redraw on the next turn, not while AppKit still uses the box.
 func toggleCenter(_ id:String,_ on:Bool){center.choice[id]=on;DispatchQueue.main.async{[weak self] in self?.centerView?.render()}}

 /// Asks every ticked host, then installs on this Mac if it is ticked.
 func runUpdateRound(){
  let c=center
  guard !c.running,!c.checking else{return}
  let (remote,local)=UpdatePlan.order(c.candidates.filter(c.isSelected))
  guard !remote.isEmpty || local != nil else{return}
  c.running=true
  for line in c.candidates{if c.isSelected(line){c.progress[line.id]=nil}}
  let group=DispatchGroup()
  for line in remote{
   guard let peer=remotePeers[line.id] else{c.progress[line.id] = .answered(RemoteUpdate.summary(reply:nil,supported:true,english:en),ok:false,started:false);continue}
   c.progress[line.id] = .asking
   if let b=line.build{c.baseline[line.id]=b}
   group.enter()
   var r=Subscription();r.type="update";r.cadenceMS=0
   // The other host checks its own feed before it answers; nil after 45 s or on a dropped connection.
   peer.request(r,timeout:45){[weak self] m in
    guard let self else{group.leave();return}
    let reply=m?.update ?? (m?.type=="busy" ? UpdateReply(state:.busy):nil)
    let state=reply?.known
    self.center.progress[line.id] = .answered(RemoteUpdate.summary(reply:reply,supported:true,english:self.en),ok:state == .started || state == .upToDate,started:state == .started)
    if state == .started{self.center.startedAt[line.id]=ContinuousTime.now}
    Updater.log(Updater.Settings(args:CLIArgs()),"gui: update center asked \(line.name): \(reply?.state ?? "no answer")")
    self.refreshCandidates();group.leave()
   }
  }
  refreshCandidates()
  group.notify(queue:.main){[weak self] in
   guard let self else{return}
   if let local,let check=self.center.check,check.decision == .available{
    self.center.progress[local.id] = .installing;self.refreshCandidates()
    self.updates.installNow(check,why:"update center")
   }else{
    if let local{self.center.progress[local.id] = .answered(tr("nic k instalaci","nothing to install"),ok:false,started:false)}
    self.center.running=false;self.refreshCandidates()
   }
  }
 }
}

/// Content of the update center popover. Rebuilt from `UpdateCenterState` whenever what it shows changes.
final class UpdateCenterView:NSView {
 private let state:UpdateCenterState
 var onSize:((NSSize)->Void)?
 var onToggle:((String,Bool)->Void)?
 var onRun:(()->Void)?
 var onClose:(()->Void)?
 private var signature=""
 private var handlers:[ButtonHandler]=[]
 private static let width:CGFloat=470
 override var isFlipped:Bool{true}
 init(state:UpdateCenterState){self.state=state;super.init(frame:NSRect(x:0,y:0,width:Self.width,height:200))}
 required init?(coder:NSCoder){fatalError("not used")}

 private struct Line {
  var id:String,title:String,version:String,status:String,color:NSColor,selectable:Bool,selected:Bool,busy:Bool
 }
 private func lines()->[Line]{
  let c=state,offered=c.offered
  return c.candidates.map{line in
   var status:String,color:NSColor = .secondaryLabelColor,busy=false
   switch line.status{
   case .available:status=(line.isLocal ? tr("aktualizovat na ","update to "):tr("je k dispozici ","available: "))+(offered ?? "?");color = .controlAccentColor
   case .upToDate:status="✓ "+tr("aktuální","up to date");color = .systemGreen
   case .unknown:
    switch line.platform{
    case .windows,.linux:status=tr("Thermo pro \(line.platform == .windows ? "Windows":"Linux") · ověří si vlastní zdroj aktualizací","Thermo for \(line.platform == .windows ? "Windows":"Linux") · checks its own update feed")
    default:status=tr("nelze porovnat · ověří si vlastní zdroj aktualizací","cannot compare · checks its own update feed")
    }
   case .tooOld:status=tr("Thermo starší než 0.14 nejde požádat · aktualizuj ho jednou na tom Macu (thermo update)","Thermo older than 0.14 cannot be asked · update it once on that Mac (thermo update)")
   case .offline:status=tr("offline","offline")+(line.installed.map{tr(" · naposledy "," · last seen with ")+$0} ?? "")
   case .blocked:
    if c.local == .unconfigured{status=tr("aktualizace nejsou na tomto Macu nastavené","updates are not set up on this Mac")}
    else if case .failed=c.local{status=tr("kontrola selhala: ","check failed: ")+(line.note ?? "?")}
    else{status=line.note ?? tr("nenainstaluje se","will not install")}
    color = .systemOrange
   }
   if line.isLocal && c.checking{status=tr("kontroluji zdroj aktualizací…","checking the update feed…");color = .secondaryLabelColor;busy=true}
   else if c.checking && line.status == .unknown && line.platform == .mac{status=tr("čeká na kontrolu zdroje…","waiting for the feed check…")}
   switch c.progress[line.id]{
   case .asking?:status=tr("ptám se…","asking…");color = .secondaryLabelColor;busy=true
   case .answered(let text,let ok,let started)?:status=text;color=started ? .controlAccentColor:ok ? .systemGreen:.systemOrange;busy=started
   case .installing?:status=tr("instaluji · Thermo se na chvíli zavře a znovu otevře","installing · Thermo closes for a moment and reopens");color = .controlAccentColor;busy=true
   case .finished(let text)?:status="✓ "+text;color = .systemGreen
   case nil:break
   }
   let name=line.name+(line.isLocal ? tr(" (tento Mac)"," (this Mac)"):"")
   // A host that is part of the running (or last) round stays ticked, whatever it reports now.
   return Line(id:line.id,title:name,version:line.installed ?? "—",status:status,color:color,selectable:line.selectable && !c.running && !c.checking,selected:c.isSelected(line) || c.progress[line.id] != nil,busy:busy)
  }
 }

 func render(){
  let c=state,rows=lines()
  let subtitle:String
  switch c.local{
  case nil:subtitle=tr("Kontroluji, co je nového…","Checking what is new…")
  case .available?:subtitle=tr("Je k dispozici nová verze ","A new version is available: ")+(c.offered ?? "?")
  case .upToDate?:subtitle=tr("Nejnovější verze: ","Newest version: ")+(c.offered ?? "?")
  case .refused?:subtitle=tr("Zdroj nabízí ","The feed offers ")+(c.offered ?? "?")
  case .failed?:subtitle=tr("Zdroj aktualizací teď nejde ověřit","The update feed cannot be checked right now")
  case .unconfigured?:subtitle=tr("Aktualizace nejsou na tomto Macu nastavené","Updates are not set up on this Mac")
  }
  let action=c.action,localTicked=c.candidates.contains{$0.isLocal && c.isSelected($0)}
  let sig=([subtitle,"\(c.running)","\(action)","\(localTicked)"]+rows.map{"\($0.id)|\($0.title)|\($0.version)|\($0.status)|\($0.selectable)|\($0.selected)|\($0.busy)"}).joined(separator:"\n")
  guard sig != signature else{return}
  signature=sig
  subviews.forEach{$0.removeFromSuperview()};handlers=[]
  let w=Self.width,pad:CGFloat=18
  var y:CGFloat=16
  let title=NSTextField(labelWithString:tr("Aktualizace Thermo","Thermo updates"));title.font = .systemFont(ofSize:15,weight:.semibold);title.frame=NSRect(x:pad,y:y,width:w-2*pad,height:20);addSubview(title);y+=22
  let sub=NSTextField(wrappingLabelWithString:subtitle);sub.font = .systemFont(ofSize:12);sub.textColor = .secondaryLabelColor;sub.preferredMaxLayoutWidth=w-2*pad
  sub.frame=NSRect(x:pad,y:y,width:w-2*pad,height:sub.fittingSize.height);addSubview(sub);y+=sub.frame.height+12
  let line1=NSBox();line1.boxType = .separator;line1.frame=NSRect(x:pad,y:y,width:w-2*pad,height:1);addSubview(line1);y+=10
  for row in rows{
   let box=NSButton(checkboxWithTitle:row.title,target:nil,action:nil)
   box.font = .systemFont(ofSize:13,weight:.medium);box.state=row.selected ? .on:.off;box.isEnabled=row.selectable
   let id=row.id,h=ButtonHandler{[weak self,weak box] in guard let self,let box else{return};self.onToggle?(id,box.state == .on)}
   box.target=h;box.action=#selector(ButtonHandler.fire);handlers.append(h)
   box.frame=NSRect(x:pad,y:y,width:w-2*pad-150,height:20);addSubview(box)
   let version=NSTextField(labelWithString:row.version);version.font = .monospacedDigitSystemFont(ofSize:11,weight:.regular);version.textColor = .secondaryLabelColor;version.alignment = .right
   version.frame=NSRect(x:w-pad-150,y:y+2,width:150,height:16);addSubview(version);y+=21
   var x=pad+20
   if row.busy{let spin=NSProgressIndicator(frame:NSRect(x:x,y:y+1,width:12,height:12));spin.style = .spinning;spin.controlSize = .small;spin.isDisplayedWhenStopped=false;addSubview(spin);spin.startAnimation(nil);x+=16}
   let status=NSTextField(wrappingLabelWithString:row.status);status.font = .systemFont(ofSize:11);status.textColor=row.color;status.preferredMaxLayoutWidth=w-x-pad;status.isSelectable=true
   let sh=status.fittingSize.height;status.frame=NSRect(x:x,y:y,width:w-x-pad,height:sh);addSubview(status);y+=max(16,sh)+10
  }
  let line2=NSBox();line2.boxType = .separator;line2.frame=NSRect(x:pad,y:y,width:w-2*pad,height:1);addSubview(line2);y+=12
  if localTicked && !c.running && c.candidates.count>1{
   let hint=NSTextField(wrappingLabelWithString:tr("Tento Mac se aktualizuje až po ostatních — jeho restart zavře toto okno.","This Mac updates after the others — its restart closes this window."))
   hint.font = .systemFont(ofSize:11);hint.textColor = .secondaryLabelColor;hint.preferredMaxLayoutWidth=w-2*pad
   hint.frame=NSRect(x:pad,y:y,width:w-2*pad,height:hint.fittingSize.height);addSubview(hint);y+=hint.frame.height+10
  }
  let go:String
  switch action{
  case .none,.update:go=tr("Aktualizovat","Update")
  case .updateAll(let n):go=tr("Aktualizovat vše (\(n))","Update All (\(n))")
  case .updateSelected(let n):go=tr("Aktualizovat vybrané (\(n))","Update Selected (\(n))")
  }
  let button=NSButton(title:c.running ? tr("Aktualizuji…","Updating…"):go,target:nil,action:nil);button.bezelStyle = .rounded;button.keyEquivalent="\r"
  button.isEnabled = !c.running && !c.checking && action != .none
  let gh=ButtonHandler{[weak self] in DispatchQueue.main.async{self?.onRun?()}};button.target=gh;button.action=#selector(ButtonHandler.fire);handlers.append(gh)
  let bw=max(120,button.fittingSize.width+16);button.frame=NSRect(x:w-pad-bw,y:y,width:bw,height:28);addSubview(button)
  let close=NSButton(title:tr("Zavřít","Close"),target:nil,action:nil);close.bezelStyle = .rounded;close.keyEquivalent="\u{1b}"
  let ch=ButtonHandler{[weak self] in self?.onClose?()};close.target=ch;close.action=#selector(ButtonHandler.fire);handlers.append(ch)
  let cw=max(90,close.fittingSize.width+16);close.frame=NSRect(x:w-pad-bw-8-cw,y:y,width:cw,height:28);addSubview(close)
  y+=28+16
  let size=NSSize(width:w,height:y)
  if frame.size != size{setFrameSize(size);onSize?(size)}
 }
}

/// Test hook: `Thermo --render-update-center <dir>` draws the update center offscreen for a few fixed
/// situations into <dir>/update-center-*.png and exits. Runs before the instance lock, touches nothing.
enum UpdateCenterPreview {
 static func run(_ args:[String])->Bool{
  guard let i=args.firstIndex(of:"--render-update-center") else{return false}
  let dir=URL(fileURLWithPath:args.indices.contains(i+1) ? args[i+1]:NSTemporaryDirectory(),isDirectory:true)
  try? FileManager.default.createDirectory(at:dir,withIntermediateDirectories:true)
  _=NSApplication.shared
  func peer(_ id:String,_ build:Int?,online:Bool=true,os:String="Version 27.2 (Build 26C55)")->UpdatePlan.Peer{UpdatePlan.Peer(id:id,name:id,online:online,os:os,version:build.map{"0.\($0==118 ? 16:15).\($0==118 ? 0:3)"},build:build)}
  let peers=[peer("mini",117),peer("mini_server",108),peer("gaming-pc",116,os:"Windows 11 Pro 24H2 (OS build 26100.4061)"),peer("macbook",117,online:false)]
  func scene(_ name:String,_ language:String,_ setup:(UpdateCenterState)->Void){
   // The argument domain is volatile: the app's saved settings are never written.
   UserDefaults.standard.setVolatileDomain(["language":language],forName:UserDefaults.argumentDomain)
   let s=UpdateCenterState();setup(s)
   let v=UpdateCenterView(state:s);v.appearance=NSAppearance(named:.darkAqua);v.render()
   let back=NSView(frame:v.bounds);back.wantsLayer=true;back.layer?.backgroundColor=NSColor(white:0.16,alpha:1).cgColor;back.appearance=v.appearance;back.addSubview(v)
   guard let rep=back.bitmapImageRepForCachingDisplay(in:back.bounds) else{return}
   back.cacheDisplay(in:back.bounds,to:rep)
   try? rep.representation(using:.png,properties:[:])?.write(to:dir.appendingPathComponent("update-center-\(name).png"))
  }
  for lang in ["cs","en"]{
   scene("available-\(lang)",lang){s in
    s.local = .available(feedBuild:118);s.offered="0.16.0 (build 118)"
    s.candidates=UpdatePlan.candidates(local:UpdatePlan.local(id:"me",name:"studio",version:"0.15.3",build:117,check:s.local!),peers:peers,feedBuild:118)
   }
   scene("subset-\(lang)",lang){s in
    s.local = .available(feedBuild:118);s.offered="0.16.0 (build 118)"
    s.candidates=UpdatePlan.candidates(local:UpdatePlan.local(id:"me",name:"studio",version:"0.15.3",build:117,check:s.local!),peers:peers,feedBuild:118)
    s.choice["me"]=false
   }
   scene("running-\(lang)",lang){s in
    s.local = .available(feedBuild:118);s.offered="0.16.0 (build 118)";s.running=true
    s.candidates=UpdatePlan.candidates(local:UpdatePlan.local(id:"me",name:"studio",version:"0.15.3",build:117,check:s.local!),peers:[peer("mini",118)]+peers.dropFirst(),feedBuild:118)
    s.choice["mini"]=true
    s.progress["mini"] = .finished((lang=="en" ? "updated to ":"aktualizováno na ")+"0.16.0 (build 118)")
    s.progress["gaming-pc"] = .asking;s.choice["gaming-pc"]=true
    s.progress["me"] = .installing
   }
   scene("uptodate-\(lang)",lang){s in
    s.local = .upToDate(feedBuild:118);s.offered="0.16.0 (build 118)"
    s.candidates=UpdatePlan.candidates(local:UpdatePlan.local(id:"me",name:"studio",version:"0.16.0",build:118,check:s.local!),peers:[peer("mini",118)],feedBuild:118)
   }
   scene("checking-\(lang)",lang){s in
    s.candidates=UpdatePlan.candidates(local:UpdatePlan.local(id:"me",name:"studio",version:"0.15.3",build:117,check:.failed("")),peers:Array(peers.prefix(2)),feedBuild:nil)
   }
  }
  return true
 }
}

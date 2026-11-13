import AppKit
import ThermoCore

extension AppDelegate {
 func setupPeers(){
  for invite in config.peers{
   if let old=remotePeers[invite.hostID]{if old.invite.token==invite.token && old.invite.pin==invite.pin && old.invite.hostname==invite.hostname && old.invite.port==invite.port{continue};old.onSnapshot=nil;old.onState=nil;old.onHistory=nil;if old.invite.token != invite.token{old.revoke{_ in old.stop()}}else{old.stop()};remotePeers.removeValue(forKey:invite.hostID);remoteViews.removeValue(forKey:invite.hostID);remoteSnapshots.removeValue(forKey:invite.hostID);remoteAt.removeValue(forKey:invite.hostID);remoteStates.removeValue(forKey:invite.hostID);remoteVersions.removeValue(forKey:invite.hostID)}
   let peer=RemotePeer(invite),presentation=RemotePresentation();remotePeers[invite.hostID]=peer;remoteViews[invite.hostID]=presentation
   peer.onSnapshot={ [weak self] value,age in guard let self else{return};self.remoteSnapshots[invite.hostID]=presentation.snapshot(value,age:age);self.remoteAt[invite.hostID]=ContinuousTime.now;self.widgetCache.accept(value,sourceAge:age);if self.selectedHost==invite.hostID{self.latest=self.remoteSnapshots[invite.hostID]!;self.panels.forEach{$0.canvas.update(self.latest)};self.resolveProcessRoute();self.watchFocus(self.latest)} }
   peer.onHistory={ [weak self] h in presentation.history(h);if self?.selectedHost==invite.hostID{self?.panels.forEach{$0.canvas.needsDisplay=true}} }
   peer.onState={ [weak self] text in self?.remoteStates[invite.hostID]=text }
   peer.onVersion={ [weak self] version,build in self?.remoteVersions[invite.hostID]=(version,build) }
   peer.start();peer.subscribe(selection:nil,active:false,core:nil)
  }
 }
 func refreshHosts(){guard let picker=hostPicker else{return};picker.removeAllItems();picker.addItem(withTitle:PrivateFiles.computerName+" · "+L.text("tento Mac"));picker.lastItem?.representedObject=config.hostID
  for peer in config.peers{picker.addItem(withTitle:peer.name);picker.lastItem?.representedObject=peer.hostID}
  picker.selectItem(at:([config.hostID]+config.peers.map(\.hostID)).firstIndex(of:selectedHost) ?? 0)
 }
 @objc func changeHost(_ sender:NSPopUpButton){guard let id=sender.selectedItem?.representedObject as? String else{return};selectHost(id)}
 func selectHost(_ id:String){guard id==config.hostID || config.peers.contains(where:{$0.hostID==id}) else{return};selectedHost=id;state.process=nil;telemetry.setProcess(nil);core?.window.performClose(nil);telemetry.setSelection(core:nil);for p in remoteViews.values{p.selected=nil;p.selectedCore=nil};state.seconds=id==config.hostID ? ([1,5,10,30].contains(defaults.integer(forKey:"windowSeconds")) ? defaults.integer(forKey:"windowSeconds"):10):5;if id==config.hostID{telemetry.setWindow(seconds:state.seconds)};latest=id==config.hostID ? localLatest:(remoteSnapshots[id] ?? Snapshot());panels.forEach{$0.canvas.update(latest)};refreshHosts();subscribePeer();updateControls();updateVisibility()}
 func subscribePeer(){for (id,peer) in remotePeers{peer.subscribe(selection:id==selectedHost ? state.process?.identity:nil,active:id==selectedHost && panelsVisible,core:id==selectedHost ? remoteViews[id]?.selectedCore:nil)}}
 func processChanged(){if selectedHost==config.hostID{telemetry.setProcess(state.process,name:state.processName)}else{remoteViews[selectedHost]?.select(state.process,name:state.processName);subscribePeer()}}
 /// Since 0.15.2: a focused process that has exited (local or remote, confirmed by FocusExit) returns the
 /// dashboard to the whole Mac with a 10 s note, instead of leaving empty focus cards behind.
 func watchFocus(_ value:Snapshot){
  guard let key=state.process,let f=value.focus,f.key==key,
        let ended=focusExit.observe(owner:key.identity,gone:f.memoryState == .gone,at:ContinuousTime.now) else{return}
  let clock=DateFormatter();clock.dateFormat="HH:mm";let at=clock.string(from:ended)
  state.notice=(tr("Proces \(f.name) (PID \(key.pid)) skončil v \(at) — zobrazuji celý Mac.","Process \(f.name) (PID \(key.pid)) ended at \(at) — showing the whole Mac."),ContinuousTime.now+10)
  state.process=nil;state.processName=nil;processChanged();updateControls();panels.forEach{$0.canvas.needsDisplay=true}
 }
 /// App menu and Settings → Hosts (since 0.14): asks every paired Mac to run its own update, shows what
 /// each one answered, then updates this Mac last (its restart would end the round).
 @objc func updateAllMacs(){
  let en=L.language=="en"
  guard !updatingAll else{return}
  let ask=NSAlert()
  ask.messageText=en ? "Update Thermo on all Macs?":"Aktualizovat Thermo na všech Macích?"
  ask.informativeText=en ? "This Mac and every Mac listed in Settings → Hosts check for a newer version and install it. Thermo restarts for a moment on each Mac that updates.":"Tento Mac a každý Mac v Nastavení → Hostitelé zkontroluje novější verzi a nainstaluje ji. Na každém Macu, který se aktualizuje, se Thermo na chvíli restartuje."
  ask.addButton(withTitle:en ? "Update All":"Aktualizovat vše");ask.addButton(withTitle:en ? "Cancel":"Zrušit")
  NSApp.activate(ignoringOtherApps:true);guard ask.runModal() == .alertFirstButtonReturn else{return}
  updatingAll=true
  var answers:[String:String]=[:];let group=DispatchGroup()
  for invite in config.peers{
   let supported=RemoteUpdate.supported(build:remoteVersions[invite.hostID]?.build)
   guard supported != false,let peer=remotePeers[invite.hostID] else{answers[invite.hostID]=RemoteUpdate.summary(reply:nil,supported:supported,english:en);continue}
   group.enter();var r=Subscription();r.type="update";r.cadenceMS=0
   // The other Mac checks its feed before it answers; done(nil) after 45 s or on a dropped connection.
   peer.request(r,timeout:45){m in answers[invite.hostID]=RemoteUpdate.summary(reply:m?.update,supported:supported,english:en);group.leave()}
  }
  group.notify(queue:.main){[weak self] in
   guard let self else{return}
   let finish:(String,Updater.Check?)->Void={[weak self] own,check in
    guard let self else{return}
    self.updatingAll=false
    let lines=[PrivateFiles.computerName+" ("+(en ? "this Mac":"tento Mac")+"): "+own]+self.config.peers.map{$0.name+": "+(answers[$0.hostID] ?? "?")}
    let a=NSAlert();a.messageText=en ? "Update all Macs":"Aktualizace všech Maců";a.informativeText=lines.joined(separator:"\n");a.addButton(withTitle:en ? "OK":"Hotovo")
    NSApp.activate(ignoringOtherApps:true);a.runModal()
    if let check{self.updates.installUnattended(check,why:"update all Macs")}
   }
   guard self.updates.configured else{finish(RemoteUpdate.summary(reply:UpdateReply(state:.unconfigured),supported:true,english:en),nil);return}
   guard !self.updates.busy else{finish(RemoteUpdate.summary(reply:UpdateReply(state:.busy),supported:true,english:en),nil);return}
   self.updates.check{r in
    let v=AppVersion.current
    switch r{
    case .failure(let e):finish(RemoteUpdate.summary(reply:UpdateReply(state:.failed,message:UpdateMonitor.reason(e)),supported:true,english:en),nil)
    case .success(let c):
     switch c.decision{
     case .available:finish((en ? "updates to \(c.offered) when you close this message":"aktualizuje se na \(c.offered) po zavření této zprávy"),c)
     case .upToDate:finish(RemoteUpdate.summary(reply:UpdateReply(state:.upToDate,installedVersion:v.version,installedBuild:v.build),supported:true,english:en),nil)
     default:finish(RemoteUpdate.summary(reply:UpdateReply(state:.refused,message:Updater.explain(c)),supported:true,english:en),nil)
     }
    }
   }
  }
 }
 @objc func changeAutoUpdate(_ sender:NSButton){defaults.set(sender.state == .on,forKey:UpdateMonitor.autoKey)}
 @objc func changeRemoteUpdates(_ sender:NSButton){defaults.set(sender.state == .on,forKey:UpdateMonitor.remoteKey)}
 func refreshAge(){guard selectedHost != config.hostID,var value=remoteSnapshots[selectedHost],let received=remoteAt[selectedHost],ContinuousTime.now-received>1 else{return};value.remoteAge=(value.remoteAge ?? 0)+(ContinuousTime.now-received);value.sourceStatus=remoteStates[selectedHost] ?? "Připojování…";latest=value;panels.forEach{$0.canvas.update(value)}}
 @objc func nativeWidgets(){let a=NSAlert();a.messageText=L.language=="en" ? "Thermo native widgets":"Nativní widgety Thermo";a.informativeText=L.language=="en" ? "Right-click the desktop → Edit Widgets → Thermo. Choose a Mac and metric for each widget. While Thermo runs, a widget is redrawn with a fresh snapshot about every 25 seconds; the live panel and menu measure 4, 2 or 1 times per second (Settings → General → Sampling).":"Klikni pravým tlačítkem na plochu → Upravit widgety → Thermo. Ve widgetu vyber Mac a metriku. Každý widget může zobrazovat jiný počítač. Dokud Thermo běží, widget se překreslí s novým snímkem zhruba každých 25 sekund; živý panel a menu měří 4×, 2× nebo 1× za sekundu (Nastavení → Obecné → Měření).";a.addButton(withTitle:L.text("Hotovo"));a.runModal()}
 @objc func toggleSharing(){config.enabled.toggle();share.setEnabled(config.enabled);sharingToggle?.state=config.enabled ? .on:.off}
 @objc func exportPairing(){let panel=NSSavePanel();panel.nameFieldStringValue="Thermo-pairing.json";panel.message="Export zapne sdílení v místní síti. Soukromý párovací soubor obsahuje přístupový token. Přenes jej pouze na vlastní Mac.";guard panel.runModal() == .OK,let url=panel.url else{return};do{try share.exportInvite(to:url,hostname:PrivateFiles.localHostname);config.enabled=true;sharingToggle?.state = .on}catch{showError("Párování nelze exportovat")}}
 @objc func importPairing(){let panel=NSOpenPanel();panel.canChooseDirectories=false;panel.allowsMultipleSelection=false;guard panel.runModal() == .OK,let url=panel.url else{return};do{let data=try WidgetFiles.boundedRead(url);let invite=try JSONDecoder().decode(PeerInvite.self,from:data);try invite.validate();config=try share.importPeer(invite);widgetCache.setPeers(config.peers);setupPeers();refreshHosts();selectHost(invite.hostID)}catch{showError("Soubor párování není platný")}}
 @objc func revokePairing(){let alert=NSAlert();alert.messageText="Odvolat všechna párování?";alert.informativeText="Ostatní Macy ztratí přístup ke sdílení tohoto Macu. Pro nové připojení bude potřeba nové párování.";alert.addButton(withTitle:"Odvolat");alert.addButton(withTitle:"Zrušit");guard alert.runModal()==NSApplication.ModalResponse.alertFirstButtonReturn else{return};share.revokeAll();config.clients=[:]}
 func showError(_ message:String){let a=NSAlert();a.messageText=message;a.runModal()}
 func application(_ application:NSApplication,open urls:[URL]){for url in urls{
  guard let route=ThermoRoute(url:url),route.hostID==config.hostID || config.peers.contains(where:{$0.hostID==route.hostID}) else{continue}
  selectHost(route.hostID);showMain()
  if route.view=="power"{openPowerDetail()}
  if route.view=="process",let pid=route.pid,let birth=route.birth{
   if selectedHost==config.hostID{state.seconds=30;telemetry.setWindow(seconds:30);updateControls()}
   pendingProcessRoute=(OwnerKey(pid:pid,task:birth,kind:"application"),route.hostID,ContinuousTime.now+3);resolveProcessRoute()
   DispatchQueue.main.asyncAfter(deadline:.now()+3.1){[weak self] in self?.resolveProcessRoute()}
  }
 }}
}

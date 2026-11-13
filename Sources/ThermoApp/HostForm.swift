import AppKit
import ThermoCore
import WidgetKit

// Default: sign in to Thermo already running on the other Mac with a Thermo account.
// Optional: install Thermo there first over SSH with a macOS administrator account.
final class HostFormController:NSObject,NSWindowDelegate {
 let window:NSWindow
 private let hostname=NSTextField(),username=NSTextField(),password=NSSecureTextField()
 private let progress=NSTextField(labelWithString:"")
 private let info=NSTextField(wrappingLabelWithString:"")
 private let install=NSButton(checkboxWithTitle:"",target:nil,action:nil)
 private let spinner=NSProgressIndicator()
 private let connect=NSButton(),cancel=NSButton()
 private var runner:HostOnboarding?
 private var login:AccountLogin?
 private let knownPins:[String:String]
 var onComplete:((PeerInvite)->Void)?
 var onClose:(()->Void)?
 private func t(_ cs:String,_ en:String)->String{L.language=="en" ? en:cs}
 init(parent:NSWindow?,peers:[PeerInvite]=[]){
  knownPins=Dictionary(peers.map{($0.hostname.lowercased(),$0.pin)},uniquingKeysWith:{a,_ in a})
  window=NSWindow(contentRect:NSRect(x:0,y:0,width:460,height:450),styleMask:[.titled,.closable],backing:.buffered,defer:false);super.init();window.title=L.text("Přidat Mac");window.delegate=self;window.isReleasedWhenClosed=false
  let root=NSView(frame:NSRect(x:0,y:0,width:460,height:450));window.contentView=root
  func text(_ s:String,_ frame:NSRect,size:CGFloat=12)->NSTextField{let v=NSTextField(wrappingLabelWithString:s);v.font = .systemFont(ofSize:size);v.frame=frame;root.addSubview(v);return v}
  _=text(t("Připojit další Mac v místní síti","Connect another Mac on your network"),NSRect(x:24,y:385,width:412,height:35),size:18)
  for (label,field,y) in [(t("Adresa (IP nebo název)","Address (IP or name)"),hostname,336.0),(t("Uživatelské jméno","Username"),username,280.0),(t("Heslo","Password"),password,224.0)]{_=text(label,NSRect(x:24,y:y+29,width:412,height:17));field.frame=NSRect(x:24,y:y,width:412,height:26);root.addSubview(field)}
  hostname.placeholderString="192.168.50.10"
  install.title=t("Thermo tam ještě není – nainstalovat přes SSH (účet správce)","Thermo is not installed there yet – install over SSH (admin account)");install.target=self;install.action=#selector(modeChanged);install.frame=NSRect(x:22,y:188,width:420,height:22);root.addSubview(install)
  info.frame=NSRect(x:24,y:107,width:412,height:76);info.font = .systemFont(ofSize:11);root.addSubview(info)
  progress.frame=NSRect(x:48,y:73,width:388,height:26);progress.font = .systemFont(ofSize:11);progress.lineBreakMode = .byTruncatingTail;root.addSubview(progress)
  spinner.frame=NSRect(x:24,y:77,width:16,height:16);spinner.style = .spinning;spinner.controlSize = .small;spinner.isDisplayedWhenStopped=false;root.addSubview(spinner)
  cancel.title=L.text("Zrušit");cancel.target=self;cancel.action=#selector(cancelAction);cancel.bezelStyle = .rounded;cancel.frame=NSRect(x:192,y:22,width:95,height:30);root.addSubview(cancel)
  connect.target=self;connect.action=#selector(connectAction);connect.bezelStyle = .rounded;connect.keyEquivalent="\r";connect.frame=NSRect(x:296,y:22,width:140,height:30);root.addSubview(connect)
  modeChanged()
  if let parent{parent.beginSheet(window)}else{window.center();window.makeKeyAndOrderFront(nil)}
 }
 private var ssh:Bool{install.state == .on}
 @objc private func modeChanged(){
  if ssh{
   if username.stringValue.isEmpty{username.stringValue=NSUserName()};password.placeholderString=t("Přihlašovací heslo k Macu · volitelné s SSH klíčem","Mac login password · optional with SSH key");connect.title=L.text("Připojit a nastavit")
   info.stringValue=t("Použij účet správce cílového Macu. Heslo se použije při nastavení a neukládá se. Thermo nainstaluje systémový sběrač, který může zobrazit procesy všech uživatelů.","Use an administrator account on the target Mac. The password is used for setup and is never saved. Thermo installs a system collector that can see processes of all users.")
  }else{
   if username.stringValue==NSUserName(){username.stringValue=""};username.placeholderString=t("účet vytvořený v Thermo na druhém Macu","account created in Thermo on the other Mac");password.placeholderString=t("heslo účtu Thermo","Thermo account password");connect.title=t("Připojit","Connect")
   info.stringValue=t("Účet vytvoříš na druhém Macu v Thermo → Účty pro připojení. Při prvním připojení se zobrazí otisk Macu; heslo se odešle až po jeho potvrzení. Heslo se neukládá, uloží se jen token.","Create the account on the other Mac in Thermo → Connection accounts. On first connect, the Mac's fingerprint is shown; the password is sent only after you confirm it. The password is not saved, only a token.")
  }
 }
 private func busy(_ on:Bool){connect.isEnabled = !on;hostname.isEnabled = !on;username.isEnabled = !on;password.isEnabled = !on;install.isEnabled = !on;if on{spinner.startAnimation(nil)}else{spinner.stopAnimation(nil)}}
 @objc private func connectAction(){guard runner==nil,login==nil else{return};if ssh{connectSSH()}else{connectAccount()}}
 private func connectAccount(){
  let host=hostname.stringValue.trimmingCharacters(in:.whitespacesAndNewlines),user=username.stringValue.trimmingCharacters(in:.whitespacesAndNewlines).lowercased(),secret=password.stringValue
  guard AccountLogin.validHost(host),AccountRules.validUsername(user),!secret.isEmpty else{progress.stringValue=AccountLoginError.input.localizedDescription;return}
  busy(true);progress.stringValue=t("Čtu otisk Macu…","Reading the Mac's fingerprint…")
  let task=AccountLogin(host:host);login=task
  task.fetchPin{[weak self] result in guard let self,login === task else{return}
   switch result{
   case .failure(let error):login=nil;busy(false);progress.stringValue=error.localizedDescription
   case .success(let pin):
    let proceed={[weak self] in guard let self,login === task else{return};progress.stringValue=t("Přihlašuji…","Signing in…")
     task.login(pin:pin,username:user,password:secret,label:Self.label()){[weak self] result in guard let self,login === task else{return};login=nil;busy(false)
      switch result{case .success(let invite):password.stringValue="";onComplete?(invite);close();case .failure(let error):progress.stringValue=error.localizedDescription}}}
    if let known=knownPins[host.lowercased()]{
     if known==pin{proceed()}else{login=nil;busy(false);progress.stringValue=AccountLoginError.pinChanged.localizedDescription}
     return
    }
    let a=NSAlert();a.messageText=t("Důvěřovat tomuto Macu?","Trust this Mac?")
    a.informativeText="\(host)\n\n\(Fingerprint.display(pin))\n\n"+t("Porovnej s otiskem v Thermo na druhém Macu → Účty pro připojení.","Compare with the fingerprint in Thermo on the other Mac → Connection accounts.")
    a.addButton(withTitle:t("Důvěřovat","Trust"));a.addButton(withTitle:L.text("Zrušit"))
    a.beginSheetModal(for:window){[weak self] response in guard let self else{return};if response == .alertFirstButtonReturn{proceed()}else{login=nil;busy(false);progress.stringValue=""}}
   }
  }
 }
 static func label()->String{let name=PrivateFiles.computerName.replacingOccurrences(of:":",with:"-").unicodeScalars.filter{!CharacterSet.controlCharacters.contains($0)}.map(String.init).joined();let short=String(name.prefix(48));return "thermo-"+(short.isEmpty ? "mac":short)}
 private func connectSSH(){
  let credentials=HostCredentials(hostname:hostname.stringValue.trimmingCharacters(in:.whitespacesAndNewlines),username:username.stringValue.trimmingCharacters(in:.whitespacesAndNewlines),password:Data(password.stringValue.utf8));password.stringValue=""
  do{try credentials.validate()}catch{progress.stringValue=L.language=="en" ? "Check the hostname and account name.":"Zkontroluj název hostitele a uživatelské jméno.";return}
  busy(true)
  let task=HostOnboarding(credentials:credentials,clientID:PrivateFiles.load().hostID);runner=task
  task.onProgress={ [weak self] value in self?.progress.stringValue=L.text(value) }
  task.confirmFingerprint={ [weak self] host,fingerprint,reply in guard let self else{reply(false);return};let a=NSAlert();a.messageText=L.language=="en" ? "Trust this Mac?":"Důvěřovat tomuto Macu?";a.informativeText="\(host)\n\(fingerprint)\n\n"+(L.language=="en" ? "Verify on the target Mac: ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub":"Ověř na cílovém Macu: ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub");a.addButton(withTitle:L.language=="en" ? "Trust":"Důvěřovat");a.addButton(withTitle:L.text("Zrušit"));a.beginSheetModal(for:window){reply($0 == .alertFirstButtonReturn)}}
  task.start{ [weak self] result in guard let self,runner === task else{return};runner=nil;busy(false);switch result{case .success(let invite):onComplete?(invite);close();case .failure(let error):progress.stringValue=error.localizedDescription}}
 }
 @objc private func cancelAction(){password.stringValue="";runner?.cancel();runner=nil;login=nil;close()}
 private func close(){if let parent=window.sheetParent{parent.endSheet(window)};window.orderOut(nil);onClose?()}
 func windowWillClose(_ notification:Notification){password.stringValue="";runner?.cancel();runner=nil;login=nil;onClose?()}
}

extension AppDelegate {
 @objc func addHost(){let parent=settingsWindow?.window.isVisible==true ? settingsWindow?.window:{showMain();return main?.window}();let form=HostFormController(parent:parent,peers:config.peers);onboardingWindow=form;form.onClose={ [weak self,weak form] in if self?.onboardingWindow === form{self?.onboardingWindow=nil}};form.onComplete={ [weak self] invite in guard let self else{return};guard invite.hostID != config.hostID else{showError(SetupError.sameHost.localizedDescription);return};do{config=try share.importPeer(invite);widgetCache.setPeers(config.peers);setupPeers();refreshHosts();selectHost(invite.hostID);onboardingWindow=nil;settingsWindow?.refresh()}catch{showError(L.language=="en" ? "Could not save the host.":"Hostitele nelze uložit.")}}}
 func updateHostControls(){settingsWindow?.refresh()}
 /// Settings → Hosts → Remove. Confirms on `window`, revokes this Mac's access there if reachable.
 func removeHost(id:String,from window:NSWindow?){
  guard let peer=config.peers.first(where:{$0.hostID==id}) else{return};let a=NSAlert();a.messageText=L.text("Odebrat")+" \(peer.name)?";a.informativeText=L.language=="en" ? "The host will be removed from this app. If reachable, Thermo will also revoke this connection’s access. The collector on the other Mac keeps running.":"Hostitel bude odebrán z této aplikace. Je-li dostupný, odvolá se i přístup tohoto připojení. Sběrač na druhém Macu zůstane spuštěný.";a.addButton(withTitle:L.text("Odebrat")).hasDestructiveAction=true;a.addButton(withTitle:L.text("Zrušit"))
  let finish={ [weak self] in guard let self else{return};do{config=try share.removePeer(peer.hostID);let old=remotePeers.removeValue(forKey:peer.hostID);old?.onSnapshot=nil;old?.onState=nil;old?.onHistory=nil;old?.stop();remoteViews.removeValue(forKey:peer.hostID);remoteSnapshots.removeValue(forKey:peer.hostID);remoteStates.removeValue(forKey:peer.hostID);remoteAt.removeValue(forKey:peer.hostID);remoteVersions.removeValue(forKey:peer.hostID);remoteOS.removeValue(forKey:peer.hostID);widgetCache.setPeers(config.peers);if selectedHost==peer.hostID{selectHost(config.hostID)};refreshHosts();settingsWindow?.refresh()}catch{showError(L.text("Hostitele nelze odebrat"))}}
  let run={ [weak self] in guard let self else{return};if let peerClient=remotePeers[peer.hostID]{peerClient.revoke{_ in finish()}}else{finish()}}
  if let window{a.beginSheetModal(for:window){if $0 == .alertFirstButtonReturn{run()}}}else if a.runModal() == .alertFirstButtonReturn{run()}
 }
 @objc func changeLanguage(_ sender:NSPopUpButton){L.set(sender.indexOfSelectedItem==1 ? "en":"cs");WidgetCache.reload();main?.window.delegate=nil;main?.window.orderOut(nil);main?.window.contentView=nil;main=nil;buildMenu();showMain()
  // Settings is rebuilt in the new language, on the same pane.
  if let open=settingsWindow{let tab=open.tab;open.onClose=nil;open.window.close();settingsWindow=nil;rateControl=nil;showSettings(tab)}}
}

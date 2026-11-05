import AppKit
import ThermoCore
import WidgetKit

final class HostFormController:NSObject,NSWindowDelegate {
 let window:NSWindow
 private let hostname=NSTextField(),username=NSTextField(),password=NSSecureTextField()
 private let progress=NSTextField(labelWithString:"")
 private let spinner=NSProgressIndicator()
 private let connect=NSButton(),cancel=NSButton()
 private var runner:HostOnboarding?
 var onComplete:((PeerInvite)->Void)?
 var onClose:(()->Void)?
 init(parent:NSWindow?){
  window=NSWindow(contentRect:NSRect(x:0,y:0,width:460,height:430),styleMask:[.titled,.closable],backing:.buffered,defer:false);super.init();window.title=L.text("Přidat Mac");window.delegate=self;window.isReleasedWhenClosed=false
  let root=NSView(frame:NSRect(x:0,y:0,width:460,height:430));window.contentView=root
  func text(_ s:String,_ frame:NSRect,size:CGFloat=12)->NSTextField{let v=NSTextField(wrappingLabelWithString:s);v.font = .systemFont(ofSize:size);v.frame=frame;root.addSubview(v);return v}
  _=text(L.language=="en" ? "Connect another Mac on your network":"Připojit další Mac v místní síti",NSRect(x:24,y:365,width:412,height:35),size:18)
  for (label,field,y) in [("Hostitel",hostname,316.0),("Uživatelské jméno",username,260.0),("Heslo účtu",password,204.0)]{_=text(L.text(label),NSRect(x:24,y:y+29,width:412,height:17));field.frame=NSRect(x:24,y:y,width:412,height:26);root.addSubview(field)}
  hostname.placeholderString="mac-mini.local";username.stringValue=NSUserName();password.placeholderString=L.language=="en" ? "Mac login password · optional with SSH key":"Přihlašovací heslo k Macu · volitelné s SSH klíčem"
  _=text(L.language=="en" ? "Use an administrator account on the target Mac. The password is used for setup and is never saved. Thermo installs a system collector that can see processes of all users.":"Použij účet správce cílového Macu. Heslo se použije při nastavení a neukládá se. Thermo nainstaluje systémový sběrač, který může zobrazit procesy všech uživatelů.",NSRect(x:24,y:107,width:412,height:79),size:11)
  progress.frame=NSRect(x:48,y:73,width:388,height:26);progress.font = .systemFont(ofSize:11);progress.lineBreakMode = .byTruncatingTail;root.addSubview(progress)
  spinner.frame=NSRect(x:24,y:77,width:16,height:16);spinner.style = .spinning;spinner.controlSize = .small;spinner.isDisplayedWhenStopped=false;root.addSubview(spinner)
  cancel.title=L.text("Zrušit");cancel.target=self;cancel.action=#selector(cancelAction);cancel.bezelStyle = .rounded;cancel.frame=NSRect(x:192,y:22,width:95,height:30);root.addSubview(cancel)
  connect.title=L.text("Připojit a nastavit");connect.target=self;connect.action=#selector(connectAction);connect.bezelStyle = .rounded;connect.keyEquivalent="\r";connect.frame=NSRect(x:296,y:22,width:140,height:30);root.addSubview(connect)
  if let parent{parent.beginSheet(window)}else{window.center();window.makeKeyAndOrderFront(nil)}
 }
 @objc private func connectAction(){
  guard runner==nil else{return};let credentials=HostCredentials(hostname:hostname.stringValue.trimmingCharacters(in:.whitespacesAndNewlines),username:username.stringValue.trimmingCharacters(in:.whitespacesAndNewlines),password:Data(password.stringValue.utf8));password.stringValue=""
  do{try credentials.validate()}catch{progress.stringValue=L.language=="en" ? "Check the hostname and account name.":"Zkontroluj název hostitele a uživatelské jméno.";return}
  connect.isEnabled=false;hostname.isEnabled=false;username.isEnabled=false;password.isEnabled=false;spinner.startAnimation(nil)
  let task=HostOnboarding(credentials:credentials,clientID:PrivateFiles.load().hostID);runner=task
  task.onProgress={ [weak self] value in self?.progress.stringValue=L.text(value) }
  task.confirmFingerprint={ [weak self] host,fingerprint,reply in guard let self else{reply(false);return};let a=NSAlert();a.messageText=L.language=="en" ? "Trust this Mac?":"Důvěřovat tomuto Macu?";a.informativeText="\(host)\n\(fingerprint)\n\n"+(L.language=="en" ? "Verify on the target Mac: ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub":"Ověř na cílovém Macu: ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub");a.addButton(withTitle:L.language=="en" ? "Trust":"Důvěřovat");a.addButton(withTitle:L.text("Zrušit"));a.beginSheetModal(for:window){reply($0 == .alertFirstButtonReturn)}}
  task.start{ [weak self] result in guard let self,runner === task else{return};runner=nil;spinner.stopAnimation(nil);connect.isEnabled=true;hostname.isEnabled=true;username.isEnabled=true;password.isEnabled=true;switch result{case .success(let invite):onComplete?(invite);close();case .failure(let error):progress.stringValue=error.localizedDescription}}
 }
 @objc private func cancelAction(){password.stringValue="";runner?.cancel();runner=nil;close()}
 private func close(){if let parent=window.sheetParent{parent.endSheet(window)};window.orderOut(nil);onClose?()}
 func windowWillClose(_ notification:Notification){password.stringValue="";runner?.cancel();runner=nil;onClose?()}
}

extension AppDelegate {
 @objc func addHost(){showMain();let form=HostFormController(parent:main?.window);onboardingWindow=form;form.onClose={ [weak self,weak form] in if self?.onboardingWindow === form{self?.onboardingWindow=nil}};form.onComplete={ [weak self] invite in guard let self else{return};do{config=try share.importPeer(invite);widgetCache.setPeers(config.peers);setupPeers();refreshHosts();selectHost(invite.hostID);onboardingWindow=nil}catch{showError(L.language=="en" ? "Could not save the host.":"Hostitele nelze uložit.")}}}
 func updateHostControls(){guard let peer=config.peers.first(where:{$0.hostID==selectedHost}) else{removeHostButton?.isHidden=true;return};removeHostButton?.isHidden=false;removeHostButton?.title=L.text("Odebrat")+" "+peer.name}
 @objc func removeHost(){
  guard let peer=config.peers.first(where:{$0.hostID==selectedHost}) else{return};let a=NSAlert();a.messageText=L.text("Odebrat")+" \(peer.name)?";a.informativeText=L.language=="en" ? "The host will be removed from this app. If reachable, Thermo will also revoke this connection’s access. The collector on the other Mac keeps running.":"Hostitel bude odebrán z této aplikace. Je-li dostupný, odvolá se i přístup tohoto připojení. Sběrač na druhém Macu zůstane spuštěný.";a.addButton(withTitle:L.text("Odebrat"));a.addButton(withTitle:L.text("Zrušit"));guard a.runModal() == .alertFirstButtonReturn else{return}
  let finish={ [weak self] in guard let self else{return};do{config=try share.removePeer(peer.hostID);let old=remotePeers.removeValue(forKey:peer.hostID);old?.onSnapshot=nil;old?.onState=nil;old?.onHistory=nil;old?.stop();remoteViews.removeValue(forKey:peer.hostID);remoteSnapshots.removeValue(forKey:peer.hostID);remoteStates.removeValue(forKey:peer.hostID);remoteAt.removeValue(forKey:peer.hostID);widgetCache.setPeers(config.peers);selectHost(config.hostID);refreshHosts()}catch{showError(L.text("Hostitele nelze odebrat"))}}
  if let peerClient=remotePeers[peer.hostID]{peerClient.revoke{_ in finish()}}else{finish()}
 }
 @objc func changeLanguage(_ sender:NSPopUpButton){L.set(sender.indexOfSelectedItem==1 ? "en":"cs");WidgetCenter.shared.reloadTimelines(ofKind:"ThermoMonitor");main?.window.delegate=nil;main?.window.orderOut(nil);main?.window.contentView=nil;main=nil;buildMenu();showMain()}
}

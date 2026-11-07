import AppKit
import ThermoCore

// Accounts other Thermos and Home Hub use to sign in to this Mac.
final class AccountsWindowController:NSObject,NSWindowDelegate {
 let window:NSWindow
 private let share:ShareHub
 private let list=NSPopUpButton(frame:.zero,pullsDown:false)
 private let remove=NSButton(),add=NSButton()
 private let username=NSTextField(),password=NSSecureTextField(),confirm=NSSecureTextField()
 private let status=NSTextField(labelWithString:""),fingerprint=NSTextField(wrappingLabelWithString:"")
 var onEnableSharing:(()->Void)?
 var onClose:(()->Void)?
 private func t(_ cs:String,_ en:String)->String{L.language=="en" ? en:cs}
 init(share:ShareHub,parent:NSWindow?){
  self.share=share
  window=NSWindow(contentRect:NSRect(x:0,y:0,width:480,height:470),styleMask:[.titled,.closable],backing:.buffered,defer:false);super.init()
  window.title=L.language=="en" ? "Connection accounts":"Účty pro připojení";window.delegate=self;window.isReleasedWhenClosed=false
  let root=NSView(frame:NSRect(x:0,y:0,width:480,height:470));window.contentView=root
  func text(_ s:String,_ frame:NSRect,size:CGFloat=12)->NSTextField{let v=NSTextField(wrappingLabelWithString:s);v.font = .systemFont(ofSize:size);v.frame=frame;root.addSubview(v);return v}
  _=text(t("Účty pro připojení k tomuto Macu","Accounts for connecting to this Mac"),NSRect(x:24,y:420,width:432,height:26),size:17)
  _=text(t("Ostatní Thermo a Home Hub se k tomuto Macu přihlásí jménem a heslem a dostanou token. Hesla se ukládají jen jako otisk (PBKDF2).","Other Thermos and Home Hub sign in to this Mac with a username and password and receive a token. Passwords are stored only as a hash (PBKDF2)."),NSRect(x:24,y:372,width:432,height:44),size:11)
  fingerprint.frame=NSRect(x:24,y:322,width:432,height:44);fingerprint.font = .monospacedSystemFont(ofSize:11,weight:.regular);fingerprint.isSelectable=true;root.addSubview(fingerprint)
  list.frame=NSRect(x:24,y:282,width:300,height:28);root.addSubview(list)
  remove.title=t("Odebrat účet","Remove account");remove.bezelStyle = .rounded;remove.target=self;remove.action=#selector(removeAction);remove.frame=NSRect(x:332,y:282,width:124,height:28);root.addSubview(remove)
  for (label,field,y) in [(t("Uživatelské jméno","Username"),username as NSTextField,206.0),(t("Heslo (nejméně 8 znaků)","Password (at least 8 characters)"),password,150.0),(t("Heslo znovu","Confirm password"),confirm,94.0)]{_=text(label,NSRect(x:24,y:y+28,width:432,height:17));field.frame=NSRect(x:24,y:y,width:432,height:26);root.addSubview(field)}
  username.placeholderString="homehub"
  status.frame=NSRect(x:24,y:58,width:432,height:28);status.font = .systemFont(ofSize:11);status.lineBreakMode = .byWordWrapping;status.maximumNumberOfLines=2;root.addSubview(status)
  add.title=t("Přidat / změnit heslo","Add / change password");add.bezelStyle = .rounded;add.keyEquivalent="\r";add.target=self;add.action=#selector(addAction);add.frame=NSRect(x:276,y:18,width:180,height:30);root.addSubview(add)
  let close=NSButton(title:t("Hotovo","Done"),target:self,action:#selector(closeAction));close.bezelStyle = .rounded;close.frame=NSRect(x:176,y:18,width:92,height:30);root.addSubview(close)
  reload()
  if let parent{parent.beginSheet(window)}else{window.center();window.makeKeyAndOrderFront(nil)}
 }
 private func reload(){
  list.removeAllItems();let names=share.accountNames()
  if names.isEmpty{list.addItem(withTitle:t("Zatím žádný účet","No accounts yet"));list.isEnabled=false;remove.isEnabled=false}else{list.addItems(withTitles:names);list.isEnabled=true;remove.isEnabled=true}
  let pin=(try? share.localPin()).map(Fingerprint.display) ?? "—"
  fingerprint.stringValue=t("Otisk tohoto Macu (ověř ho při přidávání hostitele):","This Mac's fingerprint (compare it when adding the host):")+"\n"+pin
 }
 @objc private func addAction(){
  let name=username.stringValue.trimmingCharacters(in:.whitespacesAndNewlines).lowercased(),secret=password.stringValue
  guard AccountRules.validUsername(name) else{status.stringValue=t("Jméno: malá písmena, číslice, . _ - (nejvýše 32).","Username: lowercase letters, digits, . _ - (max 32).");return}
  guard AccountRules.validPassword(secret) else{status.stringValue=t("Heslo musí mít 8–256 znaků.","The password must have 8–256 characters.");return}
  guard secret==confirm.stringValue else{status.stringValue=t("Hesla se neshodují.","Passwords do not match.");return}
  password.stringValue="";confirm.stringValue="";add.isEnabled=false;status.stringValue=t("Ukládám…","Saving…")
  let existed=share.accountNames().contains(name)
  DispatchQueue.global(qos:.userInitiated).async{[weak self] in
   guard let self else{return};let result=Result{try self.share.setAccount(username:name,password:secret)}
   DispatchQueue.main.async{[weak self] in guard let self else{return};add.isEnabled=true
    switch result{
    case .success:onEnableSharing?();username.stringValue="";reload();list.selectItem(withTitle:name)
     status.stringValue=existed ? t("Heslo změněno; dosavadní připojení tohoto účtu byla odhlášena.","Password changed; existing connections of this account were signed out."):t("Účet \(name) je připravený. Sdílení je zapnuté.","Account \(name) is ready. Sharing is on.")
    case .failure:status.stringValue=t("Účet nelze uložit (nejvýše 32 účtů).","The account could not be saved (at most 32 accounts).")}
   }
  }
 }
 @objc private func removeAction(){
  guard list.isEnabled,let name=list.titleOfSelectedItem else{return}
  let a=NSAlert();a.messageText=t("Odebrat účet \(name)?","Remove account \(name)?");a.informativeText=t("Všechna připojení přihlášená tímto účtem okamžitě skončí.","All connections signed in with this account end immediately.");a.addButton(withTitle:t("Odebrat","Remove"));a.addButton(withTitle:t("Zrušit","Cancel"))
  a.beginSheetModal(for:window){[weak self] response in guard let self,response == .alertFirstButtonReturn else{return}
   do{try share.removeAccount(name);status.stringValue=t("Účet \(name) byl odebrán.","Account \(name) was removed.")}catch{status.stringValue=t("Účet nelze odebrat.","The account could not be removed.")};reload()}
 }
 @objc private func closeAction(){finish()}
 private func finish(){password.stringValue="";confirm.stringValue="";if let parent=window.sheetParent{parent.endSheet(window)};window.orderOut(nil);onClose?()}
 func windowWillClose(_ notification:Notification){password.stringValue="";confirm.stringValue="";onClose?()}
}

extension AppDelegate {
 @objc func showAccounts(){
  showMain();let controller=AccountsWindowController(share:share,parent:main?.window);accountsWindow=controller
  controller.onEnableSharing={[weak self] in guard let self,!config.enabled else{return};config.enabled=true;share.setEnabled(true)}
  controller.onClose={[weak self,weak controller] in if self?.accountsWindow === controller{self?.accountsWindow=nil}}
 }
}

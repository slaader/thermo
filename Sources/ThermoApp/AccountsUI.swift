import AppKit
import ThermoCore

// Accounts other Thermos and Home Hub use to sign in to this Mac (0.8 layout, Design: thermo-accounts-mockup).
// Since 0.12 a pane of Settings → Users (it was its own sheet, "Accounts…").
// A table of accounts; each account expands into the devices signed in with it (one service account
// may be shared by several devices). Per-account: change password, remove. Per-device: remove (sign out),
// with the address it is connected from. Tokens without an account are grouped under "Without account".
// The form below the table appears only for "new account" or "change password for <name>".
private final class FlippedRoot:NSView{override var isFlipped:Bool{true}}
private final class AccountItem{var value:AccountOverview;init(_ v:AccountOverview){value=v}}
private final class DeviceItem{let value:AccountOverview.Device;let account:String;init(_ v:AccountOverview.Device,account:String){value=v;self.account=account}}

final class AccountsPane:NSObject,NSOutlineViewDataSource,NSOutlineViewDelegate {
 private let share:ShareHub
 var view:NSView{root}
 /// Called with the pane's new height when the add / change-password form opens or closes.
 var onHeight:((CGFloat)->Void)?
 private enum Mode:Equatable{case none,add,change(String)}
 private var mode=Mode.none
 private var items:[AccountItem]=[]
 private var expanded=Set<String>()
 private var connections=0
 private var timer:Timer?
 private let root=FlippedRoot()
 private let fingerprint=NSTextField(labelWithString:""),sharing=NSTextField(labelWithString:""),countLabel=NSTextField(labelWithString:"")
 private let outline=NSOutlineView(),scroll=NSScrollView()
 private let empty=NSTextField(wrappingLabelWithString:"")
 private let form=FlippedRoot(),formTitle=NSTextField(labelWithString:""),formNote=NSTextField(wrappingLabelWithString:"")
 private let username=NSTextField(),password=NSSecureTextField(),confirm=NSSecureTextField()
 private let usernameHint=NSTextField(labelWithString:""),passwordLabel=NSTextField(labelWithString:""),confirmLabel=NSTextField(labelWithString:"")
 private let submit=NSButton(),status=NSTextField(wrappingLabelWithString:"")
 var onEnableSharing:(()->Void)?
 private func t(_ cs:String,_ en:String)->String{L.language=="en" ? en:cs}
 static let width:CGFloat=760
 private static let listHeight:CGFloat=210,baseHeight:CGFloat=484,formHeight:CGFloat=226
 var height:CGFloat{Self.baseHeight+(mode != .none ? Self.formHeight:0)}

 init(share:ShareHub){
  self.share=share;super.init()
  root.frame=NSRect(x:0,y:0,width:Self.width,height:Self.baseHeight)
  build()
 }
 /// While the pane is shown: refresh now and every 3 s.
 func start(){refresh();timer?.invalidate();timer=Timer.scheduledTimer(withTimeInterval:3,repeats:true){[weak self] _ in self?.refresh()}}
 func stop(){timer?.invalidate();timer=nil;clearSecrets()}

 // MARK: layout
 private func text(_ s:String,_ frame:NSRect,size:CGFloat=12,weight:NSFont.Weight = .regular,color:NSColor = .labelColor,into view:NSView?=nil)->NSTextField{
  let v=NSTextField(wrappingLabelWithString:s);v.font = .systemFont(ofSize:size,weight:weight);v.textColor=color;v.frame=frame;(view ?? root).addSubview(v);return v
 }
 private func button(_ title:String,_ action:Selector,_ frame:NSRect,into view:NSView?=nil)->NSButton{
  let b=NSButton(title:title,target:self,action:action);b.bezelStyle = .rounded;b.frame=frame;Glass.style(b);(view ?? root).addSubview(b);return b
 }
 private func build(){
  let w=Self.width-48
  _=text(t("Účty pro připojení k tomuto Macu","Accounts for connecting to this Mac"),NSRect(x:24,y:18,width:w,height:24),size:17,weight:.semibold)
  _=text(t("Ostatní Thermo a Home Hub se k tomuto Macu přihlásí jménem a heslem a dostanou token. Hesla se ukládají jen jako otisk (PBKDF2).","Other Thermos and Home Hub sign in to this Mac with a username and password and receive a token. Passwords are stored only as a hash (PBKDF2)."),NSRect(x:24,y:46,width:w,height:32),size:11,color:.secondaryLabelColor)
  // Fingerprint box with a copy button.
  let box=NSBox(frame:NSRect(x:24,y:86,width:w,height:62));box.boxType = .custom;box.cornerRadius=8;box.borderColor = .separatorColor;box.borderWidth=1;box.fillColor = .controlBackgroundColor.withAlphaComponent(0.5);box.titlePosition = .noTitle;root.addSubview(box)
  _=text(t("Otisk tohoto Macu – ověř ho při přidávání hostitele","This Mac's fingerprint – compare it when adding the host"),NSRect(x:36,y:92,width:w-120,height:15),size:11,color:.secondaryLabelColor)
  fingerprint.frame=NSRect(x:36,y:108,width:w-120,height:34);fingerprint.font = .monospacedSystemFont(ofSize:11.5,weight:.regular);fingerprint.isSelectable=true;fingerprint.maximumNumberOfLines=2;fingerprint.lineBreakMode = .byWordWrapping;root.addSubview(fingerprint)
  _=button(t("Kopírovat","Copy"),#selector(copyFingerprint),NSRect(x:Self.width-24-100,y:102,width:92,height:28))
  sharing.frame=NSRect(x:24,y:158,width:w,height:16);sharing.font = .systemFont(ofSize:12);root.addSubview(sharing)
  countLabel.frame=NSRect(x:24,y:186,width:300,height:18);countLabel.font = .systemFont(ofSize:13,weight:.semibold);root.addSubview(countLabel)
  _=button(t("＋ Přidat účet","＋ Add account"),#selector(addMode),NSRect(x:Self.width-24-150,y:180,width:150,height:28))
  // Accounts table.
  let columns:[(String,String,CGFloat)]=[("name",t("Účet / zařízení","Account / device"),190),("when",t("Vytvořeno / naposledy","Created / last seen"),120),("devices",t("Zařízení","Devices"),56),("live",t("Připojeno z","Connected from"),120),("actions","",190)]
  for (id,title,width) in columns{let c=NSTableColumn(identifier:NSUserInterfaceItemIdentifier(id));c.title=title;c.width=width;c.minWidth=40;outline.addTableColumn(c)}
  outline.outlineTableColumn=outline.tableColumns[0];outline.rowHeight=30;outline.dataSource=self;outline.delegate=self;outline.usesAlternatingRowBackgroundColors=true;outline.selectionHighlightStyle = .none;outline.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle;outline.indentationPerLevel=16
  scroll.frame=NSRect(x:24,y:214,width:w,height:Self.listHeight);scroll.documentView=outline;scroll.hasVerticalScroller=true;scroll.borderType = .bezelBorder;root.addSubview(scroll)
  empty.frame=NSRect(x:40,y:290,width:w-32,height:40);empty.alignment = .center;empty.textColor = .secondaryLabelColor;empty.font = .systemFont(ofSize:12);root.addSubview(empty)
  // Form (hidden unless adding an account or changing a password).
  form.frame=NSRect(x:24,y:436,width:w,height:Self.formHeight-12);form.wantsLayer=true;form.layer?.cornerRadius=8;form.layer?.borderWidth=1;form.layer?.borderColor=NSColor.separatorColor.cgColor;form.isHidden=true;root.addSubview(form)
  formTitle.frame=NSRect(x:14,y:12,width:w-140,height:18);formTitle.font = .systemFont(ofSize:13,weight:.semibold);form.addSubview(formTitle)
  _=button(t("Zrušit","Cancel"),#selector(cancelForm),NSRect(x:w-104,y:6,width:92,height:28),into:form)
  _=text(t("Uživatelské jméno","Username"),NSRect(x:14,y:40,width:200,height:15),into:form)
  username.frame=NSRect(x:14,y:58,width:(w-42)/2,height:24);username.placeholderString="homehub";form.addSubview(username)
  usernameHint.frame=NSRect(x:14,y:85,width:(w-42)/2,height:14);usernameHint.font = .systemFont(ofSize:10);usernameHint.textColor = .secondaryLabelColor;usernameHint.stringValue=t("Malá písmena, číslice, . _ - (nejvýše 32)","Lowercase letters, digits, . _ - (max 32)");form.addSubview(usernameHint)
  passwordLabel.frame=NSRect(x:14,y:106,width:(w-42)/2,height:15);form.addSubview(passwordLabel)
  password.frame=NSRect(x:14,y:124,width:(w-42)/2,height:24);form.addSubview(password)
  confirmLabel.frame=NSRect(x:28+(w-42)/2,y:106,width:(w-42)/2,height:15);form.addSubview(confirmLabel)
  confirm.frame=NSRect(x:28+(w-42)/2,y:124,width:(w-42)/2,height:24);form.addSubview(confirm)
  formNote.frame=NSRect(x:14,y:156,width:w-190,height:42);formNote.font = .systemFont(ofSize:11);formNote.textColor = .secondaryLabelColor;form.addSubview(formNote)
  submit.target=self;submit.action=#selector(submitAction);submit.bezelStyle = .rounded;submit.keyEquivalent="\r";submit.frame=NSRect(x:w-166,y:166,width:154,height:30);Glass.style(submit);form.addSubview(submit)
  status.frame=NSRect(x:24,y:0,width:w,height:30);status.font = .systemFont(ofSize:11);status.maximumNumberOfLines=2;root.addSubview(status)
  Self.stretch(root,width:Self.width);Self.stretch(form,width:w)
  root.autoresizingMask=[.width]
  layoutForMode()
 }
 /// Settings can be made wider: full-width rows stretch, controls at the right edge stay there.
 static func stretch(_ view:NSView,width:CGFloat){
  for v in view.subviews{
   if v.frame.minX>width/2 && v.frame.maxX>=width-40{v.autoresizingMask=[.minXMargin]}
   else if v.frame.maxX>=width-40{v.autoresizingMask=[.width]}
  }
 }
 private func layoutForMode(){
  let showForm=mode != .none
  form.isHidden = !showForm
  root.setFrameSize(NSSize(width:root.frame.width,height:height));status.frame.origin.y=height-40
  onHeight?(height)
  switch mode{
  case .none:break
  case .add:
   formTitle.stringValue=t("Nový účet","New account");username.isEditable=true;username.isSelectable=true;username.stringValue="";username.textColor = .labelColor;usernameHint.isHidden=false
   passwordLabel.stringValue=t("Heslo (nejméně 8 znaků)","Password (at least 8 characters)");confirmLabel.stringValue=t("Heslo znovu","Confirm password")
   formNote.stringValue=t("Jeden účet může používat víc zařízení (service account). Každé dostane vlastní token, který jde odhlásit zvlášť.","One account can be used by several devices (service account). Each gets its own token that can be signed out separately.")
   submit.title=t("Vytvořit účet","Create account");root.window?.makeFirstResponder(username)
  case .change(let name):
   let count=items.first{$0.value.username==name}?.value.devices.count ?? 0
   formTitle.stringValue=t("Změnit heslo – \(name)","Change password – \(name)");username.stringValue=name;username.isEditable=false;username.isSelectable=false;username.textColor = .secondaryLabelColor;usernameHint.isHidden=true
   passwordLabel.stringValue=t("Nové heslo (nejméně 8 znaků)","New password (at least 8 characters)");confirmLabel.stringValue=t("Nové heslo znovu","Confirm new password")
   formNote.stringValue=t("Po změně se odhlásí všechna zařízení přihlášená účtem \(name) (teď \(count)). Na nich je potřeba se přihlásit novým heslem.","After the change all devices signed in as \(name) (now \(count)) are signed out and must sign in with the new password.")
   submit.title=t("Změnit heslo","Change password");root.window?.makeFirstResponder(password)
  }
 }

 // MARK: data
 private func refresh(){
  share.accountsOverview{[weak self] list,connections in
   guard let self else{return}
   connections_(list,connections)
  }
  if fingerprint.stringValue.isEmpty{fingerprint.stringValue=(try? share.localPin()).map(Fingerprint.display) ?? "—"}
 }
 private func connections_(_ list:[AccountOverview],_ live:Int){
  connections=live
  let old=Dictionary(uniqueKeysWithValues:items.map{($0.value.username,$0)})
  items=list.map{v in if let item=old[v.username]{item.value=v;return item};return AccountItem(v)}
  outline.reloadData()
  for item in items where expanded.contains(item.value.username){outline.expandItem(item)}
  let accounts=items.filter{!$0.value.orphan}.count
  countLabel.stringValue=t("Účty (\(accounts))","Accounts (\(accounts))")
  empty.stringValue=t("Zatím žádný účet.\nVytvoř účet pro Home Hub nebo pro Thermo na jiném počítači.","No accounts yet.\nCreate one for Home Hub or for Thermo on another computer.")
  empty.isHidden = !items.isEmpty
  let line=NSMutableAttributedString(string:items.isEmpty ? "○ " : "● ",attributes:[.foregroundColor:items.isEmpty ? NSColor.secondaryLabelColor : NSColor.systemGreen,.font:NSFont.systemFont(ofSize:12)])
  line.append(NSAttributedString(string:items.isEmpty ? t("Sdílení se zapne vytvořením prvního účtu","Sharing turns on with the first account") : t("Sdílení zapnuté · \(live) připojení teď","Sharing on · \(live) connections now"),attributes:[.foregroundColor:items.isEmpty ? NSColor.secondaryLabelColor : NSColor.labelColor,.font:NSFont.systemFont(ofSize:12)]))
  sharing.attributedStringValue=line
  if case .change(let name)=mode,!items.contains(where:{$0.value.username==name}){mode = .none;layoutForMode()}
 }
 private func relative(_ time:Double?)->String{
  guard let time else{return t("zatím nikdy","never yet")}
  let d=max(0,Date().timeIntervalSince1970-time)
  if d<60{return t("právě teď","just now")}
  if d<3600{let m=Int(d/60);return t("před \(m) min","\(m) min ago")}
  if d<86400{let h=Int(d/3600);return t("před \(h) h","\(h) h ago")}
  if d<172800{return t("včera","yesterday")}
  if d<14*86400{let n=Int(d/86400);return t("před \(n) dny","\(n) days ago")}
  let w=Int(d/(7*86400));return t("před \(w) týdny","\(w) weeks ago")
 }

 // MARK: outline
 func outlineView(_ o:NSOutlineView,numberOfChildrenOfItem item:Any?)->Int{
  if item==nil{return items.count};if let a=item as? AccountItem{return a.value.devices.count};return 0
 }
 func outlineView(_ o:NSOutlineView,child index:Int,ofItem item:Any?)->Any{
  if let a=item as? AccountItem{return DeviceItem(a.value.devices[index],account:a.value.username)};return items[index]
 }
 func outlineView(_ o:NSOutlineView,isItemExpandable item:Any)->Bool{(item as? AccountItem).map{!$0.value.devices.isEmpty} ?? false}
 func outlineViewItemDidExpand(_ n:Notification){if let a=n.userInfo?["NSObject"] as? AccountItem{expanded.insert(a.value.username)}}
 func outlineViewItemDidCollapse(_ n:Notification){if let a=n.userInfo?["NSObject"] as? AccountItem{expanded.remove(a.value.username)}}
 func outlineView(_ o:NSOutlineView,viewFor column:NSTableColumn?,item:Any)->NSView?{
  guard let id=column?.identifier.rawValue else{return nil}
  func cell(_ s:String,_ color:NSColor = .labelColor,bold:Bool=false)->NSView{
   let f=NSTextField(labelWithString:s);f.font = .systemFont(ofSize:12,weight:bold ? .semibold:.regular);f.textColor=color;f.lineBreakMode = .byTruncatingTail
   let v=NSView();f.translatesAutoresizingMaskIntoConstraints=false;v.addSubview(f)
   NSLayoutConstraint.activate([f.leadingAnchor.constraint(equalTo:v.leadingAnchor,constant:2),f.trailingAnchor.constraint(lessThanOrEqualTo:v.trailingAnchor),f.centerYAnchor.constraint(equalTo:v.centerYAnchor)]);return v
  }
  func buttons(_ list:[(String,Selector,String,Bool)])->NSView{
   let stack=NSStackView();stack.orientation = .horizontal;stack.spacing=4;stack.alignment = .centerY
   for (title,action,tag,red) in list{let b=NSButton(title:title,target:self,action:action);b.bezelStyle = .inline;b.controlSize = .small;b.identifier=NSUserInterfaceItemIdentifier(tag);if red{b.contentTintColor = .systemRed};Glass.style(b);stack.addArrangedSubview(b)}
   let v=NSView();stack.translatesAutoresizingMaskIntoConstraints=false;v.addSubview(stack)
   NSLayoutConstraint.activate([stack.trailingAnchor.constraint(equalTo:v.trailingAnchor,constant:-4),stack.centerYAnchor.constraint(equalTo:v.centerYAnchor)]);return v
  }
  if let a=item as? AccountItem,a.value.orphan{
   // Tokens that belong to no account: a 0.7 pairing file or a removed account. Only removable.
   switch id{
   case "name":return cell(t("Bez účtu","Without account"),.systemOrange,bold:true)
   case "devices":return cell("\(a.value.devices.count)",.secondaryLabelColor)
   case "live":let n=a.value.devices.filter(\.connected).count;return cell(n>0 ? "● \(n)" : "—",n>0 ? .systemGreen : .secondaryLabelColor)
   default:return cell("")
   }
  }
  if let a=item as? AccountItem{
   let live=a.value.devices.contains(where:\.connected)
   switch id{
   case "name":return cell(a.value.username,bold:true)
   case "when":return cell(DateFormatter.localizedString(from:Date(timeIntervalSince1970:a.value.created),dateStyle:.short,timeStyle:.none),.secondaryLabelColor)
   case "devices":return cell("\(a.value.devices.count)",.secondaryLabelColor)
   case "live":return cell(live ? t("● ano","● yes") : "—",live ? .systemGreen : .secondaryLabelColor)
   default:return buttons([(t("Změnit heslo","Change password"),#selector(changeMode(_:)),a.value.username,false),(t("Odebrat","Remove"),#selector(removeAccount(_:)),a.value.username,true)])
   }
  }
  guard let d=item as? DeviceItem else{return nil}
  switch id{
  case "name":
   guard let note=d.value.note else{return cell(d.value.label)}
   let why=note=="pairing" ? t("párovací soubor","pairing file") : t("smazaný účet \(note.dropFirst(8))","removed account \(note.dropFirst(8))")
   return cell(d.value.label+" · "+why,.secondaryLabelColor)
  case "when":return cell(d.value.connected ? t("teď","now") : relative(d.value.lastSeen),.secondaryLabelColor)
  case "devices":return cell("")
  case "live":return cell(d.value.connected ? "● "+d.value.addresses.joined(separator:", ") : "—",d.value.connected ? .systemGreen : .secondaryLabelColor)
  default:return buttons([(t("Odebrat","Remove"),#selector(signOut(_:)),d.account+"\n"+d.value.tokenHash,true)])
  }
 }

 // MARK: actions
 @objc private func copyFingerprint(){NSPasteboard.general.clearContents();NSPasteboard.general.setString(fingerprint.stringValue.replacingOccurrences(of:"\n",with:" "),forType:.string);status.textColor = .secondaryLabelColor;status.stringValue=t("Otisk zkopírován.","Fingerprint copied.")}
 @objc private func addMode(){mode = .add;clearSecrets();status.stringValue="";layoutForMode()}
 @objc private func changeMode(_ sender:NSButton){guard let name=sender.identifier?.rawValue else{return};mode = .change(name);clearSecrets();status.stringValue="";layoutForMode()}
 @objc private func cancelForm(){mode = .none;clearSecrets();layoutForMode()}
 private func clearSecrets(){password.stringValue="";confirm.stringValue=""}
 private func fail(_ s:String){status.textColor = .systemRed;status.stringValue=s}
 @objc private func submitAction(){
  guard mode != .none else{return}
  let name=username.stringValue.trimmingCharacters(in:.whitespacesAndNewlines).lowercased(),secret=password.stringValue
  guard AccountRules.validUsername(name) else{fail(t("Jméno: malá písmena, číslice, . _ - (nejvýše 32).","Username: lowercase letters, digits, . _ - (max 32)."));return}
  guard AccountRules.validPassword(secret) else{fail(t("Heslo musí mít 8–256 znaků.","The password must have 8–256 characters."));return}
  guard secret==confirm.stringValue else{fail(t("Hesla se neshodují.","Passwords do not match."));return}
  let existed=items.contains{$0.value.username==name}
  if mode == .add && existed{fail(t("Účet \(name) už existuje. Heslo změníš tlačítkem Změnit heslo v jeho řádku.","Account \(name) already exists. Use Change password in its row."));return}
  clearSecrets();submit.isEnabled=false;status.textColor = .secondaryLabelColor;status.stringValue=t("Ukládám…","Saving…")
  DispatchQueue.global(qos:.userInitiated).async{[weak self] in
   guard let self else{return};let result=Result{try self.share.setAccount(username:name,password:secret)}
   DispatchQueue.main.async{[weak self] in guard let self else{return};submit.isEnabled=true
    switch result{
    case .success:
     onEnableSharing?();mode = .none;layoutForMode();expanded.insert(name);refresh()
     status.textColor = .secondaryLabelColor
     status.stringValue=existed ? t("Heslo změněno; zařízení tohoto účtu byla odhlášena.","Password changed; this account's devices were signed out.") : t("Účet \(name) je připravený. Sdílení je zapnuté.","Account \(name) is ready. Sharing is on.")
    case .failure:fail(t("Účet nelze uložit (nejvýše 32 účtů).","The account could not be saved (at most 32 accounts)."))}
   }
  }
 }
 @objc private func removeAccount(_ sender:NSButton){
  guard let name=sender.identifier?.rawValue else{return}
  let count=items.first{$0.value.username==name}?.value.devices.count ?? 0
  let a=NSAlert();a.messageText=t("Odebrat účet \(name)?","Remove account \(name)?")
  a.informativeText=t("Přístup ztratí všechna zařízení přihlášená tímto účtem (\(count)). Připojení okamžitě skončí.","All devices signed in with this account (\(count)) lose access. Their connections end immediately.")
  a.addButton(withTitle:t("Odebrat","Remove")).hasDestructiveAction=true;a.addButton(withTitle:t("Zrušit","Cancel"))
  guard let window=root.window else{return}
  a.beginSheetModal(for:window){[weak self] response in guard let self,response == .alertFirstButtonReturn else{return}
   do{try share.removeAccount(name);status.textColor = .secondaryLabelColor;status.stringValue=t("Účet \(name) byl odebrán.","Account \(name) was removed.")}catch{fail(t("Účet nelze odebrat.","The account could not be removed."))}
   if mode == .change(name){mode = .none;layoutForMode()};refresh()}
 }
 @objc private func signOut(_ sender:NSButton){
  guard let parts=sender.identifier?.rawValue.split(separator:"\n",maxSplits:1),parts.count==2 else{return}
  let account=String(parts[0]),hash=String(parts[1])
  let label=items.first{$0.value.username==account}?.value.devices.first{$0.tokenHash==hash}?.label ?? "?"
  let a=NSAlert();a.messageText=t("Odebrat zařízení \(label)?","Remove device \(label)?")
  a.informativeText=account.isEmpty ? t("Zařízení ztratí přístup. Znovu se připojí jen přes účet.","The device loses access. It can only reconnect with an account.") : t("Zařízení ztratí přístup a musí se znovu přihlásit heslem účtu \(account). Ostatní zařízení zůstanou přihlášená.","The device loses access and must sign in again with the \(account) password. Other devices stay signed in.")
  a.addButton(withTitle:t("Odebrat","Remove")).hasDestructiveAction=true;a.addButton(withTitle:t("Zrušit","Cancel"))
  guard let window=root.window else{return}
  a.beginSheetModal(for:window){[weak self] response in guard let self,response == .alertFirstButtonReturn else{return}
   share.revokeToken(hash){[weak self] ok in guard let self else{return};if ok{status.textColor = .secondaryLabelColor;status.stringValue=t("Zařízení \(label) bylo odebráno.","Device \(label) was removed.")}else{fail(t("Zařízení nelze odebrat.","The device could not be removed."))};refresh()}
  }
 }
}

extension AppDelegate {
 /// Kept for the CLI / menu path: accounts now live in Settings → Users.
 @objc func showAccounts(){showSettings(.users)}
}

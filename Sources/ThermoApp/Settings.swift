import AppKit
import ThermoCore

// Settings (since 0.12): everything that used to sit in the dashboard's top bar except the average
// window, plus the Access panes. Toolbar tabs, one pane each:
//   General         sampling of this Mac (4 / 2 / 1 Hz), language
//   Hosts           Macs this one watches: add, remove
//   Users           accounts other Macs and Home Hub sign in with (AccountsPane)
//   Linked devices  every token that can sign in here: account, last seen, live address, remove
private final class FlippedPane:NSView{override var isFlipped:Bool{true}}

enum SettingsTab:String,CaseIterable {
 case general,hosts,users,devices
 var title:String{
  switch self{
  case .general:return L.language=="en" ? "General":"Obecné"
  case .hosts:return L.language=="en" ? "Hosts":"Hostitelé"
  case .users:return L.language=="en" ? "Users":"Uživatelé"
  case .devices:return L.language=="en" ? "Linked devices":"Propojená zařízení"
  }
 }
 var symbol:String{switch self{case .general:return "gearshape";case .hosts:return "desktopcomputer";case .users:return "person.2";case .devices:return "link"}}
}

final class SettingsWindowController:NSObject,NSWindowDelegate,NSToolbarDelegate,NSTableViewDataSource,NSTableViewDelegate {
 let window:NSWindow
 private unowned let app:AppDelegate
 private let width=AccountsPane.width
 private(set) var tab=SettingsTab.general
 private var timer:Timer?
 var onClose:(()->Void)?
 private func t(_ cs:String,_ en:String)->String{L.language=="en" ? en:cs}

 // General
 private let general=FlippedPane()
 let rate=NSSegmentedControl(labels:SampleRate.allowed.map{"\($0) Hz"},trackingMode:.selectOne,target:nil,action:nil)
 private let language=NSPopUpButton()
 // Hosts
 private let hosts=FlippedPane(),hostTable=NSTableView(),hostEmpty=NSTextField(wrappingLabelWithString:"")
 // Users
 private let accounts:AccountsPane
 // Linked devices
 private let devices=FlippedPane(),deviceTable=NSTableView(),deviceEmpty=NSTextField(wrappingLabelWithString:""),deviceStatus=NSTextField(wrappingLabelWithString:"")
 private var deviceRows:[LinkedDevice]=[]

 init(app:AppDelegate){
  self.app=app;accounts=AccountsPane(share:app.share)
  window=NSWindow(contentRect:NSRect(x:0,y:0,width:AccountsPane.width,height:300),styleMask:[.titled,.closable],backing:.buffered,defer:false)
  super.init()
  window.delegate=self;window.isReleasedWhenClosed=false;window.toolbarStyle = .preference
  let toolbar=NSToolbar(identifier:"ThermoSettings");toolbar.delegate=self;toolbar.displayMode = .iconAndLabel;window.toolbar=toolbar
  buildGeneral();buildHosts();buildDevices()
  accounts.onEnableSharing={[weak app] in guard let app,!app.config.enabled else{return};app.config.enabled=true;app.share.setEnabled(true)}
  accounts.onHeight={[weak self] _ in guard let self,self.tab == .users else{return};self.fit(animate:true)}
 }

 func show(_ tab:SettingsTab){
  select(tab)
  if !window.isVisible{window.center()}
  NSApp.activate(ignoringOtherApps:true);window.makeKeyAndOrderFront(nil)
 }
 func select(_ next:SettingsTab){
  if tab == .users && next != .users{accounts.stop()}
  tab=next;window.toolbar?.selectedItemIdentifier=NSToolbarItem.Identifier(next.rawValue);window.title=next.title
  let pane:NSView
  switch next{case .general:pane=general;case .hosts:pane=hosts;case .users:pane=accounts.view;case .devices:pane=devices}
  let container=FlippedPane(frame:NSRect(x:0,y:0,width:width,height:pane.frame.height));container.addSubview(pane);pane.setFrameOrigin(.zero)
  window.contentView=container;fit(animate:window.isVisible)
  if next == .users{accounts.start()}
  refresh()
  timer?.invalidate()
  timer=next == .hosts || next == .devices ? Timer.scheduledTimer(withTimeInterval:2,repeats:true){[weak self] _ in self?.refresh()}:nil
 }
 /// Window height follows the visible pane (the Users pane grows while its form is open).
 private func fit(animate:Bool){
  guard let pane=window.contentView?.subviews.first else{return}
  let content=NSSize(width:width,height:pane.frame.height)
  window.contentView?.setFrameSize(content)
  var frame=window.frameRect(forContentRect:NSRect(origin:.zero,size:content));frame.origin=NSPoint(x:window.frame.minX,y:window.frame.maxY-frame.height)
  window.setFrame(frame,display:true,animate:animate)
 }
 func refresh(){
  switch tab{
  case .general:rate.selectedSegment=SampleRate.allowed.firstIndex(of:app.sampleHz) ?? 0;language.selectItem(at:L.language=="en" ? 1:0)
  case .hosts:hostTable.reloadData();hostEmpty.isHidden = !app.config.peers.isEmpty
  case .users:break
  case .devices:app.share.linkedDevices{[weak self] list in guard let self else{return};deviceRows=list;deviceTable.reloadData();deviceEmpty.isHidden = !list.isEmpty}
  }
 }

 // MARK: panes
 private func text(_ s:String,_ frame:NSRect,_ view:NSView,size:CGFloat=12,weight:NSFont.Weight = .regular,color:NSColor = .labelColor)->NSTextField{
  let v=NSTextField(wrappingLabelWithString:s);v.font = .systemFont(ofSize:size,weight:weight);v.textColor=color;v.frame=frame;view.addSubview(v);return v
 }
 private func heading(_ title:String,_ note:String,_ view:NSView){
  _=text(title,NSRect(x:24,y:18,width:width-48,height:24),view,size:17,weight:.semibold)
  _=text(note,NSRect(x:24,y:46,width:width-48,height:32),view,size:12,color:.secondaryLabelColor)
 }
 private func buildGeneral(){
  general.frame=NSRect(x:0,y:0,width:width,height:252)
  _=text(t("Měření tohoto Macu","Sampling on this Mac"),NSRect(x:24,y:22,width:width-48,height:18),general,size:13,weight:.semibold)
  rate.target=app;rate.action=#selector(AppDelegate.changeRate(_:));rate.frame=NSRect(x:24,y:46,width:180,height:28);general.addSubview(rate)
  _=text(t("Jak často tento Mac měří CPU, GPU, teploty a paměť. Nižší = Thermo bere méně CPU. Rozpad procesů zůstává 4 Hz. Ostatní Macy mají vlastní nastavení; měření vybraného hostitele je vidět v řádku pod horní lištou.","How often this Mac measures CPU, GPU, temperatures and memory. Lower = less CPU for Thermo. The process breakdown stays at 4 Hz. Other Macs have their own setting; the selected host's rate is shown in the line under the top bar."),NSRect(x:24,y:80,width:width-48,height:48),general,size:11,color:.secondaryLabelColor)
  _=text(t("Jazyk","Language"),NSRect(x:24,y:146,width:width-48,height:18),general,size:13,weight:.semibold)
  language.addItems(withTitles:["Čeština","English"]);language.target=app;language.action=#selector(AppDelegate.changeLanguage(_:));language.frame=NSRect(x:22,y:170,width:160,height:28);general.addSubview(language)
  _=text(t("Platí pro okna, menu i widgety.","Applies to windows, the menu and the widgets."),NSRect(x:24,y:204,width:width-48,height:18),general,size:11,color:.secondaryLabelColor)
 }
 private func table(_ table:NSTableView,_ columns:[(String,String,CGFloat)],in view:NSView,y:CGFloat,height:CGFloat){
  for (id,title,w) in columns{let c=NSTableColumn(identifier:NSUserInterfaceItemIdentifier(id));c.title=title;c.width=w;c.minWidth=40;table.addTableColumn(c)}
  table.rowHeight=30;table.dataSource=self;table.delegate=self;table.usesAlternatingRowBackgroundColors=true;table.selectionHighlightStyle = .none;table.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
  let scroll=NSScrollView(frame:NSRect(x:24,y:y,width:width-48,height:height));scroll.documentView=table;scroll.hasVerticalScroller=true;scroll.borderType = .bezelBorder;view.addSubview(scroll)
 }
 private func buildHosts(){
  hosts.frame=NSRect(x:0,y:0,width:width,height:380)
  heading(t("Macy, které tento Mac sleduje","Macs this Mac watches"),t("Přidaný hostitel se objeví ve výběru vlevo nahoře v hlavním okně. Odebráním se u něj, je-li dostupný, odvolá i přístup tohoto Macu.","An added host appears in the picker at the top left of the main window. Removing it also revokes this Mac's access there, if it is reachable."),hosts)
  let add=NSButton(title:t("＋ Přidat hostitele…","＋ Add host…"),target:app,action:#selector(AppDelegate.addHost));add.bezelStyle = .rounded;add.frame=NSRect(x:width-24-170,y:84,width:170,height:28);Glass.style(add);hosts.addSubview(add)
  table(hostTable,[("name",t("Hostitel","Host"),150),("address",t("Adresa","Address"),190),("state",t("Stav","Status"),170),("actions","",100)],in:hosts,y:120,height:236)
  hostEmpty.stringValue=t("Zatím žádný hostitel. Přidej jiný Mac s Thermo tlačítkem Přidat hostitele.","No hosts yet. Add another Mac running Thermo with Add host.")
  hostEmpty.frame=NSRect(x:40,y:210,width:width-80,height:40);hostEmpty.alignment = .center;hostEmpty.textColor = .secondaryLabelColor;hostEmpty.font = .systemFont(ofSize:12);hosts.addSubview(hostEmpty)
 }
 private func buildDevices(){
  devices.frame=NSRect(x:0,y:0,width:width,height:420)
  heading(t("Zařízení propojená s tímto Macem","Devices linked to this Mac"),t("Každý Mac nebo Home Hub, který se sem může připojit, s účtem, kterým se přihlásil. Odebráním zařízení ztratí přístup; účet a ostatní zařízení zůstanou.","Every Mac or Home Hub that can connect here, with the account it signed in with. Removing a device revokes its access; the account and other devices stay."),devices)
  table(deviceTable,[("device",t("Zařízení","Device"),150),("account",t("Účet","Account"),110),("seen",t("Naposledy","Last seen"),100),("live",t("Připojeno z","Connected from"),130),("actions","",90)],in:devices,y:88,height:282)
  deviceEmpty.stringValue=t("Žádné propojené zařízení.","No linked devices.")
  deviceEmpty.frame=NSRect(x:40,y:200,width:width-80,height:40);deviceEmpty.alignment = .center;deviceEmpty.textColor = .secondaryLabelColor;deviceEmpty.font = .systemFont(ofSize:12);devices.addSubview(deviceEmpty)
  deviceStatus.frame=NSRect(x:24,y:380,width:width-48,height:30);deviceStatus.font = .systemFont(ofSize:11);deviceStatus.textColor = .secondaryLabelColor;devices.addSubview(deviceStatus)
 }

 // MARK: tables
 func numberOfRows(in table:NSTableView)->Int{table === hostTable ? app.config.peers.count:deviceRows.count}
 private func cell(_ s:String,_ color:NSColor = .labelColor,bold:Bool=false)->NSView{
  let f=NSTextField(labelWithString:s);f.font = .systemFont(ofSize:12,weight:bold ? .semibold:.regular);f.textColor=color;f.lineBreakMode = .byTruncatingTail
  let v=NSView();f.translatesAutoresizingMaskIntoConstraints=false;v.addSubview(f)
  NSLayoutConstraint.activate([f.leadingAnchor.constraint(equalTo:v.leadingAnchor,constant:2),f.trailingAnchor.constraint(lessThanOrEqualTo:v.trailingAnchor),f.centerYAnchor.constraint(equalTo:v.centerYAnchor)]);return v
 }
 private func removeButton(_ title:String,_ action:Selector,_ tag:String)->NSView{
  let b=NSButton(title:title,target:self,action:action);b.bezelStyle = .inline;b.controlSize = .small;b.contentTintColor = .systemRed;b.identifier=NSUserInterfaceItemIdentifier(tag);Glass.style(b)
  let v=NSView();b.translatesAutoresizingMaskIntoConstraints=false;v.addSubview(b)
  NSLayoutConstraint.activate([b.trailingAnchor.constraint(equalTo:v.trailingAnchor,constant:-4),b.centerYAnchor.constraint(equalTo:v.centerYAnchor)]);return v
 }
 func tableView(_ table:NSTableView,viewFor column:NSTableColumn?,row:Int)->NSView?{
  guard let id=column?.identifier.rawValue else{return nil}
  if table === hostTable{
   guard app.config.peers.indices.contains(row) else{return nil}
   let peer=app.config.peers[row]
   switch id{
   case "name":return cell(peer.name,bold:true)
   case "address":return cell(peer.port==49286 ? peer.hostname:"\(peer.hostname):\(peer.port)",.secondaryLabelColor)
   case "state":
    let live=app.remoteAt[peer.hostID].map{ContinuousTime.now-$0<5} ?? false
    return live ? cell(t("● připojeno","● connected"),.systemGreen) : cell(L.text(app.remoteStates[peer.hostID] ?? "Připojování…"),.secondaryLabelColor)
   default:return removeButton(t("Odebrat","Remove"),#selector(removeHost(_:)),peer.hostID)
   }
  }
  guard deviceRows.indices.contains(row) else{return nil}
  let d=deviceRows[row]
  switch id{
  case "device":return cell(d.label,bold:true)
  case "account":return d.account.map{cell($0)} ?? cell(d.pairingFile ? t("párovací soubor","pairing file"):t("smazaný účet","deleted account"),.systemOrange)
  case "seen":return cell(d.addresses.isEmpty ? relative(d.lastSeen):t("teď","now"),.secondaryLabelColor)
  case "live":return d.addresses.isEmpty ? cell("—",.secondaryLabelColor):cell("● "+d.addresses.joined(separator:", "),.systemGreen)
  default:return removeButton(t("Odebrat","Remove"),#selector(removeDevice(_:)),d.tokenHash)
  }
 }
 private func relative(_ time:Double?)->String{
  guard let time else{return t("zatím nikdy","never yet")}
  let d=max(0,Date().timeIntervalSince1970-time)
  if d<60{return t("právě teď","just now")}
  if d<3600{return t("před \(Int(d/60)) min","\(Int(d/60)) min ago")}
  if d<86400{return t("před \(Int(d/3600)) h","\(Int(d/3600)) h ago")}
  return DateFormatter.localizedString(from:Date(timeIntervalSince1970:time),dateStyle:.short,timeStyle:.none)
 }

 // MARK: actions
 @objc private func removeHost(_ sender:NSButton){guard let id=sender.identifier?.rawValue else{return};app.removeHost(id:id,from:window)}
 @objc private func removeDevice(_ sender:NSButton){
  guard let hash=sender.identifier?.rawValue,let d=deviceRows.first(where:{$0.tokenHash==hash}) else{return}
  let a=NSAlert();a.messageText=t("Odebrat zařízení \(d.label)?","Remove device \(d.label)?")
  a.informativeText=d.account.map{t("Zařízení ztratí přístup; připojí se znovu jen heslem účtu \($0). Účet a ostatní zařízení zůstanou.","The device loses access; it can only reconnect with the \($0) password. The account and other devices stay.")} ?? t("Zařízení ztratí přístup. Znovu se připojí jen s novým účtem.","The device loses access. It can only reconnect with a new account.")
  a.addButton(withTitle:t("Odebrat","Remove")).hasDestructiveAction=true;a.addButton(withTitle:t("Zrušit","Cancel"))
  a.beginSheetModal(for:window){[weak self] response in guard let self,response == .alertFirstButtonReturn else{return}
   app.share.revokeToken(hash){[weak self] ok in guard let self else{return}
    deviceStatus.textColor=ok ? .secondaryLabelColor:.systemRed
    deviceStatus.stringValue=ok ? t("Zařízení \(d.label) bylo odebráno.","Device \(d.label) was removed."):t("Zařízení nelze odebrat.","The device could not be removed.");refresh()}
  }
 }

 // MARK: toolbar
 func toolbarAllowedItemIdentifiers(_ toolbar:NSToolbar)->[NSToolbarItem.Identifier]{SettingsTab.allCases.map{NSToolbarItem.Identifier($0.rawValue)}}
 func toolbarDefaultItemIdentifiers(_ toolbar:NSToolbar)->[NSToolbarItem.Identifier]{toolbarAllowedItemIdentifiers(toolbar)}
 func toolbarSelectableItemIdentifiers(_ toolbar:NSToolbar)->[NSToolbarItem.Identifier]{toolbarAllowedItemIdentifiers(toolbar)}
 func toolbar(_ toolbar:NSToolbar,itemForItemIdentifier id:NSToolbarItem.Identifier,willBeInsertedIntoToolbar flag:Bool)->NSToolbarItem?{
  guard let tab=SettingsTab(rawValue:id.rawValue) else{return nil}
  let item=NSToolbarItem(itemIdentifier:id);item.label=tab.title;item.image=NSImage(systemSymbolName:tab.symbol,accessibilityDescription:tab.title);item.target=self;item.action=#selector(toolbarSelect(_:));return item
 }
 @objc private func toolbarSelect(_ sender:NSToolbarItem){if let tab=SettingsTab(rawValue:sender.itemIdentifier.rawValue){select(tab)}}
 func windowWillClose(_ notification:Notification){timer?.invalidate();timer=nil;accounts.stop();onClose?()}
}

extension AppDelegate {
 @objc func openSettings(){showSettings(nil)}
 /// Opens Settings, on `tab` or on the last pane shown.
 func showSettings(_ tab:SettingsTab?){
  if settingsWindow==nil{let s=SettingsWindowController(app:self);s.onClose={[weak self,weak s] in DispatchQueue.main.async{if self?.settingsWindow === s{self?.settingsWindow=nil;self?.rateControl=nil}}};settingsWindow=s;rateControl=s.rate}
  settingsWindow?.show(tab ?? settingsWindow?.tab ?? .general)
 }
}

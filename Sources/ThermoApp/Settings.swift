import AppKit
import ThermoCore

// Settings (since 0.12): everything that used to sit in the dashboard's top bar except the average
// window, plus access to this Mac. Toolbar tabs, one pane each (0.12.1: three instead of four):
//   General          sampling of this Mac (4 / 2 / 1 Hz), language
//   Hosts            Macs this one watches: add, remove
//   Users & devices  accounts other Macs and Home Hub sign in with, each expanding into its devices
//                    (live address, remove); tokens without an account in their own group (AccountsPane)
// The window can be made wider (tables and buttons follow); its height follows the pane.
private final class FlippedPane:NSView{override var isFlipped:Bool{true}}

enum SettingsTab:String,CaseIterable {
 case general,hosts,users
 var title:String{
  switch self{
  case .general:return L.language=="en" ? "General":"Obecné"
  case .hosts:return L.language=="en" ? "Hosts":"Hostitelé"
  case .users:return L.language=="en" ? "Users & devices":"Uživatelé a zařízení"
  }
 }
 var symbol:String{switch self{case .general:return "gearshape";case .hosts:return "desktopcomputer";case .users:return "person.2"}}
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
 private let traceAlways=NSButton(checkboxWithTitle:"",target:nil,action:nil)
 private let autoUpdate=NSButton(checkboxWithTitle:"",target:nil,action:nil),remoteUpdates=NSButton(checkboxWithTitle:"",target:nil,action:nil),remoteQuit=NSButton(checkboxWithTitle:"",target:nil,action:nil)
 // Hosts
 private let hosts=FlippedPane(),hostTable=NSTableView(),hostEmpty=NSTextField(wrappingLabelWithString:"")
 // Users
 private let accounts:AccountsPane

 init(app:AppDelegate){
  self.app=app;accounts=AccountsPane(share:app.share)
  window=NSWindow(contentRect:NSRect(x:0,y:0,width:AccountsPane.width,height:300),styleMask:[.titled,.closable,.resizable],backing:.buffered,defer:false)
  super.init()
  window.delegate=self;window.isReleasedWhenClosed=false;window.toolbarStyle = .preference
  let toolbar=NSToolbar(identifier:"ThermoSettings");toolbar.delegate=self;toolbar.displayMode = .iconAndLabel;window.toolbar=toolbar
  buildGeneral();buildHosts()
  AccountsPane.stretch(general,width:width);AccountsPane.stretch(hosts,width:width)
  general.autoresizingMask=[.width];hosts.autoresizingMask=[.width]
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
  switch next{case .general:pane=general;case .hosts:pane=hosts;case .users:pane=accounts.view}
  let current=max(width,window.contentView?.frame.width ?? width)
  let container=FlippedPane(frame:NSRect(x:0,y:0,width:current,height:pane.frame.height));container.autoresizingMask=[.width,.height]
  container.addSubview(pane);pane.frame=NSRect(x:0,y:0,width:current,height:pane.frame.height)
  window.contentView=container;fit(animate:window.isVisible)
  if next == .users{accounts.start()}
  refresh()
  timer?.invalidate()
  timer=next == .hosts ? Timer.scheduledTimer(withTimeInterval:2,repeats:true){[weak self] _ in self?.refresh()}:nil
 }
 /// Window height follows the visible pane (the Users pane grows while its form is open).
 private func fit(animate:Bool){
  guard let pane=window.contentView?.subviews.first else{return}
  let content=NSSize(width:max(width,window.contentView?.frame.width ?? width),height:pane.frame.height)
  // Only the width is resizable: the panes lay out top-down at a fixed height.
  window.contentMinSize=NSSize(width:width,height:content.height);window.contentMaxSize=NSSize(width:4000,height:content.height)
  var frame=window.frameRect(forContentRect:NSRect(origin:.zero,size:content));frame.origin=NSPoint(x:window.frame.minX,y:window.frame.maxY-frame.height)
  window.setFrame(frame,display:true,animate:animate)
 }
 func refresh(){
  switch tab{
  case .general:rate.selectedSegment=SampleRate.allowed.firstIndex(of:app.sampleHz) ?? 0;language.selectItem(at:L.language=="en" ? 1:0);traceAlways.state=app.traceAlways ? .on:.off;autoUpdate.state=UpdateMonitor.autoInstall ? .on:.off;remoteUpdates.state=UpdateMonitor.remoteAllowed ? .on:.off;remoteQuit.state=UserDefaults.standard.bool(forKey:RemoteProcessControl.defaultsKey) ? .on:.off
  case .hosts:hostTable.reloadData();hostEmpty.isHidden = !app.config.peers.isEmpty
  case .users:break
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
  general.frame=NSRect(x:0,y:0,width:width,height:606)
  _=text(t("Měření tohoto Macu","Sampling on this Mac"),NSRect(x:24,y:22,width:width-48,height:18),general,size:13,weight:.semibold)
  rate.target=app;rate.action=#selector(AppDelegate.changeRate(_:));rate.frame=NSRect(x:24,y:46,width:180,height:28);general.addSubview(rate)
  _=text(t("Jak často tento Mac měří CPU, GPU, teploty a paměť. Nižší = Thermo bere méně CPU. Rozpad procesů má vždy 4 Hz. Ostatní Macy mají vlastní nastavení; měření vybraného hostitele je vidět v řádku pod horní lištou.","How often this Mac measures CPU, GPU, temperatures and memory. Lower = less CPU for Thermo. The process breakdown always runs at 4 Hz. Other Macs have their own setting; the selected host's rate is shown in the line under the top bar."),NSRect(x:24,y:80,width:width-48,height:48),general,size:11,color:.secondaryLabelColor)
  _=text(t("Jazyk","Language"),NSRect(x:24,y:146,width:width-48,height:18),general,size:13,weight:.semibold)
  language.addItems(withTitles:["Čeština","English"]);language.target=app;language.action=#selector(AppDelegate.changeLanguage(_:));language.frame=NSRect(x:22,y:170,width:160,height:28);general.addSubview(language)
  _=text(t("Platí pro okna, menu i widgety.","Applies to windows, the menu and the widgets."),NSRect(x:24,y:204,width:width-48,height:18),general,size:11,color:.secondaryLabelColor)
  _=text(t("Rozpad po jádrech","Per-core breakdown"),NSRect(x:24,y:240,width:width-48,height:18),general,size:13,weight:.semibold)
  traceAlways.title=t("Měřit rozpad pořád, i když se nikdo nedívá","Keep measuring the breakdown when nobody is watching");traceAlways.target=app;traceAlways.action=#selector(AppDelegate.changeTraceAlways(_:));traceAlways.frame=NSRect(x:22,y:264,width:width-44,height:22);general.addSubview(traceAlways)
  _=text(t("Vypnuto: rozpad (která aplikace běží na kterém jádru) se měří jen při otevřeném okně Thermo, tady nebo na jiném Macu. Šetří 10–25 % jednoho jádra; historie jader pak nemá rozpad za dobu, kdy bylo okno zavřené. Widget Procesy za 30 s mezitím ukazuje jen tvoje procesy, bez systémových.","Off: the breakdown (which app runs on which core) is measured only while a Thermo window is open, here or on another Mac. That saves 10–25% of one core; the per-core history then has no breakdown for the time the window was closed. Meanwhile the Top processes widget lists only your own processes, not system ones."),NSRect(x:24,y:290,width:width-48,height:62),general,size:11,color:.secondaryLabelColor)
  _=text(t("Aktualizace","Updates"),NSRect(x:24,y:366,width:width-48,height:18),general,size:13,weight:.semibold)
  autoUpdate.title=t("Instalovat nové verze automaticky","Install new versions automatically");autoUpdate.target=app;autoUpdate.action=#selector(AppDelegate.changeAutoUpdate(_:));autoUpdate.frame=NSRect(x:22,y:390,width:width-44,height:22);general.addSubview(autoUpdate)
  _=text(t("Thermo kontroluje novou verzi 2 minuty po spuštění a pak každé 4 hodiny. Zapnuto: novou verzi nainstaluje bez dotazu a na chvíli se restartuje.","Thermo checks for a new version 2 minutes after it starts and then every 4 hours. On: it installs a new version without asking and restarts for a moment."),NSRect(x:24,y:414,width:width-48,height:32),general,size:11,color:.secondaryLabelColor)
  remoteUpdates.title=t("Moje ostatní počítače tu smí spustit aktualizaci","Let my other computers start an update here");remoteUpdates.target=app;remoteUpdates.action=#selector(AppDelegate.changeRemoteUpdates(_:));remoteUpdates.frame=NSRect(x:22,y:452,width:width-44,height:22);general.addSubview(remoteUpdates)
  _=text(t("Pro centrum aktualizací na jiném počítači (ikona aktualizace v jeho hlavním okně). Tento Mac i tak instaluje jen podepsané verze ze svého zdroje aktualizací.","For the update center on another computer (the update icon in its main window). This Mac still installs only signed versions from its own update feed."),NSRect(x:24,y:476,width:width-48,height:32),general,size:11,color:.secondaryLabelColor)
  // Since 0.17, off by default: the process table's Quit / Force Quit on another computer.
  remoteQuit.title=t("Moje ostatní počítače tu smí ukončovat moje procesy","Let my other computers quit my processes here");remoteQuit.target=app;remoteQuit.action=#selector(AppDelegate.changeRemoteProcessControl(_:));remoteQuit.frame=NSRect(x:22,y:518,width:width-44,height:22);general.addSubview(remoteQuit)
  _=text(t("Ukončit a Vynutit ukončení v menu procesu na jiném počítači. Jen procesy přihlášeného uživatele tohoto Macu, ne systémové ani cizí; každé ukončení se tu zapíše do logu a ukáže v hlavním okně.","Quit and Force Quit in the process menu on another computer. Only processes of the user logged in on this Mac, never system or other users' processes; each one is logged here and shown in the main window."),NSRect(x:24,y:542,width:width-48,height:46),general,size:11,color:.secondaryLabelColor)
 }
 private func table(_ table:NSTableView,_ columns:[(String,String,CGFloat)],in view:NSView,y:CGFloat,height:CGFloat){
  for (id,title,w) in columns{let c=NSTableColumn(identifier:NSUserInterfaceItemIdentifier(id));c.title=title;c.width=w;c.minWidth=40;table.addTableColumn(c)}
  table.rowHeight=30;table.dataSource=self;table.delegate=self;table.usesAlternatingRowBackgroundColors=true;table.selectionHighlightStyle = .none;table.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
  let scroll=NSScrollView(frame:NSRect(x:24,y:y,width:width-48,height:height));scroll.documentView=table;scroll.hasVerticalScroller=true;scroll.borderType = .bezelBorder;view.addSubview(scroll)
 }
 private func buildHosts(){
  hosts.frame=NSRect(x:0,y:0,width:width,height:380)
  heading(t("Počítače, které tento Mac sleduje","Computers this Mac watches"),t("Přidaný hostitel se objeví ve výběru vlevo nahoře v hlavním okně. Odebráním se u něj, je-li dostupný, odvolá i přístup tohoto Macu.","An added host appears in the picker at the top left of the main window. Removing it also revokes this Mac's access there, if it is reachable."),hosts)
  let add=NSButton(title:t("＋ Přidat hostitele…","＋ Add host…"),target:app,action:#selector(AppDelegate.addHost));add.bezelStyle = .rounded;add.frame=NSRect(x:width-24-170,y:84,width:170,height:28);Glass.style(add);hosts.addSubview(add)
  let all=NSButton(title:t("Aktualizovat počítače…","Update Computers…"),target:app,action:#selector(AppDelegate.updateAllMacs));all.bezelStyle = .rounded;all.frame=NSRect(x:24,y:84,width:210,height:28);Glass.style(all);hosts.addSubview(all)
  table(hostTable,[("name",t("Hostitel","Host"),120),("address",t("Adresa","Address"),195),("version","Thermo",95),("state",t("Stav","Status"),190),("actions","",110)],in:hosts,y:120,height:236)
  hostEmpty.stringValue=t("Zatím žádný hostitel. Přidej jiný počítač s Thermo tlačítkem Přidat hostitele.","No hosts yet. Add another computer running Thermo with Add host.")
  hostEmpty.frame=NSRect(x:40,y:210,width:width-80,height:40);hostEmpty.alignment = .center;hostEmpty.textColor = .secondaryLabelColor;hostEmpty.font = .systemFont(ofSize:12);hosts.addSubview(hostEmpty)
 }
 // MARK: tables
 func numberOfRows(in table:NSTableView)->Int{app.config.peers.count}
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
   case "version":let v=app.remoteVersions[peer.hostID];return cell(v?.version.map{$0+(v?.build.map{" (\($0))"} ?? "")} ?? "—",.secondaryLabelColor)
   case "state":
    let live=app.remoteAt[peer.hostID].map{ContinuousTime.now-$0<5} ?? false
    return live ? cell(t("● připojeno","● connected"),.systemGreen) : cell(L.text(app.remoteStates[peer.hostID] ?? "Připojování…"),.secondaryLabelColor)
   default:return removeButton(t("Odebrat","Remove"),#selector(removeHost(_:)),peer.hostID)
   }
  }
  return nil
 }
 // MARK: actions
 @objc private func removeHost(_ sender:NSButton){guard let id=sender.identifier?.rawValue else{return};app.removeHost(id:id,from:window)}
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

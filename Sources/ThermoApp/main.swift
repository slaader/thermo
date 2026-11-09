import AppKit
import Foundation
import CThermo
import ThermoCore
import Darwin

final class MonitorPanel:NSPanel {
 override var canBecomeKey:Bool {true}
 override var canBecomeMain:Bool {true}
}
enum WidgetKind:String,CaseIterable {
 case cpu,gpu,temperature,processes
 var title:String {switch self{case .cpu:return "CPU jádra";case .gpu:return "GPU";case .temperature:return "Teplota";case .processes:return "Procesy"}}
 var size:NSSize {switch self{case .cpu:return NSSize(width:360,height:292);case .processes:return NSSize(width:440,height:320);default:return NSSize(width:360,height:246)}}
 var canvasKind:MonitorCanvas.Kind {switch self{case .cpu:return .cpu;case .gpu:return .gpu;case .temperature:return .temperature;case .processes:return .processes}}
}
final class PanelController:NSObject,NSWindowDelegate {
 let window:MonitorPanel
 let canvas:MonitorCanvas
 let identity:String
 let isWidget:Bool
 let state:ViewState
 var onClose:(()->Void)?
 var onVisibility:(()->Void)?
 var onPin:((Bool)->Void)?
 private let pinButton=NSButton()
 private(set) var pinned:Bool
 init(identity:String,title:String,kind:MonitorCanvas.Kind,size:NSSize,state:ViewState,widget:Bool,pinned:Bool=false) {
  self.identity=identity;self.isWidget=widget;self.state=state;self.pinned=widget ? pinned:false
  canvas=MonitorCanvas(kind:kind,state:state,size:size)
  let glass=Glass.enabled
  // Glass windows extend the content under the transparent title bar; the canvas starts below it.
  let titlebar=widget || !glass ? 0 : NSWindow.frameRect(forContentRect:NSRect(origin:.zero,size:size),styleMask:[.titled]).height-size.height
  let contentSize=NSSize(width:size.width,height:size.height+titlebar)
  // The dashboard window is resizable (ZoomView scales it); detail panels keep their fixed size.
  let resizable:NSWindow.StyleMask=kind == .dashboard ? [.resizable]:[]
  window=MonitorPanel(contentRect:NSRect(origin:.zero,size:contentSize),styleMask:widget ? [.borderless,.nonactivatingPanel] : (glass ? [.titled,.closable,.miniaturizable,.fullSizeContentView] as NSWindow.StyleMask : [.titled,.closable,.miniaturizable]).union(resizable),backing:.buffered,defer:false)
  super.init()
  window.title=L.text(title);window.titlebarAppearsTransparent=true;window.colorSpace = .sRGB;window.delegate=self;window.isReleasedWhenClosed=false
  var host:NSView
  if glass{canvas.glass=true;host=CanvasHost(canvas:canvas,widget:widget)}else{host=canvas}
  var zoomView:ZoomView?
  if kind == .dashboard{let z=ZoomView(content:host,logical:size);z.onZoom={[weak canvas] in canvas?.needsDisplay=true};zoomView=z;host=z}
  if glass && !widget{
   window.isOpaque=false;window.backgroundColor = .clear
   let backdrop=Glass.backdrop();backdrop.frame=NSRect(origin:.zero,size:contentSize);backdrop.autoresizingMask=[.width,.height]
   host.frame=NSRect(x:0,y:0,width:size.width,height:size.height);host.autoresizingMask=[.width,.height]
   let inset=NSView(frame:NSRect(x:0,y:0,width:size.width,height:size.height));inset.autoresizingMask=[.width,.height];inset.addSubview(host)
   backdrop.addSubview(inset);window.contentView=backdrop
  }else{window.contentView=host}
  window.hidesOnDeactivate=false;window.isFloatingPanel=pinned;window.isMovableByWindowBackground=false;window.hasShadow=true
  if widget {window.isOpaque=false;window.backgroundColor = .clear;window.becomesKeyOnlyIfNeeded=true}
  pinButton.target=self;pinButton.action=#selector(togglePin);pinButton.isBordered=false;pinButton.imagePosition = .imageLeading
  pinButton.frame=NSRect(x:size.width-(widget ? 66 : 156),y:widget ? 4 : 17,width:widget ? 28 : 112,height:26)
  pinButton.toolTip=widget ? "Vždy nahoře / na ploše" : "Připnout nad okna a zobrazit na všech plochách"
  pinButton.setAccessibilityLabel(widget ? "Widget vždy nahoře" : "Připnout panel")
  if widget{canvas.addSubview(pinButton)}
  let close=NSButton(image:NSImage(systemSymbolName:"xmark",accessibilityDescription:"Zavřít")!,target:self,action:#selector(closePanel));close.isBordered=false;close.frame=NSRect(x:size.width-32,y:widget ? 4 : 17,width:24,height:26);close.toolTip="Zavřít";close.setAccessibilityLabel(widget ? "Zavřít widget" : "Zavřít panel");if widget{canvas.addSubview(close)}
  applyPin()
  if zoomView != nil{
   window.contentMinSize=NSSize(width:size.width*ZoomView.zoomRange.lowerBound,height:size.height*ZoomView.zoomRange.lowerBound+titlebar)
   // Smaller screens: start scaled down so the whole dashboard fits (replaces the old scroll view).
   if let screen=NSScreen.main?.visibleFrame,size.height+titlebar>screen.height-50{
    let fitted=ZoomView.size(size,zoom:max(ZoomView.zoomRange.lowerBound,(screen.height-50-titlebar)/size.height))
    window.setContentSize(NSSize(width:fitted.width,height:fitted.height+titlebar))
   }
  }else if !widget,let screen=NSScreen.main?.visibleFrame,size.height>screen.height-50{
   let height=max(420,screen.height-50)
   let scroll=NSScrollView(frame:NSRect(x:0,y:0,width:size.width,height:height));scroll.hasVerticalScroller=true;scroll.drawsBackground=false;scroll.documentView=host
   if glass,let backdrop=window.contentView as? NSVisualEffectView{
    backdrop.subviews.forEach{$0.removeFromSuperview()};scroll.autoresizingMask=[.width,.height];backdrop.addSubview(scroll)
    window.setContentSize(NSSize(width:size.width,height:height+titlebar));scroll.frame=NSRect(x:0,y:0,width:size.width,height:height)
   }else{window.contentView=scroll;window.setContentSize(scroll.frame.size)}
  }
  let saved=UserDefaults.standard.string(forKey:"frame.\(identity)")
  if let saved {let rect=NSRectFromString(saved);if widget || (kind == .dashboard && rect.width>=window.minSize.width && rect.height>=window.minSize.height){window.setFrame(rect,display:false)}else{window.setFrameOrigin(rect.origin)}} else if widget {
   let screen=NSScreen.main?.visibleFrame ?? NSRect(x:0,y:0,width:1440,height:900),index=WidgetKind.allCases.firstIndex(where:{$0.rawValue==identity}) ?? 0
   window.setFrameOrigin(NSPoint(x:screen.minX+20+CGFloat(index%2)*380,y:screen.minY+20+CGFloat(index/2)*320))
  } else {window.center()}
  clamp()
 }
 func windowDidEndLiveResize(_ notification:Notification){clamp();UserDefaults.standard.set(NSStringFromRect(window.frame),forKey:"frame.\(identity)")}
 func clamp(){
  let screens=NSScreen.screens.map(\.visibleFrame)
  let initial=window.frame
  guard let screen=screens.first(where:{$0.intersection(initial).width>80 && $0.intersection(initial).height>60}) ?? screens.first else{return}
  if window.styleMask.contains(.resizable),initial.width>screen.width || initial.height>screen.height{
   window.setFrame(NSRect(x:initial.minX,y:initial.minY,width:min(initial.width,screen.width),height:min(initial.height,screen.height)),display:false)
  }
  let frame=window.frame
  let x=min(max(frame.minX,screen.minX),max(screen.minX,screen.maxX-frame.width))
  let y=min(max(frame.minY,screen.minY),max(screen.minY,screen.maxY-frame.height))
  window.setFrameOrigin(NSPoint(x:x,y:y))
 }
 private func applyPin(){
  window.isFloatingPanel=pinned
  if isWidget {
   window.level=pinned ? .floating : NSWindow.Level(rawValue:Int(CGWindowLevelForKey(.desktopIconWindow))+1)
   window.collectionBehavior=pinned ? [.canJoinAllSpaces,.stationary,.ignoresCycle,.canJoinAllApplications,.fullScreenAuxiliary] : [.canJoinAllSpaces,.stationary,.ignoresCycle,.canJoinAllApplications]
  } else {
   window.level=pinned ? .floating : .normal
   window.collectionBehavior=pinned ? [.canJoinAllSpaces,.fullScreenAuxiliary,.canJoinAllApplications] : []
   window.isFloatingPanel=pinned
  }
  window.hidesOnDeactivate=false
  pinButton.image=NSImage(systemSymbolName:pinned ? "pin.fill" : "pin",accessibilityDescription:pinned ? "Odepnout" : "Připnout")
  pinButton.title=isWidget ? "" : (pinned ? " Odepnout" : " Připnout")
  pinButton.state=pinned ? .on : .off
 }
 @objc func togglePin(){pinned.toggle();applyPin();UserDefaults.standard.set(pinned,forKey:"pin.\(identity)");onPin?(pinned)}
 @objc func closePanel(){window.performClose(nil)}
 func show(activate:Bool=false){window.orderFrontRegardless();if activate{window.makeKeyAndOrderFront(nil);NSApp.activate(ignoringOtherApps:true)}}
 func windowDidMove(_ notification:Notification){UserDefaults.standard.set(NSStringFromRect(window.frame),forKey:"frame.\(identity)")}
 func windowDidChangeOcclusionState(_ notification:Notification){onVisibility?()}
 func windowWillClose(_ notification:Notification){onClose?();onVisibility?()}
}

final class AppDelegate:NSObject,NSApplicationDelegate {
 let telemetry=Telemetry(),state=ViewState()
 lazy var widgetCache=WidgetCache(localID:config.hostID,peers:config.peers)
 var share:ShareHub!
 var config=PrivateFiles.load()
 var remotePeers:[String:RemotePeer]=[:]
 var remoteViews:[String:RemotePresentation]=[:]
 var remoteSnapshots:[String:Snapshot]=[:]
 var remoteStates:[String:String]=[:]
 var remoteAt:[String:Double]=[:]
 var localLatest=Snapshot()
 var selectedHost=""
 var hostPicker:NSPopUpButton?
 var ageTimer:Timer?
 var shareStatus="Sdílení vypnuté"
 var removeHostButton:NSButton?
 var languagePicker:NSPopUpButton?
 var onboardingWindow:HostFormController?
 var accountsWindow:AccountsWindowController?
 var sharingToggle:NSMenuItem?
 var sharingStatusItem:NSMenuItem?
 let updates=UpdateMonitor()
 var updateItem:NSMenuItem?
 var updateButton:UpdateButton?
 var instanceFD:Int32 = -1
 var measurementActivity:NSObjectProtocol?
 var main:PanelController?
 var widgets:[WidgetKind:PanelController]=[:]
 var core:PanelController?
 var gpuDetail:PanelController?
 var powerDetail:PanelController?
 var pendingProcessRoute:(OwnerKey,String,Double)?
 var status:[NSStatusItem]=[]
 var icons:[StatusIcon]=[]
 var iconParts:[NSImage?]=[]
 var latest=Snapshot()
 var segmented:NSSegmentedControl?
 var rateControl:NSSegmentedControl?
 var sampleHz=SampleRate.defaultHz
 var freeze:NSButton?
 var smokeDone=false
 var lifecycleStarted=false
 let defaults=UserDefaults.standard
 func applicationDidFinishLaunching(_ notification:Notification){
  NSApp.setActivationPolicy(.accessory)
  do{try PrivateFiles.prepare()}catch{NSApp.terminate(nil);return}
  instanceFD=open(PrivateFiles.root.appendingPathComponent("instance.lock").path,O_CREAT|O_RDWR,0o600)
  // Brief retry: `thermo update` probes this lock for a moment to see whether a GUI runs.
  var locked=false
  if instanceFD>=0{for attempt in 0..<10{if flock(instanceFD,LOCK_EX|LOCK_NB)==0{locked=true;break};if attempt<9{usleep(50_000)}}}
  guard locked else{NSApp.terminate(nil);return}
  config=PrivateFiles.load();do{try PrivateFiles.save(config)}catch{NSApp.terminate(nil);return}
  AppIconRegistration.refresh()
  sampleHz=SampleRate.valid(defaults.object(forKey:"sampleHz") as? Int ?? SampleRate.defaultHz)
  measurementActivity=ProcessInfo.processInfo.beginActivity(options:[.userInitiatedAllowingIdleSystemSleep],reason:"Thermo měří využití CPU a teploty (1–4× za sekundu)")
  selectedHost=config.hostID
  share=ShareHub(config:config);share.onDemand={ [weak self] in self?.telemetry.setShareDemand($0) };share.onSelection={ [weak self] in self?.telemetry.setShareSelections($0) };share.history={ [weak self] core,done in self?.telemetry.coreHistory(core,completion:done) };share.samples={ [weak self] after,limit,done in self?.telemetry.readings(after:after,limit:limit,completion:done) };share.minutes={ [weak self] after,limit,done in self?.telemetry.minuteRows(after:after,limit:limit,completion:done) };share.disks={ [weak self] done in self?.telemetry.disks(completion:done) };share.onStatus={ [weak self] in self?.shareStatus=$0;self?.sharingStatusItem?.title=$0 };share.start()
  telemetry.setSharing(true)
  _ = widgetCache
  telemetry.onShared={ [weak self] value in self?.share.publish(value) }
  telemetry.onWidgetSnapshot={ [weak self] value in self?.widgetCache.accept(value) }
  setupPeers()
  ageTimer=Timer.scheduledTimer(withTimeInterval:1,repeats:true){[weak self] _ in self?.refreshAge()}
  state.seconds=[1,5,10,30].contains(defaults.integer(forKey:"windowSeconds")) ? defaults.integer(forKey:"windowSeconds") : 10
  state.pinned=false
  L.set(L.language)
  state.onChange={ [weak self] in guard let self else{return};self.processChanged();self.updateControls() }
  buildMenu();buildStatus()
  updates.onChange={[weak self] in self?.refreshUpdateItem()}
  updates.onMessage={[weak self] text in TransientMessage.show(text,anchor:self?.updateButton)}
  updates.confirm={[weak self] check,answer in self?.confirmUpdate(check,answer)}
  updates.start()
  telemetry.setWindow(seconds:state.seconds);telemetry.setRate(hz:sampleHz)
  telemetry.onSnapshot={ [weak self] value in self?.update(value) }
  NSWorkspace.shared.notificationCenter.addObserver(forName:NSWorkspace.willSleepNotification,object:nil,queue:.main){[weak self] _ in self?.telemetry.sleep()}
  NSWorkspace.shared.notificationCenter.addObserver(forName:NSWorkspace.didWakeNotification,object:nil,queue:.main){[weak self] _ in self?.telemetry.wake()}
  NotificationCenter.default.addObserver(forName:NSApplication.didChangeScreenParametersNotification,object:nil,queue:.main){[weak self] _ in self?.panels.forEach{$0.clamp()}}
  telemetry.start()
  // No window exists yet: a stale "open" from a crash or kill must not survive a background start.
  UpdateMonitor.setMainWindowOpen(false)
  let reopenRun=UpdateMonitor.reopenRequest()
  if reopenRun != nil || !CommandLine.arguments.contains("--background"){showMain()}
  if let reopenRun{updates.reportReopenedRun(reopenRun)}
  updateVisibility()
 }
 var panels:[PanelController] {Array(widgets.values)+(main.map{[$0]} ?? [])+(core.map{[$0]} ?? [])+(gpuDetail.map{[$0]} ?? [])+(powerDetail.map{[$0]} ?? [])}
 func bind(_ panel:PanelController){
  panel.canvas.onCore={ [weak self] id in self?.showCore(id) }
  panel.onVisibility={ [weak self] in self?.updateVisibility() }
 }
 func showMain(){
  if main==nil {
   let p=PanelController(identity:"main",title:"Thermo",kind:.dashboard,size:MonitorCanvas.dashboardSize,state:state,widget:false,pinned:state.pinned)
   main=p;bind(p)
   p.onPin={ [weak self] value in self?.state.pinned=value }
   p.canvas.onCoreClose={ [weak self] in guard let self else{return};self.telemetry.setSelection(core:nil);self.remoteViews[self.selectedHost]?.selectedCore=nil;self.subscribePeer() }
   p.onClose={ [weak self,weak p] in DispatchQueue.main.async{guard let self,self.main===p else{return};UpdateMonitor.setMainWindowOpen(false);self.main?.window.delegate=nil;self.main?.window.contentView=nil;self.main=nil;self.updateButton=nil;self.updateVisibility()} }
   // Top bar, right part: "average [1 5 10 30 s]" and "sampling [4 2 1 Hz]" (since 0.9).
   let control=NSSegmentedControl(labels:["1 s","5 s","10 s","30 s"],trackingMode:.selectOne,target:self,action:#selector(changeWindow(_:)))
   control.frame=NSRect(x:708,y:17,width:164,height:28);control.selectedSegment=[1,5,10,30].firstIndex(of:state.seconds) ?? 1
   let avg=NSTextField(labelWithString:L.language=="en" ? "average":"průměr");avg.font = .systemFont(ofSize:11);avg.textColor = .secondaryLabelColor;avg.alignment = .right;avg.frame=NSRect(x:650,y:22,width:54,height:16);avg.lineBreakMode = .byTruncatingHead;p.canvas.addSubview(avg)
   p.canvas.addSubview(control);segmented=control
   let rate=NSSegmentedControl(labels:["4 Hz","2 Hz","1 Hz"],trackingMode:.selectOne,target:self,action:#selector(changeRate(_:)))
   rate.frame=NSRect(x:930,y:17,width:136,height:28);rate.selectedSegment=SampleRate.allowed.firstIndex(of:sampleHz) ?? 0
   rate.toolTip=L.language=="en" ? "How often this Mac measures CPU, GPU, temperatures and memory. Lower = less CPU for Thermo. Process breakdown stays at 4 Hz.":"Jak často tento Mac měří CPU, GPU, teploty a paměť. Nižší = Thermo bere méně CPU. Rozpad procesů zůstává 4 Hz."
   let rateLabel=NSTextField(labelWithString:L.language=="en" ? "sampling":"měření");rateLabel.font = .systemFont(ofSize:11);rateLabel.textColor = .secondaryLabelColor;rateLabel.alignment = .right;rateLabel.frame=NSRect(x:872,y:22,width:54,height:16);rateLabel.lineBreakMode = .byTruncatingHead;p.canvas.addSubview(rateLabel)
   p.canvas.addSubview(rate);rateControl=rate
   let hold=NSButton(checkboxWithTitle:L.text("Podržet řazení"),target:self,action:#selector(freezeOrder));hold.frame=NSRect(x:880,y:680,width:150,height:24);p.canvas.addSubview(hold);freeze=hold
   let clear=NSButton(title:L.text("Všechny procesy"),target:self,action:#selector(clearProcess));clear.bezelStyle = .inline;clear.frame=NSRect(x:1036,y:679,width:132,height:25);Glass.style(clear);p.canvas.addSubview(clear)
   p.canvas.tableAccessories=[(hold,680),(clear,679)]
   let picker=NSPopUpButton(frame:NSRect(x:20,y:16,width:200,height:30),pullsDown:false);picker.target=self;picker.action=#selector(changeHost(_:));p.canvas.addSubview(picker);hostPicker=picker;refreshHosts()
   let add=NSButton(title:L.text("Přidat hostitele"),target:self,action:#selector(addHost));add.bezelStyle = .rounded;add.image=NSImage(systemSymbolName:"plus",accessibilityDescription:nil);add.imagePosition = .imageLeading;add.frame=NSRect(x:228,y:16,width:150,height:30);Glass.style(add);p.canvas.addSubview(add)
   let accounts=NSButton(title:L.language=="en" ? "Accounts…":"Účty…",target:self,action:#selector(showAccounts));accounts.bezelStyle = .rounded;accounts.image=NSImage(systemSymbolName:"person.badge.key",accessibilityDescription:nil);accounts.imagePosition = .imageLeading;accounts.frame=NSRect(x:386,y:16,width:110,height:30);Glass.style(accounts);p.canvas.addSubview(accounts)
   let language=NSPopUpButton(frame:NSRect(x:1072,y:16,width:70,height:30));language.addItems(withTitles:["CZ","EN"]);language.selectItem(at:L.language=="en" ? 1:0);language.target=self;language.action=#selector(changeLanguage(_:));p.canvas.addSubview(language);languagePicker=language
   let remove=NSButton(title:"",target:self,action:#selector(removeHost));remove.bezelStyle = .rounded;remove.hasDestructiveAction=true;remove.bezelColor = .systemRed;remove.contentTintColor = .white;remove.image=NSImage(systemSymbolName:"trash",accessibilityDescription:nil);remove.imagePosition = .imageLeading;remove.frame=NSRect(x:504,y:16,width:140,height:30);Glass.style(remove);p.canvas.addSubview(remove);removeHostButton=remove;updateHostControls()
   // Update control, top-right corner (same code path as the app menu item).
   let upd=UpdateButton(frame:NSRect(x:1148,y:16,width:30,height:30));upd.onClick={[weak self] in self?.updates.userAction()}
   p.canvas.addSubview(upd);updateButton=upd;refreshUpdateItem()
   p.canvas.update(latest);updateControls()
  }
  main?.show(activate:true);UpdateMonitor.setMainWindowOpen(true);updateVisibility()
 }
 func showWidget(_ kind:WidgetKind,focus:Bool=false){
  if widgets[kind]==nil {
   let p=PanelController(identity:kind.rawValue,title:"Thermo · \(kind.title)",kind:kind.canvasKind,size:kind.size,state:state,widget:true,pinned:defaults.bool(forKey:"pin.\(kind.rawValue)"))
   widgets[kind]=p;bind(p)
   p.onClose={ [weak self,weak p] in DispatchQueue.main.async{guard let self,self.widgets[kind]===p else{return};self.widgets[kind]?.window.delegate=nil;self.widgets[kind]?.window.contentView=nil;self.widgets.removeValue(forKey:kind);self.saveWidgets();self.updateVisibility()} }
   p.canvas.update(latest)
  }
  widgets[kind]?.show(activate:focus);saveWidgets();updateVisibility()
 }
 @objc func openGPUDetail(){
  if gpuDetail==nil{let p=PanelController(identity:"gpu-detail",title:"Thermo · detail GPU",kind:.gpu,size:NSSize(width:600,height:350),state:state,widget:false);gpuDetail=p;bind(p);p.onClose={ [weak self,weak p] in DispatchQueue.main.async{guard let self,self.gpuDetail===p else{return};self.gpuDetail?.window.delegate=nil;self.gpuDetail?.window.contentView=nil;self.gpuDetail=nil;self.updateVisibility()} };p.canvas.update(latest)}
  gpuDetail?.show(activate:true);updateVisibility()
 }
 func openPowerDetail(){
  if powerDetail==nil{let p=PanelController(identity:"power-detail",title:L.language=="en" ? "Thermo · chip power":"Thermo · příkon čipu",kind:.power,size:NSSize(width:600,height:390),state:state,widget:false);powerDetail=p;bind(p);p.onClose={ [weak self,weak p] in DispatchQueue.main.async{guard let self,self.powerDetail===p else{return};self.powerDetail?.window.delegate=nil;self.powerDetail?.window.contentView=nil;self.powerDetail=nil;self.updateVisibility()} };p.canvas.update(latest)}
  powerDetail?.show(activate:true);updateVisibility()
 }
 func resolveProcessRoute(){
  guard let (key,host,deadline)=pendingProcessRoute else{return}
  guard host==selectedHost else{pendingProcessRoute=nil;return}
  let found=latest.rolling.processes.contains{$0.key==key} || latest.topProcesses30?.rows.contains{$0.owner.identity==key.identity}==true
  if found{pendingProcessRoute=nil;state.process=key;processChanged();updateControls()}
  else if ContinuousTime.now>=deadline{pendingProcessRoute=nil;let a=NSAlert();a.messageText=L.language=="en" ? "This process is no longer in the current window.":"Proces ze snímku již není v aktuálním intervalu.";a.informativeText=L.language=="en" ? "The PID and creation time did not match current telemetry.":"PID a čas vzniku neodpovídají aktuálně dostupnému procesu.";a.addButton(withTitle:L.text("Hotovo"));if let w=main?.window{a.beginSheetModal(for:w)}}
 }
 func showCore(_ id:Int){
  // 0.8: the core detail is a bubble inside the main window.
  if let m=main{core?.window.performClose(nil);m.canvas.coreID=id;if selectedHost==config.hostID{telemetry.setSelection(core:id)}else{remoteViews[selectedHost]?.selectedCore=id;subscribePeer()};m.canvas.needsDisplay=true;return}
  if core==nil {
   let p=PanelController(identity:"core",title:"Thermo · detail jádra",kind:.core,size:NSSize(width:600,height:476),state:state,widget:false,pinned:defaults.object(forKey:"pin.core") as? Bool ?? true)
   core=p;bind(p)
   let live=NSButton(title:L.text("Živě"),target:p.canvas,action:#selector(MonitorCanvas.liveAction));live.bezelStyle = .inline;live.frame=NSRect(x:14,y:3,width:70,height:25);Glass.style(live);p.canvas.addSubview(live)
   p.onClose={ [weak self,weak p] in DispatchQueue.main.async{guard let self,self.core===p else{return};self.core?.window.delegate=nil;self.core?.window.contentView=nil;self.core=nil;self.telemetry.setSelection(core:nil);self.remoteViews[self.selectedHost]?.selectedCore=nil;self.subscribePeer();self.updateVisibility()} }
  }
  core?.canvas.coreID=id;if selectedHost==config.hostID{telemetry.setSelection(core:id)}else{remoteViews[selectedHost]?.selectedCore=id;subscribePeer()};core?.show(activate:true)
 }
 @objc func changeRate(_ sender:NSSegmentedControl){
  guard selectedHost==config.hostID,SampleRate.allowed.indices.contains(sender.selectedSegment) else{updateControls();return}
  sampleHz=SampleRate.allowed[sender.selectedSegment];defaults.set(sampleHz,forKey:"sampleHz");telemetry.setRate(hz:sampleHz);updateControls()
 }
 @objc func changeWindow(_ sender:NSSegmentedControl){state.seconds=[1,5,10,30][sender.selectedSegment];defaults.set(state.seconds,forKey:"windowSeconds");telemetry.setWindow(seconds:state.seconds);updateControls()}
 @objc func freezeOrder(){state.freeze.toggle();updateControls()}
 @objc func clearProcess(){state.process=nil;processChanged();updateControls()}
 @objc func toggleTrace(){if selectedHost==config.hostID{telemetry.toggleTrace()}}
 @objc func addWidget(_ sender:NSMenuItem){if let raw=sender.representedObject as? String,let kind=WidgetKind(rawValue:raw){showWidget(kind,focus:true)}}
 @objc func resetPositions(){
  let screen=NSScreen.main?.visibleFrame ?? NSRect(x:0,y:0,width:1440,height:900)
  for p in panels {
   defaults.removeObject(forKey:"frame.\(p.identity)")
   if let index=WidgetKind.allCases.firstIndex(where:{$0.rawValue==p.identity}) {p.window.setFrameOrigin(NSPoint(x:screen.minX+20+CGFloat(index%2)*380,y:screen.minY+20+CGFloat(index/2)*320))} else {p.window.center()}
   p.clamp()
  }
 }
 func saveWidgets(){defaults.set(widgets.keys.map(\.rawValue),forKey:"visibleWidgets")}
 func updateControls(){segmented?.isEnabled=selectedHost==config.hostID
  // A remote host keeps its own rate: shown, not settable from here.
  rateControl?.isEnabled=selectedHost==config.hostID;rateControl?.selectedSegment=SampleRate.allowed.firstIndex(of:selectedHost==config.hostID ? sampleHz:latest.sampleHz) ?? 0;segmented?.selectedSegment=[1,5,10,30].firstIndex(of:state.seconds) ?? 1;freeze?.state=state.freeze ? .on : .off;updateHostControls();panels.forEach{$0.canvas.needsDisplay=true}}
 func updateVisibility(){
  let visible=panels.contains{$0.window.isVisible && $0.window.occlusionState.contains(.visible)}
  telemetry.setVisible(selectedHost==config.hostID && visible)
  // Hidden or covered panels drop their two frame rasters (~19 MB each at 2x for the main window).
  for p in panels{if p.window.isVisible && p.window.occlusionState.contains(.visible){p.canvas.needsDisplay=true}else{p.canvas.releaseRasters()}}
  if !visible{purgeLabelCache()}
 }
 func buildMenu(){
  let root=NSMenu(),appItem=NSMenuItem(),appMenu=NSMenu()
  appMenu.addItem(withTitle:L.text("Otevřít Thermo"),action:#selector(openMain),keyEquivalent:"o").target=self
  appMenu.addItem(withTitle:L.text("Nativní widgety…"),action:#selector(nativeWidgets),keyEquivalent:"").target=self
  appMenu.addItem(withTitle:L.text("Zapnout / vypnout rozpad tohoto Macu"),action:#selector(toggleTrace),keyEquivalent:"").target=self
  appMenu.addItem(withTitle:L.text("Obnovit pozice oken"),action:#selector(resetPositions),keyEquivalent:"").target=self
  appMenu.addItem(withTitle:L.language=="en" ? "Connection accounts…":"Účty pro připojení…",action:#selector(showAccounts),keyEquivalent:"").target=self
  let update=appMenu.addItem(withTitle:updates.menuTitle,action:#selector(runUpdate),keyEquivalent:"");update.target=self;updateItem=update
  appMenu.addItem(.separator());appMenu.addItem(withTitle:L.text("Ukončit Thermo"),action:#selector(NSApplication.terminate(_:)),keyEquivalent:"q")
  appItem.submenu=appMenu;root.addItem(appItem)
  let windows=NSMenuItem(),menu=NSMenu(title:L.text("Okno"));menu.addItem(withTitle:L.text("Zavřít"),action:#selector(NSWindow.performClose(_:)),keyEquivalent:"w");windows.submenu=menu;root.addItem(windows);NSApp.mainMenu=root
 }
 @objc func openMain(){showMain()}
 @objc func runUpdate(){updates.userAction()}
 /// "A new version is available — update now?" Yes / Cancel; a sheet on the main window when it is open.
 func confirmUpdate(_ c:Updater.Check,_ answer:@escaping (Bool)->Void){
  let en=L.language=="en",a=NSAlert()
  a.messageText=en ? "A new version \(c.offered) is available":"Je k dispozici nová verze \(c.offered)"
  a.informativeText=(en ? "You have \(c.installed.version) (build \(c.installed.build)). Update now?\n\nThermo closes for a moment and reopens when the update is done.":"Teď máš \(c.installed.version) (build \(c.installed.build)). Přeješ si teď aktualizovat?\n\nThermo se na chvíli zavře a po dokončení se znovu otevře.")
  a.addButton(withTitle:en ? "Yes":"Ano");a.addButton(withTitle:en ? "Cancel":"Zrušit")
  if let w=main?.window,w.isVisible{a.beginSheetModal(for:w){answer($0 == .alertFirstButtonReturn)}}
  else{NSApp.activate(ignoringOtherApps:true);answer(a.runModal() == .alertFirstButtonReturn)}
 }
 func refreshUpdateItem(){updateItem?.title=updates.menuTitle;updateItem?.isEnabled = !updates.busy;updateButton?.apply(updates.state,tooltip:updates.tooltip)}
 // One status item for all three icons: separate items get macOS's own spacing and read as three apps.
 // Left to right: CPU/GPU ring, CPU history, temperature. x = where each icon starts in the item.
 static let statusParts:[(kind:StatusIcon.Kind,width:CGFloat,x:CGFloat)]=[(.load,30,0),(.cpu,22,26),(.temperature,66,48)]
 static let statusWidth:CGFloat=98   // temperature label up to "100°" ends ~49 pt into its icon
 func buildStatus(){
  let item=NSStatusBar.system.statusItem(withLength:Self.statusWidth)
  item.button?.target=self;item.button?.action=#selector(statusClick);item.button?.imageScaling = .scaleNone
  item.button?.setAccessibilityLabel("Thermo")
  status=[item];icons=Self.statusParts.map{StatusIcon($0.kind,size:NSSize(width:$0.width,height:18))};iconParts=Array(repeating:nil,count:icons.count)
 }
 static func composeStatus(_ parts:[NSImage?])->NSImage{
  NSImage(size:NSSize(width:statusWidth,height:18),flipped:false){_ in
   for (part,layout) in zip(parts,statusParts){part?.draw(in:NSRect(x:layout.x,y:0,width:layout.width,height:18))};return true
  }
 }
 @objc func statusClick(){
  if let main,main.window.isVisible,!state.pinned{main.window.performClose(nil)}else{showMain()}
 }
 func update(_ value:Snapshot){
  localLatest=value;let begin=thermo_thread_cpu_ns()
  if let button=status.first?.button {
   let scale=button.window?.backingScaleFactor ?? NSScreen.main?.backingScaleFactor ?? 2
   var changed=false
   for i in icons.indices{if let image=icons[i].image(value,scale:scale,appearance:button.effectiveAppearance){iconParts[i]=image;changed=true}}
   if changed{button.image=Self.composeStatus(iconParts)}
   button.toolTip=["CPU \(pct(value.cpu)) · GPU \(pct(value.hardware.gpu_percent))",
    tr("CPU, sloupec = průměr 10 s, posledních 50 s","CPU, column = 10 s average, last 50 s")+(value.focus.map{" · "+$0.name} ?? ""),
    tr("Teplota ","Temperature ")+"\(value.hottest.map(temp) ?? "—") · \(thermal(value.thermal))"].joined(separator:"\n")
  }
  if selectedHost==config.hostID{latest=value;for panel in panels{panel.canvas.update(value)}}
  resolveProcessRoute()
  if value.sequence%8==0 {telemetry.setDrawCPU(Double(thermo_thread_cpu_ns()-begin)/1e6+panels.filter{$0.window.occlusionState.contains(.visible)}.reduce(0){$0+$1.canvas.lastCPUms})}
  if value.sequence%8==0 {telemetry.setUIState(["main_pinned":state.pinned,"main_level":main?.window.level.rawValue ?? 0,"main_visible":main?.window.isVisible ?? false,"main_hides_on_deactivate":main?.window.hidesOnDeactivate ?? false,"app_active":NSApp.isActive,"widget_count":widgets.count,"widgets":widgets.map { ["kind":$0.key.rawValue,"level":$0.value.window.level.rawValue,"pinned":$0.value.pinned,"visible":$0.value.window.isVisible,"frame":NSStringFromRect($0.value.window.frame)] as [String:Any] },"sort":state.sort.rawValue,"frozen":state.freeze,"selected_pid":state.process?.pid ?? -1])}
  if CommandLine.arguments.contains("--smoke-test"),value.sequence>=80,!smokeDone{smokeDone=true;smokeTest()}
  if CommandLine.arguments.contains("--lifecycle-test"),value.sequence>=40,!lifecycleStarted {
   lifecycleStarted=true
   for i in 0..<50{DispatchQueue.main.asyncAfter(deadline:.now()+Double(i)*0.04){[weak self] in self?.telemetry.setTrace(enabled:i%2==1)}}
   DispatchQueue.main.asyncAfter(deadline:.now()+2.2){[weak self] in self?.telemetry.setTrace(enabled:true)}
   DispatchQueue.main.asyncAfter(deadline:.now()+4){[weak self] in self?.telemetry.sleep()}
   DispatchQueue.main.asyncAfter(deadline:.now()+4.5){[weak self] in self?.telemetry.wake()}
   DispatchQueue.main.asyncAfter(deadline:.now()+8){[weak self] in self?.telemetry.flushDiagnostics()}
  }
 }
 func smokeTest(){
  let destination=URL(fileURLWithPath:ProcessInfo.processInfo.environment["THERMO_SMOKE_DIR"] ?? NSTemporaryDirectory()+"ThermoSmoke")
  try? FileManager.default.createDirectory(at:destination,withIntermediateDirectories:true)
  for panel in panels {
   panel.canvas.displayIfNeeded()
   if let image=panel.canvas.renderedImage(){let bitmap=NSBitmapImageRep(cgImage:image);try? bitmap.representation(using:.png,properties:[:])?.write(to:destination.appendingPathComponent(panel.identity+".png"))}
  }
  var result:[String:Any]=["cores":latest.cores.count,"groups":latest.topology.groups.map{["name":$0.name,"ids":$0.cores.map(\.id)]},"gpu_cores":latest.topology.gpuCores ?? 0,"widget_count":widgets.count,"trace_available":latest.traceAvailable,"coverage":latest.rolling.coverage,"processes":latest.rolling.processes.count]
  if let main {let before=main.pinned;main.togglePin();result["pin_level_passed"]=main.window.level == (main.pinned ? .floating : .normal) && !main.window.hidesOnDeactivate;main.togglePin();result["pin_roundtrip"]=before==main.pinned}
  var iconPadding=true
  var fixture=latest;fixture.cores=Array(repeating:100,count:latest.cores.count);fixture.selectedProcess=nil
  fixture.hardware.cpu_temp=100;fixture.hardware.gpu_temp=100;fixture.hardware.gpu_percent=100
  fixture.history=(0..<5).map{index in var bin=HistoryBin(id:UInt64(index));bin.temperature=100;bin.tempWeight=1;return bin}
  fixture.focus=nil;fixture.trends=(0..<5).map{index in var point=TrendPoint(t:Double(index+1)*10);point.cpu=100;return point}
  for scale:CGFloat in [1,2] {
   for (kind,width,name) in Self.statusParts.map({($0.kind,$0.width,"\($0.kind)")}) {
    let renderer=StatusIcon(kind,size:NSSize(width:width,height:18))
    if let image=renderer.image(fixture,scale:scale,appearance:NSApp.effectiveAppearance),let rep=image.representations.first as? NSBitmapImageRep,let data=rep.bitmapData {
     let alpha=rep.bitmapFormat.contains(.alphaFirst) ? 0 : 3
     for y in 0..<rep.pixelsHigh {for x in 0..<rep.pixelsWide where x==0 || y==0 || x==rep.pixelsWide-1 || y==rep.pixelsHigh-1 {
      if data[y*rep.bytesPerRow+x*4+alpha]>0 {iconPadding=false}
     }}
     try? rep.representation(using:.png,properties:[:])?.write(to:destination.appendingPathComponent("icon-fixture-\(name)-\(Int(scale))x.png"))
    } else {iconPadding=false}
   }
  }
  result["icons_1x_2x_padding_passed"]=iconPadding
  result["icons_fit"]=status.allSatisfy{($0.button?.image?.size.height ?? 0)<=18}
  if let data=try? JSONSerialization.data(withJSONObject:result,options:[.prettyPrinted,.sortedKeys]){try? data.write(to:destination.appendingPathComponent("smoke.json"))}
 }
 func applicationShouldHandleReopen(_ sender:NSApplication,hasVisibleWindows flag:Bool)->Bool{if main?.window.isVisible != true{showMain()};return true}
 func applicationShouldTerminate(_ sender:NSApplication)->NSApplication.TerminateReply{ageTimer?.invalidate();if let measurementActivity{ProcessInfo.processInfo.endActivity(measurementActivity)};remotePeers.values.forEach{$0.stop()};share?.stop();telemetry.stop();if instanceFD>=0{close(instanceFD)};return .terminateNow}
}
umask(0o077)
if let code=ThermoCommands.dispatch(CommandLine.arguments){exit(code)}
if ThermoCLI.run(){exit(0)}
let app=NSApplication.shared
let delegate=AppDelegate();app.delegate=delegate;app.run()

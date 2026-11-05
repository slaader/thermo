import AppKit
import Foundation
import CThermo

final class MonitorPanel:NSPanel {
 override var canBecomeKey:Bool {true}
 override var canBecomeMain:Bool {false}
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
  self.identity=identity;self.isWidget=widget;self.state=state;self.pinned=pinned
  canvas=MonitorCanvas(kind:kind,state:state,size:size)
  window=MonitorPanel(contentRect:NSRect(origin:.zero,size:size),styleMask:widget ? [.borderless,.nonactivatingPanel] : [.titled,.closable,.miniaturizable],backing:.buffered,defer:false)
  super.init()
  window.title=title;window.colorSpace = .sRGB;window.contentView=canvas;window.delegate=self;window.isReleasedWhenClosed=false
  window.hidesOnDeactivate=false;window.isFloatingPanel=pinned;window.isMovableByWindowBackground=false;window.hasShadow=true
  if widget {window.isOpaque=false;window.backgroundColor = .clear;window.becomesKeyOnlyIfNeeded=true}
  pinButton.target=self;pinButton.action=#selector(togglePin);pinButton.isBordered=false;pinButton.imagePosition = .imageLeading
  pinButton.frame=NSRect(x:size.width-(widget ? 66 : 156),y:widget ? 4 : 17,width:widget ? 28 : 112,height:26)
  pinButton.toolTip=widget ? "Vždy nahoře / na ploše" : "Připnout nad okna a zobrazit na všech plochách"
  pinButton.setAccessibilityLabel(widget ? "Widget vždy nahoře" : "Připnout panel")
  canvas.addSubview(pinButton)
  let close=NSButton(image:NSImage(systemSymbolName:"xmark",accessibilityDescription:"Zavřít")!,target:self,action:#selector(closePanel));close.isBordered=false;close.frame=NSRect(x:size.width-32,y:widget ? 4 : 17,width:24,height:26);close.toolTip="Zavřít";close.setAccessibilityLabel(widget ? "Zavřít widget" : "Zavřít panel");canvas.addSubview(close)
  applyPin()
  let saved=UserDefaults.standard.string(forKey:"frame.\(identity)")
  if let saved {window.setFrame(NSRectFromString(saved),display:false)} else if widget {
   let screen=NSScreen.main?.visibleFrame ?? NSRect(x:0,y:0,width:1440,height:900),index=WidgetKind.allCases.firstIndex(where:{$0.rawValue==identity}) ?? 0
   window.setFrameOrigin(NSPoint(x:screen.minX+20+CGFloat(index%2)*380,y:screen.minY+20+CGFloat(index/2)*320))
  } else {window.center()}
  clamp()
 }
 func clamp(){
  let screens=NSScreen.screens.map(\.visibleFrame)
  let frame=window.frame
  guard let screen=screens.first(where:{$0.intersection(frame).width>80 && $0.intersection(frame).height>60}) ?? screens.first else{return}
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
 var main:PanelController?
 var widgets:[WidgetKind:PanelController]=[:]
 var core:PanelController?
 var status:[NSStatusItem]=[]
 var icons:[StatusIcon]=[]
 var latest=Snapshot()
 var segmented:NSSegmentedControl?
 var freeze:NSButton?
 var smokeDone=false
 var lifecycleStarted=false
 let defaults=UserDefaults.standard
 func applicationDidFinishLaunching(_ notification:Notification){
  NSApp.setActivationPolicy(.accessory)
  state.seconds=[1,10,30].contains(defaults.integer(forKey:"windowSeconds")) ? defaults.integer(forKey:"windowSeconds") : 10
  state.pinned=defaults.bool(forKey:"pin.main")
  state.onChange={ [weak self] in guard let self else{return};self.telemetry.setProcess(self.state.process);self.updateControls() }
  buildMenu();buildStatus()
  telemetry.setWindow(seconds:state.seconds)
  telemetry.onSnapshot={ [weak self] value in self?.update(value) }
  NSWorkspace.shared.notificationCenter.addObserver(forName:NSWorkspace.willSleepNotification,object:nil,queue:.main){[weak self] _ in self?.telemetry.sleep()}
  NSWorkspace.shared.notificationCenter.addObserver(forName:NSWorkspace.didWakeNotification,object:nil,queue:.main){[weak self] _ in self?.telemetry.wake()}
  NotificationCenter.default.addObserver(forName:NSApplication.didChangeScreenParametersNotification,object:nil,queue:.main){[weak self] _ in self?.panels.forEach{$0.clamp()}}
  telemetry.start()
  if !CommandLine.arguments.contains("--background"){showMain()}
  if !CommandLine.arguments.contains("--no-widgets") {
   let stored=defaults.array(forKey:"visibleWidgets") as? [String]
   for kind in WidgetKind.allCases where stored?.contains(kind.rawValue) ?? true{showWidget(kind)}
  }
  updateVisibility()
 }
 var panels:[PanelController] {Array(widgets.values)+(main.map{[$0]} ?? [])+(core.map{[$0]} ?? [])}
 func bind(_ panel:PanelController){
  panel.canvas.onCore={ [weak self] id in self?.showCore(id) }
  panel.onVisibility={ [weak self] in self?.updateVisibility() }
 }
 func showMain(){
  if main==nil {
   let p=PanelController(identity:"main",title:"Thermo",kind:.dashboard,size:NSSize(width:980,height:866),state:state,widget:false,pinned:state.pinned)
   main=p;bind(p)
   p.onPin={ [weak self] value in self?.state.pinned=value }
   p.onClose={ [weak self,weak p] in DispatchQueue.main.async{guard let self,self.main===p else{return};self.main?.window.delegate=nil;self.main?.window.contentView=nil;self.main=nil;self.updateVisibility()} }
   let control=NSSegmentedControl(labels:["1 s","10 s","30 s"],trackingMode:.selectOne,target:self,action:#selector(changeWindow(_:)))
   control.frame=NSRect(x:145,y:429,width:195,height:28);control.selectedSegment=[1,10,30].firstIndex(of:state.seconds) ?? 1
   p.canvas.addSubview(control);segmented=control
   let hold=NSButton(checkboxWithTitle:"Podržet řazení",target:self,action:#selector(freezeOrder));hold.frame=NSRect(x:355,y:430,width:175,height:26);p.canvas.addSubview(hold);freeze=hold
   let clear=NSButton(title:"Všechny procesy",target:self,action:#selector(clearProcess));clear.bezelStyle = .inline;clear.frame=NSRect(x:805,y:397,width:150,height:25);p.canvas.addSubview(clear)
   let widgetMenu=NSPopUpButton(frame:NSRect(x:530,y:17,width:160,height:27),pullsDown:true);widgetMenu.isBordered=false
   widgetMenu.addItem(withTitle:"Widgety na plochu")
   for kind in WidgetKind.allCases{let item=NSMenuItem(title:kind.title,action:#selector(addWidget(_:)),keyEquivalent:"");item.target=self;item.representedObject=kind.rawValue;widgetMenu.menu?.addItem(item)}
   p.canvas.addSubview(widgetMenu)
   let trace=NSButton(title:"Rozpad",target:self,action:#selector(toggleTrace));trace.bezelStyle = .inline;trace.frame=NSRect(x:435,y:17,width:82,height:26);trace.toolTip="Zapnout nebo vypnout podrobné sledování procesů na jádrech";p.canvas.addSubview(trace)
   p.canvas.update(latest);updateControls()
  }
  main?.show(activate:true);updateVisibility()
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
 func showCore(_ id:Int){
  if core==nil {
   let p=PanelController(identity:"core",title:"Thermo · detail jádra",kind:.core,size:NSSize(width:600,height:476),state:state,widget:false,pinned:defaults.object(forKey:"pin.core") as? Bool ?? true)
   core=p;bind(p)
   let live=NSButton(title:"Živě",target:p.canvas,action:#selector(MonitorCanvas.liveAction));live.bezelStyle = .inline;live.frame=NSRect(x:14,y:3,width:70,height:25);p.canvas.addSubview(live)
   p.onClose={ [weak self,weak p] in DispatchQueue.main.async{guard let self,self.core===p else{return};self.core?.window.delegate=nil;self.core?.window.contentView=nil;self.core=nil;self.telemetry.setSelection(core:nil);self.updateVisibility()} }
  }
  core?.canvas.coreID=id;telemetry.setSelection(core:id);core?.show(activate:true)
 }
 @objc func changeWindow(_ sender:NSSegmentedControl){state.seconds=[1,10,30][sender.selectedSegment];defaults.set(state.seconds,forKey:"windowSeconds");telemetry.setWindow(seconds:state.seconds);updateControls()}
 @objc func freezeOrder(){state.freeze.toggle();updateControls()}
 @objc func clearProcess(){state.process=nil;telemetry.setProcess(nil);updateControls()}
 @objc func toggleTrace(){telemetry.toggleTrace()}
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
 func updateControls(){freeze?.state=state.freeze ? .on : .off;panels.forEach{$0.canvas.needsDisplay=true}}
 func updateVisibility(){telemetry.setVisible(panels.contains{$0.window.isVisible && $0.window.occlusionState.contains(.visible)})}
 func buildMenu(){
  let root=NSMenu(),appItem=NSMenuItem(),appMenu=NSMenu()
  appMenu.addItem(withTitle:"Otevřít Thermo",action:#selector(openMain),keyEquivalent:"o").target=self
  for kind in WidgetKind.allCases{let item=NSMenuItem(title:"Widget · \(kind.title)",action:#selector(addWidget(_:)),keyEquivalent:"");item.target=self;item.representedObject=kind.rawValue;appMenu.addItem(item)}
  appMenu.addItem(withTitle:"Obnovit pozice oken",action:#selector(resetPositions),keyEquivalent:"").target=self
  appMenu.addItem(.separator());appMenu.addItem(withTitle:"Ukončit Thermo",action:#selector(NSApplication.terminate(_:)),keyEquivalent:"q")
  appItem.submenu=appMenu;root.addItem(appItem)
  let windows=NSMenuItem(),menu=NSMenu(title:"Okno");menu.addItem(withTitle:"Zavřít",action:#selector(NSWindow.performClose(_:)),keyEquivalent:"w");windows.submenu=menu;root.addItem(windows);NSApp.mainMenu=root
 }
 @objc func openMain(){showMain()}
 func buildStatus(){
  for (kind,width) in [(StatusIcon.Kind.temperature,CGFloat(66)),(.load,CGFloat(30)),(.cores,CGFloat(ProcessInfo.processInfo.processorCount*4+4))] {
   let item=NSStatusBar.system.statusItem(withLength:width)
   item.button?.target=self;item.button?.action=#selector(statusClick);item.button?.imageScaling = .scaleProportionallyDown
   item.button?.setAccessibilityLabel(kind == .temperature ? "Thermo teplota" : kind == .load ? "Thermo CPU a GPU" : "Thermo všechna jádra")
   status.append(item);icons.append(StatusIcon(kind,size:NSSize(width:width,height:18)))
  }
 }
 @objc func statusClick(){
  if let main,main.window.isVisible,!state.pinned{main.window.performClose(nil)}else{showMain()}
 }
 func update(_ value:Snapshot){
  latest=value;let begin=thermo_thread_cpu_ns()
  for i in status.indices {
   let button=status[i].button,scale=button?.window?.backingScaleFactor ?? NSScreen.main?.backingScaleFactor ?? 2
   if let image=icons[i].image(value,scale:scale,appearance:button?.effectiveAppearance ?? NSApp.effectiveAppearance){button?.image=image}
  }
  status[0].button?.toolTip="Teplota \(value.hottest.map(temp) ?? "—") · \(thermal(value.thermal))"
  status[1].button?.toolTip="CPU nyní \(pct(value.cpu)) · GPU \(pct(value.hardware.gpu_percent))"
  status[2].button?.toolTip=state.process.map{"PID \($0.pid) · rolling \(state.seconds) s"} ?? "Každý sloupec = jedno CPU jádro · nyní 250 ms"
  for panel in panels{panel.canvas.update(value)}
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
  for scale:CGFloat in [1,2] {
   for (kind,width,name) in [(StatusIcon.Kind.temperature,CGFloat(66),"temperature"),(.load,CGFloat(30),"load"),(.cores,CGFloat(latest.cores.count*4+4),"cores")] {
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
 func applicationShouldTerminate(_ sender:NSApplication)->NSApplication.TerminateReply{telemetry.stop();return .terminateNow}
}
let app=NSApplication.shared
let delegate=AppDelegate();app.delegate=delegate;app.run()

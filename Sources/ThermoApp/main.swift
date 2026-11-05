import AppKit
import Foundation
import CThermo

let purple = NSColor(calibratedRed:0.48,green:0.43,blue:1,alpha:1)
let cyan = NSColor(calibratedRed:0.12,green:0.80,blue:0.83,alpha:1)
let pink = NSColor(calibratedRed:0.95,green:0.35,blue:0.66,alpha:1)
private let paragraphStyle: NSParagraphStyle = {
    let p = NSMutableParagraphStyle();p.lineBreakMode = .byTruncatingTail;return p
}()
private struct FontKey: Hashable { let size: CGFloat; let weight: CGFloat }
private var fonts: [FontKey:NSFont] = [:]
private struct StyleKey: Hashable { let font: FontKey; let color: NSColor }
private var textStyles: [StyleKey:[NSAttributedString.Key:Any]] = [:]
func text(_ string: String, _ x: CGFloat, _ y: CGFloat, _ size: CGFloat = 13, _ color: NSColor = .labelColor, _ weight: NSFont.Weight = .regular, width: CGFloat = 700) {
    let key = FontKey(size:size,weight:weight.rawValue)
    let font = fonts[key] ?? NSFont.systemFont(ofSize:size,weight:weight);fonts[key] = font
    let styleKey = StyleKey(font:key,color:color)
    let attributes = textStyles[styleKey] ?? [.font:font,.foregroundColor:color,.paragraphStyle:paragraphStyle]
    textStyles[styleKey] = attributes
    (string as NSString).draw(in:NSRect(x:x,y:y,width:width,height:size*1.55),withAttributes:attributes)
}
func rounded(_ rect: NSRect, _ color: NSColor, radius: CGFloat = 14) { color.setFill(); if radius<=2 { rect.fill() } else { NSBezierPath(roundedRect:rect,xRadius:radius,yRadius:radius).fill() } }
func percent(_ d: Double) -> String { d.isFinite && d >= 0 ? String(format:"%.1f %%",d) : "—" }
func temperature(_ d: Double) -> String { d.isFinite ? String(format:"%.0f °C",d) : "—" }
func thermalName(_ state: Int) -> String { ["V normě","Zvýšená tepelná zátěž","Vysoká tepelná zátěž","Kritická tepelná zátěž"][min(3,max(0,state))] }

final class StatusGraph: NSView {
    enum Mode { case temperature, ring, cores }
    let mode: Mode
    private var lastSignature: [Int] = []
    private var lastAppearance = ""
    var imagesRendered = 0
    var imagesSkipped = 0
    var snapshot = Snapshot()
    var action: (() -> Void)?
    init(mode: Mode, width: CGFloat) { self.mode = mode; super.init(frame:NSRect(x:0,y:0,width:width,height:22)); setAccessibilityElement(true); setAccessibilityRole(.button) }
    required init?(coder:NSCoder) { fatalError() }
    override func mouseDown(with event:NSEvent) { action?() }
    override func accessibilityPerformPress() -> Bool { action?(); return true }
    func imageIfChanged(appearance: NSAppearance) -> NSImage? {
        func q(_ x: Double) -> Int { x.isFinite && x>=0 ? Int((min(100,x)/100*32).rounded()) : -1 }
        let signature: [Int]
        switch mode {
        case .temperature: signature = [snapshot.hottest.map { Int($0.rounded()) } ?? -999]+snapshot.history.suffix(5).map { $0.temp.map { q(max(0,min(100,($0-40)/60*100))) } ?? -1 }
        case .ring: signature = [q(snapshot.cpu),q(snapshot.hardware.gpu_percent)]
        case .cores: signature = snapshot.cores.map(q)
        }
        let name = appearance.name.rawValue
        guard signature != lastSignature || lastAppearance != name else { imagesSkipped += 1;return nil };lastSignature = signature;lastAppearance = name;imagesRendered += 1
        var image: NSImage?
        appearance.performAsCurrentDrawingAppearance { image = rasterizedImage() }
        return image
    }
    func rasterizedImage() -> NSImage {
        let scale: CGFloat = 2
        let rep = NSBitmapImageRep(bitmapDataPlanes:nil,pixelsWide:Int(bounds.width*scale),pixelsHigh:Int(bounds.height*scale),bitsPerSample:8,samplesPerPixel:4,hasAlpha:true,isPlanar:false,colorSpaceName:.deviceRGB,bytesPerRow:0,bitsPerPixel:0)!
        rep.size = bounds.size
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep:rep)
        let transform = NSAffineTransform();transform.scale(by:scale);transform.concat()
        draw(bounds)
        NSGraphicsContext.restoreGraphicsState()
        let image = NSImage(size:bounds.size);image.addRepresentation(rep);return image
    }
    override func draw(_ dirtyRect:NSRect) {
        switch mode {
        case .temperature:
            let items = Array(snapshot.history.suffix(5)); let pad = 5-items.count
            for i in 0..<5 {
                rounded(NSRect(x:CGFloat(i)*4+2,y:3,width:3,height:16),.labelColor.withAlphaComponent(0.15),radius:1)
                if i>=pad, let t = items[i-pad].temp { rounded(NSRect(x:CGFloat(i)*4+2,y:3,width:3,height:max(1,min(16,(t-40)/60*16))),pink,radius:1) }
            }
            let label = snapshot.hottest.map { String(format:"%.0f°",$0) } ?? "—"
            text(label,26,2,12,.labelColor,.medium,width:38)
        case .ring:
            let center = NSPoint(x:13,y:11)
            for (load,color,start) in [(snapshot.cpu,purple,90.0),(snapshot.hardware.gpu_percent,cyan,270.0)] {
                let base = NSBezierPath();base.appendArc(withCenter:center,radius:7,startAngle:start,endAngle:start-180,clockwise:true);base.lineWidth = 3;NSColor.labelColor.withAlphaComponent(0.18).setStroke();base.stroke()
                if load.isFinite && load >= 0 { let p = NSBezierPath();p.appendArc(withCenter:center,radius:7,startAngle:start,endAngle:start-min(100,load)*1.8,clockwise:true);p.lineWidth = 3;color.setStroke();p.stroke() }
            }
        case .cores:
            for (i,load) in snapshot.cores.enumerated() {
                let x = CGFloat(i)*4+3;rounded(NSRect(x:x,y:3,width:3,height:16),.labelColor.withAlphaComponent(0.13),radius:0.5)
                if load>=0 {rounded(NSRect(x:x,y:3,width:3,height:max(1,load/100*16)),purple,radius:0.5)}
            }
        }
    }
}

final class Dashboard: NSView {
    override var isFlipped: Bool { true }
    var snapshot = Snapshot()
    var lastDrawCPUms = 0.0
    var selectedCore: Int? { didSet { onSelection?(selectedCore) } }
    var onSelection: ((Int?) -> Void)?
    var selectedBin: UInt64?
    var selectedApp: ProcessRow?
    var coreRects: [NSRect] = []
    var historyRects: [(NSRect,UInt64)] = []
    var processRects: [(NSRect,ProcessRow)] = []
    var onPin: (() -> Void)?
    var onTrace: (() -> Void)?
    var onQuit: (() -> Void)?
    private var pinned = false
    private let pin = NSButton(title:"Připnout",target:nil,action:nil)
    private let live = NSButton(title:"Živě",target:nil,action:nil)
    private let tracing = NSButton(title:"Vypnout rozpad",target:nil,action:nil)
    override init(frame:NSRect) {
        super.init(frame:frame)
        for b in [pin,live,tracing] { b.bezelStyle = .rounded; b.target = self; addSubview(b) }
        pin.action = #selector(togglePin); live.action = #selector(goLive); tracing.action = #selector(toggleTrace)
        pin.frame = NSRect(x:624,y:18,width:110,height:28)
        live.frame = NSRect(x:652,y:57,width:82,height:26)
        tracing.frame = NSRect(x:540,y:751,width:194,height:28)
        let quit = NSButton(title:"Ukončit",target:self,action:#selector(quitApp)); quit.bezelStyle = .inline; quit.frame = NSRect(x:650,y:786,width:82,height:22);addSubview(quit)
        let close = NSButton(title:"Zavřít",target:self,action:#selector(closePanel));close.bezelStyle = .rounded;close.frame = NSRect(x:540,y:18,width:78,height:28);addSubview(close)
        setAccessibilityLabel("Thermo přehled")
    }
    required init?(coder:NSCoder) { fatalError() }
    @objc func togglePin() { pinned.toggle();pin.title = pinned ? "Odepnout" : "Připnout";onPin?() }
    @objc func goLive() { selectedBin = nil;selectedApp = nil;needsDisplay = true }
    @objc func toggleTrace() { onTrace?() }
    @objc func closePanel() { window?.performClose(nil) }
    @objc func quitApp() { onQuit?() }
    func update(_ value:Snapshot) {
        snapshot = value
        if let id = selectedBin, !snapshot.history.contains(where: { $0.id == id }) { selectedBin = nil }
        let title = snapshot.traceDesired ? "Vypnout rozpad" : "Zapnout rozpad"
        if tracing.title != title { tracing.title = title }
        if let selected = selectedApp {
            if let core = selectedCore,
               let b = value.history.first(where:{ $0.id == selectedBin }) ?? value.history.last,
               b.attribution.indices.contains(core), b.traceDuration>0,
               let row = b.attribution[core][selected.id] {
                selectedApp = ProcessRow(id:row.id,pid:row.pid,name:row.name,cores:Double(row.ns)/1e9/b.traceDuration)
            } else if selectedCore == nil, let current = value.processes.first(where:{ $0.id==selected.id }) { selectedApp = current }
            else { selectedApp = ProcessRow(id:selected.id,pid:selected.pid,name:selected.name,cores:0,valid:false) }
        }
        if window?.occlusionState.contains(.visible) == true { needsDisplay = true }
    }
    private func chart(rect:NSRect, core:Int? = nil, temp:Bool = false) {
        let bins = snapshot.history; let w = (rect.width-29*3)/30
        for i in 0..<30 {
            let r = NSRect(x:rect.minX+CGFloat(i)*(w+3),y:rect.minY,width:w,height:rect.height)
            rounded(r,.labelColor.withAlphaComponent(0.05),radius:2)
            let index = i-(30-bins.count)
            guard bins.indices.contains(index) else { continue }
            let b = bins[index];historyRects.append((r,b.id))
            let value = temp ? b.temp.map { ($0-40)/60*100 } : b.load(core)
            if let v = value { let h = max(2,min(100,max(0,v))/100*r.height);rounded(NSRect(x:r.minX,y:r.maxY-h,width:w,height:h),temp ? pink : purple,radius:2) }
            if b.id == selectedBin { NSColor.labelColor.setStroke();let outline = NSBezierPath(roundedRect:r.insetBy(dx:-1,dy:-1),xRadius:2,yRadius:2);outline.lineWidth = 1;outline.stroke() }
        }
    }
    override func draw(_ dirtyRect:NSRect) {
        let cpuStart = thermo_thread_cpu_ns();defer { lastDrawCPUms = Double(thermo_thread_cpu_ns()-cpuStart)/1e6 }
        historyRects = []
        NSColor.windowBackgroundColor.setFill();bounds.fill()
        text("Thermo",24,16,25,.labelColor,.semibold)
        text("Mac Studio · \(snapshot.cores.count) jader",24,51,12,.secondaryLabelColor)
        text(thermalName(snapshot.thermal),250,24,12,snapshot.thermal>1 ? pink : .secondaryLabelColor,.medium,width:350)
        let card = NSColor.controlBackgroundColor
        rounded(NSRect(x:20,y:96,width:350,height:190),card)
        rounded(NSRect(x:382,y:96,width:358,height:190),card)
        text("TEPLOTA ČIPU · maximum Tp / Tg",36,109,11,.secondaryLabelColor,.semibold,width:320)
        text(snapshot.hottest.map(temperature) ?? "—",36,130,34,.labelColor,.semibold)
        text("CPU \(temperature(snapshot.hardware.cpu_temp))   GPU \(temperature(snapshot.hardware.gpu_temp))",36,177,12,.secondaryLabelColor,width:318)
        chart(rect:NSRect(x:36,y:207,width:318,height:51),temp:true)
        text((snapshot.hottest ?? 40)<40 ? "↓ Pod 40 °C · 10 s / sloupec · 5 min" : "40–100 °C · 10 s / sloupec · 5 min",36,263,10,.tertiaryLabelColor)
        text("VYTÍŽENÍ · obsazený čas",398,109,11,.secondaryLabelColor,.semibold)
        text(percent(snapshot.cpu),398,134,31,purple,.semibold,width:165)
        text(percent(snapshot.hardware.gpu_percent),570,134,31,cyan,.semibold,width:160)
        text("CPU · průměr všech jader",398,175,11,.secondaryLabelColor,width:167)
        text("GPU · údaj ovladače",570,175,11,.secondaryLabelColor,width:165)
        text("Nejvytíženější jádro: \(percent(snapshot.cores.max() ?? -1))",398,214,14,.labelColor,.medium,width:325)
        text(snapshot.hardware.gpu_percent>70 ? "Vysoká zátěž GPU může zahřívat čip." : (snapshot.cores.max() ?? 0)>95 && snapshot.cpu<20 ? "Jedno jádro je plné i při nízkém celkovém CPU." : "100 % aplikace = jedno celé jádro",398,248,11,.secondaryLabelColor,width:328)
        rounded(NSRect(x:20,y:298,width:720,height:140),card)
        text("VŠECHNA JÁDRA",36,311,11,.secondaryLabelColor,.semibold)
        text("Klikni na jádro pro rozpad jeho času",350,311,11,.secondaryLabelColor,width:370)
        coreRects = []
        for (i,load) in snapshot.cores.enumerated() {
            let col = i%18, row = i/18
            let r = NSRect(x:36+CGFloat(col)*38,y:338+CGFloat(row)*43,width:32,height:36);coreRects.append(r)
            rounded(r,selectedCore==i ? purple.withAlphaComponent(0.3) : .labelColor.withAlphaComponent(0.045),radius:5)
            let h = max(1,max(0,load)/100*22)
            rounded(NSRect(x:r.minX+3,y:r.minY+23-h,width:26,height:h),load>=0 ? purple.withAlphaComponent(0.75) : .clear,radius:2)
            text("\(i+1)",r.minX+4,r.minY+23,9,.secondaryLabelColor,width:24)
        }
        rounded(NSRect(x:20,y:450,width:720,height:288),card)
        processRects = []
        let selected = selectedBin.flatMap { id in snapshot.history.first { $0.id == id } } ?? snapshot.history.last
        if let app = selectedApp {
            text(app.name,36,464,18,.labelColor,.semibold,width:670)
            text(app.valid ? String(format:"%.2f jádra · %.1f %% jednoho jádra · PID %d",app.cores,app.cores*100,app.pid)+(selectedCore.map { " · na jádru \($0+1)" } ?? "") : "Není aktuální vzorek · PID \(app.pid)",36,500,14,purple,.medium,width:680)
            text("Práce této aplikace může přispívat k zahřívání CPU.",36,540,14,.labelColor)
            text("CPU čas není měření tepla. Podíl aplikace na teplotě ani GPU nelze z těchto dat určit.",36,566,12,.secondaryLabelColor,width:670)
            text("Vlákna může macOS přesouvat mezi jádry. Nejde o trvalé přiřazení.",36,594,12,.secondaryLabelColor)
            text("Pro ověření aplikaci pozastav nebo sniž její zátěž a sleduj teplotní trend.",36,622,12,.secondaryLabelColor)
            text("Klikni sem pro návrat k aplikacím.",36,690,12,purple,.medium)
        } else if let core = selectedCore, core < snapshot.cores.count {
            text("Jádro \(core+1) · \(selectedBin == nil ? "aktuální interval 10 s" : "vybraný interval 10 s")",36,464,17,.labelColor,.semibold)
            let ledger = selected?.attribution.indices.contains(core)==true ? Array(selected!.attribution[core].values) : []
            let known = ledger.filter { $0.kind != "idle" && $0.kind != "unattributed" }.reduce(UInt64(0)) { $0+$1.ns }
            let unknown = ledger.filter { $0.kind == "unattributed" }.reduce(UInt64(0)) { $0+$1.ns }
            let busy = selected.map { $0.traceDuration>0 && !ledger.isEmpty ? Double(known)/1e9/$0.traceDuration*100 : -1 } ?? -1
            text((unknown>0 ? "≥ " : "")+percent(busy)+" obsazeno",520,465,13,purple,.medium,width:200)
            chart(rect:NSRect(x:36,y:499,width:688,height:42),core:core)
            var rows = selected?.attribution.indices.contains(core) == true ? selected!.attribution[core].values.sorted { $0.ns > $1.ns } : []
            if rows.count>6 {
                let rest = rows.dropFirst(5).reduce(UInt64(0)) { $0+$1.ns }
                let key = OwnerKey(pid:-3,task:0,kind:"other")
                rows = Array(rows.prefix(5))+[BreakdownRow(id:key,pid:-3,name:"Ostatní",kind:"other",ns:rest)]
            }
            if let selected, selected.traceDuration > 0, !rows.isEmpty {
                for (i,row) in rows.prefix(6).enumerated() {
                    let y = 555+CGFloat(i)*25;let p = Double(row.ns)/1e9/selected.traceDuration*100
                    let name = ["idle":"Nečinnost","system":"Systém","interrupt":"Přerušení","unattributed":"Nepřiřazeno"][row.kind] ?? row.name
                    text(name+(row.kind=="application" ? " · \(row.pid)" : ""),36,y,12,.labelColor,width:280)
                    if row.kind=="application" { processRects.append((NSRect(x:30,y:y-2,width:690,height:24),ProcessRow(id:row.id,pid:row.pid,name:row.name,cores:p/100))) }
                    rounded(NSRect(x:320,y:y+5,width:300,height:8),.labelColor.withAlphaComponent(0.06),radius:3)
                    rounded(NSRect(x:320,y:y+5,width:max(0,min(300,p*3)),height:8),row.kind=="idle" ? .secondaryLabelColor : purple,radius:3)
                    text(String(format:"%.1f %%",p),642,y,12,.labelColor,.medium,width:80)
                }
                text(String(format:"Měřeno %.2f s · rozpad: plánovač · graf: CPU čítače",selected.traceDuration),36,714,10,.secondaryLabelColor)
            } else {
                text("Rozpad pro tento interval není dostupný.",36,564,14,.secondaryLabelColor)
                text(snapshot.traceStatus,36,596,12,.secondaryLabelColor,width:675)
            }
        } else {
            text("CO MŮŽE ZAHŘÍVAT MAC",36,464,12,.secondaryLabelColor,.semibold)
            text(snapshot.traceAvailable ? "Procesy · aktuální interval 10 s" : "Procesové čítače · odečet 1 s",420,465,11,.secondaryLabelColor,width:300)
            for (i,p) in snapshot.processes.prefix(6).enumerated() {
                let y = 497+CGFloat(i)*31
                text(p.name,36,y,13,.labelColor,.medium,width:390)
                text(String(format:"%.2f jádra",p.cores),480,y,13,purple,.medium,width:160)
                text("›",698,y,15,.secondaryLabelColor,width:20)
                processRects.append((NSRect(x:30,y:y-2,width:698,height:29),p))
            }
            text("Kliknutí vysvětlí naměřenou zátěž. Příčinu teploty lze odhadnout ze souvislostí.",36,714,10,.secondaryLabelColor,width:675)
        }
        let mem = snapshot.hardware
        text(String(format:"Paměť %.1f / %.0f GiB   ·   RAM %@   ·   SSD %@",Double(mem.memory_used)/1073741824,Double(mem.memory_total)/1073741824,temperature(mem.memory_temp),temperature(mem.ssd_temp)),24,749,11,.secondaryLabelColor,width:515)
        text("Ventilátory \(mem.fan0.isFinite ? String(format:"%.0f",mem.fan0) : "—") / \(mem.fan1.isFinite ? String(format:"%.0f",mem.fan1) : "—") ot./min",24,772,11,.secondaryLabelColor,width:510)
        text("4 Hz · historie 10 s · \(snapshot.traceAvailable ? "rozpad aktivní" : snapshot.traceStatus)",24,796,10,.tertiaryLabelColor,width:620)
    }
    override func mouseDown(with event:NSEvent) {
        let point = convert(event.locationInWindow,from:nil)
        if let i = coreRects.firstIndex(where: { $0.contains(point) }) { selectedCore = selectedCore == i ? nil : i;selectedApp = nil;selectedBin = nil }
        else if let hit = historyRects.first(where: { $0.0.contains(point) }) { selectedBin = hit.1 }
        else if selectedApp != nil && point.y>=450 && point.y<738 { selectedApp = nil }
        else if let hit = processRects.first(where: { $0.0.contains(point) }) { selectedApp = hit.1 }
        needsDisplay = true
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate {
    let telemetry = Telemetry()
    var items: [NSStatusItem] = []
    var graphs: [StatusGraph] = []
    var window: NSWindow!
    var dashboard: Dashboard!
    var pinned = false
    var tracing = true
    var smokeDone = false
    var lifecycleStarted = false
    func createDashboard() {
        dashboard = Dashboard(frame:NSRect(x:0,y:0,width:760,height:820))
        window = NSWindow(contentRect:dashboard.bounds,styleMask:[.titled,.closable,.miniaturizable],backing:.buffered,defer:false)
        window.title = "Thermo";window.isReleasedWhenClosed = false;window.contentView = dashboard;window.delegate = self
        window.center()
        dashboard.onPin = { [weak self] in guard let self else { return };pinned.toggle();window.level = pinned ? .floating : .normal }
        dashboard.onTrace = { [weak self] in guard let self else { return };telemetry.toggleTrace() }
        dashboard.onSelection = { [weak self] core in self?.telemetry.setSelection(core:core) }
        dashboard.onQuit = { NSApp.terminate(nil) }
        pinned = false
        telemetry.setVisible(true)
    }
    func applicationDidFinishLaunching(_ notification:Notification) {
        NSApp.setActivationPolicy(.accessory)
        let menu = NSMenu(), appItem = NSMenuItem(), appMenu = NSMenu()
        appMenu.addItem(withTitle:"Ukončit Thermo",action:#selector(NSApplication.terminate(_:)),keyEquivalent:"q")
        appItem.submenu = appMenu;menu.addItem(appItem)
        let windows = NSMenuItem(), windowMenu = NSMenu(title:"Okno")
        windowMenu.addItem(withTitle:"Zavřít",action:#selector(NSWindow.performClose(_:)),keyEquivalent:"w")
        windows.submenu = windowMenu;menu.addItem(windows);NSApp.mainMenu = menu
        for (mode,width) in [(StatusGraph.Mode.temperature,CGFloat(68)),(.ring,CGFloat(28)),(.cores,CGFloat(ProcessInfo.processInfo.processorCount*4+6))] {
            let item = NSStatusBar.system.statusItem(withLength:width)
            let graph = StatusGraph(mode:mode,width:width);graph.action = { [weak self] in self?.toggleWindow() }
            if let button = item.button {
                button.target = self;button.action = #selector(statusClicked);button.imagePosition = .imageOnly
                button.setAccessibilityLabel(mode == .temperature ? "Thermo teplota" : mode == .ring ? "Thermo CPU a GPU" : "Thermo všechna jádra")
            }
            items.append(item);graphs.append(graph)
        }
        graphs[0].setAccessibilityLabel("Thermo teplota");graphs[1].setAccessibilityLabel("Thermo CPU a GPU");graphs[2].setAccessibilityLabel("Thermo všechna jádra")
        telemetry.onSnapshot = { [weak self] value in
            guard let self else { return }
            let drawStart = thermo_thread_cpu_ns()
            for (i,graph) in graphs.enumerated() { graph.snapshot = value;if let image = graph.imageIfChanged(appearance:items[i].button?.effectiveAppearance ?? NSApp.effectiveAppearance) { items[i].button?.image = image } }
            items[0].button?.toolTip = "Teplota \(value.hottest.map(temperature) ?? "—") · maximum čidel Tp/Tg · \(thermalName(value.thermal))"
            items[1].button?.toolTip = "CPU \(percent(value.cpu)); GPU \(percent(value.hardware.gpu_percent)) (údaj ovladače)"
            items[2].button?.toolTip = "\(value.cores.count) jader · nejvytíženější \(percent(value.cores.max() ?? -1))"
            dashboard?.update(value)
            telemetry.setDrawCPU(Double(thermo_thread_cpu_ns()-drawStart)/1e6+(dashboard?.lastDrawCPUms ?? 0))
            if CommandLine.arguments.contains("--lifecycle-test"), value.sequence>=40, !lifecycleStarted {
                lifecycleStarted = true
                // Exercise asynchronous stop/start coalescing through the actual
                // collector API. This never changes system sleep settings.
                for i in 0..<50 { DispatchQueue.main.asyncAfter(deadline:.now()+Double(i)*0.04) { [weak self] in self?.telemetry.setTrace(enabled:i%2==1) } }
                DispatchQueue.main.asyncAfter(deadline:.now()+2.2) { [weak self] in self?.telemetry.setTrace(enabled:true) }
                DispatchQueue.main.asyncAfter(deadline:.now()+4) { [weak self] in self?.telemetry.sleep() }
                DispatchQueue.main.asyncAfter(deadline:.now()+4.5) { [weak self] in self?.telemetry.wake() }
                DispatchQueue.main.asyncAfter(deadline:.now()+8) { [weak self] in self?.telemetry.flushDiagnostics() }
            }
            if dashboard != nil, CommandLine.arguments.contains("--smoke-test"), value.sequence >= 120, !smokeDone {
                smokeDone = true; runSmokeTest(value)
            }
        }
        NSWorkspace.shared.notificationCenter.addObserver(forName:NSWorkspace.willSleepNotification,object:nil,queue:.main) { [weak self] _ in self?.telemetry.sleep() }
        NSWorkspace.shared.notificationCenter.addObserver(forName:NSWorkspace.didWakeNotification,object:nil,queue:.main) { [weak self] _ in self?.telemetry.wake() }
        telemetry.start()
        if !CommandLine.arguments.contains("--background") { createDashboard();window.makeKeyAndOrderFront(nil);NSApp.activate(ignoringOtherApps:true) } else { telemetry.setVisible(false) }
    }
    func runSmokeTest(_ value: Snapshot) {
        guard let dashboard, let window else { return }
        let destination = URL(fileURLWithPath: ProcessInfo.processInfo.environment["THERMO_SMOKE_DIR"] ?? NSTemporaryDirectory()+"ThermoSmoke", isDirectory:true)
        try? FileManager.default.createDirectory(at:destination,withIntermediateDirectories:true)
        func capture(_ name: String) {
            dashboard.displayIfNeeded()
            if let bitmap = dashboard.bitmapImageRepForCachingDisplay(in:dashboard.bounds) {
                dashboard.cacheDisplay(in:dashboard.bounds,to:bitmap)
                try? bitmap.representation(using:.png,properties:[:])?.write(to:destination.appendingPathComponent(name+".png"))
            }
        }
        dashboard.selectedCore = nil;dashboard.selectedApp = nil;dashboard.needsDisplay = true;capture("overview")
        dashboard.selectedCore = value.cores.indices.max(by:{ value.cores[$0] < value.cores[$1] })
        // Allow one ordinary 4Hz publication to carry the selected core's rows.
        DispatchQueue.main.asyncAfter(deadline:.now()+0.6) { [weak self] in
            guard let self, self.dashboard === dashboard else { return }
            dashboard.needsDisplay = true;capture("core")
            dashboard.selectedBin = dashboard.snapshot.history.first?.id;dashboard.needsDisplay = true;capture("history")
            dashboard.selectedApp = dashboard.snapshot.processes.first;dashboard.needsDisplay = true;capture("application")
            let appearance = window.appearance
            window.appearance = NSAppearance(named:.aqua);dashboard.needsDisplay = true;capture("application-light")
            window.appearance = appearance
            let totals = dashboard.snapshot.history.flatMap { b in b.attribution.compactMap { rows -> Double? in
                rows.isEmpty ? nil : Double(rows.values.reduce(UInt64(0)) { $0+$1.ns })/1e9-b.traceDuration
            } }
            dashboard.goLive();dashboard.selectedCore = nil
            dashboard.togglePin();let pinWorks = window.level == .floating;dashboard.togglePin()
            let result: [String:Any] = ["core_count":value.cores.count,"trace_available":value.traceAvailable,"trace_errors":value.traceErrors,"trace_frames":value.traceFrames,"sequence":value.sequence,"pin_action_passed":pinWorks && window.level == .normal,"checked_attribution_intervals":totals.count,"rendered_attribution_max_sum_error_seconds":totals.map(abs).max() ?? 0,"rendered_states":["overview","core","history","application","application-light"]]
            if let data = try? JSONSerialization.data(withJSONObject:result,options:[.prettyPrinted,.sortedKeys]) { try? data.write(to:destination.appendingPathComponent("smoke.json")) }
        }
    }
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag { if window == nil { createDashboard() };window.makeKeyAndOrderFront(nil);dashboard.needsDisplay = true }
        return true
    }
    @objc func statusClicked() { toggleWindow() }
    func toggleWindow() {
        if window == nil { createDashboard() }
        guard let window, let dashboard else { return }
        if window.isVisible && !pinned { window.orderOut(nil) }
        else { dashboard.needsDisplay = true;window.makeKeyAndOrderFront(nil);NSApp.activate(ignoringOtherApps:true) }
    }
    func windowDidChangeOcclusionState(_ notification: Notification) {
        guard let window else { return };telemetry.setVisible(window.occlusionState.contains(.visible))
        if window.occlusionState.contains(.visible) { dashboard?.needsDisplay = true }
    }
    func windowWillClose(_ notification: Notification) {
        telemetry.setVisible(false);telemetry.setSelection(core:nil)
        let closing = window
        DispatchQueue.main.async { [weak self] in
            guard let self, self.window === closing else { return }
            self.window?.contentView = nil;self.dashboard = nil;self.window = nil
        }
    }
    func applicationShouldTerminate(_ sender:NSApplication) -> NSApplication.TerminateReply { telemetry.stop();return .terminateNow }
}
let app = NSApplication.shared
let delegate = AppDelegate()
app.delegate = delegate
app.run()

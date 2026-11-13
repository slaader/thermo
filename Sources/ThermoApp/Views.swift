import AppKit
import CoreText
import Foundation
import CThermo
import ThermoCore

let processPalette:[NSColor] = [
 NSColor(deviceRed:1,green:0.78,blue:0.20,alpha:1),NSColor(deviceRed:0.52,green:0.49,blue:1,alpha:1),
 NSColor(deviceRed:0.10,green:0.77,blue:0.82,alpha:1),NSColor(deviceRed:0.97,green:0.39,blue:0.62,alpha:1),
 NSColor(deviceRed:0.36,green:0.78,blue:0.50,alpha:1),NSColor(deviceRed:0.99,green:0.53,blue:0.25,alpha:1),
 NSColor(deviceRed:0.37,green:0.64,blue:1,alpha:1),NSColor(deviceRed:0.80,green:0.48,blue:0.95,alpha:1)]
let accent=processPalette[1],gpuColor=processPalette[2],temperatureColor=processPalette[3]
struct CanvasTheme {
 let dark:Bool
 var glass=false
 var background:NSColor { gray(dark ? 0.10 : 0.94) }
 var card:NSColor { gray(dark ? 0.145 : 1) }
 var ink:NSColor { gray(dark ? 0.96 : 0.10) }
 var muted:NSColor { gray(dark ? 0.61 : 0.43) }
 var track:NSColor { glass ? (dark ? NSColor(white:1,alpha:0.09) : NSColor(white:0,alpha:0.07)) : gray(dark ? 0.23 : 0.88) }
 var selection:NSColor { glass ? (dark ? NSColor(deviceRed:1,green:0.85,blue:0.3,alpha:0.18) : NSColor(deviceRed:1,green:0.8,blue:0.1,alpha:0.22)) : dark ? NSColor(deviceRed:0.24,green:0.22,blue:0.12,alpha:1) : NSColor(deviceRed:1,green:0.95,blue:0.78,alpha:1) }
 private func gray(_ x:Double)->NSColor {NSColor(deviceRed:x,green:x,blue:x,alpha:1)}
}
private final class TextLayout {
 let line:CTLine
 let ascent:CGFloat
 let descent:CGFloat
 let width:CGFloat
 init(_ string:String,size:CGFloat,weight:NSFont.Weight,color:NSColor,width:CGFloat) {
  let face=NSFont.systemFont(ofSize:size,weight:weight)
  let font=face as CTFont
  let attributes:[NSAttributedString.Key:Any]=[NSAttributedString.Key(kCTFontAttributeName as String):font,NSAttributedString.Key(kCTForegroundColorAttributeName as String):(color.usingColorSpace(.deviceRGB) ?? color).cgColor]
  let line=CTLineCreateWithAttributedString(NSAttributedString(string:string,attributes:attributes))
  if CTLineGetTypographicBounds(line,nil,nil,nil)>Double(width) {
   let tail=CTLineCreateWithAttributedString(NSAttributedString(string:"…",attributes:attributes))
   self.line=CTLineCreateTruncatedLine(line,Double(width),.end,tail) ?? line
  } else {self.line=line}
  var a:CGFloat=0,d:CGFloat=0;self.width=CGFloat(CTLineGetTypographicBounds(self.line,&a,&d,nil));ascent=a;descent=d
 }
}
/// "Thermo 0.7.2 (build 101)", bottom-right corner of the main window.
let appVersionLabel:String={let v=AppVersion.current;return "Thermo \(v.version ?? "?")"+(v.build.map{" (build \($0))"} ?? "")}()
private let labelCache=NSCache<NSString,TextLayout>()
/// Drops cached text layouts (used when the main window closes; the menu bar needs only a few).
func purgeLabelCache(){labelCache.removeAllObjects()}
func label(_ value:String,_ x:CGFloat,_ y:CGFloat,_ size:CGFloat=12,_ color:NSColor = .white,_ weight:NSFont.Weight = .regular,width:CGFloat=900,alignRight:Bool=false) {
 guard let graphics=NSGraphicsContext.current else{return}
 let value=L.text(value)
 let key="\(size):\(weight.rawValue):\(color.hash):\(Int(width)):\(value)" as NSString
 let layout:TextLayout
 if let cached=labelCache.object(forKey:key){layout=cached}
 else {
  layout=TextLayout(value,size:size,weight:weight,color:color,width:width)
  labelCache.countLimit=1600;labelCache.totalCostLimit=1_500_000
  labelCache.setObject(layout,forKey:key,cost:value.utf8.count*4+256)
 }
 let context=graphics.cgContext
 context.saveGState();context.clip(to:NSRect(x:x,y:y,width:width,height:size*1.55))
 context.textMatrix=graphics.isFlipped ? CGAffineTransform(scaleX:1,y:-1) : .identity
 context.textPosition=CGPoint(x:alignRight ? x+max(0,width-layout.width) : x,y:y+(graphics.isFlipped ? layout.ascent+1 : max(layout.descent,2)))
 CTLineDraw(layout.line,context);context.restoreGState()
}
func box(_ rect:NSRect,_ color:NSColor,_ radius:CGFloat=12) {
 guard rect.width>0,rect.height>0,let context=NSGraphicsContext.current?.cgContext else{return}
 context.setFillColor(color.cgColor)
 // Same as the former NSRect.fill(): copy compositing for square boxes, source-over for rounded ones.
 if radius<=2{context.saveGState();context.setBlendMode(.copy);context.fill(rect);context.restoreGState()}
 else{let r=min(radius,rect.width/2,rect.height/2);context.addPath(CGPath(roundedRect:rect,cornerWidth:r,cornerHeight:r,transform:nil));context.fillPath()}
}
func pct(_ x:Double)->String {x.isFinite && x>=0 ? String(format:"%.1f %%",x) : "—"}
func temp(_ x:Double)->String {x.isFinite ? String(format:"%.0f °C",x) : "—"}
func thermal(_ n:Int)->String {["V normě","Zvýšená teplota","Vysoká tepelná zátěž","Kritická tepelná zátěž"][min(3,max(0,n))]}
func sparkline(_ values:[Double?],in r:NSRect,color:NSColor,track:NSColor) {
 box(r,track,2);let maximum=max(0.05,values.compactMap{$0}.max() ?? 0.05)
 let step=r.width/CGFloat(max(1,values.count))
 for (i,value) in values.enumerated() {
  guard let value else{continue};let h=max(1,CGFloat(value/maximum)*(r.height-2))
  box(NSRect(x:r.minX+CGFloat(i)*step,y:r.maxY-h,width:max(1,step-1),height:h),color,0)
 }
}

final class ViewState {
 var seconds=10
 var pinned=false
 var process:OwnerKey?
 /// Name of the selected process as shown when it was clicked (kept after the process exits).
 var processName:String?
 /// Transient line in the dashboard banner (for example "process … ended"), until the monotonic time.
 var notice:(text:String,until:Double)?
 var sort=ProcessSort.rolling
 var ascending=false
 var freeze=false
 var onChange:(()->Void)?
 func select(_ key:OwnerKey?,name:String?=nil) {process = process==key ? nil : key;processName=process==nil ? nil:name;onChange?()}
}

final class MonitorCanvas:NSView {
 enum Kind {case dashboard,cpu,gpu,temperature,processes,core,power}
 override var isFlipped:Bool {true}
 let kind:Kind
 let state:ViewState
 var snapshot=Snapshot()
 var coreID:Int?
 var onCore:((Int)->Void)?
 var onSort:((ProcessSort)->Void)?
 /// Card rectangles of the last render (glass surfaces are placed under them by CanvasHost).
 var onCards:(([NSRect])->Void)?
 private var cardRects:[NSRect]=[]
 /// Set by CanvasHost: card surfaces are views under a transparent canvas.
 var glass=false{didSet{layer?.isOpaque = !glass;needsDisplay=true}}
 private var order=ProcessOrder()
 private var rows:[ProcessMetric]=[]
 private var rowHits:[(NSRect,OwnerKey,String)]=[]
 private var coreHits:[(NSRect,Int)]=[]
 private var headerHits:[(NSRect,ProcessSort)]=[]
 private var historyHits:[(NSRect,UInt64)]=[]
 private var selectedHistory:UInt64?
 private var hover=false
 private var lastInteraction:UInt64=0
 private var scrollOffset=0
 private var scrollRemainder=0.0
 private var trackArea:NSTrackingArea?
 // 0.8 dashboard: big numbers refresh at most every 5 s; table rect for hover/scroll; core bubble close hit.
 private var bigCPU = -1.0,bigGPU = -1.0,bigAt:UInt64=0,bigSeconds=0
 private var tableRect=NSRect(x:20,y:510,width:940,height:312)
 /// Disks card: rect for scrolling, first visible row, and how many rows a scroll can move.
 private var disksRect=NSRect.zero,diskScroll=0,diskScrollMax=0
 /// Native controls in the process table header (Hold order, All processes) with their base y; they move
 /// down with the second card row when a taller window gives it room (see dashboard()).
 var tableAccessories:[(view:NSView,y:CGFloat)]=[]
 private var rowGrow:CGFloat=0{didSet{if rowGrow != oldValue{DispatchQueue.main.async{[weak self] in self?.placeAccessories()}}}}
 func placeAccessories(){for a in tableAccessories{a.view.setFrameOrigin(NSPoint(x:a.view.frame.minX,y:a.y+rowGrow))}}
 private var bubbleClose:NSRect?
 private var bubbleRect:NSRect?,bubbleLive:NSRect?
 private var bubbleRowHits:[(NSRect,OwnerKey,String)]=[]
 private var visibleRows=8
 private var selectedColorCache:NSColor?
 var onCoreClose:(()->Void)?
 /// Right-click or Control-click on a process row (since 0.16): the app builds the menu for that row.
 var onProcessMenu:((OwnerKey,String,NSRect)->NSMenu?)?
 var lastCPUms=0.0
 init(kind:Kind,state:ViewState,size:NSSize) {
  self.kind=kind;self.state=state;super.init(frame:NSRect(origin:.zero,size:size))
  setAccessibilityLabel(kind == .dashboard ? "Thermo přehled" : "Thermo widget")
  wantsLayer=true;layerContentsRedrawPolicy = .onSetNeedsDisplay;layer?.isOpaque=true;layer?.contentsFormat = .RGBA8Uint
 }
 required init?(coder:NSCoder){fatalError()}
 override var mouseDownCanMoveWindow:Bool {false}
 override func acceptsFirstMouse(for event:NSEvent?)->Bool {true}
 override func updateTrackingAreas(){
  if let trackArea{removeTrackingArea(trackArea)}
  trackArea=NSTrackingArea(rect:bounds,options:[.mouseEnteredAndExited,.mouseMoved,.activeAlways,.inVisibleRect],owner:self,userInfo:nil)
  addTrackingArea(trackArea!);super.updateTrackingAreas()
 }
 private func updateHover(_ event:NSEvent){let p=convert(event.locationInWindow,from:nil);hover=kind == .processes || (kind == .dashboard && tableRect.contains(p))}
 override func mouseEntered(with event:NSEvent){updateHover(event)}
 override func mouseMoved(with event:NSEvent){updateHover(event)}
 @objc func liveAction(){showLive()}
 func showLive(){selectedHistory=nil;needsDisplay=true}
 override func mouseExited(with event:NSEvent){hover=false}
 func update(_ value:Snapshot) {
  snapshot=value
  if kind == .dashboard || kind == .processes {
  var input=value.traceAvailable ? value.rolling.processes : value.processes.map {ProcessMetric(key:$0.id,name:$0.name,color:processColor($0.id,name:$0.name),liveCores:$0.cores,rollingCores:0,spark:Array(repeating:nil,count:60),hasRolling:false,gpuPercent:$0.gpuPercent,memoryBytes:$0.memoryBytes)}
  // The table replaced the "GPU · who uses it" card: a GPU consumer the CPU list does not carry (remote
  // hosts send the top 64 by CPU) still gets a row, with zero CPU.
  let listed=Set(input.map(\.key))
  for c in value.gpuConsumers where c.percent>0 && !listed.contains(c.key){var row=ProcessMetric(key:c.key,name:c.name,color:c.color,liveCores:0,rollingCores:0,spark:Array(repeating:nil,count:60),hasRolling:value.traceAvailable);row.gpuPercent=c.percent;input.append(row)}
  let effectiveSort = !value.traceAvailable && state.sort == .rolling ? ProcessSort.live : state.sort
  rows=order.rows(input,sort:effectiveSort,ascending:state.ascending,now:value.time,frozen:state.freeze || hover || value.time<lastInteraction+1_000_000_000)
  scrollOffset=min(scrollOffset,max(0,rows.count-1))
  }
  if window?.isVisible==true && window?.occlusionState.contains(.visible)==true {needsDisplay=true}
 }
 private var theme:CanvasTheme {CanvasTheme(dark:effectiveAppearance.bestMatch(from:[.darkAqua,.aqua]) == .darkAqua,glass:glass)}
 /// A card surface: drawn opaque, or left to the glass view under the canvas.
 private func card(_ r:NSRect){cardRects.append(r);if !glass{box(r,theme.card)}}
 private func meter(_ value:Double,_ r:NSRect,color:NSColor) {
  box(r,theme.track,2);if value.isFinite && value>=0{box(NSRect(x:r.minX,y:r.minY,width:r.width*CGFloat(min(100,value))/100,height:r.height),color,2)}
 }
 private func cardTitle(_ title:String,_ r:NSRect) {label(title,r.minX+16,r.minY+12,11,theme.muted,.semibold,width:r.width-32)}
 private func metrics(_ r:NSRect,type:Kind) {
  card(r);let t=theme
  switch type {
  case .temperature:
   cardTitle("TEPLOTA ČIPU",r);label(snapshot.hottest.map(temp) ?? "—",r.minX+16,r.minY+33,26,t.ink,.semibold)
   label("CPU \(temp(snapshot.hardware.cpu_temp))   GPU \(temp(snapshot.hardware.gpu_temp))",r.minX+16,r.minY+75,12,t.muted,width:r.width-30)
   label(thermal(snapshot.thermal),r.minX+16,r.minY+98,11,t.muted,width:r.width-30)
  case .gpu:
   cardTitle("GPU\(snapshot.topology.gpuCores.map{" · \($0) jader celkem"} ?? "")",r)
   label(pct(snapshot.hardware.gpu_percent),r.minX+16,r.minY+33,26,gpuColor,.semibold)
   meter(snapshot.gpuRolling,NSRect(x:r.minX+16,y:r.minY+82,width:r.width-32,height:7),color:gpuColor)
   label("Rolling \(state.seconds) s: \(pct(snapshot.gpuRolling))",r.minX+16,r.minY+98,11,t.muted,width:r.width-30)
  default:
   cardTitle("CPU · OBSAZENÝ ČAS",r)
   let cpu=snapshot.traceAvailable ? snapshot.rolling.cpu : snapshot.cpu
   label((snapshot.traceAvailable && snapshot.rolling.attributionCoverage<0.9999 ? "≥ " : "")+pct(cpu),r.minX+16,r.minY+33,26,accent,.semibold)
   label(snapshot.traceAvailable ? "Rolling \(state.seconds) s · nyní \(pct(snapshot.cpu))" : "Nyní · čítače CPU · bez rozpadu",r.minX+16,r.minY+75,12,t.muted,width:r.width-30)
   label("Nejvyšší jádro: \(pct((snapshot.traceAvailable ? snapshot.rolling.cores.map(\.busy).max() : snapshot.cores.max()) ?? -1))",r.minX+16,r.minY+98,11,t.muted,width:r.width-30)
  }
 }
 private func coreBar(_ info:CPUCoreInfo,_ r:NSRect) {
  let metric=snapshot.traceAvailable ? snapshot.rolling.cores.first{$0.id==info.id} : nil
  let value=state.process != nil && !snapshot.traceAvailable ? -1:metric?.busy ?? (snapshot.cores.indices.contains(info.id) ? snapshot.cores[info.id] : -1)
  let selected = coreID==info.id
  box(r,selected ? accent.withAlphaComponent(0.20) : theme.track,5)
  let graph=NSRect(x:r.minX+3,y:r.minY+4,width:r.width-6,height:r.height-20)
  var y=graph.maxY
  if let metric {
   if state.process != nil && snapshot.selectedProcess==state.process {
    let selected=metric.selectedPercent,other=max(0,metric.busy-selected)
    for (p,color) in [(selected,selectedColor),(other,accent.withAlphaComponent(0.26))] {
     let h=graph.height*CGFloat(min(100,max(0,p)))/100
     box(NSRect(x:graph.minX,y:y-h,width:graph.width,height:h),color,1);y-=h
    }
   } else {
    let top=metric.segments.prefix(3)
    for segment in top {
     let h=graph.height*CGFloat(segment.percent)/100
     let color=segment.key.kind=="application" ? processPalette[segment.color] : theme.muted
     box(NSRect(x:graph.minX,y:y-h,width:graph.width,height:h),color,1);y-=h
    }
    let rest=max(0,metric.busy-top.reduce(0){$0+$1.percent})
    let h=graph.height*CGFloat(rest)/100;box(NSRect(x:graph.minX,y:y-h,width:graph.width,height:h),accent.withAlphaComponent(0.4),1);y-=h
   }
   if metric.unknown>0.1 {
    let h=graph.height*CGFloat(min(100,metric.unknown))/100
    NSGraphicsContext.current?.cgContext.saveGState();let missing=NSRect(x:graph.minX,y:max(graph.minY,y-h),width:graph.width,height:min(h,y-graph.minY))
    NSGraphicsContext.current?.cgContext.clip(to:missing)
    theme.muted.withAlphaComponent(0.5).setStroke()
    let hatch=NSBezierPath();hatch.lineWidth=0.7
    for offset in stride(from:-Int(graph.height),through:Int(graph.width+graph.height),by:5){hatch.move(to:NSPoint(x:graph.minX+CGFloat(offset),y:graph.minY));hatch.line(to:NSPoint(x:graph.minX+CGFloat(offset)+graph.height,y:graph.maxY))};hatch.stroke()
    NSGraphicsContext.current?.cgContext.restoreGState();label("?",r.midX-4,r.minY+3,11,theme.muted,.semibold,width:10)
   }
  } else if value>=0 {let h=graph.height*CGFloat(value)/100;box(NSRect(x:graph.minX,y:graph.maxY-h,width:graph.width,height:h),accent,1)}
  label("\(info.id+1)",r.minX+3,r.maxY-15,9,theme.muted,width:r.width-4)
  coreHits.append((r,info.id))
 }
 /// Color of the selected process, resolved once per render (was a scan of all processes per core).
 private var selectedColor:NSColor {selectedColorCache ?? accent}
 private func resolveSelectedColor(){
  guard let key=state.process else{selectedColorCache=nil;return}
  if let focus=snapshot.focus,focus.key==key{selectedColorCache=processPalette[focus.color];return}
  selectedColorCache=snapshot.rolling.selectedColor.map{processPalette[$0]} ?? snapshot.rolling.processes.first{$0.key==key}.map{processPalette[$0.color]} ?? accent
 }
 private func groups(_ r:NSRect,compact:Bool=false) {
  let groups=snapshot.topology.groups
  guard !groups.isEmpty else{label("Načítání topologie…",r.minX+16,r.minY+16,12,theme.muted);return}
  if compact {
   var y=r.minY+10
   for group in groups {
    label("\(group.name) · \(group.cores.count)",r.minX+12,y,11,theme.muted,.semibold);y+=21
    let cols=12,w=(r.width-24-11*4)/12
    for (i,info) in group.cores.enumerated(){coreBar(info,NSRect(x:r.minX+12+CGFloat(i%cols)*(w+4),y:y+CGFloat(i/cols)*39,width:w,height:35))}
    y+=CGFloat((group.cores.count+11)/12)*39+8
   }
  } else {
   let width=(r.width-12)/CGFloat(groups.count)
   for (g,group) in groups.enumerated() {
    let card=NSRect(x:r.minX+CGFloat(g)*(width+12),y:r.minY,width:width,height:r.height)
    self.card(card);let ids=Set(group.cores.map(\.id)),values=snapshot.rolling.cores.filter{ids.contains($0.id)}
    let loads=snapshot.traceAvailable ? values.map(\.busy) : group.cores.compactMap{snapshot.cores.indices.contains($0.id) && snapshot.cores[$0.id]>=0 ? snapshot.cores[$0.id] : nil}
    let average=loads.isEmpty ? -1 : loads.reduce(0,+)/Double(loads.count)
    label("\(group.name) · \(group.cores.count) jader",card.minX+16,card.minY+12,13,theme.ink,.semibold)
    label((snapshot.traceAvailable && values.contains{$0.unknown>0.01} ? "≥" : "")+pct(average),card.maxX-100,card.minY+12,12,accent,.semibold,width:85)
    let cols=12,w=(card.width-32-11*5)/12
    for (i,info) in group.cores.enumerated(){coreBar(info,NSRect(x:card.minX+16+CGFloat(i%cols)*(w+5),y:card.minY+42+CGFloat(i/cols)*58,width:w,height:51))}
   }
  }
 }
 private func table(_ r:NSRect,compact:Bool=false) {
  card(r);cardTitle("PROCESY",r)
  label("\(rows.count) · řazení po 5 s\((hover || state.freeze) ? " · podrženo" : "")",r.minX+120,r.minY+12,10,theme.muted,width:r.width-135)
  let nameX=r.minX+16,liveX=r.minX+r.width*0.40,rollX=r.minX+r.width*0.53,sparkX=r.minX+r.width*0.68,pidX=r.maxX-70
  let headers:[(String,CGFloat,CGFloat,ProcessSort)] = compact ? [("Proces",nameX,r.width*0.50,.name),(snapshot.traceAvailable ? "\(state.seconds) s" : "CPU 1 s",r.maxX-88,75,.rolling)] : [("Proces",nameX,r.width*0.37,.name),(snapshot.traceAvailable ? "Živě¹" : "CPU 1 s¹",liveX,105,.live),("\(state.seconds) s¹",rollX,110,.rolling),("PID",pidX,60,.pid)]
  for (title,x,w,sort) in headers {
   let suffix=(!snapshot.traceAvailable && state.sort == .rolling ? ProcessSort.live : state.sort)==sort ? (state.ascending ? " ↑" : " ↓") : ""
   label(title+suffix,x,r.minY+39,11,theme.muted,.semibold,width:w)
   headerHits.append((NSRect(x:x,y:r.minY+34,width:w,height:25),sort))
  }
  if !compact {label("Známý čas · 60 s",sparkX,r.minY+39,11,theme.muted,.semibold,width:150)}
  let top=r.minY+66,rowHeight:CGFloat=24,count=max(0,Int((r.height-88)/rowHeight));visibleRows=max(1,count)
  let start=min(scrollOffset,max(0,rows.count-count))
  for (i,row) in rows.dropFirst(start).prefix(count).enumerated() {
   let y=top+CGFloat(i)*rowHeight,hit=NSRect(x:r.minX+8,y:y-1,width:r.width-16,height:23)
   if state.process==row.key{box(hit,theme.selection,5)}
   box(NSRect(x:nameX,y:y+5,width:8,height:8),processPalette[row.color],4)
   label(row.name,nameX+16,y,12,theme.ink,.medium,width:compact ? r.width-130 : r.width*0.35-22)
   if compact {label(row.hasRolling ? (snapshot.rolling.attributionCoverage<0.9999 ? "≥" : "")+String(format:"%.2f",row.rollingCores) : String(format:"%.2f",row.liveCores),r.maxX-88,y,12,processPalette[row.color],.semibold,width:75)}
   else {
    label((snapshot.traceAvailable && snapshot.rolling.attributionCoverage<0.9999 ? "≥" : "")+String(format:"%.2f",row.liveCores),liveX,y,12,theme.ink,width:90)
    label(row.hasRolling ? (snapshot.rolling.attributionCoverage<0.9999 ? "≥" : "")+String(format:"%.2f",row.rollingCores) : "—",rollX,y,12,processPalette[row.color],.semibold,width:90)
    sparkline(row.spark,in:NSRect(x:sparkX,y:y+2,width:pidX-sparkX-14,height:17),color:processPalette[row.color],track:theme.track)
    label("\(row.key.pid)",pidX,y,11,theme.muted,width:60)
   }
   rowHits.append((hit,row.key,row.name))
  }
  if rows.isEmpty {label(snapshot.traceAvailable ? "Sbírám první interval…" : snapshot.traceStatus,nameX,top+12,12,theme.muted,width:r.width-35)}
  label(compact ? "Klikni na proces · kolečko posouvá" : "¹ Jádra: 1,00 = 100 % jednoho jádra · grafy mají vlastní škálu · ≥ = známé minimum · kliknutí zvýrazní proces.",nameX,r.maxY-20,10,theme.muted,width:r.width-30)
 }
 private func sensorHistory(_ r:NSRect,temperature:Bool) {
  let bins=snapshot.history,w=(r.width-29*3)/30
  for i in 0..<30 {
   let rect=NSRect(x:r.minX+CGFloat(i)*(w+3),y:r.minY,width:w,height:r.height);box(rect,theme.track,1)
   let index=i-(30-bins.count);guard bins.indices.contains(index) else{continue}
   let value=temperature ? bins[index].temp.map{($0-40)/60*100} : bins[index].gpuAverage
   if let value{let h=max(1,r.height*CGFloat(min(100,max(0,value)))/100);box(NSRect(x:rect.minX,y:rect.maxY-h,width:w,height:h),temperature ? temperatureColor : gpuColor,1)}
  }
 }
 private func detail(_ r:NSRect) {
  guard coreID != nil else{return};card(r);detailBody(r)
 }
 fileprivate func detailBody(_ r:NSRect) {
  guard let coreID else{return}
  let historical=selectedHistory.flatMap{id in snapshot.history.first{$0.id==id}}
  let title=historical.map{_ in "Jádro \(coreID+1) · historický interval 10 s"} ?? (snapshot.traceAvailable ? "Jádro \(coreID+1) · \(state.seconds) s rolling" : "Jádro \(coreID+1) · rozpad nedostupný")
  label(title,r.minX+16,r.minY+12,17,theme.ink,.semibold)
  label(historical.map{$0.restored ? "Obnoveno po restartu aplikace · rozpad procesů se neukládá" : $0.compacted ? String(format:"Pokrytí %.2f / 10 s · podíl celé kapacity jádra",$0.traceCovered) : "Interval ještě není uzavřený · historický rozpad zatím není dostupný"} ?? (snapshot.traceAvailable ? String(format:"Časové pokrytí %.1f %% · podíl celé kapacity jádra",snapshot.rolling.coverage*100) : "Aktuální rozpad není dostupný. Historie zůstává k dispozici."),r.minX+16,r.minY+42,11,theme.muted)
  var entries:[BreakdownRow]
  let denominator:Double
  if let historical,historical.attribution.indices.contains(coreID){entries=historical.attribution[coreID].values.sorted{$0.ns>$1.ns};denominator=10}
  else{entries=snapshot.traceAvailable && snapshot.selectedCore==coreID ? snapshot.rolling.selectedRows : [];denominator=snapshot.rolling.spanSeconds}
  if entries.count>9 {
   let categories=entries.filter{$0.kind != "application" && $0.kind != "other"}
   let apps=entries.filter{$0.kind=="application"},count=max(0,8-categories.count)
   var rest=entries.filter{$0.kind=="other"}.reduce(UInt64(0)){$0+$1.ns}
   rest += apps.dropFirst(count).reduce(UInt64(0)){$0+$1.ns}
   entries=categories+Array(apps.prefix(count))
   if rest>0 {let key=OwnerKey(pid:-2,task:0,kind:"other");entries.append(BreakdownRow(id:key,pid:-2,name:"Ostatní procesy",kind:"other",ns:rest))}
   entries.sort{$0.ns>$1.ns}
  }
  for (i,row) in entries.prefix(9).enumerated() {
   let y=r.minY+75+CGFloat(i)*26,p=Double(row.ns)/max(1,denominator*1e9)*100
   let color=row.kind=="application" ? processPalette[processColor(row.id,name:row.name)] : theme.muted
   let name=["idle":"Nečinnost","system":"Systém","interrupt":"Přerušení","unattributed":"Nepřiřazeno"][row.kind] ?? row.name
   label(name+(row.pid>0 ? " · \(row.pid)" : ""),r.minX+16,y,12,theme.ink,width:r.width*0.52)
   meter(p,NSRect(x:r.minX+r.width*0.55,y:y+5,width:r.width*0.25,height:8),color:color)
   label(pct(p),r.maxX-85,y,12,color,.semibold,width:70)
   if row.kind=="application"{rowHits.append((NSRect(x:r.minX+8,y:y,width:r.width-16,height:24),row.id,row.name))}
  }
  let bins=snapshot.history,w=(r.width-32-29*3)/30,graph=NSRect(x:r.minX+16,y:r.maxY-58,width:r.width-32,height:32)
  for i in 0..<30 {
   let rect=NSRect(x:graph.minX+CGFloat(i)*(w+3),y:graph.minY,width:w,height:graph.height);box(rect,theme.track,1)
   let index=i-(30-bins.count);guard bins.indices.contains(index) else{continue};let b=bins[index]
   if let load=b.load(coreID){let h=max(1,rect.height*CGFloat(max(0,min(100,load)))/100);box(NSRect(x:rect.minX,y:rect.maxY-h,width:w,height:h),accent,1)}
   historyHits.append((rect,b.id))
   if selectedHistory==b.id{theme.ink.setStroke();NSBezierPath(rect:rect.insetBy(dx:-1,dy:-1)).stroke()}
  }
  label("Historie CPU čítačů · 10 s / sloupec · kliknutím vybereš rozpad",r.minX+16,r.maxY-22,10,theme.muted,width:r.width-32)

 }
 // One raster; it is dropped while the panel is hidden or covered (releaseRasters).
 private var raster:CGContext?
 private var rasterSize=NSSize.zero
 private var rasterScale:CGFloat=0
 override var wantsUpdateLayer:Bool {true}
 /// Frees the raster while the window is closed or hidden.
 func releaseRasters(){raster=nil;layer?.contents=nil}
 func renderedImage()->CGImage? {
  // The main window scales its layout (ZoomView); render at the on-screen pixel density.
  let zoom=max(0.25,abs(convert(NSSize(width:1,height:1),to:nil).width))
  let scale=(window?.backingScaleFactor ?? 2)*(window == nil ? 1:zoom)
  if raster==nil || rasterSize != bounds.size || rasterScale != scale {
   rasterSize=bounds.size;rasterScale=scale
   raster=CGContext(data:nil,width:Int(bounds.width*scale),height:Int(bounds.height*scale),bitsPerComponent:8,bytesPerRow:0,space:CGColorSpace(name:CGColorSpace.sRGB)!,bitmapInfo:CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)
  }
  guard let raster else{return nil}
  raster.saveGState();raster.translateBy(x:0,y:bounds.height*scale);raster.scaleBy(x:scale,y:-scale)
  NSGraphicsContext.saveGraphicsState();NSGraphicsContext.current=NSGraphicsContext(cgContext:raster,flipped:true)
  render()
  NSGraphicsContext.restoreGraphicsState();raster.restoreGState()
  return raster.makeImage()
 }
 override func viewDidChangeBackingProperties(){super.viewDidChangeBackingProperties();needsDisplay=true}
 override func viewDidChangeEffectiveAppearance(){super.viewDidChangeEffectiveAppearance();needsDisplay=true}
 override func updateLayer(){
  let cpu=thermo_thread_cpu_ns();defer{lastCPUms=Double(thermo_thread_cpu_ns()-cpu)/1e6}
  guard window?.isVisible==true,window?.occlusionState.contains(.visible)==true else{releaseRasters();return}
  guard let image=renderedImage() else{return}
  CATransaction.begin();CATransaction.setDisableActions(true)
  layer?.contentsScale=rasterScale;layer?.contents=image
  CATransaction.commit()
 }
 private func render() {
  rowHits=[];coreHits=[];headerHits=[];historyHits=[];cardRects=[]
  resolveSelectedColor()
  let t=theme
  if glass{NSGraphicsContext.current?.cgContext.clear(bounds)}else{t.background.setFill();bounds.fill()}
  defer{onCards?(cardRects)}
  switch kind {
  case .dashboard:dashboard()
  case .cpu:card(bounds.insetBy(dx:1,dy:1));label(snapshot.traceAvailable ? "CPU · \(state.seconds) s rolling" : "CPU · nyní (čítače)",14,38,12,t.ink,.semibold);groups(NSRect(x:0,y:61,width:bounds.width,height:bounds.height-64),compact:true)
  case .gpu:
   metrics(NSRect(x:0,y:30,width:bounds.width,height:130),type:.gpu)
   sensorHistory(NSRect(x:16,y:170,width:bounds.width-32,height:45),temperature:false)
   label("GPU 0–100 % · 10 s / sloupec",16,220,10,t.muted)
   if bounds.height>270{label("Vytížení jednotlivých GPU jader: zdroj není dostupný",16,255,11,t.muted,width:bounds.width-32);label("Teplota GPU: \(temp(snapshot.hardware.gpu_temp))",16,282,12,t.muted,width:bounds.width-32)}
  case .temperature:
   metrics(NSRect(x:0,y:30,width:bounds.width,height:130),type:.temperature)
   sensorHistory(NSRect(x:16,y:170,width:bounds.width-32,height:45),temperature:true)
   label("Teplota 40–100 °C · 10 s / sloupec",16,220,10,t.muted)
  case .power:
   card(bounds.insetBy(dx:1,dy:1));label(powerTitle(snapshot.power),20,46,18,t.ink,.semibold)
   if let p=snapshot.power{
    label(p.values.map{String(format:"%.1f W",$0.total)} ?? "—",20,87,44,t.ink,.semibold)
    if let v=p.values{label(String(format:"CPU %.1f W     GPU %.1f W",v.cpu,v.gpu)+(p.showsANE ? String(format:"     ANE %.1f W",v.ane):""),20,148,14,t.muted)}
    let graph=NSRect(x:50,y:207,width:bounds.width-70,height:100),limit=max(10,ceil((p.history.compactMap{$0.values?.total}.max() ?? 10)/10)*10),step=graph.width/30
    for (index,b) in p.history.suffix(30).enumerated(){guard let v=b.values else{continue};var y=graph.maxY;for (w,c) in [(v.cpu,accent),(v.gpu,gpuColor),(v.ane,processPalette[0])]{let h=graph.height*CGFloat(w/limit);y-=h;box(NSRect(x:graph.minX+CGFloat(index)*step,y:y,width:max(1,step-2),height:h),c,0)}}
    label(String(format:"%.0f W",limit),10,201,10,t.muted,width:45);label("0",28,294,10,t.muted,width:20);label("−5 min",50,313,10,t.muted);label(L.language=="en" ? "now":"teď",bounds.width-50,313,10,t.muted,width:40)
    let age=(p.ageSeconds ?? .infinity)+(snapshot.remoteAge ?? 0)
    label((p.showsANE ? "CPU + GPU + ANE":"CPU + GPU")+tr(" · průměr 5 s · 10 s / sloupec"," · 5 s average · 10 s per bar"),20,345,11,t.muted,width:bounds.width-40)
    label(age.isFinite ? String(format:L.language=="en" ? "Source age %.1f s · %.1f / 5 s coverage":"Stáří zdroje %.1f s · pokrytí %.1f / 5 s",age,p.coveredSeconds) : (L.language=="en" ? "Waiting for the power source":"Čekání na zdroj příkonu"),20,365,10,t.muted,width:bounds.width-40)
   }else{label(L.language=="en" ? "Power data unavailable on this host.":"Hostitel zatím neposkytuje data příkonu.",20,110,14,t.muted,width:bounds.width-40)}
  case .processes:table(NSRect(x:0,y:30,width:bounds.width,height:bounds.height-30),compact:true)
  case .core:detail(NSRect(x:0,y:30,width:bounds.width,height:bounds.height-30))
  }
 }
 override func menu(for event:NSEvent)->NSMenu? {
  let p=convert(event.locationInWindow,from:nil)
  // Inside the core bubble only its own rows count, as for a click.
  let inBubble=kind == .dashboard && coreID != nil && bubbleRect?.contains(p)==true
  guard let hit=(inBubble ? bubbleRowHits:rowHits).first(where:{$0.0.contains(p)}) else{return nil}
  lastInteraction=thermo_now_ns()
  return onProcessMenu?(hit.1,hit.2,hit.0)
 }
 override func mouseDown(with event:NSEvent) {
  if event.modifierFlags.contains(.control),let menu=menu(for:event){NSMenu.popUpContextMenu(menu,with:event,for:self);return}
  let p=convert(event.locationInWindow,from:nil);lastInteraction=thermo_now_ns()
  if kind == .dashboard,coreID != nil,let bubble=bubbleRect,bubble.contains(p){
   // The bubble covers the dashboard: only its own controls react.
   if let close=bubbleClose,close.contains(p){closeBubble()}
   else if let live=bubbleLive,live.contains(p){showLive()}
   else if let hit=historyHits.first(where:{$0.0.contains(p)}){selectedHistory=hit.1;needsDisplay=true}
   else if let hit=bubbleRowHits.first(where:{$0.0.contains(p)}){state.select(hit.1,name:hit.2);needsDisplay=true}
   return
  }
  if let hit=coreHits.first(where:{$0.0.contains(p)}) {if kind == .dashboard && coreID==hit.1{closeBubble()}else{if kind == .dashboard{selectedHistory=nil};onCore?(hit.1)}}
  else if let hit=historyHits.first(where:{$0.0.contains(p)}){selectedHistory=hit.1;needsDisplay=true}
  else if let hit=headerHits.first(where:{$0.0.contains(p)}) {
   if state.sort==hit.1{state.ascending.toggle()}else{state.sort=hit.1;state.ascending=hit.1 == .name || hit.1 == .pid}
   onSort?(hit.1);state.onChange?();update(snapshot)
  } else if let hit=rowHits.first(where:{$0.0.contains(p)}) {state.select(hit.1,name:hit.2);needsDisplay=true}
  else if kind != .dashboard {window?.performDrag(with:event)}
 }
 override func scrollWheel(with event:NSEvent) {
  let p=convert(event.locationInWindow,from:nil)
  if kind == .dashboard,diskScrollMax>0,disksRect.contains(p){
   scrollRemainder += Double(event.scrollingDeltaY)/(event.hasPreciseScrollingDeltas ? 24 : 1)
   let delta=Int(scrollRemainder);scrollRemainder -= Double(delta)
   diskScroll=max(0,min(diskScrollMax,diskScroll-delta));needsDisplay=true;return
  }
  guard kind == .processes || (kind == .dashboard && tableRect.contains(p)) else{super.scrollWheel(with:event);return}
  scrollRemainder += Double(event.scrollingDeltaY)/(event.hasPreciseScrollingDeltas ? 12 : 1)
  let delta=Int(scrollRemainder);scrollRemainder -= Double(delta)
  scrollOffset=max(0,min(max(0,rows.count-visibleRows),scrollOffset-delta));lastInteraction=thermo_now_ns();needsDisplay=true
 }
}

// MARK: - 0.8 dashboard (Docs/DATA-0.8.md, mockup "Thermo 0.8 — návrh redesignu")
// Columns CPU | GPU | Paměť + Disky, then cores, GPU consumers and the process table.
// GPU = compute only; Paměť = all unified memory including what the GPU holds.
let cpuTint=NSColor(deviceRed:1.00,green:0.62,blue:0.42,alpha:1)      // Home Hub peach
let gpuTint=NSColor(deviceRed:0.72,green:0.61,blue:1.00,alpha:1)      // lavender
let memTint=NSColor(deviceRed:0.31,green:0.82,blue:0.77,alpha:1)      // teal
let okTint=NSColor(deviceRed:0.29,green:0.87,blue:0.50,alpha:1)
let warnTint=NSColor(deviceRed:0.98,green:0.80,blue:0.08,alpha:1)
let badTint=NSColor(deviceRed:0.97,green:0.44,blue:0.44,alpha:1)
func loadTint(_ p:Double)->NSColor{p>85 ? badTint : p>60 ? warnTint : okTint}
func tempTint(_ c:Double)->NSColor{c>80 ? badTint : c>60 ? warnTint : okTint}
func tr(_ cs:String,_ en:String)->String{L.language=="en" ? en:cs}
/// A Mac's powermetrics estimate keeps its wording; a Windows or Linux host's source is shown as it names it.
func powerTitle(_ p:PowerSnapshot?)->String {
 guard let p,!p.isAppleEstimate else{return tr("Příkon čipu · odhad","Chip power · estimate")}
 return tr("Příkon","Power")+" · \(p.source) · "+(p.estimated ? tr("odhad","estimate"):tr("měřeno","measured"))
}
func gib(_ b:UInt64?)->String{guard let b else{return "—"};let g=Double(b)/1073741824;return g>=99.5 ? String(format:"%.0f GB",g) : String(format:"%.1f GB",g)}
func bytesTB(_ b:UInt64)->String{let v=Double(b);return v>=1e12 ? String(format:"%.2f TB",v/1e12) : String(format:"%.0f GB",v/1e9)}
func textWidth(_ s:String,_ size:CGFloat,_ weight:NSFont.Weight = .regular)->CGFloat{(s as NSString).size(withAttributes:[.font:NSFont.systemFont(ofSize:size,weight:weight)]).width}

extension MonitorCanvas {
 static let dashboardSize=NSSize(width:1200,height:992)
 private var local:Bool{snapshot.remoteAge==nil}
 private var window_s:Int{local ? state.seconds : 5}

 fileprivate func dashboard(){
  let t=theme
  // Subtitle: what this host is.
  let groups=snapshot.topology.groups
  var parts=[snapshot.hostName]
  if !groups.isEmpty{parts.append("\(snapshot.topology.cores.count) CPU ("+groups.map{"\($0.cores.count) \($0.name)"}.joined(separator:" + ")+")")}
  if let g=snapshot.topology.gpuCores{parts.append("\(g) GPU")}
  if snapshot.hardware.memory_total>0{parts.append(tr("\(gib(snapshot.hardware.memory_total)) sjednocené paměti","\(gib(snapshot.hardware.memory_total)) unified memory"))}
  parts.append(tr("měření \(snapshot.sampleHz) Hz","sampling \(snapshot.sampleHz) Hz"))
  if let f=focus{
   // Focus banner: the CPU/GPU/Memory/Cores cards show only the selected process.
   let text=tr("Zobrazen jen proces ","Showing only process ")+f.name+" · PID \(f.key.pid) · "+tr("klik na řádek znovu nebo „Všechny procesy“ = celý Mac","click the row again or “All processes” = whole Mac")
   box(NSRect(x:20,y:57,width:10,height:10),processPalette[f.color],5)
   label(text,36,55,12,t.ink,.semibold,width:800)
  }else if let notice=state.notice,ContinuousTime.now<notice.until{label(notice.text,20,56,12,t.ink,.semibold,width:820)}
  else{label(parts.joined(separator:" · "),20,58,11,t.muted,width:820)}
  if let age=snapshot.remoteAge{label("\(snapshot.sourceStatus) · \(tr("stáří","age")) \(String(format:"%.1f",age)) s",850,58,11,age>2 ? .systemOrange:t.muted,width:330,alignRight:true)}
  refreshBigNumbers()
  // Resizable window (ZoomView): extra logical height first lets the second row grow until every disk
  // has a full row, the rest goes to the process table. Since 0.10 the disks take the slot of the former
  // "GPU · who uses it" card (the process table has a sortable GPU column) and Memory spans both rows.
  let extra=max(0,bounds.height-Self.dashboardSize.height)
  let disks=snapshot.disks.count,diskRows=disks<=4 ? disks:(disks+1)/2
  let grow=min(extra,max(0,44+6+CGFloat(diskRows)*DiskLayout.fullRow-276));rowGrow=grow
  if let f=focus{
   cpuFocusCard(NSRect(x:20,y:84,width:368,height:284),f)
   gpuFocusCard(NSRect(x:416,y:84,width:368,height:284),f)
   memoryFocusCard(NSRect(x:812,y:84,width:368,height:572+grow),f)
  }else{
  cpuCard(NSRect(x:20,y:84,width:368,height:284))
  gpuCard(NSRect(x:416,y:84,width:368,height:284))
  memoryCard(NSRect(x:812,y:84,width:368,height:572+grow))
  }
  coresCard(NSRect(x:20,y:380,width:368,height:276+grow))
  disksCard(NSRect(x:416,y:380,width:368,height:276+grow))
  tableRect=NSRect(x:20,y:668+grow,width:1160,height:276+extra-grow)
  processTable(tableRect)
  footer(954+extra)
  if let coreID{coreBubble(coreID)}else{bubbleClose=nil;bubbleRect=nil;bubbleLive=nil;bubbleRowHits=[]}
 }

 /// Big numbers are averages over the selected window and refresh at most every 5 s.
 private func refreshBigNumbers(){
  let now=snapshot.time,refresh=UInt64(min(5,max(1,window_s)))*1_000_000_000
  let cpu=snapshot.traceAvailable ? snapshot.rolling.cpu : snapshot.cpu
  if bigCPU<0 || bigSeconds != window_s || now>=bigAt+refresh || now<bigAt{bigCPU=cpu;bigGPU=snapshot.gpuRolling;bigAt=now;bigSeconds=window_s}
 }

 private func pill(_ text:String,right:CGFloat,_ y:CGFloat,_ color:NSColor)->CGFloat{
  let color=theme.dark ? color : (color.blended(withFraction:0.45,of:.black) ?? color)
  let w=textWidth(text,11,.semibold)+18,r=NSRect(x:right-w,y:y,width:w,height:20)
  box(r,color.withAlphaComponent(0.16),10)
  color.withAlphaComponent(0.55).setStroke();let path=NSBezierPath(roundedRect:r.insetBy(dx:0.5,dy:0.5),xRadius:9.5,yRadius:9.5);path.lineWidth=1;path.stroke()
  label(text,r.minX+9,y+3,11,color,.semibold,width:w);return r.minX
 }
 private func header(_ title:String,_ r:NSRect,temp:Double?,watts:Double?){
  label(title,r.minX+18,r.minY+16,12,theme.muted,.semibold,width:120)
  var right=r.maxX-16
  if let watts,watts.isFinite{let s=String(format:"%.1f W",watts);label(s,right-textWidth(s,11)-2,r.minY+19,11,theme.muted,width:70);right-=textWidth(s,11)+12}
  if let temp,temp.isFinite{_=pill(String(format:"%.0f °C",temp),right:right,r.minY+16,tempTint(temp))}
 }
 private func ring(_ c:NSPoint,_ radius:CGFloat,_ value:Double,_ color:NSColor,caption:String?){
  let lw:CGFloat=9
  let track=NSBezierPath();track.appendArc(withCenter:c,radius:radius,startAngle:0,endAngle:360);track.lineWidth=lw;theme.track.setStroke();track.stroke()
  if value.isFinite && value>0{
   let arc=NSBezierPath();arc.appendArc(withCenter:c,radius:radius,startAngle:-90,endAngle:-90+360*CGFloat(min(100,value))/100,clockwise:false)
   arc.lineWidth=lw;arc.lineCapStyle = .round;color.setStroke();arc.stroke()
  }
  let text=value.isFinite && value>=0 ? String(format:"%.0f",value) : "—"
  let w=textWidth(text,24,.semibold);label(text,c.x-w/2-5,c.y-15,24,theme.ink,.semibold,width:w+4);label("%",c.x+w/2-3,c.y-3,10,theme.muted,width:14)
  if let caption{let cw=textWidth(caption,9,.semibold);label(caption,c.x-cw/2,c.y+radius+8,9,theme.muted,.semibold,width:cw+4)}
 }
 private func bigValue(_ v:Double,_ x:CGFloat,_ y:CGFloat,ge:Bool=false){
  let text=(ge ? "≥" : "")+(v.isFinite && v>=0 ? String(format:"%.0f",v) : "—")
  label(text,x,y,46,theme.ink,.semibold,width:200)
  label("%",x+textWidth(text,46,.semibold)+4,y+32,14,theme.muted,width:20)
 }
 /// 10-minute line chart from trend points (plotted by time, not by index).
 private func trendChart(_ r:NSRect,_ values:[(Double,Double?)],peak:[(Double,Double?)]?,color:NSColor,maximum:Double,ticks:[Double],tickText:(Double)->String,limit:Double?=nil,limitText:String?=nil,extra:[([(Double,Double?)],NSColor,Bool)]=[]){
  let t=theme,plot=NSRect(x:r.minX+30,y:r.minY,width:r.width-30,height:r.height-18)
  for tick in ticks{let y=plot.maxY-plot.height*CGFloat(tick/maximum);box(NSRect(x:plot.minX,y:y,width:plot.width,height:0.5),t.track,0);label(tickText(tick),r.minX,y-7,9,t.muted,width:28)}
  let end=(snapshot.trends.last?.t ?? Date().timeIntervalSince1970)+10,start=end-600
  func pts(_ series:[(Double,Double?)])->[NSPoint]{series.compactMap{tt,v in v.map{NSPoint(x:plot.minX+plot.width*CGFloat((tt+5-start)/600),y:plot.maxY-plot.height*CGFloat(min(maximum,max(0,$0))/maximum))}}}
  func stroke(_ p:[NSPoint],_ c:NSColor,dashed:Bool,width:CGFloat=1.6){guard p.count>1 else{return};let path=NSBezierPath();path.move(to:p[0]);p.dropFirst().forEach{path.line(to:$0)};path.lineWidth=width;path.lineJoinStyle = .round;if dashed{path.setLineDash([3,3],count:2,phase:0)};c.setStroke();path.stroke()}
  let main=pts(values)
  if main.count>1{let fill=NSBezierPath();fill.move(to:NSPoint(x:main[0].x,y:plot.maxY));main.forEach{fill.line(to:$0)};fill.line(to:NSPoint(x:main.last!.x,y:plot.maxY));fill.close();color.withAlphaComponent(0.16).setFill();fill.fill()}
  if let limit{let y=plot.maxY-plot.height*CGFloat(min(maximum,limit)/maximum);let p=NSBezierPath();p.move(to:NSPoint(x:plot.minX,y:y));p.line(to:NSPoint(x:plot.maxX,y:y));p.setLineDash([2,3],count:2,phase:0);p.lineWidth=1;t.muted.setStroke();p.stroke();if let limitText{label(limitText,plot.minX+6,y-15,9,t.muted,width:160)}}
  if let peak{stroke(pts(peak),color.withAlphaComponent(0.55),dashed:true,width:1)}
  for (series,c,dashed) in extra{stroke(pts(series),c,dashed:dashed)}
  stroke(main,color,dashed:false)
  if main.isEmpty{label(tr("Sbírám první body grafu…","Collecting the first chart points…"),plot.minX+10,plot.midY-8,11,t.muted,width:plot.width-20)}
  label(tr("−10 min","−10 min"),plot.minX,plot.maxY+4,9,t.muted,width:60);label("−5 min",plot.midX-16,plot.maxY+4,9,t.muted,width:60);label(tr("teď","now"),plot.maxX-30,plot.maxY+4,9,t.muted,width:30,alignRight:true)
 }
 private func legend(_ items:[(String,NSColor,Bool)],_ x:CGFloat,_ y:CGFloat){
  var cx=x
  for (text,c,dashed) in items{
   if dashed{for i in 0..<3{box(NSRect(x:cx+CGFloat(i)*5,y:y+7,width:3,height:1.5),c,0)}}else{box(NSRect(x:cx,y:y+6,width:13,height:2.5),c,1)}
   label(text,cx+18,y,10,theme.muted,width:200);cx+=textWidth(text,10)+34
  }
 }

 private func cpuCard(_ r:NSRect){
  card(r);let t=theme
  header("CPU",r,temp:snapshot.hardware.cpu_temp,watts:snapshot.power?.values?.cpu)
  bigValue(bigCPU,r.minX+18,r.minY+40,ge:snapshot.traceAvailable && snapshot.rolling.attributionCoverage<0.9999)
  label(snapshot.traceAvailable ? tr("průměr \(window_s) s","average \(window_s) s") : tr("teď · čítače CPU","now · CPU counters"),r.minX+18,r.minY+100,11,t.muted,width:200)
  let peak=(snapshot.traceAvailable ? snapshot.rolling.cores.map(\.busy).max() : snapshot.cores.max()) ?? -1
  label(tr("Nejvyšší jádro ","Busiest core ")+pct(peak),r.minX+18,r.minY+122,12,t.ink,.medium,width:220)
  let g=snapshot.topology.groups
  label("\(snapshot.topology.cores.count) "+tr("jader","cores")+(g.isEmpty ? "" : " · "+g.map{"\($0.cores.count) \($0.name)"}.joined(separator:" + ")),r.minX+18,r.minY+142,11,t.muted,width:240)
  ring(NSPoint(x:r.maxX-70,y:r.minY+96),38,snapshot.cpu,loadTint(snapshot.cpu),caption:tr("TEĎ","NOW"))
  let pts=snapshot.trends.map{($0.t,$0.cpu)},peaks=snapshot.trends.map{($0.t,$0.cpuPeak)}
  trendChart(NSRect(x:r.minX+14,y:r.minY+166,width:r.width-30,height:88),pts,peak:peaks,color:cpuTint,maximum:100,ticks:[0,50,100],tickText:{String(format:"%.0f",$0)})
  legend([(tr("průměr (bod 10 s)","average (10 s point)"),cpuTint,false),(tr("špička 1 s","1 s peak"),cpuTint.withAlphaComponent(0.6),true)],r.minX+44,r.maxY-24)
 }
 private func gpuCard(_ r:NSRect){
  card(r);let t=theme
  header("GPU",r,temp:snapshot.hardware.gpu_temp,watts:snapshot.power?.values?.gpu)
  bigValue(bigGPU,r.minX+18,r.minY+40)
  label(tr("průměr \(window_s) s","average \(window_s) s"),r.minX+18,r.minY+100,11,t.muted,width:200)
  let peak=snapshot.trends.suffix(1).compactMap(\.gpuPeak).first
  label(tr("Nejvyšší 1 s ","Peak 1 s ")+(peak.map(pct) ?? "—"),r.minX+18,r.minY+122,12,t.ink,.medium,width:220)
  // Unified memory the GPU driver holds (allocated) and the part of it in use; not the compute load above.
  let m=snapshot.memoryBreakdown
  let held=m?.gpuHeld.map{tr("drží ","holds ")+gib($0)+(m?.gpuActive.map{" ("+gib($0)+tr(" aktivně"," active")+")"} ?? "")}
  label([snapshot.topology.gpuCores.map{"\($0) "+tr("jader","cores")},held].compactMap{$0}.joined(separator:" · "),r.minX+18,r.minY+142,11,t.muted,width:255)
  ring(NSPoint(x:r.maxX-70,y:r.minY+96),38,snapshot.hardware.gpu_percent,loadTint(snapshot.hardware.gpu_percent),caption:tr("TEĎ","NOW"))
  trendChart(NSRect(x:r.minX+14,y:r.minY+166,width:r.width-30,height:88),snapshot.trends.map{($0.t,$0.gpu)},peak:snapshot.trends.map{($0.t,$0.gpuPeak)},color:gpuTint,maximum:100,ticks:[0,50,100],tickText:{String(format:"%.0f",$0)})
  legend([(tr("průměr (bod 10 s)","average (10 s point)"),gpuTint,false),(tr("špička 1 s","1 s peak"),gpuTint.withAlphaComponent(0.6),true)],r.minX+44,r.maxY-24)
 }
 private func memoryCard(_ r:NSRect){
  card(r);let t=theme
  let m=snapshot.memoryBreakdown
  let total=m?.total ?? snapshot.hardware.memory_total,used=m?.used ?? snapshot.hardware.memory_used
  label(tr("PAMĚŤ","MEMORY"),r.minX+18,r.minY+16,12,t.muted,.semibold,width:120)
  var right=r.maxX-16
  if snapshot.hardware.memory_temp.isFinite{right=pill("RAM "+String(format:"%.0f °C",snapshot.hardware.memory_temp),right:right,r.minY+16,tempTint(snapshot.hardware.memory_temp))-6}
  if let p=m?.pressure{let names=[tr("tlak normální","pressure normal"),tr("tlak zvýšený","pressure elevated"),tr("tlak kritický","pressure critical")];_=pill(names[min(2,max(0,p))],right:right,r.minY+16,[okTint,warnTint,badTint][min(2,max(0,p))])}
  let share=total>0 ? Double(used)/Double(total)*100 : -1
  // Ring: used GB inside, colored by share of physical memory.
  let c=NSPoint(x:r.minX+78,y:r.minY+108),radius:CGFloat=50
  let track=NSBezierPath();track.appendArc(withCenter:c,radius:radius,startAngle:0,endAngle:360);track.lineWidth=10;t.track.setStroke();track.stroke()
  if share>0{
   var start:CGFloat = -90
   let held=Double(m?.gpuHeld ?? 0),apps=Double(used)-held
   for (part,color) in [(held,gpuTint),(max(0,apps),memTint)] where part>0 && total>0{
    let sweep=360*CGFloat(part/Double(total));let arc=NSBezierPath();arc.appendArc(withCenter:c,radius:radius,startAngle:start,endAngle:start+sweep,clockwise:false);arc.lineWidth=10;color.setStroke();arc.stroke();start+=sweep
   }
  }
  let usedText=String(format:"%.0f",Double(used)/1073741824);let w=textWidth(usedText,24,.semibold)
  label(usedText,c.x-w/2-8,c.y-15,24,t.ink,.semibold,width:w+4);label("GB",c.x+w/2-6,c.y-3,10,t.muted,width:20)
  label(share>=0 ? String(format:tr("%.0f %% z %@","%.0f %% of %@"),share,gib(total)) : "—",r.minX+30,r.minY+172,11,t.muted,width:120)
  // Answers: how much is used, what the GPU holds, what is left.
  let rows:[(String,String,NSColor,CGFloat)]=[
   (tr("obsazeno","used"),gib(used),t.ink,0),(tr("GPU drží","GPU holds"),gib(m?.gpuHeld),gpuTint,10),(tr("z toho aktivně","of which active"),gib(m?.gpuActive),t.muted,22),(tr("aplikace a systém","apps and system"),gib(m?.appsAndSystem),memTint,10),
   ("","",t.ink,0),(tr("k dispozici","available"),gib(total>used ? total-used:0),t.ink,0),(tr("GPU ještě unese","GPU can still take"),gib(m?.gpuAvailable),t.ink,0),(tr("swap","swap"),gib(m?.swapUsed ?? (snapshot.hardware.swap_valid != 0 ? snapshot.hardware.swap_used:nil)),t.ink,0)]
  var y=r.minY+50
  for (name,value,color,indent) in rows{if name.isEmpty{y+=8;continue};label(name,r.minX+166+indent,y,12,color == t.ink ? t.muted:color,width:130);label(value,r.maxX-96,y,12,color == t.muted ? t.muted:t.ink,.semibold,width:80,alignRight:true);y+=20}
  // Stacked bar: GPU active | GPU idle | apps and system | free, with the GPU limit marker.
  let bar=NSRect(x:r.minX+18,y:r.minY+226,width:r.width-36,height:12);box(bar,t.track,4)
  if total>0{
   let held=m?.gpuHeld ?? 0,active=min(m?.gpuActive ?? 0,held),apps=used>held ? used-held:0
   var x=bar.minX
   for (part,color) in [(active,gpuTint),(held-active,gpuTint.withAlphaComponent(0.45)),(apps,memTint)] where part>0{let w=bar.width*CGFloat(Double(part)/Double(total));box(NSRect(x:x,y:bar.minY,width:w,height:bar.height),color,2);x+=w}
   if let limit=m?.gpuLimit{let lx=bar.minX+bar.width*CGFloat(Double(limit)/Double(total));box(NSRect(x:lx,y:bar.minY-4,width:1.5,height:bar.height+8),t.ink,0);label(tr("limit GPU ","GPU limit ")+gib(limit),max(bar.minX,lx-124),bar.minY-16,9,t.muted,width:120,alignRight:true)}
   label("0",bar.minX,bar.maxY+4,9,t.muted,width:20);label(gib(total),bar.maxX-60,bar.maxY+4,9,t.muted,width:60,alignRight:true)
  }
  legend([(tr("GPU aktivně","GPU active"),gpuTint,false),(tr("GPU nečinné","GPU idle"),gpuTint.withAlphaComponent(0.45),false),(tr("aplikace a systém","apps and system"),memTint,false)],r.minX+18,r.minY+258)
  let maxGB=max(1,Double(total)/1073741824)
  func gb(_ v:UInt64?)->Double?{v.map{Double($0)/1073741824}}
  // What "used" is made of on macOS: wired (kernel, cannot be paged out), compressed (the compressor;
  // grows under pressure, so it takes the pressure badge's color) and file cache (freed on demand).
  let pressure=m?.pressure ?? 0
  let parts:[(String,UInt64?,NSColor)]=[(tr("pevná (wired)","wired"),m?.wired,t.ink),(tr("komprimovaná","compressed"),m?.compressed,pressure>=2 ? badTint:pressure==1 ? warnTint:t.ink),(tr("mezipaměť souborů","file cache"),m?.cached,t.ink)]
  let partW=(r.width-36)/3
  for (i,(name,value,color)) in parts.enumerated(){
   let x=r.minX+18+CGFloat(i)*partW
   label(name,x,r.minY+284,10,t.muted,width:partW-6);label(gib(value),x,r.minY+298,13,color,.semibold,width:partW-6)
  }
  trendChart(NSRect(x:r.minX+14,y:r.minY+330,width:r.width-30,height:r.height-358),snapshot.trends.map{($0.t,gb($0.memoryUsed))},peak:nil,color:memTint,maximum:maxGB,ticks:[0,maxGB/2,maxGB],tickText:{String(format:"%.0f",$0)},limit:gb(m?.gpuLimit),limitText:m?.gpuLimit.map{tr("limit GPU ","GPU limit ")+gib($0)},extra:[(snapshot.trends.map{($0.t,gb($0.gpuHeld))},gpuTint,false),(snapshot.trends.map{($0.t,gb($0.gpuActive))},gpuTint.withAlphaComponent(0.7),true)])
  legend([(tr("obsazeno","used"),memTint,false),(tr("GPU drží","GPU holds"),gpuTint,false),(tr("GPU aktivně","GPU active"),gpuTint.withAlphaComponent(0.7),true)],r.minX+44,r.maxY-22)
  if m==nil && snapshot.remoteAge != nil{label(tr("Podrobnosti paměti pošle až Thermo 0.8 na hostiteli.","Memory details need Thermo 0.8 on the host."),r.minX+166,r.minY+200,10,t.muted,width:190)}
 }
 // MARK: Process focus (since 0.9): a selected process replaces the whole-Mac numbers in CPU, GPU and Memory.
 private var focus:ProcessFocus?{guard let key=state.process,let f=snapshot.focus,f.key==key else{return nil};return f}
 /// 1-2-5 ceiling for auto-scaled process charts.
 private func niceCeil(_ x:Double,minimum:Double)->Double{
  let v=max(minimum,x.isFinite ? x:minimum);let e=pow(10,floor(log10(v))),m=v/e
  return (m<=1 ? 1:m<=2 ? 2:m<=5 ? 5:10)*e
 }
 private func focusTitle(_ title:String,_ f:ProcessFocus,_ r:NSRect){
  let color=processPalette[f.color]
  box(NSRect(x:r.minX+18,y:r.minY+19,width:9,height:9),color,4.5)
  label(title+" · "+f.name,r.minX+33,r.minY+16,12,theme.ink,.semibold,width:r.width-150)
 }
 /// Short multi-line note: greedy word wrap into at most `lines` labels.
 private func wrapped(_ text:String,_ x:CGFloat,_ y:CGFloat,_ size:CGFloat,_ color:NSColor,width:CGFloat,lines:Int){
  var rows:[String]=[],current=""
  for word in L.text(text).split(separator:" "){
   let next=current.isEmpty ? String(word):current+" "+word
   if textWidth(next,size)>width && !current.isEmpty{rows.append(current);current=String(word)}else{current=next}
  }
  if !current.isEmpty{rows.append(current)}
  for (i,row) in rows.prefix(lines).enumerated(){label(row,x,y+CGFloat(i)*(size+4),size,color,width:width)}
 }
 private func cpuFocusCard(_ r:NSRect,_ f:ProcessFocus){
  card(r);let t=theme
  focusTitle("CPU",f,r)
  let cores=Double(max(1,snapshot.topology.cores.count > 0 ? snapshot.topology.cores.count:snapshot.cores.count))
  let average=f.rollingCores ?? f.liveCores
  let ge=snapshot.traceAvailable && snapshot.rolling.attributionCoverage<0.9999
  bigValue((average ?? -1)*100,r.minX+18,r.minY+40,ge:ge)
  label(f.rollingCores != nil ? tr("průměr \(window_s) s · 100 % = 1 jádro","average \(window_s) s · 100 % = 1 core") : tr("posledních 1 s · 100 % = 1 jádro","last 1 s · 100 % = 1 core"),r.minX+18,r.minY+100,11,t.muted,width:220)
  label(tr("Z celého CPU ","Of the whole CPU ")+(average.map{pct($0/cores*100)} ?? "—"),r.minX+18,r.minY+122,12,t.ink,.medium,width:220)
  let busiest=snapshot.traceAvailable && snapshot.selectedProcess==f.key ? snapshot.rolling.cores.max{$0.selectedPercent<$1.selectedPercent}:nil
  label(busiest.map{tr("Nejvíc na jádře \($0.id+1): ","Most on core \($0.id+1): ")+pct($0.selectedPercent)} ?? tr("Rozpad po jádrech není dostupný","Per-core breakdown not available"),r.minX+18,r.minY+142,11,t.muted,width:240)
  let now=f.liveCores.map{$0/cores*100} ?? -1
  ring(NSPoint(x:r.maxX-70,y:r.minY+96),38,now,processPalette[f.color],caption:tr("TEĎ · CELÉ CPU","NOW · WHOLE CPU"))
  let pts=f.trend.map{($0.t,$0.cpu.map{$0*100})},peaks=f.trend.map{($0.t,$0.cpuPeak.map{$0*100})}
  let top=niceCeil(peaks.compactMap{$0.1}.max() ?? 0,minimum:10)
  trendChart(NSRect(x:r.minX+14,y:r.minY+166,width:r.width-30,height:88),pts,peak:peaks,color:processPalette[f.color],maximum:top,ticks:[0,top/2,top],tickText:{String(format:"%.0f",$0)})
  legend([(tr("proces, % jádra (bod 10 s)","process, % of a core (10 s point)"),processPalette[f.color],false),(tr("špička","peak"),processPalette[f.color].withAlphaComponent(0.6),true)],r.minX+44,r.maxY-24)
 }
 private func gpuFocusCard(_ r:NSRect,_ f:ProcessFocus){
  card(r);let t=theme
  focusTitle("GPU",f,r)
  guard let gpu=f.gpuPercent else{
   label(tr("Zdroj GPU času po procesech není dostupný.","Per-process GPU time is not available."),r.minX+18,r.minY+60,12,t.muted,width:r.width-36)
   return
  }
  bigValue(gpu,r.minX+18,r.minY+40)
  label(tr("čas ve frontách GPU · průměr \(window_s) s","GPU queue time · \(window_s) s average"),r.minX+18,r.minY+100,11,t.muted,width:220)
  let share=snapshot.gpuAttributedPercent.flatMap{$0>0.05 ? gpu/$0*100:nil}
  label(tr("Podíl na GPU času ","Share of GPU time ")+(share.map{String(format:"%.0f %%",min(100,$0))} ?? "—"),r.minX+18,r.minY+122,12,t.ink,.medium,width:220)
  label(tr("GPU celkem teď ","Whole GPU now ")+pct(snapshot.hardware.gpu_percent)+tr(" · odhad, 100 % = 1 GPU-s za s"," · estimate, 100 % = 1 GPU-s per s"),r.minX+18,r.minY+142,11,t.muted,width:250)
  ring(NSPoint(x:r.maxX-70,y:r.minY+96),38,f.gpuNow ?? -1,processPalette[f.color],caption:tr("TEĎ · 1 s","NOW · 1 s"))
  let pts=f.trend.map{($0.t,$0.gpu)}
  let top=niceCeil(pts.compactMap{$0.1}.max() ?? 0,minimum:10)
  trendChart(NSRect(x:r.minX+14,y:r.minY+166,width:r.width-30,height:88),pts,peak:nil,color:processPalette[f.color],maximum:top,ticks:[0,top/2,top],tickText:{String(format:"%.0f",$0)})
  legend([(tr("proces, čas ve frontách GPU (bod 10 s)","process, GPU queue time (10 s point)"),processPalette[f.color],false)],r.minX+44,r.maxY-24)
 }
 private func memText(_ b:UInt64)->(String,String){
  let g=Double(b)/1073741824
  if g>=1{return (g>=99.5 ? String(format:"%.0f",g):String(format:"%.1f",g),"GB")}
  return (String(format:"%.0f",Double(b)/1048576),"MB")
 }
 private func memoryFocusCard(_ r:NSRect,_ f:ProcessFocus){
  card(r);let t=theme
  focusTitle(tr("PAMĚŤ","MEMORY"),f,r)
  let total=snapshot.memoryBreakdown?.total ?? snapshot.hardware.memory_total,used=snapshot.memoryBreakdown?.used ?? snapshot.hardware.memory_used
  let c=NSPoint(x:r.minX+78,y:r.minY+108),radius:CGFloat=50,color=processPalette[f.color]
  let track=NSBezierPath();track.appendArc(withCenter:c,radius:radius,startAngle:0,endAngle:360);track.lineWidth=10;t.track.setStroke();track.stroke()
  let share=f.memory.map{total>0 ? Double($0)/Double(total)*100:-1} ?? -1
  if share>0{let arc=NSBezierPath();arc.appendArc(withCenter:c,radius:radius,startAngle:-90,endAngle:-90+360*CGFloat(max(0.6,min(100,share)))/100,clockwise:false);arc.lineWidth=10;arc.lineCapStyle = .round;color.setStroke();arc.stroke()}
  let (value,unit)=f.memory.map(memText) ?? ("—","")
  let w=textWidth(value,24,.semibold)
  label(value,c.x-w/2-8,c.y-15,24,t.ink,.semibold,width:w+4);label(unit,c.x+w/2-6,c.y-3,10,t.muted,width:24)
  label(share>=0 ? String(format:tr("%.1f %% z %@","%.1f %% of %@"),share,gib(total)) : "—",r.minX+30,r.minY+172,11,t.muted,width:120)
  let note:String?
  switch f.memoryState{
  case .ok:note=nil
  case .denied:note=tr("macOS nepovolil čtení paměti procesu (např. systém nebo jiný uživatel).","macOS denied access to this process's memory (for example, a system process or another user).")
  case .olderHost:note=tr("Paměť procesu pošle až Thermo 0.9 na hostiteli.","Process memory needs Thermo 0.9 on the host.")
  case .gone:note=tr("Proces už neběží.","The process is no longer running.")
  case .unverified:note=tr("Identitu procesu se nepodařilo ověřit; paměť nelze bezpečně přiřadit.","The process identity could not be verified; memory cannot be attributed safely.")
  }
  let rows:[(String,String)]=[(tr("paměť procesu","process memory"),f.memory.map{gib($0)} ?? "—"),(tr("z celkové paměti","of all memory"),share>=0 ? String(format:"%.1f %%",share):"—"),("",""),(tr("Mac obsazeno","Mac used"),gib(used)),(tr("Mac k dispozici","Mac available"),gib(total>used ? total-used:0))]
  var y=r.minY+50
  for (name,value) in rows{if name.isEmpty{y+=8;continue};label(name,r.minX+166,y,12,t.muted,width:130);label(value,r.maxX-96,y,12,t.ink,.semibold,width:80,alignRight:true);y+=20}
  if let note{wrapped(note,r.minX+166,r.minY+150,10,t.muted,width:190,lines:3)}
  else{label(tr("= sloupec Paměť v Monitoru aktivity","= Memory column in Activity Monitor"),r.minX+166,r.minY+150,10,t.muted,width:190)}
  // Bar: process share of physical memory.
  let bar=NSRect(x:r.minX+18,y:r.minY+226,width:r.width-36,height:12);box(bar,t.track,4)
  if share>0{box(NSRect(x:bar.minX,y:bar.minY,width:max(2,bar.width*CGFloat(min(100,share))/100),height:bar.height),color,3)}
  label("0",bar.minX,bar.maxY+4,9,t.muted,width:20);label(gib(total),bar.maxX-60,bar.maxY+4,9,t.muted,width:60,alignRight:true)
  let peakBytes=Double(f.trend.compactMap(\.memory).max() ?? f.memory ?? 0)
  let useGB=peakBytes>=1073741824,divisor=useGB ? 1073741824.0:1048576.0
  let top=niceCeil(peakBytes/divisor,minimum:useGB ? 1:10)
  trendChart(NSRect(x:r.minX+14,y:r.minY+284,width:r.width-30,height:r.height-312),f.trend.map{($0.t,$0.memory.map{Double($0)/divisor})},peak:nil,color:color,maximum:top,ticks:[0,top/2,top],tickText:{String(format:top<10 ? "%.1f":"%.0f",$0)})
  legend([(tr("paměť procesu","process memory")+(useGB ? " (GB)":" (MB)"),color,false)],r.minX+44,r.maxY-22)
 }
 private func coresCard(_ r:NSRect){
  card(r);let t=theme
  let f=focus,showFocus=f != nil && snapshot.selectedProcess==state.process && snapshot.traceAvailable
  if let f{label(tr("JÁDRA · ","CORES · ")+f.name,r.minX+18,r.minY+16,12,processPalette[f.color],.semibold,width:200)}
  else{label(tr("JÁDRA","CORES"),r.minX+18,r.minY+16,12,t.muted,.semibold,width:100)}
  label(tr("okno \(window_s) s · klik = detail jádra","window \(window_s) s · click = core detail"),r.minX+(f==nil ? 120:224),r.minY+17,10,t.muted,width:r.width-(f==nil ? 138:242),alignRight:true)
  let groups=snapshot.topology.groups
  guard !groups.isEmpty else{label(tr("Načítání topologie…","Loading topology…"),r.minX+18,r.minY+50,12,t.muted);return}
  var y=r.minY+44
  let inner=r.width-32,cols=12,gap:CGFloat=4
  for group in groups{
   let rows=(group.cores.count+cols-1)/cols,h=CGFloat(30+rows*48)
   let sub=NSRect(x:r.minX+16,y:y,width:inner,height:h);box(sub,t.dark ? NSColor(white:1,alpha:glass ? 0.045:0.04) : NSColor(white:0,alpha:0.035),10)
   let ids=Set(group.cores.map(\.id)),values=snapshot.rolling.cores.filter{ids.contains($0.id)}
   let loads=snapshot.traceAvailable ? values.map(\.busy) : group.cores.compactMap{snapshot.cores.indices.contains($0.id) && snapshot.cores[$0.id]>=0 ? snapshot.cores[$0.id] : nil}
   let avg=f != nil ? (showFocus && !values.isEmpty ? values.reduce(0){$0+$1.selectedPercent}/Double(values.count):-1) : loads.isEmpty ? -1 : loads.reduce(0,+)/Double(loads.count)
   label("\(group.name) · \(group.cores.count) "+tr("jader","cores"),sub.minX+10,sub.minY+8,12,t.ink,.semibold,width:200)
   label((snapshot.traceAvailable && values.contains{$0.unknown>0.01} ? "≥" : "")+pct(avg),sub.maxX-90,sub.minY+8,12,showFocus ? selectedColor:cpuTint,.semibold,width:80,alignRight:true)
   let w=(sub.width-20-CGFloat(cols-1)*gap)/CGFloat(cols)
   for (i,info) in group.cores.enumerated(){coreBar(info,NSRect(x:sub.minX+10+CGFloat(i%cols)*(w+gap),y:sub.minY+30+CGFloat(i/cols)*48,width:w,height:44))}
   y+=h+8
  }
  if f != nil && !snapshot.traceAvailable{label(tr("Rozpad po jádrech teď není dostupný.","Per-core breakdown is not available now."),r.minX+18,r.maxY-22,10,t.muted,width:r.width-36)}
  else{label(f != nil ? tr("Barva = vybraný proces · světlá = ostatní · ? = nepřiřazeno · % = průměr procesu na jádro","Color = selected process · light = others · ? = unknown · % = process average per core") : tr("Barvy = čas procesů · šedá = volno · ? = nepřiřazeno","Colors = process time · gray = idle · ? = unknown"),r.minX+18,r.maxY-22,10,t.muted,width:r.width-36)}
 }
 /// One column for 1–2 disks; two columns from 3 disks, rows shrink to fit; the rest scrolls.
 private func disksCard(_ r:NSRect){
  card(r);let t=theme
  label(tr("DISKY","DISKS"),r.minX+18,r.minY+16,12,t.muted,.semibold,width:100)
  label(tr("obnova 15 s","refresh 15 s"),r.maxX-120,r.minY+17,10,t.muted,width:104,alignRight:true)
  disksRect=r;diskScrollMax=0
  guard !snapshot.disks.isEmpty else{label(snapshot.remoteAge != nil ? tr("Disky pošle až Thermo 0.8 na hostiteli.","Disks need Thermo 0.8 on the host.") : tr("Načítám disky…","Loading disks…"),r.minX+18,r.minY+50,12,t.muted,width:r.width-36);return}
  let layout=DiskLayout(count:snapshot.disks.count,height:r.height-44-6)
  // Disks that do not fit are reached by scrolling over the card (row by row); a taller window shows them all.
  let totalRows=(snapshot.disks.count+layout.columns-1)/layout.columns
  diskScrollMax=max(0,totalRows-layout.rows);diskScroll=min(diskScroll,diskScrollMax)
  if diskScrollMax>0{
   let below=max(0,snapshot.disks.count-(diskScroll+layout.rows)*layout.columns),above=diskScroll*layout.columns
   label((above>0 ? "↑\(above) ":"")+(below>0 ? "↓\(below) ":"")+tr("· posuň","· scroll"),r.maxX-230,r.minY+17,10,t.muted,width:100,alignRight:true)
  }
  let gap:CGFloat=14,colW=(r.width-36-gap*CGFloat(layout.columns-1))/CGFloat(layout.columns)
  for (i,d) in snapshot.disks.dropFirst(diskScroll*layout.columns).prefix(layout.rows*layout.columns).enumerated(){
   let col=i%layout.columns,row=i/layout.columns
   let cell=NSRect(x:r.minX+18+CGFloat(col)*(colW+gap),y:r.minY+44+CGFloat(row)*layout.rowHeight,width:colW,height:layout.rowHeight)
   diskCell(d,cell,compact:layout.columns>1,tight:layout.tight)
  }
 }
 private func diskCell(_ d:DiskSpace,_ c:NSRect,compact:Bool,tight:Bool){
  let t=theme,y=c.minY
  let temp=d.temperature ?? (snapshot.disks.count==1 && snapshot.hardware.ssd_temp.isFinite ? snapshot.hardware.ssd_temp:nil)
  let usedPct=d.total>0 ? Double(d.used)/Double(d.total)*100 : 0
  // Non-root disks are titled by their volume ("DATA1"), with the model next to it: two identical
  // drives would otherwise show the same name.
  let volume=d.mount=="/" ? nil:(d.mount as NSString).lastPathComponent,title=volume ?? d.name
  if compact{
   let size=bytesTB(d.total),sw=textWidth(size,10)+4
   label(title,c.minX,y,tight ? 11:12,t.ink,.semibold,width:c.width-sw-6);label(size,c.maxX-sw,y+(tight ? 1:2),10,t.muted,width:sw,alignRight:true)
  }else{
   let tw=min(170,textWidth(title,13,.semibold))
   label(title,c.minX,y,13,t.ink,.semibold,width:170);label((volume != nil ? d.name+" · ":"")+bytesTB(d.total),c.minX+tw+8,y+1,11,t.muted,width:max(40,c.width-tw-8-(temp != nil ? 96:0)))
   if let temp{_=pill(String(format:"SSD %.0f °C",temp),right:c.maxX+2,y-2,tempTint(temp))}
  }
  let bar=NSRect(x:c.minX,y:y+(tight ? 15:compact ? 18:21),width:c.width,height:tight ? 6:compact ? 7:9);box(bar,t.track,compact ? 3:4)
  if d.total>0{
   var x=bar.minX
   let parts:[(UInt64,NSColor)] = d.dataUsed != nil ? [(d.dataUsed!,NSColor.systemBlue),(d.systemUsed ?? 0,NSColor.systemBlue.withAlphaComponent(0.5))] : [(d.used,NSColor.systemBlue)]
   for (part,color) in parts where part>0{let w=bar.width*CGFloat(Double(part)/Double(d.total));box(NSRect(x:x,y:bar.minY,width:w,height:bar.height),color,2);x+=w}
  }
  if compact{
   var line=String(format:tr("%.0f %% · volno %@","%.0f %% · free %@"),usedPct,bytesTB(d.free))
   if let temp{line+=String(format:" · %.0f °C",temp)}
   label(line,c.minX,bar.maxY+(tight ? 1:3),10,temp.map{$0>60 ? tempTint($0):t.muted} ?? t.muted,width:c.width)
  }else{
   var line=String(format:tr("obsazeno %.0f %% · %@ z %@","used %.0f %% · %@ of %@"),usedPct,bytesTB(d.used),bytesTB(d.total))
   if let data=d.dataUsed{line+=" · Data \(bytesTB(data)) · "+tr("systém ","system ")+bytesTB(d.systemUsed ?? 0)}
   label(line,c.minX,y+35,10,t.muted,width:c.width)
  }
 }
 private func processTable(_ r:NSRect){
  card(r);let t=theme
  label(tr("PROCESY","PROCESSES"),r.minX+18,r.minY+16,12,t.muted,.semibold,width:120)
  label("\(rows.count) · "+tr("řazení po 5 s","sorted every 5 s")+((hover || state.freeze) ? tr(" · podrženo"," · held") : ""),r.minX+110,r.minY+17,10,t.muted,width:300)
  let x0=r.minX+18,liveX=r.minX+380,rollX=r.minX+480,gpuX=r.minX+580,memX=r.minX+690,sparkX=r.minX+810,pidX=r.maxX-90
  let effective=(!snapshot.traceAvailable && state.sort == .rolling ? ProcessSort.live : state.sort)
  let headers:[(String,CGFloat,CGFloat,ProcessSort?)]=[(tr("Proces","Process"),x0,300,.name),((snapshot.traceAvailable ? tr("Živě","Live") : "CPU 1 s")+"¹",liveX,95,.live),("CPU \(window_s) s¹",rollX,95,.rolling),("GPU \(window_s) s²",gpuX,105,.gpu),(tr("Paměť³","Memory³"),memX,110,.memory),("CPU · 60 s",sparkX,150,nil),("PID",pidX,60,.pid)]
  for (title,x,w,sort) in headers{
   let suffix=sort.map{$0==effective ? (state.ascending ? " ↑" : " ↓") : ""} ?? ""
   label(title+suffix,x,r.minY+46,11,t.muted,.semibold,width:w)
   if let sort{headerHits.append((NSRect(x:x,y:r.minY+41,width:w,height:24),sort))}
  }
  let top=r.minY+72,rowHeight:CGFloat=24,count=max(0,Int((r.height-100)/rowHeight));visibleRows=max(1,count)
  let start=min(scrollOffset,max(0,rows.count-count)),ge=snapshot.traceAvailable && snapshot.rolling.attributionCoverage<0.9999 ? "≥" : ""
  for (i,row) in rows.dropFirst(start).prefix(count).enumerated(){
   let y=top+CGFloat(i)*rowHeight,hit=NSRect(x:r.minX+8,y:y-1,width:r.width-16,height:23)
   if state.process==row.key{box(hit,t.selection,5)}
   box(NSRect(x:x0,y:y+5,width:8,height:8),processPalette[row.color],4)
   label(row.name,x0+16,y,12,t.ink,.medium,width:liveX-x0-24)
   label(ge+String(format:"%.2f",row.liveCores),liveX,y,12,t.ink,width:90)
   label(row.hasRolling ? ge+String(format:"%.2f",row.rollingCores) : "—",rollX,y,12,processPalette[row.color],.semibold,width:90)
   label(row.gpuPercent.map{String(format:"%.1f %%",$0)} ?? "—",gpuX,y,12,row.gpuPercent==nil ? t.muted:gpuTint,.semibold,width:90)
   label(row.memoryBytes.map{let (v,u)=memText($0);return v+" "+u} ?? "—",memX,y,12,row.memoryBytes==nil ? t.muted:memTint,.semibold,width:100)
   sparkline(row.spark,in:NSRect(x:sparkX,y:y+2,width:pidX-sparkX-24,height:17),color:processPalette[row.color],track:t.track)
   label("\(row.key.pid)",pidX,y,11,t.muted,width:70,alignRight:true)
   rowHits.append((hit,row.key,row.name))
  }
  if rows.isEmpty{label(snapshot.traceAvailable ? tr("Sbírám první interval…","Collecting the first interval…") : snapshot.traceStatus,x0,top+12,12,t.muted,width:r.width-36)}
  label(tr("¹ jádra: 1,00 = 100 % jednoho jádra · ≥ = známé minimum · ² čas ve frontách GPU (odhad), 100 % = jedna GPU-sekunda za sekundu · ³ fyzická paměť teď, — = cizí proces · klik = zvýraznit, pravé tlačítko = akce","¹ cores: 1.00 = 100 % of one core · ≥ = known minimum · ² GPU queue time (estimate), 100 % = one GPU-second per second · ³ physical memory now, — = another user's process · click = highlight, right-click = actions"),x0,r.maxY-22,10,t.muted,width:r.width-36)
 }
 private func footer(_ y:CGFloat){
  let t=theme,h=snapshot.hardware
  let cpuHz=focus != nil ? (snapshot.traceAvailable ? 4:1):snapshot.sampleHz
  let cpuText=snapshot.traceAvailable ? tr("CPU/GPU = průměr \(window_s) s","CPU/GPU = \(window_s) s average") : tr("CPU = teď · GPU = průměr \(window_s) s","CPU = now · GPU = \(window_s) s average")
  var parts=[cpuText+tr(" · paměť = teď"," · memory = now"),tr("CPU teď = \(cpuHz==4 ? "250 ms":cpuHz==2 ? "0,5 s":"1 s")","CPU now = \(cpuHz==4 ? "250 ms":cpuHz==2 ? "0.5 s":"1 s")"),tr("grafy 10 min · bod 10 s","charts 10 min · 10 s points"),tr("disky 15 s","disks 15 s")]
  let fans=[h.fan0,h.fan1].filter{$0.isFinite && $0>0}
  if !fans.isEmpty{parts.append(tr("ventilátory ","fans ")+fans.map{String(format:"%.0f",$0)}.joined(separator:" / ")+tr(" ot/min"," rpm"))}
  label(parts.joined(separator:" · "),20,y,10,t.muted,width:1000)
  let trace=snapshot.traceAvailable ? tr("rozpad aktivní","breakdown active")+String(format:tr(" · přiřazeno %.0f %%"," · attributed %.0f %%"),snapshot.rolling.attributionCoverage*100) : snapshot.traceStatus
  label(trace,20,y+20,10,t.muted,width:800)
  label(appVersionLabel,900,y+20,10,t.muted,width:280,alignRight:true)
 }
 func closeBubble(){coreID=nil;selectedHistory=nil;bubbleClose=nil;bubbleRect=nil;bubbleLive=nil;bubbleRowHits=[];onCoreClose?();needsDisplay=true}
 /// Core detail as a bubble inside the window (no separate panel).
 private func coreBubble(_ id:Int){
  let r=NSRect(x:30,y:500,width:470,height:400)
  NSGraphicsContext.saveGraphicsState()
  let shadow=NSShadow();shadow.shadowBlurRadius=24;shadow.shadowOffset=NSSize(width:0,height:-6);shadow.shadowColor=NSColor.black.withAlphaComponent(0.45);shadow.set()
  box(r,theme.dark ? NSColor(white:0.13,alpha:0.98) : NSColor(white:0.99,alpha:0.98),16)
  NSGraphicsContext.restoreGraphicsState()
  historyHits=[];let first=rowHits.count
  detailBody(r)
  bubbleRowHits=Array(rowHits[first...]);rowHits.removeSubrange(first...)
  bubbleRect=r
  let close=NSRect(x:r.maxX-34,y:r.minY+10,width:24,height:24);label("✕",close.minX+6,close.minY+3,13,theme.muted,.semibold,width:20);bubbleClose=close
  if selectedHistory != nil{let live=NSRect(x:r.maxX-118,y:r.minY+12,width:76,height:22);box(live,cpuTint.withAlphaComponent(0.2),11);label(tr("● Živě","● Live"),live.minX+12,live.minY+3,12,theme.dark ? cpuTint : theme.ink,.semibold,width:60);bubbleLive=live}else{bubbleLive=nil}
 }
}

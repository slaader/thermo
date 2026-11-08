import AppKit
import CoreText
import Foundation
import CThermo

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
 color.setFill();if radius<=2{rect.fill()}else{NSBezierPath(roundedRect:rect,xRadius:radius,yRadius:radius).fill()}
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
 var sort=ProcessSort.rolling
 var ascending=false
 var freeze=false
 var onChange:(()->Void)?
 func select(_ key:OwnerKey?) {process = process==key ? nil : key;onChange?()}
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
 private var rowHits:[(NSRect,OwnerKey)]=[]
 private var coreHits:[(NSRect,Int)]=[]
 private var headerHits:[(NSRect,ProcessSort)]=[]
 private var historyHits:[(NSRect,UInt64)]=[]
 private var selectedHistory:UInt64?
 private var hover=false
 private var lastInteraction:UInt64=0
 private var scrollOffset=0
 private var scrollRemainder=0.0
 private var trackArea:NSTrackingArea?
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
 private func updateHover(_ event:NSEvent){let p=convert(event.locationInWindow,from:nil);hover=kind == .processes || (kind == .dashboard && p.y>=510 && p.y<=822)}
 override func mouseEntered(with event:NSEvent){updateHover(event)}
 override func mouseMoved(with event:NSEvent){updateHover(event)}
 @objc func liveAction(){showLive()}
 func showLive(){selectedHistory=nil;needsDisplay=true}
 override func mouseExited(with event:NSEvent){hover=false}
 func update(_ value:Snapshot) {
  snapshot=value
  if kind == .dashboard || kind == .processes {
  let input=value.traceAvailable ? value.rolling.processes : value.processes.map {ProcessMetric(key:$0.id,name:$0.name,color:processColor($0.id,name:$0.name),liveCores:$0.cores,rollingCores:0,spark:Array(repeating:nil,count:60),hasRolling:false)}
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
  let value=metric?.busy ?? (snapshot.cores.indices.contains(info.id) ? snapshot.cores[info.id] : -1)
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
 private var selectedColor:NSColor {snapshot.rolling.processes.first{$0.key==state.process}.map{processPalette[$0.color]} ?? accent}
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
  let top=r.minY+66,rowHeight:CGFloat=24,count=max(0,Int((r.height-88)/rowHeight))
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
   rowHits.append((hit,row.key))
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
  guard let coreID else{return};card(r)
  let historical=selectedHistory.flatMap{id in snapshot.history.first{$0.id==id}}
  let title=historical.map{_ in "Jádro \(coreID+1) · historický interval 10 s"} ?? (snapshot.traceAvailable ? "Jádro \(coreID+1) · \(state.seconds) s rolling" : "Jádro \(coreID+1) · rozpad nedostupný")
  label(title,r.minX+16,r.minY+12,17,theme.ink,.semibold)
  label(historical.map{$0.compacted ? String(format:"Pokrytí %.2f / 10 s · podíl celé kapacity jádra",$0.traceCovered) : "Interval ještě není uzavřený · historický rozpad zatím není dostupný"} ?? (snapshot.traceAvailable ? String(format:"Časové pokrytí %.1f %% · podíl celé kapacity jádra",snapshot.rolling.coverage*100) : "Aktuální rozpad není dostupný. Historie zůstává k dispozici."),r.minX+16,r.minY+42,11,theme.muted)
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
   if row.kind=="application"{rowHits.append((NSRect(x:r.minX+8,y:y,width:r.width-16,height:24),row.id))}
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
 private var raster:CGContext?
 private var rasterSize=NSSize.zero
 private var rasterScale:CGFloat=0
 override var wantsUpdateLayer:Bool {true}
 func renderedImage()->CGImage? {
  let scale=window?.backingScaleFactor ?? 2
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
  guard let image=renderedImage() else{return}
  CATransaction.begin();CATransaction.setDisableActions(true)
  layer?.contentsScale=rasterScale;layer?.contents=image
  CATransaction.commit()
 }
 private func render() {
  rowHits=[];coreHits=[];headerHits=[];historyHits=[];cardRects=[]
  let t=theme
  if glass{NSGraphicsContext.current?.cgContext.clear(bounds)}else{t.background.setFill();bounds.fill()}
  defer{onCards?(cardRects)}
  switch kind {
  case .dashboard:

   label("\(snapshot.hostName) · \(state.seconds) s rolling · \(snapshot.cores.count) CPU jader · 4 Hz",20,55,11,t.muted,width:585)
   if let age=snapshot.remoteAge{label("\(snapshot.sourceStatus) · stáří \(String(format:"%.1f",age)) s",610,55,11,age>2 ? .systemOrange:t.muted,width:340)}
   metrics(NSRect(x:20,y:90,width:305,height:138),type:.cpu)
   metrics(NSRect(x:337,y:90,width:305,height:138),type:.gpu)
   metrics(NSRect(x:654,y:90,width:306,height:138),type:.temperature)
   groups(NSRect(x:20,y:244,width:940,height:174))
   if let process=state.process {
    let row=snapshot.rolling.processes.first{$0.key==process}
    label("● \(row?.name ?? "PID \(process.pid)") · \(process.pid) · \(snapshot.traceAvailable ? "stejná barva na všech jádrech" : "rozpad po jádrech není dostupný")",20,434,12,selectedColor,.medium,width:770)
   } else {label("Barevné části = čas procesů · šedá = volná kapacita · ? = nepřiřazeno. Klikni na jádro pro detail.",20,434,11,t.muted,width:780)}
   label("OBSAZENÝ ČAS",20,474,11,t.muted,.semibold)
   label(snapshot.traceAvailable ? String(format:"Interval %.0f %% · přiřazeno %.0f %% · %.1f s",snapshot.rolling.coverage*100,snapshot.rolling.attributionCoverage*100,snapshot.rolling.spanSeconds) : "Bez rozpadu · čítače CPU nyní",590,474,11,t.muted,width:370)
   table(NSRect(x:20,y:510,width:940,height:312))
   label(snapshot.hardware.memory_total>0 ? String(format:"Paměť %.1f / %.0f GB · RAM %@ · SSD %@",Double(snapshot.hardware.memory_used)/1073741824,Double(snapshot.hardware.memory_total)/1073741824,temp(snapshot.hardware.memory_temp),temp(snapshot.hardware.ssd_temp)) : "\(snapshot.hostName) · CPU a GPU · aktualizace 4 Hz",20,842,11,t.muted,width:940)
   label("4 Hz · historie 10 s · \(snapshot.traceAvailable ? "rozpad aktivní" : snapshot.traceStatus)"+(snapshot.traceAge.map{String(format:" · rozpad před %.2f s",$0)} ?? ""),20,872,10,t.muted,width:740)
   label(appVersionLabel,760,872,10,t.muted,width:200,alignRight:true)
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
   card(bounds.insetBy(dx:1,dy:1));label(L.language=="en" ? "Chip power · estimate":"Příkon čipu · odhad",20,46,18,t.ink,.semibold)
   if let p=snapshot.power{
    label(p.values.map{String(format:"%.1f W",$0.total)} ?? "—",20,87,44,t.ink,.semibold)
    if let v=p.values{label(String(format:"CPU %.1f W     GPU %.1f W     ANE %.1f W",v.cpu,v.gpu,v.ane),20,148,14,t.muted)}
    let graph=NSRect(x:50,y:207,width:bounds.width-70,height:100),limit=max(10,ceil((p.history.compactMap{$0.values?.total}.max() ?? 10)/10)*10),step=graph.width/30
    for (index,b) in p.history.suffix(30).enumerated(){guard let v=b.values else{continue};var y=graph.maxY;for (w,c) in [(v.cpu,accent),(v.gpu,gpuColor),(v.ane,processPalette[0])]{let h=graph.height*CGFloat(w/limit);y-=h;box(NSRect(x:graph.minX+CGFloat(index)*step,y:y,width:max(1,step-2),height:h),c,0)}}
    label(String(format:"%.0f W",limit),10,201,10,t.muted,width:45);label("0",28,294,10,t.muted,width:20);label("−5 min",50,313,10,t.muted);label(L.language=="en" ? "now":"teď",bounds.width-50,313,10,t.muted,width:40)
    let age=(p.ageSeconds ?? .infinity)+(snapshot.remoteAge ?? 0)
    label(L.language=="en" ? "CPU + GPU + ANE · 5 s average · 10 s per bar":"CPU + GPU + ANE · průměr 5 s · 10 s / sloupec",20,345,11,t.muted,width:bounds.width-40)
    label(age.isFinite ? String(format:L.language=="en" ? "Source age %.1f s · %.1f / 5 s coverage":"Stáří zdroje %.1f s · pokrytí %.1f / 5 s",age,p.coveredSeconds) : (L.language=="en" ? "Waiting for the power source":"Čekání na zdroj příkonu"),20,365,10,t.muted,width:bounds.width-40)
   }else{label(L.language=="en" ? "Power data unavailable on this host.":"Hostitel zatím neposkytuje data příkonu.",20,110,14,t.muted,width:bounds.width-40)}
  case .processes:table(NSRect(x:0,y:30,width:bounds.width,height:bounds.height-30),compact:true)
  case .core:detail(NSRect(x:0,y:30,width:bounds.width,height:bounds.height-30))
  }
 }
 override func mouseDown(with event:NSEvent) {
  let p=convert(event.locationInWindow,from:nil);lastInteraction=thermo_now_ns()
  if let hit=coreHits.first(where:{$0.0.contains(p)}) {onCore?(hit.1)}
  else if let hit=historyHits.first(where:{$0.0.contains(p)}){selectedHistory=hit.1;needsDisplay=true}
  else if let hit=headerHits.first(where:{$0.0.contains(p)}) {
   if state.sort==hit.1{state.ascending.toggle()}else{state.sort=hit.1;state.ascending=hit.1 == .name || hit.1 == .pid}
   onSort?(hit.1);state.onChange?();update(snapshot)
  } else if let hit=rowHits.first(where:{$0.0.contains(p)}) {state.select(hit.1);needsDisplay=true}
  else if kind != .dashboard {window?.performDrag(with:event)}
 }
 override func scrollWheel(with event:NSEvent) {
  let p=convert(event.locationInWindow,from:nil)
  guard kind == .processes || (kind == .dashboard && p.y>=510 && p.y<=822) else{super.scrollWheel(with:event);return}
  scrollRemainder += Double(event.scrollingDeltaY)/(event.hasPreciseScrollingDeltas ? 12 : 1)
  let delta=Int(scrollRemainder);scrollRemainder -= Double(delta)
  scrollOffset=max(0,min(max(0,rows.count-8),scrollOffset-delta));lastInteraction=thermo_now_ns();needsDisplay=true
 }
}

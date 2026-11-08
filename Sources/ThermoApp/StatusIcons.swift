import AppKit

final class StatusIcon {
 enum Kind {case temperature,load,cpu}
 let kind:Kind
 let size:NSSize
 private var signature:[Int]=[]
 private var appearanceName=""
 init(_ kind:Kind,size:NSSize){self.kind=kind;self.size=size}
 func image(_ value:Snapshot,scale:CGFloat,appearance:NSAppearance)->NSImage? {
  func q(_ n:Double)->Int {n.isFinite && n>=0 ? Int((min(100,n)*14/100*Double(scale)).rounded()) : -1}
  var key=[Int(scale*100)]
  if let selected=value.selectedProcess {key += [selected.pid,Int(truncatingIfNeeded:selected.task),value.rolling.selectedColor ?? 1]}
  switch kind {
  case .temperature:key += [value.hottest.map{Int($0.rounded())} ?? -999]+value.history.suffix(5).map{$0.temp.map{q(max(0,($0-40)/60*100))} ?? -1}
  case .load:key += [q(value.cpu),q(value.hardware.gpu_percent)]
  case .cpu:key += StatusIcon.cpuColumns(value).flatMap{[$0.cpu.map(q) ?? -1,$0.process.map(q) ?? -1]}
  }
  guard key != signature || appearanceName != appearance.name.rawValue else{return nil}
  signature=key;appearanceName=appearance.name.rawValue
  let width=Int((size.width*scale).rounded()),height=Int((size.height*scale).rounded())
  guard let rep=NSBitmapImageRep(bitmapDataPlanes:nil,pixelsWide:width,pixelsHigh:height,bitsPerSample:8,samplesPerPixel:4,hasAlpha:true,isPlanar:false,colorSpaceName:.deviceRGB,bytesPerRow:0,bitsPerPixel:0) else{return nil}
  rep.size=size
  NSGraphicsContext.saveGraphicsState();NSGraphicsContext.current=NSGraphicsContext(bitmapImageRep:rep)
  // NSBitmapImageRep.size already installs the 1x/2x CTM. No second scale.
  appearance.performAsCurrentDrawingAppearance {draw(value)}
  NSGraphicsContext.restoreGraphicsState()
  let image=NSImage(size:size);image.addRepresentation(rep);return image
 }
 private func draw(_ value:Snapshot) {
  let neutral=NSColor.labelColor.usingColorSpace(.deviceRGB) ?? .white
  switch kind {
  case .temperature:
   let bins=Array(value.history.suffix(5)),pad=5-bins.count
   for i in 0..<5 {
    box(NSRect(x:2+CGFloat(i)*3.5,y:2,width:2.5,height:14),neutral.withAlphaComponent(0.16),0)
    if i>=pad,let temp=bins[i-pad].temp {box(NSRect(x:2+CGFloat(i)*3.5,y:2,width:2.5,height:max(1,min(14,(temp-40)/60*14))),temperatureColor,0)}
   }
   label(value.hottest.map{String(format:"%.0f°",$0)} ?? "—",23,1,11,neutral,.medium,width:41)
  case .load:
   let center=NSPoint(x:14,y:9)
   for (load,color,start) in [(value.cpu,accent,90.0),(value.hardware.gpu_percent,gpuColor,270.0)] {
    let path=NSBezierPath();path.appendArc(withCenter:center,radius:6.3,startAngle:start,endAngle:start-180,clockwise:true);path.lineWidth=2.2;neutral.withAlphaComponent(0.18).setStroke();path.stroke()
    if load.isFinite && load>=0 {let fill=NSBezierPath();fill.appendArc(withCenter:center,radius:6.3,startAngle:start,endAngle:start-min(100,load)*1.8,clockwise:true);fill.lineWidth=2.2;color.setStroke();fill.stroke()}
   }
  case .cpu:
   // Same 5 × 10 s columns as the temperature icon: whole-Mac CPU average, oldest left.
   // With a process selected, its share of the whole Mac is drawn in its color at the bottom.
   let color=value.focus.map{processPalette[$0.color]} ?? accent
   for (i,column) in StatusIcon.cpuColumns(value).enumerated() {
    let x=2+CGFloat(i)*3.5
    box(NSRect(x:x,y:2,width:2.5,height:14),neutral.withAlphaComponent(0.16),0)
    guard let cpu=column.cpu else{continue}
    if let p=column.process {
     let own=min(cpu,p);box(NSRect(x:x,y:2,width:2.5,height:max(1,min(14,cpu/100*14))),accent.withAlphaComponent(0.3),0)
     if own>0 {box(NSRect(x:x,y:2,width:2.5,height:max(1,14*own/100)),color,0)}
    } else {box(NSRect(x:x,y:2,width:2.5,height:max(1,min(14,cpu/100*14))),accent,0)}
   }
  }
 }
}
extension StatusIcon {
 /// The last five 10 s trend points aligned to wall-clock bins (a gap stays an empty column).
 /// `process` is the selected process as % of the whole Mac (all cores), when one is selected.
 static func cpuColumns(_ value:Snapshot)->[(cpu:Double?,process:Double?)] {
  guard let last=value.trends.last else{return Array(repeating:(nil,nil),count:5)}
  let newest=Int64((last.t/10).rounded(.down)),cores=Double(max(1,value.cores.count))
  var cpu:[Int64:Double]=[:];for p in value.trends.suffix(5){if let c=p.cpu{cpu[Int64((p.t/10).rounded(.down))]=c}}
  var own:[Int64:Double]=[:];for p in value.focus?.trend.suffix(5) ?? []{if let c=p.cpu{own[Int64((p.t/10).rounded(.down))]=min(100,max(0,c/cores*100))}}
  return (0..<5).map{i in let id=newest-4+Int64(i);return (cpu[id],value.focus == nil ? nil:(own[id] ?? 0))}
 }
}

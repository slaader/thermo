import AppKit

final class StatusIcon {
 enum Kind {case temperature,load,cores}
 let kind:Kind
 let size:NSSize
 private var signature:[Int]=[]
 private var appearanceName=""
 init(_ kind:Kind,size:NSSize){self.kind=kind;self.size=size}
 func image(_ value:Snapshot,scale:CGFloat,appearance:NSAppearance)->NSImage? {
  func q(_ n:Double)->Int {n.isFinite && n>=0 ? Int((min(100,n)*14/100*Double(scale)).rounded()) : -1}
  var key=[Int(scale*100)]
  if let selected=value.selectedProcess {key += [selected.pid,Int(truncatingIfNeeded:selected.task),value.rolling.processes.first{$0.key==selected}?.color ?? 1]}
  switch kind {
  case .temperature:key += [value.hottest.map{Int($0.rounded())} ?? -999]+value.history.suffix(5).map{$0.temp.map{q(max(0,($0-40)/60*100))} ?? -1}
  case .load:key += [q(value.cpu),q(value.hardware.gpu_percent)]
  case .cores:
   if value.traceAvailable,value.selectedProcess != nil {key += value.rolling.cores.flatMap{[q($0.busy),q($0.selectedPercent)]}}
   else{key += value.cores.map(q)}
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
  case .cores:
   let count=value.cores.count
   for i in 0..<count {
    let x=CGFloat(i)*4+2
    box(NSRect(x:x,y:2,width:3,height:14),neutral.withAlphaComponent(0.15),0)
    if value.traceAvailable,value.selectedProcess != nil,value.rolling.cores.indices.contains(i) {
     let m=value.rolling.cores[i],p=max(0,min(100,m.selectedPercent)),other=max(0,m.busy-p)
     let color=value.rolling.processes.first{$0.key==value.selectedProcess}.map{processPalette[$0.color]} ?? accent
     box(NSRect(x:x,y:2,width:3,height:14*other/100),accent.withAlphaComponent(0.3),0)
     box(NSRect(x:x,y:2+14*other/100,width:3,height:14*p/100),color,0)
    } else if value.cores[i]>=0 {box(NSRect(x:x,y:2,width:3,height:max(1,min(14,value.cores[i]/100*14))),accent,0)}
   }
  }
 }
}

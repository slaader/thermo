import AppKit

// Glass design (since 0.7.3). The canvas still renders text and charts into one raster, but on a
// transparent background; the card surfaces under it are real views: Liquid Glass
// (NSGlassEffectView) on macOS 26+, a translucent NSVisualEffectView before that. The canvas reports
// its card rectangles after each render and CanvasHost keeps one glass view per card.
// `defaults write cz.sgdovin.Thermo glassDisabled -bool YES` restores the opaque look.
enum Glass {
 static let enabled:Bool = !UserDefaults.standard.bool(forKey:"glassDisabled")
 static let cardRadius:CGFloat=18
 static let widgetRadius:CGFloat=22
 static var liquid:Bool{if #available(macOS 26.0,*){return true};return false}
 /// One glass surface (Liquid Glass when available).
 static func surface(radius:CGFloat,clear:Bool=false)->NSView{
  if #available(macOS 26.0,*){
   let g=NSGlassEffectView();g.cornerRadius=radius;g.style=clear ? .clear : .regular
   return g
  }
  let v=NSVisualEffectView();v.material = .popover;v.blendingMode = .withinWindow;v.state = .active
  v.wantsLayer=true;v.layer?.cornerRadius=radius;v.layer?.cornerCurve = .continuous;v.layer?.masksToBounds=true
  return v
 }
 /// Window backdrop: the desktop shows through, blurred.
 static func backdrop()->NSVisualEffectView{
  let v=NSVisualEffectView();v.material = .underWindowBackground;v.blendingMode = .behindWindow;v.state = .followsWindowActiveState
  return v
 }
 /// Glass bezel for push buttons on macOS 26+; unchanged elsewhere.
 static func style(_ button:NSButton){
  guard enabled else{return}
  if #available(macOS 26.0,*){button.bezelStyle = .glass}
 }
}

/// Top-left origin, like the canvas, so card rectangles map 1:1.
private final class FlippedView:NSView{override var isFlipped:Bool{true}}

/// Holds the glass card surfaces and the canvas on top of them, at the canvas's size.
final class CanvasHost:NSView {
 let canvas:MonitorCanvas
 private let cards:NSView=FlippedView()
 private var surfaces:[NSView]=[]
 private var rects:[NSRect]=[]
 private let widget:Bool
 override var isFlipped:Bool{true}
 init(canvas:MonitorCanvas,widget:Bool){
  self.canvas=canvas;self.widget=widget
  super.init(frame:canvas.frame)
  cards.frame=bounds;cards.autoresizingMask=[.width,.height];addSubview(cards)
  canvas.frame=bounds;canvas.autoresizingMask=[.width,.height];addSubview(canvas)
  if widget{
   // Desktop widget: the whole panel is one glass pane; the canvas draws no cards of its own.
   let s=Glass.surface(radius:Glass.widgetRadius);s.frame=bounds;s.autoresizingMask=[.width,.height];cards.addSubview(s);surfaces=[s]
  }else{
   canvas.onCards={[weak self] in self?.layoutCards($0)}
  }
 }
 required init?(coder:NSCoder){fatalError("not used")}
 private func layoutCards(_ next:[NSRect]){
  guard next != rects else{return}
  rects=next
  // Called from the canvas's render (inside updateLayer); change the view tree afterwards.
  DispatchQueue.main.async{[weak self] in self?.applyCards()}
 }
 private func applyCards(){
  let next=rects
  while surfaces.count<next.count{let s=Glass.surface(radius:Glass.cardRadius);cards.addSubview(s);surfaces.append(s)}
  while surfaces.count>next.count{surfaces.removeLast().removeFromSuperview()}
  for (s,r) in zip(surfaces,next){s.frame=r}
 }
}

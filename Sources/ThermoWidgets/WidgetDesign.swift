import SwiftUI
import WidgetKit
import ThermoCore

enum WidgetColors {
 static let cpu=Color(red:1,green:158/255,blue:107/255)
 static let gpu=Color(red:184/255,green:156/255,blue:1)
 static let memory=Color(red:79/255,green:209/255,blue:197/255)
 static func load(_ value:Double?)->Color{guard let value else{return .secondary};return value<60 ? .green:value<=85 ? .yellow:.red}
 static func temperature(_ value:Double?)->Color{guard let value else{return .secondary};return value<=60 ? .green:value<=80 ? .yellow:.red}
}
func widgetPercent(_ value:Double?)->String{value.map{String(format:"%.0f%%",$0)} ?? "—"}
func widgetMemory(_ value:UInt64?)->String{value.map{String(format:Double($0)<1073741824 ? "%.1f GB":"%.0f GB",Double($0)/1073741824)} ?? "—"}
func widgetDisk(_ value:UInt64)->String{value>=1_000_000_000_000 ? String(format:"%.2f TB",Double(value)/1e12):String(format:"%.0f GB",Double(value)/1e9)}

struct TemperaturePill:View {
 let value:Double?
 var label=""
 var body:some View{
  Text((label.isEmpty ? "":label+" ")+(value.map{String(format:"%.0f°",$0)} ?? "—"))
   .font(.system(size:9,weight:.semibold,design:.monospaced)).lineLimit(1).fixedSize()
   .foregroundStyle(WidgetColors.temperature(value)).padding(.horizontal,5).padding(.vertical,2)
   .background(WidgetColors.temperature(value).opacity(0.12),in:Capsule())
   .overlay(Capsule().strokeBorder(WidgetColors.temperature(value).opacity(0.35),lineWidth:0.5)).widgetAccentable()
   .accessibilityLabel((label.isEmpty ? "Temperature":label)+": "+(value.map{String(format:"%.0f °C",$0)} ?? "—"))
 }
}
struct PressurePill:View {
 let value:Int?
 let language:String
 private var title:String {switch value{case 0:return language=="en" ? "normal":"normální";case 1:return language=="en" ? "elevated":"zvýšený";case 2:return language=="en" ? "critical":"kritický";default:return language=="en" ? "pressure —":"tlak —"}}
 private var color:Color{value==0 ? .green:value==1 ? .yellow:value==2 ? .red:.secondary}
 var body:some View{Text(title).font(.system(size:9,weight:.medium,design:.monospaced)).lineLimit(1).foregroundStyle(color).padding(.horizontal,5).padding(.vertical,2).background(color.opacity(0.1),in:Capsule()).widgetAccentable()}
}
struct LoadDial:View {
 let value:Double?
 var size:CGFloat=60
 var body:some View{ZStack{
  Circle().stroke(.primary.opacity(0.08),lineWidth:size*0.1)
  if let value{Circle().trim(from:0,to:max(0,min(1,value/100))).stroke(WidgetColors.load(value),style:StrokeStyle(lineWidth:size*0.1,lineCap:.round)).rotationEffect(.degrees(-90)).widgetAccentable()}
  Text(widgetPercent(value)).font(.system(size:size*0.25,weight:.semibold,design:.monospaced)).monospacedDigit().minimumScaleFactor(0.6).lineLimit(1).padding(3)
 }.frame(width:size,height:size).accessibilityElement(children:.ignore).accessibilityLabel(widgetPercent(value))}
}
struct MemoryDial:View {
 let sample:WidgetSnapshot
 var size:CGFloat=70
 var language="cs"
 var gpuSubtitle=false
 var showCaption=true
 private var used:UInt64?{sample.memoryBreakdown?.used ?? sample.memory?.usedBytes}
 private var total:UInt64?{sample.memoryBreakdown?.total ?? sample.memory?.totalBytes}
 private var usedFraction:Double{guard let used,let total,total>0 else{return 0};return Double(used)/Double(total)}
 private var gpuFraction:Double{guard let held=sample.memoryBreakdown?.gpuHeld,let used,let total,total>0 else{return 0};return Double(min(held,used))/Double(total)}
 var body:some View{VStack(spacing:3){
  ZStack{
   Circle().stroke(.primary.opacity(0.08),lineWidth:size*0.105)
   Circle().trim(from:0,to:gpuFraction).stroke(WidgetColors.gpu,lineWidth:size*0.105).rotationEffect(.degrees(-90)).widgetAccentable()
   Circle().trim(from:gpuFraction,to:usedFraction).stroke(WidgetColors.memory,lineWidth:size*0.105).rotationEffect(.degrees(-90)).widgetAccentable()
   VStack(spacing:0){Text(used.map{String(format:"%.0f",Double($0)/1073741824)} ?? "—").font(.system(size:size*0.28,weight:.semibold));if size>45{Text("GB").font(.system(size:8)).foregroundStyle(.secondary)}}.monospacedDigit()
  }.frame(width:size,height:size)
  if showCaption{if size<50{Text(language=="en" ? "Memory":"Paměť").font(.system(size:8)).foregroundStyle(.secondary)}else{Text(gpuSubtitle ? "GPU "+widgetMemory(sample.memoryBreakdown?.gpuHeld):(total.map{"/ "+widgetMemory($0)} ?? "—")).font(.system(size:8)).foregroundStyle(gpuSubtitle ? WidgetColors.gpu:Color.secondary)}}
 }.accessibilityElement(children:.ignore).accessibilityLabel((language=="en" ? "Memory used ":"Paměť obsazeno ")+widgetMemory(used)+" / "+widgetMemory(total))}
}
/// Uses bucket timestamps, leaving gaps and absent data empty rather than
/// stretching a short startup history to fill an invented ten-minute interval.
struct TrendSparkline:View {
 let points:[TrendPoint]
 var kind:Metric
 var color:Color
 var memoryTotal:UInt64?
 private func value(_ p:TrendPoint,peak:Bool)->Double? {
  switch kind{case .gpu:return peak ? p.gpuPeak:p.gpu
  case .memory:guard let used=p.memoryUsed,let total=memoryTotal,total>0 else{return nil};return Double(used)/Double(total)*100
  default:return peak ? p.cpuPeak:p.cpu}
 }
 var body:some View{
  GeometryReader{g in
   let sorted=points.sorted{$0.t<$1.t},end=(sorted.last.map{$0.t+10} ?? 0),start=end-600
   ZStack{
    Path{p in for y in [0.0,0.5,1.0]{p.move(to:CGPoint(x:0,y:g.size.height*y));p.addLine(to:CGPoint(x:g.size.width,y:g.size.height*y))}}.stroke(.primary.opacity(0.08),lineWidth:0.5)
    ForEach([false,true],id:\.self){peak in
     Path{path in
      var previous:Double?
      for point in sorted {
       guard let value=value(point,peak:peak) else{previous=nil;continue}
       let x=(point.t-start)/600*g.size.width,y=(1-min(100,max(0,value))/100)*g.size.height
       let position=CGPoint(x:x,y:y)
       if let prior=previous,point.t-prior<=10.5{path.addLine(to:position)}else{path.move(to:position);path.addLine(to:CGPoint(x:x+1,y:y))}
       previous=point.t
      }
     }.stroke(color.opacity(peak ? 0.5:1),style:StrokeStyle(lineWidth:peak ? 1:1.5,dash:peak ? [3,3]:[])).widgetAccentable()
    }
    if points.isEmpty{Text("—").font(.caption).foregroundStyle(.secondary)}
   }
  }.accessibilityLabel("10 min")
 }
}
struct GPUConsumersView:View {
 let sample:WidgetSnapshot
 let language:String
 var limit=5
 var showTitle=true
 var body:some View{VStack(alignment:.leading,spacing:4){
  if showTitle{HStack{Text(language=="en" ? "GPU QUEUE TIME · EST.":"ČAS FRONT GPU · ODHAD");Spacer();Text(sample.gpuWindowSeconds.map{"\($0) s"} ?? "—")}.font(.system(size:9)).foregroundStyle(.secondary)}
  if let rows=sample.gpuConsumers {
   ForEach(Array(rows.prefix(limit).enumerated()),id:\.offset){_,row in
    HStack{Text(row.name).lineLimit(1);Spacer(minLength:2);Text(String(format:"%.1f%%",row.percent)).foregroundStyle(WidgetColors.gpu).monospacedDigit().widgetAccentable()}.font(.system(size:10))
   }
   if rows.isEmpty{Text(language=="en" ? "No measured GPU work":"Bez naměřené GPU práce").font(.system(size:9)).foregroundStyle(.secondary)}
  }else{Text(language=="en" ? "GPU processes unavailable":"Procesy GPU nejsou dostupné").font(.system(size:9)).foregroundStyle(.secondary)}
 }}
}
struct DiskRow:View {
 let disk:DiskSpace
 var language="cs"
 var compact=false
 var body:some View{VStack(alignment:.leading,spacing:compact ? 4:6){
  HStack(spacing:3){Text(disk.name).font(.system(size:compact ? 10:11,weight:.semibold)).lineLimit(1);Spacer(minLength:0);if !compact || disk.temperature != nil{TemperaturePill(value:disk.temperature,label:"SSD")}}
  GeometryReader{g in
   let total=Double(max(1,disk.total)),data=Double(disk.dataUsed ?? disk.used)/total,system=Double(disk.systemUsed ?? 0)/total
   ZStack(alignment:.leading){Capsule().fill(.primary.opacity(0.08));HStack(spacing:0){Rectangle().fill(.blue).frame(width:g.size.width*data);Rectangle().fill(.blue.opacity(0.4)).frame(width:g.size.width*system)}}.clipShape(Capsule())
  }.frame(height:7).widgetAccentable()
  HStack(spacing:3){Text((language=="en" ? "used ":"obs. ")+widgetDisk(disk.used));Spacer(minLength:0);Text((language=="en" ? "free ":"volno ")+widgetDisk(disk.free))}.font(.system(size:9)).foregroundStyle(.secondary).lineLimit(1).minimumScaleFactor(0.7)
  if !compact{HStack{Text((disk.physicalDevice ?? disk.fs)+" · "+widgetDisk(disk.total));Spacer();if let data=disk.dataUsed,let system=disk.systemUsed{Text("Data "+widgetDisk(data)+" · "+(language=="en" ? "system ":"systém ")+widgetDisk(system))}}.font(.system(size:8)).foregroundStyle(.secondary).lineLimit(1).minimumScaleFactor(0.7)}
 }.accessibilityElement(children:.combine)}
}

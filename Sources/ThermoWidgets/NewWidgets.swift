import SwiftUI
import WidgetKit
import AppIntents
import ThermoCore

struct MonitoredMac:AppEntity {
 static var typeDisplayRepresentation:TypeDisplayRepresentation="Mac"
 static var defaultQuery=MonitoredMacQuery()
 var id:String
 var name:String
 var displayRepresentation:DisplayRepresentation{DisplayRepresentation(title:"\(name)")}
}
struct MonitoredMacQuery:EntityQuery {
 func entities(for identifiers:[String])async throws->[MonitoredMac]{let all=WidgetFiles.hosts();return identifiers.compactMap{id in all.first{$0.id==id}.map{MonitoredMac(id:$0.id,name:$0.name)}}}
 func suggestedEntities()async throws->[MonitoredMac]{WidgetFiles.hosts().map{MonitoredMac(id:$0.id,name:$0.name)}}
 func defaultResult()async->MonitoredMac?{nil}
}
struct MachineIDOptions:DynamicOptionsProvider {
 func results()async throws->[String]{WidgetFiles.activeHostChoices().map(\.label)}
 func defaultResult()async->String?{nil}
}
struct MacWidgetConfiguration:WidgetConfigurationIntent {
 static var title:LocalizedStringResource="Mac"
 @Parameter(title:"Legacy Mac") var machine:MonitoredMac?
 @Parameter(title:"Mac",optionsProvider:MachineIDOptions()) var sourceID:String?
 static var parameterSummary:some ParameterSummary{Summary{\.$sourceID}}
}
struct FleetConfiguration:WidgetConfigurationIntent {
 static var title:LocalizedStringResource="Všechny Macy"
 @Parameter(title:"Legacy Macs") var machines:[MonitoredMac]?
 @Parameter(title:"Macy (prázdné = všechny)",optionsProvider:MachineIDOptions()) var sourceIDs:[String]?
 static var parameterSummary:some ParameterSummary{Summary{\.$sourceIDs}}
}
struct BigOptions:DynamicOptionsProvider {
 func results()async throws->[String]{widgetLanguage()=="en" ? ["CPU / GPU / Memory","Temperature","CPU","GPU","Memory"]:["CPU / GPU / Paměť","Teplota","CPU","GPU","Paměť"]}
 func defaultResult()async->String?{nil}
}
struct BigConfiguration:WidgetConfigurationIntent {
 static var title:LocalizedStringResource="Velká čísla"
 @Parameter(title:"Legacy Mac") var machine:MonitoredMac?
 @Parameter(title:"Mac",optionsProvider:MachineIDOptions()) var sourceID:String?
 @Parameter(title:"Zobrazení",optionsProvider:BigOptions()) var focus:String?
 static var parameterSummary:some ParameterSummary{Summary{\.$sourceID;\.$focus}}
}
struct ProcessOptions:DynamicOptionsProvider {
 func results()async throws->[String]{widgetLanguage()=="en" ? ["Average cores","CPU time"]:["Průměr jader","Čas CPU"]}
 func defaultResult()async->String?{nil}
}
struct ProcessesConfiguration:WidgetConfigurationIntent {
 static var title:LocalizedStringResource="Procesy za 30 s"
 @Parameter(title:"Legacy Mac") var machine:MonitoredMac?
 @Parameter(title:"Mac",optionsProvider:MachineIDOptions()) var sourceID:String?
 @Parameter(title:"Hodnoty",optionsProvider:ProcessOptions()) var units:String?
 static var parameterSummary:some ParameterSummary{Summary{\.$sourceID;\.$units}}
}
struct HostEntry:TimelineEntry {
 var date:Date
 var host:WidgetHost
 var sample:WidgetSnapshot?
 var option:String?
 var language:String
 var expired=false
 func text(_ cs:String,_ en:String)->String{language=="en" ? en:cs}
 var missing:String{text("Spusť Thermo na vybraném Macu.","Open Thermo on this Mac.")}
}
func widgetLanguage()->String{(try? WidgetFiles.boundedRead(WidgetFiles.directory.appendingPathComponent("language.json"))).flatMap{try? JSONDecoder().decode(String.self,from:$0)} ?? "cs"}
struct WidgetHostContext {
 let hosts:[WidgetHost]=WidgetFiles.hosts()
 let localID:String?=WidgetFiles.localHostID()
 let choices:[WidgetHostChoice]=WidgetFiles.hostChoices()
 let language:String=widgetLanguage()
}
func hostEntry(_ sourceID:String?,option:String?=nil,context supplied:WidgetHostContext?=nil)->HostEntry {
 let context=supplied ?? WidgetHostContext()
 // A configured UUID never falls back to a different host. Hidden legacy
 // entity parameters are deliberately ignored; nil means this local Mac.
 let id=WidgetFiles.resolvedHostID(configured:sourceID,local:context.localID,choices:context.choices),sample=id.flatMap{WidgetFiles.snapshot(id:$0)}
 let name=sample?.host.name ?? context.hosts.first{$0.id==id}?.name ?? "Mac"
 if UserDefaults.standard.bool(forKey:"widgetDiagnostics"),let directory=FileManager.default.urls(for:.cachesDirectory,in:.userDomainMask).first{
  let diagnostic:[String:Any]=["sourceID":sourceID ?? "none","resolvedHostID":id ?? "none","renderedHostID":sample?.host.id ?? "none","renderedHostName":name,"option":option ?? "none","timestamp":Date().timeIntervalSince1970]
  if let data=try? JSONSerialization.data(withJSONObject:diagnostic,options:[.sortedKeys]){try? FileManager.default.createDirectory(at:directory,withIntermediateDirectories:true);try? data.write(to:directory.appendingPathComponent("Thermo-new-selection-"+(id ?? "default")+".json"),options:.atomic)}
  WidgetCenter.shared.getCurrentConfigurations{ result in
   guard case .success(let widgets)=result else{return}
   let rows=widgets.compactMap{w -> [String:String]? in
    var id:String?,option:String?
    switch w.kind {
    case "ThermoPower":id=w.widgetConfigurationIntent(of:MacWidgetConfiguration.self)?.sourceID
    case "ThermoBigNumbers":let c=w.widgetConfigurationIntent(of:BigConfiguration.self);id=c?.sourceID;option=c?.focus
    case "ThermoTopProcesses":let c=w.widgetConfigurationIntent(of:ProcessesConfiguration.self);id=c?.sourceID;option=c?.units
    case "ThermoFleet":id=w.widgetConfigurationIntent(of:FleetConfiguration.self)?.sourceIDs?.joined(separator:",")
    default:return nil
    }
    return ["kind":w.kind,"family":String(describing:w.family),"sourceID":id ?? "default-local","option":option ?? "default"]
   }
   if let data=try? JSONSerialization.data(withJSONObject:rows,options:[.sortedKeys]){let file=directory.appendingPathComponent("Thermo-new-configurations.json");try? data.write(to:file,options:.atomic);try? FileManager.default.setAttributes([.posixPermissions:0o600],ofItemAtPath:file.path)}
  }

 }
 return HostEntry(date:Date(),host:WidgetHost(id:id ?? "",name:name),sample:sample,option:option,language:context.language,expired:sample.map{Date().timeIntervalSince($0.updatedAt)>2400 || $0.updatedAt.timeIntervalSinceNow>5} ?? true)
}
func hostTimeline(_ entry:HostEntry)->Timeline<HostEntry>{var stale=entry;stale.date=max(Date().addingTimeInterval(1),(entry.sample?.updatedAt ?? Date()).addingTimeInterval(2400));stale.expired=true;return Timeline(entries:[entry,stale],policy:.after(Date().addingTimeInterval(1800)))}
struct PowerProvider:AppIntentTimelineProvider {
 func placeholder(in context:Context)->HostEntry{HostEntry(date:Date(),host:WidgetHost(id:"",name:"Thermo"),language:"cs")}
 func snapshot(for configuration:MacWidgetConfiguration,in context:Context)async->HostEntry{hostEntry(configuration.sourceID)}
 func timeline(for configuration:MacWidgetConfiguration,in context:Context)async->Timeline<HostEntry>{hostTimeline(hostEntry(configuration.sourceID))}
}
func bigOption(_ focus:String?)->String {
 switch focus{case "cpu","CPU":return "cpu";case "GPU","gpu":return "gpu";case "Paměť","Memory","memory":return "memory";case "temperature","Teplota","Temperature":return "temperature";default:return "combined"}
}
struct BigProvider:AppIntentTimelineProvider {
 func placeholder(in context:Context)->HostEntry{HostEntry(date:Date(),host:WidgetHost(id:"",name:"Thermo"),language:widgetLanguage())}
 func snapshot(for configuration:BigConfiguration,in context:Context)async->HostEntry{hostEntry(configuration.sourceID,option:bigOption(configuration.focus))}
 func timeline(for configuration:BigConfiguration,in context:Context)async->Timeline<HostEntry>{hostTimeline(hostEntry(configuration.sourceID,option:bigOption(configuration.focus)))}
}
struct ProcessesProvider:AppIntentTimelineProvider {
 func placeholder(in context:Context)->HostEntry{HostEntry(date:Date(),host:WidgetHost(id:"",name:"Thermo"),language:"cs")}
 func snapshot(for configuration:ProcessesConfiguration,in context:Context)async->HostEntry{hostEntry(configuration.sourceID,option:["seconds","Čas CPU","CPU time"].contains(configuration.units ?? "") ? "seconds":"cores")}
 func timeline(for configuration:ProcessesConfiguration,in context:Context)async->Timeline<HostEntry>{hostTimeline(hostEntry(configuration.sourceID,option:["seconds","Čas CPU","CPU time"].contains(configuration.units ?? "") ? "seconds":"cores"))}
}
struct FleetEntry:TimelineEntry {var date:Date;var rows:[HostEntry];var language:String}
struct FleetProvider:AppIntentTimelineProvider {
 func placeholder(in context:Context)->FleetEntry{FleetEntry(date:Date(),rows:[],language:"cs")}
 func snapshot(for configuration:FleetConfiguration,in context:Context)async->FleetEntry{make(configuration)}
 func timeline(for configuration:FleetConfiguration,in context:Context)async->Timeline<FleetEntry>{let entry=make(configuration);var stale=entry;stale.date=max(Date().addingTimeInterval(1),(entry.rows.compactMap{$0.sample?.updatedAt}.min() ?? Date()).addingTimeInterval(2400));stale.rows=stale.rows.map{var row=$0;row.expired=true;return row};return Timeline(entries:[entry,stale],policy:.after(Date().addingTimeInterval(1800)))}
 private func make(_ c:FleetConfiguration)->FleetEntry {
  let context=WidgetHostContext(),configured=c.sourceIDs
  let ids=(configured?.isEmpty==false ? configured!:context.hosts.map(\.id))
  var seen=Set<String>()
  let rows=ids.compactMap{WidgetFiles.resolvedHostID(configured:$0,local:context.localID,choices:context.choices)}.filter{seen.insert($0).inserted}.prefix(16).map{hostEntry($0,context:context)}
  return FleetEntry(date:Date(),rows:rows,language:context.language)
 }
}
struct SnapshotFooter:View {
 var entry:HostEntry
 var date:Date?
 var body:some View{HStack(spacing:4){if entry.expired{Image(systemName:"clock.badge.exclamationmark")};Text(entry.text("Snímek","Snapshot"));if let date=date ?? entry.sample?.updatedAt{Text(date,style:.relative)}else{Text("—")};Spacer(minLength:0)}.font(.caption2).foregroundStyle(.secondary).lineLimit(1)}
}
struct WidgetMemoryView:View {
 let memory:MemoryReading
 let language:String
 private var locale:Locale{Locale(identifier:language=="en" ? "en_US":"cs_CZ")}
 private func number(_ value:Double)->String{value.formatted(.number.precision(.fractionLength(1)).locale(locale))}
 var body:some View{HStack(spacing:4){
  Text("RAM \(number(memory.percent)) %").foregroundStyle(.secondary)
  Spacer(minLength:4)
  // Binary GB (2^30 B) under a "GB" label, as Activity Monitor, the main window and Home Hub show RAM.
  Text("\(number(Double(memory.usedBytes)/1073741824)) / \(number(Double(memory.totalBytes)/1073741824)) GB")
 }.font(.caption2).monospacedDigit().lineLimit(1).minimumScaleFactor(0.8)
 .accessibilityElement(children:.combine)}
}
struct MacHeader:View {var entry:HostEntry;var title:String;var symbol:String
 var body:some View{HStack{Image(systemName:symbol).foregroundStyle(WidgetColors.cpu).widgetAccentable();Text(title).font(.caption.weight(.semibold)).lineLimit(1);Spacer(minLength:2);Text(entry.host.name).font(.caption2).foregroundStyle(.secondary).lineLimit(1)}}
}
let widgetProcessPalette:[Color]=[Color(red:1,green:0.78,blue:0.20),Color(red:0.52,green:0.49,blue:1),Color(red:0.10,green:0.77,blue:0.82),Color(red:0.97,green:0.39,blue:0.62),Color(red:0.36,green:0.78,blue:0.50),Color(red:0.99,green:0.53,blue:0.25),Color(red:0.37,green:0.64,blue:1),Color(red:0.80,green:0.48,blue:0.95)]
struct PowerHistory:View {
 let history:[PowerBin]
 var body:some View {
  GeometryReader { g in
   let maximum=max(10,history.compactMap{$0.values?.total}.max() ?? 10)
   HStack(alignment:.bottom,spacing:2) {
    ForEach(0..<30,id:\.self) { i in
     let offset=i-(30-history.count)
     let value=history.indices.contains(offset) ? history[offset].values:nil
     ZStack(alignment:.bottom) {
      RoundedRectangle(cornerRadius:1).fill(.primary.opacity(0.06))
      if let v=value {
       VStack(spacing:0) {
        Rectangle().fill(WidgetColors.memory).frame(height:CGFloat(v.ane/maximum)*g.size.height)
        Rectangle().fill(WidgetColors.gpu).frame(height:CGFloat(v.gpu/maximum)*g.size.height)
        Rectangle().fill(WidgetColors.cpu).frame(height:CGFloat(v.cpu/maximum)*g.size.height)
       }
      }
     }
    }
   }
  }.accessibilityLabel("CPU, GPU, ANE · W · 10 s / bar")
 }
}
struct PowerWidgetView:View {
 @Environment(\.widgetFamily) var widgetFamily
 #if THERMO_WIDGET_RENDERER
 var family:WidgetFamily = .systemMedium
 #else
 var family:WidgetFamily{widgetFamily}
 #endif
 let entry:HostEntry
 var body:some View{VStack(alignment:.leading,spacing:family == .systemLarge ? 8:4){
  MacHeader(entry:entry,title:entry.sample?.power.map{!$0.isAppleEstimate} == true ? entry.text("Příkon","Power"):entry.text("Příkon čipu","Chip power"),symbol:"bolt.fill")
  if let p=entry.sample?.power{
   HStack(alignment:.firstTextBaseline){Text(p.values.map{String(format:"%.1f",$0.total)} ?? "—").font(.system(size:family == .systemLarge ? 48:30,weight:.semibold,design:.rounded)).minimumScaleFactor(0.7);Text("W").font(.title3);Spacer();Text(p.estimated ? entry.text("Průměr 5 s\nodhad","5 s average\nestimate"):entry.text("Průměr 5 s\nměřeno","5 s average\nmeasured")).font(.caption2).foregroundStyle(.secondary).multilineTextAlignment(.trailing)}.monospacedDigit()
   PowerHistory(history:p.history).widgetAccentable().frame(minHeight:family == .systemLarge ? 60:14)
   if let v=p.values{HStack{component("CPU",v.cpu,WidgetColors.cpu);Spacer();component("GPU",v.gpu,WidgetColors.gpu);if p.showsANE{Spacer();component("ANE",v.ane,WidgetColors.memory)}}}else{Text(entry.text(p.ageSeconds==nil ? "Zdroj nedostupný":((p.ageSeconds ?? 0)<=3 && p.coveredSeconds<4.5 ? "Sbírám úplný interval…":"Zdroj bez aktuálních dat"),p.ageSeconds==nil ? "Source unavailable":((p.ageSeconds ?? 0)<=3 && p.coveredSeconds<4.5 ? "Collecting full interval…":"No current source data"))).font(.caption).foregroundStyle(.secondary)}
   if family == .systemLarge{Text(p.isAppleEstimate ? entry.text("CPU + GPU + ANE · 10 s / sloupec\nOdhad nezahrnuje celý Mac ze zásuvky.","CPU + GPU + ANE · 10 s per bar\nEstimate excludes whole-Mac wall power."):entry.text("\(p.showsANE ? "CPU + GPU + ANE":"CPU + GPU") · 10 s / sloupec\nZdroj: \(p.source)","\(p.showsANE ? "CPU + GPU + ANE":"CPU + GPU") · 10 s per bar\nSource: \(p.source)")).font(.caption2).foregroundStyle(.secondary);Spacer(minLength:0)}
   if let age=p.ageSeconds,age>3,let date=entry.sample?.updatedAt.addingTimeInterval(-age){HStack{Text(entry.text("Zdroj","Source"));Text(date,style:.relative)}.font(.caption2).foregroundStyle(.secondary)}
   SnapshotFooter(entry:entry,date:entry.sample?.updatedAt)
  }else{Spacer();Text(entry.text("Příkon není na hostiteli dostupný.","Power data unavailable on this host.")).font(.caption).foregroundStyle(.secondary);Spacer();SnapshotFooter(entry:entry)}
 }.environment(\.locale,Locale(identifier:entry.language=="en" ? "en_US":"cs_CZ")).containerBackground(.fill.tertiary,for:.widget).widgetURL(ThermoRoute.url(host:entry.host.id,view:"power"))}
 func component(_ title:String,_ value:Double,_ color:Color)->some View{HStack(spacing:3){Circle().fill(color).frame(width:5,height:5);Text(String(format:"%@ %.1f W",title,value)).lineLimit(1).minimumScaleFactor(0.75)}.font(.caption2)}
}
struct BigNumbersView:View {
 @Environment(\.widgetFamily) var widgetFamily
 #if THERMO_WIDGET_RENDERER
 var family:WidgetFamily = .systemMedium
 #else
 var family:WidgetFamily{widgetFamily}
 #endif
 let entry:HostEntry
 var body:some View{VStack(alignment:.leading,spacing:7){
  MacHeader(entry:entry,title:entry.text("Velká čísla","Big numbers"),symbol:"waveform.path")
  if let s=entry.sample{
   if family == .systemMedium && (entry.option==nil || entry.option=="combined"){
    HStack(alignment:.top,spacing:12){
     number("CPU",widgetPercent(s.cpu),size:34){TemperaturePill(value:s.cpuTemperature)}
     Spacer(minLength:0)
     number("GPU",widgetPercent(s.gpu),size:34){TemperaturePill(value:s.gpuTemperature)}
     Spacer(minLength:0)
     number(entry.text("Paměť","Memory"),widgetMemory(s.memoryBreakdown?.used ?? s.memory?.usedBytes),size:30){PressurePill(value:s.memoryBreakdown?.pressure,language:entry.language)}
    }
   }else{
    let option=entry.option ?? "temperature"
    switch option{
    case "cpu":number("CPU",widgetPercent(s.cpu),size:48){TemperaturePill(value:s.cpuTemperature,label:"CPU")}
    case "gpu":number("GPU",widgetPercent(s.gpu),size:48){TemperaturePill(value:s.gpuTemperature,label:"GPU")}
    case "memory":number(entry.text("Paměť","Memory"),widgetMemory(s.memoryBreakdown?.used ?? s.memory?.usedBytes),size:40){PressurePill(value:s.memoryBreakdown?.pressure,language:entry.language)}
    default:number(entry.text("Teplota čipu","Chip temperature"),s.temperature.map{String(format:"%.0f°",$0)} ?? "—",size:54){TemperaturePill(value:s.gpuTemperature,label:"GPU")}
    }
   }
   Spacer(minLength:0)
   SnapshotFooter(entry:entry)
  }else{Spacer();Text(entry.missing).font(.caption);Spacer();SnapshotFooter(entry:entry)}
 }.fontDesign(.monospaced).environment(\.locale,Locale(identifier:entry.language=="en" ? "en_US":"cs_CZ")).containerBackground(.fill.tertiary,for:.widget).widgetURL(ThermoRoute.url(host:entry.host.id,view:entry.option=="cpu" ? "cpu":"overview"))}
 private func number<Detail:View>(_ title:String,_ value:String,size:CGFloat,@ViewBuilder detail:()->Detail)->some View{
  VStack(alignment:.leading,spacing:6){Text(title).font(.system(size:10)).foregroundStyle(.secondary);Text(value).font(.system(size:size,weight:.semibold,design:.monospaced)).lineLimit(1).minimumScaleFactor(0.65).monospacedDigit().widgetAccentable();detail()}
 }
}
struct ProcessesWidgetView:View {
 @Environment(\.widgetFamily) var widgetFamily
 #if THERMO_WIDGET_RENDERER
 var family:WidgetFamily = .systemMedium
 #else
 var family:WidgetFamily{widgetFamily}
 #endif
 let entry:HostEntry
 var body:some View{VStack(alignment:.leading,spacing:family == .systemLarge ? 7:3){
  MacHeader(entry:entry,title:entry.text("Top procesy · 30 s","Top processes · 30 s"),symbol:"chart.bar.fill")
  if let window=entry.sample?.topProcesses30{
   let seconds=entry.option=="seconds",limit=family == .systemLarge ? 5:3
   HStack{Text(entry.text("Proces","Process"));Spacer();Text(seconds ? entry.text("Čas CPU","CPU time"):entry.text("Průměr jader","Average cores"));Text("GPU≈").frame(width:42,alignment:.trailing)}.font(.caption2).foregroundStyle(.secondary)
   ForEach(Array(window.rows.prefix(limit).enumerated()),id:\.offset){_,row in
    if let url=ThermoRoute.url(host:entry.host.id,view:"process",owner:row.owner.identity){Link(destination:url){HStack(spacing:6){Circle().fill(widgetProcessPalette[row.color]).frame(width:6,height:6);VStack(alignment:.leading,spacing:2){HStack{Text(row.owner.name).font(family == .systemLarge ? .caption:.caption2).lineLimit(1);Spacer();Text(seconds ? String(format:"%.1f s",Double(row.cpuNS)/1e9):String(format:"%.2f",Double(row.cpuNS)/Double(max(1,window.spanNS)))).font(family == .systemLarge ? .caption.weight(.semibold):.caption2.weight(.semibold)).monospacedDigit();Text(entry.sample?.gpuConsumers?.first{$0.owner==row.owner.identity}.map{String(format:"%.0f%%",$0.percent)} ?? "—").font(.caption2).foregroundStyle(WidgetColors.gpu).frame(width:42,alignment:.trailing)};GeometryReader{g in Rectangle().fill(widgetProcessPalette[row.color]).widgetAccentable().frame(width:max(1,g.size.width*Double(row.cpuNS)/Double(max(1,window.rows.first?.cpuNS ?? 1))))}.frame(height:family == .systemLarge ? 3:2)}}.foregroundStyle(.primary)}.buttonStyle(.plain)}
   }
   if window.rows.isEmpty{Text(entry.text("Bez procesových dat v intervalu.","No process data in this window.")).font(.caption).foregroundStyle(.secondary)}
   if family == .systemLarge{Spacer(minLength:0);Text(entry.text("1,00 = 100 % jednoho jádra · okno 30 s před snímkem\nGPU≈ = čas front GPU, odhad, může být přes 100 %","1.00 = 100% of one core · 30 s window before the snapshot\nGPU≈ = GPU queue time, estimate, can exceed 100%")).font(.caption2).foregroundStyle(.secondary)}
   else{Text(entry.text("GPU≈ = čas front GPU, odhad (i přes 100 %)","GPU≈ = GPU queue time, estimate (can exceed 100%)")).font(.system(size:9)).foregroundStyle(.secondary).lineLimit(1).minimumScaleFactor(0.8)}
   if window.ageSeconds>(window.fromCounters ? 12:3),let date=entry.sample?.updatedAt.addingTimeInterval(-window.ageSeconds){HStack{Text(entry.text("Zdroj","Source"));Text(date,style:.relative)}.font(.caption2).foregroundStyle(.secondary)}
   // Without the scheduler trace (on demand since 0.13) the host reads per-process counters: own processes only.
   if window.fromCounters{Text(entry.text("Čítače CPU · bez systémových procesů","CPU counters · without system processes")).font(.caption2).foregroundStyle(.secondary).lineLimit(1).minimumScaleFactor(0.8)}
   else if window.knownMinimum{Text(String(format:entry.text("≥ známé minimum · %.1f / 30 s","≥ known minimum · %.1f / 30 s"),Double(window.coveredNS)/1e9)).font(.caption2).foregroundStyle(.secondary)}
   SnapshotFooter(entry:entry,date:entry.sample?.updatedAt)
  }else{Spacer();Text(entry.text("Hostitel neposkytuje 30s rozpad.","Host does not provide 30 s attribution.")).font(.caption).foregroundStyle(.secondary);Spacer();SnapshotFooter(entry:entry)}
 }.environment(\.locale,Locale(identifier:entry.language=="en" ? "en_US":"cs_CZ")).containerBackground(.fill.tertiary,for:.widget).widgetURL(ThermoRoute.url(host:entry.host.id))}
}
struct FleetWidgetView:View {
 @Environment(\.widgetFamily) var widgetFamily
 #if THERMO_WIDGET_RENDERER
 var family:WidgetFamily = .systemMedium
 #else
 var family:WidgetFamily{widgetFamily}
 #endif
 let entry:FleetEntry
 private var large:Bool{family == .systemLarge}
 private func t(_ cs:String,_ en:String)->String{entry.language=="en" ? en:cs}
 var body:some View{VStack(alignment:.leading,spacing:large ? 12:5){
  HStack{Text(t("VŠECHNY MACY","ALL MACS")).font(.system(size:10,weight:.semibold));Spacer();Text("\(entry.rows.count)").font(.caption2).foregroundStyle(.secondary)}
  if !large{HStack(spacing:8){Color.clear.frame(width:80,height:1);Text("CPU").frame(width:28);Text("GPU").frame(width:28);Text(t("RAM","RAM")).frame(width:28);Spacer()}.font(.system(size:8)).foregroundStyle(.secondary)}
  let limit=3
  ForEach(Array(entry.rows.prefix(limit).enumerated()),id:\.offset){_,row in
   Link(destination:ThermoRoute.url(host:row.host.id) ?? URL(string:"thermo://host/")!){
    VStack(spacing:large ? 7:3){
     HStack(spacing:large ? 12:8){
      VStack(alignment:.leading,spacing:3){Text(row.host.name).font(.system(size:11,weight:.semibold)).lineLimit(1);if let date=row.sample?.updatedAt{Text(date,style:.relative).font(.system(size:8)).foregroundStyle(.secondary)}else{Text("—").font(.caption2)}}.frame(width:80,alignment:.leading)
      if let s=row.sample{
       VStack(spacing:3){if large{Text("CPU").font(.system(size:8)).foregroundStyle(.secondary)};LoadDial(value:s.cpu,size:large ? 43:28)}
       VStack(spacing:3){if large{Text("GPU").font(.system(size:8)).foregroundStyle(.secondary)};LoadDial(value:s.gpu,size:large ? 43:28)}
       MemoryDial(sample:s,size:large ? 43:28,language:entry.language,showCaption:large)
       Spacer(minLength:0)
       TemperaturePill(value:s.cpuTemperature)
      }else{Spacer();Text(row.text("Nedostupná data","No data")).font(.system(size:10)).foregroundStyle(.secondary)}
      if row.expired{Image(systemName:"clock.badge.exclamationmark").font(.system(size:8)).foregroundStyle(.secondary)}
     }
     if large,let s=row.sample{HStack{TemperaturePill(value:s.gpuTemperature,label:"GPU");Spacer();PressurePill(value:s.memoryBreakdown?.pressure,language:entry.language);if let p=s.power?.values{Text(String(format:"%.0f W",p.total)).font(.system(size:9)).foregroundStyle(.secondary)}}}
    }.foregroundStyle(.primary)
   }.buttonStyle(.plain)
   if large && row.host.id != entry.rows.prefix(limit).last?.host.id{Divider()}
  }
  if entry.rows.isEmpty{Text(t("Spusť Thermo a přidej Mac.","Open Thermo and add a Mac.")).font(.caption).foregroundStyle(.secondary)}
  Spacer(minLength:0)
  if entry.rows.count>limit{Text(t("+ dalších \(entry.rows.count-limit)","+ \(entry.rows.count-limit) more")).font(.system(size:9)).foregroundStyle(.secondary)}
  if large{Text(t("Snímky · CPU / GPU / Paměť","Snapshots · CPU / GPU / Memory")).font(.system(size:9)).foregroundStyle(.secondary)}
 }.fontDesign(.monospaced).environment(\.locale,Locale(identifier:entry.language=="en" ? "en_US":"cs_CZ")).containerBackground(.fill.tertiary,for:.widget)}
}
struct FleetWidget:Widget {var body:some WidgetConfiguration{AppIntentConfiguration(kind:"ThermoFleet",intent:FleetConfiguration.self,provider:FleetProvider()){FleetWidgetView(entry:$0)}.configurationDisplayName("Všechny Macy").description("CPU, GPU, paměť a teploty vybraných Maců.").supportedFamilies([.systemMedium,.systemLarge])}}
struct PowerWidget:Widget {var body:some WidgetConfiguration{AppIntentConfiguration(kind:"ThermoPower",intent:MacWidgetConfiguration.self,provider:PowerProvider()){PowerWidgetView(entry:$0)}.configurationDisplayName("Příkon v čase").description("Odhad CPU, GPU a ANE ve wattech. Historie po 10 s.").supportedFamilies([.systemMedium,.systemLarge])}}
struct BigNumbersWidget:Widget {var body:some WidgetConfiguration{AppIntentConfiguration(kind:"ThermoBigNumbers",intent:BigConfiguration.self,provider:BigProvider()){BigNumbersView(entry:$0)}.configurationDisplayName("Velká čísla").description("CPU, GPU, paměť nebo teplota ve velkém.").supportedFamilies([.systemSmall,.systemMedium])}}
struct TopProcessesWidget:Widget {var body:some WidgetConfiguration{AppIntentConfiguration(kind:"ThermoTopProcesses",intent:ProcessesConfiguration.self,provider:ProcessesProvider()){ProcessesWidgetView(entry:$0)}.configurationDisplayName("Procesy za 30 s").description("Přesné CPU časy za 30 s před pořízením snímku.").supportedFamilies([.systemMedium,.systemLarge])}}
#if !THERMO_WIDGET_RENDERER
@main struct ThermoWidgetBundle:WidgetBundle {var body:some Widget{ThermoWidgets();FleetWidget();PowerWidget();BigNumbersWidget();TopProcessesWidget()}}

#endif

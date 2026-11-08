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
 func results()async throws->[String]{widgetLanguage()=="en" ? ["Temperature and CPU","Temperature","CPU"]:["Teplota a CPU","Teplota","CPU"]}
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
 var sample:WidgetSample?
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
 let id=WidgetFiles.resolvedHostID(configured:sourceID,local:context.localID,choices:context.choices),sample=id.flatMap{WidgetFiles.sample(id:$0)}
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
struct BigProvider:AppIntentTimelineProvider {
 func placeholder(in context:Context)->HostEntry{HostEntry(date:Date(),host:WidgetHost(id:"",name:"Thermo"),language:"cs")}
 func snapshot(for configuration:BigConfiguration,in context:Context)async->HostEntry{hostEntry(configuration.sourceID,option:["cpu","CPU"].contains(configuration.focus ?? "") ? "cpu":(["temperature","Teplota","Temperature"].contains(configuration.focus ?? "") ? "temperature":"combined"))}
 func timeline(for configuration:BigConfiguration,in context:Context)async->Timeline<HostEntry>{hostTimeline(hostEntry(configuration.sourceID,option:["cpu","CPU"].contains(configuration.focus ?? "") ? "cpu":(["temperature","Teplota","Temperature"].contains(configuration.focus ?? "") ? "temperature":"combined")))}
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
 var body:some View{HStack{Image(systemName:symbol).foregroundStyle(.purple);Text(title).font(.caption.weight(.semibold)).lineLimit(1);Spacer(minLength:2);Text(entry.host.name).font(.caption2).foregroundStyle(.secondary).lineLimit(1)}}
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
        Rectangle().fill(.yellow).frame(height:CGFloat(v.ane/maximum)*g.size.height)
        Rectangle().fill(.cyan).frame(height:CGFloat(v.gpu/maximum)*g.size.height)
        Rectangle().fill(.purple).frame(height:CGFloat(v.cpu/maximum)*g.size.height)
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
  MacHeader(entry:entry,title:entry.text("Příkon čipu","Chip power"),symbol:"bolt.fill")
  if let p=entry.sample?.power{
   HStack(alignment:.firstTextBaseline){Text(p.values.map{String(format:"%.1f",$0.total)} ?? "—").font(.system(size:family == .systemLarge ? 48:30,weight:.semibold,design:.rounded)).minimumScaleFactor(0.7);Text("W").font(.title3);Spacer();Text(entry.text("Průměr 5 s\nodhad","5 s average\nestimate")).font(.caption2).foregroundStyle(.secondary).multilineTextAlignment(.trailing)}.monospacedDigit()
   PowerHistory(history:p.history).frame(minHeight:family == .systemLarge ? 60:14)
   if let v=p.values{HStack{component("CPU",v.cpu,.purple);Spacer();component("GPU",v.gpu,.cyan);Spacer();component("ANE",v.ane,.yellow)}}else{Text(entry.text(p.ageSeconds==nil ? "Zdroj nedostupný":((p.ageSeconds ?? 0)<=3 && p.coveredSeconds<4.5 ? "Sbírám úplný interval…":"Zdroj bez aktuálních dat"),p.ageSeconds==nil ? "Source unavailable":((p.ageSeconds ?? 0)<=3 && p.coveredSeconds<4.5 ? "Collecting full interval…":"No current source data"))).font(.caption).foregroundStyle(.secondary)}
   if family == .systemLarge{Text(entry.text("CPU + GPU + ANE · 10 s / sloupec\nOdhad nezahrnuje celý Mac ze zásuvky.","CPU + GPU + ANE · 10 s per bar\nEstimate excludes whole-Mac wall power.")).font(.caption2).foregroundStyle(.secondary);Spacer(minLength:0)}
   if let age=p.ageSeconds,age>3,let date=entry.sample?.updatedAt.addingTimeInterval(-age){HStack{Text(entry.text("Zdroj","Source"));Text(date,style:.relative)}.font(.caption2).foregroundStyle(.secondary)}
   SnapshotFooter(entry:entry,date:entry.sample?.updatedAt)
  }else{Spacer();Text(entry.text("Příkon není na hostiteli dostupný.","Power data unavailable on this host.")).font(.caption).foregroundStyle(.secondary);Spacer();SnapshotFooter(entry:entry)}
 }.containerBackground(.fill.tertiary,for:.widget).widgetURL(ThermoRoute.url(host:entry.host.id,view:"power"))}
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
 var body:some View{VStack(alignment:.leading,spacing:6){
  MacHeader(entry:entry,title:"Thermo · 5 s",symbol:"waveform.path")
  if let s=entry.sample{
   let cpu=entry.option=="cpu",only=family == .systemSmall || entry.option=="temperature" || cpu
   if only{value(cpu ? entry.text("Vytížení CPU","CPU load"):entry.text("Teplota čipu","Chip temperature"),cpu ? s.cpu:s.temperature,unit:cpu ? "%":"°C",size:54)}else{HStack(alignment:.top){value(entry.text("Teplota čipu","Chip temperature"),s.temperature,unit:"°C",size:48);Spacer(minLength:8);Divider();Spacer(minLength:8);value(entry.text("Vytížení CPU","CPU load"),s.cpu,unit:"%",size:48)}}
   Spacer(minLength:0)
   if family != .systemSmall,let memory=s.memory{WidgetMemoryView(memory:memory,language:entry.language)}
   SnapshotFooter(entry:entry)
  }else{Spacer();Text(entry.missing).font(.caption);Spacer()}
 }.containerBackground(.fill.tertiary,for:.widget).widgetURL(ThermoRoute.url(host:entry.host.id,view:entry.option=="cpu" ? "cpu":"temperature"))}
 func value(_ title:String,_ v:Double?,unit:String,size:CGFloat)->some View{VStack(alignment:.leading,spacing:5){Text(title).font(.caption2).foregroundStyle(.secondary).lineLimit(1);HStack(alignment:.firstTextBaseline,spacing:1){Text(v.map{String(format:"%.0f",$0)} ?? "—").font(.system(size:size,weight:.semibold,design:.rounded));Text(unit).font(.title3)}.minimumScaleFactor(0.65).lineLimit(1).monospacedDigit()}}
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
   HStack{Text(entry.text("Proces","Process"));Spacer();Text(seconds ? entry.text("Čas CPU","CPU time"):entry.text("Průměr jader","Average cores"))}.font(.caption2).foregroundStyle(.secondary)
   ForEach(Array(window.rows.prefix(limit).enumerated()),id:\.offset){_,row in
    if let url=ThermoRoute.url(host:entry.host.id,view:"process",owner:row.owner.identity){Link(destination:url){HStack(spacing:6){Circle().fill(widgetProcessPalette[row.color]).frame(width:6,height:6);VStack(alignment:.leading,spacing:2){HStack{Text(row.owner.name).font(family == .systemLarge ? .caption:.caption2).lineLimit(1);Spacer();Text(seconds ? String(format:"%.1f s",Double(row.cpuNS)/1e9):String(format:"%.2f",Double(row.cpuNS)/Double(max(1,window.spanNS)))).font(family == .systemLarge ? .caption.weight(.semibold):.caption2.weight(.semibold)).monospacedDigit()};GeometryReader{g in Rectangle().fill(widgetProcessPalette[row.color]).frame(width:max(1,g.size.width*Double(row.cpuNS)/Double(max(1,window.rows.first?.cpuNS ?? 1))))}.frame(height:family == .systemLarge ? 3:2)}}.foregroundStyle(.primary)}.buttonStyle(.plain)}
   }
   if window.rows.isEmpty{Text(entry.text("Bez procesových dat v intervalu.","No process data in this window.")).font(.caption).foregroundStyle(.secondary)}
   if family == .systemLarge{Spacer(minLength:0);Text(entry.text("1,00 = 100 % jednoho jádra\nOkno 30 s před snímkem.","1.00 = 100% of one core\n30 s window before the snapshot.")).font(.caption2).foregroundStyle(.secondary)}
   if window.ageSeconds>3,let date=entry.sample?.updatedAt.addingTimeInterval(-window.ageSeconds){HStack{Text(entry.text("Zdroj","Source"));Text(date,style:.relative)}.font(.caption2).foregroundStyle(.secondary)}
   if window.knownMinimum{Text(String(format:entry.text("≥ známé minimum · %.1f / 30 s","≥ known minimum · %.1f / 30 s"),Double(window.coveredNS)/1e9)).font(.caption2).foregroundStyle(.secondary)}
   SnapshotFooter(entry:entry,date:entry.sample?.updatedAt)
  }else{Spacer();Text(entry.text("Hostitel neposkytuje 30s rozpad.","Host does not provide 30 s attribution.")).font(.caption).foregroundStyle(.secondary);Spacer();SnapshotFooter(entry:entry)}
 }.containerBackground(.fill.tertiary,for:.widget).widgetURL(ThermoRoute.url(host:entry.host.id))}
}
struct FleetWidgetView:View {
 @Environment(\.widgetFamily) var widgetFamily
 #if THERMO_WIDGET_RENDERER
 var family:WidgetFamily = .systemMedium
 #else
 var family:WidgetFamily{widgetFamily}
 #endif
 let entry:FleetEntry
 var body:some View{VStack(alignment:.leading,spacing:8){
  HStack{Image(systemName:"desktopcomputer").foregroundStyle(.purple);Text(entry.language=="en" ? "All Macs":"Všechny Macy").font(.caption.weight(.semibold));Spacer();Text("\(entry.rows.count)").font(.caption2).foregroundStyle(.secondary)}
  let limit=family == .systemLarge ? 4:2
  ForEach(Array(entry.rows.prefix(limit).enumerated()),id:\.offset){_,row in
   Link(destination:ThermoRoute.url(host:row.host.id) ?? URL(string:"thermo://host/")!){HStack(spacing:8){VStack(alignment:.leading,spacing:3){HStack(spacing:4){Text(row.host.name).font(.subheadline.weight(.semibold)).lineLimit(1);if row.expired{Image(systemName:"clock.badge.exclamationmark").font(.caption2).foregroundStyle(.secondary)}};if let s=row.sample{HStack(spacing:3){Text(s.cpu.map{String(format:"CPU %.0f%% ·",$0)} ?? "CPU — ·");Text(s.updatedAt,style:.relative)}.font(.caption2).foregroundStyle(.secondary)}else{Text(row.text("Nedostupná data","No data")).font(.caption2).foregroundStyle(.secondary)}};Spacer();if let s=row.sample{Bars(values:Array(s.temperatureHistory.suffix(12)),color:.pink).frame(width:50,height:24);Text(s.temperature.map{String(format:"%.0f°",$0)} ?? "—").font(.system(size:28,weight:.semibold,design:.rounded)).monospacedDigit()}else{Text("—").font(.title)}}.foregroundStyle(.primary)}.buttonStyle(.plain)
   if let memory=row.sample?.memory{WidgetMemoryView(memory:memory,language:entry.language)}
   if row.host.id != entry.rows.prefix(limit).last?.host.id{Divider()}
  }
  if entry.rows.isEmpty{Text(entry.language=="en" ? "Open Thermo and add a Mac.":"Spusť Thermo a přidej Mac.").font(.caption).foregroundStyle(.secondary)}
  Spacer(minLength:0)
  if entry.rows.count>limit{Text(entry.language=="en" ? "+ \(entry.rows.count-limit) more":"+ dalších \(entry.rows.count-limit)").font(.caption2).foregroundStyle(.secondary)}
  if family == .systemLarge{Text(entry.language=="en" ? "Highest CPU/GPU temperature · snapshots":"Nejvyšší teplota CPU/GPU · snímky").font(.caption2).foregroundStyle(.secondary)}
 }.containerBackground(.fill.tertiary,for:.widget)}
}
struct FleetWidget:Widget {var body:some WidgetConfiguration{AppIntentConfiguration(kind:"ThermoFleet",intent:FleetConfiguration.self,provider:FleetProvider()){FleetWidgetView(entry:$0)}.configurationDisplayName("Všechny Macy").description("Teploty vybraných Maců v jednom widgetu.").supportedFamilies([.systemMedium,.systemLarge])}}
struct PowerWidget:Widget {var body:some WidgetConfiguration{AppIntentConfiguration(kind:"ThermoPower",intent:MacWidgetConfiguration.self,provider:PowerProvider()){PowerWidgetView(entry:$0)}.configurationDisplayName("Příkon v čase").description("Odhad CPU, GPU a ANE ve wattech. Historie po 10 s.").supportedFamilies([.systemMedium,.systemLarge])}}
struct BigNumbersWidget:Widget {var body:some WidgetConfiguration{AppIntentConfiguration(kind:"ThermoBigNumbers",intent:BigConfiguration.self,provider:BigProvider()){BigNumbersView(entry:$0)}.configurationDisplayName("Velká čísla").description("Velká teplota a vytížení CPU.").supportedFamilies([.systemSmall,.systemMedium])}}
struct TopProcessesWidget:Widget {var body:some WidgetConfiguration{AppIntentConfiguration(kind:"ThermoTopProcesses",intent:ProcessesConfiguration.self,provider:ProcessesProvider()){ProcessesWidgetView(entry:$0)}.configurationDisplayName("Procesy za 30 s").description("Přesné CPU časy za 30 s před pořízením snímku.").supportedFamilies([.systemMedium,.systemLarge])}}
#if !THERMO_WIDGET_RENDERER
@main struct ThermoWidgetBundle:WidgetBundle {var body:some Widget{ThermoWidgets();FleetWidget();PowerWidget();BigNumbersWidget();TopProcessesWidget()}}

#endif

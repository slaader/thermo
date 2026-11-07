import SwiftUI
import WidgetKit
import AppIntents
import ThermoCore

struct ThermoHost:AppEntity {
 static var typeDisplayRepresentation:TypeDisplayRepresentation="Mac"
 static var defaultQuery=HostQuery()
 var id:String
 var name:String
 var displayRepresentation:DisplayRepresentation{DisplayRepresentation(title:"\(name)")}
}
struct HostQuery:EntityQuery {
 func entities(for identifiers:[String])async throws->[ThermoHost]{WidgetFiles.hosts().filter{identifiers.contains($0.id)}.map{ThermoHost(id:$0.id,name:$0.name)}}
 func suggestedEntities()async throws->[ThermoHost]{WidgetFiles.hosts().map{ThermoHost(id:$0.id,name:$0.name)}}
 func defaultResult()async->ThermoHost?{WidgetFiles.preferredHost().map{ThermoHost(id:$0.id,name:$0.name)}}
}
struct HostOptions:DynamicOptionsProvider {
 func results()async throws->[String]{WidgetFiles.activeHostChoices().map(\.label)}
 func defaultResult()async->String?{nil}
}
enum Metric:String,AppEnum {
 case overview,cpu,gpu,temperature
 static var typeDisplayRepresentation:TypeDisplayRepresentation="Metrika"
 static var caseDisplayRepresentations:[Metric:DisplayRepresentation]=[.overview:"Přehled",.cpu:"CPU jádra",.gpu:"GPU",.temperature:"Teplota"]
 var title:String{switch self{case .overview:return "Přehled";case .cpu:return "CPU";case .gpu:return "GPU";case .temperature:return "Teplota"}}
 var color:Color{switch self{case .temperature:return .pink;case .gpu:return .cyan;default:return .purple}}
}
struct MetricOptions:DynamicOptionsProvider {
 func results()async throws->[String]{["Přehled","CPU jádra","GPU","Teplota"]}
 func defaultResult()async->String?{nil}
}
struct ThermoConfiguration:WidgetConfigurationIntent {
 static var title:LocalizedStringResource="Thermo"
 static var description=IntentDescription("Vyber Mac a metriku. Data aktualizuje systém podle rozpočtu WidgetKit.")
 // Retained only to read configurations created by the first local build.
 @Parameter(title:"Legacy Mac") var host:ThermoHost?
 @Parameter(title:"Mac",optionsProvider:HostOptions()) var machineID:String?
 @Parameter(title:"Legacy metric",default:.overview) var metric:Metric
 @Parameter(title:"Metrika",optionsProvider:MetricOptions()) var display:String?
 static var parameterSummary:some ParameterSummary {Summary {\.$machineID;\.$display}}
}
struct Entry:TimelineEntry {
 var date:Date;var sample:WidgetSample?;var hostID:String?;var hostName:String;var metric:Metric;var expired=false;var language="cs"
}
struct Provider:AppIntentTimelineProvider {
 func placeholder(in context:Context)->Entry{Entry(date:Date(),sample:nil,hostID:nil,hostName:"Thermo",metric:.overview)}
 func snapshot(for configuration:ThermoConfiguration,in context:Context)async->Entry{entry(configuration,context:context,phase:"snapshot")}
 func timeline(for configuration:ThermoConfiguration,in context:Context)async->Timeline<Entry>{let current=entry(configuration,context:context,phase:"timeline");var stale=current;stale.date=max(Date().addingTimeInterval(1),(current.sample?.updatedAt ?? Date()).addingTimeInterval(2400));stale.expired=true;return Timeline(entries:[current,stale],policy:.after(Date().addingTimeInterval(1800)))}
 private func entry(_ c:ThermoConfiguration,context:Context,phase:String)->Entry{
  let language=(try? WidgetFiles.boundedRead(WidgetFiles.directory.appendingPathComponent("language.json"))).flatMap{try? JSONDecoder().decode(String.self,from:$0)} ?? "cs"
  let metric=Metric(rawValue:WidgetMetricID.resolve(choice:c.display,legacy:c.metric.rawValue).rawValue) ?? .overview
  let selected=c.machineID ?? c.host?.id
  let id=WidgetFiles.resolvedHostID(configured:selected,local:WidgetFiles.localHostID()),sample=id.flatMap{WidgetFiles.sample(id:$0)}
  let name=sample?.host.name ?? WidgetFiles.hosts().first{$0.id==id}?.name ?? c.host?.name ?? "Thermo"
  let report:[String:Any]=["machineID":c.machineID ?? "none","configuredHostID":selected ?? "default-local","resolvedHostID":id ?? "none","renderedHostID":sample?.host.id ?? "none","renderedHostName":name,"metric":metric.rawValue,"legacyMetric":c.metric.rawValue,"display":c.display ?? "none","phase":phase,"isPreview":context.isPreview,"family":String(describing:context.family),"timestamp":Date().timeIntervalSince1970]
  if UserDefaults.standard.bool(forKey:"widgetDiagnostics"),let data=try? JSONSerialization.data(withJSONObject:report,options:[.sortedKeys]),let directory=FileManager.default.urls(for:.cachesDirectory,in:.userDomainMask).first{try? FileManager.default.createDirectory(at:directory,withIntermediateDirectories:true);let safeID=id ?? "default";for suffix in [String(describing:context.family),String(describing:context.family)+"-"+phase+"-"+safeID]{let path=directory.appendingPathComponent("Thermo-selection-"+suffix+".json");try? data.write(to:path,options:.atomic);try? FileManager.default.setAttributes([.posixPermissions:0o600],ofItemAtPath:path.path)}}
  if UserDefaults.standard.bool(forKey:"widgetDiagnostics"){WidgetCenter.shared.getCurrentConfigurations{result in
   let rows: [[String:String]]
   switch result {case .success(let widgets):rows=widgets.filter{$0.kind=="ThermoMonitor"}.map{w in let intent=w.widgetConfigurationIntent(of:ThermoConfiguration.self);return ["family":String(describing:w.family),"machineID":intent?.machineID ?? "none","metric":intent?.metric.rawValue ?? "none","display":intent?.display ?? "none"]}
   case .failure: rows=[["error":"configuration-query-failed"]]}
   if let data=try? JSONSerialization.data(withJSONObject:rows,options:[.sortedKeys]),let dir=FileManager.default.urls(for:.cachesDirectory,in:.userDomainMask).first{try? data.write(to:dir.appendingPathComponent("Thermo-configurations.json"),options:.atomic)}
  }
  }
  // Freeze plain resolved values in the timeline; never retain intent parameter wrappers.
  return Entry(date:Date(),sample:sample,hostID:id,hostName:name,metric:metric,expired:sample.map{Date().timeIntervalSince($0.updatedAt)>2400 || $0.updatedAt.timeIntervalSinceNow>5} ?? true,language:language)
 }
}
struct Bars:View {
 var values:[Double?];var color:Color;var scale=100.0
 var body:some View{GeometryReader{g in HStack(alignment:.bottom,spacing:2){ForEach(Array(values.enumerated()),id:\.offset){_,value in ZStack(alignment:.bottom){RoundedRectangle(cornerRadius:2).fill(.primary.opacity(0.07));if let value{RoundedRectangle(cornerRadius:2).fill(color).frame(height:max(1,g.size.height*min(1,max(0,value/scale))))}}}}}}
}
struct WidgetView:View {
 @Environment(\.widgetFamily) var widgetFamily
 #if THERMO_WIDGET_RENDERER
 var family:WidgetFamily = .systemMedium
 #else
 var family:WidgetFamily{widgetFamily}
 #endif
 let entry:Entry
 var sample:WidgetSample?{entry.sample}
 func t(_ cs:String,_ en:String)->String{entry.language=="en" ? en:cs}
 func formatted(_ value:Double?,temperature:Bool=false)->String{value.map{String(format:temperature ? "%.0f°":"%.1f%%",$0)} ?? "—"}
 var body:some View{VStack(alignment:.leading,spacing:8){
  HStack{Image(systemName:"waveform.path").foregroundStyle(entry.metric.color);Text(sample?.host.name ?? entry.hostName).font(.caption.weight(.semibold)).lineLimit(1);Spacer();Text(entry.language=="en" ? (entry.metric == .temperature ? "Temperature":entry.metric == .overview ? "Overview":entry.metric.title):entry.metric.title).font(.caption2).foregroundStyle(.secondary);if entry.expired{Image(systemName:"clock.badge.exclamationmark").foregroundStyle(.secondary)}}
  if let sample{
   if entry.metric == .overview{
    HStack(alignment:.firstTextBaseline){stat("CPU",formatted(sample.cpu),.purple);Spacer();stat("GPU",formatted(sample.gpu),.cyan);if family != .systemSmall{Spacer();stat(t("Čip","Chip"),formatted(sample.temperature,temperature:true),.pink)}}
    Bars(values:sample.cpuHistory,color:.purple)
   }else{
    let metric=entry.metric
    HStack(alignment:.firstTextBaseline){Text(formatted(metric == .cpu ? sample.cpu:metric == .gpu ? sample.gpu:sample.temperature,temperature:metric == .temperature)).font(.system(size:family == .systemSmall ? 30:36,weight:.semibold,design:.rounded)).monospacedDigit();Text(entry.language=="en" ? (metric == .temperature ? "Temperature":metric == .overview ? "Overview":metric.title):metric.title).font(.caption).foregroundStyle(.secondary)}
    if metric == .cpu,family != .systemSmall{
     ForEach(Array(sample.host.groups.enumerated()),id:\.offset){_,group in HStack{Text(group.name).font(.caption2).frame(width:85,alignment:.leading);Bars(values:group.ids.map{sample.coreLoads[$0]},color:.purple)}}
    }else{Bars(values:metric == .gpu ? sample.gpuHistory:metric == .temperature ? sample.temperatureHistory:sample.cpuHistory,color:metric.color,scale:metric == .temperature ? 100:100)}
    if metric == .gpu,family == .systemLarge{Text(t("\(sample.host.gpuCores ?? 0) GPU jader · jednotlivá jádra nemají ověřený zdroj vytížení.","\(sample.host.gpuCores ?? 0) GPU cores · per-core utilization is unavailable.")).font(.caption).foregroundStyle(.secondary)}
   }
   if family != .systemSmall,let memory=sample.memory{WidgetMemoryView(memory:memory,language:entry.language)}
   if family == .systemLarge{Text(t("Průměr za posledních 5 s při pořízení snímku. Historie: jeden sloupec = 10 s.","5 s average at capture time. History: one bar = 10 s.")).font(.caption).foregroundStyle(.secondary);Spacer(minLength:0)}
   HStack(spacing:4){Text(entry.expired ? t("Poslední snímek","Last snapshot"):t("Snímek","Snapshot"));Text(sample.updatedAt,style:.relative);Spacer(minLength:0)}.font(.caption2).foregroundStyle(.secondary).lineLimit(1)
  }else{Spacer();Text(t("Otevři Thermo a vyber hostitele.","Open Thermo and select a host.")).font(.caption).foregroundStyle(.secondary);Spacer()}
 }.id((entry.hostID ?? "local")+":"+entry.metric.rawValue).containerBackground(.fill.tertiary,for:.widget).widgetURL(URL(string:"thermo://host/"+(sample?.host.id ?? entry.hostID ?? ""))) }
 func stat(_ name:String,_ value:String,_ color:Color)->some View{VStack(alignment:.leading,spacing:2){Text(name).font(.caption2).foregroundStyle(.secondary);Text(value).font(family == .systemSmall ? .headline:.title2).fontWeight(.semibold).foregroundStyle(color).monospacedDigit()}}
}
struct ThermoWidgets:Widget {
 var body:some WidgetConfiguration{AppIntentConfiguration(kind:"ThermoMonitor",intent:ThermoConfiguration.self,provider:Provider()){entry in WidgetView(entry:entry)}.configurationDisplayName("Thermo").description("CPU, GPU a teplota. Vyber Mac a metriku.").supportedFamilies([.systemSmall,.systemMedium,.systemLarge])}
}

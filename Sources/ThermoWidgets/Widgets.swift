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
 // Retained for decoding widgets saved before 0.8; never offered by the picker.
 case overview,cpu,gpu,temperature,memory,disks
 static var typeDisplayRepresentation:TypeDisplayRepresentation="Metrika"
 static var caseDisplayRepresentations:[Metric:DisplayRepresentation]=[.overview:"Přehled",.cpu:"CPU jádra",.gpu:"GPU",.temperature:"Teplota",.memory:"Paměť",.disks:"Disky"]
 var presentation:Metric{self == .temperature ? .cpu:self}
 func title(_ language:String)->String{switch presentation{case .overview:return language=="en" ? "Overview":"Přehled";case .cpu:return "CPU";case .gpu:return "GPU";case .memory:return language=="en" ? "Memory":"Paměť";case .disks:return language=="en" ? "Disks":"Disky";case .temperature:return "CPU"}}
}
struct MetricOptions:DynamicOptionsProvider {
 func results()async throws->[String]{widgetLanguage()=="en" ? ["Overview","CPU cores","GPU","Memory","Disks"]:["Přehled","CPU jádra","GPU","Paměť","Disky"]}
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
 var date:Date;var sample:WidgetSnapshot?;var hostID:String?;var hostName:String;var metric:Metric;var expired=false;var language="cs"
}
struct Provider:AppIntentTimelineProvider {
 func placeholder(in context:Context)->Entry{Entry(date:Date(),sample:nil,hostID:nil,hostName:"Thermo",metric:.overview)}
 func snapshot(for configuration:ThermoConfiguration,in context:Context)async->Entry{entry(configuration,context:context,phase:"snapshot")}
 func timeline(for configuration:ThermoConfiguration,in context:Context)async->Timeline<Entry>{let current=entry(configuration,context:context,phase:"timeline");var stale=current;stale.date=max(Date().addingTimeInterval(1),(current.sample?.updatedAt ?? Date()).addingTimeInterval(2400));stale.expired=true;return Timeline(entries:[current,stale],policy:.after(Date().addingTimeInterval(1800)))}
 private func entry(_ c:ThermoConfiguration,context:Context,phase:String)->Entry{
  let language=(try? WidgetFiles.boundedRead(WidgetFiles.directory.appendingPathComponent("language.json"))).flatMap{try? JSONDecoder().decode(String.self,from:$0)} ?? "cs"
  let metric=Metric(rawValue:WidgetMetricID.resolve(choice:c.display,legacy:c.metric.rawValue).presentation.rawValue) ?? .overview
  let selected=c.machineID ?? c.host?.id
  let id=WidgetFiles.resolvedHostID(configured:selected,local:WidgetFiles.localHostID()),sample=id.flatMap{WidgetFiles.snapshot(id:$0)}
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
 private var metric:Metric{entry.metric.presentation}
 private var small:Bool{family == .systemSmall}
 private var large:Bool{family == .systemLarge}
 private func t(_ cs:String,_ en:String)->String{entry.language=="en" ? en:cs}
 private var hostEntry:HostEntry{HostEntry(date:entry.date,host:WidgetHost(id:entry.hostID ?? "",name:entry.hostName),sample:entry.sample,language:entry.language,expired:entry.expired)}
 var body:some View {
  VStack(alignment:.leading,spacing:(small || (metric == .gpu && !large)) ? 5:7){
   header
   if let s=entry.sample {
    switch metric {
    case .overview:overview(s)
    case .cpu,.gpu:compute(s)
    case .memory:memory(s)
    case .disks:disks(s)
    case .temperature:EmptyView()
    }
    Spacer(minLength:0)
   }else{Spacer();Text(t("Otevři Thermo a vyber hostitele.","Open Thermo and select a host.")).font(.caption).foregroundStyle(.secondary);Spacer()}
   SnapshotFooter(entry:hostEntry)
  }.fontDesign(.monospaced)
   .environment(\.locale,Locale(identifier:entry.language=="en" ? "en_US":"cs_CZ")).containerBackground(.fill.tertiary,for:.widget)
   .widgetURL(ThermoRoute.url(host:entry.hostID ?? "",view:metric == .cpu ? "cpu":"overview"))
 }
 private var header:some View {
  HStack(spacing:4){
   Text(metric.title(entry.language).uppercased()).font(.system(size:10,weight:.semibold)).lineLimit(1)
   if !small{Text("· "+entry.hostName).font(.system(size:10)).foregroundStyle(.secondary).lineLimit(1)}
   Spacer(minLength:0)
   if metric == .cpu || metric == .gpu {
    TemperaturePill(value:metric == .cpu ? entry.sample?.cpuTemperature:entry.sample?.gpuTemperature)
   }else if metric == .memory {
    if !small{PressurePill(value:entry.sample?.memoryBreakdown?.pressure,language:entry.language)}
    TemperaturePill(value:entry.sample?.memoryTemperature,label:"RAM")
   }
  }
 }
 @ViewBuilder private func overview(_ s:WidgetSnapshot)->some View {
  if small {
   HStack(spacing:14){overviewRing("CPU",s.cpu,size:42);overviewRing("GPU",s.gpu,size:42)}.frame(maxWidth:.infinity)
   HStack(spacing:14){MemoryDial(sample:s,size:42,language:entry.language);VStack(spacing:3){TemperaturePill(value:s.cpuTemperature,label:"CPU");TemperaturePill(value:s.gpuTemperature,label:"GPU")}}.frame(maxWidth:.infinity)
  }else{
   HStack{overviewRing("CPU",s.cpu,size:large ? 66:56);Spacer();overviewRing("GPU",s.gpu,size:large ? 66:56);Spacer();VStack(spacing:3){Text(t("PAMĚŤ","MEMORY")).font(.system(size:9,weight:.medium)).foregroundStyle(.secondary);MemoryDial(sample:s,size:large ? 66:56,language:entry.language)}}
   HStack(spacing:6){TemperaturePill(value:s.cpuTemperature,label:"CPU");TemperaturePill(value:s.gpuTemperature,label:"GPU");Spacer(minLength:0);PressurePill(value:s.memoryBreakdown?.pressure,language:entry.language)}
   if large{
    trend(s,.cpu,height:43);trend(s,.gpu,height:43)
    if let disk=s.disks?.first{DiskRow(disk:disk,language:entry.language,compact:true)}
   }
  }
 }
 private func overviewRing(_ title:String,_ value:Double?,size:CGFloat)->some View {
  VStack(spacing:3){Text(title).font(.system(size:9,weight:.medium)).foregroundStyle(.secondary);LoadDial(value:value,size:size);if !small{Text("Ø \(sSeconds) s").font(.system(size:8)).foregroundStyle(.secondary)}}
 }
 private var sSeconds:Int{entry.sample?.averageSeconds ?? 5}
 @ViewBuilder private func compute(_ s:WidgetSnapshot)->some View {
  let gpu=metric == .gpu
  HStack(spacing:10){
   VStack(alignment:.leading,spacing:3){
    Text(widgetPercent(gpu ? s.gpu:s.cpu)).font(.system(size:small ? 30:(!large && gpu ? 32:36),weight:.semibold)).monospacedDigit().minimumScaleFactor(0.7).lineLimit(1).widgetAccentable()
    Text(t("průměr \(sSeconds) s","\(sSeconds) s average")).font(.system(size:9)).foregroundStyle(.secondary)
   }
   if small{Spacer(minLength:0)}
   VStack(spacing:3){LoadDial(value:gpu ? s.gpuNow:s.cpuNow,size:small ? 43:(!large && gpu ? 44:52));Text(t("TEĎ","NOW")).font(.system(size:8)).foregroundStyle(.secondary)}
   if !small && !large{trend(s,metric,height:38)}
  }
  if large{trend(s,metric,height:72)}
  if gpu && !small {
   GPUConsumersView(sample:s,language:entry.language,limit:large ? 5:2,showTitle:true)
  }else if large{
   ForEach(Array(s.host.groups.enumerated()),id:\.offset){_,group in
    HStack{Text(group.name).font(.system(size:10)).frame(width:85,alignment:.leading);Bars(values:group.ids.map{s.coreLoads[$0]},color:WidgetColors.cpu).frame(height:24).widgetAccentable()}
   }
   Text(t("Jádra · průměr \(sSeconds) s","Cores · \(sSeconds) s average")).font(.caption2).foregroundStyle(.secondary)
  }
  if large{Text(t("Teď = poslední čtení při snímku.","Now = latest reading at capture.")).font(.system(size:9)).foregroundStyle(.secondary)}
 }
 private func trend(_ s:WidgetSnapshot,_ kind:Metric,height:CGFloat)->some View {
  VStack(alignment:.leading,spacing:3){
   if large{Text("\(kind == .gpu ? "GPU":"CPU") · 10 min").font(.system(size:9)).foregroundStyle(.secondary)}
   TrendSparkline(points:s.trends ?? [],kind:kind,color:kind == .gpu ? WidgetColors.gpu:WidgetColors.cpu).frame(height:height)
   HStack{Text("−10 min");Spacer();Text(t("snímek","capture"))}.font(.system(size:8)).foregroundStyle(.secondary)
  }.frame(maxWidth:.infinity)
 }
 @ViewBuilder private func memory(_ s:WidgetSnapshot)->some View {
  if small {
   MemoryDial(sample:s,size:68,language:entry.language,gpuSubtitle:true).frame(maxWidth:.infinity)
   PressurePill(value:s.memoryBreakdown?.pressure,language:entry.language).frame(maxWidth:.infinity)
  }else{
   HStack(alignment:.center,spacing:14){
    MemoryDial(sample:s,size:large ? 92:72,language:entry.language)
    VStack(spacing:3){
     memoryRow(t("obsazeno","used"),s.memoryBreakdown?.used ?? s.memory?.usedBytes)
     memoryRow(t("GPU drží","GPU holds"),s.memoryBreakdown?.gpuHeld,color:WidgetColors.gpu)
     memoryRow(t(" ↳ aktivně"," ↳ active"),s.memoryBreakdown?.gpuActive)
     memoryRow(t("aplikace a systém","apps and system"),s.memoryBreakdown?.appsAndSystem,color:WidgetColors.memory)
     memoryRow(t("k dispozici","available"),s.memoryBreakdown?.available ?? s.memory.map{$0.totalBytes-$0.usedBytes})
     memoryRow("swap",s.memoryBreakdown?.swapUsed)
    }.frame(maxWidth:.infinity)
   }
   if large {
    if let m=s.memoryBreakdown{memoryRow(t("GPU ještě unese","GPU budget left"),m.gpuAvailable)}
    TrendSparkline(points:s.trends ?? [],kind:.memory,color:WidgetColors.memory,memoryTotal:s.memory?.totalBytes).frame(height:85)
    HStack{Text("−10 min");Spacer();Text(t("obsazeno · GPU je zahrnuto","used · includes GPU"))}.font(.system(size:9)).foregroundStyle(.secondary)
   }
   if s.memoryBreakdown==nil{Text(t("Podrobnosti vyžadují Thermo 0.8 na hostiteli.","Details require Thermo 0.8 on the host.")).font(.system(size:9)).foregroundStyle(.secondary)}
  }
 }
 private func memoryRow(_ title:String,_ value:UInt64?,color:Color = .secondary)->some View {
  HStack(spacing:3){Text(title).foregroundStyle(color).lineLimit(1);Spacer(minLength:1);Text(widgetMemory(value)).fontWeight(.semibold).monospacedDigit().lineLimit(1)}.font(.system(size:large ? 11:9)).minimumScaleFactor(0.85)
 }
 @ViewBuilder private func disks(_ s:WidgetSnapshot)->some View {
  if let rows=s.disks,!rows.isEmpty {
   let limit=small ? 1:large ? 4:2
   ForEach(Array(rows.prefix(limit).enumerated()),id:\.offset){_,disk in DiskRow(disk:disk,language:entry.language,compact:!large)}
   if rows.count>limit{Text(t("+ dalších \(rows.count-limit)","+ \(rows.count-limit) more")).font(.caption2).foregroundStyle(.secondary)}
   if large{Text(t("Kapacita fyzických zařízení · zdroj 15 s","Physical device capacity · 15 s source")).font(.caption2).foregroundStyle(.secondary)}
  }else{
   Spacer();Text(t(s.disks==nil ? "Disky vyžadují Thermo 0.8 na hostiteli.":"Žádné dostupné disky.",s.disks==nil ? "Disks require Thermo 0.8 on the host.":"No available disks.")).font(.caption).foregroundStyle(.secondary);Spacer()
  }
 }
}
struct ThermoWidgets:Widget {
 var body:some WidgetConfiguration{AppIntentConfiguration(kind:"ThermoMonitor",intent:ThermoConfiguration.self,provider:Provider()){entry in WidgetView(entry:entry)}.configurationDisplayName("Thermo").description("CPU, GPU, paměť a disky. Vyber Mac a metriku.").supportedFamilies([.systemSmall,.systemMedium,.systemLarge])}
}

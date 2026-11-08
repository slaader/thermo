import AppKit
import SwiftUI
import WidgetKit
import ThermoCore

// Compile alongside Sources/ThermoWidgets/*.swift with -D THERMO_WIDGET_RENDERER.
// Default: deterministic 0.8 fixture, no writes to the running app's cache.
// --live adds real cached-host renders; --english renders the fixture in English.
@main @MainActor struct WidgetRenderer {
 static func fixture()->WidgetSnapshot {
  var s=WidgetSnapshot();s.host.id="11111111-1111-4111-8111-111111111111";s.host.name="studio";s.host.cores=36;s.host.gpuCores=80
  s.host.groups=[CoreGroupInfo(name:"Super",ids:Array(0..<12)),CoreGroupInfo(name:"Performance",ids:Array(12..<36))]
  s.updatedAt=Date().addingTimeInterval(-120);s.cpu=19;s.gpu=68;s.temperature=51;s.averageSeconds=5
  s.cpuNow=16;s.gpuNow=72;s.cpuTemperature=51;s.gpuTemperature=62;s.memoryTemperature=44
  s.coreLoads=(0..<36).map{Double(($0*13+7)%73)}
  let gb:UInt64=1073741824
  s.memory=MemoryReading(usedBytes:193*gb,totalBytes:256*gb)
  s.memoryBreakdown=MemoryBreakdown(total:256*gb,used:193*gb,gpuHeld:150*gb,gpuActive:146*gb,gpuLimit:240*gb,swapUsed:gb*6/10,pressure:0)
  let end=floor(Date().timeIntervalSince1970/10)*10
  s.trends=(0..<60).map{i in
   var p=TrendPoint(t:end-Double(59-i)*10,seconds:10)
   p.cpu=19+sin(Double(i)*0.6)*4;p.cpuPeak=26+sin(Double(i)*0.8)*8
   p.gpu=i%26<8 ? 6:65+sin(Double(i)*0.7)*10;p.gpuPeak=min(100,(p.gpu ?? 0)+12)
   p.memoryUsed=UInt64(180+Double(i)*0.22)*gb;p.gpuHeld=150*gb;p.gpuActive=146*gb;return p
  }
  s.cpuHistory=s.trends?.map(\.cpu) ?? [];s.gpuHistory=s.trends?.map(\.gpu) ?? [];s.temperatureHistory=Array(repeating:51,count:30)
  let names=["mlx-serve","WindowServer","Zen GPU Helper","llama-server","plugin-container"]
  s.gpuConsumers=zip(names,[59.1,4.8,2.3,1.4,0.6]).enumerated().map{i,row in GPUProcessReading(owner:OwnerIdentity(pid:42+i,birth:100+UInt64(i),kind:"application"),name:row.0,percent:row.1)};s.gpuWindowSeconds=30
  var disk=DiskSpace(name:"Interní SSD",mount:"/",fs:"apfs",total:4_000_000_000_000,free:2_450_000_000_000)
  disk.physicalDevice="disk0";disk.dataUsed=1_522_000_000_000;disk.systemUsed=28_000_000_000;disk.temperature=36
  var external=DiskSpace(name:"External SSD",mount:"/Volumes/SSD",fs:"apfs",total:2_000_000_000_000,free:800_000_000_000);external.physicalDevice="disk4"
  s.disks=[disk,external]
  var power=PowerSnapshot();power.values=PowerValues(cpu:10,gpu:44.2,ane:0.1);power.ageSeconds=0;power.coveredSeconds=5
  for i in 0..<30 {
   let wave=sin(Double(i)),gpu:Double=i%13<4 ? 3:44+wave*8
   let values=PowerValues(cpu:9+wave,gpu:gpu,ane:0.1)
   power.history.append(PowerBin(id:UInt64(end/10)-UInt64(29-i),values:values,coveredSeconds:10))
  }
  s.power=power
  var top=ProcessWindow();top.spanNS=30_000_000_000;top.coveredNS=top.spanNS
  top.rows=(s.gpuConsumers ?? []).enumerated().map{i,row in WidgetProcess(owner:OwnerInfo(identity:row.owner,name:row.name),cpuNS:UInt64([58.2,15,13.8,9.6,5.2][i]*1e9),color:[1,2,6,3,7][i])};s.topProcesses30=top
  return s
 }
 static func main()throws {
  _ = NSApplication.shared
  guard CommandLine.arguments.count>1 else{fatalError("usage: render-widgets OUTPUT [--live] [--english]")}
  let destination=URL(fileURLWithPath:CommandLine.arguments[1],isDirectory:true)
  try FileManager.default.createDirectory(at:destination,withIntermediateDirectories:true)
  let language=CommandLine.arguments.contains("--english") ? "en":"cs"
  var rendered:[String]=[]
  func render<V:View>(_ view:V,_ family:WidgetFamily,_ name:String,_ scheme:ColorScheme)throws {
   let small=family == .systemSmall,large=family == .systemLarge
   let width:CGFloat=small ? 170:360,height:CGFloat=large ? 360:170
   let appearance=NSAppearance(named:scheme == .dark ? .darkAqua:.aqua)!
   NSApp.appearance=appearance
   let content=view.environment(\.colorScheme,scheme).padding(16).frame(width:width,height:height).background(Color(nsColor:.windowBackgroundColor)).clipShape(RoundedRectangle(cornerRadius:22))
   let hosting=NSHostingView(rootView:content);hosting.appearance=appearance;hosting.frame=NSRect(x:0,y:0,width:width,height:height);hosting.layoutSubtreeIfNeeded()
   guard let bitmap=hosting.bitmapImageRepForCachingDisplay(in:hosting.bounds) else{fatalError("bitmap failed: \(name)")}
   hosting.cacheDisplay(in:hosting.bounds,to:bitmap)
   guard let png=bitmap.representation(using:.png,properties:[:]) else{fatalError("PNG failed: \(name)")}
   let filename=name+"-"+(scheme == .dark ? "dark":"light")+".png"
   try png.write(to:destination.appendingPathComponent(filename));rendered.append(filename)
  }
  let sample=fixture();try sample.validate()
  for scheme in [ColorScheme.light,.dark] {
   for family in [WidgetFamily.systemSmall,.systemMedium,.systemLarge] {
    let size=family == .systemSmall ? "small":family == .systemLarge ? "large":"medium"
    for metric in [Metric.overview,.cpu,.gpu,.memory,.disks] {
     let entry=Entry(date:Date(),sample:sample,hostID:sample.host.id,hostName:sample.host.name,metric:metric,language:language)
     try render(WidgetView(family:family,entry:entry),family,"monitor-\(metric.rawValue)-\(size)",scheme)
    }
   }
   let host=HostEntry(date:Date(),host:WidgetHost(id:sample.host.id,name:sample.host.name),sample:sample,language:language)
   for family in [WidgetFamily.systemMedium,.systemLarge] {
    let size=family == .systemLarge ? "large":"medium"
    try render(PowerWidgetView(family:family,entry:host),family,"power-\(size)",scheme)
    try render(ProcessesWidgetView(family:family,entry:host),family,"processes-\(size)",scheme)
    var second=host;second.host.name="mini";second.sample?.cpu=7;second.sample?.gpu=0
    second.sample?.memory=MemoryReading(usedBytes:51<<30,totalBytes:64<<30)
    second.sample?.memoryBreakdown=MemoryBreakdown(total:64<<30,used:51<<30,gpuHeld:36<<30,pressure:0)
    second.sample?.cpuTemperature=41;second.sample?.gpuTemperature=43
    var third=host;third.host.name="mini_server";third.sample?.cpu=12;third.sample?.gpu=3
    third.sample?.memory=MemoryReading(usedBytes:11<<30,totalBytes:16<<30)
    third.sample?.memoryBreakdown=MemoryBreakdown(total:16<<30,used:11<<30,gpuHeld:400_000_000,pressure:1)
    third.sample?.cpuTemperature=45;third.sample?.gpuTemperature=44
    try render(FleetWidgetView(family:family,entry:FleetEntry(date:Date(),rows:[host,second,third],language:language)),family,"fleet-\(size)",scheme)
   }
   for family in [WidgetFamily.systemSmall,.systemMedium] {
    try render(BigNumbersView(family:family,entry:host),family,"numbers-\(family == .systemSmall ? "small":"medium")",scheme)
   }
   // Compatibility and empty states are visible artifacts too.
   var old=sample;old=WidgetSnapshot(base:sample.base)
   for metric in [Metric.memory,.gpu,.disks,.temperature] {
    let entry=Entry(date:Date(),sample:old,hostID:old.host.id,hostName:"0.7 host",metric:metric,language:language)
    try render(WidgetView(family:.systemMedium,entry:entry),.systemMedium,"legacy-\(metric.rawValue)-medium",scheme)
   }
   let empty=Entry(date:Date(),sample:nil,hostID:nil,hostName:"Thermo",metric:.overview,expired:true,language:language)
   try render(WidgetView(family:.systemSmall,entry:empty),.systemSmall,"unavailable-small",scheme)
   if CommandLine.arguments.contains("--live") {
    for host in WidgetFiles.hosts(){if let s=WidgetFiles.snapshot(id:host.id){let entry=Entry(date:Date(),sample:s,hostID:host.id,hostName:host.name,metric:.overview,language:language);try render(WidgetView(family:.systemLarge,entry:entry),.systemLarge,"live-\(host.id)",scheme)}}
   }
  }
  try JSONSerialization.data(withJSONObject:["fixture":true,"language":language,"renders":rendered],options:[.prettyPrinted,.sortedKeys]).write(to:destination.appendingPathComponent("manifest.json"))
  print("Rendered \(rendered.count) PNGs: \(destination.path)")
 }
}

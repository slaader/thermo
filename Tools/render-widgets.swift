import AppKit
import SwiftUI
import WidgetKit
import ThermoCore

// Runs the shipping SwiftUI views with actual cache snapshots, without the
// WidgetKit scheduler. This verifies rendering, not OS refresh cadence.
@main @MainActor struct WidgetRenderer {
 static func main()throws {
  _ = NSApplication.shared
  let destination=URL(fileURLWithPath:CommandLine.arguments[1],isDirectory:true)
  try FileManager.default.createDirectory(at:destination,withIntermediateDirectories:true)
  let hosts=WidgetFiles.hosts().map{MonitoredMac(id:$0.id,name:$0.name)}
  var checks:[[String:Any]]=[]
  func render<V:View>(_ view:V,_ family:WidgetFamily,_ name:String)throws {
   let large=family == .systemLarge,small=family == .systemSmall
   let width:CGFloat=small ? 170:360,height:CGFloat=large ? 360:170
   let content=view.environment(\.colorScheme,.dark).padding(16).frame(width:width,height:height).background(Color(nsColor:NSColor(calibratedWhite:0.12,alpha:1)))
   let hosting=NSHostingView(rootView:content)
   hosting.frame=NSRect(x:0,y:0,width:width,height:height)
   hosting.layoutSubtreeIfNeeded()
   guard let bitmap=hosting.bitmapImageRepForCachingDisplay(in:hosting.bounds) else{fatalError("render bitmap failed: \(name)")}
   hosting.cacheDisplay(in:hosting.bounds,to:bitmap)
   guard let png=bitmap.representation(using:.png,properties:[:]) else{fatalError("render PNG failed: \(name)")}
   try png.write(to:destination.appendingPathComponent(name+".png"))
  }
  for host in hosts {
   let e=hostEntry(host.id)
   guard let sample=e.sample else{continue}
   checks.append(["memory_used_bytes":sample.memory?.usedBytes ?? 0,"memory_total_bytes":sample.memory?.totalBytes ?? 0,"host":host.name,"id":host.id,"power_w":sample.power?.values?.total ?? -1,"power_coverage":sample.power?.coveredSeconds ?? 0,"process_coverage_ns":sample.topProcesses30?.coveredNS ?? 0,"process_rows":sample.topProcesses30?.rows.count ?? 0,"temperature":sample.temperature ?? -1,"cpu":sample.cpu ?? -1])
   for family in [WidgetFamily.systemMedium,.systemLarge] {
    let size=family == .systemLarge ? "large":"medium"
    for metric in [Metric.overview,.cpu,.gpu,.temperature]{
     let standard=Entry(date:Date(),sample:sample,hostID:host.id,hostName:host.name,metric:metric,language:widgetLanguage())
     try render(WidgetView(family:family,entry:standard),family,"monitor-\(metric.rawValue)-\(host.name)-\(size)")
    }
    try render(PowerWidgetView(family:family,entry:e),family,"power-\(host.name)-\(size)")
    try render(ProcessesWidgetView(family:family,entry:e),family,"processes-\(host.name)-\(size)")
   }
   for family in [WidgetFamily.systemSmall,.systemMedium] {
    let size=family == .systemSmall ? "small":"medium"
    try render(BigNumbersView(family:family,entry:e),family,"numbers-\(host.name)-\(size)")
   }
   var cpu=e;cpu.option="cpu";try render(BigNumbersView(family:.systemSmall,entry:cpu),.systemSmall,"cpu-\(host.name)-small")
  }
  let fleet=FleetEntry(date:Date(),rows:hosts.map{hostEntry($0.id)},language:widgetLanguage())
  try render(FleetWidgetView(family:.systemMedium,entry:fleet),.systemMedium,"fleet-medium")
  try render(FleetWidgetView(family:.systemLarge,entry:fleet),.systemLarge,"fleet-large")
  try JSONSerialization.data(withJSONObject:checks,options:[.prettyPrinted,.sortedKeys]).write(to:destination.appendingPathComponent("samples.json"))
  print("Rendered \(checks.count) hosts; output: \(destination.path)")
 }
}

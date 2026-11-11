import XCTest
@testable import ThermoCore

/// Hosts running Thermo for Windows or Linux (since 0.15) speak the same wire format with their own
/// power and GPU-memory sources. A Mac must accept them, and keep every bound and size check.
final class CrossPlatformHostTests:XCTestCase {
 /// What a Windows host sends: 24 logical CPUs in two CCDs, AMD GPU, measured power, WDDM GPU budget.
 func windowsJSON(powerSource:String="rapl+adl",estimated:Bool=false,limitSource:String="wddm")->Data {
  let ids0=(0..<12).map(String.init).joined(separator:","),ids1=(12..<24).map(String.init).joined(separator:",")
  let cores=(0..<24).map{"{\"id\":\($0),\"live\":12.5,\"rolling\":10,\"sampleCoverage\":1,\"shares\":[]}"}.joined(separator:",")
  let bins=(0..<30).map{"{\"id\":\(1000+$0),\"values\":{\"cpu\":61.2,\"gpu\":88.4,\"ane\":0},\"coveredSeconds\":10}"}.joined(separator:",")
  return Data("""
  {"major":1,"minor":4,"host":{"id":"\(UUID().uuidString)","name":"Gaming PC","model":"AMD Ryzen 9 7900X 12-Core Processor","os":"Windows 11 Pro 24H2 (26100.2314)",
   "cores":24,"groups":[{"name":"CCD 0","ids":[\(ids0)]},{"name":"CCD 1","ids":[\(ids1)]}],
   "traceCapability":"etwContextSwitch","gpuCoreCapability":"noSource","gpuCoreReason":"Windows does not report per-CU load."},
   "session":"\(UUID().uuidString)","sequence":7,"sampleContinuous":5000.5,"sampleUnix":\(Date().timeIntervalSince1970),"windowSeconds":5,
   "spanNS":0,"traceCoveredNS":0,"attributionIncluded":false,"traceAvailable":false,
   "owners":[{"identity":{"pid":4,"birth":1,"kind":"system"},"name":"System"},{"identity":{"pid":8812,"birth":133000000000000000,"kind":"application"},"name":"game.exe"}],
   "cores":[\(cores)],"processes":[{"owner":1,"live":3.5,"rolling":3.2,"memoryBytes":4294967296}],"selections":[],"processLimit":64,
   "gpu":71,"gpuRolling":70,"cpuTemperature":68.5,"gpuTemperature":61,"temperatureRolling":67,"sensorCoverage":1,"sensorAge":0.3,"history":[],
   "power":{"source":"\(powerSource)","estimated":\(estimated),"values":{"cpu":61.2,"gpu":88.4,"ane":0},"ageSeconds":0.4,"coveredSeconds":5,"history":[\(bins)]},
   "memory":{"usedBytes":21474836480,"totalBytes":68719476736},
   "memoryBreakdown":{"total":68719476736,"used":21474836480,"gpuHeld":2147483648,"gpuLimit":34359738368,"gpuLimitSource":"\(limitSource)","swapUsed":0},
   "disks":[{"name":"Windows","mount":"C:\\\\","fs":"NTFS","total":2000398934016,"free":1000000000000,"used":1000398934016}],
   "thermal":0,"sampleHz":4}
  """.utf8)
 }

 func testWindowsSnapshotIsAcceptedEndToEnd()throws {
  let s=try JSONDecoder().decode(SharedSnapshot.self,from:windowsJSON())
  try s.validate(expectedHost:s.host.id)
  XCTAssertEqual(s.host.groups.map(\.name),["CCD 0","CCD 1"]);XCTAssertEqual(s.power?.source,"rapl+adl");XCTAssertEqual(s.power?.estimated,false)
  XCTAssertFalse(s.power!.isAppleEstimate);XCTAssertFalse(s.power!.showsANE)
  // The same data must survive the widget cache the app writes for that host.
  let w=WidgetSnapshot(shared:s);try w.validate()
  let cached=try JSONDecoder().decode(WidgetSnapshot.self,from:w.cacheData());try cached.validate();try cached.base.validate()
  XCTAssertEqual(cached.power?.source,"rapl+adl");XCTAssertEqual(cached.memoryBreakdown?.gpuLimitSource,"wddm")
 }

 func testSourceLabelsAreGeneralButBounded()throws {
  for ok in ["rapl","rapl+adl","nvml","amdgpu.hwmon","lm_sensors","intel-rapl","wddm","dxgi","sysfs","A1","x".padding(toLength:32,withPad:"x",startingAt:0)]{
   XCTAssertTrue(SourceLabel.valid(ok),ok)
   try JSONDecoder().decode(SharedSnapshot.self,from:windowsJSON(powerSource:ok,limitSource:ok)).validate()
  }
  for bad in ["","x".padding(toLength:33,withPad:"x",startingAt:0),"rapl adl","ráp","a\nb","<b>","a/b","a\\b","a;b","\u{0}"]{
   XCTAssertFalse(SourceLabel.valid(bad),bad.debugDescription)
   var power=PowerSnapshot();power.source=bad;XCTAssertThrowsError(try power.validate(),bad.debugDescription)
   XCTAssertThrowsError(try MemoryBreakdown(total:100,used:50,gpuLimit:75,gpuLimitSource:bad).validate(),bad.debugDescription)
  }
 }

 func testMacValuesStayValidAndBoundsStayEnforced()throws {
  // Every value a Mac sends is still accepted, so new and old Macs keep working together.
  var mac=PowerSnapshot();try mac.validate();XCTAssertTrue(mac.isAppleEstimate);XCTAssertTrue(mac.showsANE)
  mac.estimated=false;try mac.validate()
  for source in ["sysctl","metalRecommended","default75Percent"]{try MemoryBreakdown(total:100,used:50,gpuLimit:75,gpuLimitSource:source).validate()}
  // Relaxing the source label does not relax any number.
  var power=PowerSnapshot();power.source="rapl+adl";power.estimated=false
  power.values=PowerValues(cpu:2001,gpu:0,ane:0);XCTAssertThrowsError(try power.validate())
  power.values=PowerValues(cpu:.nan,gpu:0,ane:0);XCTAssertThrowsError(try power.validate())
  power.values=nil;power.coveredSeconds=6;XCTAssertThrowsError(try power.validate())
  power.coveredSeconds=5;power.history=(0..<31).map{PowerBin(id:UInt64($0),values:nil,coveredSeconds:0)};XCTAssertThrowsError(try power.validate())
  // A non-Mac host with a nonzero NPU value shows that component.
  power.history=[];power.values=PowerValues(cpu:10,gpu:5,ane:1);try power.validate();XCTAssertTrue(power.showsANE)
  XCTAssertThrowsError(try MemoryBreakdown(total:100,used:50,gpuLimit:75,gpuLimitSource:"wddm",free:101).validate())
 }
}

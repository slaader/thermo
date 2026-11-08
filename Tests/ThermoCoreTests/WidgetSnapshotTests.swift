import XCTest
@testable import ThermoCore

final class WidgetSnapshotTests:XCTestCase {
 private func shared()->SharedSnapshot {
  var s=SharedSnapshot();s.host.id=UUID().uuidString;s.host.name="Mac";s.host.cores=2;s.host.groups=[CoreGroupInfo(name:"CPU",ids:[0,1])]
  s.cores=[CoreReading(id:0,live:10,rolling:20,sampleCoverage:1,shares:[]),CoreReading(id:1,live:30,rolling:40,sampleCoverage:0.5,shares:[])]
  s.gpu=72;s.gpuRolling=68;s.sensorAge=0.2;s.cpuTemperature=51;s.gpuTemperature=62
  s.memory=MemoryReading(usedBytes:193<<30,totalBytes:256<<30)
  s.memoryBreakdown=MemoryBreakdown(total:256<<30,used:193<<30,gpuHeld:150<<30,gpuActive:146<<30,swapUsed:0,pressure:0)
  var p=TrendPoint(t:1_700_000_000,seconds:10);p.cpu=19;p.gpu=68;s.trends=[p]
  s.disks=[DiskSpace(name:"SSD",mount:"/",fs:"apfs",total:4_000_000_000_000,free:2_450_000_000_000)]
  let row=GPUProcessReading(owner:OwnerIdentity(pid:42,birth:123,kind:"application"),name:"worker",percent:123.5)
  s.gpuConsumers=[row];s.gpuWindowSeconds=5
  s.gpuWindows=[GPUWindowReading(seconds:30,consumers:[row],attributedPercent:row.percent)]
  return s
 }
 func testLegacyCacheDecodesWithAbsentDetails()throws {
  let source=WidgetSnapshot(shared:shared())
  let legacy=try JSONEncoder().encode(source.base)
  let decoded=try JSONDecoder().decode(WidgetSnapshot.self,from:legacy);try decoded.validate()
  XCTAssertEqual(decoded.cpu,20);XCTAssertEqual(decoded.memory?.usedBytes,193<<30)
  XCTAssertNil(decoded.memoryBreakdown);XCTAssertNil(decoded.trends);XCTAssertNil(decoded.disks);XCTAssertNil(decoded.gpuConsumers)
  XCTAssertNil(decoded.cpuNow);XCTAssertNil(decoded.cpuTemperature);XCTAssertNil(decoded.memoryTemperature)
 }
 func testCacheRoundTripAndLegacyReader()throws {
  let source=WidgetSnapshot(shared:shared(),sourceAge:120,now:Date(timeIntervalSince1970:1_800_000_000))
  let data=try source.cacheData(),new=try JSONDecoder().decode(WidgetSnapshot.self,from:data),old=try JSONDecoder().decode(WidgetSample.self,from:data)
  try new.validate();try old.validate()
  XCTAssertEqual(new.memoryBreakdown?.gpuHeld,150<<30);XCTAssertEqual(new.memoryBreakdown?.appsAndSystem,43<<30)
  XCTAssertEqual(new.trends?.count,1);XCTAssertEqual(new.disks?.first?.free,2_450_000_000_000)
  XCTAssertEqual(new.gpuConsumers?.first?.percent,123.5);XCTAssertEqual(new.gpuWindowSeconds,30)
  XCTAssertEqual(new.cpuNow,20);XCTAssertEqual(new.gpuNow,72);XCTAssertEqual(new.cpuTemperature,51);XCTAssertEqual(new.gpuTemperature,62)
  XCTAssertEqual(new.updatedAt.timeIntervalSince1970,1_799_999_880);XCTAssertEqual(old.cpu,new.cpu)
  XCTAssertNil(new.memoryTemperature) // RAM is never guessed from CPU/GPU.
 }
 func testOldPeerAndStaleSensorsStayUnknown()throws {
  var s=shared();s.memoryBreakdown=nil;s.trends=nil;s.disks=nil;s.gpuConsumers=nil;s.gpuWindows=nil;s.sensorAge=5
  let w=WidgetSnapshot(shared:s);try w.validate()
  XCTAssertNil(w.memoryBreakdown);XCTAssertNil(w.trends);XCTAssertNil(w.disks);XCTAssertNil(w.gpuConsumers)
  XCTAssertNil(w.gpuNow);XCTAssertNil(w.cpuTemperature);XCTAssertNil(w.gpuTemperature);XCTAssertEqual(w.cpuNow,20)
 }
 func testMaximumCacheFitsAndRetainsDevicesAndTrends()throws {
  var s=shared()
  s.trends=(0..<60).map{i in var p=TrendPoint(t:1_700_000_000+Double(i)*10,seconds:10);p.cpu=99;p.gpu=99;p.cpuPeak=100;p.gpuPeak=100;p.memoryUsed=193<<30;p.gpuHeld=150<<30;p.gpuActive=146<<30;return p}
  s.disks=(0..<32).map{i in DiskSpace(name:String(repeating:"D",count:256),mount:"/Volumes/"+String(repeating:"M",count:1000)+String(i),fs:"apfs",total:4_000_000_000_000,free:2_000_000_000_000)}
  s.gpuWindows=nil;s.gpuConsumers=(0..<256).map{i in GPUProcessReading(owner:OwnerIdentity(pid:42+i,birth:123,kind:"application"),name:String(repeating:"P",count:64),percent:Double(i))}
  let w=WidgetSnapshot(shared:s),data=try w.cacheData(),decoded=try JSONDecoder().decode(WidgetSnapshot.self,from:data)
  XCTAssertLessThanOrEqual(data.count,65536);XCTAssertEqual(decoded.trends?.count,60);XCTAssertEqual(decoded.disks?.count,32);XCTAssertEqual(decoded.gpuConsumers?.count,8);XCTAssertEqual(decoded.gpuConsumers?.first?.percent,255)
 }
 func testInvalidNewCacheFieldsAreRejected()throws {
  var w=WidgetSnapshot(shared:shared());w.gpuNow=101;XCTAssertThrowsError(try w.validate())
  w.gpuNow=50;w.memoryTemperature = .infinity;XCTAssertThrowsError(try w.validate())
  w.memoryTemperature=nil;w.trends=Array(repeating:w.trends!.first!,count:61);XCTAssertThrowsError(try w.validate())
 }
 func testMetricMigrationAndNewLocalizedChoices(){
  for key in ["Teplota","Temperature","temperature"]{XCTAssertEqual(WidgetMetricID.resolve(choice:key,legacy:"overview").presentation,.cpu)}
  XCTAssertEqual(WidgetMetricID.resolve(choice:nil,legacy:"temperature").presentation,.cpu)
  for key in ["Paměť","Memory","memory"]{XCTAssertEqual(WidgetMetricID.resolve(choice:key,legacy:"cpu"),.memory)}
  for key in ["Disky","Disks","disks"]{XCTAssertEqual(WidgetMetricID.resolve(choice:key,legacy:"gpu"),.disks)}
 }
}

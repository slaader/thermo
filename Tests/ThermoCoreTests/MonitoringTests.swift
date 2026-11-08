import XCTest
@testable import ThermoCore

final class MonitoringTests:XCTestCase {
 let a=OwnerIdentity(pid:10,birth:100,kind:"application")
 func counter(_ ns:UInt64,client:UInt64=1,channel:Int=0,owner:OwnerIdentity?=nil)->GPUCounter{GPUCounter(client:client,channel:channel,owner:owner ?? a,name:"GPU app",nanoseconds:ns)}
 func testGPUDeltasWindowsExitAndReset(){
  var w=GPUProcessWindow();w.add([counter(9_000_000_000)],at:10)
  XCTAssertTrue(w.query(at:10,seconds:30).isEmpty)
  w.add([counter(9_500_000_000)],at:11)
  XCTAssertEqual(w.query(at:11,seconds:1).first?.percent ?? -1,50,accuracy:1e-8)
  w.add([counter(9_750_000_000)],at:12)
  XCTAssertEqual(w.query(at:12,seconds:1).first?.percent ?? -1,25,accuracy:1e-8)
  XCTAssertEqual(w.query(at:12,seconds:5).first?.percent ?? -1,37.5,accuracy:1e-8)
  w.add([],at:13) // Retain already measured work from an exited process in longer windows.
  XCTAssertTrue(w.query(at:13,seconds:1).isEmpty)
  XCTAssertEqual(w.query(at:13,seconds:5).first?.percent ?? -1,25,accuracy:1e-8)
  w.add([counter(1)],at:14);w.add([counter(250_000_001)],at:15)
  XCTAssertEqual(w.query(at:15,seconds:1).first?.percent ?? -1,25,accuracy:1e-8)
  w.add([counter(0)],at:16) // Reset is a new baseline, never an unsigned underflow.
  XCTAssertTrue(w.query(at:16,seconds:1).isEmpty)
  XCTAssertTrue(w.query(at:20,seconds:30).isEmpty) // stale source
 }
 func testGPUClientsAggregateWithoutRemovalOrPIDReuseSpikes(){
  var w=GPUProcessWindow();let reused=OwnerIdentity(pid:10,birth:200,kind:"application")
  w.add([counter(100),counter(5_000_000_000,client:2)],at:1)
  w.add([counter(100_000_100)],at:2) // A disappearing high counter cannot cancel client one's delta.
  XCTAssertEqual(w.query(at:2,seconds:1).first?.percent ?? -1,10,accuracy:1e-8)
  w.add([counter(9_000_000_000,owner:reused)],at:3)
  XCTAssertTrue(w.query(at:3,seconds:1).isEmpty)
  w.add([counter(9_500_000_000,owner:reused)],at:4)
  XCTAssertEqual(w.query(at:4,seconds:1).first?.owner,reused)
  XCTAssertEqual(w.query(at:4,seconds:1).first?.percent ?? -1,50,accuracy:1e-8)
  w.add([counter(20_000_000_000,owner:reused)],at:20) // sleep/stall resets baseline
  XCTAssertTrue(w.query(at:20,seconds:30).isEmpty)
 }
 func testGPUTimeWeightedBoundaryAndMultipleQueues(){
  var w=GPUProcessWindow();w.add([counter(0),counter(0,channel:1)],at:10)
  w.add([counter(500_000_000),counter(250_000_000,channel:1)],at:11)
  XCTAssertEqual(w.query(at:11.5,seconds:1).first?.percent ?? -1,75,accuracy:1e-8)
 }
 func testGPUAllWindowsEvictionAndInterpolatedBoundary(){
  var w=GPUProcessWindow();w.add([counter(0)],at:1)
  for second in 2...61 {w.add([counter(UInt64(second-1)*200_000_000)],at:Double(second))}
  for seconds in [1,5,10,30]{XCTAssertEqual(w.query(at:61,seconds:seconds).first?.percent ?? -1,20,accuracy:1e-8)}
  // The newest 1-second window lies inside a 1.25-second scan interval.
  w.add([counter(12_250_000_000)],at:62.25)
  XCTAssertEqual(w.query(at:62.25,seconds:1).first?.percent ?? -1,20,accuracy:1e-8)
 }
 func testGPUWindowAndWireRejectDuplicateIdentityAndInvalidNumbers()throws{
  let row=GPUProcessReading(owner:a,name:"GPU",percent:120)
  try row.validate() // Queue overlap is preserved, not silently capped.
  XCTAssertThrowsError(try GPUWindowReading(seconds:30,consumers:[row,row],attributedPercent:240).validate())
  var invalid=row;invalid.percent = .nan;XCTAssertThrowsError(try invalid.validate())
  var shared=MemoryReadingTests().shared();shared.gpuConsumers=[row,row]
  XCTAssertThrowsError(try shared.validate())
  shared.gpuConsumers=[row];shared.gpuWindows=[GPUWindowReading(seconds:30,consumers:[row],attributedPercent:120)]
  try shared.validate()
 }
 func testDiskGroupingHidesImagesSimulatorsAndCryptexes(){
  let base=MountInfo(mount:"/",device:"/dev/disk3s1s1",fs:"apfs",total:100,free:20,local:true,readOnly:true)
  let image=MountInfo(mount:"/Volumes/Installer",device:"/dev/disk8s1",fs:"apfs",total:100,free:20,local:true,image:true)
  let sim=MountInfo(mount:"/Library/Developer/CoreSimulator/Volumes/iOS",device:"/dev/disk9s1",fs:"apfs",total:100,free:20,local:true)
  let cryptex=MountInfo(mount:"/System/Volumes/Preboot/Cryptexes/OS",device:"/dev/disk10s1",fs:"apfs",total:100,free:20,local:true)
  let external=MountInfo(mount:"/Volumes/External",device:"/dev/disk11s2",fs:"exfat",total:200,free:100,local:true)
  XCTAssertEqual(DiskGrouping.group([base,image,sim,cryptex,external]).map{ $0.primary.mount },["/","/Volumes/External"])
 }
 func testMemoryBreakdownArithmeticAndUnknowns()throws{
  let m=MemoryBreakdown(total:100,used:80,gpuHeld:30,gpuActive:20,gpuLimit:75,pressure:1)
  XCTAssertEqual(m.appsAndSystem,50);XCTAssertEqual(m.available,20);XCTAssertEqual(m.gpuAvailable,45);XCTAssertEqual(m.pressureName,"warning");try m.validate()
  let over=MemoryBreakdown(total:100,used:20,gpuHeld:90,gpuActive:95,gpuLimit:75)
  XCTAssertEqual(over.appsAndSystem,0);XCTAssertEqual(over.gpuAvailable,0);XCTAssertEqual(over.gpuActive,90);try over.validate()
  let unknown=MemoryBreakdown(total:100,used:20)
  XCTAssertNil(unknown.appsAndSystem);XCTAssertNil(unknown.gpuAvailable);XCTAssertNil(unknown.pressureName)
  var invalid=m;invalid.free=101;XCTAssertThrowsError(try invalid.validate())
 }
 func testTrendsSixtyBinsOneSecondPeaksAndGaps()throws{
  var ring=TrendRing()
  for second in 1000..<1610 {
   var r=Reading(t:Double(second),n:4);r.cpu=second%10==9 ? 90:10;r.cpuMax=100;r.gpu=20;r.gpuMax=99;r.memUsed=100;r.gpuMemAlloc=60;r.gpuMem=30
   ring.add(r)
  }
  XCTAssertEqual(ring.points.count,60);XCTAssertEqual(ring.points.first?.t,1010);XCTAssertEqual(ring.points.last?.seconds,10)
  XCTAssertEqual(ring.points.last?.cpu ?? -1,18,accuracy:1e-8);XCTAssertEqual(ring.points.last?.cpuPeak,90);XCTAssertEqual(ring.points.last?.gpuPeak,20)
  XCTAssertEqual(ring.points.last?.memoryUsed,100);XCTAssertEqual(ring.points.last?.gpuHeld,60);XCTAssertEqual(ring.points.last?.gpuActive,30)
  try ring.points.forEach{try $0.validate()}
  ring.add(Reading(t:1700,n:1));XCTAssertEqual(ring.points.last?.seconds,1);XCTAssertNil(ring.points.last?.cpu)
  ring.add(Reading(t:1700,n:1));XCTAssertEqual(ring.points.last?.seconds,1)
  ring.add(Reading(t:900,n:1));XCTAssertEqual(ring.points.count,1)
 }
 func testOptionalWireDataAndLegacyFields()throws{
  var s=MemoryReadingTests().shared()
  let old=try JSONEncoder().encode(s),decoded=try JSONDecoder().decode(SharedSnapshot.self,from:old)
  XCTAssertNil(decoded.gpuConsumers);XCTAssertNil(decoded.memoryBreakdown);XCTAssertNil(decoded.trends);try decoded.validate()
  s.memoryBreakdown=MemoryBreakdown(total:100,used:80,gpuHeld:30,gpuLimit:75,gpuLimitSource:"sysctl")
  s.gpuConsumers=[GPUProcessReading(owner:a,name:"GPU app",percent:20)];s.gpuAttributedPercent=20;s.gpuWindowSeconds=30
  var point=TrendPoint(t:1000,seconds:10);point.cpu=20;point.cpuPeak=40;s.trends=[point]
  let round=try JSONDecoder().decode(SharedSnapshot.self,from:JSONEncoder().encode(s));try round.validate()
  XCTAssertEqual(round.memoryBreakdown?.appsAndSystem,50);XCTAssertEqual(round.gpuConsumers?.first?.percent,20)
  var disk=DiskSpace(name:"SSD",mount:"/",fs:"apfs",total:100,free:20);disk.physicalDevice="disk0";disk.dataUsed=60;disk.systemUsed=20;try disk.validate()
  disk.systemUsed=30;XCTAssertThrowsError(try disk.validate())
 }
}

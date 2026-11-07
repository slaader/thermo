import XCTest
@testable import ThermoCore

final class ReadingTests:XCTestCase {
 func testSecondAggregatesAverageAndMaxOverFourSamples(){
  var a=SecondAggregator()
  XCTAssertNil(a.add(Sample(unix:100.00,cpu:10,gpu:0,cpuTemp:50,memUsed:4,memTotal:16,power:5)))
  XCTAssertNil(a.add(Sample(unix:100.25,cpu:100,gpu:20,cpuTemp:52,memUsed:5,memTotal:16,power:15)))
  XCTAssertNil(a.add(Sample(unix:100.50,cpu:10,gpu:nil,cpuTemp:51)))
  XCTAssertNil(a.add(Sample(unix:100.75,cpu:40,gpu:40)))
  let r=a.add(Sample(unix:101.0,cpu:0))!
  XCTAssertEqual(r.t,100);XCTAssertEqual(r.n,4)
  XCTAssertEqual(r.cpu!,40,accuracy:1e-9);XCTAssertEqual(r.cpuMax,100)
  XCTAssertEqual(r.gpu!,20,accuracy:1e-9);XCTAssertEqual(r.gpuMax,40)
  XCTAssertEqual(r.cpuTemp!,51,accuracy:1e-9);XCTAssertEqual(r.cpuTempMax,52)
  XCTAssertEqual(r.memUsed,5);XCTAssertEqual(r.memTotal,16)
  XCTAssertEqual(r.power!,10,accuracy:1e-9);XCTAssertEqual(r.powerMax,15)
  XCTAssertNil(r.gpuTemp)
  XCTAssertNoThrow(try r.validate())
 }
 func testClockStepBackDropsOpenSecond(){
  var a=SecondAggregator()
  _=a.add(Sample(unix:200.1,cpu:50))
  XCTAssertNil(a.add(Sample(unix:150.1,cpu:10)))   // backwards: open second is discarded, nothing emitted
  let r=a.add(Sample(unix:151.0,cpu:0))!
  XCTAssertEqual(r.t,150);XCTAssertEqual(r.cpu,10)
 }
 func testRingCursorAndGap(){
  var ring=ReadingRing(capacity:5)
  for i in 0..<8{ring.append(Reading(t:Double(1000+i),n:4))}
  XCTAssertEqual(ring.items.map(\.seq),[4,5,6,7,8])
  XCTAssertEqual(ring.since(nil,max:3).readings.map(\.seq),[6,7,8])
  let ok=ring.since(5,max:10);XCTAssertEqual(ok.readings.map(\.seq),[6,7,8]);XCTAssertFalse(ok.gap)
  let edge=ring.since(3,max:10);XCTAssertEqual(edge.readings.map(\.seq),[4,5,6,7,8]);XCTAssertFalse(edge.gap)
  let lost=ring.since(1,max:10);XCTAssertTrue(lost.gap);XCTAssertEqual(lost.readings.first?.seq,4)
  let paged=ring.since(3,max:2);XCTAssertEqual(paged.readings.map(\.seq),[4,5])
  XCTAssertEqual(ring.since(8,max:10).readings.count,0);XCTAssertFalse(ring.since(8,max:10).gap)
  XCTAssertTrue(ring.since(99,max:10).gap)
 }
 func testMinuteRowWeightsBySamplesAndKeepsMax(){
  var m=MinuteAggregator()
  var a=Reading(t:120,n:4);a.cpu=10;a.cpuMax=30;a.memUsed=4;a.memTotal=16
  var b=Reading(t:121,n:2);b.cpu=40;b.cpuMax=90;b.memUsed=8;b.memTotal=16
  XCTAssertNil(m.add(a));XCTAssertNil(m.add(b))
  let row=m.add(Reading(t:180,n:4))!
  XCTAssertEqual(row.t,120);XCTAssertEqual(row.seconds,2)
  XCTAssertEqual(row.cpu!,20,accuracy:1e-9)   // (10*4 + 40*2) / 6
  XCTAssertEqual(row.cpuMax,90);XCTAssertEqual(row.memUsed,6);XCTAssertEqual(row.memUsedMax,8);XCTAssertEqual(row.memTotal,16)
  XCTAssertNoThrow(try row.validate())
 }
 func testDiskGroupingCountsAPFSContainerOnce(){
  let gb:UInt64=1_000_000_000
  let mounts=[
   MountInfo(mount:"/",device:"/dev/disk3s1s1",fs:"apfs",total:494*gb,free:300*gb,local:true),
   MountInfo(mount:"/System/Volumes/Data",device:"/dev/disk3s5",fs:"apfs",total:494*gb,free:300*gb,local:true),
   MountInfo(mount:"/System/Volumes/Preboot",device:"/dev/disk3s2",fs:"apfs",total:494*gb,free:300*gb,local:true),
   MountInfo(mount:"/System/Volumes/xarts",device:"/dev/disk1s2",fs:"apfs",total:524_288_000,free:500_000_000,local:true),
   MountInfo(mount:"/dev",device:"devfs",fs:"devfs",total:200_000,free:0,local:true),
   MountInfo(mount:"/Volumes/Backup",device:"/dev/disk5s1",fs:"apfs",total:2000*gb,free:1500*gb,local:true),
   MountInfo(mount:"/Volumes/NAS",device:"//nas/share",fs:"smbfs",total:10000*gb,free:5000*gb,local:false),
   MountInfo(mount:"/Volumes/Steam",device:"/dev/disk14s1",fs:"hfs",total:22_614_016,free:14_716_928,local:true,readOnly:true),
   MountInfo(mount:"/Volumes/Game",device:"/dev/disk21s1",fs:"apfs",total:2*gb,free:1*gb,local:true,image:true),
   MountInfo(mount:"/Users/me/Library/Developer/CoreDevice/DeviceFS",device:"devices",fs:"devicefs",total:1000*gb,free:1000*gb,local:true),
   MountInfo(mount:"/Volumes/Hidden",device:"/dev/disk22s1",fs:"apfs",total:gb,free:gb,local:true,browsable:false)]
  let groups=DiskGrouping.group(mounts)
  XCTAssertEqual(groups.map(\.primary.mount),["/","/Volumes/Backup"])
  let d=DiskSpace(name:"Macintosh HD",mount:"/",fs:"apfs",total:494*gb,free:300*gb)
  XCTAssertEqual(d.used,194*gb);XCTAssertNoThrow(try d.validate())
  XCTAssertEqual(DiskSpace(name:"x",mount:"/x",fs:"apfs",total:10,free:20).used,0)
 }
 func testPullRequestValidation()throws{
  var r=Subscription();r.type="samples";r.cadenceMS=0;r.after=ReadingCursor(session:UUID().uuidString,seq:5);r.max=600
  try r.validate()
  var bad=r;bad.after=ReadingCursor(session:"x",seq:1);XCTAssertThrowsError(try bad.validate())
  var big=r;big.max=721;XCTAssertThrowsError(try big.validate())
  var minutes=Subscription();minutes.type="minutes";minutes.afterMinute=1_800_000_000;try minutes.validate()
  var odd=Subscription();odd.cadenceMS=1000;XCTAssertThrowsError(try odd.validate())
 }
 func testRepliesRoundTrip()throws{
  var reading=Reading(t:1_800_000_000,n:4);reading.seq=9;reading.cpu=12.5
  let reply=SamplesReply(session:UUID().uuidString,observedAt:1_800_000_001,oldestSeq:1,newestSeq:9,gap:false,readings:[reading])
  let message=ServerMessage(type:"samples",nonce:"n",samples:reply)
  let decoded=try JSONDecoder().decode(ServerMessage.self,from:JSONEncoder().encode(message))
  try decoded.samples?.validate();XCTAssertEqual(decoded.samples?.readings.first,reading)
  var wrong=reading;wrong.cpu=120;XCTAssertThrowsError(try wrong.validate())
 }
}

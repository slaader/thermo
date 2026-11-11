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
 // The minutes pull reads a day file from its end; results must equal a full forward read.
 func testMinuteLinesTailReadMatchesForwardRead()throws{
  func line(_ t:Double)throws->Data{var row=MinuteRow(t:t,seconds:60);row.cpu=12.5;row.disks=[DiskSpace(name:"SSD",mount:"/",fs:"apfs",total:1000,free:400)];return try JSONEncoder().encode(row)}
  var file=Data()
  for i in 1...10{file+=try line(Double(i)*60);file.append(10)}
  file+=Data("{\"t\":660,\"seconds\":999}\n".utf8)      // invalid row (seconds out of range)
  file+=Data("not json\n\n".utf8)                        // junk and an empty line
  file+=try line(720);file.append(10)
  file+=Data("{\"t\":780,\"seco".utf8)                   // torn last line (a write in progress)
  func forward(_ after:Double?,_ limit:Int,_ start:[MinuteRow]=[])->([Double],Bool){
   var result=start,more=false
   for l in file.split(separator:10){
    guard let row=try? JSONDecoder().decode(MinuteRow.self,from:l),(try? row.validate()) != nil else{continue}
    if let after,row.t<=after{continue}
    if result.count==limit{more=true;break}
    result.append(row)
   }
   return (result.map(\.t),more)
  }
  let earlier=[MinuteRow(t:1,seconds:60),MinuteRow(t:2,seconds:60)]
  for after:Double? in [nil,0,59,60,61,300,599,600,660,719,720,721,10_000]{
   for limit in [1,2,3,5,11,12,720]{
    for start in [[],earlier] where start.count<=limit{   // rows of an earlier day file already collected
     var result=start
     let more=MinuteLines.collect(from:file,after:after,limit:limit,into:&result)
     let expected=forward(after,limit,start)
     XCTAssertEqual(result.map(\.t),expected.0,"after \(String(describing:after)) limit \(limit)")
     XCTAssertEqual(more,expected.1,"more: after \(String(describing:after)) limit \(limit) start \(start.count)")
    }
   }
  }
  var none:[MinuteRow]=[];XCTAssertFalse(MinuteLines.collect(from:Data(),after:nil,limit:10,into:&none));XCTAssertTrue(none.isEmpty)
  var rows:[MinuteRow]=[];XCTAssertFalse(MinuteLines.collect(from:file,after:600,limit:720,into:&rows))
  XCTAssertEqual(rows.map(\.t),[720]);XCTAssertEqual(rows.first?.disks?.first?.free,400)
  // A slice of a larger buffer (Data with a non-zero start index) reads the same.
  let padded=Data(repeating:10,count:7)+file,slice=padded[7...]
  var sliced:[MinuteRow]=[];_ = MinuteLines.collect(from:slice,after:540,limit:720,into:&sliced);XCTAssertEqual(sliced.map(\.t),[600,720])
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
 func testMemoryPressureMapsKernelLevels(){
  XCTAssertEqual(MemoryPressure.level(kernel:1),0);XCTAssertEqual(MemoryPressure.level(kernel:2),1);XCTAssertEqual(MemoryPressure.level(kernel:4),2)
  XCTAssertNil(MemoryPressure.level(kernel:0));XCTAssertNil(MemoryPressure.level(kernel:3));XCTAssertNil(MemoryPressure.level(kernel:-1))
 }
 func testSecondAggregatesGPUMemoryPressureAndSwap(){
  let gb:UInt64=1<<30
  var a=SecondAggregator()
  _=a.add(Sample(unix:300.00,memUsed:100*gb,memTotal:256*gb,gpuMem:150*gb,memPressure:0,swapUsed:1*gb))
  _=a.add(Sample(unix:300.25,memUsed:100*gb,memTotal:256*gb,gpuMem:160*gb,memPressure:2,swapUsed:2*gb))
  _=a.add(Sample(unix:300.50,memUsed:100*gb,memTotal:256*gb,gpuMem:155*gb,memPressure:1,swapUsed:3*gb))
  _=a.add(Sample(unix:300.75,gpuMem:300*gb,memPressure:7))  // invalid level ignored; no memTotal here so 300 GiB passes the sample check...
  let r=a.add(Sample(unix:301.0))!
  // ...but exceeds the second's memTotal, so the reading drops GPU memory rather than becoming invalid.
  XCTAssertNil(r.gpuMem);XCTAssertNil(r.gpuMemMax)
  XCTAssertEqual(r.memPressure,2);XCTAssertEqual(r.swapUsed,3*gb)
  XCTAssertNoThrow(try r.validate())
  var b=SecondAggregator()
  _=b.add(Sample(unix:400.00,memUsed:1,memTotal:256*gb,gpuMem:150*gb,memPressure:0))
  _=b.add(Sample(unix:400.25,memUsed:1,memTotal:256*gb,gpuMem:160*gb,memPressure:0))
  _=b.add(Sample(unix:400.50,memUsed:1,memTotal:256*gb,gpuMem:155*gb))
  let q=b.add(Sample(unix:401.0))!
  XCTAssertEqual(q.gpuMem,155*gb);XCTAssertEqual(q.gpuMemMax,160*gb)   // last value, max in the second
  XCTAssertEqual(q.memPressure,0);XCTAssertNil(q.swapUsed)
  XCTAssertNoThrow(try q.validate())
 }
 func testMinuteAggregatesGPUMemoryPressureAndSwap(){
  let gb:UInt64=1<<30
  var m=MinuteAggregator()
  var a=Reading(t:600,n:4);a.memUsed=1;a.memTotal=256*gb;a.gpuMem=100*gb;a.gpuMemMax=120*gb;a.memPressure=0;a.swapUsed=5*gb
  var b=Reading(t:601,n:4);b.memUsed=1;b.memTotal=256*gb;b.gpuMem=200*gb;b.gpuMemMax=210*gb;b.memPressure=1;b.swapUsed=2*gb
  let c=Reading(t:602,n:4)   // older peer: none of the new fields
  XCTAssertNil(m.add(a));XCTAssertNil(m.add(b));XCTAssertNil(m.add(c))
  let row=m.add(Reading(t:660,n:4))!
  XCTAssertEqual(row.gpuMem,150*gb);XCTAssertEqual(row.gpuMemMax,210*gb)
  XCTAssertEqual(row.memPressureMax,1);XCTAssertEqual(row.swapUsed,5*gb)
  XCTAssertNoThrow(try row.validate())
  var none=MinuteAggregator();_=none.add(Reading(t:600,n:4))
  let empty=none.add(Reading(t:660,n:4))!
  XCTAssertNil(empty.gpuMem);XCTAssertNil(empty.memPressureMax);XCTAssertNil(empty.swapUsed)
 }
 func testGPUMemoryAndPressureValidation(){
  let gb:UInt64=1<<30
  var r=Reading(t:1_800_000_000,n:4);r.memUsed=1;r.memTotal=64*gb;r.gpuMem=32*gb;r.gpuMemMax=40*gb;r.memPressure=2;r.swapUsed=gb
  XCTAssertNoThrow(try r.validate())
  var over=r;over.gpuMemMax=65*gb;XCTAssertThrowsError(try over.validate())
  var inverted=r;inverted.gpuMem=41*gb;XCTAssertThrowsError(try inverted.validate())
  var level=r;level.memPressure=4;XCTAssertThrowsError(try level.validate())
  var negative=r;negative.memPressure = -1;XCTAssertThrowsError(try negative.validate())
  var swap=r;swap.swapUsed=(1<<50)+1;XCTAssertThrowsError(try swap.validate())
  var noTotal=Reading(t:1_800_000_000,n:4);noTotal.gpuMem=32*gb;XCTAssertNoThrow(try noTotal.validate())
  var row=MinuteRow(t:1_800_000_000,seconds:60);row.memTotal=64*gb;row.gpuMem=10*gb;row.gpuMemMax=20*gb;row.memPressureMax=1;row.swapUsed=gb
  XCTAssertNoThrow(try row.validate())
  var bigRow=row;bigRow.gpuMem=70*gb;bigRow.gpuMemMax=70*gb;XCTAssertThrowsError(try bigRow.validate())
  var badRow=row;badRow.memPressureMax=3;XCTAssertThrowsError(try badRow.validate())
 }
 func testNewMemoryFieldsWireNamesAndOldPayloads()throws{
  let gb:UInt64=1<<30
  var reading=Reading(t:1_800_000_000,n:4);reading.seq=3;reading.memUsed=gb;reading.memTotal=64*gb;reading.gpuMem=8*gb;reading.gpuMemMax=9*gb;reading.memPressure=1;reading.swapUsed=gb
  let json=try JSONSerialization.jsonObject(with:JSONEncoder().encode(reading)) as! [String:Any]
  XCTAssertEqual(json["gpuMem"] as? UInt64,8*gb);XCTAssertEqual(json["gpuMemMax"] as? UInt64,9*gb)
  XCTAssertEqual(json["memPressure"] as? Int,1);XCTAssertEqual(json["swapUsed"] as? UInt64,gb)
  let message=ServerMessage(type:"samples",nonce:"n",samples:SamplesReply(session:UUID().uuidString,observedAt:1_800_000_001,oldestSeq:3,newestSeq:3,gap:false,readings:[reading]))
  XCTAssertEqual(try JSONDecoder().decode(ServerMessage.self,from:JSONEncoder().encode(message)).samples?.readings.first,reading)
  var row=MinuteRow(t:1_800_000_000,seconds:60);row.memTotal=64*gb;row.gpuMem=8*gb;row.gpuMemMax=9*gb;row.memPressureMax=2;row.swapUsed=gb
  let rowJSON=try JSONSerialization.jsonObject(with:JSONEncoder().encode(row)) as! [String:Any]
  XCTAssertEqual(rowJSON["memPressureMax"] as? Int,2);XCTAssertEqual(rowJSON["gpuMemMax"] as? UInt64,9*gb);XCTAssertEqual(rowJSON["swapUsed"] as? UInt64,gb)
  XCTAssertEqual(try JSONDecoder().decode(MinuteRow.self,from:JSONEncoder().encode(row)),row)
  // Absent values are omitted, not sent as null.
  let bare=String(data:try JSONEncoder().encode(Reading(t:1_800_000_000,n:4)),encoding:.utf8)!
  XCTAssertFalse(bare.contains("gpuMem"));XCTAssertFalse(bare.contains("memPressure"));XCTAssertFalse(bare.contains("swapUsed"))
  // Payloads from builds before 97 (no new keys) still decode and validate.
  let old=#"{"major":1,"type":"samples","nonce":"n","samples":{"session":"\#(UUID().uuidString)","observedAt":1800000001,"oldestSeq":1,"newestSeq":1,"gap":false,"readings":[{"seq":1,"t":1800000000,"n":4,"cpu":12.5,"memUsed":1,"memTotal":16}]}}"#
  let decoded=try JSONDecoder().decode(ServerMessage.self,from:Data(old.utf8))
  try decoded.samples?.validate();XCTAssertNil(decoded.samples?.readings.first?.gpuMem);XCTAssertNil(decoded.samples?.readings.first?.memPressure)
  let oldRow=#"{"t":1800000000,"seconds":60,"cpu":5,"memUsed":1,"memUsedMax":2,"memTotal":16}"#
  let decodedRow=try JSONDecoder().decode(MinuteRow.self,from:Data(oldRow.utf8))
  try decodedRow.validate();XCTAssertNil(decodedRow.gpuMem);XCTAssertNil(decodedRow.memPressureMax);XCTAssertNil(decodedRow.swapUsed)
 }
 func testSecondAggregatesGPUAllocatedMemory(){
  let gb:UInt64=1<<30
  var a=SecondAggregator()
  _=a.add(Sample(unix:500.00,memUsed:1,memTotal:256*gb,gpuMem:3*gb,gpuMemAlloc:161*gb))
  _=a.add(Sample(unix:500.25,memUsed:1,memTotal:256*gb,gpuMem:4*gb,gpuMemAlloc:170*gb))
  _=a.add(Sample(unix:500.50,memUsed:1,memTotal:256*gb,gpuMem:3*gb,gpuMemAlloc:162*gb))
  _=a.add(Sample(unix:500.75,memUsed:1,memTotal:256*gb,gpuMemAlloc:(1<<50)+1))   // above 1 PiB: ignored
  let r=a.add(Sample(unix:501.0))!
  XCTAssertEqual(r.gpuMemAlloc,162*gb);XCTAssertEqual(r.gpuMemAllocMax,170*gb)   // last value, max in the second
  XCTAssertEqual(r.gpuMem,3*gb);XCTAssertEqual(r.gpuMemMax,4*gb)                 // gpuMem unchanged and independent
  XCTAssertNoThrow(try r.validate())
  // Alloc above the second's memTotal is dropped on its own; gpuMem and the reading survive.
  var b=SecondAggregator()
  _=b.add(Sample(unix:600.00,memUsed:1,memTotal:256*gb,gpuMem:3*gb,gpuMemAlloc:100*gb))
  _=b.add(Sample(unix:600.50,gpuMemAlloc:300*gb))   // no memTotal in this sample, so it passes the sample check
  let q=b.add(Sample(unix:601.0))!
  XCTAssertNil(q.gpuMemAlloc);XCTAssertNil(q.gpuMemAllocMax);XCTAssertEqual(q.gpuMem,3*gb)
  XCTAssertNoThrow(try q.validate())
  // A sample above its own memTotal is ignored at ingest.
  var c=SecondAggregator()
  _=c.add(Sample(unix:700.00,memUsed:1,memTotal:64*gb,gpuMemAlloc:65*gb))
  let e=c.add(Sample(unix:701.0))!
  XCTAssertNil(e.gpuMemAlloc);XCTAssertNoThrow(try e.validate())
 }
 func testMinuteAggregatesGPUAllocatedMemory(){
  let gb:UInt64=1<<30
  var m=MinuteAggregator()
  var a=Reading(t:600,n:4);a.memUsed=1;a.memTotal=256*gb;a.gpuMemAlloc=160*gb;a.gpuMemAllocMax=165*gb;a.gpuMem=3*gb;a.gpuMemMax=3*gb
  var b=Reading(t:601,n:4);b.memUsed=1;b.memTotal=256*gb;b.gpuMemAlloc=140*gb;b.gpuMemAllocMax=150*gb
  var c=Reading(t:602,n:4);c.gpuMemAlloc=150*gb   // max missing: the value counts as the max
  let d=Reading(t:603,n:4)                        // older peer: no alloc fields, not counted in the mean
  XCTAssertNil(m.add(a));XCTAssertNil(m.add(b));XCTAssertNil(m.add(c));XCTAssertNil(m.add(d))
  let row=m.add(Reading(t:660,n:4))!
  XCTAssertEqual(row.gpuMemAlloc,150*gb);XCTAssertEqual(row.gpuMemAllocMax,165*gb)
  XCTAssertEqual(row.gpuMem,3*gb);XCTAssertEqual(row.gpuMemMax,3*gb)
  XCTAssertNoThrow(try row.validate())
  var none=MinuteAggregator();_=none.add(Reading(t:600,n:4))
  let empty=none.add(Reading(t:660,n:4))!
  XCTAssertNil(empty.gpuMemAlloc);XCTAssertNil(empty.gpuMemAllocMax)
  // Max above the minute's memTotal drops the alloc pair only.
  var big=MinuteAggregator()
  var x=Reading(t:600,n:4);x.memUsed=1;x.memTotal=64*gb;x.gpuMemAlloc=60*gb;x.gpuMemAllocMax=60*gb;x.gpuMem=gb
  var y=Reading(t:601,n:4);y.gpuMemAlloc=70*gb
  _=big.add(x);_=big.add(y)
  let dropped=big.add(Reading(t:660,n:4))!
  XCTAssertNil(dropped.gpuMemAlloc);XCTAssertNil(dropped.gpuMemAllocMax);XCTAssertEqual(dropped.gpuMem,gb)
  XCTAssertNoThrow(try dropped.validate())
 }
 func testGPUAllocatedMemoryValidation(){
  let gb:UInt64=1<<30
  var r=Reading(t:1_800_000_000,n:4);r.memUsed=1;r.memTotal=64*gb;r.gpuMemAlloc=50*gb;r.gpuMemAllocMax=60*gb
  XCTAssertNoThrow(try r.validate())
  var over=r;over.gpuMemAllocMax=65*gb;XCTAssertThrowsError(try over.validate())
  var overValue=r;overValue.gpuMemAlloc=65*gb;overValue.gpuMemAllocMax=nil;XCTAssertThrowsError(try overValue.validate())
  var inverted=r;inverted.gpuMemAlloc=61*gb;XCTAssertThrowsError(try inverted.validate())
  var zero=r;zero.gpuMemAlloc=0;zero.gpuMemAllocMax=0;XCTAssertNoThrow(try zero.validate())
  var noTotal=Reading(t:1_800_000_000,n:4);noTotal.gpuMemAlloc=200*gb;XCTAssertNoThrow(try noTotal.validate())
  var huge=noTotal;huge.gpuMemAlloc=(1<<50)+1;XCTAssertThrowsError(try huge.validate())
  // Alloc above in-use is normal (idle loaded model) and must not be rejected.
  var idle=r;idle.gpuMem=3*gb;idle.gpuMemMax=3*gb;XCTAssertNoThrow(try idle.validate())
  var row=MinuteRow(t:1_800_000_000,seconds:60);row.memTotal=64*gb;row.gpuMemAlloc=50*gb;row.gpuMemAllocMax=60*gb
  XCTAssertNoThrow(try row.validate())
  var bigRow=row;bigRow.gpuMemAllocMax=70*gb;XCTAssertThrowsError(try bigRow.validate())
  var invRow=row;invRow.gpuMemAlloc=61*gb;XCTAssertThrowsError(try invRow.validate())
 }
 func testGPUAllocatedMemoryWireNamesAndOldPayloads()throws{
  let gb:UInt64=1<<30
  var reading=Reading(t:1_800_000_000,n:4);reading.seq=4;reading.memUsed=gb;reading.memTotal=256*gb;reading.gpuMem=3*gb;reading.gpuMemMax=3*gb
  reading.gpuMemAlloc=161*gb;reading.gpuMemAllocMax=162*gb
  let json=try JSONSerialization.jsonObject(with:JSONEncoder().encode(reading)) as! [String:Any]
  XCTAssertEqual(json["gpuMemAlloc"] as? UInt64,161*gb);XCTAssertEqual(json["gpuMemAllocMax"] as? UInt64,162*gb)
  XCTAssertEqual(json["gpuMem"] as? UInt64,3*gb)
  let message=ServerMessage(type:"samples",nonce:"n",samples:SamplesReply(session:UUID().uuidString,observedAt:1_800_000_001,oldestSeq:4,newestSeq:4,gap:false,readings:[reading]))
  XCTAssertEqual(try JSONDecoder().decode(ServerMessage.self,from:JSONEncoder().encode(message)).samples?.readings.first,reading)
  var row=MinuteRow(t:1_800_000_000,seconds:60);row.memTotal=256*gb;row.gpuMemAlloc=150*gb;row.gpuMemAllocMax=165*gb
  let rowJSON=try JSONSerialization.jsonObject(with:JSONEncoder().encode(row)) as! [String:Any]
  XCTAssertEqual(rowJSON["gpuMemAlloc"] as? UInt64,150*gb);XCTAssertEqual(rowJSON["gpuMemAllocMax"] as? UInt64,165*gb)
  XCTAssertEqual(try JSONDecoder().decode(MinuteRow.self,from:JSONEncoder().encode(row)),row)
  let bare=String(data:try JSONEncoder().encode(Reading(t:1_800_000_000,n:4)),encoding:.utf8)!
  XCTAssertFalse(bare.contains("gpuMemAlloc"))
  let bareRow=String(data:try JSONEncoder().encode(MinuteRow(t:1_800_000_000,seconds:60)),encoding:.utf8)!
  XCTAssertFalse(bareRow.contains("gpuMemAlloc"))
  // Build 97 payloads (gpuMem but no alloc keys) still decode and validate.
  let old=#"{"major":1,"type":"samples","nonce":"n","samples":{"session":"\#(UUID().uuidString)","observedAt":1800000001,"oldestSeq":1,"newestSeq":1,"gap":false,"readings":[{"seq":1,"t":1800000000,"n":4,"memUsed":1,"memTotal":64,"gpuMem":8,"gpuMemMax":9}]}}"#
  let decoded=try JSONDecoder().decode(ServerMessage.self,from:Data(old.utf8))
  try decoded.samples?.validate();XCTAssertNil(decoded.samples?.readings.first?.gpuMemAlloc);XCTAssertEqual(decoded.samples?.readings.first?.gpuMem,8)
  let oldRow=#"{"t":1800000000,"seconds":60,"memUsed":1,"memUsedMax":2,"memTotal":16,"gpuMem":4,"gpuMemMax":5}"#
  let decodedRow=try JSONDecoder().decode(MinuteRow.self,from:Data(oldRow.utf8))
  try decodedRow.validate();XCTAssertNil(decodedRow.gpuMemAlloc);XCTAssertNil(decodedRow.gpuMemAllocMax)
 }
 // 0.15.1: jittered sample weights made a fully busy second average 100.00000000000001. The trend peak
 // built from it failed the Mac's own SharedSnapshot.validate, so the Mac shared nothing until load dropped.
 func testFullyBusySecondWithJitteredWeightsStaysAtOneHundred()throws{
  let weights=[0.272,0.271,0.294,0.242]
  XCTAssertGreaterThan(weights.reduce(0.0){$0+100*$1}/weights.reduce(0,+),100,"the series must produce the float dust")
  var a=SecondAggregator(),t=1_800_000_000.0
  for w in weights{XCTAssertNil(a.add(Sample(unix:t,weight:w,cpu:100,gpu:100,cpuTemp:150,power:2000)));t+=0.25}
  let r=try XCTUnwrap(a.add(Sample(unix:1_800_000_001,weight:0.25,gpu:0)))
  XCTAssertEqual(r.gpu,100);XCTAssertEqual(r.cpu,100);XCTAssertEqual(r.cpuTemp,150);XCTAssertEqual(r.power,2000);try r.validate()
  XCTAssertLessThanOrEqual(r.gpu!,r.gpuMax!)
  var trends=TrendRing();trends.add(r);let point=try XCTUnwrap(trends.points.first);XCTAssertEqual(point.gpuPeak,100);try point.validate()
  var s=SharedSnapshot();s.host.id=UUID().uuidString;s.session=UUID().uuidString;s.host.cores=1;s.host.groups=[CoreGroupInfo(name:"CPU",ids:[0])]
  s.sampleUnix=r.t;s.cores=[CoreReading(id:0,live:100,rolling:100,sampleCoverage:1,shares:[])];s.trends=trends.points;try s.validate()
  // Minute rows average seconds with fractional weights the same way.
  var m=MinuteAggregator();var busy=r;busy.covered=0.1
  for i in 0..<10{busy.t=1_800_000_040+Double(i);XCTAssertNil(m.add(busy))}
  var next=r;next.t=1_800_000_060;let row=try XCTUnwrap(m.add(next));XCTAssertEqual(row.gpu,100);XCTAssertEqual(row.cpu,100);try row.validate()
 }
}

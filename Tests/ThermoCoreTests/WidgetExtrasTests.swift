import XCTest
@testable import ThermoCore

final class WidgetExtrasTests:XCTestCase {
 func packet(cpu:Any=10000,gpu:Any=5000,ane:Any=0,combined:Any=15000,ns:Any=1_000_000_000)throws->Data{
  try PropertyListSerialization.data(fromPropertyList:["elapsed_ns":ns,"processor":["cpu_power":cpu,"gpu_power":gpu,"ane_power":ane,"combined_power":combined]],format:.xml,options:0)
 }
 func testPowerUnitsFramingAndBounds()throws{
  let data=try packet();let reading=try PowerReading(plist:data);XCTAssertEqual(reading.values.total,15);XCTAssertEqual(reading.interval,1)
  _ = try PowerReading(plist:packet(cpu:100_000,gpu:50_000,combined:149_000))
  var decoder=PowerStreamDecoder();XCTAssertTrue(try decoder.append(data.prefix(20)).isEmpty)
  let values=try decoder.append(Data(data.dropFirst(20))+Data([0])+data+Data([0]));XCTAssertEqual(values.count,2)
  for bytes in [try packet(cpu:-1),try packet(cpu:true),try packet(cpu:3_000_000),try packet(combined:20000),try packet(ns:10_000_000_000)]{XCTAssertThrowsError(try PowerReading(plist:bytes))}
  var large=PowerStreamDecoder();for _ in 0..<4{_ = try large.append(Data(repeating:32,count:65536))};XCTAssertThrowsError(try large.append(Data([32])))
 }
 // powermetrics writes one plist in many chunks; the terminator search resumes where it stopped.
 func testPowerStreamSplitAtEveryByte()throws{
  let first=try packet(),second=try packet(cpu:20000,gpu:1000,ane:500,combined:21500)
  let stream=Data([10])+first+Data([0,10])+second+Data([0])+first.prefix(30)
  for chunk in [1,7,64,stream.count]{
   var decoder=PowerStreamDecoder(),totals:[Double]=[]
   var offset=0
   while offset<stream.count{let n=min(chunk,stream.count-offset);totals+=try decoder.append(stream.subdata(in:offset..<(offset+n))).map(\.values.total);offset+=n}
   XCTAssertEqual(totals,[15,21.5],"chunk \(chunk)")
   // The unfinished third plist is still buffered and completes later.
   XCTAssertEqual(try decoder.append(Data(first.dropFirst(30))+Data([0])).map(\.values.total),[15])
   XCTAssertTrue(try decoder.append(Data([10,0,32,0])).isEmpty)
  }
  var bad=PowerStreamDecoder();XCTAssertThrowsError(try bad.append(Data("not a plist".utf8)+Data([0])))
 }
 func testPowerGapsStalenessAndHistory()throws{
  let r=try PowerReading(plist:packet());var a=PowerAccumulator()
  for end in 10...14{a.ingest(r,end:Double(end))}
  let full=a.snapshot(now:14);XCTAssertEqual(full.coveredSeconds,5,accuracy:0.0001);XCTAssertEqual(full.values?.total,15);try full.validate()
  XCTAssertNil(a.snapshot(now:18).values)
  XCTAssertTrue(a.snapshot(now:400).history.allSatisfy{$0.values==nil})
  a.ingest(r,end:20);let gap=a.snapshot(now:20);XCTAssertEqual(gap.coveredSeconds,1);XCTAssertNil(gap.values)
  for i in 21...400{a.ingest(r,end:Double(i))};XCTAssertEqual(a.snapshot(now:400).history.count,30)
  a.ingest(r,end:400);XCTAssertEqual(a.snapshot(now:400).coveredSeconds,5)
 }
 func testProcessWindowValidation()throws{
  var w=ProcessWindow();w.spanNS=30_000_000_000;w.coveredNS=w.spanNS
  w.rows=[WidgetProcess(owner:OwnerInfo(identity:OwnerIdentity(pid:42,birth:123,kind:"application"),name:"worker"),cpuNS:24_000_000_000,color:2),WidgetProcess(owner:OwnerInfo(identity:OwnerIdentity(pid:43,birth:124,kind:"application"),name:"other"),cpuNS:6_000_000_000,color:3)]
  try w.validate(cores:1);XCTAssertThrowsError(try w.validate(cores:-1))
  var many=w;many.rows[0].cpuNS=64*30_000_000_000-6_000_000_000;try many.validate(cores:64);many.unattributedNS=1;XCTAssertThrowsError(try many.validate(cores:64))
  w.rows[0].cpuNS=30_000_000_001;XCTAssertThrowsError(try w.validate(cores:1))
 }
 func testStrictProcessDeepLink(){
  let id=UUID().uuidString,owner=OwnerIdentity(pid:42,birth:123,kind:"application")
  let url=ThermoRoute.url(host:id,view:"process",owner:owner)!;let route=ThermoRoute(url:url)!;XCTAssertEqual(route.pid,42);XCTAssertEqual(route.birth,123);XCTAssertEqual(route.hostID,id)
  for value in ["thermo://host/\(id)?view=process&pid=42&birth=0","thermo://host/\(id)?view=process&pid=2147483648&birth=12","thermo://host/\(id)?view=power&pid=42","thermo://host/\(id)?view=power&view=cpu","thermo://user@host/\(id)","thermo://host/\(id)?exec=ls"]{XCTAssertNil(URL(string:value).flatMap(ThermoRoute.init))}
 }
 func testOldWidgetCacheDecodesWithoutNewFields()throws{
  var s=WidgetSample();s.host.id=UUID().uuidString;s.host.cores=1;s.host.groups=[CoreGroupInfo(name:"CPU",ids:[0])];s.coreLoads=[0]
  let data=try JSONEncoder().encode(s),decoded=try JSONDecoder().decode(WidgetSample.self,from:data);XCTAssertNil(decoded.power);XCTAssertNil(decoded.topProcesses30);try decoded.validate()
 }
}

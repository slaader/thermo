import XCTest
@testable import ThermoCore

final class CoreTests:XCTestCase {
 func testJitteredFiveSecondCounterWindow() {
  var ring=CounterWindow();var t:UInt64=0
  for i in 0..<24 {
   let dt:UInt64=i%2==0 ? 240_000_000:260_000_000
   ring.add(start:t,end:t+dt,loads:[80,20]);t += dt
  }
  let r=ring.query(end:t,seconds:5)
  XCTAssertEqual(r.spanNS,5_000_000_000);XCTAssertEqual(r.loads[0]!,80,accuracy:0.000001);XCTAssertEqual(r.mean!,50,accuracy:0.000001);XCTAssertEqual(r.coverage,[1,1])
 }
 func testCounterGapNotInventedIdle(){
  var ring=CounterWindow()
  ring.add(start:0,end:1_000_000_000,loads:[80,nil])
  ring.add(start:2_000_000_000,end:3_000_000_000,loads:[20,0])
  let r=ring.query(end:5_000_000_000,seconds:5)
  XCTAssertEqual(r.coverage[0],0.4,accuracy:1e-10);XCTAssertEqual(r.coverage[1],0.2,accuracy:1e-10)
  XCTAssertEqual(r.mean!,10,accuracy:1e-10)
 }
 func testMissingSensorsAndProtocolVersion()throws{
  var s=SharedSnapshot();s.host.id=UUID().uuidString;s.host.name="Host";s.host.cores=1;s.host.groups=[CoreGroupInfo(name:"CPU",ids:[0])];s.session=UUID().uuidString;s.sampleUnix=Date().timeIntervalSince1970
  s.cores=[CoreReading(id:0,live:nil,rolling:nil,sampleCoverage:0,shares:[])]
  let d=try JSONEncoder().encode(s);let copy=try JSONDecoder().decode(SharedSnapshot.self,from:d);try copy.validate()
  s.major=2;XCTAssertThrowsError(try s.validate())
  s.major=1;s.gpu=Double.nan;XCTAssertThrowsError(try JSONEncoder().encode(s))
 }
 func testFramingFragmentationAndLimits()throws{
  let a=try FrameCodec.packet(Data("hello".utf8)),b=try FrameCodec.packet(Data("second".utf8));var codec=FrameCodec()
  XCTAssertEqual(try codec.append(a.prefix(2)),[])
  XCTAssertEqual(try codec.append(a.dropFirst(2)+b),[Data("hello".utf8),Data("second".utf8)])
  var bad=FrameCodec();XCTAssertThrowsError(try bad.append(Data([0x80,0,0,0])))
  var noHello=FrameCodec();XCTAssertThrowsError(try noHello.append(Data([0,1,0,0]),maxLength:16384))
 }
 func testIndependentClockEpochAndBufferedFrameAge(){
  let ref=ClockReference(sent:10,received:10.02,remote:800_000)
  XCTAssertEqual(ref.age(sampleRemote:800_000.5,now:10.52),0.01,accuracy:1e-8)
  XCTAssertEqual(ref.age(sampleRemote:800_000.5,now:14.52),4.01,accuracy:1e-8)
 }
 func testSequenceAndInviteValidation()throws{
  var g=SequenceGuard();let session=UUID().uuidString
  XCTAssertTrue(try g.accept(session:session,sequence:100));XCTAssertFalse(try g.accept(session:session,sequence:101));XCTAssertThrowsError(try g.accept(session:session,sequence:101));XCTAssertTrue(try g.accept(session:UUID().uuidString,sequence:1))
  var p=PeerInvite();p.hostID=UUID().uuidString;p.name="Mini";p.hostname="mini.local";p.pin=String(repeating:"a",count:64);p.token=Data(repeating:1,count:32).base64EncodedString();try p.validate()
  p.hostname="../../bad/path";XCTAssertThrowsError(try p.validate())
 }
 func testWidgetHostSelectionDoesNotFollowCacheOrder(){
  let studio=UUID().uuidString,mini=UUID().uuidString
  XCTAssertEqual(WidgetFiles.resolvedHostID(configured:studio,local:mini),studio)
  XCTAssertEqual(WidgetFiles.resolvedHostID(configured:nil,local:studio),studio)
  XCTAssertNil(WidgetFiles.resolvedHostID(configured:"../mini",local:studio))
  XCTAssertNil(WidgetFiles.resolvedHostID(configured:nil,local:nil))
 }

 func testWidgetMetricSelectionOverridesLegacyDefault(){
  for (choice,expected) in [("Přehled",WidgetMetricID.overview),("CPU jádra",.cpu),("GPU",.gpu),("Teplota",.temperature)] {
   XCTAssertEqual(WidgetMetricID.resolve(choice:choice,legacy:"overview"),expected)
  }
  XCTAssertEqual(WidgetMetricID.resolve(choice:nil,legacy:"gpu"),.gpu)
  XCTAssertEqual(WidgetMetricID.resolve(choice:"unknown",legacy:"cpu"),.cpu)
  XCTAssertEqual(WidgetMetricID.resolve(choice:nil,legacy:"invalid"),.overview)
 }

}

import XCTest
@testable import ThermoCore

final class TraceDemandTests:XCTestCase {
 func testNothingWatchingMeansNoTrace(){
  var d=TraceDemand()
  XCTAssertFalse(d.wanted(now:100));XCTAssertFalse(d.wanted(now:1000))
 }
 func testEachConsumerAloneStartsTheTrace(){
  for set in [{(d:inout TraceDemand) in d.visible=true},{$0.remote=true},{$0.always=true}]{
   var d=TraceDemand();set(&d);XCTAssertTrue(d.wanted(now:5))
  }
 }
 func testTraceLingersAfterTheLastConsumerLeftThenStops(){
  var d=TraceDemand();d.visible=true
  XCTAssertTrue(d.wanted(now:10))
  d.visible=false
  XCTAssertTrue(d.wanted(now:10.25))
  XCTAssertTrue(d.wanted(now:10+TraceDemand.lingerSeconds-0.01))
  XCTAssertFalse(d.wanted(now:10+TraceDemand.lingerSeconds))
  // Once stopped it stays stopped, however the clock moves.
  XCTAssertFalse(d.wanted(now:10.5));XCTAssertNil(d.lastNeeded)
 }
 func testReopeningInsideTheLingerKeepsTheTraceAndRestartsTheLinger(){
  var d=TraceDemand();d.visible=true;_=d.wanted(now:0);d.visible=false
  XCTAssertTrue(d.wanted(now:14));d.visible=true;XCTAssertTrue(d.wanted(now:14.5));d.visible=false
  XCTAssertTrue(d.wanted(now:29));XCTAssertFalse(d.wanted(now:29.6))
 }
 func testRemoteViewerKeepsTheTraceWhileTheLocalWindowIsClosed(){
  var d=TraceDemand();d.visible=true;d.remote=true;_=d.wanted(now:0);d.visible=false
  XCTAssertTrue(d.wanted(now:500));d.remote=false
  XCTAssertTrue(d.wanted(now:505));XCTAssertFalse(d.wanted(now:500+TraceDemand.lingerSeconds+1))
 }
 func testSleepLongerThanTheLingerEndsIt(){
  // The clock keeps counting during sleep, so the first sample after wake already sees the linger over.
  var d=TraceDemand();d.remote=true;_=d.wanted(now:0);d.remote=false
  XCTAssertFalse(d.wanted(now:3600))
 }
 func testClockThatWentBackwardsDoesNotKeepTheTraceForever(){
  var d=TraceDemand();d.visible=true;_=d.wanted(now:1000);d.visible=false
  XCTAssertFalse(d.wanted(now:5))
 }
}

final class ProcessCounterWindowTests:XCTestCase {
 private let s:UInt64=1_000_000_000
 private func e(_ pid:Int32,_ cpuSeconds:Double,birth:UInt64=77,name:String?=nil)->ProcessCounterWindow.Entry{
  ProcessCounterWindow.Entry(pid:pid,birth:birth,cpuNS:UInt64(cpuSeconds*1e9),name:name ?? "p\(pid)")
 }
 func testNeedsTwoScans(){
  var w=ProcessCounterWindow();XCTAssertNil(w.top(limit:5,cores:8))
  w.add(at:10*s,entries:[e(1,5)]);XCTAssertNil(w.top(limit:5,cores:8))
  w.add(at:15*s,entries:[e(1,7)])
  let r=w.top(limit:5,cores:8);XCTAssertEqual(r?.spanNS,5*s);XCTAssertEqual(r?.endNS,15*s)
  XCTAssertEqual(r?.rows,[.init(pid:1,birth:77,name:"p1",cpuNS:2*s)])
 }
 func testFullWindowIsExactlyThirtySecondsAndRanksByCPUTime(){
  var w=ProcessCounterWindow()
  // Process 1 uses one core, process 2 half a core, process 3 nothing.
  for i in 0...8{let t=Double(i)*5;w.add(at:UInt64(100+i*5)*s,entries:[e(1,1000+t),e(2,50+t/2),e(3,9)])}
  let r=w.top(limit:5,cores:8)!
  XCTAssertEqual(r.spanNS,30*s);XCTAssertEqual(r.endNS,140*s)
  XCTAssertEqual(r.rows.map(\.pid),[1,2]);XCTAssertEqual(r.rows[0].cpuNS,30*s);XCTAssertEqual(r.rows[1].cpuNS,15*s)
 }
 func testScansSlightlyOverThirtySecondsAreScaledToThirty(){
  var w=ProcessCounterWindow()
  // 5.25 s spacing: the newest scan a full window old is 31.5 s back.
  for i in 0...6{w.add(at:UInt64(Double(i)*5.25*1e9)+s,entries:[e(1,Double(i)*5.25)])}
  let r=w.top(limit:5,cores:8)!
  XCTAssertEqual(r.spanNS,30*s);XCTAssertEqual(Double(r.rows[0].cpuNS)/1e9,30,accuracy:0.001)
 }
 func testScansTooCloseTogetherAreIgnored(){
  var w=ProcessCounterWindow()
  w.add(at:10*s,entries:[e(1,0)]);XCTAssertFalse(w.due(at:11*s));XCTAssertTrue(w.due(at:10*s+ProcessCounterWindow.spacingNS))
  for i in 1...4{w.add(at:UInt64(10+i)*s,entries:[e(1,Double(i))])}
  XCTAssertNil(w.top(limit:5,cores:8))
  w.add(at:15*s,entries:[e(1,5)]);XCTAssertEqual(w.top(limit:5,cores:8)?.rows.first?.cpuNS,5*s)
 }
 func testReusedPIDIsADifferentProcess(){
  var w=ProcessCounterWindow()
  w.add(at:10*s,entries:[e(9,500,birth:1)]);w.add(at:15*s,entries:[e(9,2,birth:2)]);w.add(at:20*s,entries:[e(9,3,birth:2)])
  XCTAssertEqual(w.top(limit:5,cores:8)?.rows,[.init(pid:9,birth:2,name:"p9",cpuNS:1*s)])
 }
 func testProcessThatExitedInsideTheWindowKeepsWhatWasSeen(){
  var w=ProcessCounterWindow()
  w.add(at:10*s,entries:[e(1,0),e(2,0)]);w.add(at:15*s,entries:[e(1,1),e(2,4)]);w.add(at:20*s,entries:[e(1,2)])
  let r=w.top(limit:5,cores:8)!
  XCTAssertEqual(r.rows.map(\.pid),[2,1]);XCTAssertEqual(r.rows[0].cpuNS,4*s);XCTAssertEqual(r.spanNS,10*s)
 }
 func testPauseOrBackwardsClockStartsANewWindow(){
  var w=ProcessCounterWindow()
  w.add(at:10*s,entries:[e(1,0)]);w.add(at:15*s,entries:[e(1,5)])
  w.add(at:100*s,entries:[e(1,6)]);XCTAssertNil(w.top(limit:5,cores:8))   // 85 s pause (the trace ran meanwhile)
  w.add(at:105*s,entries:[e(1,7)]);XCTAssertEqual(w.top(limit:5,cores:8)?.spanNS,5*s)
  w.add(at:50*s,entries:[e(1,8)]);XCTAssertNil(w.top(limit:5,cores:8))
 }
 func testCounterThatWentBackwardsAndInvalidIdentitiesAreLeftOut(){
  var w=ProcessCounterWindow()
  w.add(at:10*s,entries:[e(1,9),e(0,0),e(4,0,birth:0)]);w.add(at:15*s,entries:[e(1,3),e(0,5),e(4,5,birth:0)])
  XCTAssertEqual(w.top(limit:5,cores:8)?.rows,[])
 }
 func testResultPassesTheWidgetValidation()throws{
  var w=ProcessCounterWindow()
  // More CPU than the cores can give (a counter glitch) must still validate.
  for i in 0...6{w.add(at:UInt64(10+i*5)*s,entries:(1...9).map{e(Int32($0),Double(i)*5*Double(10-$0))})}
  let r=w.top(limit:5,cores:2)!
  var p=ProcessWindow();p.spanNS=r.spanNS;p.coveredNS=r.spanNS;p.source="counters"
  p.rows=r.rows.map{WidgetProcess(owner:OwnerInfo(identity:OwnerIdentity(pid:Int($0.pid),birth:$0.birth,kind:"application"),name:$0.name),cpuNS:$0.cpuNS,color:1)}
  try p.validate(cores:2);XCTAssertTrue(p.fromCounters);XCTAssertFalse(p.knownMinimum)
  XCTAssertLessThanOrEqual(p.rows.reduce(0){$0+$1.cpuNS},2*30*s)
 }
 func testSourceFieldIsOptionalOnTheWireAndBounded()throws{
  let old=try JSONDecoder().decode(ProcessWindow.self,from:Data(#"{"windowSeconds":30,"spanNS":0,"coveredNS":0,"unattributedNS":0,"ageSeconds":0,"rows":[]}"#.utf8))
  XCTAssertNil(old.source);XCTAssertFalse(old.fromCounters);try old.validate(cores:8)
  var w=ProcessWindow();w.source="counters";try w.validate(cores:8)
  let back=try JSONDecoder().decode(ProcessWindow.self,from:JSONEncoder().encode(w));XCTAssertEqual(back.source,"counters")
  w.source=String(repeating:"x",count:17);XCTAssertThrowsError(try w.validate(cores:8))
 }
}

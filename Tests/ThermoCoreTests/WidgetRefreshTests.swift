import XCTest
@testable import ThermoCore

final class WidgetRefreshTests:XCTestCase {
 func testNothingIsAskedUntilASnapshotWasWritten(){
  var r=WidgetRefresh()
  XCTAssertFalse(r.due(now:0));XCTAssertFalse(r.due(now:10_000))
  r.wrote();XCTAssertTrue(r.due(now:10_001));XCTAssertFalse(r.due(now:20_000))
 }
 func testEveryLocalSnapshotReachesTheWidgetsAtTheDefaultCadence(){
  // WidgetCache writes the local snapshot on the first sample 25 s after the previous one.
  var r=WidgetRefresh(),asked=0
  for step in 0..<40{r.wrote();if r.due(now:Double(step)*25.25){asked+=1}}
  XCTAssertEqual(asked,40)
 }
 func testSnapshotsOfSeveralHostsShareOneRequestPerInterval(){
  var r=WidgetRefresh(),asked:[Double]=[]
  // Local at 0, 25, 50 …; two remote hosts a few seconds later every 30 s.
  var events:[Double]=[];for i in 0..<12{events.append(Double(i)*25)};for i in 0..<10{events.append(3+Double(i)*30);events.append(13+Double(i)*30)}
  for at in events.sorted(){r.wrote();if r.due(now:at){asked.append(at)}}
  XCTAssertEqual(asked.first,0)
  for (a,b) in zip(asked,asked.dropFirst()){XCTAssertGreaterThanOrEqual(b-a,WidgetRefresh.defaultSeconds-WidgetRefresh.slackSeconds)}
  // No change waits longer than one interval plus the gap to the next snapshot.
  for (a,b) in zip(asked,asked.dropFirst()){XCTAssertLessThanOrEqual(b-a,WidgetRefresh.defaultSeconds+12)}
 }
 func testASleepingDisplayDefersTheRequestAndTheFirstSnapshotAfterWakeSendsIt(){
  var r=WidgetRefresh();r.wrote();XCTAssertTrue(r.due(now:0))
  r.wrote();XCTAssertFalse(r.due(now:25,displayOn:false));XCTAssertTrue(r.pending)
  r.wrote();XCTAssertFalse(r.due(now:3600,displayOn:false))
  XCTAssertTrue(r.due(now:3601));XCTAssertFalse(r.pending);XCTAssertEqual(r.last,3601)
 }
 func testOneSampleTickOfSlackSoASnapshotJustUnderTheIntervalStillGoesOut(){
  var r=WidgetRefresh();r.wrote();XCTAssertTrue(r.due(now:0))
  r.wrote();XCTAssertFalse(r.due(now:23.9));XCTAssertTrue(r.pending);XCTAssertTrue(r.due(now:24.0))
  // A remote host's snapshot sent the request; the local one 24.3 s later is not held for another round.
  r.wrote();XCTAssertTrue(r.due(now:48.3))
 }
 func testTheIntervalIsAMinimumGapRoundedUpToTheNextSnapshot(){
  for (interval,gap) in [(30.0,50.5),(60.0,75.75),(10.0,25.25)]{
   var r=WidgetRefresh(interval:interval),asked:[Double]=[]
   for step in 0..<20{let at=Double(step)*25.25;r.wrote();if r.due(now:at){asked.append(at)}}
   for (a,b) in zip(asked,asked.dropFirst()){XCTAssertEqual(b-a,gap,accuracy:1e-9)}
   XCTAssertGreaterThan(asked.count,3)
  }
 }
 func testWakingTheDisplaySendsWhatWasHeldBackWithoutANewSnapshot(){
  var r=WidgetRefresh();r.wrote();XCTAssertTrue(r.due(now:0))
  r.wrote();XCTAssertFalse(r.due(now:2700,displayOn:false))
  XCTAssertTrue(r.due(now:2710,displayOn:true));XCTAssertFalse(r.due(now:2711))
  // The snapshot right after the wake request waits its turn.
  r.wrote();XCTAssertFalse(r.due(now:2720));XCTAssertTrue(r.due(now:2735))
 }
 func testZeroIntervalLeavesTheWidgetsToTheSystem(){
  var r=WidgetRefresh(interval:0);r.wrote()
  XCTAssertFalse(r.due(now:0));XCTAssertFalse(r.due(now:1e6))
  // Switched back on, the pending change goes out at once.
  r.interval=60;XCTAssertTrue(r.due(now:1e6+1))
 }
 func testAClockThatWentBackwardsDoesNotBlockRequests(){
  var r=WidgetRefresh();r.wrote();XCTAssertTrue(r.due(now:5000))
  r.wrote();XCTAssertTrue(r.due(now:10))
 }
 func testSettingIsClampedAndGarbageMeansTheDefault(){
  XCTAssertEqual(WidgetRefresh.interval(setting:nil),WidgetRefresh.defaultSeconds)
  XCTAssertEqual(WidgetRefresh.interval(setting:"soon"),WidgetRefresh.defaultSeconds)
  XCTAssertEqual(WidgetRefresh.interval(setting:NSNumber(value:Double.nan)),WidgetRefresh.defaultSeconds)
  XCTAssertEqual(WidgetRefresh.interval(setting:NSNumber(value:0)),0)
  XCTAssertEqual(WidgetRefresh.interval(setting:NSNumber(value:-5)),0)
  XCTAssertEqual(WidgetRefresh.interval(setting:NSNumber(value:1)),WidgetRefresh.minimumSeconds)
  XCTAssertEqual(WidgetRefresh.interval(setting:NSNumber(value:60)),60)
  XCTAssertEqual(WidgetRefresh.interval(setting:NSNumber(value:1e9)),WidgetRefresh.maximumSeconds)
 }
}

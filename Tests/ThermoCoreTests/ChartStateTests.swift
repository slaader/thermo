import XCTest
@testable import ThermoCore

final class ChartStateTests: XCTestCase {
 private func reading(_ t:Int,cpu:Double)->Reading{var r=Reading(t:Double(t),n:4);r.cpu=cpu;r.gpu=cpu/2;r.memUsed=UInt64(t);r.gpuMemAlloc=10;r.gpuMem=5;return r}

 func testTrendRoundTripsThroughJSONAndContinuesTheOpenBin()throws{
  var ring=TrendRing()
  for t in 10_000..<10_125{ring.add(reading(t,cpu:Double(t%7)*10))}
  let data=try JSONEncoder().encode(ring.saved)
  var restored=TrendRing()
  XCTAssertTrue(restored.restore(try JSONDecoder().decode(SavedTrend.self,from:data),now:10_126))
  XCTAssertEqual(restored.points,ring.points)
  // The open bin goes on accumulating with the right weights, exactly as if the app had never stopped.
  for t in 10_127..<10_130{ring.add(reading(t,cpu:50));restored.add(reading(t,cpu:50))}
  XCTAssertEqual(restored.points,ring.points)
  XCTAssertEqual(restored.points.last?.seconds,8)
  try restored.points.forEach{try $0.validate()}
 }

 func testTrendDoesNotCountTheLastSavedSecondTwice(){
  var ring=TrendRing();for t in 20_000..<20_005{ring.add(reading(t,cpu:10))}
  var restored=TrendRing();XCTAssertTrue(restored.restore(ring.saved,now:20_004.5))
  restored.add(reading(20_004,cpu:90))   // the same second again, from the new process
  XCTAssertEqual(restored.points.last?.seconds,5);XCTAssertEqual(restored.points.last?.cpu,10)
 }

 func testTrendRestoreKeepsOnlyTheLastTenMinutesAndRejectsBadState(){
  var ring=TrendRing();for t in 30_000..<30_600{ring.add(reading(t,cpu:20))}
  var restored=TrendRing()
  XCTAssertTrue(restored.restore(ring.saved,now:30_900))
  XCTAssertEqual(restored.points.first?.t,30_310);XCTAssertEqual(restored.points.count,29)
  XCTAssertFalse(TrendRing().restoreCopy(ring.saved,now:31_300))          // all older than ten minutes
  XCTAssertFalse(TrendRing().restoreCopy(ring.saved,now:29_000))          // the clock went back
  var bad=ring.saved;bad.bins[0].cpu=SavedStat(sum:5000,weight:10,max:500)
  XCTAssertFalse(TrendRing().restoreCopy(bad,now:30_600))
  bad=ring.saved;bad.bins[0].seconds=11
  XCTAssertFalse(TrendRing().restoreCopy(bad,now:30_600))
  bad=ring.saved;bad.bins[0].memory=SavedStat(sum:.nan,weight:1,max:nil)
  XCTAssertFalse(TrendRing().restoreCopy(bad,now:30_600))
 }

 func testFocusRestoresOnlyTheSameProcessWindow()throws{
  let owner=OwnerIdentity(pid:86820,birth:1_700_000_000_000_000,kind:"application")
  var trend=ProcessFocusTrend()
  for t in 0..<120{trend.add(owner:owner,unix:40_000+Double(t),cores:1.0,gpu:35,memory:155_000_000_000)}
  let saved=try XCTUnwrap(trend.saved)
  let decoded=try JSONDecoder().decode(SavedFocus.self,from:try JSONEncoder().encode(saved))
  var restored=ProcessFocusTrend()
  XCTAssertTrue(restored.restore(decoded,now:40_121))
  XCTAssertEqual(restored.owner,owner);XCTAssertEqual(restored.points,trend.points)
  XCTAssertFalse(ProcessFocusTrend().restoreCopy(decoded,now:40_121+700))
  var other=decoded;other.owner.birth=0
  XCTAssertThrowsError(try other.validate())
  XCTAssertNil(ProcessFocusTrend().saved)
 }
 /// Since 0.15.1 a Stat's mean is clamped to its smallest and largest value. A restored Stat must carry
 /// those bounds (or derive them), otherwise its mean is -infinity and converting it to bytes traps.
 func testRestoredStatsKeepAFiniteMeanWithAndWithoutSavedBounds()throws{
  var ring=TrendRing();for t in 40_000..<40_015{ring.add(reading(t,cpu:100))}
  var restored=TrendRing();XCTAssertTrue(restored.restore(ring.saved,now:40_015))
  XCTAssertEqual(restored.points,ring.points)
  for p in restored.points{XCTAssertEqual(p.cpu,100);try p.validate()}
  // A file written before the bounds existed: no low/high keys.
  var old=ring.saved;old.bins=old.bins.map{b in var b=b;for k in [\SavedTrendBin.cpu,\.gpu,\.memory,\.held,\.active]{b[keyPath:k].low=nil;b[keyPath:k].high=nil};return b}
  let json=try JSONEncoder().encode(old);XCTAssertFalse(String(decoding:json,as:UTF8.self).contains("\"low\""))
  var fromOld=TrendRing();XCTAssertTrue(fromOld.restore(try JSONDecoder().decode(SavedTrend.self,from:json),now:40_015))
  for p in fromOld.points{XCTAssertEqual(p.cpu,100);XCTAssertNotNil(p.memoryUsed);try p.validate()}
  // Bounds that contradict each other are rejected.
  var bad=ring.saved;bad.bins[0].cpu.low=60;bad.bins[0].cpu.high=50
  var r=TrendRing();XCTAssertFalse(r.restore(bad,now:40_015))
 }
}

private extension TrendRing{func restoreCopy(_ s:SavedTrend,now:Double)->Bool{var r=self;return r.restore(s,now:now)}}
private extension ProcessFocusTrend{func restoreCopy(_ s:SavedFocus,now:Double)->Bool{var r=self;return r.restore(s,now:now)}}


import XCTest
@testable import ThermoCore

final class SampleRateTests:XCTestCase {
 /// Runs a 250 ms tick grid with a given phase and jitter and returns the Unix times that were sampled.
 private func run(hz:Int,phase:Double,seconds:Int=120,jitter:Double=0.003)->[Double]{
  var taken:[Double]=[],last:Double?
  var rng=SystemRandomNumberGenerator()
  for i in 0..<(seconds*4){
   let t=1_000_000+phase+Double(i)*0.25+Double.random(in:-jitter...jitter,using:&rng)
   if SampleRate.takes(tickAt:t,hz:hz,sinceLast:last.map{UInt64(max(0,(t-$0))*1e9)}){taken.append(t);last=t}
  }
  return taken
 }
 func testEveryRateFillsEverySecondWithTheRightCount(){
  for hz in [4,2,1]{
   for phase in stride(from:0.0,to:0.25,by:0.01){
    let taken=run(hz:hz,phase:phase)
    var perSecond:[Int:Int]=[:]
    for t in taken{perSecond[Int(t.rounded(.down)),default:0]+=1}
    let inner=perSecond.filter{$0.key>1_000_001 && $0.key<1_000_118}
    XCTAssertEqual(inner.count,116,"hz \(hz) phase \(phase): a second without a sample")
    XCTAssertTrue(inner.values.allSatisfy{abs($0-hz)<=1},"hz \(hz) phase \(phase): \(inner.values.sorted())")
    // Intervals stay near the nominal interval.
    let gaps=zip(taken.dropFirst(),taken).map{$0-$1}
    XCTAssertTrue(gaps.allSatisfy{$0>=1/Double(hz)-0.13 && $0<=1/Double(hz)+0.26},"hz \(hz) phase \(phase)")
   }
  }
 }
 func testJitterAtPhaseBoundariesPreservesCadence(){
  // The former phase gate repeatedly skipped ticks at .125 (1 Hz: ~0.86 Hz; 2 Hz: ~1.6 Hz).
  // Cover every millisecond of timer phase with a deterministic jitter pattern, including .125.
  for hz in [1,2]{for phaseMS in 0..<250{
   var last:Double?,counts:[Int:Int]=[:]
   for i in 0..<480{
    let jitter=[-0.003,0.003,0.002,-0.002,0.001,-0.001,0.003,-0.003][i%8]
    let t=1_000_000+Double(phaseMS)/1000+Double(i)*0.25+jitter
    if SampleRate.takes(tickAt:t,hz:hz,sinceLast:last.map{UInt64((t-$0)*1e9)}){
     last=t;counts[Int(t.rounded(.down)),default:0]+=1
    }
   }
   for second in 1_000_001..<1_000_119{XCTAssertEqual(counts[second],hz,"hz \(hz), phase \(phaseMS), second \(second)")}
  }}
 }
 func testInvalidRateFallsBackToFour(){
  XCTAssertEqual(SampleRate.valid(3),4);XCTAssertEqual(SampleRate.valid(1),1)
  XCTAssertEqual(SampleRate.intervalNS(2),500_000_000)
 }
 func testSecondReadingIsTimeWeightedAcrossRates(){
  // 4 Hz: identical to the old count-weighted mean.
  var a=SecondAggregator()
  for (i,v) in [10.0,100,10,40].enumerated(){_=a.add(Sample(unix:100+Double(i)*0.25,weight:0.25,cpu:v))}
  let four=a.add(Sample(unix:101.1,weight:0.25,cpu:0))!
  XCTAssertEqual(four.cpu!,40,accuracy:1e-9);XCTAssertEqual(four.covered!,1,accuracy:1e-9);XCTAssertEqual(four.n,4)
  // 1 Hz: one sample stands for the whole second.
  var b=SecondAggregator()
  _=b.add(Sample(unix:200.5,weight:1,cpu:30,gpu:12))
  let one=b.add(Sample(unix:201.5,weight:1,cpu:50))!
  XCTAssertEqual(one.cpu,30);XCTAssertEqual(one.cpuMax,30);XCTAssertEqual(one.gpu,12);XCTAssertEqual(one.n,1);XCTAssertEqual(one.covered!,1,accuracy:1e-9)
  XCTAssertNoThrow(try one.validate())
  // Rate switch inside a second: a 1 s sample outweighs a 250 ms one.
  var c=SecondAggregator()
  _=c.add(Sample(unix:300.1,weight:0.25,cpu:0));_=c.add(Sample(unix:300.6,weight:1,cpu:100))
  let mixed=c.add(Sample(unix:301.6,weight:1,cpu:0))!
  XCTAssertEqual(mixed.cpu!,80,accuracy:1e-9)
 }
 func testMinuteRowWeightsByCoveredTime(){
  var m=MinuteAggregator()
  var a=Reading(t:120,n:4);a.covered=1;a.cpu=10
  var b=Reading(t:121,n:1);b.covered=1;b.cpu=40      // 1 Hz second: same weight as a 4 Hz one
  var c=Reading(t:122,n:2);c.cpu=70                  // older peer: n quarter-seconds
  _=m.add(a);_=m.add(b);_=m.add(c)
  let row=m.add(Reading(t:180,n:4))!
  XCTAssertEqual(row.cpu!,(10+40+70*0.5)/2.5,accuracy:1e-9)
 }
 func testCoveredIsValidatedAndOptionalOnTheWire()throws{
  var r=Reading(t:10,n:1);r.covered=3
  XCTAssertThrowsError(try r.validate())
  let old=#"{"seq":1,"t":10,"n":4,"cpu":5}"#
  let decoded=try JSONDecoder().decode(Reading.self,from:Data(old.utf8))
  XCTAssertNil(decoded.covered);XCTAssertEqual(decoded.minuteWeight,1)
 }
 func testCounterWindowAcceptsOneSecondSlices(){
  var w=CounterWindow()
  w.add(start:1_000_000_000,end:2_004_000_000,loads:[50])
  w.add(start:2_004_000_000,end:3_001_000_000,loads:[10])
  let q=w.query(end:3_001_000_000,seconds:5)
  XCTAssertEqual(q.loads[0]!,(50*1.004+10*0.997)/2.001,accuracy:1e-6)
 }
 func testSharedSnapshotRateAndProcessMemoryAreValidated()throws{
  var s=SharedSnapshot();s.host.id=UUID().uuidString;s.session=UUID().uuidString;s.host.cores=1;s.host.groups=[CoreGroupInfo(name:"CPU",ids:[0])]
  s.sampleUnix=1;s.cores=[CoreReading(id:0,live:nil,rolling:nil,sampleCoverage:0,shares:[])]
  s.sampleHz=2;XCTAssertNoThrow(try s.validate())
  s.sampleHz=3;XCTAssertThrowsError(try s.validate())
  s.sampleHz=nil;s.owners=[OwnerInfo(identity:OwnerIdentity(pid:5,birth:9,kind:"application"),name:"x")]
  s.processes=[ProcessReading(owner:0,live:0,rolling:0,memoryBytes:2<<50)];XCTAssertThrowsError(try s.validate())
  s.processes=[ProcessReading(owner:0,live:0,rolling:0,memoryBytes:1<<30)];XCTAssertNoThrow(try s.validate())
  // Older sources: no sampleHz, no memoryBytes.
  let data=try JSONEncoder().encode(s)
  var object=try JSONSerialization.jsonObject(with:data) as! [String:Any]
  object.removeValue(forKey:"sampleHz")
  let decoded=try JSONDecoder().decode(SharedSnapshot.self,from:JSONSerialization.data(withJSONObject:object))
  XCTAssertNil(decoded.sampleHz)
 }
}

final class DiskLayoutTests:XCTestCase {
 func testColumnsAndRows(){
  let h:CGFloat=164-44-6
  XCTAssertEqual(DiskLayout(count:1,height:h).columns,1)
  let two=DiskLayout(count:2,height:h);XCTAssertEqual(two.columns,1);XCTAssertEqual(two.rows,2);XCTAssertEqual(two.hidden,0)
  let three=DiskLayout(count:3,height:h);XCTAssertEqual(three.columns,2);XCTAssertEqual(three.rows,2);XCTAssertEqual(three.shown,3);XCTAssertFalse(three.tight)
  let four=DiskLayout(count:4,height:h);XCTAssertEqual(four.rows,2);XCTAssertEqual(four.hidden,0)
  let six=DiskLayout(count:6,height:h);XCTAssertEqual(six.rows,3);XCTAssertEqual(six.hidden,0);XCTAssertTrue(six.tight);XCTAssertGreaterThanOrEqual(six.rowHeight,DiskLayout.compactRow)
  let nine=DiskLayout(count:9,height:h);XCTAssertEqual(nine.shown,6);XCTAssertEqual(nine.hidden,3)
  XCTAssertEqual(DiskLayout(count:0,height:h).shown,0)
  // Since 0.10 the disks card is 276 pt tall: four disks still get full rows in one column.
  let tall:CGFloat=276-44-6
  let four1=DiskLayout(count:4,height:tall);XCTAssertEqual(four1.columns,1);XCTAssertEqual(four1.rows,4);XCTAssertEqual(four1.hidden,0)
  let five=DiskLayout(count:5,height:tall);XCTAssertEqual(five.columns,2);XCTAssertEqual(five.rows,3);XCTAssertEqual(five.hidden,0)
 }
}

final class ProcessFocusTrendTests:XCTestCase {
 func testRateSwitchWeightsFocusByTime(){
  let owner=OwnerIdentity(pid:10,birth:1,kind:"application")
  var trend=ProcessFocusTrend()
  for i in 0..<4{trend.add(owner:owner,unix:1000+Double(i)/4,cores:0,gpu:0,memory:100,weight:0.25)}
  trend.add(owner:owner,unix:1001,cores:2,gpu:40,memory:300,weight:1)
  XCTAssertEqual(trend.points[0].cpu,1);XCTAssertEqual(trend.points[0].gpu,20);XCTAssertEqual(trend.points[0].memory,200)
  trend.add(owner:owner,unix:1002,cores:99,gpu:99,memory:999,weight:0)
  XCTAssertEqual(trend.points[0].cpu,1)
 }
 func testBinsResetAndSeed(){
  let a=OwnerIdentity(pid:10,birth:1,kind:"application"),b=OwnerIdentity(pid:11,birth:1,kind:"application")
  var trend=ProcessFocusTrend()
  trend.add(owner:a,unix:1000,cores:1,gpu:5,memory:100)
  trend.add(owner:a,unix:1005,cores:3,gpu:nil,memory:300)
  trend.add(owner:a,unix:1012,cores:2,gpu:1,memory:nil)
  XCTAssertEqual(trend.points.count,2)
  XCTAssertEqual(trend.points[0].cpu,2);XCTAssertEqual(trend.points[0].cpuPeak,3);XCTAssertEqual(trend.points[0].gpu,5);XCTAssertEqual(trend.points[0].memory,200)
  trend.add(owner:b,unix:1013,cores:1,gpu:nil,memory:nil)
  XCTAssertEqual(trend.points.count,1);XCTAssertEqual(trend.owner,b)
  for i in 0..<700{trend.add(owner:b,unix:2000+Double(i),cores:1,gpu:nil,memory:nil)}
  XCTAssertLessThanOrEqual(trend.points.count,60)
  trend.seed(owner:a,end:5009,perSecond:[1,nil,3])
  XCTAssertEqual(trend.points.count,1);XCTAssertEqual(trend.points[0].cpu,2)
  trend.add(owner:a,unix:100,cores:9,gpu:nil,memory:nil)   // clock stepped back
  XCTAssertEqual(trend.points.map(\.cpu),[9])
 }
}

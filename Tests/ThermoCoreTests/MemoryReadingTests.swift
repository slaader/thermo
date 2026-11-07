import XCTest
@testable import ThermoCore

final class MemoryReadingTests:XCTestCase {
 func widget()->WidgetSample {
  var s=WidgetSample();s.host.id=UUID().uuidString;s.host.cores=1
  s.host.groups=[CoreGroupInfo(name:"CPU",ids:[0])];s.coreLoads=[0]
  return s
 }
 func shared()->SharedSnapshot {
  var s=SharedSnapshot();s.host=widget().host;s.session=UUID().uuidString
  s.sampleUnix=Date().timeIntervalSince1970
  s.cores=[CoreReading(id:0,live:0,rolling:0,sampleCoverage:1,shares:[])]
  return s
 }
 func testExactBytesSurviveSharedAndWidgetCache()throws {
  let memory=MemoryReading(usedBytes:27_000_000_000,totalBytes:64_000_000_000)
  XCTAssertEqual(memory.percent,42.1875,accuracy:1e-10)
  var s=shared();s.memory=memory
  let decoded=try JSONDecoder().decode(SharedSnapshot.self,from:JSONEncoder().encode(s));try decoded.validate()
  var w=widget();w.memory=decoded.memory
  let cached=try JSONDecoder().decode(WidgetSample.self,from:JSONEncoder().encode(w));try cached.validate()
  XCTAssertEqual(cached.memory?.usedBytes,memory.usedBytes)
  XCTAssertEqual(cached.memory?.totalBytes,memory.totalBytes)
 }
 func testBuild90SnapshotsWithoutMemoryRemainReadable()throws {
  var s=shared();s.minor=2
  let oldShared=try JSONEncoder().encode(s)
  XCTAssertFalse(String(decoding:oldShared,as:UTF8.self).contains("memory"))
  let decoded=try JSONDecoder().decode(SharedSnapshot.self,from:oldShared);try decoded.validate();XCTAssertNil(decoded.memory)
  let oldWidget=try JSONDecoder().decode(WidgetSample.self,from:JSONEncoder().encode(widget()))
  try oldWidget.validate();XCTAssertNil(oldWidget.memory)
 }
 func testInvalidMemoryRejectedAtBothBoundaries()throws {
  for memory in [MemoryReading(usedBytes:0,totalBytes:0),MemoryReading(usedBytes:65,totalBytes:64),MemoryReading(usedBytes:0,totalBytes:UInt64.max)] {
   var s=shared();s.memory=memory
   var w=widget();w.memory=memory
   XCTAssertThrowsError(try JSONDecoder().decode(SharedSnapshot.self,from:JSONEncoder().encode(s)).validate())
   XCTAssertThrowsError(try JSONDecoder().decode(WidgetSample.self,from:JSONEncoder().encode(w)).validate())
  }
  try MemoryReading(usedBytes:0,totalBytes:64).validate()
  try MemoryReading(usedBytes:64,totalBytes:64).validate()
 }
}

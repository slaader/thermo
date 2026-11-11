import XCTest
@testable import ThermoCore

/// 0.15.2: a focused process that exited left the dashboard on empty focus cards ("PID n · PID n").
final class FocusExitTests:XCTestCase {
 let process=OwnerIdentity(pid:80980,birth:1_762_880_000_000_000,kind:"application")
 let wall=Date(timeIntervalSince1970:1_762_967_000)

 func testConfirmedExitEndsFocusAfterTheGraceOnly(){
  var exit=FocusExit()
  XCTAssertNil(exit.observe(owner:process,gone:false,at:99))
  XCTAssertNil(exit.observe(owner:process,gone:true,at:100,now:wall),"one snapshot is not enough")
  XCTAssertNil(exit.observe(owner:process,gone:true,at:100.25))
  XCTAssertNil(exit.observe(owner:process,gone:true,at:101.9),"still inside the grace")
  XCTAssertEqual(exit.observe(owner:process,gone:true,at:102,now:wall.addingTimeInterval(2)),wall,"reports when it was first seen gone")
  // Once ended, the tracker starts over (a later focus on the same identity needs a new confirmation).
  XCTAssertNil(exit.observe(owner:process,gone:true,at:103))
 }

 func testSingleLateSnapshotIsNotEnoughButTwoSpanningTheGraceAre(){
  var exit=FocusExit()
  XCTAssertNil(exit.observe(owner:process,gone:true,at:0))
  XCTAssertNotNil(exit.observe(owner:process,gone:true,at:30),"1 Hz or slower sources still end the focus")
  XCTAssertNil(exit.observe(owner:process,gone:true,at:60))
 }

 func testTransientMissDoesNotDropTheFocus(){
  var exit=FocusExit()
  XCTAssertNil(exit.observe(owner:process,gone:true,at:0))
  XCTAssertNil(exit.observe(owner:process,gone:true,at:1.5))
  XCTAssertNil(exit.observe(owner:process,gone:false,at:1.75),"seen again: running")
  XCTAssertNil(exit.observe(owner:process,gone:true,at:2.5))
  XCTAssertNil(exit.observe(owner:process,gone:true,at:4.0),"the grace restarts after the process was seen")
  XCTAssertNotNil(exit.observe(owner:process,gone:true,at:4.5))
 }

 func testUnreadableStatesNeverEndTheFocus(){
  // Denied (another user), unverified identity and an older host all report gone=false.
  var exit=FocusExit()
  for i in 0..<240{XCTAssertNil(exit.observe(owner:process,gone:false,at:Double(i)*0.25))}
 }

 func testRecycledPIDIsAnotherProcess(){
  let reused=OwnerIdentity(pid:process.pid,birth:process.birth+5_000_000,kind:"application")
  var exit=FocusExit()
  XCTAssertNil(exit.observe(owner:process,gone:true,at:0))
  // The user focuses the new process with the same PID: the old identity's misses do not carry over.
  XCTAssertNil(exit.observe(owner:reused,gone:true,at:3))
  XCTAssertNil(exit.observe(owner:reused,gone:false,at:3.25))
  XCTAssertNil(exit.observe(owner:reused,gone:true,at:4))
  XCTAssertNotNil(exit.observe(owner:reused,gone:true,at:6))
 }

 func testNameIsKeptAfterTheProcessLeavesEveryList(){
  var name=FocusName();name.set(process,name:"ollama")
  XCTAssertEqual(name.resolve(process,seen:nil),"ollama","name from the clicked row")
  XCTAssertEqual(name.resolve(process,seen:"ollama runner"),"ollama runner")
  XCTAssertEqual(name.resolve(process,seen:nil),"ollama runner","last listed name, not PID n")
  XCTAssertEqual(name.resolve(process,seen:""),"ollama runner")
  let reused=OwnerIdentity(pid:process.pid,birth:process.birth+1,kind:"application")
  XCTAssertEqual(name.resolve(reused,seen:nil),"PID 80980","a recycled PID does not inherit the old name")
  var unnamed=FocusName();XCTAssertEqual(unnamed.resolve(process,seen:nil),"PID 80980")
  unnamed.set(process,name:"");XCTAssertEqual(unnamed.resolve(process,seen:nil),"PID 80980")
 }
}

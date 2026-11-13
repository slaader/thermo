import XCTest
@testable import ThermoCore

final class UpdatePlanTests:XCTestCase {
 private func peer(_ id:String,online:Bool=true,os:String?="Version 27.2 (Build 26C55)",build:Int?)->UpdatePlan.Peer{
  UpdatePlan.Peer(id:id,name:id,online:online,os:os,version:build.map{"0.\($0-100).0"},build:build)
 }
 func testPlatformComesFromTheSnapshotOSString(){
  XCTAssertEqual(HostPlatform.classify(os:"Version 27.2 (Build 26C55)"),.mac)   // ProcessInfo.operatingSystemVersionString
  XCTAssertEqual(HostPlatform.classify(os:"Windows 11 Pro 24H2 (OS build 26100.4061)"),.windows)
  XCTAssertEqual(HostPlatform.classify(os:"Ubuntu 24.04 LTS (Linux 6.8.0)"),.linux)
  XCTAssertEqual(HostPlatform.classify(os:"FreeBSD 14"),.other)
  XCTAssertEqual(HostPlatform.classify(os:nil),.unknown)
  XCTAssertEqual(HostPlatform.classify(os:"  "),.unknown)
 }
 func testAMacBehindTheFeedIsTickedAndOneAtTheFeedBuildIsNot(){
  let behind=UpdatePlan.peer(peer("a",build:117),feedBuild:118)
  XCTAssertEqual(behind.status,.available);XCTAssertTrue(behind.selectable);XCTAssertTrue(behind.preselected)
  let current=UpdatePlan.peer(peer("b",build:118),feedBuild:118)
  XCTAssertEqual(current.status,.upToDate);XCTAssertFalse(current.selectable)
  // Newer than this Mac's feed (it was updated from a newer mirror): nothing to do.
  XCTAssertEqual(UpdatePlan.peer(peer("c",build:119),feedBuild:118).status,.upToDate)
 }
 func testHostsThatCannotBeAskedAreNotSelectable(){
  // 0.13 and older drop the connection on "update"; a missing build means older than 0.7.
  XCTAssertEqual(UpdatePlan.peer(peer("old",build:112),feedBuild:118).status,.tooOld)
  XCTAssertEqual(UpdatePlan.peer(peer("older",build:nil),feedBuild:118).status,.tooOld)
  let off=UpdatePlan.peer(peer("off",online:false,build:117),feedBuild:118)
  XCTAssertEqual(off.status,.offline);XCTAssertFalse(off.selectable);XCTAssertEqual(off.installed,"0.17.0 (build 117)")
 }
 func testOtherPlatformsAndAFailedCheckCanBeAskedButAreNotTicked(){
  // Thermo for Windows numbers its builds on its own feed: never compared with the Mac feed.
  let win=UpdatePlan.peer(peer("win",os:"Windows 11 Pro",build:116),feedBuild:118)
  XCTAssertEqual(win.status,.unknown);XCTAssertEqual(win.platform,.windows);XCTAssertTrue(win.selectable);XCTAssertFalse(win.preselected)
  let noFeed=UpdatePlan.peer(peer("mac",build:117),feedBuild:nil)
  XCTAssertEqual(noFeed.status,.unknown);XCTAssertFalse(noFeed.preselected)
  // No snapshot yet: the platform is not known, so the build is not compared either.
  XCTAssertEqual(UpdatePlan.peer(peer("new",os:nil,build:117),feedBuild:118).status,.unknown)
 }
 func testOnWindowsOnlyWindowsHostsAreComparedWithTheFeed(){
  // Thermo for Windows reads <feed>/windows/: a Mac there checks its own (macOS) feed and is not ticked.
  let pc=UpdatePlan.local(id:"pc",name:"win",version:"0.17.1",build:120,check:.available(feedBuild:121),platform:.windows)
  XCTAssertEqual(pc.platform,.windows);XCTAssertEqual(pc.status,.available)
  let all=UpdatePlan.candidates(local:pc,peers:[peer("studio",build:119),peer("gaming",os:"Windows 11 Pro",build:120),peer("lab",os:"Windows 11 Pro",build:121)],feedBuild:121)
  XCTAssertEqual(all.map(\.status),[.available,.unknown,.available,.upToDate])
  XCTAssertFalse(all[1].preselected);XCTAssertTrue(all[1].selectable)
  // The Mac default is unchanged.
  XCTAssertEqual(UpdatePlan.local(id:"me",name:"studio",version:nil,build:118,check:.upToDate(feedBuild:118)).platform,.mac)
 }
 func testThisMacFollowsItsOwnCheck(){
  func local(_ c:UpdatePlan.LocalCheck)->UpdateCandidate{UpdatePlan.local(id:"me",name:"studio",version:"0.16.0",build:118,check:c)}
  XCTAssertEqual(local(.available(feedBuild:119)).status,.available)
  XCTAssertTrue(local(.available(feedBuild:119)).preselected)
  XCTAssertEqual(local(.upToDate(feedBuild:118)).status,.upToDate)
  let refused=local(.refused(feedBuild:119,reason:"quarantined"))
  XCTAssertEqual(refused.status,.blocked);XCTAssertEqual(refused.note,"quarantined");XCTAssertFalse(refused.selectable)
  XCTAssertEqual(local(.failed("offline")).status,.blocked)
  XCTAssertEqual(local(.unconfigured).status,.blocked)
  XCTAssertEqual(UpdatePlan.LocalCheck.refused(feedBuild:119,reason:"x").feedBuild,119)
  XCTAssertNil(UpdatePlan.LocalCheck.failed("x").feedBuild)
 }
 func testCandidatesPutThisMacFirstAndCompareOnlyWithTheFeedBuild(){
  let me=UpdatePlan.local(id:"me",name:"studio",version:"0.16.0",build:118,check:.upToDate(feedBuild:118))
  let all=UpdatePlan.candidates(local:me,peers:[peer("mini",build:117),peer("server",build:118)],feedBuild:118)
  XCTAssertEqual(all.map(\.id),["me","mini","server"])
  XCTAssertEqual(all.map(\.status),[.upToDate,.available,.upToDate])
  XCTAssertTrue(all[0].isLocal);XCTAssertFalse(all[1].isLocal)
 }
 func testButtonWording(){
  let me=UpdatePlan.local(id:"me",name:"studio",version:nil,build:117,check:.available(feedBuild:118))
  let mini=UpdatePlan.peer(peer("mini",build:117),feedBuild:118)
  let win=UpdatePlan.peer(peer("win",os:"Windows 11",build:116),feedBuild:118)
  let old=UpdatePlan.peer(peer("old",build:108),feedBuild:118)
  let lines=[me,mini,win,old]
  func action(_ ids:Set<String>)->UpdatePlan.Action{UpdatePlan.action(lines){ids.contains($0.id)}}
  XCTAssertEqual(action([]),.none)
  XCTAssertEqual(action(["me"]),.update)
  // Both Macs that need it: "Update All", although the Windows host could be ticked as well.
  XCTAssertEqual(action(["me","mini"]),.updateAll(2))
  XCTAssertEqual(action(["me","mini","win"]),.updateAll(3))
  XCTAssertEqual(action(["mini","win"]),.updateSelected(2))
  // A line that cannot be asked never counts, even if something marked it.
  XCTAssertEqual(action(["me","old"]),.update)
  // Nothing needs an update: "all" means every line that can be ticked.
  let current=[UpdatePlan.local(id:"me",name:"s",version:nil,build:118,check:.upToDate(feedBuild:118)),win,UpdatePlan.peer(peer("lin",os:"Linux",build:120),feedBuild:118)]
  XCTAssertEqual(UpdatePlan.action(current){$0.id=="win"},.update)
  XCTAssertEqual(UpdatePlan.action(current){_ in true},.updateAll(2))
 }
 func testThisMacIsUpdatedLast(){
  let me=UpdatePlan.local(id:"me",name:"studio",version:nil,build:117,check:.available(feedBuild:118))
  let lines=[UpdatePlan.peer(peer("a",build:117),feedBuild:118),me,UpdatePlan.peer(peer("b",build:117),feedBuild:118)]
  let (remote,local)=UpdatePlan.order(lines)
  XCTAssertEqual(remote.map(\.id),["a","b"]);XCTAssertEqual(local?.id,"me")
  XCTAssertNil(UpdatePlan.order(remote).local)
 }
 func testAHostHasFinishedOnlyWhenItReconnectsWithANewerBuild(){
  XCTAssertTrue(UpdatePlan.finished(before:117,now:118))
  XCTAssertFalse(UpdatePlan.finished(before:117,now:117))
  XCTAssertFalse(UpdatePlan.finished(before:117,now:nil))
  XCTAssertFalse(UpdatePlan.finished(before:nil,now:118))
 }
}

final class ProcessControlTests:XCTestCase {
 private let birth:UInt64=1_763_000_000_123_456
 func testSignals(){
  XCTAssertEqual(ProcessAction.quit.signal,SIGTERM);XCTAssertEqual(ProcessAction.forceQuit.signal,SIGKILL)
  XCTAssertEqual(ProcessAction.suspend.signal,SIGSTOP);XCTAssertEqual(ProcessAction.resume.signal,SIGCONT)
  XCTAssertEqual(ProcessAction.allCases.map(\.signalName),["TERM","KILL","STOP","CONT"])
 }
 func testWhatTheMenuRefusesToSignal(){
  XCTAssertNil(ProcessControl.refusal(pid:4242,birth:birth,kind:"application",name:"Safari",ownPID:100))
  // Rows that are not one process.
  XCTAssertEqual(ProcessControl.refusal(pid:0,birth:birth,kind:"system",name:"Kernel",ownPID:100),.notAProcess)
  XCTAssertEqual(ProcessControl.refusal(pid:-2,birth:0,kind:"other",name:"Ostatní",ownPID:100),.notAProcess)
  XCTAssertEqual(ProcessControl.refusal(pid:1,birth:birth,kind:"application",name:"launchd",ownPID:100),.notAProcess)
  // The session's own plumbing and Thermo itself.
  for name in ["kernel_task","WindowServer","loginwindow","launchd"]{XCTAssertEqual(ProcessControl.refusal(pid:300,birth:birth,kind:"application",name:name,ownPID:100),.protected,name)}
  XCTAssertEqual(ProcessControl.refusal(pid:100,birth:birth,kind:"application",name:"Thermo",ownPID:100),.thermo)
  // Without a start time a reused PID could not be told apart.
  XCTAssertEqual(ProcessControl.refusal(pid:4242,birth:0,kind:"application",name:"x",ownPID:100),.unverified)
  XCTAssertEqual(ProcessControl.refusal(pid:4242,birth:77|(1<<63),kind:"application",name:"x",ownPID:100),.unverified)
 }
 func testTheAdministratorCommandRechecksTheStartTimeAndTakesNothingElse(){
  let c=ProcessControl.administratorCommand(pid:4242,expectedStart:"Fri Nov 13 10:15:03 2026",action:.forceQuit)
  XCTAssertEqual(c,"[ \"$(LC_ALL=C /bin/ps -o lstart= -p 4242 | /usr/bin/sed 's/^ *//;s/ *$//')\" = 'Fri Nov 13 10:15:03 2026' ] && /bin/kill -s KILL 4242")
  // ps pads a one-digit day with a second space; that is kept on both sides.
  XCTAssertNotNil(ProcessControl.administratorCommand(pid:7,expectedStart:"Tue Nov  3 09:01:00 2026",action:.quit))
  // Anything that could leave the quotes is refused.
  for bad in ["x'; rm -rf ~; '","$(id)","a\"b","",String(repeating:"a",count:41),"Fri\nNov"]{
   XCTAssertNil(ProcessControl.administratorCommand(pid:4242,expectedStart:bad,action:.quit),bad)
  }
  XCTAssertNil(ProcessControl.administratorCommand(pid:1,expectedStart:"Fri Nov 13 10:15:03 2026",action:.quit))
  XCTAssertNil(ProcessControl.administratorCommand(pid:Int(Int32.max)+1,expectedStart:"Fri Nov 13 10:15:03 2026",action:.quit))
 }
 func testUptime(){
  XCTAssertEqual(ProcessControl.uptime(40),"40 s");XCTAssertEqual(ProcessControl.uptime(300),"5 min")
  XCTAssertEqual(ProcessControl.uptime(3*3600+12*60+5),"3 h 12 min");XCTAssertEqual(ProcessControl.uptime(2*86400+4*3600),"2 d 4 h")
  XCTAssertEqual(ProcessControl.uptime(-1),"—");XCTAssertEqual(ProcessControl.uptime(.nan),"—")
 }
}

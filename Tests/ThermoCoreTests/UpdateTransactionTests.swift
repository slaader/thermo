import XCTest
import Darwin
@testable import ThermoCore

/// In-memory stand-in for launchd, the health check and the root installer.
final class FakeEffects:UpdateEffects {
 var helpers:HelperPair
 var agentRunning=true
 var unhealthy:Set<Int>=[]
 var revertFails=false
 var applyFails=false
 var lines:[String]=[]
 init(helpers:HelperPair){self.helpers=helpers}
 func stopAgent()throws{agentRunning=false}
 func startAgent()throws{agentRunning=true}
 func health(_ v:InstalledVersion)->String?{unhealthy.contains(v.build) ? "build \(v.build) unhealthy":nil}
 func applyHelpers(_ j:UpdateJournal)throws{if applyFails{throw POSIXError(.EPERM)};helpers=j.helpersAfter!}
 func revertHelpers(to pair:HelperPair)->String?{if revertFails{return "sudo -n not available"};helpers=pair;return nil}
 func log(_ line:String){lines.append(line)}
}

final class UpdateTransactionTests:XCTestCase {
 let oldPair=HelperPair(trace:String(repeating:"1",count:64),agent:String(repeating:"2",count:64))
 let newPair=HelperPair(trace:String(repeating:"3",count:64),agent:String(repeating:"4",count:64))
 var dir:URL!
 override func setUpWithError()throws{
  dir=FileManager.default.temporaryDirectory.appendingPathComponent("thermo-txn-"+UUID().uuidString)
  try FileManager.default.createDirectory(at:dir,withIntermediateDirectories:true)
 }
 override func tearDownWithError()throws{try? FileManager.default.removeItem(at:dir)}

 func makeApp(_ url:URL,build:Int,version:String="0.0.\(0)")throws{
  try FileManager.default.createDirectory(at:url.appendingPathComponent("Contents/MacOS"),withIntermediateDirectories:true)
  let plist=try PropertyListSerialization.data(fromPropertyList:["CFBundleVersion":String(build),"CFBundleShortVersionString":version,"CFBundleIdentifier":"cz.sgdovin.Thermo"],format:.xml,options:0)
  try plist.write(to:url.appendingPathComponent("Contents/Info.plist"))
  try Data("binary \(build)".utf8).write(to:url.appendingPathComponent("Contents/MacOS/Thermo"))
 }
 struct Setup{var dest:URL,candidate:URL,previous:URL,journalURL:URL,journal:UpdateJournal}
 /// install: dest = build 99, candidate = new build 100, previous copy = build 98.
 /// rollback: dest = build 100, candidate = Thermo-previous.app build 99.
 func setup(_ mode:UpdateJournal.Mode,helpers:Bool)throws->Setup{
  let dest=dir.appendingPathComponent("Applications/Thermo.app"),work=dir.appendingPathComponent("updates/txn/t1"),prev=dir.appendingPathComponent("backup/Thermo-previous.app")
  let candidate=mode == .install ? work.appendingPathComponent("candidate.app"):prev
  try FileManager.default.createDirectory(at:work,withIntermediateDirectories:true)
  switch mode{
  case .install:try makeApp(dest,build:99);try makeApp(candidate,build:100);try makeApp(prev,build:98)
  case .rollback:try makeApp(dest,build:100);try makeApp(prev,build:99)
  }
  let from=InstalledVersion(version:"0.0.0",build:mode == .install ? 99:100),to=InstalledVersion(version:"0.0.0",build:mode == .install ? 100:99)
  let before=mode == .install ? oldPair:newPair,after=mode == .install ? newPair:oldPair
  let j=UpdateJournal(id:"t1",mode:mode,from:from,to:to,dest:dest,candidate:candidate,workDir:work,previous:mode == .install ? prev:nil,
                      failedCopy:mode == .install ? dir.appendingPathComponent("updates/failed/100.app"):nil,helpersBefore:before,helpersAfter:helpers ? after:nil,simulate:true)
  return Setup(dest:dest,candidate:candidate,previous:prev,journalURL:dir.appendingPathComponent("updates/state.json"),journal:j)
 }
 func build(_ u:URL)->Int?{UpdateTransaction.bundleBuild(u.path)}

 // MARK: happy paths
 func testInstallCommitsAndRotatesPrevious()throws{
  let s=try setup(.install,helpers:true),fx=FakeEffects(helpers:oldPair)
  let t=UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:s.journal)
  let j=try t.run()
  XCTAssertEqual(j.result,"installed");XCTAssertFalse(j.pending)
  XCTAssertEqual(build(s.dest),100);XCTAssertEqual(build(s.previous),99,"replaced app kept as previous")
  XCTAssertEqual(fx.helpers,newPair);XCTAssertTrue(fx.agentRunning)
  XCTAssertEqual(UpdateTransaction.load(s.journalURL)?.phase,.done)
 }
 func testHealthFailureRollsBackAppAndHelpers()throws{
  let s=try setup(.install,helpers:true),fx=FakeEffects(helpers:oldPair);fx.unhealthy=[100]
  let j=try UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:s.journal).run()
  XCTAssertEqual(j.result,"rolled_back")
  XCTAssertEqual(build(s.dest),99);XCTAssertEqual(build(s.previous),98,"previous copy untouched by a failed install")
  XCTAssertEqual(fx.helpers,oldPair);XCTAssertTrue(fx.agentRunning)
  XCTAssertEqual(build(dir.appendingPathComponent("updates/failed/100.app")),100,"failed copy kept for diagnosis")
 }
 func testHelperRestoreFailureIsIncompleteAndRetryable()throws{
  let s=try setup(.install,helpers:true),fx=FakeEffects(helpers:oldPair);fx.unhealthy=[100];fx.revertFails=true
  let j=try UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:s.journal).run()
  XCTAssertEqual(j.result,"rollback_incomplete");XCTAssertTrue(j.pending,"stays pending for a retry")
  XCTAssertEqual(build(s.dest),99,"the app is restored even though the helpers are not");XCTAssertTrue(fx.agentRunning)
  // The user fixes sudo; the next invocation completes the rollback.
  fx.revertFails=false
  let again=try UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:UpdateTransaction.load(s.journalURL)!).recover()
  XCTAssertEqual(again.result,"rolled_back");XCTAssertFalse(again.pending);XCTAssertEqual(fx.helpers,oldPair)
 }
 func testRestoredBuildUnhealthyIsIncomplete()throws{
  let s=try setup(.install,helpers:false),fx=FakeEffects(helpers:oldPair);fx.unhealthy=[99,100]
  let j=try UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:s.journal).run()
  XCTAssertEqual(j.result,"rollback_incomplete");XCTAssertEqual(build(s.dest),99)
 }
 func testHelperInstallFailureAbortsBeforeSwap()throws{
  let s=try setup(.install,helpers:true),fx=FakeEffects(helpers:oldPair);fx.applyFails=true
  let j=try UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:s.journal).run()
  XCTAssertEqual(j.result,"aborted");XCTAssertEqual(build(s.dest),99);XCTAssertEqual(fx.helpers,oldPair);XCTAssertTrue(fx.agentRunning)
 }
 func testManualRollbackSwapsWithPrevious()throws{
  let s=try setup(.rollback,helpers:true),fx=FakeEffects(helpers:newPair)
  let j=try UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:s.journal).run()
  XCTAssertEqual(j.result,"restored");XCTAssertEqual(build(s.dest),99);XCTAssertEqual(build(s.previous),100);XCTAssertEqual(fx.helpers,oldPair)
 }
 func testDifferentFileSystemsRefusedBeforeAnyMutation()throws{
  var s=try setup(.install,helpers:false)
  s.journal.previous="/dev/Thermo-previous.app" // devfs
  let fx=FakeEffects(helpers:oldPair)
  XCTAssertThrowsError(try UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:s.journal).run())
  XCTAssertEqual(build(s.dest),99);XCTAssertTrue(fx.agentRunning);XCTAssertNil(UpdateTransaction.load(s.journalURL))
 }

 // MARK: failure injection after every mutation step
 /// Crash after each step (and with each kind of swap), recover, crash again during recovery,
 /// recover again: an app bundle is always present at the destination, the result is consistent
 /// (installed build ⇔ new helpers), the agent runs, and repeated recovery is a no-op.
 func testCrashAfterEveryStepThenRecover()throws{
  var cases=0
  for mode in [UpdateJournal.Mode.install,.rollback]{
   for helpers in [true,false]{
    for atomic in [true,false]{
     for point in UpdateFaults.crashPoints{
      for healthFails in [false,true]{
       for recoveryCrash in [nil]+UpdateFaults.crashPoints.filter({$0.hasPrefix("undo") || $0.hasPrefix("commit")}){
        try tearDownWithError();try setUpWithError()
        let label="\(mode) helpers=\(helpers) atomic=\(atomic) crash=\(point) health=\(!healthFails) recoveryCrash=\(recoveryCrash ?? "-")"
        let s=try setup(mode,helpers:helpers),fx=FakeEffects(helpers:s.journal.helpersBefore!)
        if healthFails{fx.unhealthy=[s.journal.to.build]}
        let t=UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:s.journal)
        t.atomicSwap=atomic;t.faults=UpdateFaults(crashAfter:point)
        if atomic{t.observer={_ in XCTAssertNotNil(self.build(s.dest),"dest missing during the run: \(label)")}}
        var crashed=false
        do{_=try t.run()}catch is SimulatedCrash{crashed=true}
        guard crashed else{continue} // this step does not occur on this path
        cases+=1
        func recover(_ faults:UpdateFaults)throws->UpdateJournal{
         let r=UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:try XCTUnwrap(UpdateTransaction.load(s.journalURL),label))
         r.atomicSwap=atomic;r.faults=faults
         if atomic{r.observer={_ in XCTAssertNotNil(self.build(s.dest),"dest missing during recovery: \(label)")}}
         return try r.recover()
        }
        var j:UpdateJournal
        do{j=try recover(UpdateFaults(crashAfter:recoveryCrash))}catch is SimulatedCrash{j=try recover(UpdateFaults())}
        XCTAssertFalse(j.pending,label);XCTAssertNotNil(build(s.dest),label)
        let installed=build(s.dest)
        if installed==s.journal.to.build{
         XCTAssertEqual(j.result,mode == .install ? "installed":"restored",label)
         if helpers{XCTAssertEqual(fx.helpers,s.journal.helpersAfter,label)}
         if mode == .install{XCTAssertEqual(build(s.previous),99,label)}
        }else{
         XCTAssertEqual(installed,s.journal.from.build,label)
         XCTAssertTrue(["aborted","rolled_back"].contains(j.result ?? ""),"\(label): \(j.result ?? "nil")")
         XCTAssertEqual(fx.helpers,s.journal.helpersBefore,label)
        }
        XCTAssertTrue(fx.agentRunning,label)
        // Idempotent: recovering a finished journal changes nothing.
        let again=try recover(UpdateFaults())
        XCTAssertEqual(again.result,j.result,label);XCTAssertEqual(build(s.dest),installed,label)
       }
      }
     }
    }
   }
  }
  XCTAssertGreaterThan(cases,150)
 }
 /// Failed steps (disk full, EPERM, failed rename, failed journal writes) never leave the
 /// destination without an app, and anything left pending completes on the next invocation.
 func testFailedStepsAndDiskFull()throws{
  for mode in [UpdateJournal.Mode.install,.rollback]{
   for point in UpdateFaults.failPoints{
    for healthFails in [false,true]{
     for crash in [nil,"swap","start-agent","undo-swap"]{
      try tearDownWithError();try setUpWithError()
      let label="\(mode) fail=\(point) health=\(!healthFails) crash=\(crash ?? "-")"
      let s=try setup(mode,helpers:true),fx=FakeEffects(helpers:s.journal.helpersBefore!)
      if healthFails{fx.unhealthy=[s.journal.to.build]}
      let t=UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:s.journal)
      t.faults=UpdateFaults(crashAfter:crash,failAt:point,failErrno:point=="swap" ? EXDEV:ENOSPC)
      t.observer={_ in XCTAssertNotNil(self.build(s.dest),label)}
      var j:UpdateJournal?
      do{j=try t.run()}catch is SimulatedCrash{}
      XCTAssertNotNil(build(s.dest),label)
      if j?.pending ?? true{
       let r=UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:try XCTUnwrap(UpdateTransaction.load(s.journalURL),label))
       j=try r.recover()
      }
      XCTAssertFalse(j!.pending,"\(label): \(j!.message)")
      let installed=build(s.dest)
      XCTAssertTrue(installed==s.journal.from.build || installed==s.journal.to.build,label)
      XCTAssertEqual(fx.helpers,installed==s.journal.to.build ? s.journal.helpersAfter:s.journal.helpersBefore,label)
      XCTAssertTrue(fx.agentRunning,label)
     }
    }
   }
  }
 }
 func testFaultParsing(){
  XCTAssertEqual(UpdateFaults.parse("crash-after:swap"),UpdateFaults(crashAfter:"swap"))
  XCTAssertEqual(UpdateFaults.parse("fail:undo-helpers,crash-after:health"),UpdateFaults(crashAfter:"health",failAt:"undo-helpers"))
  XCTAssertNil(UpdateFaults.parse("crash-after:nowhere"));XCTAssertNil(UpdateFaults.parse("explode:swap"))
 }
}

final class BoundedProcessTests:XCTestCase {
 func testNormalExitAndOutput(){
  let r=BoundedProcess.run("/bin/sh",["-c","echo hello; exit 3"],timeout:5)
  XCTAssertEqual(r.status,3);XCTAssertFalse(r.timedOut);XCTAssertEqual(r.output,"hello\n")
 }
 /// A hung command and everything it spawned is killed at the deadline.
 func testHangIsKilledWithItsProcessGroup(){
  let marker="7\(Int.random(in:100_000...999_999))"
  let start=Date()
  let r=BoundedProcess.run("/bin/sh",["-c","/bin/sleep \(marker) & /bin/sleep \(marker); wait"],timeout:1,grace:0.5)
  XCTAssertTrue(r.timedOut);XCTAssertEqual(r.status,124)
  XCTAssertLessThan(Date().timeIntervalSince(start),5)
  usleep(200_000)
  let left=BoundedProcess.run("/usr/bin/pgrep",["-f","sleep \(marker)"],timeout:5)
  XCTAssertNotEqual(left.status,0,"stray children survived: \(left.output)")
 }
 func testIgnoringSIGTERMStillKilled(){
  let r=BoundedProcess.run("/bin/sh",["-c","trap '' TERM; while :; do /bin/sleep 1; done"],timeout:0.5,grace:0.3)
  XCTAssertTrue(r.timedOut)
 }
}

final class CLISpecTests:XCTestCase {
 func parse(_ s:String)throws->CLIArgs{try CLIArgs.parse(s.split(separator:" ").map(String.init))}
 func testArityAndOptionsFromUsage()throws{
  let check=CLISpec(usage:"thermo update check [--feed <url>] [--simulate --prefix <dir> --trust-key <key>] [--json]",path:["update","check"])
  XCTAssertEqual(check.positionals,0)
  XCTAssertNil(check.violation(try parse("--feed https://x --json")))
  XCTAssertNotNil(check.violation(try parse("extra")))
  XCTAssertNotNil(check.violation(try parse("--yes")))
  XCTAssertNotNil(check.violation(try parse("--timeout 5")))
  let update=CLISpec(usage:"thermo update [--yes] [--feed <url>]",path:["update"])
  // `thermo update chekc` must not fall through to install.
  var a=try parse("update chekc");a.words.removeFirst()
  XCTAssertEqual(update.violation(a),"unexpected argument 'chekc'")
  let add=CLISpec(usage:"thermo hosts add <hostname> --username <user>",path:["hosts","add"])
  XCTAssertEqual(add.positionals,1);XCTAssertEqual(add.options,["--username"])
  XCTAssertNil(add.violation(try parse("mac.local --username me")))
  XCTAssertNotNil(add.violation(try parse("a b --username me")))
  let hidden=CLISpec(usage:"thermo update apply [--yes]",path:["update","apply"],extra:["--test-inject","--no-detach"])
  XCTAssertNil(hidden.violation(try parse("--test-inject fail:swap --no-detach --yes")))
  XCTAssertThrowsError(try parse("--channel=beta"),"removed option is unknown")
 }
}

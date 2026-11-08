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
  XCTAssertTrue(j.pending,"an unhealthy restored build must stay pending")
  let onDisk=try XCTUnwrap(UpdateTransaction.load(s.journalURL))
  XCTAssertTrue(onDisk.pending);XCTAssertEqual(onDisk.result,"rollback_incomplete")
  // Still unhealthy: recovery keeps it pending (no silent "done").
  let again=try UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:onDisk).recover()
  XCTAssertTrue(again.pending);XCTAssertEqual(again.result,"rollback_incomplete");XCTAssertEqual(build(s.dest),99)
  // Health comes back (e.g. the user fixed the cause): recovery finishes the rollback.
  fx.unhealthy=[100]
  let healed=try UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:UpdateTransaction.load(s.journalURL)!).recover()
  XCTAssertFalse(healed.pending);XCTAssertEqual(healed.result,"rolled_back");XCTAssertEqual(build(s.dest),99);XCTAssertTrue(fx.agentRunning)
  XCTAssertEqual(UpdateTransaction.load(s.journalURL)?.phase,.done)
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
      // Judge by the journal on disk (what the next invocation sees), not the in-memory result.
      if let onDisk=UpdateTransaction.load(s.journalURL),onDisk.pending{
       let r=UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:onDisk)
       j=try r.recover()
      }
      XCTAssertFalse(UpdateTransaction.load(s.journalURL)?.pending ?? true,"\(label): \(j?.message ?? "")")
      let installed=build(s.dest)
      XCTAssertTrue(installed==s.journal.from.build || installed==s.journal.to.build,label)
      XCTAssertEqual(fx.helpers,installed==s.journal.to.build ? s.journal.helpersAfter:s.journal.helpersBefore,label)
      XCTAssertTrue(fx.agentRunning,label)
     }
    }
   }
  }
 }
 /// The journal stops being writable (disk full) from a given phase on, for every phase: the
 /// run never rotates or cleans up without a durable record, and once the disk works again a
 /// single recovery reaches a consistent, finished state (never a permanent rollback_incomplete).
 func testJournalBecomesUnwritableAtEveryPhase()throws{
  let phases=["agent_stopped","helpers_applying","helpers_applied","swapping","swapped","started","committing","done","undoing","undo_swapping","undo_swapped","undo_helpers","undo_helpers_done","undo_started"]
  for mode in [UpdateJournal.Mode.install,.rollback]{
   for phase in phases+["*"]{
    for healthFails in [false,true]{
     try tearDownWithError();try setUpWithError()
     let label="\(mode) journal-write@\(phase) health=\(!healthFails)"
     let s=try setup(mode,helpers:true),fx=FakeEffects(helpers:s.journal.helpersBefore!)
     if healthFails{fx.unhealthy=[s.journal.to.build]}
     let t=UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:s.journal)
     t.faults=UpdateFaults(failAt:phase=="*" ? "journal-write":"journal-write@"+phase)
     t.observer={_ in XCTAssertNotNil(self.build(s.dest),label)}
     let first=try t.run()
     XCTAssertNotNil(build(s.dest),label)
     let onDisk=try XCTUnwrap(UpdateTransaction.load(s.journalURL),label)
     if !onDisk.pending{XCTAssertFalse(first.pending,label)}
     if first.result=="installed" && !first.pending{XCTAssertEqual(onDisk.phase,.done,"\(label): reported done without a durable record")}
     var j=first
     if onDisk.pending{j=try UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:onDisk).recover()}
     let final=try XCTUnwrap(UpdateTransaction.load(s.journalURL),label)
     XCTAssertFalse(final.pending,"\(label): \(j.result ?? "") \(j.message)")
     XCTAssertNotEqual(j.result,"rollback_incomplete","\(label): \(j.message)")
     let installed=build(s.dest)
     XCTAssertTrue(installed==s.journal.from.build || installed==s.journal.to.build,label)
     XCTAssertEqual(fx.helpers,installed==s.journal.to.build ? s.journal.helpersAfter:s.journal.helpersBefore,label)
     if mode == .install,installed==100{XCTAssertEqual(build(s.previous),99,"\(label): previous copy")}
     if mode == .install,installed==99{XCTAssertNotNil(build(s.previous),"\(label): previous copy lost")}
     XCTAssertTrue(fx.agentRunning,label)
     // idempotent
     let again=try UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:final).recover()
     XCTAssertEqual(again.result,final.result,label);XCTAssertEqual(build(s.dest),installed,label)
    }
   }
  }
 }
 /// A journal that still says "prepared" while the bundles show a finished commit rotation (written
 /// by a version without durable commit records) is completed, not wedged.
 func testRecoversCommitRotationAheadOfJournal()throws{
  let s=try setup(.install,helpers:false),fx=FakeEffects(helpers:oldPair)
  // Bundles after a completed install + rotation, journal still "prepared".
  try FileManager.default.removeItem(at:s.previous)
  XCTAssertEqual(rename(s.dest.path,s.previous.path),0);XCTAssertEqual(rename(s.candidate.path,s.dest.path),0)
  var j=s.journal;j.phase = .prepared
  let e=JSONEncoder();try UpdateTransaction.writeDurably(try e.encode(j),to:s.journalURL)
  let r=try UpdateTransaction(journalURL:s.journalURL,effects:fx,journal:j).recover()
  XCTAssertEqual(r.result,"installed");XCTAssertFalse(r.pending)
  XCTAssertEqual(build(s.dest),100);XCTAssertEqual(build(s.previous),99)
 }
 /// Terminal policy is one idempotent function of the journal, so normal completion and recovery agree.
 func testPolicyFinalisationIsSharedAndIdempotent()throws{
  var j=try setup(.install,helpers:false).journal
  var p=UpdatePolicy()
  j.healthFailed=true;j.result="rollback_incomplete" // still pending: quarantined already
  p.apply(j);XCTAssertTrue(p.isQuarantined(100))
  j.result="rolled_back";j.phase = .done
  let once=p;p.apply(j);XCTAssertEqual(p,once,"idempotent")
  var ok=j;ok.healthFailed=false;ok.result="installed"
  p.apply(ok);XCTAssertFalse(p.isQuarantined(100));XCTAssertEqual(p.highestSeenBuild,100)
  var aborted=j;aborted.healthFailed=false;aborted.result="aborted"
  var q=UpdatePolicy();q.apply(aborted);XCTAssertTrue(q.quarantine.isEmpty,"an interruption is not a verdict on the build")
  try tearDownWithError();try setUpWithError()
  var r=try setup(.rollback,helpers:false).journal;r.result="restored";r.phase = .done
  q.apply(r);XCTAssertTrue(q.isQuarantined(100),"manual rollback quarantines the build rolled back from")
 }
 /// Local installs: a first install (no app at dest) and a reinstall of the SAME build number,
 /// each with a crash after every step and a failure at every step, then recovery. The swap
 /// detection uses inodes, so equal builds are told apart; a fresh install either ends installed or
 /// with dest absent, never with a half state, and helpers always match the outcome.
 func testFreshAndSameBuildLocalInstalls()throws{
  for kind in ["fresh","same-build"]{
   for force in [true,false]{
    for fault in UpdateFaults.crashPoints.map({UpdateFaults(crashAfter:$0)})+UpdateFaults.failPoints.map({UpdateFaults(failAt:$0)})+[UpdateFaults()]{
     for healthFails in [false,true]{
      try tearDownWithError();try setUpWithError()
      let label="\(kind) force=\(force) \(fault) health=\(!healthFails)"
      let dest=dir.appendingPathComponent("Applications/Thermo.app"),work=dir.appendingPathComponent("updates/txn/t1"),prev=dir.appendingPathComponent("backup/Thermo-previous.app")
      let candidate=work.appendingPathComponent("candidate.app")
      try FileManager.default.createDirectory(at:work,withIntermediateDirectories:true)
      try FileManager.default.createDirectory(at:dest.deletingLastPathComponent(),withIntermediateDirectories:true)
      if kind=="same-build"{try makeApp(dest,build:99)}
      try makeApp(candidate,build:99)
      try Data("new bytes".utf8).write(to:candidate.appendingPathComponent("Contents/MacOS/Thermo"))
      var j=UpdateJournal(id:"t1",mode:.install,from:InstalledVersion(version:kind=="fresh" ? "none":"0.0.0",build:kind=="fresh" ? 0:99),to:InstalledVersion(version:"0.0.0",build:99),
                          dest:dest,candidate:candidate,workDir:work,previous:prev,failedCopy:dir.appendingPathComponent("updates/failed/x.app"),
                          helpersBefore:oldPair,helpersAfter:force ? oldPair:newPair,simulate:true)
      j.forceHelperStep=force ? true:nil;j.origin="local"
      XCTAssertEqual(j.isFresh,kind=="fresh",label)
      let fx=FakeEffects(helpers:oldPair);if healthFails{fx.unhealthy=[99]}
      let t=UpdateTransaction(journalURL:dir.appendingPathComponent("updates/state.json"),effects:fx,journal:j);t.faults=fault
      if kind=="same-build"{t.observer={_ in XCTAssertTrue(FileManager.default.fileExists(atPath:dest.path),"dest missing: \(label)")}}
      var r:UpdateJournal?
      do{r=try t.run()}catch is SimulatedCrash{}
      fx.unhealthy=healthFails && kind=="same-build" ? [] : fx.unhealthy // the old copy (same build) is healthy
      if let onDisk=UpdateTransaction.load(dir.appendingPathComponent("updates/state.json")),onDisk.pending{
       r=try UpdateTransaction(journalURL:dir.appendingPathComponent("updates/state.json"),effects:fx,journal:onDisk).recover()
      }
      let final=try XCTUnwrap(UpdateTransaction.load(dir.appendingPathComponent("updates/state.json")),label)
      XCTAssertFalse(final.pending,"\(label): \(final.result ?? "") \(final.message)")
      let newInstalled=UpdateTransaction.inode(dest.path)==j.candidateInode
      if final.result=="installed"{
       XCTAssertTrue(newInstalled,label);XCTAssertEqual(fx.helpers,j.helpersAfter,label)
      }else{
       XCTAssertFalse(newInstalled,"\(label): \(final.result ?? "")")
       if kind=="fresh"{XCTAssertFalse(FileManager.default.fileExists(atPath:dest.path),"\(label): fresh install left an app")}
       else{XCTAssertEqual(UpdateTransaction.inode(dest.path),j.destInode,"\(label): old app not back");XCTAssertTrue(fx.agentRunning,label)}
       XCTAssertEqual(fx.helpers,oldPair,label)
      }
      _=r
     }
    }
   }
  }
 }
 func testFaultParsing(){
  XCTAssertEqual(UpdateFaults.parse("crash-after:swap"),UpdateFaults(crashAfter:"swap"))
  XCTAssertEqual(UpdateFaults.parse("fail:undo-helpers,crash-after:health"),UpdateFaults(crashAfter:"health",failAt:"undo-helpers"))
  XCTAssertNil(UpdateFaults.parse("crash-after:nowhere"));XCTAssertNil(UpdateFaults.parse("explode:swap"))
  XCTAssertEqual(UpdateFaults.parse("fail:journal-write@committing")?.failAt,"journal-write@committing")
  XCTAssertNil(UpdateFaults.parse("fail:journal-write@nowhere"))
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
 /// Output far above the cap is read and dropped while the process runs; only the cap is kept.
 func testOutputIsCappedWhileCollecting(){
  let start=Date()
  let r=BoundedProcess.run("/bin/sh",["-c","/usr/bin/head -c 200000000 /dev/zero; echo done >&2"],timeout:60,maxOutput:4096)
  XCTAssertEqual(r.status,0);XCTAssertFalse(r.timedOut);XCTAssertTrue(r.truncated)
  XCTAssertEqual(r.output.utf8.count,4096)
  XCTAssertLessThan(Date().timeIntervalSince(start),30)
  let small=BoundedProcess.run("/bin/echo",["hi"],timeout:5,maxOutput:4096)
  XCTAssertEqual(small.output,"hi\n");XCTAssertFalse(small.truncated)
 }
 /// A process that writes without end is still stopped at the deadline, output capped.
 func testEndlessOutputKilledAtDeadline(){
  let start=Date()
  let r=BoundedProcess.run("/usr/bin/yes",[],timeout:1,maxOutput:1000,grace:0.3)
  XCTAssertTrue(r.timedOut);XCTAssertEqual(r.output.utf8.count,1000);XCTAssertTrue(r.truncated)
  XCTAssertLessThan(Date().timeIntervalSince(start),10)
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

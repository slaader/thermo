import Foundation
import Darwin

// App + helper update transaction with a durable phase journal (Docs/UPDATES.md, "Transaction").
//
// Participants (all on one file system, checked before the first mutation):
//   dest       /Applications/Thermo.app (or <prefix>/Thermo.app in simulation)
//   candidate  install: the verified new bundle in the transaction directory;
//              rollback: Thermo-previous.app (the build being restored)
//   swapTemp   only for the non-atomic fallback when RENAME_SWAP is unsupported
//   previous   install only: where the replaced app is kept after commit (Thermo-previous.app)
//
// The app is exchanged with renamex_np(RENAME_SWAP), so `dest` always holds a complete bundle.
// Helpers (root, via the effects) change before the swap and are restored after swapping back.
// Every step is journaled (fsync'd) before or after it runs; recovery inspects the actual bundles
// (Info.plist builds) instead of trusting the last journaled phase, so it is idempotent and can
// be retried after a crash at any point, including a crash during recovery.

public enum UpdatePhase:String,Codable,Sendable {
 case prepared
 case agentStopped="agent_stopped"
 case helpersApplying="helpers_applying"
 case helpersApplied="helpers_applied"
 case swapping,swapped,started,committing
 case undoing
 case undoSwapping="undo_swapping"
 case undoSwapped="undo_swapped"
 case undoHelpers="undo_helpers"
 case undoHelpersDone="undo_helpers_done"
 case undoStarted="undo_started"
 case done
 var isUndo:Bool{[.undoing,.undoSwapping,.undoSwapped,.undoHelpers,.undoHelpersDone,.undoStarted].contains(self)}
}

public struct UpdateJournal:Codable,Equatable,Sendable {
 public enum Mode:String,Codable,Sendable{case install,rollback}
 public var schema=1
 public var id:String
 public var mode:Mode
 public var phase:UpdatePhase = .prepared
 /// Build in `dest` before the transaction, and the build being installed or restored.
 public var from:InstalledVersion
 public var to:InstalledVersion
 public var dest:String
 public var candidate:String
 public var swapTemp:String
 public var discard:String
 public var previous:String?
 public var failedCopy:String?
 /// Root helper hashes before the transaction and the pair `to` needs; nil = no helper change.
 public var helpersBefore:HelperPair?
 public var helpersAfter:HelperPair?
 public var undoReason:String?
 public var healthFailed=false
 public var result:String?
 public var message=""
 public var attempts=0
 public var simulate=false
 /// No app at `dest` before the transaction (first local install): the "exchange" is a plain
 /// rename into place (RENAME_EXCL) and undoing it leaves `dest` absent again.
 public var fresh:Bool?
 /// Inodes of `dest` and `candidate` at prepare time. Renames keep them, so they identify the old
 /// and the new bundle even when both carry the same build number (reinstalling a build).
 public var destInode:UInt64?
 public var candidateInode:UInt64?
 /// Run the helper step even if the pairs are equal (a local install always runs its root step).
 public var forceHelperStep:Bool?
 /// "local" for Tools/install-local.sh transactions (no update policy is applied to them).
 public var origin:String?
 /// Local install: the source bundle (its staged root tools restore helpers without the root installer).
 public var localSource:String?
 /// Local install: hashes of the root files (thermo-update-root, update-keys.txt, install-collector.sh,
 /// sudoers rule) before the root step, "absent" for missing ones; an undo must bring these back.
 public var rootFilesBefore:[String:String]?
 public var startedAt:String
 public var updatedAt:String
 public init(id:String,mode:Mode,from:InstalledVersion,to:InstalledVersion,dest:URL,candidate:URL,workDir:URL,previous:URL?,failedCopy:URL?,helpersBefore:HelperPair?,helpersAfter:HelperPair?,simulate:Bool){
  self.id=id;self.mode=mode;self.from=from;self.to=to;self.dest=dest.path;self.candidate=candidate.path
  swapTemp=workDir.appendingPathComponent("swap.app").path;discard=workDir.appendingPathComponent("discard.app").path
  self.previous=previous?.path;self.failedCopy=failedCopy?.path
  self.helpersBefore=helpersBefore;self.helpersAfter=helpersAfter;self.simulate=simulate
  destInode=UpdateTransaction.inode(dest.path);candidateInode=UpdateTransaction.inode(candidate.path)
  fresh=destInode==nil ? true:nil
  startedAt=UpdateTransaction.now();updatedAt=startedAt
 }
 public var pending:Bool{phase != .done}
 public var changesHelpers:Bool{(helpersAfter != nil && helpersAfter != helpersBefore) || forceHelperStep==true}
 public var isFresh:Bool{fresh==true}
}

public protocol UpdateEffects:AnyObject {
 func stopAgent()throws
 func startAgent()throws
 /// nil = healthy, otherwise the reason.
 func health(_ expected:InstalledVersion)->String?
 /// Install `journal.helpersAfter` (root installer). Must be idempotent.
 func applyHelpers(_ journal:UpdateJournal)throws
 /// Make `pair` the active helper pair and verify hashes and collector operation. nil = verified,
 /// otherwise the reason (including the manual command). Must be idempotent.
 func revertHelpers(to pair:HelperPair)->String?
 func log(_ line:String)
 /// Undo a forced helper step when there was no previous helper pair (first install): restore the
 /// rest of the root state it may have changed. nil = done.
 func revertRootState()->String?
}
public extension UpdateEffects{func revertRootState()->String?{nil}}

/// Test hooks: crash (stop immediately, leaving the journal as is) after a step, or make a step fail.
public struct UpdateFaults:Equatable,Sendable {
 public var crashAfter:String?
 public var failAt:String?
 public var failErrno:Int32=ENOSPC
 public init(crashAfter:String?=nil,failAt:String?=nil,failErrno:Int32=ENOSPC){self.crashAfter=crashAfter;self.failAt=failAt;self.failErrno=failErrno}
 /// Every point where a crash can be injected (after the step) in a forward run, commit and undo.
 public static let crashPoints=["journal","stop-agent","helpers","swap","swap-1","swap-2","start-agent","health","commit-1","commit-2","commit-3",
                                "undo-stop-agent","undo-swap","undo-swap-1","undo-swap-2","undo-helpers","undo-move-failed","undo-start-agent"]
 /// Steps that can be made to fail (the step does not happen and reports an error).
 public static let failPoints=["helpers","swap","health","commit-1","commit-2","undo-swap","undo-helpers","undo-move-failed","journal-write"]
 /// "crash-after:<point>" or "fail:<point>"; several separated by commas.
 public static func parse(_ text:String)->UpdateFaults?{
  var f=UpdateFaults()
  for part in text.split(separator:","){
   let kv=part.split(separator:":",maxSplits:1).map(String.init)
   guard kv.count==2 else{return nil}
   switch kv[0]{
   case "crash-after":guard crashPoints.contains(kv[1]) else{return nil};f.crashAfter=kv[1]
   case "fail":
    if kv[1].hasPrefix("journal-write@"){guard UpdatePhase(rawValue:String(kv[1].dropFirst(14))) != nil else{return nil}}
    else{guard failPoints.contains(kv[1]) else{return nil}}
    f.failAt=kv[1]
   default:return nil
   }
  }
  return f
 }
}

public struct SimulatedCrash:Error,Equatable{public let point:String}

public final class UpdateTransaction {
 public let journalURL:URL
 public let effects:UpdateEffects
 public var faults=UpdateFaults()
 /// false forces the two-rename fallback (tests); it is also used when RENAME_SWAP is unsupported.
 public var atomicSwap=true
 /// Called at every fault point after the step (tests assert invariants here).
 public var observer:((String)->Void)?
 public private(set) var journal:UpdateJournal
 private var journalWrites=0
 private var journalBroken=false

 public init(journalURL:URL,effects:UpdateEffects,journal:UpdateJournal){self.journalURL=journalURL;self.effects=effects;self.journal=journal}

 public static func now()->String{let f=ISO8601DateFormatter();return f.string(from:Date())}
 public static func load(_ url:URL)->UpdateJournal?{(try? Data(contentsOf:url)).flatMap{try? JSONDecoder().decode(UpdateJournal.self,from:$0)}}
 public static func bundleBuild(_ path:String)->Int?{
  guard let d=FileManager.default.contents(atPath:path+"/Contents/Info.plist"),
        let p=try? PropertyListSerialization.propertyList(from:d,format:nil) as? [String:Any] else{return nil}
  return (p["CFBundleVersion"] as? String).flatMap{Int($0)}
 }

 // MARK: entry points

 /// Runs a new transaction to its end. Throws before the first mutation (nothing changed) or a
 /// SimulatedCrash (test hook). Otherwise returns the final journal (`result`, `message`).
 public func run()throws->UpdateJournal{
  journal.phase = .prepared
  try sameFileSystem()
  guard journal.isFresh ? !exists(journal.dest):exists(journal.dest),exists(journal.candidate) else{throw POSIXError(.ENOENT)}
  try persist(strict:true)
  try after("journal")
  do{
   try effects.stopAgent();try setDurably(.agentStopped);try after("stop-agent")
   if journal.changesHelpers{
    try setDurably(.helpersApplying)
    try fail("helpers");try effects.applyHelpers(journal);try after("helpers")
    try setDurably(.helpersApplied)
   }
   try setDurably(.swapping);try exchange(prefix:"swap");try setDurably(.swapped)
   try effects.startAgent();try setDurably(.started);try after("start-agent")
   var problem=effects.health(journal.to)
   if faults.failAt=="health"{problem="failure injected (test)"}
   try after("health")
   if let problem{return try undo("build \(journal.to.build) failed its health check: \(problem)",healthFailed:true)}
   return try commit()
  }catch let c as SimulatedCrash{throw c}
  catch{
   effects.log("transaction step failed in phase \(journal.phase.rawValue): \(error)")
   return try undo("\(journal.phase.rawValue): \(describe(error))",healthFailed:false)
  }
 }

 /// Finishes an interrupted transaction found in the journal: completes a commit that had already
 /// passed its health check, otherwise restores the state before the transaction.
 public func recover()throws->UpdateJournal{
  guard journal.pending else{return journal}
  journal.attempts+=1
  effects.log("recovering transaction \(journal.id) (\(journal.mode.rawValue) \(journal.from.build)→\(journal.to.build)) from phase \(journal.phase.rawValue), attempt \(journal.attempts)")
  persistSoft()
  do{
   try repairExchange(prefix:"undo-swap")
   if journal.phase == .committing{return try commit()}
   // The journal may lag behind the bundles (failed journal writes): a commit rotation that already
   // moved the old app into the previous copy is finished rather than undone.
   if journal.mode == .install,!journal.isFresh,!journal.phase.isUndo,let prev=journal.previous,isNew(journal.dest),
      !exists(journal.candidate),isOld(prev){
    effects.log("recovery: the commit had already rotated the previous copy; finishing it")
    return try commit()
   }
   return try undo(journal.undoReason ?? "interrupted in phase \(journal.phase.rawValue)",healthFailed:journal.healthFailed)
  }catch let c as SimulatedCrash{throw c}
  catch{return incomplete("recovery failed: \(describe(error))")}
 }

 // MARK: steps

 private func commit()throws->UpdateJournal{
  // No rotation or cleanup without a durable commit record: if it cannot be written, the
  // transaction is undone instead (callers of commit() turn the thrown error into an undo).
  try setDurably(.committing)
  if journal.mode == .install,let prev=journal.previous{
   do{
    if exists(journal.candidate),isOld(journal.candidate){
     if exists(journal.discard){try removeTree(journal.discard)}
     if exists(prev){try fail("commit-1");try move(prev,journal.discard);try after("commit-1")}
     try fail("commit-2");try move(journal.candidate,prev);try after("commit-2")
    }
    if exists(journal.discard){try removeTree(journal.discard)}
    try after("commit-3")
   }catch let c as SimulatedCrash{throw c}
   catch{
    // The new build is installed and healthy; only keeping the old copy failed. Stay pending so
    // the next invocation finishes the rotation.
    journal.result="installed";journal.message="build \(journal.to.build) installed and healthy; keeping the previous copy failed (\(describe(error))), will be retried"
    persistSoft();return journal
   }
  }
  return finish(journal.mode == .install ? "installed":"restored",
                journal.mode == .install ? "build \(journal.to.build) (\(journal.to.version)) installed and healthy":"restored build \(journal.to.build) (\(journal.to.version)); build \(journal.from.build) kept as the previous copy")
 }

 private func undo(_ reason:String,healthFailed:Bool)throws->UpdateJournal{
  if !journal.phase.isUndo{journal.undoReason=reason;journal.healthFailed=healthFailed;set(.undoing)}
  effects.log("undo: \(reason)")
  try? effects.stopAgent();try after("undo-stop-agent")
  try repairExchange(prefix:"undo-swap")
  // App: swap back while dest holds the new build and the candidate the old one.
  if isNew(journal.dest),journal.isFresh ? !exists(journal.candidate):isOld(journal.candidate){
   set(.undoSwapping)
   do{try exchange(prefix:"undo-swap")}
   catch let c as SimulatedCrash{throw c}
   catch{try? effects.startAgent();return incomplete("could not put build \(journal.from.build) back into \(journal.dest): \(describe(error)); build \(journal.to.build) stays installed. Retry with 'thermo update status'")}
  }
  guard journal.isFresh ? !exists(journal.dest):isOld(journal.dest) else{
   if !journal.isFresh{try? effects.startAgent()}
   return incomplete("\(journal.dest) holds build \(build(journal.dest).map(String.init) ?? "none"), expected \(journal.from.build); not touching it")
  }
  set(.undoSwapped)
  // Helpers: always reconcile when this transaction planned a change (idempotent; the journal
  // may be older than the last step if a journal write failed).
  if journal.changesHelpers{
   set(.undoHelpers)
   var problem:String?
   if faults.failAt=="undo-helpers"{problem="helper restore failed (test)"}
   else if let before=journal.helpersBefore{problem=effects.revertHelpers(to:before)}
   else{problem=effects.revertRootState()}
   try after("undo-helpers")
   if let problem{
    try? effects.startAgent()
    return incomplete("app restored to build \(journal.from.build), but the root helpers are not verified: \(problem)")
   }
   set(.undoHelpersDone)
  }
  if journal.mode == .install,let failed=journal.failedCopy,exists(journal.candidate),isNew(journal.candidate){
   do{try fail("undo-move-failed");try move(journal.candidate,failed);try after("undo-move-failed")}
   catch let c as SimulatedCrash{throw c}
   catch{effects.log("keeping the failed copy at \(journal.candidate): \(describe(error))")}
  }
  if journal.isFresh{
   // There was no app before: nothing to start or health-check; dest is absent again.
   set(.undoStarted);try after("undo-start-agent")
   return finish(journal.healthFailed ? "rolled_back":"aborted","install of build \(journal.to.build) not completed (\(reason)); no app was installed before, none is installed now")
  }
  do{try effects.startAgent()}catch{effects.log("starting the agent failed: \(describe(error))")}
  set(.undoStarted);try after("undo-start-agent")
  if let problem=effects.health(journal.from){
   // Not done: stays pending, so status/startup recovery retries (and nothing is cleaned up).
   return incomplete("restored build \(journal.from.build) is not healthy either: \(problem) (\(reason))")
  }
  if journal.healthFailed{return finish("rolled_back","\(reason); restored build \(journal.from.build)")}
  return finish("aborted","\(journal.mode == .install ? "update":"rollback") to build \(journal.to.build) not completed (\(reason)); build \(journal.from.build) is installed")
 }

 // MARK: file operations

 /// Exchange dest and candidate atomically, or with the journaled two-rename fallback.
 private func exchange(prefix:String)throws{
  try fail(prefix)
  if journal.isFresh{
   // Fresh install: move the candidate into the empty destination (never over an existing one),
   // or back out of it when undoing. Each direction is a single atomic rename.
   if !exists(journal.dest),exists(journal.candidate){
    if renamex_np(journal.candidate,journal.dest,UInt32(RENAME_EXCL)) != 0{
     let e=errno
     guard e==ENOTSUP || e==EINVAL else{throw POSIXError(POSIXErrorCode(rawValue:e) ?? .EIO)}
     try move(journal.candidate,journal.dest)
    }
   }else if exists(journal.dest),!exists(journal.candidate){try move(journal.dest,journal.candidate)}
   try after(prefix);return
  }
  if atomicSwap{
   if renamex_np(journal.candidate,journal.dest,UInt32(RENAME_SWAP))==0{try after(prefix);return}
   let e=errno
   guard e==ENOTSUP || e==EINVAL || e==ENOTTY else{throw POSIXError(POSIXErrorCode(rawValue:e) ?? .EIO)}
   effects.log("RENAME_SWAP unsupported (\(e)); using the two-step exchange")
  }
  if exists(journal.swapTemp){try removeTree(journal.swapTemp)}
  try move(journal.dest,journal.swapTemp);try after(prefix+"-1")
  try move(journal.candidate,journal.dest);try after(prefix+"-2")
  try move(journal.swapTemp,journal.candidate)
  try after(prefix)
 }
 /// Bring an interrupted two-step exchange back to a state where dest and candidate both exist.
 private func repairExchange(prefix:String)throws{
  if journal.isFresh{return}
  if !exists(journal.dest){
   if exists(journal.swapTemp){try move(journal.swapTemp,journal.dest)}
   else if exists(journal.candidate){try move(journal.candidate,journal.dest)}
  }
  if !exists(journal.candidate),exists(journal.swapTemp){try move(journal.swapTemp,journal.candidate)}
 }
 private func sameFileSystem()throws{
  var paths=[URL(fileURLWithPath:journal.dest).deletingLastPathComponent().path,URL(fileURLWithPath:journal.candidate).deletingLastPathComponent().path,
             URL(fileURLWithPath:journal.swapTemp).deletingLastPathComponent().path,URL(fileURLWithPath:journal.discard).deletingLastPathComponent().path]
  if let p=journal.previous{paths.append(URL(fileURLWithPath:p).deletingLastPathComponent().path)}
  if let f=journal.failedCopy{paths.append(URL(fileURLWithPath:f).deletingLastPathComponent().path)}
  var devices=Set<dev_t>()
  for p in paths{
   try FileManager.default.createDirectory(atPath:p,withIntermediateDirectories:true)
   var st=stat();guard stat(p,&st)==0 else{throw POSIXError(POSIXErrorCode(rawValue:errno) ?? .EIO)}
   devices.insert(st.st_dev)
  }
  guard devices.count==1 else{throw UpdateError.bundleMismatch("transaction participants are on different file systems: \(paths.joined(separator:", "))")}
 }
 private func exists(_ p:String)->Bool{var st=stat();return lstat(p,&st)==0}
 private func build(_ p:String)->Int?{Self.bundleBuild(p)}
 public static func inode(_ p:String)->UInt64?{var st=stat();return lstat(p,&st)==0 ? UInt64(st.st_ino):nil}
 /// The bundle this transaction installs / the one it replaces (by inode, else by build).
 private func isNew(_ p:String)->Bool{if let i=journal.candidateInode{return Self.inode(p)==i};return build(p)==journal.to.build}
 private func isOld(_ p:String)->Bool{if let i=journal.destInode{return Self.inode(p)==i};return build(p)==journal.from.build}
 private func move(_ a:String,_ b:String)throws{
  guard Darwin.rename(a,b)==0 else{throw POSIXError(POSIXErrorCode(rawValue:errno) ?? .EIO)}
 }
 private func removeTree(_ p:String)throws{try FileManager.default.removeItem(atPath:p)}
 private func describe(_ e:Error)->String{
  if let p=e as? POSIXError{return String(cString:strerror(p.code.rawValue))+" (errno \(p.code.rawValue))"}
  return "\(e)"
 }

 // MARK: journal and fault points

 private func fail(_ point:String)throws{
  if faults.failAt==point{effects.log("test: injected failure at \(point)");throw POSIXError(POSIXErrorCode(rawValue:faults.failErrno) ?? .ENOSPC)}
 }
 private func after(_ point:String)throws{
  observer?(point)
  if faults.crashAfter==point{effects.log("test: simulated crash after \(point)");throw SimulatedCrash(point:point)}
 }
 private func set(_ p:UpdatePhase){journal.phase=p;persistSoft()}
 /// Forward phases must be on disk before the next step runs; a failure aborts into an undo.
 private func setDurably(_ p:UpdatePhase)throws{journal.phase=p;try persist(strict:false)}
 private func finish(_ result:String,_ message:String)->UpdateJournal{
  let before=journal.phase
  journal.result=result;journal.message=message;journal.phase = .done
  do{try persist(strict:false)}
  catch{
   // Without a durable terminal record the transaction stays pending: callers keep the
   // transaction directory and the next invocation finishes it from the journal on disk.
   journal.phase=before
   journal.message=message+" (the journal could not be written: \(describe(error)); it will be completed on the next run)"
   effects.log("transaction \(journal.id): \(result), journal not durable — left pending")
   return journal
  }
  effects.log("transaction \(journal.id): \(result) — \(message)")
  return journal
 }
 /// Not finished: stays pending so the next invocation retries the recovery.
 private func incomplete(_ message:String)->UpdateJournal{
  journal.result="rollback_incomplete";journal.message=message;persistSoft()
  effects.log("transaction \(journal.id): rollback_incomplete — \(message)")
  return journal
 }
 private func persistSoft(){
  do{try persist(strict:false)}catch{effects.log("journal write failed (\(describe(error))); continuing, recovery inspects the bundles")}
 }
 /// Atomic, durable replace: write a temporary file, fsync it, rename, fsync the directory.
 private func persist(strict:Bool)throws{
  journalWrites+=1
  if let f=faults.failAt,!strict,f=="journal-write" || f=="journal-write@"+journal.phase.rawValue{journalBroken=true}
  if journalBroken{throw POSIXError(.ENOSPC)}
  journal.updatedAt=Self.now()
  let e=JSONEncoder();e.outputFormatting=[.prettyPrinted,.sortedKeys,.withoutEscapingSlashes]
  try Self.writeDurably(try e.encode(journal),to:journalURL)
 }
 public static func writeDurably(_ data:Data,to url:URL)throws{
  let dir=url.deletingLastPathComponent().path,tmp=url.path+".tmp.\(getpid())"
  let fd=open(tmp,O_WRONLY|O_CREAT|O_TRUNC|O_NOFOLLOW,0o600)
  guard fd>=0 else{throw POSIXError(POSIXErrorCode(rawValue:errno) ?? .EIO)}
  var ok=data.withUnsafeBytes{b in
   var off=0
   while off<b.count{let n=write(fd,b.baseAddress!+off,b.count-off);if n<=0{return false};off+=n}
   return true
  }
  ok=ok && fsync(fd)==0
  close(fd)
  guard ok,Darwin.rename(tmp,url.path)==0 else{let e=errno;unlink(tmp);throw POSIXError(POSIXErrorCode(rawValue:e) ?? .EIO)}
  let dfd=open(dir,O_RDONLY);if dfd>=0{fsync(dfd);close(dfd)}
 }
}

extension UpdatePolicy {
 /// Terminal policy for a transaction, shared by normal completion and recovery (idempotent, so it
 /// may run again for the same journal at every later start):
 /// - a build that failed its health check is quarantined as soon as that is known (also while the
 ///   rollback is still pending/incomplete);
 /// - a finished manual rollback quarantines the build rolled back from;
 /// - a finished install releases the build from quarantine and raises the stale-feed floor.
 public mutating func apply(_ j:UpdateJournal){
  if j.origin=="local"{return} // local installs are not feed releases
  switch j.mode{
  case .install:
   if j.healthFailed{quarantine(j.to.build,reason:"failed its health check",at:j.startedAt)}
   else if !j.pending && j.result=="installed"{release(j.to.build);see(j.to.build)}
  case .rollback:
   if !j.pending && j.result=="restored"{quarantine(j.from.build,reason:"rolled back manually",at:j.startedAt)}
  }
 }
}

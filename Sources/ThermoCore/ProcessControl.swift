import Foundation

/// What the process table's context menu (since 0.16) may do to a process of this Mac.
public enum ProcessAction:String,Sendable,CaseIterable {
 /// Asks the process to end (SIGTERM; an app gets the same request as Quit in the Dock).
 case quit
 /// Ends it at once (SIGKILL); unsaved work is lost.
 case forceQuit
 /// Stops it where it is (SIGSTOP) until it is resumed.
 case suspend
 /// Lets a suspended process run again (SIGCONT).
 case resume
 public var signal:Int32{
  switch self{case .quit:return SIGTERM;case .forceQuit:return SIGKILL;case .suspend:return SIGSTOP;case .resume:return SIGCONT}
 }
 /// The name `/bin/kill -s` takes; used for a process of another user (needs an administrator).
 public var signalName:String{
  switch self{case .quit:return "TERM";case .forceQuit:return "KILL";case .suspend:return "STOP";case .resume:return "CONT"}
 }
}

public enum ProcessControl {
 /// Processes Thermo will not signal from its menu. Ending or stopping any of these logs the user out,
 /// freezes the screen or hangs the Mac; macOS restarts the rest by itself if they are quit.
 public static let protectedNames:Set<String>=["kernel_task","launchd","WindowServer","loginwindow"]
 public enum Refusal:Sendable,Equatable {
  /// Not a real process: idle time, the kernel's own work, "other processes" and similar rows.
  case notAProcess
  /// The kernel, launchd and the session's own processes (`protectedNames`).
  case protected
  /// Thermo itself: use Quit Thermo from its menu.
  case thermo
  /// The row has no reliable start time, so a reused PID could not be told apart.
  case unverified
 }
 /// nil = the menu may offer quit, force quit, suspend and resume for this row.
 /// `birth` is the start time in µs since 1970 that the row was recorded with (bit 63 set = unknown).
 public static func refusal(pid:Int,birth:UInt64,kind:String,name:String,ownPID:Int)->Refusal?{
  guard kind=="application",pid>1 else{return .notAProcess}
  if pid==ownPID{return .thermo}
  if protectedNames.contains(name){return .protected}
  guard birth>0,birth>>63==0 else{return .unverified}
  return nil
 }
 /// Shell command an administrator runs for a process of another user. The process is matched again by
 /// its start time (`ps -o lstart`, one-second resolution, C locale) right before the signal, because
 /// the password prompt may stay open for a while and a PID can be reused meanwhile. The PID and the
 /// expected start string are the only inputs and are checked here, so nothing else reaches the shell.
 public static func administratorCommand(pid:Int,expectedStart:String,action:ProcessAction)->String?{
  guard pid>1,pid<=Int(Int32.max) else{return nil}
  let allowed=CharacterSet(charactersIn:"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789 :")
  let start=expectedStart.trimmingCharacters(in:.whitespaces)
  guard !start.isEmpty,start.count<=40,start.unicodeScalars.allSatisfy(allowed.contains) else{return nil}
  return "[ \"$(LC_ALL=C /bin/ps -o lstart= -p \(pid) | /usr/bin/sed 's/^ *//;s/ *$//')\" = '\(start)' ] && /bin/kill -s \(action.signalName) \(pid)"
 }
 /// "2 d 4 h", "3 h 12 min", "5 min", "40 s": how long a process has been running.
 public static func uptime(_ seconds:Double)->String{
  guard seconds.isFinite,seconds>=0 else{return "—"}
  let s=Int(seconds)
  if s>=86400{return "\(s/86400) d \(s%86400/3600) h"}
  if s>=3600{return "\(s/3600) h \(s%3600/60) min"}
  if s>=60{return "\(s/60) min"}
  return "\(s) s"
 }
}

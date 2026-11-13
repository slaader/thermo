import Foundation

/// "signal" request (since 0.17): another of the user's Macs asks this one to quit or force quit one
/// process. The asked Mac decides everything itself: whether it allows it at all (off by default),
/// whether the PID still has the start time the asking Mac saw, whether the process belongs to the
/// logged-in user (never root or another user: nobody can type this Mac's administrator password
/// remotely) and whether it is one macOS needs.
public struct SignalRequest:Codable,Sendable,Equatable {
 public var pid:Int
 /// Start time in µs since 1970, as in `OwnerIdentity.birth`.
 public var birth:UInt64
 /// A `ProcessAction` raw value; only `RemoteProcessControl.actions` are accepted.
 public var action:String
 public init(pid:Int,birth:UInt64,action:ProcessAction){self.pid=pid;self.birth=birth;self.action=action.rawValue}
 public func validate()throws{
  guard (2...Int(Int32.max)).contains(pid),birth>0,birth>>63==0,action.utf8.count<=16,
        let a=ProcessAction(rawValue:action),RemoteProcessControl.actions.contains(a) else{throw WireError.invalid}
 }
}

public struct SignalReply:Codable,Sendable,Equatable {
 public enum State:String,Sendable,CaseIterable {
  /// The quit request or the signal was delivered.
  case sent
  /// No process with that PID and start time any more.
  case gone
  /// The process belongs to root or another user.
  case notOwned
  /// One macOS needs (kernel_task, launchd, WindowServer, loginwindow) or Thermo itself.
  case refused
  /// "Let my other computers quit my processes here" is off there (the default).
  case disabled
  /// Too many requests just now.
  case busy
  case failed
  /// Sent by Thermo for Windows only: End Task found no window of the process to close, so nothing
  /// was done (it never force-ends instead); Force Quit ends it.
  case noWindow
 }
 /// A `State` raw value; a string so a newer state still decodes (shown through `message`).
 public var state:String
 /// The process name as the asked Mac sees it.
 public var name:String?
 public var message:String?
 public init(state:State,name:String?=nil,message:String?=nil){
  self.state=state.rawValue;self.name=name.map{String($0.prefix(64))};self.message=message.map{String($0.prefix(300))}
 }
 public var known:State?{State(rawValue:state)}
 public func validate()throws{
  func clean(_ s:String?,_ limit:Int)->Bool{guard let s else{return true};return s.utf8.count<=limit && !s.unicodeScalars.contains(where:CharacterSet.controlCharacters.contains)}
  guard !state.isEmpty,clean(state,32),clean(name,256),clean(message,1200) else{throw WireError.invalid}
 }
}

public enum RemoteProcessControl {
 /// First Mac build that answers "signal". An older Thermo treats the request as invalid and drops the
 /// connection, so it is not asked.
 public static let minimumBuild=119
 /// First build of Thermo for Windows that answers "signal" (the first release after the platforms
 /// share one build numbering). Thermo for Linux has no handler yet and is never asked.
 public static let minimumPortBuild=121
 public static func supported(platform:HostPlatform,build:Int?)->Bool{
  switch platform{
  case .mac:return (build ?? 0)>=minimumBuild
  case .windows:return (build ?? 0)>=minimumPortBuild
  default:return false
  }
 }
 /// Suspend and resume stay local: the asking Mac cannot see whether a remote process is stopped.
 public static let actions:Set<ProcessAction>=[.quit,.forceQuit]
 /// Settings → General, off by default.
 public static let defaultsKey="remoteProcessControl"
 /// What the asked Mac knows about the PID right now.
 public struct Target:Sendable,Equatable {
  public var start:UInt64?,uid:UInt32?,name:String?
  public init(start:UInt64?,uid:UInt32?,name:String?){self.start=start;self.uid=uid;self.name=name}
 }
 /// nil = go ahead. Checked in this order so a disabled Mac says nothing about its processes.
 public static func decide(_ r:SignalRequest,allowed:Bool,ownPID:Int,ownUID:UInt32,target:Target)->SignalReply.State?{
  guard allowed else{return .disabled}
  guard (try? r.validate()) != nil else{return .refused}
  guard let start=target.start,start==r.birth else{return .gone}
  if ProcessControl.refusal(pid:r.pid,birth:r.birth,kind:"application",name:target.name ?? "",ownPID:ownPID) != nil{return .refused}
  guard target.uid==ownUID else{return .notOwned}
  return nil
 }
 /// At most this many requests per `window` seconds per Mac.
 public struct Throttle:Sendable {
  public static let limit=5,window=10.0
  private var times:[Double]=[]
  public init(){}
  public mutating func allow(now:Double)->Bool{
   times=times.filter{now>=$0 && now-$0<Self.window}
   guard times.count<Self.limit else{return false}
   times.append(now);return true
  }
 }
 /// The asking Mac's banner line. `reply` nil = no answer within the timeout. `platform` is the asked
 /// host's (`HostPlatform.classify` of its snapshots): a Windows host gets Windows wording.
 public static func summary(reply:SignalReply?,action:ProcessAction,host:String,process:String,english en:Bool,platform:HostPlatform = .mac)->String{
  let who=en ? "\(process) on \(host)":"\(process) na \(host)"
  let system=platform == .windows ? "Windows":"macOS"
  let machine=platform == .mac || platform == .unknown ? (en ? "that Mac":"tom Macu"):(en ? "that computer":"tom počítači")
  guard let reply else{return en ? "\(host) did not answer; \(process) was not quit":"\(host) neodpověděl; \(process) nebyl ukončen"}
  switch reply.known{
  case .sent:return action == .forceQuit ? (en ? "\(who) was force quit":"\(who) byl ukončen"):(en ? "\(who) was asked to quit":"\(who) dostal pokyn k ukončení")
  case .gone:return en ? "\(who) is no longer running":"\(who) už neběží"
  case .notOwned where platform == .windows:return en ? "\(who) belongs to another user or runs as administrator there; quit it on \(machine)":"\(who) tam patří jinému uživateli nebo běží jako správce; ukonči ho přímo na \(machine)"
  case .notOwned:return en ? "\(who) belongs to another user there; quit it on \(machine)":"\(who) tam patří jinému uživateli; ukonči ho přímo na \(machine)"
  case .refused:return en ? "\(host) does not quit \(process): \(system) needs it":"\(host) neukončí \(process): \(system) ho potřebuje"
  case .noWindow:return en ? "\(who) has no window to close, so it was not quit; use Force Quit":"\(who) nemá okno, které by šlo zavřít, takže nebyl ukončen; použij Vynutit ukončení"
  case .disabled:return en ? "Quitting from other computers is off on \(host): turn on Settings → General → “Let my other computers quit my processes here” there":"Ukončování z jiných počítačů je na \(host) vypnuté: zapni tam Nastavení → Obecné → „Moje ostatní počítače tu smí ukončovat moje procesy“"
  case .busy:return en ? "\(host) is busy; try again in a few seconds":"\(host) je zaneprázdněný; zkus to za pár sekund"
  case .failed:return (en ? "\(who): did not work":"\(who): nepodařilo se")+(reply.message.map{" ("+$0+")"} ?? "")
  case nil:return reply.message ?? reply.state
  }
 }
}

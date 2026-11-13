import Foundation

/// Reply to an "update" request (since 0.14): what the asked Mac did with it.
///
/// The request carries nothing but its nonce. The asked Mac runs its own update exactly as a click on
/// its update control would: its own feed, its own trusted keys, its own downgrade and quarantine
/// rules. The asking Mac cannot name a version, a URL or a key.
public struct UpdateReply:Codable,Sendable,Equatable {
 public enum State:String,Sendable,CaseIterable {
  /// A newer build is offered and the install has started; the app restarts when it is in place.
  case started
  case upToDate
  /// A check or an install is already running, or another request came a moment ago.
  case busy
  /// The feed offers something this Mac will not install (quarantined build, stale feed, …).
  case refused
  /// "Let my other computers start an update here" is off there.
  case disabled
  /// No feed or no trusted key on that Mac.
  case unconfigured
  /// The check itself failed (feed unreachable, bad signature, …).
  case failed
 }
 /// A `State` raw value; a string so a reply from a newer Thermo with a state this one does not know
 /// still decodes (it is then shown through `message`).
 public var state:String
 public var installedVersion:String?
 public var installedBuild:Int?
 /// "0.14.1 (build 114)" when the state is `started`.
 public var offered:String?
 public var message:String?
 public init(state:State,installedVersion:String?=nil,installedBuild:Int?=nil,offered:String?=nil,message:String?=nil){
  self.state=state.rawValue;self.installedVersion=installedVersion.map{String($0.prefix(32))};self.installedBuild=installedBuild
  self.offered=offered.map{String($0.prefix(64))};self.message=message.map{String($0.prefix(300))}
 }
 public var known:State?{State(rawValue:state)}
 public func validate()throws{
  func clean(_ s:String?,_ limit:Int)->Bool{guard let s else{return true};return s.utf8.count<=limit && !s.unicodeScalars.contains(where:CharacterSet.controlCharacters.contains)}
  guard !state.isEmpty,clean(state,32),clean(installedVersion,64),clean(offered,128),clean(message,1200),installedBuild.map({(0...10_000_000).contains($0)}) ?? true else{throw WireError.invalid}
 }
}

public enum RemoteUpdate {
 /// First build that answers "update". An older Thermo treats the request as invalid and drops the
 /// connection, so it is not asked at all.
 public static let minimumBuild=113
 /// nil = the other Mac's build is not known (not connected yet, or older than 0.7).
 public static func supported(build:Int?)->Bool?{build.map{$0>=minimumBuild}}
 /// A Mac answers one request per this many seconds: every answer is a feed check.
 public static let minimumInterval=20.0
 public struct Throttle:Sendable {
  private var last:Double?
  public init(){}
  /// `now` is a monotonic clock in seconds.
  public mutating func allow(now:Double)->Bool{
   if let last,now>=last,now-last<RemoteUpdate.minimumInterval{return false}
   last=now;return true
  }
 }
 /// One line for the "Update all Macs" summary. `reply` nil = no answer within the timeout.
 public static func summary(reply:UpdateReply?,supported:Bool?,english en:Bool)->String{
  if supported==false{return en ? "its Thermo is older than 0.14 and cannot be asked; update it once on that Mac":"Thermo je tam starší než 0.14 a nejde ho požádat; aktualizuj ho jednou přímo na tom Macu"}
  guard let reply else{return en ? "no answer (not reachable, or a Thermo older than 0.14)":"bez odpovědi (nedostupný, nebo Thermo starší než 0.14)"}
  let installed=reply.installedVersion.map{v in " — \(v)"+(reply.installedBuild.map{" (build \($0))"} ?? "")} ?? ""
  switch reply.known{
  case .started:return (en ? "updating to ":"aktualizuje se na ")+(reply.offered ?? (en ? "the newest version":"nejnovější verzi"))
  case .upToDate:return (en ? "up to date":"aktuální")+installed
  case .busy:return en ? "a check or an update is already running there":"kontrola nebo aktualizace tam už běží"
  case .disabled:return en ? "updates started from other computers are turned off there":"spouštění aktualizací z jiných počítačů je tam vypnuté"
  case .unconfigured:return en ? "updates are not set up there":"aktualizace tam nejsou nastavené"
  case .refused:return (en ? "not installed: ":"nenainstalováno: ")+(reply.message ?? (en ? "refused":"odmítnuto"))
  case .failed:return (en ? "check failed: ":"kontrola selhala: ")+(reply.message ?? "?")
  case nil:return reply.message ?? reply.state
  }
 }
}

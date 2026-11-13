import Foundation

/// Which operating system a paired host runs, from `HostInfo.os` of its snapshots.
///
/// A Mac sends `ProcessInfo.operatingSystemVersionString` ("Version 27.2 (Build 26C55)"); Thermo for
/// Windows and Linux send their own wording. Each platform has its own update feed (macOS at the feed
/// root, `windows/`, `linux/`), so only a host on the same platform as this one shares its feed and only
/// its build can be compared with the feed.
public enum HostPlatform:String,Sendable,Equatable {
 case mac,windows,linux,other,unknown
 public static func classify(os:String?)->HostPlatform{
  guard let os=os?.trimmingCharacters(in:.whitespaces),!os.isEmpty else{return .unknown}
  if os.hasPrefix("Version ") || os.hasPrefix("macOS"){return .mac}
  let lower=os.lowercased()
  if lower.contains("windows"){return .windows}
  if lower.contains("linux"){return .linux}
  return .other
 }
}

/// One line of the update center (since 0.16): this computer or a paired host, with what is known about it.
public struct UpdateCandidate:Sendable,Equatable {
 public enum Status:Sendable,Equatable {
  /// Older than the build this computer's feed offers. Ticked by default.
  case available
  /// Same as or newer than the feed build. Nothing to do; not selectable.
  case upToDate
  /// Can be asked, but this computer cannot tell whether it needs an update: another platform with its
  /// own feed, or this computer's own check failed. Not ticked by default.
  case unknown
  /// Thermo older than `RemoteUpdate.minimumBuild`: drops the connection on the request, so it is not asked.
  case tooOld
  /// Not connected right now.
  case offline
  /// This computer only: the feed offers something it will not install (quarantined build, stale feed, …),
  /// the check failed, or updates are not configured. `UpdateCandidate.note` says which.
  case blocked
 }
 public var id:String
 public var name:String
 public var isLocal:Bool
 public var platform:HostPlatform
 public var version:String?
 public var build:Int?
 public var status:Status
 /// Why a blocked line is blocked (shown under it).
 public var note:String?
 public init(id:String,name:String,isLocal:Bool,platform:HostPlatform,version:String?,build:Int?,status:Status,note:String?=nil){
  self.id=id;self.name=name;self.isLocal=isLocal;self.platform=platform;self.version=version;self.build=build;self.status=status;self.note=note
 }
 public var selectable:Bool{status == .available || status == .unknown}
 public var preselected:Bool{status == .available}
 /// "0.15.3 (build 117)", or nil when the host never said.
 public var installed:String?{
  guard let version else{return build.map{"build \($0)"}}
  return version+(build.map{" (build \($0))"} ?? "")
 }
}

public enum UpdatePlan {
 /// What the update center knows about a paired host when it opens.
 public struct Peer:Sendable,Equatable {
  public var id:String,name:String
  /// A snapshot arrived recently (the connection is up).
  public var online:Bool
  /// `HostInfo.os` from its last snapshot.
  public var os:String?
  /// From the connection's `ready` reply; nil = not reported (Thermo older than 0.7) or never connected.
  public var version:String?,build:Int?
  public init(id:String,name:String,online:Bool,os:String?,version:String?,build:Int?){self.id=id;self.name=name;self.online=online;self.os=os;self.version=version;self.build=build}
 }
 /// The result of this computer's own feed check.
 public enum LocalCheck:Sendable,Equatable {
  case available(feedBuild:Int)
  case upToDate(feedBuild:Int)
  /// The feed was read but offers nothing this Mac installs (quarantined, stale, too new an OS, …).
  case refused(feedBuild:Int,reason:String)
  case failed(String)
  case unconfigured
  public var feedBuild:Int?{
   switch self{case .available(let b),.upToDate(let b),.refused(let b,_):return b;default:return nil}
  }
 }
 /// `platform` is the platform this code runs on (a Mac unless a port passes its own).
 public static func local(id:String,name:String,version:String?,build:Int?,check:LocalCheck,platform:HostPlatform = .mac)->UpdateCandidate{
  let status:UpdateCandidate.Status,note:String?
  switch check{
  case .available:status = .available;note=nil
  case .upToDate:status = .upToDate;note=nil
  case .refused(_,let reason):status = .blocked;note=reason
  case .failed(let reason):status = .blocked;note=reason
  case .unconfigured:status = .blocked;note=nil
  }
  return UpdateCandidate(id:id,name:name,isLocal:true,platform:platform,version:version,build:build,status:status,note:note)
 }
 /// `feedBuild` is the build this computer's feed offers (nil when its check failed). It is compared only
 /// with a host of `localPlatform`, which reads the same feed: on a Mac with another Mac, on Windows with
 /// another Windows host. Every other platform has its own feed and only says what it installed.
 public static func peer(_ p:Peer,feedBuild:Int?,localPlatform:HostPlatform = .mac)->UpdateCandidate{
  let platform=HostPlatform.classify(os:p.os)
  func line(_ s:UpdateCandidate.Status)->UpdateCandidate{UpdateCandidate(id:p.id,name:p.name,isLocal:false,platform:platform,version:p.version,build:p.build,status:s)}
  guard p.online else{return line(.offline)}
  // Connected without a build in `ready`: older than 0.7, so certainly older than the request.
  guard let build=p.build,RemoteUpdate.supported(build:build)==true else{return line(.tooOld)}
  guard platform == localPlatform,let feedBuild else{return line(.unknown)}
  return line(build<feedBuild ? .available:.upToDate)
 }
 public static func candidates(local:UpdateCandidate,peers:[Peer],feedBuild:Int?)->[UpdateCandidate]{
  [local]+peers.map{peer($0,feedBuild:feedBuild,localPlatform:local.platform)}
 }
 /// The update button's wording for the ticked lines.
 public enum Action:Sendable,Equatable {
  /// Nothing ticked: the button is disabled.
  case none
  /// One line ticked.
  case update
  /// Every host that needs an update is ticked (with or without optional extras such as a Windows host),
  /// or, when none needs one, every line that can be ticked.
  case updateAll(Int)
  /// Some of them are left out.
  case updateSelected(Int)
 }
 public static func action(_ lines:[UpdateCandidate],isSelected:(UpdateCandidate)->Bool)->Action{
  let chosen=lines.filter{$0.selectable && isSelected($0)}
  if chosen.isEmpty{return .none}
  if chosen.count==1{return .update}
  let needed=lines.filter{$0.status == .available}
  let pool=needed.isEmpty ? lines.filter(\.selectable):needed
  return pool.allSatisfy(isSelected) ? .updateAll(chosen.count):.updateSelected(chosen.count)
 }
 /// Order of a round: every other host is asked first, this computer installs last because its own
 /// restart ends the round (and closes the window that shows it).
 public static func order(_ chosen:[UpdateCandidate])->(remote:[UpdateCandidate],local:UpdateCandidate?){
  (chosen.filter{!$0.isLocal},chosen.first{$0.isLocal})
 }
 /// A host asked in this round has finished once it reconnects with a build newer than before.
 public static func finished(before:Int?,now:Int?)->Bool{
  guard let now else{return false}
  guard let before else{return false}
  return now>before
 }
}

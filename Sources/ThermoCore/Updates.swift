import Foundation
import CryptoKit

// Update model shared by the app CLI, the GUI and the unit tests. Nothing here performs I/O
// except `UpdateHash.file`; fetching, staging and installing live in ThermoApp/Updater.swift.
// See Docs/UPDATES.md and Docs/VERSIONING.md.

/// Semantic version MAJOR.MINOR.PATCH with an optional prerelease (e.g. 0.7.0-beta.2).
/// Build metadata (+...) is rejected: the build number lives in CFBundleVersion.
public struct SemVer:Comparable,CustomStringConvertible,Sendable,Hashable {
 public let major:Int,minor:Int,patch:Int
 public let prerelease:[String]
 public init(_ major:Int,_ minor:Int,_ patch:Int,prerelease:[String]=[]){self.major=major;self.minor=minor;self.patch=patch;self.prerelease=prerelease}
 public init?(_ text:String){
  let parts=text.split(separator:"-",maxSplits:1,omittingEmptySubsequences:false)
  let core=parts[0].split(separator:".",omittingEmptySubsequences:false)
  guard core.count==3,!text.contains("+") else{return nil}
  var numbers:[Int]=[]
  for c in core{guard let n=SemVer.numeric(c),n<=999_999 else{return nil};numbers.append(n)}
  var pre:[String]=[]
  if parts.count==2{
   pre=parts[1].split(separator:".",omittingEmptySubsequences:false).map(String.init)
   guard !pre.isEmpty else{return nil}
   for id in pre{
    guard !id.isEmpty,id.count<=32,id.allSatisfy({$0.isASCII && ($0.isLetter || $0.isNumber || $0=="-")}) else{return nil}
    if id.allSatisfy(\.isNumber),SemVer.numeric(Substring(id))==nil{return nil}
   }
  }
  self.init(numbers[0],numbers[1],numbers[2],prerelease:pre)
 }
 // Numeric identifiers: ASCII digits, no leading zero.
 private static func numeric(_ s:Substring)->Int?{guard !s.isEmpty,s.allSatisfy({$0.isASCII && $0.isNumber}),s=="0" || !s.hasPrefix("0") else{return nil};return Int(s)}
 public var isPrerelease:Bool{!prerelease.isEmpty}
 public var description:String{"\(major).\(minor).\(patch)"+(prerelease.isEmpty ? "":"-"+prerelease.joined(separator:"."))}
 /// SemVer 2.0.0 §11 precedence.
 public static func <(a:SemVer,b:SemVer)->Bool{
  if (a.major,a.minor,a.patch) != (b.major,b.minor,b.patch){return (a.major,a.minor,a.patch)<(b.major,b.minor,b.patch)}
  if a.prerelease.isEmpty || b.prerelease.isEmpty{return !a.prerelease.isEmpty && b.prerelease.isEmpty}
  for (x,y) in zip(a.prerelease,b.prerelease) where x != y{
   switch (Int(x),Int(y)){
   case let (i?,j?):return i<j
   case (_?,nil):return true
   case (nil,_?):return false
   default:return x<y
   }
  }
  return a.prerelease.count<b.prerelease.count
 }
}

public enum UpdateChannel:String,CaseIterable,Sendable {
 case stable,beta
 /// Prereleases are published only on beta; beta may also carry final releases.
 public func accepts(_ v:SemVer)->Bool{self == .beta || !v.isPrerelease}
}

public struct UpdateManifest:Codable,Equatable,Sendable {
 public struct Helpers:Codable,Equatable,Sendable {
  public var traceSha256:String,agentSha256:String
  public init(traceSha256:String,agentSha256:String){self.traceSha256=traceSha256;self.agentSha256=agentSha256}
 }
 public var schema:Int
 public var channel:String
 public var version:String
 public var build:Int
 public var minimumOS:String
 public var url:String
 public var sha256:String
 public var size:Int64
 public var helpers:Helpers
 public var notes:String
 public var publishedAt:String
 public static let maxBytes=64*1024
 public static let maxArchive:Int64=512*1024*1024
 public init(schema:Int=1,channel:String,version:String,build:Int,minimumOS:String,url:String,sha256:String,size:Int64,helpers:Helpers,notes:String,publishedAt:String){
  self.schema=schema;self.channel=channel;self.version=version;self.build=build;self.minimumOS=minimumOS;self.url=url;self.sha256=sha256;self.size=size;self.helpers=helpers;self.notes=notes;self.publishedAt=publishedAt
 }
 public var semver:SemVer?{SemVer(version)}
 public var updateChannel:UpdateChannel?{UpdateChannel(rawValue:channel)}
 public static func isHex64(_ s:String)->Bool{s.utf8.count==64 && s.utf8.allSatisfy{(48...57).contains($0) || (97...102).contains($0)}}

 public static func decode(_ data:Data)throws->UpdateManifest{
  guard data.count<=maxBytes else{throw UpdateError.invalidManifest("manifest too large")}
  let m:UpdateManifest
  do{m=try JSONDecoder().decode(UpdateManifest.self,from:data)}catch{throw UpdateError.invalidManifest("not a valid manifest JSON")}
  try m.validate();return m
 }
 public func validate()throws{
  func bad(_ s:String)->UpdateError{.invalidManifest(s)}
  guard schema==1 else{throw bad("unsupported schema \(schema)")}
  guard let ch=updateChannel else{throw bad("unknown channel \(channel)")}
  guard let v=semver else{throw bad("version is not semver: \(version)")}
  guard ch.accepts(v) else{throw bad("prerelease \(version) on stable channel")}
  guard (1...10_000_000).contains(build) else{throw bad("invalid build")}
  guard Self.osVersion(minimumOS) != nil else{throw bad("invalid minimumOS")}
  guard !url.isEmpty,url.utf8.count<=2048,!url.contains("\n") else{throw bad("invalid url")}
  guard Self.isHex64(sha256),Self.isHex64(helpers.traceSha256),Self.isHex64(helpers.agentSha256) else{throw bad("invalid sha256")}
  guard size>0,size<=Self.maxArchive else{throw bad("invalid size")}
  guard notes.utf8.count<=16*1024 else{throw bad("notes too long")}
 }
 public static func osVersion(_ s:String)->OperatingSystemVersion?{
  let p=s.split(separator:".",omittingEmptySubsequences:false).map{Int($0)}
  guard (1...3).contains(p.count),p.allSatisfy({$0 != nil && $0!>=0}) else{return nil}
  return OperatingSystemVersion(majorVersion:p[0]!,minorVersion:p.count>1 ? p[1]!:0,patchVersion:p.count>2 ? p[2]!:0)
 }
}

public enum UpdateError:Error,Equatable,CustomStringConvertible,Sendable {
 case invalidManifest(String),badSignature,noTrustedKey,hashMismatch,sizeMismatch,bundleMismatch(String)
 public var description:String{switch self{
  case .invalidManifest(let s):return "invalid manifest: "+s
  case .badSignature:return "manifest signature does not verify with any trusted key"
  case .noTrustedKey:return "no trusted update key is configured"
  case .hashMismatch:return "downloaded archive SHA-256 differs from the manifest"
  case .sizeMismatch:return "downloaded archive size differs from the manifest"
  case .bundleMismatch(let s):return "update bundle does not match the manifest: "+s
 }}
}

/// Ed25519 (RFC 8032) over the exact manifest bytes. The .sig file is the base64 signature.
public enum UpdateSignature {
 public static func publicKeys(_ base64:[String])->[Curve25519.Signing.PublicKey]{
  base64.compactMap{Data(base64Encoded:$0.trimmingCharacters(in:.whitespacesAndNewlines))}.compactMap{try? Curve25519.Signing.PublicKey(rawRepresentation:$0)}
 }
 public static func verify(manifest:Data,signature:Data,trustedKeys:[String])throws{
  let keys=publicKeys(trustedKeys)
  guard !keys.isEmpty else{throw UpdateError.noTrustedKey}
  guard signature.count<=512,let text=String(data:signature,encoding:.utf8),
        let raw=Data(base64Encoded:text.trimmingCharacters(in:.whitespacesAndNewlines)),raw.count==64 else{throw UpdateError.badSignature}
  guard keys.contains(where:{$0.isValidSignature(raw,for:manifest)}) else{throw UpdateError.badSignature}
 }
 public static func sign(manifest:Data,privateKey:Curve25519.Signing.PrivateKey)throws->Data{
  Data(try privateKey.signature(for:manifest).base64EncodedString().utf8)+Data([10])
 }
 /// Verify and decode in one step: never parse bytes whose signature has not been checked.
 public static func open(manifest:Data,signature:Data,trustedKeys:[String])throws->UpdateManifest{
  try verify(manifest:manifest,signature:signature,trustedKeys:trustedKeys)
  return try UpdateManifest.decode(manifest)
 }
}

public enum UpdateHash {
 public static func hex(_ d:some Digest)->String{d.map{String(format:"%02x",$0)}.joined()}
 public static func data(_ d:Data)->String{hex(SHA256.hash(data:d))}
 /// Streams the file; returns (sha256 hex, byte count).
 public static func file(_ url:URL)throws->(String,Int64){
  let h=try FileHandle(forReadingFrom:url);defer{try? h.close()}
  var hasher=SHA256(),n:Int64=0
  while let chunk=try h.read(upToCount:1<<20),!chunk.isEmpty{hasher.update(data:chunk);n+=Int64(chunk.count)}
  return (hex(hasher.finalize()),n)
 }
}

public enum UpdateArchive {
 /// Size first (cheap, bounds the hash), then SHA-256 of the downloaded zip.
 public static func verify(_ url:URL,manifest m:UpdateManifest)throws{
  let attrs=try FileManager.default.attributesOfItem(atPath:url.path)
  guard (attrs[.size] as? NSNumber)?.int64Value==m.size else{throw UpdateError.sizeMismatch}
  let (hash,count)=try UpdateHash.file(url)
  guard count==m.size else{throw UpdateError.sizeMismatch}
  guard hash==m.sha256 else{throw UpdateError.hashMismatch}
 }
}

public struct InstalledVersion:Equatable,Sendable {
 public var version:String,build:Int
 public init(version:String,build:Int){self.version=version;self.build=build}
}

public enum UpdateDecision:Equatable,Sendable {
 case upToDate
 case available
 /// The feed offers an older build than the installed one; never installed (no downgrades).
 case downgradeRefused
 case requiresNewerOS(String)
 /// A higher build must not carry a lower semver (build order and semver order must agree).
 case inconsistentVersion
 case wrongChannel

 public static func evaluate(_ m:UpdateManifest,installed:InstalledVersion,channel:UpdateChannel,os:OperatingSystemVersion)->UpdateDecision{
  guard m.updateChannel==channel,let offered=m.semver,channel.accepts(offered) else{return .wrongChannel}
  if m.build<installed.build{return .downgradeRefused}
  if m.build==installed.build{return .upToDate}
  if let current=SemVer(installed.version),offered<current{return .inconsistentVersion}
  if let min=UpdateManifest.osVersion(m.minimumOS),!ProcessInfo.compare(os,atLeast:min){return .requiresNewerOS(m.minimumOS)}
  return .available
 }
}

extension ProcessInfo {
 static func compare(_ a:OperatingSystemVersion,atLeast b:OperatingSystemVersion)->Bool{
  (a.majorVersion,a.minorVersion,a.patchVersion)>=(b.majorVersion,b.minorVersion,b.patchVersion)
 }
}

/// Whether the root-owned collector helpers must be reinstalled (sudo) for this update.
public enum HelperPlan:Equatable,Sendable {
 case unchanged
 case rootStepRequired(trace:Bool,agent:Bool)
 /// `installedTrace`/`installedAgent` are nil when the file is missing or unreadable.
 public static func decide(manifest:UpdateManifest.Helpers,installedTrace:String?,installedAgent:String?)->HelperPlan{
  let t=installedTrace != manifest.traceSha256,a=installedAgent != manifest.agentSha256
  return t || a ? .rootStepRequired(trace:t,agent:a):.unchanged
 }
}

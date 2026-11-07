import Foundation
import CryptoKit

// Update model shared by the app CLI, the GUI, the root installer (thermo-update-root) and the
// unit tests. Nothing here performs I/O except `UpdateHash.file`; the transaction engine is in
// UpdateTransaction.swift, fetching and staging in ThermoApp/Updater.swift.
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

/// Thermo has a single update channel. The name is kept in the manifest so a manifest for another
/// product or feed is rejected rather than misread.
public enum UpdateFeed {
 public static let channel="stable"
 public static let product="cz.sgdovin.Thermo"
 /// The only mutable file of a feed; everything under `releases/` is immutable (Docs/UPDATES.md).
 public static let entryPoint="stable.json"
 public static func releaseDirectory(build:Int)->String{"releases/\(build)"}
}

public struct UpdateManifest:Codable,Equatable,Sendable {
 public struct Helpers:Codable,Equatable,Sendable {
  public var traceSha256:String,agentSha256:String
  public init(traceSha256:String,agentSha256:String){self.traceSha256=traceSha256;self.agentSha256=agentSha256}
  public var pair:HelperPair{HelperPair(trace:traceSha256,agent:agentSha256)}
 }
 /// Where the release was built from (Info.plist ThermoSourceRevision); published releases are never dirty.
 public struct Source:Codable,Equatable,Sendable {
  public var revision:String,dirty:Bool
  public init(revision:String,dirty:Bool){self.revision=revision;self.dirty=dirty}
 }
 public var schema:Int
 public var product:String
 public var channel:String
 public var version:String
 public var build:Int
 public var minimumOS:String
 public var url:String
 public var sha256:String
 public var size:Int64
 public var helpers:Helpers
 /// Ed25519 public keys the packaged app trusts (its Info.plist ThermoUpdatePublicKeys).
 public var keys:[String]
 public var source:Source
 public var notes:String
 public var publishedAt:String
 public static let schemaVersion=2
 public static let maxBytes=64*1024
 public static let maxArchive:Int64=512*1024*1024
 public init(version:String,build:Int,minimumOS:String,url:String,sha256:String,size:Int64,helpers:Helpers,keys:[String],source:Source,notes:String,publishedAt:String){
  schema=Self.schemaVersion;product=UpdateFeed.product;channel=UpdateFeed.channel
  self.version=version;self.build=build;self.minimumOS=minimumOS;self.url=url;self.sha256=sha256;self.size=size;self.helpers=helpers;self.keys=keys;self.source=source;self.notes=notes;self.publishedAt=publishedAt
 }
 public var semver:SemVer?{SemVer(version)}
 public static func isHex64(_ s:String)->Bool{s.utf8.count==64 && s.utf8.allSatisfy{(48...57).contains($0) || (97...102).contains($0)}}
 public static func isRevision(_ s:String)->Bool{s.utf8.count==40 && s.utf8.allSatisfy{(48...57).contains($0) || (97...102).contains($0)}}

 public static func decode(_ data:Data)throws->UpdateManifest{
  guard data.count<=maxBytes else{throw UpdateError.invalidManifest("manifest too large")}
  let m:UpdateManifest
  do{m=try JSONDecoder().decode(UpdateManifest.self,from:data)}catch{throw UpdateError.invalidManifest("not a valid manifest JSON")}
  try m.validate();return m
 }
 public func validate()throws{
  func bad(_ s:String)->UpdateError{.invalidManifest(s)}
  guard schema==Self.schemaVersion else{throw bad("unsupported schema \(schema)")}
  guard product==UpdateFeed.product else{throw bad("manifest is for \(product)")}
  guard channel==UpdateFeed.channel else{throw bad("unknown channel \(channel)")}
  guard let v=semver else{throw bad("version is not semver: \(version)")}
  guard !v.isPrerelease else{throw bad("prerelease \(version): only final releases are published")}
  guard (1...10_000_000).contains(build) else{throw bad("invalid build")}
  guard Self.osVersion(minimumOS) != nil else{throw bad("invalid minimumOS")}
  guard Self.validURL(url) else{throw bad("invalid url")}
  guard Self.isHex64(sha256),Self.isHex64(helpers.traceSha256),Self.isHex64(helpers.agentSha256) else{throw bad("invalid sha256")}
  guard size>0,size<=Self.maxArchive else{throw bad("invalid size")}
  guard (1...8).contains(keys.count),UpdateSignature.publicKeys(keys).count==keys.count else{throw bad("invalid keys")}
  guard Self.isRevision(source.revision),!source.dirty else{throw bad("release not built from a clean, committed tree")}
  guard notes.utf8.count<=16*1024 else{throw bad("notes too long")}
 }
 /// Relative path inside the feed (no "..", no query) or an absolute https URL.
 static func validURL(_ s:String)->Bool{
  guard !s.isEmpty,s.utf8.count<=2048,!s.contains(where:{$0.isWhitespace || $0=="?" || $0=="#" || $0=="\\"}) else{return false}
  if s.hasPrefix("https://"){return URL(string:s) != nil}
  if s.contains(":") || s.hasPrefix("/"){return false}
  return !s.split(separator:"/",omittingEmptySubsequences:false).contains{$0==".." || $0=="." || $0.isEmpty}
 }
 public static func osVersion(_ s:String)->OperatingSystemVersion?{
  let p=s.split(separator:".",omittingEmptySubsequences:false).map{Int($0)}
  guard (1...3).contains(p.count),p.allSatisfy({$0 != nil && $0!>=0}) else{return nil}
  return OperatingSystemVersion(majorVersion:p[0]!,minorVersion:p.count>1 ? p[1]!:0,patchVersion:p.count>2 ? p[2]!:0)
 }
}

public enum UpdateError:Error,Equatable,CustomStringConvertible,Sendable {
 case invalidManifest(String),invalidEnvelope(String),badSignature,noTrustedKey,hashMismatch,sizeMismatch,bundleMismatch(String)
 public var description:String{switch self{
  case .invalidManifest(let s):return "invalid manifest: "+s
  case .invalidEnvelope(let s):return "invalid signed envelope: "+s
  case .badSignature:return "manifest signature does not verify with any trusted key"
  case .noTrustedKey:return "no trusted update key is configured"
  case .hashMismatch:return "downloaded archive SHA-256 differs from the manifest"
  case .sizeMismatch:return "downloaded archive size differs from the manifest"
  case .bundleMismatch(let s):return "update bundle does not match the manifest: "+s
 }}
}

/// The feed's entry point is one JSON file carrying the exact manifest bytes (base64) and one or
/// more Ed25519 signatures over those bytes, so manifest and signature can never be replaced
/// separately. Several signatures allow a two-key overlap during key rotation.
public struct UpdateEnvelope:Codable,Equatable,Sendable {
 public struct Signature:Codable,Equatable,Sendable {
  /// Base64 raw public key (informational; only keys the verifier already trusts count).
  public var key:String
  public var signature:String
  public init(key:String,signature:String){self.key=key;self.signature=signature}
 }
 public static let formatName="cz.sgdovin.Thermo.update-envelope"
 public static let maxBytes=128*1024
 public var format:String
 public var version:Int
 public var manifest:String
 public var signatures:[Signature]
 public init(manifest:Data,signatures:[Signature]){format=Self.formatName;version=1;self.manifest=manifest.base64EncodedString();self.signatures=signatures}
 public func encoded()->Data{let e=JSONEncoder();e.outputFormatting=[.prettyPrinted,.sortedKeys,.withoutEscapingSlashes];return (try? e.encode(self)).map{$0+Data([10])} ?? Data()}
}

/// Ed25519 (RFC 8032) over the exact manifest bytes inside the envelope.
public enum UpdateSignature {
 public static func publicKeys(_ base64:[String])->[Curve25519.Signing.PublicKey]{
  base64.compactMap{Data(base64Encoded:$0.trimmingCharacters(in:.whitespacesAndNewlines))}.compactMap{try? Curve25519.Signing.PublicKey(rawRepresentation:$0)}
 }
 public static func keyString(_ k:Curve25519.Signing.PublicKey)->String{k.rawRepresentation.base64EncodedString()}
 /// Parses the envelope and verifies at least one signature with a trusted key. Returns the exact
 /// signed manifest bytes and the trusted keys that signed them; never decodes unsigned bytes.
 public static func verify(envelope data:Data,trustedKeys:[String])throws->(manifest:Data,signers:[String]){
  let keys=publicKeys(trustedKeys)
  guard !keys.isEmpty else{throw UpdateError.noTrustedKey}
  guard data.count<=UpdateEnvelope.maxBytes else{throw UpdateError.invalidEnvelope("too large")}
  guard let env=try? JSONDecoder().decode(UpdateEnvelope.self,from:data) else{throw UpdateError.invalidEnvelope("not JSON")}
  guard env.format==UpdateEnvelope.formatName,env.version==1 else{throw UpdateError.invalidEnvelope("unknown format")}
  guard (1...4).contains(env.signatures.count) else{throw UpdateError.invalidEnvelope("expected 1–4 signatures")}
  guard let manifest=Data(base64Encoded:env.manifest),manifest.count<=UpdateManifest.maxBytes else{throw UpdateError.invalidEnvelope("manifest is not base64 or too large")}
  var signers:[String]=[]
  for s in env.signatures{
   guard let raw=Data(base64Encoded:s.signature),raw.count==64 else{throw UpdateError.badSignature}
   for k in keys where k.isValidSignature(raw,for:manifest){let ks=keyString(k);if !signers.contains(ks){signers.append(ks)}}
  }
  guard !signers.isEmpty else{throw UpdateError.badSignature}
  return (manifest,signers)
 }
 /// Verify, then decode and validate.
 public static func open(envelope:Data,trustedKeys:[String])throws->UpdateManifest{
  try UpdateManifest.decode(verify(envelope:envelope,trustedKeys:trustedKeys).manifest)
 }
 public static func seal(manifest:Data,keys:[Curve25519.Signing.PrivateKey])throws->Data{
  UpdateEnvelope(manifest:manifest,signatures:try keys.map{UpdateEnvelope.Signature(key:keyString($0.publicKey),signature:try $0.signature(for:manifest).base64EncodedString())}).encoded()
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

public struct InstalledVersion:Codable,Equatable,Sendable {
 public var version:String,build:Int
 public init(version:String,build:Int){self.version=version;self.build=build}
}

/// Persistent client-side policy (Updates/policy.json): the highest build any verified manifest has
/// offered (a feed that goes backwards is a replay or a withheld release) and builds that failed their
/// health check or were rolled back, which are not offered again until a newer build exists.
public struct UpdatePolicy:Codable,Equatable,Sendable {
 public struct Quarantined:Codable,Equatable,Sendable {
  public var build:Int,reason:String,at:String
  public init(build:Int,reason:String,at:String){self.build=build;self.reason=reason;self.at=at}
 }
 public var highestSeenBuild=0
 public var quarantine:[Quarantined]=[]
 public init(){}
 public func isQuarantined(_ build:Int)->Bool{quarantine.contains{$0.build==build}}
 public mutating func see(_ build:Int){highestSeenBuild=max(highestSeenBuild,build)}
 public mutating func quarantine(_ build:Int,reason:String,at:String){
  quarantine.removeAll{$0.build==build};quarantine.append(.init(build:build,reason:reason,at:at))
  quarantine=Array(quarantine.suffix(20))
 }
 public mutating func release(_ build:Int){quarantine.removeAll{$0.build==build}}
}

public enum UpdateDecision:Equatable,Sendable {
 case upToDate
 case available
 /// The feed offers an older build than the installed one; never installed (no downgrades).
 case downgradeRefused
 case requiresNewerOS(String)
 /// A higher build must not carry a lower semver (build order and semver order must agree).
 case inconsistentVersion
 /// The feed offers an older build than one it already offered before (replay or rollback of the feed).
 case staleFeed(Int)
 /// The offered build failed its health check here or was rolled back (see UpdatePolicy).
 case quarantined

 public static func evaluate(_ m:UpdateManifest,installed:InstalledVersion,policy:UpdatePolicy=UpdatePolicy(),os:OperatingSystemVersion,allowQuarantined:Bool=false)->UpdateDecision{
  guard let offered=m.semver else{return .inconsistentVersion}
  if m.build<policy.highestSeenBuild{return .staleFeed(policy.highestSeenBuild)}
  if m.build<installed.build{return .downgradeRefused}
  if m.build==installed.build{return .upToDate}
  if let current=SemVer(installed.version),offered<current{return .inconsistentVersion}
  if policy.isQuarantined(m.build) && !allowQuarantined{return .quarantined}
  if let min=UpdateManifest.osVersion(m.minimumOS),!ProcessInfo.compare(os,atLeast:min){return .requiresNewerOS(m.minimumOS)}
  return .available
 }
 public var name:String{switch self{
  case .upToDate:return "up-to-date";case .available:return "available";case .downgradeRefused:return "downgrade-refused"
  case .requiresNewerOS:return "requires-newer-macos";case .inconsistentVersion:return "inconsistent-version"
  case .staleFeed:return "stale-feed";case .quarantined:return "quarantined"}}
}

extension ProcessInfo {
 static func compare(_ a:OperatingSystemVersion,atLeast b:OperatingSystemVersion)->Bool{
  (a.majorVersion,a.minorVersion,a.patchVersion)>=(b.majorVersion,b.minorVersion,b.patchVersion)
 }
}

/// SHA-256 of the two root collector helpers (thermo-trace, thermo-agent).
public struct HelperPair:Codable,Equatable,Hashable,Sendable,CustomStringConvertible {
 public var trace:String,agent:String
 public init(trace:String,agent:String){self.trace=trace;self.agent=agent}
 public var isValid:Bool{UpdateManifest.isHex64(trace) && UpdateManifest.isHex64(agent)}
 public var description:String{"trace \(trace.prefix(12))…, agent \(agent.prefix(12))…"}
}

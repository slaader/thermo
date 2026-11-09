import Foundation
import CommonCrypto

// Connection accounts: consumers (other Thermos, Home Hub) sign in once with a
// username and password and receive a revocable token. Only PBKDF2 hashes are stored.
public struct AccountRecord:Codable,Sendable,Equatable {
 public var username:String
 public var salt:String
 public var iterations:Int
 public var hash:String
 public var created:Double
 public init(username:String,salt:String,iterations:Int,hash:String,created:Double){self.username=username;self.salt=salt;self.iterations=iterations;self.hash=hash;self.created=created}
 // Tokens carry this stamp, so a password change or re-created account invalidates older tokens.
 public var stamp:String{String(Int64((created*1000).rounded()))}
}
public struct AccountFile:Codable,Sendable {
 public static let limit=32
 public var major=1
 public var accounts:[AccountRecord]=[]
 public init(){}
 public func validate()throws{
  guard major==1,accounts.count<=Self.limit,Set(accounts.map(\.username)).count==accounts.count else{throw WireError.invalid}
  for a in accounts{
   guard AccountRules.validUsername(a.username),(AccountRules.minimumIterations...10_000_000).contains(a.iterations),Data(base64Encoded:a.salt)?.count==16,
         a.hash.count==64,a.hash.allSatisfy({"0123456789abcdef".contains($0)}),a.created.isFinite,a.created>0 else{throw WireError.invalid}
  }
 }
 public func record(_ username:String)->AccountRecord?{accounts.first{$0.username==username}}
}
public enum AccountRules {
 public static let iterations=600_000
 public static let minimumIterations=100_000
 public static func validUsername(_ s:String)->Bool{s.range(of:"^[a-z0-9][a-z0-9_.-]{0,31}$",options:.regularExpression) != nil}
 public static func validPassword(_ p:String)->Bool{(8...256).contains(p.utf8.count) && !p.unicodeScalars.contains{$0.value<0x20 || $0.value==0x7f}}
 public static func validLabel(_ s:String)->Bool{!s.isEmpty && s.utf8.count<=64 && !s.contains(":") && !s.unicodeScalars.contains{CharacterSet.controlCharacters.contains($0)}}
 // Label stored next to a token hash in ShareConfig.clients.
 public static func tokenTag(_ record:AccountRecord,label:String)->String{"acct:"+record.username+":"+record.stamp+":"+label}
 /// One token of an account + label: where it was last used from (nil = not since this app started)
 /// and when (Unix seconds, 0 = never recorded).
 public struct TokenUse:Sendable {
  public var hash:String,address:String?,lastSeen:Double
  public init(hash:String,address:String?,lastSeen:Double){self.hash=hash;self.address=address;self.lastSeen=lastSeen}
 }
 public static let tokensPerLabel=4
 /// The tokens of one account + label that a new sign-in from `address` replaces.
 /// A consumer signing in again replaces its own older tokens: the ones last used from the same
 /// address, and the ones this app has not seen in use since it started. Tokens of that label in use
 /// from other addresses stay (the `keep`-1 most recently seen): two machines may share a label, and
 /// replacing each other's token makes them sign each other out in a loop, at one PBKDF2 derivation
 /// and one config write per round.
 public static func replacedTokens(_ sameLabel:[TokenUse],signingInFrom address:String,keep:Int=tokensPerLabel)->Set<String>{
  var replaced=Set(sameLabel.filter{$0.address==nil || $0.address==address}.map(\.hash))
  let others=sameLabel.filter{!replaced.contains($0.hash)}.sorted{$0.lastSeen==$1.lastSeen ? $0.hash<$1.hash:$0.lastSeen>$1.lastSeen}
  for token in others.dropFirst(max(0,keep-1)){replaced.insert(token.hash)}
  return replaced
 }
 public static func parseTag(_ tag:String)->(username:String,stamp:String,label:String)?{
  guard tag.hasPrefix("acct:") else{return nil}
  let parts=tag.dropFirst(5).split(separator:":",maxSplits:2,omittingEmptySubsequences:false)
  guard parts.count==3 else{return nil}
  return (String(parts[0]),String(parts[1]),String(parts[2]))
 }
}
public enum AccountCrypto {
 public static let dummySalt=Data(repeating:0x5a,count:16)
 public static func derive(password:String,salt:Data,iterations:Int)->Data?{
  guard iterations>0,!salt.isEmpty else{return nil}
  var out=Data(count:32)
  let status=out.withUnsafeMutableBytes{o in salt.withUnsafeBytes{s in
   CCKeyDerivationPBKDF(CCPBKDFAlgorithm(kCCPBKDF2),password,password.utf8.count,s.bindMemory(to:UInt8.self).baseAddress,salt.count,CCPseudoRandomAlgorithm(kCCPRFHmacAlgSHA256),UInt32(iterations),o.bindMemory(to:UInt8.self).baseAddress,32)
  }}
  return status==Int32(kCCSuccess) ? out:nil
 }
 public static func hex(_ data:Data)->String{data.map{String(format:"%02x",$0)}.joined()}
 public static func record(username:String,password:String,salt:Data,iterations:Int=AccountRules.iterations,created:Double)->AccountRecord?{
  guard salt.count==16,AccountRules.validUsername(username),let key=derive(password:password,salt:salt,iterations:iterations) else{return nil}
  return AccountRecord(username:username,salt:salt.base64EncodedString(),iterations:iterations,hash:hex(key),created:created)
 }
 // Unknown usernames still pay one full derivation, so timing does not reveal valid names.
 public static func verify(password:String,record:AccountRecord?)->Bool{
  guard let record,let salt=Data(base64Encoded:record.salt),let key=derive(password:password,salt:salt,iterations:record.iterations) else{
   _ = derive(password:password,salt:dummySalt,iterations:AccountRules.iterations);return false
  }
  return equal(Array(hex(key).utf8),Array(record.hash.utf8))
 }
 public static func equal(_ a:[UInt8],_ b:[UInt8])->Bool{
  var diff=UInt8(truncatingIfNeeded:a.count ^ b.count)
  for i in 0..<max(a.count,b.count){diff |= (i<a.count ? a[i]:0) ^ (i<b.count ? b[i]:0)}
  return diff==0
 }
}
// Exponential backoff per key (username or address): 1 s, 2 s, 4 s … capped at 5 min.
public struct LoginThrottle:Sendable {
 private struct Entry:Sendable {var failures:Int;var until:Double}
 private var entries:[String:Entry]=[:]
 public init(){}
 public func blocked(_ key:String,now:Double)->Bool{(entries[key]?.until ?? 0)>now}
 public func retryAfter(_ key:String,now:Double)->Double{max(0,(entries[key]?.until ?? 0)-now)}
 public mutating func failed(_ key:String,now:Double){
  var e=entries[key] ?? Entry(failures:0,until:0);e.failures+=1
  e.until=now+min(300,pow(2,Double(min(e.failures,10)-1)));entries[key]=e
  if entries.count>512{entries=entries.filter{$0.value.until>now}}
 }
 public mutating func succeeded(_ key:String){entries.removeValue(forKey:key)}
}
// Shown to people comparing a Mac's certificate fingerprint: 16 groups of 4 hex digits.
public enum Fingerprint {
 public static func display(_ pin:String)->String{
  let chars=Array(pin.uppercased());return stride(from:0,to:chars.count,by:4).map{String(chars[$0..<min($0+4,chars.count)])}.joined(separator:" ")
 }
}

import XCTest
@testable import ThermoCore

final class AccountTests:XCTestCase {
 // RFC 7914 §11 / common PBKDF2-HMAC-SHA256 vectors.
 func testPBKDF2KnownVectors(){
  XCTAssertEqual(AccountCrypto.derive(password:"password",salt:Data("salt".utf8),iterations:1).map(AccountCrypto.hex),"120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b")
  XCTAssertEqual(AccountCrypto.derive(password:"password",salt:Data("salt".utf8),iterations:2).map(AccountCrypto.hex),"ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43")
 }
 func record(_ user:String="homehub",_ password:String="correct horse",created:Double=1_800_000_000.123)->AccountRecord{
  AccountCrypto.record(username:user,password:password,salt:Data(repeating:7,count:16),iterations:AccountRules.minimumIterations,created:created)!
 }
 func testVerifyAcceptsOnlyTheRightPassword(){
  let r=record()
  XCTAssertTrue(AccountCrypto.verify(password:"correct horse",record:r))
  XCTAssertFalse(AccountCrypto.verify(password:"correct horsE",record:r))
  XCTAssertFalse(AccountCrypto.verify(password:"",record:r))
  XCTAssertFalse(AccountCrypto.verify(password:"correct horse",record:nil))
  XCTAssertTrue(AccountCrypto.equal([1,2,3],[1,2,3]));XCTAssertFalse(AccountCrypto.equal([1,2,3],[1,2]));XCTAssertFalse(AccountCrypto.equal([1,2,3],[1,2,4]))
 }
 func testFileValidationAndRoundTrip()throws{
  var f=AccountFile();f.accounts=[record("homehub"),record("studio")]
  let decoded=try JSONDecoder().decode(AccountFile.self,from:JSONEncoder().encode(f));try decoded.validate()
  XCTAssertEqual(decoded.record("studio")?.hash,f.accounts[1].hash)
  XCTAssertFalse(String(decoding:try JSONEncoder().encode(f),as:UTF8.self).contains("correct horse"))
  var duplicate=f;duplicate.accounts.append(record("homehub"));XCTAssertThrowsError(try duplicate.validate())
  var weak=f;weak.accounts[0].iterations=1000;XCTAssertThrowsError(try weak.validate())
  var bad=f;bad.accounts[0].username="Bad Name";XCTAssertThrowsError(try bad.validate())
 }
 func testRules(){
  for ok in ["homehub","mini_server","a","studio-2.lan"]{XCTAssertTrue(AccountRules.validUsername(ok),ok)}
  for bad in ["","Home","-x","a b","x:y",String(repeating:"a",count:33)]{XCTAssertFalse(AccountRules.validUsername(bad),bad)}
  XCTAssertTrue(AccountRules.validPassword("12345678"));XCTAssertFalse(AccountRules.validPassword("1234567"));XCTAssertFalse(AccountRules.validPassword("12345678\n"))
  XCTAssertTrue(AccountRules.validLabel("thermo-studio"));XCTAssertFalse(AccountRules.validLabel("a:b"));XCTAssertFalse(AccountRules.validLabel(""))
 }
 func testTokenTagCarriesAccountStamp(){
  let r=record(),tag=AccountRules.tokenTag(r,label:"home-hub")
  let parsed=AccountRules.parseTag(tag)
  XCTAssertEqual(parsed?.username,"homehub");XCTAssertEqual(parsed?.stamp,r.stamp);XCTAssertEqual(parsed?.label,"home-hub")
  XCTAssertNotEqual(record(created:1_800_000_001).stamp,r.stamp)
  XCTAssertNil(AccountRules.parseTag("Párování 7. 11. 2026"));XCTAssertNil(AccountRules.parseTag(UUID().uuidString))
 }
 // Two Home Hubs sharing account + label must not replace each other's token on every sign-in.
 func testSignInReplacesOnlyTheSameConsumersTokens(){
  typealias Use=AccountRules.TokenUse
  let studio="192.168.50.151",server="192.168.50.64"
  // Same address: the consumer's own older token goes.
  XCTAssertEqual(AccountRules.replacedTokens([Use(hash:"a",address:studio,lastSeen:10)],signingInFrom:studio),["a"])
  // Another machine with the same label keeps its token.
  XCTAssertEqual(AccountRules.replacedTokens([Use(hash:"a",address:server,lastSeen:10)],signingInFrom:studio),[])
  // Not used since the app started (address unknown): replaced, as before.
  XCTAssertEqual(AccountRules.replacedTokens([Use(hash:"old",address:nil,lastSeen:5),Use(hash:"b",address:server,lastSeen:9)],signingInFrom:studio),["old"])
  // Simulated ping-pong: after one sign-in each, neither replaces the other again.
  var tokens:[Use]=[]
  for (round,address) in [studio,server,studio,server,studio].enumerated(){
   let replaced=AccountRules.replacedTokens(tokens,signingInFrom:address)
   if round>=2{XCTAssertEqual(replaced.count,1,"round \(round) replaces only its own token")}
   tokens.removeAll{replaced.contains($0.hash)};tokens.append(Use(hash:"t\(round)",address:address,lastSeen:Double(round)))
   XCTAssertLessThanOrEqual(tokens.count,2)
  }
  XCTAssertEqual(Set(tokens.compactMap(\.address)),[studio,server])
  // At most four tokens per label: the least recently seen of the other addresses go first.
  let many=(0..<5).map{Use(hash:"h\($0)",address:"10.0.0.\($0)",lastSeen:Double($0))}
  XCTAssertEqual(AccountRules.replacedTokens(many,signingInFrom:studio),["h0","h1"])
  XCTAssertEqual(AccountRules.replacedTokens(many,signingInFrom:"10.0.0.4"),["h4","h0"])
  XCTAssertEqual(AccountRules.replacedTokens(many,signingInFrom:studio,keep:1),["h0","h1","h2","h3","h4"])
 }
 func testThrottleBacksOffExponentially(){
  var t=LoginThrottle();let key="u:homehub"
  XCTAssertFalse(t.blocked(key,now:0))
  t.failed(key,now:0);XCTAssertTrue(t.blocked(key,now:0.5));XCTAssertFalse(t.blocked(key,now:1.01))
  t.failed(key,now:2);XCTAssertEqual(t.retryAfter(key,now:2),2,accuracy:1e-9)
  t.failed(key,now:5);XCTAssertEqual(t.retryAfter(key,now:5),4,accuracy:1e-9)
  for i in 0..<20{t.failed(key,now:100+Double(i))};XCTAssertEqual(t.retryAfter(key,now:119),300,accuracy:1e-9)
  t.succeeded(key);XCTAssertFalse(t.blocked(key,now:119))
 }
 func testLoginMessageValidation()throws{
  var r=Subscription();r.type="login";r.username="homehub";r.password="correct horse";r.label="home-hub";r.cadenceMS=30000
  try r.validate()
  var withToken=r;withToken.token="x";XCTAssertThrowsError(try withToken.validate())
  var noLabel=r;noLabel.label=nil;XCTAssertThrowsError(try noLabel.validate())
  var long=r;long.password=String(repeating:"a",count:257);XCTAssertThrowsError(try long.validate())
  var leaked=Subscription();leaked.type="hello";leaked.token="x";leaked.password="secret";XCTAssertThrowsError(try leaked.validate())
 }
 func testOlderPeersStillDecodeServerMessages()throws{
  let token=ServerMessage(type:"token",nonce:"n",token:Data(repeating:1,count:32).base64EncodedString(),hostID:UUID().uuidString,name:"mini_server")
  let decoded=try JSONDecoder().decode(ServerMessage.self,from:JSONEncoder().encode(token))
  XCTAssertEqual(decoded.name,"mini_server")
  let legacy=try JSONDecoder().decode(ServerMessage.self,from:Data(#"{"major":1,"type":"pong","nonce":"n","serverContinuous":1}"#.utf8))
  XCTAssertNil(legacy.token)
  XCTAssertEqual(Fingerprint.display(String(repeating:"ab",count:32)).split(separator:" ").count,16)
 }
}

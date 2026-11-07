import XCTest
import CryptoKit
@testable import ThermoCore

final class UpdateTests:XCTestCase {
 let key=Curve25519.Signing.PrivateKey()
 var trusted:[String]{[key.publicKey.rawRepresentation.base64EncodedString()]}
 func manifest(version:String="0.7.0",build:Int=99,size:Int64=5,sha:String=String(repeating:"a",count:64))->UpdateManifest{
  UpdateManifest(version:version,build:build,minimumOS:"15.0",url:"releases/99/Thermo-0.7.0-99.zip",sha256:sha,size:size,
   helpers:.init(traceSha256:String(repeating:"1",count:64),agentSha256:String(repeating:"2",count:64)),keys:trusted,
   source:.init(revision:String(repeating:"c",count:40),dirty:false),notes:"CLI",publishedAt:"2026-11-07T20:00:00Z")
 }
 func encoded(_ m:UpdateManifest)->Data{let e=JSONEncoder();e.outputFormatting=[.sortedKeys,.prettyPrinted];return try! e.encode(m)}
 func sealed(_ m:UpdateManifest,_ keys:[Curve25519.Signing.PrivateKey]?=nil)throws->Data{try UpdateSignature.seal(manifest:encoded(m),keys:keys ?? [key])}

 // MARK: semver
 func testSemVerParsing(){
  XCTAssertEqual(SemVer("0.7.0")?.description,"0.7.0")
  XCTAssertEqual(SemVer("1.2.3-beta.4")?.prerelease,["beta","4"])
  for bad in ["1.2","1.2.3.4","01.2.3","1.2.3-","1.2.3-beta..1","1.2.3+build.5","v1.2.3","1.2.3-01","","1.-2.3"]{XCTAssertNil(SemVer(bad),bad)}
 }
 func testSemVerPrecedence(){
  // SemVer 2.0.0 §11 example chain.
  let chain=["1.0.0-alpha","1.0.0-alpha.1","1.0.0-alpha.beta","1.0.0-beta","1.0.0-beta.2","1.0.0-beta.11","1.0.0-rc.1","1.0.0","1.0.1","1.1.0","2.0.0"].map{SemVer($0)!}
  for (a,b) in zip(chain,chain.dropFirst()){XCTAssertLessThan(a,b,"\(a) < \(b)");XCTAssertFalse(b<a)}
  XCTAssertLessThan(SemVer("0.6.0")!,SemVer("0.7.0-beta.1")!)
  XCTAssertEqual(SemVer("0.7.0"),SemVer(0,7,0))
 }

 // MARK: manifest
 func testManifestRoundTripAndValidation()throws{
  let m=manifest()
  XCTAssertEqual(try UpdateManifest.decode(encoded(m)),m)
  var bad=m;bad.version="0.7";XCTAssertThrowsError(try bad.validate())
  bad=m;bad.version="0.8.0-beta.1";XCTAssertThrowsError(try bad.validate(),"single channel: no prereleases")
  bad=m;bad.channel="beta";XCTAssertThrowsError(try bad.validate(),"only the stable channel exists")
  bad=m;bad.product="com.example.Other";XCTAssertThrowsError(try bad.validate())
  bad=m;bad.sha256="ABC";XCTAssertThrowsError(try bad.validate())
  bad=m;bad.size=0;XCTAssertThrowsError(try bad.validate())
  bad=m;bad.schema=1;XCTAssertThrowsError(try bad.validate())
  bad=m;bad.minimumOS="fifteen";XCTAssertThrowsError(try bad.validate())
  bad=m;bad.keys=[];XCTAssertThrowsError(try bad.validate(),"app must embed a key")
  bad=m;bad.keys=["nope"];XCTAssertThrowsError(try bad.validate())
  bad=m;bad.source.dirty=true;XCTAssertThrowsError(try bad.validate(),"dirty tree")
  bad=m;bad.source.revision="abc";XCTAssertThrowsError(try bad.validate())
  for u in ["../x.zip","releases/../../x.zip","/etc/x.zip","http://x/y.zip","file:///x.zip","a//b.zip","a/./b.zip","x.zip?y=1"]{bad=m;bad.url=u;XCTAssertThrowsError(try bad.validate(),u)}
  for u in ["Thermo-0.7.0-99.zip","releases/99/Thermo-0.7.0-99.zip","https://mini-server.example/thermo/releases/99/T.zip"]{bad=m;bad.url=u;XCTAssertNoThrow(try bad.validate(),u)}
  XCTAssertThrowsError(try UpdateManifest.decode(Data("{}".utf8)))
  XCTAssertThrowsError(try UpdateManifest.decode(Data(repeating:32,count:UpdateManifest.maxBytes+1)))
 }
 func testManifestIgnoresUnknownFields()throws{
  var o=try JSONSerialization.jsonObject(with:encoded(manifest())) as! [String:Any];o["futureField"]=1
  XCTAssertEqual(try UpdateManifest.decode(JSONSerialization.data(withJSONObject:o)).build,99)
 }

 // MARK: signed envelope
 func testEnvelopeGoodKey()throws{
  let env=try sealed(manifest())
  XCTAssertEqual(try UpdateSignature.open(envelope:env,trustedKeys:trusted).build,99)
  // Rotation: any configured key may verify; a dual-signed envelope verifies with either key.
  let other=Curve25519.Signing.PrivateKey(),otherPub=UpdateSignature.keyString(other.publicKey)
  XCTAssertNoThrow(try UpdateSignature.verify(envelope:env,trustedKeys:[otherPub]+trusted))
  let dual=try sealed(manifest(),[key,other])
  XCTAssertEqual(try UpdateSignature.verify(envelope:dual,trustedKeys:[otherPub]).signers,[otherPub])
  XCTAssertEqual(Set(try UpdateSignature.verify(envelope:dual,trustedKeys:trusted+[otherPub]).signers),Set(trusted+[otherPub]))
 }
 func testEnvelopeWrongKey()throws{
  let env=try sealed(manifest(),[Curve25519.Signing.PrivateKey()])
  XCTAssertThrowsError(try UpdateSignature.verify(envelope:env,trustedKeys:trusted)){XCTAssertEqual($0 as? UpdateError,.badSignature)}
  XCTAssertThrowsError(try UpdateSignature.verify(envelope:env,trustedKeys:[])){XCTAssertEqual($0 as? UpdateError,.noTrustedKey)}
  XCTAssertThrowsError(try UpdateSignature.verify(envelope:env,trustedKeys:["not base64"])){XCTAssertEqual($0 as? UpdateError,.noTrustedKey)}
 }
 func testEnvelopeTampering()throws{
  let env=try sealed(manifest())
  var o=try JSONDecoder().decode(UpdateEnvelope.self,from:env)
  // Swap in a different manifest with the old signature: rejected.
  var tampered=manifest();tampered.sha256=String(repeating:"b",count:64)
  var t=o;t.manifest=encoded(tampered).base64EncodedString()
  XCTAssertThrowsError(try UpdateSignature.open(envelope:t.encoded(),trustedKeys:trusted)){XCTAssertEqual($0 as? UpdateError,.badSignature)}
  // Byte-level: even whitespace inside the signed manifest breaks the signature.
  t=o;t.manifest=(encoded(manifest())+Data([10])).base64EncodedString()
  XCTAssertThrowsError(try UpdateSignature.verify(envelope:t.encoded(),trustedKeys:trusted))
  // Flipped signature bit, garbage signature, wrong format, no signatures, oversize, not JSON.
  var raw=Data(base64Encoded:o.signatures[0].signature)!;raw[0]^=1
  t=o;t.signatures[0].signature=raw.base64EncodedString()
  XCTAssertThrowsError(try UpdateSignature.verify(envelope:t.encoded(),trustedKeys:trusted)){XCTAssertEqual($0 as? UpdateError,.badSignature)}
  t=o;t.signatures[0].signature="garbage";XCTAssertThrowsError(try UpdateSignature.verify(envelope:t.encoded(),trustedKeys:trusted))
  t=o;t.format="other";XCTAssertThrowsError(try UpdateSignature.verify(envelope:t.encoded(),trustedKeys:trusted))
  t=o;t.signatures=[];XCTAssertThrowsError(try UpdateSignature.verify(envelope:t.encoded(),trustedKeys:trusted))
  XCTAssertThrowsError(try UpdateSignature.verify(envelope:Data(repeating:32,count:UpdateEnvelope.maxBytes+1),trustedKeys:trusted))
  XCTAssertThrowsError(try UpdateSignature.verify(envelope:Data("nope".utf8),trustedKeys:trusted))
  // A valid signature over a manifest that fails validation is still rejected after verification.
  var invalid=manifest();invalid.channel="beta"
  XCTAssertThrowsError(try UpdateSignature.open(envelope:try sealed(invalid),trustedKeys:trusted)){if case .invalidManifest=$0 as? UpdateError{}else{XCTFail("\($0)")}}
  // Untouched envelope still verifies; the key named in an entry is not trusted by itself.
  o.signatures[0].key=UpdateSignature.keyString(Curve25519.Signing.PrivateKey().publicKey)
  XCTAssertNoThrow(try UpdateSignature.open(envelope:o.encoded(),trustedKeys:trusted))
 }
 func testArchiveVerification()throws{
  let dir=FileManager.default.temporaryDirectory.appendingPathComponent("thermo-update-test-"+UUID().uuidString);try FileManager.default.createDirectory(at:dir,withIntermediateDirectories:true);defer{try? FileManager.default.removeItem(at:dir)}
  let zip=dir.appendingPathComponent("a.zip"),payload=Data("hello".utf8);try payload.write(to:zip)
  let good=manifest(size:5,sha:UpdateHash.data(payload))
  XCTAssertNoThrow(try UpdateArchive.verify(zip,manifest:good))
  try Data("hellp".utf8).write(to:zip)
  XCTAssertThrowsError(try UpdateArchive.verify(zip,manifest:good)){XCTAssertEqual($0 as? UpdateError,.hashMismatch)}
  try Data("hello!".utf8).write(to:zip)
  XCTAssertThrowsError(try UpdateArchive.verify(zip,manifest:good)){XCTAssertEqual($0 as? UpdateError,.sizeMismatch)}
 }

 // MARK: decisions
 let os15=OperatingSystemVersion(majorVersion:15,minorVersion:1,patchVersion:0)
 func testUpdateDecision(){
  let m=manifest()
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"0.6.0",build:98),os:os15),.available)
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"0.7.0",build:99),os:os15),.upToDate)
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"0.8.0",build:120),os:os15),.downgradeRefused)
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"0.9.0",build:90),os:os15),.inconsistentVersion)
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"0.6.0",build:98),os:.init(majorVersion:14,minorVersion:7,patchVersion:0)),.requiresNewerOS("15.0"))
  // Pre-semver installs (e.g. "0.5.2" build 96) and unparsable versions still update by build.
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"dev",build:96),os:os15),.available)
 }
 func testPolicyQuarantineAndStaleFeed(){
  let m=manifest()
  var p=UpdatePolicy()
  p.quarantine(99,reason:"health",at:"now")
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"0.6.0",build:98),policy:p,os:os15),.quarantined)
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"0.6.0",build:98),policy:p,os:os15,allowQuarantined:true),.available)
  XCTAssertEqual(UpdateDecision.evaluate(manifest(version:"0.7.1",build:100),installed:.init(version:"0.6.0",build:98),policy:p,os:os15),.available,"a newer build is offered again")
  p=UpdatePolicy();p.see(101)
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"0.6.0",build:98),policy:p,os:os15),.staleFeed(101),"replayed older manifest")
  p.see(50);XCTAssertEqual(p.highestSeenBuild,101)
 }
 func testHelperPair(){
  let h=manifest().helpers.pair
  XCTAssertTrue(h.isValid)
  XCTAssertFalse(HelperPair(trace:"x",agent:h.agent).isValid)
 }
}

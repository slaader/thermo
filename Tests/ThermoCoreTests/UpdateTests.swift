import XCTest
import CryptoKit
@testable import ThermoCore

final class UpdateTests:XCTestCase {
 let key=Curve25519.Signing.PrivateKey()
 var trusted:[String]{[key.publicKey.rawRepresentation.base64EncodedString()]}
 func manifest(channel:String="stable",version:String="0.7.0",build:Int=99,size:Int64=5,sha:String=String(repeating:"a",count:64))->UpdateManifest{
  UpdateManifest(channel:channel,version:version,build:build,minimumOS:"15.0",url:"Thermo-0.7.0-99.zip",sha256:sha,size:size,
   helpers:.init(traceSha256:String(repeating:"1",count:64),agentSha256:String(repeating:"2",count:64)),notes:"CLI",publishedAt:"2026-11-07T20:00:00Z")
 }
 func encoded(_ m:UpdateManifest)->Data{let e=JSONEncoder();e.outputFormatting=[.sortedKeys,.prettyPrinted];return try! e.encode(m)}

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
  bad=m;bad.version="0.7.0-beta.1";XCTAssertThrowsError(try bad.validate(),"prerelease on stable")
  bad.channel="beta";XCTAssertNoThrow(try bad.validate())
  bad=m;bad.channel="nightly";XCTAssertThrowsError(try bad.validate())
  bad=m;bad.sha256="ABC";XCTAssertThrowsError(try bad.validate())
  bad=m;bad.size=0;XCTAssertThrowsError(try bad.validate())
  bad=m;bad.schema=2;XCTAssertThrowsError(try bad.validate())
  bad=m;bad.minimumOS="fifteen";XCTAssertThrowsError(try bad.validate())
  XCTAssertThrowsError(try UpdateManifest.decode(Data("{}".utf8)))
  XCTAssertThrowsError(try UpdateManifest.decode(Data(repeating:32,count:UpdateManifest.maxBytes+1)))
 }
 func testManifestIgnoresUnknownFields()throws{
  var o=try JSONSerialization.jsonObject(with:encoded(manifest())) as! [String:Any];o["futureField"]=1
  XCTAssertEqual(try UpdateManifest.decode(JSONSerialization.data(withJSONObject:o)).build,99)
 }

 // MARK: signature
 func testSignatureGoodKey()throws{
  let bytes=encoded(manifest()),sig=try UpdateSignature.sign(manifest:bytes,privateKey:key)
  XCTAssertEqual(try UpdateSignature.open(manifest:bytes,signature:sig,trustedKeys:trusted).build,99)
  // Rotation: any configured key may verify.
  let other=Curve25519.Signing.PrivateKey().publicKey.rawRepresentation.base64EncodedString()
  XCTAssertNoThrow(try UpdateSignature.verify(manifest:bytes,signature:sig,trustedKeys:[other]+trusted))
 }
 func testSignatureWrongKey()throws{
  let bytes=encoded(manifest()),sig=try UpdateSignature.sign(manifest:bytes,privateKey:Curve25519.Signing.PrivateKey())
  XCTAssertThrowsError(try UpdateSignature.verify(manifest:bytes,signature:sig,trustedKeys:trusted)){XCTAssertEqual($0 as? UpdateError,.badSignature)}
  XCTAssertThrowsError(try UpdateSignature.verify(manifest:bytes,signature:sig,trustedKeys:[])){XCTAssertEqual($0 as? UpdateError,.noTrustedKey)}
  XCTAssertThrowsError(try UpdateSignature.verify(manifest:bytes,signature:sig,trustedKeys:["not base64"])){XCTAssertEqual($0 as? UpdateError,.noTrustedKey)}
 }
 func testSignatureTamperedManifest()throws{
  let bytes=encoded(manifest()),sig=try UpdateSignature.sign(manifest:bytes,privateKey:key)
  var tampered=manifest();tampered.sha256=String(repeating:"b",count:64)
  XCTAssertThrowsError(try UpdateSignature.open(manifest:encoded(tampered),signature:sig,trustedKeys:trusted)){XCTAssertEqual($0 as? UpdateError,.badSignature)}
  // Byte-level: even whitespace changes break the signature (exact bytes are signed).
  XCTAssertThrowsError(try UpdateSignature.verify(manifest:bytes+Data([10]),signature:sig,trustedKeys:trusted))
  XCTAssertThrowsError(try UpdateSignature.verify(manifest:bytes,signature:Data("garbage".utf8),trustedKeys:trusted))
  var flipped=Data(base64Encoded:String(data:sig,encoding:.utf8)!.trimmingCharacters(in:.whitespacesAndNewlines))!;flipped[0]^=1
  XCTAssertThrowsError(try UpdateSignature.verify(manifest:bytes,signature:Data(flipped.base64EncodedString().utf8),trustedKeys:trusted))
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
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"0.6.0",build:98),channel:.stable,os:os15),.available)
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"0.7.0",build:99),channel:.stable,os:os15),.upToDate)
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"0.8.0",build:120),channel:.stable,os:os15),.downgradeRefused)
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"0.9.0",build:90),channel:.stable,os:os15),.inconsistentVersion)
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"0.6.0",build:98),channel:.beta,os:os15),.wrongChannel)
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"0.6.0",build:98),channel:.stable,os:.init(majorVersion:14,minorVersion:7,patchVersion:0)),.requiresNewerOS("15.0"))
  // Pre-semver installs (e.g. "0.5.2" build 96) and unparsable versions still update by build.
  XCTAssertEqual(UpdateDecision.evaluate(m,installed:.init(version:"dev",build:96),channel:.stable,os:os15),.available)
  let beta=manifest(channel:"beta",version:"0.8.0-beta.1",build:100)
  XCTAssertEqual(UpdateDecision.evaluate(beta,installed:.init(version:"0.7.0",build:99),channel:.beta,os:os15),.available)
  XCTAssertEqual(UpdateDecision.evaluate(beta,installed:.init(version:"0.7.0",build:99),channel:.stable,os:os15),.wrongChannel)
 }
 func testHelperDecision(){
  let h=manifest().helpers
  XCTAssertEqual(HelperPlan.decide(manifest:h,installedTrace:h.traceSha256,installedAgent:h.agentSha256),.unchanged)
  XCTAssertEqual(HelperPlan.decide(manifest:h,installedTrace:String(repeating:"f",count:64),installedAgent:h.agentSha256),.rootStepRequired(trace:true,agent:false))
  XCTAssertEqual(HelperPlan.decide(manifest:h,installedTrace:h.traceSha256,installedAgent:nil),.rootStepRequired(trace:false,agent:true))
  XCTAssertEqual(HelperPlan.decide(manifest:h,installedTrace:nil,installedAgent:nil),.rootStepRequired(trace:true,agent:true))
 }
}

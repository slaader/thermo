import XCTest
@testable import ThermoCore

final class RemoteUpdateTests:XCTestCase {
 func testUpdateIsAValidRequestAndCarriesNothingButItsNonce()throws{
  var r=Subscription();r.type="update";r.nonce="n1";r.cadenceMS=0
  try r.validate()
  let object=try JSONSerialization.jsonObject(with:JSONEncoder().encode(r)) as! [String:Any]
  // No field of the request can name a version, a feed or a key.
  XCTAssertEqual(Set(object.keys),["major","minor","type","cadenceMS","windowSeconds","nonce"])
  r.type="install";XCTAssertThrowsError(try r.validate())
 }
 func testOnlyBuildsThatKnowTheRequestAreAsked(){
  XCTAssertEqual(RemoteUpdate.supported(build:112),false)   // 0.13.0 drops the connection on "update"
  XCTAssertEqual(RemoteUpdate.supported(build:RemoteUpdate.minimumBuild),true)
  XCTAssertEqual(RemoteUpdate.supported(build:400),true)
  XCTAssertNil(RemoteUpdate.supported(build:nil))
 }
 func testThrottleAllowsOneRequestPerInterval(){
  var t=RemoteUpdate.Throttle()
  XCTAssertTrue(t.allow(now:100));XCTAssertFalse(t.allow(now:101));XCTAssertFalse(t.allow(now:100+RemoteUpdate.minimumInterval-0.1))
  XCTAssertTrue(t.allow(now:100+RemoteUpdate.minimumInterval))
  // A refused request does not push the next allowed one further away.
  XCTAssertFalse(t.allow(now:125));XCTAssertTrue(t.allow(now:100+2*RemoteUpdate.minimumInterval))
  // A clock that went backwards must not block for ever.
  XCTAssertTrue(t.allow(now:5))
 }
 func testReplyRoundTripAndBounds()throws{
  let r=UpdateReply(state:.started,installedVersion:"0.14.0",installedBuild:113,offered:"0.14.1 (build 114)")
  try r.validate()
  let back=try JSONDecoder().decode(UpdateReply.self,from:JSONEncoder().encode(r));XCTAssertEqual(back,r);XCTAssertEqual(back.known,.started)
  // Text is cut when built, so a long reason from the updater still validates.
  let long=UpdateReply(state:.failed,message:String(repeating:"x",count:5000));XCTAssertEqual(long.message?.count,300);try long.validate()
  var bad=r;bad.installedBuild = -1;XCTAssertThrowsError(try bad.validate())
  bad=r;bad.message="line\nbreak";XCTAssertThrowsError(try bad.validate())
  bad=r;bad.state="";XCTAssertThrowsError(try bad.validate())
  bad=r;bad.offered=String(repeating:"x",count:200);XCTAssertThrowsError(try bad.validate())
 }
 func testReplyFromANewerThermoWithAnUnknownStateStillDecodes()throws{
  let r=try JSONDecoder().decode(UpdateReply.self,from:Data(#"{"state":"scheduled","message":"tonight","extra":1}"#.utf8))
  try r.validate();XCTAssertNil(r.known)
  XCTAssertEqual(RemoteUpdate.summary(reply:r,supported:true,english:true),"tonight")
 }
 func testServerMessageWithoutUpdateDecodesAsBefore()throws{
  let m=try JSONDecoder().decode(ServerMessage.self,from:Data(#"{"major":1,"type":"pong","nonce":"a"}"#.utf8));XCTAssertNil(m.update)
  var reply=ServerMessage(type:"update",nonce:"n");reply.update=UpdateReply(state:.upToDate,installedVersion:"0.14.0",installedBuild:113)
  let back=try JSONDecoder().decode(ServerMessage.self,from:JSONEncoder().encode(reply));XCTAssertEqual(back.update?.known,.upToDate);XCTAssertEqual(back.nonce,"n")
 }
 func testSummaryLines(){
  func line(_ r:UpdateReply?,_ supported:Bool? = true,en:Bool=true)->String{RemoteUpdate.summary(reply:r,supported:supported,english:en)}
  XCTAssertEqual(line(UpdateReply(state:.started,offered:"0.14.1 (build 114)")),"updating to 0.14.1 (build 114)")
  XCTAssertEqual(line(UpdateReply(state:.upToDate,installedVersion:"0.14.0",installedBuild:113)),"up to date — 0.14.0 (build 113)")
  XCTAssertEqual(line(UpdateReply(state:.upToDate,installedVersion:"0.14.0",installedBuild:113),en:false),"aktuální — 0.14.0 (build 113)")
  XCTAssertTrue(line(nil).hasPrefix("no answer"))
  // A Mac known to be too old is never reported as merely unreachable.
  XCTAssertTrue(line(nil,false).contains("older than 0.14"));XCTAssertTrue(line(UpdateReply(state:.upToDate),false).contains("older than 0.14"))
  XCTAssertTrue(line(nil,nil).hasPrefix("no answer"))
  XCTAssertEqual(line(UpdateReply(state:.refused,message:"quarantined")),"not installed: quarantined")
  XCTAssertEqual(line(UpdateReply(state:.failed,message:"feed unreachable")),"check failed: feed unreachable")
  for state in UpdateReply.State.allCases{XCTAssertFalse(line(UpdateReply(state:state)).isEmpty);XCTAssertFalse(line(UpdateReply(state:state),en:false).isEmpty)}
 }
}

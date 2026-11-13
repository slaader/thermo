import XCTest
@testable import ThermoCore

final class RemoteProcessControlTests:XCTestCase {
 private let birth:UInt64=1_763_000_000_123_456
 private func request(_ pid:Int=4242,_ action:ProcessAction = .quit)->SignalRequest{SignalRequest(pid:pid,birth:birth,action:action)}
 private func target(start:UInt64?=nil,uid:UInt32?=501,name:String?="ChatGPT")->RemoteProcessControl.Target{RemoteProcessControl.Target(start:start ?? birth,uid:uid,name:name)}

 func testSignalIsAValidRequestOnlyWithItsTarget()throws{
  var r=Subscription();r.type="signal";r.nonce="n";r.cadenceMS=0;r.signal=request()
  try r.validate()
  let object=try JSONSerialization.jsonObject(with:JSONEncoder().encode(r)) as! [String:Any]
  XCTAssertEqual(Set(object.keys),["major","minor","type","cadenceMS","windowSeconds","nonce","signal"])
  r.signal=nil;XCTAssertThrowsError(try r.validate())
  // A target on any other request is invalid, so old request types cannot carry one.
  var u=Subscription();u.type="update";u.cadenceMS=0;u.signal=request();XCTAssertThrowsError(try u.validate())
 }
 func testRequestBounds(){
  XCTAssertNoThrow(try request().validate());XCTAssertNoThrow(try request(4242,.forceQuit).validate())
  // Suspend and resume stay local; PID 0/1 and unknown start times are never accepted.
  XCTAssertThrowsError(try request(4242,.suspend).validate());XCTAssertThrowsError(try request(4242,.resume).validate())
  XCTAssertThrowsError(try request(1).validate());XCTAssertThrowsError(try request(0).validate())
  XCTAssertThrowsError(try request(Int(Int32.max)+1).validate())
  XCTAssertThrowsError(try SignalRequest(pid:4242,birth:0,action:.quit).validate())
  XCTAssertThrowsError(try SignalRequest(pid:4242,birth:7|(1<<63),action:.quit).validate())
  var bad=request();bad.action="kill -9";XCTAssertThrowsError(try bad.validate())
 }
 func testTheAskedMacDecides(){
  func decide(_ r:SignalRequest,allowed:Bool=true,_ t:RemoteProcessControl.Target)->SignalReply.State?{RemoteProcessControl.decide(r,allowed:allowed,ownPID:100,ownUID:501,target:t)}
  XCTAssertNil(decide(request(),target()))
  XCTAssertNil(decide(request(4242,.forceQuit),target()))
  // Off by default: says nothing else about the process.
  XCTAssertEqual(decide(request(),allowed:false,target(start:0,uid:0,name:"launchd")),.disabled)
  XCTAssertEqual(decide(request(),target(start:birth+1)),.gone)                  // PID reused
  var none=target();none.start=nil;XCTAssertEqual(decide(request(),none),.gone)   // exited
  XCTAssertEqual(decide(request(),target(name:"WindowServer")),.refused)
  XCTAssertEqual(decide(request(100),target(name:"Thermo")),.refused)             // Thermo itself
  XCTAssertEqual(decide(request(),target(uid:0,name:"configd")),.notOwned)        // root: never remotely
  XCTAssertEqual(decide(request(),target(uid:nil)),.notOwned)
  XCTAssertEqual(decide(request(4242,.suspend),target()),.refused)
 }
 func testOnlyHostsWithTheHandlerAreAsked(){
  XCTAssertTrue(RemoteProcessControl.supported(platform:.mac,build:RemoteProcessControl.minimumBuild))
  XCTAssertFalse(RemoteProcessControl.supported(platform:.mac,build:118))          // 0.16 drops the connection
  XCTAssertFalse(RemoteProcessControl.supported(platform:.mac,build:nil))
  // Thermo for Windows answers from the first shared build that has the handler.
  XCTAssertEqual(RemoteProcessControl.minimumPortBuild,121)
  XCTAssertTrue(RemoteProcessControl.supported(platform:.windows,build:RemoteProcessControl.minimumPortBuild))
  XCTAssertTrue(RemoteProcessControl.supported(platform:.windows,build:500))
  XCTAssertFalse(RemoteProcessControl.supported(platform:.windows,build:120))      // 0.17.1 drops the connection
  XCTAssertFalse(RemoteProcessControl.supported(platform:.windows,build:nil))
  XCTAssertFalse(RemoteProcessControl.supported(platform:.linux,build:500))        // no handler yet
  XCTAssertFalse(RemoteProcessControl.supported(platform:.unknown,build:500))
  XCTAssertFalse(RemoteProcessControl.supported(platform:.other,build:500))
 }
 func testThrottle(){
  var t=RemoteProcessControl.Throttle()
  for i in 0..<RemoteProcessControl.Throttle.limit{XCTAssertTrue(t.allow(now:100+Double(i)*0.1))}
  XCTAssertFalse(t.allow(now:101))
  XCTAssertTrue(t.allow(now:100+RemoteProcessControl.Throttle.window+0.01))
  XCTAssertTrue(t.allow(now:3))   // a clock that went backwards does not block for ever
 }
 func testReplyBoundsAndUnknownStates()throws{
  try SignalReply(state:.sent,name:"ChatGPT").validate()
  XCTAssertThrowsError(try SignalReply(state:.failed,message:"a\nb").validate())
  let future=try JSONDecoder().decode(SignalReply.self,from:Data(#"{"state":"later","message":"newer Thermo"}"#.utf8))
  XCTAssertNil(future.known)
  XCTAssertEqual(RemoteProcessControl.summary(reply:future,action:.quit,host:"mini",process:"x",english:true),"newer Thermo")
  // An old ServerMessage without the field still decodes.
  let m=try JSONDecoder().decode(ServerMessage.self,from:Data(#"{"major":1,"type":"pong"}"#.utf8));XCTAssertNil(m.signal)
 }
 func testRepliesFromAWindowsHostAreWordedForWindows()throws{
  func s(_ st:SignalReply.State,_ en:Bool=true,_ p:HostPlatform = .windows)->String{RemoteProcessControl.summary(reply:SignalReply(state:st),action:.quit,host:"win",process:"notepad.exe (PID 4242)",english:en,platform:p)}
  XCTAssertEqual(s(.refused),"win does not quit notepad.exe (PID 4242): Windows needs it")
  XCTAssertEqual(s(.refused,false),"win neukončí notepad.exe (PID 4242): Windows ho potřebuje")
  XCTAssertEqual(s(.notOwned),"notepad.exe (PID 4242) on win belongs to another user or runs as administrator there; quit it on that computer")
  XCTAssertEqual(s(.notOwned,false),"notepad.exe (PID 4242) na win tam patří jinému uživateli nebo běží jako správce; ukonči ho přímo na tom počítači")
  XCTAssertEqual(s(.noWindow),"notepad.exe (PID 4242) on win has no window to close, so it was not quit; use Force Quit")
  XCTAssertEqual(s(.noWindow,false),"notepad.exe (PID 4242) na win nemá okno, které by šlo zavřít, takže nebyl ukončen; použij Vynutit ukončení")
  // What Thermo for Windows sends decodes as the known state.
  let reply=try JSONDecoder().decode(SignalReply.self,from:Data(#"{"state":"noWindow","name":"ping.exe","message":"ping.exe (PID 7) has no window to close"}"#.utf8))
  XCTAssertEqual(reply.known,.noWindow);try reply.validate()
  // Another non-Mac host says "that computer"; a Mac's wording is unchanged (the default platform).
  XCTAssertTrue(s(.notOwned,true,.linux).hasSuffix("quit it on that computer"))
  XCTAssertEqual(RemoteProcessControl.summary(reply:SignalReply(state:.refused),action:.quit,host:"mini",process:"x",english:true),"mini does not quit x: macOS needs it")
  XCTAssertEqual(RemoteProcessControl.summary(reply:SignalReply(state:.notOwned),action:.quit,host:"mini",process:"x",english:true),"x on mini belongs to another user there; quit it on that Mac")
 }
 func testSummaryLines(){
  func s(_ st:SignalReply.State?,_ a:ProcessAction = .quit)->String{RemoteProcessControl.summary(reply:st.map{SignalReply(state:$0)},action:a,host:"mini",process:"ChatGPT (PID 2523)",english:true)}
  XCTAssertEqual(s(.sent),"ChatGPT (PID 2523) on mini was asked to quit")
  XCTAssertEqual(s(.sent,.forceQuit),"ChatGPT (PID 2523) on mini was force quit")
  XCTAssertTrue(s(.disabled).contains("Let my other computers quit my processes here"))
  XCTAssertEqual(s(nil),"mini did not answer; ChatGPT (PID 2523) was not quit")
  for state in SignalReply.State.allCases{XCTAssertFalse(s(state).isEmpty)}
 }
}

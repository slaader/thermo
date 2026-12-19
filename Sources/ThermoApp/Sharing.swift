import Foundation
import AppKit
import Network
import Security
import CryptoKit
import Darwin
import ThermoCore
import SystemConfiguration

// All mutable transport state stays on ShareHub.queue. One in-flight packet plus
// one replaceable snapshot prevents a slow peer from retaining the source stream.
struct ShareConfig:Codable {
 var hostID=UUID().uuidString
 var enabled=false
 var clients:[String:String]=[:] // SHA256(token) -> label; plaintext tokens are never retained here.
 var peers:[PeerInvite]=[]
 /// Last sign-in or reconnect per token hash (Unix seconds), since 0.8; absent in older files.
 var tokenSeen:[String:Double]?
}
/// One account and the devices signed in with it, for Settings → Users & devices. Since 0.12.1 one extra
/// entry with `orphan` set collects tokens that belong to no account: a pairing file (0.7) or an
/// account that was removed.
struct AccountOverview {
 struct Device {
  let tokenHash:String;let label:String;let lastSeen:Double?
  let addresses:[String]   // remote addresses of its live connections; empty = not connected now
  var note:String?=nil     // why an orphan has no account
  var connected:Bool{!addresses.isEmpty}
 }
 let username:String
 let created:Double
 let devices:[Device]
 var orphan=false
}
// This app's semver and build (Info.plist), included in the "ready" reply since 0.7.0.
enum AppVersion {
 static let current:(version:String?,build:Int?)={let i=Bundle.main.infoDictionary ?? [:];return (i["CFBundleShortVersionString"] as? String,(i["CFBundleVersion"] as? String).flatMap(Int.init))}()
}
enum PrivateFiles {
 static let root=FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Application Support/Thermo/Sharing")
 static func prepare() throws {try FileManager.default.createDirectory(at:root,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700]);try FileManager.default.setAttributes([.posixPermissions:0o700],ofItemAtPath:root.path)}
 static func write(_ data:Data,to url:URL) throws {try data.write(to:url,options:.atomic);guard chmod(url.path,0o600)==0 else{throw ThermoCore.WireError.invalid}}
 static func load()->ShareConfig {
  let url=root.appendingPathComponent("config.json")
  guard FileManager.default.fileExists(atPath:url.path) else{return ShareConfig()}
  do{let data=try WidgetFiles.boundedRead(url);let c=try JSONDecoder().decode(ShareConfig.self,from:data)
   guard UUID(uuidString:c.hostID) != nil,c.clients.count<=32,(c.tokenSeen?.count ?? 0)<=64,(c.tokenSeen?.values.allSatisfy{$0.isFinite && $0>=0} ?? true),c.peers.count<=15,Set(c.peers.map(\.hostID)).count==c.peers.count,c.clients.allSatisfy({$0.key.count==64 && $0.key.allSatisfy{"abcdef0123456789".contains($0)} && $0.value.utf8.count<=256}) else{throw ThermoCore.WireError.invalid}
   for p in c.peers{try p.validate();guard p.hostID != c.hostID else{throw ThermoCore.WireError.invalid}}
   return c
  }catch{fputs("Thermo: konfigurace není platná; původní soubor zůstává zachován.\n",stderr);let cli=["--network-test","--export-invite","--import-invite","--enable-sharing","--sharing-info","--login-host","--login-test","--revoke-legacy-pairings","--ask-update"].contains{CommandLine.arguments.contains($0)} || ThermoCLI.active;if !cli{let alert=NSAlert();alert.messageText="Konfiguraci Thermo nelze načíst";alert.informativeText="Původní konfigurace zůstává zachována. Zkontrolujte soubor Library/Application Support/Thermo/Sharing/config.json.";alert.runModal()};exit(2)}
 }
 static var computerName:String{(SCDynamicStoreCopyComputerName(nil,nil) as String?) ?? "Mac"}
 static var localHostname:String{((SCDynamicStoreCopyLocalHostName(nil) as String?) ?? "localhost")+".local"}

 static func save(_ c:ShareConfig)throws {
  // Seen times live and die with their tokens, whichever path removed a token.
  var c=c;c.tokenSeen=c.tokenSeen?.filter{c.clients[$0.key] != nil};if c.tokenSeen?.isEmpty==true{c.tokenSeen=nil}
  try prepare();try write(JSONEncoder().encode(c),to:root.appendingPathComponent("config.json"))
 }
 // accounts.json has its own lock, so the CLI can manage accounts while the app runs.
 static var accountsURL:URL{root.appendingPathComponent("accounts.json")}
 static func loadAccounts()throws->AccountFile{
  guard FileManager.default.fileExists(atPath:accountsURL.path) else{return AccountFile()}
  let file=try JSONDecoder().decode(AccountFile.self,from:WidgetFiles.boundedRead(accountsURL));try file.validate();return file
 }
 static func updateAccounts(_ change:(inout AccountFile)throws->Void)throws{
  try prepare();let fd=open(root.appendingPathComponent("accounts.lock").path,O_CREAT|O_RDWR|O_NOFOLLOW,0o600);guard fd>=0 else{throw ThermoCore.WireError.invalid};defer{close(fd)}
  guard flock(fd,LOCK_EX)==0 else{throw ThermoCore.WireError.invalid}
  var file=try loadAccounts();try change(&file);try file.validate();try write(JSONEncoder().encode(file),to:accountsURL)
 }
 // Only touches accounts.json; a running app drops affected tokens within 15 s.
 static func setAccount(username:String,password:String)throws{
  guard AccountRules.validUsername(username),AccountRules.validPassword(password) else{throw ThermoCore.WireError.invalid}
  guard let record=AccountCrypto.record(username:username,password:password,salt:try random(16),created:Date().timeIntervalSince1970) else{throw ThermoCore.WireError.invalid}
  try updateAccounts{file in file.accounts.removeAll{$0.username==username};guard file.accounts.count<AccountFile.limit else{throw ThermoCore.WireError.oversized};file.accounts.append(record)}
 }
 static func removeAccount(_ username:String)throws->Bool{var found=false;try updateAccounts{file in found=file.accounts.contains{$0.username==username};file.accounts.removeAll{$0.username==username}};return found}
 static func random(_ n:Int)throws->Data {var data=Data(count:n);let result=data.withUnsafeMutableBytes{SecRandomCopyBytes(kSecRandomDefault,n,$0.baseAddress!)};guard result==errSecSuccess else{throw ThermoCore.WireError.invalid};return data}
 static func hash(_ data:Data)->String {SHA256.hash(data:data).map{String(format:"%02x",$0)}.joined()}
}
final class TLSIdentity {
 let identity:sec_identity_t
 let pin:String
 init()throws {
  try PrivateFiles.prepare()
  let folder=PrivateFiles.root.appendingPathComponent("identity-v4",isDirectory:true)
  if !FileManager.default.fileExists(atPath:folder.path){
   let temporary=PrivateFiles.root.appendingPathComponent("identity-stage-"+UUID().uuidString,isDirectory:true)
   try FileManager.default.createDirectory(at:temporary,withIntermediateDirectories:false,attributes:[.posixPermissions:0o700])
   defer{try? FileManager.default.removeItem(at:temporary)}
   let key=temporary.appendingPathComponent("key.pem"),cert=temporary.appendingPathComponent("cert.der")
   let oldKey=PrivateFiles.root.appendingPathComponent("tls-key-v3.pem"),oldCert=PrivateFiles.root.appendingPathComponent("tls-cert-v3.der")
   if FileManager.default.fileExists(atPath:oldKey.path),FileManager.default.fileExists(atPath:oldCert.path){try FileManager.default.copyItem(at:oldKey,to:key);try FileManager.default.copyItem(at:oldCert,to:cert)}else{
    let p=Process();p.executableURL=URL(fileURLWithPath:"/usr/bin/openssl");p.arguments=["req","-x509","-newkey","ec","-pkeyopt","ec_paramgen_curve:prime256v1","-pkeyopt","ec_param_enc:named_curve","-nodes","-keyout",key.path,"-out",cert.path,"-outform","DER","-days","3650","-subj","/CN=Thermo Local Host"];p.standardOutput=FileHandle.nullDevice;p.standardError=FileHandle.nullDevice;try p.run();p.waitUntilExit();guard p.terminationStatus==0 else{throw ThermoCore.WireError.invalid}
   }
   for file in [key,cert]{guard chmod(file.path,0o600)==0 else{throw ThermoCore.WireError.invalid}}
   try FileManager.default.moveItem(at:temporary,to:folder)
  }
  let keyFile=folder.appendingPathComponent("key.pem"),certFile=folder.appendingPathComponent("cert.der")
  for f in [keyFile,certFile]{guard chmod(f.path,0o600)==0 else{throw ThermoCore.WireError.invalid}}
  // Public in-memory identity API avoids keychain writes and an observed
  // SecPKCS12Import crash with LibreSSL EC PKCS12 on macOS27.2.
  let pem=try String(contentsOf:keyFile,encoding:.utf8)
  let raw=try P256.Signing.PrivateKey(pemRepresentation:pem).x963Representation
  var error:Unmanaged<CFError>?
  guard let key=SecKeyCreateWithData(raw as CFData,[kSecAttrKeyType as String:kSecAttrKeyTypeECSECPrimeRandom,kSecAttrKeyClass as String:kSecAttrKeyClassPrivate,kSecAttrKeySizeInBits as String:256] as CFDictionary,&error),let cert=SecCertificateCreateWithData(nil,try Data(contentsOf:certFile) as CFData),SecCertificateCopyKey(cert) != nil,let own=SecKeyCopyPublicKey(key),let theirs=SecCertificateCopyKey(cert),let a=SecKeyCopyExternalRepresentation(own,nil),let b=SecKeyCopyExternalRepresentation(theirs,nil),(a as Data)==(b as Data),let id=SecIdentityCreate(nil,cert,key),let wrapped=sec_identity_create(id) else{throw ThermoCore.WireError.invalid}
  identity=wrapped;pin=PrivateFiles.hash(SecCertificateCopyData(cert) as Data)
 }
}
struct ShareSelection:Equatable {var owners:[OwnerIdentity]=[]}
final class ShareHub {
 let queue=DispatchQueue(label:"cz.thermo.sharing",qos:.utility,autoreleaseFrequency:.workItem)
 private var config:ShareConfig
 private var tls:TLSIdentity?
 private var listener:NWListener?
 private var listenerGeneration=0,listenerRetry=2.0
 private var sessions:[UUID:ServerPeer]=[:]
 private var failures:[String:(Int,Double)]=[:]
 private let loginQueue=DispatchQueue(label:"cz.thermo.login",qos:.utility,attributes:.concurrent)
 private var throttle=LoginThrottle(),loginsInFlight=0
 private var sweep:DispatchSourceTimer?
 /// Precise last-seen times; config.tokenSeen is persisted at most once a minute per token.
 private var seen:[String:Double]=[:]
 /// Address each token last signed in or reconnected from, since this app started (not persisted).
 private var tokenAddress:[String:String]=[:]
 fileprivate var lastSnapshot:SharedSnapshot?
 var onSelection:((ShareSelection)->Void)?
 var onDemand:((_ fast:Bool,_ snapshots:Bool,_ enabled:Bool)->Void)?
 var history:((Int,@escaping(CoreHistory)->Void)->Void)?
 var samples:((ReadingCursor?,Int,@escaping(SamplesReply)->Void)->Void)?
 var minutes:((Double?,Int,@escaping(MinutesReply)->Void)->Void)?
 var disks:((@escaping(DisksReply)->Void)->Void)?
 /// "update" from an authorised Mac: run this Mac's own update (called on `queue`).
 var update:((@escaping(UpdateReply)->Void)->Void)?
 fileprivate var updateThrottle=RemoteUpdate.Throttle()
 /// "signal" from an authorised Mac (since 0.17): quit or force quit one process here, if allowed
 /// (called on `queue`; the app decides on main, see AppDelegate.remoteSignal).
 var signal:((SignalRequest,@escaping(SignalReply)->Void)->Void)?
 fileprivate var signalThrottle=RemoteProcessControl.Throttle()
 var onStatus:((String)->Void)?
 init(config:ShareConfig){self.config=config}
  func start(){queue.async{[self] in
  guard config.enabled,listener==nil else{return}
  do{
   let identity=try TLSIdentity();tls=identity
   let options=NWProtocolTLS.Options();sec_protocol_options_set_min_tls_protocol_version(options.securityProtocolOptions,.TLSv13)
   sec_protocol_options_set_local_identity(options.securityProtocolOptions,identity.identity)
   let tcp=NWProtocolTCP.Options();tcp.enableKeepalive=true;tcp.keepaliveIdle=20;tcp.keepaliveInterval=5;tcp.keepaliveCount=3
   let parameters=NWParameters(tls:options,tcp:tcp);parameters.includePeerToPeer=false
   let l=try NWListener(using:parameters,on:49286);listener=l;listenerGeneration+=1;let attempt=listenerGeneration
   l.newConnectionHandler={[weak self] c in self?.accept(c)}
   l.stateUpdateHandler={[weak self] s in guard let self,attempt==listenerGeneration else{return};switch s{case .ready:listenerRetry=2;status("Sdílení · port 49286");case .failed,.waiting:retryListener(attempt);default:break}}
   l.start(queue:queue)
   if sweep==nil{let t=DispatchSource.makeTimerSource(queue:queue);t.schedule(deadline:.now()+15,repeating:15);t.setEventHandler{[weak self] in self?.sweepAccounts()};sweep=t;t.resume()}
  }catch{listenerGeneration+=1;retryListener(listenerGeneration)}
 }}
 private func retryListener(_ attempt:Int){
  guard attempt==listenerGeneration else{return};listenerGeneration+=1;let retry=listenerGeneration;listener?.cancel();listener=nil;status("Sdílení: opakuji připojení…");let delay=listenerRetry;listenerRetry=min(60,listenerRetry*2)
  queue.asyncAfter(deadline:.now()+delay){[weak self] in guard let self,config.enabled,listenerGeneration==retry else{return};start()}
 }
 private func status(_ value:String){DispatchQueue.main.async{[weak self] in self?.onStatus?(value)}}
 func stop(){queue.sync{listenerGeneration+=1;listener?.cancel();listener=nil;for c in Array(sessions.values){c.close()};sessions.removeAll()}}
 func setEnabled(_ enabled:Bool){queue.async{[self] in config.enabled=enabled;try? PrivateFiles.save(config);if enabled{start()}else{listenerGeneration+=1;listener?.cancel();listener=nil;for c in Array(sessions.values){c.close()};sessions.removeAll();updateSelections();status("Sdílení vypnuté")}}}
 func revokeAll(){queue.async{[self] in config.clients=[:];try? PrivateFiles.save(config);for c in sessions.values{c.close()};sessions.removeAll();updateSelections()}}
 static func local(_ endpoint:NWEndpoint)->Bool {
  guard case let .hostPort(host,_)=endpoint else{return false}
  let text=String(describing:host).split(separator:"%")[0].lowercased()
  if text=="::1" || text.hasPrefix("fe80:") || text.hasPrefix("fc") || text.hasPrefix("fd"){return true}
  let p=text.split(separator:".").compactMap{Int($0)}
  return p.count==4 && p.allSatisfy{(0...255).contains($0)} && (p[0]==10 || p[0]==127 || (p[0]==192 && p[1]==168) || (p[0]==172 && (16...31).contains(p[1])) || (p[0]==169 && p[1]==254))
 }
 fileprivate static func address(_ endpoint:NWEndpoint)->String{if case let .hostPort(host,_)=endpoint{return String(describing:host)};return "unknown"}
 private func accept(_ c:NWConnection){
  let address=Self.address(c.endpoint),now=ContinuousTime.now
  failures=failures.filter{now-$0.value.1<60}
  guard Self.local(c.endpoint),sessions.values.filter({!$0.authenticated}).count<4,sessions.count<12,(failures[address]?.0 ?? 0)<5 else{c.cancel();return}
  let peer=ServerPeer(c,hub:self);sessions[peer.id]=peer;peer.start()
 }
 // Login: PBKDF2 runs off the sharing queue; at most two derivations at once.
 fileprivate func login(_ peer:ServerPeer,username:String,password:String,label:String){
  let now=ContinuousTime.now,address=Self.address(peer.connection.endpoint)
  guard config.enabled,loginsInFlight<2,!throttle.blocked("u:"+username,now:now),!throttle.blocked("a:"+address,now:now),sessions.values.filter(\.authenticated).count<8 else{peer.deny();return}
  loginsInFlight+=1
  loginQueue.async{[weak self,weak peer] in
   let record=(try? PrivateFiles.loadAccounts())?.record(username)
   let ok=AccountCrypto.verify(password:password,record:record)
   self?.queue.async{[weak self,weak peer] in
    guard let self else{return};loginsInFlight-=1
    guard let peer,!peer.isClosed else{return}
    finishLogin(peer,record:ok ? record:nil,username:username,label:label,address:address)
   }
  }
 }
 private func finishLogin(_ peer:ServerPeer,record:AccountRecord?,username:String,label:String,address:String){
  let now=ContinuousTime.now
  guard let record else{throttle.failed("u:"+username,now:now);throttle.failed("a:"+address,now:now);peer.deny();return}
  throttle.succeeded("u:"+username);throttle.succeeded("a:"+address)
  do{
   // Signing in again replaces this consumer's older token of the same account and label. Tokens of
   // that label in use from other addresses stay (AccountRules.replacedTokens): until 0.12.1 two Home
   // Hubs sharing one label replaced each other's token on every poll.
   let tag=AccountRules.tokenTag(record,label:label),secret=try PrivateFiles.random(32),key=PrivateFiles.hash(secret)
   let sameLabel=config.clients.filter{$0.value==tag}.map{AccountRules.TokenUse(hash:$0.key,address:tokenAddress[$0.key],lastSeen:seen[$0.key] ?? config.tokenSeen?[$0.key] ?? 0)}
   let replaced=AccountRules.replacedTokens(sameLabel,signingInFrom:address)
   var next=config;for k in replaced{next.clients.removeValue(forKey:k)};guard next.clients.count<32 else{throw ThermoCore.WireError.oversized}
   next.clients[key]=tag;let now=Date().timeIntervalSince1970;var times=next.tokenSeen ?? [:];times[key]=now;next.tokenSeen=times
   try PrivateFiles.save(next);config=next
   seen[key]=now;tokenAddress[key]=address
   seen=seen.filter{config.clients[$0.key] != nil};tokenAddress=tokenAddress.filter{config.clients[$0.key] != nil}
   for other in Array(sessions.values) where other.id != peer.id && replaced.contains(other.tokenHash){other.close()}
   peer.loggedIn(tokenHash:key,token:secret.base64EncodedString(),hostID:config.hostID,name:PrivateFiles.computerName)
   updateSelections()
  }catch{peer.deny()}
 }
 // Drops tokens whose account was removed or re-created (password change), including via CLI.
 private func sweepAccounts(){
  guard let file=try? PrivateFiles.loadAccounts() else{return}
  let stale=Set(config.clients.compactMap{key,tag->String? in guard let t=AccountRules.parseTag(tag) else{return nil};return file.record(t.username)?.stamp==t.stamp ? nil:key})
  guard !stale.isEmpty else{return}
  var next=config;for k in stale{next.clients.removeValue(forKey:k)};do{try PrivateFiles.save(next);config=next}catch{return}
  for s in Array(sessions.values) where stale.contains(s.tokenHash){s.close()}
  updateSelections()
 }
 func accountNames()->[String]{((try? PrivateFiles.loadAccounts())?.accounts.map(\.username) ?? []).sorted()}
 // Adding an existing name changes its password and signs out its consumers. Call off the main thread.
 func setAccount(username:String,password:String)throws{try PrivateFiles.setAccount(username:username,password:password);queue.sync{sweepAccounts()}}
 func removeAccount(_ username:String)throws{_ = try PrivateFiles.removeAccount(username);queue.sync{sweepAccounts()}}
 func localPin()throws->String{try queue.sync{if let tls{return tls.pin};let identity=try TLSIdentity();tls=identity;return identity.pin}}
 fileprivate enum TokenCheck{case accepted,unknown,busy}
 fileprivate func authenticate(_ token:String,address:String)->TokenCheck{
  sweepAccounts()
  guard let data=Data(base64Encoded:token),data.count==32 else{return .unknown}
  let hash=PrivateFiles.hash(data),h=Array(hash.utf8)
  // Compare all configured hashes, without early exit on a matching byte/pair.
  var match:UInt8=0
  for candidate in config.clients.keys{let b=Array(candidate.utf8);var diff:UInt8=UInt8(truncatingIfNeeded:b.count ^ h.count);for i in h.indices{diff |= h[i] ^ (i<b.count ? b[i]:0)};match |= diff==0 ? 1:0}
  guard match != 0 else{return .unknown}
  // A valid token over the session limit is not a revoked one: that client retries, it must not be
  // told "denied" (a Thermo peer then stays signed out until its app restarts).
  guard sessions.values.filter(\.authenticated).count<8 else{return .busy}
  touch(hash);tokenAddress[hash]=address
  return .accepted
 }
 private func touch(_ hash:String){
  let now=Date().timeIntervalSince1970;seen[hash]=now
  guard now-(config.tokenSeen?[hash] ?? 0)>=60 else{return}
  var next=config;var times=next.tokenSeen ?? [:];times[hash]=now;next.tokenSeen=times
  if (try? PrivateFiles.save(next)) != nil{config=next}
 }
 /// Accounts with their devices (token labels), last-seen times and live connections. Main-thread callback.
 func accountsOverview(_ done:@escaping ([AccountOverview],Int)->Void){
  queue.async{[self] in
   let file=(try? PrivateFiles.loadAccounts()) ?? AccountFile()
   var live:[String:[String]]=[:]
   for s in sessions.values where s.authenticated{live[s.tokenHash,default:[]].append(Self.address(s.connection.endpoint))}
   func device(_ key:String,_ label:String,note:String?=nil)->AccountOverview.Device{AccountOverview.Device(tokenHash:key,label:label,lastSeen:seen[key] ?? config.tokenSeen?[key],addresses:Array(Set(live[key] ?? [])).sorted(),note:note)}
   var claimed=Set<String>()
   var list=file.accounts.sorted{$0.username<$1.username}.map{a in
    AccountOverview(username:a.username,created:a.created,devices:config.clients.compactMap{key,tag->AccountOverview.Device? in
     guard let t=AccountRules.parseTag(tag),t.username==a.username,t.stamp==a.stamp else{return nil}
     claimed.insert(key);return device(key,t.label)
    }.sorted{$0.label<$1.label})
   }
   let orphans=config.clients.filter{!claimed.contains($0.key)}.map{key,tag->AccountOverview.Device in
    if let t=AccountRules.parseTag(tag){return device(key,t.label,note:"removed:"+t.username)}
    return device(key,tag,note:"pairing")
   }.sorted{$0.label<$1.label}
   if !orphans.isEmpty{list.append(AccountOverview(username:"",created:0,devices:orphans,orphan:true))}
   let connections=sessions.values.filter(\.authenticated).count
   DispatchQueue.main.async{done(list,connections)}
  }
 }
 /// Signs out one device: drops its token and ends its connections. The account and other devices stay.
 func revokeToken(_ hash:String,_ done:@escaping (Bool)->Void){
  queue.async{[self] in
   guard config.clients[hash] != nil else{DispatchQueue.main.async{done(false)};return}
   var next=config;next.clients.removeValue(forKey:hash);seen.removeValue(forKey:hash)
   let ok=(try? PrivateFiles.save(next)) != nil
   if ok{config=next;for s in Array(sessions.values) where s.tokenHash==hash{s.close()};updateSelections()}
   DispatchQueue.main.async{done(ok)}
  }
 }
 fileprivate func removed(_ p:ServerPeer,failed:Bool){sessions.removeValue(forKey:p.id);if failed{let key=Self.address(p.connection.endpoint);let now=ContinuousTime.now;failures=failures.filter{now-$0.value.1<60};if failures[key] != nil || failures.count<256{failures[key]=((failures[key]?.0 ?? 0)+1,ContinuousTime.now)}};updateSelections()}
 fileprivate func updateSelections(){
  let active=sessions.values.filter(\.authenticated)
  onDemand?(active.contains{$0.subscription.cadenceMS==250},active.contains{$0.subscription.cadenceMS>0},config.enabled)
  onSelection?(ShareSelection(owners:Array(Set(active.compactMap(\.subscription.selection)))))
 }
 func publish(_ value:SharedSnapshot){queue.async{[self] in
  lastSnapshot=value
  let active=sessions.values.filter{$0.authenticated && $0.due(now:ContinuousTime.now)}
  guard !active.isEmpty,let payload=try? JSONEncoder().encode(ServerMessage(type:"snapshot",snapshot:value)),let packet=try? FrameCodec.packet(payload) else{return}
  for c in active{c.offer(packet)}
 }}
 func exportInvite(to url:URL,hostname:String,clientID:String?=nil)throws {try queue.sync{
  let identity:TLSIdentity
  if let existing=tls{identity=existing}else{identity=try TLSIdentity();tls=identity}
  let secret=try PrivateFiles.random(32)
  var c=config;if let clientID{guard UUID(uuidString:clientID) != nil else{throw ThermoCore.WireError.invalid};c.clients=c.clients.filter{$0.value != clientID}};guard c.clients.count<32 else{throw ThermoCore.WireError.oversized}
  c.clients[PrivateFiles.hash(secret)]=clientID ?? ("Párování "+Date().formatted());c.enabled=true
  var invite=PeerInvite();invite.hostID=c.hostID;invite.name=PrivateFiles.computerName;invite.hostname=hostname;invite.pin=identity.pin;invite.token=secret.base64EncodedString();try invite.validate()
  try PrivateFiles.write(JSONEncoder().encode(invite),to:url);try PrivateFiles.save(c)
  config=c;start()
 }}
 func importPeer(_ invite:PeerInvite)throws->ShareConfig{try queue.sync{try invite.validate();guard invite.hostID != config.hostID,config.peers.contains(where:{$0.hostID==invite.hostID}) || config.peers.count<15 else{throw ThermoCore.WireError.invalid};var next=config;next.peers.removeAll{$0.hostID==invite.hostID};next.peers.append(invite);try PrivateFiles.save(next);config=next;return next}}
 func removePeer(_ id:String)throws->ShareConfig{try queue.sync{var next=config;next.peers.removeAll{$0.hostID==id};try PrivateFiles.save(next);config=next;return next}}
 fileprivate func revokeOwn(_ peer:ServerPeer){
  do{var next=config;next.clients.removeValue(forKey:peer.tokenHash);try PrivateFiles.save(next);config=next;peer.reply(ServerMessage(type:"revoked"));for other in Array(sessions.values) where other.id != peer.id && other.tokenHash==peer.tokenHash{other.close()};queue.asyncAfter(deadline:.now()+0.5){[weak peer] in peer?.close()}}
  catch{peer.reply(ServerMessage(type:"revoke-failed"))}
 }

}
private final class ServerPeer {
 let id=UUID(),connection:NWConnection
 unowned let hub:ShareHub
 var tokenHash=""
 var authenticated=false,loginPending=false,subscription=Subscription()
 private var lastReceived=ContinuousTime.now
 private var messageWindow=ContinuousTime.now,messageCount=0
 private var liveness:DispatchSourceTimer?
 private var codec=FrameCodec(),sending=false,pending:Data?,controls:[Data]=[],closed=false,sendGeneration=0,lastSend=0.0,lastHistory=0.0,lastPull=0.0
 init(_ c:NWConnection,hub:ShareHub){connection=c;self.hub=hub}
 func start(){let t=DispatchSource.makeTimerSource(queue:hub.queue);t.schedule(deadline:.now()+30,repeating:30);t.setEventHandler{[weak self] in guard let self,ContinuousTime.now-lastReceived>90 else{return};close()};liveness=t;t.resume();connection.stateUpdateHandler={[weak self] s in if case .failed=s{self?.close()}else if case .cancelled=s{self?.close()}};connection.start(queue:hub.queue);receive();hub.queue.asyncAfter(deadline:.now()+2){[weak self] in guard let self,!authenticated,!loginPending else{return};close(failed:true)};hub.queue.asyncAfter(deadline:.now()+15){[weak self] in guard let self,!authenticated else{return};close(failed:true)}}
 var isClosed:Bool{closed}
 func loggedIn(tokenHash:String,token:String,hostID:String,name:String){loginPending=false;self.tokenHash=tokenHash;authenticated=true;reply(ServerMessage(type:"token",serverContinuous:ContinuousTime.now,nonce:subscription.nonce,token:token,hostID:hostID,name:name))}
 // Same reply for unknown user, wrong password and lockout; the address failure counter also applies.
 func deny(){loginPending=false;reply(ServerMessage(type:"denied"));hub.queue.asyncAfter(deadline:.now()+0.3){[weak self] in self?.close(failed:true)}}
 func due(now:Double)->Bool{if subscription.cadenceMS==0{return false};if subscription.cadenceMS==250{return true};if now-lastSend>=Double(subscription.cadenceMS)/1000-1{lastSend=now;return true};return false}
 func receive(){guard !closed else{return};connection.receive(minimumIncompleteLength:1,maximumLength:65536){[weak self] data,_,done,error in
  guard let self,!closed else{return}
  do{if let data{for packet in try codec.append(data,maxLength:16384){guard !closed else{break};let request=try JSONDecoder().decode(Subscription.self,from:packet);try request.validate();try process(request)}}}catch{close(failed:!authenticated);return}
  if done || error != nil{close();return};receive()
 }}
 func process(_ r:Subscription)throws{lastReceived=ContinuousTime.now;if lastReceived-messageWindow>=1{messageWindow=lastReceived;messageCount=0};messageCount+=1;guard messageCount<=64 else{throw ThermoCore.WireError.oversized}
  if !authenticated,r.type=="login",!loginPending,let username=r.username,let password=r.password,let label=r.label{
   loginPending=true;subscription=r;subscription.username=nil;subscription.password=nil;subscription.label=nil
   hub.login(self,username:username,password:password,label:label);return
  }
  if !authenticated{
   guard !loginPending,r.type=="hello",let token=r.token,let raw=Data(base64Encoded:token),raw.count==32 else{throw ThermoCore.WireError.invalid}
   switch hub.authenticate(token,address:ShareHub.address(connection.endpoint)){
   case .accepted:break
   case .unknown:
    // A revoked token (password changed, account removed) is not an attack on this address: tell the
    // client to stop instead of letting its reconnects block every consumer from the same address.
    reply(ServerMessage(type:"denied",nonce:r.nonce));hub.queue.asyncAfter(deadline:.now()+0.3){[weak self] in self?.close()};return
   case .busy:close();return
   }
   tokenHash=PrivateFiles.hash(raw);authenticated=true;subscription=r;subscription.token=nil;var ready=ServerMessage(type:"ready",serverContinuous:ContinuousTime.now,nonce:r.nonce);ready.appVersion=AppVersion.current.version;ready.appBuild=AppVersion.current.build;reply(ready);hub.updateSelections();return
  }
  guard r.token==nil else{throw ThermoCore.WireError.invalid}
  switch r.type{
  case "subscribe":subscription=r;hub.updateSelections()
  case "ping":reply(ServerMessage(type:"pong",serverContinuous:ContinuousTime.now,nonce:r.nonce))
  case "history":
   guard let core=r.core,ContinuousTime.now-lastHistory>=1 else{return};lastHistory=ContinuousTime.now
   hub.history?(core){[weak self] history in guard let self else{return};hub.queue.async{[weak self] in guard let self,(try? history.validate(coreCount:hub.lastSnapshot?.host.cores ?? 64)) != nil else{return};reply(ServerMessage(type:"history",history:history))}}
  case "samples","minutes","disks":
   // Pull API, at most five requests per second per connection.
   let now=ContinuousTime.now;guard now-lastPull>=0.2 else{reply(ServerMessage(type:"busy",nonce:r.nonce));return};lastPull=now
   let nonce=r.nonce,send:(ServerMessage)->Void={[weak self] m in guard let self else{return};hub.queue.async{[weak self] in self?.reply(m)}}
   switch r.type{
   case "samples":guard let read=hub.samples else{throw ThermoCore.WireError.invalid};read(r.after,min(r.max ?? 300,600)){send(ServerMessage(type:"samples",nonce:nonce,samples:$0))}
   case "minutes":guard let read=hub.minutes else{throw ThermoCore.WireError.invalid};read(r.afterMinute,min(r.max ?? 720,720)){send(ServerMessage(type:"minutes",nonce:nonce,minutes:$0))}
   default:guard let read=hub.disks else{throw ThermoCore.WireError.invalid};read{send(ServerMessage(type:"disks",nonce:nonce,disks:$0))}
   }
  case "update":
   // Another of the user's Macs asks this one to update itself ("Update all Macs", since 0.14). The
   // request names nothing: UpdateMonitor checks this Mac's own feed with its own keys and rules.
   let nonce=r.nonce
   guard let run=hub.update,hub.updateThrottle.allow(now:ContinuousTime.now) else{var m=ServerMessage(type:"update",nonce:nonce);m.update=UpdateReply(state:.busy,installedVersion:AppVersion.current.version,installedBuild:AppVersion.current.build);reply(m);return}
   run{[weak self] result in guard let self else{return};hub.queue.async{[weak self] in var m=ServerMessage(type:"update",nonce:nonce);m.update=result;self?.reply(m)}}
  case "signal":
   // Another of the user's Macs asks to quit one process here (since 0.17). Off unless allowed in
   // Settings; the app re-checks the PID, start time, owner and protected names itself.
   let nonce=r.nonce
   guard let request=r.signal,let run=hub.signal,hub.signalThrottle.allow(now:ContinuousTime.now) else{var m=ServerMessage(type:"signal",nonce:nonce);m.signal=SignalReply(state:.busy);reply(m);return}
   run(request){[weak self] result in guard let self else{return};hub.queue.async{[weak self] in var m=ServerMessage(type:"signal",nonce:nonce);m.signal=result;self?.reply(m)}}
  case "revoke":hub.revokeOwn(self)
  case "bye":close()
  default:throw ThermoCore.WireError.invalid
  }
 }
 func reply(_ m:ServerMessage){guard let d=try? JSONEncoder().encode(m),let p=try? FrameCodec.packet(d) else{return};if sending{guard controls.count<4 else{close();return};controls.append(p)}else{offer(p)}}
 func offer(_ data:Data){guard !closed else{return};if sending{pending=data;return};sending=true;sendGeneration+=1;let generation=sendGeneration
  connection.send(content:data,completion:.contentProcessed{[weak self] error in guard let self,!closed else{return};sending=false;if error != nil{close();return};if !controls.isEmpty{offer(controls.removeFirst())}else if let next=pending{pending=nil;offer(next)}})
  hub.queue.asyncAfter(deadline:.now()+5){[weak self] in guard let self,sending,sendGeneration==generation else{return};close()}
 }
 func close(failed:Bool=false){guard !closed else{return};closed=true;liveness?.cancel();liveness=nil;connection.cancel();pending=nil;controls=[];hub.removed(self,failed:failed)}
}

final class RemotePeer {
 let invite:PeerInvite,queue:DispatchQueue
 var onSnapshot:((SharedSnapshot,Double)->Void)?,onHistory:((CoreHistory)->Void)?,onState:((String)->Void)?
 /// App version and build the host reported when the connection became ready (called on main).
 var onVersion:((String?,Int?)->Void)?
 private var revokeCompletion:((Bool)->Void)?
 private var pendingRequests:[String:(ServerMessage?)->Void]=[:]
 private let deliveryLock=NSLock()
 private var pendingDelivery:(SharedSnapshot,ClockReference)?
 private var deliveryScheduled=false
 private var lastClockUpdate=0.0
 private var lastPing=0.0,bestRTT=Double.infinity,lastHistory=0.0
 private var connection:NWConnection?,codec=FrameCodec(),guardSequence=SequenceGuard(),clock:ClockReference?,pingSent:(String,Double)?,latest:SharedSnapshot?,lastArrival=0.0
 private var timer:DispatchSourceTimer?,generation=0,retry=1.0,stopped=false,ready=false,started=0.0
 private var selection:OwnerIdentity?,cadence=30000,selectedCore:Int?,lastError=""
 init(_ invite:PeerInvite){self.invite=invite;queue=DispatchQueue(label:"cz.thermo.remote."+invite.hostID,qos:.utility,autoreleaseFrequency:.workItem)}
 func start(){queue.async{[self] in stopped=false;connect();let t=DispatchSource.makeTimerSource(queue:queue);t.schedule(deadline:.now()+1,repeating:1);t.setEventHandler{[weak self] in self?.tick()};timer=t;t.resume()}}
 func stop(){queue.async{[self] in failRequests();stopped=true;timer?.cancel();timer=nil;generation+=1;connection?.cancel();connection=nil}}
 func revoke(completion:@escaping(Bool)->Void){queue.async{[self] in guard ready else{DispatchQueue.main.async{completion(false)};return};revokeCompletion=completion;var r=Subscription();r.type="revoke";send(r);queue.asyncAfter(deadline:.now()+3){[weak self] in guard let self,let callback=revokeCompletion else{return};revokeCompletion=nil;DispatchQueue.main.async{callback(false)}}}}
 // One request ("samples", "minutes", "disks", "update", "signal"); done(nil) on timeout or disconnect. Called back on main.
 func request(_ request:Subscription,timeout:Double=10,_ done:@escaping(ServerMessage?)->Void){queue.async{[self] in
  guard ready else{DispatchQueue.main.async{done(nil)};return}
  var r=request;let nonce=UUID().uuidString;r.nonce=nonce;pendingRequests[nonce]=done;send(r)
  queue.asyncAfter(deadline:.now()+timeout){[weak self] in guard let self,let callback=pendingRequests.removeValue(forKey:nonce) else{return};DispatchQueue.main.async{callback(nil)}}
 }}
 private func failRequests(){let callbacks=pendingRequests.values;pendingRequests=[:];for callback in callbacks{DispatchQueue.main.async{callback(nil)}}}
 func subscribe(selection:OwnerIdentity?,active:Bool,core:Int?){queue.async{[self] in
  let nextCadence=active ? 250:30000
  guard self.selection != selection || cadence != nextCadence || selectedCore != core else{return}
  if cadence != nextCadence{started=ContinuousTime.now}
  self.selection=selection;cadence=nextCadence;selectedCore=core;lastHistory=0
  var r=Subscription();r.type="subscribe";r.selection=selection;r.cadenceMS=cadence;send(r);requestHistory()
 }}

 private func connect(){
  guard !stopped else{return};generation+=1;let g=generation;codec=FrameCodec();guardSequence=SequenceGuard();clock=nil;bestRTT = .infinity;pingSent=nil;latest=nil;lastArrival=0;ready=false;started=ContinuousTime.now;lastPing=started;lastError=""
  let options=NWProtocolTLS.Options();sec_protocol_options_set_min_tls_protocol_version(options.securityProtocolOptions,.TLSv13)
  let expected=invite.pin
  sec_protocol_options_set_verify_block(options.securityProtocolOptions,{_,trust,complete in
   let object=sec_trust_copy_ref(trust).takeRetainedValue()
   guard let cert=(SecTrustCopyCertificateChain(object) as? [SecCertificate])?.first else{complete(false);return}
   complete(PrivateFiles.hash(SecCertificateCopyData(cert) as Data)==expected)
  },queue)
  let c=NWConnection(host:NWEndpoint.Host(invite.hostname),port:NWEndpoint.Port(rawValue:UInt16(invite.port))!,using:Self.parameters(options));connection=c
  c.stateUpdateHandler={[weak self] state in guard let self,generation==g else{return};switch state{
   case .ready:var r=Subscription();r.token=invite.token;r.cadenceMS=cadence;r.selection=selection;r.nonce=UUID().uuidString;pingSent=(r.nonce!,ContinuousTime.now);send(r);receive(g)
   case .failed(let error):lastError=String(describing:error);disconnected(g)
   case .waiting(let error):lastError=String(describing:error);status("Připojování · "+lastError)
   default:break}}
  c.start(queue:queue);status("Připojování…")
  queue.asyncAfter(deadline:.now()+5){[weak self] in guard let self,generation==g,!ready else{return};disconnected(g)}
 }
 private func disconnected(_ g:Int){guard generation==g,!stopped else{return};failRequests();generation+=1;connection?.cancel();connection=nil;ready=false;status(lastError.isEmpty ? "Offline · zobrazen poslední vzorek":"Offline · "+lastError);let delay=retry;retry=min(30,retry*2);queue.asyncAfter(deadline:.now()+delay){[weak self] in self?.connect()}}
 private func status(_ text:String){DispatchQueue.main.async{[weak self] in self?.onState?(text)}}
 private func send(_ request:Subscription){guard ready || request.type=="hello" else{return};guard let c=connection,let data=try? JSONEncoder().encode(request),let packet=try? FrameCodec.packet(data) else{return};let g=generation;c.send(content:packet,completion:.contentProcessed{[weak self] error in if error != nil{self?.disconnected(g)}})}
 private func receive(_ g:Int){connection?.receive(minimumIncompleteLength:1,maximumLength:65536){[weak self] data,_,done,error in
  guard let self,generation==g else{return}
  do{if let data{for packet in try codec.append(data,maxLength:FrameCodec.maxFrame){let m=try JSONDecoder().decode(ServerMessage.self,from:packet);guard m.major==1 else{throw ThermoCore.WireError.version}
   switch m.type{
   case "ready","pong":guard let sent=pingSent,m.nonce==sent.0,let remote=m.serverContinuous,remote.isFinite,remote>=0 else{throw ThermoCore.WireError.invalid};let now=ContinuousTime.now,rtt=now-sent.1;if rtt<=bestRTT*1.5 || now-lastClockUpdate>=600{clock=ClockReference(sent:sent.1,received:now,remote:remote);bestRTT=now-lastClockUpdate>=600 ? rtt:min(bestRTT,rtt);lastClockUpdate=now};pingSent=nil;ready=true;retry=1;lastPing=now;status(cadence==250 ? "Živě · průměr 5 s":"Snímek pro widget · průměr 5 s")
    if m.type=="ready"{let version=m.appVersion,build=m.appBuild;DispatchQueue.main.async{[weak self] in self?.onVersion?(version,build)}}
   case "snapshot":guard ready,let s=m.snapshot,let clock else{throw ThermoCore.WireError.invalid};try s.validate(expectedHost:invite.hostID);try guardSequence.accept(session:s.session,sequence:s.sequence);latest=s;lastArrival=ContinuousTime.now;deliver(s,clock:clock)
   case "denied":
    // Token no longer accepted (password changed or account removed on that Mac). Do not retry.
    stopped=true;ready=false;timer?.cancel();timer=nil;failRequests();connection?.cancel()
    status(L.language=="en" ? "Signed out · add this host again with the current password":"Odhlášeno · přidej hostitele znovu s aktuálním heslem");return
   case "revoked","revoke-failed":let callback=revokeCompletion;revokeCompletion=nil;let success=m.type=="revoked";if success{stopped=true;ready=false;timer?.cancel();timer=nil;connection?.cancel()};DispatchQueue.main.async{callback?(success)}
   case "samples","minutes","disks","busy","update","signal":
    guard let nonce=m.nonce,let callback=pendingRequests.removeValue(forKey:nonce) else{continue}
    try m.samples?.validate();try m.minutes?.validate();try m.disks?.validate();try m.update?.validate();try m.signal?.validate();DispatchQueue.main.async{callback(m)}
   case "history":guard let h=m.history else{throw ThermoCore.WireError.invalid};guard let latest else{continue};try h.validate(coreCount:latest.host.cores);DispatchQueue.main.async{[weak self] in self?.onHistory?(h)}
   default:throw ThermoCore.WireError.invalid
   }
  }}}catch{lastError="Neplatná odpověď zdroje";if CommandLine.arguments.contains("--verbose"){fputs(String(describing:error)+"\n",stderr)};disconnected(g);return}
  if done || error != nil{disconnected(g)}else{receive(g)}
 }}
 private func deliver(_ snapshot:SharedSnapshot,clock:ClockReference){
  deliveryLock.lock();pendingDelivery=(snapshot,clock);if deliveryScheduled{deliveryLock.unlock();return};deliveryScheduled=true;deliveryLock.unlock()
  DispatchQueue.main.async{[weak self] in guard let self else{return};deliveryLock.lock();let next=pendingDelivery;pendingDelivery=nil;deliveryScheduled=false;deliveryLock.unlock();if let (s,c)=next{onSnapshot?(s,c.age(sampleRemote:s.sampleContinuous,now:ContinuousTime.now))}}
 }
 private static func parameters(_ options:NWProtocolTLS.Options)->NWParameters{let tcp=NWProtocolTCP.Options();tcp.enableKeepalive=true;tcp.keepaliveIdle=20;tcp.keepaliveInterval=5;tcp.keepaliveCount=3;return NWParameters(tls:options,tcp:tcp)}
 private func tick(){
  guard ready else{return};let now=ContinuousTime.now
  if let ping=pingSent,now-ping.1>10{lastError="Hostitel neodpovídá";disconnected(generation);return}
  if now-max(lastArrival,started)>(cadence==250 ? 5:75){lastError="Přenos se zastavil";disconnected(generation);return}
  if cadence==250,lastArrival>0,now-max(lastArrival,started)>2{status("Stará data · čekání na hostitele")}
  if pingSent==nil,now-lastPing>=30{var r=Subscription();r.type="ping";r.nonce=UUID().uuidString;pingSent=(r.nonce!,now);lastPing=now;send(r)}
  requestHistory()
 }
 private func requestHistory(){guard ready,let selectedCore,cadence==250,ContinuousTime.now-lastHistory>=10 else{return};lastHistory=ContinuousTime.now;var r=Subscription();r.type="history";r.core=selectedCore;send(r)}
}

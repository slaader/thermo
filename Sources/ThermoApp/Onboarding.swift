import AppKit
import Foundation
import CryptoKit
import ThermoCore
import Darwin
import IOKit

struct HostCredentials {
 var hostname:String,username:String,password:Data
 func validate()throws{
  let h=hostname.unicodeScalars;guard !hostname.isEmpty,hostname.utf8.count<=253,!hostname.hasPrefix("-"),h.allSatisfy({CharacterSet(charactersIn:"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.-:").contains($0)}),!username.isEmpty,username.utf8.count<=32,username.range(of:"^[a-z_][a-z0-9_.-]{0,31}$",options:.regularExpression) != nil,password.count<=1024,!password.contains(0),!password.contains(10),!password.contains(13) else{throw SetupError.input}
 }
}
enum SetupError:LocalizedError {
 case input,sameHost,platform,session,cancelled,hostKey,changedKey,connection,authentication,admin,install,invalidInvite,timeout
 var errorDescription:String?{let cs:String,en:String;switch self{
 case .input:cs="Zkontroluj název Macu a uživatelské jméno.";en="Check the Mac hostname and account name."
 case .sameHost:cs="Tento Mac už je přidaný jako lokální hostitel.";en="This Mac is already the local host."
 case .platform:cs="Hostitelem musí být Mac s Apple Silicon.";en="The host must be an Apple Silicon Mac."
 case .session:cs="Na cílovém Macu se nejprve přihlas k tomuto účtu.";en="Sign into this account on the target Mac first."
 case .cancelled:cs="Připojení bylo zrušeno.";en="Connection cancelled."
 case .hostKey:cs="Identitu Macu se nepodařilo ověřit.";en="Could not verify this Mac’s identity."
 case .changedKey:cs="SSH klíč Macu se změnil. Připojení bylo zastaveno.";en="This Mac’s SSH key changed. Connection stopped."
 case .connection:cs="Mac není dostupný. Zkontroluj adresu a zapnutý Vzdálený přístup.";en="Mac unavailable. Check its address and Remote Login setting."
 case .authentication:cs="Přihlášení se nezdařilo. Zkontroluj účet a heslo.";en="Login failed. Check the account and password."
 case .admin:cs="Instalace sběrače vyžaduje účet správce a správné heslo.";en="Collector setup needs an administrator account and its password."
 case .install:cs="Instalace na cílovém Macu se nezdařila.";en="Setup on the target Mac failed."
 case .invalidInvite:cs="Cílový Mac vrátil neplatné údaje připojení.";en="The target Mac returned invalid connection data."
 case .timeout:cs="Připojení trvalo příliš dlouho.";en="Connection timed out."
 };return L.language=="en" ? en:cs}
}
private final class ByteBuffer {
 let lock=NSLock();var data=Data();var overflow=false
 func append(_ bytes:Data){lock.lock();defer{lock.unlock()};if data.count+bytes.count>262144{overflow=true};if data.count<262144{data.append(bytes.prefix(262144-data.count))}}
 func result()->(Data,Bool){lock.lock();defer{lock.unlock()};return(data,overflow)}
}
final class AskpassBroker {
 let socketURL:URL,nonce:String
 private var secret:Data,source:DispatchSourceRead?,served=false
 private let queue=DispatchQueue(label:"cz.thermo.askpass",qos:.utility)
 init(directory:URL,password:Data)throws{
  socketURL=directory.appendingPathComponent("a");nonce=try PrivateFiles.random(32).map{String(format:"%02x",$0)}.joined();secret=password
  let fd=socket(AF_UNIX,SOCK_STREAM,0);guard fd>=0 else{throw SetupError.install}
  var a=sockaddr_un();a.sun_family=sa_family_t(AF_UNIX);a.sun_len=UInt8(MemoryLayout<sockaddr_un>.size)
  let path=socketURL.path;guard path.utf8.count<104 else{close(fd);throw SetupError.install}
  withUnsafeMutablePointer(to:&a.sun_path){p in p.withMemoryRebound(to:CChar.self,capacity:104){_ = strlcpy($0,path,104)}}
  let bound=withUnsafePointer(to:&a){$0.withMemoryRebound(to:sockaddr.self,capacity:1){Darwin.bind(fd,$0,socklen_t(MemoryLayout<sockaddr_un>.size))}}
  guard bound==0,chmod(path,0o600)==0,listen(fd,4)==0 else{close(fd);throw SetupError.install}
  let source=DispatchSource.makeReadSource(fileDescriptor:fd,queue:queue);self.source=source
  source.setEventHandler{[weak self] in self?.accept(fd)};source.setCancelHandler{close(fd)};source.resume()
 }
 private func accept(_ fd:Int32){
  let peer=Darwin.accept(fd,nil,nil);guard peer>=0 else{return};defer{close(peer)}
  var uid:uid_t=0,gid:gid_t=0;guard !served,getpeereid(peer,&uid,&gid)==0,uid==getuid() else{return}
  var timeout=timeval(tv_sec:2,tv_usec:0);setsockopt(peer,SOL_SOCKET,SO_RCVTIMEO,&timeout,socklen_t(MemoryLayout<timeval>.size));setsockopt(peer,SOL_SOCKET,SO_SNDTIMEO,&timeout,socklen_t(MemoryLayout<timeval>.size));var yes:Int32=1;setsockopt(peer,SOL_SOCKET,SO_NOSIGPIPE,&yes,4)
  var bytes=[UInt8](repeating:0,count:64),count=0
  while count<64{let n=bytes.withUnsafeMutableBytes{Darwin.read(peer,$0.baseAddress!.advanced(by:count),64-count)};guard n>0 else{return};count+=n}
  let expected=Array(nonce.utf8);var diff:UInt8=0;for i in 0..<64{diff |= bytes[i]^expected[i]};guard diff==0,!secret.isEmpty else{return};served=true
  var size=UInt32(secret.count).bigEndian;var packet=withUnsafeBytes(of:&size){Data($0)};packet.append(secret);packet.withUnsafeBytes{p in var done=0;while done<p.count{let n=Darwin.write(peer,p.baseAddress!.advanced(by:done),p.count-done);if n<=0{break};done+=n}};secret.resetBytes(in:secret.indices);secret.removeAll();source?.cancel();source=nil;unlink(socketURL.path)
 }
 func stop(){queue.sync{secret.resetBytes(in:secret.indices);secret.removeAll();source?.cancel();source=nil;unlink(socketURL.path)}}
 deinit{source?.cancel();unlink(socketURL.path)}
}
final class HostOnboarding {
 var onProgress:((String)->Void)?
 var confirmFingerprint:((String,String,@escaping(Bool)->Void)->Void)?
 private var credentials:HostCredentials
 private let clientID:String
 private let queue=DispatchQueue(label:"cz.thermo.onboarding",qos:.utility,autoreleaseFrequency:.workItem)
 private let lock=NSLock();private var cancelled=false;private var processes:[Process]=[]
 private var directory:URL?,broker:AskpassBroker?,master:Process?
 private var common:[String]=[],control:[String]=[],environment:[String:String]=[:]
 init(credentials:HostCredentials,clientID:String){self.credentials=credentials;self.clientID=clientID}
 func cancel(){lock.lock();cancelled=true;let running=processes+[master].compactMap{$0};lock.unlock();for p in running where p.isRunning{p.terminate()}}
 func start(completion:@escaping(Result<PeerInvite,Error>)->Void){queue.async{[self] in
  let result:Result<PeerInvite,Error>;do{result = .success(try perform())}catch{result = .failure(error)};cleanup();DispatchQueue.main.async{completion(result)}
 }}
 private func check()throws{lock.lock();let stopped=cancelled;lock.unlock();if stopped{throw SetupError.cancelled}}
 private func progress(_ value:String){DispatchQueue.main.async{[weak self] in self?.onProgress?(value)}}
 private func run(_ executable:String,_ arguments:[String],input:Data?=nil,timeout:Double=30,allowCancelled:Bool=false,customEnvironment:[String:String]?=nil)throws->(Int32,Data,Data){
  if !allowCancelled{try check()};let p=Process();p.executableURL=URL(fileURLWithPath:executable);p.arguments=arguments;p.environment=customEnvironment ?? environment
  let output=Pipe(),errors=Pipe();let stdin:Pipe?=input==nil ? nil:Pipe();p.standardOutput=output;p.standardError=errors;if let stdin{p.standardInput=stdin}else{p.standardInput=FileHandle.nullDevice}
  let out=ByteBuffer(),err=ByteBuffer(),group=DispatchGroup()
  lock.lock();processes.append(p);lock.unlock();defer{lock.lock();processes.removeAll{$0===p};lock.unlock()}
  try p.run();lock.lock();let shouldStop=cancelled && !allowCancelled;lock.unlock();if shouldStop{p.terminate()};for (handle,buffer) in [(output.fileHandleForReading,out),(errors.fileHandleForReading,err)]{group.enter();DispatchQueue.global(qos:.utility).async{defer{try? handle.close();group.leave()};while let data=try? handle.read(upToCount:16384),!data.isEmpty{buffer.append(data)}}}
  let deadline=DispatchWorkItem{if p.isRunning{p.terminate();DispatchQueue.global().asyncAfter(deadline:.now()+2){if p.isRunning{kill(p.processIdentifier,SIGKILL)}}}};DispatchQueue.global().asyncAfter(deadline:.now()+timeout,execute:deadline)
  if let input,let stdin {
   _ = fcntl(stdin.fileHandleForWriting.fileDescriptor,F_SETNOSIGPIPE,1)
   do{try stdin.fileHandleForWriting.write(contentsOf:input)}catch{if p.isRunning{p.terminate();DispatchQueue.global().asyncAfter(deadline:.now()+2){if p.isRunning{kill(p.processIdentifier,SIGKILL)}}};try? stdin.fileHandleForWriting.close();p.waitUntilExit();deadline.cancel();throw SetupError.connection}
   try? stdin.fileHandleForWriting.close()
  }
  p.waitUntilExit();deadline.cancel();_ = group.wait(timeout:.now()+3);if !allowCancelled{try check()};let (stdout,overflow)=out.result();guard !overflow else{throw SetupError.invalidInvite};return(p.terminationStatus,stdout,err.result().0)
 }
 private func ssh(_ command:String,input:Data?=nil,timeout:Double=30,allowCancelled:Bool=false)throws->(Int32,Data,Data){try run("/usr/bin/ssh",common+control+["-oBatchMode=yes","-l",credentials.username,"--",credentials.hostname,command],input:input,timeout:timeout,allowCancelled:allowCancelled)}
 private func quoted(_ value:String)->String{"'"+value.replacingOccurrences(of:"'",with:"'\\''")+"'"}
 private func hash(_ url:URL)throws->String{let h=try FileHandle(forReadingFrom:url);defer{try? h.close()};var digest=SHA256();while let d=try h.read(upToCount:65536),!d.isEmpty{digest.update(data:d)};return digest.finalize().map{String(format:"%02x",$0)}.joined()}
 private func perform()throws->PeerInvite{
  try credentials.validate();guard UUID(uuidString:clientID) != nil else{throw SetupError.input}
  var template=Array(("/tmp/thermo-\(getuid())-XXXXXXXX").utf8CString);guard let path=mkdtemp(&template) else{throw SetupError.install};let root=URL(fileURLWithPath:String(cString:path),isDirectory:true);directory=root
  environment=["PATH":"/usr/bin:/bin:/usr/sbin:/sbin","HOME":FileManager.default.homeDirectoryForCurrentUser.path,"LANG":"en_US.UTF-8"]
  if let agent=ProcessInfo.processInfo.environment["SSH_AUTH_SOCK"]{environment["SSH_AUTH_SOCK"]=agent}
  try PrivateFiles.prepare();let known=PrivateFiles.root.appendingPathComponent("ssh_known_hosts"),userKnown=FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".ssh/known_hosts")
  if !FileManager.default.fileExists(atPath:known.path){try PrivateFiles.write(Data(),to:known)}
  let sshPaths=[known.path,userKnown.path].map{"\""+$0.replacingOccurrences(of:"\\",with:"\\\\").replacingOccurrences(of:"\"",with:"\\\"")+"\""}.joined(separator:" ")
  common=["-oConnectTimeout=10","-oStrictHostKeyChecking=yes","-oHostKeyAlgorithms=ssh-ed25519","-oUserKnownHostsFile="+sshPaths,"-oCheckHostIP=no","-oPermitLocalCommand=no","-oForwardAgent=no","-oClearAllForwardings=yes","-oRemoteCommand=none","-oNumberOfPasswordPrompts=1","-T"]
  progress(L.language=="en" ? "Verifying the Mac…":"Ověřuji cílový Mac…")
  let initial=try run("/usr/bin/ssh",common+["-oBatchMode=yes","-oPreferredAuthentications=publickey","-l",credentials.username,"--",credentials.hostname,"true"],timeout:15)
  var keyWorks=initial.0==0
  let error=String(data:initial.2,encoding:.utf8) ?? ""
  if error.contains("REMOTE HOST IDENTIFICATION HAS CHANGED"){throw SetupError.changedKey}
  if initial.0 != 0 && error.contains("Host key verification failed"){
   let settings=try run("/usr/bin/ssh",["-G","-l",credentials.username,"--",credentials.hostname]);let lines=(String(data:settings.1,encoding:.utf8) ?? "").split(separator:"\n");let effective=lines.first{$0.hasPrefix("hostname ")}.map{String($0.dropFirst(9))} ?? credentials.hostname
   var test=credentials;test.hostname=effective;try test.validate()
   let port=lines.first{$0.hasPrefix("port ")}.flatMap{Int($0.dropFirst(5))} ?? 22
   guard (1...65535).contains(port) else{throw SetupError.hostKey}
   let scan=try run("/usr/bin/ssh-keyscan",["-T","5","-p",String(port),"-t","ed25519","--",effective],timeout:8);guard scan.0==0,let line=String(data:scan.1,encoding:.utf8)?.split(separator:"\n").first(where:{!$0.hasPrefix("#") && $0.contains(" ssh-ed25519 ")}) else{throw SetupError.hostKey}
   let fingerprint=try run("/usr/bin/ssh-keygen",["-lf","-","-E","sha256"],input:Data((String(line)+"\n").utf8));guard fingerprint.0==0,let value=String(data:fingerprint.1,encoding:.utf8) else{throw SetupError.hostKey}
   let semaphore=DispatchSemaphore(value:0);var approved=false;DispatchQueue.main.async{[weak self] in guard let self,let confirm=confirmFingerprint else{semaphore.signal();return};confirm(effective,value){approved=$0;semaphore.signal()}}
   while semaphore.wait(timeout:.now()+0.5) != .success{try check()};guard approved else{throw SetupError.cancelled};var contents=try Data(contentsOf:known);contents.append(Data((String(line)+"\n").utf8));try PrivateFiles.write(contents,to:known)
   let retry=try run("/usr/bin/ssh",common+["-oBatchMode=yes","-oPreferredAuthentications=publickey","-l",credentials.username,"--",credentials.hostname,"true"],timeout:15);keyWorks=retry.0==0
  }else if initial.0 != 0 && !error.contains("Permission denied ("){throw SetupError.connection}
  let broker=try AskpassBroker(directory:root,password:credentials.password);self.broker=broker;environment["SSH_ASKPASS"]=Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/thermo-askpass").path;environment["SSH_ASKPASS_REQUIRE"]="force";environment["THERMO_ASKPASS_SOCKET"]=broker.socketURL.path;environment["THERMO_ASKPASS_NONCE"]=broker.nonce
  let socket=root.appendingPathComponent("c").path;control=["-S",socket,"-oControlMaster=no"]
  let m=Process();m.executableURL=URL(fileURLWithPath:"/usr/bin/ssh");m.arguments=common+["-M","-N","-S",socket,"-oControlPersist=no","-oBatchMode=no","-oPreferredAuthentications="+(keyWorks || credentials.password.isEmpty ? "publickey":"keyboard-interactive,password"),"-l",credentials.username,"--",credentials.hostname];m.environment=environment;m.standardInput=FileHandle.nullDevice;m.standardOutput=FileHandle.nullDevice;m.standardError=FileHandle.nullDevice;lock.lock();master=m;lock.unlock();try m.run();try check()
  var ready=false;let deadline=ContinuousTime.now+15
  while m.isRunning,ContinuousTime.now<deadline{try check();let result=try run("/usr/bin/ssh",["-S",socket,"-O","check","--",credentials.hostname],timeout:2);if result.0==0{ready=true;break};Thread.sleep(forTimeInterval:0.15)}
  guard ready else{throw SetupError.authentication};broker.stop();self.broker=nil
  let os=try ssh("uname -s; uname -m; launchctl print gui/$(id -u) >/dev/null 2>&1")
  let osText=String(data:os.1,encoding:.utf8) ?? "";guard osText.hasPrefix("Darwin\narm64") else{throw SetupError.platform};guard os.0==0 else{throw SetupError.session}
  let platform=IOServiceGetMatchingService(kIOMainPortDefault,IOServiceMatching("IOPlatformExpertDevice"))
  var localID:String?;if platform != 0{localID=IORegistryEntryCreateCFProperty(platform,"IOPlatformUUID" as CFString,kCFAllocatorDefault,0)?.takeRetainedValue() as? String;IOObjectRelease(platform)}
  let identity=try ssh("/usr/sbin/ioreg -rd1 -c IOPlatformExpertDevice | /usr/bin/awk -F '\"' '/IOPlatformUUID/{print $(NF-1);exit}'")
  if let localID,String(data:identity.1,encoding:.utf8)?.trimmingCharacters(in:.whitespacesAndNewlines).uppercased()==localID.uppercased(){throw SetupError.sameHost}
  progress(L.language=="en" ? "Preparing the Thermo installation…":"Připravuji instalaci Thermo…")
  let task=UUID().uuidString;let remote="$HOME/Library/Caches/ThermoInstall/"+task;let mk=try ssh("umask 077; mkdir -p \""+remote+"\"");guard mk.0==0 else{throw SetupError.install}
  defer{_ = try? ssh("rm -rf \""+remote+"\"",timeout:5,allowCancelled:true)}
  let zip=root.appendingPathComponent("Thermo.zip"),app=Bundle.main.bundleURL
  let pack=try run("/usr/bin/ditto",["-c","-k","--keepParent",app.path,zip.path],timeout:60);guard pack.0==0 else{throw SetupError.install}
  let script=app.appendingPathComponent("Contents/Resources/bootstrap-remote.sh");guard FileManager.default.fileExists(atPath:script.path) else{throw SetupError.install}
  let scpCommon=common.filter{$0 != "-T"} + ["-oControlPath="+socket,"-oControlMaster=no","-oBatchMode=yes","-oUser="+credentials.username]
  let scpHost=credentials.hostname.contains(":") ? "["+credentials.hostname+"]":credentials.hostname
  let upload=try run("/usr/bin/scp",scpCommon+[zip.path,scpHost+":Library/Caches/ThermoInstall/"+task+"/"],timeout:90);guard upload.0==0 else{throw SetupError.install}
  let settings=try run("/usr/bin/ssh",["-G","-l",credentials.username,"--",credentials.hostname]);let effective=(String(data:settings.1,encoding:.utf8) ?? "").split(separator:"\n").first{$0.hasPrefix("hostname ")}.map{String($0.dropFirst(9))} ?? credentials.hostname
  var candidate=credentials;candidate.hostname=effective;try candidate.validate()
  let trace=app.appendingPathComponent("Contents/Helpers/thermo-trace"),agent=app.appendingPathComponent("Contents/Helpers/thermo-agent")
  progress(L.language=="en" ? "Installing the system collector and pairing…":"Instaluji systémový sběrač a párování…")
  var stdin=credentials.password;stdin.append(10)
  let rootInstaller=try String(contentsOf:app.appendingPathComponent("Contents/Resources/install-collector.sh"),encoding:.utf8)
  let bootstrap=(try String(contentsOf:script,encoding:.utf8)).replacingOccurrences(of:"@@ROOT_INSTALLER@@",with:rootInstaller)
  let command="/bin/zsh -f -c "+quoted(bootstrap)+" thermo-bootstrap "+[task,clientID,effective,try hash(zip),try hash(trace),try hash(agent)].map(quoted).joined(separator:" ")
  let result=try ssh(command,input:stdin,timeout:300);stdin.resetBytes(in:stdin.indices)
  if result.0 != 0,credentials.password.isEmpty,let diagnostic=ProcessInfo.processInfo.environment["THERMO_BOOTSTRAP_TEST_LOG"]{try? PrivateFiles.write(result.2,to:URL(fileURLWithPath:diagnostic))}
  guard result.0==0 else{if result.0==42{throw SetupError.admin};throw SetupError.install}
  guard result.1.count<=65536,let invite=try? JSONDecoder().decode(PeerInvite.self,from:result.1),(try? invite.validate()) != nil,invite.hostID != clientID else{throw SetupError.invalidInvite}
  progress(L.language=="en" ? "Checking live telemetry…":"Ověřuji živé měření…")
  let probe=RemotePeer(invite),received=DispatchSemaphore(value:0)
  probe.onSnapshot={s,_ in if s.spanNS>=5_000_000_000{received.signal()}}
  probe.start();probe.subscribe(selection:nil,active:true,core:nil)
  defer{probe.stop()}
  let probeDeadline=ContinuousTime.now+18;var verified=false
  while ContinuousTime.now<probeDeadline {try check();if received.wait(timeout:.now()+0.25) == .success{verified=true;break}}
  try check();guard verified else{throw SetupError.connection}
  progress(L.language=="en" ? "Connected":"Připojeno");return invite
 }
 private func cleanup(){
  broker?.stop();broker=nil;if let directory{_ = try? run("/usr/bin/ssh",["-S",directory.appendingPathComponent("c").path,"-O","exit","--",credentials.hostname],timeout:3,allowCancelled:true)};lock.lock();let connection=master;master=nil;lock.unlock();if let connection,connection.isRunning{connection.terminate()}
  credentials.password.resetBytes(in:credentials.password.indices);credentials.password.removeAll();if let directory{try? FileManager.default.removeItem(at:directory)};directory=nil
 }
}

import Foundation
import Darwin

/// Runs a subprocess in its own process group with a hard deadline. On timeout the whole group gets
/// SIGTERM, then SIGKILL after a grace period; after a normal exit stray group members are killed
/// too, so a hung health check (or anything it spawned) can never block a rollback.
public enum BoundedProcess {
 public struct Result:Sendable {
  public var status:Int32
  public var output:String
  public var timedOut:Bool
  public var ok:Bool{status==0 && !timedOut}
  public init(status:Int32,output:String,timedOut:Bool){self.status=status;self.output=output;self.timedOut=timedOut}
 }
 /// stdout+stderr go to a temporary file (no pipe that a grandchild could keep open), capped at `maxOutput`.
 public static func run(_ path:String,_ args:[String],timeout:Double,environment:[String:String]?=nil,maxOutput:Int=1<<20,grace:Double=1)->Result{
  let out=FileManager.default.temporaryDirectory.appendingPathComponent("thermo-proc-\(getpid())-\(UUID().uuidString)").path
  let ofd=open(out,O_WRONLY|O_CREAT|O_TRUNC|O_NOFOLLOW,0o600)
  guard ofd>=0 else{return Result(status:-1,output:"cannot create output file",timedOut:false)}
  defer{close(ofd);unlink(out)}
  var fa:posix_spawn_file_actions_t?=nil,attr:posix_spawnattr_t?=nil
  posix_spawn_file_actions_init(&fa);posix_spawnattr_init(&attr)
  defer{posix_spawn_file_actions_destroy(&fa);posix_spawnattr_destroy(&attr)}
  posix_spawn_file_actions_addopen(&fa,0,"/dev/null",O_RDONLY,0)
  posix_spawn_file_actions_adddup2(&fa,ofd,1)
  posix_spawn_file_actions_adddup2(&fa,ofd,2)
  posix_spawnattr_setpgroup(&attr,0)
  var mask=sigset_t();sigemptyset(&mask);posix_spawnattr_setsigmask(&attr,&mask)
  var def=sigset_t();sigfillset(&def);posix_spawnattr_setsigdefault(&attr,&def)
  posix_spawnattr_setflags(&attr,Int16(POSIX_SPAWN_SETPGROUP|POSIX_SPAWN_SETSIGMASK|POSIX_SPAWN_SETSIGDEF|POSIX_SPAWN_CLOEXEC_DEFAULT))
  let argv=([path]+args).map{strdup($0)}+[nil]
  let env=(environment ?? ProcessInfo.processInfo.environment).map{strdup("\($0.key)=\($0.value)")}+[nil]
  defer{argv.forEach{free($0)};env.forEach{free($0)}}
  var pid:pid_t=0
  let rc=posix_spawn(&pid,path,&fa,&attr,argv,env)
  guard rc==0 else{return Result(status:-1,output:"spawn \(path): \(String(cString:strerror(rc)))",timedOut:false)}
  let deadline=Date().addingTimeInterval(timeout)
  var timedOut=false
  // Wait without reaping (WNOWAIT) so the pid, and therefore the process group id, stays reserved
  // until stray members are killed.
  while true{
   var info=siginfo_t()
   if waitid(P_PID,id_t(pid),&info,WEXITED|WNOHANG|WNOWAIT)==0,info.si_pid==pid{break}
   if Date()>=deadline{
    timedOut=true
    killpg(pid,SIGTERM)
    let hard=Date().addingTimeInterval(grace)
    while Date()<hard{var i2=siginfo_t();if waitid(P_PID,id_t(pid),&i2,WEXITED|WNOHANG|WNOWAIT)==0,i2.si_pid==pid{break};usleep(20_000)}
    break
   }
   usleep(20_000)
  }
  killpg(pid,SIGKILL)
  var status:Int32=0
  while waitpid(pid,&status,0)<0 && errno==EINTR{}
  var data=(try? FileHandle(forReadingFrom:URL(fileURLWithPath:out)).readToEnd()) ?? Data()
  if data.count>maxOutput{data=data.prefix(maxOutput)}
  let code:Int32=(status & 0x7f)==0 ? (status>>8)&0xff : 128+(status & 0x7f)
  return Result(status:timedOut ? 124:code,output:String(decoding:data,as:UTF8.self),timedOut:timedOut)
 }
}

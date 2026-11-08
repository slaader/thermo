import Foundation
import Darwin

/// Runs a subprocess in its own process group with a hard deadline. On timeout the whole group gets
/// SIGTERM, then SIGKILL after a grace period; after a normal exit stray group members are killed
/// too, so a hung health check (or anything it spawned) can never block a rollback. Output is capped
/// while it is collected.
public enum BoundedProcess {
 public struct Result:Sendable {
  public var status:Int32
  public var output:String
  public var timedOut:Bool
  public var truncated=false
  public var ok:Bool{status==0 && !timedOut}
  public init(status:Int32,output:String,timedOut:Bool){self.status=status;self.output=output;self.timedOut=timedOut}
 }
 /// stdout+stderr are read from a pipe while the process runs: at most `maxOutput` bytes are
 /// kept, everything beyond is read and discarded (the child never blocks on a full pipe and
 /// nothing grows on disk). `truncated` reports whether output was dropped.
 public static func run(_ path:String,_ args:[String],timeout:Double,environment:[String:String]?=nil,maxOutput:Int=1<<20,grace:Double=1)->Result{
  var fds:[Int32]=[0,0]
  guard pipe(&fds)==0 else{return Result(status:-1,output:"pipe: \(String(cString:strerror(errno)))",timedOut:false)}
  let rfd=fds[0],wfd=fds[1]
  _=fcntl(rfd,F_SETFL,fcntl(rfd,F_GETFL) | O_NONBLOCK);_=fcntl(rfd,F_SETFD,FD_CLOEXEC)
  var fa:posix_spawn_file_actions_t?=nil,attr:posix_spawnattr_t?=nil
  posix_spawn_file_actions_init(&fa);posix_spawnattr_init(&attr)
  defer{posix_spawn_file_actions_destroy(&fa);posix_spawnattr_destroy(&attr)}
  posix_spawn_file_actions_addopen(&fa,0,"/dev/null",O_RDONLY,0)
  posix_spawn_file_actions_adddup2(&fa,wfd,1)
  posix_spawn_file_actions_adddup2(&fa,wfd,2)
  posix_spawnattr_setpgroup(&attr,0)
  var mask=sigset_t();sigemptyset(&mask);posix_spawnattr_setsigmask(&attr,&mask)
  var def=sigset_t();sigfillset(&def);posix_spawnattr_setsigdefault(&attr,&def)
  posix_spawnattr_setflags(&attr,Int16(POSIX_SPAWN_SETPGROUP|POSIX_SPAWN_SETSIGMASK|POSIX_SPAWN_SETSIGDEF|POSIX_SPAWN_CLOEXEC_DEFAULT))
  let argv=([path]+args).map{strdup($0)}+[nil]
  let env=(environment ?? ProcessInfo.processInfo.environment).map{strdup("\($0.key)=\($0.value)")}+[nil]
  defer{argv.forEach{free($0)};env.forEach{free($0)}}
  var pid:pid_t=0
  let rc=posix_spawn(&pid,path,&fa,&attr,argv,env)
  close(wfd)
  defer{close(rfd)}
  guard rc==0 else{return Result(status:-1,output:"spawn \(path): \(String(cString:strerror(rc)))",timedOut:false)}
  var kept=Data(),dropped=0,eof=false
  var buf=[UInt8](repeating:0,count:65536)
  /// Reads what is available now (non-blocking); waits up to `ms` for data first.
  func drain(_ ms:Int32){
   guard !eof else{if ms>0{usleep(useconds_t(ms)*1000)};return}
   var p=pollfd(fd:rfd,events:Int16(POLLIN),revents:0)
   guard poll(&p,1,ms)>0 else{return}
   while true{
    let n=read(rfd,&buf,buf.count)
    if n>0{
     let room=max(0,maxOutput-kept.count)
     if room>0{kept.append(buf,count:min(room,n))}
     dropped+=max(0,n-room)
    }else if n==0{eof=true;return}
    else{return} // EAGAIN: nothing more right now
   }
  }
  let deadline=Date().addingTimeInterval(timeout)
  var timedOut=false
  // Wait without reaping (WNOWAIT) so the pid, and therefore the process group id, stays reserved
  // until stray members are killed.
  func exited()->Bool{var info=siginfo_t();return waitid(P_PID,id_t(pid),&info,WEXITED|WNOHANG|WNOWAIT)==0 && info.si_pid==pid}
  while !exited(){
   if Date()>=deadline{
    timedOut=true
    killpg(pid,SIGTERM)
    let hard=Date().addingTimeInterval(grace)
    while Date()<hard && !exited(){drain(20)}
    break
   }
   drain(20)
  }
  killpg(pid,SIGKILL)
  var status:Int32=0
  while waitpid(pid,&status,0)<0 && errno==EINTR{}
  // Remaining buffered output; a writer outside the process group cannot keep us here for long.
  let end=Date().addingTimeInterval(0.5)
  while !eof && Date()<end{drain(20)}
  let code:Int32=(status & 0x7f)==0 ? (status>>8)&0xff : 128+(status & 0x7f)
  var r=Result(status:timedOut ? 124:code,output:String(decoding:kept,as:UTF8.self),timedOut:timedOut)
  r.truncated=dropped>0
  return r
 }
}

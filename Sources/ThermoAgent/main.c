#include <sys/types.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/stat.h>
#include <sys/file.h>
#include <sys/wait.h>
#include <sys/sysctl.h>
#include <sys/mman.h>
#include <poll.h>
#include <unistd.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <string.h>
#include <errno.h>
#include <limits.h>
#include <time.h>
#include <CommonCrypto/CommonDigest.h>
#include "ExpectedHelper.h"
#define ROOT_DIR "/Library/PrivilegedHelperTools/cz.sgdovin.Thermo/run"
#define COLLECTOR "/Library/PrivilegedHelperTools/cz.sgdovin.Thermo/thermo-trace"
static volatile sig_atomic_t stopping;
static void stop(int n){(void)n;stopping=1;}
static double now(void){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return t.tv_sec+t.tv_nsec/1e9;}
static int trusted(const char *path){char p[PATH_MAX];if(strlcpy(p,path,sizeof p)>=sizeof p)return 0;while(strcmp(p,"/")){struct stat s;if(lstat(p,&s)||s.st_uid||s.st_mode&0022||S_ISLNK(s.st_mode))return 0;char *slash=strrchr(p,'/');if(!slash)return 0;if(slash==p){p[1]=0;}else *slash=0;}return 1;}
static int helper_valid(void){
 if(!trusted(COLLECTOR))return 0;int fd=open(COLLECTOR,O_RDONLY|O_NOFOLLOW);if(fd<0)return 0;struct stat s;
 if(fstat(fd,&s)||!S_ISREG(s.st_mode)||s.st_size<1||s.st_size>16*1024*1024){close(fd);return 0;}
 void *p=mmap(NULL,(size_t)s.st_size,PROT_READ,MAP_PRIVATE,fd,0);close(fd);if(p==MAP_FAILED)return 0;
 unsigned char d[CC_SHA256_DIGEST_LENGTH];CC_SHA256(p,(CC_LONG)s.st_size,d);munmap(p,(size_t)s.st_size);char hex[65];for(int i=0;i<32;i++)snprintf(hex+i*2,3,"%02x",d[i]);return !strcmp(hex,THERMO_TRACE_SHA256);
}
static void reply(int fd,const char text[8]){(void)write(fd,text,8);}
int main(int argc,char **argv){
 int power=argc==4&&!strcmp(argv[3],"--power");if((argc!=3&&!power)||strcmp(argv[1],"--uid")||geteuid()!=0)return 2;char *end=NULL;errno=0;long n=strtol(argv[2],&end,10);if(errno||!end||*end||n<500||n>INT_MAX)return 2;uid_t uid=(uid_t)n;
 umask(0077);signal(SIGPIPE,SIG_IGN);struct sigaction sa={0};sa.sa_handler=stop;sigaction(SIGTERM,&sa,NULL);sigaction(SIGINT,&sa,NULL);
 struct stat st;if(lstat(ROOT_DIR,&st)||!S_ISDIR(st.st_mode)||st.st_uid||st.st_mode&0022||!trusted(ROOT_DIR))return 1;
 char path[104];if(snprintf(path,sizeof path,ROOT_DIR"/%u%s.sock",uid,power?"-power":"")>=(int)sizeof path)return 1;
 if(!lstat(path,&st)){if(!S_ISSOCK(st.st_mode)||(st.st_uid!=uid&&st.st_uid!=0))return 1;if(unlink(path))return 1;}else if(errno!=ENOENT)return 1;
 int server=socket(AF_UNIX,SOCK_STREAM,0);if(server<0)return 1;fcntl(server,F_SETFD,FD_CLOEXEC);
 struct sockaddr_un address={0};address.sun_family=AF_UNIX;address.sun_len=sizeof address;strlcpy(address.sun_path,path,sizeof address.sun_path);
 if(bind(server,(struct sockaddr*)&address,sizeof address)||chown(path,uid,0)||chmod(path,0600)||listen(server,4)){close(server);unlink(path);return 1;}
 struct stat bound_socket;if(lstat(path,&bound_socket)){close(server);return 1;}
 int lock=open(power?ROOT_DIR"/power.lock":ROOT_DIR"/trace.lock",O_CREAT|O_RDWR|O_NOFOLLOW,0600);if(lock<0||fstat(lock,&st)||!S_ISREG(st.st_mode)||st.st_uid||st.st_mode&0077){close(server);unlink(path);return 1;}
 pid_t child=0;int client=-1,control=-1;double closing=0,last_spawn=0,last_ping=0,ping_window=0;int ping_count=0;
 while(!stopping){
  if(child){int status;pid_t r=waitpid(child,&status,WNOHANG);if(r==child){child=0;if(client>=0)close(client);if(control>=0)close(control);client=control=-1;closing=0;flock(lock,LOCK_UN);}else if(closing&&now()-closing>3){kill(child,SIGKILL);}}
  if(power&&child&&client>=0&&now()-last_ping>5){close(client);client=-1;if(control>=0){close(control);control=-1;}kill(child,SIGTERM);closing=now();}
  struct pollfd descriptors[2]={{server,POLLIN,0},{client,POLLIN|POLLHUP,0}};int count=poll(descriptors,client>=0?2:1,child?500:-1);if(count<0){if(errno==EINTR)continue;break;}
  if(client>=0&&(descriptors[1].revents&(POLLIN|POLLHUP|POLLERR|POLLNVAL))){
   char byte=0;ssize_t got=read(client,&byte,1);double stamp=now();if(stamp-ping_window>=1){ping_window=stamp;ping_count=0;}
   if(power&&got==1&&byte=='P'&&++ping_count<=8){last_ping=stamp;}
   else{close(client);client=-1;if(control>=0){close(control);control=-1;}if(power&&child)kill(child,SIGTERM);closing=now();}
  }
  if(!(descriptors[0].revents&POLLIN))continue;
  int peer=accept(server,NULL,NULL);if(peer<0)continue;fcntl(peer,F_SETFD,FD_CLOEXEC);int yes=1;setsockopt(peer,SOL_SOCKET,SO_NOSIGPIPE,&yes,sizeof yes);struct timeval timeout={1,0};setsockopt(peer,SOL_SOCKET,SO_SNDTIMEO,&timeout,sizeof timeout);
  uid_t peer_uid;gid_t peer_gid;if(getpeereid(peer,&peer_uid,&peer_gid)||peer_uid!=uid){close(peer);continue;}
  if(child||now()-last_spawn<1||flock(lock,LOCK_EX|LOCK_NB)){reply(peer,"THRMBUSY");close(peer);continue;}
  char release[64];size_t release_size=sizeof release;if(!power&&(sysctlbyname("kern.osrelease",release,&release_size,NULL,0)||(strcmp(release,"27.2.0")&&strcmp(release,"25.6.0")))){reply(peer,"THRMVERS");close(peer);flock(lock,LOCK_UN);continue;}
  if((!power&&!helper_valid())||(power&&!trusted("/usr/bin/powermetrics"))){reply(peer,"THRMFAIL");close(peer);flock(lock,LOCK_UN);continue;}
  int pipes[2];if(pipe(pipes)){close(peer);flock(lock,LOCK_UN);continue;}
  int fd_limit=getdtablesize();
  reply(peer,power?"THRMP001":"THRMT001");
  child=fork();if(child==0){
   dup2(pipes[0],STDIN_FILENO);dup2(peer,STDOUT_FILENO);if(power){close(3);}else{dup2(lock,3);}for(int fd=4;fd<fd_limit;fd++)close(fd);
   char *const power_args[]={"/usr/bin/powermetrics","--samplers","cpu_power,gpu_power,ane_power","-i","1000","-f","plist",NULL};
   char *const args[]={COLLECTOR,"--seconds","3600","--control-stdin","--aligned-boundaries","--binary",NULL};char *const env[]={"PATH=/usr/bin:/bin:/usr/sbin:/sbin","LANG=en_US.UTF-8",NULL};execve(power?"/usr/bin/powermetrics":COLLECTOR,power?power_args:args,env);_exit(127);
  }
  close(pipes[0]);if(child<0){child=0;close(pipes[1]);close(peer);flock(lock,LOCK_UN);continue;}
  client=peer;control=pipes[1];last_spawn=now();last_ping=last_spawn;ping_window=last_spawn;ping_count=0;
 }
 close(server);if(client>=0)close(client);if(control>=0)close(control);if(child){kill(child,SIGTERM);double deadline=now()+3;while(waitpid(child,NULL,WNOHANG)==0&&now()<deadline){struct timespec delay={0,50000000};nanosleep(&delay,NULL);}if(waitpid(child,NULL,WNOHANG)==0){kill(child,SIGKILL);waitpid(child,NULL,0);}}
 close(lock);struct stat final_socket;if(!lstat(path,&final_socket)&&final_socket.st_dev==bound_socket.st_dev&&final_socket.st_ino==bound_socket.st_ino)unlink(path);return 0;
}

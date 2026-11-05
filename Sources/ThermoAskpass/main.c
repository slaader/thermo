#include <sys/socket.h>
#include <sys/un.h>
#include <arpa/inet.h>
#include <unistd.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
static int readall(int fd,void *out,size_t n){size_t done=0;while(done<n){ssize_t r=read(fd,(char*)out+done,n-done);if(r<=0)return 0;done+=(size_t)r;}return 1;}
int main(void){
 const char *path=getenv("THERMO_ASKPASS_SOCKET"),*nonce=getenv("THERMO_ASKPASS_NONCE");if(!path||!nonce||strlen(nonce)!=64)return 1;
 struct sockaddr_un a={0};a.sun_family=AF_UNIX;a.sun_len=sizeof a;if(strlcpy(a.sun_path,path,sizeof a.sun_path)>=sizeof a.sun_path)return 1;
 int fd=socket(AF_UNIX,SOCK_STREAM,0);if(fd<0)return 1;struct timeval timeout={5,0};setsockopt(fd,SOL_SOCKET,SO_RCVTIMEO,&timeout,sizeof timeout);setsockopt(fd,SOL_SOCKET,SO_SNDTIMEO,&timeout,sizeof timeout);
 uid_t uid;gid_t gid;if(connect(fd,(struct sockaddr*)&a,sizeof a)||getpeereid(fd,&uid,&gid)||uid!=getuid()||write(fd,nonce,64)!=64){close(fd);return 1;}
 uint32_t n;if(!readall(fd,&n,sizeof n)){close(fd);return 1;}n=ntohl(n);if(!n||n>4096){close(fd);return 1;}
 unsigned char secret[4096];if(!readall(fd,secret,n)){close(fd);return 1;}close(fd);int good=write(STDOUT_FILENO,secret,n)==n&&write(STDOUT_FILENO,"\n",1)==1;memset_s(secret,sizeof secret,0,sizeof secret);return good?0:1;
}

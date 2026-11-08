// Deterministic PID-reuse races around the memory read, without touching another process.
#define proc_pidinfo test_pidinfo
#define proc_pid_rusage test_rusage
#include "../Sources/CThermo/metrics.c"
#undef proc_pidinfo
#undef proc_pid_rusage
#include <assert.h>
#include <stdio.h>

static int mode,calls;
int test_pidinfo(int pid,int flavor,uint64_t arg,void *buffer,int size){
    (void)pid;(void)flavor;(void)arg;calls++;
    if(mode==4 && calls==2){errno=ESRCH;return 0;}
    struct proc_bsdinfo *info=buffer;memset(info,0,(size_t)size);
    info->pbi_start_tvsec=mode==1 || (mode==2 && calls==2) ? 2:1;
    return sizeof(*info);
}
int test_rusage(int pid,int flavor,rusage_info_t *buffer){
    (void)pid;(void)flavor;
    if(mode==3){errno=EPERM;return -1;}
    ((struct rusage_info_v4 *)buffer)->ri_phys_footprint=1234;return 0;
}
int main(void){
    uint64_t bytes=99;
    assert(thermo_process_memory(1,1000000,&bytes)==0 && bytes==1234 && calls==2);
    for(mode=1;mode<=4;mode++){
        calls=0;bytes=99;
        assert(thermo_process_memory(1,1000000,&bytes)==(mode==3 ? -1:-2));
        assert(bytes==99); // Failure never leaks a replacement's footprint.
    }
    puts("PASS: process memory identity, denied, reused during read and exited during read");
}

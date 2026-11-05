#include <Thermo.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <unistd.h>
#include <sys/resource.h>
#include <math.h>
int main(int argc,char **argv) {
    double seconds=argc>1?atof(argv[1]):40;
    double duty=argc>2?atof(argv[2]):0.8;
    if(!isfinite(seconds) || !isfinite(duty) || seconds<=0 || seconds>120 || duty<0 || duty>1) return 2;
    uint64_t start=thermo_now_ns(),end=start+(uint64_t)(seconds*1e9);
    volatile uint64_t value=1;
    fprintf(stderr,"Thermo controlled single-thread load pid=%d duty=%.2f duration=%.1fs\n",getpid(),duty,seconds);
    while(thermo_now_ns()<end) {
        uint64_t cycle=thermo_now_ns(),busy=cycle+(uint64_t)(duty*100000000);
        while(thermo_now_ns()<busy && thermo_now_ns()<end) for(int j=0;j<100;j++)value=value*6364136223846793005ull+1;
        uint64_t now=thermo_now_ns(),next=cycle+100000000;
        if(now<next) {uint64_t ns=next-now;struct timespec t={0,(long)ns};nanosleep(&t,NULL);}
    }
    struct rusage r;getrusage(RUSAGE_SELF,&r);
    printf("{\"pid\":%d,\"duration_seconds\":%.6f,\"cpu_seconds\":%.6f,\"checksum\":%llu}\n",getpid(),(thermo_now_ns()-start)/1e9,r.ru_utime.tv_sec+r.ru_utime.tv_usec/1e6+r.ru_stime.tv_sec+r.ru_stime.tv_usec/1e6,(unsigned long long)value);
}

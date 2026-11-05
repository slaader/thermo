#include <Thermo.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <signal.h>
#include <time.h>
#include <sys/resource.h>
#include <unistd.h>
#include <math.h>

static volatile sig_atomic_t stopped=0;
static void stop(int s) { (void)s; stopped=1; }
static double usage_seconds(struct rusage u) {
    return u.ru_utime.tv_sec+u.ru_utime.tv_usec/1e6+u.ru_stime.tv_sec+u.ru_stime.tv_usec/1e6;
}
static void string_json(const char *s) {
    putchar('"');
    for(const unsigned char *p=(const unsigned char *)s;*p;p++) {
        if(*p=='"'||*p=='\\') { putchar('\\'); putchar(*p); }
        else if(*p<32) printf("\\u%04x",*p);
        else putchar(*p);
    }
    putchar('"');
}
static int compare_double(const void *a,const void *b) {
    double aa=*(const double *)a, bb=*(const double *)b;return (aa>bb)-(aa<bb);
}
typedef struct { thermo_process process; double cores; } app_delta;
static int compare_app(const void *a,const void *b) {
    double aa=((const app_delta *)a)->cores,bb=((const app_delta *)b)->cores;
    return (aa<bb)-(aa>bb);
}
static int compare_pid(const void *a,const void *b) {
    int32_t aa=((const thermo_process *)a)->pid,bb=((const thermo_process *)b)->pid;
    return (aa>bb)-(aa<bb);
}
static void sleep_until(uint64_t deadline) {
    while(!stopped) {
        uint64_t now=thermo_now_ns(); if(now>=deadline) return;
        uint64_t ns=deadline-now;
        struct timespec t={(time_t)(ns/1000000000ull),(long)(ns%1000000000ull)};
        nanosleep(&t,NULL);
    }
}

int main(int argc,char **argv) {
    double duration=60; int processes=1,top=10;
    for(int i=1;i<argc;i++) {
        if(!strcmp(argv[i],"--seconds") && i+1<argc) duration=atof(argv[++i]);
        else if(!strcmp(argv[i],"--no-processes")) processes=0;
        else if(!strcmp(argv[i],"--top") && i+1<argc) top=atoi(argv[++i]);
        else { fprintf(stderr,"Usage: thermo-probe [--seconds 60] [--no-processes] [--top 10]\n"); return 2; }
    }
    if(!isfinite(duration) || duration<=0 || duration>86400 || top<0 || top>1000) return 2;
    signal(SIGINT,stop);signal(SIGTERM,stop);
    const uint64_t period=250000000;
    const size_t cap=16384;
    thermo_cpu_ticks previous[THERMO_MAX_CORES],current[THERMO_MAX_CORES];
    thermo_process *old=calloc(cap,sizeof(*old)), *next=calloc(cap,sizeof(*next));
    app_delta *apps=calloc(cap,sizeof(*apps));
    size_t max_samples=(size_t)(duration*4)+16;
    double *intervals=calloc(max_samples,sizeof(double));
    double *costs=calloc(max_samples,sizeof(double));
    if(!old||!next||!apps||!intervals||!costs) return 1;
    uint32_t count=0,previous_count=0;
    if(thermo_read_cpus(previous,THERMO_MAX_CORES,&previous_count)) return 1;
    int old_count=processes?thermo_read_processes(old,cap):0;
    if(old_count<0) old_count=0;
    uint64_t start=thermo_now_ns(),last=start,deadline=start+period;
    uint64_t end=start+(uint64_t)(duration*1e9),missed=0;
    struct rusage r0,r1;getrusage(RUSAGE_SELF,&r0);
    double last_cost=usage_seconds(r0);
    size_t samples=0,within=0;
    printf("{\"type\":\"metadata\",\"schema\":1,\"sampling_hz\":4,\"core_count\":%u,\"pid\":%d,\"process_counters\":%s,\"attribution\":\"not_provided_by_cpu_counters\"}\n",previous_count,getpid(),processes?"true":"false");
    fflush(stdout);
    while(!stopped && deadline<=end) {
        sleep_until(deadline);if(stopped) break;
        uint64_t acquired=thermo_now_ns();
        int status=thermo_read_cpus(current,THERMO_MAX_CORES,&count);
        uint64_t observed=thermo_now_ns(),dt=observed-last;
        if(status) {fprintf(stderr,"host_processor_info failed: %d\n",status);return 1;}
        int next_count=processes?thermo_read_processes(next,cap):0;
        if(next_count<0) next_count=0;
        double ms=dt/1e6,total=0;size_t valid=0,app_count=0;
        int reset=(count!=previous_count || dt>1000000000ull);
        printf("{\"type\":\"sample\",\"sequence\":%zu,\"start_ns\":%llu,\"end_ns\":%llu,\"interval_ms\":%.6f,\"cpu_capture_ns\":%llu,\"valid\":%s,\"cores\":[",samples,(unsigned long long)last,(unsigned long long)observed,ms,(unsigned long long)(observed-acquired),reset?"false":"true");
        for(uint32_t core=0;core<count;core++) {
            double f=reset?-1:thermo_cpu_fraction(previous[core],current[core]);
            if(core)putchar(',');
            if(f<0) printf("null"); else {printf("%.5f",f*100);total+=f;valid++;}
        }
        if(valid) printf("],\"cpu_percent\":%.5f",total/valid*100);else printf("],\"cpu_percent\":null");
        qsort(old,old_count,sizeof(*old),compare_pid);
        for(int j=0;j<next_count;j++) {
            thermo_process *p=bsearch(&next[j],old,old_count,sizeof(*old),compare_pid);
            // PID plus start time prevents PID reuse from creating a false delta.
            if(p) {
                if(next[j].start_sec==p->start_sec && next[j].start_usec==p->start_usec && next[j].cpu_ns>=p->cpu_ns && next[j].observed_ns>p->observed_ns && !reset) {
                    double used=(double)(next[j].cpu_ns-p->cpu_ns)/(double)(next[j].observed_ns-p->observed_ns);
                    if(used>.0001) apps[app_count++]=(app_delta){next[j],used};
                }
            }
        }
        qsort(apps,app_count,sizeof(*apps),compare_app);
        printf(",\"processes_read\":%d,\"top_processes\":[",next_count);
        for(size_t j=0;j<app_count && j<(size_t)top;j++) {
            if(j)putchar(',');
            printf("{\"pid\":%d,\"name\":",apps[j].process.pid);string_json(apps[j].process.name);
            printf(",\"core_equivalent\":%.6f}",apps[j].cores);
        }
        printf("]}\n");fflush(stdout);
        getrusage(RUSAGE_SELF,&r1);
        double used=usage_seconds(r1);
        if(samples<max_samples) { intervals[samples]=ms; costs[samples]=(used-last_cost)/(dt/1e9)*100; }
        last_cost=used;samples++;if(ms>=200 && ms<=350) within++;
        memcpy(previous,current,count*sizeof(*current));previous_count=count;last=observed;
        thermo_process *swap=old;old=next;next=swap;old_count=next_count;
        deadline+=period;
        uint64_t now=thermo_now_ns();
        if(now>deadline) { uint64_t skip=(now-deadline)/period+1;missed+=skip;deadline+=skip*period; }
    }
    uint64_t finished=thermo_now_ns();getrusage(RUSAGE_SELF,&r1);
    size_t n=samples<max_samples?samples:max_samples;
    qsort(intervals,n,sizeof(double),compare_double);qsort(costs,n,sizeof(double),compare_double);
    printf("{\"type\":\"summary\",\"samples\":%zu,\"duration_seconds\":%.6f,\"observed_hz\":%.6f,\"interval_p50_ms\":%.6f,\"interval_p95_ms\":%.6f,\"interval_max_ms\":%.6f,\"within_200_350_ms_percent\":%.5f,\"missed_deadlines\":%llu,\"self_cpu_average_percent_one_core\":%.6f,\"self_cpu_p50_percent_one_core\":%.6f,\"self_cpu_p95_percent_one_core\":%.6f,\"max_rss_bytes\":%ld}\n",samples,(finished-start)/1e9,samples/((finished-start)/1e9),n?intervals[n/2]:0,n?intervals[(size_t)((n-1)*.95)]:0,n?intervals[n-1]:0,samples?within*100.0/samples:0,(unsigned long long)missed,(usage_seconds(r1)-usage_seconds(r0))/((finished-start)/1e9)*100,n?costs[n/2]:0,n?costs[(size_t)((n-1)*.95)]:0,r1.ru_maxrss);
    free(old);free(next);free(apps);free(intervals);free(costs);return samples?0:1;
}

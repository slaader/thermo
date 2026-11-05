#include <Thermo.h>
#include <dispatch/dispatch.h>
#include <sys/kdebug.h>
#include <sys/resource.h>
#include <sys/sysctl.h>
#include <sys/proc_info.h>
#include <mach/thread_info.h>
#include <libproc.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <string.h>
#include <unistd.h>
#include <errno.h>
#include <signal.h>
#include <math.h>

// Experimental private ABI. Prefix verified on this macOS using a native
// callback probe and Apple's ktrace JSON, and guarded at runtime below.
// No guessed fields beyond this 56-byte prefix are read.
typedef struct {
    uint64_t timestamp,arg1,arg2,arg3,arg4,threadid;
    uint32_t debugid,cpuid;
} trace_point_prefix;
extern void *ktrace_session_create(void);
extern void ktrace_session_destroy(void *);
extern void ktrace_events_single(void *,uint32_t,void (^)(const trace_point_prefix *));
extern void ktrace_events_range(void *,uint32_t,uint32_t,void (^)(const trace_point_prefix *));
extern int ktrace_start(void *,dispatch_queue_t);
extern void ktrace_end(void *,int);
extern void ktrace_set_completion_handler(void *,void (^)(void));
extern void ktrace_set_collection_interval(void *,uint64_t);
extern void ktrace_session_set_event_names_enabled(void *,int);
extern void ktrace_set_walltimes_enabled(void *,int);
extern int ktrace_set_file(void *,const char *);
extern void ktrace_set_dropped_events_handler(void *,void (^)(void));
extern const char *ktrace_get_execname_for_thread(void *,uint64_t);
extern int ktrace_get_pid_for_thread(void *,uint64_t);
extern uint64_t ktrace_get_task_uniqueid_for_thread(void *,uint64_t);

#define MAX_CORES 1024
#define MAX_ENTRIES 256
#define PERIOD_NS 250000000ull
#define SCHED_ID 0x01400000u
#define HANDOFF_ID 0x01400008u
#define IDLE_ID 0x01400024u
enum kind { UNKNOWN, APP, SYSTEM, IDLE, INTERRUPT };
typedef struct {uint64_t tid,task;int pid;enum kind kind;char name[64];} owner;
typedef struct {owner value;uint64_t ns;} entry;
typedef struct {owner running;uint64_t accounted,idle_tid;unsigned irq_depth;int synchronized;size_t app_entry,irq_entry;entry entries[MAX_ENTRIES];size_t count;} core_state;
static core_state cores[MAX_CORES];
static uint32_t core_count;
static uint64_t begin,next_boundary,limit_ns,events,discontinuities,dropped,abi_errors,table_overflows;
static size_t frames;
static double seconds=30;
static void *session;
static int watch_pid=-1;
static const char *input_file=NULL;
static int control_stdin, aligned_boundaries, binary_output;
static uint64_t validation_now;
static uint64_t first_publish,last_publish;
static double *publish_intervals,*cpu_costs;
static size_t max_frames;
static struct rusage usage_start;
static double last_cpu;
typedef struct {uint64_t tid;owner value;size_t frame;} owner_cache_entry;
static size_t owner_cache_used;
static owner_cache_entry owner_cache[65536];

static double cpu_seconds(struct rusage u) {return u.ru_utime.tv_sec+u.ru_utime.tv_usec/1e6+u.ru_stime.tv_sec+u.ru_stime.tv_usec/1e6;}
static const char *kind_name(enum kind k) {return (const char *[]){"unattributed","application","system","idle","interrupt"}[k];}
static void json_string(const char *s) {
    putchar('"');for(const unsigned char *p=(const unsigned char *)s;*p;p++){
        if(*p=='"'||*p=='\\') {putchar('\\');putchar(*p);}else if(*p<32)printf("\\u%04x",*p);else putchar(*p);
    }putchar('"');
}
static uint64_t watched_cpu(void) {
    if(watch_pid<0)return UINT64_MAX;
    struct proc_taskinfo info;
    if(proc_pidinfo(watch_pid,PROC_PIDTASKINFO,0,&info,sizeof(info))!=(int)sizeof(info))return UINT64_MAX;
    return thermo_mach_to_ns(info.pti_total_user+info.pti_total_system);
}
static void account(uint32_t cpu,uint64_t end) {
    core_state *c=&cores[cpu];
    if(end<=c->accounted)return;
    owner o=c->running;
    if(c->irq_depth) {o=(owner){.pid=0,.kind=INTERRUPT};strcpy(o.name,"Hardware interrupt");}
    uint64_t elapsed=end-c->accounted;c->accounted=end;
    size_t *cached=c->irq_depth?&c->irq_entry:&c->app_entry;
    if(*cached<c->count) {
        entry *e=&c->entries[*cached];
        if(e->value.kind==o.kind && e->value.pid==o.pid && e->value.task==o.task){e->ns+=elapsed;return;}
    }
    for(size_t i=0;i<c->count;i++) {
        entry *e=&c->entries[i];
        if(e->value.kind==o.kind && e->value.pid==o.pid && e->value.task==o.task) {*cached=i;e->ns+=elapsed;return;}
    }
    if(c->count>=MAX_ENTRIES) {
        // Never assign overflow to idle or silently to a real process.
        table_overflows++;
        entry *overflow=&c->entries[MAX_ENTRIES-1];
        overflow->value=(owner){.pid=-1,.kind=UNKNOWN};strcpy(overflow->value.name,"Unattributed overflow");
        overflow->ns+=elapsed;return;
    }
    *cached=c->count;c->entries[c->count++]=(entry){o,elapsed};
}
// Local pipe protocol v1: little endian on this guarded Apple Silicon build.
// Task names are interned within each frame, not repeated for each core.
// Bounded by core_count * MAX_ENTRIES; the unprivileged parser checks lengths.
typedef struct __attribute__((packed)) {
    uint32_t magic;uint16_t version,flags;uint32_t bytes,core_count;
    uint64_t sequence,start_ns,end_ns;uint32_t tasks,shares;
} wire_header;
typedef struct __attribute__((packed)) {uint32_t id;int32_t pid;uint64_t task;uint32_t kind;char name[64];} wire_task;
typedef struct __attribute__((packed)) {uint32_t core,task;uint64_t ns;} wire_share;
_Static_assert(sizeof(wire_header)==48,"wire header ABI");
_Static_assert(sizeof(wire_task)==84,"wire task ABI");
_Static_assert(sizeof(wire_share)==16,"wire share ABI");
static uint8_t *wire_buffer;
static wire_task *wire_tasks;
static wire_share *wire_shares;
static uint32_t wire_slots[32768];
static void binary_frame(uint64_t end) {
    memset(wire_slots,0,sizeof(wire_slots));uint32_t nt=0,ns=0;
    for(uint32_t cpu=0;cpu<core_count;cpu++) {
        core_state *c=&cores[cpu];
        for(size_t j=0;j<c->count;j++) {
            entry *e=&c->entries[j];owner *o=&e->value;
            uint64_t hash=o->task*11400714819323198485ull+(uint32_t)o->pid*0x9e3779b1u+o->kind;
            size_t slot=hash&32767;
            while(wire_slots[slot]) {
                wire_task *t=&wire_tasks[wire_slots[slot]-1];
                if(t->pid==o->pid && t->task==o->task && t->kind==(uint32_t)o->kind)break;
                slot=(slot+1)&32767;
            }
            if(!wire_slots[slot]) {
                wire_slots[slot]=++nt;wire_task *t=&wire_tasks[nt-1];
                *t=(wire_task){.id=nt-1,.pid=o->pid,.task=o->task,.kind=o->kind};strlcpy(t->name,o->name,64);
            }
            wire_shares[ns++]=(wire_share){cpu,wire_slots[slot]-1,e->ns};
        }
        c->count=0;
    }
    size_t bytes=sizeof(wire_header)+nt*sizeof(wire_task)+ns*sizeof(wire_share);
    wire_header h={0x54484d31,1,(dropped?1:0)|(discontinuities?2:0)|(abi_errors?4:0)|(table_overflows?8:0),(uint32_t)bytes,core_count,frames,end-PERIOD_NS,end,nt,ns};
    memcpy(wire_buffer,&h,sizeof(h));memcpy(wire_buffer+sizeof(h),wire_tasks,nt*sizeof(wire_task));memcpy(wire_buffer+sizeof(h)+nt*sizeof(wire_task),wire_shares,ns*sizeof(wire_share));
    if(fwrite(wire_buffer,1,bytes,stdout)!=bytes || fflush(stdout))ktrace_end(session,0);
}
static void frame(uint64_t end) {
    for(uint32_t i=0;i<core_count;i++)account(i,end);
    uint64_t now=thermo_now_ns();
    if(!first_publish)first_publish=now;
    if(last_publish && frames<max_frames)publish_intervals[frames]=(now-last_publish)/1e6;
    last_publish=now;
    struct rusage r;getrusage(RUSAGE_SELF,&r);
    double used=cpu_seconds(r);
    if(frames<max_frames)cpu_costs[frames]=(used-last_cpu)/.25*100;
    last_cpu=used;
    if(binary_output){binary_frame(end);frames++;return;}
    printf("{\"type\":\"attribution\",\"sequence\":%zu,\"start_ns\":%llu,\"end_ns\":%llu,\"published_ns\":%llu,\"method\":\"scheduler_events_experimental\",\"dropped_notifications\":%llu,\"discontinuities\":%llu,\"cores\":[",frames,(unsigned long long)(end-PERIOD_NS),(unsigned long long)end,(unsigned long long)now,(unsigned long long)dropped,(unsigned long long)discontinuities);
    for(uint32_t i=0;i<core_count;i++) {
        core_state *c=&cores[i];if(i)putchar(',');
        printf("{\"core_id\":%u,\"shares\":[",i);
        for(size_t j=0;j<c->count;j++) {
            entry *e=&c->entries[j];if(j)putchar(',');
            printf("{\"kind\":\"%s\",\"pid\":%d,\"task_id\":%llu,\"name\":",kind_name(e->value.kind),e->value.pid,(unsigned long long)e->value.task);json_string(e->value.name);
            printf(",\"time_ns\":%llu,\"percent\":%.6f}",(unsigned long long)e->ns,e->ns*100.0/PERIOD_NS);
        }
        printf("]}");c->count=0;
    }
    uint64_t watch=watched_cpu();
    printf("],\"watched_pid\":%d,\"watched_cpu_ns\":",watch_pid);
    if(watch==UINT64_MAX)printf("null");else printf("%llu",(unsigned long long)watch);
    printf("}\n");fflush(stdout);frames++;
}
static void flush_until(uint64_t timestamp) {
    if(!begin) {
        begin=aligned_boundaries ? timestamp/PERIOD_NS*PERIOD_NS : timestamp;next_boundary=begin+PERIOD_NS;
        for(uint32_t i=0;i<core_count;i++){cores[i].accounted=begin;cores[i].running.kind=UNKNOWN;cores[i].running.pid=-1;strcpy(cores[i].running.name,"Unattributed");}
    }
    while(next_boundary<=timestamp && next_boundary<=begin+limit_ns) {frame(next_boundary);next_boundary+=PERIOD_NS;}
}
static owner resolve(uint64_t tid,uint64_t priority,uint32_t cpu) {
    if(owner_cache_used>45000){memset(owner_cache,0,sizeof(owner_cache));owner_cache_used=0;}
    size_t slot=(size_t)((tid*11400714819323198485ull)>>48);
    size_t attempts=0;
    while(owner_cache[slot].tid && owner_cache[slot].tid!=tid && attempts++<65536)slot=(slot+1)&65535;
    if(owner_cache[slot].tid==tid && (owner_cache[slot].value.kind!=UNKNOWN || owner_cache[slot].frame==frames))return owner_cache[slot].value;
    owner o={.tid=tid,.pid=ktrace_get_pid_for_thread(session,tid),.task=ktrace_get_task_uniqueid_for_thread(session,tid)};
    const char *name=ktrace_get_execname_for_thread(session,tid);
    strlcpy(o.name,name?name:"Unattributed",sizeof(o.name));
    if(o.pid>0 && !input_file) {
        struct proc_bsdinfo info={0};
        if(proc_pidinfo(o.pid,PROC_PIDTBSDINFO,0,&info,sizeof(info))==(int)sizeof(info))
            o.task=info.pbi_start_tvsec*1000000ull+info.pbi_start_tvusec;
        else o.task=tid|(1ull<<63); // Unknown birth identity: split rather than falsely merge reused PIDs.
    }
    if(o.pid<0)o.kind=UNKNOWN;
    else if(o.pid>0)o.kind=APP;
    else if(cores[cpu].idle_tid==tid)o.kind=IDLE;
    else if(priority==0 && !input_file) {
        struct proc_threadinfo info={0};
        if(proc_pidinfo(0,PROC_PIDTHREADID64INFO,tid,&info,sizeof(info))==(int)sizeof(info) && (info.pth_flags&TH_FLAGS_IDLE)) {
            o.kind=IDLE;cores[cpu].idle_tid=tid;
        } else o.kind=UNKNOWN;
    }
    else if(priority==0)o.kind=UNKNOWN;
    else o.kind=SYSTEM;
    if(attempts<65536){if(!owner_cache[slot].tid)owner_cache_used++;owner_cache[slot]=(owner_cache_entry){tid,o,frames};}
    return o;
}
static void event(const trace_point_prefix *p) {
    uint32_t id=p->debugid&~3u;
    if(p->cpuid>=core_count || (id!=SCHED_ID && id!=HANDOFF_ID && id!=IDLE_ID && (p->debugid>>16)!=0x0105)) {abi_errors++;ktrace_end(session,0);return;}
    uint64_t t=thermo_mach_to_ns(p->timestamp);
    if(!(events%1024) || t>validation_now+500000000ull)validation_now=thermo_now_ns();
    if(t>validation_now+1000000000ull || (begin && t+1000000000ull<begin)){abi_errors++;ktrace_end(session,0);return;}
    if(!begin && !binary_output)printf("{\"type\":\"trace_origin\",\"timestamp_ns\":%llu,\"debugid\":%u,\"core_id\":%u,\"thread_id\":%llu}\n",(unsigned long long)t,p->debugid,p->cpuid,(unsigned long long)p->threadid);
    events++;flush_until(t);
    if(t>begin+limit_ns)return;
    core_state *c=&cores[p->cpuid];
    if(id==SCHED_ID || id==HANDOFF_ID) {
        if(c->synchronized && c->running.tid && c->running.tid!=p->threadid) {discontinuities++;c->running.kind=UNKNOWN;}
        account(p->cpuid,t);
        c->running=resolve(p->arg2,p->arg4,p->cpuid);c->synchronized=1;
    } else if(id==IDLE_ID) {
        account(p->cpuid,t);c->idle_tid=p->threadid;
        if(c->running.tid==p->threadid)c->running.kind=IDLE;
    } else {
        account(p->cpuid,t);
        if(p->debugid&DBG_FUNC_START)c->irq_depth++;
        if(p->debugid&DBG_FUNC_END){if(c->irq_depth)c->irq_depth--;else if(c->synchronized)discontinuities++;}
    }
}
static int compare_double(const void *a,const void *b){double x=*(const double *)a,y=*(const double *)b;return(x>y)-(x<y);}
int main(int argc,char **argv) {
    for(int i=1;i<argc;i++) {
        if(!strcmp(argv[i],"--seconds") && i+1<argc)seconds=atof(argv[++i]);
        else if(!strcmp(argv[i],"--watch-pid") && i+1<argc)watch_pid=atoi(argv[++i]);
        else if(!strcmp(argv[i],"--input") && i+1<argc)input_file=argv[++i];
        else if(!strcmp(argv[i],"--control-stdin"))control_stdin=1;
        else if(!strcmp(argv[i],"--aligned-boundaries"))aligned_boundaries=1;
        else if(!strcmp(argv[i],"--binary"))binary_output=1;
        else {fprintf(stderr,"Usage: thermo-trace [--seconds 30] [--watch-pid PID] [--input FILE.ktrace]\n");return 2;}
    }
    if(!isfinite(seconds) || seconds<=0 || seconds>3600)return 2;
    if(!input_file && geteuid()!=0){fprintf(stderr,"Scheduler trace requires root; no system settings were changed.\n");return 77;}
    char release[64];size_t size=sizeof(release);if(sysctlbyname("kern.osrelease",release,&size,NULL,0))return 1;
    // Fail closed on an unvalidated private ABI. Expand after validation on another OS.
    if(strcmp(release,"27.2.0")){fprintf(stderr,"Private ktrace prefix currently validated only on Darwin27.2.0; found %s\n",release);return 78;}
    size=sizeof(core_count);if(sysctlbyname("hw.logicalcpu_max",&core_count,&size,NULL,0) || core_count>MAX_CORES)return 1;
    limit_ns=(uint64_t)(seconds*1e9);max_frames=(size_t)(seconds*4)+16;
    publish_intervals=calloc(max_frames,sizeof(double));cpu_costs=calloc(max_frames,sizeof(double));
    if(binary_output){
        size_t max=(size_t)core_count*MAX_ENTRIES;
        // The per-frame task hash has 32768 slots; fail closed at high topology.
        if(max>16384){fprintf(stderr,"Binary protocol supports up to 64 cores\n");return 78;}
        wire_tasks=calloc(max,sizeof(wire_task));wire_shares=calloc(max,sizeof(wire_share));
        wire_buffer=malloc(sizeof(wire_header)+max*(sizeof(wire_task)+sizeof(wire_share)));
        if(!wire_tasks || !wire_shares || !wire_buffer)return 1;
    }
    signal(SIGPIPE,SIG_IGN);
    session=ktrace_session_create();if(!session)return 1;
    if(input_file && ktrace_set_file(session,input_file)){fprintf(stderr,"Cannot open trace input\n");return 1;}
    ktrace_session_set_event_names_enabled(session,0);
    ktrace_set_walltimes_enabled(session,0);
    void (^handler)(const trace_point_prefix *)=^(const trace_point_prefix *p){event(p);};
    ktrace_events_single(session,SCHED_ID,handler);ktrace_events_single(session,HANDOFF_ID,handler);ktrace_events_single(session,IDLE_ID,handler);
    ktrace_events_range(session,0x01050000,0x01060000,handler);
    ktrace_set_collection_interval(session,250);
    ktrace_set_dropped_events_handler(session,^{dropped++;ktrace_end(session,0);});
    getrusage(RUSAGE_SELF,&usage_start);last_cpu=cpu_seconds(usage_start);
    ktrace_set_completion_handler(session,^{
        struct rusage r;getrusage(RUSAGE_SELF,&r);
        size_t n=frames<max_frames?frames:max_frames;
        if(n>1)qsort(publish_intervals+1,n-1,sizeof(double),compare_double);
        qsort(cpu_costs,n,sizeof(double),compare_double);
        if(binary_output){fprintf(stderr,"Thermo trace: %zu frames, %llu events, errors %llu/%llu/%llu/%llu\n",frames,(unsigned long long)events,(unsigned long long)dropped,(unsigned long long)discontinuities,(unsigned long long)abi_errors,(unsigned long long)table_overflows);ktrace_session_destroy(session);exit((abi_errors||dropped||table_overflows||discontinuities||!frames)?1:0);}
        printf("{\"type\":\"summary\",\"frames\":%zu,\"source_seconds\":%.6f,\"events\":%llu,\"dropped_notifications\":%llu,\"discontinuities\":%llu,\"abi_errors\":%llu,\"table_overflows\":%llu,\"publication_hz\":%.6f,\"publication_p50_ms\":%.6f,\"publication_p95_ms\":%.6f,\"self_cpu_average_percent_one_core\":%.6f,\"self_cpu_p50_percent_one_core\":%.6f,\"max_rss_bytes\":%ld}\n",frames,frames*.25,(unsigned long long)events,(unsigned long long)dropped,(unsigned long long)discontinuities,(unsigned long long)abi_errors,(unsigned long long)table_overflows,frames>1?(frames-1)/((last_publish-first_publish)/1e9):0,n>1?publish_intervals[1+(n-2)/2]:0,n>1?publish_intervals[1+(size_t)((n-2)*.95)]:0,frames?(cpu_seconds(r)-cpu_seconds(usage_start))/(frames*.25)*100:0,n?cpu_costs[n/2]:0,r.ru_maxrss);
        ktrace_session_destroy(session);exit((abi_errors||dropped||table_overflows||!frames)?1:0);
    });
    int result=ktrace_start(session,dispatch_get_main_queue());
    if(result){fprintf(stderr,"ktrace_start failed %d (%s); existing tracing session not reset.\n",result,strerror(errno));return 1;}
    if(!binary_output)printf("{\"type\":\"metadata\",\"schema\":1,\"sampling_hz\":4,\"method\":\"scheduler_events_experimental\",\"mode\":\"%s\",\"private_api\":true,\"core_count\":%u,\"os\":\"%s\"}\n",input_file?"file_replay":"live",core_count,release);fflush(stdout);
    if(!input_file)dispatch_after(dispatch_time(DISPATCH_TIME_NOW,(int64_t)((seconds+.4)*NSEC_PER_SEC)),dispatch_get_main_queue(),^{ktrace_end(session,0);});
    signal(SIGINT,SIG_IGN);signal(SIGTERM,SIG_IGN);
    dispatch_source_t sigint=dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL,SIGINT,0,dispatch_get_main_queue());
    dispatch_source_set_event_handler(sigint,^{ktrace_end(session,0);});dispatch_resume(sigint);
    dispatch_source_t sigterm=dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL,SIGTERM,0,dispatch_get_main_queue());
    dispatch_source_set_event_handler(sigterm,^{ktrace_end(session,0);});dispatch_resume(sigterm);
    // The GUI owns this pipe. EOF releases the privileged session even when
    // the GUI crashes; no persistent daemon or sudo policy change is needed.
    if(control_stdin) {
        dispatch_source_t control=dispatch_source_create(DISPATCH_SOURCE_TYPE_READ,STDIN_FILENO,0,dispatch_get_main_queue());
        dispatch_source_set_event_handler(control,^{char bytes[64];if(read(STDIN_FILENO,bytes,sizeof(bytes))<=0)ktrace_end(session,0);});
        dispatch_resume(control);
    }
    dispatch_main();
}

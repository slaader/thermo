#define main thermo_trace_program_main
#define ktrace_end thermo_test_ktrace_end
#include "../Sources/ThermoTrace/main.c"
#undef main
#undef ktrace_end
static int end_calls;
void thermo_test_ktrace_end(void *s,int reason){(void)s;(void)reason;end_calls++;}
#include <assert.h>
#include <math.h>
#include <sys/socket.h>
#include <fcntl.h>
#include <mach/mach_time.h>

int main(void) {
    assert(setvbuf(stdout,NULL,_IONBF,0)==0);
    thermo_cpu_ticks p={.user=100,.system=20,.idle=100,.nice=0};
    thermo_cpu_ticks c={.user=110,.system=20,.idle=140,.nice=0};
    assert(fabs(thermo_cpu_fraction(p,c)-.2)<1e-12);
    assert(thermo_cpu_fraction(p,p)<0); // Missing counter progress is not idle.
    p=(thermo_cpu_ticks){.user=UINT32_MAX-2,.idle=100};
    c=(thermo_cpu_ticks){.user=2,.idle=105};
    assert(fabs(thermo_cpu_fraction(p,c)-.5)<1e-12);

    // Memory used = anonymous - purgeable + wired + compressed (Activity Monitor). Queue and file-cache
    // counters must not change the result: studio with an idle 150 GiB model sat mostly on "inactive".
    vm_statistics64_data_t vm={.internal_page_count=11768323,.purgeable_count=32736,.wire_count=738960,.compressor_page_count=205013,
        .active_count=7080887,.inactive_count=7063599,.speculative_count=18258,.external_page_count=2394421,.free_count=1594577};
    assert(thermo_memory_used_pages(&vm)==12679560);
    vm.active_count=1;vm.inactive_count=1;vm.speculative_count=0;vm.external_page_count=99999999;vm.free_count=0;
    assert(thermo_memory_used_pages(&vm)==12679560);
    vm=(vm_statistics64_data_t){.internal_page_count=10,.purgeable_count=20,.wire_count=5,.compressor_page_count=7};
    assert(thermo_memory_used_pages(&vm)==12); // purgeable above internal clamps to zero
    vm=(vm_statistics64_data_t){.internal_page_count=UINT32_MAX,.wire_count=UINT32_MAX,.compressor_page_count=UINT32_MAX};
    assert(thermo_memory_used_pages(&vm)==3*(uint64_t)UINT32_MAX); // no 32-bit overflow

    // Independent unit check: proc_taskinfo is Mach time, getrusage is seconds.
    thermo_process *processes=calloc(4096,sizeof(*processes));
    volatile uint64_t busy_value=1;
    uint64_t busy_until=thermo_now_ns()+200000000;
    while(thermo_now_ns()<busy_until)for(int j=0;j<100;j++)busy_value=busy_value*1664525+1013904223;
    struct rusage r;getrusage(RUSAGE_SELF,&r);
    double resource_seconds=cpu_seconds(r), process_seconds=-1;
    int process_count=thermo_read_processes(processes,4096);
    for(int i=0;i<process_count;i++) if(processes[i].pid==getpid())process_seconds=processes[i].cpu_ns/1e9;
    assert(resource_seconds>.12);
    assert(process_seconds>=resource_seconds-.01 && process_seconds<=resource_seconds+.03);
    free(processes);

    // 80/20 sharing on one core: a scheduling owner changes, not core affinity.
    core_count=1;core_state *s=&cores[0];memset(s,0,sizeof(*s));
    s->accounted=1000000000;s->running=(owner){.pid=10,.task=100,.kind=APP};
    account(0,1200000000);
    s->running=(owner){.pid=20,.task=200,.kind=APP};account(0,1250000000);
    assert(s->count==2 && s->entries[0].ns==200000000 && s->entries[1].ns==50000000);
    // IRQ time is disjoint from the interrupted application.
    s->irq_depth=1;account(0,1260000000);
    assert(s->entries[2].value.kind==INTERRUPT && s->entries[2].ns==10000000);
    s->irq_depth=0;s->running=(owner){.pid=-1,.kind=UNKNOWN};account(0,1270000000);
    assert(s->entries[3].value.kind==UNKNOWN && s->entries[3].ns==10000000);
    uint64_t total=0;for(size_t j=0;j<s->count;j++)total+=s->entries[j].ns;
    assert(total==270000000);
    // PID reuse: separate task identities must remain distinct.
    s->running=(owner){.pid=10,.task=999,.kind=APP};account(0,1280000000);
    assert(s->count==5);
    // Saturated entry table: overflow becomes unattributed, never a real app.
    memset(s,0,sizeof(*s));
    for(size_t i=0;i<MAX_ENTRIES;i++) {
        s->entries[i]=(entry){.value={.pid=(int)i+1,.task=i+1,.kind=APP},.ns=1};
    }
    s->count=MAX_ENTRIES;s->running=(owner){.pid=9999,.kind=APP};account(0,100);
    assert(s->entries[MAX_ENTRIES-1].value.kind==UNKNOWN);
    assert(s->entries[MAX_ENTRIES-1].ns==101);
    // Exec must refresh one thread without breaking a colliding cached lookup.
    memset(owner_cache,0,sizeof(owner_cache));owner_cache_used=2;frames=7;
    uint64_t first_tid=1,second_tid=2;
    size_t slot=(size_t)((first_tid*11400714819323198485ull)>>48);
    while((size_t)((second_tid*11400714819323198485ull)>>48)!=slot)second_tid++;
    owner_cache[slot]=(owner_cache_entry){first_tid,(owner){.tid=first_tid,.pid=10,.kind=APP},frames};
    owner_cache[(slot+1)&65535]=(owner_cache_entry){second_tid,(owner){.tid=second_tid,.pid=20,.kind=APP},frames};
    trace_point_prefix exec_point={.threadid=first_tid};exec_name_changed(&exec_point);
    assert(owner_cache[slot].tid==first_tid && owner_cache[slot].value.kind==UNKNOWN && owner_cache[slot].frame==SIZE_MAX);
    assert(resolve(second_tid,1,0).pid==20 && owner_cache_used==2);
    // The production timeline must continue past one hour without a renewal gap.
    int saved_stdout=dup(STDOUT_FILENO);FILE *capture=tmpfile();assert(saved_stdout>=0 && capture);
    fflush(stdout);assert(dup2(fileno(capture),STDOUT_FILENO)>=0);
    begin=1000000000ull;limit_ns=30000000000ull;next_boundary=begin+3600ull*1000000000ull;
    uint64_t hour_boundary=next_boundary;frames=0;continuous=0;binary_output=0;max_frames=0;
    memset(cores,0,sizeof(cores));core_count=1;cores[0].accounted=next_boundary-PERIOD_NS;cores[0].running.kind=IDLE;
    flush_until(hour_boundary+PERIOD_NS);assert(frames==0);
    continuous=1;flush_until(hour_boundary+PERIOD_NS);
    assert(frames==2 && next_boundary==hour_boundary+2*PERIOD_NS);
    fflush(stdout);assert(dup2(saved_stdout,STDOUT_FILENO)>=0);close(saved_stdout);fclose(capture);
    // An older event cannot replace the owner of already-accounted core time.
    uint64_t ticks=mach_absolute_time(),late_ns=thermo_mach_to_ns(ticks);
    begin=late_ns-2*PERIOD_NS;next_boundary=late_ns+PERIOD_NS;continuous=1;events=0;abi_errors=0;end_calls=0;
    memset(cores,0,sizeof(cores));core_count=1;cores[0].accounted=late_ns+1;cores[0].running=(owner){.pid=10,.tid=10,.kind=APP};
    trace_point_prefix late={.timestamp=ticks,.debugid=SCHED_ID,.cpuid=0,.threadid=10,.arg2=20};event(&late);
    assert(abi_errors==1 && end_calls==1 && cores[0].running.pid==10 && cores[0].accounted==late_ns+1);
    abi_errors=0;
    // A reader that stops draining the socket must cause one terminal write failure.
    int pair[2];assert(socketpair(AF_UNIX,SOCK_STREAM,0,pair)==0);signal(SIGPIPE,SIG_IGN);
    int original_flags=fcntl(pair[0],F_GETFL);assert(fcntl(pair[0],F_SETFL,original_flags|O_NONBLOCK)==0);
    char fill[4096]={0};while(write(pair[0],fill,sizeof(fill))>0){}assert(errno==EAGAIN || errno==EWOULDBLOCK);
    assert(fcntl(pair[0],F_SETFL,original_flags)==0);struct timeval timeout={0,50000};assert(setsockopt(pair[0],SOL_SOCKET,SO_SNDTIMEO,&timeout,sizeof(timeout))==0);
    saved_stdout=dup(STDOUT_FILENO);assert(dup2(pair[0],STDOUT_FILENO)>=0);
    wire_tasks=calloc(MAX_ENTRIES,sizeof(wire_task));wire_shares=calloc(MAX_ENTRIES,sizeof(wire_share));wire_buffer=malloc(2000000);assert(wire_tasks&&wire_shares&&wire_buffer);
    memset(cores,0,sizeof(cores));core_count=1;cores[0].count=1;cores[0].entries[0]=(entry){.value={.kind=IDLE},.ns=PERIOD_NS};
    binary_output=1;write_failed=0;end_calls=0;binary_frame(hour_boundary);
    assert(write_failed && end_calls==1);uint64_t stalled=next_boundary;
    binary_frame(hour_boundary+PERIOD_NS);flush_until(hour_boundary+10*PERIOD_NS);
    assert(end_calls==1 && next_boundary==stalled);
    assert(dup2(saved_stdout,STDOUT_FILENO)>=0);close(saved_stdout);close(pair[0]);close(pair[1]);clearerr(stdout);
    free(wire_tasks);free(wire_shares);free(wire_buffer);
    puts("PASS: CPU delta, zero-progress, rollover, 80/20 attribution, IRQ separation, unknown time, process identity, overflow, exec cache, continuous hour, late event, terminal socket timeout and memory used");
    return 0;
}

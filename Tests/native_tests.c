#define main thermo_trace_program_main
#include "../Sources/ThermoTrace/main.c"
#undef main
#include <assert.h>
#include <math.h>

int main(void) {
    thermo_cpu_ticks p={.user=100,.system=20,.idle=100,.nice=0};
    thermo_cpu_ticks c={.user=110,.system=20,.idle=140,.nice=0};
    assert(fabs(thermo_cpu_fraction(p,c)-.2)<1e-12);
    assert(thermo_cpu_fraction(p,p)<0); // Missing counter progress is not idle.
    p=(thermo_cpu_ticks){.user=UINT32_MAX-2,.idle=100};
    c=(thermo_cpu_ticks){.user=2,.idle=105};
    assert(fabs(thermo_cpu_fraction(p,c)-.5)<1e-12);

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
    puts("PASS: CPU delta, zero-progress, rollover, 80/20 attribution, IRQ separation, unknown time, process identity, overflow");
    return 0;
}

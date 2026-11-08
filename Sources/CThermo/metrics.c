#include "Thermo.h"
#include <mach/mach.h>
#include <mach/processor_info.h>
#include <mach/mach_time.h>
#include <libproc.h>
#include <sys/proc_info.h>
#include <sys/resource.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <time.h>

uint64_t thermo_thread_cpu_ns(void) { return clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID); }

uint64_t thermo_now_ns(void) {
    return thermo_mach_to_ns(mach_absolute_time());
}

uint64_t thermo_mach_to_ns(uint64_t ticks) {
    static mach_timebase_info_data_t timebase;
    if(!timebase.denom) mach_timebase_info(&timebase);
    if(ticks<=UINT64_MAX/timebase.numer)return ticks*timebase.numer/timebase.denom;
    return (uint64_t)(((__uint128_t)ticks*timebase.numer)/timebase.denom);
}

int thermo_read_cpus(thermo_cpu_ticks *out, size_t capacity, uint32_t *count) {
    processor_info_array_t info = NULL;
    mach_msg_type_number_t length = 0;
    natural_t n = 0;
    kern_return_t result = host_processor_info(mach_host_self(), PROCESSOR_CPU_LOAD_INFO, &n, &info, &length);
    if (result != KERN_SUCCESS) return (int)result;
    *count = n;
    if (n > capacity || length < n * CPU_STATE_MAX) {
        vm_deallocate(mach_task_self(), (vm_address_t)info, length * sizeof(integer_t));
        return ERANGE;
    }
    for (natural_t i=0; i<n; i++) {
        out[i] = (thermo_cpu_ticks){
            .user=(uint32_t)info[i*CPU_STATE_MAX+CPU_STATE_USER],
            .system=(uint32_t)info[i*CPU_STATE_MAX+CPU_STATE_SYSTEM],
            .idle=(uint32_t)info[i*CPU_STATE_MAX+CPU_STATE_IDLE],
            .nice=(uint32_t)info[i*CPU_STATE_MAX+CPU_STATE_NICE]
        };
    }
    vm_deallocate(mach_task_self(), (vm_address_t)info, length * sizeof(integer_t));
    return 0;
}

double thermo_cpu_fraction(thermo_cpu_ticks p, thermo_cpu_ticks c) {
    // Unsigned subtraction preserves a single 32-bit counter wrap.
    uint64_t user=(uint32_t)(c.user-p.user), system=(uint32_t)(c.system-p.system);
    uint64_t idle=(uint32_t)(c.idle-p.idle), nice=(uint32_t)(c.nice-p.nice);
    uint64_t total=user+system+idle+nice;
    return total ? (double)(user+system+nice)/(double)total : -1.0;
}

uint64_t thermo_memory_used_pages(const vm_statistics64_data_t *vm) {
    // internal_page_count holds only pageable anonymous pages (active, inactive, speculative queues),
    // so wired and compressor pages are added, not double counted. Purgeable pages are anonymous.
    // The active/inactive queues and file-backed pages are deliberately not used: they mix in file cache.
    uint64_t internal=vm->internal_page_count, purgeable=vm->purgeable_count;
    return (internal>=purgeable ? internal-purgeable : 0)+(uint64_t)vm->wire_count+vm->compressor_page_count;
}

int thermo_read_processes(thermo_process *out, size_t capacity) {
    int count = proc_listallpids(NULL,0);
    if (count <= 0) return -1;
    size_t slots=(size_t)count+256;
    pid_t *pids=calloc(slots,sizeof(pid_t));
    if (!pids) return -1;
    int actual=proc_listallpids(pids,(int)(slots*sizeof(pid_t)));
    if (actual<0) { free(pids); return -1; }
    if ((size_t)actual>slots) actual=(int)slots;
    size_t written=0;
    for (int i=0;i<actual && written<capacity;i++) {
        if(pids[i]<=0) continue;
        struct proc_taskallinfo info={0};
        if(proc_pidinfo(pids[i],PROC_PIDTASKALLINFO,0,&info,sizeof(info))!=(int)sizeof(info)) continue;
        thermo_process *p=&out[written++];
        memset(p,0,sizeof(*p));
        p->pid=pids[i];
        p->start_sec=info.pbsd.pbi_start_tvsec;
        p->start_usec=info.pbsd.pbi_start_tvusec;
        // XNU fill_taskprocinfo returns recount_times_mach (Mach ticks).
        p->cpu_ns=thermo_mach_to_ns(info.ptinfo.pti_total_user+info.ptinfo.pti_total_system);
        p->observed_ns=thermo_now_ns();
        strlcpy(p->name,info.pbsd.pbi_name[0]?info.pbsd.pbi_name:info.pbsd.pbi_comm,sizeof(p->name));
    }
    free(pids);
    return (int)written;
}

int thermo_process_memory(int32_t pid,uint64_t birth,uint64_t *footprint) {
    if(pid<=0 || !footprint)return -2;
    struct proc_bsdinfo info;memset(&info,0,sizeof(info));
    if(proc_pidinfo(pid,PROC_PIDTBSDINFO,0,&info,sizeof(info))!=(int)sizeof(info))return errno==EPERM ? -1:-2;
    if(birth && (uint64_t)info.pbi_start_tvsec*1000000ull+info.pbi_start_tvusec!=birth)return -2;
    struct rusage_info_v4 usage;memset(&usage,0,sizeof(usage));
    if(proc_pid_rusage(pid,RUSAGE_INFO_V4,(rusage_info_t *)&usage)!=0)return errno==ESRCH ? -2:-1;
    // A PID can exit and be reused between the two syscalls. Never return the replacement's footprint.
    uint64_t start=(uint64_t)info.pbi_start_tvsec*1000000ull+info.pbi_start_tvusec;
    if(proc_pidinfo(pid,PROC_PIDTBSDINFO,0,&info,sizeof(info))!=(int)sizeof(info) ||
       (uint64_t)info.pbi_start_tvsec*1000000ull+info.pbi_start_tvusec!=start)return -2;
    *footprint=usage.ri_phys_footprint;return 0;
}

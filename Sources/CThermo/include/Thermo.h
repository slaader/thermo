#ifndef THERMO_H
#define THERMO_H
#include <stdint.h>
#include <stddef.h>
#include <mach/mach.h>

#define THERMO_MAX_CORES 1024
typedef struct { uint32_t user, system, idle, nice; } thermo_cpu_ticks;
typedef struct {
    int32_t pid;
    uint64_t start_sec, start_usec, cpu_ns, observed_ns;
    char name[64];
} thermo_process;

uint64_t thermo_now_ns(void);
uint64_t thermo_thread_cpu_ns(void);
uint64_t thermo_mach_to_ns(uint64_t ticks);
int thermo_read_cpus(thermo_cpu_ticks *out, size_t capacity, uint32_t *count);
int thermo_read_processes(thermo_process *out, size_t capacity);
double thermo_cpu_fraction(thermo_cpu_ticks previous, thermo_cpu_ticks current);
// Activity Monitor "Memory Used" in pages: app memory (anonymous - purgeable) + wired + compressed.
uint64_t thermo_memory_used_pages(const vm_statistics64_data_t *vm);
typedef struct thermo_sensors thermo_sensors;
typedef struct {
    double cpu_temp, gpu_temp, memory_temp, ssd_temp, fan0, fan1, gpu_percent;
    uint32_t cpu_sensors, gpu_sensors;
    uint64_t memory_used, memory_total, swap_used;
    // GPU-held unified memory from IOAccelerator PerformanceStatistics, bytes; 0 = not available.
    uint64_t gpu_memory_used, gpu_memory_alloc;
    uint64_t memory_compressed, memory_wired, memory_cached, memory_free;
    uint64_t gpu_wired_limit; // iogpu.wired_limit_mb, bytes; 0 means use Metal/default.
    int32_t memory_detail_valid, gpu_memory_used_valid, gpu_memory_alloc_valid;
    // Raw kern.memorystatus_vm_pressure_level (1 normal, 2 warning, 4 critical); 0 = not available.
    int32_t memory_pressure;
    // 1 when vm.swapusage was read (swap_used 0 is then a real value).
    int32_t swap_valid;
    double smc_cpu_ms, gpu_cpu_ms, system_cpu_ms;
} thermo_hardware;
thermo_sensors *thermo_sensors_create(void);
void thermo_sensors_destroy(thermo_sensors *);
void thermo_sensors_read(thermo_sensors *, thermo_hardware *);
// Rotating SMC sweep: each call re-reads 1/sweep of the keys plus the hottest keys (see sensors.c).
void thermo_sensors_read_sweep(thermo_sensors *, thermo_hardware *, int sweep);
// Physical footprint of a process, checked against its birth time (start_sec*1e6+usec; 0 = do not check).
// 0 = ok, -1 = not permitted (another user's process), -2 = gone or a different process now has the PID.
int thermo_process_memory(int32_t pid, uint64_t birth, uint64_t *footprint);
// Read-only AGX counters, one row per AppUsage slot. Returns -1 on unavailable source,
// -2 when capacity is insufficient (discard the partial scan), otherwise row count.
typedef struct {
    uint64_t registry_id, birth, gpu_ns;
    int32_t pid, channel;
    char name[64];
} thermo_gpu_counter;
int thermo_read_gpu_processes(thermo_gpu_counter *out, size_t capacity);
#endif

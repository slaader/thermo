#include "Thermo.h"
#include <IOKit/IOKitLib.h>
#include <CoreFoundation/CoreFoundation.h>
#include <mach/mach.h>
#include <sys/sysctl.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <libproc.h>
#include <sys/proc_info.h>
#include <stdio.h>

// Read-only AppleSMC ABI. Never issue write/fan-control commands.
typedef struct {uint8_t major,minor,build,reserved;uint16_t release;} smc_version;
typedef struct {uint16_t version,length;uint32_t cpu,gpu,mem;} smc_limit;
typedef struct {uint32_t size,type;uint8_t attributes;} smc_info;
typedef struct {uint32_t key;smc_version version;smc_limit limit;smc_info info;uint8_t result,status,command;uint32_t index;uint8_t bytes[32];} smc_data;
typedef struct {uint32_t key;smc_info info;int group;} sensor;
// values[] caches the last reading of every key (NAN = invalid) for the rotating sweep below.
struct thermo_sensors {io_connect_t smc;io_service_t gpu;size_t count;uint64_t memory_total;vm_size_t page;sensor keys[512];double values[512];size_t cursor;int primed;};
static uint32_t code(const char *s) {return (uint32_t)(uint8_t)s[0]<<24|(uint32_t)(uint8_t)s[1]<<16|(uint32_t)(uint8_t)s[2]<<8|(uint8_t)s[3];}
static int request(io_connect_t c,smc_data *in,smc_data *out) {
    size_t size=sizeof(*out);memset(out,0,size);
    return IOConnectCallStructMethod(c,2,in,sizeof(*in),out,&size)==KERN_SUCCESS && size==sizeof(*out) && !out->result;
}
static int key_info(io_connect_t c,uint32_t key,smc_info *info) {
    smc_data in={.key=key,.command=9},out;
    if(!request(c,&in,&out) || out.info.size>32)return 0;
    *info=out.info;return 1;
}
static double read_key(io_connect_t c,uint32_t key,smc_info info) {
    smc_data in={.key=key,.info=info,.command=5},out;
    if(!request(c,&in,&out))return NAN;
    if(info.type==code("flt ") && info.size==4){float f;memcpy(&f,out.bytes,4);return isfinite(f)?f:NAN;}
    if(info.type==code("sp78") && info.size==2)return (int16_t)((out.bytes[0]<<8)|out.bytes[1])/256.0;
    if(info.type==code("fpe2") && info.size==2)return ((out.bytes[0]<<8)|out.bytes[1])/4.0;
    if(info.type==code("ui32") && info.size==4)return (uint32_t)out.bytes[0]<<24|(uint32_t)out.bytes[1]<<16|(uint32_t)out.bytes[2]<<8|out.bytes[3];
    return NAN;
}
thermo_sensors *thermo_sensors_create(void) {
    thermo_sensors *s=calloc(1,sizeof(*s));if(!s)return NULL;
    for(int i=0;i<512;i++)s->values[i]=NAN;
    io_iterator_t iter=0;
    if(IOServiceGetMatchingServices(kIOMainPortDefault,IOServiceMatching("AppleSMC"),&iter)==KERN_SUCCESS){
        io_service_t device;
        while((device=IOIteratorNext(iter))){
            io_name_t name;IORegistryEntryGetName(device,name);
            if(!strcmp(name,"AppleSMCKeysEndpoint"))IOServiceOpen(device,mach_task_self(),0,&s->smc);
            IOObjectRelease(device);if(s->smc)break;
        }IOObjectRelease(iter);
    }
    if(s->smc){
        smc_info info;double n=key_info(s->smc,code("#KEY"),&info)?read_key(s->smc,code("#KEY"),info):NAN;
        if(isfinite(n) && n>0 && n<65536)for(uint32_t i=0;i<(uint32_t)n && s->count<512;i++){
            smc_data in={.command=8,.index=i},out;if(!request(s->smc,&in,&out))continue;
            char key[5]={(char)(out.key>>24),(char)(out.key>>16),(char)(out.key>>8),(char)out.key,0};
            int group=!strncmp(key,"Tp",2)?0:!strncmp(key,"Tg",2)?1:!strncmp(key,"Tm",2)?2:(!strcmp(key,"TH0a")||!strcmp(key,"TH1a"))?3:!strcmp(key,"F0Ac")?4:!strcmp(key,"F1Ac")?5:-1;
            if(group>=0 && key_info(s->smc,out.key,&info)) {
                int supported=(info.type==code("flt ") && info.size==4)||(info.type==code("sp78") && info.size==2)||(info.type==code("fpe2") && info.size==2)||(info.type==code("ui32") && info.size==4);
                if(supported)s->keys[s->count++]=(sensor){out.key,info,group};
            }
        }
    }
    size_t len=sizeof(s->memory_total);sysctlbyname("hw.memsize",&s->memory_total,&len,NULL,0);host_page_size(mach_host_self(),&s->page);
    s->gpu=IOServiceGetMatchingService(kIOMainPortDefault,IOServiceMatching("IOAccelerator"));
    return s;
}
void thermo_sensors_destroy(thermo_sensors *s){if(!s)return;if(s->smc)IOServiceClose(s->smc);if(s->gpu)IOObjectRelease(s->gpu);free(s);}
static double accept_value(const sensor *k,double v){
    if(!isfinite(v) || (k->group<4 && (v<0 || v>125)) || (k->group>=4 && (v<0 || v>20000)))return NAN;
    return v;
}
void thermo_sensors_read(thermo_sensors *s,thermo_hardware *h){thermo_sensors_read_sweep(s,h,1);}
// Rotating sweep (since 0.9): a full sweep of all ~300 SMC keys cost ~6 ms CPU and ~70 ms wall per read.
// Each read now refreshes 1/sweep of the keys round-robin, plus the four hottest keys of every
// temperature group and all SSD/fan keys; group maxima come from the cached values. Every key is at most
// `sweep` reads old; the four previously hottest keys are fresh, while a newly hottest key can lag until
// its next slice. sweep 1 = every key every read (also used after wake and rate changes).
void thermo_sensors_read_sweep(thermo_sensors *s,thermo_hardware *h,int sweep) {
    *h=(thermo_hardware){.cpu_temp=NAN,.gpu_temp=NAN,.memory_temp=NAN,.ssd_temp=NAN,.fan0=NAN,.fan1=NAN,.gpu_percent=NAN};
    uint64_t phase=thermo_thread_cpu_ns();
    double values[6]={NAN,NAN,NAN,NAN,NAN,NAN};
    if(s && s->count){
        if(sweep<1 || !s->primed)sweep=1;
        if(sweep>64)sweep=64;
        unsigned char fresh[512];memset(fresh,0,sizeof(fresh));
        if(sweep==1){for(size_t i=0;i<s->count;i++){s->values[i]=accept_value(&s->keys[i],read_key(s->smc,s->keys[i].key,s->keys[i].info));fresh[i]=1;}s->cursor=0;s->primed=1;}
        else{
            // Hottest four cached keys per temperature group, always re-read.
            for(int g=0;g<3;g++){
                size_t top[4];int n=0;
                for(size_t i=0;i<s->count;i++){
                    if(s->keys[i].group!=g || !isfinite(s->values[i]))continue;
                    if(n<4){top[n++]=i;}
                    else{int low=0;for(int j=1;j<4;j++)if(s->values[top[j]]<s->values[top[low]])low=j;if(s->values[i]>s->values[top[low]])top[low]=i;}
                }
                for(int j=0;j<n;j++)fresh[top[j]]=1;
            }
            for(size_t i=0;i<s->count;i++)if(s->keys[i].group>=3)fresh[i]=1;
            size_t slice=(s->count+(size_t)sweep-1)/(size_t)sweep;
            for(size_t j=0;j<slice;j++){fresh[s->cursor]=1;s->cursor=(s->cursor+1)%s->count;}
            for(size_t i=0;i<s->count;i++)if(fresh[i])s->values[i]=accept_value(&s->keys[i],read_key(s->smc,s->keys[i].key,s->keys[i].info));
        }
        for(size_t i=0;i<s->count;i++){
            sensor k=s->keys[i];double v=s->values[i];if(!isfinite(v))continue;
            if(!isfinite(values[k.group]) || v>values[k.group])values[k.group]=v;
            if(k.group==0)h->cpu_sensors++;if(k.group==1)h->gpu_sensors++;
        }
    }
    h->cpu_temp=values[0];h->gpu_temp=values[1];h->memory_temp=values[2];h->ssd_temp=values[3];h->fan0=values[4];h->fan1=values[5];
    h->smc_cpu_ms=(thermo_thread_cpu_ns()-phase)/1e6;phase=thermo_thread_cpu_ns();
    if(s && s->gpu){
        CFTypeRef stats=IORegistryEntryCreateCFProperty(s->gpu,CFSTR("PerformanceStatistics"),kCFAllocatorDefault,0);
        if(stats && CFGetTypeID(stats)==CFDictionaryGetTypeID()){
            CFTypeRef value=CFDictionaryGetValue((CFDictionaryRef)stats,CFSTR("Device Utilization %"));double v;
            if(value && CFGetTypeID(value)==CFNumberGetTypeID() && CFNumberGetValue((CFNumberRef)value,kCFNumberDoubleType,&v) && isfinite(v) && v>=0 && v<=100)h->gpu_percent=v;
            // Same dictionary: unified memory the GPU driver holds ("In use") and has reserved ("Alloc").
            int64_t bytes;
            value=CFDictionaryGetValue((CFDictionaryRef)stats,CFSTR("In use system memory"));
            if(value && CFGetTypeID(value)==CFNumberGetTypeID() && CFNumberGetValue((CFNumberRef)value,kCFNumberSInt64Type,&bytes) && bytes>=0){h->gpu_memory_used=(uint64_t)bytes;h->gpu_memory_used_valid=1;}
            value=CFDictionaryGetValue((CFDictionaryRef)stats,CFSTR("Alloc system memory"));
            if(value && CFGetTypeID(value)==CFNumberGetTypeID() && CFNumberGetValue((CFNumberRef)value,kCFNumberSInt64Type,&bytes) && bytes>=0){h->gpu_memory_alloc=(uint64_t)bytes;h->gpu_memory_alloc_valid=1;}
        }if(stats)CFRelease(stats);
    }
    h->gpu_cpu_ms=(thermo_thread_cpu_ns()-phase)/1e6;phase=thermo_thread_cpu_ns();
    h->memory_total=s?s->memory_total:0;size_t len;
    vm_statistics64_data_t vm;mach_msg_type_number_t count=HOST_VM_INFO64_COUNT;
    if(host_statistics64(mach_host_self(),HOST_VM_INFO64,(host_info64_t)&vm,&count)==KERN_SUCCESS){
        vm_size_t page=s?s->page:0;
        // "Used" as Activity Monitor counts it. The earlier active+wired+compressed-purgeable missed
        // anonymous pages on the inactive queue (a loaded but idle model: 122 GiB reported while the GPU
        // had 150 GiB allocated) and counted file cache on the active queue, which Activity Monitor leaves out.
        h->memory_used=thermo_memory_used_pages(&vm)*page;
        h->memory_compressed=(uint64_t)vm.compressor_page_count*page;
        h->memory_wired=(uint64_t)vm.wire_count*page;
        h->memory_cached=(uint64_t)vm.external_page_count*page;
        h->memory_free=(uint64_t)vm.free_count*page;
        h->memory_detail_valid=1;
    }
    uint64_t limit=0;len=sizeof(limit);if(!sysctlbyname("iogpu.wired_limit_mb",&limit,&len,NULL,0) && limit>0 && limit<=UINT64_MAX/(1024*1024))h->gpu_wired_limit=limit*1024*1024;
    struct xsw_usage swap;len=sizeof(swap);if(!sysctlbyname("vm.swapusage",&swap,&len,NULL,0)){h->swap_used=swap.xsu_used;h->swap_valid=1;}
    int32_t pressure=0;len=sizeof(pressure);if(!sysctlbyname("kern.memorystatus_vm_pressure_level",&pressure,&len,NULL,0) && (pressure==1 || pressure==2 || pressure==4))h->memory_pressure=pressure;
    h->system_cpu_ms=(thermo_thread_cpu_ns()-phase)/1e6;
}


int thermo_read_gpu_processes(thermo_gpu_counter *out,size_t capacity) {
    // AGX user clients are not registered services: walk IOAccelerator's IOService subtree.
    io_service_t accelerator=IOServiceGetMatchingService(kIOMainPortDefault,IOServiceMatching("IOAccelerator"));
    if(!accelerator)return -1;
    io_iterator_t iter=0;
    kern_return_t status=IORegistryEntryCreateIterator(accelerator,kIOServicePlane,kIORegistryIterateRecursively,&iter);
    IOObjectRelease(accelerator);if(status!=KERN_SUCCESS)return -1;
    size_t written=0;io_registry_entry_t entry;int overflow=0,saw_agx=0;
    struct {int pid;uint64_t birth;} births[1024];size_t birth_count=0;
    while((entry=IOIteratorNext(iter))) {
        if(!IOObjectConformsTo(entry,"AGXDeviceUserClient")){IOObjectRelease(entry);continue;}
        saw_agx=1;
        CFTypeRef creator=IORegistryEntryCreateCFProperty(entry,CFSTR("IOUserClientCreator"),kCFAllocatorDefault,0);
        CFTypeRef usage=IORegistryEntryCreateCFProperty(entry,CFSTR("AppUsage"),kCFAllocatorDefault,0);
        char text[256]={0};int pid=0;char name[64]={0};uint64_t registry=0,birth=0;
        if(creator && CFGetTypeID(creator)==CFStringGetTypeID() && CFStringGetCString(creator,text,sizeof(text),kCFStringEncodingUTF8))sscanf(text,"pid %d, %63[^\n]",&pid,name);
        if(pid>0 && usage && CFGetTypeID(usage)==CFArrayGetTypeID() && IORegistryEntryGetRegistryEntryID(entry,&registry)==KERN_SUCCESS){
            int found=0;for(size_t i=0;i<birth_count;i++)if(births[i].pid==pid){birth=births[i].birth;found=1;break;}
            if(!found){struct proc_bsdinfo info={0};if(proc_pidinfo(pid,PROC_PIDTBSDINFO,0,&info,sizeof(info))==(int)sizeof(info))birth=info.pbi_start_tvsec*1000000ull+info.pbi_start_tvusec;
                if(birth_count<1024){births[birth_count].pid=pid;births[birth_count++].birth=birth;}}
            // An exited/protected PID with no verified birth cannot safely join the CPU identity.
            if(birth)for(CFIndex i=0;i<CFArrayGetCount(usage);i++){
                CFTypeRef row=CFArrayGetValueAtIndex(usage,i);int64_t ns=0;
                if(CFGetTypeID(row)!=CFDictionaryGetTypeID())continue;
                CFTypeRef value=CFDictionaryGetValue(row,CFSTR("accumulatedGPUTime"));
                if(!value || CFGetTypeID(value)!=CFNumberGetTypeID() || !CFNumberGetValue(value,kCFNumberSInt64Type,&ns) || ns<0)continue;
                if(written==capacity){overflow=1;break;}
                thermo_gpu_counter *c=&out[written++];*c=(thermo_gpu_counter){.registry_id=registry,.birth=birth,.gpu_ns=(uint64_t)ns,.pid=pid,.channel=(int32_t)i};strlcpy(c->name,name,sizeof(c->name));
            }
        }
        if(creator)CFRelease(creator);if(usage)CFRelease(usage);IOObjectRelease(entry);
        if(overflow)break;
    }
    int valid=IOIteratorIsValid(iter);IOObjectRelease(iter);return overflow ? -2:(!saw_agx || !valid) ? -1:(int)written;
}

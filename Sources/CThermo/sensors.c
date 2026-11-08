#include "Thermo.h"
#include <IOKit/IOKitLib.h>
#include <CoreFoundation/CoreFoundation.h>
#include <mach/mach.h>
#include <sys/sysctl.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>

// Read-only AppleSMC ABI. Never issue write/fan-control commands.
typedef struct {uint8_t major,minor,build,reserved;uint16_t release;} smc_version;
typedef struct {uint16_t version,length;uint32_t cpu,gpu,mem;} smc_limit;
typedef struct {uint32_t size,type;uint8_t attributes;} smc_info;
typedef struct {uint32_t key;smc_version version;smc_limit limit;smc_info info;uint8_t result,status,command;uint32_t index;uint8_t bytes[32];} smc_data;
typedef struct {uint32_t key;smc_info info;int group;} sensor;
struct thermo_sensors {io_connect_t smc;io_service_t gpu;size_t count;uint64_t memory_total;vm_size_t page;sensor keys[512];};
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
void thermo_sensors_read(thermo_sensors *s,thermo_hardware *h) {
    *h=(thermo_hardware){.cpu_temp=NAN,.gpu_temp=NAN,.memory_temp=NAN,.ssd_temp=NAN,.fan0=NAN,.fan1=NAN,.gpu_percent=NAN};
    uint64_t phase=thermo_thread_cpu_ns();
    double values[6]={NAN,NAN,NAN,NAN,NAN,NAN};
    if(s)for(size_t i=0;i<s->count;i++){
        sensor k=s->keys[i];double v=read_key(s->smc,k.key,k.info);
        if(!isfinite(v) || (k.group<4 && (v<0 || v>125)) || (k.group>=4 && (v<0 || v>20000)))continue;
        if(!isfinite(values[k.group]) || v>values[k.group])values[k.group]=v;
        if(k.group==0)h->cpu_sensors++;if(k.group==1)h->gpu_sensors++;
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
            if(value && CFGetTypeID(value)==CFNumberGetTypeID() && CFNumberGetValue((CFNumberRef)value,kCFNumberSInt64Type,&bytes) && bytes>0)h->gpu_memory_used=(uint64_t)bytes;
            value=CFDictionaryGetValue((CFDictionaryRef)stats,CFSTR("Alloc system memory"));
            if(value && CFGetTypeID(value)==CFNumberGetTypeID() && CFNumberGetValue((CFNumberRef)value,kCFNumberSInt64Type,&bytes) && bytes>0)h->gpu_memory_alloc=(uint64_t)bytes;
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
    }
    struct xsw_usage swap;len=sizeof(swap);if(!sysctlbyname("vm.swapusage",&swap,&len,NULL,0)){h->swap_used=swap.xsu_used;h->swap_valid=1;}
    int32_t pressure=0;len=sizeof(pressure);if(!sysctlbyname("kern.memorystatus_vm_pressure_level",&pressure,&len,NULL,0) && (pressure==1 || pressure==2 || pressure==4))h->memory_pressure=pressure;
    h->system_cpu_ms=(thermo_thread_cpu_ns()-phase)/1e6;
}

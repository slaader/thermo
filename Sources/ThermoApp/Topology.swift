import Foundation
import IOKit
import Darwin

struct CPUCoreInfo { let id:Int;let group:String;let code:String;let cluster:Int;let die:Int;let order:Int }
struct CPUGroup { let name:String;let code:String;let cores:[CPUCoreInfo] }
struct HardwareTopology {
    let groups:[CPUGroup]
    let gpuCores:Int?
    let verified:Bool
    var cores:[CPUCoreInfo] { groups.flatMap(\.cores) }
    static func detect(count:Int) -> HardwareTopology {
        func integer(_ key:String)->Int? {
            var v:Int32=0;var size=MemoryLayout<Int32>.size
            return sysctlbyname(key,&v,&size,nil,0)==0 ? Int(v) : nil
        }
        func string(_ key:String)->String? {
            var n=0;guard sysctlbyname(key,nil,&n,nil,0)==0,n>0,n<256 else{return nil}
            var a=[CChar](repeating:0,count:n);return sysctlbyname(key,&a,&n,nil,0)==0 ? String(cString:a) : nil
        }
        func prop(_ entry:io_registry_entry_t,_ key:String)->AnyObject? { IORegistryEntryCreateCFProperty(entry,key as CFString,kCFAllocatorDefault,0)?.takeRetainedValue() }
        func number(_ value:AnyObject?)->Int? {
            if let n=value as? NSNumber{return n.intValue}
            if let d=value as? Data,d.count>=4{return Int(d.withUnsafeBytes{$0.loadUnaligned(as:UInt32.self)})}
            return nil
        }
        var levels:[(String,Int,Int)]=[]
        for level in 0..<(integer("hw.nperflevels") ?? 0) {
            if let name=string("hw.perflevel\(level).name"),let n=integer("hw.perflevel\(level).logicalcpu") {levels.append((name,n,level))}
        }
        var raw:[(Int,String,Int,Int)]=[]
        let cpus=IORegistryEntryFromPath(kIOMainPortDefault,"IODeviceTree:/cpus")
        if cpus != 0 {
            var iterator:io_iterator_t=0
            if IORegistryEntryGetChildIterator(cpus,kIODeviceTreePlane,&iterator)==KERN_SUCCESS {
                while true {
                    let cpu=IOIteratorNext(iterator);if cpu==0{break};defer{IOObjectRelease(cpu)}
                    guard let id=number(prop(cpu,"logical-cpu-id")) else{continue}
                    let value=prop(cpu,"cluster-type")
                    let code=(value as? Data).flatMap {String(data:$0.prefix{$0 != 0},encoding:.utf8)} ?? (value as? String) ?? "?"
                    raw.append((id,code,number(prop(cpu,"logical-cluster-id")) ?? -1,number(prop(cpu,"die-id")) ?? -1))
                }
                IOObjectRelease(iterator)
            };IOObjectRelease(cpus)
        }
        let valid=raw.count==count && Set(raw.map{$0.0})==Set(0..<count)
        var groups:[CPUGroup]=[]
        if valid {
            let codes=Dictionary(grouping:raw,by:{$0.1})
            for (code,members) in codes {
                let matches=levels.filter{$0.1==members.count}
                let label=matches.count==1 ? matches[0].0 : "Cluster \(code)"
                let order=matches.count==1 ? matches[0].2 : 100
                groups.append(CPUGroup(name:label,code:code,cores:members.sorted{$0.0<$1.0}.map{CPUCoreInfo(id:$0.0,group:label,code:code,cluster:$0.2,die:$0.3,order:order)}))
            }
            groups.sort{($0.cores.first?.order ?? 100,$0.name)<($1.cores.first?.order ?? 100,$1.name)}
        } else {groups=[CPUGroup(name:"CPU",code:"?",cores:(0..<count).map{CPUCoreInfo(id:$0,group:"CPU",code:"?",cluster:-1,die:-1,order:100)})]}
        var gpu:Int?
        let device=IOServiceGetMatchingService(kIOMainPortDefault,IOServiceMatching("IOAccelerator"))
        if device != 0 {gpu=number(prop(device,"gpu-core-count"));IOObjectRelease(device)}
        return HardwareTopology(groups:groups,gpuCores:gpu,verified:valid)
    }
}

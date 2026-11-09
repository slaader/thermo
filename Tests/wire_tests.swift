import Foundation
@main struct WireTests {
    static func main() throws {
        func packet() -> Data {
            var d = Data(repeating:0,count:248)
            func set<T:FixedWidthInteger>(_ v:T,_ n:Int) { var x = v.littleEndian;withUnsafeBytes(of:&x) { d.replaceSubrange(n..<(n+$0.count),with:$0) } }
            set(UInt32(0x54484d31),0);set(UInt16(1),4);set(UInt32(248),8);set(UInt32(1),12)
            set(UInt64(0),16);set(UInt64(1_000_000_000),24);set(UInt64(1_250_000_000),32);set(UInt32(2),40);set(UInt32(2),44)
            for (i,pid) in [10,20].enumerated() {
                let o = 48+i*84;set(UInt32(i),o);set(UInt32(pid),o+4);set(UInt64(pid*100),o+8);set(UInt32(1),o+16)
                d.replaceSubrange((o+20)..<(o+21),with:[UInt8(65+i)])
                let v = 216+i*16;set(UInt32(0),v);set(UInt32(i),v+4);set(UInt64(i==0 ? 200_000_000 : 50_000_000),v+8)
            }
            return d
        }
        let d = packet();let size = try Wire.frameSize(d);precondition(size==248)
        var stream=Data([0,0,0])+d+d
        stream.removeFirst(3)
        for _ in 0..<2{let size=try Wire.frameSize(stream)!;let sliced=try Wire.decode(stream.prefix(size),cores:1);precondition(sliced.cores[0].shares[0].time_ns==200_000_000);stream.removeFirst(size)}
        precondition(stream.isEmpty)
        let f = try Wire.decode(d,cores:1)
        precondition(f.cores[0].shares[0].time_ns==200_000_000 && f.cores[0].shares[1].time_ns==50_000_000)
        precondition(f.cores[0].shares[0].pid==10 && f.cores[0].shares[1].name=="B")
        func rejected(_ data:Data, cores:Int = 1) {
            do { _ = try Wire.decode(data,cores:cores);fatalError("Malformed frame accepted") } catch {}
        }
        rejected(d.dropLast());rejected(d,cores:2)
        for (offset,value) in [(0,UInt8(0)),(4,2),(6,1),(40,255),(216,255),(220,255),(224,255)] {
            var broken = d;broken[offset] = value;rejected(broken)
        }
        for count in 0..<48 { let size = try Wire.frameSize(Data(d.prefix(count)));precondition(size == nil) }
        // Flag 8 (source owner table overflowed, sticky) keeps the frame valid; any other bit does not.
        precondition(f.tableOverflow==nil)
        var full=d;full[6]=8
        let tolerated=try Wire.decode(full,cores:1)
        precondition(tolerated.tableOverflow==true && tolerated.cores[0].shares[0].time_ns==200_000_000 && tolerated.cores[0].shares[1].time_ns==50_000_000)
        for flags:UInt8 in [1,2,4,9,10,12,16] { var broken=d;broken[6]=flags;rejected(broken) }
        var high=d;high[7]=1;rejected(high)
        var v2=Data(d.prefix(48))+Data(repeating:0,count:64)+Data(d.dropFirst(48))
        func put<T:FixedWidthInteger>(_ value:T,_ at:Int){var n=value.littleEndian;withUnsafeBytes(of:&n){v2.replaceSubrange(at..<(at+$0.count),with:$0)}}
        put(UInt16(2),4);put(UInt32(v2.count),8);put(UInt64(1_250_000_100),48);put(UInt64(32),104)
        let timed=try Wire.decode(v2,cores:1);precondition(timed.sourceMetrics?.cacheUsed==32 && timed.cores[0].shares[0].time_ns==200_000_000)
        let v2size=try Wire.frameSize(v2);precondition(v2size==312)
        for version:UInt16 in [3,4] {
            let extra=version==4 ? 32:16
            v2=Data(v2.prefix(112))+Data(repeating:0,count:extra)+Data(v2.dropFirst(112))
            put(version,4);put(UInt32(v2.count),8);put(UInt64(25),112);put(UInt64(25),120)
            if version==4 {put(UInt64(50),128);put(UInt64(0),136)}
            let parsed=try Wire.decode(v2,cores:1)
            precondition(parsed.sourceMetrics?.processingQOS==25 && parsed.cores[0].shares[1].time_ns==50_000_000)
            if version==4 {precondition(parsed.sourceMetrics?.collectionInterval==50 && parsed.sourceMetrics?.coprocessorEnabled==0);put(UInt64(2),136);rejected(v2)}
            v2=Data(d.prefix(48))+Data(repeating:0,count:64)+Data(d.dropFirst(48))
        }
        var overflow=d;var maximum=UInt64.max;withUnsafeBytes(of:&maximum){overflow.replaceSubrange(32..<40,with:$0)};rejected(overflow)
        var bin = HistoryBin(id:0,cpu:[0],cpuWeight:[0],attribution:[[:]])
        bin.merge(f);precondition(bin.attribution[0].count==2 && bin.traceDuration==0.25)
        bin.compacted = true
        let late = TraceFrame(type:"attribution",sequence:1,start_ns:1_250_000_000,end_ns:1_500_000_000,cores:[CoreShares(core_id:0,shares:[Share(kind:"application",pid:30,task_id:3000,name:"Late",time_ns:250_000_000)])],dropped_notifications:0,discontinuities:0)
        bin.merge(late)
        precondition(bin.attribution[0].values.filter { $0.kind=="application" }.count==2)
        precondition(bin.attribution[0].values.first { $0.kind=="other" }?.ns==250_000_000)
        precondition(bin.attribution[0].values.reduce(UInt64(0)) { $0+$1.ns }==500_000_000)
        var cadence = CadenceStats();cadence.record(250_000_000);cadence.record(500_000_000);cadence.record(2_000_000_000)
        precondition(cadence.missed==8 && cadence.maximumMS==2000)
        var policy = TraceRestartPolicy()
        for expected in [1.0,2,4,8,16,32,60,60] {
            policy.beginSession();policy.acceptedFrame()
            precondition(policy.afterExit(failed:true)==expected)
        }
        policy.beginSession();for _ in 0..<240 { policy.acceptedFrame() }
        precondition(policy.afterExit(failed:true)==1 && policy.afterExit(failed:false)==0.2)
        var percent=HistoryBin(id:0)
        for ns in [247984767,259885729,258261302]{let weight=Double(ns)/1e9;percent.gpu+=100*weight;percent.gpuWeight+=weight}
        precondition(percent.gpu/percent.gpuWeight>100)
        percent.cpu=[percent.gpu];percent.cpuWeight=[percent.gpuWeight]
        precondition(percent.gpuAverage==100 && percent.load(nil)==100 && percent.load(0)==100)
        precondition(boundedPercentMean(100.1)==nil && boundedPercentMean(Double.nan)==nil)
        print("PASS: bounded percent roundoff preserves strict wire limits")
        print("PASS: late-frame compaction retains exact sums; restart backoff survives short sessions and resets after 60s")
        print("PASS: actual binary decoder 80/20, task metadata, truncation, version, flags (table overflow tolerated), counts, indices and exact sums")
    }
}

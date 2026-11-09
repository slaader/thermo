import Foundation

enum WireError: Error { case invalid }
enum Wire {
    static let magic: UInt32 = 0x54484d31
    static let tableOverflowFlag: UInt16 = 8
    static func frameSize(_ data: Data) throws -> Int? {
        guard data.count >= 48 else { return nil }
        return try data.withUnsafeBytes { bytes in
            guard bytes.loadUnaligned(as:UInt32.self) == magic,
                  [1,2,3,4].contains(bytes.loadUnaligned(fromByteOffset:4,as:UInt16.self)) else { throw WireError.invalid }
            let size = Int(bytes.loadUnaligned(fromByteOffset:8,as:UInt32.self))
            let version=bytes.loadUnaligned(fromByteOffset:4,as:UInt16.self),header=version==4 ? 144:version==3 ? 128:version==2 ? 112:48
            guard size >= header, size <= 2_000_000 else { throw WireError.invalid }
            return size
        }
    }
    static func decode(_ data: Data, cores: Int) throws -> TraceFrame {
        try data.withUnsafeBytes { bytes in
            func u32(_ n: Int) -> UInt32 { bytes.loadUnaligned(fromByteOffset:n,as:UInt32.self) }
            func u64(_ n: Int) -> UInt64 { bytes.loadUnaligned(fromByteOffset:n,as:UInt64.self) }
            guard data.count >= 48 else{throw WireError.invalid}
            let version=bytes.loadUnaligned(fromByteOffset:4,as:UInt16.self),header=version==4 ? 144:version==3 ? 128:version==2 ? 112:48
            guard data.count >= header, u32(0)==magic, [1,2,3,4].contains(version),
                  u32(8)==data.count, u32(12)==cores else { throw WireError.invalid }
            let tasks = Int(u32(40)), shares = Int(u32(44))
            guard cores>0, cores<=64, tasks<=cores*256, shares<=cores*256,
                  data.count==header+84*tasks+16*shares else { throw WireError.invalid }
            let flags = bytes.loadUnaligned(fromByteOffset:6,as:UInt16.self)
            // Bit 8: a core ran more owners in one frame than the source's table holds (256). The source
            // books the excess as "Unattributed overflow", so every core still sums to exactly 250 ms,
            // and the bit then stays set for the rest of its session. Such frames are valid; dropped
            // events (1), discontinuities (2) and ABI errors (4) are not.
            guard flags & ~Wire.tableOverflowFlag==0 else { throw WireError.invalid }
            let kinds = ["unattributed","application","system","idle","interrupt"]
            var owners: [(Int,UInt64,String,String)] = [];owners.reserveCapacity(tasks)
            for i in 0..<tasks {
                let offset = header+i*84;let kind = Int(u32(offset+16))
                guard u32(offset)==i, kind<kinds.count else { throw WireError.invalid }
                let nameBytes = bytes[(offset+20)..<(offset+84)].prefix { $0 != 0 }
                owners.append((Int(Int32(bitPattern:u32(offset+4))),u64(offset+8),kinds[kind],String(decoding:nameBytes,as:UTF8.self)))
            }
            var rows = Array(repeating:[Share](),count:cores)
            var totals = Array(repeating:UInt64(0),count:cores)
            for i in 0..<shares {
                let offset = header+tasks*84+i*16;let core = Int(u32(offset)), task = Int(u32(offset+4)), ns = u64(offset+8)
                guard core<cores, task<tasks, ns<=250_000_000, rows[core].count<256, totals[core]<=250_000_000-ns else { throw WireError.invalid }
                totals[core] += ns;let o = owners[task]
                rows[core].append(Share(kind:o.2,pid:o.0,task_id:o.1,name:o.3,time_ns:ns))
            }
            guard totals.allSatisfy({ $0==250_000_000 }) else { throw WireError.invalid }
            var frame=TraceFrame(type:"attribution",sequence:u64(16),start_ns:u64(24),end_ns:u64(32),cores:rows.enumerated().map { CoreShares(core_id:$0.offset,shares:$0.element) },dropped_notifications:0,discontinuities:0)
            guard frame.end_ns>frame.start_ns,frame.end_ns-frame.start_ns==250_000_000,frame.end_ns<=UInt64.max-1_000_000_000 else{throw WireError.invalid}
            if flags & Wire.tableOverflowFlag != 0{frame.tableOverflow=true}
            if version>=2{frame.sourceMetrics=TraceSourceMetrics(publishedNS:u64(48),resolveNS:u64(56),maxResolveNS:u64(64),cacheMisses:u64(72),cacheResets:u64(80),events:u64(88),previousWriteNS:u64(96),cacheUsed:u64(104));if version>=3{frame.sourceMetrics?.processingQOS=u64(112);frame.sourceMetrics?.collectionQOS=u64(120)};if version>=4{guard u64(136)<=1 else{throw WireError.invalid};frame.sourceMetrics?.collectionInterval=u64(128);frame.sourceMetrics?.coprocessorEnabled=u64(136)}}
            return frame
        }
    }
}

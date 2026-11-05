import Foundation

enum WireError: Error { case invalid }
enum Wire {
    static let magic: UInt32 = 0x54484d31
    static func frameSize(_ data: Data) throws -> Int? {
        guard data.count >= 48 else { return nil }
        return try data.withUnsafeBytes { bytes in
            guard bytes.loadUnaligned(as:UInt32.self) == magic,
                  bytes.loadUnaligned(fromByteOffset:4,as:UInt16.self) == 1 else { throw WireError.invalid }
            let size = Int(bytes.loadUnaligned(fromByteOffset:8,as:UInt32.self))
            guard size >= 48, size <= 2_000_000 else { throw WireError.invalid }
            return size
        }
    }
    static func decode(_ data: Data, cores: Int) throws -> TraceFrame {
        try data.withUnsafeBytes { bytes in
            func u32(_ n: Int) -> UInt32 { bytes.loadUnaligned(fromByteOffset:n,as:UInt32.self) }
            func u64(_ n: Int) -> UInt64 { bytes.loadUnaligned(fromByteOffset:n,as:UInt64.self) }
            guard data.count >= 48, u32(0)==magic, bytes.loadUnaligned(fromByteOffset:4,as:UInt16.self)==1,
                  u32(8)==data.count, u32(12)==cores else { throw WireError.invalid }
            let tasks = Int(u32(40)), shares = Int(u32(44))
            guard cores>0, cores<=64, tasks<=cores*256, shares<=cores*256,
                  data.count==48+84*tasks+16*shares else { throw WireError.invalid }
            let flags = bytes.loadUnaligned(fromByteOffset:6,as:UInt16.self)
            guard flags==0 else { throw WireError.invalid }
            let kinds = ["unattributed","application","system","idle","interrupt"]
            var owners: [(Int,UInt64,String,String)] = [];owners.reserveCapacity(tasks)
            for i in 0..<tasks {
                let offset = 48+i*84;let kind = Int(u32(offset+16))
                guard u32(offset)==i, kind<kinds.count else { throw WireError.invalid }
                let nameBytes = bytes[(offset+20)..<(offset+84)].prefix { $0 != 0 }
                owners.append((Int(Int32(bitPattern:u32(offset+4))),u64(offset+8),kinds[kind],String(decoding:nameBytes,as:UTF8.self)))
            }
            var rows = Array(repeating:[Share](),count:cores)
            var totals = Array(repeating:UInt64(0),count:cores)
            for i in 0..<shares {
                let offset = 48+tasks*84+i*16;let core = Int(u32(offset)), task = Int(u32(offset+4)), ns = u64(offset+8)
                guard core<cores, task<tasks, ns<=250_000_000, rows[core].count<256, totals[core]<=250_000_000-ns else { throw WireError.invalid }
                totals[core] += ns;let o = owners[task]
                rows[core].append(Share(kind:o.2,pid:o.0,task_id:o.1,name:o.3,time_ns:ns))
            }
            guard totals.allSatisfy({ $0==250_000_000 }) else { throw WireError.invalid }
            return TraceFrame(type:"attribution",sequence:u64(16),start_ns:u64(24),end_ns:u64(32),cores:rows.enumerated().map { CoreShares(core_id:$0.offset,shares:$0.element) },dropped_notifications:0,discontinuities:0)
        }
    }
}

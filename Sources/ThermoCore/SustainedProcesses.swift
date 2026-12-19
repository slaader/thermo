import Foundation

/// A live summary only. No command lines, paths or per-process history on the wire.
public struct SustainedProcesses: Codable, Equatable, Sendable {
    public struct Memory: Codable, Equatable, Sendable {
        public let pid: Int, name: String, memoryBytes: UInt64
    }
    public struct CPU: Codable, Equatable, Sendable {
        public let pid: Int, name: String, percent: Double
    }
    public let windowSeconds: Int
    public let memory: [Memory]
    public let cpu: [CPU]

    func validate(cores: Int) throws {
        func valid(_ pid: Int, _ name: String) -> Bool {
            (1...Int(Int32.max)).contains(pid) && (1...256).contains(name.utf8.count)
                && !name.unicodeScalars.contains(where: CharacterSet.controlCharacters.contains)
        }
        guard (60...70).contains(windowSeconds), memory.count <= 3, cpu.count <= 3,
              Set(memory.map(\.pid)).count == memory.count, Set(cpu.map(\.pid)).count == cpu.count,
              memory.allSatisfy({ valid($0.pid, $0.name) && (1...1<<50).contains($0.memoryBytes) }),
              cpu.allSatisfy({ valid($0.pid, $0.name) && $0.percent.isFinite
                  && $0.percent >= 25 && $0.percent <= Double(cores)*100 })
        else { throw WireError.invalid }
    }
}

/// Keep just enough scans to cover a minute. An old process with a one-off spike
/// must not displace a process that has been holding resources throughout.
public struct SustainedProcessWindow: Sendable {
    public struct Entry: Sendable {
        public let counter: ProcessCounterWindow.Entry
        public let memoryBytes: UInt64?
        public init(counter: ProcessCounterWindow.Entry, memoryBytes: UInt64?) {
            self.counter = counter
            self.memoryBytes = memoryBytes
        }
    }
    private struct Scan: Sendable {
        let at: UInt64
        let rows: [Int32: Entry]
    }
    private var scans: [Scan] = []
    public private(set) var summary: SustainedProcesses?
    public init() {}

    public func due(at: UInt64) -> Bool {
        guard let last = scans.last else { return true }
        return at < last.at || at - last.at >= 4_900_000_000
    }

    public mutating func add(at: UInt64, entries: [Entry], cores: Int) {
        guard due(at: at) else { return }
        if let last = scans.last, at < last.at || at - last.at > 8_000_000_000 {
            self = Self()
        }
        var rows: [Int32: Entry] = [:]
        rows.reserveCapacity(entries.count)
        for entry in entries where entry.counter.pid > 0 && entry.counter.birth > 0 {
            rows[entry.counter.pid] = entry
        }
        scans.append(Scan(at: at, rows: rows))
        let minute: UInt64 = 60_000_000_000
        while scans.count > 1 && at - scans[1].at >= minute { scans.removeFirst() }
        guard let first = scans.first, at - first.at >= minute else { return }

        var memory: [SustainedProcesses.Memory] = []
        var cpu: [SustainedProcesses.CPU] = []
        for (pid, entry) in rows {
            let end = entry.counter
            var minimum = entry.memoryBytes ?? 0
            var busy = true
            var previous = end.cpuNS, time = at
            for scan in scans.dropLast().reversed() {
                guard let earlier = scan.rows[pid], earlier.counter.birth == end.birth,
                      earlier.counter.name == end.name else {
                    minimum = 0
                    busy = false
                    break
                }
                minimum = min(minimum, earlier.memoryBytes ?? 0)
                let start = earlier.counter.cpuNS
                if previous < start || Double(previous - start) < Double(time - scan.at) * 0.25 {
                    busy = false
                }
                previous = start
                time = scan.at
            }
            guard minimum > 0 || busy else { continue }
            let name = String(end.name.unicodeScalars.filter { !CharacterSet.controlCharacters.contains($0) })
            guard !name.isEmpty, name.utf8.count <= 256 else { continue }
            if minimum > 0 && minimum <= 1<<50 {
                memory.append(.init(pid: Int(pid), name: name, memoryBytes: minimum))
            }
            if busy && cores > 0 {
                let percent = Double(end.cpuNS - previous) / Double(at - first.at) * 100
                cpu.append(.init(pid: Int(pid), name: name, percent: min(percent, Double(cores)*100)))
            }
        }
        memory.sort { $0.memoryBytes == $1.memoryBytes ? $0.pid < $1.pid : $0.memoryBytes > $1.memoryBytes }
        cpu.sort { $0.percent == $1.percent ? $0.pid < $1.pid : $0.percent > $1.percent }
        summary = SustainedProcesses(windowSeconds: Int((at - first.at)/1_000_000_000),
                                     memory: Array(memory.prefix(3)), cpu: Array(cpu.prefix(3)))
    }
}

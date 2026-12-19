import XCTest
@testable import ThermoCore

final class SustainedProcessTests: XCTestCase {
    let second: UInt64 = 1_000_000_000
    typealias Entry = SustainedProcessWindow.Entry
    func row(_ pid: Int32, _ cpu: UInt64, _ memory: UInt64?, birth: UInt64 = 1, name: String = "worker") -> Entry {
        Entry(counter: .init(pid: pid, birth: birth, cpuNS: cpu, name: name), memoryBytes: memory)
    }

    func testMinimumHeldIncludesIdleAndRejectsLateSpikes() throws {
        var window = SustainedProcessWindow()
        for i in 0...12 {
            let time = UInt64(i)*5*second
            let rows = [row(3, 0, 900), row(2, 0, 900), row(1, 0, i == 12 ? 9999 : 1),
                        row(4, 0, i == 2 ? 600 : 950), row(5, 0, i == 5 ? nil : 1200),
                        row(6, 0, 1200, birth: i < 1 ? 1 : 2), row(7, 0, 1300, birth: 0)]
            window.add(at: time, entries: rows, cores: 4)
            if i < 12 { XCTAssertNil(window.summary) }
        }
        let usage = try XCTUnwrap(window.summary)
        XCTAssertEqual(usage.windowSeconds, 60)
        XCTAssertEqual(usage.memory.map(\.pid), [2,3,4])
        XCTAssertEqual(usage.memory.map(\.memoryBytes), [900,900,600])
        XCTAssertTrue(usage.cpu.isEmpty)
        window.add(at: 65*second, entries: [row(6, 0, 1200, birth: 2)], cores: 4)
        XCTAssertEqual(window.summary?.memory.map(\.pid), [6])
    }

    func testSustainedCPUUsesEveryIntervalAndOneCoreUnits() throws {
        var window = SustainedProcessWindow()
        for i in 0...12 {
            let t = UInt64(i)*5*second
            var rows = [row(1, t/4, nil), row(2, t*2, 1), row(3, t/2, 1),
                        row(4, t/3, 1), row(5, i < 12 ? 0 : t, 1),
                        row(6, i == 6 ? 0 : t, 1), row(7, t, 1, name: i < 3 ? "before" : "after")]
            if i != 5 { rows.append(row(8, t, 1)) }
            window.add(at: t, entries: rows, cores: 4)
        }
        let usage = try XCTUnwrap(window.summary)
        XCTAssertEqual(usage.cpu.map(\.pid), [2,3,4])
        XCTAssertEqual(usage.cpu[0].percent, 200, accuracy: 0.0001)
        XCTAssertEqual(usage.cpu[2].percent, 100/3.0, accuracy: 0.0001)
        window.add(at: 65*second, entries: [row(1, 65*second/4, nil)], cores: 4)
        XCTAssertEqual(window.summary?.cpu.first?.percent, 25)
        XCTAssertTrue(window.summary?.memory.isEmpty == true)
    }

    func testIrregularTimingGapAndClockReset() throws {
        var window = SustainedProcessWindow()
        for i in 0...12 {
            let t = UInt64(i)*5_200_000_000
            window.add(at: t, entries: [row(42, t, 123, name: "work\ner")], cores: 1)
            window.add(at: t+second, entries: [], cores: 1)
        }
        XCTAssertEqual(window.summary?.windowSeconds, 62)
        XCTAssertEqual(window.summary?.memory.first?.name, "worker")
        window.add(at: 74*second, entries: [], cores: 1)
        XCTAssertNil(window.summary)
        window.add(at: 0, entries: [], cores: 1)
        XCTAssertFalse(window.due(at: second))
    }

    func testOptionalSnapshotAndInvalidRows() throws {
        var value = MemoryReadingTests().shared()
        let encoder = JSONEncoder(), decoder = JSONDecoder()
        let old = try encoder.encode(value)
        XCTAssertFalse(String(decoding: old, as: UTF8.self).contains("sustainedProcesses"))
        try decoder.decode(SharedSnapshot.self, from: old).validate()
        let memory = SustainedProcesses.Memory(pid: 8, name: "worker", memoryBytes: 123)
        let cpu = SustainedProcesses.CPU(pid: 8, name: "worker", percent: 60)
        value.sustainedProcesses = .init(windowSeconds: 60, memory: [memory], cpu: [cpu])
        let decoded = try decoder.decode(SharedSnapshot.self, from: encoder.encode(value))
        try decoded.validate()
        XCTAssertEqual(decoded.sustainedProcesses, value.sustainedProcesses)
        for bad in [SustainedProcesses(windowSeconds: 59, memory: [], cpu: []),
                    .init(windowSeconds: 60, memory: [memory,memory], cpu: []),
                    .init(windowSeconds: 60, memory: [.init(pid: 1, name: "x", memoryBytes: .max)], cpu: []),
                    .init(windowSeconds: 60, memory: [], cpu: [.init(pid: 8, name: "x", percent: 24)]),
                    .init(windowSeconds: 60, memory: [], cpu: [.init(pid: 8, name: "x", percent: 101)]),
                    .init(windowSeconds: 60, memory: [], cpu: [.init(pid: 8, name: "x\ny", percent: 60)])] {
            value.sustainedProcesses = bad
            XCTAssertThrowsError(try value.validate())
        }
    }
}

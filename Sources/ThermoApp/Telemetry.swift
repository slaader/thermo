import Foundation
import AppKit
import CThermo

struct Snapshot {
    var time: UInt64 = 0
    var sequence = 0
    var cores: [Double] = [] // -1 means no counter progress
    var hardware = thermo_hardware()
    var processes: [ProcessRow] = []
    var history: [HistoryBin] = []
    var traceStatus = "Spouštění rozpadu…"
    var traceAvailable = false
    var traceDesired = true
    var thermal = 0
    var cadenceP95 = 0.0
    var sensorMS = 0.0
    var missed = 0
    var traceFrames = 0
    var traceErrors = 0
    var cpu: Double { let valid = cores.filter { $0 >= 0 }; return valid.isEmpty ? -1 : valid.reduce(0,+)/Double(valid.count) }
    var hottest: Double? { [hardware.cpu_temp,hardware.gpu_temp].filter(\.isFinite).max() }
}

// All decoder, process I/O, sensor calls and aggregation live on one serial
// queue. AppKit receives immutable values; no work is performed in draw().
final class Telemetry {
    let queue = DispatchQueue(label: "cz.thermo.collector", qos: .utility, autoreleaseFrequency: .workItem)
    var onSnapshot: ((Snapshot) -> Void)?
    private var timer: DispatchSourceTimer?
    private var sensors: OpaquePointer?
    private var previous = [thermo_cpu_ticks](repeating: thermo_cpu_ticks(), count: Int(THERMO_MAX_CORES))
    private var count: UInt32 = 0
    private var previousTime: UInt64 = 0
    private var previousProcesses: [Int32: thermo_process] = [:]
    private var processes = [thermo_process](repeating: thermo_process(), count: 16384)
    private var snapshot = Snapshot()
    private var bins: [UInt64: HistoryBin] = [:]
    private var cadence = CadenceStats()
    private var trace: Process?
    private var traceInput: Pipe?
    private var traceOutput: Pipe?
    private var traceError: Pipe?
    private var traceBuffer = Data()
    private var errorBuffer = Data()
    private var lastTrace: UInt64 = 0
    private var stopping = false
    private var wantsTrace = true
    private var sleeping = false
    private var lastTraceEnd: UInt64 = 0
    private var requestedStop = false
    private var acceptingTrace = false
    private var generation = 0
    private var restartPolicy = TraceRestartPolicy()
    private var stoppedOnError = false
    private var previousSensorTime: UInt64 = 0
    private var previousHot: Double?
    private var previousGPU: Double?
    private var sensorMidpoint: UInt64 = 0
    private var selectedCore: Int?
    private var dashboardVisible = true
    private var decodeCPU: UInt64 = 0
    private var ingestCPU: UInt64 = 0
    private var traceBytes: UInt64 = 0
    private var drawCPUms: Double = 0
    private var sampleCPUms: Double = 0
    private var nextDiagnostics: UInt64 = 0
    private let diagnosticURL: URL
    init() {
        let root = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("Thermo/Diagnostics", isDirectory: true)
        try? FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        diagnosticURL = root.appendingPathComponent("state.json")
    }
    func start() {
        queue.async { [self] in
            sensors = thermo_sensors_create()
            _ = thermo_read_cpus(&previous, previous.count, &count)
            previousTime = thermo_now_ns()
            startTrace()
            let source = DispatchSource.makeTimerSource(queue: queue)
            let clock = DispatchTime.now().uptimeNanoseconds
            source.schedule(deadline:DispatchTime(uptimeNanoseconds:(clock/250_000_000+1)*250_000_000),repeating:.milliseconds(250),leeway:.milliseconds(3))
            source.setEventHandler { [weak self] in self?.sample() }
            timer = source; source.resume()
        }
    }
    func flushDiagnostics() { queue.async { [self] in writeDiagnostics() } }
    func setDrawCPU(_ ms: Double) { queue.async { [self] in drawCPUms = ms } }
    func setSelection(core: Int?) { queue.async { [self] in selectedCore = core } }
    func setVisible(_ visible: Bool) { queue.async { [self] in dashboardVisible = visible; if !visible { previousProcesses.removeAll(); snapshot.processes = [] } } }
    func toggleTrace() { queue.async { [self] in
        wantsTrace.toggle(); previousProcesses.removeAll(); snapshot.processes = []
        if wantsTrace { startTrace() } else { stopTrace(); snapshot.traceStatus = "Rozpad je vypnutý" }
    } }
    func setTrace(enabled: Bool) {
        queue.async { [self] in
            wantsTrace = enabled; previousProcesses.removeAll(); snapshot.processes = []
            if enabled { startTrace() } else { stopTrace(); snapshot.traceStatus = "Rozpad je vypnutý" }
        }
    }
    func sleep() { queue.async { [self] in sleeping = true; stopTrace() } }
    func wake() { queue.async { [self] in
        sleeping = false; previousTime = thermo_now_ns()
        _ = thermo_read_cpus(&previous, previous.count, &count)
        previousProcesses.removeAll(); cadence.resetBaseline(); bins.removeAll(); snapshot.history = []; lastTraceEnd = 0; previousSensorTime = 0; previousHot = nil; previousGPU = nil; startTrace()
    } }
    func stop() {
        queue.sync { stopping = true; timer?.cancel(); timer = nil; stopTrace(); thermo_sensors_destroy(sensors); sensors = nil }
    }
    private func stopTrace() {
        requestedStop = true; acceptingTrace = false
        // Closing our control pipe asks the root child to finish and release ktrace.
        try? traceInput?.fileHandleForWriting.close()
        traceInput = nil
        snapshot.traceAvailable = false; lastTrace = 0
    }
    private func startTrace() {
        guard trace == nil, !stopping, !sleeping, wantsTrace else { return }
        let executable = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/thermo-trace")
        guard FileManager.default.isExecutableFile(atPath: executable.path) else { snapshot.traceStatus = "Chybí sběrač rozpadu"; return }
        generation += 1; let token = generation; restartPolicy.beginSession(); stoppedOnError = false; requestedStop = false
        let p = Process(), input = Pipe(), output = Pipe(), errors = Pipe()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/sudo")
        let testDuration = ProcessInfo.processInfo.environment["THERMO_TRACE_SECONDS"].flatMap(Double.init).flatMap { $0.isFinite && $0>=1 && $0<=3600 ? $0 : nil } ?? 3600
        p.arguments = ["-n", executable.path, "--seconds", String(testDuration), "--control-stdin", "--aligned-boundaries", "--binary"]
        p.standardInput = input; p.standardOutput = output; p.standardError = errors
        traceBuffer.removeAll(keepingCapacity: true); errorBuffer.removeAll(keepingCapacity: true); lastTraceEnd = 0
        output.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            if data.isEmpty { handle.readabilityHandler = nil; return }
            let received = thermo_now_ns()
            self?.queue.async { [weak self] in self?.readTrace(data, token:token, received:received) }
        }
        errors.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            if data.isEmpty { handle.readabilityHandler = nil; return }
            self?.queue.async { [weak self] in guard let self, self.generation == token else { return }; if self.errorBuffer.count < 8192 { self.errorBuffer.append(data) } }
        }
        p.terminationHandler = { [weak self] process in self?.queue.async { [weak self] in
            guard let self, self.generation == token else { return }
            self.traceOutput?.fileHandleForReading.readabilityHandler = nil
            self.traceError?.fileHandleForReading.readabilityHandler = nil
            self.trace = nil; self.traceInput = nil; self.traceOutput = nil; self.traceError = nil
            self.snapshot.traceAvailable = false; self.lastTrace = 0
            let detail = String(data:self.errorBuffer,encoding:.utf8) ?? ""
            let permanent = [77,78].contains(process.terminationStatus) || (detail.contains("password") || detail.contains("not allowed") || detail.contains("sudoers"))
            if permanent {
                self.wantsTrace = false
                self.snapshot.traceStatus = detail.contains("password") ? "Rozpad potřebuje oprávnění správce; základní měření běží" : "Rozpad není na této verzi macOS podporován"
            } else if !self.stopping && self.wantsTrace && !self.sleeping {
                self.snapshot.traceStatus = "Obnovování rozpadu…"
                let failed = self.stoppedOnError || (!self.requestedStop && process.terminationStatus != 0)
                let delay = self.restartPolicy.afterExit(failed:failed)
                self.queue.asyncAfter(deadline:.now()+delay) { [weak self] in self?.startTrace() }
            } else { self.snapshot.traceStatus = "Rozpad je vypnutý" }

        } }
        do {
            try p.run(); acceptingTrace = true; trace = p; traceInput = input; traceOutput = output; traceError = errors
            snapshot.traceStatus = "Připojování k plánovači…"
        } catch {
            output.fileHandleForReading.readabilityHandler = nil; errors.fileHandleForReading.readabilityHandler = nil
            snapshot.traceStatus = "Sběrač nelze spustit: \(error.localizedDescription)"
        }
    }
    private func readTrace(_ data: Data, token: Int, received: UInt64) {
        guard acceptingTrace, generation == token, wantsTrace, !sleeping, !stopping, !data.isEmpty else { return }
        let cpuStart = thermo_thread_cpu_ns();defer { decodeCPU += thermo_thread_cpu_ns()-cpuStart }
        traceBytes += UInt64(data.count)
        traceBuffer.append(data)
        guard traceBuffer.count < 4_000_000 else { stoppedOnError = true; snapshot.traceErrors += 1; stopTrace(); traceBuffer.removeAll(); return }
        while !traceBuffer.isEmpty {
            let frame: TraceFrame
            do {
                guard let size = try Wire.frameSize(traceBuffer), traceBuffer.count>=size else { return }
                let packet = Data(traceBuffer.prefix(size));traceBuffer.removeFirst(size)
                frame = try Wire.decode(packet,cores:Int(count))
            } catch {
                stoppedOnError = true; snapshot.traceErrors += 1; stopTrace(); traceBuffer.removeAll(); snapshot.traceStatus = "Rozpad přerušen: neplatná data"; return
            }
            guard frame.type == "attribution", frame.end_ns > frame.start_ns,
                  frame.end_ns - frame.start_ns == 250_000_000,
                  frame.dropped_notifications == 0, frame.discontinuities == 0,
                  frame.cores.count == Int(count),
                  frame.cores.enumerated().allSatisfy({ index, core in core.core_id == index && core.shares.reduce(UInt64(0)) { $0 + $1.time_ns } == 250_000_000 }) else {
                stoppedOnError = true; snapshot.traceErrors += 1; stopTrace(); snapshot.traceStatus = "Rozpad přerušen: neúplná časová osa"; return
            }
            guard (lastTraceEnd == 0 || frame.start_ns == lastTraceEnd), frame.end_ns <= received+250_000_000,
                  received <= frame.end_ns+1_000_000_000 else {
                stoppedOnError = true; snapshot.traceErrors += 1; stopTrace(); snapshot.traceStatus = "Rozpad zastaven: stará nebo nesouvislá data"; return
            }
            restartPolicy.acceptedFrame()
            lastTraceEnd = frame.end_ns
            lastTrace = received; snapshot.traceFrames += 1; snapshot.traceAvailable = true
            snapshot.traceStatus = "Rozpad: události plánovače · experimentální"
            addTrace(frame)
            guard acceptingTrace else { return }
        }
    }
    private func bin(_ id: UInt64) -> HistoryBin {
        bins.removeValue(forKey:id) ?? HistoryBin(id: id, cpu: Array(repeating: 0, count: Int(count)), cpuWeight: Array(repeating: 0, count: Int(count)), attribution: Array(repeating: [:], count: Int(count)))
    }
    private func pieces(start: UInt64, end: UInt64, body: (UInt64, UInt64) -> Void) {
        var t = start
        while t < end { let id = t / 10_000_000_000; let boundary = min(end, (id + 1) * 10_000_000_000); body(id,boundary-t); t = boundary }
    }
    private func addTrace(_ frame: TraceFrame) {
        let cpuStart = thermo_thread_cpu_ns();defer { ingestCPU += thermo_thread_cpu_ns()-cpuStart }
        // The helper aligns its 250ms source frames to monotonic 10s boundaries.
        // Never split a per-frame total proportionally across history bins.
        let id = frame.start_ns/10_000_000_000
        guard frame.start_ns%250_000_000 == 0,
              (frame.end_ns-1)/10_000_000_000 == id else {
            stoppedOnError = true; snapshot.traceErrors += 1; stopTrace(); snapshot.traceStatus = "Rozpad přerušen: nesouhlasí hranice intervalu"; return
        }
        var b = bin(id);b.merge(frame)
        bins[id] = b
    }
    private func sample() {
        guard !sleeping else { return }
        let sampleCPUstart = thermo_thread_cpu_ns();defer { sampleCPUms = Double(thermo_thread_cpu_ns()-sampleCPUstart)/1e6 }
        let now = thermo_now_ns(); let dt = now - previousTime
        var current = previous; var n: UInt32 = 0
        let readOK = thermo_read_cpus(&current, current.count, &n) == 0
        if readOK && n != count { bins.removeAll(); snapshot.history = []; previousProcesses.removeAll() }
        let valid = readOK && n == count && dt > 0 && dt < 1_000_000_000
        snapshot.cores = valid ? (0..<Int(n)).map { thermo_cpu_fraction(previous[$0],current[$0])*100 } : Array(repeating: -1,count:Int(n))
        if n > 0 { count = n }; previous = current
        let sensorBegin = thermo_now_ns()
        thermo_sensors_read(sensors, &snapshot.hardware)
        let sensorEnd = thermo_now_ns()
        sensorMidpoint = sensorBegin+(sensorEnd-sensorBegin)/2
        snapshot.sensorMS = Double(sensorEnd-sensorBegin)/1e6
        snapshot.traceDesired = wantsTrace
        snapshot.time = now; snapshot.sequence += 1; snapshot.thermal = ProcessInfo.processInfo.thermalState.rawValue
        cadence.record(dt);snapshot.missed = cadence.missed
        if valid {
            pieces(start: previousTime,end: now) { id,ns in
                var b = bin(id); let weight = Double(ns)/1e9; b.duration += weight
                for i in snapshot.cores.indices where snapshot.cores[i] >= 0 { b.cpu[i] += snapshot.cores[i]*weight; b.cpuWeight[i] += weight }
                bins[id] = b
            }
        }
        // Temperature/GPU are sample-and-hold between actual sensor midpoints.
        // Maxima belong to the bin containing the observation, never an earlier bin.
        if previousSensorTime>0 && sensorMidpoint>previousSensorTime && sensorMidpoint-previousSensorTime<1_000_000_000 {
            pieces(start:previousSensorTime,end:sensorMidpoint) { id,ns in
                var b = bin(id); let weight = Double(ns)/1e9
                if let temp = previousHot { b.temperature += temp*weight; b.tempWeight += weight }
                if let gpu = previousGPU { b.gpu += gpu*weight; b.gpuWeight += weight }
                bins[id] = b
            }
        }
        if let hot = snapshot.hottest { let id = sensorMidpoint/10_000_000_000;var b = bin(id);b.tempMax = max(b.tempMax,hot);bins[id] = b }
        previousSensorTime = sensorMidpoint;previousHot = snapshot.hottest
        previousGPU = snapshot.hardware.gpu_percent.isFinite ? snapshot.hardware.gpu_percent : nil
        previousTime = now
        if lastTrace > 0 && now-lastTrace > 1_000_000_000 { snapshot.traceAvailable = false; snapshot.traceStatus = "Čekání na aktuální rozpad…" }
        // Compact closed bins once. Keep every category separate and preserve
        // exact time; small historical apps are explicitly grouped as Other.
        let currentID = now/10_000_000_000
        for id in Array(bins.keys) where id<currentID {
            guard var b = bins.removeValue(forKey:id) else { continue }
            let closedThrough = (id+1)*10_000_000_000
            if !b.compacted && (lastTraceEnd>=closedThrough || !acceptingTrace || now>=closedThrough+1_250_000_000) {
                for core in b.attribution.indices {
                    let rows = b.attribution[core].values.sorted { $0.ns>$1.ns }
                    var kept: [OwnerKey:BreakdownRow] = [:];var apps = 0;var other: UInt64 = 0
                    for row in rows {
                        if row.kind != "application" || apps<12 { kept[row.id] = row; if row.kind == "application" { apps += 1 } }
                        else { other += row.ns }
                    }
                    if other>0 { let key = OwnerKey(pid:-2,task:0,kind:"other");kept[key] = BreakdownRow(id:key,pid:-2,name:"Ostatní aplikace",kind:"other",ns:other) }
                    b.attribution[core] = kept
                }
                b.compacted = true
            }
            bins[id] = b
        }
        let oldest = now/10_000_000_000 > 30 ? now/10_000_000_000-30 : 0
        bins = bins.filter { $0.key >= oldest }
        snapshot.history = bins.values.sorted { $0.id < $1.id }.suffix(30).map { value in
            var summary = value
            summary.attribution = value.attribution.enumerated().map { index, rows in index==selectedCore ? rows : [:] }
            return summary
        }
        if snapshot.traceAvailable {
            let recent = bins.values.sorted { $0.id < $1.id }.suffix(2)
            // Current 10s bin is the common interval for app/core attribution.
            if let b = recent.last, b.traceDuration > 0 {
                var rows: [OwnerKey: ProcessRow] = [:]
                for core in b.attribution { for (key,row) in core where row.kind == "application" {
                    var p = rows[key] ?? ProcessRow(id:key,pid:row.pid,name:row.name,cores:0)
                    p.cores += Double(row.ns)/1e9/b.traceDuration; rows[key] = p
                } }
                snapshot.processes = rows.values.sorted { $0.cores > $1.cores }
            }
        } else if dashboardVisible && snapshot.sequence % 4 == 0 {
            // Fallback is process-only; never infer a process-to-core mapping.
            let n = thermo_read_processes(&processes,processes.count)
            if n > 0 {
                var next: [Int32:thermo_process] = [:]; var rows: [ProcessRow] = []
                for i in 0..<Int(n) {
                    var p = processes[i]; next[p.pid] = p
                    if let old = previousProcesses[p.pid], old.start_sec == p.start_sec, old.start_usec == p.start_usec, p.cpu_ns >= old.cpu_ns, p.observed_ns > old.observed_ns, p.observed_ns-old.observed_ns < 1_500_000_000 {
                        let load = Double(p.cpu_ns-old.cpu_ns)/Double(p.observed_ns-old.observed_ns)
                        if load > 0.001 { let name = withUnsafePointer(to:&p.name) { $0.withMemoryRebound(to:CChar.self,capacity:64) { String(cString:$0) } }; rows.append(ProcessRow(id:OwnerKey(pid:Int(p.pid),task:p.start_sec*1_000_000+p.start_usec,kind:"application"),pid:Int(p.pid),name:name,cores:load)) }
                    }
                }
                previousProcesses = next; snapshot.processes = rows.sorted { $0.cores > $1.cores }
            }
        }
        if snapshot.sequence % 8 == 0 { snapshot.cadenceP95 = cadence.p95 }
        if now >= nextDiagnostics { nextDiagnostics = now+30_000_000_000; writeDiagnostics() }
        let value = snapshot
        DispatchQueue.main.async { [weak self] in self?.onSnapshot?(value) }
    }
    private func writeDiagnostics() {
        let object: [String: Any] = ["pid": ProcessInfo.processInfo.processIdentifier, "sequence":snapshot.sequence,"cores":snapshot.cores.count,"cpu_percent":snapshot.cpu,"hottest_core_percent":snapshot.cores.max() ?? -1,"cpu_temp": snapshot.hardware.cpu_temp.isFinite ? snapshot.hardware.cpu_temp : NSNull(),"gpu_temp":snapshot.hardware.gpu_temp.isFinite ? snapshot.hardware.gpu_temp : NSNull(),"gpu_percent":snapshot.hardware.gpu_percent.isFinite ? snapshot.hardware.gpu_percent : NSNull(),"sensor_ms":snapshot.sensorMS,"sensor_midpoint_ns":sensorMidpoint,"trace_generation":generation,"session_frames":restartPolicy.sessionFrames,"restart_delay_seconds":restartPolicy.delay,"smc_thread_cpu_ms":snapshot.hardware.smc_cpu_ms,"gpu_thread_cpu_ms":snapshot.hardware.gpu_cpu_ms,"system_thread_cpu_ms":snapshot.hardware.system_cpu_ms,"sample_thread_cpu_ms":sampleCPUms,"decode_cpu_ms_total":Double(decodeCPU)/1e6,"ingest_cpu_ms_total":Double(ingestCPU)/1e6,"trace_bytes_total":traceBytes,"draw_cpu_ms":drawCPUms,"cadence_p95_ms":snapshot.cadenceP95,"cadence_max_ms":cadence.maximumMS,"missed":snapshot.missed,"trace_frames":snapshot.traceFrames,"trace_errors":snapshot.traceErrors,"trace_available":snapshot.traceAvailable,"trace_status":snapshot.traceStatus,"history_bins":snapshot.history.count,"attribution_sum_max_error_ns":bins.values.flatMap { b in b.attribution.map { rows in abs(Double(rows.values.reduce(UInt64(0)) { $0+$1.ns })-b.traceDuration*1e9) } }.max() ?? 0,"processes":snapshot.processes.prefix(10).map { ["name":$0.name,"pid":$0.pid,"core_equivalents":$0.cores] as [String:Any] },"timestamp":Date().timeIntervalSince1970]
        if let data = try? JSONSerialization.data(withJSONObject:object,options:[.prettyPrinted,.sortedKeys]) { try? data.write(to:diagnosticURL,options:.atomic) }
    }
}

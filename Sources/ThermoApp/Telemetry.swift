import Foundation
import Darwin
import AppKit
import os.log
import CThermo
import ThermoCore

struct Snapshot {
    var gpuConsumers:[GPUConsumer]=[]
    var gpuAttributedPercent:Double?
    var gpuWindowSeconds=10
    var gpuWindows:[GPUWindowReading]=[]
    var gpuSampleMS=0.0
    var memoryBreakdown:MemoryBreakdown?
    var trends:[TrendPoint]=[]
    var disks:[DiskSpace]=[]
    var topProcesses30:ProcessWindow?
    var power:PowerSnapshot?
    var hostName=""
    /// Collector rate of the shown host (4, 2 or 1 Hz).
    var sampleHz=SampleRate.defaultHz
    /// The selected process seen through the CPU/GPU/Memory/Cores cards (nil = whole Mac).
    var focus:ProcessFocus?
    var remoteAge:Double?
    var sourceStatus=""
    var traceAge:Double?
    var time: UInt64 = 0
    var sequence = 0
    var cores: [Double] = [] // -1 means no counter progress
    var hardware:thermo_hardware = {
        var h=thermo_hardware();h.cpu_temp = .nan;h.gpu_temp = .nan;h.gpu_percent = .nan
        h.memory_temp = .nan;h.ssd_temp = .nan;h.fan0 = .nan;h.fan1 = .nan;return h
    }()
    var selectedProcess:OwnerKey?
    var selectedCore:Int?
    var rolling = RollingSnapshot()
    var gpuRolling = Double.nan
    var topology = HardwareTopology(groups:[],gpuCores:nil,verified:false)
    var hardwareAge = Double.infinity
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
    let queue = DispatchQueue(label: "cz.thermo.collector", qos: .userInitiated, autoreleaseFrequency: .workItem)
    var onSnapshot: ((Snapshot) -> Void)?
    var onShared:((SharedSnapshot)->Void)?
    var onWidgetSnapshot:((SharedSnapshot)->Void)?
    private let powerSampler=PowerSampler()
    private var powerAccumulator=PowerAccumulator()
    private var top30:ProcessWindow?
    private var top30EndContinuous=0.0
    private var lastTop30=0.0
    private var counterWindow=CounterWindow()
    private var temperatureWindow=ScalarRolling()
    private var host=HostInfo()
    private var session=UUID().uuidString
    private lazy var historyEngine=HistoryEngine(queue:queue)
    private var shareSelections:[OwnerIdentity]=[]
    private var shareEnabled=false
    private var shareFast=false
    private var lastSharedContinuous=0.0
    private var sharedErrors=0
    private var continuousPrevious=0.0
    private var timer: DispatchSourceTimer?
    private var sensors: OpaquePointer?
    private let hardwareQueue = DispatchQueue(label:"cz.thermo.hardware",qos:.userInitiated,autoreleaseFrequency:.workItem)
    private var sensorReady = false
    private var sensorPending = false
    private var hardwareMissed = 0
    private let rolling = RollingStore()
    private var gpuWindow = ScalarRolling()
    private var gpuProcessWindow=GPUProcessWindow()
    private var lastGPURequest:UInt64=0
    private var lastGPUObservation:UInt64=0
    private var gpuSourceAvailable=false
    private var gpuSampleCPUms=0.0
    private var windowSeconds = 10
    private var sampleHz = SampleRate.defaultHz
    private var lastSampleTick: UInt64 = 0
    private var lastProcessScan: UInt64 = 0
    private var focusTrend = ProcessFocusTrend()
    private let chartStore = ChartStore()
    /// Saved trend of a process that is not selected now (from before a restart, or deselected); restored
    /// if the same process is selected again within ten minutes.
    private var parkedFocus: SavedFocus?
    private var hardwareGeneration=0,sensorFullSweep=false
    private var previousInterval=SampleRate.intervalNS(SampleRate.defaultHz)
    private var lastPressureRelief: UInt64 = 0
    private var selectedProcess: OwnerKey?
    private var focusName=FocusName()
    private let deliveryLock = NSLock()
    private var latestDelivery: Snapshot?
    private var deliveryScheduled = false
    private var previous = [thermo_cpu_ticks](repeating: thermo_cpu_ticks(), count: Int(THERMO_MAX_CORES))
    private var count: UInt32 = 0
    private var previousTime: UInt64 = 0
    private var previousProcesses: [Int32: thermo_process] = [:]
    // Fallback process scan buffer, allocated only while the breakdown is unavailable (1.7 MB).
    private var processes:[thermo_process] = []
    private var snapshot = Snapshot()
    private var bins: [UInt64: HistoryBin] = [:]
    private var historySummaries:[UInt64:HistoryBin]=[:]
    private var dirtyHistory=Set<UInt64>()
    private var historySelection:Int?
    private var lastPrunedHistory:UInt64?
    private var cadence = CadenceStats()
    private var socketTrace:FileHandle?
    private var socketHello=Data()
    private var socketReady=false
    private var socketRetryPending=false
    private var trace: Process?
    private var traceInput: Pipe?
    private var traceOutput: Pipe?
    private var traceError: Pipe?
    private var traceBuffer = Data()
    private var errorBuffer = Data()
    private var lastTrace: UInt64 = 0
    private var stopping = false
    /// Effective switch: the user's on/off (`traceEnabled`) and something showing the breakdown (`demand`).
    private var wantsTrace = false
    private var traceEnabled = true
    private var demand = TraceDemand()
    private var started = false
    private var traceIdleStops:UInt64 = 0
    // Counter-based 30 s window for the widget while the trace is not running.
    private var processCounters = ProcessCounterWindow()
    private var sustained = SustainedProcessWindow()
    private var snapshotSubscriber = false
    private var keepScanningUntil = 0.0
    private var lastCounterTop:UInt64 = 0
    static let idleStatus = "Rozpad se spustí po otevření okna", offStatus = "Rozpad je vypnutý"
    private var sleeping = false
    private var lastTraceEnd: UInt64 = 0
    private var requestedStop = false
    private var acceptingTrace = false
    private let devTrace=ProcessInfo.processInfo.environment["THERMO_DEV_SUDO_TRACE"] == "1"
    private var traceConnectionStarted:UInt64=0
    private var lastTraceFailure:[String:Any]=[:]
    private var traceTiming:[String:Any]=[:],traceTimingWorst:[String:Any]=[:]
    private var tracePublicationMax=0.0,traceReceiveMax=0.0,traceQueueMax=0.0,traceResolveMax=0.0
    private var traceCacheResets:UInt64=0
    private var traceSourceEnds:UInt64=0
    private var traceOverflowFrames:UInt64=0
    private var traceFailureCounts:[String:Int]=[:]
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
    private var uiState:[String:Any]=[:]
    private var nextDiagnostics: UInt64 = 0
    private let diagnosticURL: URL
    init(diagnosticsDirectory:URL?=nil) {
        let root = diagnosticsDirectory ?? FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("Thermo/Diagnostics", isDirectory: true)
        try? FileManager.default.createDirectory(at: root, withIntermediateDirectories: true,attributes:[.posixPermissions:0o700])
        try? FileManager.default.setAttributes([.posixPermissions:0o700],ofItemAtPath:root.path)
        diagnosticURL = root.appendingPathComponent("state.json")
    }
    func start() {
        powerSampler.onReading={ [weak self] reading,end in self?.queue.async{[weak self] in self?.powerAccumulator.ingest(reading,end:end)}}
        powerSampler.start()
        queue.async { [self] in
            hardwareQueue.async { [weak self] in
                guard let self else{return};self.sensors = thermo_sensors_create()
                self.queue.async { [weak self] in self?.sensorReady = true }
            }
            _ = thermo_read_cpus(&previous, previous.count, &count)
            previousTime = thermo_now_ns()
            snapshot.topology = HardwareTopology.detect(count:Int(count))
            configureHost();continuousPrevious=ContinuousTime.now
            restoreCharts()
            started=true;snapshot.traceStatus=Self.idleStatus;applyTraceDemand()
            let source = DispatchSource.makeTimerSource(queue: queue)
            let clock = DispatchTime.now().uptimeNanoseconds
            source.schedule(deadline:DispatchTime(uptimeNanoseconds:(clock/250_000_000+1)*250_000_000),repeating:.milliseconds(250),leeway:.milliseconds(3))
            source.setEventHandler { [weak self] in self?.tick() }
            timer = source; source.resume()
        }
    }
    /// 4, 2 or 1 samples per second (since 0.9). The trace breakdown keeps its 250 ms frames.
    func setRate(hz:Int){queue.async{[self] in let hz=SampleRate.valid(hz);guard hz != sampleHz else{return};sampleHz=hz;lastSampleTick=0;sensorFullSweep=true;cadence.resetBaseline()}}
    func setShareDemand(_ fast:Bool,snapshots:Bool,enabled:Bool){
        queue.async { [self] in
            // A polling client can reconnect between snapshots. Keep the window warm briefly.
            if !enabled { sustained=SustainedProcessWindow();keepScanningUntil=0 }
            else if snapshotSubscriber && !snapshots { keepScanningUntil=ContinuousTime.now+45 }
            snapshotSubscriber=snapshots
            shareFast=fast;lastSharedContinuous=0;demand.remote=fast;applyTraceDemand()
        }
    }
    func setSharing(_ enabled:Bool){queue.async{[self] in shareEnabled=enabled}}
    func setShareSelections(_ selection:ShareSelection){queue.async{[self] in shareSelections=selection.owners}}
    // Pull API: 1 s readings since a cursor, minute rows from disk, disk space.
    func readings(after:ReadingCursor?,limit:Int,completion:@escaping(SamplesReply)->Void){queue.async{[self] in completion(historyEngine.samples(after:after,session:session,limit:limit))}}
    func minuteRows(after:Double?,limit:Int,completion:@escaping(MinutesReply)->Void){queue.async{[self] in historyEngine.store.rows(after:after,limit:limit){rows,more in completion(MinutesReply(observedAt:Date().timeIntervalSince1970,rows:rows,more:more))}}}
    func disks(completion:@escaping(DisksReply)->Void){queue.async{[self] in completion(historyEngine.diskReply())}}
    func coreHistory(_ core:Int,completion:@escaping(CoreHistory)->Void){queue.async{[self] in
        guard (0..<Int(count)).contains(core) else{completion(CoreHistory(core:core,bins:[]));return}
        let values=bins.values.sorted{$0.id<$1.id}.suffix(30).map{b -> CoreHistoryBin in
            let rows=b.attribution.indices.contains(core) ? Array(b.attribution[core].values):[]
            return CoreHistoryBin(id:b.id,load:b.load(core),coveredNS:UInt64(max(0,min(10,b.traceCovered))*1e9),owners:rows.map{OwnerInfo(identity:$0.id.identity,name:$0.name)},shares:rows.enumerated().map{OwnerSlice(owner:$0.offset,ns:$0.element.ns)})
        };completion(CoreHistory(core:core,bins:values))
    }}
    func flushDiagnostics() { queue.async { [self] in writeDiagnostics() } }
    func setWindow(seconds:Int) { queue.async { [self] in
        guard [1,5,10,30].contains(seconds) else{return};windowSeconds = seconds;rolling.setWindow(seconds)
    } }
    func setProcess(_ key:OwnerKey?,name:String?=nil) { queue.async { [self] in selectedProcess = key;focusName.set(key?.identity,name:name) } }
    func setUIState(_ value:[String:Any]) {queue.async{ [self] in uiState=value }}
    func setDrawCPU(_ ms: Double) { queue.async { [self] in drawCPUms = ms } }
    func setSelection(core: Int?) { queue.async { [self] in selectedCore = core } }
    func setVisible(_ visible: Bool) { queue.async { [self] in dashboardVisible = visible; if !visible { previousProcesses.removeAll(); snapshot.processes = [] }; demand.visible = visible; applyTraceDemand() } }
    func toggleTrace() { queue.async { [self] in traceEnabled.toggle(); applyTraceDemand() } }
    func setTrace(enabled: Bool) { queue.async { [self] in traceEnabled = enabled; applyTraceDemand() } }
    /// true = the trace runs all the time, as before 0.13 (per-core history without gaps, more CPU).
    func setTraceAlways(_ always: Bool) { queue.async { [self] in demand.always = always; applyTraceDemand() } }
    /// Starts or stops the trace when the answer of `TraceDemand` changes. Called on every change of a
    /// consumer and on every sample, which is what ends the linger after the last consumer left.
    private func applyTraceDemand() {
        guard started, !stopping else { return }
        let want = traceEnabled && demand.wanted(now:ContinuousTime.now)
        let idle = traceEnabled ? Self.idleStatus : Self.offStatus
        guard want != wantsTrace else {
            if !want, [Self.idleStatus,Self.offStatus].contains(snapshot.traceStatus) { snapshot.traceStatus = idle }
            return
        }
        wantsTrace = want; previousProcesses.removeAll(); snapshot.processes = []
        if want { restartPolicy.resetDelay(); startTrace() }
        else { if traceEnabled { traceIdleStops += 1 }; stopTrace(); snapshot.traceStatus = idle }
    }
    func sleep() { queue.async { [self] in sleeping = true;hardwareGeneration+=1;stopTrace() } }
    func wake() { queue.async { [self] in
        sustained=SustainedProcessWindow()
        hardwareGeneration+=1;sensorFullSweep=true;sensorMidpoint=0;snapshot.hardware=Snapshot().hardware;memoryCache=[:];lastSampleTick=0;lastProcessScan=0
        sleeping = false; previousTime = thermo_now_ns();gpuProcessWindow=GPUProcessWindow();lastGPURequest=0;lastGPUObservation=0;gpuSourceAvailable=false;historyEngine.resetTrends()
        _ = thermo_read_cpus(&previous, previous.count, &count)
        previousProcesses.removeAll(); cadence.resetBaseline(); bins.removeAll();top30=nil;lastTop30=0;processCounters.reset();lastCounterTop=0;powerAccumulator=PowerAccumulator();historySummaries.removeAll();dirtyHistory.removeAll();lastPrunedHistory=nil; rolling.reset(); counterWindow=CounterWindow();temperatureWindow=ScalarRolling();continuousPrevious=ContinuousTime.now;session=UUID().uuidString;gpuWindow = ScalarRolling(); snapshot.history = []; lastTraceEnd = 0; previousSensorTime = 0; previousHot = nil; previousGPU = nil; startTrace()
    } }
    func stop() {
        powerSampler.stop()
        queue.sync { stopping = true; timer?.cancel(); timer = nil; if !sleeping{saveCharts(wait:true)}; stopTrace() }
        hardwareQueue.sync { thermo_sensors_destroy(sensors);sensors = nil }
    }
    private func stopTrace() {
        requestedStop = true; acceptingTrace = false
        if let socketTrace{generation+=1;socketTrace.readabilityHandler=nil;_ = Darwin.shutdown(socketTrace.fileDescriptor,SHUT_RDWR);self.socketTrace=nil}
        // Closing our control pipe asks the root child to finish and release ktrace.
        try? traceInput?.fileHandleForWriting.close()
        traceInput = nil
        snapshot.traceAvailable = false; lastTrace = 0;previousProcesses.removeAll();snapshot.processes=[]
    }
    private func startTrace() {
        guard trace == nil, socketTrace == nil, !stopping, !sleeping, wantsTrace else { return }
        if !devTrace {startSocketTrace();return}
        let executable = URL(fileURLWithPath:"/Library/PrivilegedHelperTools/cz.sgdovin.Thermo/thermo-trace")
        guard Self.trustedHelper(executable.path) else {snapshot.traceStatus="Rozpad: nainstalujte důvěryhodný sběrač";return}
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
                self.wantsTrace = false; self.traceEnabled = false
                self.snapshot.traceStatus = detail.contains("password") ? "Rozpad potřebuje oprávnění správce; základní měření běží" : "Rozpad není na této verzi macOS podporován"
            } else if !self.stopping && self.wantsTrace && !self.sleeping {
                self.snapshot.traceStatus = "Obnovování rozpadu…"
                let failed = self.stoppedOnError || (!self.requestedStop && process.terminationStatus != 0)
                let delay = self.restartPolicy.afterExit(failed:failed)
                self.queue.asyncAfter(deadline:.now()+delay) { [weak self] in self?.startTrace() }
            } else { self.snapshot.traceStatus = self.traceEnabled ? Self.idleStatus : Self.offStatus }

        } }
        do {
            try p.run(); traceConnectionStarted=thermo_now_ns(); acceptingTrace = true; trace = p; traceInput = input; traceOutput = output; traceError = errors
            snapshot.traceStatus = "Připojování k plánovači…"
        } catch {
            output.fileHandleForReading.readabilityHandler = nil; errors.fileHandleForReading.readabilityHandler = nil
            snapshot.traceStatus = "Sběrač nelze spustit: \(error.localizedDescription)"
        }
    }
    private func scheduleSocketRetry(minimum:Double=0){
        guard !socketRetryPending,!stopping,!sleeping,wantsTrace else{return};socketRetryPending=true
        let delay=max(minimum,restartPolicy.afterExit(failed:true))
        queue.asyncAfter(deadline:.now()+delay){[weak self] in guard let self else{return};socketRetryPending=false;startTrace()}
    }
    private func startSocketTrace(){
        let path="/Library/PrivilegedHelperTools/cz.sgdovin.Thermo/run/\(getuid()).sock"
        let fd=socket(AF_UNIX,SOCK_STREAM,0);guard fd>=0 else{scheduleSocketRetry();return}
        var address=sockaddr_un();address.sun_family=sa_family_t(AF_UNIX);address.sun_len=UInt8(MemoryLayout<sockaddr_un>.size)
        withUnsafeMutablePointer(to:&address.sun_path){$0.withMemoryRebound(to:CChar.self,capacity:104){_ = strlcpy($0,path,104)}}
        let result=withUnsafePointer(to:&address){$0.withMemoryRebound(to:sockaddr.self,capacity:1){Darwin.connect(fd,$0,socklen_t(MemoryLayout<sockaddr_un>.size))}}
        var uid:uid_t=999,gid:gid_t=999
        guard result==0,getpeereid(fd,&uid,&gid)==0,uid==0 else{close(fd);snapshot.traceStatus="Systémový sběrač není dostupný; čítače CPU běží";scheduleSocketRetry();return}
        generation+=1;let token=generation;restartPolicy.beginSession();requestedStop=false;stoppedOnError=false;acceptingTrace=true;socketReady=false;socketHello=Data();traceBuffer.removeAll(keepingCapacity:true);lastTraceEnd=0
        traceConnectionStarted=thermo_now_ns()
        let handle=FileHandle(fileDescriptor:fd,closeOnDealloc:true);socketTrace=handle;snapshot.traceStatus="Připojování k systémovému sběrači…"
        handle.readabilityHandler={ [weak self] file in let data=file.availableData;let received=thermo_now_ns();if data.isEmpty{file.readabilityHandler=nil};self?.queue.async{[weak self] in guard let self,generation==token else{return};if data.isEmpty{socketEnded(token);return};if !socketReady{socketHello.append(data);guard socketHello.count>=8 else{return};let hello=String(data:socketHello.prefix(8),encoding:.utf8) ?? "";let remainder=Data(socketHello.dropFirst(8));socketHello.removeAll();switch hello{case "THRMT001":socketReady=true
          case "THRMBUSY":snapshot.traceStatus="Sběrač používá jiný uživatel nebo nástroj";stopTrace();scheduleSocketRetry();return
          case "THRMVERS":snapshot.traceStatus="Rozpad není ověřen na této verzi macOS";stopTrace();scheduleSocketRetry(minimum:60);return
          default:snapshot.traceStatus="Systémový sběrač je potřeba znovu nainstalovat";stopTrace();scheduleSocketRetry(minimum:60);return};if !remainder.isEmpty{readTrace(remainder,token:token,received:received)}}else{readTrace(data,token:token,received:received)}}}
    }
    private func socketEnded(_ token:Int){
        guard generation==token else{return};if socketReady && !stopping && !sleeping && wantsTrace{traceSourceEnds+=1;lastTraceFailure=["reason":"Systémový zdroj ukončil spojení","timestamp":Date().timeIntervalSince1970,"sequence":snapshot.sequence]};socketTrace?.readabilityHandler=nil;socketTrace=nil;acceptingTrace=false;snapshot.traceAvailable=false;lastTrace=0
        if !stopping,!sleeping,wantsTrace{snapshot.traceStatus="Obnovování systémového sběrače…";scheduleSocketRetry()}
    }
    private func failTrace(_ reason:String,frame:TraceFrame?=nil,received:UInt64?=nil){
        stoppedOnError=true;snapshot.traceErrors+=1;traceFailureCounts[reason,default:0]+=1
        lastTraceFailure=["reason":reason,"timestamp":Date().timeIntervalSince1970,"sequence":snapshot.sequence]
        if let frame,let received{lastTraceFailure["frame_age_ms"]=(Double(received)-Double(frame.end_ns))/1e6;lastTraceFailure["gap_ns"]=Double(frame.start_ns)-Double(lastTraceEnd)}
        if !traceTiming.isEmpty{lastTraceFailure["timing"]=traceTiming}
        stopTrace();snapshot.traceStatus=reason
        // Error paths close our FileHandle and disable its EOF callback. Unlike
        // normal EOF they must schedule the socket retry explicitly.
        if !devTrace{scheduleSocketRetry()}
    }
    private func readTrace(_ data: Data, token: Int, received: UInt64) {
        guard acceptingTrace, generation == token, wantsTrace, !sleeping, !stopping, !data.isEmpty else { return }
        let cpuStart = thermo_thread_cpu_ns();defer { decodeCPU += thermo_thread_cpu_ns()-cpuStart }
        traceBytes += UInt64(data.count)
        traceBuffer.append(data)
        guard traceBuffer.count < 4_000_000 else { failTrace("Rozpad přerušen: překročen limit dat");traceBuffer.removeAll();return }
        var consumed=0
        defer {if consumed>0{traceBuffer.removeFirst(consumed)}}
        while consumed<traceBuffer.count {
            let frame: TraceFrame
            do {
                let remaining=traceBuffer.dropFirst(consumed)
                guard let size = try Wire.frameSize(remaining), remaining.count>=size else { return }
                frame = try Wire.decode(remaining.prefix(size),cores:Int(count))
                consumed+=size
            } catch {
                let header=Data(traceBuffer.dropFirst(consumed).prefix(48))
                var fields:[String:UInt64]=[:]
                if header.count==48 {header.withUnsafeBytes{b in
                    fields=["version":UInt64(b.loadUnaligned(fromByteOffset:4,as:UInt16.self)),"flags":UInt64(b.loadUnaligned(fromByteOffset:6,as:UInt16.self)),"bytes":UInt64(b.loadUnaligned(fromByteOffset:8,as:UInt32.self)),"tasks":UInt64(b.loadUnaligned(fromByteOffset:40,as:UInt32.self)),"shares":UInt64(b.loadUnaligned(fromByteOffset:44,as:UInt32.self))]
                }}
                failTrace("Rozpad přerušen: neplatná data");lastTraceFailure["wire_header"]=fields;traceBuffer.removeAll();consumed=0;return
            }
            if let m=frame.sourceMetrics{
                let publication=(Double(m.publishedNS)-Double(frame.end_ns))/1e6,receive=(Double(received)-Double(m.publishedNS))/1e6,queued=(Double(thermo_now_ns())-Double(received))/1e6
                traceTiming=["publication_age_ms":publication,"receive_age_ms":receive,"queue_age_ms":queued,"resolve_ms":Double(m.resolveNS)/1e6,"max_resolve_ms":Double(m.maxResolveNS)/1e6,"cache_misses":m.cacheMisses,"cache_resets":m.cacheResets,"cache_used":m.cacheUsed,"processing_qos":m.processingQOS,"collection_qos":m.collectionQOS,"collection_interval":m.collectionInterval as Any? ?? NSNull(),"coprocessor_enabled":m.coprocessorEnabled as Any? ?? NSNull(),"events":m.events,"previous_write_ms":Double(m.previousWriteNS)/1e6]
                if publication>tracePublicationMax{tracePublicationMax=publication;traceTimingWorst=traceTiming}
                traceReceiveMax=max(traceReceiveMax,receive);traceQueueMax=max(traceQueueMax,queued);traceResolveMax=max(traceResolveMax,Double(m.resolveNS)/1e6);traceCacheResets+=m.cacheResets
            }
            guard frame.type == "attribution", frame.end_ns > frame.start_ns,
                  frame.end_ns - frame.start_ns == 250_000_000,
                  frame.dropped_notifications == 0, frame.discontinuities == 0,
                  frame.cores.count == Int(count),
                  frame.cores.enumerated().allSatisfy({ index, core in core.core_id == index && core.shares.reduce(UInt64(0)) { $0 + $1.time_ns } == 250_000_000 }) else {
                failTrace("Rozpad přerušen: neúplná časová osa",frame:frame,received:received);return
            }
            guard (lastTraceEnd == 0 || frame.start_ns == lastTraceEnd), frame.end_ns <= received+250_000_000,
                  received <= frame.end_ns+1_000_000_000 else {
                failTrace("Rozpad zastaven: stará nebo nesouvislá data",frame:frame,received:received);return
            }
            restartPolicy.acceptedFrame()
            lastTraceEnd = frame.end_ns
            // A full table (256 owners on one core) is where the source starts booking "Unattributed overflow".
            if frame.tableOverflow==true,frame.cores.contains(where:{$0.shares.count>=256}){traceOverflowFrames+=1}
            if !snapshot.traceAvailable {previousProcesses.removeAll();snapshot.processes=[]}
            lastTrace = received; snapshot.traceFrames += 1; snapshot.traceAvailable = true
            snapshot.traceStatus = "Rozpad: události plánovače · experimentální"
            addTrace(frame)
            guard acceptingTrace else { return }
            if let key=selectedProcess,key.kind=="application"{
                let unixEnd=Date().timeIntervalSince1970+(Double(frame.end_ns)-Double(thermo_now_ns()))/1e9
                focusTrend.addCPU(frame,selected:key,unixEnd:unixEnd)
            }
        }
    }
    private func bin(_ id: UInt64) -> HistoryBin {
        dirtyHistory.insert(id)
        return bins.removeValue(forKey:id) ?? HistoryBin(id: id, cpu: Array(repeating: 0, count: Int(count)), cpuWeight: Array(repeating: 0, count: Int(count)), attribution: Array(repeating: [:], count: Int(count)))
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
            failTrace("Rozpad přerušen: nesouhlasí hranice intervalu");return
        }
        guard rolling.ingest(frame) else { failTrace("Rozpad přerušen: nesouhlasí účetnictví");return }
        if frame.end_ns%10_000_000_000==0 {
            let closed=rolling.closedHistory(id:id);var b=bin(id)
            b.attribution=closed.rows;b.traceDuration=10;b.traceCovered=closed.covered;b.compacted=true;b.restored=false;bins[id]=b
        }
    }
    private func tick() {
        guard !sleeping else{return}
        let now=thermo_now_ns()
        guard SampleRate.takes(tickAt:Date().timeIntervalSince1970,hz:sampleHz,sinceLast:lastSampleTick>0 && now>lastSampleTick ? now-lastSampleTick:nil) else{return}
        lastSampleTick=now;sample()
    }
    private func sample() {
        guard !sleeping else { return }
        let sampleCPUstart = thermo_thread_cpu_ns();defer { sampleCPUms = Double(thermo_thread_cpu_ns()-sampleCPUstart)/1e6 }
        applyTraceDemand()
        let now = thermo_now_ns(); let dt = now - previousTime
        var current = previous; var n: UInt32 = 0
        let readOK = thermo_read_cpus(&current, current.count, &n) == 0
        if readOK && n != count { bins.removeAll();historySummaries.removeAll();dirtyHistory.removeAll();lastPrunedHistory=nil; rolling.reset();snapshot.topology = HardwareTopology.detect(count:Int(n));snapshot.history = []; previousProcesses.removeAll() }
        let interval=SampleRate.intervalNS(sampleHz),expectedInterval=max(interval,previousInterval)
        let valid = readOK && n == count && dt > 0 && dt < max(1_000_000_000,expectedInterval*2+250_000_000)
        previousInterval=interval
        snapshot.cores = valid ? (0..<Int(n)).map { thermo_cpu_fraction(previous[$0],current[$0])*100 } : Array(repeating: -1,count:Int(n))
        if n > 0 { count = n }; previous = current
        requestHardware()
        snapshot.hardwareAge = sensorMidpoint>0 ? Double(now-sensorMidpoint)/1e9 : .infinity
        snapshot.traceDesired = wantsTrace
        snapshot.time = now; snapshot.sequence += 1; snapshot.thermal = ProcessInfo.processInfo.thermalState.rawValue
        cadence.record(dt,interval:expectedInterval);snapshot.missed = cadence.missed;snapshot.sampleHz = sampleHz
        if valid {
            pieces(start: previousTime,end: now) { id,ns in
                var b = bin(id); let weight = Double(ns)/1e9; b.duration += weight
                for i in snapshot.cores.indices where snapshot.cores[i] >= 0 { b.cpu[i] += snapshot.cores[i]*weight; b.cpuWeight[i] += weight }
                bins[id] = b
            }
        }
        let continuousNow=ContinuousTime.now
        if valid{counterWindow.add(start:UInt64(continuousPrevious*1e9),end:UInt64(continuousNow*1e9),loads:snapshot.cores.map{SharedSnapshot.finite($0)})}
        continuousPrevious=continuousNow
        previousTime = now
        if acceptingTrace,traceConnectionStarted>0,((lastTrace>0 && now-lastTrace>2_000_000_000) || (lastTrace==0 && now-traceConnectionStarted>5_000_000_000)){failTrace("Rozpad přerušen: zdroj se odmlčel")}
        if lastTrace > 0 && now-lastTrace > 1_000_000_000 { if snapshot.traceAvailable{previousProcesses.removeAll();snapshot.processes=[]};snapshot.traceAvailable = false; snapshot.traceStatus = "Čekání na aktuální rozpad…" }
        // Finalize a stopped or interrupted partial interval once its wall
        // boundary has passed. Active streams get time for their last frame.
        for id in Array(bins.keys) where (id+1)*10_000_000_000<=now {
            guard bins[id]?.compacted==false,(!acceptingTrace || now>=(id+1)*10_000_000_000+1_250_000_000) else{continue}
            let closed=rolling.closedHistory(id:id);var b=bin(id)
            b.attribution=closed.rows;b.traceDuration=10;b.traceCovered=closed.covered;b.compacted=true;b.restored=false;bins[id]=b
        }
        let currentID=now/10_000_000_000
        if lastPrunedHistory != currentID {
            let oldest=currentID>30 ? currentID-30:0
            for id in Array(bins.keys) where id<oldest {bins.removeValue(forKey:id);historySummaries.removeValue(forKey:id);dirtyHistory.remove(id)}
            lastPrunedHistory=currentID
            saveCharts()
        }
        if historySelection != selectedCore {historySummaries.removeAll();historySelection=selectedCore}
        snapshot.history=bins.keys.sorted().suffix(30).compactMap {id in
            guard let value=bins[id] else{return nil}
            if dirtyHistory.contains(id) || historySummaries[id]==nil {
                var summary=value
                summary.attribution=value.attribution.enumerated().map{index,rows in index==selectedCore ? rows:[:]}
                historySummaries[id]=summary
            }
            return historySummaries[id]
        }
        dirtyHistory.removeAll(keepingCapacity:true)
        if snapshot.traceAvailable && !snapshotSubscriber && keepScanningUntil==0 && !processes.isEmpty && now-lastProcessScan>60_000_000_000 {processes=[]}
        // Without the trace: once a second while a process list is shown or selected, otherwise every 5 s
        // for the widget's 30 s window (one read per own process, about 3 ms for 850 processes).
        let listed=dashboardVisible || selectedProcess != nil || !shareSelections.isEmpty
        let track = snapshotSubscriber || continuousNow < keepScanningUntil
        if !track && keepScanningUntil>0 { sustained=SustainedProcessWindow();keepScanningUntil=0 }
        let scanUsage = track && sustained.due(at:now)
        // When idle, one scan feeds both windows even if a subscriber joined between scans.
        let fallback = !snapshot.traceAvailable && ((!listed && scanUsage) ||
            now-lastProcessScan>=(listed ? 900_000_000:4_900_000_000))
        if fallback || scanUsage {
            // Fallback is process-only; never infer a process-to-core mapping.
            if fallback { lastProcessScan=now }
            if processes.isEmpty {processes=[thermo_process](repeating:thermo_process(),count:16384)}
            let n = thermo_read_processes(&processes,processes.count)
            if scanUsage {
                if n>0 { sampleSustained(at:now,processCount:Int(n)) }
                else { sustained=SustainedProcessWindow() }
            }
            if fallback && n > 0 {
                var next: [Int32:thermo_process] = [:]; var rows: [ProcessRow] = []
                let wanted=Set(shareSelections.map(OwnerKey.init))
                let keep=processCounters.due(at:now);var entries:[ProcessCounterWindow.Entry]=[]
                if keep{entries.reserveCapacity(Int(n))}
                for i in 0..<Int(n) {
                    var p = processes[i];if next[p.pid] != nil{continue};next[p.pid] = p
                    if keep{entries.append(ProcessCounterWindow.Entry(pid:p.pid,birth:p.start_sec*1_000_000+p.start_usec,cpuNS:p.cpu_ns,name:withUnsafePointer(to:&p.name) { $0.withMemoryRebound(to:CChar.self,capacity:64) { String(cString:$0) } }))}
                    if let old = previousProcesses[p.pid], old.start_sec == p.start_sec, old.start_usec == p.start_usec, p.cpu_ns >= old.cpu_ns, p.observed_ns > old.observed_ns, p.observed_ns-old.observed_ns < 1_500_000_000 {
                        let load = Double(p.cpu_ns-old.cpu_ns)/Double(p.observed_ns-old.observed_ns)
                        let key=OwnerKey(pid:Int(p.pid),task:p.start_sec*1_000_000+p.start_usec,kind:"application")
                        if load > 0.001 || key==selectedProcess || wanted.contains(key) { let name = withUnsafePointer(to:&p.name) { $0.withMemoryRebound(to:CChar.self,capacity:64) { String(cString:$0) } }; rows.append(ProcessRow(id:key,pid:Int(p.pid),name:name,cores:load)) }
                    }
                }
                previousProcesses = next; snapshot.processes = rows.sorted { $0.cores > $1.cores }
                if keep{processCounters.add(at:now,entries:entries)}
            }
        }
        if snapshot.sequence % (2*sampleHz) == 0 { snapshot.cadenceP95 = cadence.p95 }
        snapshot.selectedProcess = selectedProcess;snapshot.selectedCore = selectedCore
        // Nothing on screen needs the per-core/process render while all panels are hidden and no process
        // is selected (the menu bar uses the counters; sharing and widgets use the ledger).
        if dashboardVisible || selectedProcess != nil || selectedCore != nil {
            snapshot.rolling = rolling.render(selectedProcess:selectedProcess,selectedCore:selectedCore,includeProcesses:dashboardVisible || selectedProcess != nil)
        } else if !snapshot.rolling.processes.isEmpty || !snapshot.rolling.cores.isEmpty {snapshot.rolling = RollingSnapshot()}
        let willPublish=shareFast || snapshot.sequence % sampleHz == 0
        snapshot.gpuRolling = gpuWindow.average(end:sensorMidpoint,seconds:windowSeconds) ?? .nan
        let gpuFresh=gpuSourceAvailable && lastGPUObservation>0 && now>=lastGPUObservation && now-lastGPUObservation<=2_500_000_000
        let gpuRows=gpuFresh ? gpuProcessWindow.query(at:Double(now)/1e9,seconds:windowSeconds):[]
        snapshot.gpuConsumers=gpuRows.prefix(256).map(GPUConsumer.init)
        snapshot.gpuAttributedPercent=gpuFresh ? gpuRows.reduce(0){$0+$1.percent}:nil
        snapshot.gpuWindowSeconds=windowSeconds
        // Per-window consumer lists are only read by the dashboard and the shared snapshot.
        snapshot.gpuWindows=gpuFresh && (dashboardVisible || willPublish || selectedProcess != nil) ? [1,5,10,30].map{seconds in
            let rows=seconds==windowSeconds ? gpuRows:gpuProcessWindow.query(at:Double(now)/1e9,seconds:seconds)
            return GPUWindowReading(seconds:seconds,consumers:Array(rows.prefix(256)),attributedPercent:rows.reduce(0){$0+$1.percent})
        }:[]
        let gpuByOwner=Dictionary(uniqueKeysWithValues:gpuRows.map{(OwnerKey($0.owner),$0.percent)})
        for i in snapshot.rolling.processes.indices{snapshot.rolling.processes[i].gpuPercent=gpuByOwner[snapshot.rolling.processes[i].key]}
        for i in snapshot.processes.indices{snapshot.processes[i].gpuPercent=gpuByOwner[snapshot.processes[i].id]}
        // Memory column: one proc_pid_rusage per listed process, at most once a second (cached).
        if dashboardVisible{
            for i in snapshot.rolling.processes.indices where snapshot.rolling.processes[i].key.kind=="application"{snapshot.rolling.processes[i].memoryBytes=processMemory(snapshot.rolling.processes[i].key).bytes}
            for i in snapshot.processes.indices where snapshot.processes[i].id.kind=="application"{snapshot.processes[i].memoryBytes=processMemory(snapshot.processes[i].id).bytes}
        }
        snapshot.memoryBreakdown=snapshot.hardwareAge<=2 ? MemoryBreakdown.capture(snapshot.hardware):nil
        if now >= nextDiagnostics { nextDiagnostics = now+30_000_000_000; writeDiagnostics() }
        snapshot.power=powerAccumulator.snapshot(now:ContinuousTime.now)
        do {
            let h=snapshot.hardware,fresh=snapshot.hardwareAge<=2,cpu=snapshot.cpu
            let memory=fresh && h.memory_total>0 && h.memory_used<=h.memory_total
            let power=snapshot.power.flatMap{p in (p.ageSeconds ?? .infinity)<=3 ? p.values?.total:nil}
            historyEngine.ingest(Sample(unix:Date().timeIntervalSince1970,weight:valid ? Double(dt)/1e9:Double(interval)/1e9,cpu:valid && cpu>=0 ? SharedSnapshot.finite(cpu):nil,gpu:fresh ? SharedSnapshot.finite(h.gpu_percent):nil,
                cpuTemp:fresh && h.cpu_temp>0 ? SharedSnapshot.finite(h.cpu_temp,min:-30,max:150):nil,gpuTemp:fresh && h.gpu_temp>0 ? SharedSnapshot.finite(h.gpu_temp,min:-30,max:150):nil,
                memUsed:memory ? h.memory_used:nil,memTotal:memory ? h.memory_total:nil,power:power,
                gpuMem:fresh && h.gpu_memory_used_valid != 0 && (h.memory_total==0 || h.gpu_memory_used<=h.memory_total) ? h.gpu_memory_used:nil,
                memPressure:fresh ? MemoryPressure.level(kernel:h.memory_pressure):nil,swapUsed:fresh && h.swap_valid != 0 ? h.swap_used:nil,
                gpuMemAlloc:fresh && h.gpu_memory_alloc_valid != 0 && (h.memory_total==0 || h.gpu_memory_alloc<=h.memory_total) ? h.gpu_memory_alloc:nil))
        }
        snapshot.trends=historyEngine.trends;snapshot.disks=historyEngine.diskReply().disks
        updateTop30()
        updateFocus(weight:valid ? Double(dt)/1e9:Double(interval)/1e9)
        if willPublish {publishShared()}
        if now-lastPressureRelief>=30_000_000_000 {
            // Give freed malloc pages back to the system; the collector churns short-lived buffers.
            lastPressureRelief=now;malloc_zone_pressure_relief(nil,0)
        }
        deliver(snapshot)
    }
    private func requestHardware() {
        guard sensorReady else{return}
        guard !sensorPending else{hardwareMissed += 1;return};sensorPending = true
        let request=thermo_now_ns(),readGPU=lastGPURequest==0 || request-lastGPURequest>=900_000_000
        if readGPU{lastGPURequest=request}
        // Every SMC key is refreshed within 2 s whatever the rate (see thermo_sensors_read_sweep).
        let sweep=Int32(sensorFullSweep ? 1:2*sampleHz),token=hardwareGeneration;sensorFullSweep=false
        hardwareQueue.async { [weak self] in
            guard let self else{return}
            let begin=thermo_now_ns();var h=thermo_hardware();thermo_sensors_read_sweep(self.sensors,&h,sweep);let end=thermo_now_ns()
            let gpu=readGPU ? GPUProcessSampler.read():nil,gpuTime=thermo_now_ns()
            self.queue.async { [weak self] in
                guard let self else{return};self.sensorPending=false;guard !self.sleeping,self.hardwareGeneration==token else{return};self.acceptHardware(h,begin:begin,end:end)
                if readGPU {
                    self.gpuSourceAvailable=gpu != nil;self.lastGPUObservation=gpuTime
                    self.gpuProcessWindow.add(gpu?.counters ?? [],at:Double(gpuTime)/1e9)
                    self.snapshot.gpuSampleMS=gpu?.wallMS ?? 0;self.gpuSampleCPUms=gpu?.cpuMS ?? 0
                }
            }
        }
    }
    private func acceptHardware(_ hardware:thermo_hardware,begin:UInt64,end:UInt64) {
        sensorPending = false;guard !stopping else{return}
        snapshot.hardware = hardware;sensorMidpoint = begin+(end-begin)/2;snapshot.sensorMS = Double(end-begin)/1e6
        // Temperature/GPU are sample-and-hold between actual sensor midpoints.
        // Maxima belong to the bin containing the observation, never an earlier bin.
        if previousSensorTime>0 && sensorMidpoint>previousSensorTime && sensorMidpoint-previousSensorTime<2_500_000_000 {
            if let hot=previousHot {temperatureWindow.add(start:previousSensorTime,end:sensorMidpoint,value:hot)}
            if let gpu=previousGPU {gpuWindow.add(start:previousSensorTime,end:sensorMidpoint,value:gpu)}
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

    }
    private func deliver(_ value:Snapshot) {
        deliveryLock.lock();latestDelivery = value
        if deliveryScheduled {deliveryLock.unlock();return}
        deliveryScheduled = true;deliveryLock.unlock()
        DispatchQueue.main.async { [weak self] in
            guard let self else{return}
            self.deliveryLock.lock();let value=self.latestDelivery;self.latestDelivery=nil;self.deliveryScheduled=false;self.deliveryLock.unlock()
            if let value {self.onSnapshot?(value)}
        }
    }
    private func writeDiagnostics() {
        let processDiagnostics:[[String:Any]]
        if snapshot.traceAvailable {processDiagnostics=snapshot.rolling.processes.sorted{$0.rollingCores>$1.rollingCores}.prefix(10).map{["name":$0.name,"pid":$0.key.pid,"core_equivalents":$0.rollingCores]}}
        else {processDiagnostics=snapshot.processes.prefix(10).map{["name":$0.name,"pid":$0.pid,"core_equivalents":$0.cores]}}
        let object: [String: Any] = ["trace_wanted":wantsTrace,"trace_enabled":traceEnabled,"trace_always":demand.always,"trace_demand_visible":demand.visible,"trace_demand_remote":demand.remote,"trace_idle_stops":traceIdleStops,"top30_source":snapshot.topProcesses30.map{$0.source ?? "trace"} ?? "none","trace_source_ends":traceSourceEnds,"trace_overflow_frames":traceOverflowFrames,"trace_failure_counts":traceFailureCounts,"trace_timing":traceTiming,"trace_timing_worst":traceTimingWorst,"trace_publication_max_ms":tracePublicationMax,"trace_receive_max_ms":traceReceiveMax,"trace_queue_max_ms":traceQueueMax,"trace_resolve_max_ms":traceResolveMax,"trace_cache_resets":traceCacheResets,"last_trace_failure":lastTraceFailure,"power":powerSampler.diagnostics(),"shared_validation_errors":sharedErrors,"pid": ProcessInfo.processInfo.processIdentifier, "sequence":snapshot.sequence,"cores":snapshot.cores.count,"cpu_percent":snapshot.cpu,"hottest_core_percent":snapshot.cores.max() ?? -1,"cpu_temp": snapshot.hardware.cpu_temp.isFinite ? snapshot.hardware.cpu_temp : NSNull(),"gpu_temp":snapshot.hardware.gpu_temp.isFinite ? snapshot.hardware.gpu_temp : NSNull(),"gpu_percent":snapshot.hardware.gpu_percent.isFinite ? snapshot.hardware.gpu_percent : NSNull(),"sensor_ms":snapshot.sensorMS,"hardware_missed":hardwareMissed,"hardware_age_seconds":snapshot.hardwareAge.isFinite ? snapshot.hardwareAge : NSNull(),"rolling_seconds":windowSeconds,"sample_hz":sampleHz,"rolling_coverage":snapshot.rolling.coverage,"rolling_retained_frames":rolling.retainedFrames,"rolling_retained_owners":rolling.retainedOwners,"topology":snapshot.topology.groups.map { ["name":$0.name,"ids":$0.cores.map(\.id)] as [String:Any] },"sensor_midpoint_ns":sensorMidpoint,"trace_generation":generation,"session_frames":restartPolicy.sessionFrames,"restart_delay_seconds":restartPolicy.delay,"smc_thread_cpu_ms":snapshot.hardware.smc_cpu_ms,"gpu_process_cpu_ms":gpuSampleCPUms,"gpu_process_wall_ms":snapshot.gpuSampleMS,"gpu_attributed_percent":snapshot.gpuAttributedPercent as Any? ?? NSNull(),"gpu_thread_cpu_ms":snapshot.hardware.gpu_cpu_ms,"system_thread_cpu_ms":snapshot.hardware.system_cpu_ms,"sample_thread_cpu_ms":sampleCPUms,"decode_cpu_ms_total":Double(decodeCPU)/1e6,"ingest_cpu_ms_total":Double(ingestCPU)/1e6,"trace_bytes_total":traceBytes,"draw_cpu_ms":drawCPUms,"cadence_p95_ms":snapshot.cadenceP95,"cadence_max_ms":cadence.maximumMS,"missed":snapshot.missed,"trace_frames":snapshot.traceFrames,"trace_errors":snapshot.traceErrors,"trace_available":snapshot.traceAvailable,"trace_status":snapshot.traceStatus,"history_bins":snapshot.history.count,"attribution_sum_max_error_ns":rolling.accountingErrorNS,"rolling_attribution_coverage":snapshot.rolling.attributionCoverage,"processes":processDiagnostics,"timestamp":Date().timeIntervalSince1970,"ui":uiState]
        if let data = try? JSONSerialization.data(withJSONObject:object,options:[.prettyPrinted,.sortedKeys]) { try? data.write(to:diagnosticURL,options:.atomic);try? FileManager.default.setAttributes([.posixPermissions:0o600],ofItemAtPath:diagnosticURL.path) }
    }
    /// Footprint of one process, cached for 1 s per process. nil = gone or not readable (another user).
    private var memoryCache:[OwnerKey:(at:UInt64,bytes:UInt64?,status:Int32)]=[:],memoryPruned:UInt64=0
    private func processMemory(_ key:OwnerKey)->(bytes:UInt64?,status:Int32){
        let now=thermo_now_ns()
        if let cached=memoryCache[key],now-cached.at<1_000_000_000{return (cached.bytes,cached.status)}
        var bytes:UInt64=0
        let status:Int32=key.task==0 || key.task>>63 != 0 ? -3:key.pid>0 ? thermo_process_memory(Int32(truncatingIfNeeded:key.pid),key.task,&bytes):-2
        let value:UInt64?=status==0 ? bytes:nil
        // Every listed process is read (since 0.10), so prune by age once a second instead of by count.
        if now-memoryPruned>=1_000_000_000{memoryPruned=now;memoryCache=memoryCache.filter{now-$0.value.at<5_000_000_000}}
        memoryCache[key]=(now,value,status);return (value,status)
    }
    /// Selected process: values for the focus cards and a 10-minute trend (10 s points).
    private func updateFocus(weight:Double){
        guard let key=selectedProcess,key.kind=="application" else{
            if let saved=focusTrend.saved{parkedFocus=saved};focusTrend.reset(nil);snapshot.focus=nil;return
        }
        let row=snapshot.traceAvailable ? snapshot.rolling.processes.first{$0.key==key}:nil
        let fallback=row==nil ? snapshot.processes.first{$0.id==key}:nil
        let (memory,status)=processMemory(key)
        let zero=snapshot.traceAvailable && status != -2 ? 0.0:nil
        let live=row.map{$0.liveCores} ?? fallback?.cores ?? zero
        let rollingCores=snapshot.traceAvailable ? row.flatMap{$0.hasRolling ? $0.rollingCores:nil} ?? zero:nil
        let gpu=snapshot.gpuAttributedPercent != nil ? (snapshot.gpuConsumers.first{$0.key==key}?.percent ?? 0):nil
        let gpuNow=snapshot.gpuWindows.first{$0.seconds==1}.map{w in w.consumers.first{OwnerKey($0.owner)==key}?.percent ?? 0}
        let owner=key.identity
        if focusTrend.owner != owner{
            let now=Date().timeIntervalSince1970,previous=focusTrend.saved
            if let parked=parkedFocus,parked.owner==owner,focusTrend.restore(parked,now:now){
                // Saved bins first, then the seconds of the 60 s sparkline that came after them.
                if let row,let newest=parked.newest{
                    let after=Double(newest+1)*10
                    for (i,v) in row.spark.enumerated(){let t=now-Double(row.spark.count-1-i);if let v,t>=after{focusTrend.add(owner:owner,unix:t,cores:v,gpu:nil,memory:nil)}}
                }
            }else{focusTrend.reset(owner);if let row{focusTrend.seed(owner:owner,end:now,perSecond:row.spark)}}
            if let previous{parkedFocus=previous}else if parkedFocus?.owner==owner{parkedFocus=nil}
        }
        focusTrend.add(owner:owner,unix:Date().timeIntervalSince1970,cores:snapshot.traceAvailable ? nil:live,gpu:gpuNow,memory:memory,weight:weight)
        let name=focusName.resolve(owner,seen:row?.name ?? fallback?.name ?? snapshot.gpuConsumers.first{$0.key==key}?.name)
        snapshot.focus=ProcessFocus(key:key,name:name,color:row?.color ?? processColor(key,name:name),liveCores:live,rollingCores:rollingCores,gpuPercent:gpu,gpuNow:gpuNow,memory:memory,memoryState:memory != nil ? .ok : status == -1 ? .denied : status == -3 ? .unverified : .gone,trend:focusTrend.points)
    }
    /// Chart state for the next start: whole-Mac trend, the selected (or parked) process, per-core bins.
    private func saveCharts(wait:Bool=false){
        let cores=Int(count);guard cores>0 else{return}
        let closed=bins.values.sorted{$0.id<$1.id}.suffix(30).filter{$0.cpu.count==cores}.map(SavedHistoryBin.init)
        chartStore.save(ChartState(savedAt:Date().timeIntervalSince1970,boot:ChartState.bootSession,cores:cores,trend:historyEngine.savedTrend,focus:focusTrend.saved ?? parkedFocus,bins:closed),wait:wait)
    }
    /// Once at start. Anything stale, from another boot (per-core bins) or another core count is ignored.
    private func restoreCharts(){
        let now=Date().timeIntervalSince1970
        guard let state=chartStore.load(),state.fresh(now:now) else{return}
        historyEngine.restoreTrends(state.trend,now:now)
        if let focus=state.focus,(try? focus.validate()) != nil{parkedFocus=focus}
        let cores=Int(count)
        guard cores>0,state.cores==cores,let boot=state.boot,boot==ChartState.bootSession else{return}
        let currentID=thermo_now_ns()/10_000_000_000,oldest=currentID>30 ? currentID-30:0
        for saved in state.bins where saved.id>=oldest && saved.id<=currentID && saved.valid(cores:cores){
            bins[saved.id]=saved.bin(cores:cores,closed:saved.id<currentID);dirtyHistory.insert(saved.id)
        }
    }
    private func configureHost(){
        let c=PrivateFiles.load();host.id=c.hostID;host.name=PrivateFiles.computerName;host.os=ProcessInfo.processInfo.operatingSystemVersionString
        var size=0;sysctlbyname("hw.model",nil,&size,nil,0);if size>0 && size<256{var bytes=[CChar](repeating:0,count:size);if sysctlbyname("hw.model",&bytes,&size,nil,0)==0{host.model=String(cString:bytes)}}
        host.cores=Int(count);host.gpuCores=snapshot.topology.gpuCores;host.groups=snapshot.topology.groups.map{CoreGroupInfo(name:$0.name,ids:$0.cores.map(\.id))};snapshot.hostName=host.name
    }
    /// Read all accessible processes, even idle ones absent from the CPU ledger.
    /// The slow subscription never needs to start the scheduler trace.
    private func sampleSustained(at now:UInt64,processCount:Int) {
        var entries:[SustainedProcessWindow.Entry]=[]
        entries.reserveCapacity(processCount)
        for i in 0..<processCount {
            var p=processes[i]
            let birth=p.start_sec*1_000_000+p.start_usec
            let key=OwnerKey(pid:Int(p.pid),task:birth,kind:"application")
            let name=withUnsafePointer(to:&p.name) { $0.withMemoryRebound(to:CChar.self,capacity:64) { String(cString:$0) } }
            let counter=ProcessCounterWindow.Entry(pid:p.pid,birth:birth,cpuNS:p.cpu_ns,name:name)
            entries.append(.init(counter:counter,memoryBytes:processMemory(key).bytes))
        }
        sustained.add(at:now,entries:entries,cores:Int(count))
    }
    private func updateTop30(){
        let now=continuousPrevious
        if snapshot.traceAvailable,now-lastTop30>=1 {
            let window=rolling.ledger(seconds:30)
            var totals:[OwnerKey:(String,UInt64)]=[:],unknown:UInt64=0
            for core in window.rows {
                for row in core {
                    if row.kind=="unattributed" || (row.kind=="application" && row.id.task==0){unknown+=row.ns}
                    if row.kind=="application" && row.pid>0 && row.id.task>0{let old=totals[row.id]?.1 ?? 0;totals[row.id]=(row.name,old+row.ns)}
                }
            }
            var value=ProcessWindow();value.spanNS=window.span;value.coveredNS=window.covered;value.unattributedNS=unknown
            value.rows=totals.sorted{$0.value.1==$1.value.1 ? $0.key.pid<$1.key.pid:$0.value.1>$1.value.1}.prefix(5).map{WidgetProcess(owner:OwnerInfo(identity:$0.key.identity,name:$0.value.0),cpuNS:$0.value.1,color:processColor($0.key,name:$0.value.0))}
            lastTop30=now
            // Right after a start on demand the ledger covers a few seconds only: keep the counter window
            // (under 30 s old) until the trace has a full one.
            let keepCounters=value.coveredNS<30_000_000_000 && top30?.fromCounters==true && now-top30EndContinuous<30
            if !keepCounters{top30=value;top30EndContinuous=now-Double(snapshot.time>=rolling.latestEnd ? snapshot.time-rolling.latestEnd:0)/1e9}
        }
        if !snapshot.traceAvailable,let latest=processCounters.latestNS,latest != lastCounterTop,let window=processCounters.top(limit:5,cores:Int(count)) {
            lastCounterTop=latest
            // The other way round: a trace window under 30 s old beats a counter window that is still filling.
            let keepTrace=window.spanNS<ProcessCounterWindow.windowNS && top30 != nil && top30?.fromCounters != true && now-top30EndContinuous<30
            if !keepTrace {
                var value=ProcessWindow();value.spanNS=window.spanNS;value.coveredNS=window.spanNS;value.source="counters"
                value.rows=window.rows.map{row in
                    let key=OwnerKey(pid:Int(row.pid),task:row.birth,kind:"application")
                    let name=String(String.UnicodeScalarView(row.name.unicodeScalars.filter{!CharacterSet.controlCharacters.contains($0)}))
                    return WidgetProcess(owner:OwnerInfo(identity:key.identity,name:name),cpuNS:row.cpuNS,color:processColor(key,name:name))
                }
                top30=value;top30EndContinuous=now-Double(snapshot.time>=latest ? snapshot.time-latest:0)/1e9
            }
        }
        if !snapshot.traceAvailable && now-top30EndContinuous>60{top30=nil;snapshot.topProcesses30=nil}
        if var value=top30{value.ageSeconds=min(86400,max(0,now-top30EndContinuous));snapshot.topProcesses30=value}
    }
    private func publishShared(){
        let now=continuousPrevious,counters=counterWindow.query(end:UInt64(now*1e9),seconds:5),ledger=rolling.ledger(seconds:5)
        var result=SharedSnapshot();result.host=host;result.host.traceCapability=snapshot.traceAvailable ? "schedulerEvents":"noSource";result.session=session;result.sequence=UInt64(snapshot.sequence);result.sampleContinuous=now;result.sampleUnix=Date().timeIntervalSince1970;result.spanNS=snapshot.traceAvailable ? ledger.span:counters.spanNS;result.traceCoveredNS=snapshot.traceAvailable ? ledger.covered:0;result.traceAvailable=snapshot.traceAvailable;result.attributionIncluded=snapshot.traceAvailable;result.traceEndContinuous=rolling.latestEnd>0 ? now-Double(snapshot.time>=rolling.latestEnd ? snapshot.time-rolling.latestEnd:0)/1e9:nil;result.selections=shareSelections
        result.power=snapshot.power;result.sampleHz=sampleHz
        let hardware=snapshot.hardware
        let sensorFresh=snapshot.hardwareAge<=max(1,1.5/Double(sampleHz))
        if sensorFresh,hardware.memory_used>0,hardware.memory_total>0,hardware.memory_used<=hardware.memory_total {
            result.memory=MemoryReading(usedBytes:hardware.memory_used,totalBytes:hardware.memory_total)
        }
        result.memoryBreakdown=snapshot.memoryBreakdown
        result.trends=snapshot.trends;result.disks=snapshot.disks
        let gpuFresh=snapshot.gpuAttributedPercent != nil
        let gpuRows=gpuFresh ? gpuProcessWindow.query(at:Double(snapshot.time)/1e9,seconds:windowSeconds):[]
        result.gpuConsumers=gpuFresh ? Array(gpuRows.prefix(256)):nil
        result.gpuAttributedPercent=snapshot.gpuAttributedPercent;result.gpuWindowSeconds=windowSeconds;result.gpuWindows=gpuFresh ? snapshot.gpuWindows:nil
        let gpuByOwner=Dictionary(uniqueKeysWithValues:gpuRows.map{(OwnerKey($0.owner),$0.percent)})
        result.topProcesses30=snapshot.topProcesses30
        if snapshotSubscriber { result.sustainedProcesses=sustained.summary }
        var index:[OwnerKey:Int]=[:]
        func owner(_ key:OwnerKey,_ name:String)->Int{if let i=index[key]{return i};let i=result.owners.count;index[key]=i;result.owners.append(OwnerInfo(identity:key.identity,name:name));return i}
        var totals:[OwnerKey:(String,UInt64)]=[:]
        if snapshot.traceAvailable{
            for rows in ledger.rows{for r in rows where r.kind=="application"{let old=totals[r.id]?.1 ?? 0;totals[r.id]=(r.name,old+r.ns)}}
        }
        let top=totals.sorted{$0.value.1>$1.value.1}.prefix(64)
        let live=rolling.liveTotals()
        for (key,info) in top{result.processes.append(ProcessReading(owner:owner(key,info.0),live:min(Double(count),max(0,live[key] ?? 0)),rolling:result.spanNS>0 ? min(Double(count),Double(info.1)/Double(result.spanNS)):0))}
        for key in shareSelections.map(OwnerKey.init) where !top.contains(where:{$0.key==key}){
            let info=totals[key],memory=processMemory(key)
            guard info != nil || (key.task>0 && key.task>>63==0 && memory.status != -2) else{continue}
            let fallback=snapshot.traceAvailable ? nil:snapshot.processes.first{$0.id==key}
            let name=info?.0 ?? fallback?.name ?? gpuRows.first{OwnerKey($0.owner)==key}?.name ?? "PID \(key.pid)"
            result.processes.append(ProcessReading(owner:owner(key,name),live:min(Double(count),max(0,snapshot.traceAvailable ? live[key] ?? 0:fallback?.cores ?? 0)),rolling:result.spanNS>0 ? min(Double(count),Double(info?.1 ?? 0)/Double(result.spanNS)):0))
        }
        for i in result.processes.indices{result.processes[i].gpuPercent=gpuByOwner[OwnerKey(result.owners[result.processes[i].owner].identity)]}
        // Memory for every shared row (since 0.10; the process table has a memory column), one
        // proc_pid_rusage each at most once a second. nil = not readable (another user's process).
        for i in result.processes.indices{result.processes[i].memoryBytes=processMemory(OwnerKey(result.owners[result.processes[i].owner].identity)).bytes}
        if !shareSelections.isEmpty{
            let selected=Set(shareSelections.map(OwnerKey.init))
            // An exited identity may still have CPU time in the rolling ledger. Its missing row tells
            // the focus UI it is gone; core attribution retains that historical time independently.
            result.processes.removeAll{selected.contains(OwnerKey(result.owners[$0.owner].identity)) && processMemory(OwnerKey(result.owners[$0.owner].identity)).status == -2}
        }
        let wanted=Set(shareSelections.map(OwnerKey.init))
        for i in 0..<Int(count){
            var shares:[OwnerSlice]=[]
            if snapshot.traceAvailable,ledger.rows.indices.contains(i){
                let rows=ledger.rows[i].sorted{$0.ns>$1.ns};var apps=0,other:UInt64=0
                for row in rows{if row.kind != "application" || apps<8 || wanted.contains(row.id){shares.append(OwnerSlice(owner:owner(row.id,row.name),ns:row.ns));if row.kind=="application"{apps+=1}}else{other+=row.ns}}
                if other>0{shares.append(OwnerSlice(owner:owner(OwnerKey(pid:-2,task:0,kind:"other"),"Ostatní aplikace"),ns:other))}
            }
            let coverage=counters.coverage.indices.contains(i) ? counters.coverage[i]:0
            result.cores.append(CoreReading(id:i,live:snapshot.cores.indices.contains(i) ? SharedSnapshot.finite(snapshot.cores[i]):nil,rolling:counters.loads.indices.contains(i) ? counters.loads[i]:nil,sampleCoverage:coverage,shares:shares))
        }
        result.gpu=SharedSnapshot.finite(snapshot.hardware.gpu_percent);result.gpuRolling=gpuWindow.average(end:sensorMidpoint,seconds:5)
        result.cpuTemperature=snapshot.hardware.cpu_temp>0 ? SharedSnapshot.finite(snapshot.hardware.cpu_temp,min:-30,max:150):nil;result.gpuTemperature=snapshot.hardware.gpu_temp>0 ? SharedSnapshot.finite(snapshot.hardware.gpu_temp,min:-30,max:150):nil;result.temperatureRolling=temperatureWindow.average(end:sensorMidpoint,seconds:5);result.sensorAge=snapshot.hardwareAge.isFinite ? min(86400,snapshot.hardwareAge):nil;result.sensorCoverage=sensorFresh ? 1:0;result.thermal=snapshot.thermal
        result.history=snapshot.history.map{HistoryReading(id:$0.id,cpu:$0.load(nil),gpu:$0.gpuAverage,temperature:$0.temp)}
        if (try? result.validate(expectedHost:host.id)) != nil{onWidgetSnapshot?(result);if shareEnabled && (shareFast || snapshot.sequence<=24 || now-lastSharedContinuous>=30){lastSharedContinuous=now;onShared?(result)}}else{sharedErrors+=1;if sharedErrors==1 || sharedErrors%240==0{if let data=try? JSONEncoder().encode(result),data.count<=65536{let file=diagnosticURL.deletingLastPathComponent().appendingPathComponent("last-invalid-shared.json");try? data.write(to:file,options:.atomic);try? FileManager.default.setAttributes([.posixPermissions:0o600],ofItemAtPath:file.path)};os_log("Thermo: source snapshot validation failed; see shared_validation_errors in diagnostics",type:.error)}}
    }

}

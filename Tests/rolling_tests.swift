import Foundation
@main struct RollingTests {
 static func frame(_ index:Int,start:UInt64?=nil,pid:Int=10,name:String="thermo-trace")->TraceFrame {
  let t=start ?? (1_000_000_000+UInt64(index)*250_000_000)
  return TraceFrame(type:"attribution",sequence:UInt64(index),start_ns:t,end_ns:t+250_000_000,cores:[
   CoreShares(core_id:0,shares:[Share(kind:"application",pid:pid,task_id:100,name:name,time_ns:200_000_000),Share(kind:"application",pid:20,task_id:200,name:"B",time_ns:50_000_000)]),
   CoreShares(core_id:1,shares:[Share(kind:"idle",pid:0,task_id:0,name:"Idle",time_ns:250_000_000)])],dropped_notifications:0,discontinuities:0)
 }
 static func main() {
  let store=RollingStore(),a=OwnerKey(pid:10,task:100,kind:"application")
  for i in 0..<40 {precondition(store.ingest(frame(i)))}
  var r=store.render(selectedProcess:a,selectedCore:0)
  precondition(r.spanSeconds==10 && r.coverage==1 && r.cores[0].selectedPercent==80 && r.cores[0].busy==100 && r.cores[1].busy==0)
  precondition(r.processes.first{$0.key==a}!.rollingCores==0.8 && r.processes.first{$0.key==a}!.color==0)
  precondition(r.selectedRows.reduce(UInt64(0)){$0+$1.ns}==10_000_000_000)
  let closed=store.closedHistory(id:0)
  precondition(closed.covered==9 && closed.rows.allSatisfy{$0.values.reduce(UInt64(0)){$0+$1.ns}==10_000_000_000})
  precondition(closed.rows[0][a]?.ns==7_200_000_000 && store.accountingErrorNS==0)
  store.setWindow(1);precondition(store.render(selectedProcess:a,selectedCore:0).spanSeconds==1)
  store.setWindow(10)
  precondition(store.ingest(frame(40,start:12_000_000_000)))
  r=store.render(selectedProcess:a,selectedCore:0)
  precondition(abs(r.coverage-0.9)<1e-10 && r.cores[0].unknown==10 && abs(r.cores[0].selectedPercent-72)<1e-8)
  precondition(r.selectedRows.reduce(UInt64(0)){$0+$1.ns}==10_000_000_000)
  let five=store.ledger(seconds:5)
  precondition(five.span==5_000_000_000 && five.rows.allSatisfy{$0.reduce(UInt64(0)){$0+$1.ns}==5_000_000_000})
  store.setWindow(1);let independent=store.ledger(seconds:5);precondition(independent.covered==five.covered && independent.span==five.span);store.setWindow(10)
  let hidden=store.render(selectedProcess:a,selectedCore:0,includeProcesses:false);precondition(hidden.processes.isEmpty && hidden.selectedColor==r.selectedColor && hidden.selectedColor != nil && hidden.cores.map(\.busy)==r.cores.map(\.busy));precondition(!store.render(selectedProcess:a,selectedCore:0).processes.isEmpty)
  precondition(abs((store.liveTotals()[a] ?? 0)-0.8)<1e-10)
  let count=store.acceptedFrames
  precondition(!store.ingest(frame(0)) && store.acceptedFrames==count)
  let bounded=RollingStore()
  for i in 0..<240 {precondition(bounded.ingest(frame(i,pid:100+i)))}
  bounded.setWindow(5);let thirty=bounded.ledger(seconds:30);precondition(thirty.span==30_000_000_000 && thirty.covered==30_000_000_000 && thirty.rows.allSatisfy{$0.reduce(UInt64(0)){$0+$1.ns}==30_000_000_000})
  precondition(bounded.retainedFrames==120 && bounded.retainedOwners<=122)
  let renamed=RollingStore()
  precondition(renamed.ingest(frame(0,name:"Parent")) && renamed.ingest(frame(1,name:"thermo-load")))
  let named=renamed.render(selectedProcess:a,selectedCore:0)
  precondition(named.processes.first{$0.key==a}?.name=="thermo-load")
  precondition(named.selectedRows.first{$0.id==a}?.name=="thermo-load")
  precondition(abs((named.processes.first{$0.key==a}?.rollingCores ?? 0)-0.8)<1e-10 && renamed.accountingErrorNS==0)
  let rows=r.processes
  var order=ProcessOrder();let first=order.rows(rows,sort:.rolling,ascending:false,now:10_000_000_000,frozen:false)
  let reversed=rows.map {ProcessMetric(key:$0.key,name:$0.name,color:$0.color,liveCores:$0.liveCores,rollingCores:2-$0.rollingCores,spark:$0.spark)}
  let held=order.rows(reversed,sort:.rolling,ascending:false,now:11_000_000_000,frozen:true)
  precondition(first.map(\.key)==held.map(\.key))
  // Two prior rows and a new birth in one quantized bucket must remain a
  // strict total order, including PID reuse and ascending/descending modes.
  let newKey=OwnerKey(pid:10,task:50,kind:"application")
  let tied=first.map{ProcessMetric(key:$0.key,name:"same",color:0,liveCores:0.1,rollingCores:0.1,spark:[])}+[ProcessMetric(key:newKey,name:"same",color:0,liveCores:0.1,rollingCores:0.1,spark:[])]
  var ties=ProcessOrder();_=ties.rows(Array(tied.prefix(2)),sort:.rolling,ascending:false,now:1,frozen:false)
  let ordered=ties.rows(tied,sort:.rolling,ascending:false,now:6_000_000_001,frozen:false)
  precondition(Set(ordered.map(\.key)).count==3)
  _=ties.rows(tied,sort:.pid,ascending:false,now:7_000_000_000,frozen:false)
  precondition(ties.rows(tied+[tied[0]],sort:.rolling,ascending:false,now:8_000_000_000,frozen:false).count==3)
  let reranked=order.rows(reversed,sort:.rolling,ascending:false,now:16_000_000_000,frozen:false)
  precondition(reranked.first?.key != first.first?.key)
  // GPU and memory sorts: bucketed values, rows without a value (GPU unused, memory unreadable) last
  // in both directions, and sub-bucket noise (< 1 MiB) does not reorder.
  func m(_ pid:Int,gpu:Double?,mem:UInt64?)->ProcessMetric{var x=ProcessMetric(key:OwnerKey(pid:pid,task:UInt64(pid),kind:"application"),name:"p\(pid)",color:0,liveCores:0,rollingCores:0,spark:[]);x.gpuPercent=gpu;x.memoryBytes=mem;return x}
  let mixed=[m(1,gpu:nil,mem:nil),m(2,gpu:5,mem:3<<30),m(3,gpu:40,mem:200<<20),m(4,gpu:0.1,mem:1<<30)]
  var g=ProcessOrder()
  precondition(g.rows(mixed,sort:.gpu,ascending:false,now:1,frozen:false).map(\.key.pid)==[3,2,4,1])
  precondition(g.rows(mixed,sort:.gpu,ascending:true,now:2,frozen:false).map(\.key.pid)==[4,2,3,1])
  precondition(g.rows(mixed,sort:.memory,ascending:false,now:3,frozen:false).map(\.key.pid)==[2,4,3,1])
  precondition(g.rows(mixed,sort:.memory,ascending:true,now:4,frozen:false).map(\.key.pid)==[3,4,2,1])
  let close=[m(5,gpu:nil,mem:(100<<20)+1000),m(6,gpu:nil,mem:100<<20)]
  var c=ProcessOrder();let before=c.rows(close,sort:.memory,ascending:false,now:1,frozen:false).map(\.key)
  precondition(c.rows([m(5,gpu:nil,mem:100<<20),m(6,gpu:nil,mem:(100<<20)+1000)],sort:.memory,ascending:false,now:6_000_000_001,frozen:false).map(\.key)==before)
  var scalar=ScalarRolling();scalar.add(start:0,end:1_000_000_000,value:10);scalar.add(start:1_000_000_000,end:2_000_000_000,value:30)
  precondition(scalar.average(end:2_000_000_000,seconds:1)==30 && scalar.average(end:2_000_000_000,seconds:10)==20)
  print("PASS: rolling80/20, exact1/10s windows, missing coverage, no overlaps, bounded frame/owner eviction, stable keyed sorting (CPU, GPU, memory) and sensor weights")
 }
}

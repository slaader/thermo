import Foundation

public struct CounterWindowResult:Sendable {
 public var loads:[Double?]
 public var coverage:[Double]
 public var spanNS:UInt64
 public var mean:Double?{guard loads.contains(where:{$0 != nil}) else{return nil};return loads.indices.reduce(0.0){$0+(loads[$1] ?? 0)*coverage[$1]}/Double(loads.count)}
}
public struct CounterWindow:Sendable {
 private struct Slice:Sendable {let start:UInt64;let end:UInt64;let loads:[Double?]}
 private var slices:[Slice]=[]
 private var anchor:UInt64?
 private var count=0
 public init(){}
 public mutating func reset(){slices=[];anchor=nil;count=0}
 public mutating func add(start:UInt64,end:UInt64,loads:[Double?]){
  guard end>start,end-start<=1_000_000_000,!loads.isEmpty,loads.count<=64,slices.last.map({start >= $0.end}) ?? true else{return}
  if count != loads.count{reset();count=loads.count}
  if anchor==nil{anchor=start}
  slices.append(Slice(start:start,end:end,loads:loads.map{$0.flatMap{SharedSnapshot.finite($0)}}))
  let oldest=end>30_000_000_000 ? end-30_000_000_000:0
  slices.removeAll{$0.end<=oldest}
  if slices.count>256{slices.removeFirst(slices.count-256)}
 }
 public func query(end:UInt64,seconds:Int)->CounterWindowResult{
  let window=UInt64([1,5,10,30].contains(seconds) ? seconds:5)*1_000_000_000
  let start=max(anchor ?? end,end>window ? end-window:0),span=end>=start ? end-start:0
  var sums=Array(repeating:0.0,count:count),covered=Array(repeating:UInt64(0),count:count)
  for s in slices where s.end>start && s.start<end {
   let ns=min(end,s.end)-max(start,s.start)
   for core in 0..<count{if let load=s.loads[core]{sums[core] += load*Double(ns);covered[core] += ns}}
  }
  return CounterWindowResult(loads:sums.indices.map{covered[$0]>0 ? sums[$0]/Double(covered[$0]):nil},coverage:covered.map{span>0 ? Double($0)/Double(span):0},spanNS:span)
 }
}

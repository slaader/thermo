import Foundation

/// Collector sampling rate (since 0.9): 4, 2 or 1 samples per second. The timer keeps its 250 ms grid;
/// lower rates take every second or fourth tick. Ticks are picked away from whole Unix seconds so every
/// 1-second reading gets its sample(s) even with timer jitter. The scheduler-event breakdown (thermo-trace)
/// always stays on its own 250 ms frames.
public enum SampleRate {
 public static let allowed=[4,2,1]
 public static let defaultHz=4
 public static func valid(_ hz:Int)->Int{allowed.contains(hz) ? hz:defaultHz}
 public static func intervalNS(_ hz:Int)->UInt64{1_000_000_000/UInt64(valid(hz))}
 /// The first sample picks a tick away from whole Unix seconds. Later samples keep that phase by
 /// monotonic elapsed time, accepting the tick nearest the nominal interval (±125 ms). Re-applying
 /// a Unix phase window every time loses ticks when jitter straddles its edges.
 public static func takes(tickAt unix:Double,hz:Int,sinceLast:UInt64?)->Bool{
  let hz=valid(hz);guard hz<4 else{return true}
  guard let sinceLast else{return preferred(unix,hz:hz)}
  return sinceLast>=intervalNS(hz)-125_000_000
 }
 static func preferred(_ unix:Double,hz:Int)->Bool{
  guard unix.isFinite else{return true}
  let f=hz==1 ? unix-unix.rounded(.down):(unix*2)-(unix*2).rounded(.down)
  // Wider than one timer tick: even opposite jitter at both edges cannot miss every candidate.
  return hz==1 ? (f>=0.25 && f<0.75):(f>=0.125 && f<0.875)
 }
}

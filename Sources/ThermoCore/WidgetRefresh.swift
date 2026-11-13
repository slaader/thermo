import Foundation

/// Paces the app's requests to macOS to redraw the desktop widgets (since 0.15.3).
///
/// WidgetKit draws a widget from a timeline and asks for a new one only when the timeline says so
/// (every 30 minutes here) or when the app asks. The app writes a fresh snapshot about every 25 s, so
/// without asking, a widget showed a reading up to half an hour old. One request costs about 0.2 s of
/// CPU for three widgets (0.14 s in the widget extension, 0.05 s in `chronod`; macOS 27.2), hence the
/// pacing. A request goes out with a snapshot write, so `interval` is a minimum gap: the real pace is
/// the first write after it (60 gives about 75 s with one Mac).
public struct WidgetRefresh:Sendable,Equatable {
 /// Matches the snapshot cadence of `WidgetCache`: every new local snapshot reaches the widgets.
 public static let defaultSeconds=25.0
 public static let minimumSeconds=10.0,maximumSeconds=1800.0
 /// The snapshot that triggers a request arrives on a sample tick, so allow one tick of jitter.
 static let slackSeconds=1.0
 /// Seconds between requests; 0 leaves the widgets to the system's own 30 minute schedule.
 public var interval:Double
 public private(set) var pending=false
 public private(set) var last:Double?
 public init(interval:Double=WidgetRefresh.defaultSeconds){self.interval=interval}
 /// The `widgetRefreshSeconds` default: absent or not a number means the default, 0 or less means off.
 public static func interval(setting:Any?)->Double{
  guard let number=setting as? NSNumber else{return defaultSeconds}
  let value=number.doubleValue;guard value.isFinite else{return defaultSeconds}
  return value<=0 ? 0:min(maximumSeconds,max(minimumSeconds,value))
 }
 /// A snapshot file changed: the widgets no longer show what is on disk.
 public mutating func wrote(){pending=true}
 /// True when the widgets should be redrawn now. `now` is a monotonic clock in seconds. Nothing is asked
 /// while the display sleeps; the change stays pending and goes out with the first snapshot after it wakes.
 public mutating func due(now:Double,displayOn:Bool=true)->Bool{
  guard interval>0,pending,displayOn else{return false}
  if let last,now>=last,now-last<interval-Self.slackSeconds{return false}
  last=now;pending=false;return true
 }
}

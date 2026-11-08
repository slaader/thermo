import Foundation

public enum WidgetMetricID:String,CaseIterable,Sendable {
 case overview,cpu,gpu,temperature,memory,disks
 // Keep the old identifier decodable, but present it as CPU after upgrading.
 public var presentation:WidgetMetricID{self == .temperature ? .cpu:self}
 public static func resolve(choice:String?,legacy:String)->WidgetMetricID {
  switch choice {
  case "Přehled","Overview","overview":return .overview
  case "CPU jádra","CPU cores","CPU","cpu":return .cpu
  case "GPU","gpu":return .gpu
  case "Paměť","Memory","memory":return .memory
  case "Disky","Disks","disks":return .disks
  case "Teplota","Temperature","temperature":return .temperature
  default:return WidgetMetricID(rawValue:legacy) ?? .overview
  }
 }
}

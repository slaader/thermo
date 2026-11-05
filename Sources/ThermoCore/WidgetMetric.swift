import Foundation

public enum WidgetMetricID:String,CaseIterable,Sendable {
 case overview,cpu,gpu,temperature
 public static func resolve(choice:String?,legacy:String)->WidgetMetricID {
  switch choice {
  case "Přehled","Overview","overview":return .overview
  case "CPU jádra","CPU cores","CPU","cpu":return .cpu
  case "GPU","gpu":return .gpu
  case "Teplota","Temperature","temperature":return .temperature
  default:return WidgetMetricID(rawValue:legacy) ?? .overview
  }
 }
}

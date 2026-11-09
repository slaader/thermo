import Foundation

/// Disks card grid (since 0.9): one column while every disk fits a full row (since 0.10; before: 1–2
/// disks), otherwise two columns. Rows share the free
/// height down to a minimum (56 pt full rows, 37 pt compact rows); disks that do not fit are counted in `hidden`.
public struct DiskLayout:Equatable,Sendable {
 public let columns:Int,rows:Int,shown:Int,hidden:Int
 public let rowHeight:CGFloat
 public static let fullRow:CGFloat=56,compactRow:CGFloat=37
 public init(count:Int,height:CGFloat){
  let count=max(0,count)
  columns=count>=3 && CGFloat(count)*Self.fullRow>max(0,height) ? 2:1
  let minimum=columns==1 ? Self.fullRow:Self.compactRow
  let needed=max(1,(count+columns-1)/columns),fit=max(1,Int((max(0,height)/minimum).rounded(.down)))
  rows=min(needed,fit)
  rowHeight=columns==1 ? Self.fullRow:min(Self.fullRow,max(0,height)/CGFloat(rows))
  shown=min(count,rows*columns);hidden=count-shown
 }
 /// Compact rows below 44 pt use the tight cell (smaller name, closer bar).
 public var tight:Bool{columns>1 && rowHeight<44}
}

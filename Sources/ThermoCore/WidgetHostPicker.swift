import Foundation

public struct WidgetHostChoice:Codable,Sendable,Equatable {
 public var id:String
 public var label:String
 public init(id:String,label:String){self.id=id;self.label=label}
}
// WidgetKit displays String values literally in its editor. Keep friendly keys
// immutable and never reuse one for a different UUID, including removed Macs.
public enum WidgetHostPicker {
 public static func validate(_ choices:[WidgetHostChoice])throws {
  guard choices.count<=256,Set(choices.map(\.id)).count==choices.count,Set(choices.map{$0.label.lowercased()}).count==choices.count,
   choices.allSatisfy({UUID(uuidString:$0.id)?.uuidString==$0.id && !$0.label.isEmpty && $0.label.utf8.count<=80 && UUID(uuidString:$0.label)==nil && !$0.label.unicodeScalars.contains(where:CharacterSet.controlCharacters.contains)}) else{throw WireError.invalid}
 }
 public static func updated(_ previous:[WidgetHostChoice],hosts:[WidgetHost])throws->[WidgetHostChoice]{
  try validate(previous);var result=previous,used=Set(previous.map{$0.label.lowercased()})
  for host in hosts {
   guard let id=UUID(uuidString:host.id)?.uuidString else{continue}
   guard !result.contains(where:{$0.id==id}),result.count<256 else{continue}
   let cleaned=host.name.unicodeScalars.filter{!CharacterSet.controlCharacters.contains($0)}.map(String.init).joined().split(whereSeparator:{$0.isWhitespace}).joined(separator:" ")
   var base=""
   for c in cleaned{guard base.utf8.count+String(c).utf8.count<=48 else{break};base.append(c)}
   if base.isEmpty{base="Mac"};if UUID(uuidString:base) != nil{base="Mac "+base}
   var label=base,n=2
   while used.contains(label.lowercased()){label="\(base) (\(n))";n+=1}
   used.insert(label.lowercased());result.append(WidgetHostChoice(id:id,label:label))
  }
  try validate(result);return result
 }
 public static func resolve(_ selected:String?,local:String?,choices:[WidgetHostChoice])->String?{
  guard let selected else{return local.flatMap{UUID(uuidString:$0)?.uuidString}}
  if let id=UUID(uuidString:selected)?.uuidString{return id} // saved UUIDs remain compatible
  return choices.first{$0.label==selected}.flatMap{UUID(uuidString:$0.id)?.uuidString}
 }
}

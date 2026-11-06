import XCTest
@testable import ThermoCore
final class WidgetHostPickerTests:XCTestCase {
 func testStableFriendlyKeysAndUUIDMigration()throws{
  let studio=UUID().uuidString,mini=UUID().uuidString,newMini=UUID().uuidString
  var choices=try WidgetHostPicker.updated([],hosts:[WidgetHost(id:studio,name:"studio"),WidgetHost(id:mini,name:"mini")])
  XCTAssertEqual(choices.map(\.label),["studio","mini"])
  XCTAssertEqual(WidgetHostPicker.resolve("mini",local:studio,choices:choices),mini)
  XCTAssertEqual(WidgetHostPicker.resolve(mini,local:studio,choices:choices),mini)
  choices=try WidgetHostPicker.updated(choices,hosts:[WidgetHost(id:mini,name:"Renamed"),WidgetHost(id:newMini,name:"mini")])
  XCTAssertEqual(WidgetHostPicker.resolve("mini",local:studio,choices:choices),mini)
  XCTAssertEqual(choices.last?.label,"mini (2)")
  XCTAssertEqual(WidgetHostPicker.resolve("mini (2)",local:studio,choices:choices),newMini)
  XCTAssertNil(WidgetHostPicker.resolve("missing",local:studio,choices:choices))
 }
 func testRegistryCapDoesNotReassignRetiredNames()throws {
  let previous=(0..<256).map{WidgetHostChoice(id:UUID().uuidString,label:"Mac \($0)")}
  let updated=try WidgetHostPicker.updated(previous,hosts:[WidgetHost(id:UUID().uuidString,name:"Mac 0")])
  XCTAssertEqual(updated,previous)
 }
 func testUntrustedNamesAndRegistryBounds()throws{
  let id=UUID().uuidString;let choices=try WidgetHostPicker.updated([],hosts:[WidgetHost(id:id,name:"\n\t🖥️ Studio\u{0}"),WidgetHost(id:UUID().uuidString,name:id)])
  try WidgetHostPicker.validate(choices);XCTAssertFalse(choices[0].label.contains("\n"));XCTAssertNil(UUID(uuidString:choices[1].label))
  XCTAssertThrowsError(try WidgetHostPicker.validate([WidgetHostChoice(id:id,label:"mini"),WidgetHostChoice(id:UUID().uuidString,label:"MINI")]))
  XCTAssertThrowsError(try WidgetHostPicker.validate([WidgetHostChoice(id:"invalid",label:"mini")]))
 }
}

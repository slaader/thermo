import AppKit
import CoreServices
import Foundation

// Refresh only this installed app after an update. Keep registration and icon
// lookup off the measurement/UI queues; WidgetKit owns its gallery caches.
enum AppIconRegistration {
 static func refresh() {
  guard let build=Bundle.main.infoDictionary?["CFBundleVersion"] as? String,!build.isEmpty,
        UserDefaults.standard.string(forKey:"iconRegistrationBuild") != build else{return}
  let url=Bundle.main.bundleURL
  // Staged builds must not compete with the installed WidgetKit container.
  guard url.standardizedFileURL.path=="/Applications/Thermo.app" else{return}
  DispatchQueue.global(qos:.utility).async {
   let status=LSRegisterURL(url as CFURL,true)
   UserDefaults.standard.set(Int(status),forKey:"iconRegistrationStatus")
   guard status==noErr else{return}
   _ = NSWorkspace.shared.icon(forFile:url.path)
   UserDefaults.standard.set(build,forKey:"iconRegistrationBuild")
  }
 }
}

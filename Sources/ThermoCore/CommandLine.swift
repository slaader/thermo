import Foundation

// Subcommand argument parsing shared by the app CLI (ThermoApp/Commands.swift) and the unit tests.
// Docs/CLI.md documents the exit codes.

public enum ExitCode {
 public static let ok:Int32=0
 public static let failure:Int32=1          // runtime failure: I/O, network, launchd
 public static let usage:Int32=2            // invalid arguments or invalid data (legacy failures also use 2)
 public static let actionRequired:Int32=3   // the user must confirm or do something first (e.g. --yes, fingerprint)
 public static let checkFailed:Int32=4      // a test/diagnostic ran and reported a failed check
 public static let busy:Int32=5             // locked: the app (or another update) is running
 public static let updateAvailable:Int32=10 // `update check`: a newer build is available
 public static let rootStepRequired:Int32=11// update needs the privileged helper step; `sudo -n` was not possible
 public static let verificationFailed:Int32=12 // signature, hash, bundle or codesign verification failed
 public static let rolledBack:Int32=13      // install failed its health check and was rolled back
 public static let feedUnavailable:Int32=14 // the update feed could not be fetched
 public static let notConfigured:Int32=15   // no feed URL or no trusted key configured
 public static let degraded:Int32=17         // the root collectors are not running and could not be restarted
 public static let rollbackIncomplete:Int32=16 // a rollback/recovery ran but the app or the root helpers could not be verified
}

public struct CLIArgs {
 public static let valueOptions:Set<String>=["--feed","--prefix","--trust-key","--timeout","--to","--test-inject","--test-health-delay","--run-id","--mode","--expect-build","--expect-current","--keep-pid","--envelope","--keys","--archive","--test-root-crash","--app","--sudoers-user","--test-bootstrap-fail","--username","--label","--accept-pin","--seconds","--interval","--select-pid","--dump-last","--client-id","--hostname","--limit","--last","--host"]
 public var words:[String]=[]
 public var options:[String:String]=[:]
 public var flags:Set<String>=[]
 public var json:Bool{flags.contains("--json")}
 public init(){}
 public func opt(_ name:String)->String?{options[name]}
 public static func parse(_ list:[String])throws->CLIArgs{
  var a=CLIArgs(),i=0,literal=false
  while i<list.count{
   let x=list[i];i+=1
   if literal || !x.hasPrefix("-") || x=="-"{a.words.append(x);continue}
   if x=="--"{literal=true;continue}
   if x=="-h"{a.flags.insert("--help");continue}
   if let eq=x.firstIndex(of:"="),x.hasPrefix("--"){let k=String(x[..<eq]);guard valueOptions.contains(k) else{throw CLIError.usage("option \(k) does not take a value")};a.options[k]=String(x[x.index(after:eq)...]);continue}
   if valueOptions.contains(x){guard i<list.count else{throw CLIError.usage("option \(x) needs a value")};a.options[x]=list[i];i+=1;continue}
   a.flags.insert(x)
  }
  return a
 }
}

public enum CLIError:Error,CustomStringConvertible {
 case usage(String),failed(String,Int32)
 public var description:String{switch self{case .usage(let s):return s;case .failed(let s,_):return s}}
 public var code:Int32{switch self{case .usage:return ExitCode.usage;case .failed(_,let c):return c}}
}

/// What a command accepts, derived from its usage line: `<word>` outside an option is a positional
/// argument, `--flag` a flag, `--option <value>` a value option. `--help` and `--json` are global.
public struct CLISpec:Equatable {
 public var positionals=0
 public var flags:Set<String>=["--help","--json"]
 public var options:Set<String>=[]
 public init(usage:String,path:[String],extra:[String]=[]){
  let tokens=usage.replacingOccurrences(of:"[",with:" ").replacingOccurrences(of:"]",with:" ").split(separator:" ").map(String.init)
  var i=1+path.count // skip "thermo" and the command path
  while i<tokens.count{
   let t=tokens[i];i+=1
   if t.hasPrefix("--"){
    if CLIArgs.valueOptions.contains(t){options.insert(t);if i<tokens.count,tokens[i].hasPrefix("<"){i+=1}}else{flags.insert(t)}
   }else if t.hasPrefix("<"){positionals+=1}
  }
  for e in extra{if CLIArgs.valueOptions.contains(e){options.insert(e)}else{flags.insert(e)}}
 }
 public func violation(_ a:CLIArgs)->String?{
  if a.words.count>positionals{return "unexpected argument '\(a.words[positionals])'"}
  if let f=a.flags.subtracting(flags).sorted().first{return options.contains(f) ? "option \(f) needs a value":"unknown option \(f)"}
  if let o=Set(a.options.keys).subtracting(options).sorted().first{return "unknown option \(o)"}
  return nil
 }
}

extension CLIArgs {
 public func word(_ i:Int,_ name:String)throws->String{guard i<words.count else{throw CLIError.usage("missing <\(name)>")};return words[i]}
 public func need(_ option:String)throws->String{guard let v=options[option],!v.isEmpty else{throw CLIError.usage("missing \(option) <value>")};return v}
}

// Release signing key tool (Docs/UPDATES.md, "Signing key"). Run on the build Mac:
//   swift Tools/release-key.swift keygen  [--keychain [--account <name>] | --out <file>] [--force]
//   swift Tools/release-key.swift pubkey  [--keychain [--account <name>] | --key-file <file> | --stdin]
//   swift Tools/release-key.swift seal    <manifest.json> <key>…   signed envelope JSON on stdout
//   swift Tools/release-key.swift open    <envelope.json> <public key>…  exact manifest bytes on stdout
//   swift Tools/release-key.swift export  [--keychain [--account <name>]]  private key (base64) to a pipe
//   swift Tools/release-key.swift import  [--account <name>] [--force]     private key (base64) from stdin
// <key> is --keychain[:<account>] or --key-file <file>; several keys = several signatures (rotation).
// Ed25519 (CryptoKit Curve25519.Signing). The private key lives in the login Keychain (generic
// password, service cz.sgdovin.Thermo.release-signing, account ed25519 by default; ed25519-next during
// a rotation) or, for throwaway test keys only, in a 0600 file. It never enters the repository.
// `export` refuses to write to a terminal: pipe it straight into the offline backup encryption.
import CryptoKit
import Foundation
import Security

let service="cz.sgdovin.Thermo.release-signing"
func fail(_ s:String)->Never{FileHandle.standardError.write(Data(("release-key: "+s+"\n").utf8));exit(1)}
var args=Array(CommandLine.arguments.dropFirst())
guard !args.isEmpty else{fail("usage: keygen|pubkey|seal|open|export|import (see header)")}
let command=args.removeFirst()
func option(_ n:String)->String?{guard let i=args.firstIndex(of:n),i+1<args.count else{return nil};let v=args[i+1];args.removeSubrange(i...i+1);return v}
func flag(_ n:String)->Bool{guard let i=args.firstIndex(of:n) else{return false};args.remove(at:i);return true}

func keychainQuery(_ account:String)->[String:Any]{[kSecClass as String:kSecClassGenericPassword,kSecAttrService as String:service,kSecAttrAccount as String:account]}
func keychainRead(_ account:String)->Data?{
 var q=keychainQuery(account);q[kSecReturnData as String]=true;q[kSecMatchLimit as String]=kSecMatchLimitOne
 var item:CFTypeRef?;guard SecItemCopyMatching(q as CFDictionary,&item)==errSecSuccess,let d=item as? Data else{return nil};return Data(base64Encoded:d)
}
func keychainWrite(_ raw:Data,account:String,force:Bool){
 if force{SecItemDelete(keychainQuery(account) as CFDictionary)}
 var add=keychainQuery(account);add[kSecValueData as String]=Data(raw.base64EncodedString().utf8);add[kSecAttrLabel as String]="Thermo release signing key (Ed25519, \(account))"
 add[kSecAttrAccessible as String]=kSecAttrAccessibleWhenUnlockedThisDeviceOnly
 let st=SecItemAdd(add as CFDictionary,nil)
 guard st==errSecSuccess else{fail(st==errSecDuplicateItem ? "a key already exists in the Keychain for account \(account) (use --force only if it is backed up or retired)":"Keychain error \(st)")}
}
func parseKey(_ text:String)->Curve25519.Signing.PrivateKey?{Data(base64Encoded:text.trimmingCharacters(in:.whitespacesAndNewlines)).flatMap{try? Curve25519.Signing.PrivateKey(rawRepresentation:$0)}}
func keyFromFile(_ path:String)->Curve25519.Signing.PrivateKey{
 guard let t=try? String(contentsOfFile:path,encoding:.utf8),let k=parseKey(t) else{fail("cannot read key file \(path)")}
 return k
}
func keyFromKeychain(_ account:String)->Curve25519.Signing.PrivateKey{
 guard let raw=keychainRead(account),let k=try? Curve25519.Signing.PrivateKey(rawRepresentation:raw) else{fail("no signing key in the Keychain for account \(account) (keygen --keychain, or import from the offline backup)")}
 return k
}
func pub(_ k:Curve25519.Signing.PrivateKey)->String{k.publicKey.rawRepresentation.base64EncodedString()}
func stdinText()->String{String(decoding:FileHandle.standardInput.readDataToEndOfFile(),as:UTF8.self)}

/// Same JSON as ThermoCore.UpdateEnvelope (pretty, sorted keys, no escaped slashes, trailing newline).
struct Envelope:Codable{struct Sig:Codable{var key:String;var signature:String};var format:String;var version:Int;var manifest:String;var signatures:[Sig]}

switch command{
case "keygen":
 let out=option("--out"),account=option("--account") ?? "ed25519",force=flag("--force"),keychain=flag("--keychain")
 let k=Curve25519.Signing.PrivateKey()
 if let out{
  guard force || !FileManager.default.fileExists(atPath:out) else{fail("\(out) exists (use --force)")}
  FileManager.default.createFile(atPath:out,contents:Data((k.rawRepresentation.base64EncodedString()+"\n").utf8),attributes:[.posixPermissions:0o600])
 }else if keychain{keychainWrite(k.rawRepresentation,account:account,force:force)}
 else{fail("keygen needs --keychain or --out <file>")}
 print(pub(k))
 FileHandle.standardError.write(Data("Public key above: add it to Config/UpdatePublicKeys.txt, then back up the private key (Docs/UPDATES.md).\n".utf8))
case "pubkey":
 if flag("--stdin"){guard let k=parseKey(stdinText()) else{fail("stdin is not a base64 Ed25519 private key")};print(pub(k))}
 else if let f=option("--key-file"){print(pub(keyFromFile(f)))}
 else{_=flag("--keychain");print(pub(keyFromKeychain(option("--account") ?? "ed25519")))}
case "seal":
 guard !args.isEmpty,let bytes=FileManager.default.contents(atPath:args.removeFirst()) else{fail("seal <manifest.json> <key>…")}
 var keys:[Curve25519.Signing.PrivateKey]=[]
 while !args.isEmpty{
  let a=args.removeFirst()
  if a=="--key-file",!args.isEmpty{keys.append(keyFromFile(args.removeFirst()))}
  else if a=="--keychain"{keys.append(keyFromKeychain("ed25519"))}
  else if a.hasPrefix("--keychain:"){keys.append(keyFromKeychain(String(a.dropFirst(11))))}
  else{fail("unknown key \(a)")}
 }
 guard !keys.isEmpty,Set(keys.map(pub)).count==keys.count else{fail("seal needs one or more distinct keys")}
 let env=Envelope(format:"cz.sgdovin.Thermo.update-envelope",version:1,manifest:bytes.base64EncodedString(),
                  signatures:try keys.map{Envelope.Sig(key:pub($0),signature:try $0.signature(for:bytes).base64EncodedString())})
 let e=JSONEncoder();e.outputFormatting=[.prettyPrinted,.sortedKeys,.withoutEscapingSlashes]
 FileHandle.standardOutput.write(try e.encode(env)+Data([10]))
case "open":
 guard args.count>=2,let data=FileManager.default.contents(atPath:args[0]),let env=try? JSONDecoder().decode(Envelope.self,from:data),
       env.format=="cz.sgdovin.Thermo.update-envelope",env.version==1,let bytes=Data(base64Encoded:env.manifest) else{fail("open <envelope.json> <public key>…")}
 let trusted=args.dropFirst().compactMap{Data(base64Encoded:$0).flatMap{try? Curve25519.Signing.PublicKey(rawRepresentation:$0)}}
 guard !trusted.isEmpty else{fail("no valid public key given")}
 let ok=env.signatures.contains{s in Data(base64Encoded:s.signature).map{sig in trusted.contains{$0.isValidSignature(sig,for:bytes)}} ?? false}
 guard ok else{fail("envelope signature does NOT verify with the given key(s)")}
 FileHandle.standardOutput.write(bytes)
case "export":
 guard isatty(1)==0 else{fail("refusing to print the private key to a terminal; pipe it into the backup encryption (Docs/UPDATES.md)")}
 _=flag("--keychain")
 print(keyFromKeychain(option("--account") ?? "ed25519").rawRepresentation.base64EncodedString())
case "import":
 let account=option("--account") ?? "ed25519",force=flag("--force")
 guard let k=parseKey(stdinText()) else{fail("stdin is not a base64 Ed25519 private key (wrong backup password?)")}
 keychainWrite(k.rawRepresentation,account:account,force:force)
 print(pub(k))
default:fail("unknown command \(command)")
}

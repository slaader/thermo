// Release signing key tool (Docs/UPDATES.md). Run on the build Mac:
//   swift Tools/release-key.swift keygen  [--keychain | --out <file>] [--force]
//   swift Tools/release-key.swift pubkey  [--keychain | --key-file <file>]
//   swift Tools/release-key.swift sign    <manifest.json> [--keychain | --key-file <file>]   (base64 signature on stdout)
//   swift Tools/release-key.swift verify  <manifest.json> <manifest.sig> <public key base64>
// Ed25519 (CryptoKit Curve25519.Signing). The private key lives in the login Keychain
// (generic password, service cz.sgdovin.Thermo.release-signing, account ed25519) or, for
// throwaway test keys only, in a 0600 file. It is never written to the repository.
import CryptoKit
import Foundation
import Security

let service="cz.sgdovin.Thermo.release-signing",account="ed25519"
func fail(_ s:String)->Never{FileHandle.standardError.write(Data(("release-key: "+s+"\n").utf8));exit(1)}
var args=Array(CommandLine.arguments.dropFirst())
func option(_ n:String)->String?{guard let i=args.firstIndex(of:n),i+1<args.count else{return nil};let v=args[i+1];args.removeSubrange(i...i+1);return v}
func flag(_ n:String)->Bool{guard let i=args.firstIndex(of:n) else{return false};args.remove(at:i);return true}
guard !args.isEmpty else{fail("usage: keygen|pubkey|sign|verify (see header)")}
let command=args.removeFirst()
let keyFile=option("--key-file"),out=option("--out"),useKeychain=flag("--keychain"),force=flag("--force")

func keychainRead()->Data?{
 let q:[String:Any]=[kSecClass as String:kSecClassGenericPassword,kSecAttrService as String:service,kSecAttrAccount as String:account,kSecReturnData as String:true,kSecMatchLimit as String:kSecMatchLimitOne]
 var item:CFTypeRef?;guard SecItemCopyMatching(q as CFDictionary,&item)==errSecSuccess,let d=item as? Data else{return nil};return Data(base64Encoded:d)
}
func keychainWrite(_ raw:Data){
 let base:[String:Any]=[kSecClass as String:kSecClassGenericPassword,kSecAttrService as String:service,kSecAttrAccount as String:account]
 if force{SecItemDelete(base as CFDictionary)}
 var add=base;add[kSecValueData as String]=Data(raw.base64EncodedString().utf8);add[kSecAttrLabel as String]="Thermo release signing key (Ed25519)"
 add[kSecAttrAccessible as String]=kSecAttrAccessibleWhenUnlockedThisDeviceOnly
 let st=SecItemAdd(add as CFDictionary,nil)
 guard st==errSecSuccess else{fail(st==errSecDuplicateItem ? "a key already exists in the Keychain (use --force to replace it — old releases stay verifiable only with the old public key)":"Keychain error \(st)")}
}
func loadKey()->Curve25519.Signing.PrivateKey{
 let raw:Data?
 if let keyFile{raw=(try? String(contentsOfFile:keyFile,encoding:.utf8)).flatMap{Data(base64Encoded:$0.trimmingCharacters(in:.whitespacesAndNewlines))}}
 else{raw=keychainRead()}
 guard let raw,let k=try? Curve25519.Signing.PrivateKey(rawRepresentation:raw) else{fail(keyFile != nil ? "cannot read key file":"no signing key in the Keychain (run keygen --keychain)")}
 return k
}
switch command{
case "keygen":
 let k=Curve25519.Signing.PrivateKey()
 if let out{
  guard force || !FileManager.default.fileExists(atPath:out) else{fail("\(out) exists (use --force)")}
  FileManager.default.createFile(atPath:out,contents:Data((k.rawRepresentation.base64EncodedString()+"\n").utf8),attributes:[.posixPermissions:0o600])
 }else if useKeychain || keyFile==nil{keychainWrite(k.rawRepresentation)}
 print(k.publicKey.rawRepresentation.base64EncodedString())
 FileHandle.standardError.write(Data("Public key above: add it to Config/UpdatePublicKeys.txt and rebuild.\n".utf8))
case "pubkey":print(loadKey().publicKey.rawRepresentation.base64EncodedString())
case "sign":
 guard let path=args.first,let bytes=FileManager.default.contents(atPath:path) else{fail("sign <manifest.json>")}
 let k=loadKey();guard let sig=try? k.signature(for:bytes) else{fail("signing failed")}
 print(sig.base64EncodedString())
case "verify":
 guard args.count==3,let bytes=FileManager.default.contents(atPath:args[0]),let s=FileManager.default.contents(atPath:args[1]),
       let sig=Data(base64Encoded:String(decoding:s,as:UTF8.self).trimmingCharacters(in:.whitespacesAndNewlines)),
       let pk=Data(base64Encoded:args[2]).flatMap({try? Curve25519.Signing.PublicKey(rawRepresentation:$0)}) else{fail("verify <manifest> <sig> <public key>")}
 guard pk.isValidSignature(sig,for:bytes) else{fail("signature does NOT verify")}
 print("ok")
default:fail("unknown command \(command)")
}

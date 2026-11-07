import Foundation
import Network
import Security
import ThermoCore

enum AccountLoginError:LocalizedError {
 case input,connection,denied,unsupported,pinChanged,invalid,timeout
 var errorDescription:String?{let cs:String,en:String;switch self{
 case .input:cs="Zkontroluj adresu, uživatelské jméno a heslo.";en="Check the address, username and password."
 case .connection:cs="Thermo na tomto Macu není dostupné. Zkontroluj adresu a zapnuté sdílení.";en="Thermo on this Mac is unavailable. Check the address and that sharing is on."
 case .denied:cs="Přihlášení odmítnuto. Zkontroluj účet a heslo, nebo chvíli počkej.";en="Sign-in refused. Check the account and password, or wait a moment."
 case .unsupported:cs="Thermo na druhém Macu je starší a účty nepodporuje.";en="Thermo on the other Mac is older and does not support accounts."
 case .pinChanged:cs="Otisk Macu se změnil. Připojení bylo zastaveno, heslo nebylo odesláno.";en="The Mac's fingerprint changed. Connection stopped; the password was not sent."
 case .invalid:cs="Druhý Mac vrátil neplatnou odpověď.";en="The other Mac returned an invalid reply."
 case .timeout:cs="Připojení trvalo příliš dlouho.";en="Connection timed out."
 };return L.language=="en" ? en:cs}
}

// Two steps, so a password is only ever sent to an already confirmed certificate:
// 1. fetchPin reads the certificate fingerprint and sends nothing.
// 2. login connects only if the certificate matches that fingerprint.
final class AccountLogin {
 static let port=49286
 static func validHost(_ host:String)->Bool{!host.isEmpty && host.utf8.count<=253 && !host.hasPrefix("-") && host.unicodeScalars.allSatisfy{CharacterSet(charactersIn:"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.:-").contains($0)}}
 private let queue=DispatchQueue(label:"cz.thermo.account-login",qos:.userInitiated)
 private var connection:NWConnection?,codec=FrameCodec(),finished=false,completion:((Result<PeerInvite,Error>)->Void)?,pinCompletion:((Result<String,Error>)->Void)?
 private var seenPin:String?,mismatch=false,nonce=UUID().uuidString
 private let host:String
 init(host:String){self.host=host}
 private static func parameters(_ tls:NWProtocolTLS.Options)->NWParameters{let tcp=NWProtocolTCP.Options();tcp.connectionTimeout=8;return NWParameters(tls:tls,tcp:tcp)}

 func fetchPin(_ done:@escaping(Result<String,Error>)->Void){queue.async{[self] in
  pinCompletion=done
  guard Self.validHost(host),let port=NWEndpoint.Port(rawValue:UInt16(Self.port)) else{finishPin(.failure(AccountLoginError.input));return}
  let options=NWProtocolTLS.Options();sec_protocol_options_set_min_tls_protocol_version(options.securityProtocolOptions,.TLSv13)
  sec_protocol_options_set_verify_block(options.securityProtocolOptions,{[weak self] _,trust,complete in
   let object=sec_trust_copy_ref(trust).takeRetainedValue()
   if let cert=(SecTrustCopyCertificateChain(object) as? [SecCertificate])?.first{self?.seenPin=PrivateFiles.hash(SecCertificateCopyData(cert) as Data)}
   complete(false) // Read only: never finish this handshake.
  },queue)
  let c=NWConnection(host:NWEndpoint.Host(host),port:port,using:Self.parameters(options));connection=c
  c.stateUpdateHandler={[weak self] state in guard let self else{return};switch state{
   case .failed,.cancelled:if let pin=seenPin{finishPin(.success(pin))}else{finishPin(.failure(AccountLoginError.connection))}
   case .waiting:if let pin=seenPin{finishPin(.success(pin))}
   default:break}}
  c.start(queue:queue)
  queue.asyncAfter(deadline:.now()+10){[weak self] in guard let self else{return};if let pin=seenPin{finishPin(.success(pin))}else{finishPin(.failure(AccountLoginError.timeout))}}
 }}
 private func finishPin(_ result:Result<String,Error>){guard !finished else{return};finished=true;connection?.stateUpdateHandler=nil;connection?.cancel();connection=nil;let done=pinCompletion;pinCompletion=nil;DispatchQueue.main.async{done?(result)}}

 func login(pin:String,username:String,password:String,label:String,_ done:@escaping(Result<PeerInvite,Error>)->Void){queue.async{[self] in
  completion=done;finished=false;codec=FrameCodec();mismatch=false
  guard Self.validHost(host),pin.count==64,!username.isEmpty,!password.isEmpty,AccountRules.validLabel(label),let port=NWEndpoint.Port(rawValue:UInt16(Self.port)) else{finish(.failure(AccountLoginError.input));return}
  let options=NWProtocolTLS.Options();sec_protocol_options_set_min_tls_protocol_version(options.securityProtocolOptions,.TLSv13)
  sec_protocol_options_set_verify_block(options.securityProtocolOptions,{[weak self] _,trust,complete in
   let object=sec_trust_copy_ref(trust).takeRetainedValue()
   guard let cert=(SecTrustCopyCertificateChain(object) as? [SecCertificate])?.first else{complete(false);return}
   let ok=PrivateFiles.hash(SecCertificateCopyData(cert) as Data)==pin;if !ok{self?.mismatch=true};complete(ok)
  },queue)
  let c=NWConnection(host:NWEndpoint.Host(host),port:port,using:Self.parameters(options));connection=c
  c.stateUpdateHandler={[weak self] state in guard let self else{return};switch state{
   case .ready:
    var r=Subscription();r.type="login";r.username=username;r.password=password;r.label=label;r.cadenceMS=30000;r.nonce=nonce
    guard let data=try? JSONEncoder().encode(r),let packet=try? FrameCodec.packet(data) else{finish(.failure(AccountLoginError.invalid));return}
    c.send(content:packet,completion:.contentProcessed{[weak self] error in if error != nil{self?.finish(.failure(AccountLoginError.connection))}});receive(pin:pin)
   case .failed,.cancelled:finish(.failure(mismatch ? AccountLoginError.pinChanged:AccountLoginError.connection))
   case .waiting:if mismatch{finish(.failure(AccountLoginError.pinChanged))}
   default:break}}
  c.start(queue:queue)
  queue.asyncAfter(deadline:.now()+20){[weak self] in self?.finish(.failure(AccountLoginError.timeout))}
 }}
 private func receive(pin:String){connection?.receive(minimumIncompleteLength:1,maximumLength:65536){[weak self] data,_,done,error in
  guard let self,!finished else{return}
  do{if let data{for packet in try codec.append(data,maxLength:FrameCodec.maxFrame){
   let m=try JSONDecoder().decode(ServerMessage.self,from:packet);guard m.major==1 else{throw ThermoCore.WireError.version}
   switch m.type{
   case "token":
    guard m.nonce==nonce,let token=m.token,let hostID=m.hostID else{throw ThermoCore.WireError.invalid}
    var invite=PeerInvite();invite.hostID=hostID;invite.name=String((m.name ?? host).prefix(256));invite.hostname=host;invite.pin=pin;invite.token=token;invite.port=Self.port;try invite.validate()
    var bye=Subscription();bye.type="bye";if let d=try? JSONEncoder().encode(bye),let p=try? FrameCodec.packet(d){connection?.send(content:p,completion:.idempotent)}
    finish(.success(invite));return
   case "denied":finish(.failure(AccountLoginError.denied));return
   case "snapshot","pong","history":continue
   default:throw ThermoCore.WireError.invalid
   }
  }}}catch{finish(.failure(AccountLoginError.invalid));return}
  // An older host closes the connection without a reply to an unknown "login" request.
  if done || error != nil{finish(.failure(AccountLoginError.unsupported))}else{receive(pin:pin)}
 }}
 private func finish(_ result:Result<PeerInvite,Error>){guard !finished else{return};finished=true;let c=connection;connection=nil;c?.stateUpdateHandler=nil;queue.asyncAfter(deadline:.now()+0.2){c?.cancel()};let done=completion;completion=nil;DispatchQueue.main.async{done?(result)}}
}

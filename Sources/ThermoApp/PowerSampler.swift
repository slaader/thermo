import Foundation
import Darwin
import ThermoCore

// Fixed root-owned source, independent of the 4 Hz collector and AppKit queues.
final class PowerSampler {
 private let queue=DispatchQueue(label:"cz.thermo.power",qos:.utility,autoreleaseFrequency:.workItem)
 private var handle:FileHandle?,timer:DispatchSourceTimer?
 private var hello=Data(),decoder=PowerStreamDecoder(),ready=false,stopped=true
 private var generation=0,failures=0,lastSample=0.0,retryAt=0.0
 private var reconnects=0,decodeFailures=0,readings=0,coalesced=0,missing=false
 func diagnostics()->[String:Any]{queue.sync{["reconnects":reconnects,"decode_failures":decodeFailures,"readings":readings,"coalesced_readings":coalesced,"missing_service":missing,"connected":ready,"age_seconds":lastSample>0 ? ContinuousTime.now-lastSample: -1]}}
 var onReading:((PowerReading,Double)->Void)?
 func start(){queue.async{[self] in stopped=false;let t=DispatchSource.makeTimerSource(queue:queue);t.schedule(deadline:.now(),repeating:1,leeway:.milliseconds(50));t.setEventHandler{[weak self] in self?.tick()};timer=t;t.resume()}}
 func stop(){queue.sync{stopped=true;timer?.cancel();timer=nil;disconnect()}}
 private func disconnect(){generation+=1;if let handle{handle.readabilityHandler=nil;_ = shutdown(handle.fileDescriptor,SHUT_RDWR);self.handle=nil};ready=false;hello.removeAll();decoder=PowerStreamDecoder()}
 private func failed(){disconnect();failures=min(6,failures+1);retryAt=ContinuousTime.now+min(60,pow(2,Double(failures-1)))}
 private func tick(){guard !stopped else{return};if let handle{if ContinuousTime.now-lastSample>5{failed();return};if ready{var byte:UInt8=80;if Darwin.send(handle.fileDescriptor,&byte,1,MSG_DONTWAIT) != 1{failed()}};return};guard ContinuousTime.now>=retryAt else{return};connect()}
 private func connect(){
  reconnects+=1
  let fd=socket(AF_UNIX,SOCK_STREAM,0);guard fd>=0 else{failed();return}
  _ = fcntl(fd,F_SETFL,O_NONBLOCK)
  var a=sockaddr_un();a.sun_family=sa_family_t(AF_UNIX);a.sun_len=UInt8(MemoryLayout<sockaddr_un>.size);let path="/Library/PrivilegedHelperTools/cz.sgdovin.Thermo/run/\(getuid())-power.sock"
  withUnsafeMutablePointer(to:&a.sun_path){$0.withMemoryRebound(to:CChar.self,capacity:104){_ = strlcpy($0,path,104)}}
  let result=withUnsafePointer(to:&a){$0.withMemoryRebound(to:sockaddr.self,capacity:1){Darwin.connect(fd,$0,socklen_t(MemoryLayout<sockaddr_un>.size))}}
  missing=result != 0 && errno==ENOENT
  var uid:uid_t=999,gid:gid_t=999;guard result==0,getpeereid(fd,&uid,&gid)==0,uid==0 else{close(fd);failed();return}
  _ = fcntl(fd,F_SETFL,0)
  generation+=1;let token=generation;var yes:Int32=1;setsockopt(fd,SOL_SOCKET,SO_NOSIGPIPE,&yes,4)
  let file=FileHandle(fileDescriptor:fd,closeOnDealloc:true);handle=file;lastSample=ContinuousTime.now
  file.readabilityHandler={ [weak self] f in let data=f.availableData,received=ContinuousTime.now;if data.isEmpty{f.readabilityHandler=nil};self?.queue.async{[weak self] in guard let self,generation==token,!stopped else{return};guard !data.isEmpty else{failed();return}
   do{var bytes=data;if !ready{hello.append(data);guard hello.count>=8 else{return};guard String(data:hello.prefix(8),encoding:.utf8)=="THRMP001" else{failed();return};bytes=Data(hello.dropFirst(8));hello.removeAll();ready=true}
    let batch=try decoder.append(bytes)
    var end=received,stamps=[Double](repeating:received,count:batch.count)
    for i in batch.indices.reversed(){stamps[i]=end;end-=batch[i].interval}
    coalesced+=max(0,batch.count-1);readings+=batch.count
    for i in batch.indices{lastSample=received;failures=0;onReading?(batch[i],stamps[i])}
   }catch{decodeFailures+=1;failed()}
  }}
 }
}

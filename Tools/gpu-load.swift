// Bounded local Metal workload for verifying the GPU metric (no settings changes).
import Foundation
import Metal
let duration = CommandLine.arguments.count>1 ? Double(CommandLine.arguments[1]) ?? 15 : 15
precondition(duration>0 && duration<=60)
guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue() else { fatalError("Metal unavailable") }
let library = try device.makeLibrary(source:"""
#include <metal_stdlib>
using namespace metal;
kernel void work(device float *a [[buffer(0)]],uint i [[thread_position_in_grid]]) {
    float x=float(i%1000)*0.001+0.5;
    for(uint k=0;k<1024;k++) x=sin(x)+cos(x)*0.97;
    a[i]=x;
}
""",options:nil)
let pipeline = try device.makeComputePipelineState(function:library.makeFunction(name:"work")!)
let count = 1<<20
let buffer = device.makeBuffer(length:count*4,options:.storageModePrivate)!
let start = ProcessInfo.processInfo.systemUptime
var commands = 0
while ProcessInfo.processInfo.systemUptime-start<duration {
    let command = queue.makeCommandBuffer()!, encoder = command.makeComputeCommandEncoder()!
    encoder.setComputePipelineState(pipeline);encoder.setBuffer(buffer,offset:0,index:0)
    encoder.dispatchThreads(MTLSize(width:count,height:1,depth:1),threadsPerThreadgroup:MTLSize(width:min(256,pipeline.maxTotalThreadsPerThreadgroup),height:1,depth:1));encoder.endEncoding()
    command.commit();command.waitUntilCompleted()
    precondition(command.status == .completed);commands += 1
}
print("{\"commands\":\(commands),\"wall_seconds\":\(ProcessInfo.processInfo.systemUptime-start)}")

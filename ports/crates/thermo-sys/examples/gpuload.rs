//! GPU test load for the PDH GPU-engine cross-check: a D3D11 compute shader dispatched in a loop for
//! S seconds at roughly `duty` percent of the time (`gpuload [seconds=10] [duty=100]`).
//! Prints `{"pid":…}` first.

#[cfg(not(windows))]
fn main() {
    eprintln!("gpuload: Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    use std::time::{Duration, Instant};
    use windows::core::{s, Interface};
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D::{
        ID3DBlob, D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0,
    };
    use windows::Win32::Graphics::Direct3D11::*;

    let mut a = std::env::args().skip(1);
    let seconds: f64 = a.next().and_then(|v| v.parse().ok()).unwrap_or(10.0);
    let duty: f64 = a.next().and_then(|v| v.parse().ok()).unwrap_or(100.0);
    println!(
        "{{\"pid\":{},\"seconds\":{},\"duty\":{}}}",
        std::process::id(),
        seconds,
        duty
    );
    const HLSL: &str = "RWStructuredBuffer<uint> buf : register(u0);\n[numthreads(256,1,1)]\nvoid main(uint3 id : SV_DispatchThreadID) {\n uint x = id.x;\n [loop] for (uint i = 0; i < 4000; i++) { x = x * 1664525u + 1013904223u; }\n buf[id.x & 1023] = x;\n}\n";
    unsafe {
        let mut device = None;
        let mut ctx = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_FLAG(0),
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )
        .expect("D3D11CreateDevice");
        let (device, ctx): (ID3D11Device, ID3D11DeviceContext) = (device.unwrap(), ctx.unwrap());
        let mut blob: Option<ID3DBlob> = None;
        let mut err: Option<ID3DBlob> = None;
        D3DCompile(
            HLSL.as_ptr() as *const _,
            HLSL.len(),
            None,
            None,
            None,
            s!("main"),
            s!("cs_5_0"),
            0,
            0,
            &mut blob,
            Some(&mut err),
        )
        .expect("D3DCompile");
        let blob = blob.unwrap();
        let code =
            std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize());
        let mut cs = None;
        device
            .CreateComputeShader(code, None, Some(&mut cs))
            .expect("CreateComputeShader");
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: 4096,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
            StructureByteStride: 4,
        };
        let mut buf = None;
        device
            .CreateBuffer(&desc, None, Some(&mut buf))
            .expect("CreateBuffer");
        let buf = buf.unwrap();
        let mut uav = None;
        device
            .CreateUnorderedAccessView(&buf.cast::<ID3D11Resource>().unwrap(), None, Some(&mut uav))
            .expect("UAV");
        let mut query = None;
        device
            .CreateQuery(
                &D3D11_QUERY_DESC {
                    Query: D3D11_QUERY_EVENT,
                    MiscFlags: 0,
                },
                Some(&mut query),
            )
            .expect("query");
        let query = query.unwrap();
        ctx.CSSetShader(cs.as_ref(), None);
        ctx.CSSetUnorderedAccessViews(0, 1, Some(&uav), None);
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        let mut dispatches = 0u64;
        while Instant::now() < end {
            let t = Instant::now();
            for _ in 0..8 {
                ctx.Dispatch(2048, 1, 1);
                dispatches += 1;
            }
            ctx.End(&query);
            ctx.Flush();
            let mut done: u32 = 0;
            while ctx
                .GetData(&query, Some(&mut done as *mut u32 as *mut _), 4, 0)
                .is_err()
                || done == 0
            {
                std::thread::sleep(Duration::from_micros(200));
            }
            if duty < 100.0 {
                let busy = t.elapsed().as_secs_f64();
                std::thread::sleep(Duration::from_secs_f64(
                    busy * (100.0 / duty.max(1.0) - 1.0),
                ));
            }
        }
        eprintln!("{{\"dispatches\":{dispatches}}}");
    }
}

//! Local reads: `version`, `sensors`, `disks`, `minutes`.

use crate::args::{exit, Args, CliError};
use crate::out::{self, mem, pct, temp, watts};
use crate::{mapping, Ctx, BUILD, VERSION};
use serde_json::json;
use thermo_core::readings::MinuteStore;

pub fn version(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    if a.json() {
        let exe = std::env::current_exe().ok();
        let bundle = exe
            .as_ref()
            .and_then(|e| e.parent())
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let exe = exe.map(|e| e.display().to_string()).unwrap_or_default();
        ctx.json(json!({"version": VERSION, "build": BUILD, "bundle": bundle, "executable": exe}));
    } else {
        ctx.line(format!("Thermo {VERSION} (build {BUILD})"));
    }
    Ok(exit::OK)
}

/// One read as the collector would ingest it: baseline, ~1 s, second read (GPU utilisation and CPU
/// load are rates over a real interval). Unprivileged, in this process.
#[cfg(windows)]
fn read_sample() -> Result<thermo_sys::model::Sample, CliError> {
    use thermo_sys::model::{Collector, SampleOptions};
    let mut c = thermo_sys::windows::WindowsCollector::new()
        .map_err(|e| CliError::failed(format!("sensors unavailable: {e}")))?;
    c.set_options(SampleOptions {
        processes: false,
        process_details: false,
        ..SampleOptions::default()
    });
    let _ = c.sample();
    std::thread::sleep(std::time::Duration::from_millis(1000));
    Ok(c.sample())
}

#[cfg(unix)]
fn read_sample() -> Result<thermo_sys::model::Sample, CliError> {
    if !cfg!(target_os = "linux") {
        return Err(CliError::failed(
            "on macOS use the Mac app's thermo (this is the Windows/Linux CLI)",
        ));
    }
    Ok(crate::linux::read_sample())
}

#[cfg(not(any(unix, windows)))]
fn read_sample() -> Result<thermo_sys::model::Sample, CliError> {
    Err(CliError::failed(
        "local sensors are not implemented on this OS",
    ))
}

pub fn sensors(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let s = read_sample()?;
    #[cfg(unix)]
    if ctx.system.linux_host() {
        if a.json() || ctx.legacy {
            ctx.json(crate::linux::sensors_json(&s));
        } else {
            ctx.table(&crate::linux::sensors_rows(&s));
            for p in &s.power.extra {
                ctx.line(format!("{}: {:.1} W ({})", p.label, p.watts, p.source));
            }
            ctx.line("");
            ctx.line("Per-core load is from /proc/stat counters only (no per-core breakdown by app on Linux v1).");
        }
        return Ok(exit::OK);
    }
    let elevated = ctx.system.elevated();
    if a.json() || ctx.legacy {
        ctx.json(mapping::sensors_json(&s, elevated));
        return Ok(exit::OK);
    }
    ctx.table(&mapping::sensors_rows(&s));
    let needs = mapping::needs_service(&s, elevated);
    if !needs.is_empty() {
        ctx.line("");
        ctx.line(
            "Not in a plain local read (needs the ThermoCollector service or an elevated console):",
        );
        for v in needs.values() {
            if let Some(t) = v.as_str() {
                ctx.line(format!("  - {t}"));
            }
        }
    }
    Ok(exit::OK)
}

#[cfg(windows)]
fn read_disks() -> Result<Vec<thermo_sys::model::Disk>, CliError> {
    use thermo_sys::windows::disks;
    let mut list = disks::volumes().map_err(|e| CliError::failed(format!("disks: {e}")))?;
    let physical = disks::physical_disks(true);
    for v in list.iter_mut() {
        if let Some(p) = v
            .physical_disk
            .and_then(|n| physical.iter().find(|d| d.number == n))
        {
            v.device = p.product.clone();
            v.bus = p.bus.clone();
            v.temperature = p.temperatures.first().map(|t| t.1);
        }
    }
    Ok(list)
}

#[cfg(not(windows))]
fn read_disks() -> Result<Vec<thermo_sys::model::Disk>, CliError> {
    if !cfg!(target_os = "linux") {
        return Err(CliError::failed(
            "on macOS use the Mac app's thermo (this is the Windows/Linux CLI)",
        ));
    }
    read_sample()?
        .disks
        .into_ok()
        .ok_or_else(|| CliError::failed("disks: no mounted local file system could be read"))
}

pub fn disks(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let raw = read_disks()?;
    let rows = mapping::disk_spaces(&raw);
    if a.json() || ctx.legacy {
        ctx.json(out::to_value(&rows));
        return Ok(exit::OK);
    }
    let mut t = vec![vec![
        "NAME".to_string(),
        "MOUNT".into(),
        "FS".into(),
        "USED".into(),
        "FREE".into(),
        "TOTAL".into(),
        "°C".into(),
    ]];
    for d in &rows {
        t.push(vec![
            d.name.clone(),
            d.mount.clone(),
            d.fs.clone(),
            out::gb(Some(d.used)),
            out::gb(Some(d.free)),
            out::gb(Some(d.total)),
            out::temp(d.temperature),
        ]);
    }
    ctx.table(&t);
    Ok(exit::OK)
}

fn positive<T: std::str::FromStr + PartialOrd + Default>(v: Option<&str>, default: T) -> Option<T> {
    match v {
        None => Some(default),
        Some(s) => s.parse::<T>().ok().filter(|x| *x > T::default()),
    }
}

pub fn minutes(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let (Some(last), Some(limit)) = (
        positive::<f64>(a.opt("--last"), 15.0).filter(|x| x.is_finite()),
        positive::<usize>(a.opt("--limit"), 1440),
    ) else {
        return Err(CliError::Usage(
            "--last and --limit need positive numbers".into(),
        ));
    };
    let store = MinuteStore::new(ctx.history()?);
    let after = thermo_core::clock::unix_now() - last * 60.0;
    let (rows, more) = store.rows(Some(after), limit.min(20_000));
    if a.json() {
        ctx.json(out::to_value(&rows));
        return Ok(exit::OK);
    }
    if rows.is_empty() {
        ctx.line(format!(
            "No minute rows in the last {} min (is Thermo running?)",
            last as i64
        ));
        return Ok(exit::OK);
    }
    let mut t = vec![[
        "MINUTE", "S", "CPU", "CPU MAX", "GPU", "CPU °C", "GPU °C", "MEMORY", "POWER",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect::<Vec<_>>()];
    for r in &rows {
        t.push(vec![
            out::time(r.t),
            r.seconds.to_string(),
            pct(r.cpu),
            pct(r.cpu_max),
            pct(r.gpu),
            temp(r.cpu_temp),
            temp(r.gpu_temp),
            mem(r.mem_used),
            watts(r.power),
        ]);
    }
    ctx.table(&t);
    if more {
        ctx.line("(more rows; raise --limit)");
    }
    Ok(exit::OK)
}

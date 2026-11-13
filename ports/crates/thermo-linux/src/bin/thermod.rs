//! `thermod` — the Thermo for Linux daemon (`thermo.service`). See `thermo_linux::daemon`.
//!
//!   thermod [--hz 1|2|4] [--idle-hz 1|2|4] [--no-share] [--bind <addr:port>]
//!           [--extended-sources] [--samples <n>] [--simulate-root <prefix>/sys] [--version]

use thermo_linux::daemon::{run, Options};
use thermo_linux::layout::Layout;

fn main() {
    let mut o = Options::default();
    let mut args = std::env::args().skip(1);
    let rate = |v: Option<String>, name: &str| -> u32 {
        match v.as_deref().and_then(|s| s.parse::<u32>().ok()) {
            Some(r @ (1 | 2 | 4)) => r,
            _ => {
                eprintln!("thermod: {name} must be 1, 2 or 4");
                std::process::exit(2)
            }
        }
    };
    while let Some(a) = args.next() {
        match a.as_str() {
            "--version" | "-V" => {
                println!(
                    "thermod {} (build {})",
                    thermo_version::VERSION,
                    thermo_version::BUILD
                );
                return;
            }
            "--hz" => o.hz = rate(args.next(), "--hz"),
            "--idle-hz" => o.idle_hz = rate(args.next(), "--idle-hz"),
            "--no-share" => o.share = false,
            "--extended-sources" => o.extended_sources = true,
            "--bind" => {
                o.bind = Some(args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| {
                    eprintln!("thermod: --bind needs <address:port>");
                    std::process::exit(2)
                }))
            }
            "--samples" => o.max_samples = args.next().and_then(|v| v.parse().ok()),
            "--simulate-root" => {
                let r = args.next().unwrap_or_default();
                o.layout = Layout::from_sim_root(std::path::Path::new(&r));
                o.share = false;
            }
            other => {
                eprintln!("thermod: unknown argument {other}");
                std::process::exit(2)
            }
        }
    }
    if o.idle_hz > o.hz {
        o.idle_hz = o.hz;
    }
    if let Err(e) = run(o) {
        eprintln!("thermod: {e}");
        std::process::exit(1);
    }
}

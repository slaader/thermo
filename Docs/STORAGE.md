# What Thermo measures and where it keeps it

Since 0.10. Paths are relative to `~/Library/Application Support/Thermo/` unless absolute.

## Sources

| Source | Rate | What |
|---|---|---|
| CPU tick counters (`thermo_read_cpus`) | 4 / 2 / 1 Hz (`sampleHz`) | load of every core |
| `thermo-trace` (root, ktrace) | 250 ms frames | which process ran on which core (scheduler breakdown) |
| SMC / IOKit sensors | with each sample | CPU/GPU/SSD temperatures, fans, GPU busy %, memory, swap, pressure, GPU memory |
| GPU driver counters | 1 Hz | GPU queue time per process |
| `proc_pid_rusage` | at most 1 Hz | memory footprints of listed and selected processes |
| Process counters and footprints | about every 5 s with snapshot subscribers | readable processes, including idle memory holders |
| power sampler | about 1 Hz | package power (CPU, GPU, ANE) |
| `getmntinfo` + `diskutil` | every 15 s | disk capacity, APFS allocation, SSD temperature |

## Where it goes and for how long

| Store | Kind | Content | Retention | Read by |
|---|---|---|---|---|
| rolling ledger | memory | 250 ms trace frames | 30 s | process table, 1/5/10/30 s windows, cores card |
| per-core history bins | memory + `History/charts.json` | 10 s bins: per-core load, temperature, GPU; process breakdown in memory only | 5 min (30 bins); restored after a restart only within the same boot and without the breakdown | cores card, core detail, temperature strip, menu bar |
| readings ring | memory | 1 s readings | 300 s; starts empty with a new session on every restart | pull API `samples` (Home Hub, remote viewers) |
| trend ring | memory + `History/charts.json` | 10 s points: CPU, GPU, memory | 10 min; restored after a restart if the file is at most 10 min old | the 10-minute CPU, GPU and memory charts |
| process focus trend | memory + `History/charts.json` | 10 s points of the selected process | 10 min; restored when the same process is selected again | CPU, GPU and memory charts in process focus |
| Sustained process window | memory | CPU time and physical footprint per readable process | about a minute, cleared 45 s after the last subscriber leaves | authenticated snapshots only |
| GPU process window | memory | 1 s deltas per process | 30 s | GPU card, process table |
| `History/minutes-YYYY-MM-DD.jsonl` | file, one per UTC day | one row per minute: means and maxima of CPU, GPU, temperatures, memory, swap, power, GPU memory, disks | 8 days, about 0.9 MB/day | pull API `minutes` (Home Hub keeps the long history), `thermo` CLI |
| `History/charts.json` | file, overwritten every 10 s and on quit | the three restorable stores above | last 10 min, about 30-60 KB | the app, once at start |
| `WidgetSnapshots/<host>.json` | file, overwritten | latest reading per host | latest only; removed with the host | widgets |
| `Diagnostics/state.json` | file, overwritten every 30 s | collector diagnostics | latest only | debugging |
| `Sharing/` | files | config, accounts, TLS identity, known hosts | until removed | sharing, accounts |
| `~/Library/Caches/cz.sgdovin.Thermo/Updates/` | files | update state, last check, run results | not pruned (tens of KB) | updater |
| `~/Library/Logs/Thermo/update.log` | file | update log | appended, not rotated | you |
| `/Library/PrivilegedHelperTools/cz.sgdovin.Thermo/update/` | root files | verified app versions for rollback | 3 newest verified + the running one | root installer |

`charts.json` feeds only the app's own charts. It never fills the readings ring or the minute files, so Home Hub
and remote viewers get exactly what they got before 0.10: a gap in `samples` across a restart and no duplicate
seconds or minutes.

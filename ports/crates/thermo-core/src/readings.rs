//! Pull-API data from `Sources/ThermoCore/Readings.swift`, `Monitoring.swift` (`TrendRing`) and
//! `Sources/ThermoApp/History.swift` (`MinuteStore`, `HistoryEngine`).
//!
//! Every collector sample (4, 2 or 1 per second, see `SampleRate`) is weighted by the time it covers,
//! so averages do not depend on the rate: samples → 1 s [`Reading`]s (5-minute ring with a
//! [`ReadingCursor`]) → 1-minute [`MinuteRow`]s (JSON lines per UTC day, 8 days).

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use thermo_wire::readings::PRESSURE_LEVELS;
use thermo_wire::util::valid_bytes;
use thermo_wire::{
    DiskSpace, DisksReply, MinuteRow, MinutesReply, Reading, ReadingCursor, SamplesReply,
    TrendPoint,
};

/// One collector sample. Missing values stay None.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sample {
    pub unix: f64,
    /// Seconds this sample stands for (0.25, 0.5 or 1). None = 0.25.
    pub weight: Option<f64>,
    pub cpu: Option<f64>,
    pub gpu: Option<f64>,
    pub cpu_temp: Option<f64>,
    pub gpu_temp: Option<f64>,
    pub mem_used: Option<u64>,
    pub mem_total: Option<u64>,
    pub power: Option<f64>,
    pub gpu_mem: Option<u64>,
    pub gpu_mem_alloc: Option<u64>,
    /// 0 normal, 1 warning, 2 critical.
    pub mem_pressure: Option<i64>,
    pub swap_used: Option<u64>,
}

impl Sample {
    pub fn at(unix: f64) -> Self {
        Sample {
            unix,
            ..Default::default()
        }
    }
}

/// Time-weighted mean and maximum (Swift `Stat`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stat {
    pub sum: f64,
    pub weight: f64,
    pub max: Option<f64>,
    /// Smallest and largest value averaged (not `max`, which `add_average` takes from the maxima).
    low: Option<f64>,
    high: Option<f64>,
}

impl Stat {
    pub fn add(&mut self, x: Option<f64>, w: f64) {
        let Some(x) = x.filter(|x| x.is_finite()) else {
            return;
        };
        self.sum += x * w;
        self.weight += w;
        self.max = Some(self.max.map_or(x, |m| m.max(x)));
        self.bound(x);
    }
    fn bound(&mut self, x: f64) {
        self.low = Some(self.low.map_or(x, |l| l.min(x)));
        self.high = Some(self.high.map_or(x, |h| h.max(x)));
    }
    pub fn add_average(&mut self, x: Option<f64>, m: Option<f64>, w: f64) {
        let Some(x) = x.filter(|x| x.is_finite()) else {
            return;
        };
        if w <= 0.0 {
            return;
        }
        self.sum += x * w;
        self.weight += w;
        self.bound(x);
        if let Some(m) = m.filter(|m| m.is_finite()) {
            self.max = Some(self.max.map_or(m, |old| old.max(m)));
        }
    }
    /// Swift 0.15.1 `Stat.mean`: a weighted mean lies between its smallest and largest value, but
    /// with fractional weights (jittered 250 ms samples) `sum / weight` can land one ulp outside —
    /// 100 % for a whole second gave 100.00000000000001, which every 0…100 validator rejects. The
    /// rounding is clamped back (Mac commit dca487b). Covers seconds, minutes, trends, temperatures
    /// and power alike.
    pub fn mean(&self) -> Option<f64> {
        if self.weight <= 0.0 {
            return None;
        }
        let m = self.sum / self.weight;
        Some(match (self.low, self.high) {
            (Some(l), Some(h)) => m.max(l).min(h),
            _ => m,
        })
    }
}

/// A time-weighted mean of values in 0…100 can land a few ULPs above 100 (`100.00000000000001`
/// for a GPU at 100 %); every validator — the Mac's included — rejects that, and with it the whole
/// snapshot or reply. Only floating-point dust is clamped (as `history::bounded_percent_mean`); a
/// real out-of-range value stays and is rejected. Readings use the producer-side clamp in
/// [`Stat::mean`] (Mac 0.15.1); this is for the other rolling means (counter window, GPU window).
pub fn percent(v: Option<f64>) -> Option<f64> {
    v.map(|x| {
        if x.is_finite() && (100.0..=100.0 + 1e-7).contains(&x) {
            100.0
        } else if x.is_finite() && (-1e-7..0.0).contains(&x) {
            0.0
        } else {
            x
        }
    })
}

fn max_u(a: Option<u64>, b: u64) -> u64 {
    a.map_or(b, |a| a.max(b))
}

/// Swift `SecondAggregator`.
#[derive(Debug, Clone, Default)]
pub struct SecondAggregator {
    second: Option<i64>,
    n: i64,
    covered: f64,
    cpu: Stat,
    gpu: Stat,
    cpu_temp: Stat,
    gpu_temp: Stat,
    power: Stat,
    mem_used: Option<u64>,
    mem_total: Option<u64>,
    gpu_mem: Option<u64>,
    gpu_mem_max: Option<u64>,
    gpu_mem_alloc: Option<u64>,
    gpu_mem_alloc_max: Option<u64>,
    mem_pressure: Option<i64>,
    swap_used: Option<u64>,
}

impl SecondAggregator {
    pub fn new() -> Self {
        Self::default()
    }
    /// Returns the finished previous second when a sample starts a new one. A clock step backwards
    /// drops the open second.
    pub fn add(&mut self, s: &Sample) -> Option<Reading> {
        if !s.unix.is_finite() || s.unix <= 0.0 {
            return None;
        }
        let id = s.unix.floor() as i64;
        let mut done = None;
        if let Some(current) = self.second {
            if id != current {
                if id > current {
                    done = self.finish();
                }
                self.reset();
            }
        }
        let w = s
            .weight
            .filter(|w| w.is_finite() && *w > 0.0)
            .map(|w| w.min(2.0))
            .unwrap_or(0.25);
        self.second = Some(id);
        self.n += 1;
        self.covered += w;
        self.cpu.add(s.cpu, w);
        self.gpu.add(s.gpu, w);
        self.cpu_temp.add(s.cpu_temp, w);
        self.gpu_temp.add(s.gpu_temp, w);
        self.power.add(s.power, w);
        if let (Some(used), Some(total)) = (s.mem_used, s.mem_total) {
            if total > 0 && used <= total {
                self.mem_used = Some(used);
                self.mem_total = Some(total);
            }
        }
        if let Some(g) = s.gpu_mem.filter(|g| valid_bytes(Some(*g), s.mem_total)) {
            self.gpu_mem = Some(g);
            self.gpu_mem_max = Some(max_u(self.gpu_mem_max, g));
        }
        if let Some(g) = s
            .gpu_mem_alloc
            .filter(|g| valid_bytes(Some(*g), s.mem_total))
        {
            self.gpu_mem_alloc = Some(g);
            self.gpu_mem_alloc_max = Some(max_u(self.gpu_mem_alloc_max, g));
        }
        if let Some(p) = s.mem_pressure.filter(|p| PRESSURE_LEVELS.contains(p)) {
            self.mem_pressure = Some(self.mem_pressure.map_or(p, |m| m.max(p)));
        }
        if let Some(w) = s.swap_used.filter(|w| valid_bytes(Some(*w), None)) {
            self.swap_used = Some(w);
        }
        done
    }
    fn reset(&mut self) {
        let second = self.second;
        *self = Self::default();
        self.second = second;
    }
    fn finish(&self) -> Option<Reading> {
        let second = self.second?;
        if self.n <= 0 {
            return None;
        }
        let mut r = Reading::new(second as f64, self.n.min(8));
        r.covered = Some(2f64.min((self.covered * 1000.0).round() / 1000.0));
        r.cpu = self.cpu.mean();
        r.cpu_max = self.cpu.max;
        r.gpu = self.gpu.mean();
        r.gpu_max = self.gpu.max;
        r.cpu_temp = self.cpu_temp.mean();
        r.cpu_temp_max = self.cpu_temp.max;
        r.gpu_temp = self.gpu_temp.mean();
        r.gpu_temp_max = self.gpu_temp.max;
        r.power = self.power.mean();
        r.power_max = self.power.max;
        r.mem_used = self.mem_used;
        r.mem_total = self.mem_total;
        // memTotal can be missing in a second where GPU memory was read; keep the reading valid.
        if self
            .mem_total
            .is_some_and(|t| self.gpu_mem_max.unwrap_or(0) > t)
        {
            r.gpu_mem = None;
            r.gpu_mem_max = None;
        } else {
            r.gpu_mem = self.gpu_mem;
            r.gpu_mem_max = self.gpu_mem_max;
        }
        if self
            .mem_total
            .is_some_and(|t| self.gpu_mem_alloc_max.unwrap_or(0) > t)
        {
            r.gpu_mem_alloc = None;
            r.gpu_mem_alloc_max = None;
        } else {
            r.gpu_mem_alloc = self.gpu_mem_alloc;
            r.gpu_mem_alloc_max = self.gpu_mem_alloc_max;
        }
        r.mem_pressure = self.mem_pressure;
        r.swap_used = self.swap_used;
        Some(r)
    }
}

/// Swift `ReadingRing`: the last `capacity` seconds with strictly increasing `seq` from 1.
#[derive(Debug, Clone)]
pub struct ReadingRing {
    pub capacity: usize,
    items: std::collections::VecDeque<Reading>,
    next_seq: u64,
}

impl Default for ReadingRing {
    fn default() -> Self {
        Self::new(300)
    }
}

impl ReadingRing {
    pub fn new(capacity: usize) -> Self {
        ReadingRing {
            capacity: capacity.max(1),
            items: Default::default(),
            next_seq: 1,
        }
    }
    pub fn items(&self) -> impl Iterator<Item = &Reading> {
        self.items.iter()
    }
    pub fn oldest_seq(&self) -> Option<u64> {
        self.items.front().map(|r| r.seq)
    }
    pub fn newest_seq(&self) -> Option<u64> {
        self.items.back().map(|r| r.seq)
    }
    pub fn append(&mut self, r: Reading) -> Reading {
        let mut stored = r;
        stored.seq = self.next_seq;
        self.next_seq += 1;
        self.items.push_back(stored.clone());
        while self.items.len() > self.capacity {
            self.items.pop_front();
        }
        stored
    }
    /// Readings after `after` (all of the newest `limit` when None). `gap` = the client asked for
    /// readings this ring no longer has (or never had).
    pub fn since(&self, after: Option<u64>, limit: usize) -> (Vec<Reading>, bool) {
        let limit = limit.max(1);
        let Some(after) = after else {
            let skip = self.items.len().saturating_sub(limit);
            return (self.items.iter().skip(skip).cloned().collect(), false);
        };
        let (Some(oldest), Some(newest)) = (self.oldest_seq(), self.newest_seq()) else {
            return (vec![], after >= self.next_seq);
        };
        if after > newest {
            return (vec![], true);
        }
        let gap = after + 1 < oldest;
        (
            self.items
                .iter()
                .filter(|r| r.seq > after)
                .take(limit)
                .cloned()
                .collect(),
            gap,
        )
    }
}

/// Swift `MinuteAggregator`.
#[derive(Debug, Clone, Default)]
pub struct MinuteAggregator {
    minute: Option<i64>,
    seconds: i64,
    cpu: Stat,
    gpu: Stat,
    cpu_temp: Stat,
    gpu_temp: Stat,
    power: Stat,
    mem_sum: f64,
    mem_count: f64,
    mem_max: Option<u64>,
    mem_total: Option<u64>,
    gpu_mem_sum: f64,
    gpu_mem_count: f64,
    gpu_mem_max: Option<u64>,
    gpu_mem_alloc_sum: f64,
    gpu_mem_alloc_count: f64,
    gpu_mem_alloc_max: Option<u64>,
    mem_pressure_max: Option<i64>,
    swap_max: Option<u64>,
}

impl MinuteAggregator {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn add(&mut self, r: &Reading) -> Option<MinuteRow> {
        let id = (r.t / 60.0).floor() as i64;
        let mut done = None;
        if let Some(current) = self.minute {
            if id != current {
                if id > current {
                    done = self.finish();
                }
                *self = Self::default();
            }
        }
        self.minute = Some(id);
        self.seconds += 1;
        let w = r.minute_weight();
        self.cpu.add_average(r.cpu, r.cpu_max, w);
        self.gpu.add_average(r.gpu, r.gpu_max, w);
        self.cpu_temp.add_average(r.cpu_temp, r.cpu_temp_max, w);
        self.gpu_temp.add_average(r.gpu_temp, r.gpu_temp_max, w);
        self.power.add_average(r.power, r.power_max, w);
        if let (Some(used), Some(total)) = (r.mem_used, r.mem_total) {
            self.mem_sum += used as f64;
            self.mem_count += 1.0;
            self.mem_max = Some(max_u(self.mem_max, used));
            self.mem_total = Some(total);
        }
        if let Some(g) = r.gpu_mem {
            self.gpu_mem_sum += g as f64;
            self.gpu_mem_count += 1.0;
            let m = r.gpu_mem_max.unwrap_or(g).max(g);
            self.gpu_mem_max = Some(max_u(self.gpu_mem_max, m));
        }
        if let Some(g) = r.gpu_mem_alloc {
            self.gpu_mem_alloc_sum += g as f64;
            self.gpu_mem_alloc_count += 1.0;
            let m = r.gpu_mem_alloc_max.unwrap_or(g).max(g);
            self.gpu_mem_alloc_max = Some(max_u(self.gpu_mem_alloc_max, m));
        }
        if let Some(p) = r.mem_pressure {
            self.mem_pressure_max = Some(self.mem_pressure_max.map_or(p, |m| m.max(p)));
        }
        if let Some(w) = r.swap_used {
            self.swap_max = Some(max_u(self.swap_max, w));
        }
        done
    }
    fn finish(&self) -> Option<MinuteRow> {
        let minute = self.minute?;
        if self.seconds <= 0 {
            return None;
        }
        let mut row = MinuteRow::new(minute as f64 * 60.0, self.seconds.min(61));
        row.cpu = self.cpu.mean();
        row.cpu_max = self.cpu.max;
        row.gpu = self.gpu.mean();
        row.gpu_max = self.gpu.max;
        row.cpu_temp = self.cpu_temp.mean();
        row.cpu_temp_max = self.cpu_temp.max;
        row.gpu_temp = self.gpu_temp.mean();
        row.gpu_temp_max = self.gpu_temp.max;
        row.power = self.power.mean();
        row.power_max = self.power.max;
        if self.mem_count > 0.0 {
            row.mem_used = Some((self.mem_sum / self.mem_count) as u64);
            row.mem_used_max = self.mem_max;
            row.mem_total = self.mem_total;
        }
        if self.gpu_mem_count > 0.0 {
            if let Some(top) = self
                .gpu_mem_max
                .filter(|t| valid_bytes(Some(*t), row.mem_total))
            {
                row.gpu_mem = Some(((self.gpu_mem_sum / self.gpu_mem_count) as u64).min(top));
                row.gpu_mem_max = Some(top);
            }
        }
        if self.gpu_mem_alloc_count > 0.0 {
            if let Some(top) = self
                .gpu_mem_alloc_max
                .filter(|t| valid_bytes(Some(*t), row.mem_total))
            {
                row.gpu_mem_alloc =
                    Some(((self.gpu_mem_alloc_sum / self.gpu_mem_alloc_count) as u64).min(top));
                row.gpu_mem_alloc_max = Some(top);
            }
        }
        row.mem_pressure_max = self.mem_pressure_max;
        row.swap_used = self.swap_max;
        Some(row)
    }
}

/// Swift `MinuteLines.collect`: appends valid rows strictly newer than `after` to `result`, oldest
/// first, until it holds `limit` rows; true when at least one more such row was left out. Invalid or
/// torn lines are skipped. A file that starts at or before `after` is read from its end.
pub fn collect_minute_lines(
    data: &[u8],
    after: Option<f64>,
    limit: usize,
    result: &mut Vec<MinuteRow>,
) -> bool {
    let row = |start: usize, end: usize| -> Option<MinuteRow> {
        if end <= start {
            return None;
        }
        let r: MinuteRow = serde_json::from_slice(&data[start..end]).ok()?;
        r.validate().ok()?;
        Some(r)
    };
    let line_end = |from: usize| {
        data[from..]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(data.len(), |p| from + p)
    };
    let mut next = 0;
    let mut oldest = None;
    while next < data.len() && oldest.is_none() {
        let end = line_end(next);
        oldest = row(next, end);
        next = end + 1;
    }
    let Some(oldest) = oldest else { return false };
    if after.is_none_or(|a| oldest.t > a) {
        if result.len() >= limit {
            return true;
        }
        result.push(oldest);
        while next < data.len() {
            let end = line_end(next);
            let line = row(next, end);
            next = end + 1;
            let Some(line) = line else { continue };
            if after.is_some_and(|a| line.t <= a) {
                continue;
            }
            if result.len() >= limit {
                return true;
            }
            result.push(line);
        }
        return false;
    }
    let Some(after) = after else { return false };
    let mut newer = vec![]; // newest first
    let mut end = data.len();
    while end > 0 {
        let mut start = end;
        while start > 0 && data[start - 1] != b'\n' {
            start -= 1;
        }
        let line = row(start, end);
        end = if start > 0 { start - 1 } else { 0 };
        let Some(line) = line else { continue };
        if line.t <= after {
            break;
        }
        newer.push(line);
        if result.len() >= limit {
            return true;
        }
    }
    for line in newer.into_iter().rev() {
        if result.len() >= limit {
            return true;
        }
        result.push(line);
    }
    false
}

/// `yyyy-MM-dd` (UTC) of a Unix time.
pub fn utc_day(unix: f64) -> String {
    let days = (unix / 86400.0).floor() as i64;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Swift `MinuteStore`: one JSON-lines file per UTC day (`minutes-YYYY-MM-DD.jsonl`), 8 days.
#[derive(Debug)]
pub struct MinuteStore {
    pub directory: PathBuf,
    last_prune: String,
}

impl MinuteStore {
    pub const KEEP_DAYS: i64 = 8;
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        MinuteStore {
            directory: directory.into(),
            last_prune: String::new(),
        }
    }
    fn file_name(t: f64) -> String {
        format!("minutes-{}.jsonl", utc_day(t))
    }
    /// Appends one row (O_APPEND + fsync) and prunes old days once per day.
    pub fn append(&mut self, row: &MinuteRow) -> std::io::Result<()> {
        fs::create_dir_all(&self.directory)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.directory, fs::Permissions::from_mode(0o700))?;
        }
        let mut line = serde_json::to_vec(row).map_err(std::io::Error::other)?;
        line.push(b'\n');
        let mut o = OpenOptions::new();
        o.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        }
        let mut f = o.open(self.directory.join(Self::file_name(row.t)))?;
        f.write_all(&line)?;
        f.sync_all()?;
        let today = utc_day(row.t);
        if today != self.last_prune {
            self.last_prune = today;
            self.prune(row.t);
        }
        Ok(())
    }
    fn prune(&self, now: f64) {
        let cutoff = Self::file_name(now - Self::KEEP_DAYS as f64 * 86400.0);
        for name in Self::files(&self.directory) {
            if name < cutoff {
                let _ = fs::remove_file(self.directory.join(name));
            }
        }
    }
    fn files(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .map(|d| {
                d.filter_map(|e| e.ok()?.file_name().into_string().ok())
                    .filter(|n| n.starts_with("minutes-") && n.ends_with(".jsonl"))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }
    /// Rows strictly after `after` (oldest first), at most `limit`, and whether more exist.
    pub fn rows(&self, after: Option<f64>, limit: usize) -> (Vec<MinuteRow>, bool) {
        let first = after.map(Self::file_name);
        let mut result = vec![];
        for name in Self::files(&self.directory) {
            if first.as_ref().is_some_and(|f| name < *f) {
                continue;
            }
            let path = self.directory.join(&name);
            if fs::metadata(&path)
                .map(|m| m.len() > 16_000_000)
                .unwrap_or(true)
            {
                continue;
            }
            let Ok(data) = fs::read(&path) else { continue };
            if collect_minute_lines(&data, after, limit, &mut result) {
                return (result, true);
            }
        }
        (result, false)
    }
}

/// Swift `TrendRing`: ten-minute trends in 10 s points from completed 1 s readings.
#[derive(Debug, Clone, Default)]
pub struct TrendRing {
    bins: BTreeMap<i64, (TrendPoint, [Stat; 5])>,
    last_second: Option<f64>,
}

impl TrendRing {
    pub fn add(&mut self, r: &Reading) {
        if !r.t.is_finite() || r.t <= 0.0 {
            return;
        }
        if self.last_second.is_some_and(|l| r.t < l) {
            self.bins.clear();
        }
        if self.last_second == Some(r.t) {
            return;
        }
        self.last_second = Some(r.t);
        let id = (r.t / 10.0).floor() as i64;
        self.bins.retain(|k, _| *k >= id - 59 && *k <= id);
        let (p, s) = self
            .bins
            .entry(id)
            .or_insert_with(|| (TrendPoint::new(id as f64 * 10.0), [Stat::default(); 5]));
        p.seconds += 1;
        s[0].add(r.cpu, 1.0);
        s[1].add(r.gpu, 1.0);
        s[2].add(r.mem_used.map(|x| x as f64), 1.0);
        s[3].add(r.gpu_mem_alloc.map(|x| x as f64), 1.0);
        s[4].add(r.gpu_mem.map(|x| x as f64), 1.0);
        p.cpu = s[0].mean();
        p.cpu_peak = s[0].max;
        p.gpu = s[1].mean();
        p.gpu_peak = s[1].max;
        p.memory_used = s[2].mean().map(|x| x as u64);
        p.gpu_held = s[3].mean().map(|x| x as u64);
        p.gpu_active = s[4].mean().map(|x| x as u64);
    }
    pub fn points(&self) -> Vec<TrendPoint> {
        self.bins.values().map(|(p, _)| p.clone()).collect()
    }
}

/// Swift `HistoryEngine` minus disk sampling: feed it every collector sample; it answers the pull
/// API and writes minute rows. Disks come from the platform collector via [`set_disks`](Self::set_disks).
#[derive(Debug)]
pub struct ReadingsEngine {
    seconds: SecondAggregator,
    ring: ReadingRing,
    minutes: MinuteAggregator,
    trends: TrendRing,
    disks: Vec<DiskSpace>,
    disks_at: Option<f64>,
    pub store: MinuteStore,
}

impl ReadingsEngine {
    pub fn new(history_dir: impl Into<PathBuf>) -> Self {
        ReadingsEngine {
            seconds: SecondAggregator::new(),
            ring: ReadingRing::new(300),
            minutes: MinuteAggregator::new(),
            trends: TrendRing::default(),
            disks: vec![],
            disks_at: None,
            store: MinuteStore::new(history_dir),
        }
    }
    pub fn trends(&self) -> Vec<TrendPoint> {
        self.trends.points()
    }
    pub fn reset_trends(&mut self) {
        self.seconds = SecondAggregator::new();
        self.trends = TrendRing::default();
    }
    pub fn set_disks(&mut self, disks: Vec<DiskSpace>, measured_unix: f64) {
        self.disks = disks;
        self.disks_at = Some(measured_unix);
    }
    /// Returns the completed minute row when one was written.
    pub fn ingest(&mut self, sample: &Sample) -> Option<MinuteRow> {
        let reading = self.seconds.add(sample)?;
        let stored = self.ring.append(reading);
        self.trends.add(&stored);
        let mut row = self.minutes.add(&stored)?;
        row.disks = (!self.disks.is_empty()).then(|| self.disks.clone());
        let _ = self.store.append(&row);
        Some(row)
    }
    /// `samples` reply; a cursor from another session reads from the start and reports a gap.
    pub fn samples(
        &self,
        after: Option<&ReadingCursor>,
        session: &str,
        limit: usize,
        now_unix: f64,
    ) -> SamplesReply {
        let same = after.is_none_or(|a| a.session == session);
        let (readings, gap) = self
            .ring
            .since(if same { after.map(|a| a.seq) } else { None }, limit);
        SamplesReply {
            session: session.into(),
            observed_at: now_unix,
            oldest_seq: self.ring.oldest_seq(),
            newest_seq: self.ring.newest_seq(),
            gap: gap || !same,
            readings,
        }
    }
    pub fn minutes(&self, after: Option<f64>, limit: usize, now_unix: f64) -> MinutesReply {
        let (rows, more) = self.store.rows(after, limit);
        MinutesReply {
            observed_at: now_unix,
            rows,
            more,
        }
    }
    pub fn disks(&self, now_unix: f64) -> DisksReply {
        DisksReply {
            observed_at: now_unix,
            measured_at: self.disks_at,
            disks: self.disks.clone(),
        }
    }
}

#[cfg(test)]
mod percent_tests {
    use super::*;

    /// A GPU at 100 % for a whole second: the 1 s mean, the minute mean and the trend peak stay
    /// valid (the Mac 0.14 produced gpuPeak 100.00000000000001 and refused to share).
    #[test]
    fn full_load_means_stay_within_100() {
        let mut e = ReadingsEngine::new(
            std::env::temp_dir().join(format!("thermo-percent-{}", std::process::id())),
        );
        // Real 4 Hz intervals: this second's time-weighted mean of 100s is 100.00000000000001.
        let weights = [
            0.24975155037460228,
            0.2499832489655274,
            0.2489323378010303,
            0.24892346616616393,
            0.0024094966926731,
        ];
        let mut t = 1_800_000_000.0;
        for _ in 0..200 {
            for w in weights {
                let mut s = Sample::at(t);
                s.weight = Some(w);
                s.cpu = Some(100.0);
                s.gpu = Some(100.0);
                e.ingest(&s);
                t += w;
            }
        }
        for p in e.trends() {
            p.validate().unwrap();
        }
        let r = e.samples(None, "A1B2C3D4-E5F6-4711-8899-AABBCCDDEEFF", 600, t);
        assert!(!r.readings.is_empty());
        r.validate().unwrap();
        assert_eq!(percent(Some(100.00000000000001)), Some(100.0));
        assert_eq!(
            percent(Some(100.1)),
            Some(100.1),
            "a real excess is kept (and rejected)"
        );
    }
}

#[cfg(test)]
mod stat_clamp_tests {
    use super::*;

    /// Mac 0.15.1 (dca487b): every weighted mean stays within its inputs — CPU/GPU %, temperatures
    /// and power, in seconds, minute rows and trends. Jittered 4 Hz weights of a constant value
    /// must give exactly that value.
    #[test]
    fn constant_inputs_give_exactly_that_mean() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            0.248 + (seed % 4000) as f64 / 1e6
        };
        let mut outside = 0;
        for x in [100.0, 61.0, 126.7, 0.3, 59.43] {
            for _ in 0..2000 {
                let mut st = Stat::default();
                for _ in 0..4 {
                    st.add(Some(x), next());
                }
                let m = st.mean().unwrap();
                outside += (m != x) as u32;
                let mut avg = Stat::default();
                avg.add_average(Some(x), Some(x), next());
                avg.add_average(Some(x), Some(x), next());
                assert_eq!(avg.mean(), Some(x));
            }
        }
        assert_eq!(outside, 0);
        // Through the engine: seconds, minute rows and trends of temperatures and power.
        let dir = std::env::temp_dir().join(format!("thermo-stat-{}", std::process::id()));
        let mut e = ReadingsEngine::new(&dir);
        let mut t = 1_800_000_000.0;
        let mut rows = vec![];
        while t < 1_800_000_000.0 + 130.0 {
            let w = next();
            let mut s = Sample::at(t);
            s.weight = Some(w);
            s.gpu = Some(100.0);
            s.gpu_temp = Some(61.0);
            s.cpu_temp = Some(59.43);
            s.power = Some(126.7);
            if let Some(r) = e.ingest(&s) {
                rows.push(r);
            }
            t += w;
        }
        let r = e.samples(None, "A1B2C3D4-E5F6-4711-8899-AABBCCDDEEFF", 600, t);
        for x in &r.readings {
            assert_eq!(
                (x.gpu, x.gpu_temp, x.cpu_temp, x.power),
                (Some(100.0), Some(61.0), Some(59.43), Some(126.7))
            );
        }
        assert!(!rows.is_empty());
        for row in &rows {
            row.validate().unwrap();
            assert_eq!(
                (row.gpu, row.gpu_temp, row.power),
                (Some(100.0), Some(61.0), Some(126.7))
            );
        }
        for p in e.trends() {
            p.validate().unwrap();
            assert_eq!((p.gpu, p.gpu_peak), (Some(100.0), Some(100.0)));
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

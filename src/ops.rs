//! What the server is doing, for the people who run it (`/admin/ops`): what it answered in the last ten minutes,
//! five seconds to a slot, each surface's share of it, what the shield stopped, and the machine under it.
//!
//! All of it is in memory and none of it can be made to grow by a visitor: one ring of fixed size for everything,
//! one for each surface (surfaces are the builder's, their names never come from a request), one for the machine.
//! A restart begins the count again. Nothing here is read by anything that decides: the shield keeps its own
//! counts, and a wrong number on this page changes no answer.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Seconds to a slot, and how many are kept: ten minutes.
pub const SLOT_SECS: u64 = 5;
pub const SLOTS: usize = 120;
/// The slots in "the last minute".
const MINUTE: usize = (60 / SLOT_SECS) as usize;
/// Upper bounds of the response-time buckets, in milliseconds; one more bucket holds everything slower.
const EDGES: [u64; 11] = [1, 2, 5, 10, 20, 50, 100, 200, 500, 1000, 2000];
/// What "slower than every edge" is shown as.
const SLOWEST: u64 = 5000;
/// The two rows beside the surfaces: the back office's own requests, and programs calling the API.
pub const ADMIN: &str = "admin";
pub const API: &str = "api";

#[derive(Clone, Copy, Default)]
struct Slot {
    n: u32,
    c4: u32,
    c5: u32,
    stopped: u32,
    bytes: u64,
    micros: u64,
    hist: [u32; EDGES.len() + 1],
}

/// A surface's slot.
#[derive(Clone, Copy, Default)]
struct Lite {
    n: u32,
    c5: u32,
    micros: u64,
}

/// The machine's slot: this process's share of all cores in percent, and its memory in bytes.
#[derive(Clone, Copy, Default)]
struct Sample {
    cpu: f32,
    rss: u64,
}

/// The last `SLOTS` slots. `at` is the number of the newest one, counted from the start of the server.
struct Ring<T> {
    at: u64,
    slots: [T; SLOTS],
}

impl<T: Default + Copy> Ring<T> {
    fn new() -> Ring<T> {
        Ring { at: 0, slots: [T::default(); SLOTS] }
    }

    /// The slot numbered `now`, with every slot that went by unused since the last one emptied.
    fn slot(&mut self, now: u64) -> &mut T {
        if now > self.at {
            for i in 1..=(now - self.at).min(SLOTS as u64) {
                self.slots[((self.at + i) % SLOTS as u64) as usize] = T::default();
            }
            self.at = now;
        }
        &mut self.slots[(self.at % SLOTS as u64) as usize]
    }

    /// Every slot as of `now`, oldest first.
    fn series(&mut self, now: u64) -> Vec<T> {
        self.slot(now);
        (1..=SLOTS as u64).map(|i| self.slots[((self.at + i) % SLOTS as u64) as usize]).collect()
    }
}

#[derive(Clone, Default)]
struct Disk {
    total: Option<u64>,
    free: Option<u64>,
    /// What the data folder holds.
    data: u64,
}

struct State {
    all: Ring<Slot>,
    /// By surface name (`""`: the site), and `ADMIN` and `API`.
    ends: HashMap<String, Ring<Lite>>,
    /// The surfaces there are, as last told (`Ops::surfaces`).
    names: Vec<String>,
    /// What the shield stopped since the start, by kind.
    stops: HashMap<&'static str, u64>,
    requests: u64,
    bytes: u64,
    failed: u64,
    machine: Ring<Sample>,
    /// When this process's processor time was last read, and what it was, in seconds.
    cpu_at: Option<(Instant, f64)>,
    now: Machine,
    disk: Option<(Instant, Disk)>,
}

pub struct Ops {
    started: Instant,
    started_unix: u64,
    state: Mutex<State>,
}

impl Default for Ops {
    fn default() -> Self {
        let started_unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let state = State { all: Ring::new(), ends: HashMap::new(), names: vec![], stops: HashMap::new(), requests: 0, bytes: 0, failed: 0, machine: Ring::new(), cpu_at: None, now: Machine::default(), disk: None };
        Ops { started: Instant::now(), started_unix, state: Mutex::new(state) }
    }
}

/// Whose a request for `path` is: the back office's, a program's, or a surface's (its name; `""` is the site).
fn whose<'a>(names: &'a [String], path: &str) -> &'a str {
    let first = path.trim_start_matches('/').split('/').next().unwrap_or_default();
    match first {
        "admin" | "_hc" => ADMIN,
        "api" | "mcp" => API,
        _ => names.iter().find(|n| n.as_str() == first).map_or("", |n| n.as_str()),
    }
}

/// The response time below which `share` (0 to 1) of the requests in `hist` were answered, in milliseconds: the
/// upper edge of the bucket that share falls in.
fn percentile(hist: &[u32; EDGES.len() + 1], share: f64) -> u64 {
    let total: u64 = hist.iter().map(|n| *n as u64).sum();
    if total == 0 {
        return 0;
    }
    let need = ((total as f64) * share).ceil().max(1.0) as u64;
    let mut seen = 0;
    for (i, n) in hist.iter().enumerate() {
        seen += *n as u64;
        if seen >= need {
            return EDGES.get(i).copied().unwrap_or(SLOWEST);
        }
    }
    SLOWEST
}

impl Ops {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn slot_at(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.started).as_secs() / SLOT_SECS
    }

    /// One request answered: for `path`, with `status`, `bytes` of body (0 when it streams: `sent` adds those
    /// once they have gone), after `took`.
    pub fn record(&self, path: &str, status: u16, bytes: u64, took: Duration, now: Instant) {
        let at = self.slot_at(now);
        let micros = took.as_micros().min(u64::MAX as u128) as u64;
        let mut st = self.lock();
        let s = st.all.slot(at);
        s.n = s.n.saturating_add(1);
        s.c4 = s.c4.saturating_add((400..500).contains(&status) as u32);
        s.c5 = s.c5.saturating_add((status >= 500) as u32);
        s.bytes = s.bytes.saturating_add(bytes);
        s.micros = s.micros.saturating_add(micros);
        let bucket = EDGES.iter().position(|edge| micros <= edge * 1000).unwrap_or(EDGES.len());
        s.hist[bucket] = s.hist[bucket].saturating_add(1);
        st.requests += 1;
        st.bytes = st.bytes.saturating_add(bytes);
        st.failed += (status >= 500) as u64;
        let who = whose(&st.names, path).to_string();
        let e = st.ends.entry(who).or_insert_with(Ring::new).slot(at);
        e.n = e.n.saturating_add(1);
        e.c5 = e.c5.saturating_add((status >= 500) as u32);
        e.micros = e.micros.saturating_add(micros);
    }

    /// The bytes of a body that streamed, counted as they were sent, added once it is over.
    pub fn sent(&self, bytes: u64, now: Instant) {
        let at = self.slot_at(now);
        let mut st = self.lock();
        let s = st.all.slot(at);
        s.bytes = s.bytes.saturating_add(bytes);
        st.bytes = st.bytes.saturating_add(bytes);
    }

    /// One request the shield stopped, and why (its event kind).
    pub fn stopped(&self, kind: &'static str, now: Instant) {
        let at = self.slot_at(now);
        let mut st = self.lock();
        let s = st.all.slot(at);
        s.stopped = s.stopped.saturating_add(1);
        *st.stops.entry(kind).or_default() += 1;
    }

    /// The surfaces there are now: requests are counted for these, and the count of one that is gone is dropped.
    pub fn surfaces(&self, names: Vec<String>) {
        let mut st = self.lock();
        st.ends.retain(|k, _| k.is_empty() || k == ADMIN || k == API || names.contains(k));
        st.names = names;
    }

    /// Reads the machine and keeps it for the slot of `now`; the disk once a minute. Asks the system, so not
    /// for the async runtime's own threads.
    pub fn sample(&self, data_dir: &std::path::Path, now: Instant) {
        let m = machine();
        let disk = match self.lock().disk.as_ref() {
            Some((at, _)) if now.saturating_duration_since(*at) < Duration::from_secs(60) => None,
            _ => Some(disk(data_dir)),
        };
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let at = self.slot_at(now);
        let mut st = self.lock();
        let cpu = match (st.cpu_at, m.cpu_secs) {
            (Some((then, before)), Some(secs)) => {
                let elapsed = now.saturating_duration_since(then).as_secs_f64();
                if elapsed > 0.0 { ((secs - before).max(0.0) / elapsed / cores * 100.0).min(100.0) as f32 } else { 0.0 }
            }
            _ => 0.0,
        };
        if let Some(secs) = m.cpu_secs {
            st.cpu_at = Some((now, secs));
        }
        *st.machine.slot(at) = Sample { cpu, rss: m.rss.unwrap_or(0) };
        st.now = m;
        if let Some(d) = disk {
            st.disk = Some((now, d));
        }
    }

    /// Everything kept here, for the page: the last ten minutes slot by slot, the last minute summed, the totals
    /// since the start, each surface's count, and the machine.
    pub fn snapshot(&self, now: Instant) -> Value {
        let at = self.slot_at(now);
        let mut st = self.lock();
        let all = st.all.series(at);
        let minute = &all[SLOTS - MINUTE..];
        let mut hist = [0u32; EDGES.len() + 1];
        for s in minute {
            for (h, n) in hist.iter_mut().zip(s.hist) {
                *h += n;
            }
        }
        let sum = |f: &dyn Fn(&Slot) -> u64| minute.iter().map(f).sum::<u64>();
        let n = sum(&|s| s.n as u64);
        let ms = |micros: u64, n: u64| if n == 0 { 0.0 } else { (micros as f64 / n as f64 / 100.0).round() / 10.0 };
        let machine = st.machine.series(at);
        let names: Vec<String> = [String::new()].into_iter().chain(st.names.clone()).chain([ADMIN.to_string(), API.to_string()]).collect();
        let ends: Vec<Value> = names
            .iter()
            .map(|name| {
                let series = st.ends.get_mut(name).map(|r| r.series(at)).unwrap_or_else(|| vec![Lite::default(); SLOTS]);
                let last = &series[SLOTS - MINUTE..];
                let (n, c5, micros) = last.iter().fold((0u64, 0u64, 0u64), |a, s| (a.0 + s.n as u64, a.1 + s.c5 as u64, a.2 + s.micros));
                let seen = series.iter().any(|s| s.n > 0);
                // Down: most of what it was asked this minute failed. Uneasy: some did.
                let state = match (n, c5) {
                    _ if !seen => "idle",
                    (n, c5) if n >= 5 && c5 * 5 >= n => "down",
                    (_, c5) if c5 > 0 => "uneasy",
                    _ => "ok",
                };
                json!({ "name": name, "state": state, "minute": { "n": n, "failed": c5, "ms": ms(micros, n) }, "n": series.iter().map(|s| s.n).collect::<Vec<_>>() })
            })
            .collect();
        let disk = st.disk.as_ref().map(|(_, d)| d.clone()).unwrap_or_default();
        json!({
            "uptime": now.saturating_duration_since(self.started).as_secs(),
            "started": self.started_unix,
            "step": SLOT_SECS,
            "series": {
                "n": all.iter().map(|s| s.n).collect::<Vec<_>>(),
                "failed": all.iter().map(|s| s.c5).collect::<Vec<_>>(),
                "stopped": all.iter().map(|s| s.stopped).collect::<Vec<_>>(),
                "ms": all.iter().map(|s| ms(s.micros, s.n as u64)).collect::<Vec<_>>(),
                "cpu": machine.iter().map(|s| (s.cpu * 10.0).round() / 10.0).collect::<Vec<_>>(),
                "rss": machine.iter().map(|s| s.rss).collect::<Vec<_>>(),
            },
            "minute": { "n": n, "refused": sum(&|s| s.c4 as u64), "failed": sum(&|s| s.c5 as u64), "stopped": sum(&|s| s.stopped as u64), "bytes": sum(&|s| s.bytes),
                "ms": ms(sum(&|s| s.micros), n), "p50": percentile(&hist, 0.5), "p95": percentile(&hist, 0.95), "p99": percentile(&hist, 0.99) },
            "total": { "n": st.requests, "bytes": st.bytes, "failed": st.failed, "stopped": st.stops.values().sum::<u64>() },
            "stops": st.stops,
            "ends": ends,
            "machine": {
                "cores": std::thread::available_parallelism().map_or(1, |n| n.get()),
                "cpu": machine.last().map_or(0.0, |s| (s.cpu * 10.0).round() / 10.0),
                "rss": st.now.rss, "memory": st.now.mem_total, "memory_free": st.now.mem_free, "load": st.now.load,
                "disk": disk.total, "disk_free": disk.free, "data": disk.data,
                "os": std::env::consts::OS, "arch": std::env::consts::ARCH, "pid": std::process::id(), "version": env!("CARGO_PKG_VERSION"),
            },
        })
    }
}

/// The machine as it is now. Each part is `None` where this system does not say.
#[derive(Clone, Copy, Default)]
struct Machine {
    /// Processor time this process has used since it began, in seconds.
    cpu_secs: Option<f64>,
    rss: Option<u64>,
    mem_total: Option<u64>,
    mem_free: Option<u64>,
    load: Option<[f64; 3]>,
}

/// `h:mm:ss`, `m:ss.cc` or plain seconds, as seconds: how `ps` writes processor time, so only where `ps` is asked.
#[cfg(any(not(target_os = "linux"), test))]
fn clock(text: &str) -> Option<f64> {
    text.trim().split(':').try_fold(0.0, |all, part| Some(all * 60.0 + part.parse::<f64>().ok()?))
}

/// Linux says all of it in `/proc`: nothing is run.
#[cfg(target_os = "linux")]
fn machine() -> Machine {
    let read = |p: &str| std::fs::read_to_string(p).ok();
    // "<name>:   <n> kB" lines, in bytes.
    let kb = |text: &str, name: &str| text.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(':')?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()).map(|k| k * 1024);
    // After the command's name (which may hold spaces, hence the last `)`): the 12th and 13th fields are the time
    // spent in user and kernel mode, in ticks of a hundredth of a second.
    let cpu_secs = read("/proc/self/stat").and_then(|s| {
        let f: Vec<&str> = s.rsplit_once(") ")?.1.split(' ').collect();
        Some((f.get(11)?.parse::<f64>().ok()? + f.get(12)?.parse::<f64>().ok()?) / 100.0)
    });
    let status = read("/proc/self/status").unwrap_or_default();
    let meminfo = read("/proc/meminfo").unwrap_or_default();
    // In a container the machine's memory is not what this may use: the group's limit is, when it has one.
    let limit = read("/sys/fs/cgroup/memory.max").and_then(|s| s.trim().parse::<u64>().ok());
    let total = kb(&meminfo, "MemTotal").map(|t| limit.map_or(t, |l| l.min(t)));
    let load = read("/proc/loadavg").and_then(|s| {
        let mut f = s.split(' ').map(|x| x.parse::<f64>().ok());
        Some([f.next()??, f.next()??, f.next()??])
    });
    Machine { cpu_secs, rss: kb(&status, "VmRSS"), mem_total: total, mem_free: kb(&meminfo, "MemAvailable"), load }
}

/// Elsewhere (a Mac someone develops on): what `ps` and `sysctl` say, when they are there.
#[cfg(not(target_os = "linux"))]
fn machine() -> Machine {
    let run = |cmd: &str, args: &[&str]| std::process::Command::new(cmd).args(args).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let ps = run("ps", &["-o", "rss=,time=", "-p", &std::process::id().to_string()]).unwrap_or_default();
    let mut ps = ps.split_whitespace();
    let rss = ps.next().and_then(|k| k.parse::<u64>().ok()).map(|k| k * 1024);
    let cpu_secs = ps.next().and_then(clock);
    let sys = run("sysctl", &["-n", "vm.loadavg", "hw.memsize"]).unwrap_or_default();
    let mut lines = sys.lines();
    let load = lines.next().and_then(|l| {
        let mut f = l.split_whitespace().filter_map(|x| x.parse::<f64>().ok());
        Some([f.next()?, f.next()?, f.next()?])
    });
    Machine { cpu_secs, rss, mem_total: lines.next().and_then(|l| l.trim().parse().ok()), mem_free: None, load }
}

/// The disk the data folder is on (what `df` says, where there is one) and what the folder holds.
// ponytail: walks the whole data folder once a minute, 200,000 files at most (what is past that is not counted).
// Keep a running total as files are written if a data folder outgrows that.
fn disk(data_dir: &std::path::Path) -> Disk {
    let df = std::process::Command::new("df").arg("-Pk").arg(data_dir).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    // "Filesystem 1024-blocks Used Available Capacity Mounted on", then the one line asked for.
    let f: Vec<u64> = df.lines().nth(1).map(|l| l.split_whitespace().skip(1).take(3).filter_map(|x| x.parse::<u64>().ok()).collect()).unwrap_or_default();
    let (mut data, mut left, mut dirs) = (0u64, 200_000u32, vec![data_dir.to_path_buf()]);
    while let (Some(dir), true) = (dirs.pop(), left > 0) {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if left == 0 {
                break;
            }
            left -= 1;
            // Not followed: a link out of the folder is not the folder's.
            match entry.metadata() {
                Ok(m) if m.is_dir() => dirs.push(entry.path()),
                Ok(m) if m.is_file() => data += m.len(),
                _ => {}
            }
        }
    }
    Disk { total: f.first().map(|k| k * 1024), free: f.get(2).map(|k| k * 1024), data }
}

/// Samples the machine every slot and learns the surfaces' names every half minute, for as long as the server
/// runs.
pub async fn run(app: crate::Shared) {
    let mut tick = tokio::time::interval(Duration::from_secs(SLOT_SECS));
    let mut n = 0u32;
    loop {
        tick.tick().await;
        let (a, names) = (app.clone(), n.is_multiple_of(6));
        n = n.wrapping_add(1);
        let _ = tokio::task::spawn_blocking(move || {
            if names {
                a.ops.surfaces(a.systems().iter().flat_map(|s| crate::ends::load(&s.read(), false)).map(|e| e.name).collect());
            }
            a.ops.sample(&a.data_dir, Instant::now());
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ring_forgets_what_is_older_than_its_length() {
        let mut r: Ring<Lite> = Ring::new();
        r.slot(3).n = 7;
        assert_eq!(r.series(3).last().unwrap().n, 7);
        assert_eq!(r.series(4)[SLOTS - 2].n, 7, "one slot later it is the one before the newest");
        assert!(r.series(3 + SLOTS as u64).iter().all(|s| s.n == 0), "a whole ring later it is gone");
        r.slot(10_000).n = 1;
        assert_eq!(r.series(10_000).iter().map(|s| s.n).sum::<u32>(), 1, "a long silence empties every slot once");
    }

    #[test]
    fn requests_are_counted_for_the_surface_they_are_for() {
        let ops = Ops::default();
        ops.surfaces(vec!["shop".into()]);
        let now = ops.started + Duration::from_secs(1);
        ops.record("/shop/cart", 200, 100, Duration::from_millis(3), now);
        ops.record("/shop/fn/pay", 500, 0, Duration::from_millis(40), now);
        ops.record("/about", 404, 10, Duration::from_millis(1), now);
        ops.record("/admin/settings", 200, 10, Duration::from_millis(1), now);
        ops.record("/api/v1/content/posts", 200, 10, Duration::from_millis(1), now);
        ops.record("/shopping", 200, 10, Duration::from_millis(1), now);
        ops.stopped("probe", now);
        let s = ops.snapshot(now);
        let end = |name: &str| s["ends"].as_array().unwrap().iter().find(|e| e["name"] == name).unwrap().clone();
        assert_eq!((end("shop")["minute"]["n"].as_u64(), end("shop")["minute"]["failed"].as_u64()), (Some(2), Some(1)));
        assert_eq!(end("shop")["state"], "uneasy");
        assert_eq!(end("")["minute"]["n"], 2, "a page of the site, and a path that only begins like a surface's name");
        assert_eq!((end(ADMIN)["minute"]["n"].as_u64(), end(API)["minute"]["n"].as_u64()), (Some(1), Some(1)));
        assert_eq!((s["minute"]["n"].as_u64(), s["minute"]["refused"].as_u64(), s["minute"]["failed"].as_u64(), s["minute"]["stopped"].as_u64()), (Some(6), Some(1), Some(1), Some(1)));
        assert_eq!(s["stops"]["probe"], 1);
        // Four of six within a millisecond, the slowest took 40.
        assert_eq!((s["minute"]["p50"].as_u64(), s["minute"]["p99"].as_u64()), (Some(1), Some(50)));
        // A surface that is gone takes its count with it; eleven minutes on, the last minute is empty.
        ops.surfaces(vec![]);
        let later = ops.snapshot(now + Duration::from_secs(660));
        assert!(later["ends"].as_array().unwrap().iter().all(|e| e["name"] != "shop"));
        assert_eq!((later["minute"]["n"].as_u64(), later["total"]["n"].as_u64()), (Some(0), Some(6)));
    }

    #[test]
    fn a_clock_reads_as_seconds() {
        assert_eq!(clock("0:01.50"), Some(1.5));
        assert_eq!(clock("1:02:03"), Some(3723.0));
        assert_eq!(clock("x"), None);
    }
}

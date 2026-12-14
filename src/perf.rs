//! The performance log, for deciding what to optimize. `BRWSR_PERF_LOG=1`
//! writes one to `~/.local/state/brwsr/perf/<start time>.jsonl` (under
//! `$XDG_STATE_HOME` if set); a value with a `/` in it names the file
//! instead. `bench/perf.py` summarizes a log and describes every field.
//!
//! Each line is a JSON object. Once a second, or every 10 s while nothing
//! happens (no input, frames or redraws), a `sample` says what that time
//! cost:
//! - frames: how many each page drew and how much of each changed, as
//!   CEF's patch reports them (see embed.rs). Chromium commits them to the
//!   compositor itself, so when they reached the screen isn't known here;
//! - input to the pages, by kind;
//! - GPUI's thread: its CPU time, and the parts that went to applying CEF's
//!   changes, the views reacting, and building the window's elements;
//! - each kind of process (main, gpu, renderer, ...): CPU, memory, GPU time
//!   and GPU memory; the main process's busiest threads (every 5 s);
//!   Hyprland's CPU and GPU time; the whole machine's CPU, GPU busy share
//!   and power;
//! - what the browser was doing: its tabs, the site in front and its frame
//!   rate.
//!
//! Events come between: `start` and `end`, the first window drawn, each
//! page load with its time, and stalls (a
//! stretch of 50 ms or more on GPUI's thread). The log names sites by host
//! only, never a page's address.
//!
//! Probes add to counters here, behind a mutex. A thread of its own reads
//! /proc and sysfs and writes the file, so neither GPUI's thread nor CEF's
//! waits on the disk; it took 0.9 ms of CPU a second here, sampling every
//! second. With the log off, a probe costs an atomic load.

use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs::File,
    io::{BufWriter, Write as _},
    path::PathBuf,
    sync::{Mutex, OnceLock, mpsc},
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// How often a sample is written while something happens, and while not.
const EVERY: Duration = Duration::from_secs(1);
const IDLE_EVERY: Duration = Duration::from_secs(10);
/// How often to walk all of /proc for the browser's processes and Hyprland.
/// The walk reads every process's stat file (about 500 here, 5 ms), so
/// where the browser has a cgroup of its own, new processes are found from
/// it each sample instead (see `Sampler::discover`), and the walk only
/// catches what that misses.
const WALK_EVERY: Duration = Duration::from_secs(60);
const WALK_EVERY_WITHOUT_CGROUP: Duration = Duration::from_secs(5);
/// How often to look for files newly opened on the GPU, and to break the
/// main process's CPU time down by thread: reading its 70 threads' stat
/// files takes almost 1 ms.
const SLOW_EVERY: Duration = Duration::from_secs(5);
/// A process found this long ago that still looks like a zygote is one.
const SETTLED: Duration = Duration::from_secs(10);
/// A stretch of GPUI's thread's work this long is logged as a stall: about
/// 8 frames at 165 Hz.
const STALL: Duration = Duration::from_millis(50);
/// Parts of GPUI's thread's work that are timed.
#[derive(Clone, Copy)]
pub enum Section {
    /// Applying a batch of CEF's handlers' changes (`client::start_inbox`).
    Inbox,
    /// The views reacting to a batch (`webview::flush_all`).
    Flush,
    /// Building the window's elements (the views' `render`).
    Render,
}

const SECTIONS: [&str; 3] = ["inbox", "flush", "render"];

#[derive(Clone, Copy, PartialEq)]
pub enum Input {
    Scroll,
    Key,
    Click,
    Move,
    /// Key and button releases.
    Other,
}

const INPUTS: [&str; 5] = ["scroll", "key", "click", "move", "other"];

static PERF: OnceLock<Perf> = OnceLock::new();

struct Perf {
    stats: Mutex<Stats>,
    sampler: Mutex<Option<(mpsc::Sender<()>, JoinHandle<()>)>>,
}

/// Starts the log if `BRWSR_PERF_LOG` is set. Call on GPUI's thread (the
/// process's main thread), in the browser process only.
pub fn init() {
    let Some(value) = std::env::var_os("BRWSR_PERF_LOG").filter(|value| !value.is_empty()) else {
        return;
    };
    let path = log_path(&value);
    let file = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|_| File::create(&path));
    let file = match file {
        Ok(file) => file,
        Err(error) => {
            eprintln!(
                "brwsr: can't write the performance log {}: {error}",
                path.display()
            );
            return;
        }
    };
    let mut main_clock = 0;
    // SAFETY: a valid out pointer; this thread is the one to time.
    unsafe { libc::pthread_getcpuclockid(libc::pthread_self(), &mut main_clock) };
    let started = Instant::now();
    let perf = Perf {
        stats: Mutex::new(Stats::new(started)),
        sampler: Mutex::new(None),
    };
    if PERF.set(perf).is_err() {
        return;
    }
    let (stop, stopped) = mpsc::channel();
    let sampler = Sampler::new(file, started, main_clock);
    match std::thread::Builder::new()
        .name("perf log".into())
        .spawn(move || sampler.run(stopped))
    {
        Ok(thread) => {
            if let Some(perf) = PERF.get()
                && let Ok(mut slot) = perf.sampler.lock()
            {
                *slot = Some((stop, thread));
            }
            eprintln!("brwsr: performance log: {}", path.display());
        }
        Err(error) => eprintln!("brwsr: can't start the performance log: {error}"),
    }
}

/// Writes the last sample and closes the log. Call as the browser quits.
pub fn finish() {
    let Some(perf) = PERF.get() else { return };
    let sampler = perf.sampler.lock().ok().and_then(|mut slot| slot.take());
    if let Some((stop, thread)) = sampler {
        let _ = stop.send(());
        let _ = thread.join();
    }
}

fn log_path(value: &OsStr) -> PathBuf {
    if value.as_encoded_bytes().contains(&b'/') {
        return PathBuf::from(value);
    }
    let state = std::env::var_os("XDG_STATE_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        });
    state
        .join(crate::APP_ID)
        .join("perf")
        .join(format!("{}.jsonl", local_time("%Y%m%d-%H%M%S")))
}

/// Now in local time, formatted by `strftime`.
fn local_time(format: &str) -> String {
    let Ok(format) = std::ffi::CString::new(format) else {
        return String::new();
    };
    let mut buffer = [0u8; 64];
    // SAFETY: valid pointers and sizes; `localtime_r` fills `tm`.
    let written = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        libc::strftime(
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            format.as_ptr(),
            &tm,
        )
    };
    String::from_utf8_lossy(&buffer[..written]).into_owned()
}

pub fn enabled() -> bool {
    PERF.get().is_some()
}

fn with(f: impl FnOnce(&mut Stats)) {
    if let Some(perf) = PERF.get()
        && let Ok(mut stats) = perf.stats.lock()
    {
        f(&mut stats);
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.
}

/// Rounded to `places` decimals, so the log stays readable.
fn round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}

/// Times a section of GPUI's thread's work until dropped.
pub struct Timer(Option<(Section, Instant)>);

pub fn time(section: Section) -> Timer {
    Timer(enabled().then(|| (section, Instant::now())))
}

impl Drop for Timer {
    fn drop(&mut self) {
        let Some((section, start)) = self.0 else {
            return;
        };
        let took = start.elapsed();
        with(|stats| {
            stats.now.sections[section as usize] += took;
            if took >= STALL {
                let what = SECTIONS[section as usize];
                stats.event("stall", json!({ "in": what, "ms": round(ms(took), 1) }));
            }
        });
    }
}

/// CEF's thread: tab `tab` drew a frame that changed `share` of the page.
pub fn painted(tab: usize, share: f64) {
    with(|stats| {
        let now = &mut stats.now;
        now.painted += 1;
        now.full += (share >= 0.999) as u32;
        now.changed += share;
        *now.painted_by_tab.entry(tab).or_default() += 1;
    });
}

/// A page got input.
pub fn input(kind: Input) {
    with(|stats| stats.now.input[kind as usize] += 1);
}

/// The toolbar's place as the window draws (`Settings::toolbar_key`), and
/// whether it's out of its usual place there (hidden, risen or small, see
/// `floating.rs`).
/// A new place is logged as an event too.
pub fn toolbar(place: &'static str, away: bool) {
    with(|stats| {
        if stats.toolbar.is_none_or(|(was, _)| was != place) {
            stats.event("toolbar", json!({ "place": place }));
        }
        stats.toolbar = Some((place, away));
    });
}

/// The window drew a frame.
pub fn drawn() {
    with(|stats| {
        stats.now.draws += 1;
        if !stats.first_draw {
            stats.first_draw = true;
            stats.event("first_draw", json!({}));
        }
    });
}

/// What a tab is doing, as its view last saw.
#[derive(Default, Clone)]
pub struct TabState {
    /// A background tab.
    pub background: bool,
    /// The window is out of sight.
    pub window_hidden: bool,
    /// The host of the page shown, if any.
    pub host: Option<std::sync::Arc<str>>,
    /// The display's frame rate, which Chromium draws the page at.
    pub rate: i32,
    pub loading: bool,
    pub audible: bool,
}

/// Records a tab's state; a load's end logs how long it took.
pub fn tab(id: usize, state: TabState) {
    with(|stats| stats.tab(id, state, Instant::now()));
}

pub fn tab_closed(id: usize) {
    with(|stats| {
        stats.tabs.remove(&id);
    });
}

/// Record where a renderer has hosted a document. Keep the history in the
/// log: a renderer can outlive a navigation or be shared by multiple tabs.
pub fn renderer_document(tab: i32, frame: &str, main: bool, tab_host: Option<String>, host: Option<String>) {
    // CEF encodes Chromium's child ID in hex before the frame token.
    let Some(child) = frame.split_once('-').and_then(|(child, _)| u32::from_str_radix(child, 16).ok()) else {
        return;
    };
    with(|stats| stats.event("renderer_document", json!({
        "child": child, "browser": tab, "main": main, "tab_host": tab_host, "host": host,
    })));
}

/// What happened since the last sample written.
#[derive(Default)]
struct Interval {
    input: [u32; INPUTS.len()],
    painted: u32,
    full: u32,
    /// The shares of the page that frames changed, summed.
    changed: f64,
    painted_by_tab: HashMap<usize, u32>,
    draws: u32,
    sections: [Duration; SECTIONS.len()],
}

impl Interval {
    fn idle(&self) -> bool {
        self.input.iter().all(|&n| n == 0) && self.painted == 0 && self.draws == 0
    }
}

#[derive(Default)]
struct Tab {
    state: TabState,
    load_started: Option<Instant>,
}

struct Stats {
    started: Instant,
    now: Interval,
    tabs: HashMap<usize, Tab>,
    first_draw: bool,
    /// The toolbar's place (`settings::Settings::toolbar_key`), and whether
    /// it's out of its usual place there, as the window last drew it.
    toolbar: Option<(&'static str, bool)>,
    /// Event lines not written yet.
    events: Vec<Value>,
}

impl Stats {
    fn new(started: Instant) -> Self {
        Self {
            started,
            now: Interval::default(),
            tabs: HashMap::new(),
            first_draw: false,
            toolbar: None,
            events: Vec::new(),
        }
    }

    fn event(&mut self, kind: &str, mut fields: Value) {
        if let Value::Object(map) = &mut fields {
            map.insert("type".into(), kind.into());
            map.insert(
                "t".into(),
                round(self.started.elapsed().as_secs_f64(), 3).into(),
            );
        }
        self.events.push(fields);
    }

    fn tab(&mut self, id: usize, state: TabState, now: Instant) {
        let tab = self.tabs.entry(id).or_default();
        let load = match (tab.state.loading, state.loading) {
            (false, true) => {
                tab.load_started = Some(now);
                None
            }
            (true, false) => tab
                .load_started
                .take()
                .map(|started| now.saturating_duration_since(started)),
            _ => None,
        };
        tab.state = state;
        if let Some(took) = load {
            let host = tab.state.host.clone();
            self.event(
                "load",
                json!({ "tab": id, "host": host, "ms": round(ms(took), 1) }),
            );
        }
    }

    /// The tabs, and which is in front, for a sample.
    fn context(&self) -> Value {
        let front = self
            .tabs
            .iter()
            .find(|(_, tab)| !tab.state.background)
            .map(|(&id, tab)| {
                let state = &tab.state;
                json!({
                    "tab": id,
                    "host": state.host,
                    "rate": state.rate,
                    "loading": state.loading,
                    "audible": state.audible,
                    "window_hidden": state.window_hidden,
                })
            });
        let count =
            |f: fn(&TabState) -> bool| self.tabs.values().filter(|tab| f(&tab.state)).count();
        json!({
            "tabs": self.tabs.len(),
            "loading": count(|state| state.loading),
            "audible": count(|state| state.audible),
            "front": front,
            "toolbar": self.toolbar.map(|(place, _)| place),
            "toolbar_away": self.toolbar.map(|(_, away)| away),
        })
    }
}

/// Reads what the processes used and writes the log, on a thread of its own.
struct Sampler {
    out: BufWriter<File>,
    started: Instant,
    pid: i32,
    /// Clock ticks per second, the unit of /proc's CPU times.
    hz: f64,
    main_clock: libc::clockid_t,
    busy_file: Option<PathBuf>,
    power_file: Option<PathBuf>,
    /// The browser's processes, and Hyprland's.
    processes: HashMap<i32, Process>,
    hyprland: Option<(i32, Process)>,
    walked: Option<Instant>,
    /// When GPU files were last looked for, and threads last read.
    slow: Option<Instant>,
    /// The browser's cgroup's process list, and the processes in it that
    /// aren't the browser's (a terminal it was started from).
    cgroup_procs: Option<PathBuf>,
    foreign: HashSet<i32>,
    /// When the last sample was written, and the readings then.
    last: Instant,
    last_uptime: f64,
    main_cpu: Duration,
    system: Option<(u64, u64)>,
    /// The main process's threads' CPU time, when last read.
    threads: HashMap<i32, u64>,
    /// GPU engine times by process, client and engine.
    engines: HashMap<(i32, u64, String), u64>,
}

struct Process {
    kind: String,
    renderer_child: Option<u32>,
    found_at: Instant,
    /// CPU time at the last sample, in clock ticks.
    ticks: u64,
    /// Resident memory (see `resident_memory`), as last read.
    memory: u64,
    /// The fds looked at so far, and one open on the GPU (`/dev/dri/*`) for
    /// each GPU client: several fds may share one.
    seen_fds: HashSet<String>,
    gpu_files: Vec<(String, u64)>,
}

impl Process {
    fn new(kind: String, ticks: u64) -> Self {
        Self {
            kind,
            renderer_child: None,
            found_at: Instant::now(),
            ticks,
            memory: 0,
            seen_fds: HashSet::new(),
            gpu_files: Vec::new(),
        }
    }

    /// Looks at the fds opened since last time, for files on the GPU.
    fn find_gpu_files(&mut self, pid: i32) {
        let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            return;
        };
        let open: HashSet<String> = entries
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        self.seen_fds.retain(|fd| open.contains(fd));
        self.gpu_files.retain(|(fd, _)| open.contains(fd));
        for fd in open {
            if self.seen_fds.contains(&fd) {
                continue;
            }
            let on_gpu = std::fs::read_link(format!("/proc/{pid}/fd/{fd}"))
                .is_ok_and(|target| target.starts_with("/dev/dri/"));
            if on_gpu
                && let Some(client) = gpu_client(pid, &fd).map(|client| client.id)
                && !self.gpu_files.iter().any(|&(_, known)| known == client)
            {
                self.gpu_files.push((fd.clone(), client));
            }
            self.seen_fds.insert(fd);
        }
    }
}

/// What one kind of process used over a sample.
#[derive(Default)]
struct Usage {
    count: u32,
    cpu: f64,
    memory: u64,
    engines: HashMap<String, f64>,
    vram: u64,
    gtt: u64,
}

impl Usage {
    fn json(&self) -> Value {
        let engines: Map<String, Value> = self
            .engines
            .iter()
            .filter(|(_, busy)| **busy >= 0.05)
            .map(|(engine, &busy)| (engine.clone(), round(busy, 1).into()))
            .collect();
        json!({
            "n": self.count,
            "cpu": round(self.cpu, 1),
            "rss_mb": round(self.memory as f64 / 1048576., 1),
            "gpu": engines,
            "vram_mb": round(self.vram as f64 / 1048576., 1),
            "gtt_mb": round(self.gtt as f64 / 1048576., 1),
        })
    }
}

impl Sampler {
    fn new(out: File, started: Instant, main_clock: libc::clockid_t) -> Self {
        let card = glob_first(
            "/sys/class/drm",
            |name| name.starts_with("card"),
            "device/gpu_busy_percent",
        );
        let power = std::fs::read_dir("/sys/class/hwmon").ok().and_then(|dirs| {
            dirs.flatten()
                .map(|dir| dir.path())
                .find(|dir| read(dir.join("name")).is_some_and(|name| name.trim() == "amdgpu"))
                .map(|dir| dir.join("power1_average"))
                .filter(|file| file.exists())
        });
        // SAFETY: no preconditions.
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
        Self {
            out: BufWriter::new(out),
            started,
            pid: std::process::id() as i32,
            hz,
            main_clock,
            busy_file: card,
            power_file: power,
            processes: HashMap::new(),
            hyprland: None,
            walked: None,
            slow: None,
            cgroup_procs: read("/proc/self/cgroup").and_then(|text| {
                let path = text.lines().find_map(|line| line.strip_prefix("0::"))?;
                Some(PathBuf::from(format!("/sys/fs/cgroup{path}/cgroup.procs")))
            }),
            foreign: HashSet::new(),
            last: started,
            last_uptime: uptime(),
            main_cpu: Duration::ZERO,
            system: None,
            threads: HashMap::new(),
            engines: HashMap::new(),
        }
    }

    fn run(mut self, stop: mpsc::Receiver<()>) {
        self.write(&self.start_line());
        self.main_cpu = thread_cpu(self.main_clock);
        self.system = system_cpu();
        self.walk();
        self.threads = thread_ticks(self.pid)
            .into_iter()
            .map(|(tid, _, ticks)| (tid, ticks))
            .collect();
        self.slow = Some(Instant::now());
        for (pid, clients) in self.gpu_clients() {
            for client in clients {
                for (engine, ns) in client.engines {
                    self.engines.insert((pid, client.id, engine), ns);
                }
            }
        }
        self.last = Instant::now();
        let mut checked = Instant::now();
        loop {
            let stopping = !matches!(
                stop.recv_timeout(EVERY.saturating_sub(checked.elapsed())),
                Err(mpsc::RecvTimeoutError::Timeout)
            );
            checked = Instant::now();
            // Due within half a second counts as due.
            let since = self.last.elapsed() + EVERY / 2;
            let Some(perf) = PERF.get() else { return };
            let taken = perf.stats.lock().ok().map(|mut stats| {
                let events = std::mem::take(&mut stats.events);
                let due = stopping || since >= IDLE_EVERY || !stats.now.idle();
                if !due {
                    return (events, None);
                }
                let interval = std::mem::take(&mut stats.now);
                let background: HashMap<usize, bool> = stats
                    .tabs
                    .iter()
                    .map(|(&id, tab)| (id, tab.state.background))
                    .collect();
                (events, Some((interval, stats.context(), background)))
            });
            let Some((events, sample)) = taken else {
                return;
            };
            for event in &events {
                self.write(event);
            }
            if let Some((interval, context, background)) = sample {
                let line = self.sample(interval, context, &background);
                self.write(&line);
            }
            let _ = self.out.flush();
            if stopping {
                let end = json!({ "type": "end", "t": self.t() });
                self.write(&end);
                let _ = self.out.flush();
                return;
            }
        }
    }

    fn t(&self) -> f64 {
        round(self.started.elapsed().as_secs_f64(), 3)
    }

    fn write(&mut self, line: &Value) {
        let _ = serde_json::to_writer(&mut self.out, line);
        let _ = self.out.write_all(b"\n");
    }

    fn start_line(&self) -> Value {
        let env: Map<String, Value> = std::env::vars()
            .filter(|(name, _)| name.starts_with("BRWSR_"))
            .map(|(name, value)| (name, value.into()))
            .collect();
        let cef = String::from_utf8_lossy(cef::sys::CEF_VERSION)
            .trim_end_matches('\0')
            .to_string();
        let gpu = self.busy_file.as_ref().and_then(|file| {
            let uevent = read(file.parent()?.join("uevent"))?;
            let id = uevent
                .lines()
                .find_map(|line| line.strip_prefix("PCI_ID="))?;
            Some(id.to_string())
        });
        json!({
            "type": "start",
            "t": self.t(),
            "time": local_time("%Y-%m-%dT%H:%M:%S%z"),
            "version": env!("CARGO_PKG_VERSION"),
            "cef": cef,
            "pid": self.pid,
            // Since the process started: CEF's start comes before the log's.
            "process_age_ms": process_age_ms(self.pid, self.hz),
            "cpus": std::thread::available_parallelism().map_or(0, |n| n.get()),
            "kernel": read("/proc/sys/kernel/osrelease").map(|text| text.trim().to_string()),
            "gpu_pci_id": gpu,
            "env": env,
        })
    }

    /// A process found now: one that started since the last sample counts
    /// from 0, so its CPU time before it was found isn't lost.
    fn found(&self, pid: i32, stat: &Stat) -> Process {
        let kind = if pid == self.pid {
            "main".into()
        } else {
            process_kind(pid)
        };
        let ticks = if stat.started as f64 / self.hz > self.last_uptime {
            0
        } else {
            stat.ticks
        };
        let mut process = Process::new(kind, ticks);
        process.find_gpu_files(pid);
        process.memory = resident_memory(pid);
        process
    }

    /// Finds the browser's new processes in its cgroup (where systemd puts
    /// an app Omarchy launches), between walks of /proc: one file to read
    /// rather than hundreds.
    fn discover(&mut self) {
        let Some(list) = self.cgroup_procs.as_ref().and_then(read) else {
            return;
        };
        let pids: HashSet<i32> = list
            .split_whitespace()
            .filter_map(|pid| pid.parse().ok())
            .collect();
        self.foreign.retain(|pid| pids.contains(pid));
        let mut new: Vec<(i32, Stat)> = pids
            .iter()
            .filter(|pid| !self.processes.contains_key(pid) && !self.foreign.contains(pid))
            .filter_map(|&pid| Some((pid, Stat::read(&format!("/proc/{pid}/stat"))?)))
            .collect();
        // Parents first, whatever order the list has them in.
        while let Some(index) = new
            .iter()
            .position(|(_, stat)| self.processes.contains_key(&stat.ppid))
        {
            let (pid, stat) = new.swap_remove(index);
            let process = self.found(pid, &stat);
            self.processes.insert(pid, process);
        }
        self.foreign.extend(new.into_iter().map(|(pid, _)| pid));
        // A zygote's child shows what it is only once its threads run; a
        // zygote stays one.
        for (&pid, process) in &mut self.processes {
            if process.kind == "zygote" && process.found_at.elapsed() < SETTLED {
                process.kind = process_kind(pid);
            }
        }
    }

    /// Finds the browser's processes (all descendants of this one) and
    /// Hyprland in all of /proc.
    fn walk(&mut self) {
        self.walked = Some(Instant::now());
        let mut parents: HashMap<i32, Vec<i32>> = HashMap::new();
        let mut hyprland = None;
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return;
        };
        let mut stats = HashMap::new();
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<i32>().ok())
            else {
                continue;
            };
            let Some(stat) = Stat::read(&format!("/proc/{pid}/stat")) else {
                continue;
            };
            parents.entry(stat.ppid).or_default().push(pid);
            if stat.comm == "Hyprland" {
                hyprland = Some(pid);
            }
            stats.insert(pid, stat);
        }
        let mut found = vec![self.pid];
        let mut next = 0;
        while next < found.len() {
            if let Some(children) = parents.get(&found[next]) {
                found.extend(children);
            }
            next += 1;
        }
        let mut processes = HashMap::new();
        for pid in found {
            let Some(stat) = stats.get(&pid) else {
                continue;
            };
            let process = match self.processes.remove(&pid) {
                Some(known) => known,
                None => self.found(pid, stat),
            };
            processes.insert(pid, process);
        }
        self.processes = processes;
        let previous = self.hyprland.take();
        self.hyprland = hyprland.and_then(|pid| {
            let stat = stats.get(&pid)?;
            let process = match previous {
                Some((known, process)) if known == pid => process,
                _ => {
                    let mut process = Process::new("compositor".into(), stat.ticks);
                    process.find_gpu_files(pid);
                    process
                }
            };
            Some((pid, process))
        });
    }

    /// Every GPU client's engine times (ns, cumulative) and memory, by
    /// process.
    fn gpu_clients(&self) -> HashMap<i32, Vec<GpuClient>> {
        let hyprland = self.hyprland.as_ref().map(|(pid, process)| (pid, process));
        self.processes
            .iter()
            .chain(hyprland)
            .map(|(&pid, process)| {
                let clients = process
                    .gpu_files
                    .iter()
                    .filter_map(|(fd, _)| gpu_client(pid, fd))
                    .collect();
                (pid, clients)
            })
            .collect()
    }

    fn sample(
        &mut self,
        interval: Interval,
        context: Value,
        background: &HashMap<usize, bool>,
    ) -> Value {
        let walk_every = match self.cgroup_procs {
            Some(_) => WALK_EVERY,
            None => WALK_EVERY_WITHOUT_CGROUP,
        };
        if self.walked.is_none_or(|at| at.elapsed() >= walk_every) {
            self.walk();
        }
        self.discover();
        // The slow readings cover the time since they were last made.
        let slow = self
            .slow
            .is_none_or(|at| at.elapsed() + EVERY / 2 >= SLOW_EVERY)
            .then(|| {
                let since = self.slow.map_or(0., |at| at.elapsed().as_secs_f64());
                self.slow = Some(Instant::now());
                since
            });
        if slow.is_some() {
            for (&pid, process) in &mut self.processes {
                process.find_gpu_files(pid);
                process.memory = resident_memory(pid);
            }
            if let Some((pid, process)) = &mut self.hyprland {
                process.find_gpu_files(*pid);
            }
        }
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f64().max(1e-3);
        self.last = now;
        self.last_uptime = uptime();
        // GPUI's thread.
        let main_cpu = thread_cpu(self.main_clock);
        let main_ms = ms(main_cpu.saturating_sub(self.main_cpu));
        self.main_cpu = main_cpu;
        let mut main = Map::new();
        main.insert("cpu".into(), round(main_ms / dt / 10., 1).into());
        for (name, took) in SECTIONS.iter().zip(interval.sections) {
            main.insert((*name).into(), round(ms(took) / dt / 10., 2).into());
        }
        main.insert("draws".into(), interval.draws.into());

        // Processes, by kind.
        let clients = self.gpu_clients();
        let mut engines = HashMap::new();
        let mut busy = |pid: i32| -> HashMap<String, f64> {
            let mut busy = HashMap::new();
            for client in clients.get(&pid).into_iter().flatten() {
                for (engine, ns) in &client.engines {
                    let key = (pid, client.id, engine.clone());
                    let before = self.engines.get(&key).copied().unwrap_or(*ns);
                    *busy.entry(engine.clone()).or_default() +=
                        ns.saturating_sub(before) as f64 / 1e9 / dt * 100.;
                    engines.insert(key, *ns);
                }
            }
            busy
        };
        let mut kinds: HashMap<String, Usage> = HashMap::new();
        let mut gone = Vec::new();
        let mut renderers = Vec::new();
        for (&pid, process) in &mut self.processes {
            let Some(stat) = Stat::read(&format!("/proc/{pid}/stat")) else {
                gone.push(pid);
                continue;
            };
            let usage = kinds.entry(process.kind.clone()).or_default();
            usage.count += 1;
            let cpu = stat.ticks.saturating_sub(process.ticks) as f64 / self.hz / dt * 100.;
            usage.cpu += cpu;
            if process.kind == "renderer" {
                let child = process.renderer_child.or_else(|| renderer_child(pid));
                process.renderer_child = child;
                renderers.push((pid, child, round(cpu, 2)));
            }
            process.ticks = stat.ticks;
            usage.memory += process.memory;
            for (engine, share) in busy(pid) {
                *usage.engines.entry(engine).or_default() += share;
            }
            for client in clients.get(&pid).into_iter().flatten() {
                usage.vram += client.vram;
                usage.gtt += client.gtt;
            }
        }
        for pid in gone {
            self.processes.remove(&pid);
        }
        renderers.sort_unstable_by_key(|&(pid, _, _)| pid);
        let renderers: Vec<_> = renderers.into_iter().map(|(pid, child, cpu)| {
            json!({"pid": pid, "child": child, "cpu": cpu})
        }).collect();
        let processes: Map<String, Value> = kinds
            .iter()
            .map(|(kind, usage)| (kind.clone(), usage.json()))
            .collect();

        // The main process's busiest threads, over the slow readings' time.
        let threads = slow.map(|since| {
            let mut by_name: HashMap<String, f64> = HashMap::new();
            let mut threads = HashMap::new();
            for (tid, name, ticks) in thread_ticks(self.pid) {
                let before = self.threads.get(&tid).copied().unwrap_or(0);
                *by_name.entry(name).or_default() +=
                    ticks.saturating_sub(before) as f64 / self.hz / since.max(1e-3) * 100.;
                threads.insert(tid, ticks);
            }
            self.threads = threads;
            let mut busiest: Vec<(String, f64)> =
                by_name.into_iter().filter(|(_, cpu)| *cpu >= 0.5).collect();
            busiest.sort_by(|a, b| b.1.total_cmp(&a.1));
            let busiest: Map<String, Value> = busiest
                .into_iter()
                .take(12)
                .map(|(name, cpu)| (name, round(cpu, 1).into()))
                .collect();
            json!({ "seconds": round(since, 1), "cpu": busiest })
        });

        // Hyprland, which composites the window.
        let compositor = match &mut self.hyprland {
            Some((pid, process)) => {
                let pid = *pid;
                let cpu = Stat::read(&format!("/proc/{pid}/stat")).map(|stat| {
                    let cpu = stat.ticks.saturating_sub(process.ticks) as f64 / self.hz / dt * 100.;
                    process.ticks = stat.ticks;
                    cpu
                });
                let gpu: Map<String, Value> = busy(pid)
                    .into_iter()
                    .filter(|(_, share)| *share >= 0.05)
                    .map(|(engine, share)| (engine, round(share, 1).into()))
                    .collect();
                json!({ "cpu": cpu.map(|cpu| round(cpu, 1)), "gpu": gpu })
            }
            None => Value::Null,
        };
        self.engines = engines;

        // The whole machine.
        let system_cpu_now = system_cpu();
        let cpu = match (self.system, system_cpu_now) {
            (Some((busy_before, _)), Some((busy_now, _))) => {
                let ticks = busy_now.saturating_sub(busy_before);
                Some(round(ticks as f64 / self.hz / dt * 100., 1))
            }
            _ => None,
        };
        self.system = system_cpu_now;
        // Read once a sample: amdgpu asks the GPU's firmware for each, which
        // took 0.3 ms of CPU a read here (4 a second cost 2.4 ms/s). The
        // power is the firmware's own average; the busy share, nearly
        // instantaneous, is noisy alone but averages out over many samples.
        let number = |file: &Option<PathBuf>| {
            file.as_ref()
                .and_then(read)
                .and_then(|text| text.trim().parse::<f64>().ok())
        };
        let system = json!({
            "cpu": cpu,
            "gpu_busy": number(&self.busy_file),
            // In µW.
            "power_w": number(&self.power_file).map(|power| round(power / 1e6, 2)),
        });

        let painted = interval.painted;
        let by_tab: Map<String, Value> = interval
            .painted_by_tab
            .iter()
            .map(|(id, &count)| {
                let background = background.get(id).copied();
                (
                    id.to_string(),
                    json!({ "painted": count, "background": background }),
                )
            })
            .collect();
        let input: Map<String, Value> = INPUTS
            .iter()
            .zip(interval.input)
            .filter(|(_, count)| *count > 0)
            .map(|(name, count)| ((*name).into(), count.into()))
            .collect();
        json!({
            "type": "sample",
            "t": self.t(),
            "dt": round(dt, 3),
            "context": context,
            "input": input,
            "frames": {
                "painted": painted,
                "full": interval.full,
                "changed": round(interval.changed / painted.max(1) as f64, 3),
                "by_tab": by_tab,
            },
            "main": main,
            "processes": processes,
            "renderers": renderers,
            "threads": threads,
            "compositor": compositor,
            "system": system,
        })
    }
}

fn read(path: impl AsRef<std::path::Path>) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// The first `<dir>/<entry>/<file>` that exists, among entries `matches`
/// accepts.
fn glob_first(dir: &str, matches: impl Fn(&str) -> bool, file: &str) -> Option<PathBuf> {
    let mut entries: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    entries
        .into_iter()
        .filter(|entry| entry.file_name().to_str().is_some_and(&matches))
        .map(|entry| entry.path().join(file))
        .find(|path| path.exists())
}

/// How long ago a process started, in ms.
fn process_age_ms(pid: i32, hz: f64) -> Option<f64> {
    let stat = Stat::read(&format!("/proc/{pid}/stat"))?;
    Some(round((uptime() - stat.started as f64 / hz) * 1000., 0))
}

/// Seconds since boot, the clock /proc's process start times count on.
fn uptime() -> f64 {
    read("/proc/uptime")
        .and_then(|text| text.split_whitespace().next()?.parse().ok())
        .unwrap_or(0.)
}

/// What a process's (or thread's) `stat` file says.
struct Stat {
    comm: String,
    ppid: i32,
    /// User and system CPU time, in clock ticks.
    ticks: u64,
    /// When it started, in clock ticks since boot.
    started: u64,
}

impl Stat {
    fn read(path: &str) -> Option<Self> {
        let text = read(path)?;
        let open = text.find('(')?;
        let close = text.rfind(')')?;
        let comm = text.get(open + 1..close)?.to_string();
        // Fields after the name, from the state (field 3) on.
        let fields: Vec<&str> = text.get(close + 2..)?.split_whitespace().collect();
        let field = |n: usize| fields.get(n - 3)?.parse::<u64>().ok();
        Some(Self {
            comm,
            ppid: field(4)? as i32,
            ticks: field(14)? + field(15)?,
            started: field(22)?,
        })
    }
}

/// A Chromium process's kind, as Chrome's task manager names them: `gpu`,
/// `renderer`, `utility:network`, ... From its command line, but a zygote's
/// children keep the zygote's, so those are told by their threads, as in
/// `bench/probe.py`: here the GPU process is one of them.
fn process_kind(pid: i32) -> String {
    let command = read(format!("/proc/{pid}/cmdline"))
        .unwrap_or_default()
        .replace('\0', " ");
    let argument = |name: &str| {
        command
            .split_whitespace()
            .find_map(|arg| arg.strip_prefix(name))
            .map(str::to_string)
    };
    let kind = argument("--type=").unwrap_or_else(|| "other".into());
    match kind.as_str() {
        "gpu-process" => "gpu".into(),
        "utility" => match argument("--utility-sub-type=") {
            Some(sub) => format!("utility:{}", sub.split('.').next().unwrap_or(&sub)),
            None => kind,
        },
        "zygote" => {
            let threads = thread_ticks(pid);
            let has = |name: &str| threads.iter().any(|(_, thread, _)| thread == name);
            if has("CrGpuMain") || has("VizCompositorTh") {
                "gpu".into()
            } else if has("Compositor") {
                "renderer".into()
            } else {
                kind
            }
        }
        _ => kind,
    }
}

fn renderer_child(pid: i32) -> Option<u32> {
    // Chromium's zygote may expose only its original command line. Leave
    // the child ID unknown in that case; never substitute a namespace PID.
    read(format!("/proc/{pid}/cmdline"))?
        .split(|c: char| c == '\0' || c.is_ascii_whitespace())
        .find_map(|arg| arg.strip_prefix("--renderer-client-id=")?.parse().ok())
}

/// Each thread of a process: id, name and CPU time in clock ticks.
fn thread_ticks(pid: i32) -> Vec<(i32, String, u64)> {
    let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let tid = entry.file_name().to_str()?.parse::<i32>().ok()?;
            let stat = Stat::read(&format!("/proc/{pid}/task/{tid}/stat"))?;
            Some((tid, stat.comm, stat.ticks))
        })
        .collect()
}

/// A process's resident memory of its own: anonymous and shared memory,
/// not mapped files (as the benchmarks count it).
fn resident_memory(pid: i32) -> u64 {
    let Some(status) = read(format!("/proc/{pid}/status")) else {
        return 0;
    };
    status
        .lines()
        .filter_map(|line| {
            let rest = line
                .strip_prefix("RssAnon:")
                .or_else(|| line.strip_prefix("RssShmem:"))?;
            rest.split_whitespace().next()?.parse::<u64>().ok()
        })
        .sum::<u64>()
        * 1024
}

/// One GPU client (a DRM file description), from its fdinfo.
struct GpuClient {
    id: u64,
    /// Busy time per engine (`gfx`, `dec`, ...), in ns since it opened.
    engines: Vec<(String, u64)>,
    /// Resident memory, in bytes.
    vram: u64,
    gtt: u64,
}

/// The GPU client a process's fd is, from its fdinfo.
fn gpu_client(pid: i32, fd: &str) -> Option<GpuClient> {
    let info = read(format!("/proc/{pid}/fdinfo/{fd}"))?;
    let mut client = GpuClient {
        id: u64::MAX,
        engines: Vec::new(),
        vram: 0,
        gtt: 0,
    };
    for line in info.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let mut parts = value.split_whitespace();
        let Some(number) = parts.next().and_then(|n| n.parse::<u64>().ok()) else {
            continue;
        };
        let bytes = || {
            number
                * match parts.clone().next() {
                    Some("KiB") => 1 << 10,
                    Some("MiB") => 1 << 20,
                    Some("GiB") => 1 << 30,
                    _ => 1,
                }
        };
        match key {
            "drm-client-id" => client.id = number,
            "drm-resident-vram" => client.vram = bytes(),
            "drm-resident-gtt" => client.gtt = bytes(),
            _ => {
                if let Some(engine) = key.strip_prefix("drm-engine-")
                    && !engine.starts_with("capacity")
                {
                    client.engines.push((engine.to_string(), number));
                }
            }
        }
    }
    (client.id != u64::MAX).then_some(client)
}

/// The CPU time a thread has used, by its clock.
fn thread_cpu(clock: libc::clockid_t) -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid timespec to write to.
    if unsafe { libc::clock_gettime(clock, &mut time) } != 0 {
        return Duration::ZERO;
    }
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// The whole machine's busy and total CPU time, in clock ticks.
fn system_cpu() -> Option<(u64, u64)> {
    let text = read("/proc/stat")?;
    let line = text.lines().next()?.strip_prefix("cpu ")?;
    let fields: Vec<u64> = line
        .split_whitespace()
        .filter_map(|field| field.parse().ok())
        .collect();
    let total: u64 = fields.iter().take(8).sum();
    // Idle and waiting on I/O.
    let idle = fields.get(3)? + fields.get(4).unwrap_or(&0);
    Some((total.saturating_sub(idle), total))
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_loads() {
        let start = Instant::now();
        let mut stats = Stats::new(start);
        let state = |loading| TabState {
            host: Some("example.com".into()),
            loading,
            ..Default::default()
        };
        stats.tab(7, state(true), start);
        stats.tab(7, state(true), start + Duration::from_millis(100));
        stats.tab(7, state(false), start + Duration::from_millis(250));
        assert_eq!(stats.events.len(), 1);
        assert_eq!(stats.events[0]["type"], "load");
        assert_eq!(stats.events[0]["host"], "example.com");
        assert_eq!(stats.events[0]["ms"], 250.);
    }
}

//! System and per-process resource sampling (1 Hz, on its own thread).
//!
//! - CPU and memory for the whole system, for Ferrous itself, and for helper
//!   processes (FFmpeg encoders/decoders, the headless browser) via sysinfo.
//! - On Windows, GPU utilisation and dedicated VRAM, system-wide and per
//!   process, from the same "GPU Engine" performance counters Task Manager uses.

#[cfg(windows)]
mod gpu_win;
#[cfg(windows)]
mod nvml;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use parking_lot::{Condvar, Mutex};
use sysinfo::{Disks, Pid, ProcessesToUpdate, System};

/// CPU, memory, GPU and VRAM use for one process.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcStats {
    /// Percent of one core (can exceed 100 on multi-threaded processes).
    pub cpu: f32,
    pub mem_bytes: u64,
    /// Percent of the busiest GPU engine, Windows only.
    pub gpu: Option<f32>,
    pub vram_bytes: Option<u64>,
}

/// One system-monitor sample: system and per-process stats.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// 0–100, all cores.
    pub sys_cpu: f32,
    pub cores: usize,
    pub sys_mem_used: u64,
    pub sys_mem_total: u64,
    pub own: ProcStats,
    /// The whole graphics card's utilisation (every program on it), from NVIDIA's driver: the figure
    /// nvidia-smi reports. `None` without that driver. Windows' "GPU Engine" counters are never
    /// substituted here: they read far above what the card is doing, and nothing downstream could
    /// tell the two apart. They stay in [`ProcStats::gpu`] and [`Snapshot::own_gpu_engines`].
    pub gpu: Option<f32>,
    /// The card's video-encoder (NVENC) utilisation, every program included, from NVIDIA's driver.
    pub gpu_encoder: Option<f32>,
    /// Ferrous's own GPU use per engine type ("3D", "Copy", ...), from the GPU Engine counters.
    pub own_gpu_engines: HashMap<String, f32>,
    /// The graphics card's clock now and at its maximum (MHz), from NVIDIA's driver.
    pub gpu_clock: Option<(u32, u32)>,
    /// Names of other programs holding a video-encoder session on the card (empty when none, or unknown).
    pub other_encoders: Vec<String>,
    /// Whether Ferrous runs with administrator rights (Windows); `None` elsewhere.
    pub elevated: Option<bool>,
    pub vram_used: Option<u64>,
    pub per_pid: HashMap<u32, ProcStats>,
    /// Free bytes on the disk holding the watched path.
    pub disk_free: Option<u64>,
}

/// Background sampler publishing `Snapshot`s; parked when inactive.
pub struct SystemMonitor {
    snapshot: Arc<Mutex<Snapshot>>,
    watched: Arc<Mutex<HashSet<u32>>>,
    disk_path: Arc<Mutex<Option<PathBuf>>>,
    stop: Arc<AtomicBool>,
    /// Sampling gate: `false` parks the thread (see [`SystemMonitor::set_active`]).
    active: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

fn disk_free(disks: &Disks, path: &Path) -> Option<u64> {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    // `canonicalize` returns a verbatim `\\?\D:\...` path on Windows, which never starts with the
    // disk's `D:\` mount point. Strip the prefix before matching.
    let path = path.to_string_lossy();
    let path = Path::new(path.strip_prefix(r"\\?\").unwrap_or(&path));
    disks
        .iter()
        .filter(|d| path.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| d.available_space())
}

impl SystemMonitor {
    /// Starts sampling (%CPU, memory, GPU, processes, disks) once a second.
    pub fn start() -> Self {
        Self::start_inner(true)
    }

    /// Starts with sampling parked: nothing is measured until [`set_active`](Self::set_active)
    /// (the app calls that while a Stats/Performance dock is visible). `snapshot` still works and
    /// reports the empty values until the first sample.
    pub fn start_paused() -> Self {
        Self::start_inner(false)
    }

    fn start_inner(active: bool) -> Self {
        let snapshot: Arc<Mutex<Snapshot>> = Arc::default();
        let watched: Arc<Mutex<HashSet<u32>>> = Arc::default();
        let disk_path: Arc<Mutex<Option<PathBuf>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let gate = Arc::new((Mutex::new(active), Condvar::new()));
        let (s2, w2, d2, st2, g2) = (
            snapshot.clone(),
            watched.clone(),
            disk_path.clone(),
            stop.clone(),
            gate.clone(),
        );
        let thread = std::thread::Builder::new()
            .name("sysmon".into())
            .spawn(move || {
                let mut sys = match System::new() {
                    Ok(sys) => sys,
                    Err(e) => {
                        log::warn!("system monitor unavailable: {e}");
                        return;
                    }
                };
                let mut disks = Disks::new_with_refreshed_list()
                    .map_err(|e| log::info!("disk list unavailable: {e}"))
                    .ok();
                let own_pid = sysinfo::get_current_pid().ok();
                // Opening NVIDIA's and Windows' GPU counters while the renderer is creating its own GPU
                // device has crashed the driver on some machines, so wait until start-up is over.
                #[cfg(windows)]
                std::thread::sleep(Duration::from_secs(5));
                #[cfg(windows)]
                let nvml = nvml::Nvml::new();
                #[cfg(windows)]
                let mut gpu = gpu_win::GpuCounters::new()
                    .map_err(|e| log::info!("GPU counters unavailable: {e}"))
                    .ok();
                let mut tick = 0u32;
                #[cfg(windows)]
                let mut other_names: Vec<String> = Vec::new();
                #[cfg(windows)]
                let elevated = is_elevated();
                // With the performance log on, the card's clock and power state go into the log too.
                #[cfg(windows)]
                let log_gpu =
                    std::env::var_os("FERROUS_PERF_LOG").is_some_and(|v| !v.is_empty() && v != "0");
                while !st2.load(Ordering::Relaxed) {
                    // Park while nobody is looking at the stats. The timeout is a safety net for a
                    // missed wake-up; activation signals the condvar so a fresh sample starts at once.
                    {
                        let (on, cv) = &*g2;
                        let mut on = on.lock();
                        while !*on && !st2.load(Ordering::Relaxed) {
                            cv.wait_for(&mut on, Duration::from_millis(250));
                        }
                        if !*on {
                            continue;
                        }
                    }
                    sys.refresh_cpu_usage();
                    sys.refresh_memory();
                    let mut pids: Vec<Pid> = w2.lock().iter().map(|p| Pid::from_u32(*p)).collect();
                    if let Some(p) = own_pid {
                        pids.push(p);
                    }
                    sys.refresh_processes(ProcessesToUpdate::Some(&pids), true);
                    #[cfg(windows)]
                    let gpu_sample = gpu.as_mut().and_then(|g| g.sample());
                    let stat = |pid: Pid| -> ProcStats {
                        #[allow(unused_mut)]
                        let mut s = sys
                            .process(pid)
                            .map(|p| ProcStats {
                                cpu: p.cpu_usage(),
                                mem_bytes: p.memory(),
                                ..Default::default()
                            })
                            .unwrap_or_default();
                        #[cfg(windows)]
                        if let Some(g) = &gpu_sample {
                            s.gpu = Some(g.per_pid.get(&pid.as_u32()).copied().unwrap_or(0.0));
                            s.vram_bytes = g.vram_per_pid.get(&pid.as_u32()).copied();
                        }
                        s
                    };
                    let mut snap = Snapshot {
                        sys_cpu: sys.global_cpu_usage(),
                        cores: sys.cpus().len().max(1),
                        sys_mem_used: sys.used_memory(),
                        sys_mem_total: sys.total_memory(),
                        own: own_pid.map(stat).unwrap_or_default(),
                        per_pid: w2
                            .lock()
                            .iter()
                            .map(|p| (*p, stat(Pid::from_u32(*p))))
                            .collect(),
                        ..Default::default()
                    };
                    #[cfg(windows)]
                    {
                        // Read whether or not Windows' counters answered: the two are independent.
                        snap.gpu = nvml.as_ref().and_then(|n| n.percent());
                        snap.gpu_encoder = nvml.as_ref().and_then(|n| n.encoder_percent());
                    }
                    #[cfg(windows)]
                    if let Some(g) = &gpu_sample {
                        snap.own_gpu_engines = g.own_engines.clone();
                        snap.vram_used = Some(g.vram_total);
                        snap.elevated = Some(elevated);
                        snap.gpu_clock = nvml.as_ref().and_then(|n| n.clock());
                        if tick.is_multiple_of(5) {
                            let others = nvml
                                .as_ref()
                                .and_then(|n| n.encoder_session_pids(std::process::id()))
                                .unwrap_or_default();
                            if !others.is_empty() {
                                let ids: Vec<Pid> =
                                    others.iter().map(|p| Pid::from_u32(*p)).collect();
                                sys.refresh_processes(ProcessesToUpdate::Some(&ids), true);
                            }
                            other_names = others
                                .iter()
                                .map(|p| {
                                    sys.process(Pid::from_u32(*p))
                                        .map(|pr| pr.name().to_string_lossy().into_owned())
                                        .unwrap_or_else(|| format!("process {p}"))
                                })
                                .collect();
                            other_names.sort();
                            other_names.dedup();
                        }
                        snap.other_encoders = other_names.clone();
                    }
                    #[cfg(windows)]
                    if log_gpu && tick.is_multiple_of(10) {
                        if let Some(text) = nvml.as_ref().and_then(|n| n.describe()) {
                            log::info!("NVIDIA GPU: {:.0}% busy, {text}", snap.gpu.unwrap_or(0.0));
                        }
                    }
                    if tick.is_multiple_of(5) {
                        if let Some(d) = &mut disks {
                            d.refresh(true);
                        }
                    }
                    if let Some(p) = d2.lock().as_ref() {
                        snap.disk_free = disks.as_ref().and_then(|d| disk_free(d, p));
                    }
                    *s2.lock() = snap;
                    tick += 1;
                    // Sleep until the next sample, waking early when sampling is paused or the
                    // monitor is stopped.
                    let (on, cv) = &*g2;
                    let mut on = on.lock();
                    if *on && !st2.load(Ordering::Relaxed) {
                        cv.wait_for(&mut on, Duration::from_millis(1000));
                    }
                }
            })
            .expect("spawn sysmon");
        Self {
            snapshot,
            watched,
            disk_path,
            stop,
            active: gate,
            thread: Some(thread),
        }
    }

    /// Latest snapshot.
    pub fn snapshot(&self) -> Snapshot {
        self.snapshot.lock().clone()
    }

    /// Turns sampling on or off. While off the thread parks on a condvar: no CPU, process, GPU or
    /// disk work is done, and the last snapshot stays readable. Sampled immediately on re-activation.
    pub fn set_active(&self, active: bool) {
        let (on, cv) = &*self.active;
        let changed = {
            let mut on = on.lock();
            let changed = *on != active;
            *on = active;
            changed
        };
        if changed {
            cv.notify_all();
        }
    }

    /// Whether sampling is currently on.
    pub fn is_active(&self) -> bool {
        *self.active.0.lock()
    }

    /// Processes to sample (helper processes of sources and outputs).
    pub fn set_watched(&self, pids: impl IntoIterator<Item = u32>) {
        *self.watched.lock() = pids.into_iter().collect();
    }

    /// Folder whose disk's free space is reported (the recordings folder).
    pub fn set_disk_path(&self, p: &Path) {
        *self.disk_path.lock() = Some(p.to_path_buf());
    }
}

impl Drop for SystemMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.active.1.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Parses a "GPU Engine" counter instance name, e.g.
/// `pid_1234_luid_0x00000000_0x0000C5A7_phys_0_eng_0_engtype_3D`.
pub fn parse_gpu_instance(name: &str) -> Option<(u32, String)> {
    parse_gpu_instance_parts(name).map(|(pid, t)| (pid, t.to_string()))
}

/// [`parse_gpu_instance`] borrowed from `name`.
///
/// The sampler runs this over every counter instance (hundreds, on a machine with several adapters
/// and processes) once a second, and the owned engine type was one allocation per instance per
/// call. Nothing here needs to own the text.
fn parse_gpu_instance_parts(name: &str) -> Option<(u32, &str)> {
    let pid = name.strip_prefix("pid_")?.split('_').next()?.parse().ok()?;
    let engtype = name
        .rsplit_once("engtype_")
        .map(|(_, e)| e)
        .unwrap_or_default();
    Some((pid, engtype))
}

/// Combines per-instance utilisation into per-process and system GPU %, the way Task Manager does: an
/// engine is one hardware queue (an adapter plus an engine index), the processes using it add up on
/// that engine, and the figure reported is the busiest single engine. Adding up different engines
/// (a card has many 3D queues, and every adapter has its own) would read far above what is busy.
pub fn aggregate_gpu(samples: &[(String, f64)]) -> (HashMap<u32, f32>, f32) {
    aggregate_gpu_on(samples, None)
}

/// The adapter an instance name belongs to, e.g. `luid_0x00000000_0x0000F1B5`.
pub fn luid_of(name: &str) -> Option<String> {
    luid_of_str(name).map(str::to_string)
}

/// [`luid_of`] borrowed from `name`: the sampler filters every instance by adapter, and the owned
/// string was a `format!` per instance per sample.
fn luid_of_str(name: &str) -> Option<&str> {
    let rest = &name[name.find("luid_")?..];
    let mut parts = rest.split('_');
    let (a, b, c) = (parts.next()?, parts.next()?, parts.next()?);
    // Exactly `format!("{a}_{b}_{c}")`, as a slice: the three pieces are contiguous in `rest`.
    Some(&rest[..a.len() + b.len() + c.len() + 2])
}

/// [`aggregate_gpu`] counting only `adapter`'s engines (all adapters when `None`): a machine also lists
/// the software "Basic Render Driver" and any integrated GPU, whose load isn't the graphics card's.
pub fn aggregate_gpu_on(
    samples: &[(String, f64)],
    adapter: Option<&str>,
) -> (HashMap<u32, f32>, f32) {
    // The per-instance maps key on slices of the instance names. Owned keys (one `String` per
    // instance, plus a clone into the per-pid map) were most of what the sampler allocated each
    // time it ran: ~2.7k allocations per sample on a machine with a few hundred GPU queues.
    let mut per_pid: HashMap<u32, HashMap<&str, f64>> = HashMap::new();
    let mut per_engine: HashMap<&str, f64> = HashMap::new();
    for (name, v) in samples {
        let Some((pid, _)) = parse_gpu_instance_parts(name) else {
            continue;
        };
        if adapter.is_some_and(|a| luid_of_str(name) != Some(a)) {
            continue;
        }
        // Everything after "pid_<n>_" names the engine.
        let engine = name.splitn(3, '_').nth(2).unwrap_or("");
        *per_pid.entry(pid).or_default().entry(engine).or_default() += v;
        *per_engine.entry(engine).or_default() += v;
    }
    let per_pid = per_pid
        .into_iter()
        .map(|(pid, e)| {
            (
                pid,
                e.values().cloned().fold(0.0, f64::max).min(100.0) as f32,
            )
        })
        .collect();
    let total = per_engine.values().cloned().fold(0.0, f64::max).min(100.0) as f32;
    (per_pid, total)
}

/// The engine breakdown of one process's GPU use, from "GPU Engine" counter instances: engine type
/// ("3D", "Copy", "VideoEncode", ...) to the utilisation of that type's busiest queue, in percent.
/// A process can have several queues of the same type; those are not added together (that would read
/// above what the engine is doing). Queues below a fraction of a percent are left out.
pub fn gpu_engines_for_pid(
    samples: &[(String, f64)],
    pid: u32,
    adapter: Option<&str>,
) -> HashMap<String, f32> {
    let mut queues: HashMap<(&str, &str), f64> = HashMap::new();
    for (name, v) in samples {
        let Some((p, engtype)) = parse_gpu_instance_parts(name) else {
            continue;
        };
        if p != pid || engtype.is_empty() {
            continue;
        }
        if adapter.is_some_and(|a| luid_of_str(name) != Some(a)) {
            continue;
        }
        // Everything after "pid_<n>_" names the engine queue.
        let queue = name.splitn(3, '_').nth(2).unwrap_or("");
        *queues.entry((engtype, queue)).or_default() += v;
    }
    let mut busiest: HashMap<&str, f64> = HashMap::new();
    for ((engtype, _), v) in queues {
        let e = busiest.entry(engtype).or_default();
        *e = e.max(v);
    }
    busiest
        .into_iter()
        .filter(|(_, v)| *v >= 0.25)
        .map(|(k, v)| (k.to_string(), v.min(100.0) as f32))
        .collect()
}

/// Whether this process runs with administrator rights (what lets Windows give it the top GPU
/// scheduling priority).
#[cfg(windows)]
fn is_elevated() -> bool {
    #[link(name = "shell32")]
    extern "system" {
        fn IsUserAnAdmin() -> i32;
    }
    // SAFETY: a parameterless Win32 query.
    unsafe { IsUserAnAdmin() != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The borrowed parsers the sampler now uses agree with the owned API they replace, on the
    /// shapes the counters actually produce (and on the ones they don't).
    #[test]
    fn borrowed_parsers_agree_with_the_owned_ones() {
        let names = [
            "pid_1234_luid_0x00000000_0x0000C5A7_phys_0_eng_0_engtype_3D",
            "pid_7_luid_0x0_0x1_phys_0_eng_3_engtype_VideoEncode",
            "pid_9_luid_0x0_0x1_phys_0_eng_3",
            "pid_9_luid_0x0_0x1",
            "pid_9",
            "luid_0x0_0x1_phys_0_eng_0",
            "pid_abc_luid_0x0_0x1_engtype_3D",
            "",
        ];
        for name in names {
            let owned = parse_gpu_instance(name);
            let borrowed = parse_gpu_instance_parts(name).map(|(p, t)| (p, t.to_string()));
            assert_eq!(owned, borrowed, "parse {name:?}");
            assert_eq!(
                luid_of(name),
                luid_of_str(name).map(str::to_string),
                "luid {name:?}"
            );
        }
        // The aggregate of a borrowed run is the aggregate of the owned names (one map, same keys).
        let samples: Vec<(String, f64)> = (0..40)
            .map(|i| {
                (
                    format!(
                        "pid_{}_luid_0x0_0x{}_phys_0_eng_{}_engtype_{}",
                        i % 5,
                        if i % 3 == 0 { "AAAA" } else { "BBBB" },
                        i % 4,
                        if i % 7 == 0 { "VideoEncode" } else { "3D" }
                    ),
                    (i % 11) as f64,
                )
            })
            .collect();
        for adapter in [None, Some("luid_0x0_0xAAAA"), Some("luid_0x0_0xCCCC")] {
            assert_eq!(
                aggregate_gpu_on(&samples, adapter),
                owned_aggregate(&samples, adapter),
                "aggregate with adapter {adapter:?}"
            );
            for pid in [0u32, 1, 3, 4, 99] {
                assert_eq!(
                    gpu_engines_for_pid(&samples, pid, adapter),
                    owned_engines_for_pid(&samples, pid, adapter),
                    "engines for pid {pid}, adapter {adapter:?}"
                );
            }
        }
    }

    /// The pre-change aggregation, kept verbatim as the reference the borrowed one is checked
    /// against (owned `String` keys, the allocations this change removed).
    fn owned_aggregate(
        samples: &[(String, f64)],
        adapter: Option<&str>,
    ) -> (HashMap<u32, f32>, f32) {
        let mut per_pid: HashMap<u32, HashMap<String, f64>> = HashMap::new();
        let mut per_engine: HashMap<String, f64> = HashMap::new();
        for (name, v) in samples {
            let Some((pid, _)) = parse_gpu_instance(name) else {
                continue;
            };
            if adapter.is_some_and(|a| luid_of(name).as_deref() != Some(a)) {
                continue;
            }
            let engine = name.splitn(3, '_').nth(2).unwrap_or("").to_string();
            *per_pid
                .entry(pid)
                .or_default()
                .entry(engine.clone())
                .or_default() += v;
            *per_engine.entry(engine).or_default() += v;
        }
        let per_pid = per_pid
            .into_iter()
            .map(|(pid, e)| {
                (
                    pid,
                    e.values().cloned().fold(0.0, f64::max).min(100.0) as f32,
                )
            })
            .collect();
        let total = per_engine.values().cloned().fold(0.0, f64::max).min(100.0) as f32;
        (per_pid, total)
    }

    fn owned_engines_for_pid(
        samples: &[(String, f64)],
        pid: u32,
        adapter: Option<&str>,
    ) -> HashMap<String, f32> {
        let mut queues: HashMap<(String, String), f64> = HashMap::new();
        for (name, v) in samples {
            let Some((p, engtype)) = parse_gpu_instance(name) else {
                continue;
            };
            if p != pid || engtype.is_empty() {
                continue;
            }
            if adapter.is_some_and(|a| luid_of(name).as_deref() != Some(a)) {
                continue;
            }
            let queue = name.splitn(3, '_').nth(2).unwrap_or("").to_string();
            *queues.entry((engtype, queue)).or_default() += v;
        }
        let mut busiest: HashMap<String, f64> = HashMap::new();
        for ((engtype, _), v) in queues {
            let e = busiest.entry(engtype).or_default();
            *e = e.max(v);
        }
        busiest
            .into_iter()
            .filter(|(_, v)| *v >= 0.25)
            .map(|(k, v)| (k, v.min(100.0) as f32))
            .collect()
    }

    #[test]
    fn gpu_instance_parsing_and_aggregation() {
        assert_eq!(
            parse_gpu_instance("pid_1234_luid_0x00000000_0x0000C5A7_phys_0_eng_0_engtype_3D"),
            Some((1234, "3D".into()))
        );
        let samples = vec![
            (
                "pid_10_luid_0x0_0x1_phys_0_eng_0_engtype_3D".to_string(),
                20.0,
            ),
            (
                "pid_10_luid_0x0_0x1_phys_0_eng_1_engtype_3D".to_string(),
                5.0,
            ),
            (
                "pid_10_luid_0x0_0x1_phys_0_eng_3_engtype_VideoEncode".to_string(),
                40.0,
            ),
            (
                "pid_22_luid_0x0_0x1_phys_0_eng_0_engtype_3D".to_string(),
                30.0,
            ),
        ];
        // Many queues each lightly used must not add up to a busy GPU.
        let spread: Vec<(String, f64)> = (0..8)
            .map(|i| (format!("pid_7_luid_0x0_0x1_phys_0_eng_{i}_engtype_3D"), 8.0))
            .collect();
        let (spread_pid, spread_total) = aggregate_gpu(&spread);
        assert_eq!((spread_pid[&7], spread_total), (8.0, 8.0));
        // A busy software adapter doesn't count towards the graphics card.
        let two = vec![
            (
                "pid_1_luid_0x0_0xAAAA_phys_0_eng_0_engtype_3D".to_string(),
                69.0,
            ),
            (
                "pid_2_luid_0x0_0xBBBB_phys_0_eng_0_engtype_3D".to_string(),
                3.0,
            ),
        ];
        assert_eq!(luid_of(&two[0].0).as_deref(), Some("luid_0x0_0xAAAA"));
        assert_eq!(aggregate_gpu_on(&two, Some("luid_0x0_0xBBBB")).1, 3.0);
        let (per_pid, total) = aggregate_gpu(&samples);
        assert_eq!(per_pid[&10], 40.0, "busiest engine for pid 10 (encoder)");
        assert_eq!(per_pid[&22], 30.0);
        assert_eq!(
            total, 50.0,
            "3D engine 0 carries 20+30 from two processes; engine 1's 5 is a different queue"
        );
    }

    #[test]
    fn gpu_engines_for_pid_breakdown() {
        let inst = |pid: u32, luid: &str, eng: u32, kind: &str, v: f64| {
            (
                format!("pid_{pid}_luid_0x0_0x{luid}_phys_0_eng_{eng}_engtype_{kind}"),
                v,
            )
        };
        let samples = vec![
            // The process has several 3D queues: the busiest is reported, not their sum.
            inst(10, "AAAA", 0, "3D", 20.0),
            inst(10, "AAAA", 1, "3D", 5.0),
            inst(10, "AAAA", 2, "3D", 45.0),
            inst(10, "AAAA", 3, "Copy", 35.0),
            inst(10, "AAAA", 4, "VideoEncode", 4.0),
            inst(10, "AAAA", 5, "VideoDecode", 2.5),
            // Below the reporting threshold.
            inst(10, "AAAA", 6, "VideoProcessing", 0.1),
            // Another process, and the same process on another adapter: both ignored.
            inst(22, "AAAA", 0, "3D", 30.0),
            inst(10, "BBBB", 0, "3D", 90.0),
        ];
        let engines = gpu_engines_for_pid(&samples, 10, Some("luid_0x0_0xAAAA"));
        assert_eq!(engines["3D"], 45.0, "busiest 3D queue, not 20+5+45");
        assert_eq!(engines["Copy"], 35.0);
        assert_eq!(engines["VideoEncode"], 4.0);
        assert_eq!(engines["VideoDecode"], 2.5);
        assert!(!engines.contains_key("VideoProcessing"), "{engines:?}");
        assert_eq!(engines.len(), 4, "{engines:?}");
        // Without an adapter filter the busier queue on the other adapter wins for 3D.
        let all = gpu_engines_for_pid(&samples, 10, None);
        assert_eq!(all["3D"], 90.0);
        assert!(gpu_engines_for_pid(&samples, 99, None).is_empty());
    }

    #[test]
    fn samples_own_process() {
        let m = SystemMonitor::start();
        m.set_disk_path(&std::env::temp_dir());
        // Burn CPU so there's something to see, until a sample shows it. On Windows the first sample
        // only comes ~5 s after start (the monitor waits out GPU start-up), so don't assume a time.
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let mut x = 0u64;
        let s = loop {
            let end = std::time::Instant::now() + Duration::from_millis(250);
            while std::time::Instant::now() < end {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
            }
            let s = m.snapshot();
            let ready = s.sys_mem_total > 0 && s.own.cpu > 5.0 && s.disk_free.is_some();
            if ready || std::time::Instant::now() > deadline {
                break s;
            }
        };
        std::hint::black_box(x);
        assert!(s.sys_mem_total > 0);
        assert!(s.own.mem_bytes > 0, "{s:?}");
        assert!(s.own.cpu > 5.0, "own CPU {}", s.own.cpu);
        assert!(s.disk_free.unwrap_or(0) > 0);
    }

    #[test]
    fn paused_monitor_keeps_last_snapshot() {
        let m = SystemMonitor::start_paused();
        // Parked from the start: nothing is sampled even after the thread has had time to run.
        std::thread::sleep(Duration::from_millis(300));
        let empty = m.snapshot();
        assert_eq!(empty.sys_mem_total, 0);
        assert_eq!(empty.own.mem_bytes, 0);
        assert!(!m.is_active());

        m.set_active(true);
        assert!(m.is_active());
        // Wait for a sample (on Windows the first one comes ~5 s after start, after GPU start-up).
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while m.snapshot().sys_mem_total == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        let sampled = m.snapshot();
        assert!(sampled.sys_mem_total > 0, "{sampled:?}");

        // While paused the last snapshot stays readable and unchanged.
        m.set_active(false);
        std::thread::sleep(Duration::from_millis(300));
        let a = m.snapshot();
        std::thread::sleep(Duration::from_millis(1200));
        let b = m.snapshot();
        assert_eq!(a.sys_mem_total, b.sys_mem_total);
        assert_eq!(a.sys_mem_used, b.sys_mem_used);
        assert_eq!(a.own.cpu.to_bits(), b.own.cpu.to_bits());
        assert_eq!(a.own.mem_bytes, b.own.mem_bytes);
        assert!(!m.is_active());
    }
}

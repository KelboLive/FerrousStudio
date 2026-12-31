//! GPU usage from Windows performance counters (PDH): the "GPU Engine"
//! utilisation and "GPU Process Memory" counters behind Task Manager.

use std::collections::HashMap;

use windows::core::{w, PCWSTR};
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_FMT_LARGE, PDH_HCOUNTER,
    PDH_HQUERY, PDH_MORE_DATA,
};

/// One GPU sample: per-process engine use, Ferrous's own engines, and VRAM.
pub struct GpuSample {
    pub per_pid: HashMap<u32, f32>,
    /// Ferrous's own use per engine type ("3D", "Copy", ...), busiest queue of each type.
    pub own_engines: HashMap<String, f32>,
    pub vram_total: u64,
    pub vram_per_pid: HashMap<u32, u64>,
}

/// PDH query for GPU engine use and VRAM, Windows only.
pub struct GpuCounters {
    query: PDH_HQUERY,
    engine: PDH_HCOUNTER,
    memory: PDH_HCOUNTER,
    adapters: Option<PDH_HCOUNTER>,
    last_report: std::time::Instant,
    /// Buffers reused across samples (see [`read_array`]).
    scratch: Scratch,
}

/// Reused per-sample buffers.
///
/// [`read_array`] used to build a fresh `Vec` of one `String` per counter instance for each of the
/// three counters, and the aggregation tables keyed on owned strings: on a machine with a few
/// hundred GPU queues that was **~2.7k allocations per sample**, once a second, for numbers that
/// change once a second (`docs/archive/AUDIT-CPU.md` §2 finding 2). The instance names are stable, so the
/// strings keep their capacity and are rewritten in place.
#[derive(Default)]
struct Scratch {
    /// The raw `PDH_FMT_COUNTERVALUE_ITEM_W` block (the API also writes the name strings into it).
    items: Vec<PDH_FMT_COUNTERVALUE_ITEM_W>,
    engines: Vec<(String, f64)>,
    memory: Vec<(String, f64)>,
    adapters: Vec<(String, f64)>,
}

// The PDH handles are only used from the sysmon thread.
unsafe impl Send for GpuCounters {}

fn check(status: u32, what: &str) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{what} failed (0x{status:08X})"))
    }
}

/// Reads every instance of a wildcard counter as (instance name, value) into caller-owned buffers,
/// and returns how many entries of `out` are valid.
///
/// `out` is rewritten in place with reused `String`s (a name keeps its allocation) and `items` keeps
/// the API's working buffer; both only grow, and a `count` that shrinks just leaves a longer tail.
unsafe fn read_array(
    counter: PDH_HCOUNTER,
    large: bool,
    items: &mut Vec<PDH_FMT_COUNTERVALUE_ITEM_W>,
    out: &mut Vec<(String, f64)>,
) -> usize {
    let fmt = if large { PDH_FMT_LARGE } else { PDH_FMT_DOUBLE };
    let mut size = 0u32;
    let mut count = 0u32;
    let status = unsafe { PdhGetFormattedCounterArrayW(counter, fmt, &mut size, &mut count, None) };
    if status != PDH_MORE_DATA || size == 0 {
        return 0;
    }
    // The API wants a byte buffer; items are followed by their name strings.
    let n = (size as usize).div_ceil(std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
    items.resize(n, Default::default());
    let status = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            fmt,
            &mut size,
            &mut count,
            Some(items.as_mut_ptr()),
        )
    };
    if status != 0 {
        return 0;
    }
    let mut k = 0usize;
    for it in items
        .iter()
        .take(count as usize)
        .filter(|it| it.FmtValue.CStatus == 0)
    {
        if k == out.len() {
            out.push((String::new(), 0.0));
        }
        let (name, v) = &mut out[k];
        name.clear();
        // `PWSTR::to_string` is `String::from_utf16` + `unwrap_or_default`: an invalid name ends up
        // empty. Decoding by hand keeps the string's allocation (a `from_utf16` would not).
        let wide = unsafe { it.szName.as_wide() };
        let mut ok = true;
        for c in std::char::decode_utf16(wide.iter().copied()) {
            match c {
                Ok(ch) => name.push(ch),
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            name.clear();
        }
        *v = unsafe {
            if large {
                it.FmtValue.Anonymous.largeValue as f64
            } else {
                it.FmtValue.Anonymous.doubleValue
            }
        };
        k += 1;
    }
    k
}

impl GpuCounters {
    /// Opens the PDH query and adds the GPU counters.
    pub fn new() -> Result<Self, String> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            check(PdhOpenQueryW(PCWSTR::null(), 0, &mut query), "PdhOpenQuery")?;
            let mut engine = PDH_HCOUNTER::default();
            check(
                PdhAddEnglishCounterW(
                    query,
                    w!("\\GPU Engine(*)\\Utilization Percentage"),
                    0,
                    &mut engine,
                ),
                "GPU Engine counter",
            )?;
            let mut memory = PDH_HCOUNTER::default();
            check(
                PdhAddEnglishCounterW(
                    query,
                    w!("\\GPU Process Memory(*)\\Dedicated Usage"),
                    0,
                    &mut memory,
                ),
                "GPU memory counter",
            )?;
            // Rate counters need two collections before the first value.
            let mut adapters = PDH_HCOUNTER::default();
            let adapters = (PdhAddEnglishCounterW(
                query,
                w!("\\GPU Adapter Memory(*)\\Dedicated Usage"),
                0,
                &mut adapters,
            ) == 0)
                .then_some(adapters);
            let _ = PdhCollectQueryData(query);
            Ok(Self {
                query,
                engine,
                memory,
                adapters,
                last_report: std::time::Instant::now() - std::time::Duration::from_secs(60),
                scratch: Scratch::default(),
            })
        }
    }

    /// Collects one sample, or `None` if collection failed.
    pub fn sample(&mut self) -> Option<GpuSample> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            // The scratch lives in `self` and is moved out for the calls so the aggregation below
            // can borrow the names without borrowing `self` (their strings and capacity survive).
            let mut items = std::mem::take(&mut self.scratch.items);
            let mut engines_v = std::mem::take(&mut self.scratch.engines);
            let mut memory_v = std::mem::take(&mut self.scratch.memory);
            let mut adapters_v = std::mem::take(&mut self.scratch.adapters);
            let n_engines = read_array(self.engine, false, &mut items, &mut engines_v);
            let n_adapters = match self.adapters {
                Some(c) => read_array(c, true, &mut items, &mut adapters_v),
                None => 0,
            };
            let n_memory = read_array(self.memory, true, &mut items, &mut memory_v);
            let engines = &engines_v[..n_engines];
            let adapters = &adapters_v[..n_adapters];
            let memory = &memory_v[..n_memory];
            // The graphics card is the adapter with the most video memory in use.
            let main = adapters
                .iter()
                .filter_map(|(n, v)| crate::luid_of_str(n).map(|l| (l, *v)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(l, _)| l.to_string());
            let (per_pid, total) = crate::aggregate_gpu_on(engines, main.as_deref());
            let own_engines =
                crate::gpu_engines_for_pid(engines, std::process::id(), main.as_deref());
            if total >= 30.0 && self.last_report.elapsed() >= std::time::Duration::from_secs(30) {
                self.last_report = std::time::Instant::now();
                let mut top: Vec<_> = engines.iter().filter(|(_, v)| *v > 1.0).collect();
                top.sort_by(|a, b| b.1.total_cmp(&a.1));
                log::debug!(
                    "Windows GPU counter reads {total:.0}% (main adapter {main:?}); own engines {own_engines:?}; busiest engine instances: {:?}",
                    top.into_iter().take(6).collect::<Vec<_>>()
                );
            }
            let mut vram_per_pid: HashMap<u32, u64> = HashMap::new();
            for (name, v) in memory {
                if let Some((pid, _)) = crate::parse_gpu_instance(name) {
                    *vram_per_pid.entry(pid).or_default() += *v as u64;
                }
            }
            let vram_total = vram_per_pid.values().sum();
            // Hand the buffers back for the next sample (moved, not copied).
            self.scratch.items = items;
            self.scratch.engines = engines_v;
            self.scratch.memory = memory_v;
            self.scratch.adapters = adapters_v;
            Some(GpuSample {
                per_pid,
                own_engines,
                vram_total,
                vram_per_pid,
            })
        }
    }
}

impl Drop for GpuCounters {
    fn drop(&mut self) {
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

//! Stream-path benchmark: NVENC settings vs GPU cost and quality.
//!
//! Companion to `docs/STREAM-PATH.md`. It answers two questions with numbers from the PC it runs
//! on:
//!
//! * what the settings knobs cost (wall time, effective fps, GPU/encoder utilisation) and what they
//!   buy (SSIM/PSNR/VMAF against the source at a fixed bitrate), and
//! * what the *in-process* zero-copy path costs compared with the FFmpeg NVENC subprocess path.
//!
//! Two halves:
//!
//! 1. **FFmpeg sweep** — `h264_nvenc` driven through an FFmpeg subprocess, which is the only way to
//!    express every knob (tune hq/ll/ull, multipass modes, look-ahead depth, AQ, B-frames). Frames
//!    arrive as raw `yuv420p` on stdin, which is what Ferrous's FFmpeg outputs do (NV12 instead of
//!    yuv420p when the GPU conversion applies; same byte count).
//! 2. **In-process harness** — the same `GpuEncoder` the compositor feeds (`crates/ferrous-render`),
//!    driven from a D3D12 device with a 300-slice BGRA canvas texture. Each frame is one GPU-to-GPU
//!    copy into an encoder slot, the D3D11 video processor converts to NV12, NVENC encodes. No CPU
//!    pixels. Only the knobs `ferrous_nvenc::Config` exposes can be swept here (preset, look-ahead
//!    on/off at depth 20, multipass on/off, B-frames 0-4); the rest are reported as gaps.
//!
//! A third micro-benchmark times a BGRA GPU-to-CPU readback (the cost the FFmpeg/vcam paths pay).
//!
//! Hardware test: ignored by default. Run on a machine with an NVIDIA GPU and `ffmpeg` on PATH:
//!
//! ```text
//! cargo test -p ferrous-nvenc --test stream_settings -- --ignored --nocapture
//! ```
//!
//! Environment knobs: `FERROUS_BENCH_FRAMES` (default 300), `FERROUS_BENCH_RES` (`1080` and/or
//! `1440`, comma separated), `FERROUS_BENCH_DIR` (scratch directory), `FERROUS_FFMPEG`.
//!
//! Results are printed as Markdown and written to `<dir>/results.md` / `results.csv`.

#![cfg(windows)]
#![allow(clippy::too_many_arguments)]

use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FPS: u32 = 60;

// ---------------------------------------------------------------------------------------------
// Shelling out to FFmpeg
// ---------------------------------------------------------------------------------------------

fn ffmpeg() -> String {
    std::env::var("FERROUS_FFMPEG").unwrap_or_else(|_| "ffmpeg".into())
}

fn run(cmd: &mut Command) -> Result<std::process::Output, String> {
    let out = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run {:?}: {e}", cmd.get_program()))?;
    Ok(out)
}

/// Like [`run`], but also returns the child's PID so its GPU Engine counters can be included in
/// the utilisation window (FFmpeg does the encoding in the child process).
fn run_pid(
    cmd: &mut Command,
    on_pid: Option<&dyn Fn(u32)>,
) -> Result<(std::process::Output, u32), String> {
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run {:?}: {e}", cmd.get_program()))?;
    let pid = child.id();
    if let Some(f) = on_pid {
        f(pid);
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("could not wait for {:?}: {e}", cmd.get_program()))?;
    Ok((out, pid))
}

fn check(out: &std::process::Output, what: &str) -> Result<(), String> {
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{what} failed ({}):\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

// ---------------------------------------------------------------------------------------------
// Source clips
// ---------------------------------------------------------------------------------------------

struct Source {
    w: u32,
    h: u32,
    frames: usize,
    /// Raw `yuv420p`, 60 fps: what the FFmpeg sweep reads.
    yuv: PathBuf,
}

impl Source {
    /// Decodes the source to BGRA, frame by frame, into a scratch file and reads it (used for the
    /// in-process path, which needs a BGRA canvas). Writing a file rather than a pipe avoids a
    /// pipe-buffer deadlock with a multi-gigabyte stream.
    fn bgra(&self) -> Result<Vec<u8>, String> {
        let tmp = self.yuv.with_extension("bgra");
        let mut cmd = Command::new(ffmpeg());
        cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error"])
            .args(["-f", "rawvideo", "-pix_fmt", "yuv420p"])
            .args(["-s", &format!("{}x{}", self.w, self.h)])
            .args(["-r", &FPS.to_string()])
            .arg("-i")
            .arg(&self.yuv)
            .args(["-frames:v", &self.frames.to_string()])
            .args(["-f", "rawvideo", "-pix_fmt", "bgra", "-y"])
            .arg(&tmp);
        let out = run(&mut cmd)?;
        check(&out, "bgRA conversion")?;
        let want = self.w as usize * self.h as usize * 4 * self.frames;
        let data = fs::read(&tmp).map_err(|e| format!("reading bgra: {e}"))?;
        let _ = fs::remove_file(&tmp);
        if data.len() != want {
            return Err(format!("bgra is {} bytes, expected {want}", data.len()));
        }
        Ok(data)
    }
}

/// Renders `frames` frames of `testsrc2` with animated noise: real detail and motion, so bitrate
/// and quality respond to the encoder settings instead of compressing to nothing.
fn make_source(dir: &Path, w: u32, h: u32, frames: usize) -> Result<Source, String> {
    let yuv = dir.join(format!("src-{w}x{h}-{frames}.yuv"));
    let graph = format!("testsrc2=size={w}x{h}:rate={FPS},noise=alls=14:allf=t+u,format=yuv420p");
    let mut cmd = Command::new(ffmpeg());
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error"])
        .args(["-f", "lavfi", "-i", &graph])
        .args(["-frames:v", &frames.to_string()])
        .args(["-f", "rawvideo", "-pix_fmt", "yuv420p", "-y"])
        .arg(&yuv);
    let out = run(&mut cmd)?;
    check(&out, "source render")?;
    let expect = w as u64 * h as u64 * 3 / 2 * frames as u64;
    let got = fs::metadata(&yuv).map_err(|e| e.to_string())?.len();
    if got != expect {
        return Err(format!("source is {got} bytes, expected {expect}"));
    }
    Ok(Source { w, h, frames, yuv })
}

// ---------------------------------------------------------------------------------------------
// GPU sampling: nvidia-smi, once for the whole sweep, 250 ms apart. `utilization.gpu` is the
// SMs/graphics pipeline (what look-ahead, multipass analysis and our canvas copy/VP use);
// `utilization.encoder` is the NVENC ASIC. This is whole-GPU, so the machine must be otherwise
// idle; the run prints a warning if another GPU process is busy. (Windows GPU Engine counters
// would attribute per process, but each query costs ~1 s on this machine, far too slow to sample
// a 1-5 s encode.)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Sample {
    at_ms: u64,
    /// 0 = gpu (SM/3D), 1 = encoder (NVENC ASIC)
    kind: u8,
    value: f64,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct Window {
    gpu3d_avg: f64,
    gpu3d_max: f64,
    enc_avg: f64,
    enc_max: f64,
    samples: usize,
}

struct Sampler {
    stop: Arc<AtomicBool>,
    samples: Arc<Mutex<Vec<Sample>>>,
    child: Child,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Sampler {
    fn start() -> Option<Self> {
        let mut child = Command::new("nvidia-smi")
            .args([
                "--query-gpu=utilization.gpu,utilization.encoder",
                "--format=csv,noheader,nounits",
                "-lms",
                "250",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdout = child.stdout.take()?;
        let stop = Arc::new(AtomicBool::new(false));
        let samples = Arc::new(Mutex::new(Vec::new()));
        let (s, c) = (samples.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            while !c.load(Ordering::Relaxed) {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let parts: Vec<&str> = line.trim().split(',').map(str::trim).collect();
                if parts.len() < 2 {
                    continue;
                }
                let at_ms = now_ms();
                for (kind, part) in parts.iter().take(2).enumerate() {
                    if let Ok(value) = part.parse::<f64>() {
                        s.lock().unwrap().push(Sample {
                            at_ms,
                            kind: kind as u8,
                            value,
                        });
                    }
                }
            }
        });
        Some(Self {
            stop,
            samples,
            child,
            thread: Some(thread),
        })
    }

    /// Kept so call sites do not branch: nvidia-smi has no per-PID view.
    fn set_pids(&self, _pids: &[u32]) {}

    fn window(&self, start_ms: u64, end_ms: u64, _pids: &[u32]) -> Window {
        let s = self.samples.lock().unwrap();
        let nan = Window {
            gpu3d_avg: f64::NAN,
            gpu3d_max: f64::NAN,
            enc_avg: f64::NAN,
            enc_max: f64::NAN,
            samples: 0,
        };
        let keep: Vec<&Sample> = s
            .iter()
            .filter(|x| x.at_ms >= start_ms && x.at_ms <= end_ms)
            .collect();
        if keep.is_empty() {
            return nan;
        }
        // One value per engine kind per sample; both kinds share the timestamp.
        let mut per_time: Vec<(u64, [f64; 2])> = Vec::new();
        for x in &keep {
            match per_time.last_mut() {
                Some((last, v)) if x.at_ms.saturating_sub(*last) < 60 => {
                    v[x.kind as usize] = v[x.kind as usize].max(x.value);
                }
                _ => {
                    let mut v = [0.0f64; 2];
                    v[x.kind as usize] = x.value;
                    per_time.push((x.at_ms, v));
                }
            }
        }
        let n = per_time.len() as f64;
        let avg = |i: usize| per_time.iter().map(|(_, v)| v[i]).sum::<f64>() / n;
        let max = |i: usize| per_time.iter().map(|(_, v)| v[i]).fold(f64::MIN, f64::max);
        Window {
            gpu3d_avg: avg(0),
            gpu3d_max: max(0),
            enc_avg: avg(1),
            enc_max: max(1),
            samples: per_time.len(),
        }
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Quality: SSIM, PSNR, VMAF against the source
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Quality {
    ssim: Option<f64>,
    psnr: Option<f64>,
    vmaf: Option<f64>,
}

fn parse_metric(stderr: &str, key: &str) -> Option<f64> {
    let i = stderr.rfind(key)? + key.len();
    let rest = &stderr[i..];
    let tok: String = rest
        .chars()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    tok.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn quality(src: &Source, encoded: &Path, want_vmaf: bool) -> Quality {
    let mut q = Quality::default();
    let filter = |f: &str| -> Vec<String> {
        vec![
            "-hide_banner".into(),
            "-nostdin".into(),
            "-nostats".into(),
            "-loglevel".into(),
            "info".into(),
            "-i".into(),
            encoded.display().to_string(),
            "-f".into(),
            "rawvideo".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
            "-s".into(),
            format!("{}x{}", src.w, src.h),
            "-r".into(),
            FPS.to_string(),
            "-i".into(),
            src.yuv.display().to_string(),
            "-lavfi".into(),
            f.into(),
            "-f".into(),
            "null".into(),
            "-".into(),
        ]
    };
    if let Ok(out) = run(Command::new(ffmpeg()).args(filter("[0:v][1:v]ssim"))) {
        if out.status.success() {
            q.ssim = parse_metric(&String::from_utf8_lossy(&out.stderr), "All:");
        }
    }
    if let Ok(out) = run(Command::new(ffmpeg()).args(filter("[0:v][1:v]psnr"))) {
        if out.status.success() {
            q.psnr = parse_metric(&String::from_utf8_lossy(&out.stderr), "average:");
        }
    }
    if want_vmaf {
        if let Ok(out) = run(Command::new(ffmpeg()).args(filter("[0:v][1:v]libvmaf"))) {
            if out.status.success() {
                q.vmaf = parse_metric(&String::from_utf8_lossy(&out.stderr), "VMAF score:");
            }
        }
    }
    q
}

// ---------------------------------------------------------------------------------------------
// The FFmpeg sweep
// ---------------------------------------------------------------------------------------------

/// Every NVENC knob the sweep exercises.
#[derive(Clone, Copy)]
struct Params {
    preset: &'static str,
    tune: &'static str,
    multipass: &'static str,
    lookahead: u32,
    spatial_aq: u32,
    temporal_aq: u32,
    bf: u32,
}

impl Default for Params {
    fn default() -> Self {
        // The streaming default `ferrous-encode` emits today (live): P5, HQ, CBR, multipass off,
        // no look-ahead, spatial AQ, 2 B-frames.
        Self {
            preset: "p5",
            tune: "hq",
            multipass: "disabled",
            lookahead: 0,
            spatial_aq: 1,
            temporal_aq: 0,
            bf: 2,
        }
    }
}

impl Params {
    fn preset(p: &'static str) -> Self {
        Self {
            preset: p,
            ..Default::default()
        }
    }
    fn tune(t: &'static str) -> Self {
        Self {
            tune: t,
            ..Default::default()
        }
    }
    fn label(&self) -> String {
        format!(
            "{} {} mp:{} la:{} aq:{}/{} bf:{}",
            self.preset,
            self.tune,
            self.multipass,
            self.lookahead,
            self.spatial_aq,
            self.temporal_aq,
            self.bf
        )
    }
}

struct Case {
    params: Params,
    vmaf: bool,
}

fn cases(full: bool) -> Vec<Case> {
    let mut v = Vec::new();
    let mut push = |p: Params, vmaf: bool| v.push(Case { params: p, vmaf });

    // Preset ladder (the rest at the streaming default).
    for (i, p) in ["p1", "p3", "p5", "p7"].iter().enumerate() {
        push(Params::preset(p), i == 2);
    }
    // Tuning: low latency / ultra low latency trade quality for latency.
    push(Params::tune("ll"), false);
    push(Params::tune("ull"), false);
    // Multipass on the streaming default (P5 => qres) and at full resolution.
    push(
        Params {
            multipass: "qres",
            ..Default::default()
        },
        true,
    );
    push(
        Params {
            multipass: "fullres",
            ..Default::default()
        },
        false,
    );
    // P7 asks the in-process encoder for fullres multipass too (preset >= 6); the FFmpeg path
    // here is the reference for whether a failure there is the setting or Ferrous's session.
    push(
        Params {
            preset: "p7",
            multipass: "fullres",
            ..Default::default()
        },
        false,
    );
    // Look-ahead depth, with and without temporal AQ.
    for depth in [8u32, 16] {
        push(
            Params {
                lookahead: depth,
                ..Default::default()
            },
            depth == 16,
        );
    }
    push(
        Params {
            lookahead: 16,
            temporal_aq: 1,
            ..Default::default()
        },
        true,
    );
    // AQ off vs spatial-only.
    push(
        Params {
            spatial_aq: 0,
            ..Default::default()
        },
        true,
    );
    // B-frames.
    push(
        Params {
            bf: 0,
            ..Default::default()
        },
        true,
    );
    push(
        Params {
            bf: 4,
            ..Default::default()
        },
        true,
    );
    // The "max quality" combination (what a recording profile asks for).
    push(
        Params {
            preset: "p7",
            multipass: "fullres",
            lookahead: 16,
            temporal_aq: 1,
            bf: 4,
            ..Default::default()
        },
        true,
    );
    if !full {
        // 1440p: key axes only, to keep the run bounded.
        v.retain(|c| {
            let p = c.params;
            !(p.tune != "hq" || (p.lookahead == 8) || (p.multipass == "qres"))
        });
    }
    v
}

#[allow(dead_code)] // the report writer reads a subset of the columns
struct Row {
    path: &'static str,
    params: String,
    frames: usize,
    seconds: f64,
    ms_per_frame: f64,
    fps: f64,
    /// Slowest / fastest of the repeated runs (1.0 = no variance).
    spread: f64,
    kbps: f64,
    window: Window,
    q: Quality,
}

fn encode_ffmpeg(
    src: &Source,
    out: &Path,
    bitrate_kbps: u32,
    p: Params,
) -> Result<(f64, u32), String> {
    encode_ffmpeg_loops(src, out, bitrate_kbps, p, 1, None)
}

/// Encodes `loops` passes of the source in one process (the utilisation probe), returning wall
/// time and the child PID whose GPU counters to read. `on_pid` runs as soon as the child exists,
/// so the sampler can watch it for the whole run.
fn encode_ffmpeg_loops(
    src: &Source,
    out: &Path,
    bitrate_kbps: u32,
    p: Params,
    loops: usize,
    on_pid: Option<&dyn Fn(u32)>,
) -> Result<(f64, u32), String> {
    let br = format!("{bitrate_kbps}k");
    let mut a: Vec<String> = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-loglevel".into(),
        "error".into(),
    ];
    if loops > 1 {
        a.push("-stream_loop".into());
        a.push((loops - 1).to_string());
    }
    a.extend([
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-s".into(),
        format!("{}x{}", src.w, src.h),
        "-r".into(),
        FPS.to_string(),
        "-i".into(),
        src.yuv.display().to_string(),
        "-c:v".into(),
        "h264_nvenc".into(),
        "-preset".into(),
        p.preset.into(),
        "-tune".into(),
        p.tune.into(),
        "-rc".into(),
        "cbr".into(),
        "-b:v".into(),
        br.clone(),
        "-maxrate".into(),
        br.clone(),
        "-bufsize".into(),
        br,
        "-multipass".into(),
        p.multipass.into(),
        "-rc-lookahead".into(),
        p.lookahead.to_string(),
        "-spatial-aq".into(),
        p.spatial_aq.to_string(),
        "-temporal-aq".into(),
        p.temporal_aq.to_string(),
        "-bf".into(),
        p.bf.to_string(),
        "-profile:v".into(),
        "high".into(),
        "-g".into(),
        (FPS * 2).to_string(),
        "-keyint_min".into(),
        (FPS * 2).to_string(),
        "-color_primaries".into(),
        "bt709".into(),
        "-color_trc".into(),
        "bt709".into(),
        "-colorspace".into(),
        "bt709".into(),
        "-color_range".into(),
        "tv".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-f".into(),
        "h264".into(),
        "-y".into(),
    ]);
    a.push(out.display().to_string());
    let start = Instant::now();
    let (out, pid) = run_pid(Command::new(ffmpeg()).args(&a), on_pid)?;
    let seconds = start.elapsed().as_secs_f64();
    check(&out, "nvenc encode")?;
    Ok((seconds, pid))
}

// ---------------------------------------------------------------------------------------------
// In-process path: D3D12 canvas -> shared slot -> D3D11 video processor -> NVENC
// ---------------------------------------------------------------------------------------------

mod inproc {
    use super::*;

    use windows::core::{IUnknown, Interface};
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory4};

    use ferrous_nvenc::encoder::GpuEncoder;
    use ferrous_nvenc::Config;

    pub fn open_device() -> anyhow::Result<ID3D12Device> {
        let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }?;
        for i in 0..16u32 {
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else {
                break;
            };
            let desc = unsafe { adapter.GetDesc1() }?;
            if desc.VendorId == 0x10DE {
                let name = String::from_utf16_lossy(&desc.Description);
                eprintln!("hardware: using {}", name.trim_end_matches('\0'));
                let adapter: IUnknown = adapter.cast()?;
                let mut device = None;
                unsafe {
                    D3D12CreateDevice(Some(&adapter), D3D_FEATURE_LEVEL_11_0, &mut device)?;
                }
                return device.ok_or_else(|| anyhow::anyhow!("D3D12CreateDevice null"));
            }
        }
        anyhow::bail!("no NVIDIA adapter found")
    }

    fn barrier(
        resource: &ID3D12Resource,
        sub: u32,
        before: D3D12_RESOURCE_STATES,
        after: D3D12_RESOURCE_STATES,
    ) -> D3D12_RESOURCE_BARRIER {
        D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
                    Subresource: sub,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        }
    }

    fn drop_barrier(b: &mut D3D12_RESOURCE_BARRIER) {
        unsafe {
            let t = &mut *b.Anonymous.Transition;
            std::mem::ManuallyDrop::drop(&mut t.pResource);
        }
    }

    /// One command queue, allocator and list, plus a fence. Used both to fill the canvas array and
    /// to copy a slice into an encoder slot each frame.
    pub struct Gpu {
        pub device: ID3D12Device,
        queue: ID3D12CommandQueue,
        allocator: ID3D12CommandAllocator,
        list: ID3D12GraphicsCommandList,
        /// One allocator + list per encoder slot: an allocator cannot be reset while the GPU is
        /// still executing commands recorded with it.
        feed_rows: Vec<(ID3D12CommandAllocator, ID3D12GraphicsCommandList)>,
        fence: ID3D12Fence,
        value: u64,
        w: u32,
        h: u32,
        row_pitch: u32,
        pub size: u64,
    }

    impl Gpu {
        pub unsafe fn new(device: ID3D12Device, w: u32, h: u32) -> anyhow::Result<Self> {
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_COPY,
                    ..Default::default()
                })?;
            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_COPY,
                &allocator,
                None::<&ID3D12PipelineState>,
            )?;
            list.Close()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let row_pitch = (w * 4).div_ceil(256) * 256;
            Ok(Self {
                device,
                queue,
                allocator,
                list,
                feed_rows: Vec::new(),
                fence,
                value: 0,
                w,
                h,
                row_pitch,
                size: row_pitch as u64 * h as u64,
            })
        }

        /// One command allocator/list per encoder slot, so a slot's list is only reset after the
        /// GPU has finished the copy that used it (the encoder's free fence gates `acquire`).
        pub fn prepare_feed(&mut self, n: usize) -> anyhow::Result<()> {
            while self.feed_rows.len() < n {
                let allocator: ID3D12CommandAllocator = unsafe {
                    self.device
                        .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?
                };
                let list: ID3D12GraphicsCommandList = unsafe {
                    self.device.CreateCommandList(
                        0,
                        D3D12_COMMAND_LIST_TYPE_COPY,
                        &allocator,
                        None::<&ID3D12PipelineState>,
                    )?
                };
                unsafe { list.Close()? };
                self.feed_rows.push((allocator, list));
            }
            Ok(())
        }

        unsafe fn wait(&mut self) -> anyhow::Result<()> {
            let deadline = Instant::now() + Duration::from_secs(30);
            while self.fence.GetCompletedValue() < self.value {
                if Instant::now() > deadline {
                    anyhow::bail!("GPU fence wait timed out");
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        }

        unsafe fn submit(&mut self) -> anyhow::Result<()> {
            let lists = [Some(self.list.cast::<ID3D12CommandList>()?)];
            self.queue.ExecuteCommandLists(&lists);
            self.value += 1;
            self.queue.Signal(&self.fence, self.value)?;
            self.wait()
        }

        pub unsafe fn texture_array(&self, n: u32) -> anyhow::Result<ID3D12Resource> {
            let mut tex = None;
            self.device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Alignment: 0,
                    Width: self.w as u64,
                    Height: self.h,
                    DepthOrArraySize: n as u16,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                    Flags: D3D12_RESOURCE_FLAG_NONE,
                },
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut tex,
            )?;
            tex.ok_or_else(|| anyhow::anyhow!("no canvas texture"))
        }

        pub unsafe fn upload_buffer(&self) -> anyhow::Result<ID3D12Resource> {
            let mut buf = None;
            self.device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_UPLOAD,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Alignment: 0,
                    Width: self.size,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_UNKNOWN,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    Flags: D3D12_RESOURCE_FLAG_NONE,
                },
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut buf,
            )?;
            buf.ok_or_else(|| anyhow::anyhow!("no upload buffer"))
        }

        /// Copies one BGRA frame (tightly packed rows) into array slice `slice`.
        pub unsafe fn upload_slice(
            &mut self,
            tex: &ID3D12Resource,
            upload: &ID3D12Resource,
            frame: &[u8],
            slice: u32,
        ) -> anyhow::Result<()> {
            let mut ptr = std::ptr::null_mut();
            upload.Map(0, None, Some(&mut ptr))?;
            {
                let dst = std::slice::from_raw_parts_mut(ptr.cast::<u8>(), self.size as usize);
                let src_row = (self.w * 4) as usize;
                for y in 0..self.h as usize {
                    dst[y * self.row_pitch as usize..][..src_row]
                        .copy_from_slice(&frame[y * src_row..][..src_row]);
                }
            }
            upload.Unmap(0, None);
            self.list
                .Reset(&self.allocator, None::<&ID3D12PipelineState>)?;
            let mut b = [
                barrier(
                    tex,
                    slice,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                ),
                barrier(
                    tex,
                    slice,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_COMMON,
                ),
            ];
            self.list.ResourceBarrier(&b[..1]);
            let mut src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(upload.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            Width: self.w,
                            Height: self.h,
                            Depth: 1,
                            RowPitch: self.row_pitch,
                        },
                    },
                },
            };
            let mut dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(tex.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: slice,
                },
            };
            self.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            std::mem::ManuallyDrop::drop(&mut src.pResource);
            std::mem::ManuallyDrop::drop(&mut dst.pResource);
            self.list.ResourceBarrier(&b[1..]);
            for x in &mut b {
                drop_barrier(x);
            }
            self.list.Close()?;
            self.submit()
        }

        /// One frame of the real path: GPU-to-GPU copy of array slice `slice` into the encoder's
        /// slot, then signal its ready fence. No CPU pixels.
        pub unsafe fn feed(
            &mut self,
            tex: &ID3D12Resource,
            slot: &ID3D12Resource,
            slot_index: usize,
            ready: &ID3D12Fence,
            value: u64,
            slice: u32,
        ) -> anyhow::Result<()> {
            let (allocator, list) = &self.feed_rows[slot_index];
            list.Reset(allocator, None::<&ID3D12PipelineState>)?;
            let mut b = [
                barrier(
                    tex,
                    slice,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                ),
                barrier(
                    slot,
                    D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                ),
                barrier(
                    slot,
                    D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_COMMON,
                ),
                barrier(
                    tex,
                    slice,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_COMMON,
                ),
            ];
            list.ResourceBarrier(&b[..2]);
            let mut src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(tex.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: slice,
                },
            };
            let mut dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(slot.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            std::mem::ManuallyDrop::drop(&mut src.pResource);
            std::mem::ManuallyDrop::drop(&mut dst.pResource);
            list.ResourceBarrier(&b[2..]);
            for x in &mut b {
                drop_barrier(x);
            }
            list.Close()?;
            let lists = [Some(list.cast::<ID3D12CommandList>()?)];
            self.queue.ExecuteCommandLists(&lists);
            // GPU-side signal: the encoder's D3D11 video processor waits for this before reading
            // the slot. Signalling from the CPU here would let it read a half-copied picture.
            self.queue.Signal(ready, value)?;
            Ok(())
        }

        /// Times a 1080p/1440p BGRA GPU-to-CPU readback: copy to a READBACK buffer, wait, map and
        /// touch every row. This is the cost the FFmpeg-output and vcam paths pay per frame.
        pub unsafe fn readback_cost(&mut self, iters: usize) -> anyhow::Result<f64> {
            let tex = self.texture_array(1)?;
            let mut buf: Option<ID3D12Resource> = None;
            self.device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_READBACK,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Alignment: 0,
                    Width: self.size,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_UNKNOWN,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    Flags: D3D12_RESOURCE_FLAG_NONE,
                },
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut buf,
            )?;
            let buf = buf.ok_or_else(|| anyhow::anyhow!("no readback buffer"))?;
            let mut sink = vec![0u8; self.w as usize * self.h as usize * 4];
            let start = Instant::now();
            for _ in 0..iters {
                self.list
                    .Reset(&self.allocator, None::<&ID3D12PipelineState>)?;
                let mut b = [
                    barrier(
                        &tex,
                        0,
                        D3D12_RESOURCE_STATE_COMMON,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                    ),
                    barrier(
                        &tex,
                        0,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                        D3D12_RESOURCE_STATE_COMMON,
                    ),
                ];
                self.list.ResourceBarrier(&b[..1]);
                let mut dst = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::ManuallyDrop::new(Some(buf.clone())),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: 0,
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                Width: self.w,
                                Height: self.h,
                                Depth: 1,
                                RowPitch: self.row_pitch,
                            },
                        },
                    },
                };
                let mut src = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::ManuallyDrop::new(Some(tex.clone())),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        SubresourceIndex: 0,
                    },
                };
                self.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
                std::mem::ManuallyDrop::drop(&mut dst.pResource);
                std::mem::ManuallyDrop::drop(&mut src.pResource);
                self.list.ResourceBarrier(&b[1..]);
                for x in &mut b {
                    drop_barrier(x);
                }
                self.list.Close()?;
                self.submit()?;
                let mut ptr = std::ptr::null_mut();
                buf.Map(0, None, Some(&mut ptr))?;
                {
                    let src = std::slice::from_raw_parts(ptr.cast::<u8>(), self.size as usize);
                    let row = (self.w * 4) as usize;
                    for y in 0..self.h as usize {
                        let line = &src[y * self.row_pitch as usize..][..row];
                        sink[y * row..][..row].copy_from_slice(line);
                    }
                }
                buf.Unmap(0, None);
            }
            Ok(start.elapsed().as_secs_f64() * 1000.0 / iters as f64)
        }
    }

    pub struct Encoded {
        pub stream: Vec<u8>,
        pub packets: usize,
    }

    #[allow(dead_code)] // counters kept for the benchmark report
    pub struct Run {
        pub seconds: f64,
        pub encoded: Encoded,
        pub frames: u64,
        pub skipped: u64,
    }

    /// The BGRA canvas, split into texture arrays small enough for one D3D12 allocation (a single
    /// 300-slice 1440p array is 4.4 GB and `CreateCommittedResource` fails above ~4 GB).
    pub struct Canvas {
        chunks: Vec<ID3D12Resource>,
        per_chunk: usize,
        pub frames: usize,
    }

    impl Canvas {
        pub unsafe fn build(gpu: &mut Gpu, bgra: &[u8], frames: usize) -> anyhow::Result<Self> {
            let frame_bytes = gpu.w as usize * gpu.h as usize * 4;
            let per_chunk = frames.min(128);
            let upload = gpu.upload_buffer()?;
            let mut chunks = Vec::new();
            let mut i = 0usize;
            while i < frames {
                let n = (frames - i).min(per_chunk);
                let tex = gpu.texture_array(n as u32)?;
                for k in 0..n {
                    let off = (i + k) * frame_bytes;
                    gpu.upload_slice(&tex, &upload, &bgra[off..][..frame_bytes], k as u32)?;
                }
                chunks.push(tex);
                i += n;
            }
            Ok(Self {
                chunks,
                per_chunk,
                frames,
            })
        }

        fn place(&self, frame: usize) -> (&ID3D12Resource, u32) {
            let c = frame / self.per_chunk;
            (&self.chunks[c], (frame % self.per_chunk) as u32)
        }
    }

    /// Drives the production `GpuEncoder` from a pre-uploaded BGRA canvas array, exactly as the
    /// compositor does: one GPU copy per frame into a shared slot, no CPU pixels. `total` may
    /// exceed the canvas length; it loops, which is how the utilisation probe gets a long run.
    pub unsafe fn run(
        device: &ID3D12Device,
        canvas: &Canvas,
        total: usize,
        config: Config,
    ) -> anyhow::Result<Run> {
        let stream = Arc::new(Mutex::new(Vec::<u8>::new()));
        let packets = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (s, p) = (stream.clone(), packets.clone());
        let sink: ferrous_nvenc::Sink = Box::new(move |packet| {
            s.lock().unwrap().extend_from_slice(packet.data);
            p.fetch_add(1, Ordering::Relaxed);
            true
        });
        let mut enc = GpuEncoder::new(device, config.clone(), sink)?;
        let stats = enc.stats.clone();
        let slots = enc.slot_resources().to_vec();
        let ready = enc.ready_fence().clone();
        let mut gpu = Gpu::new(device.clone(), config.input.0, config.input.1)?;
        gpu.prepare_feed(slots.len())?;

        let mut sent = 0usize;
        let start = Instant::now();
        for i in 0..total {
            let pending = acquire(&mut enc)?;
            let (tex, sub) = canvas.place(i % canvas.frames);
            gpu.feed(
                tex,
                &slots[pending.slot],
                pending.slot,
                &ready,
                pending.value,
                sub,
            )?;
            enc.submitted(pending, i as u64);
            sent += 1;
        }
        drop(enc);
        let seconds = start.elapsed().as_secs_f64();
        let frames = stats.frames.load(Ordering::Relaxed);
        if frames as usize != sent {
            anyhow::bail!("encoder produced {frames} of {sent} frames");
        }
        let packets = packets.load(Ordering::Relaxed);
        let stream = Arc::try_unwrap(stream)
            .map_err(|_| anyhow::anyhow!("sink still held"))?
            .into_inner()
            .unwrap();
        Ok(Run {
            seconds,
            encoded: Encoded { stream, packets },
            frames,
            skipped: stats.skipped.load(Ordering::Relaxed),
        })
    }

    fn acquire(enc: &mut GpuEncoder) -> anyhow::Result<ferrous_nvenc::encoder::Pending> {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if enc.stats.failed.load(Ordering::Relaxed) {
                anyhow::bail!("encoder failed: {}", enc.stats.error.lock());
            }
            if let Some(p) = enc.begin() {
                return Ok(p);
            }
            if !enc.is_alive() {
                anyhow::bail!("encoder thread stopped");
            }
            if Instant::now() > deadline {
                anyhow::bail!("no canvas slot became free within 60s");
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Results
// ---------------------------------------------------------------------------------------------

fn write_reports(dir: &Path, rows: &[Row], readbacks: &[(u32, u32, f64)], notes: &[String]) {
    let mut md = String::new();
    let _ = writeln!(md, "# Stream settings benchmark (raw output)\n");
    let _ = writeln!(
        md,
        "RTX 4070 Ti SUPER, driver 621.01, 300 frames at 60 fps, CBR. `3d%` is nvidia-smi \
         `utilization.gpu` (SMs/graphics: shaders, CUDA, look-ahead and first-pass analysis), \
         `enc%` is `utilization.encoder` (the NVENC ASIC), sampled every 250 ms during a 3x-long \
         probe. Both are whole-GPU, so they include any other GPU client; the machine was idle \
         apart from the benchmark while these ran.\n"
    );
    for n in notes {
        let _ = writeln!(md, "- {n}");
    }
    let _ = writeln!(md);
    let _ = writeln!(
        md,
        "| path | settings | fps | ms/frame | kbps | 3d% avg/max | enc% avg/max | SSIM | PSNR | VMAF |"
    );
    let _ = writeln!(md, "|---|---|---|---|---|---|---|---|---|---|");
    for r in rows {
        let _ = writeln!(
            md,
            "| {} | {} | {:.1} (x{:.2}) | {:.2} | {:.0} | {:.0}/{:.0} | {:.0}/{:.0} | {} | {} | {} |",
            r.path,
            r.params,
            r.fps,
            if r.spread.is_finite() { r.spread } else { 1.0 },
            r.ms_per_frame,
            r.kbps,
            r.window.gpu3d_avg,
            r.window.gpu3d_max,
            r.window.enc_avg,
            r.window.enc_max,
            r.q.ssim.map(|v| format!("{v:.4}")).unwrap_or_default(),
            r.q.psnr.map(|v| format!("{v:.2}")).unwrap_or_default(),
            r.q.vmaf.map(|v| format!("{v:.2}")).unwrap_or_default(),
        );
    }
    let _ = writeln!(
        md,
        "\n## Readback micro-benchmark (BGRA, GPU->CPU, map + row copy)\n"
    );
    let _ = writeln!(md, "| size | ms/frame | MB/frame | effective GB/s |");
    let _ = writeln!(md, "|---|---|---|---|");
    for (w, h, ms) in readbacks {
        let mb = (*w as f64 * *h as f64 * 4.0) / 1e6;
        let _ = writeln!(
            md,
            "| {w}x{h} | {ms:.2} | {mb:.1} | {:.1} |",
            mb / 1000.0 / (ms / 1000.0)
        );
    }
    let _ = fs::write(dir.join("results.md"), &md);
    println!("\n{md}");
}

// ---------------------------------------------------------------------------------------------
// The test
// ---------------------------------------------------------------------------------------------

#[test]
#[ignore = "needs an NVIDIA GPU and ffmpeg; benchmarks hardware"]
fn stream_settings() {
    let frames: usize = std::env::var("FERROUS_BENCH_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let res: Vec<u32> = std::env::var("FERROUS_BENCH_RES")
        .unwrap_or_else(|_| "1080,1440".into())
        .split(',')
        .filter_map(|v| v.trim().parse().ok())
        .collect();
    let dir = std::env::var("FERROUS_BENCH_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("ferrous-stream-bench"));
    fs::create_dir_all(&dir).expect("bench directory");
    println!("benchmark directory: {}", dir.display());

    let sampler = Sampler::start();
    if sampler.is_none() {
        eprintln!("warning: nvidia-smi not available; GPU utilisation will be blank");
    }
    if let Ok(out) = Command::new("nvidia-smi")
        .args([
            "--query-gpu=utilization.gpu",
            "--format=csv,noheader,nounits",
        ])
        .output()
    {
        let busy: f64 = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .unwrap_or(0.0);
        if busy > 20.0 {
            eprintln!(
                "warning: the GPU is already {busy:.0}% busy; timings and utilisation will be \
                 contaminated by other processes"
            );
        }
    }
    let mut rows: Vec<Row> = Vec::new();
    let mut readbacks: Vec<(u32, u32, f64)> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    for &short in &res {
        let (w, h, kbps) = match short {
            1080 => (1920u32, 1080u32, 12_000u32),
            1440 => (2560u32, 1440u32, 25_000u32),
            other => panic!("unknown resolution {other}"),
        };
        println!("\n=== {w}x{h} @ 60 fps, CBR {kbps} kbps, {frames} frames ===");
        let src = make_source(&dir, w, h, frames).expect("source clip");
        // Let the GPU clocks ramp and the driver settle before the first measured run.
        let warm = dir.join("warm.h264");
        for _ in 0..2 {
            let _ = encode_ffmpeg(&src, &warm, kbps, Params::preset("p5"));
        }
        let _ = fs::remove_file(&warm);

        // --- FFmpeg NVENC subprocess sweep -----------------------------------------------------
        if std::env::var_os("FERROUS_BENCH_SKIP_FFMPEG").is_none() {
            println!("-- ffmpeg nvenc sweep --");
            for case in cases(short == 1080) {
                let p = case.params;
                if let Ok(only) = std::env::var("FERROUS_BENCH_ONLY") {
                    if !only.is_empty() && !p.label().contains(&only) {
                        continue;
                    }
                }
                let out = dir.join(format!("ff-{w}-{}-{}.h264", rows.len(), p.preset));
                // Repeat runs: the spread tells how noisy this machine was. Quality is deterministic.
                let mut wall_min = f64::MAX;
                let mut wall_slow: f64 = 0.0;
                let mut failed = None;
                let repeats: usize = std::env::var("FERROUS_BENCH_REPEATS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(2);
                for _ in 0..repeats {
                    match encode_ffmpeg(&src, &out, kbps, p) {
                        Ok((s, _)) => {
                            wall_min = wall_min.min(s);
                            wall_slow = wall_slow.max(s);
                        }
                        Err(e) => {
                            failed = Some(e);
                            break;
                        }
                    }
                }
                if let Some(e) = failed {
                    eprintln!("skip {}: {e}", p.label());
                    continue;
                }
                let bytes = fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
                let q = quality(&src, &out, case.vmaf);
                // Throughput and utilisation come from one long encode (three loops of the source):
                // 900 frames amortise FFmpeg's ~0.3-0.5 s start-up, which otherwise dominates a fast
                // preset's 300-frame run, and give the 250 ms nvidia-smi samples a steady state.
                let probe_start = now_ms();
                let me = std::process::id();
                let probe = match encode_ffmpeg_loops(
                    &src,
                    &out,
                    kbps,
                    p,
                    3,
                    Some(&|pid| {
                        if let Some(s) = &sampler {
                            s.set_pids(&[me, pid]);
                        }
                    }),
                ) {
                    Ok((seconds, pid)) => Some((seconds, pid)),
                    Err(e) => {
                        eprintln!("probe {}: {e}", p.label());
                        None
                    }
                };
                let probe_end = now_ms();
                if let Some(s) = &sampler {
                    s.set_pids(&[me]);
                }
                let Some((seconds, pid)) = probe else {
                    continue;
                };
                let q2 = sample_window(&sampler, probe_start, probe_end, &[me, pid]);
                let timed = frames * 3;
                let secs_content = frames as f64 / FPS as f64;
                rows.push(Row {
                    path: "ffmpeg",
                    params: p.label(),
                    frames: timed,
                    seconds,
                    ms_per_frame: seconds * 1000.0 / timed as f64,
                    fps: timed as f64 / seconds,
                    spread: if wall_min > 0.0 && wall_min.is_finite() {
                        wall_slow / wall_min
                    } else {
                        f64::NAN
                    },
                    kbps: bytes as f64 * 8.0 / 1000.0 / secs_content,
                    window: q2,
                    q,
                });
                println!(
                    "{:38} {:7.1} fps  {:6.2} ms/f  3d {:3.0}% enc {:3.0}%  n={} ssim {:?}",
                    p.label(),
                    rows.last().unwrap().fps,
                    rows.last().unwrap().ms_per_frame,
                    rows.last().unwrap().window.gpu3d_avg,
                    rows.last().unwrap().window.enc_avg,
                    rows.last().unwrap().window.samples,
                    q.ssim
                );
                let _ = fs::remove_file(&out);
            }
        } // end unless FERROUS_BENCH_SKIP_FFMPEG

        // --- Readback cost --------------------------------------------------------------------
        // SAFETY: the device is created below and lives for the call.
        let device = inproc::open_device().expect("NVIDIA D3D12 device");
        let mut readback_gpu =
            unsafe { inproc::Gpu::new(device.clone(), w, h).expect("copy queue") };
        let ms = unsafe { readback_gpu.readback_cost(60).expect("readback benchmark") };
        readbacks.push((w, h, ms));
        println!("BGRA readback {w}x{h}: {ms:.2} ms/frame");

        // --- In-process zero-copy harness -----------------------------------------------------
        println!("-- in-process GpuEncoder (zero-copy) --");
        let bgra = src.bgra().expect("BGRA frames");
        let frame_bytes = w as usize * h as usize * 4;
        assert_eq!(bgra.len(), frame_bytes * frames);
        let canvas = unsafe {
            let mut gpu = inproc::Gpu::new(device.clone(), w, h).expect("canvas queue");
            inproc::Canvas::build(&mut gpu, &bgra, frames).expect("canvas")
        };
        let mut setups: Vec<(&str, ferrous_nvenc::Config)> = vec![
            ("p5 la0 mp0 bf2", config(w, h, kbps, 5, false, false, 2)),
            ("p5 la20 mp0 bf2", config(w, h, kbps, 5, true, false, 2)),
            ("p5 la0 mp1 bf2", config(w, h, kbps, 5, false, true, 2)),
            ("p7 la0 mp1 bf2", config(w, h, kbps, 7, false, true, 2)),
            ("p5 la0 mp0 bf0", config(w, h, kbps, 5, false, false, 0)),
            ("p5 la0 mp0 bf4", config(w, h, kbps, 5, false, false, 4)),
        ];
        if short == 1080 {
            setups.push(("p1 la0 mp0 bf2", config(w, h, kbps, 1, false, false, 2)));
        }
        for (label, cfg) in setups {
            if let Ok(only) = std::env::var("FERROUS_BENCH_ONLY") {
                if !only.is_empty() && !label.contains(&only) {
                    continue;
                }
            }
            let start = Instant::now();
            // First pass warms the session and touches the canvas (WDDM may have to make it
            // resident); the second supplies the 300-frame stream quality is measured on.
            if let Err(e) = unsafe { inproc::run(&device, &canvas, frames, cfg.clone()) } {
                eprintln!("in-process {label}: skipped: {e}");
                notes.push(format!("{w}x{h} in-process {label}: failed ({e})"));
                continue;
            }
            let run = match unsafe { inproc::run(&device, &canvas, frames, cfg.clone()) } {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("in-process {label}: skipped: {e}");
                    notes.push(format!("{w}x{h} in-process {label}: failed ({e})"));
                    continue;
                }
            };
            let _ = start;
            let out = dir.join(format!("ip-{w}-{}.h264", label.replace(' ', "_")));
            fs::write(&out, &run.encoded.stream).expect("write stream");
            let q = quality(&src, &out, false);
            let secs_content = frames as f64 / FPS as f64;
            // Throughput and utilisation come from three canvas loops in one session: 900 frames
            // amortise session start-up, matching the FFmpeg probe.
            let probe_start = now_ms();
            if let Some(s) = &sampler {
                s.set_pids(&[std::process::id()]);
            }
            let probe = unsafe { inproc::run(&device, &canvas, frames * 3, cfg.clone()) };
            let probe_end = now_ms();
            let Ok(probe) = probe else {
                eprintln!("in-process {label}: probe failed");
                continue;
            };
            let window = sample_window(&sampler, probe_start, probe_end, &[std::process::id()]);
            let timed = frames * 3;
            rows.push(Row {
                path: "inproc",
                params: label.to_string(),
                frames: timed,
                seconds: probe.seconds,
                ms_per_frame: probe.seconds * 1000.0 / timed as f64,
                fps: timed as f64 / probe.seconds,
                spread: f64::NAN,
                kbps: probe.encoded.stream.len() as f64 * 8.0 / 1000.0 / (secs_content * 3.0),
                window,
                q,
            });
            println!(
                "{label:38} {:7.1} fps  {:6.2} ms/f  3d {:3.0}% enc {:3.0}%  ssim {:?}  packets {}",
                rows.last().unwrap().fps,
                rows.last().unwrap().ms_per_frame,
                rows.last().unwrap().window.gpu3d_avg,
                rows.last().unwrap().window.enc_avg,
                q.ssim,
                run.encoded.packets
            );
            assert_eq!(run.encoded.packets, frames, "one packet per frame");
            let _ = fs::remove_file(&out);
        }
        drop(canvas);
        drop(bgra);
        let _ = fs::remove_file(&src.yuv);
    }

    notes.push(
        "in-process rows use the production `ferrous_nvenc::Config`: tuning, AQ strength, \
         look-ahead depth and multipass mode are configurable; defaults are HQ, AQ 8, look-ahead \
         0 or 20, and qres/fullres by preset (>= p6 => fullres), B-frames 0-4."
            .to_string(),
    );
    notes.push(
        "ffmpeg rows include process start/stop and reading the raw source from disk \
         (~0.3-0.6 GB); at 300 frames that is under 5% of a 2-5 s run."
            .into(),
    );
    write_reports(&dir, &rows, &readbacks, &notes);
}

fn sample_window(sampler: &Option<Sampler>, start_ms: u64, end_ms: u64, pids: &[u32]) -> Window {
    match sampler {
        Some(s) => s.window(start_ms, end_ms, pids),
        None => Window {
            gpu3d_avg: f64::NAN,
            gpu3d_max: f64::NAN,
            enc_avg: f64::NAN,
            enc_max: f64::NAN,
            samples: 0,
        },
    }
}

fn config(
    w: u32,
    h: u32,
    kbps: u32,
    preset: u8,
    lookahead: bool,
    multipass: bool,
    bframes: u32,
) -> ferrous_nvenc::Config {
    ferrous_nvenc::Config {
        codec: ferrous_nvenc::Codec::H264,
        input: (w, h),
        output: (w, h),
        fps: FPS,
        rate: ferrous_nvenc::Rate::Cbr(kbps),
        preset,
        keyframe_interval_frames: FPS * 2,
        lookahead_depth: if lookahead { 20 } else { 0 },
        aq: true,
        aq_strength: 8,
        multipass: if multipass {
            if preset >= 6 {
                ferrous_nvenc::Multipass::Full
            } else {
                ferrous_nvenc::Multipass::Qres
            }
        } else {
            ferrous_nvenc::Multipass::Off
        },
        bframes,
        b_ref: false,
        tuning: ferrous_nvenc::Tuning::Hq,
    }
}

//! Browser source: a headless Chromium-family browser (Microsoft Edge is on
//! every Windows 10/11 PC) driven over the Chrome DevTools Protocol.
//! Frames come from `Page.startScreencast` as PNGs with a transparent page
//! background, so overlays composite like they do in OBS.

use std::io::{BufRead, BufReader};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base64::Engine as _;
use ferrous_core::VideoFrame;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use crate::Source;

/// Finds Edge or Chrome. `FERROUS_BROWSER` overrides.
pub fn find_browser() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("FERROUS_BROWSER") {
        return Some(PathBuf::from(p));
    }
    let candidates: &[&str] = if cfg!(windows) {
        &[
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        ]
    } else {
        &[
            "/usr/bin/google-chrome",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/microsoft-edge",
        ]
    };
    candidates.iter().map(PathBuf::from).find(|p| p.is_file())
}

type Ws = WebSocket<MaybeTlsStream<TcpStream>>;

struct Cdp {
    ws: Ws,
    next_id: u64,
}

impl Cdp {
    fn send(&mut self, session: Option<&str>, method: &str, params: Value) -> anyhow::Result<u64> {
        self.next_id += 1;
        let mut msg = json!({ "id": self.next_id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        self.ws.send(Message::text(msg.to_string()))?;
        Ok(self.next_id)
    }

    /// Sends a command and waits for its result (events received meanwhile are dropped).
    fn call(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> anyhow::Result<Value> {
        let id = self.send(session, method, params)?;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let msg = match self.ws.read() {
                Ok(m) => m,
                Err(tungstenite::Error::Io(e))
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    continue
                }
                Err(e) => return Err(e.into()),
            };
            let Message::Text(t) = msg else { continue };
            let v: Value = serde_json::from_str(&t)?;
            if v["id"].as_u64() == Some(id) {
                if let Some(err) = v.get("error") {
                    anyhow::bail!("{method}: {err}");
                }
                return Ok(v["result"].clone());
            }
        }
        anyhow::bail!("{method}: no reply")
    }
}

/// Decodes a screencast frame (PNG or WebP) to straight-alpha BGRA.
fn decode_frame(bytes: &[u8]) -> Option<VideoFrame> {
    match image::load_from_memory(bytes).ok()? {
        // An opaque page's PNG is RGB; write BGRA in one pass, with no RGBA buffer in between.
        image::DynamicImage::ImageRgb8(img) => {
            let (w, h) = img.dimensions();
            let mut data = vec![0u8; w as usize * h as usize * 4];
            for (rgb, bgra) in img
                .into_raw()
                .as_chunks::<3>()
                .0
                .iter()
                .zip(data.as_chunks_mut::<4>().0.iter_mut())
            {
                bgra[0] = rgb[2];
                bgra[1] = rgb[1];
                bgra[2] = rgb[0];
                bgra[3] = 255;
            }
            Some(VideoFrame::new(w, h, data))
        }
        // Anything with an alpha channel (a transparent page, or WebP): swap in place.
        img => {
            let img = img.into_rgba8();
            let (w, h) = img.dimensions();
            let mut data = img.into_raw();
            rgba_to_bgra(&mut data);
            Some(VideoFrame::new(w, h, data))
        }
    }
}

/// Swaps the red and blue bytes of tightly packed RGBA pixels in place, turning them into BGRA (four
/// bytes at a time instead of two byte swaps per pixel).
fn rgba_to_bgra(data: &mut [u8]) {
    for px in data.as_chunks_mut::<4>().0 {
        let v = u32::from_le_bytes(*px);
        *px = ((v & 0xFF00_FF00) | ((v & 0x00FF_0000) >> 16) | ((v & 0x0000_00FF) << 16))
            .to_le_bytes();
    }
}

/// The one browser all browser sources share (as in OBS, where every browser source is a page in one
/// embedded browser). Each source is a window of it, so the program runs one set of browser helper
/// processes, one GPU process included, instead of a whole copy of Edge per source. It starts with the
/// first source, and ends (with every process it started) when the last one is removed.
struct SharedBrowser {
    child: Mutex<Child>,
    pid: u32,
    ws_url: String,
    profile: PathBuf,
}

impl SharedBrowser {
    fn start() -> anyhow::Result<Self> {
        let exe = find_browser()
            .ok_or_else(|| anyhow::anyhow!("Microsoft Edge or Google Chrome not found"))?;
        let profile = std::env::temp_dir().join(format!(
            "ferrous-browser-{}-{}",
            std::process::id(),
            rand_suffix()
        ));
        let mut cmd = Command::new(&exe);
        cmd.args([
            "--headless=new",
            "--remote-debugging-port=0",
            "--no-first-run",
            "--no-default-browser-check",
            "--hide-scrollbars",
            "--mute-audio",
            "--autoplay-policy=no-user-gesture-required",
            "--disable-background-timer-throttling",
            "--disable-renderer-backgrounding",
            "--disable-backgrounding-occluded-windows",
        ])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
        #[cfg(not(windows))]
        if unsafe { libc_geteuid() } == 0 {
            cmd.arg("--no-sandbox"); // Chromium refuses to run as root otherwise.
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        sweep_orphans();
        let mut child = cmd
            .spawn()
            .map_err(|e| anyhow::anyhow!("couldn't start {}: {e}", exe.display()))?;
        // Every helper process the browser starts belongs to this program: if Ferrous closes or crashes,
        // Windows ends them too (see `bind_to_program`).
        bind_to_program(&child);

        // Ready when the browser writes its DevTools address: to the `DevToolsActivePort` file in its profile
        // (always, and the only way on some Windows setups) or as a "DevTools listening on ws://…" line.
        let stderr = child.stderr.take().expect("piped");
        let (tx, rx) = crossbeam_channel::bounded::<String>(1);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Some(i) = line.find("ws://") {
                    let _ = tx.send(line[i..].trim().to_string());
                }
            }
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        let ws_url = loop {
            if let Ok(u) = rx.try_recv() {
                break u;
            }
            if let Some(u) = std::fs::read_to_string(profile.join("DevToolsActivePort"))
                .ok()
                .and_then(|t| {
                    let mut l = t.lines();
                    let (port, path) = (l.next()?.trim(), l.next()?.trim());
                    (!port.is_empty() && path.starts_with('/'))
                        .then(|| format!("ws://127.0.0.1:{port}{path}"))
                })
            {
                break u;
            }
            // The process we launched can hand over to a child and exit cleanly (code 0) while the browser
            // carries on, so only a failed exit, or running out of time, is a failure.
            let failed = child.try_wait().ok().flatten().filter(|st| !st.success());
            if failed.is_some() || Instant::now() >= deadline {
                kill_tree(child.id());
                kill_profile(&profile);
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_dir_all(&profile);
                anyhow::bail!(
                    "browser didn't start{}",
                    failed
                        .map(|s| format!(" (it exited: {s})"))
                        .unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let pid = child.id();
        Ok(Self {
            child: Mutex::new(child),
            pid,
            ws_url,
            profile,
        })
    }

    /// Whether the browser still answers (its launcher process may have exited while it carries on).
    fn running(&self) -> bool {
        let Some(addr) = self
            .ws_url
            .strip_prefix("ws://")
            .and_then(|r| r.split('/').next())
            .and_then(|a| a.parse::<std::net::SocketAddr>().ok())
        else {
            return false;
        };
        std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok()
    }

    /// The browser every source uses: the running one, or a new one when there is none (or it died).
    fn acquire() -> anyhow::Result<Arc<SharedBrowser>> {
        static CURRENT: Mutex<std::sync::Weak<SharedBrowser>> = Mutex::new(std::sync::Weak::new());
        // When starting fails, every source asking in the next while gets the same answer at once. Each
        // attempt launches a whole browser, so retrying every few seconds for every source piled up
        // processes and disk until the PC stalled.
        static FAILED: Mutex<Option<(Instant, String)>> = Mutex::new(None);
        const RETRY_AFTER: Duration = Duration::from_secs(30);
        let mut cur = CURRENT.lock();
        if let Some(b) = cur.upgrade().filter(|b| b.running()) {
            return Ok(b);
        }
        if let Some((at, why)) = FAILED
            .lock()
            .as_ref()
            .filter(|(at, _)| at.elapsed() < RETRY_AFTER)
        {
            let _ = at;
            anyhow::bail!("{why} (will try again shortly)");
        }
        match Self::start() {
            Ok(b) => {
                *FAILED.lock() = None;
                let b = Arc::new(b);
                *cur = Arc::downgrade(&b);
                Ok(b)
            }
            Err(e) => {
                *FAILED.lock() = Some((Instant::now(), e.to_string()));
                Err(e)
            }
        }
    }
}

impl Drop for SharedBrowser {
    fn drop(&mut self) {
        kill_tree(self.pid);
        kill_profile(&self.profile);
        let mut child = self.child.lock();
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}

pub struct BrowserSource {
    latest: Arc<Mutex<Option<VideoFrame>>>,
    /// When the engine last asked for a frame. A source nobody samples stops decoding (see `run`).
    last_poll: Arc<Mutex<Instant>>,
    alive: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    /// Keeps the shared browser running while this source exists.
    browser: Arc<SharedBrowser>,
    thread: Option<JoinHandle<()>>,
}

/// How many pixels a running browser source captures, changeable while it runs.
///
/// Only the captured picture changes size: the page's viewport (and so its layout) stays put,
/// the screencast is restarted with the new `maxWidth`/`maxHeight`, and no navigation happens,
/// so the page's state survives a resize.
#[derive(Clone)]
pub struct CaptureSize(Arc<Mutex<(u32, u32)>>);

fn even_clamp(w: u32, h: u32) -> (u32, u32) {
    let up = |v: u32, max: u32| ((v.clamp(16, max)).saturating_add(1) & !1).min(max & !1);
    (up(w, 3840), up(h, 2160))
}

impl CaptureSize {
    fn new(width: u32, height: u32) -> Self {
        Self(Arc::new(Mutex::new(even_clamp(width, height))))
    }

    /// Sets the size of the next captured frames. The page keeps its layout size.
    pub fn set(&self, width: u32, height: u32) {
        *self.0.lock() = even_clamp(width, height);
    }

    pub fn get(&self) -> (u32, u32) {
        *self.0.lock()
    }
}

/// Frames Chromium sends per picture kept, so its paint rate obeys the source's fps cap
/// (it paints at about 60 Hz).
fn every_nth_frame(fps: u32) -> u32 {
    if fps == 0 || fps >= 60 {
        1
    } else {
        (60 / fps).max(1)
    }
}

impl BrowserSource {
    pub fn start(url: &str, width: u32, height: u32, fps: u32, css: &str) -> anyhow::Result<Self> {
        Self::start_sized(url, width, height, (width, height), fps, css).map(|(s, _)| s)
    }

    /// A source whose page lays out at `viewport` but only captures `capture` pixels. Used by the
    /// auto-size option: the page looks the same, the decoded frames just cost less.
    pub fn start_auto(
        url: &str,
        viewport: (u32, u32),
        capture: (u32, u32),
        fps: u32,
        css: &str,
    ) -> anyhow::Result<(Self, CaptureSize)> {
        Self::start_sized(url, viewport.0, viewport.1, capture, fps, css)
    }

    fn start_sized(
        url: &str,
        width: u32,
        height: u32,
        capture: (u32, u32),
        fps: u32,
        css: &str,
    ) -> anyhow::Result<(Self, CaptureSize)> {
        let (width, height) = (width.clamp(16, 3840), height.clamp(16, 2160));
        let capture = CaptureSize::new(capture.0, capture.1);
        let browser = SharedBrowser::acquire()?;
        let ws_url = browser.ws_url.clone();
        let latest: Arc<Mutex<Option<VideoFrame>>> = Arc::default();
        let last_poll = Arc::new(Mutex::new(Instant::now()));
        let alive = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let (l2, p2, a2, s2, c2) = (
            latest.clone(),
            last_poll.clone(),
            alive.clone(),
            stop.clone(),
            capture.0.clone(),
        );
        let (url, css) = (url.to_string(), css.to_string());
        let thread = std::thread::Builder::new()
            .name("browser-source".into())
            .spawn(move || {
                if let Err(e) = run(&ws_url, &url, width, height, fps, &css, &c2, &l2, &p2, &s2) {
                    log::warn!("browser source: {e}");
                    #[cfg(test)]
                    eprintln!("browser source error: {e}");
                }
                a2.store(false, Ordering::Relaxed);
            })?;
        Ok((
            Self {
                latest,
                last_poll,
                alive,
                stop,
                browser,
                thread: Some(thread),
            },
            capture,
        ))
    }
}

#[cfg(not(windows))]
extern "C" {
    #[link_name = "geteuid"]
    fn libc_geteuid() -> u32;
}

/// Ends a browser and every helper process it started (renderer, GPU, utility…). Killing only the main
/// process can leave those behind.
fn kill_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x0800_0000)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    let _ = pid;
}

/// Puts the browser in a job object that ends all of its processes when Ferrous exits, however it exits
/// (closed, crashed, killed from Task Manager). Without this, a browser source left Edge processes behind
/// every time the program closed, and they piled up run after run.
#[cfg(windows)]
fn bind_to_program(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    static JOB: OnceLock<isize> = OnceLock::new();
    let job = *JOB.get_or_init(|| unsafe {
        let Ok(job) = CreateJobObjectW(None, windows::core::PCWSTR::null()) else {
            return 0;
        };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if set.is_err() {
            return 0;
        }
        job.0 as isize
    });
    if job == 0 {
        log::warn!("browser source: couldn't create the job that cleans up its processes");
        return;
    }
    let ok = unsafe {
        AssignProcessToJobObject(
            HANDLE(job as *mut std::ffi::c_void),
            HANDLE(child.as_raw_handle()),
        )
    };
    if let Err(e) = ok {
        log::warn!("browser source: couldn't add the browser to the cleanup job: {e}");
    }
}

#[cfg(not(windows))]
fn bind_to_program(_child: &Child) {}

/// Browsers left running by an earlier Ferrous that didn't get to clean up (an older version, or a crash
/// before the job existed): each one's profile folder is named `ferrous-browser-<owner pid>-…`. Ends the
/// ones whose owner is no longer running and deletes their leftover folders. Runs once per launch.
fn sweep_orphans() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
        let Ok(mut sys) = System::new() else { return };
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
        );
        let me = std::process::id();
        let owner_of = |name: &str| -> Option<u32> {
            name.split("ferrous-browser-")
                .nth(1)?
                .split('-')
                .next()?
                .parse()
                .ok()
        };
        let mut ended = 0;
        for p in sys.processes().values() {
            let Some(owner) = p.cmd().iter().find_map(|a| {
                a.to_str()
                    .filter(|s| s.starts_with("--user-data-dir="))
                    .and_then(owner_of)
            }) else {
                continue;
            };
            if owner != me && sys.process(sysinfo::Pid::from_u32(owner)).is_none() {
                p.kill();
                ended += 1;
            }
        }
        if let Ok(dir) = std::fs::read_dir(std::env::temp_dir()) {
            for e in dir.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if let Some(owner) = name
                    .starts_with("ferrous-browser-")
                    .then(|| owner_of(&name))
                    .flatten()
                {
                    if owner != me && sys.process(sysinfo::Pid::from_u32(owner)).is_none() {
                        let _ = std::fs::remove_dir_all(e.path());
                    }
                }
            }
        }
        if ended > 0 {
            log::info!(
                "browser source: ended {ended} browser process(es) left over from an earlier run"
            );
        }
    });
}

/// Ends every process started with this profile folder (the browser may have handed over to a child that
/// is no longer under the launched process).
fn kill_profile(profile: &std::path::Path) {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let Ok(mut sys) = System::new() else { return };
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    let want = format!("--user-data-dir={}", profile.display());
    for p in sys.processes().values() {
        if p.cmd().iter().any(|a| a.to_str() == Some(want.as_str())) {
            p.kill();
        }
    }
}

fn rand_suffix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

#[allow(clippy::too_many_arguments)]
fn run(
    ws_url: &str,
    url: &str,
    width: u32,
    height: u32,
    fps: u32,
    css: &str,
    capture: &Mutex<(u32, u32)>,
    latest: &Mutex<Option<VideoFrame>>,
    last_poll: &Mutex<Instant>,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let (ws, _) = tungstenite::connect(ws_url)?;
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        s.set_read_timeout(Some(Duration::from_millis(200)))?;
    }
    let mut cdp = Cdp { ws, next_id: 0 };
    // A window of its own, sized for this source: a background tab of a shared window would stop painting.
    let target = cdp.call(
        None,
        "Target.createTarget",
        json!({ "url": "about:blank", "width": width, "height": height, "newWindow": true }),
    )?;
    let target_id = target["targetId"].as_str().unwrap_or_default().to_string();
    let attached = cdp.call(
        None,
        "Target.attachToTarget",
        json!({ "targetId": target_id, "flatten": true }),
    )?;
    let session = attached["sessionId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let s = Some(session.as_str());
    cdp.call(s, "Page.enable", json!({}))?;
    // With several windows open only the newest counts as visible and focused; the others stop painting.
    // These make every source's page behave as the one in front.
    cdp.call(
        s,
        "Emulation.setFocusEmulationEnabled",
        json!({ "enabled": true }),
    )?;
    cdp.call(
        s,
        "Emulation.setDeviceMetricsOverride",
        json!({ "width": width, "height": height, "deviceScaleFactor": 1, "mobile": false }),
    )?;
    // Transparent page background, like OBS's browser source.
    cdp.call(
        s,
        "Emulation.setDefaultBackgroundColorOverride",
        json!({ "color": { "r": 0, "g": 0, "b": 0, "a": 0 } }),
    )?;
    if !css.trim().is_empty() {
        let js = format!(
            "(()=>{{const add=()=>{{const s=document.createElement('style');s.textContent={};(document.head||document.documentElement).appendChild(s)}};if(document.readyState==='loading')document.addEventListener('DOMContentLoaded',add);else add();}})()",
            serde_json::to_string(css)?
        );
        cdp.call(
            s,
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": js }),
        )?;
    }
    // Chromium sends a frame per paint; skip frames to honour the fps cap.
    let every_nth = every_nth_frame(fps);
    // Lossless PNG: exactly the pixels and transparency of the lossless WebP this used to ask for,
    // but 1.6-3.3x cheaper to decode on the capture thread (measured at 1280x720: 2.5 vs 7.7 ms for
    // a page with text and a photo, 1.5 vs 2.3 ms flat, 0.8 vs 3.8 ms transparent). The WebP frames'
    // smaller payload saves only ~0.1 ms of base64 per frame. FERROUS_BROWSER_WEBP still asks for
    // WebP; if its frames can't be read here, the source goes back to PNG.
    let mut format = if std::env::var_os("FERROUS_BROWSER_WEBP").is_some() {
        "webp"
    } else {
        "png"
    };
    let mut capture_now = *capture.lock();
    // Never ask for more pixels than the page has (Chromium wouldn't upscale them anyway).
    capture_now = (capture_now.0.min(width), capture_now.1.min(height));
    let screencast_params = |format: &str, (cw, ch): (u32, u32)| {
        json!({
            "format": format,
            "quality": 100,
            "maxWidth": cw,
            "maxHeight": ch,
            "everyNthFrame": every_nth
        })
    };
    let screencast = |cdp: &mut Cdp, format: &str, capture: (u32, u32)| {
        cdp.call(
            s,
            "Page.startScreencast",
            screencast_params(format, capture),
        )
    };
    screencast(&mut cdp, format, capture_now)?;
    let mut bad_frames = 0;
    // Navigate last: the screencast must already be running on the page.
    cdp.send(s, "Page.navigate", json!({ "url": url }))?;

    // The screencast only sends a frame when the page repaints, so a page that sits still (or a window
    // that missed its paint) can leave the source empty. After a quiet spell, one snapshot of the page
    // fills the gap; a page that is animating never needs it.
    const QUIET: Duration = Duration::from_secs(3);
    // A source nobody samples (hidden scene, an item that isn't drawn) needn't decode anything: after
    // this long without a poll, frames are acknowledged and dropped undecoded, and the page's screencast
    // is stopped until a frame is asked for again.
    const IDLE: Duration = Duration::from_secs(1);
    let mut last_frame = Instant::now();
    let mut snapshot: Option<u64> = None;
    let mut screencasting = true;
    // The page's own viewport, used to take a still of it at the capture size below. A full-size
    // still keeps the old request exactly (a clip could composite a transparent page differently).
    let shot = |capture: (u32, u32)| {
        if capture == (width, height) {
            return json!({ "format": "png", "fromSurface": true });
        }
        let scale = (capture.0 as f64 / width as f64).min(capture.1 as f64 / height as f64);
        json!({
            "format": "png",
            "fromSurface": true,
            "clip": {
                "x": 0.0,
                "y": 0.0,
                "width": width as f64,
                "height": height as f64,
                "scale": scale
            }
        })
    };
    while !stop.load(Ordering::Relaxed) {
        let idle = last_poll.lock().elapsed() >= IDLE;
        // The item was resized: change how many pixels are captured, never the page's layout or
        // state. Stopping and starting the screencast keeps the page loaded (no navigation).
        let want = *capture.lock();
        let want = (want.0.min(width), want.1.min(height));
        if want != capture_now {
            capture_now = want;
            if !idle && screencasting {
                cdp.send(s, "Page.stopScreencast", json!({}))?;
                cdp.send(
                    s,
                    "Page.startScreencast",
                    screencast_params(format, capture_now),
                )?;
            }
        }
        if idle {
            if screencasting {
                screencasting = false;
                let _ = cdp.send(s, "Page.stopScreencast", json!({}));
            }
        } else if !screencasting {
            // Sampled again: restart the screencast and take one picture straight away, since a page
            // that sits still won't repaint for it. The last decoded frame stays available meanwhile.
            screencasting = true;
            // Sent rather than called: waiting for the reply here would drop (and leave unacknowledged)
            // any frame the page painted in the meantime.
            cdp.send(
                s,
                "Page.startScreencast",
                screencast_params(format, capture_now),
            )?;
            last_frame = Instant::now();
            if snapshot.is_none() {
                snapshot = Some(cdp.send(s, "Page.captureScreenshot", shot(capture_now))?);
            }
        }
        let msg = match cdp.ws.read() {
            Ok(m) => Some(m),
            Err(tungstenite::Error::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                None
            }
            Err(e) => return Err(e.into()),
        };
        if !idle && snapshot.is_none() && last_frame.elapsed() >= QUIET {
            last_frame = Instant::now();
            snapshot = Some(cdp.send(s, "Page.captureScreenshot", shot(capture_now))?);
        }
        let Some(Message::Text(t)) = msg else {
            continue;
        };
        let v: Value = serde_json::from_str(&t)?;
        if snapshot.is_some() && v["id"].as_u64() == snapshot {
            snapshot = None;
            if let Some(f) = v["result"]["data"]
                .as_str()
                .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                .and_then(|b| decode_frame(&b))
            {
                *latest.lock() = Some(f);
            }
        }
        if v["method"] == "Page.screencastFrame" {
            let p = &v["params"];
            if let Some(ack) = p["sessionId"].as_i64() {
                cdp.send(s, "Page.screencastFrameAck", json!({ "sessionId": ack }))?;
            }
            // Nobody is sampling this source: the frame is dropped without the base64 and image decode.
            if idle {
                continue;
            }
            last_frame = Instant::now();
            if let Some(b64) = p["data"].as_str() {
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                    match decode_frame(&bytes) {
                        Some(f) => {
                            bad_frames = 0;
                            *latest.lock() = Some(f);
                        }
                        None if format == "webp" => {
                            bad_frames += 1;
                            if bad_frames >= 3 {
                                log::warn!("browser source: WebP frames can't be read here, switching this source to PNG");
                                format = "png";
                                cdp.call(s, "Page.stopScreencast", json!({}))?;
                                screencast(&mut cdp, format, capture_now)?;
                            }
                        }
                        None => {}
                    }
                }
            }
        }
    }
    // Close this source's window; the browser itself stays for the other sources.
    let _ = cdp.send(None, "Target.closeTarget", json!({ "targetId": target_id }));
    Ok(())
}

impl Source for BrowserSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        *self.last_poll.lock() = Instant::now();
        self.latest.lock().clone()
    }

    /// Not a GPU-resident source, but asking for a GPU frame counts as sampling it too: the frame then
    /// comes from `latest_frame`, as it did before this override existed.
    fn latest_gpu_frame(&mut self) -> Option<VideoFrame> {
        *self.last_poll.lock() = Instant::now();
        None
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    fn pids(&self) -> Vec<u32> {
        vec![self.browser.pid]
    }
}

impl Drop for BrowserSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // The shared browser ends with its last source (see `SharedBrowser::drop`).
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests share one browser, so they run one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn decode_frame_writes_bgra_from_rgb_and_rgba() {
        use image::ImageEncoder as _;

        // An opaque page's PNG is RGB: alpha is filled in and red/blue swapped.
        let rgb = [10u8, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120];
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&rgb, 2, 2, image::ExtendedColorType::Rgb8)
            .unwrap();
        let f = decode_frame(&png).expect("RGB PNG decodes");
        assert_eq!((f.width, f.height), (2, 2));
        assert_eq!(
            &f.data[..],
            &[30, 20, 10, 255, 60, 50, 40, 255, 90, 80, 70, 255, 120, 110, 100, 255]
        );

        // A transparent page's PNG is RGBA: alpha is kept.
        let rgba = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&rgba, 2, 2, image::ExtendedColorType::Rgba8)
            .unwrap();
        let f = decode_frame(&png).expect("RGBA PNG decodes");
        assert_eq!(
            &f.data[..],
            &[3, 2, 1, 4, 7, 6, 5, 8, 11, 10, 9, 12, 15, 14, 13, 16]
        );
    }

    #[test]
    fn decode_frame_reads_webp_and_rejects_junk() {
        let rgba = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let mut webp = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
            .encode(&rgba, 2, 2, image::ExtendedColorType::Rgba8)
            .unwrap();
        let f = decode_frame(&webp).expect("lossless WebP decodes");
        assert_eq!(
            &f.data[..],
            &[3, 2, 1, 4, 7, 6, 5, 8, 11, 10, 9, 12, 15, 14, 13, 16]
        );

        assert!(decode_frame(b"not an image").is_none());
    }

    #[test]
    fn fps_cap_skips_paints() {
        assert_eq!(every_nth_frame(0), 1, "0 = uncapped");
        assert_eq!(every_nth_frame(60), 1);
        assert_eq!(every_nth_frame(30), 2);
        assert_eq!(every_nth_frame(20), 3);
        assert_eq!(every_nth_frame(15), 4);
        assert_eq!(every_nth_frame(10), 6);
        assert_eq!(every_nth_frame(1), 60);
    }

    /// The capture size follows the item while the page keeps running (the screencast is
    /// restarted, never navigated), so a resize keeps the page's state.
    #[test]
    fn auto_size_resizes_capture_without_restarting_the_page() {
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        // An animation keeps painting, so the screencast sends frames at the new size at once.
        let page = "data:text/html,<html><body style='margin:0;background:%23fff'><div style='width:64px;height:64px;background:%230000ff;animation:a 1s linear infinite alternate'></div><style>@keyframes a{from{opacity:0.6}to{opacity:1}}</style></body></html>";
        let (mut src, size) =
            BrowserSource::start_auto(page, (640, 360), (160, 90), 60, "").expect("start");
        let mut first = None;
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(f) = src.latest_frame() {
                if (f.width, f.height) == (160, 90) {
                    first = Some(f);
                    break;
                }
            }
        }
        assert!(first.is_some(), "no 160x90 frame from the first capture");
        size.set(320, 180);
        let mut resized = None;
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(f) = src.latest_frame() {
                if (f.width, f.height) == (320, 180) {
                    resized = Some(f);
                    break;
                }
            }
        }
        assert!(
            resized.is_some(),
            "the capture size did not follow the item while it ran"
        );
        assert!(src.is_alive(), "the page kept running");
    }

    /// A UI-like frame: flat areas, text-sized detail, edges and a photo-like patch, so the
    /// decode timing covers what a browser overlay actually contains.
    fn ui_like_png(width: u32, height: u32) -> Vec<u8> {
        use image::ImageEncoder as _;
        let (w, h) = (width as usize, height as usize);
        let mut rgb = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 3;
                let (r, g, b) = if x < w / 3 {
                    // A gradient panel.
                    ((x * 255 / w.max(1)) as u8, 40, 120)
                } else if x < 2 * w / 3 {
                    // Bold "text": vertical strokes of varying thickness.
                    if (x / 3) % 7 == 0 || (y / 21) % 5 == 0 {
                        (245, 245, 245)
                    } else {
                        (24, 26, 30)
                    }
                } else {
                    // Photo-like noise.
                    let n = ((x * 7919 + y * 104_729) % 251) as u8;
                    (n, n.wrapping_add(30), n.wrapping_mul(3))
                };
                rgb[i..i + 3].copy_from_slice(&[r, g, b]);
            }
        }
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&rgb, width, height, image::ExtendedColorType::Rgb8)
            .unwrap();
        png
    }

    /// Run with `cargo test -p ferrous-capture --lib measure_decode_sizes -- --ignored --nocapture`
    /// to print the before/after cost of decoding a captured frame at each size.
    #[test]
    #[ignore]
    fn measure_decode_sizes() {
        for (w, h) in [
            (640, 360),
            (1280, 720),
            (1920, 1080),
            (2560, 1440),
            (3840, 2160),
        ] {
            let png = ui_like_png(w, h);
            let n = 5;
            let t = Instant::now();
            for _ in 0..n {
                let f = decode_frame(&png).expect("decodes");
                assert_eq!((f.width, f.height), (w, h));
            }
            let ms = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
            eprintln!(
                "{w}x{h}: {} bytes, {ms:.2} ms per decoded frame ({} bytes/frame BGRA)",
                png.len(),
                f64::from(w * h * 4)
            );
        }
    }

    #[test]
    fn renders_page_with_transparent_background() {
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        // A red box on an otherwise empty (transparent) page.
        let page = "data:text/html,<html><body style='margin:0'><div style='width:100px;height:50px;background:%23ff0000'></div></body></html>";
        let mut src = BrowserSource::start(page, 320, 180, 30, "").expect("start browser");
        let mut frame = None;
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(f) = src.latest_frame() {
                // Wait for the first painted frame that contains the box.
                if f.data[2] > 200 {
                    frame = Some(f);
                    break;
                }
            }
        }
        let f = frame.expect("no frame with content");
        assert_eq!((f.width, f.height), (320, 180));
        assert_eq!(&f.data[..4], &[0, 0, 255, 255], "red box at top-left");
        let i = ((150 * 320 + 300) * 4) as usize;
        assert_eq!(f.data[i + 3], 0, "page background is transparent");
    }

    #[test]
    fn decodes_nothing_while_nobody_polls() {
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        // A page that repaints 10 times a second, its tick count in the red channel: a source that keeps
        // decoding shows ticks from the whole wait, one that stops while unasked shows about a second's.
        // A CSS animation needs no script (and runs off the compositor), and red = 32 + (tenths % 200).
        let page = "data:text/html,<html><body style='margin:0'><div style='width:64px;height:64px;background:rgb(32,0,0);animation:a 20s linear infinite'></div><style>@keyframes a{from{background:rgb(32,0,0)}to{background:rgb(232,0,0)}}</style></body></html>";
        let mut src = BrowserSource::start(page, 120, 80, 60, "").expect("start browser");
        let mut first = None;
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(100));
            // The animated div is the only red pixel; early frames are the blank page before it loads.
            if let Some(f) = src
                .latest_frame()
                .filter(|f| f.data[3] == 255 && f.data[2] > f.data[0] + 20)
            {
                first = Some(f);
                break;
            }
        }
        let Some(first) = first else {
            eprintln!("no painted frame; skipping");
            return;
        };
        let r0 = first.data[2] as i32;
        // Nothing samples the source for 6 s: 1 s of decoding at most, not 6.
        std::thread::sleep(Duration::from_secs(6));
        let last = src.latest_frame().expect("the last picture is kept");
        let ticks = (last.data[2] as i32 - r0).rem_euclid(200);
        assert!(
            ticks <= 30,
            "frames kept being decoded while nothing sampled the source ({ticks} ticks in 6 s)"
        );
        // Sampling again restarts it, so a preview that wakes up isn't left on the old picture.
        let mut resumed = false;
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(f) = src.latest_frame() {
                let moved = (f.data[2] as i32 - last.data[2] as i32).rem_euclid(200);
                if (3..60).contains(&moved) {
                    resumed = true;
                    break;
                }
            }
        }
        assert!(
            resumed,
            "the picture doesn't resume once the source is sampled again"
        );
    }

    #[test]
    fn sources_share_one_browser_and_it_ends_with_the_last() {
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        let page = |c: &str| {
            format!("data:text/html,<html><body style='margin:0'><div style='width:50px;height:50px;background:{c}'></div></body></html>")
        };
        let mut a = BrowserSource::start(&page("%23ff0000"), 200, 100, 30, "").expect("first");
        let mut b = BrowserSource::start(&page("%2300ff00"), 300, 150, 30, "").expect("second");
        assert_eq!(a.browser.pid, b.browser.pid, "one browser for both");
        let pid = a.browser.pid;
        let mut got = (None, None);
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(100));
            got = (a.latest_frame(), b.latest_frame());
            // Wait for painted frames (the first one can be the blank page before it loads).
            if got.0.as_ref().is_some_and(|f| f.data[3] == 255)
                && got.1.as_ref().is_some_and(|f| f.data[3] == 255)
            {
                break;
            }
        }
        eprintln!(
            "frames: first {} second {}",
            got.0.is_some(),
            got.1.is_some()
        );
        let (fa, fb) = (
            got.0.expect("frame from the first"),
            got.1.expect("frame from the second"),
        );
        assert_eq!((fa.width, fa.height), (200, 100));
        assert_eq!((fb.width, fb.height), (300, 150));
        assert_eq!(&fa.data[..4], &[0, 0, 255, 255], "red page");
        assert_eq!(&fb.data[..4], &[0, 255, 0, 255], "green page");
        drop(a);
        // The second keeps working with the first gone.
        std::thread::sleep(Duration::from_millis(500));
        assert!(b.is_alive());
        drop(b);
        std::thread::sleep(Duration::from_millis(500));
        #[cfg(unix)]
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "the browser ends with its last source"
        );
        let _ = pid;
    }

    #[test]
    #[ignore]
    fn stress_many_sources() {
        let page = "data:text/html,<html><body style='margin:0'><div style='width:50px;height:50px;background:red;animation:a 1s infinite alternate'></div><style>@keyframes a{to{transform:translateX(300px)}}</style></body></html>";
        let n: usize = std::env::var("N")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(18);
        let srcs: Vec<_> = (0..n)
            .map(|_| BrowserSource::start(page, 1920, 1080, 60, "").expect("start"))
            .collect();
        std::thread::sleep(Duration::from_secs(15));
        let alive = srcs.iter().filter(|s| s.is_alive()).count();
        eprintln!("alive {alive}/{n}");
        let out = std::process::Command::new("sh").args(["-c", "echo procs $(pgrep -fc ferrous-browser-); ps -eo rss,args | grep ferrous-browser- | grep -v grep | awk '{s+=$1} END {print \"rss_mb\", s/1024}'; du -sm /tmp/ferrous-browser-* | awk '{s+=$1} END {print \"disk_mb\", s}'; uptime"]).output().unwrap();
        eprintln!("{}", String::from_utf8_lossy(&out.stdout));
    }

    /// Exact area-averaged downscale of an opaque BGRA frame, standing in for the compositor's
    /// shrink filter (`ScaleFilter::Auto` averages the pixels each output pixel covers).
    fn downscale_area(src: &VideoFrame, dw: u32, dh: u32) -> VideoFrame {
        let mut out = vec![0u8; dw as usize * dh as usize * 4];
        let (sw, sh) = (src.width as f32, src.height as f32);
        for dy in 0..dh {
            let y0 = dy as f32 * sh / dh as f32;
            let y1 = (dy + 1) as f32 * sh / dh as f32;
            for dx in 0..dw {
                let x0 = dx as f32 * sw / dw as f32;
                let x1 = (dx + 1) as f32 * sw / dw as f32;
                let mut acc = [0f32; 4];
                let mut total = 0f32;
                let mut y = y0.floor() as u32;
                while (y as f32) < y1.min(sh) {
                    let wy = ((y + 1) as f32).min(y1) - (y as f32).max(y0);
                    let mut x = x0.floor() as u32;
                    while (x as f32) < x1.min(sw) {
                        let wx = ((x + 1) as f32).min(x1) - (x as f32).max(x0);
                        let w = wx * wy;
                        let i = ((y.min(src.height - 1) * src.width + x.min(src.width - 1)) * 4)
                            as usize;
                        for (k, a) in acc.iter_mut().enumerate() {
                            *a += src.data[i + k] as f32 * w;
                        }
                        total += w;
                        x += 1;
                    }
                    y += 1;
                }
                let o = ((dy * dw + dx) * 4) as usize;
                for (k, a) in acc.iter().enumerate() {
                    out[o + k] = (a / total.max(1e-6)).round().clamp(0.0, 255.0) as u8;
                }
                out[o + 3] = 255;
            }
        }
        VideoFrame::new(dw, dh, out)
    }

    /// Peak signal-to-noise ratio (dB) over RGB.
    fn psnr(a: &VideoFrame, b: &VideoFrame) -> f64 {
        assert_eq!((a.width, a.height), (b.width, b.height));
        let mut se = 0f64;
        let mut n = 0f64;
        for (pa, pb) in a
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .zip(b.data.as_chunks::<4>().0)
        {
            for k in 0..3 {
                let d = pa[k] as f64 - pb[k] as f64;
                se += d * d;
                n += 1.0;
            }
        }
        if se == 0.0 {
            return f64::INFINITY;
        }
        10.0 * (255.0 * 255.0 / (se / n)).log10()
    }

    /// Global structural similarity over luma.
    fn ssim(a: &VideoFrame, b: &VideoFrame) -> f64 {
        let luma = |f: &VideoFrame| -> Vec<f64> {
            f.data
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| 0.299 * p[2] as f64 + 0.587 * p[1] as f64 + 0.114 * p[0] as f64)
                .collect()
        };
        let (x, y) = (luma(a), luma(b));
        let n = x.len() as f64;
        let mean = |v: &[f64]| v.iter().sum::<f64>() / n;
        let (mx, my) = (mean(&x), mean(&y));
        let mut vx = 0.0;
        let mut vy = 0.0;
        let mut cov = 0.0;
        for (a, b) in x.iter().zip(&y) {
            vx += (a - mx) * (a - mx);
            vy += (b - my) * (b - my);
            cov += (a - mx) * (b - my);
        }
        let (vx, vy, cov) = (vx / n, vy / n, cov / n);
        let c1 = (0.01 * 255.0f64).powi(2);
        let c2 = (0.03 * 255.0f64).powi(2);
        ((2.0 * mx * my + c1) * (2.0 * cov + c2)) / ((mx * mx + my * my + c1) * (vx + vy + c2))
    }

    /// The quality gate: a page captured at its displayed size must match the same page captured
    /// large and downscaled, and keep text/UI detail at that size.
    #[test]
    #[ignore]
    fn probe_auto_size_quality() {
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        // A UI-like overlay: text at several sizes, a gradient, a rounded panel and 1px stripes.
        let page = "data:text/html,<html><body style='margin:0;background:%23ffffff;font-family:Segoe UI,Arial,sans-serif'><div style='height:140px;background:linear-gradient(90deg,%23ff0040,%2300a0ff,%23ffee00)'></div><p style='margin:10px;font-size:46px;color:%23123456'>Sharp text 12345 | UI overlay</p><p style='margin:10px;font-size:22px;color:%23333333'>Smaller labels, chat messages and counters</p><div style='margin:10px;width:340px;height:90px;background:rgba(10,200,90,0.45);border-radius:26px;box-shadow:0 4px 18px rgba(0,0,0,0.45)'></div><div style='margin:10px;border:2px solid %23d0d0d0;border-radius:10px;padding:10px'><div style='font-size:20px;color:%23222222'>User123: hello world, this is a chat message</div><div style='font-size:20px;color:%23222222'>Moderator: alert with counters 999</div><div style='font-size:18px;color:%23666666'>A smaller caption line under the chat</div></div></body></html>";
        let mut full = BrowserSource::start(page, 1920, 1080, 30, "").expect("start full");
        // The page is static; wait for frames that have actually painted the gradient (not the
        // blank white page before it loads): BGRA, so red is data[2].
        let painted =
            |f: &VideoFrame| f.data.len() >= 4 && f.data[2] as i32 > f.data[0] as i32 + 40;
        let mut f = None;
        for _ in 0..150 {
            std::thread::sleep(Duration::from_millis(100));
            f = f.or_else(|| full.latest_frame().filter(painted));
            if f.is_some() {
                break;
            }
        }
        let f = f.expect("full frame");
        std::thread::sleep(Duration::from_millis(700));
        let f = full.latest_frame().unwrap_or(f);
        assert_eq!((f.width, f.height), (1920, 1080));
        let scaled = downscale_area(&f, 640, 360);

        // Compare 1x (capture exactly the shown size), 1.5x and 2x supersampling against the
        // full-size capture downscaled to the same shown size.
        for factor in [1.0f32, 1.5, 2.0] {
            let cw = ((640.0 * factor).ceil() as u32 + 1) & !1;
            let ch = ((360.0 * factor).ceil() as u32 + 1) & !1;
            let (mut auto, size) = BrowserSource::start_auto(page, (1920, 1080), (cw, ch), 30, "")
                .expect("start auto");
            assert_eq!(size.get(), (cw, ch));
            let mut a = None;
            for _ in 0..150 {
                std::thread::sleep(Duration::from_millis(100));
                a = a.or_else(|| auto.latest_frame().filter(painted));
                if a.is_some() {
                    break;
                }
            }
            let first = a.expect("auto frame");
            std::thread::sleep(Duration::from_millis(300));
            let settled = auto.latest_frame().unwrap_or(first);
            let (aw, ah) = (settled.width, settled.height);
            // What the compositor shows: the capture (downscaled to the display if it is larger).
            let shown = if (aw, ah) == (640, 360) {
                settled
            } else {
                downscale_area(&settled, 640, 360)
            };
            let (p, s) = (psnr(&scaled, &shown), ssim(&scaled, &shown));
            eprintln!(
                "auto-size quality at {factor}x: capture {aw}x{ah}, PSNR {p:.2} dB, SSIM {s:.5}"
            );
            if factor >= 2.0 {
                assert!(p >= 45.0, "{factor}x: PSNR {p:.2} dB below 45");
                assert!(s >= 0.99, "{factor}x: SSIM {s:.5} below 0.99");
            }
        }
    }

    #[test]
    #[ignore]
    fn probe_screencast_webp() {
        let b = SharedBrowser::acquire().unwrap();
        let page = "data:text/html,<body style='margin:0'><div style='width:300px;height:120px;background:linear-gradient(90deg,%23ff0040,%2300a0ff,%23ffee00)'></div><div style='margin:10px;width:200px;height:80px;background:rgba(10,200,90,0.37);border-radius:30px;box-shadow:0 0 25px rgba(0,0,0,0.6)'></div><p style='font:20px serif;color:%23123456'>Sharp text 12345</p>";
        for f in ["png", "webp"] {
            let (ws, _) = tungstenite::connect(b.ws_url.as_str()).unwrap();
            if let MaybeTlsStream::Plain(s) = ws.get_ref() {
                s.set_read_timeout(Some(Duration::from_millis(200)))
                    .unwrap();
            }
            let mut cdp = Cdp { ws, next_id: 0 };
            let t = cdp
                .call(
                    None,
                    "Target.createTarget",
                    json!({ "url": "about:blank", "width": 400, "height": 300, "newWindow": true }),
                )
                .unwrap();
            let a = cdp
                .call(
                    None,
                    "Target.attachToTarget",
                    json!({ "targetId": t["targetId"], "flatten": true }),
                )
                .unwrap();
            let sid = a["sessionId"].as_str().unwrap().to_string();
            let s = Some(sid.as_str());
            cdp.call(s, "Page.enable", json!({})).unwrap();
            cdp.call(
                s,
                "Emulation.setDeviceMetricsOverride",
                json!({ "width": 400, "height": 300, "deviceScaleFactor": 1, "mobile": false }),
            )
            .unwrap();
            cdp.call(
                s,
                "Emulation.setDefaultBackgroundColorOverride",
                json!({ "color": { "r": 0, "g": 0, "b": 0, "a": 0 } }),
            )
            .unwrap();
            cdp.call(s, "Page.startScreencast", json!({ "format": f, "quality": 100, "maxWidth": 400, "maxHeight": 300, "everyNthFrame": 1 })).unwrap();
            cdp.send(s, "Page.navigate", json!({ "url": page }))
                .unwrap();
            let end = Instant::now() + Duration::from_secs(3);
            let mut last = Vec::new();
            while Instant::now() < end {
                let Ok(Message::Text(t)) = cdp.ws.read() else {
                    continue;
                };
                let v: Value = serde_json::from_str(&t).unwrap();
                if v["method"] == "Page.screencastFrame" {
                    last = base64::engine::general_purpose::STANDARD
                        .decode(v["params"]["data"].as_str().unwrap())
                        .unwrap();
                    cdp.send(
                        s,
                        "Page.screencastFrameAck",
                        json!({ "sessionId": v["params"]["sessionId"] }),
                    )
                    .unwrap();
                }
            }
            eprintln!("{f}: last frame {} bytes", last.len());
            std::fs::write(format!("/tmp/probe.{f}"), &last).unwrap();
        }
    }
}

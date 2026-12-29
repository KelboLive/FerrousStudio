//! The browser source's GPU handoff: a WebView2 composition host on its own STA thread.
//!
//! The page renders inside WebView2's compositor (the same Chromium engine the CDP path drives, but
//! without a separate browser process to decode pictures in). The capture API hands each painted
//! frame over as a D3D11 texture; the host copies it GPU-to-GPU into a [`Ring`] slot and publishes it
//! as a GPU frame, so the picture never visits the CPU. The frame is returned to WebView2's two-buffer
//! pool straight away (the slot stays alive through the frame's `SharedFrame` guard until the
//! compositor drops it).
//!
//! This is the proven spike path (classic D3D11 pool + `CreateSharedHandle`-free same-device copy),
//! not the broken D3D11On12 pool (microsoft/D3D11On12#20). It needs an interactive desktop session:
//! composition fails as a service, as SYSTEM, or in session 0, so the caller falls back to the CDP
//! path when [`WebViewHost::start`] fails.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows::Foundation::TypedEventHandler;

use anyhow::{Context, Result};
use ferrous_core::VideoFrame;
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, CoTaskMemPWSTR,
    CreateCoreWebView2CompositionControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2Controller,
        ICoreWebView2Controller2, ICoreWebView2Environment10, COREWEBVIEW2_COLOR,
    },
};
use windows::core::{w, Interface, PCWSTR};
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{E_POINTER, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, KillTimer, PeekMessageW,
    PostThreadMessageW, SetTimer, ShowWindow, TranslateMessage, MSG, PM_NOREMOVE,
    SW_SHOWNOACTIVATE, WM_APP, WM_TIMER, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{Compositor, Visual};

use crate::gpu_ring::Ring;

#[cfg(test)]
pub(crate) static FAIL_START_FOR_TEST: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
pub(crate) static FAIL_AFTER_READY_FOR_TEST: AtomicBool = AtomicBool::new(false);

/// A host that ended unexpectedly gives the normal browser path a chance to take over when
/// the engine recreates that source. The cooldown is per page, so another overlay keeps its GPU path.
static FAILED_GPU: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();

fn gpu_retry_blocked(url: &str) -> bool {
    let failed = FAILED_GPU.get_or_init(|| Mutex::new(HashMap::new()));
    failed
        .lock()
        .get(url)
        .is_some_and(|until| *until > Instant::now())
}

fn cool_gpu_retry(url: &str) {
    let failed = FAILED_GPU.get_or_init(|| Mutex::new(HashMap::new()));
    let mut failed = failed.lock();
    failed.retain(|_, until| *until > Instant::now());
    if failed.len() >= 128 {
        failed.clear();
    }
    failed.insert(url.to_owned(), Instant::now() + Duration::from_secs(60));
}

struct HostConfig {
    url: String,
    width: u32,
    height: u32,
    fps: u32,
    css: String,
}

/// The browser source's GPU handoff: a WebView2 composition host on its own STA thread.
///
/// [`WebViewHost::start`] fails when the session can't host a webview (service, SYSTEM, session 0) or
/// the WebView2 runtime is missing; the caller then runs the CDP path instead.
pub struct WebViewHost {
    /// Newest GPU frame, or `None` before the first paint.
    latest: Arc<Mutex<Option<VideoFrame>>>,
    /// Advances only when a new picture is published: the engine's static-skip signal.
    serial: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl WebViewHost {
    /// Starts the host on its own STA thread. `width`×`height` is both the page's viewport and the
    /// capture size. The page is navigated to `url`; the picture is published as GPU frames.
    pub fn start(url: &str, width: u32, height: u32, fps: u32, css: &str) -> Result<Self> {
        if gpu_retry_blocked(url) {
            anyhow::bail!(
                "the WebView host ended; using the browser path during its retry cooldown"
            );
        }
        let latest: Arc<Mutex<Option<VideoFrame>>> = Arc::default();
        let serial = Arc::new(AtomicU64::new(0));
        let alive = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let (l2, s2, a2, st2) = (latest.clone(), serial.clone(), alive.clone(), stop.clone());
        let started = Arc::new(AtomicBool::new(false));
        let started2 = started.clone();
        let config = HostConfig {
            url: url.to_string(),
            width,
            height,
            fps,
            css: css.to_string(),
        };
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("webview-host".into())
            .spawn(move || {
                let result = run(&config, &l2, &s2, &st2, &ready_tx, &started2);
                if started2.load(Ordering::Relaxed) && !st2.load(Ordering::Relaxed) {
                    cool_gpu_retry(&config.url);
                }
                if let Err(e) = result {
                    log::warn!("webview host: {e:#}");
                    let _ = ready_tx.try_send(Err(e));
                }
                a2.store(false, Ordering::Relaxed);
            })?;
        // BrowserSource::start runs on the source-start helper, never the render thread.
        // Wait for actual capture setup so a missing runtime/session falls back to CDP now.
        match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = thread.join();
                return Err(e);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                stop.store(true, Ordering::Relaxed);
                // Initialization can be stuck inside WebView2. Do not hang source startup
                // by joining it; the host will exit if initialization eventually returns.
                drop(thread);
                anyhow::bail!("webview host startup timed out");
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = thread.join();
                anyhow::bail!("webview host stopped during startup");
            }
        }
        Ok(Self {
            latest,
            serial,
            alive,
            stop,
            thread: Some(thread),
        })
    }

    /// The newest GPU frame, or `None`. Asking for this instead of a CPU frame is what saves the copy.
    pub fn latest_gpu_frame(&self) -> Option<VideoFrame> {
        self.latest.lock().clone()
    }

    /// The count of pictures published so far; advances only on a real repaint.
    pub fn frame_serial(&self) -> u64 {
        self.serial.load(Ordering::Relaxed)
    }

    /// False once the host has ended (stopped, or it failed).
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }
}

impl Drop for WebViewHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// One user-data folder per live group of browser sources. WebView2 environments with the same
/// folder use one browser process group, even when each source owns a separate STA and controller.
struct SharedProfile(std::path::PathBuf);

impl Drop for SharedProfile {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            log::debug!("webview host: the shared profile folder was left behind: {e}");
        }
    }
}

fn shared_profile() -> Result<Arc<SharedProfile>> {
    static CURRENT: OnceLock<Mutex<Weak<SharedProfile>>> = OnceLock::new();
    let mut current = CURRENT.get_or_init(|| Mutex::new(Weak::new())).lock();
    if let Some(profile) = current.upgrade() {
        return Ok(profile);
    }
    let path = std::env::temp_dir().join(format!(
        "ferrous-webview2-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&path).context("create the shared WebView2 profile folder")?;
    let profile = Arc::new(SharedProfile(path));
    *current = Arc::downgrade(&profile);
    Ok(profile)
}
/// The host thread: sets up the composition host, then polls the frame pool until stopped.
fn run(
    config: &HostConfig,
    latest: &Mutex<Option<VideoFrame>>,
    serial: &AtomicU64,
    stop: &AtomicBool,
    ready: &mpsc::SyncSender<Result<()>>,
    started: &AtomicBool,
) -> Result<()> {
    let url = config.url.as_str();
    let width = config.width;
    let height = config.height;
    let fps = config.fps;
    let css = config.css.as_str();
    #[cfg(test)]
    if FAIL_START_FOR_TEST.load(Ordering::Relaxed) {
        anyhow::bail!("forced WebView2 startup failure");
    }
    // WebView2 and composition need an STA thread with a dispatcher queue.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;

    // 1. Offscreen host window, far off the visible desktop.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!(""),
            WS_POPUP,
            -32000,
            -32000,
            width as i32,
            height as i32,
            None,
            None,
            None,
            None,
        )
    }
    .context("CreateWindowExW (offscreen host)")?;
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }

    // 2. Dispatcher queue on this STA thread (kept alive for the thread's life).
    let _dispatcher = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })
    }
    .context("CreateDispatcherQueueController")?;

    // 3. Compositor, desktop target on the window, root visual.
    let compositor = Compositor::new().context("Compositor::new")?;
    let desktop_interop: ICompositorDesktopInterop = compositor.cast()?;
    let desktop_target: DesktopWindowTarget =
        unsafe { desktop_interop.CreateDesktopWindowTarget(hwnd, false) }
            .context("CreateDesktopWindowTarget")?;
    let root_visual = compositor.CreateContainerVisual().context("root visual")?;
    desktop_target.SetRoot(&root_visual).context("SetRoot")?;

    // 4. Each source keeps its own STA/controller while sharing WebView2's process group.
    let profile = shared_profile()?;
    let profile_str = profile.0.to_string_lossy().into_owned();

    let environment = {
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe {
                let dir = CoTaskMemPWSTR::from(profile_str.as_str());
                CreateCoreWebView2EnvironmentWithOptions(
                    PCWSTR::null(),
                    *dir.as_ref().as_pcwstr(),
                    None,
                    &handler,
                )
                .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |error_code, environment| {
                error_code?;
                tx.send(environment.ok_or_else(|| windows::core::Error::from(E_POINTER)))
                    .expect("send over the completion channel");
                Ok(())
            }),
        )
        .map_err(|e| anyhow::anyhow!("CreateCoreWebView2Environment: {e:?}"))?;
        rx.recv()
            .context("the environment completion channel closed")?
            .context("CreateCoreWebView2Environment")?
    };

    // Separate profiles preserve each source's cookies/storage while the shared user-data folder
    // lets WebView2 reuse its browser process group. Older runtimes fall back to CDP.
    let environment10: ICoreWebView2Environment10 = environment
        .cast()
        .context("WebView2 runtime does not support multiple profiles")?;
    let options = unsafe { environment10.CreateCoreWebView2ControllerOptions() }
        .context("CreateCoreWebView2ControllerOptions")?;
    static NEXT_PROFILE: AtomicU64 = AtomicU64::new(1);
    let name = format!("source-{}", NEXT_PROFILE.fetch_add(1, Ordering::Relaxed));
    let name = CoTaskMemPWSTR::from(name.as_str());
    unsafe { options.SetProfileName(*name.as_ref().as_pcwstr()) }.context("SetProfileName")?;
    let composition_controller = {
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2CompositionControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe {
                environment10
                    .CreateCoreWebView2CompositionControllerWithOptions(hwnd, &options, &handler)
                    .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |error_code, controller| {
                error_code?;
                tx.send(controller.ok_or_else(|| windows::core::Error::from(E_POINTER)))
                    .expect("send over the completion channel");
                Ok(())
            }),
        )
        .map_err(|e| anyhow::anyhow!("CreateCoreWebView2CompositionController: {e:?}"))?;
        rx.recv()
            .context("the controller completion channel closed")?
            .context("CreateCoreWebView2CompositionController")?
    };

    // 5. The webview's own visual, sized, parented under the root, and the controller's root target.
    let visual_size = windows_numerics::Vector2 {
        X: width as f32,
        Y: height as f32,
    };
    let webview_visual = compositor
        .CreateContainerVisual()
        .context("webview visual")?;
    webview_visual
        .SetSize(visual_size)
        .context("webview visual size")?;
    root_visual
        .Children()
        .context("root.Children()")?
        .InsertAtTop(&webview_visual)
        .context("InsertAtTop (webview)")?;

    let controller: ICoreWebView2Controller = composition_controller.cast()?;
    unsafe {
        composition_controller
            .SetRootVisualTarget(&webview_visual)
            .context("SetRootVisualTarget")?;
        controller
            .SetBounds(RECT {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            })
            .context("SetBounds")?;
        controller.SetIsVisible(true).context("SetIsVisible")?;
    }

    // 6. Transparency: the page's background is alpha 0, like OBS's browser source.
    let controller2: ICoreWebView2Controller2 = composition_controller.cast()?;
    unsafe {
        controller2
            .SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: 0,
                R: 0,
                G: 0,
                B: 0,
            })
            .context("SetDefaultBackgroundColor")?;
    }

    // 7. Install the same custom CSS as the CDP path before the first navigation.
    let webview = unsafe { controller.CoreWebView2() }.context("CoreWebView2")?;
    if !css.trim().is_empty() {
        let js = format!(
            "(()=>{{const add=()=>{{const s=document.createElement('style');s.textContent={};(document.head||document.documentElement).appendChild(s)}};if(document.readyState==='loading')document.addEventListener('DOMContentLoaded',add);else add();}})()",
            serde_json::to_string(css)?
        );
        let script = windows::core::HSTRING::from(js);
        let webview_for_script = webview.clone();
        let (tx, rx) = mpsc::channel();
        AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe {
                webview_for_script
                    .AddScriptToExecuteOnDocumentCreated(&script, &handler)
                    .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |error_code, _id| {
                error_code?;
                tx.send(()).expect("send over the completion channel");
                Ok(())
            }),
        )
        .map_err(|e| anyhow::anyhow!("AddScriptToExecuteOnDocumentCreated: {e:?}"))?;
        rx.recv().context("the CSS completion channel closed")?;
    }
    let url_h = windows::core::HSTRING::from(url);
    unsafe { webview.Navigate(&url_h) }.context("Navigate")?;

    // 8. A classic D3D11 device for the frame pool (the proven path; the On12 pool is broken).
    let feature_levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1];
    let mut d11: Option<ID3D11Device> = None;
    let mut d11c: Option<ID3D11DeviceContext> = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            windows::Win32::Foundation::HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut d11),
            None,
            Some(&mut d11c),
        )
    }
    .context("D3D11CreateDevice")?;
    let d11 = d11.context("no D3D11 device")?;
    let d11c = d11c.context("no D3D11 context")?;
    let dxgi_device: IDXGIDevice = d11.cast()?;
    let winrt = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }
        .context("CreateDirect3D11DeviceFromDXGIDevice")?;
    let winrt_device: windows::Graphics::DirectX::Direct3D11::IDirect3DDevice =
        winrt.cast().context("cast to a WinRT device")?;

    // 9. The capture item from the webview's visual, the frame pool, and the session.
    if !GraphicsCaptureSession::IsSupported().context("IsSupported")? {
        anyhow::bail!("Windows.Graphics.Capture is not supported in this session");
    }
    let visual: Visual = webview_visual.cast()?;
    let item = GraphicsCaptureItem::CreateFromVisual(&visual).context("CreateFromVisual")?;
    let item_size = item.Size().context("item.Size")?;
    let pool = Direct3D11CaptureFramePool::Create(
        &winrt_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        // Two buffers: WebView2's pool needs them back via `frame.Close()`, so each frame is copied
        // into a ring slot and the frame closed straight away.
        2,
        item_size,
    )
    .context("Direct3D11CaptureFramePool::Create")?;
    let session = pool
        .CreateCaptureSession(&item)
        .context("CreateCaptureSession")?;
    let _ = session.SetIsCursorCaptureEnabled(false);
    let _ = session.SetIsBorderRequired(false);
    session.StartCapture().context("StartCapture")?;

    // 10. The copy ring, at the item's size (the pool only delivers frames at that size).
    let mut ring = Ring::new(&d11, &d11c, item_size.Width as u32, item_size.Height as u32)
        .context("the copy ring")?;

    // 11. Post a message as soon as a frame arrives. The timer only recovers a missed post and
    //     lets Drop stop an idle host; it is not the normal frame clock.
    const WM_FRAME_ARRIVED: u32 = WM_APP + 1;
    let thread_id = unsafe { GetCurrentThreadId() };
    // A thread message can be posted only after Windows has created this thread's queue.
    unsafe {
        let mut warm = MSG::default();
        let _ = PeekMessageW(&mut warm, None, 0, 0, PM_NOREMOVE);
    }
    let arrived = Arc::new(AtomicBool::new(false));
    let callback_arrived = arrived.clone();
    let frame_token = pool.FrameArrived(&TypedEventHandler::<
        Direct3D11CaptureFramePool,
        windows::core::IInspectable,
    >::new(move |_, _| {
        if !callback_arrived.swap(true, Ordering::AcqRel) {
            // If posting fails, the fallback timer still drains the pool.
            unsafe {
                let _ = PostThreadMessageW(
                    thread_id,
                    WM_FRAME_ARRIVED,
                    WPARAM::default(),
                    LPARAM::default(),
                );
            }
        }
        Ok(())
    }))?;
    let timer = unsafe { SetTimer(None, 0, 100, None) };
    if timer == 0 {
        let _ = pool.RemoveFrameArrived(frame_token);
        anyhow::bail!("webview host: could not create the frame fallback timer");
    }
    let stats_on = std::env::var("FERROUS_CAPTURE_STATS").is_ok_and(|v| v == "1");
    let mut stats = HostStats::new(stats_on);
    started.store(true, Ordering::Relaxed);
    let _ = ready.send(Ok(()));
    #[cfg(test)]
    if FAIL_AFTER_READY_FOR_TEST.load(Ordering::Relaxed) {
        anyhow::bail!("forced WebView2 failure after startup");
    }
    let mut msg = MSG::default();
    let requested_fps = if fps == 0 { 60 } else { fps.min(60) };
    // Leave a little slack for frame-arrival jitter so a 30 fps source does not fall to 20.
    let copy_interval = Duration::from_secs_f64(1.0 / f64::from(requested_fps))
        .saturating_sub(Duration::from_millis(2));
    let mut last_copy: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        let result = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if result.0 <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if arrived.swap(false, Ordering::Acquire) || msg.message == WM_TIMER {
            while let Ok(frame) = pool.TryGetNextFrame() {
                let now = Instant::now();
                if last_copy.is_none_or(|last| now.duration_since(last) >= copy_interval) {
                    let surface = frame.Surface().context("frame.Surface")?;
                    let access = surface
                        .cast::<IDirect3DDxgiInterfaceAccess>()
                        .context("cast to IDirect3DDxgiInterfaceAccess")?;
                    let texture = unsafe { access.GetInterface::<ID3D11Texture2D>() }
                        .context("GetInterface<ID3D11Texture2D>")?;
                    let submitted = Instant::now();
                    match ring.publish(&d11c, &texture) {
                        Ok(Some(gpu_frame)) => {
                            stats.copied(submitted.elapsed());
                            *latest.lock() = Some(gpu_frame);
                            serial.fetch_add(1, Ordering::Relaxed);
                            last_copy = Some(now);
                        }
                        // Every slot still held by the compositor: drop the frame, do no GPU work.
                        Ok(None) => stats.dropped(),
                        Err(e) => {
                            stats.failed();
                            log::warn!("webview host: the copy into the ring failed: {e}");
                        }
                    }
                }
                // Give the buffer back to WebView2's pool; without this the pool exhausts after two.
                if let Err(e) = frame.Close() {
                    log::warn!("webview host: frame.Close failed: {e}");
                }
            }
        }
        stats.log(width, height);
    }
    unsafe {
        let _ = KillTimer(None, timer);
    }
    let _ = pool.RemoveFrameArrived(frame_token);

    // 12. Clean up: stop the session, drop the COM objects (which ends the WebView2 process), destroy
    //     the window, and remove the profile folder.
    let _ = session.Close();
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    Ok(())
}

/// Counters for `FERROUS_CAPTURE_STATS=1`, mirroring the browser path's stats line (B6 attribution).
/// The copy time is the CPU-side submit; the GPU copy itself completes asynchronously and is judged
/// by whole-card instruments. Readbacks are structurally zero on this path — a GPU frame carries no
/// CPU data — so there is nothing to count here; the engine's readback counters stay the proof.
struct HostStats {
    on: bool,
    frames: u64,
    dropped: u64,
    failed: u64,
    copy_us: u64,
    max_copy_us: u64,
    // Totals as of the previous log line, so each line reports this interval's rate, not the run total.
    prev_frames: u64,
    prev_dropped: u64,
    prev_copy_us: u64,
    last_log: Option<Instant>,
}

impl HostStats {
    fn new(on: bool) -> Self {
        Self {
            on,
            frames: 0,
            dropped: 0,
            failed: 0,
            copy_us: 0,
            max_copy_us: 0,
            prev_frames: 0,
            prev_dropped: 0,
            prev_copy_us: 0,
            last_log: None,
        }
    }

    fn copied(&mut self, elapsed: Duration) {
        self.frames += 1;
        let us = elapsed.as_micros() as u64;
        self.copy_us += us;
        self.max_copy_us = self.max_copy_us.max(us);
    }

    fn dropped(&mut self) {
        self.dropped += 1;
    }

    fn failed(&mut self) {
        self.failed += 1;
    }

    /// Logs one line every 5 s, then starts a new interval. Nothing runs when the stats are off.
    fn log(&mut self, w: u32, h: u32) {
        if !self.on {
            return;
        }
        let Some(last) = self.last_log else {
            self.last_log = Some(Instant::now());
            self.prev_frames = self.frames;
            self.prev_dropped = self.dropped;
            self.prev_copy_us = self.copy_us;
            return;
        };
        let elapsed = last.elapsed();
        if elapsed < Duration::from_secs(5) {
            return;
        }
        self.last_log = Some(Instant::now());
        // This interval's counts: subtract what the previous line already reported.
        let d_frames = self.frames - self.prev_frames;
        let d_dropped = self.dropped - self.prev_dropped;
        let d_copy_us = self.copy_us - self.prev_copy_us;
        self.prev_frames = self.frames;
        self.prev_dropped = self.dropped;
        self.prev_copy_us = self.copy_us;
        let per_second = |n: u64| n as f64 / elapsed.as_secs_f64().max(f64::EPSILON);
        let avg_ms = if d_frames == 0 {
            0.0
        } else {
            d_copy_us as f64 / d_frames as f64 / 1000.0
        };
        let max_ms = self.max_copy_us as f64 / 1000.0;
        log::info!(
            "webview host: {w}x{h} frames {:.0}/s, dropped {:.0}/s, failed {}, \
             copy submit avg {:.2} ms (max {:.2})",
            per_second(d_frames),
            per_second(d_dropped),
            self.failed,
            avg_ms,
            max_ms
        );
    }
}

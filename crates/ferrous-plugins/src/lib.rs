//! Plugin host: discovers plugin DLLs, keeps them loaded, and hands out
//! instances that clean up after themselves.
//!
//! Discovery runs on a background worker ([`start_discovery`]) so launching the engine never waits
//! on a plugin folder: the registry starts empty and gains entries as the worker publishes them,
//! from the cache (no load) or from the libraries themselves. A consumer that needs a plugin right
//! now goes through [`Instance::new`], which waits at most [`PLUGIN_WAIT_BOUND`] for the scan.

mod cache;
mod discovery;

use std::collections::HashSet;
use std::ffi::{c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use ferrous_core::VideoFrame;
use ferrous_plugin_api::*;
use libloading::Library;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use cache::CachedPlugin;
pub use discovery::{Discovery, ProblemSink, Report};

/// The documented bound for a caller that needs a plugin the scan has not published yet.
pub const PLUGIN_WAIT_BOUND: Duration = discovery::WAIT_BOUND;

/// The most plugins one library may register. A corrupt or hostile module table
/// claiming more is rejected rather than read.
const MAX_PLUGINS: u32 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    VideoSource,
    VideoFilter,
    AudioFilter,
}

/// A plugin whose library is loaded, with the pointers its instances need.
#[derive(Clone)]
pub(crate) struct LoadedPlugin {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub file: PathBuf,
    create: CreateFn,
    destroy: DestroyFn,
    video_size: Option<VideoSizeFn>,
    video_render: Option<VideoRenderFn>,
    audio_process: Option<AudioProcessFn>,
    lib: Arc<Library>,
}

/// An entry in the published registry: either ready to use, or known from the scan cache and
/// loaded on first use (a warm start publishes these without touching the DLLs).
enum Entry {
    Loaded(LoadedPlugin),
    Cached {
        id: String,
        name: String,
        kind: Kind,
        file: PathBuf,
    },
}

impl Entry {
    fn id(&self) -> &str {
        match self {
            Entry::Loaded(p) => &p.id,
            Entry::Cached { id, .. } => id,
        }
    }

    fn name(&self) -> &str {
        match self {
            Entry::Loaded(p) => &p.name,
            Entry::Cached { name, .. } => name,
        }
    }

    fn kind(&self) -> Kind {
        match self {
            Entry::Loaded(p) => p.kind,
            Entry::Cached { kind, .. } => *kind,
        }
    }

    fn file(&self) -> &Path {
        match self {
            Entry::Loaded(p) => &p.file,
            Entry::Cached { file, .. } => file,
        }
    }
}

fn registry() -> &'static RwLock<Vec<Entry>> {
    static R: OnceLock<RwLock<Vec<Entry>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// Standard plugin folders: `plugins\` next to the exe and `%APPDATA%\Ferrous\plugins`.
pub fn default_dirs() -> Vec<PathBuf> {
    let mut v = vec![ferrous_core::paths::config_dir().join("plugins")];
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.join("plugins")))
    {
        v.push(dir);
    }
    v
}

pub(crate) fn is_library(p: &Path) -> bool {
    matches!(
        p.extension().and_then(|e| e.to_str()),
        Some("dll" | "so" | "dylib")
    )
}

/// Every library file under `dirs`.
pub(crate) fn library_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if is_library(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// Loads one library and returns the plugins it registered, without publishing anything.
pub(crate) fn load_library(path: &Path) -> anyhow::Result<Vec<LoadedPlugin>> {
    // SAFETY: loading a library runs its initialisers; plugins are trusted
    // code the user chose to install, exactly like OBS plugins.
    let lib = Arc::new(unsafe { Library::new(path) }?);
    let module = unsafe {
        let entry: libloading::Symbol<ModuleFn> = lib.get(FERROUS_PLUGIN_ENTRY)?;
        let m = entry();
        if m.is_null() {
            anyhow::bail!("{} exports a null plugin module", path.display());
        }
        &*m
    };
    if module.abi_version != FERROUS_PLUGIN_ABI_VERSION {
        anyhow::bail!(
            "{} uses plugin ABI {}, this build supports {}",
            path.display(),
            module.abi_version,
            FERROUS_PLUGIN_ABI_VERSION
        );
    }
    // A corrupt or hostile table must not drive an unbounded read: require the descriptor array
    // when there are plugins, and cap the count so a bogus `count` can't ask for a huge slice.
    let count = module.count;
    let descs: &[FerrousPluginDesc] = if count == 0 {
        &[]
    } else {
        if module.plugins.is_null() {
            anyhow::bail!(
                "{} reports {} plugins but no descriptor array",
                path.display(),
                count
            );
        }
        if count > MAX_PLUGINS {
            anyhow::bail!(
                "{} reports {} plugins, over the {} cap",
                path.display(),
                count,
                MAX_PLUGINS
            );
        }
        unsafe { std::slice::from_raw_parts(module.plugins, count as usize) }
    };
    let mut out = Vec::new();
    for d in descs {
        // A descriptor with no id or name is corrupt: skip it rather than deref null.
        if d.id.is_null() || d.name.is_null() {
            log::warn!(
                "plugin in {}: descriptor with a null id or name; skipped",
                path.display()
            );
            continue;
        }
        let id = unsafe { CStr::from_ptr(d.id) }
            .to_string_lossy()
            .into_owned();
        let name = unsafe { CStr::from_ptr(d.name) }
            .to_string_lossy()
            .into_owned();
        let kind = match d.kind {
            FERROUS_KIND_VIDEO_SOURCE if d.video_size.is_some() && d.video_render.is_some() => {
                Kind::VideoSource
            }
            FERROUS_KIND_VIDEO_FILTER if d.video_render.is_some() => Kind::VideoFilter,
            FERROUS_KIND_AUDIO_FILTER if d.audio_process.is_some() => Kind::AudioFilter,
            k => {
                log::warn!("plugin {id}: invalid kind {k} or missing callbacks; skipped");
                continue;
            }
        };
        out.push(LoadedPlugin {
            id,
            name,
            kind,
            file: path.to_path_buf(),
            create: d.create,
            destroy: d.destroy,
            video_size: d.video_size,
            video_render: d.video_render,
            audio_process: d.audio_process,
            lib: lib.clone(),
        });
    }
    Ok(out)
}

/// Publishes a library's plugins, replacing anything the same file or the same ids had published.
pub(crate) fn publish(path: &Path, plugins: Vec<LoadedPlugin>) {
    let ids: HashSet<&str> = plugins.iter().map(|p| p.id.as_str()).collect();
    let mut reg = registry().write();
    reg.retain(|e| e.file() != path && !ids.contains(e.id()));
    reg.extend(plugins.into_iter().map(Entry::Loaded));
}

/// Publishes entries the scan cache vouched for: the ids and kinds are known, the libraries are
/// not loaded until an instance is asked for.
pub(crate) fn publish_cached(path: &Path, plugins: Vec<CachedPlugin>) {
    let ids: HashSet<&str> = plugins.iter().map(|p| p.id.as_str()).collect();
    let mut reg = registry().write();
    reg.retain(|e| e.file() != path && !ids.contains(e.id()));
    reg.extend(plugins.into_iter().map(|p| Entry::Cached {
        id: p.id,
        name: p.name,
        kind: p.kind,
        file: path.to_path_buf(),
    }));
}

/// Drops every entry that came from `path` (a library that turned out not to match its cache
/// entry, or one that was removed).
pub(crate) fn forget_file(path: &Path) {
    registry().write().retain(|e| e.file() != path);
}

/// An instance of `id`, or `None` while nothing is published. A cached entry is loaded here.
pub(crate) fn try_instance(
    discovery: &Arc<Discovery>,
    id: &str,
    settings_json: &str,
    kind: Kind,
) -> anyhow::Result<Option<Instance>> {
    enum Hit {
        Loaded(LoadedPlugin),
        Cached(PathBuf),
    }
    for _ in 0..2 {
        // Find the entry under the registry lock, but take a clone out and drop the guard
        // before any plugin code runs: `create` is arbitrary plugin code and must not run
        // while the global registry is locked (it could call back into it and deadlock).
        let hit = {
            let reg = registry().read();
            match reg.iter().find(|e| e.id() == id) {
                None => return Ok(None),
                Some(Entry::Loaded(p)) => {
                    if p.kind != kind {
                        anyhow::bail!("plugin \"{id}\" is a {:?}, not a {kind:?}", p.kind);
                    }
                    Hit::Loaded(p.clone())
                }
                Some(Entry::Cached { file, .. }) => Hit::Cached(file.clone()),
            }
        };
        match hit {
            // The registry lock is dropped here; run the plugin's create() outside it.
            Hit::Loaded(p) => return p.instance(settings_json).map(Some),
            // The cache only says this file was good when it was read: load it now. A failure
            // drops the entry on disk so the next launch reads the library again instead of
            // trusting it.
            Hit::Cached(file) => discovery.load_cached(&file)?,
        }
    }
    Ok(None)
}

/// Runs a plugin callback, containing a panic so it can neither unwind across the
/// extern "C" boundary (undefined behaviour) nor kill the host's render thread.
/// Returns `None` when the plugin panicked; the panic message is logged.
fn call_plugin<T>(what: &str, id: &str, f: impl FnOnce() -> T) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => Some(v),
        Err(e) => {
            let msg = if let Some(s) = e.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = e.downcast_ref::<String>() {
                s.clone()
            } else {
                "<no message>".to_string()
            };
            log::warn!("plugin \"{id}\" panicked in {what}: {msg}");
            None
        }
    }
}

/// Loads one plugin library and publishes it. Returns the plugin ids it registered.
pub fn load_file(path: &Path) -> anyhow::Result<Vec<String>> {
    let plugins = load_library(path)?;
    let ids = plugins.iter().map(|p| p.id.clone()).collect();
    publish(path, plugins);
    Ok(ids)
}

/// Every published plugin. On a warm start these come from the scan cache, so the list is
/// complete without the libraries being loaded.
pub fn list() -> Vec<(String, String, Kind)> {
    registry()
        .read()
        .iter()
        .map(|p| (p.id().to_string(), p.name().to_string(), p.kind()))
        .collect()
}

/// Whether `id` is published (from a loaded library or from the scan cache).
pub fn has(id: &str) -> bool {
    registry().read().iter().any(|e| e.id() == id)
}

// --- Background discovery --------------------------------------------------

static DISCOVERY: OnceLock<Arc<Discovery>> = OnceLock::new();

/// Starts the one background scan of the plugin folders and returns it.
///
/// Idempotent: the first call fixes the folders and the failure sink, later calls return the same
/// scan. The engine calls this while it is still starting; nothing waits for the result.
pub fn start_discovery(dirs: Vec<PathBuf>, on_problem: ProblemSink) -> Arc<Discovery> {
    let d = DISCOVERY.get_or_init(|| Discovery::new(dirs, cache::default_path()));
    d.start(on_problem);
    d.clone()
}

/// The background scan, once something has started it.
pub fn discovery() -> Option<Arc<Discovery>> {
    DISCOVERY.get().cloned()
}

fn ensure_discovery() -> Arc<Discovery> {
    // A plugin was requested without an engine having kicked the scan (a tool, a test): scan the
    // standard folders rather than reporting every plugin as missing.
    start_discovery(default_dirs(), Arc::new(|_| {}))
}

/// Whether the scan is still publishing.
pub fn is_scanning() -> bool {
    discovery().is_some_and(|d| d.is_scanning())
}

/// Whether `id` is a plugin the scan has not published yet. A source in this state is *pending*,
/// not broken: the engine leaves it for a frame instead of surfacing "isn't installed" while the
/// worker is still reading the folder.
pub fn awaiting(id: &str) -> bool {
    discovery().is_some_and(|d| d.is_scanning()) && !has(id)
}

/// The finished scan's report, when there is one.
pub fn scan_report() -> Option<Report> {
    discovery().and_then(|d| d.report())
}

/// Waits up to `bound` for the background scan to finish. `true` when it has.
pub fn wait_for_scan(bound: Duration) -> bool {
    discovery().is_some_and(|d| d.wait(bound))
}

pub struct Instance {
    ptr: *mut c_void,
    info: LoadedPlugin,
    start: Instant,
}

// The host never uses an instance from two threads at once.
unsafe impl Send for Instance {}

impl Instance {
    pub fn new(id: &str, settings_json: &str, kind: Kind) -> anyhow::Result<Self> {
        ensure_discovery().instance(id, settings_json, kind)
    }

    fn time_ns(&self) -> u64 {
        self.start.elapsed().as_nanos() as u64
    }

    /// Video sources: renders a new frame.
    pub fn render_source(&mut self) -> Option<VideoFrame> {
        let (size_fn, render) = (self.info.video_size?, self.info.video_render?);
        let ptr = self.ptr;
        let (mut w, mut h) = (0u32, 0u32);
        // Contain a plugin panic so it can't unwind across extern "C" or kill the render thread.
        call_plugin("video_size", &self.info.id, || unsafe {
            size_fn(ptr, &mut w, &mut h)
        })?;
        if w == 0 || h == 0 || w > 8192 || h > 8192 {
            return None;
        }
        let mut data = vec![0u8; (w * h * 4) as usize];
        let mut f = FerrousFrame {
            width: w,
            height: h,
            stride: w * 4,
            data: data.as_mut_ptr(),
        };
        let t = self.time_ns();
        call_plugin("video_render", &self.info.id, || unsafe {
            render(ptr, &mut f, t)
        })?;
        Some(VideoFrame::new(w, h, data))
    }

    /// Video filters: processes a copy of `frame`.
    pub fn filter_video(&mut self, frame: &VideoFrame) -> VideoFrame {
        let Some(render) = self.info.video_render else {
            return frame.clone();
        };
        let mut data = frame.data.as_ref().clone();
        let mut f = FerrousFrame {
            width: frame.width,
            height: frame.height,
            stride: frame.width * 4,
            data: data.as_mut_ptr(),
        };
        let ptr = self.ptr;
        let t = self.time_ns();
        // On a plugin panic, return the untouched frame rather than propagating garbage.
        if call_plugin("video_render", &self.info.id, || unsafe {
            render(ptr, &mut f, t)
        })
        .is_none()
        {
            return frame.clone();
        }
        VideoFrame::new(frame.width, frame.height, data)
    }

    /// Audio filters: processes interleaved stereo in place.
    pub fn filter_audio(&mut self, samples: &mut [f32]) {
        if let Some(f) = self.info.audio_process {
            let ptr = self.ptr;
            let n = (samples.len() / 2) as u32;
            let p = samples.as_mut_ptr();
            // Contain a plugin panic; on failure the samples are left as-is.
            let _ = call_plugin("audio_process", &self.info.id, || unsafe { f(ptr, p, n) });
        }
    }
}

impl LoadedPlugin {
    fn instance(&self, settings_json: &str) -> anyhow::Result<Instance> {
        let c = CString::new(if settings_json.trim().is_empty() {
            "{}"
        } else {
            settings_json
        })?;
        let create = self.create;
        // Contain a plugin panic in create(); treat it as a failed start.
        let ptr = call_plugin("create", &self.id, || unsafe { create(c.as_ptr()) })
            .unwrap_or(std::ptr::null_mut());
        if ptr.is_null() {
            anyhow::bail!("plugin \"{}\" failed to start", self.id);
        }
        Ok(Instance {
            ptr,
            info: self.clone(),
            start: Instant::now(),
        })
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let destroy = self.info.destroy;
        let ptr = self.ptr;
        // Contain a plugin panic in destroy(); the library stays loaded either way.
        let _ = call_plugin("destroy", &self.info.id, || unsafe { destroy(ptr) });
        // `info.lib` keeps the library loaded until every instance is gone.
        let _ = &self.info.lib;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::{Cache, Stamp};
    use parking_lot::Mutex;
    use std::sync::mpsc;
    use std::time::Duration;

    /// The example plugin, built on demand (the same fixture the host test uses).
    fn example_dll() -> PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let target = std::env::var("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or(root.join("target"));
        let name = if cfg!(windows) {
            "ferrous_example_plugin.dll"
        } else if cfg!(target_os = "macos") {
            "libferrous_example_plugin.dylib"
        } else {
            "libferrous_example_plugin.so"
        };
        let path = target.join("debug").join(name);
        if !path.exists() {
            let status = std::process::Command::new(env!("CARGO"))
                .args(["build", "-q", "-p", "ferrous-example-plugin"])
                .current_dir(&root)
                .status()
                .unwrap();
            assert!(status.success());
        }
        assert!(path.is_file(), "no example plugin at {}", path.display());
        path
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ferrous-plugins-{tag}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Copies the example plugin under new plugin ids (`example.` → `prefix.`), so a folder can
    /// hold two *different* valid plugins without building a second fixture crate.
    fn copy_as(src: &Path, dst: &Path, prefix: &str) {
        let mut bytes = std::fs::read(src).unwrap();
        let from = b"example.";
        let to = format!("{prefix}.").into_bytes();
        assert_eq!(to.len(), from.len(), "the patch must keep the file size");
        let mut patched = 0;
        for i in 0..bytes.len().saturating_sub(from.len()) {
            if &bytes[i..i + from.len()] == from {
                bytes[i..i + from.len()].copy_from_slice(&to);
                patched += 1;
            }
        }
        assert!(patched > 0, "plugin ids not found in {}", src.display());
        std::fs::write(dst, bytes).unwrap();
    }

    /// A folder with two valid libraries (six plugins) and, optionally, one broken one.
    fn fixture(tag: &str, prefix: &str, broken: bool) -> PathBuf {
        assert_eq!(prefix.len(), 7, "the id prefix must keep the file size");
        let dir = temp_dir(tag);
        let src = example_dll();
        let second = format!("{}b", &prefix[..6]);
        copy_as(&src, &dir.join("a_good.dll"), prefix);
        copy_as(&src, &dir.join("b_good.dll"), &second);
        if broken {
            std::fs::write(dir.join("z_broken.dll"), b"this is not a plugin").unwrap();
        }
        dir
    }

    fn no_sink() -> ProblemSink {
        Arc::new(|_| {})
    }

    #[test]
    fn evidence_line_format() {
        let report = Report {
            files: 2,
            found: 3,
            cached: 2,
            loaded: 1,
            failed: 0,
            problems: Vec::new(),
            elapsed: Duration::from_micros(400),
        };
        assert_eq!(
            report.evidence_line(),
            "[startup] plugins: 3 found (2 cached) in 0.4 ms"
        );
    }

    /// The scan runs on its own thread: `start` returns at once, the work happens behind it, and
    /// the failure is reported from the worker.
    #[test]
    fn scan_runs_in_the_background() {
        let dir = fixture("background", "bgtest1", true);
        let cache = dir.join("plugins.cache.json");
        let d = Discovery::new(vec![dir.clone()], cache.clone());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink: ProblemSink = {
            let seen = seen.clone();
            Arc::new(move |message: String| {
                seen.lock()
                    .push((message, std::thread::current().name().map(str::to_string)))
            })
        };
        let began = Instant::now();
        d.start(sink);
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "starting the scan must not wait for it"
        );
        assert!(d.wait(Duration::from_secs(30)), "the scan finishes");

        let report = d.report().unwrap();
        assert_eq!(report.files, 3);
        assert_eq!(report.found, 6, "two libraries, three plugins each");
        assert_eq!(report.loaded, 6);
        assert_eq!(report.cached, 0);
        assert_eq!(report.failed, 1);
        assert!(report.problems[0].contains("z_broken.dll"));

        let seen = seen.lock();
        assert_eq!(seen.len(), 1, "one failure, reported once");
        assert_eq!(
            seen[0].1.as_deref(),
            Some("plugin-scan"),
            "the failure comes from the scan worker, not the starting thread"
        );
        drop(seen);

        let cached = Cache::load(&cache);
        assert_eq!(cached.len(), 2, "only libraries that loaded are cached");
        assert!(list()
            .iter()
            .any(|(id, _, kind)| id == "bgtest1.gradient" && *kind == Kind::VideoSource));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A warm start publishes the cached entries without loading a single library, and the first
    /// instance of one loads it then.
    #[test]
    fn warm_scan_uses_the_cache() {
        let dir = fixture("warm", "wmtest1", true);
        let cache = dir.join("plugins.cache.json");
        let cold = Discovery::new(vec![dir.clone()], cache.clone()).run(&no_sink());
        assert_eq!((cold.found, cold.loaded, cold.cached), (6, 6, 0));

        let warm_scan = Discovery::new(vec![dir.clone()], cache.clone());
        let warm = warm_scan.run(&no_sink());
        assert_eq!((warm.found, warm.loaded, warm.cached), (6, 0, 6));
        assert!(warm.evidence_line().contains("6 found (6 cached) in "));
        // The broken library was not remembered: the warm scan tries it again.
        assert_eq!(warm.failed, 1);

        // Nothing is loaded by the scan; a source that uses one loads that library on demand.
        let mut src = warm_scan
            .instance(
                "wmtest1.gradient",
                r#"{"width":8,"height":4}"#,
                Kind::VideoSource,
            )
            .unwrap();
        let frame = src.render_source().unwrap();
        assert_eq!((frame.width, frame.height), (8, 4));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cache entry that vouches for a library which no longer loads is dropped, not trusted:
    /// a failed load is never remembered as a success.
    #[test]
    fn a_cache_entry_that_lies_is_dropped_when_used() {
        let dir = temp_dir("lie");
        let broken = dir.join("z_broken.dll");
        std::fs::write(&broken, b"not a plugin").unwrap();
        let cache = dir.join("plugins.cache.json");
        let stamp = Stamp::of(&broken).unwrap();
        let mut false_cache = Cache::default();
        false_cache.put(
            &broken,
            stamp,
            vec![CachedPlugin {
                id: "lie.gradient".into(),
                name: "Lie".into(),
                kind: Kind::VideoSource,
            }],
        );
        false_cache.save(&cache);

        let scan = Discovery::new(vec![dir.clone()], cache.clone());
        let report = scan.run(&no_sink());
        assert_eq!(
            (report.found, report.cached, report.loaded),
            (1, 1, 0),
            "the scan itself only reads the cache"
        );
        assert!(
            scan.instance("lie.gradient", "", Kind::VideoSource)
                .is_err(),
            "using the entry loads the library and fails"
        );
        assert_eq!(
            Cache::load(&cache).len(),
            0,
            "the entry is dropped from disk"
        );
        // The next scan reads the library instead of believing the cache.
        let again = Discovery::new(vec![dir.clone()], cache).run(&no_sink());
        assert_eq!((again.cached, again.loaded, again.failed), (0, 0, 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Touching a library (size or write time) invalidates its entry, and only its entry.
    #[test]
    fn changed_library_is_read_again() {
        let dir = fixture("changed", "chtest1", false);
        let cache = dir.join("plugins.cache.json");
        let cold = Discovery::new(vec![dir.clone()], cache.clone()).run(&no_sink());
        assert_eq!((cold.loaded, cold.cached), (6, 0));

        // A library added later is found and read; the two already known stay cached.
        copy_as(&example_dll(), &dir.join("c_new.dll"), "chtest2");
        let again = Discovery::new(vec![dir.clone()], cache.clone()).run(&no_sink());
        assert_eq!(again.cached, 6, "the known libraries are not loaded again");
        assert_eq!(again.loaded, 3, "the new one is");
        assert_eq!(again.found, 9);

        // A different size or write time is a different build: no hit, whatever the path.
        let file = dir.join("stamp.dat");
        std::fs::write(&file, b"one").unwrap();
        let first = Stamp::of(&file).unwrap();
        std::fs::write(&file, b"a different, longer build").unwrap();
        let second = Stamp::of(&file).unwrap();
        assert_ne!(first, second);
        let mut cache = Cache::default();
        cache.put(
            &file,
            first,
            vec![CachedPlugin {
                id: "x".into(),
                name: "x".into(),
                kind: Kind::VideoSource,
            }],
        );
        assert!(cache.get(&file, first).is_some());
        assert!(cache.get(&file, second).is_none(), "a changed file misses");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A corrupt or stale cache file is ignored, per entry, and never blocks discovery.
    #[test]
    fn invalid_cache_entries_are_ignored() {
        let dir = fixture("invalid", "ivtest1", false);
        let cache = dir.join("plugins.cache.json");

        std::fs::write(&cache, b"{not json at all").unwrap();
        assert_eq!(Cache::load(&cache).len(), 0);
        let scan = Discovery::new(vec![dir.clone()], cache.clone()).run(&no_sink());
        assert_eq!((scan.loaded, scan.cached), (6, 0));

        let a = dir.join("a_good.dll");
        let good = std::fs::metadata(&a).unwrap();
        let stamp = Stamp::of(&a).unwrap();
        let json = format!(
            r#"{{"version":1,"entries":[
                {{"path":5}},
                {{"path":{path:?},"size":{wrong},"mtime_ns":{mtime},"plugins":[
                    {{"id":"ivtest1.gradient","name":"x","kind":"video_source"}}]}},
                {{"path":{path:?},"size":{size},"mtime_ns":{mtime},"plugins":[
                    {{"id":"ivtest1.gradient","name":"x","kind":"smell"}}]}}
            ]}}"#,
            path = a.to_string_lossy(),
            wrong = good.len() + 1,
            size = stamp.size,
            mtime = stamp.mtime_ns,
        );
        std::fs::write(&cache, json).unwrap();
        // One entry is a shape error and one has a kind this build doesn't know: both are dropped
        // while the cache is read. The third parses but its stamp is wrong, so it never hits.
        assert_eq!(Cache::load(&cache).len(), 1);
        let scan = Discovery::new(vec![dir.clone()], cache.clone()).run(&no_sink());
        assert_eq!((scan.loaded, scan.cached), (6, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder with no plugin libraries costs nothing and writes no cache.
    #[test]
    fn empty_folder_does_not_scan() {
        let dir = temp_dir("empty");
        let cache = dir.join("plugins.cache.json");
        let began = Instant::now();
        let report = Discovery::new(vec![dir.clone()], cache.clone()).run(&no_sink());
        assert_eq!((report.files, report.found, report.failed), (0, 0, 0));
        assert!(began.elapsed() < Duration::from_secs(1));
        assert!(!cache.exists(), "nothing to remember, no cache file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A caller that needs a plugin while the scan is still running waits for it instead of
    /// failing, and does not wait longer than the documented bound for one that never comes.
    #[test]
    fn a_source_waits_for_the_scan_within_the_bound() {
        // The scan visits the folders in order: the broken library first blocks the worker in the
        // sink, so nothing from the good folder is published while the instance is requested.
        let broken = temp_dir("wait-broken");
        std::fs::write(broken.join("a_broken.dll"), b"not a plugin").unwrap();
        let good = fixture("wait-good", "pwtest1", false);
        let cache = good.join("plugins.cache.json");
        let d = Discovery::new(vec![broken.clone(), good.clone()], cache);

        let (release, wait_for_release) = mpsc::channel::<()>();
        let wait_for_release = Mutex::new(wait_for_release);
        let sink: ProblemSink = Arc::new(move |_message: String| {
            let _ = wait_for_release.lock().recv();
        });
        d.start(sink);
        assert!(d.is_scanning(), "the worker is still publishing");
        assert!(
            !has("pwtest1.gradient"),
            "the plugin is not published yet, which is the pending state"
        );

        let (tx, rx) = mpsc::channel();
        let scan = d.clone();
        let began = Instant::now();
        std::thread::spawn(move || {
            let out = scan
                .instance(
                    "pwtest1.gradient",
                    r#"{"width":16,"height":8}"#,
                    Kind::VideoSource,
                )
                .and_then(|mut i| {
                    i.render_source()
                        .map(|f| f.width == 16 && f.height == 8)
                        .ok_or_else(|| anyhow::anyhow!("no frame"))
                });
            let _ = tx.send(out);
        });
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            rx.try_recv().is_err(),
            "the instance call waits for the scan rather than failing"
        );
        release.send(()).unwrap();
        let out = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(
            out.is_ok(),
            "the plugin resolves once the scan publishes it: {out:?}"
        );
        assert!(
            began.elapsed() < PLUGIN_WAIT_BOUND + Duration::from_secs(5),
            "waited {:?}, past the bound",
            began.elapsed()
        );
        assert!(d.wait(Duration::from_secs(10)));

        // A plugin that is not there at all fails, and does so without the bound running out.
        let began = Instant::now();
        assert!(d.instance("nope.none", "", Kind::VideoSource).is_err());
        assert!(began.elapsed() < PLUGIN_WAIT_BOUND);
        let _ = std::fs::remove_dir_all(&broken);
        let _ = std::fs::remove_dir_all(&good);
    }

    /// Builds the example plugin and drives all three of its plugins through the host.
    #[test]
    fn loads_and_runs_example_plugin() {
        let ids = load_file(&example_dll()).unwrap();
        assert_eq!(
            ids,
            vec!["example.gradient", "example.invert", "example.gain"]
        );

        let mut src = Instance::new(
            "example.gradient",
            r#"{"width": 64, "height": 32}"#,
            Kind::VideoSource,
        )
        .unwrap();
        let f = src.render_source().unwrap();
        assert_eq!((f.width, f.height), (64, 32));
        assert_eq!(f.data[1], 64); // green channel constant

        let mut inv = Instance::new("example.invert", "", Kind::VideoFilter).unwrap();
        let g = inv.filter_video(&f);
        assert_eq!(g.data[1], 191);
        assert_eq!(g.data[3], 255);

        let mut gain = Instance::new("example.gain", r#"{"db": -6}"#, Kind::AudioFilter).unwrap();
        let mut a = vec![1.0f32; 960];
        gain.filter_audio(&mut a);
        assert!((a[0] - 0.501).abs() < 0.01);

        assert!(
            Instance::new("example.gain", "", Kind::VideoSource).is_err(),
            "kind mismatch is rejected"
        );
        assert!(Instance::new("nope", "", Kind::VideoSource).is_err());
    }
}

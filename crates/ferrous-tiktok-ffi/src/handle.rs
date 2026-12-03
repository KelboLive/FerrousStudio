//! The opaque handle: its dedicated Tokio runtime thread, token store and notify slot.

use std::ffi::{c_char, c_void, CStr};
use std::path::PathBuf;
use std::ptr;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use ferrous_tiktok::store::{KeyringStore, MemoryStore};
use ferrous_tiktok::{DockConfig, DockSettings, TikTokService, TokenStore, SHUTDOWN_END_WAIT};
use serde::Deserialize;
use tokio::runtime::Handle;
use tokio::sync::oneshot;

use crate::dto::FtTikTokNotifyFn;
use crate::error::{guard, set_last_error, FtCode, FT_OK};

/// The default Credential Manager entry, matching the egui shell (`app/src/tiktok.rs`).
const DEFAULT_KEYRING_SERVICE: &str = "Ferrous Studio";
const DEFAULT_KEYRING_ACCOUNT: &str = "streamlabs-tiktok";

/// Opaque C handle. Created by [`crate::ft_tiktok_new`], freed only by
/// [`crate::ft_tiktok_free`].
///
/// The handle owns a `TikTokService`, a dedicated Tokio runtime thread and the notify hook. It
/// is `Send + Sync`; commands and polling may come from any thread, but the pointer itself must
/// be freed exactly once and not used afterwards.
pub struct FtTikTok {
    /// Dropped (and shut down) before `_runtime`, so background work stops first.
    service: TikTokService,
    /// Kept alive for the handle's lifetime; dropping it joins the runtime thread.
    _runtime: RuntimeThread,
    notify: Arc<NotifySlot>,
}

impl FtTikTok {
    /// Builds the service around a fresh runtime thread and token store.
    fn open(config: Config) -> Result<Box<Self>, String> {
        let store = open_store(&config.store)?;
        let runtime = RuntimeThread::start()?;
        let notify = NotifySlot::shared();
        let notify_for_service = notify.clone();
        let session_file = config
            .session_file
            .filter(|path| !path.trim().is_empty())
            .map(PathBuf::from);
        let service = TikTokService::new_with_notify(
            runtime.handle().clone(),
            store,
            config.settings,
            DockConfig {
                session_file,
                api_base: config.api_base.filter(|base| !base.trim().is_empty()),
                web_base: config.web_base.filter(|base| !base.trim().is_empty()),
            },
            Arc::new(move || notify_for_service.call()),
        );
        Ok(Box::new(Self {
            service,
            _runtime: runtime,
            notify,
        }))
    }

    pub(crate) fn service(&self) -> &TikTokService {
        &self.service
    }

    pub(crate) fn set_notify(&self, callback: FtTikTokNotifyFn, user_data: *mut c_void) {
        self.notify.set(callback, user_data);
    }
}

impl Drop for FtTikTok {
    fn drop(&mut self) {
        // App exit: end the room so a stream is not orphaned. `ft_tiktok_free` runs inside a
        // `catch_unwind`, so a panic here (for example from calling free on the runtime thread)
        // is contained. Callers on a GUI thread should call `ft_tiktok_shutdown` first.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.service.end_blocking_within(SHUTDOWN_END_WAIT);
        }));
    }
}

// ---------------------------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Config {
    /// Initial room settings (`DockSettings` JSON, the same shape the egui shell persists).
    settings: DockSettings,
    /// Override for tests and embedded hosts; `null` uses Streamlabs' production API.
    api_base: Option<String>,
    /// Override for the sign-in web base.
    web_base: Option<String>,
    /// Where to remember a running room so a crash cannot leave it open.
    session_file: Option<String>,
    /// Where the Streamlabs token lives.
    store: StoreConfig,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct StoreConfig {
    kind: StoreKind,
    /// Credential Manager service name (keyring only).
    service: String,
    /// Credential Manager account name (keyring only).
    account: String,
    /// Initial token (memory only; tests/embedded use).
    token: Option<String>,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            kind: StoreKind::Keyring,
            service: DEFAULT_KEYRING_SERVICE.into(),
            account: DEFAULT_KEYRING_ACCOUNT.into(),
            token: None,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoreKind {
    #[default]
    Keyring,
    Memory,
}

fn open_store(config: &StoreConfig) -> Result<Arc<dyn TokenStore>, String> {
    match config.kind {
        StoreKind::Memory => {
            let store = MemoryStore::default();
            if let Some(token) = &config.token {
                store
                    .save(token)
                    .map_err(|e| format!("couldn't seed the in-memory token store: {e}"))?;
            }
            Ok(Arc::new(store))
        }
        StoreKind::Keyring => match KeyringStore::new(&config.service, &config.account) {
            Ok(store) => Ok(Arc::new(store)),
            Err(e) => {
                // Match the egui shell: keep working, but the sign-in only lasts this process.
                log::warn!(
                    "ferrous-tiktok-ffi: can't use Windows Credential Manager ({e}); \
                     the sign-in will last until the process exits"
                );
                Ok(Arc::new(MemoryStore::default()))
            }
        },
    }
}

/// Parses the JSON passed to [`crate::ft_tiktok_new`]. Null and blank mean "defaults".
///
/// # Safety
/// `config_json` must be null or a NUL-terminated UTF-8 string valid for the call.
unsafe fn parse_config(config_json: *const c_char) -> Result<Config, String> {
    if config_json.is_null() {
        return Ok(Config::default());
    }
    // SAFETY: the caller passes a NUL-terminated string valid for the call.
    let text = unsafe { CStr::from_ptr(config_json) }
        .to_str()
        .map_err(|_| "config JSON is not valid UTF-8".to_string())?;
    if text.trim().is_empty() {
        return Ok(Config::default());
    }
    serde_json::from_str(text).map_err(|e| format!("invalid config JSON: {e}"))
}

// ---------------------------------------------------------------------------------------------
// Dedicated runtime thread
// ---------------------------------------------------------------------------------------------

/// A Tokio multi-thread runtime owned by one dedicated thread.
///
/// The service needs a `Handle` that stays valid for its whole life and, for
/// `TikTokService::end_blocking_within` (shutdown/free), a runtime whose drivers other threads
/// can keep alive. A multi-thread runtime gives both: the worker threads drive IO/timers while
/// the Qt thread waits on the end request.
struct RuntimeThread {
    handle: Handle,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl RuntimeThread {
    fn start() -> Result<Self, String> {
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<Handle, String>>(1);
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("ferrous-tiktok-rt".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_name("ferrous-tiktok-io")
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(e) => {
                        let _ =
                            ready_tx.send(Err(format!("couldn't start the TikTok runtime: {e}")));
                        return;
                    }
                };
                if ready_tx.send(Ok(runtime.handle().clone())).is_err() {
                    return;
                }
                // Park the thread until the handle is freed. Aborting the service's tasks is
                // done by `TikTokService::drop` before this is signalled.
                runtime.block_on(async {
                    let _ = stop_rx.await;
                });
                // Tasks that were still running get a short grace period, then are dropped.
                runtime.shutdown_timeout(Duration::from_millis(500));
            })
            .map_err(|e| format!("couldn't start the TikTok runtime thread: {e}"))?;
        let built = ready_rx
            .recv()
            .map_err(|_| "the TikTok runtime thread stopped during startup".to_string())?;
        let handle = built?;
        Ok(Self {
            handle,
            stop: Some(stop_tx),
            thread: Some(thread),
        })
    }

    fn handle(&self) -> &Handle {
        &self.handle
    }
}

impl Drop for RuntimeThread {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Notify hook
// ---------------------------------------------------------------------------------------------

/// Where a callback lives. `user_data` is a raw pointer supplied by the host; the caller must
/// keep it valid until the callback is cleared or the handle is freed.
struct Notify {
    callback: unsafe extern "C" fn(user_data: *mut c_void),
    user_data: *mut c_void,
}

// SAFETY: the host promises that the callback and its `user_data` stay valid (and are
// thread-safe to call) for as long as they are installed. The slot only copies them out.
unsafe impl Send for Notify {}
// SAFETY: same contract as `Send`; the mutex serialises access to the pair.
unsafe impl Sync for Notify {}

struct NotifySlot {
    inner: Mutex<Option<Notify>>,
}

impl NotifySlot {
    fn shared() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(None),
        })
    }

    fn set(&self, callback: FtTikTokNotifyFn, user_data: *mut c_void) {
        let mut slot = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = callback.map(|callback| Notify {
            callback,
            user_data,
        });
    }

    /// Invokes the installed callback, if any. Never holds the lock while calling, so the
    /// callback may safely call back into the ABI (for example `ft_tiktok_set_notify`).
    fn call(&self) {
        let callback = {
            let slot = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            slot.as_ref().map(|n| (n.callback, n.user_data))
        };
        if let Some((callback, user_data)) = callback {
            // SAFETY: the host owns `user_data` and keeps it valid while installed.
            unsafe { callback(user_data) };
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------------------------

/// Creates a handle from a JSON configuration object.
///
/// `config_json` may be null or an empty string for defaults. Recognised keys (all optional):
///
/// ```json
/// {
///   "settings": { "enabled": false, "title": "", "category_name": "", "category_id": "",
///                 "mature": false },
///   "api_base": null,
///   "web_base": null,
///   "session_file": null,
///   "store": { "kind": "keyring", "service": "Ferrous Studio",
///              "account": "streamlabs-tiktok", "token": null }
/// }
/// ```
///
/// `store.kind` is `"keyring"` (the default; falls back to an in-memory token if Windows
/// Credential Manager is unavailable) or `"memory"`. `store.token` seeds an in-memory store and
/// exists for tests/embedded hosts.
///
/// Returns null on failure; read [`crate::ft_tiktok_last_error`] on the same thread. The handle
/// owns a dedicated Tokio runtime thread, so freeing it joins that thread.
///
/// # Safety
/// `config_json` must be null or a NUL-terminated UTF-8 string valid for the call. Rust does not
/// retain the pointer.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_new(config_json: *const c_char) -> *mut FtTikTok {
    crate::error::install_panic_hook();
    crate::error::begin();
    // SAFETY: forwarded from the caller's contract.
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let config = unsafe { parse_config(config_json) }?;
        FtTikTok::open(config).map(Box::into_raw)
    })) {
        Ok(Ok(handle)) => handle,
        Ok(Err(message)) => {
            set_last_error(message);
            ptr::null_mut()
        }
        Err(payload) => {
            let message = format!("panic caught while creating the TikTok handle: {payload:?}");
            log::error!("ferrous-tiktok-ffi: {message}");
            set_last_error(message);
            ptr::null_mut()
        }
    }
}

/// Ends the room (waiting up to `SHUTDOWN_END_WAIT`), then frees the handle and joins its
/// runtime thread. Null is a no-op. The handle must not be used afterwards.
///
/// This can block for up to ~1.5 s while Streamlabs confirms the room end. Call it on a worker
/// thread at app exit; do not call it from inside a notify callback (that runs on a runtime
/// thread).
///
/// # Safety
/// `handle` must be null or a live handle returned by [`ft_tiktok_new`] that has not been freed.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_free(handle: *mut FtTikTok) {
    crate::error::install_panic_hook();
    crate::error::begin();
    if handle.is_null() {
        return;
    }
    crate::error::guard_void(|| {
        // SAFETY: the caller transfers ownership of a live handle exactly once.
        drop(unsafe { Box::from_raw(handle) });
    });
}

/// Installs (or clears) the wake-up callback invoked after an event is queued.
///
/// The callback runs on a background thread (a service worker or the caller of a command), never
/// while the ABI holds a lock. It must only signal the GUI: in Qt, emit a queued signal or post
/// a `QMetaObject::invokeMethod(..., Qt::QueuedConnection)` and return. It may call trivial ABI
/// setters (such as this function to clear the hook), but must never free the handle.
///
/// Passing a null `callback` clears the hook. `user_data` is passed through untouched and must
/// stay valid until the hook is cleared or the handle is freed.
///
/// # Safety
/// `handle` must be a live handle. `callback` must be null or a valid C function pointer, and
/// `user_data` must remain valid while installed.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_set_notify(
    handle: *mut FtTikTok,
    callback: FtTikTokNotifyFn,
    user_data: *mut c_void,
) -> FtCode {
    guard(|| {
        // SAFETY: the caller promises a live handle.
        let Some(handle) = (unsafe { handle.as_ref() }) else {
            set_last_error("null TikTok handle");
            return crate::error::FT_E_INVALID;
        };
        handle.set_notify(callback, user_data);
        FT_OK
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<FtTikTok>();
    }

    #[test]
    fn default_config_parses_from_null() {
        // SAFETY: null is explicitly accepted.
        let config = unsafe { parse_config(ptr::null()) }.expect("defaults");
        assert!(matches!(config.store.kind, StoreKind::Keyring));
        assert_eq!(config.store.service, DEFAULT_KEYRING_SERVICE);
    }

    #[test]
    fn memory_store_seeds_the_token() {
        let store = open_store(&StoreConfig {
            kind: StoreKind::Memory,
            token: Some("abc".into()),
            ..StoreConfig::default()
        })
        .expect("memory store");
        assert_eq!(store.load().unwrap().as_deref(), Some("abc"));
    }
}

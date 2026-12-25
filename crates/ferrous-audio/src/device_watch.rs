//! Tells the device thread when Windows adds, removes or switches an audio device.
//!
//! Asking for the full list of devices goes through the Windows audio service, opens every device's
//! properties and costs more the more devices there are (virtual cables, a GoXLR, headsets). It used
//! to be asked for once a second, all day. OBS lets Windows say when something changed; so does this.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long after a change the list is still read every second: a device that was just plugged in
/// takes a moment to become usable.
const SETTLING: Duration = Duration::from_secs(5);
/// How often to look when nothing has been reported, in case a report was missed.
const NOW_AND_THEN: Duration = Duration::from_secs(20);

pub(crate) struct DeviceWatch {
    changed: Arc<AtomicBool>,
    last_change: Instant,
    /// Windows reports changes. Without it the list is read every second, as before.
    #[cfg(windows)]
    reports: Option<win::Registration>,
}

impl DeviceWatch {
    /// Call on the thread that will use it.
    pub(crate) fn start() -> Self {
        let changed = Arc::new(AtomicBool::new(false));
        Self {
            #[cfg(windows)]
            reports: match win::register(changed.clone()) {
                Ok(r) => Some(r),
                Err(e) => {
                    log::info!(
                        "audio device changes are not reported here ({e}); checking instead"
                    );
                    None
                }
            },
            changed,
            last_change: Instant::now(),
        }
    }

    fn reported(&self) -> bool {
        #[cfg(windows)]
        return self.reports.is_some();
        #[cfg(not(windows))]
        false
    }

    /// Whether to read the device list now. `settled`: every device that should be open is.
    pub(crate) fn due(&mut self, last_read: Instant, settled: bool) -> bool {
        let now = Instant::now();
        if self.changed.swap(false, Ordering::Relaxed) {
            self.last_change = now;
        }
        let calm = self.reported() && settled && now - self.last_change > SETTLING;
        now - last_read >= wait_between(calm)
    }
}

fn wait_between(calm: bool) -> Duration {
    if calm {
        NOW_AND_THEN
    } else {
        crate::DEVICE_POLL
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use windows::core::{implement, PCWSTR};
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::Media::Audio::{
        EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
        MMDeviceEnumerator, DEVICE_STATE,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    #[implement(IMMNotificationClient)]
    struct Client(Arc<AtomicBool>);

    impl Client_Impl {
        fn note(&self) -> windows::core::Result<()> {
            self.0.store(true, Ordering::Relaxed);
            Ok(())
        }
    }

    // Called on a thread of Windows' own: only raises the flag, as the documentation asks.
    impl IMMNotificationClient_Impl for Client_Impl {
        fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
            self.note()
        }
        fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
            self.note()
        }
        fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
            self.note()
        }
        fn OnDefaultDeviceChanged(
            &self,
            _: EDataFlow,
            _: ERole,
            _: &PCWSTR,
        ) -> windows::core::Result<()> {
            self.note()
        }
        // Volume and format details change often and are no reason to read the list again.
        fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
            Ok(())
        }
    }

    pub(super) struct Registration {
        devices: IMMDeviceEnumerator,
        client: IMMNotificationClient,
    }

    impl Drop for Registration {
        fn drop(&mut self) {
            // SAFETY: the pair registered below, unregistered once.
            unsafe {
                let _ = self
                    .devices
                    .UnregisterEndpointNotificationCallback(&self.client);
            }
        }
    }

    pub(super) fn register(changed: Arc<AtomicBool>) -> windows::core::Result<Registration> {
        // SAFETY: COM calls on this thread. cpal initialises COM on it as well; a second
        // initialisation, or one in another mode, is reported and harmless.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let client: IMMNotificationClient = Client(changed).into();
            devices.RegisterEndpointNotificationCallback(&client)?;
            Ok(Registration { devices, client })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_or_a_missing_device_is_looked_into_at_once() {
        assert_eq!(wait_between(false), crate::DEVICE_POLL);
        assert!(wait_between(true) >= Duration::from_secs(10));
        let mut w = DeviceWatch::start();
        w.changed.store(true, Ordering::Relaxed);
        let long_ago = Instant::now()
            .checked_sub(Duration::from_secs(2))
            .unwrap_or_else(Instant::now);
        assert!(w.due(long_ago, true) || long_ago.elapsed() < crate::DEVICE_POLL);
        assert!(!w.changed.load(Ordering::Relaxed));
    }
}

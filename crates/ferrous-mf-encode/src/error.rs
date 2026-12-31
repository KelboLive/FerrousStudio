//! Errors, classified the way `ferrous-output::stats::FailureClass` classifies output failures
//! (req #4: "a classified error, like the engine's output recovery expects"), so the engine can
//! decide retryable vs. not without string-matching a message. This crate does not depend on
//! `ferrous-output` (it must build standalone, req: "usable and tested on its own"); `ErrorClass`
//! is a small, independent enum with the same shape, meant to be mapped to
//! `ferrous_output::stats::FailureClass` one-to-one at the engine-integration step (PLAN.md step
//! 6), not before.

use std::fmt;

/// Same taxonomy as `ferrous_output::stats::FailureClass`, kept separate so this crate has no
/// dependency on `ferrous-output`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorClass {
    /// The MFT, its device, or the adapter it was opened on is gone or unusable (device removed,
    /// `DXGI_ERROR_DEVICE_REMOVED`/`DXGI_ERROR_DEVICE_RESET`, MFT lost mid-stream).
    Device,
    /// No hardware MFT exists for the requested codec, or it refused the requested parameters
    /// (profile/level/rate-control combination not supported).
    Encoder,
    /// Not yet implemented in this crate (see `docs/archive/wip/mf-encode/PLAN.md`): distinct from
    /// `Encoder` so a caller never mistakes "we haven't written this part yet" for "the hardware
    /// can't do it".
    Unimplemented,
    /// No clue, or a Windows API call failed for a reason this crate does not classify yet.
    Unknown,
}

impl ErrorClass {
    /// Lowercase name for the error class.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Device => "device",
            Self::Encoder => "encoder",
            Self::Unimplemented => "unimplemented",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for ErrorClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Failure from the Media Foundation encoder probe/encode path.
#[derive(thiserror::Error, Debug)]
pub enum Error {
    #[error("{0}")]
    Device(String),
    #[error("{0}")]
    Encoder(String),
    /// A function this crate has not implemented yet, because it cannot be written correctly
    /// without hardware to check it against (see `docs/archive/wip/mf-encode/PLAN.md`). Never a best-guess
    /// implementation standing in for this variant.
    #[error("not yet implemented: {0} (see docs/archive/wip/mf-encode/PLAN.md)")]
    Unimplemented(String),
    /// A capability this crate has decided not to support (e.g. no Windows build target), as
    /// opposed to "not written yet".
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("{0}")]
    Unknown(String),
}

impl Error {
    /// Which class this error belongs to.
    pub fn class(&self) -> ErrorClass {
        match self {
            Self::Device(_) => ErrorClass::Device,
            Self::Encoder(_) => ErrorClass::Encoder,
            Self::Unimplemented(_) => ErrorClass::Unimplemented,
            Self::Unsupported(_) => ErrorClass::Unimplemented,
            Self::Unknown(_) => ErrorClass::Unknown,
        }
    }

    /// Wraps a failed Windows/COM call with the API name that failed, for a consistent message
    /// shape (`"<api> failed: <HRESULT/message>"`) across `probe` and `interop`.
    #[cfg(windows)]
    pub fn windows(api: &str, e: windows::core::Error) -> Self {
        // DXGI_ERROR_DEVICE_REMOVED = 0x887A0005, DXGI_ERROR_DEVICE_RESET = 0x887A0007.
        // TODO(verify): confirm these two HRESULTs are the complete "device gone" set this crate
        // should treat as retryable; `ferrous-output::recovery::is_recoverable` has the fuller,
        // message-based taxonomy to cross-check against at the integration step.
        const DXGI_ERROR_DEVICE_REMOVED: i32 = 0x887A_0005u32 as i32;
        const DXGI_ERROR_DEVICE_RESET: i32 = 0x887A_0007u32 as i32;
        let code = e.code().0;
        let msg = format!("{api} failed: {e}");
        if code == DXGI_ERROR_DEVICE_REMOVED || code == DXGI_ERROR_DEVICE_RESET {
            Self::Device(msg)
        } else {
            Self::Unknown(msg)
        }
    }
}

/// Result alias for this crate's `Error`.
pub type Result<T> = std::result::Result<T, Error>;

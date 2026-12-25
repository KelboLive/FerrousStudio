//! Stable identities for saved capture sources.
//!
//! A saved display, window or camera source used to identify its device by position (a monitor
//! index) or by a display/window/device *name*, so a reordered monitor, a retitled window or a
//! renamed camera could silently point a source at a different device. These types are the
//! additive, optional identity stored beside the legacy field; see
//! `docs/archive/DESIGN-STABLE-SOURCE-IDS.md` (KI-27).
//!
//! They are plain serde data with no Windows types: `ferrous-capture` builds them from its
//! enumerations and resolves them, `ferrous-core` only stores them. Every field is optional and
//! skipped when absent, so a document written by a build without ids stays byte-identical and a
//! document without ids still loads (with `None`).

use serde::{Deserialize, Serialize};

/// Strongest-to-weakest identity of one display output.
///
/// The tiers follow the design (§2.1, §5.2):
///
/// 1. [`DisplayId::path`] — `DISPLAYCONFIG_TARGET_DEVICE_NAME.monitorDevicePath`, the monitor's own
///    device-interface path (EDID + instance). Survives arrangement and primary changes; normally
///    also a driver/GPU change.
/// 2. [`DisplayId::adapter_luid`] + [`DisplayId::target_id`] — "which port". Survives arrangement
///    but not a GPU change.
/// 3. [`DisplayId::device_name`] — `\\.\DISPLAYn`, the GDI name assigned to a display path. Weakest:
///    kept for display, logging and legacy matching only.
///
/// A resolver compares every tier the id has *and* the current topology can answer, and refuses
/// (`Ambiguous`) when two tiers point at different outputs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DisplayId {
    /// `DISPLAYCONFIG_TARGET_DEVICE_NAME.monitorDevicePath`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `LUID` of the output's adapter, as `(HighPart << 32) | LowPart`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter_luid: Option<i64>,
    /// `DISPLAYCONFIG_PATH_TARGET_INFO.id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<u32>,
    /// `\\.\DISPLAYn` at pick time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
}

impl DisplayId {
    /// True when the id carries no tier at all: nothing to resolve, never written by a picker.
    pub fn is_empty(&self) -> bool {
        self.path.is_none()
            && self.adapter_luid.is_none()
            && self.target_id.is_none()
            && self.device_name.is_none()
    }

    /// A one-line description for the error surface (design §4.2), for example
    /// `\\.\DISPLAY2 (path \\?\DISPLAY#GSM5B7F#5&…)`. The caller prefixes it.
    pub fn describe(&self) -> String {
        let mut out = self.device_name.clone().unwrap_or_else(|| "display".into());
        if let Some(path) = self.path.as_deref().filter(|p| !p.trim().is_empty()) {
            out.push_str(&format!(" (path {path})"));
        }
        if let (Some(luid), Some(target)) = (self.adapter_luid, self.target_id) {
            out.push_str(&format!(" (output {luid:#x}:{target})"));
        }
        out
    }
}

/// Identity of one window: the handle, validated by class + process so a recycled handle cannot
/// attach the source to an unrelated window (design §5.1).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WindowId {
    /// `HWND` at pick time. Only trusted after `IsWindow` and class + process still agree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hwnd: Option<u64>,
    /// The window class (`Chrome_WidgetWin_1`, `Notepad`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// Image name, not pid: a restarted app has a new pid but the same image name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// `GetProcessTimes` creation time in 100 ns units. Optional generation marker: a pid can be
    /// reused, a creation time cannot; unavailable on protected/elevated processes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_started: Option<u64>,
    /// Exact title at pick time, for disambiguation only. Not a match key on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

impl WindowId {
    /// True when the id carries no key at all.
    pub fn is_empty(&self) -> bool {
        self.hwnd.is_none() && self.class.is_none() && self.process.is_none()
    }

    /// A one-line description for the error surface, for example
    /// `window 0x00000000001A2B3C (class Notepad, process notepad.exe)`.
    pub fn describe(&self) -> String {
        let hwnd = self
            .hwnd
            .map(|h| format!("0x{h:016X}"))
            .unwrap_or_else(|| "window".into());
        let mut out = format!("window {hwnd}");
        let class = self.class.as_deref().unwrap_or("");
        let process = self.process.as_deref().unwrap_or("");
        match (class.is_empty(), process.is_empty()) {
            (false, false) => out.push_str(&format!(" (class {class}, process {process})")),
            (false, true) => out.push_str(&format!(" (class {class})")),
            (true, false) => out.push_str(&format!(" (process {process})")),
            (true, true) => {}
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_id_serialises_as_an_empty_object() {
        assert!(DisplayId::default().is_empty());
        assert!(WindowId::default().is_empty());
        assert_eq!(serde_json::to_string(&DisplayId::default()).unwrap(), "{}");
        assert_eq!(serde_json::to_string(&WindowId::default()).unwrap(), "{}");
    }

    #[test]
    fn display_id_round_trips_every_tier() {
        let id = DisplayId {
            path: Some(
                r"\\?\DISPLAY#GSM5B7F#5&2a1b2c3d&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
                    .into(),
            ),
            adapter_luid: Some(-0x0000_0001_2345_6789),
            target_id: Some(4352),
            device_name: Some(r"\\.\DISPLAY2".into()),
        };
        let back: DisplayId = serde_json::from_str(&serde_json::to_string(&id).unwrap()).unwrap();
        assert_eq!(back, id);
        assert!(id.describe().contains(r"\\.\DISPLAY2"));
        assert!(id.describe().contains("path"));
    }

    #[test]
    fn window_id_round_trips_every_field_and_describes_itself() {
        let id = WindowId {
            hwnd: Some(0x1A2B3C),
            class: Some("Notepad".into()),
            process: Some("notepad.exe".into()),
            process_started: Some(133_000_000_000_000_000),
            title: Some("Untitled - Notepad".into()),
        };
        let back: WindowId = serde_json::from_str(&serde_json::to_string(&id).unwrap()).unwrap();
        assert_eq!(back, id);
        let text = id.describe();
        assert!(text.contains("0x00000000001A2B3C"), "{text}");
        assert!(text.contains("class Notepad"), "{text}");
        assert!(text.contains("process notepad.exe"), "{text}");
    }
}

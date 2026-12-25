//! Pure resolution of a saved source identity against a snapshot of the current devices.
//!
//! The rule, from `docs/archive/DESIGN-STABLE-SOURCE-IDS.md` §2.2: **a stable id is resolved by the id
//! only; a present id that misses is `Missing`, never a reason to match the legacy field.** The
//! legacy field is exactly the value that is wrong after a reorder, so falling through to it is
//! the silent retarget this exists to prevent.
//!
//! These functions take plain snapshots (no Windows types, no I/O), so the topology and reorder
//! proofs run on any machine in CI. The Windows enumerations in [`crate::wgc`],
//! [`crate::dxgi`] and [`crate::mfcam`] build the snapshots and open the entry a pick names.

use ferrous_core::{DisplayId, WindowId};

/// What a pick found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// Exactly one entry matched; its index in the snapshot.
    One(usize),
    /// Nothing matched. The caller reports "device not found" and must not substitute anything.
    Missing,
    /// More than one entry is indistinguishable (or the id's own tiers disagree). Re-pick.
    Ambiguous,
}

/// One display output in a snapshot, in capture enumeration order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayKey {
    /// `monitorDevicePath`, the monitor's own device-interface path.
    pub path: Option<String>,
    pub adapter_luid: Option<i64>,
    pub target_id: Option<u32>,
    /// `\\.\DISPLAYn` (weakest tier).
    pub device_name: Option<String>,
}

/// One window in a snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowKey {
    pub hwnd: u64,
    pub class: String,
    pub process: String,
    pub process_started: Option<u64>,
    pub title: String,
    /// Still a live top-level window (`IsWindow`) when the snapshot was taken.
    pub valid: bool,
}

/// Decide a set of tier matches, refusing when two tiers name different entries.
fn accept(found: &mut Option<usize>, matches: &[usize]) -> Result<(), Pick> {
    match matches {
        [] => Ok(()),
        [one] => match *found {
            Some(previous) if previous != *one => Err(Pick::Ambiguous),
            _ => {
                *found = Some(*one);
                Ok(())
            }
        },
        // Two outputs with the same path/LUID/name cannot be told apart: refuse rather than guess.
        _ => Err(Pick::Ambiguous),
    }
}

fn eq_ci(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

/// Resolve a saved display id against the current outputs.
///
/// Every tier the id has *and* the snapshot can answer is compared (path, then adapter
/// LUID + target id, then the GDI device name). Tiers that agree pick one entry; tiers that name
/// different entries are an internally inconsistent id and yield [`Pick::Ambiguous`]. When none of
/// the stored tiers can be answered at all — the display is gone, or the topology reports nothing
/// comparable — the result is [`Pick::Missing`]; the legacy `monitor_index` is never consulted.
pub fn pick_display(id: &DisplayId, keys: &[DisplayKey]) -> Pick {
    if id.is_empty() || keys.is_empty() {
        return Pick::Missing;
    }
    let topology_paths = keys.iter().any(|k| non_empty(k.path.as_deref()).is_some());
    let topology_ports = keys
        .iter()
        .any(|k| k.adapter_luid.is_some() && k.target_id.is_some());
    let topology_names = keys
        .iter()
        .any(|k| non_empty(k.device_name.as_deref()).is_some());

    let mut found: Option<usize> = None;
    let mut answerable = false;

    if let Some(path) = non_empty(id.path.as_deref()) {
        if topology_paths {
            answerable = true;
            let matches: Vec<usize> = keys
                .iter()
                .enumerate()
                .filter(|(_, k)| k.path.as_deref().is_some_and(|p| eq_ci(p, path)))
                .map(|(i, _)| i)
                .collect();
            if let Err(pick) = accept(&mut found, &matches) {
                return pick;
            }
        }
    }
    if let (Some(luid), Some(target)) = (id.adapter_luid, id.target_id) {
        if topology_ports {
            answerable = true;
            let matches: Vec<usize> = keys
                .iter()
                .enumerate()
                .filter(|(_, k)| k.adapter_luid == Some(luid) && k.target_id == Some(target))
                .map(|(i, _)| i)
                .collect();
            if let Err(pick) = accept(&mut found, &matches) {
                return pick;
            }
        }
    }
    if let Some(name) = non_empty(id.device_name.as_deref()) {
        if topology_names {
            answerable = true;
            let matches: Vec<usize> = keys
                .iter()
                .enumerate()
                .filter(|(_, k)| k.device_name.as_deref().is_some_and(|n| eq_ci(n, name)))
                .map(|(i, _)| i)
                .collect();
            if let Err(pick) = accept(&mut found, &matches) {
                return pick;
            }
        }
    }

    // Nothing the id stores could be checked against this topology: refuse rather than guess.
    if !answerable {
        return Pick::Missing;
    }
    found.map_or(Pick::Missing, Pick::One)
}

fn class_agrees(id: &WindowId, key: &WindowKey) -> bool {
    non_empty(id.class.as_deref()).is_none_or(|class| eq_ci(class, key.class.trim()))
}

fn process_agrees(id: &WindowId, key: &WindowKey) -> bool {
    non_empty(id.process.as_deref()).is_none_or(|process| eq_ci(process, key.process.trim()))
}

fn started_agrees(id: &WindowId, key: &WindowKey) -> bool {
    match (id.process_started, key.process_started) {
        (Some(want), Some(have)) => want == have,
        // A protected/elevated process may refuse its creation time: compare what is available.
        _ => true,
    }
}

/// Resolve a saved window id against the current windows.
///
/// 1. The stored `HWND`, trusted only while `IsWindow` and class + process still agree. A live
///    handle that disagrees is a **recycled handle**: `Missing`, never a reason to fall through to
///    the class + process tier (that is how a source could attach to an unrelated window).
/// 2. The window was recreated with a new handle: class + process (+ creation time when both sides
///    have one) must name exactly one window. Several are disambiguated by the stored exact title;
///    if that does not single one out, the answer is `Ambiguous`, not the first match.
pub fn pick_window(id: &WindowId, keys: &[WindowKey]) -> Pick {
    if id.is_empty() || keys.is_empty() {
        return Pick::Missing;
    }
    if let Some(hwnd) = id.hwnd {
        if let Some((index, key)) = keys
            .iter()
            .enumerate()
            .find(|(_, k)| k.valid && k.hwnd == hwnd)
        {
            if class_agrees(id, key) && process_agrees(id, key) {
                return Pick::One(index);
            }
            // A protected/elevated process can refuse its image name. Class alone is not enough to
            // trust the handle, but this is "can't verify", not "a different window": refuse with
            // a re-pick rather than claiming the device is gone.
            let unverifiable =
                non_empty(id.process.as_deref()).is_some() && key.process.trim().is_empty();
            return if unverifiable && class_agrees(id, key) {
                Pick::Ambiguous
            } else {
                Pick::Missing
            };
        }
    }
    // Class + process are both required: class alone (a browser's shared class, an elevated
    // process whose image name Windows refuses) is not enough to identify a window.
    let (Some(class), Some(process)) = (
        non_empty(id.class.as_deref()),
        non_empty(id.process.as_deref()),
    ) else {
        return Pick::Missing;
    };
    let candidates: Vec<usize> = keys
        .iter()
        .enumerate()
        .filter(|(_, k)| {
            k.valid
                && eq_ci(class, k.class.trim())
                && eq_ci(process, k.process.trim())
                && started_agrees(id, k)
        })
        .map(|(i, _)| i)
        .collect();
    match candidates.as_slice() {
        [] => Pick::Missing,
        [one] => Pick::One(*one),
        several => {
            let title = id.title.as_deref();
            let exact: Vec<usize> = several
                .iter()
                .copied()
                .filter(|&i| title.is_some_and(|t| keys[i].title == t))
                .collect();
            match exact.as_slice() {
                [one] => Pick::One(*one),
                _ => Pick::Ambiguous,
            }
        }
    }
}

fn one(matches: Vec<usize>) -> Pick {
    match matches.as_slice() {
        [] => Pick::Missing,
        [index] => Pick::One(*index),
        _ => Pick::Ambiguous,
    }
}

/// Resolve a saved camera against the current devices (`(friendly name, symbolic link)` pairs).
///
/// A stored path is compared case-insensitively against the symbolic links and is the only key
/// used: when it misses, the answer is `Missing`, never a match by `name`. The name is consulted
/// only for a legacy source that has no path.
pub fn pick_camera(path: Option<&str>, name: &str, cams: &[(String, Option<String>)]) -> Pick {
    if let Some(path) = non_empty(path) {
        return one(cams
            .iter()
            .enumerate()
            .filter(|(_, (_, link))| link.as_deref().is_some_and(|l| eq_ci(l, path)))
            .map(|(i, _)| i)
            .collect());
    }
    let Some(name) = non_empty(Some(name)) else {
        return Pick::Missing;
    };
    one(cams
        .iter()
        .enumerate()
        .filter(|(_, (device, _))| eq_ci(device.trim(), name))
        .map(|(i, _)| i)
        .collect())
}

/// The legacy address: an index into the current enumeration.
///
/// An out-of-range index is `Missing`. There is deliberately no "fall back to the primary display"
/// case: capturing the laptop screen because the saved monitor was unplugged is the defect
/// (design §4.1), not a recovery.
pub fn pick_legacy_index(index: usize, len: usize) -> Pick {
    if index < len {
        Pick::One(index)
    } else {
        Pick::Missing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(
        path: Option<&str>,
        luid: Option<i64>,
        target: Option<u32>,
        name: &str,
    ) -> DisplayKey {
        DisplayKey {
            path: path.map(str::to_string),
            adapter_luid: luid,
            target_id: target,
            device_name: Some(name.to_string()),
        }
    }

    /// Two snapshots of one topology, A=[M1,M2] then B=[M2,M1]: the saved path follows M1.
    #[test]
    fn a_reordered_display_keeps_its_source() {
        let m1 = (Some(r"\\?\DISPLAY#M1#1"), 1i64, 10u32, r"\\.\DISPLAY1");
        let m2 = (Some(r"\\?\DISPLAY#M2#2"), 2i64, 20u32, r"\\.\DISPLAY2");
        let a = [
            display(m1.0, Some(m1.1), Some(m1.2), m1.3),
            display(m2.0, Some(m2.1), Some(m2.2), m2.3),
        ];
        let b = [
            display(m2.0, Some(m2.1), Some(m2.2), m2.3),
            display(m1.0, Some(m1.1), Some(m1.2), m1.3),
        ];
        let id = DisplayId {
            path: Some(m1.0.unwrap().into()),
            adapter_luid: Some(m1.1),
            target_id: Some(m1.2),
            device_name: Some(m1.3.into()),
        };
        assert_eq!(pick_display(&id, &a), Pick::One(0));
        assert_eq!(pick_display(&id, &b), Pick::One(1));

        // The legacy index is positional: it picks whatever is at 0, which is the defect.
        assert_eq!(pick_legacy_index(0, b.len()), Pick::One(0));
        assert_eq!(pick_legacy_index(0, a.len()), Pick::One(0));
    }

    /// A path alone survives a GPU change that moves the LUID and the GDI name.
    #[test]
    fn the_path_tier_survives_a_renumbered_output() {
        let id = DisplayId {
            path: Some(r"\\?\DISPLAY#M1#1".into()),
            adapter_luid: Some(1),
            target_id: Some(10),
            device_name: Some(r"\\.\DISPLAY1".into()),
        };
        let moved = [display(
            Some(r"\\?\DISPLAY#M1#1"),
            Some(9),
            Some(99),
            r"\\.\DISPLAY3",
        )];
        assert_eq!(pick_display(&id, &moved), Pick::One(0));
    }

    /// An id whose tiers disagree with each other is refused, not resolved by the lower tier.
    #[test]
    fn an_internally_inconsistent_id_is_ambiguous() {
        let id = DisplayId {
            path: Some(r"\\?\DISPLAY#M1#1".into()),
            adapter_luid: Some(2),
            target_id: Some(20),
            device_name: None,
        };
        let keys = [
            display(
                Some(r"\\?\DISPLAY#M1#1"),
                Some(1),
                Some(10),
                r"\\.\DISPLAY1",
            ),
            display(
                Some(r"\\?\DISPLAY#M2#2"),
                Some(2),
                Some(20),
                r"\\.\DISPLAY2",
            ),
        ];
        assert_eq!(pick_display(&id, &keys), Pick::Ambiguous);
    }

    /// The id that used to silently capture the primary is now a miss, even though `display_name`
    /// still names a present monitor (it is just a different one).
    #[test]
    fn a_display_id_that_misses_is_missing_not_the_legacy_index() {
        let keys = [display(
            Some(r"\\?\DISPLAY#M2#2"),
            Some(2),
            Some(20),
            r"\\.\DISPLAY2",
        )];
        let id = DisplayId {
            path: Some(r"\\?\DISPLAY#GONE#9".into()),
            adapter_luid: Some(1),
            target_id: Some(10),
            device_name: None,
        };
        assert_eq!(pick_display(&id, &keys), Pick::Missing);
        // The legacy index 0 would have matched something: the id must not use it.
        assert_eq!(pick_legacy_index(0, keys.len()), Pick::One(0));
    }

    #[test]
    fn an_out_of_range_monitor_index_is_missing() {
        assert_eq!(pick_legacy_index(2, 2), Pick::Missing);
        assert_eq!(pick_legacy_index(usize::MAX, 1), Pick::Missing);
        assert_eq!(pick_legacy_index(1, 2), Pick::One(1));
    }

    fn window(hwnd: u64, class: &str, process: &str, title: &str) -> WindowKey {
        WindowKey {
            hwnd,
            class: class.into(),
            process: process.into(),
            process_started: None,
            title: title.into(),
            valid: true,
        }
    }

    fn window_id(hwnd: Option<u64>, class: &str, process: &str, title: &str) -> WindowId {
        WindowId {
            hwnd,
            class: Some(class.into()),
            process: Some(process.into()),
            process_started: None,
            title: Some(title.into()),
        }
    }

    #[test]
    fn a_retitled_window_keeps_its_source() {
        let id = window_id(Some(0x10), "Notepad", "notepad.exe", "Untitled - Notepad");
        let keys = [window(
            0x10,
            "Notepad",
            "notepad.exe",
            "notes.txt - Notepad",
        )];
        assert_eq!(pick_window(&id, &keys), Pick::One(0));
    }

    #[test]
    fn a_recreated_window_is_found_by_class_and_process() {
        let id = window_id(Some(0x10), "Notepad", "notepad.exe", "Untitled - Notepad");
        let keys = [window(
            0x20,
            "Notepad",
            "notepad.exe",
            "notes.txt - Notepad",
        )];
        assert_eq!(pick_window(&id, &keys), Pick::One(0));
    }

    #[test]
    fn a_recycled_handle_is_missing_and_never_matches_the_other_window() {
        let id = window_id(Some(0x10), "Notepad", "notepad.exe", "Untitled - Notepad");
        // The handle now belongs to a different window class/process; another Notepad exists.
        let keys = [
            window(0x10, "Chrome_WidgetWin_1", "chrome.exe", "Inbox - Chrome"),
            window(0x20, "Notepad", "notepad.exe", "Untitled - Notepad"),
        ];
        assert_eq!(pick_window(&id, &keys), Pick::Missing);
    }

    #[test]
    fn a_handle_whose_process_windows_refuses_is_unverifiable_not_reused() {
        let id = window_id(Some(0x10), "Notepad", "notepad.exe", "Untitled - Notepad");
        // Elevated/anti-cheat windows may refuse the image name: class alone cannot validate the
        // handle, so the answer is a re-pick, not "device not found" and not the handle.
        let keys = [window(0x10, "Notepad", "", "Untitled - Notepad")];
        assert_eq!(pick_window(&id, &keys), Pick::Ambiguous);
    }

    #[test]
    fn several_class_and_process_matches_are_narrowed_by_the_exact_title() {
        let id = window_id(None, "Chrome_WidgetWin_1", "chrome.exe", "Inbox - Chrome");
        let keys = [
            window(0x10, "Chrome_WidgetWin_1", "chrome.exe", "Inbox - Chrome"),
            window(0x20, "Chrome_WidgetWin_1", "chrome.exe", "News - Chrome"),
        ];
        assert_eq!(pick_window(&id, &keys), Pick::One(0));
    }

    #[test]
    fn several_indistinguishable_windows_are_ambiguous() {
        let id = window_id(None, "Chrome_WidgetWin_1", "chrome.exe", "Inbox - Chrome");
        let keys = [
            window(0x10, "Chrome_WidgetWin_1", "chrome.exe", "Inbox - Chrome"),
            window(0x20, "Chrome_WidgetWin_1", "chrome.exe", "Inbox - Chrome"),
        ];
        assert_eq!(pick_window(&id, &keys), Pick::Ambiguous);
    }

    #[test]
    fn a_window_id_that_misses_never_uses_the_title_substring() {
        let id = window_id(Some(0x10), "Notepad", "notepad.exe", "Untitled - Notepad");
        let keys = [window(
            0x20,
            "Chrome_WidgetWin_1",
            "chrome.exe",
            "Untitled - Notepad",
        )];
        assert_eq!(pick_window(&id, &keys), Pick::Missing);
    }

    #[test]
    fn the_process_creation_time_separates_a_reused_image_name() {
        let mut id = window_id(None, "ConsoleWindowClass", "cmd.exe", "Command Prompt");
        id.process_started = Some(100);
        let mut old = window(0x10, "ConsoleWindowClass", "cmd.exe", "Command Prompt");
        old.process_started = Some(50);
        let mut new = window(0x20, "ConsoleWindowClass", "cmd.exe", "Command Prompt");
        new.process_started = Some(100);
        assert_eq!(pick_window(&id, &[old, new]), Pick::One(1));
    }

    fn cam(name: &str, path: Option<&str>) -> (String, Option<String>) {
        (name.into(), path.map(str::to_string))
    }

    #[test]
    fn a_renamed_camera_resolves_by_path() {
        let path = r"\\?\usb#vid_046d&pid_085e#1";
        let cams = [cam("Logitech BRIO", Some(path))];
        assert_eq!(pick_camera(Some(path), "BRIO", &cams), Pick::One(0));
    }

    #[test]
    fn a_camera_path_that_misses_never_falls_back_to_the_name() {
        let cams = [cam("USB Video Device", None)];
        let gone = r"\\?\usb#vid_046d&pid_085e#9";
        assert_eq!(
            pick_camera(Some(gone), "USB Video Device", &cams),
            Pick::Missing
        );
    }

    #[test]
    fn two_identical_camera_names_are_told_apart_by_path() {
        let a = r"\\?\usb#vid_1#a";
        let b = r"\\?\usb#vid_1#b";
        let cams = [
            cam("USB Video Device", Some(a)),
            cam("USB Video Device", Some(b)),
        ];
        assert_eq!(pick_camera(Some(b), "", &cams), Pick::One(1));
        // Without a path the legacy name is ambiguous, and the answer is "refuse", not "first".
        assert_eq!(
            pick_camera(None, "USB Video Device", &cams),
            Pick::Ambiguous
        );
    }

    #[test]
    fn a_legacy_camera_still_resolves_by_name() {
        let cams = [cam("Logitech BRIO", Some(r"\\?\usb#vid_046d&pid_085e#1"))];
        assert_eq!(pick_camera(None, "logitech brio", &cams), Pick::One(0));
    }
}

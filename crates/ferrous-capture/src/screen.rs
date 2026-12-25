//! Resolving a saved display identity to a live monitor.
//!
//! The resolution order is `id -> legacy index -> refuse` (design
//! `docs/archive/DESIGN-STABLE-SOURCE-IDS.md` §2.2). The identity is matched by [`crate::resolve`] against
//! one snapshot of the current outputs, and the same snapshot entry is the monitor that gets
//! opened: there is no second enumeration between pick and open.
//!
//! Shared by Windows Graphics Capture and DXGI Desktop Duplication, which address the same
//! `HMONITOR`s in the same enumeration order.

use ferrous_core::DisplayId;
use windows_capture::monitor::Monitor;

use crate::resolve::{pick_display, pick_legacy_index, DisplayKey, Pick};
use crate::DisplayTarget;

/// The monitor a saved display source names.
///
/// A present id is resolved by the id only: when none of its tiers matches, this is an error
/// naming the stored display and the legacy index is **not** consulted. An out-of-range legacy
/// index is an error too — there is no silent primary-display fallback (the fallback is the
/// retarget bug: a source saved for a docked monitor captured the laptop screen when unplugged).
pub(crate) fn monitor_for(index: usize, id: Option<&DisplayId>) -> anyhow::Result<Monitor> {
    let monitors = Monitor::enumerate().map_err(|e| anyhow::anyhow!("{e}"))?;
    let Some(id) = id.filter(|id| !id.is_empty()) else {
        return match pick_legacy_index(index, monitors.len()) {
            Pick::One(i) => Ok(monitors[i]),
            _ => Err(anyhow::anyhow!(
                "device not found: monitor index {index} is gone; re-pick the display"
            )),
        };
    };
    let targets = crate::display_targets();
    let keys: Vec<DisplayKey> = monitors
        .iter()
        .map(|monitor| {
            let name = monitor.device_name().unwrap_or_default();
            let target: Option<&DisplayTarget> = targets
                .iter()
                .find(|t| t.device_name.eq_ignore_ascii_case(&name));
            DisplayKey {
                path: target.and_then(|t| t.path.clone()),
                adapter_luid: target.and_then(|t| t.adapter_luid),
                target_id: target.and_then(|t| t.target_id),
                device_name: (!name.trim().is_empty()).then_some(name),
            }
        })
        .collect();
    match pick_display(id, &keys) {
        Pick::One(i) => monitors
            .get(i)
            .copied()
            .ok_or_else(|| anyhow::anyhow!("device not found: display {}", id.describe())),
        Pick::Missing => Err(anyhow::anyhow!(
            "device not found: display {}",
            id.describe()
        )),
        Pick::Ambiguous => Err(anyhow::anyhow!(
            "device ambiguous: display {}; re-pick the display",
            id.describe()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The old code silently captured the primary display here; the defect was that a docked
    /// monitor's source kept working after the monitor was unplugged, showing the laptop screen.
    #[test]
    fn an_out_of_range_monitor_index_is_an_error_naming_the_index() {
        let err = monitor_for(usize::MAX, None).unwrap_err().to_string();
        assert!(err.starts_with("device not found"), "{err}");
        assert!(err.contains("monitor index"), "{err}");
        assert!(err.contains(&usize::MAX.to_string()), "{err}");
    }

    /// A stored id that is not in the topology is a miss, even though a legacy index would have
    /// named a present monitor: no fall-through, no primary substitution.
    #[test]
    fn a_display_id_that_misses_is_an_error_not_the_primary_display() {
        let id = DisplayId {
            path: Some(r"\\?\DISPLAY#NOPE#0".into()),
            adapter_luid: Some(i64::MAX),
            target_id: Some(u32::MAX),
            device_name: None,
        };
        let err = monitor_for(0, Some(&id)).unwrap_err().to_string();
        assert!(err.starts_with("device not found: display"), "{err}");
    }
}

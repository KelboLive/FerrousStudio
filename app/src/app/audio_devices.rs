//! Audio device management.
//!
//! Maps audio device kinds to mixer slots, handles device notices and toasts,
//! and provides device state queries for the shell.

// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 3).

/// Which of the three device slots `kind` is, in `Mixer::device_states` order: the audio crate's
/// own `DeviceKind::index` is private to it.
pub(super) fn audio_slot(kind: ferrous_audio::DeviceKind) -> usize {
    use ferrous_audio::DeviceKind;
    match kind {
        DeviceKind::Input => 0,
        DeviceKind::Output => 1,
        DeviceKind::Monitor => 2,
    }
}

/// The device slot a mixer strip plays from, for the two built-in channels.
pub(super) fn strip_audio_slot(id: &str) -> Option<usize> {
    match id {
        "mic" => Some(audio_slot(ferrous_audio::DeviceKind::Input)),
        "desktop" => Some(audio_slot(ferrous_audio::DeviceKind::Output)),
        _ => None,
    }
}

/// The toasts one drained batch of engine device notices becomes: each notice's **own sentence**, in
/// the order the engine published them, with a notice identical to the one shown last for that slot
/// collapsed to nothing. (Kept per slot: two devices failing in turn would otherwise each make the
/// other's message new again, every few seconds.) `shown` is carried across frames by the shell, not reset per batch, so a device that
/// keeps failing is reported once - and the first report for it is never dropped, because it is the
/// one that sets `shown`.
///
/// Only a notice's own text is produced (one clone per notice to carry it in `shown`); an empty
/// batch returns an empty `Vec` without touching the heap, which is the ordinary frame.
pub(super) fn device_notice_toasts(
    notices: Vec<ferrous_audio::DeviceNotice>,
    shown: &mut [Option<String>; 3],
) -> Vec<(String, bool)> {
    let mut toasts = Vec::new();
    for notice in notices {
        let slot = audio_slot(notice.kind);
        let said = shown[slot].as_ref() == Some(&notice.message);
        // Two slots on one device say the same thing: once is enough.
        let said_for_another = notice.error && shown.iter().flatten().any(|m| *m == notice.message);
        shown[slot] = Some(notice.message.clone());
        if said || said_for_another {
            continue;
        }
        toasts.push((notice.message, notice.error));
    }
    toasts
}

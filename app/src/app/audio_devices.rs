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
/// the order the engine published them, with a notice identical to the one shown last collapsed to
/// nothing. `shown` is carried across frames by the shell, not reset per batch, so a device that
/// keeps failing is reported once - and the first report for it is never dropped, because it is the
/// one that sets `shown`.
///
/// Only a notice's own text is produced (one clone per notice to carry it in `shown`); an empty
/// batch returns an empty `Vec` without touching the heap, which is the ordinary frame.
pub(super) fn device_notice_toasts(
    notices: Vec<ferrous_audio::DeviceNotice>,
    shown: &mut Option<(ferrous_audio::DeviceKind, String)>,
) -> Vec<(String, bool)> {
    let mut toasts = Vec::new();
    for notice in notices {
        if shown
            .as_ref()
            .is_some_and(|(kind, message)| *kind == notice.kind && *message == notice.message)
        {
            continue;
        }
        *shown = Some((notice.kind, notice.message.clone()));
        toasts.push((notice.message, notice.error));
    }
    toasts
}

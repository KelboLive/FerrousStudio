//! Original starter sounds for the Soundboard, synthesized for Ferrous Studio (no third-party audio).
//! They are embedded in the exe and written to the settings folder the first time the Soundboard
//! is used, so pads have a real file to point at (and survive if the user moves the app).

use ferrous_core::{SoundPad, SoundboardSettings};

/// (id, display name, pad color, wav bytes)
const SOUNDS: &[(&str, &str, &str, &[u8])] = &[
    (
        "airhorn",
        "Air horn",
        "#c0392b",
        include_bytes!("../../assets/sounds/airhorn.wav"),
    ),
    (
        "applause",
        "Applause",
        "#d68910",
        include_bytes!("../../assets/sounds/applause.wav"),
    ),
    (
        "chime",
        "Chime",
        "#2e86c1",
        include_bytes!("../../assets/sounds/chime.wav"),
    ),
    (
        "doorbell",
        "Doorbell",
        "#17a589",
        include_bytes!("../../assets/sounds/doorbell.wav"),
    ),
    (
        "kick",
        "Kick",
        "#7d3c98",
        include_bytes!("../../assets/sounds/kick.wav"),
    ),
    (
        "snare",
        "Snare",
        "#8e44ad",
        include_bytes!("../../assets/sounds/snare.wav"),
    ),
    (
        "buzzer",
        "Buzzer",
        "#cb4335",
        include_bytes!("../../assets/sounds/buzzer.wav"),
    ),
    (
        "zap",
        "Zap",
        "#28b463",
        include_bytes!("../../assets/sounds/zap.wav"),
    ),
];

/// Adds the starter pads once. Safe to call every frame: it does nothing after the first time.
pub fn seed_once(sb: &mut SoundboardSettings) {
    if sb.starters_added {
        return;
    }
    sb.starters_added = true;
    if !sb.pads.is_empty() {
        return; // someone already built a board; don't add to it
    }
    let dir = ferrous_core::paths::config_dir().join("sounds");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    for (id, name, color, bytes) in SOUNDS {
        let path = dir.join(format!("{id}.wav"));
        if !path.exists() && std::fs::write(&path, bytes).is_err() {
            continue;
        }
        sb.pads.push(SoundPad {
            id: format!("starter-{id}"),
            name: (*name).into(),
            file: path.display().to_string(),
            color: (*color).into(),
            ..Default::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_embedded_sound_is_a_real_wav() {
        for (id, _, color, bytes) in SOUNDS {
            assert!(
                bytes.len() > 1000 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE",
                "{id} is not a wav"
            );
            assert_eq!(color.len(), 7, "{id} color");
        }
    }

    #[test]
    fn an_existing_board_is_left_alone_and_never_reseeded() {
        let mut sb = SoundboardSettings::default();
        sb.pads.push(SoundPad {
            id: "mine".into(),
            ..Default::default()
        });
        seed_once(&mut sb);
        assert_eq!(sb.pads.len(), 1);
        assert!(sb.starters_added);
        sb.pads.clear();
        seed_once(&mut sb);
        assert!(sb.pads.is_empty(), "deleting everything must stick");
    }
}

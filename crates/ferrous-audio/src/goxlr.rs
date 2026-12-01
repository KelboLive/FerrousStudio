//! Detects a connected TC-Helicon GoXLR or GoXLR Mini from its Windows audio device names, and
//! builds the mixer channels for it.
//!
//! The GoXLR creates several named Windows audio devices: playback channels (System, Game, Chat,
//! Music, Sample) that any program can send audio to, and a "Chat Mic" recording device for the
//! microphone. Reading each playback channel back is a WASAPI loopback capture, the same
//! mechanism Desktop Audio already uses; the mic is a normal input. Detection only reads device
//! names (`list_output_devices`/`list_input_devices`, a cheap enumeration), no stream is opened,
//! so it's fine to call this every few seconds.

use crate::{list_input_devices, list_output_devices};

/// One of the GoXLR's channels as Ferrous can use it.
#[derive(Clone, Debug, PartialEq)]
pub struct GoxlrChannel {
    pub label: &'static str,
    pub device: String,
    pub loopback: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GoxlrDevice {
    /// The Mini has four faders instead of the full unit's four plus two, but exposes the same
    /// audio devices; this only affects what we call it in the UI.
    pub mini: bool,
    pub channels: Vec<GoxlrChannel>,
    /// The "Chat Mic" recording device, if found.
    pub mic: Option<String>,
}

/// The GoXLR app's playback channel names, matched as whole words in the device label (so
/// "Chat" doesn't also match "Chat Mic", which is a separate, input-only device).
const PLAYBACK: &[&str] = &["System", "Game", "Chat", "Music", "Sample"];

fn is_goxlr(label: &str) -> bool {
    let l = label.to_lowercase();
    l.contains("goxlr") || l.contains("tc-helicon") || l.contains("tc helicon")
}

fn has_word(label: &str, word: &str) -> bool {
    label
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w.eq_ignore_ascii_case(word))
}

/// Looks for a connected GoXLR or GoXLR Mini by its Windows device names.
pub fn detect() -> Option<GoxlrDevice> {
    let outputs = list_output_devices();
    let inputs = list_input_devices();
    if !outputs.iter().chain(&inputs).any(|d| is_goxlr(d)) {
        return None;
    }
    let mini = outputs
        .iter()
        .chain(&inputs)
        .any(|d| is_goxlr(d) && d.to_lowercase().contains("mini"));
    let channels: Vec<GoxlrChannel> = PLAYBACK
        .iter()
        .filter_map(|&name| {
            outputs
                .iter()
                .find(|d| is_goxlr(d) && has_word(d, name))
                .map(|d| GoxlrChannel {
                    label: name,
                    device: d.clone(),
                    loopback: true,
                })
        })
        .collect();
    let mic = inputs
        .iter()
        .find(|d| is_goxlr(d) && d.to_lowercase().contains("chat mic"))
        .cloned();
    if channels.is_empty() && mic.is_none() {
        return None;
    }
    Some(GoxlrDevice {
        mini,
        channels,
        mic,
    })
}

/// The mixer channels auto-setup would add for a detected GoXLR, all tagged with the "GoXLR"
/// group so the mixer can show them collapsed into one row.
pub fn build_channels(dev: &GoxlrDevice) -> Vec<ferrous_core::ExtraAudioInput> {
    dev.channels
        .iter()
        .map(|c| ferrous_core::ExtraAudioInput {
            id: format!("goxlr-{}", c.label.to_lowercase()),
            name: c.label.to_string(),
            device: c.device.clone(),
            loopback: c.loopback,
            group: Some("GoXLR".into()),
            ..Default::default()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_channel_labels_as_whole_words() {
        assert!(has_word("Chat Mic (TC-Helicon GoXLR)", "Chat"));
        assert!(has_word("Chat (TC-Helicon GoXLR)", "Chat"));
        assert!(!has_word("Chat Mic (TC-Helicon GoXLR)", "System"));
    }

    #[test]
    fn detects_mini_from_the_label() {
        assert!(is_goxlr("System (TC-Helicon GoXLR Mini)"));
        assert!(!is_goxlr("Speakers (Realtek Audio)"));
    }

    #[test]
    fn builds_grouped_channels_with_stable_ids() {
        let dev = GoxlrDevice {
            mini: true,
            channels: vec![
                GoxlrChannel {
                    label: "System",
                    device: "System (TC-Helicon GoXLR Mini)".into(),
                    loopback: true,
                },
                GoxlrChannel {
                    label: "Chat",
                    device: "Chat (TC-Helicon GoXLR Mini)".into(),
                    loopback: true,
                },
            ],
            mic: Some("Chat Mic (TC-Helicon GoXLR Mini)".into()),
        };
        let chans = build_channels(&dev);
        assert_eq!(chans.len(), 2);
        assert_eq!(chans[0].id, "goxlr-system");
        assert!(chans.iter().all(|c| c.group.as_deref() == Some("GoXLR")));
    }
}

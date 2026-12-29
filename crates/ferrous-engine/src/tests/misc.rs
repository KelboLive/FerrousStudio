//! Misc engine tests.

use super::*;

mod vertical_demand_tests {
    use super::vertical_demanded;

    #[test]
    fn a_configured_vertical_canvas_alone_is_not_a_consumer() {
        assert!(!vertical_demanded(false, false, false));
        assert!(vertical_demanded(true, false, false));
        assert!(vertical_demanded(false, true, false));
        assert!(vertical_demanded(false, false, true));
    }
}

mod audio_tests {
    use super::*;

    #[test]
    fn the_soundboard_channel_takes_its_saved_settings() {
        let mut s = Settings::default();
        (s.audio.desktop_enabled, s.audio.mic_enabled) = (false, false);
        let audio = AudioEngine::start(&s.audio);
        let _board = SoundboardEngine::start(audio.mixer.clone());
        s.soundboard.channel = ferrous_core::ChannelSettings {
            volume: 0.5,
            muted: true,
            tracks: 0b10,
            monitor: 2,
            delay_ms: 40,
            ..Default::default()
        };
        apply_device_audio(&audio, &s);
        let c = audio.mixer.channel("soundboard").expect("its channel");
        assert_eq!(c.monitor(), ferrous_audio::MonitorMode::MonitorAndOutput);
        assert_eq!((c.volume(), c.muted()), (0.5, true));
        assert_eq!((c.tracks(), c.delay_ms()), (0b10, 40));
    }

    #[test]
    fn a_monitor_switch_is_a_live_change_not_a_pipeline_restart() {
        let base = Settings::default();
        let mut monitor = base.clone();
        monitor.audio.monitor_device = Some("Some DAC".into());
        assert!(
            !audio_devices_changed(&monitor, &base),
            "the monitoring device is switched on the audio thread (§14.15), so it must not gate on \
             `restart_refusal` while an output is live"
        );
        let mut mic = base.clone();
        mic.audio.mic_device = Some("USB Mic".into());
        assert!(
            audio_devices_changed(&mic, &base),
            "a capture-device change still restarts the audio engine"
        );
    }
}

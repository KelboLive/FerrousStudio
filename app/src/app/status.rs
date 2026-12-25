//! The status bar and its measured cell/run helpers.
//!
//! Split out of `app` (see `docs/archive/APP-SPLIT-PLAN.md`); the bodies are unchanged.

// Child modules share the parent's imports and private helpers.
use super::*;

/// A status chip ("● LIVE 00:42", "REC 00:03:12"): the one chip style, shared by
/// the top bar and the Controls header.
pub(super) fn status_pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.linear_multiply(0.16))
        .stroke(Stroke::new(1.0, color.linear_multiply(0.85)))
        .corner_radius(CornerRadius::same(theme::radius_control() as u8))
        .inner_margin(egui::Margin::symmetric(
            theme::SPACE_S as i8,
            theme::SPACE_XS as i8,
        ))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_XS;
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(theme::SPACE_S), Sense::hover());
                ui.painter()
                    .circle_filled(dot.center(), theme::SPACE_S / 2.0, color);
                ui.label(
                    RichText::new(text)
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(color),
                );
            });
        });
}

/// One reading of the status bar: an icon and a few plain words.
struct Reading {
    icon: Icon,
    icon_ink: Color32,
    text: String,
    ink: Color32,
    tip: String,
    /// What goes first when the bar is narrow: the highest number. 0 always stays.
    drop: u8,
}

impl Reading {
    fn new(icon: Icon, text: impl Into<String>, drop: u8, tip: impl Into<String>) -> Self {
        Self {
            icon,
            icon_ink: theme::muted(),
            text: text.into(),
            ink: theme::text(),
            tip: tip.into(),
            drop,
        }
    }

    /// The whole reading in one colour: something the user should notice.
    fn tone(mut self, colour: Color32) -> Self {
        self.icon_ink = colour;
        self.ink = colour;
        self
    }
}

const ICON_W: f32 = 16.0;
const ICON_GAP: f32 = 7.0;
const READING_GAP: f32 = 24.0;

/// Which readings fit in `room`, given each one's text width and drop order: whole readings go,
/// highest drop number first, until the rest fits. Never a cut word.
fn fit_readings(room: f32, readings: &[(f32, u8)]) -> Vec<bool> {
    let mut keep = vec![true; readings.len()];
    let used = |keep: &[bool]| -> f32 {
        let shown = readings.iter().zip(keep).filter(|(_, k)| **k);
        shown
            .map(|((w, _), _)| ICON_W + ICON_GAP + w + READING_GAP)
            .sum()
    };
    while used(&keep) > room + READING_GAP {
        let next = readings
            .iter()
            .enumerate()
            .filter(|(i, (_, drop))| keep[*i] && *drop > 0)
            .max_by_key(|(_, (_, drop))| *drop);
        match next {
            Some((i, _)) => keep[i] = false,
            None => break,
        }
    }
    keep
}

/// How the session is doing, in words: the bar's first reading.
fn session_reading(st: &ferrous_engine::EngineStatus) -> Reading {
    let s = &st.streaming;
    let slow = |o: &ferrous_engine::OutputStatus| o.active && o.speed > 0.0 && o.speed < 0.97;
    if s.reconnecting {
        return Reading::new(
            Icon::Warn,
            "Reconnecting",
            0,
            "The stream dropped and is recovering. The encoder keeps running while it retries.",
        )
        .tone(theme::warn());
    }
    if slow(s) || slow(&st.recording) {
        return Reading::new(
            Icon::Warn,
            "The encoder can't keep up",
            0,
            "Encoding runs slower than real time, so frames will be lost. Close other heavy programs, or lower the resolution or frame rate in Settings.",
        )
        .tone(theme::warn());
    }
    if s.active {
        return Reading::new(
            Icon::Check,
            "Stream is healthy",
            0,
            format!("Encoding at {:.2} times real time.", s.speed),
        )
        .tone(theme::ok());
    }
    if st.recording.active {
        return Reading::new(
            Icon::Record,
            "Recording",
            0,
            "Only recording: nothing is being streamed.",
        )
        .tone(theme::rec());
    }
    Reading::new(
        Icon::Check,
        "Ready",
        0,
        "Nothing is streaming or recording.",
    )
}

/// A bitrate in the unit people know it by.
fn bitrate_text(kbps: f32) -> String {
    if kbps >= 1000.0 {
        format!("{:.1} Mbps", kbps / 1000.0)
    } else {
        format!("{kbps:.0} kbps")
    }
}

impl FerrousApp {
    pub(super) fn status_bar(&mut self, ui: &mut egui::Ui) {
        let st = self.engine.status();
        // The deferred-mode warning only exists while an output runs (see `adopt_settings`).
        if !self.live_output_running() {
            self.output_mode_deferred = None;
        }
        let bar = ui.max_rect();
        let mut left = vec![session_reading(&st)];
        if st.streaming.active {
            left.push(Reading::new(
                Icon::Wifi,
                bitrate_text(st.streaming.bitrate_kbps),
                1,
                "What the stream is sending now. Change it in Settings, Stream.",
            ));
        }
        if st.streaming.active || st.recording.active {
            let (rec, live) = (st.recording.frames_skipped, st.streaming.frames_skipped);
            let dropped = rec + live;
            let r = Reading::new(
                Icon::Pulse,
                if dropped == 1 {
                    "1 dropped frame".to_string()
                } else {
                    format!("{dropped} dropped frames")
                },
                3,
                format!("Frames an encoder could not take: recording {rec}, stream {live}."),
            );
            // Zero is not an achievement: colour only means a problem.
            left.push(if dropped == 0 {
                r
            } else {
                r.tone(theme::warn())
            });
        }
        let fps = Reading::new(
            Icon::Gauge,
            format!("{:.0} fps", st.fps),
            2,
            format!(
                "The picture is drawn {:.1} times a second and takes {:.1} ms each time. {} frames came late since the start.",
                st.fps, st.render_ms, st.lagged_frames
            ),
        );
        let target = self.settings.video.fps as f32;
        left.push(if st.fps > 1.0 && st.fps < target * 0.95 {
            fps.tone(theme::warn())
        } else {
            fps
        });

        let mut right: Vec<Reading> = Vec::new();
        let mode = crate::settings_ui::output_mode_name(self.settings.output);
        let sessions = crate::settings_ui::output_sessions_text(&self.settings);
        if self.output_mode_deferred.is_some() {
            right.push(
                Reading::new(
                    Icon::Info,
                    format!("{mode} from the next start"),
                    4,
                    "The running output keeps the canvas it started on; this mode starts on the next start.",
                )
                .tone(theme::warn()),
            );
        }
        // The system readings are measured only while a dock that shows them is open; without
        // one, the bar says what will encode instead of an old number.
        if self.sysmon_active {
            let sys = self.engine.system();
            let own = st.gpu_busy_ms_per_s.map(|ms| {
                format!(
                    "Ferrous {}",
                    crate::docks::fine_percent(crate::docks::gpu_busy_percent(ms))
                )
            });
            let card = sys.gpu.map(|v| format!("whole card {v:.0}%"));
            let text = match (own, card) {
                (Some(a), Some(b)) => Some(format!("{a}, {b}")),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b.replacen('w', "W", 1)),
                (None, None) => None,
            };
            if let Some(text) = text {
                right.push(Reading::new(
                    Icon::Gpu,
                    text,
                    5,
                    "Graphics card: Ferrous Studio's own work, then everything running on the card, your game included.",
                ));
            }
            right.push(Reading::new(
                Icon::Cpu,
                format!("CPU {:.1}%", sys.own.cpu),
                6,
                format!(
                    "Ferrous Studio's own use. The whole PC is at {:.0}%.",
                    sys.sys_cpu
                ),
            ));
            if let Some(free) = sys.disk_free {
                right.push(Reading::new(
                    Icon::Disk,
                    format!("{} free", crate::docks::fmt_bytes(free)),
                    7,
                    "On the drive recordings are saved to.",
                ));
            }
        } else {
            let encoder = if st.streaming.active {
                self.settings.stream.encoder.encoder.clone()
            } else {
                self.settings.effective_record_encoder().encoder.clone()
            };
            right.push(Reading::new(
                if on_the_card(&encoder) {
                    Icon::Gpu
                } else {
                    Icon::Cpu
                },
                encoder_words(&encoder),
                6,
                if on_the_card(&encoder) {
                    format!("Your graphics card makes the video ({encoder}). That barely touches the processor.")
                } else {
                    format!("Your processor makes the video ({encoder}). That takes work a game may want.")
                },
            ));
            right.push(Reading::new(
                Icon::Display,
                mode,
                7,
                format!("What this profile sends out: {mode}, {sessions}. The switch is under the preview."),
            ));
        }

        let font = theme::font_ui(theme::TYPE_MICRO);
        let strong = theme::font_display(theme::TYPE_MICRO);
        let split = left.len();
        let all: Vec<Reading> = left.into_iter().chain(right).collect();
        let galleys: Vec<_> = all
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let font = if i == 0 { &strong } else { &font };
                ui.painter()
                    .layout_no_wrap(r.text.clone(), font.clone(), r.ink)
            })
            .collect();
        let widths: Vec<(f32, u8)> = galleys
            .iter()
            .zip(&all)
            .map(|(g, r)| (g.size().x, r.drop))
            .collect();
        let keep = fit_readings(bar.width(), &widths);
        let width = |i: usize| ICON_W + ICON_GAP + widths[i].0;
        let right_w: f32 = (split..all.len())
            .filter(|i| keep[*i])
            .map(|i| width(i) + READING_GAP)
            .sum();
        let mut x = bar.left() + theme::SPACE_XS;
        for (i, (r, galley)) in all.iter().zip(galleys).enumerate() {
            if i == split {
                x = bar.right() - theme::SPACE_XS - (right_w - READING_GAP).max(0.0);
            }
            if !keep[i] {
                continue;
            }
            let rect =
                Rect::from_min_size(egui::pos2(x, bar.top()), Vec2::new(width(i), bar.height()));
            icons::paint(
                ui.painter(),
                Rect::from_min_size(
                    egui::pos2(x, bar.center().y - ICON_W / 2.0),
                    Vec2::splat(ICON_W),
                ),
                r.icon,
                r.icon_ink,
            );
            ui.painter().galley(
                egui::pos2(
                    x + ICON_W + ICON_GAP,
                    bar.center().y - galley.size().y / 2.0,
                ),
                galley,
                r.ink,
            );
            // The bar is painted, so each reading says itself to a screen reader too.
            let resp = ui.interact(rect, egui::Id::new(("status", i)), Sense::hover());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, &r.text));
            resp.on_hover_text(&r.tip);
            x += width(i) + READING_GAP;
        }
    }
}

/// Whether the graphics card does the encoding, and not the processor.
fn on_the_card(id: &str) -> bool {
    ferrous_encode::catalog::find(id).is_some_and(|e| e.vendor.is_hardware())
}

/// An encoder's name in words.
fn encoder_words(id: &str) -> String {
    let codec = if id.contains("av1") {
        "AV1"
    } else if id.contains("hevc") || id.contains("265") {
        "HEVC"
    } else {
        "H.264"
    };
    let maker = if id.contains("nvenc") {
        "NVIDIA"
    } else if id.contains("amf") {
        "AMD"
    } else if id.contains("qsv") {
        "Intel"
    } else if on_the_card(id) {
        "GPU"
    } else {
        "CPU"
    };
    format!("{maker} {codec}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_bar_shows_every_reading() {
        let r = [(60.0, 0), (50.0, 1), (80.0, 3), (40.0, 2)];
        assert_eq!(fit_readings(1600.0, &r), [true; 4]);
    }

    #[test]
    fn a_narrow_bar_drops_whole_readings_in_order_and_keeps_the_verdict() {
        let r = [(60.0, 0), (50.0, 1), (80.0, 3), (40.0, 2)];
        let mut last = 4;
        for room in (0..500).rev().step_by(7) {
            let keep = fit_readings(room as f32, &r);
            let shown = keep.iter().filter(|k| **k).count();
            assert!(shown <= last, "a narrower bar never shows more");
            last = shown;
            assert!(keep[0], "the verdict always stays");
            // Drop order: dropped frames, then fps, then the bitrate.
            assert!(!keep[2] || (keep[3] && keep[1]));
            assert!(!keep[3] || keep[1]);
            let used: f32 = r
                .iter()
                .zip(&keep)
                .filter(|(_, k)| **k)
                .map(|((w, _), _)| ICON_W + ICON_GAP + w + READING_GAP)
                .sum();
            assert!(shown == 1 || used - READING_GAP <= room as f32);
        }
        assert_eq!(last, 1);
    }

    #[test]
    fn the_session_is_said_in_plain_words() {
        let mut st = ferrous_engine::EngineStatus::default();
        assert_eq!(session_reading(&st).text, "Ready");
        st.recording.active = true;
        st.recording.speed = 1.0;
        assert_eq!(session_reading(&st).text, "Recording");
        st.streaming.active = true;
        st.streaming.speed = 1.0;
        assert_eq!(session_reading(&st).text, "Stream is healthy");
        st.recording.speed = 0.8;
        assert_eq!(session_reading(&st).text, "The encoder can't keep up");
        st.streaming.reconnecting = true;
        assert_eq!(session_reading(&st).text, "Reconnecting");
    }

    #[test]
    fn bitrates_and_encoders_read_as_people_say_them() {
        assert_eq!(bitrate_text(6000.0), "6.0 Mbps");
        assert_eq!(bitrate_text(160.0), "160 kbps");
        assert_eq!(encoder_words("h264_nvenc"), "NVIDIA H.264");
        assert_eq!(encoder_words("av1_amf"), "AMD AV1");
        assert_eq!(encoder_words("libx264"), "CPU H.264");
        // The icon next to the name agrees with it.
        for e in ferrous_encode::catalog::ENCODERS {
            let cpu = encoder_words(e.name).starts_with("CPU ");
            assert_eq!(cpu, !on_the_card(e.name), "{}", e.name);
        }
        assert!(on_the_card("hevc_nvenc") && !on_the_card("libx264"));
    }
}

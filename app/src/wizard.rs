//! Auto-Configuration Wizard: goal, then preferences, then a reviewable recommendation.

use eframe::egui::{self, vec2};
use ferrous_capture::MonitorInfo;
use ferrous_core::Settings;
use ferrous_encode::autoconfig::{self, Goal, Inputs};

use crate::settings_ui::ProbeState;
use crate::{kit, sheet, theme};

/// What the autoconfig wizard decided.
pub enum Outcome {
    Open,
    Cancel,
    /// Boxed: returned every frame, and Settings is large.
    Apply(Box<Settings>),
}

/// The autoconfig wizard.
pub struct Wizard {
    base: Settings,
    goal: Goal,
    fps: u32,
    upload_mbps: f32,
    know_upload: bool,
    platform_max_kbps: u32,
}

impl Wizard {
    /// Creates the wizard from current settings.
    pub fn new(current: &Settings) -> Self {
        Self {
            base: current.clone(),
            goal: Goal::Streaming,
            fps: 60,
            upload_mbps: 10.0,
            know_upload: false,
            platform_max_kbps: 6000,
        }
    }

    /// Draws the wizard; returns what it decided.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        probe: &ProbeState,
        monitors: &[MonitorInfo],
    ) -> Outcome {
        let mut out = Outcome::Open;
        let mut open = true;
        sheet::window(
            ctx,
            "quick_setup",
            "Quick setup",
            vec2(480.0, 680.0),
            &mut open,
            |ui| {
                let half =
                    |ui: &mut egui::Ui, id: &str, name: &str, labels: &[&str], now: usize| {
                        crate::settings_ui::segmented(
                            ui,
                            id,
                            name,
                            None,
                            labels,
                            now,
                            &vec![true; labels.len()],
                            &vec![None; labels.len()],
                            theme::font_ui(theme::TYPE_BODY),
                            kit::FIELD_H,
                        )
                    };
                kit::label(ui, "What it is for", "");
                let goals = [Goal::Streaming, Goal::Recording];
                let now = usize::from(self.goal == Goal::Recording);
                if let Some(i) = half(
                    ui,
                    "goal",
                    "What it is for",
                    &["Streaming", "Only recording"],
                    now,
                ) {
                    self.goal = goals[i];
                }
                kit::label(ui, "Frame rate", "");
                let now = usize::from(self.fps == 60);
                if let Some(i) = half(ui, "rate", "Frame rate", &["30 fps", "60 fps"], now) {
                    self.fps = [30, 60][i];
                }
                if self.goal == Goal::Streaming {
                    kit::card(ui, |ui| {
                        kit::switch(ui, &mut self.know_upload, "I know my upload speed");
                        if self.know_upload {
                            kit::number(ui, &mut self.upload_mbps, 1.0..=1000.0, "Mbps");
                        } else {
                            kit::note(
                                ui,
                                "A speed test site such as fast.com shows it, under More info.",
                            );
                        }
                    });
                    kit::label(ui, "The most your platform takes", "");
                    let limits = [
                        (6000, "6 Mbps, Twitch and most others"),
                        (9000, "9 Mbps"),
                        (12000, "12 Mbps"),
                        (20000, "20 Mbps"),
                    ];
                    let now = limits
                        .iter()
                        .find(|l| l.0 == self.platform_max_kbps)
                        .map_or("", |l| l.1);
                    kit::dropdown(ui, "limit", now, |ui| {
                        for (kbps, text) in limits {
                            ui.selectable_value(&mut self.platform_max_kbps, kbps, text);
                        }
                    });
                }
                let p = match probe {
                    ProbeState::Done(p) => p,
                    ProbeState::Failed(why) => {
                        kit::trouble(ui, why);
                        return;
                    }
                    ProbeState::Running => {
                        kit::note(ui, "Trying your encoders…");
                        return;
                    }
                };
                let display = monitors
                    .first()
                    .map(|m| (m.width, m.height))
                    .filter(|(w, h)| *w > 0 && *h > 0)
                    .unwrap_or((self.base.video.base_width, self.base.video.base_height));
                let rec = autoconfig::recommend(&Inputs {
                    goal: self.goal,
                    working: &p.working,
                    display,
                    prefer_fps: self.fps,
                    upload_kbps: (self.goal == Goal::Streaming && self.know_upload)
                        .then_some((self.upload_mbps * 1000.0) as u32),
                    platform_max_kbps: self.platform_max_kbps,
                });
                sheet::group(ui, "What I would pick");
                kit::card(ui, |ui| {
                    sheet::line(ui, "Canvas", &format!("{} × {}", rec.base.0, rec.base.1));
                    let (w, h) = rec.output;
                    sheet::line(
                        ui,
                        "Picture you send",
                        &format!("{w} × {h} at {} fps", rec.fps),
                    );
                    sheet::line(ui, "Encoder", &rec.encoder.encoder);
                    let quality = match rec.encoder.rate_control {
                        ferrous_core::RateControl::Cbr => {
                            format!("{:.1} Mbps", rec.encoder.bitrate_kbps as f32 / 1000.0)
                        }
                        _ => format!("Quality {}", rec.encoder.quality),
                    };
                    sheet::line(ui, "Quality", &quality);
                });
                for n in &rec.notes {
                    kit::note(ui, n);
                }
                ui.add_space(theme::SPACE_XS);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if sheet::act(ui, "Use these", true, true) {
                        let new = autoconfig::apply(&self.base, &rec, self.goal);
                        out = Outcome::Apply(Box::new(new));
                    }
                    if sheet::act(ui, "Cancel", false, true) {
                        out = Outcome::Cancel;
                    }
                });
            },
        );
        if !open {
            return Outcome::Cancel;
        }
        out
    }
}

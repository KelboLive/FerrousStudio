//! First-run onboarding: three steps, shown once, for a profile that does not exist yet.
//!
//! The first run is the one moment every default is actually *chosen*, so this sheet is where the
//! machine-specific ones are decided instead of guessed: the encoder family from what was detected
//! (and from the person's answer, because detection can be wrong), the canvas and bitrate, and a
//! last page that says exactly what was written and why.
//!
//! **Gating.** [`due`] decides whether the sheet is shown: only for a profile that does not exist
//! yet (`ferrous_core::settings::profile_exists`) and only until it is finished or skipped
//! (`settings.ui.onboarding_done`). An existing profile is never shown it.
//!
//! **What is pure.** The mapping from the answer and the detected facts to the encoder
//! ([`uses_nvenc`], [`nvenc_warning`]), the detected-hardware lines ([`detected`]), the canvas
//! offers ([`CANVAS`]) and the summary ([`summary`]) are functions of data, tested without a GPU
//! or a window. [`Onboarding::show`] only paints them and writes `settings.ui.onboarding_done` on
//! the way out.
//!
//! **Copy** (reviewed, keep in sync with `docs/SETTINGS-DEFAULTS.md`):
//!
//! * Step 1: *"Do you have an NVIDIA GPU?"* + *"Hardware encoding runs on the GPU instead of the
//!   CPU. Same quality at the same bitrate, a fraction of the CPU, and the frame never leaves the
//!   GPU — no copy per frame, no read-back."*
//! * Step 2: *"What are you streaming?"* — canvas, frame rate and bitrate, a note per choice.
//! * Step 3: *"Here is what we set"* — one line per choice with the reason, and *"Change any of
//!   this later in Settings."*
//!
//! Eric hosts it when his module is usable (`crate::eric`); the sheet works without him (a plain
//! header), so a change in that module cannot break the first run.

// Unwired until `app.rs` gains the first-run call site (the hook is in `docs/SETTINGS-DEFAULTS.md`
// §4): every path here is tested, and the sheet is inert until the shell asks for it.
#![allow(dead_code)]

use eframe::egui::{self, Align, Align2, Layout, RichText, Vec2};
use ferrous_core::capability::Capability;
use ferrous_core::{GpuVendor, HardwareFacts, Settings};

use crate::theme;

/// The window's title (also the id the shell uses to keep one sheet).
pub const TITLE: &str = "Welcome to Ferrous Studio";

/// What the person says when asked whether they have an NVIDIA GPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    /// The default: trust what was detected.
    #[default]
    NotSure,
}

impl Answer {
    pub const ALL: [Answer; 3] = [Answer::Yes, Answer::No, Answer::NotSure];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Yes => "Yes",
            Self::No => "No",
            Self::NotSure => "Not sure",
        }
    }
}

/// Whether the encoder should be NVIDIA's, given the answer and what was detected.
///
/// The answer can only take the hardware encoder **away**, never invent one: "Yes" on a machine
/// where the driver was not found still gets x264 (there is nothing to select), and the sheet says
/// so. "No" always means x264. "Not sure" is the detection result.
pub fn uses_nvenc(answer: Answer, facts: &HardwareFacts) -> bool {
    match answer {
        Answer::No => false,
        Answer::Yes | Answer::NotSure => facts.nvenc,
    }
}

/// The line shown under the question when "Yes" contradicts detection, or `None`.
pub fn nvenc_warning(answer: Answer, facts: &HardwareFacts) -> Option<&'static str> {
    (answer == Answer::Yes && !facts.nvenc).then_some(
        "We could not find NVIDIA's encoder on this PC. An older driver, a laptop that switches \
         between two GPUs, or a virtual machine can hide it. We will use x264: it works everywhere, \
         it just does more work on the CPU. You can switch to the NVIDIA encoder later in Settings.",
    )
}

/// The one-line explanation of why the encoder question matters, verbatim.
pub const WHY_ENCODER: &str =
    "Hardware encoding runs on the GPU instead of the CPU. Same quality at \
the same bitrate, a fraction of the CPU, and the frame never leaves the GPU \u{2014} no copy per \
frame, no read-back.";

/// The detected-hardware lines step 1 shows: `(label, value)`.
pub fn detected(facts: &HardwareFacts) -> Vec<(&'static str, String)> {
    let adapter = if facts.adapter.trim().is_empty() {
        "no GPU compositor (the CPU renderer is in use)".to_string()
    } else {
        facts.adapter.clone()
    };
    let encoder = if facts.nvenc {
        "NVIDIA encoder available (runs on the GPU)".to_string()
    } else {
        match facts.vendor {
            GpuVendor::Amd | GpuVendor::Intel => format!(
                "no NVIDIA encoder found; {} has no zero-copy encoder in this build, so x264 will \
                 encode (it uses more CPU)",
                facts.vendor.label()
            ),
            _ => "no hardware encoder found; x264 will encode (it uses more CPU)".to_string(),
        }
    };
    vec![("Graphics", adapter), ("Encoding", encoder)]
}

/// One canvas offer in step 2: `(size, fps, kbps, note)`.
#[derive(Clone, Copy, Debug)]
pub struct CanvasOffer {
    pub size: (u32, u32),
    pub fps: u32,
    pub kbps: u32,
    pub note: &'static str,
}

/// A [`CanvasOffer`] with what the capability model says about it on this machine.
#[derive(Clone, Debug)]
pub struct Offer {
    pub offer: CanvasOffer,
    pub verdict: Capability,
}

/// The canvas offers. 4K is deliberately **not** in the table: it is added by [`offers`] only when
/// the capability model calls it `Ok` (it does not on today's evidence), and until then the sheet
/// says why with the model's own reason. Anyone who wants it can set it in Settings \u{2192} Video.
pub const CANVAS: [CanvasOffer; 2] = [
    CanvasOffer {
        size: (1920, 1080),
        fps: 60,
        kbps: 6000,
        note: "1080p60 at 6000 kbps \u{2014} what Twitch and most platforms expect.",
    },
    CanvasOffer {
        size: (2560, 1440),
        fps: 60,
        kbps: 12000,
        note: "1440p60 at 12000 kbps \u{2014} sharper; needs a platform that allows it (YouTube).",
    },
];

/// The 4K offer, added only when the model calls it `Ok`.
const FOUR_K: CanvasOffer = CanvasOffer {
    size: (3840, 2160),
    fps: 60,
    kbps: 24000,
    note: "4K60 at 24000 kbps \u{2014} only for a platform that allows it (YouTube).",
};

/// What the sheet offers for this machine: the two standard canvases (always, with their verdict)
/// plus 4K **only** when the capability model says `Ok` for it.
pub fn offers(facts: &HardwareFacts, encoder: &str) -> Vec<Offer> {
    let mut out: Vec<Offer> = CANVAS
        .iter()
        .map(|offer| {
            let (w, h) = offer.size;
            Offer {
                offer: CanvasOffer {
                    size: offer.size,
                    fps: offer.fps,
                    kbps: offer.kbps,
                    note: offer.note,
                },
                verdict: facts.capability(w, h, offer.fps, encoder),
            }
        })
        .collect();
    let verdict = facts.capability(3840, 2160, 60, encoder);
    if verdict.is_ok() {
        out.push(Offer {
            offer: CanvasOffer {
                size: FOUR_K.size,
                fps: FOUR_K.fps,
                kbps: FOUR_K.kbps,
                note: FOUR_K.note,
            },
            verdict,
        });
    }
    out
}

/// Why 4K is not on the list, when it is not: the model's own words, so the sheet cannot claim a
/// reason the model does not hold.
pub fn four_k_note(facts: &HardwareFacts, encoder: &str) -> String {
    match facts.capability(3840, 2160, 60, encoder) {
        Capability::Ok => "4K60 is inside what this machine has been measured at.".to_string(),
        other => {
            format!(
            "4K is not offered here: {}. You can set it in Settings \u{2192} Video if you want to \
             try it.",
            other.reason().unwrap_or("it has not been measured on this machine")
        )
        }
    }
}

/// One line of the step-3 summary, built from the settings that will be written.
pub struct Row {
    pub label: &'static str,
    pub value: String,
    pub why: &'static str,
}

/// The summary step 3 shows: every value is read back from `settings`, so the sheet cannot promise
/// something the profile does not contain.
pub fn summary(settings: &Settings) -> Vec<Row> {
    let (encoder, preset) = (
        settings.stream.encoder.encoder.as_str(),
        settings.stream.encoder.preset.as_str(),
    );
    let encoder_why = if encoder.contains("nvenc") {
        "NVIDIA's encoder runs on the GPU: a fraction of the CPU, and the frame never leaves the GPU."
    } else {
        "x264 runs on the CPU: it works on every machine, at a higher CPU cost."
    };
    let zero_copy = if settings.video.zero_copy_encoding {
        "On: the encoder reads the canvas on the GPU, with no copy per frame."
    } else {
        "Off: frames are copied to the CPU before encoding."
    };
    let gpu_preview = if settings.video.gpu_preview {
        "On: the preview is the compositor's own texture, with no read-back to the CPU."
    } else {
        "Off: the preview is read back and uploaded each frame."
    };
    vec![
        Row {
            label: "Encoder",
            value: if preset.is_empty() {
                encoder.to_string()
            } else {
                format!("{encoder} (preset {preset})")
            },
            why: encoder_why,
        },
        Row {
            label: "Zero-copy encoding",
            value: if settings.video.zero_copy_encoding {
                "On".into()
            } else {
                "Off".into()
            },
            why: zero_copy,
        },
        Row {
            label: "GPU preview",
            value: if settings.video.gpu_preview {
                "On".into()
            } else {
                "Off".into()
            },
            why: gpu_preview,
        },
        Row {
            label: "Preview frame rate",
            value: if settings.ui.preview_max_fps == 0 {
                "uncapped".into()
            } else {
                format!("{} fps", settings.ui.preview_max_fps)
            },
            why: "A preview does not need more than 30 fps; capping it halves the UI's GPU cost.",
        },
        Row {
            label: "Canvas",
            value: format!(
                "{}x{} at {} fps",
                settings.video.base_width, settings.video.base_height, settings.video.fps
            ),
            why: "The size scenes are composed at. Streams scale from it to the output size.",
        },
        Row {
            label: "Stream bitrate",
            value: format!("{} kbps", settings.stream.encoder.bitrate_kbps),
            why: "What the platform receives. Raise it only if your platform allows it.",
        },
    ]
}

/// Whether the shell should show the sheet: a profile that does not exist yet
/// (`profile_existed == false`) and has not been finished or skipped.
pub fn due(profile_existed: bool, settings: &Settings) -> bool {
    settings.wants_onboarding(profile_existed)
}

/// What [`Onboarding::show`] hands back.
pub enum Outcome {
    /// Still on screen.
    Open,
    /// Finished (`skipped` false) or skipped: the shell applies and stores `settings`
    /// (boxed: a whole profile is large next to `Open`).
    Done {
        settings: Box<Settings>,
        skipped: bool,
    },
}

/// The sheet's state.
pub struct Onboarding {
    facts: HardwareFacts,
    answer: Answer,
    canvas: usize,
    /// The offers for the current answer's encoder, each with its capability verdict.
    offers: Vec<Offer>,
    draft: Settings,
    step: usize,
    eric: crate::eric::Eric,
}

impl Onboarding {
    /// A sheet for `facts`, seeded with the recommended profile and the current profile's download
    /// folder (the one value that comes from the machine rather than from us).
    pub fn new(facts: HardwareFacts, current: &Settings) -> Self {
        let mut draft = Settings::recommended(&facts);
        draft.record.folder = current.record.folder.clone();
        let offers = offers(&facts, &draft.stream.encoder.encoder);
        Self {
            answer: Answer::NotSure,
            canvas: 0,
            offers,
            draft,
            facts,
            step: 0,
            eric: crate::eric::Eric::seeded_now(),
        }
    }

    /// The profile as it stands (step 3 shows it).
    pub fn draft(&self) -> &Settings {
        &self.draft
    }

    /// The offers step 2 shows, each with the model's verdict for this machine.
    pub fn offers(&self) -> &[Offer] {
        &self.offers
    }

    /// Re-applies the hardware-gated pair after the answer changed, and re-asks the capability
    /// model with the new encoder (a software encoder is what makes 1440p60 marginal).
    pub fn set_answer(&mut self, answer: Answer) {
        self.answer = answer;
        self.draft.set_encoder_for(uses_nvenc(answer, &self.facts));
        self.offers = offers(&self.facts, &self.draft.stream.encoder.encoder);
        self.canvas = self.canvas.min(self.offers.len().saturating_sub(1));
    }

    /// Applies the selected canvas offer to the draft (step 2 -> 3).
    fn apply_canvas(&mut self) {
        let Some(choice) = self
            .offers
            .get(self.canvas.min(self.offers.len().saturating_sub(1)))
        else {
            return;
        };
        let (w, h) = choice.offer.size;
        self.draft.video.base_width = w;
        self.draft.video.base_height = h;
        self.draft.video.output_width = w;
        self.draft.video.output_height = h;
        self.draft.video.fps = choice.offer.fps;
        self.draft.stream.encoder.bitrate_kbps = choice.offer.kbps;
    }

    /// Paints the sheet. `ctx` is the window context the shell already has.
    pub fn show(&mut self, ctx: &egui::Context) -> Outcome {
        let mut out = Outcome::Open;
        egui::Window::new(TITLE)
            .collapsible(false)
            .resizable(false)
            .default_width(560.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                self.header(ui);
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .max_height(420.0)
                    .show(ui, |ui| match self.step {
                        0 => self.step_hardware(ui),
                        1 => self.step_quality(ui),
                        _ => self.step_summary(ui),
                    });
                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Step {} of 3", self.step + 1))
                            .small()
                            .color(theme::muted()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let last = self.step == 2;
                        let label = if last { "Finish" } else { "Next" };
                        if ui
                            .add(
                                egui::Button::new(RichText::new(label).strong())
                                    .fill(theme::accent().linear_multiply(0.6)),
                            )
                            .clicked()
                        {
                            if last {
                                self.draft.ui.onboarding_done = true;
                                out = Outcome::Done {
                                    settings: Box::new(self.draft.clone()),
                                    skipped: false,
                                };
                            } else {
                                if self.step == 1 {
                                    self.apply_canvas();
                                }
                                self.step += 1;
                            }
                        }
                        if self.step > 0 && ui.button("Back").clicked() {
                            self.step -= 1;
                        }
                        if ui
                            .button("Skip")
                            .on_hover_text(
                                "Keep the recommended settings without going through the steps.",
                            )
                            .clicked()
                        {
                            self.draft = Settings::recommended(&self.facts);
                            self.draft.ui.onboarding_done = true;
                            out = Outcome::Done {
                                settings: Box::new(self.draft.clone()),
                                skipped: true,
                            };
                        }
                    });
                });
            });
        out
    }

    /// Eric (when his module is available) and the title.
    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            // Eric hosts the sheet: one small figure, the same card style as the docks.
            let size = Vec2::splat(72.0);
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            let prefs = crate::eric::Prefs::default();
            let mood = if self.step == 0 && nvenc_warning(self.answer, &self.facts).is_some() {
                crate::eric::Mood::Warning
            } else if self.step == 2 {
                crate::eric::Mood::Celebrate
            } else {
                crate::eric::Mood::Idle
            };
            if rect.width() > 8.0 {
                self.eric.show(ui, rect, prefs, mood, None, None);
            }
            ui.vertical(|ui| {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(TITLE)
                        .size(20.0)
                        .strong()
                        .color(theme::accent()),
                );
                ui.label(
                    RichText::new("Three quick questions, then you are ready to go live.")
                        .small()
                        .color(theme::muted()),
                );
            });
        });
    }

    fn step_hardware(&mut self, ui: &mut egui::Ui) {
        crate::widgets::section_title(ui, "What we found");
        theme::card().show(ui, |ui| {
            for (label, value) in detected(&self.facts) {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("{label}:")).strong());
                    ui.label(RichText::new(value).color(theme::muted()));
                });
            }
        });
        ui.add_space(10.0);
        crate::widgets::section_title(ui, "Do you have an NVIDIA GPU?");
        ui.horizontal_wrapped(|ui| {
            for answer in Answer::ALL {
                ui.selectable_value(&mut self.answer, answer, answer.label());
            }
        });
        self.draft
            .set_encoder_for(uses_nvenc(self.answer, &self.facts));
        ui.add_space(6.0);
        ui.label(RichText::new(WHY_ENCODER).color(theme::muted()));
        if let Some(warning) = nvenc_warning(self.answer, &self.facts) {
            ui.add_space(4.0);
            ui.label(RichText::new(warning).color(theme::warn()));
        }
        if self.answer == Answer::No {
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "No problem: x264 works on every PC. It uses more CPU, so keep the resolution \
                     and frame rate modest if the game already needs the CPU.",
                )
                .small()
                .color(theme::muted()),
            );
        }
    }

    fn step_quality(&mut self, ui: &mut egui::Ui) {
        crate::widgets::section_title(ui, "What are you streaming?");
        ui.label(
            RichText::new(
                "These are the canvas the scenes are composed at and the bitrate the platform \
                 receives. You can change both later.",
            )
            .small()
            .color(theme::muted()),
        );
        ui.add_space(6.0);
        // A clone, so a row can move the selection while the list is being read.
        let offers = self.offers.clone();
        for (i, choice) in offers.iter().enumerate() {
            let selected = self.canvas == i;
            let (w, h) = choice.offer.size;
            ui.horizontal(|ui| {
                if ui
                    .selectable_label(selected, format!("{w}x{h} at {} fps", choice.offer.fps))
                    .clicked()
                {
                    self.canvas = i;
                }
                ui.label(
                    RichText::new(format!("{} kbps", choice.offer.kbps))
                        .small()
                        .color(theme::muted()),
                );
            });
            ui.label(
                RichText::new(choice.offer.note)
                    .small()
                    .color(theme::muted()),
            );
            if let Some(reason) = choice.verdict.reason() {
                // The model's own words: what this machine has (or has not) been measured at.
                ui.label(RichText::new(reason).small().color(theme::warn()));
            }
            ui.add_space(4.0);
        }
        ui.add_space(6.0);
        // 4K is on the list only when the model calls it Ok; otherwise its own reason is the note.
        if !offers
            .iter()
            .any(|choice| choice.offer.size == (3840, 2160))
        {
            ui.label(
                RichText::new(four_k_note(&self.facts, &self.draft.stream.encoder.encoder))
                    .small()
                    .color(theme::muted()),
            );
        }
    }

    fn step_summary(&mut self, ui: &mut egui::Ui) {
        crate::widgets::section_title(ui, "Here is what we set");
        for row in summary(&self.draft) {
            theme::card().show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(row.label).strong());
                    ui.label(RichText::new(row.value).color(theme::accent2()));
                });
                ui.label(RichText::new(row.why).small().color(theme::muted()));
            });
        }
        ui.add_space(6.0);
        ui.label(
            RichText::new("Change any of this later in Settings.")
                .small()
                .color(theme::muted()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nvidia() -> HardwareFacts {
        HardwareFacts {
            nvenc: true,
            adapter: "GPU: NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)".into(),
            vendor: GpuVendor::Nvidia,
        }
    }

    fn amd() -> HardwareFacts {
        HardwareFacts {
            nvenc: false,
            adapter: "GPU: AMD Radeon RX 7900 XTX (Dx12)".into(),
            vendor: GpuVendor::Amd,
        }
    }

    #[test]
    fn the_answer_and_the_detection_pick_the_encoder() {
        // Yes + NVENC present: NVIDIA's encoder.
        assert!(uses_nvenc(Answer::Yes, &nvidia()));
        // Yes + absent: x264 (nothing to select), with a warning.
        assert!(!uses_nvenc(Answer::Yes, &amd()));
        assert!(nvenc_warning(Answer::Yes, &amd()).is_some());
        // No: always x264, no warning.
        assert!(!uses_nvenc(Answer::No, &nvidia()));
        assert!(nvenc_warning(Answer::No, &nvidia()).is_none());
        // Not sure: the detection result.
        assert!(uses_nvenc(Answer::NotSure, &nvidia()));
        assert!(!uses_nvenc(Answer::NotSure, &amd()));
        assert!(nvenc_warning(Answer::NotSure, &amd()).is_none());
    }

    #[test]
    fn a_fresh_profile_gets_the_recommended_values() {
        let sheet = Onboarding::new(nvidia(), &Settings::default());
        assert_eq!(sheet.draft().stream.encoder.encoder, "h264_nvenc");
        assert_eq!(sheet.draft().record.encoder.encoder, "h264_nvenc");
        assert!(sheet.draft().video.zero_copy_encoding);
        assert!(sheet.draft().video.gpu_preview);
        assert_eq!(sheet.draft().ui.preview_max_fps, 30);
        assert!(!sheet.draft().ui.onboarding_done);

        // A machine without NVENC gets x264 on both outputs.
        let sheet = Onboarding::new(amd(), &Settings::default());
        assert_eq!(sheet.draft().stream.encoder.encoder, "libx264");
        assert_eq!(sheet.draft().record.encoder.encoder, "libx264");
    }

    #[test]
    fn the_sheet_is_for_new_profiles_only_and_only_once() {
        assert!(due(false, &Settings::default()));
        assert!(
            !due(true, &Settings::default()),
            "an existing profile never sees it"
        );
        let mut done = Settings::default();
        done.ui.onboarding_done = true;
        assert!(!due(false, &done), "finished or skipped: never again");
    }

    #[test]
    fn the_answer_moves_the_encoder_and_keeps_everything_else() {
        let mut sheet = Onboarding::new(nvidia(), &Settings::default());
        assert_eq!(sheet.draft().stream.encoder.encoder, "h264_nvenc");
        sheet.set_answer(Answer::No);
        assert_eq!(sheet.draft().stream.encoder.encoder, "libx264");
        assert_eq!(sheet.draft().record.encoder.encoder, "libx264");
        // The rest of the profile is untouched by the answer.
        assert!(sheet.draft().video.gpu_preview);
        assert_eq!(sheet.draft().ui.preview_max_fps, 30);
        sheet.set_answer(Answer::Yes);
        assert_eq!(sheet.draft().stream.encoder.encoder, "h264_nvenc");
    }

    #[test]
    fn the_summary_names_the_settings_that_will_be_written() {
        let mut sheet = Onboarding::new(nvidia(), &Settings::default());
        sheet.apply_canvas();
        let rows = summary(sheet.draft());
        let value = |label: &str| {
            rows.iter()
                .find(|r| r.label == label)
                .unwrap_or_else(|| panic!("{label} row"))
                .value
                .clone()
        };
        assert_eq!(
            value("Encoder"),
            format!(
                "{} (preset {})",
                sheet.draft().stream.encoder.encoder,
                sheet.draft().stream.encoder.preset
            )
        );
        assert_eq!(
            value("Zero-copy encoding"),
            if sheet.draft().video.zero_copy_encoding {
                "On"
            } else {
                "Off"
            }
        );
        assert_eq!(
            value("GPU preview"),
            if sheet.draft().video.gpu_preview {
                "On"
            } else {
                "Off"
            }
        );
        assert_eq!(
            value("Preview frame rate"),
            format!("{} fps", sheet.draft().ui.preview_max_fps)
        );
        assert_eq!(
            value("Canvas"),
            format!(
                "{}x{} at {} fps",
                sheet.draft().video.base_width,
                sheet.draft().video.base_height,
                sheet.draft().video.fps
            )
        );
        assert_eq!(
            value("Stream bitrate"),
            format!("{} kbps", sheet.draft().stream.encoder.bitrate_kbps)
        );
        // And the canvas offer is what lands in the profile.
        assert_eq!(
            (
                sheet.draft().video.base_width,
                sheet.draft().video.base_height
            ),
            CANVAS[0].size
        );
        assert_eq!(sheet.draft().stream.encoder.bitrate_kbps, CANVAS[0].kbps);
    }

    #[test]
    fn the_pages_offer_no_4k() {
        // 4K is not on the list on today's evidence, and the note carries the model's reason.
        let list = offers(&nvidia(), "h264_nvenc");
        assert!(list.iter().all(|o| o.offer.size != (3840, 2160)));
        assert_eq!(list.len(), 2, "1080p60 and 1440p60");
        let note = four_k_note(&nvidia(), "h264_nvenc");
        assert!(note.contains("not offered here"), "{note}");
        assert!(
            note.contains("SUPPORTED-CONFIGURATIONS.md"),
            "the note cites the evidence: {note}"
        );
        // The copy is the reviewed one.
        assert!(WHY_ENCODER.contains("frame never leaves the GPU"));
        assert!(detected(&nvidia())[1]
            .1
            .contains("NVIDIA encoder available"));
        assert!(detected(&amd())[1].1.contains("x264"));
        assert!(detected(&HardwareFacts::unknown())[0].1.contains("CPU"));
    }

    #[test]
    fn the_offers_carry_the_models_verdict_for_the_current_encoder() {
        let sheet = Onboarding::new(nvidia(), &Settings::default());
        let verdicts: Vec<Capability> = sheet.offers().iter().map(|o| o.verdict.clone()).collect();
        assert_eq!(
            verdicts,
            vec![Capability::Ok, Capability::Ok],
            "NVENC on the measured card"
        );

        // The same machine on x264: 1440p60 is the size where software encoding is a warning.
        let mut sheet = Onboarding::new(nvidia(), &Settings::default());
        sheet.set_answer(Answer::No);
        assert_eq!(sheet.draft().stream.encoder.encoder, "libx264");
        let offers = sheet.offers();
        assert_eq!(offers[0].offer.size, (1920, 1080));
        assert!(offers[0].verdict.is_ok(), "software 1080p60 is fine");
        assert!(
            matches!(offers[1].verdict, Capability::Marginal(_)),
            "software 1440p60 must warn: {:?}",
            offers[1].verdict
        );
        let reason = offers[1].verdict.reason().unwrap();
        assert!(reason.contains("x264"), "{reason}");

        // An unmeasured adapter never gets a plain Ok.
        let unknown = Onboarding::new(HardwareFacts::unknown(), &Settings::default());
        assert!(unknown.offers().iter().all(|o| !o.verdict.is_ok()));
    }
}

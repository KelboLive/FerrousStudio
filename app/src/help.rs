//! Gentle onboarding: a three-step tour for first-time users and a
//! troubleshooting page for the problems people actually hit.

use eframe::egui::{self, Align2, RichText};

use crate::eric::{Eric, Mood, Prefs};
use crate::icons::Icon;
use crate::theme;

/// What the tour can tell about the user's progress, so each step can show a tick.
#[derive(Clone, Copy, Default)]
pub struct Progress {
    pub has_source: bool,
    pub recording: bool,
}

/// Result of a tour step.
pub enum TourEvent {
    Stay,
    /// Finished or skipped; don't show it again.
    Done,
}

const STEPS: [(&str, &str); 3] = [
    ("Add something to show", "Press + in Sources and pick your screen, a game, a window or a camera. It appears in the preview straight away."),
    ("Check your sound", "Say something. The Mic/Aux bar in the Audio Mixer should jump. Drag a fader to change how loud it is, or click its speaker to mute it."),
    ("Record or go live", "Start Recording saves a video. Start Streaming asks for your stream key once. Lost? Press Ctrl+K and type what you want."),
];

/// The tour card, floating at the bottom of the window. `step` is the page.
pub fn tour(ctx: &egui::Context, step: &mut usize, progress: Progress, prefs: Prefs) -> TourEvent {
    const FACE: f32 = 76.0;
    let mut event = TourEvent::Stay;
    *step = (*step).min(STEPS.len() - 1);
    egui::Window::new("tour")
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_BOTTOM, [0.0, -48.0])
        .frame(crate::sheet::frame(ctx, theme::SPACE_L))
        .show(ctx, |ui| {
            ui.set_width(500.0);
            ui.spacing_mut().item_spacing.y = theme::SPACE_S;
            let shown = *step;
            let (title, body) = STEPS[shown];
            let done = match *step {
                0 => progress.has_source,
                2 => progress.recording,
                _ => false,
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let words = ui.available_width() - FACE - 14.0;
                let (face, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(FACE), egui::Sense::hover());
                let mood = if done { Mood::Celebrate } else { Mood::Idle };
                Eric::stand(ui, face, prefs, mood, None, None);
                ui.vertical(|ui| {
                    ui.set_width(words);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(title)
                                .font(theme::font_display(theme::TYPE_DIALOG))
                                .color(theme::text()),
                        );
                        if done {
                            ui.label(
                                RichText::new(format!("{} Done", Icon::Check.glyph()))
                                    .color(theme::ok()),
                            );
                        }
                    });
                    ui.add(
                        egui::Label::new(
                            RichText::new(body)
                                .size(theme::TYPE_BODY)
                                .color(theme::muted()),
                        )
                        .wrap(),
                    );
                });
            });
            ui.add_space(theme::SPACE_XS);
            let row = egui::vec2(ui.available_width(), 40.0);
            ui.allocate_ui_with_layout(
                row,
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    let last = shown + 1 == STEPS.len();
                    if crate::sheet::act(ui, if last { "Got it" } else { "Next" }, true, true) {
                        if last {
                            event = TourEvent::Done;
                        } else {
                            *step += 1;
                        }
                    }
                    if shown > 0 {
                        if crate::sheet::act(ui, "Back", false, true) {
                            *step = shown - 1;
                        }
                    } else if crate::sheet::act(ui, "Skip", false, true) {
                        event = TourEvent::Done;
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{} of {}", shown + 1, STEPS.len()))
                                .size(13.0)
                                .color(theme::muted()),
                        );
                    });
                },
            );
        });
    event
}

/// Problems people run into, with what to do about each: (problem, answer).
pub const FAQ: &[(&str, &str)] = &[
    ("My screen or game capture is black", "Use Window Capture or Display Capture for most programs. For a game, add Game Capture and pick the game while it is running. Some programs block capture; if one does, capture the whole display instead. A laptop with two graphics chips may need Ferrous Studio set to the same one as the game in Windows Graphics settings."),
    ("Nobody can hear me / I can't hear the game", "Look at the Audio Mixer: the microphone and desktop bars should move when there is sound. If the speaker icon is crossed out, click it. Open Settings → Audio and make sure the right microphone and output device are chosen."),
    ("The video stutters or drops frames", "Open Settings → Recording (or Stream) and pick Lighter under Quality, or lower the frame rate in Settings → Video. If you have an NVIDIA, AMD or Intel graphics card, choose its encoder instead of Software (x264) so your processor is free for the game."),
    ("The stream key is rejected or the stream won't connect", "Copy the key again from your streaming site's dashboard (it is long and easy to cut short) and paste it into Settings → Stream. Check that the server matches the service and that your internet is up."),
    ("My recordings are huge", "Choose Balanced or Small files under Quality in Settings → Recording. Recording at a lower resolution or 30 frames per second helps too. The line under it says roughly how many gigabytes an hour will take."),
    ("My recording won't play, or has no sound in some players", "Record to MKV (the default), then remux to MP4 if a site needs it. If a player is silent, try VLC, or record with the AAC audio codec in Settings → Recording."),
    ("Where did my recording go?", "Click Recordings folder in the Controls panel, or File → Open recordings folder. You can change the folder in Settings → Recording."),
    ("I clicked something and want it back", "Press Ctrl+Z. Removing a source or scene also shows an Undo button for a few seconds."),
    ("Everything is too small or hard to read", "Press Ctrl and + to zoom in, or open Settings → General for a bigger size and the High contrast look."),
    ("I want more controls", "Open the View menu and pick Advanced. Everything you had is waiting there: more panels, studio mode, transitions, filters and more. You can switch back at any time."),
];

/// Shows the searchable Troubleshooting window.
pub fn troubleshooting(ctx: &egui::Context, open: &mut bool, filter: &mut String) {
    let mut is_open = *open;
    egui::Window::new("Troubleshooting")
        .open(&mut is_open)
        .default_size([560.0, 460.0])
        .show(ctx, |ui| {
            ui.add(
                egui::TextEdit::singleline(filter)
                    .hint_text("🔍 Describe the problem…")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(theme::SPACE_XS);
            let words: Vec<String> = filter.split_whitespace().map(str::to_lowercase).collect();
            egui::ScrollArea::vertical().show(ui, |ui| {
                let mut any = false;
                for (q, a) in FAQ.iter().filter(|(q, a)| {
                    let hay = format!("{q} {a}").to_lowercase();
                    words.iter().all(|w| hay.contains(w.as_str()))
                }) {
                    any = true;
                    egui::CollapsingHeader::new(RichText::new(*q).strong())
                        .id_salt(q)
                        .default_open(!words.is_empty())
                        .show(ui, |ui| {
                            ui.label(*a);
                            ui.add_space(theme::SPACE_XS);
                        });
                }
                if !any {
                    ui.label(
                        RichText::new(
                            "No match. Try fewer words, such as “black”, “audio” or “key”.",
                        )
                        .color(theme::muted()),
                    );
                }
            });
        });
    *open = is_open;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_faq_entry_is_filled_in_and_findable() {
        assert!(FAQ.len() >= 8);
        for (q, a) in FAQ {
            assert!(q.len() > 10 && a.len() > 40, "{q}");
        }
        let hit = |w: &str| {
            FAQ.iter()
                .any(|(q, a)| format!("{q} {a}").to_lowercase().contains(w))
        };
        assert!(hit("black") && hit("stream key") && hit("ctrl+z"));
    }
}

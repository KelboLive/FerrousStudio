//! The editor for a source's picture and sound filters: the list, and the open one's settings.

use eframe::egui::{self, RichText};
use ferrous_core::filters::{AudioFilter, AudioFilters, Filter, VideoFilter, VideoFilters};

use crate::icons::{self, Icon};
use crate::kit;
use crate::theme;

/// How one kind of filter is listed: its icon, its colour, and what it is set to in a few words.
type Look = (Icon, egui::Color32, String);

/// Which filter's settings are open: the list ("vf" or "af") and its place in it.
type Open = Option<(&'static str, usize)>;

/// What a list row was asked to do.
#[derive(Default)]
struct Asked {
    remove: Option<usize>,
    swap: Option<(usize, usize)>,
}

/// The rows of one list. The open one is raised; clicking a row opens it.
fn chain_rows<T>(
    ui: &mut egui::Ui,
    id: &'static str,
    list: &mut [Filter<T>],
    open: &mut Open,
    label: &impl Fn(&T) -> String,
    look: &impl Fn(&T) -> Look,
    mut under: impl FnMut(&mut egui::Ui, usize, &mut T, &mut Asked),
) -> Asked {
    let mut asked = Asked::default();
    let n = list.len();
    for (i, f) in list.iter_mut().enumerate() {
        let chosen = *open == Some((id, i));
        ui.push_id((id, i), |ui| {
            let size = egui::vec2(ui.available_width(), 50.0);
            let (r, resp) = ui.allocate_exact_size(size, egui::Sense::click());
            let p = ui.painter();
            let radius = theme::radius_control();
            if chosen {
                p.rect_filled(r, radius, theme::selected_fill());
            } else if resp.hovered() {
                p.rect_filled(r, radius, theme::card_fill());
            }
            if resp.has_focus() {
                p.rect_stroke(r, radius, theme::focus_ring(), egui::StrokeKind::Inside);
            }
            let (icon, hue, set_to) = look(&f.filter);
            let name = label(&f.filter);
            let hue = if f.enabled { hue } else { theme::hue::grey() };
            let y = r.center().y;
            let tile = egui::Rect::from_center_size(
                egui::pos2(r.left() + 24.0, y),
                egui::Vec2::splat(28.0),
            );
            icons::tile(p, tile, icon, hue);
            let x = tile.right() + 11.0;
            let room = r.right() - 58.0 - x;
            kit::one_line(
                p,
                egui::pos2(x, y - 9.0),
                &name,
                theme::font_display(theme::TYPE_BODY),
                theme::text(),
                room,
            );
            let set_to = if f.enabled { set_to } else { "Off".to_owned() };
            kit::one_line(
                p,
                egui::pos2(x, y + 9.0),
                &set_to,
                theme::font_ui(theme::TYPE_SECONDARY),
                theme::muted(),
                room,
            );
            let at = egui::Rect::from_center_size(
                egui::pos2(r.right() - 29.0, y),
                egui::vec2(38.0, 22.0),
            );
            let mut end = ui.new_child(egui::UiBuilder::new().max_rect(at));
            kit::toggle(&mut end, &mut f.enabled, &name);
            resp.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, true, chosen, &name)
            });
            if resp.clicked() {
                *open = if chosen { None } else { Some((id, i)) };
            }
            resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                .context_menu(|ui| {
                    if ui
                        .add_enabled(i > 0, egui::Button::new("\u{2b06}  Move up"))
                        .clicked()
                    {
                        asked.swap = Some((i, i - 1));
                        ui.close();
                    }
                    if ui
                        .add_enabled(i + 1 < n, egui::Button::new("\u{2b07}  Move down"))
                        .clicked()
                    {
                        asked.swap = Some((i, i + 1));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("\u{1f5d1}  Remove").clicked() {
                        asked.remove = Some(i);
                        ui.close();
                    }
                });
            if chosen {
                under(ui, i, &mut f.filter, &mut asked);
            }
        });
    }
    asked
}

/// Carries out what a row (or the buttons over its settings) asked for, keeping the same filter open.
fn carry_out<T>(id: &'static str, list: &mut Vec<Filter<T>>, open: &mut Open, asked: Asked) {
    if let Some(i) = asked.remove.filter(|i| *i < list.len()) {
        list.remove(i);
        if let Some((l, o)) = *open {
            if l == id && o >= i {
                *open = (o > i).then(|| (id, o - 1));
            }
        }
    }
    if let Some((a, b)) = asked
        .swap
        .filter(|(a, b)| *a < list.len() && *b < list.len())
    {
        list.swap(a, b);
        if *open == Some((id, a)) {
            *open = Some((id, b));
        } else if *open == Some((id, b)) {
            *open = Some((id, a));
        }
    }
}

/// The open filter's name, and the buttons that act on it as a whole.
fn settings_head<T: Clone + PartialEq>(
    ui: &mut egui::Ui,
    name: &str,
    i: usize,
    n: usize,
    f: &mut T,
    fresh: Option<T>,
    asked: &mut Asked,
) {
    ui.horizontal(|ui| {
        ui.set_min_height(kit::FIELD_H);
        ui.label(RichText::new(name).font(theme::font_display(theme::TYPE_TITLE)));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if kit::icon_button(ui, Icon::Trash, "Remove this filter").clicked() {
                asked.remove = Some(i);
            }
            ui.add_enabled_ui(i + 1 < n, |ui| {
                if kit::icon_button(ui, Icon::ArrowDown, "Apply it later").clicked() {
                    asked.swap = Some((i, i + 1));
                }
            });
            ui.add_enabled_ui(i > 0, |ui| {
                if kit::icon_button(ui, Icon::ArrowUp, "Apply it earlier").clicked() {
                    asked.swap = Some((i, i - 1));
                }
            });
            if let Some(fresh) = fresh.filter(|x| x != f) {
                if kit::icon_button(ui, Icon::Undo, "Back to its normal settings").clicked() {
                    *f = fresh;
                }
            }
        });
    });
}

fn video_label(f: &VideoFilter) -> String {
    f.label().to_string()
}

/// The list side of [`editor`]. In a narrow window (`wide` false) the open row's settings are right
/// under it.
fn both_lists(
    ui: &mut egui::Ui,
    video: Option<&mut VideoFilters>,
    audio: Option<&mut AudioFilters>,
    open: &mut Open,
    wide: bool,
    live: Option<&parking_lot::Mutex<ferrous_audio::filters::FilterChain>>,
) -> (Asked, Asked) {
    let mut asked = (Asked::default(), Asked::default());
    ui.spacing_mut().item_spacing.y = 4.0;
    let both = video.is_some() && audio.is_some();
    if let Some(v) = video {
        if both {
            kit::label(ui, "Picture", "");
        }
        if v.is_empty() {
            kit::note(ui, "No picture filters yet. They change how this source looks: remove a green screen or your background, fix colors, sharpen.");
        }
        let n = v.len();
        asked.0 = chain_rows(
            ui,
            "vf",
            v,
            open,
            &video_label,
            &video_look,
            |ui, i, f, asked| {
                if !wide {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            settings_head(ui, "Settings", i, n, f, fresh_video(f), asked);
                            video_body(ui, f);
                        });
                }
            },
        );
        ui.add_space(theme::SPACE_XS);
        add_menu(
            ui,
            "Add a picture filter",
            video_defaults(),
            |f| {
                let look = video_look(f);
                icons::entry_in(look.0, look.1, video_label(f))
            },
            |f| {
                v.push(Filter::new(f));
                *open = Some(("vf", v.len() - 1));
            },
        );
    }
    if let Some(a) = audio {
        if both {
            ui.add_space(8.0);
            kit::label(ui, "Sound", "");
        }
        if a.is_empty() {
            kit::note(
                ui,
                "No sound filters yet. They clean up or level this source's sound.",
            );
        }
        let n = a.len();
        asked.1 = chain_rows(
            ui,
            "af",
            a,
            open,
            &audio_label,
            &audio_look,
            |ui, i, f, asked| {
                if !wide {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            settings_head(ui, "Settings", i, n, f, fresh_audio(f), asked);
                            audio_body(ui, "af", i, f, live);
                        });
                }
            },
        );
        ui.add_space(theme::SPACE_XS);
        let mut plugin = None;
        add_menu(
            ui,
            "Add a sound filter",
            audio_defaults(),
            |f| {
                let look = audio_look(f);
                icons::entry_in(look.0, look.1, audio_label(f))
            },
            |f| {
                a.push(Filter::new(f));
                *open = Some(("af", a.len() - 1));
            },
        );
        ui.horizontal(|ui| plugin = crate::vst3_ui::add_menu(ui));
        if let Some(f) = plugin {
            a.push(Filter::new(f));
            *open = Some(("af", a.len() - 1));
        }
    }
    asked
}

/// Every filter of a source: its picture's and its sound's in one list, and the open one's settings
/// beside it (or under it, in a narrow window).
pub fn editor(
    ui: &mut egui::Ui,
    item: u64,
    mut video: Option<&mut VideoFilters>,
    mut audio: Option<&mut AudioFilters>,
    live: Option<&parking_lot::Mutex<ferrous_audio::filters::FilterChain>>,
) {
    let memory = egui::Id::new(("filters_open", item));
    let first = match (&video, &audio) {
        (Some(v), _) if !v.is_empty() => Some(("vf", 0)),
        (_, Some(a)) if !a.is_empty() => Some(("af", 0)),
        _ => None,
    };
    let mut open: Open = ui.data(|d| d.get_temp(memory)).unwrap_or(first);
    let wide = ui.available_width() >= 560.0;
    let mut vasked = Asked::default();
    let mut aasked = Asked::default();
    if wide {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            ui.vertical(|ui| {
                ui.set_width(290.0);
                (vasked, aasked) = both_lists(ui, video.as_deref_mut(), audio.as_deref_mut(), &mut open, wide, live);
            });
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                kit::card(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    let chosen = open;
                    match chosen {
                        Some(("vf", i)) if video.as_ref().is_some_and(|v| i < v.len()) => {
                            let v = video.as_deref_mut().expect("checked");
                            let n = v.len();
                            let f = &mut v[i].filter;
                            settings_head(ui, &video_label(f), i, n, f, fresh_video(f), &mut vasked);
                            video_body(ui, f);
                        }
                        Some(("af", i)) if audio.as_ref().is_some_and(|a| i < a.len()) => {
                            let a = audio.as_deref_mut().expect("checked");
                            let n = a.len();
                            let f = &mut a[i].filter;
                            settings_head(ui, &audio_label(f), i, n, f, fresh_audio(f), &mut aasked);
                            audio_body(ui, "af", i, f, live);
                        }
                        _ => {
                            ui.set_min_height(170.0);
                            kit::empty(ui, Icon::Filters, theme::hue::violet(), "Pick a filter", if video.is_some() { "Its settings show here. The picture behind this window changes as you move them." } else { "Its settings show here. You hear the change as you move them." }, None);
                        }
                    }
                });
            });
        });
    } else {
        (vasked, aasked) = both_lists(
            ui,
            video.as_deref_mut(),
            audio.as_deref_mut(),
            &mut open,
            wide,
            live,
        );
    }
    if let Some(v) = video {
        carry_out("vf", v, &mut open, vasked);
    }
    if let Some(a) = audio {
        carry_out("af", a, &mut open, aasked);
    }
    ui.data_mut(|d| d.insert_temp(memory, open));
}

fn add_menu<T>(
    ui: &mut egui::Ui,
    text: &str,
    kinds: Vec<T>,
    label: impl Fn(&T) -> egui::Atoms<'static>,
    mut add: impl FnMut(T),
) {
    let words = icons::entry(Icon::Plus, text);
    let button =
        egui::Button::new(words).min_size(egui::vec2(ui.available_width(), theme::CONTROL_HEIGHT));
    egui::containers::menu::MenuButton::from_button(button).ui(ui, |ui| {
        for f in kinds {
            if ui.button(label(&f)).clicked() {
                add(f);
                ui.close();
            }
        }
    });
}

/// The same kind of filter as it comes new, for "back to normal".
fn fresh_video(f: &VideoFilter) -> Option<VideoFilter> {
    let kind = std::mem::discriminant(f);
    VideoFilter::defaults()
        .into_iter()
        .find(|d| std::mem::discriminant(d) == kind)
}

fn fresh_audio(f: &AudioFilter) -> Option<AudioFilter> {
    let kind = std::mem::discriminant(f);
    AudioFilter::defaults()
        .into_iter()
        .find(|d| std::mem::discriminant(d) == kind)
}

fn video_look(f: &VideoFilter) -> Look {
    use theme::hue;
    match f {
        VideoFilter::ChromaKey { similarity, .. } => {
            (Icon::Wipe, hue::green(), format!("Similarity {similarity}"))
        }
        VideoFilter::ColorCorrection {
            brightness,
            saturation,
            contrast,
            hue_shift,
            opacity,
            ..
        } => {
            let mut said: Vec<&str> = Vec::new();
            for (v, more, less) in [
                (*brightness, "brighter", "darker"),
                (*contrast, "more contrast", "less contrast"),
                (*saturation, "more color", "less color"),
            ] {
                if v > 0.005 {
                    said.push(more);
                } else if v < -0.005 {
                    said.push(less);
                }
            }
            if hue_shift.abs() > 0.5 {
                said.push("shifted hue");
            }
            if *opacity < 0.995 {
                said.push("see-through");
            }
            let mut text = if said.is_empty() {
                "No change yet".to_owned()
            } else {
                said.join(", ")
            };
            if let Some(first) = text.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            (Icon::Color, hue::amber(), text)
        }
        VideoFilter::Scroll { speed_x, speed_y } => (
            Icon::Swaps,
            hue::blue(),
            format!("{speed_x:.0}, {speed_y:.0} px a second"),
        ),
        VideoFilter::BackgroundRemoval { softness, .. } => (
            Icon::User,
            hue::teal(),
            if *softness > 0.02 {
                "Soft edge"
            } else {
                "Hard edge"
            }
            .into(),
        ),
        VideoFilter::Lut { path, amount } => {
            let name = path
                .file_stem()
                .map_or("No file yet".into(), |n| n.to_string_lossy().into_owned());
            (
                Icon::Fade,
                hue::pink(),
                format!("{name}, {:.0}%", amount * 100.0),
            )
        }
        VideoFilter::Invert => (Icon::Wipe, hue::violet(), "Inverted".into()),
        VideoFilter::Sharpen { amount } => {
            (Icon::Gauge, hue::cyan(), format!("{:.0}%", amount * 100.0))
        }
        VideoFilter::Plugin { .. } => (Icon::Puzzle, hue::violet(), "Plugin".into()),
    }
}

fn audio_look(f: &AudioFilter) -> Look {
    use theme::hue;
    match f {
        AudioFilter::Gain { db } => (Icon::Speaker, hue::green(), format!("{db:+.1} dB")),
        AudioFilter::NoiseSuppression => {
            (Icon::Waves, hue::cyan(), "Fans, hum and keyboard".into())
        }
        AudioFilter::NoiseGate { close_db, .. } => (
            Icon::Fade,
            hue::blue(),
            format!("Closes below {close_db:.0} dB"),
        ),
        AudioFilter::Compressor { ratio, .. } => {
            (Icon::Sliders, hue::pink(), format!("{ratio:.0} to 1"))
        }
        AudioFilter::Limiter { threshold_db, .. } => (
            Icon::Gauge,
            hue::amber(),
            format!("Never over {threshold_db:.0} dB"),
        ),
        AudioFilter::Vst3 { .. } | AudioFilter::Plugin { .. } => {
            (Icon::Puzzle, hue::violet(), "Plugin".into())
        }
    }
}

fn audio_label(f: &AudioFilter) -> String {
    match f {
        AudioFilter::Vst3 { name, .. } => format!("VST3: {name}"),
        other => other.label().to_string(),
    }
}

/// A small list of sound filters on its own (a mixer channel's).
pub fn audio_filters(
    ui: &mut egui::Ui,
    id: &str,
    list: &mut AudioFilters,
    live: Option<&parking_lot::Mutex<ferrous_audio::filters::FilterChain>>,
) {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut h);
    editor(ui, h.finish(), None, Some(list), live);
}

fn plugin_settings(ui: &mut egui::Ui, plugin: &str, settings: &mut String) {
    ui.label(RichText::new(plugin).small().color(theme::muted()));
    ui.add(
        egui::TextEdit::multiline(settings)
            .desired_rows(2)
            .desired_width(f32::INFINITY)
            .hint_text("{ } settings JSON"),
    );
    if !settings.trim().is_empty() && serde_json::from_str::<serde_json::Value>(settings).is_err() {
        ui.colored_label(theme::warn(), "Settings aren't valid JSON");
    }
}

fn with_plugins<T>(
    mut defaults: Vec<T>,
    kind: ferrous_plugins::Kind,
    make: impl Fn(String) -> T,
) -> Vec<T> {
    for (id, _, k) in ferrous_plugins::list() {
        if k == kind {
            defaults.push(make(id));
        }
    }
    defaults
}

fn video_defaults() -> Vec<VideoFilter> {
    with_plugins(
        VideoFilter::defaults(),
        ferrous_plugins::Kind::VideoFilter,
        |plugin| VideoFilter::Plugin {
            plugin,
            settings: String::new(),
        },
    )
}

fn audio_defaults() -> Vec<AudioFilter> {
    with_plugins(
        AudioFilter::defaults(),
        ferrous_plugins::Kind::AudioFilter,
        |plugin| AudioFilter::Plugin {
            plugin,
            settings: String::new(),
        },
    )
}

fn video_body(ui: &mut egui::Ui, f: &mut VideoFilter) {
    use kit::{pair, slider, Unit};
    match f {
        VideoFilter::Plugin { plugin, settings } => plugin_settings(ui, plugin, settings),
        VideoFilter::ChromaKey {
            key_rgb,
            similarity,
            smoothness,
            spill,
        } => {
            ui.horizontal(|ui| {
                crate::widgets::row_label(ui, "Key color");
                ui.color_edit_button_srgb(key_rgb);
                if ui.button("Green").clicked() {
                    *key_rgb = [0, 255, 0];
                }
                if ui.button("Blue").clicked() {
                    *key_rgb = [0, 0, 255];
                }
            });
            slider(ui, "Similarity", similarity, 1..=1000, Unit::plain(0), None);
            slider(ui, "Smoothness", smoothness, 1..=1000, Unit::plain(0), None);
            slider(ui, "Spill reduction", spill, 1..=1000, Unit::plain(0), None);
        }
        VideoFilter::ColorCorrection {
            gamma,
            contrast,
            brightness,
            saturation,
            hue_shift,
            opacity,
        } => {
            pair(
                ui,
                |ui| {
                    slider(
                        ui,
                        "Brightness",
                        brightness,
                        -1.0..=1.0,
                        Unit::PERCENT,
                        Some(0.0),
                    );
                    slider(
                        ui,
                        "Saturation",
                        saturation,
                        -1.0..=5.0,
                        Unit::PERCENT,
                        Some(0.0),
                    );
                    slider(
                        ui,
                        "Hue shift",
                        hue_shift,
                        -180.0..=180.0,
                        Unit::DEGREES,
                        Some(0.0),
                    );
                },
                |ui| {
                    slider(
                        ui,
                        "Contrast",
                        contrast,
                        -4.0..=4.0,
                        Unit::PERCENT,
                        Some(0.0),
                    );
                    slider(ui, "Gamma", gamma, -3.0..=3.0, Unit::plain(2), Some(0.0));
                    slider(ui, "Opacity", opacity, 0.0..=1.0, Unit::PERCENT, Some(1.0));
                },
            );
        }
        VideoFilter::Scroll { speed_x, speed_y } => {
            slider(
                ui,
                "Sideways",
                speed_x,
                -500.0..=500.0,
                Unit::of(" px/s"),
                Some(0.0),
            );
            slider(
                ui,
                "Up and down",
                speed_y,
                -500.0..=500.0,
                Unit::of(" px/s"),
                Some(0.0),
            );
        }
        VideoFilter::BackgroundRemoval {
            threshold,
            softness,
            smoothing,
            max_fps,
        } => {
            kit::note(ui, "Keeps you and removes what's behind you, with no green screen. It costs very little; lower \"Updates a second\" if your processor is busy.");
            slider(ui, "Strictness", threshold, 0.1..=0.9, Unit::PERCENT, None).on_hover_text("How sure it must be that something is you. Raise it to cut more of the background, lower it if parts of you disappear.");
            slider(ui, "Soft edge", softness, 0.0..=0.4, Unit::PERCENT, None)
                .on_hover_text("Feathers the cut-out edge.");
            slider(ui, "Steadiness", smoothing, 0.0..=0.9, Unit::PERCENT, None).on_hover_text(
                "Steadies the edge over time. Higher is calmer but lags fast movement.",
            );
            slider(ui, "Updates a second", max_fps, 5..=60, Unit::plain(0), None).on_hover_text("How often it looks again. The cut-out follows you in between, so 15 to 20 looks smooth and keeps processor use low.");
        }
        VideoFilter::Lut { path, amount } => {
            let shown = path
                .file_name()
                .map_or("No file yet".into(), |n| n.to_string_lossy().into_owned());
            ui.horizontal(|ui| {
                if kit::button(ui, Some(Icon::Folder), "Choose a .cube file").clicked() {
                    if let Some(p) = rfd::FileDialog::new()
                        .add_filter("Cube LUT", &["cube"])
                        .pick_file()
                    {
                        *path = p;
                    }
                }
                ui.add(egui::Label::new(shown).truncate());
            });
            slider(ui, "Amount", amount, 0.0..=1.0, Unit::PERCENT, Some(1.0));
        }
        VideoFilter::Invert => {
            kit::note(
                ui,
                "Turns every colour into its opposite. There is nothing to set.",
            );
        }
        VideoFilter::Sharpen { amount } => {
            slider(ui, "Amount", amount, 0.0..=2.0, Unit::PERCENT, Some(0.5));
        }
    }
}

fn audio_body(
    ui: &mut egui::Ui,
    id: &str,
    i: usize,
    f: &mut AudioFilter,
    live: Option<&parking_lot::Mutex<ferrous_audio::filters::FilterChain>>,
) {
    use kit::{pair, slider, Unit};
    match f {
        AudioFilter::Plugin { plugin, settings } => plugin_settings(ui, plugin, settings),
        AudioFilter::Vst3 { .. } => crate::vst3_ui::filter_body(ui, (id, i), i, f, live),
        AudioFilter::Gain { db } => {
            slider(ui, "Gain", db, -30.0..=30.0, Unit::DB, Some(0.0));
        }
        AudioFilter::NoiseSuppression => {
            kit::note(
                ui,
                "Removes fans, hum and keyboard noise from a voice. There is nothing to set.",
            );
        }
        AudioFilter::NoiseGate {
            open_db,
            close_db,
            attack_ms,
            hold_ms,
            release_ms,
        } => {
            slider(ui, "Closes below", close_db, -96.0..=0.0, Unit::DB, None)
                .on_hover_text("Sound quieter than this is muted.");
            slider(ui, "Opens above", open_db, -96.0..=0.0, Unit::DB, None)
                .on_hover_text("Sound louder than this is let through.");
            pair(
                ui,
                |ui| {
                    slider(ui, "Opens in", attack_ms, 0.0..=1000.0, Unit::MS, None);
                    slider(ui, "Closes in", release_ms, 0.0..=5000.0, Unit::MS, None);
                },
                |ui| {
                    slider(ui, "Stays open for", hold_ms, 0.0..=5000.0, Unit::MS, None);
                },
            );
        }
        AudioFilter::Compressor {
            ratio,
            threshold_db,
            attack_ms,
            release_ms,
            makeup_db,
        } => {
            pair(
                ui,
                |ui| {
                    slider(
                        ui,
                        "Ratio",
                        ratio,
                        1.0..=32.0,
                        Unit {
                            scale: 1.0,
                            decimals: 1,
                            suffix: " to 1",
                        },
                        None,
                    );
                    slider(ui, "Threshold", threshold_db, -60.0..=0.0, Unit::DB, None);
                    slider(ui, "Output gain", makeup_db, 0.0..=32.0, Unit::DB, None);
                },
                |ui| {
                    slider(ui, "Attack", attack_ms, 1.0..=500.0, Unit::MS, None);
                    slider(ui, "Release", release_ms, 1.0..=1000.0, Unit::MS, None);
                },
            );
        }
        AudioFilter::Limiter {
            threshold_db,
            release_ms,
        } => {
            slider(
                ui,
                "Never louder than",
                threshold_db,
                -60.0..=0.0,
                Unit::DB,
                None,
            );
            slider(ui, "Release", release_ms, 1.0..=1000.0, Unit::MS, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gain(db: f32) -> Filter<AudioFilter> {
        Filter::new(AudioFilter::Gain { db })
    }

    #[test]
    fn moving_and_removing_keeps_the_same_filter_open() {
        let mut list = vec![gain(1.0), gain(2.0), gain(3.0)];
        let mut open: Open = Some(("af", 1));
        let ask = |remove, swap| Asked { remove, swap };
        carry_out("af", &mut list, &mut open, ask(None, Some((1, 2))));
        assert_eq!((open, &list[2]), (Some(("af", 2)), &gain(2.0)));
        carry_out("af", &mut list, &mut open, ask(Some(0), None));
        assert_eq!((open, &list[1]), (Some(("af", 1)), &gain(2.0)));
        carry_out("af", &mut list, &mut open, ask(Some(1), None));
        assert_eq!((open, list.len()), (None, 1));
        // Another list's filter stays open, and a row that is gone is ignored.
        let mut open: Open = Some(("vf", 0));
        carry_out("af", &mut list, &mut open, ask(Some(7), Some((0, 9))));
        assert_eq!((open, list.len()), (Some(("vf", 0)), 1));
    }

    #[test]
    fn a_row_says_what_its_filter_does() {
        let mut f = VideoFilter::ColorCorrection {
            gamma: 0.0,
            contrast: 0.0,
            brightness: 0.0,
            saturation: 0.0,
            hue_shift: 0.0,
            opacity: 1.0,
        };
        assert_eq!(video_look(&f).2, "No change yet");
        if let VideoFilter::ColorCorrection {
            brightness,
            saturation,
            ..
        } = &mut f
        {
            (*brightness, *saturation) = (0.12, -0.2);
        }
        assert_eq!(video_look(&f).2, "Brighter, less color");
        assert!(fresh_video(&f).is_some_and(|n| n != f));
        for f in AudioFilter::defaults() {
            assert!(!audio_look(&f).2.is_empty());
        }
    }

    /// Every kind of filter opens and draws, wide and narrow, without changing what it is set to.
    #[test]
    fn every_filter_opens_without_changing_it() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::definitions());
        for i in 0..VideoFilter::defaults()
            .len()
            .max(AudioFilter::defaults().len())
        {
            let one = |n: usize| i.min(n - 1);
            let (vd, ad) = (VideoFilter::defaults(), AudioFilter::defaults());
            let mut v = vec![Filter::new(vd[one(vd.len())].clone())];
            let mut a = vec![Filter::new(ad[one(ad.len())].clone())];
            let was = (v.clone(), a.clone());
            for w in [240.0, 900.0] {
                for open in [("vf", 0), ("af", 0)] {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(w, 700.0),
                        )),
                        ..Default::default()
                    };
                    let mut out = ctx.run_ui(input, |ui| {
                        let id = egui::Id::new(("filters_open", 5u64));
                        ui.data_mut(|d| d.insert_temp::<Open>(id, Some(open)));
                        editor(ui, 5, Some(&mut v), Some(&mut a), None);
                    });
                    out.textures_delta.clear();
                }
            }
            assert_eq!((v, a), was);
        }
    }
}

//! First-run setup: benchmark the PC and connection, rank ingest servers,
//! and recommend streaming and recording settings the user can apply.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{self, vec2, RichText};
use ferrous_bench::ingest;
use ferrous_bench::{BenchReport, Recommendation};
use ferrous_core::Settings;
use ferrous_encode::autoconfig::Goal;
use ferrous_encode::{Codec, EncoderInfo};
use parking_lot::Mutex;

use crate::eric::{Eric, Mood, Prefs};
use crate::icons::Icon;
use crate::settings_ui::ProbeState;
use crate::sheet::{self, Head, Tile};
use crate::{kit, theme};

/// Where the user goes live.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Platform {
    Twitch,
    TikTok,
    YouTube,
    RecordingOnly,
    Custom,
}

impl Platform {
    const ALL: [Self; 5] = [
        Self::Twitch,
        Self::TikTok,
        Self::YouTube,
        Self::RecordingOnly,
        Self::Custom,
    ];

    fn label(self) -> &'static str {
        match self {
            Platform::Twitch => "Twitch",
            Platform::YouTube => "YouTube",
            Platform::TikTok => "TikTok LIVE",
            Platform::Custom => "Somewhere else",
            Platform::RecordingOnly => "Just recording",
        }
    }

    fn look(self) -> Tile<'static> {
        use theme::hue;
        let (icon, hue, text) = match self {
            Platform::Twitch => (Icon::Broadcast, hue::violet(), "Landscape"),
            Platform::TikTok => (Icon::Phone, hue::pink(), "Vertical, for phones"),
            Platform::YouTube => (Icon::Play, theme::live(), "Landscape"),
            Platform::RecordingOnly => (Icon::Record, hue::amber(), "Save videos to this PC"),
            Platform::Custom => (Icon::Link, hue::teal(), "Your own server, RTMP or SRT"),
        };
        Tile {
            icon,
            hue,
            title: self.label(),
            text,
            badge: None,
        }
    }

    /// What the service is called in the settings.
    fn service(self) -> &'static str {
        match self {
            Platform::Twitch => "Twitch",
            Platform::YouTube => "YouTube (RTMPS)",
            Platform::TikTok => "TikTok LIVE",
            _ => "Custom",
        }
    }

    fn server(self) -> &'static str {
        let name = self.service();
        ferrous_core::settings::STREAM_SERVICES
            .iter()
            .find(|s| s.0 == name)
            .map_or("", |s| s.1)
    }

    fn bitrate_cap(self) -> u32 {
        match self {
            Platform::YouTube => 12_000,
            Platform::Custom => 20_000,
            _ => 6_000,
        }
    }
}

#[derive(Default)]
struct Progress {
    log: Vec<String>,
    step: usize,
    total: usize,
    report: BenchReport,
    done: bool,
}

enum Page {
    Choose,
    Running(Arc<Mutex<Progress>>),
    Checked(BenchReport),
    Results(BenchReport),
}

/// What the setup wizard decided.
pub enum Outcome {
    Open,
    /// Bring an OBS setup over instead.
    Obs,
    Close {
        completed: bool,
    },
    /// Boxed: returned every frame, and Settings is large.
    Apply(Box<Settings>),
}

/// The first-run setup wizard.
pub struct Setup {
    page: Page,
    /// Where they go live, in the order it was picked.
    places: Vec<Platform>,
    test_upload: bool,
    twitch_key: String,
    custom_servers: String,
    /// Index into the ranked ingests (Results page).
    chosen_ingest: usize,
    apply_stream: bool,
    apply_record: bool,
    base: Settings,
    /// The very first run greets; run again later, it does not.
    first: bool,
    eric: Eric,
}

/// What is plugged into this PC, for the second page.
pub struct Around<'a> {
    pub cameras: &'a [String],
    pub mic: String,
    /// How loud the microphone is now, 0 to 1. `None` when it is off.
    pub mic_level: Option<f32>,
}

/// Which encoders to benchmark: the best hardware H.264 and HEVC/AV1, plus x264.
fn pick_encoders(working: &[&'static EncoderInfo]) -> Vec<&'static EncoderInfo> {
    let mut v: Vec<&'static EncoderInfo> = Vec::new();
    let hw = |c: Codec| {
        working
            .iter()
            .copied()
            .find(|e| e.vendor.is_hardware() && e.codec == c)
    };
    for e in [
        hw(Codec::H264),
        hw(Codec::Hevc).or(hw(Codec::Av1)),
        working.iter().copied().find(|e| e.name == "libx264"),
    ]
    .into_iter()
    .flatten()
    {
        if !v.iter().any(|x| x.name == e.name) {
            v.push(e);
        }
    }
    v
}

impl Setup {
    /// Creates the wizard from current settings.
    pub fn new(current: &Settings) -> Self {
        let mut places: Vec<Platform> = Vec::new();
        let names = std::iter::once(current.stream.service.as_str())
            .chain(current.destinations.iter().map(|d| d.name.as_str()));
        for name in names {
            let low = name.to_lowercase();
            let found = [
                ("twitch", Platform::Twitch),
                ("youtube", Platform::YouTube),
                ("tiktok", Platform::TikTok),
            ]
            .into_iter()
            .find(|(n, _)| low.contains(n));
            if let Some((_, p)) = found {
                if !places.contains(&p) {
                    places.push(p);
                }
            }
        }
        if places.is_empty() {
            places.push(Platform::Twitch);
        }
        Self {
            page: Page::Choose,
            places,
            test_upload: true,
            twitch_key: String::new(),
            custom_servers: String::new(),
            chosen_ingest: 0,
            apply_stream: true,
            apply_record: true,
            base: current.clone(),
            first: !current.ui.setup_done,
            eric: Eric::seeded_now(),
        }
    }

    fn has(&self, p: Platform) -> bool {
        self.places.contains(&p)
    }

    fn streaming(&self) -> bool {
        !self.has(Platform::RecordingOnly)
    }

    /// Recording alone and going live exclude each other; the places add up.
    fn pick(&mut self, p: Platform) {
        if self.has(p) {
            if self.places.len() > 1 {
                self.places.retain(|x| *x != p);
            }
        } else if p == Platform::RecordingOnly {
            self.places = vec![p];
        } else {
            self.places.retain(|x| *x != Platform::RecordingOnly);
            self.places.push(p);
        }
    }

    /// The place the main stream goes to. TikTok only when it is the one place: it gives out a new
    /// server for each LIVE, so beside another it is the second stream. The service set up now
    /// stays the main one, with its key.
    fn main_place(&self) -> Platform {
        let service = self.base.stream.service.to_lowercase();
        let wide = || {
            self.places
                .iter()
                .copied()
                .filter(|p| *p != Platform::TikTok)
        };
        wide()
            .find(|p| service.contains(&p.label().to_lowercase()))
            .or_else(|| wide().next())
            .unwrap_or(Platform::TikTok)
    }

    fn start(&mut self, probe: &ProbeState, display: (u32, u32), ffmpeg: PathBuf) {
        let ProbeState::Done(p) = probe else { return };
        let encoders = pick_encoders(&p.working);
        let candidates: Vec<(u32, u32, u32)> = ferrous_bench::CANDIDATES
            .iter()
            .copied()
            .filter(|(_, h, _)| *h <= display.1.max(720))
            .collect();
        let resolutions: Vec<(u32, u32)> = {
            let mut r: Vec<(u32, u32)> = candidates.iter().map(|(w, h, _)| (*w, *h)).collect();
            r.dedup();
            r
        };
        let prog = Arc::new(Mutex::new(Progress::default()));
        let platform = self.main_place();
        let (test_upload, test_ingests) = (
            self.test_upload && platform != Platform::RecordingOnly,
            !matches!(platform, Platform::RecordingOnly | Platform::TikTok),
        );
        let key = self.twitch_key.trim().to_string();
        let custom: Vec<String> = self
            .custom_servers
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        prog.lock().total = encoders.len() * candidates.len()
            + resolutions.len()
            + test_upload as usize
            + test_ingests as usize;
        let p2 = prog.clone();
        let gpu = self.base.video.renderer != ferrous_core::RendererMode::Cpu;
        std::thread::spawn(move || {
            let log = |m: String| {
                let mut p = p2.lock();
                p.log.push(m);
                p.step += 1;
            };
            for &(w, h) in &resolutions {
                let (desc, ms) = ferrous_bench::bench_compositor(w, h, gpu, 30);
                log(format!("Compositor {w}×{h}: {ms:.1} ms/frame ({desc})"));
                p2.lock().report.compositor.push(((w, h), desc, ms));
            }
            for enc in &encoders {
                for &(w, h, f) in &candidates {
                    match ferrous_bench::bench_encoder(&ffmpeg, enc, w, h, f, 2.5) {
                        Ok(r) => {
                            log(format!(
                                "{} {w}×{h}@{f}: {:.0} fps {}",
                                enc.name,
                                r.achieved_fps,
                                if r.realtime() { "✔" } else { "✖ too slow" }
                            ));
                            p2.lock().report.encoders.push(r);
                        }
                        Err(e) => {
                            log(format!("{} {w}×{h}@{f}: failed ({e})", enc.name));
                            p2.lock().report.encoder_errors.push(e.to_string());
                        }
                    }
                }
            }
            if test_upload {
                match ferrous_bench::bench_upload(ferrous_bench::DEFAULT_UPLOAD_URL, 8.0) {
                    Ok(k) => {
                        log(format!("Upload: {:.1} Mbps", k as f32 / 1000.0));
                        p2.lock().report.upload_kbps = Some(k);
                    }
                    Err(e) => {
                        log(format!("Upload test failed: {e}"));
                        p2.lock().report.upload_error = Some(e.to_string());
                    }
                }
            }
            if test_ingests {
                let list = match platform {
                    Platform::Twitch => ingest::fetch_twitch().unwrap_or_else(|e| {
                        log(format!("Couldn't fetch Twitch's ingest list: {e}"));
                        Vec::new()
                    }),
                    Platform::YouTube => ingest::youtube(),
                    Platform::Custom => custom
                        .iter()
                        .map(|s| ingest::Ingest {
                            name: s.clone(),
                            server: s.clone(),
                            priority: 0,
                            backup: false,
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                let mut ranked = ingest::rank(list, 5);
                // Twitch bandwidth test on the 3 lowest-latency servers (doesn't go live).
                if platform == Platform::Twitch && !key.is_empty() {
                    for r in ranked.iter_mut().filter(|r| r.rtt_ms.is_some()).take(3) {
                        match ingest::twitch_bandwidth_test(
                            &ffmpeg,
                            &r.ingest.server,
                            &key,
                            8000,
                            8,
                        ) {
                            Ok(k) => r.bandwidth_kbps = Some(k),
                            Err(e) => r.error = Some(e.to_string()),
                        }
                    }
                    ingest::sort(&mut ranked);
                }
                log(format!("Ranked {} ingest servers", ranked.len()));
                p2.lock().report.ingests = ranked;
            }
            p2.lock().done = true;
        });
        self.page = Page::Running(prog);
    }

    /// Draws the wizard; returns what it decided.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        probe: &ProbeState,
        display: (u32, u32),
        ffmpeg: PathBuf,
        around: &Around<'_>,
    ) -> Outcome {
        if let Page::Running(p) = &self.page {
            let done = {
                let p = p.lock();
                p.done.then(|| p.report.clone())
            };
            if let Some(report) = done {
                self.page = Page::Checked(report);
            }
        }
        let mut eric = std::mem::replace(&mut self.eric, Eric::new(1));
        let page = std::mem::replace(&mut self.page, Page::Choose);
        let (out, page) = match page {
            Page::Choose => self.choose(ctx, &mut eric, probe, display, ffmpeg),
            Page::Running(p) => self.running(ctx, &mut eric, p),
            Page::Checked(r) => self.checked(ctx, &mut eric, r, around),
            Page::Results(r) => self.results(ctx, &mut eric, r, display),
        };
        self.page = page;
        self.eric = eric;
        out
    }

    fn head<'a>(&self, step: usize, title: &'a str, sub: &'a str, mood: Mood) -> Head<'a> {
        Head {
            step,
            of: 3,
            title,
            sub,
            mood,
            prefs: Prefs::from_settings(&self.base),
        }
    }

    fn choose(
        &mut self,
        ctx: &egui::Context,
        eric: &mut Eric,
        probe: &ProbeState,
        display: (u32, u32),
        ffmpeg: PathBuf,
    ) -> (Outcome, Page) {
        let title = if self.first {
            "Welcome! Where will you go live?"
        } else {
            "Where will you go live?"
        };
        let head = self.head(
            0,
            title,
            "Pick as many as you like. You can change this later.",
            Mood::Idle,
        );
        let mut obs = false;
        let me = std::cell::RefCell::new(&mut *self);
        let body = |ui: &mut egui::Ui| {
            let mut me = me.borrow_mut();
            let gap = 10.0;
            let w = (ui.available_width() - gap) / 2.0;
            for pair in Platform::ALL.chunks(2) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for p in pair {
                        if sheet::big_tile(ui, vec2(w, 116.0), &p.look(), me.has(*p)).clicked() {
                            me.pick(*p);
                        }
                    }
                    if pair.len() == 1 {
                        let t = Tile {
                            icon: Icon::Import,
                            hue: theme::hue::green(),
                            title: "Coming from OBS?",
                            text: "Bring your scenes over",
                            badge: None,
                        };
                        obs = sheet::big_tile(ui, vec2(w, 116.0), &t, false).clicked();
                    }
                });
            }
            if !me.streaming() {
                return;
            }
            ui.add_space(theme::SPACE_XS);
            kit::card(ui, |ui| {
                kit::switch(ui, &mut me.test_upload, "Check my upload speed");
                kit::note(
                    ui,
                    "Sends test data to speed.cloudflare.com for about 8 seconds. Nothing goes live.",
                );
                if me.has(Platform::Twitch) {
                    kit::label(ui, "Twitch stream key, if you have it at hand", "");
                    kit::field(
                        ui,
                        egui::TextEdit::singleline(&mut me.twitch_key).password(true),
                    );
                    kit::note(ui, "With it, the closest Twitch servers get a real speed test in Twitch's test mode.");
                }
                if me.has(Platform::Custom) {
                    kit::label(ui, "Your servers, one on each line", "");
                    kit::field(
                        ui,
                        egui::TextEdit::multiline(&mut me.custom_servers)
                            .desired_rows(2)
                            .hint_text("rtmp://live.example.com/app"),
                    );
                }
            });
        };
        let ready = matches!(probe, ProbeState::Done(_));
        let first = me.borrow().first;
        let (next, skip) = sheet::guide(ctx, "setup", eric, head, body, |ui| {
            let next = sheet::act(
                ui,
                if ready { "Next" } else { "Getting ready…" },
                true,
                ready,
            );
            let skip = if first { "Skip setup" } else { "Close" };
            (next, sheet::act(ui, skip, false, true))
        });
        if obs {
            return (Outcome::Obs, Page::Choose);
        }
        if skip {
            return (Outcome::Close { completed: true }, Page::Choose);
        }
        if next {
            self.start(probe, display, ffmpeg);
        }
        (
            Outcome::Open,
            std::mem::replace(&mut self.page, Page::Choose),
        )
    }

    fn running(
        &mut self,
        ctx: &egui::Context,
        eric: &mut Eric,
        prog: Arc<Mutex<Progress>>,
    ) -> (Outcome, Page) {
        let head = self.head(
            1,
            "Checking your PC…",
            "This takes about a minute. Nothing goes live.",
            Mood::Think,
        );
        let (part, last) = {
            let p = prog.lock();
            (
                p.step as f32 / p.total.max(1) as f32,
                p.log.last().cloned().unwrap_or_default(),
            )
        };
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
        let back = sheet::guide(
            ctx,
            "setup",
            eric,
            head,
            |ui| {
                kit::card(ui, |ui| {
                    sheet::line(
                        ui,
                        "Trying real recordings at different sizes",
                        &format!("{:.0} %", part * 100.0),
                    );
                    let (r, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), 10.0),
                        egui::Sense::hover(),
                    );
                    kit::meter(ui.painter(), r, part, theme::accent());
                    ui.add_space(theme::SPACE_XS);
                    kit::note(ui, &last);
                });
            },
            |ui| sheet::act(ui, "Back", false, true),
        );
        if back {
            (Outcome::Open, Page::Choose)
        } else {
            (Outcome::Open, Page::Running(prog))
        }
    }

    fn checked(
        &mut self,
        ctx: &egui::Context,
        eric: &mut Eric,
        r: BenchReport,
        around: &Around<'_>,
    ) -> (Outcome, Page) {
        // The best that kept up, its own chip first.
        let best = r.encoders.iter().filter(|e| e.realtime()).max_by_key(|e| {
            (
                e.encoder.vendor.is_hardware(),
                e.width * e.height,
                e.target_fps,
            )
        });
        // Making the video is only half of it: the picture has to be drawn in time as well.
        let drawn = r.compositor.iter().any(|(_, _, ms)| *ms < 1000.0 / 30.0);
        let head = match best.filter(|_| drawn) {
            Some(e) if e.encoder.vendor.is_hardware() => self.head(
                1,
                "Your PC is more than ready",
                "Nothing went live.",
                Mood::Celebrate,
            ),
            Some(_) => self.head(1, "Your PC can do this", "Nothing went live.", Mood::Idle),
            None => self.head(
                1,
                "This will be tight",
                "I picked the lightest settings. Nothing went live.",
                Mood::Warning,
            ),
        };
        let streaming = self.streaming();
        let places: Vec<&str> = self.places.iter().map(|p| p.label()).collect();
        let body = |ui: &mut egui::Ui| {
            use theme::hue;
            kit::card(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                let (great, fine, weak) = (theme::ok(), theme::ok(), theme::warn());
                match best {
                    Some(e) => {
                        let text = format!(
                            "{}, {}p at {} fps",
                            if e.encoder.vendor.is_hardware() {
                                "Handles the video on its own chip"
                            } else {
                                "The processor makes the video"
                            },
                            e.height,
                            e.target_fps
                        );
                        let (word, ink) = if e.encoder.vendor.is_hardware() {
                            ("Great", great)
                        } else {
                            ("Good", fine)
                        };
                        let icon = if e.encoder.vendor.is_hardware() {
                            Icon::Gpu
                        } else {
                            Icon::Cpu
                        };
                        sheet::fact(
                            ui,
                            icon,
                            hue::green(),
                            &format!("{} {}", e.encoder.vendor.label(), e.encoder.codec.label()),
                            &text,
                            Some((word, ink)),
                        );
                    }
                    None => {
                        let why = r
                            .encoder_errors
                            .first()
                            .map_or("Too slow to keep up", |e| e);
                        sheet::fact(
                            ui,
                            Icon::Gpu,
                            hue::green(),
                            "Making the video",
                            why,
                            Some(("Too slow", weak)),
                        );
                    }
                }
                if let Some((size, by, ms)) = r.compositor.last() {
                    let left = 1000.0 / 60.0;
                    let (word, ink) = if *ms < left * 0.5 {
                        ("Great", great)
                    } else {
                        ("Slow", weak)
                    };
                    let text = format!("Draws a {}p picture in {ms:.1} ms", size.1);
                    sheet::fact(ui, Icon::Cpu, hue::violet(), by, &text, Some((word, ink)));
                }
                if streaming {
                    match (r.upload_kbps, &r.upload_error) {
                        (Some(k), _) => {
                            let need = places.len() as u32 * 7_500;
                            let (word, ink) = if k >= need {
                                ("Plenty", great)
                            } else {
                                ("Tight", weak)
                            };
                            let text = if k >= need {
                                format!("Enough for {}", places.join(" and "))
                            } else {
                                "The picture is set to fit it".to_owned()
                            };
                            let title = format!("{:.0} Mbps upload", k as f32 / 1000.0);
                            sheet::fact(
                                ui,
                                Icon::Wifi,
                                hue::cyan(),
                                &title,
                                &text,
                                Some((word, ink)),
                            );
                        }
                        (None, Some(e)) => sheet::fact(
                            ui,
                            Icon::Wifi,
                            hue::cyan(),
                            "Upload speed",
                            e,
                            Some(("Not measured", weak)),
                        ),
                        _ => sheet::fact(
                            ui,
                            Icon::Wifi,
                            hue::cyan(),
                            "Upload speed",
                            "You left this out",
                            None,
                        ),
                    }
                }
                match around.cameras {
                    [] => sheet::fact(
                        ui,
                        Icon::Webcam,
                        hue::blue(),
                        "No camera",
                        "You can add one any time",
                        None,
                    ),
                    [one] => sheet::fact(
                        ui,
                        Icon::Webcam,
                        hue::blue(),
                        one,
                        "Ready to add to a scene",
                        Some(("Found", great)),
                    ),
                    [one, rest @ ..] => {
                        let more = format!("And {} more", rest.len());
                        sheet::fact(
                            ui,
                            Icon::Webcam,
                            hue::blue(),
                            one,
                            &more,
                            Some(("Found", great)),
                        );
                    }
                }
                let on = around.mic_level.is_some();
                let text = if on {
                    "Say something to test it"
                } else {
                    "It is off in the settings"
                };
                sheet::fact(
                    ui,
                    Icon::Mic,
                    hue::amber(),
                    &around.mic,
                    text,
                    on.then_some(("Found", great)),
                );
            });
            if let Some(level) = around.mic_level {
                ui.add_space(theme::SPACE_XS);
                ui.horizontal(|ui| {
                    ui.set_min_height(24.0);
                    let heard = level > 0.12;
                    let (word, ink) = if heard {
                        ("I can hear you", theme::ok())
                    } else {
                        ("Listening…", theme::muted())
                    };
                    let w = ui.available_width() - 110.0;
                    let (r, _) = ui.allocate_exact_size(vec2(w, 8.0), egui::Sense::hover());
                    kit::meter(ui.painter(), r, level, theme::ok());
                    ui.label(
                        RichText::new(word)
                            .font(theme::font_display(theme::TYPE_SECONDARY))
                            .color(ink),
                    );
                });
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(33));
            }
        };
        let (next, back) = sheet::guide(ctx, "setup", eric, head, body, |ui| {
            let next = sheet::act(ui, "Next", true, true);
            (next, sheet::act(ui, "Back", false, true))
        });
        let page = match (next, back) {
            (true, _) => Page::Results(r),
            (_, true) => Page::Choose,
            _ => Page::Checked(r),
        };
        (Outcome::Open, page)
    }

    fn results(
        &mut self,
        ctx: &egui::Context,
        eric: &mut Eric,
        report: BenchReport,
        display: (u32, u32),
    ) -> (Outcome, Page) {
        let streaming = self.streaming();
        let main = self.main_place();
        // Every place takes its own share of the upload.
        let mut each = report.clone();
        each.upload_kbps = report
            .upload_kbps
            .map(|k| k / self.places.len().max(1) as u32);
        let s = ferrous_bench::recommend(&each, Goal::Streaming, display, main.bitrate_cap());
        let r = ferrous_bench::recommend(&report, Goal::Recording, display, 0);
        let head = self.head(
            2,
            "You're all set",
            "Here is what I picked for you.",
            Mood::Celebrate,
        );
        let first = self.first;
        let places = self.places.clone();
        let me = std::cell::RefCell::new(&mut *self);
        let body = |ui: &mut egui::Ui| {
            let mut me = me.borrow_mut();
            kit::card(ui, |ui| {
                if streaming {
                    for p in &places {
                        let value = if *p == Platform::TikTok {
                            let kbps = s.encoder.bitrate_kbps.min(p.bitrate_cap());
                            format!("1080 × 1920 at {:.1} Mbps", kbps as f32 / 1000.0)
                        } else {
                            let kbps = s.encoder.bitrate_kbps.min(p.bitrate_cap());
                            format!(
                                "{}p{} at {:.1} Mbps",
                                s.output.1,
                                s.fps,
                                kbps as f32 / 1000.0
                            )
                        };
                        sheet::line(ui, p.label(), &value);
                    }
                }
                sheet::line(
                    ui,
                    "Recording",
                    &format!("{}p{}, high quality", r.output.1, r.fps),
                );
                sheet::line(ui, "Made by", &r.encoder.encoder);
            });
            if streaming && report.ingests.iter().any(|i| i.rtt_ms.is_some()) {
                kit::label(
                    ui,
                    &format!("{} server, the closest first", main.label()),
                    "",
                );
                let name = |i: usize| {
                    report.ingests.get(i).map_or(String::new(), |x| {
                        let ms = x
                            .rtt_ms
                            .map_or("no answer".into(), |r| format!("{r:.0} ms"));
                        format!("{}, {ms}", x.ingest.name)
                    })
                };
                let chosen = name(me.chosen_ingest);
                kit::dropdown(ui, "setup_server", &chosen, |ui| {
                    for i in 0..report.ingests.len().min(20) {
                        ui.selectable_value(&mut me.chosen_ingest, i, name(i));
                    }
                });
            }
            if !first {
                ui.add_space(theme::SPACE_XS);
                kit::card(ui, |ui| {
                    if streaming {
                        kit::switch(ui, &mut me.apply_stream, "Use the stream settings");
                    }
                    kit::switch(ui, &mut me.apply_record, "Use the recording settings");
                });
            }
            let mut notes: Vec<&String> = s.notes.iter().filter(|_| streaming).collect();
            notes.extend(&r.notes);
            notes.dedup();
            ui.collapsing("Why these?", |ui| {
                for n in notes {
                    kit::note(ui, n);
                }
            });
            if streaming && me.base.stream.key.is_empty() && me.twitch_key.trim().is_empty() {
                kit::note(
                    ui,
                    "Before you go live, add your stream key in Settings, Stream.",
                );
            }
        };
        let done = if first {
            "Open Ferrous Studio"
        } else {
            "Use these"
        };
        let (go, back) = sheet::guide(ctx, "setup", eric, head, body, |ui| {
            let go = sheet::act(ui, done, true, true);
            (go, sheet::act(ui, "Back", false, true))
        });
        if go {
            let ingest = report
                .ingests
                .get(self.chosen_ingest)
                .filter(|r| r.rtt_ms.is_some())
                .map(|r| r.ingest.clone());
            let new = self.apply(
                display,
                streaming && self.apply_stream,
                self.apply_record,
                &s,
                &r,
                ingest,
            );
            return (Outcome::Apply(Box::new(new)), Page::Results(report));
        }
        let page = if back {
            Page::Checked(report)
        } else {
            Page::Results(report)
        };
        (Outcome::Open, page)
    }

    fn apply(
        &self,
        display: (u32, u32),
        stream: bool,
        record: bool,
        s: &Recommendation,
        r: &Recommendation,
        ingest: Option<ingest::Ingest>,
    ) -> Settings {
        let mut st = self.base.clone();
        st.video.base_width = display.0;
        st.video.base_height = display.1;
        if stream {
            st.video.output_width = s.output.0;
            st.video.output_height = s.output.1;
            st.video.fps = s.fps;
            st.stream.encoder = s.encoder.clone();
            self.apply_places(&mut st, s, ingest);
        }
        if record {
            st.record.same_as_stream = false;
            st.record.encoder = r.encoder.clone();
            // Record at full quality even if the stream is scaled down.
            st.record.output_size =
                (r.output != (st.video.output_width, st.video.output_height)).then_some(r.output);
            if !stream {
                st.video.fps = r.fps;
                st.video.output_width = r.output.0;
                st.video.output_height = r.output.1;
                st.record.output_size = None;
            }
        }
        st.ui.setup_done = true;
        st
    }

    /// The main stream and one more for each other place.
    fn apply_places(&self, st: &mut Settings, s: &Recommendation, ingest: Option<ingest::Ingest>) {
        use ferrous_core::StreamDestination;
        let main = self.main_place();
        let same = main != Platform::Custom
            && st
                .stream
                .service
                .to_lowercase()
                .contains(&main.label().to_lowercase());
        if !same {
            st.stream.service = main.service().to_string();
            st.stream.server = main.server().to_string();
        }
        if let Some(i) = ingest {
            st.stream.server = i.server;
        }
        let key = self.twitch_key.trim();
        if main == Platform::Twitch && !key.is_empty() && st.stream.key.is_empty() {
            st.stream.key = key.to_string();
        }
        if self.has(Platform::TikTok) {
            st.video.vertical.get_or_insert((1080, 1920));
        }
        if main == Platform::TikTok {
            st.output = ferrous_core::OutputMode::Vertical;
            return;
        }
        for p in self.places.iter().filter(|p| **p != main) {
            let have =
                |d: &StreamDestination| d.name.to_lowercase().contains(&p.label().to_lowercase());
            if let Some(d) = st.destinations.iter_mut().find(|d| have(d)) {
                d.enabled = true;
                continue;
            }
            let kbps = s.encoder.bitrate_kbps.min(p.bitrate_cap());
            let mut new = if *p == Platform::TikTok {
                StreamDestination::tiktok(&s.encoder.encoder)
            } else {
                StreamDestination {
                    name: p.label().to_string(),
                    server: p.server().to_string(),
                    encoder: s.encoder.clone(),
                    ..Default::default()
                }
            };
            new.encoder.bitrate_kbps = kbps;
            if *p == Platform::Twitch {
                new.key = key.to_string();
            }
            st.destinations.push(new);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picked(places: &[Platform]) -> Setup {
        let mut s = Setup::new(&Settings::default());
        s.places = places.to_vec();
        s
    }

    fn fast() -> Recommendation {
        Recommendation {
            output: (1920, 1080),
            fps: 60,
            encoder: ferrous_core::EncoderSettings::streaming_default(),
            notes: Vec::new(),
        }
    }

    #[test]
    fn every_place_gets_its_own_stream_and_tiktok_a_tall_one() {
        let s = picked(&[Platform::TikTok, Platform::Twitch, Platform::YouTube]);
        let mut st = Settings::default();
        s.apply_places(&mut st, &fast(), None);
        assert_eq!(st.stream.service, "Twitch");
        let names: Vec<&str> = st.destinations.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["TikTok LIVE", "YouTube"]);
        assert_eq!(st.video.vertical, Some((1080, 1920)));
        // Again: nothing twice.
        s.apply_places(&mut st, &fast(), None);
        assert_eq!(st.destinations.len(), 2);
    }

    #[test]
    fn tiktok_alone_makes_the_main_stream_tall() {
        let s = picked(&[Platform::TikTok]);
        let mut st = Settings::default();
        s.apply_places(&mut st, &fast(), None);
        assert_eq!(st.output, ferrous_core::OutputMode::Vertical);
        assert!(st.destinations.is_empty());
    }

    #[test]
    fn the_service_in_use_stays_the_main_one_with_its_key() {
        let mut base = Settings::default();
        base.stream.service = "YouTube (RTMPS)".into();
        base.stream.key = "k".into();
        let mut s = Setup::new(&base);
        assert_eq!(s.places, [Platform::YouTube]);
        s.pick(Platform::Twitch);
        let mut st = base.clone();
        s.apply_places(&mut st, &fast(), None);
        assert_eq!(st.stream.service, "YouTube (RTMPS)");
        assert_eq!(st.stream.key, "k");
        assert_eq!(st.destinations[0].name, "Twitch");
        assert!(st.destinations[0].key.is_empty());
    }

    #[test]
    fn recording_alone_and_going_live_exclude_each_other() {
        let mut s = picked(&[Platform::Twitch, Platform::TikTok]);
        s.pick(Platform::RecordingOnly);
        assert_eq!(s.places, [Platform::RecordingOnly]);
        s.pick(Platform::RecordingOnly);
        assert_eq!(s.places.len(), 1);
        s.pick(Platform::YouTube);
        assert_eq!(s.places, [Platform::YouTube]);
    }
}

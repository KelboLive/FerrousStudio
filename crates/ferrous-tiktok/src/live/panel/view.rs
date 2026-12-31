//! How the dock is drawn: the room's numbers over the viewer graph, the supporters, who to thank,
//! then the chat. A big gift takes over the top; scrolling the chat up shrinks it to one line.

use super::paint::*;
use super::roll::Roll;
use super::*;
use egui::{pos2, vec2, Align2, Painter, Pos2, Rect, Shape, Vec2};

/// Side padding, the same for the numbers and the chat.
const PAD: f32 = 15.0;

/// Bundled ornamental artwork; room text, portraits, and gift pictures remain live.
fn chrome(p: &Painter, dest: Rect, source: Rect) {
    let id = egui::Id::unique("tiktok-live-chrome");
    let cached = p.ctx().data(|d| d.get_temp::<egui::TextureHandle>(id));
    let tex = cached.unwrap_or_else(|| {
        let im = image::load_from_memory(include_bytes!("live-chrome.png"))
            .expect("bundled dock artwork")
            .into_rgba8();
        let tex = p.ctx().load_texture(
            "TikTok dock artwork",
            egui::ColorImage::from_rgba_unmultiplied(
                [im.width() as usize, im.height() as usize],
                im.as_raw(),
            ),
            egui::TextureOptions::LINEAR,
        );
        p.ctx().data_mut(|d| d.insert_temp(id, tex.clone()));
        tex
    });
    let uv = |pt: Pos2| pos2(pt.x / 888.0, pt.y / 408.0);
    p.image(
        tex.id(),
        dest,
        Rect::from_min_max(uv(source.min), uv(source.max)),
        WHITE,
    );
}
fn chrome_icon(p: &Painter, i: usize, at: Pos2, size: f32) {
    chrome(
        p,
        Rect::from_center_size(at, Vec2::splat(size)),
        Rect::from_min_size(pos2((40 * i) as f32, 370.0), Vec2::splat(36.0)),
    );
}

/// A "+5" on its way up from the number it was added to.
struct Plus {
    text: String,
    born: Instant,
}

struct Heart {
    born: Instant,
    /// 0 to 1: where it starts, how far it sways, which colour and size.
    seed: f32,
}

/// What is on the move. Nothing here is needed to know the numbers.
#[derive(Default)]
pub(super) struct View {
    viewers: Roll,
    diamonds: Roll,
    cents: Roll,
    /// Height of the top, how far it is open (0 = one line), and how far a big gift has taken it.
    height: Spring,
    open: Spring,
    big: Spring,
    /// The graph's left and right ends, its highest value and the newest one.
    from: Spring,
    to: Spring,
    peak: Spring,
    last: Spring,
    pluses: Vec<Plus>,
    hearts: Vec<Heart>,
    /// The big gift last shown, still drawn while it leaves.
    leaving: Option<Thanks>,
    /// The chat is long enough that shrinking the top shows more of it.
    pub(super) long: bool,
    /// How much the top shrank this frame, so the chat being read stays where it is.
    pub(super) grew: f32,
    pub(super) dt: f32,
    seed: u32,
}

impl View {
    /// 0 to 1, a new one each time.
    fn random(&mut self) -> f32 {
        self.seed = self
            .seed
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        (self.seed >> 8) as f32 / (1u32 << 24) as f32
    }

    pub(super) fn like(&mut self, on: bool) {
        let soon = |h: &Heart| h.born.elapsed() < Duration::from_millis(140);
        if !on || self.hearts.len() >= 14 || self.hearts.last().is_some_and(soon) {
            return;
        }
        let seed = self.random();
        self.hearts.push(Heart {
            born: Instant::now(),
            seed,
        });
    }

    pub(super) fn gift(&mut self, diamonds: u64) {
        if diamonds > 0 && self.pluses.len() < 4 {
            self.pluses.push(Plus {
                text: format!("+{}", group(diamonds)),
                born: Instant::now(),
            });
        }
    }
}

/// What the dock has room for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Level {
    /// Compact live header and three rolling counters.
    Compact,
    /// The numbers on one line.
    Line,
    /// The numbers over a low graph, and who to thank.
    Short,
    /// And the likes, follows and shares, and the supporters.
    Full,
}

fn level_for(height: f32) -> Level {
    match height {
        h if h >= 700.0 => Level::Full,
        h if h >= 440.0 => Level::Short,
        _ => Level::Line,
    }
}

/// What was clicked, done once everything is drawn.
pub(super) enum Act {
    Connect(String),
    Disconnect,
    Thanked(i64, i32),
    /// Thanked, or put off, from the top.
    BigDone(GiftAction),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum GiftAction {
    Thanked,
    Later,
    Skip,
}

/// Where the top's parts go, for one width, size and level.
struct Plan {
    s: f32,
    level: Level,
    head: f32,
    podium: usize,
    thanks: bool,
    height: f32,
}

impl Plan {
    fn new(level: Level, width: f32, k: f32, supporters: usize, thanks: bool) -> Self {
        let s = k * (width / 430.0).clamp(0.76, 1.0);
        let head = match level {
            Level::Compact => 154.0 * s,
            Level::Full => 246.0 * s,
            Level::Short => 168.0 * s,
            Level::Line => 58.0 * s,
        };
        let podium = if level == Level::Full {
            supporters.min(3)
        } else {
            0
        };
        let mut height = head;
        if level == Level::Full {
            height += 40.0 * s;
        }
        if podium > 0 {
            height += 138.0 * s;
        }
        if thanks {
            height += 72.0 * s;
        }
        Self {
            s,
            level,
            head,
            podium,
            thanks,
            height,
        }
    }
}

impl LiveChat {
    pub(super) fn draw(&mut self, ui: &mut egui::Ui, account: Option<&str>) {
        let mut view = std::mem::take(&mut self.view);
        let mut act = None;
        let room = ui.max_rect();
        ui.painter()
            .rect_filled(room, 0.0, Color32::from_rgb(15, 18, 28));
        let now = Instant::now();
        view.dt = now.duration_since(self.last_frame).as_secs_f32().min(0.05);
        self.last_frame = now;
        let mut m = Motion {
            dt: view.dt,
            animate: self.animate,
            moving: false,
        };
        // Behind everything: the right-click menu anywhere, and nothing else.
        let bg = ui.interact(room, ui.scope_id().with("tiktok-bg"), egui::Sense::click());
        let mut y = room.top();
        let pad = PAD.min(room.width() * 0.05);
        let below = |y: f32| Rect::from_min_max(pos2(room.left(), y), room.max);
        let inner = |y: f32| below(y).shrink2(vec2(pad, 0.0));

        let mut top = Rect::from_min_max(room.min, room.min);
        if self.live_since.is_none() {
            // Not in a LIVE: how to get to one.
            let mut card = ui.new_child(egui::UiBuilder::new().max_rect(inner(y)));
            if self.feed.len() < 2 && self.state == State::Off {
                self.before(&mut card, inner(y), account, &mut act);
            } else if self.feed.len() < 2 {
                card.add_space((room.height() * 0.5 - 150.0).max(20.0));
            } else {
                card.add_space(14.0);
            }
            if self.feed.len() >= 2 || self.state != State::Off {
                self.joining(&mut card, account, &mut act);
            }
            y = card.min_rect().bottom() + 10.0;
            view.grew = 0.0;
        } else {
            let spare = room.height();
            let h = self.top(ui, room, spare, &mut view, &mut m, &mut act);
            top = Rect::from_min_size(room.min, vec2(room.width(), h));
            y += h + 12.0;
        }

        let chat = Rect::from_min_max(pos2(room.left(), y), room.max);
        if self.live_since.is_some() || self.feed.len() >= 2 {
            y += self.filters(ui, inner(y)) + 8.0;
            if room.height() >= 420.0 && self.live_since.is_some() {
                let activity = Rect::from_min_size(
                    pos2(room.left(), y),
                    vec2(room.width(), 42.0 * self.settings.text_scale.min(1.2)),
                );
                let strip = activity.shrink2(vec2(pad, 2.0));
                chrome(
                    ui.painter(),
                    strip,
                    Rect::from_min_size(pos2(0.0, 289.0), vec2(883.0, 75.0)),
                );
                self.forget_old();
                let k =
                    (strip.width() / 430.0).clamp(0.58, 1.0) * self.settings.text_scale.min(1.2);
                let mid = strip.center().y;
                let left = strip.left() + 15.0 * k;
                chrome_icon(ui.painter(), 0, pos2(left + 12.0 * k, mid), 20.0 * k);
                let phase = self.joins.back().map_or(1.0, |(time, _)| {
                    if m.animate {
                        ease(time.elapsed().as_secs_f32() / 0.35)
                    } else {
                        1.0
                    }
                });
                m.moving |= phase < 1.0;
                line(
                    ui.painter(),
                    pos2(left + 35.0 * k, mid + (1.0 - phase) * 4.0),
                    Align2::LEFT_CENTER,
                    &format!("{} joined / min", self.joins.len()),
                    self.look.text(12.0 * k),
                    WHITE,
                    112.0 * k,
                );
                let gifts = self.stats.gifts;
                chrome_icon(ui.painter(), 3, pos2(left + 170.0 * k, mid), 20.0 * k);
                line(
                    ui.painter(),
                    pos2(left + 188.0 * k, mid),
                    Align2::LEFT_CENTER,
                    &format!(
                        "{} {} · session",
                        gifts,
                        if gifts == 1 { "gift" } else { "gifts" }
                    ),
                    self.look.text(12.0 * k),
                    WHITE,
                    150.0 * k,
                );
                ui.interact(
                    strip,
                    ui.scope_id().with("room-activity"),
                    egui::Sense::hover(),
                )
                .on_hover_ui(|ui| {
                    if let Some((_, v)) = self.joins.back() {
                        ui.label(format!("{} joined", v.display()));
                    }
                    ui.label(format!(
                        "{} likes this minute",
                        self.likes.iter().map(|l| l.1).sum::<u32>()
                    ));
                });
                y = activity.bottom() + 8.0;
            }
            let tools = Rect::from_min_max(
                pos2(room.left() + pad, y),
                pos2(room.right() - pad, room.bottom() - 120.0),
            );
            if tools.height() > 60.0 {
                y += self.workflow_bar(ui, tools);
            }
            let foot = if room.height() < 420.0 && self.live_since.is_some() {
                42.0 * self.settings.text_scale.min(1.2)
            } else {
                0.0
            };
            let compose = self.state == State::Live && room.height() >= 480.0;
            let compose_h = if compose { 48.0 } else { 0.0 };
            if compose {
                let row = Rect::from_min_max(
                    pos2(room.left() + pad, room.bottom() - compose_h + 5.0),
                    pos2(room.right() - pad, room.bottom() - 6.0),
                );
                let size = row.height().min(row.width() * 0.12);
                let gap = 6.0;
                let field = Rect::from_min_max(
                    row.min,
                    pos2(row.right() - 3.0 * (size + gap), row.bottom()),
                );
                let p = ui.painter().clone();
                p.hline(
                    row.x_range(),
                    row.top() - 5.,
                    egui::Stroke::new(1., WHITE.gamma_multiply(0.09)),
                );
                let surface = |r: Rect| {
                    p.rect_filled(r, 8.0, Color32::from_rgb(32, 35, 51));
                    p.rect_stroke(
                        r,
                        8.0,
                        egui::Stroke::new(1.0, Color32::from_rgb(64, 69, 84)),
                        egui::StrokeKind::Inside,
                    );
                };
                surface(field);
                let face = Rect::from_center_size(
                    pos2(field.left() + size * 0.5, field.center().y),
                    Vec2::splat(size),
                );
                chrome_icon(&p, 5, face.center(), size * 0.52);
                let emoji = ui
                    .interact(face, ui.scope_id().with("chat-emoji"), egui::Sense::click())
                    .on_hover_text("Insert emoji");
                egui::Popup::menu(&emoji).show(|ui| {
                    ui.horizontal(|ui| {
                        for e in ["🙂", "❤️", "👏", "🔥"] {
                            if ui.button(e).clicked() {
                                self.draft.push_str(e);
                                ui.close();
                            }
                        }
                    });
                });
                let edit = Rect::from_min_max(pos2(face.right(), field.top()), field.max);
                let text = ui.put(
                    edit,
                    egui::TextEdit::singleline(&mut self.draft)
                        .frame(egui::Frame::NONE)
                        .hint_text("Draft · Enter copies & opens LIVE"),
                );
                let open = text.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let mut send = false;
                for (i, label) in [
                    "Show gifts",
                    "Show or hide estimated earnings",
                    "Chat options",
                ]
                .into_iter()
                .enumerate()
                {
                    let r = Rect::from_min_size(
                        pos2(field.right() + gap + (size + gap) * i as f32, row.top()),
                        vec2(size, row.height()),
                    );
                    surface(r);
                    chrome_icon(&p, 6 + i, r.center(), size * 0.54);
                    let hit = ui
                        .interact(r, ui.scope_id().with(("footer", i)), egui::Sense::click())
                        .on_hover_text(label);
                    match i {
                        0 if hit.clicked() => {
                            self.settings.tab = Tab::Gifts;
                            self.follow = true;
                            self.unseen = 0;
                        }
                        1 if hit.clicked() => self.settings.show_usd = !self.settings.show_usd,
                        2 => {
                            egui::Popup::menu(&hit)
                                .frame(super::menu::frame())
                                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                                .show(|ui| {
                                    send = ui.button("Copy draft and open LIVE").clicked();
                                    self.menu_ui(ui, &mut act);
                                });
                        }
                        _ => {}
                    }
                }
                text.on_hover_text(
                    "Enter copies your draft and opens the room to send it on TikTok",
                );
                if open || send {
                    if !self.draft.is_empty() {
                        ui.ctx().copy_text(self.draft.clone());
                    }
                    ui.ctx().open_url(egui::OpenUrl::new_tab(format!(
                        "https://www.tiktok.com/@{}/live",
                        self.watching
                    )));
                }
            }
            let feed = Rect::from_min_max(
                pos2(room.left(), y),
                pos2(room.right(), room.bottom() - foot - compose_h),
            );
            if feed.height() > 40.0 {
                self.feed_ui(ui, feed, pad, &mut view, &mut m);
            }
            if foot > 0.0 {
                let bar = Rect::from_min_max(pos2(room.left(), feed.bottom()), room.max);
                self.joined(ui, bar, pad, &mut m);
            }
            hearts(ui, &self.look, feed, &mut view);
        }

        // Ctrl + wheel over the numbers or the chat resizes that part.
        let (zoom, pointer) = ui.input(|i| (i.zoom_delta(), i.pointer.hover_pos()));
        if let Some(p) = pointer.filter(|_| zoom != 1.0) {
            for (part, scale) in [
                (top, &mut self.settings.tile_scale),
                (chat, &mut self.settings.text_scale),
            ] {
                if part.contains(p) {
                    *scale = (*scale * zoom).clamp(0.7, 1.8);
                }
            }
        }
        egui::Popup::context_menu(&bg)
            .frame(super::menu::frame())
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| self.menu_ui(ui, &mut act));
        if let Some(user) = self.switcher(ui.ctx(), account) {
            act = Some(Act::Connect(user));
        }

        if m.moving {
            ui.ctx().request_repaint();
        }
        // The clock, "likes a minute" and the big gift's time on top.
        if self.live_since.is_some() {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        self.view = view;
        self.pictures.fetch_wanted(ui.ctx(), &self.rt);
        match act {
            Some(Act::Connect(user)) => {
                self.settings.username =
                    if account.is_some_and(|own| own.eq_ignore_ascii_case(&user)) {
                        String::new()
                    } else {
                        user.clone()
                    };
                self.connect(&user);
            }
            Some(Act::Disconnect) => self.disconnect(),
            Some(Act::Thanked(viewer, gift)) => self.thanked(viewer, gift),
            Some(Act::BigDone(action)) => self.gift_action(action),
            None => {}
        }
    }

    /// The numbers, supporters and thanks, or the big gift over them. Returns its height.
    fn top(
        &mut self,
        ui: &mut egui::Ui,
        room: Rect,
        spare: f32,
        view: &mut View,
        m: &mut Motion,
        act: &mut Option<Act>,
    ) -> f32 {
        let k = self.settings.tile_scale;
        let on_top = self.on_top();
        let level = if self.settings.show_details {
            level_for(spare / k.max(0.85))
        } else if spare >= 300.0 {
            Level::Compact
        } else {
            Level::Line
        };
        let plan = Plan::new(
            level,
            room.width(),
            k,
            self.stats.gifters.values().filter(|g| g.1 > 0).count(),
            !matches!(level, Level::Line | Level::Compact) && !self.thanks.is_empty(),
        );
        let small = 58.0 * plan.s;
        let shrink = !matches!(level, Level::Line | Level::Compact) && !self.follow && view.long;
        let open = view.open.go(if shrink { 0.0 } else { 1.0 }, 11.0, m);
        let big = view.big.go(f32::from(u8::from(on_top.is_some())), 8.0, m);
        // Leave the regular header alone until the spotlight arrives.
        let compact = spare < 665.0 * plan.s.max(0.9)
            && matches!(level, Level::Compact | Level::Short | Level::Line);
        let tall = if compact {
            plan.head + 190.0 * plan.s
        } else {
            (448.0 * plan.s).min(spare * 0.6).max(216.0)
        };
        let want = match (&on_top, shrink) {
            (Some(_), _) => tall,
            (None, true) => small,
            _ => plan.height,
        };
        let before = view.height.now();
        let h = view.height.go(want, 10.0, m);
        view.grew = if before > 0.0 { h - before } else { 0.0 };
        if m.animate {
            view.pluses.retain(|p| p.born.elapsed().as_secs_f32() < 1.9);
        } else {
            view.pluses.clear();
        }
        m.moving |= !view.pluses.is_empty();

        let rect = Rect::from_min_size(room.min, vec2(room.width(), h));
        let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let faded = |x: f32| {
            let mut q = p.clone();
            q.multiply_opacity(x.clamp(0.0, 1.0));
            q
        };
        let card_top = if compact { plan.head } else { 72.0 * plan.s };
        if compact || big < 0.999 {
            let head = Rect::from_min_size(rect.min, vec2(rect.width(), plan.head.max(small)));
            let live = if compact {
                1.0
            } else {
                smoother(1.0 - big * 2.0)
            };
            if !compact {
                backdrop(
                    &faded(live),
                    &self.look,
                    head.with_max_y(head.bottom().min(rect.bottom().max(rect.top() + small))),
                );
            }
            let line = if level == Level::Line {
                1.0
            } else {
                1.0 - open
            };
            self.numbers(
                ui,
                &faded,
                rect,
                &plan,
                line * live,
                (1.0 - line) * live,
                view,
                m,
                act,
            );
        }
        // Clip the revealed portion without squeezing artwork into the moving header.
        let card = Rect::from_min_max(
            pos2(rect.left(), rect.top() + card_top),
            pos2(rect.right(), rect.top() + tall),
        );
        let reveal = if compact {
            big
        } else {
            smoother(2. * big - 1.)
        };
        if let Some((t, age)) = on_top {
            view.leaving = Some(t.clone());
            let age = age.as_secs_f32();
            let enter = if m.animate { ease(age / 0.24) } else { 1.0 };
            m.moving |= enter < 1.0;

            let arriving = card.translate(vec2(0.0, (1.0 - enter) * 20.0));
            if compact {
                self.big_gift_card(ui, &faded(enter), arriving, &t, age, Some(act));
            } else {
                self.big_gift(ui, &faded(enter * reveal), arriving, &t, age, Some(act), m);
            }
        } else if big > 0.001 {
            if let Some(t) = view.leaving.clone() {
                if compact {
                    self.big_gift_card(ui, &faded(big), card, &t, 99.0, None);
                } else {
                    self.big_gift(ui, &faded(reveal), card, &t, 99.0, None, m);
                }
            }
        } else {
            view.leaving = None;
        }
        if !compact && big > 0.001 {
            if big >= 0.999 {
                let viewers = group(self.stats.viewers);
                let diamonds = group(self.stats.diamonds);
                let cents = (self.dollars(self.stats.diamonds) * 100.0).round() as u64;
                let money = format!("${:.2}", cents as f64 / 100.0);
                view.viewers.set(&viewers, m.animate);
                view.diamonds.set(&diamonds, m.animate);
                view.cents.set(&money, m.animate);
                for roll in [&mut view.viewers, &mut view.diamonds, &mut view.cents] {
                    m.moving |= roll.tick(m.dt);
                }
            }
            let tray = Rect::from_min_max(
                rect.min + vec2(PAD * plan.s, 7.0 * plan.s),
                pos2(rect.right() - PAD * plan.s, rect.top() + 65.0 * plan.s),
            );
            let sliding = level == Level::Compact;
            let tray = if sliding {
                tray.translate(vec2(0., 76. * plan.s * (1. - smoother(big))))
            } else {
                tray
            };
            let p = faded(if sliding { 1. } else { reveal });
            p.rect_filled(tray, 11.0 * plan.s, Color32::from_rgb(31, 35, 48));
            let cells = if self.settings.show_usd { 3 } else { 2 };
            for i in 1..cells {
                let x = tray.left() + tray.width() * i as f32 / cells as f32;
                p.vline(
                    x,
                    tray.top() + 12. * plan.s..=tray.bottom() - 12. * plan.s,
                    egui::Stroke::new(1., WHITE.gamma_multiply(0.11)),
                );
            }
            let values = [&view.viewers, &view.diamonds, &view.cents];
            let labels = ["Viewers", "Diamonds", "Est. earnings"];
            let cell = tray.width() / cells as f32;
            for (i, (value, label)) in values.into_iter().zip(labels).take(cells).enumerate() {
                let x = tray.left() + (i as f32 + 0.5) * cell;
                let font = self.look.numbers((19.0 * plan.s).min(cell * 0.27));
                let w = value.width(&p, &font);
                value.paint(
                    &p,
                    pos2(x - w / 2.0, tray.top() + 21.0 * plan.s),
                    &font,
                    [CYAN, VIOLET, GOLD][i],
                );
                line(
                    &p,
                    pos2(x, tray.bottom() - 13.0 * plan.s),
                    Align2::CENTER_CENTER,
                    label,
                    self.look.text(11.0 * plan.s),
                    SOFT,
                    cell - 4.0 * plan.s,
                );
            }
        }
        h
    }

    /// What the state is, when it is not simply live.
    fn trouble(&self) -> Option<String> {
        Some(match &self.state {
            State::Live => return None,
            State::Retrying(_, at) => format!(
                "Reconnecting in {} s",
                at.saturating_duration_since(Instant::now()).as_secs()
            ),
            State::Problem(_) => "Connection lost".into(),
            State::Off => "Disconnected".into(),
            _ => "Reconnecting\u{2026}".into(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn numbers(
        &mut self,
        ui: &mut egui::Ui,
        faded: &dyn Fn(f32) -> Painter,
        rect: Rect,
        plan: &Plan,
        small: f32,
        full: f32,
        view: &mut View,
        m: &mut Motion,
        act: &mut Option<Act>,
    ) {
        let (s, look) = (plan.s, self.look.clone());
        let (left, right) = (
            rect.left() + PAD * s.max(0.8),
            rect.right() - PAD * s.max(0.8),
        );
        let cents = (self.dollars(self.stats.diamonds) * 100.0).round() as u64;
        let money = format!("${}.{:02}", group(cents / 100), cents % 100);
        let (viewers, diamonds) = (compact(self.stats.viewers), compact(self.stats.diamonds));
        view.viewers.set(&viewers, m.animate);
        view.diamonds.set(&diamonds, m.animate);
        view.cents.set(&money, m.animate);
        for roll in [&mut view.viewers, &mut view.diamonds, &mut view.cents] {
            m.moving |= roll.tick(m.dt);
        }
        let usd = self.settings.show_usd;

        // One menu button, wherever the line it belongs to is.
        let line_y = rect.top() + 29.0 * s;
        let menu_y = lerp(rect.top() + 26.0 * s, line_y, small);
        let menu = Rect::from_center_size(pos2(right - 8.0, menu_y), Vec2::splat(30.0));
        let r = ui
            .interact(
                menu,
                ui.scope_id().with("tiktok-menu"),
                egui::Sense::click(),
            )
            .on_hover_text("Chat options");
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Chat options"));
        let p = faded(small + full);
        if r.hovered() || r.has_focus() {
            p.rect_filled(menu, 9.0, WHITE.gamma_multiply(0.14));
        }
        if plan.level == Level::Compact {
            chrome_icon(&p, 4, menu.center(), 18.0 * s);
        } else {
            look.icon(&p, menu.center(), 20.0, Icon::Menu, WHITE);
        }
        egui::Popup::menu(&r)
            .frame(super::menu::frame())
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| self.menu_ui(ui, act));

        if small > 0.01 {
            let p = faded(small);
            let font = look.numbers(28.0 * s);
            let w = view.viewers.paint(&p, pos2(left, line_y), &font, WHITE);
            tiktok_bar(&p, pos2(left + 1.0, line_y + 16.0 * s), w - 2.0, 2.0);
            let mut x = menu.left() - 8.0;
            if usd {
                let font = look.numbers(20.0 * s);
                let w = view.cents.width(&p, &font);
                view.cents.paint(&p, pos2(x - w, line_y), &font, GOLD);
                x -= w + 14.0 * s;
            }
            let font = look.strong(15.0 * s);
            let dw = view.diamonds.width(&p, &font);
            view.diamonds.paint(&p, pos2(x - dw, line_y), &font, WHITE);
            gem(&p, pos2(x - dw - 14.0 * s, line_y), 17.0 * s);
            x -= dw + 30.0 * s;
            let (word, ink) = match self.trouble() {
                Some(t) => (t, AMBER),
                None => ("watching".into(), SOFT),
            };
            let from = left + w + 9.0 * s;
            if x - from > 34.0 {
                line(
                    &p,
                    pos2(from, line_y + 3.0 * s),
                    Align2::LEFT_CENTER,
                    &word,
                    look.text(14.0 * s),
                    ink,
                    x - from,
                );
            }
        }
        if full <= 0.01 {
            return;
        }
        let p = faded(full);
        if plan.level == Level::Compact {
            for (i, h) in [8.0, 16.0, 22.0, 12.0].into_iter().enumerate() {
                let bar = Rect::from_center_size(
                    pos2(left + (2.0 + 5.0 * i as f32) * s, rect.top() + 21.0 * s),
                    vec2(3.0 * s, h * s),
                );
                p.rect_filled(bar, 2.0, if i == 3 { CYAN } else { PINK });
            }
            line(
                &p,
                pos2(left + 27.0 * s, rect.top() + 14.0 * s),
                Align2::LEFT_CENTER,
                "TikTok LIVE Chat",
                look.strong(16.0 * s),
                WHITE,
                menu.left() - left - 34.0 * s,
            );
            line(
                &p,
                pos2(left + 27.0 * s, rect.top() + 31.0 * s),
                Align2::LEFT_CENTER,
                &format!("@{}  ·  Switch", self.watching),
                look.text(11.0 * s),
                SUB,
                menu.left() - left - 34.0 * s,
            );
            let account_row = Rect::from_min_max(
                pos2(left + 27.0 * s, rect.top() + 24.0 * s),
                pos2(menu.left() - 4.0, rect.top() + 42.0 * s),
            );
            let switch = ui
                .interact(
                    account_row,
                    ui.scope_id().with("switch-live"),
                    egui::Sense::click(),
                )
                .on_hover_text("Watch another LIVE or return to your own");
            switch.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "Switch watched LIVE")
            });
            if switch.clicked() {
                self.workflow.switch_open = true;
                self.workflow.switch_username = self.watching.clone();
            }
            let y = rect.top() + 61.0 * s;
            p.rect_filled(
                Rect::from_min_size(
                    pos2(left - 3.0 * s, y - 11.0 * s),
                    vec2(
                        (right - left - 85.0 * s).clamp(110.0 * s, 205.0 * s),
                        22.0 * s,
                    ),
                ),
                11.0 * s,
                Color32::from_rgb(76, 30, 51),
            );
            line(
                &p,
                pos2(right, y),
                Align2::RIGHT_CENTER,
                &chrono::Local::now().format("%-I:%M %p").to_string(),
                look.text(13.0 * s),
                SUB,
                70.0 * s,
            );
            p.circle_filled(pos2(left + 4.0 * s, y), 4.5 * s, PINK);
            let status = self.trouble().unwrap_or_else(|| {
                format!(
                    "Live {}",
                    self.live_since
                        .map(|t| clock(t.elapsed()))
                        .unwrap_or_default()
                )
            });
            line(
                &p,
                pos2(left + 16.0 * s, y),
                Align2::LEFT_CENTER,
                &status,
                look.strong(14.0 * s),
                WHITE,
                (right - left - 105.0 * s).max(1.0),
            );
            if view.big.now() > 0.001 && ui.max_rect().height() >= 665.0 * s.max(0.9) {
                return;
            }
            let tray = Rect::from_min_max(
                pos2(left, rect.top() + 83.0 * s),
                pos2(right, rect.top() + 149.0 * s),
            );
            p.rect_filled(tray, 12.0 * s, Color32::from_rgb(30, 34, 48));
            p.rect_stroke(
                tray,
                12.0 * s,
                egui::Stroke::new(1.0, PILL),
                egui::StrokeKind::Inside,
            );
            let cell = tray.width() / 3.0;
            for index in 1..3 {
                let x = tray.left() + cell * index as f32;
                p.vline(
                    x,
                    tray.top() + 12.0 * s..=tray.bottom() - 12.0 * s,
                    egui::Stroke::new(1.0, PILL),
                );
            }
            for (index, (value, label)) in [
                (&view.viewers, "Viewers"),
                (&view.diamonds, "Diamonds"),
                (&view.cents, if usd { "Est. earnings" } else { "Gifts" }),
            ]
            .into_iter()
            .enumerate()
            {
                let x = tray.left() + cell * (index as f32 + 0.5);
                let font = look.numbers((20.0 * s).min(cell * 0.26));
                if index == 2 && !usd {
                    line(
                        &p,
                        pos2(x, tray.top() + 26.0 * s),
                        Align2::CENTER_CENTER,
                        &group(u64::from(self.stats.gifts)),
                        font,
                        WHITE,
                        cell - 6.0 * s,
                    );
                } else {
                    let w = value.width(&p, &font);
                    let y = tray.top() + 26.0 * s;
                    let size = (cell - w - 10.0 * s).clamp(0.0, 20.0 * s);
                    let left = x - (w + size + 5.0 * s) * 0.5;
                    if size >= 8.0 * s {
                        chrome_icon(&p, index, pos2(left + size * 0.5, y), size);
                    }
                    value.paint(
                        &p,
                        pos2(left + size + 5.0 * s, y),
                        &font,
                        [CYAN, VIOLET, GOLD][index],
                    );
                }
                line(
                    &p,
                    pos2(x, tray.bottom() - 16.0 * s),
                    Align2::CENTER_CENTER,
                    label,
                    look.text(11.0 * s),
                    SOFT,
                    cell - 4.0 * s,
                );
            }
            return;
        }
        let tall = plan.level == Level::Full;
        let head = Rect::from_min_size(rect.min, vec2(rect.width(), plan.head));
        self.graph(
            &p,
            head,
            if tall { 112.0 * s } else { 54.0 * s },
            tall,
            view,
            m,
        );

        // Live 1:24:07
        let y = rect.top() + 26.0 * s;
        let (word, ink) = match (self.trouble(), self.live_since) {
            (Some(t), _) => (t, AMBER),
            (None, since) => {
                let since = since.map(|t| clock(t.elapsed())).unwrap_or_default();
                (format!("Live {since}"), WHITE)
            }
        };
        p.circle_filled(
            pos2(left + 4.0, y),
            4.5,
            if ink == WHITE { PINK } else { ink },
        );
        line(
            &p,
            pos2(left + 16.0, y),
            Align2::LEFT_CENTER,
            &word,
            look.strong(14.0 * s.max(0.9)),
            ink,
            menu.left() - left - 24.0,
        );

        // The two that matter: who is here, and what it brought in.
        let (top, size) = if tall { (44.0, 64.0) } else { (40.0, 46.0) };
        let mid = rect.top() + (top + size / 2.0) * s;
        let w = view
            .viewers
            .paint(&p, pos2(left, mid), &look.numbers(size * s), WHITE);
        let bar = mid + size * 0.51 * s;
        tiktok_bar(&p, pos2(left + 2.0, bar), w - 4.0, 3.0);
        let y = bar + 18.0 * s;
        let r = line(
            &p,
            pos2(left, y),
            Align2::LEFT_CENTER,
            "watching",
            look.text(14.0 * s),
            SOFT,
            200.0,
        );
        if let Some(change) = self.trend() {
            let ink = if change > 0 { GREEN } else { AMBER };
            let n = group(change.unsigned_abs());
            let ago = match self.graph.len() {
                0..=30 => format!(
                    "{n} {} since you joined",
                    if change > 0 { "more" } else { "fewer" }
                ),
                _ => format!(
                    "{n} {} than 5 min ago",
                    if change > 0 { "more" } else { "fewer" }
                ),
            };
            let font = look.strong(14.0 * s);
            let x = r.right() + 8.0 * s;
            let fits = p.layout_no_wrap(ago.clone(), font.clone(), ink).size().x < right - x;
            let text = if fits {
                ago
            } else {
                format!("{}{n}", if change > 0 { '+' } else { '\u{2212}' })
            };
            line(
                &p,
                pos2(x, y),
                Align2::LEFT_CENTER,
                &text,
                font,
                ink,
                right - x,
            );
        }
        let who = Rect::from_min_max(pos2(left, mid - size * s / 2.0), pos2(left + w, bar));
        ui.interact(
            who,
            ui.scope_id().with("tiktok-viewers"),
            egui::Sense::hover(),
        )
        .on_hover_text(format!(
            "Watching right now. The most at once was {}.",
            group(self.stats.peak)
        ));

        let size = if tall { 33.0 } else { 26.0 };
        let mut y = rect.top() + (if tall { 64.0 } else { 58.0 }) * s;
        let mut left_most = right;
        if usd {
            let font = look.numbers(size * s);
            let w = view.cents.width(&p, &font);
            view.cents.paint(&p, pos2(right - w, y), &font, GOLD);
            left_most = right - w;
            y += (size * 0.5 + 16.0) * s;
        }
        let font = if usd {
            look.strong(15.0 * s)
        } else {
            look.numbers(size * s)
        };
        let (side, w) = (font.size * 1.2, view.diamonds.width(&p, &font));
        view.diamonds.paint(&p, pos2(right - w, y), &font, WHITE);
        gem(&p, pos2(right - w - side * 0.5 - 6.0 * s, y), side);
        for plus in &view.pluses {
            let t = plus.born.elapsed().as_secs_f32() / 1.9;
            let glide = smoother(t);
            let mut q = p.clone();
            q.multiply_opacity(
                smoother((t * 6.0).min(1.0)) * (1.0 - smoother((t - 0.45).max(0.0) / 0.55)),
            );
            let at = pos2(right - w - side - 14.0 * s, y - 20.0 * s * glide);
            line(
                &q,
                at,
                Align2::RIGHT_CENTER,
                &plus.text,
                look.strong(15.0 * s),
                GOLD,
                120.0,
            );
        }
        let worth = Rect::from_min_max(
            pos2(left_most.min(right - w - side), rect.top() + 44.0 * s),
            pos2(right, y + 10.0 * s),
        );
        ui.interact(worth, ui.scope_id().with("tiktok-worth"), egui::Sense::hover())
            .on_hover_text(format!(
                "{} diamonds from {} gifts. The dollars are an estimate at ${} a diamond; TikTok doesn't publish its rate.",
                group(self.stats.diamonds),
                group(u64::from(self.stats.gifts)),
                self.settings.usd_per_diamond
            ));

        let mut y = rect.top() + plan.head;
        if tall {
            let mut x = left;
            let mid = y + 22.0 * s;
            for (icon, ink, n, word, tip) in [
                (
                    Icon::Heart,
                    PINK,
                    self.stats.likes,
                    "",
                    "Likes in this LIVE",
                ),
                (
                    Icon::Follower,
                    GREEN,
                    u64::from(self.stats.follows),
                    " new",
                    "New followers in this LIVE",
                ),
                (
                    Icon::Share,
                    CYAN,
                    u64::from(self.stats.shares),
                    "",
                    "Times viewers shared this LIVE",
                ),
            ] {
                look.icon(&p, pos2(x + 9.0 * s, mid), 18.0 * s, icon, ink);
                let text = format!("{}{word}", compact(n));
                let r = line(
                    &p,
                    pos2(x + 24.0 * s, mid),
                    Align2::LEFT_CENTER,
                    &text,
                    look.strong(15.0 * s),
                    WHITE,
                    200.0,
                );
                let hit = Rect::from_min_max(pos2(x, r.top()), r.max);
                ui.interact(hit, ui.scope_id().with(tip), egui::Sense::hover())
                    .on_hover_text(tip);
                x = r.right() + 20.0 * s;
            }
            y += 40.0 * s;
        }
        if plan.podium > 0 {
            self.podium(
                &p,
                Rect::from_min_max(pos2(left, y), pos2(right, y + 138.0 * s)),
                s,
                plan.podium,
            );
            y += 138.0 * s;
        }
        if plan.thanks {
            if let Some(t) = self.thanks.front() {
                let card =
                    Rect::from_min_size(pos2(left, y + 12.0 * s), vec2(right - left, 60.0 * s));
                if self.thank_card(ui, &p, card, s, t, full > 0.6) {
                    *act = Some(Act::Thanked(t.viewer.id, t.gift.id));
                }
            }
        }
    }

    /// The three who sent the most: first in the middle, like a podium.
    fn podium(&self, p: &Painter, rect: Rect, s: f32, n: usize) {
        let mut top: Vec<&(Viewer, u64)> =
            self.stats.gifters.values().filter(|g| g.1 > 0).collect();
        top.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.id.cmp(&b.0.id)));
        let silver = Color32::from_rgb(201, 209, 223);
        let bronze = Color32::from_rgb(216, 147, 92);
        let places = [(0.0, 60.0, GOLD), (-1.0, 46.0, silver), (1.0, 46.0, bronze)];
        let step = (rect.width() / 3.0).min(150.0 * s);
        for ((viewer, diamonds), (slot, side, ring)) in top.iter().take(n).zip(places) {
            // Two people stand side by side.
            let shift = if n == 2 { 0.5 } else { 0.0 };
            let x = rect.center().x + (slot + shift) * step;
            let side = side * s;
            let foot = rect.top() + 90.0 * s;
            let c = pos2(x, foot - side / 2.0);
            p.circle_stroke(c, side / 2.0 + 3.2 * s, egui::Stroke::new(2.4 * s, ring));
            avatar(p, &self.look, &self.pictures, viewer, c, side);
            if slot == 0.0 {
                self.look.icon(
                    p,
                    pos2(x, c.y - side / 2.0 - 9.0 * s),
                    25.0 * s,
                    Icon::Crown,
                    GOLD,
                );
            }
            line(
                p,
                pos2(x, foot + 17.0 * s),
                Align2::CENTER_CENTER,
                viewer.display(),
                self.look.strong(14.0 * s),
                WHITE,
                step - 8.0,
            );
            let font = self.look.strong(13.0 * s);
            let g = p.layout_no_wrap(compact(*diamonds), font, GOLD);
            let w = g.size().x + 18.0 * s;
            let y = foot + 35.0 * s;
            gem(p, pos2(x + w / 2.0 - 6.5 * s, y), 13.0 * s);
            p.galley(pos2(x - w / 2.0, y - g.size().y / 2.0), g, GOLD);
        }
    }

    /// Who to say thanks to next. True when it was said.
    fn thank_card(
        &self,
        ui: &egui::Ui,
        p: &Painter,
        rect: Rect,
        s: f32,
        t: &Thanks,
        live: bool,
    ) -> bool {
        let look = &self.look;
        p.rect(
            rect,
            16.0 * s,
            Color32::from_rgb(42, 34, 48),
            egui::Stroke::new(1.5, Color32::from_rgb(109, 58, 88)),
            egui::StrokeKind::Inside,
        );
        let side = 40.0 * s;
        gift_picture(
            p,
            &self.pictures,
            &t.gift,
            pos2(rect.left() + 12.0 * s + side / 2.0, rect.center().y),
            side,
        );
        let size = 14.0 * s.max(0.86);
        let w = button_width(p, look, "Done", true, size);
        let b = Rect::from_center_size(
            pos2(rect.right() - 10.0 * s - w / 2.0, rect.center().y),
            vec2(w, 40.0 * s),
        );
        let x = rect.left() + 24.0 * s + side;
        let room = b.left() - 10.0 * s - x;
        let waiting = self.thanks.len() - 1;
        let over = match waiting {
            0 => "Say thanks to".to_owned(),
            n => format!("Say thanks to ({n} more after)"),
        };
        line(
            p,
            pos2(x, rect.center().y - 11.0 * s),
            Align2::LEFT_CENTER,
            &over,
            look.text(13.0 * s),
            Color32::from_rgb(217, 195, 207),
            room,
        );
        let mut job = egui::text::LayoutJob::default();
        job.append(
            t.viewer.display(),
            0.0,
            egui::TextFormat::simple(look.strong(16.0 * s), WHITE),
        );
        job.append(
            &say_gift(&t.gift, t.count),
            6.0 * s,
            egui::TextFormat::simple(look.text(16.0 * s), WHITE),
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        let g = p.layout_job(job);
        p.galley(
            pos2(x, rect.center().y + 9.0 * s - g.size().y / 2.0),
            g,
            WHITE,
        );
        let id = ui.scope_id().with("tiktok-thanked");
        let r = button(
            ui,
            p,
            look,
            id,
            b,
            Button {
                text: "Done",
                icon: Some(Icon::Done),
                size,
                fill: PINK,
                ink: ON_PINK,
                radius: 12.0 * s,
            },
        );
        live && r
            .on_hover_text("I thanked them: show the next one")
            .clicked()
    }

    /// The viewer graph along the bottom of the head, with the gifts where they landed.
    fn graph(
        &self,
        p: &Painter,
        head: Rect,
        height: f32,
        pins: bool,
        view: &mut View,
        m: &mut Motion,
    ) {
        let n = self.graph.len();
        if n == 0 {
            return;
        }
        // Samples keep their number for good, so old points never change places while they scroll.
        let first = self.samples - n as u64;
        let from = view.from.go(first as f32, 5.0, m);
        let to = view
            .to
            .go((self.samples as f32).max(first as f32 + 6.0), 5.0, m);
        let peak = self
            .graph
            .iter()
            .copied()
            .max()
            .unwrap_or(1)
            .max(self.stats.viewers)
            .max(8) as f32;
        let peak = view.peak.go(peak * 1.06, 5.0, m).max(1.0);
        let last = view.last.go(self.stats.viewers as f32, 5.0, m);
        let floor = head.bottom() - 6.0;
        let right = head.right() - 14.0;
        let x = |at: f32| lerp(head.left(), right, (at - from) / (to - from).max(1.0));
        let y =
            |v: f32| floor - (height - if pins { 30.0 } else { 6.0 }) * (v / peak).clamp(0.0, 1.0);
        // About one point every few pixels: a group's average, and always the same groups.
        let step = (n / 60 + 1).next_power_of_two() as u64;
        let mut points = Vec::with_capacity(64);
        let mut at = first;
        while at < self.samples {
            let end = (at / step + 1) * step;
            let end = end.min(self.samples);
            let some = (at..end).map(|i| self.graph[(i - first) as usize] as f32);
            points.push(pos2(
                x((at + end - 1) as f32 / 2.0),
                y(some.sum::<f32>() / (end - at) as f32),
            ));
            at = end;
        }
        points.push(pos2(x(self.samples as f32), y(last)));
        if points.len() == 2 {
            points[0].y = points[1].y;
        }
        points[0].x = points[0].x.min(head.left());
        let curve = smooth(&points);
        let mut fill = egui::Mesh::default();
        let edge = curve.last().map(|c| pos2(head.right(), c.y));
        for (i, c) in curve.iter().chain(&edge).enumerate() {
            fill.colored_vertex(*c, PINK.gamma_multiply(0.32));
            fill.colored_vertex(pos2(c.x, head.bottom()), PINK.gamma_multiply(0.02));
            if i > 0 {
                let b = i as u32 * 2;
                fill.add_triangle(b - 2, b, b - 1);
                fill.add_triangle(b, b + 1, b - 1);
            }
        }
        p.add(fill);
        let (a, b) = (head.left(), right);
        p.add(Shape::Path(egui::epaint::PathShape {
            points: curve.clone(),
            closed: false,
            fill: Color32::TRANSPARENT,
            stroke: egui::epaint::PathStroke::new_uv(if pins { 3.2 } else { 2.6 }, move |_, at| {
                mix(CYAN, PINK, (at.x - a) / (b - a))
            }),
        }));
        if let Some(end) = curve.last() {
            p.circle_filled(*end, 4.6, WHITE);
        }
        if !pins {
            return;
        }
        // The most valuable first; one that would cover another is left out.
        let mut order: Vec<&Pin> = self.pins.iter().filter(|pin| pin.sample >= first).collect();
        order.sort_by_key(|pin| (std::cmp::Reverse(pin.diamonds), pin.sample));
        let mut taken: Vec<(f32, f32)> = Vec::new();
        for pin in order {
            let side = if pin.diamonds >= 500 { 42.0 } else { 25.0 }
                * (head.width() / 430.0).clamp(0.8, 1.2);
            let px = x(pin.sample as f32).clamp(head.left() + side * 0.6, right - 4.0);
            if px > right - side * 0.4
                || taken
                    .iter()
                    .any(|(t, w)| (t - px).abs() < (w + side) * 0.62)
            {
                continue;
            }
            taken.push((px, side));
            let py = curve.windows(2).find(|w| w[1].x >= px).map_or(floor, |w| {
                lerp(
                    w[0].y,
                    w[1].y,
                    ((px - w[0].x) / (w[1].x - w[0].x).max(0.01)).clamp(0.0, 1.0),
                )
            });
            gift_picture(
                p,
                &self.pictures,
                &pin.gift,
                pos2(px, py - side * 0.5 - 6.0),
                side,
            );
            p.circle_filled(pos2(px, py), 3.4, WHITE);
            if taken.len() == 6 {
                break;
            }
        }
    }

    /// The compact celebration keeps the gift, sender and thank-you actions together.
    fn big_gift_card(
        &self,
        ui: &mut egui::Ui,
        p: &Painter,
        rect: Rect,
        t: &Thanks,
        age: f32,
        act: Option<&mut Option<Act>>,
    ) {
        let s = (rect.width() / 430.0).clamp(0.76, 1.0) * self.settings.tile_scale.min(1.2);
        let card = Rect::from_min_size(
            rect.min,
            vec2(
                rect.width(),
                154.0 * (rect.width() / 430.0).clamp(0.76, 1.0) * self.settings.tile_scale.min(1.2),
            ),
        )
        .shrink2(vec2(PAD * s, 5.0 * s));
        chrome(p, card, Rect::from_min_size(Pos2::ZERO, vec2(888.0, 287.0)));
        let y = card.center().y;
        let side = (card.width() * 0.15).min(66.0 * s);
        let portrait = pos2(card.left() + side * 0.72, y - 6.0 * s);
        p.circle_filled(portrait, side * 0.52, PINK);
        avatar(p, &self.look, &self.pictures, &t.viewer, portrait, side);
        let art = (card.width() * 0.34).min(card.height() * 0.91);
        let zone = card
            .with_min_x(card.right() - card.width() * 0.46)
            .shrink(4.);
        let duration =
            super::workflow::spotlight_duration(self.settings.spotlight_secs, self.big.len())
                .as_secs_f32()
                .max(1.);
        super::wings::paint(
            p,
            zone,
            zone.center(),
            art,
            if self.animate {
                (age / duration).min(1.) * 6.
            } else {
                2.25
            },
        );
        gift_picture(
            p,
            &self.pictures,
            &t.gift,
            pos2(card.right() - card.width() * 0.23, y),
            art,
        );
        let x = portrait.x + side * 0.5 + 14.0 * s;
        let wide = (card.right() - art - x - 4.0 * s).max(1.0);
        line(
            p,
            pos2(x, y - 32.0 * s),
            Align2::LEFT_CENTER,
            t.viewer.display(),
            self.look.strong(23.0 * s),
            WHITE,
            wide,
        );
        line(
            p,
            pos2(x, y - 6.0 * s),
            Align2::LEFT_CENTER,
            &format!("sent {}", say_gift(&t.gift, t.count)),
            self.look.text(16.0 * s),
            SOFT,
            wide,
        );
        let value = format!("{} diamonds", group(t.diamonds()));
        let font = self.look.strong(15.0 * s);
        let w = (p
            .layout_no_wrap(value.clone(), font.clone(), WHITE)
            .size()
            .x
            + 32.0 * s)
            .min(wide);
        let badge = Rect::from_min_size(pos2(x, y + 15.0 * s), vec2(w, 26.0 * s));
        banner(
            p,
            badge,
            13.0 * s,
            [
                Color32::from_rgb(245, 42, 130),
                Color32::from_rgb(207, 34, 126),
                Color32::from_rgb(158, 28, 114),
            ],
        );
        chrome_icon(p, 1, pos2(x + 13.0 * s, badge.center().y), 15.0 * s);
        line(
            p,
            pos2(x + 24.0 * s, badge.center().y),
            Align2::LEFT_CENTER,
            &value,
            font,
            WHITE,
            (w - 27.0 * s).max(1.0),
        );
        if let Some(act) = act {
            let controls = Rect::from_min_size(
                pos2(card.left(), card.bottom() + 3.0 * s),
                vec2(card.width(), 30.0 * s),
            );
            let mut x = controls.left();
            for (index, (label, action, fill, ink, tip)) in [
                (
                    "Thanked",
                    GiftAction::Thanked,
                    Color32::from_rgb(77, 29, 55),
                    PINK,
                    "Remove from the thank-you list and show the receipt",
                ),
                (
                    "Later",
                    GiftAction::Later,
                    Color32::from_rgb(31, 35, 48),
                    SOFT,
                    "Move this gift behind the next celebration; if it is alone, end the spotlight",
                ),
                (
                    "Skip",
                    GiftAction::Skip,
                    Color32::TRANSPARENT,
                    SUB,
                    "End the spotlight and keep it in the thank-you list",
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let size = 12.0 * s;
                let width = button_width(p, &self.look, label, false, size);
                let rect =
                    Rect::from_min_size(pos2(x, controls.top()), vec2(width, controls.height()));
                if button(
                    ui,
                    p,
                    &self.look,
                    ui.scope_id().with(("gift-action", index)),
                    rect,
                    Button {
                        text: label,
                        icon: None,
                        size,
                        fill,
                        ink,
                        radius: 7.0 * s,
                    },
                )
                .on_hover_text(tip)
                .clicked()
                {
                    *act = Some(Act::BigDone(action));
                }
                x += width + 6.0 * s;
            }
            let waiting = self.big.len().saturating_sub(1);
            if waiting > 0 {
                line(
                    p,
                    pos2(controls.right(), controls.center().y),
                    Align2::RIGHT_CENTER,
                    &format!("{waiting} waiting"),
                    self.look.text(11.0 * s),
                    SUB,
                    (controls.right() - x).max(1.0),
                );
            }
            let duration =
                super::workflow::spotlight_duration(self.settings.spotlight_secs, self.big.len())
                    .as_secs_f32();
            let progress = (1.0 - age / duration.max(1.0)).clamp(0.0, 1.0);
            let track = Rect::from_min_size(
                pos2(card.left(), card.bottom() - 2.0 * s),
                vec2(card.width(), 2.0 * s),
            );
            p.rect_filled(track, s, Color32::from_white_alpha(44));
            p.rect_filled(
                Rect::from_min_size(track.min, vec2(track.width() * progress, track.height())),
                s,
                PINK,
            );
        }
    }

    /// A big gift over the whole top. `act` is `None` while it is leaving.
    #[allow(clippy::too_many_arguments)]
    fn big_gift(
        &self,
        ui: &egui::Ui,
        p: &Painter,
        rect: Rect,
        t: &Thanks,
        age: f32,
        act: Option<&mut Option<Act>>,
        m: &mut Motion,
    ) {
        let look = &self.look;
        let s = (rect.width() / 430.0).clamp(0.78, 1.1) * self.settings.tile_scale.min(1.2);
        let time = if m.animate {
            age.min(self.settings.spotlight_secs as f32)
        } else {
            1.5
        };
        wash(p, rect, 12, 16, |u, v| {
            let ribbon = (v - 0.65 - (u * 4.0 + time * 0.32).sin() * 0.18).abs();
            let glow = (-ribbon * ribbon * 35.0).exp();
            let base = mix(
                Color32::from_rgb(13, 15, 32),
                Color32::from_rgb(39, 20, 65),
                v,
            );
            mix(base, Color32::from_rgb(99, 44, 128), glow * 0.55)
        });
        // It arrives with a push, then holds still: the artwork settles while the celebration is visible.
        let land = if m.animate {
            m.moving = true;
            0.8 + 0.2 * smoother(age / 0.65)
        } else {
            1.0
        };
        let btn = 42.0 * s;
        let bottom = rect.bottom() - 16.0 * s;
        let mut y = bottom - btn - 14.0 * s;
        let worth_y = y - 9.0 * s;
        y -= 24.0 * s;
        let sent_y = y - 11.0 * s;
        y -= 30.0 * s;
        let name_y = y - 18.0 * s;
        y -= 44.0 * s;
        let sky = rect.top() + 34.0 * s;
        let side = (y - sky - 8.0).clamp(24.0, 190.0 * s);
        let centre = pos2(rect.center().x, (sky + y) / 2.0);
        let span =
            super::workflow::spotlight_duration(self.settings.spotlight_secs, self.big.len())
                .as_secs_f32()
                .max(1.0);
        let phase = if !m.animate {
            2.25
        } else if span <= 6. {
            6. * age / span
        } else if age < 1.5 {
            age
        } else if age > span - 1.5 {
            6. + age - span
        } else {
            1.5 + 3. * (age - 1.5) / (span - 3.)
        };
        super::wings::paint(
            p,
            rect.with_min_y(sky - 5. * s).with_max_y(y + 4. * s),
            centre,
            side,
            phase.min(6.),
        );

        let mid = rect.top() + 20.0 * s;
        let edge = PAD * s;
        let since = self
            .live_since
            .map(|t| clock(t.elapsed()))
            .unwrap_or_default();
        let beacon = pos2(rect.left() + edge + 4., mid);
        p.circle_filled(beacon, 7. * s, PINK.gamma_multiply(0.18));
        p.circle_filled(beacon, 4. * s, PINK);
        line(
            p,
            pos2(rect.left() + edge + 16.0, mid),
            Align2::LEFT_CENTER,
            &format!("Live {since}"),
            look.strong(14.0 * s),
            WHITE,
            rect.width() / 2.0 - edge,
        );
        let watching = format!("{} watching", group(self.stats.viewers));
        line(
            p,
            pos2(rect.right() - edge, mid),
            Align2::RIGHT_CENTER,
            &watching,
            look.strong(14.0 * s),
            WHITE,
            rect.width() / 2.0 - edge,
        );
        if self.big.len() > 1 {
            line(
                p,
                pos2(rect.center().x, mid + 20.0 * s),
                Align2::CENTER_CENTER,
                &format!("{} more queued", self.big.len() - 1),
                look.text(12.0 * s),
                SUB,
                rect.width() - 2.0 * edge,
            );
        }

        gift_picture(p, &self.pictures, &t.gift, centre, side * land);
        if t.count > 1 {
            let font = look.strong((side * 0.17).max(16.0));
            let g = p.layout_no_wrap(
                format!("\u{d7}{}", group(u64::from(t.count))),
                font,
                Color32::from_rgb(74, 26, 134),
            );
            let at = centre + vec2(side * 0.5, side * 0.3);
            let tag = Rect::from_center_size(at, g.size() + vec2(22.0, 6.0) * s);
            p.rect_filled(tag, 12.0 * s, WHITE);
            p.galley(tag.center() - g.size() / 2.0, g, WHITE);
        }
        // The name with its picture, centred as one.
        let pic = 40.0 * s;
        let wide = rect.width() - 2.0 * edge - pic - 12.0 * s;
        let mut job = egui::text::LayoutJob::simple_singleline(
            t.viewer.display().to_owned(),
            look.strong(31.0 * s),
            WHITE,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(wide);
        let g = p.layout_job(job);
        let left = rect.center().x - (pic + 12.0 * s + g.size().x) / 2.0;
        avatar(
            p,
            look,
            &self.pictures,
            &t.viewer,
            pos2(left + pic / 2.0, name_y),
            pic,
        );
        p.galley(
            pos2(left + pic + 12.0 * s, name_y - g.size().y / 2.0),
            g,
            WHITE,
        );
        let wide = rect.width() - 2.0 * edge;
        let sent = format!("sent {}", say_gift(&t.gift, t.count));
        line(
            p,
            pos2(rect.center().x, sent_y),
            Align2::CENTER_CENTER,
            &sent,
            look.text(18.0 * s),
            WHITE,
            wide,
        );
        let mut worth = format!("{} diamonds", group(t.diamonds()));
        if self.settings.show_usd {
            worth.push_str(&format!(", about ${:.2}", self.dollars(t.diamonds())));
        }
        line(
            p,
            pos2(rect.center().x, worth_y),
            Align2::CENTER_CENTER,
            &worth,
            look.strong(15.0 * s),
            WHITE,
            wide,
        );

        let size = 15.0 * s.max(0.88);
        let widths = [
            button_width(p, look, "Thanked", true, size),
            button_width(p, look, "Later", false, size),
        ];
        let skip = button_width(p, look, "Skip", false, size);
        let extra = if widths[0] + widths[1] + skip + 28. <= rect.width() {
            skip + 10.
        } else {
            0.
        };
        let mut x = rect.center().x - (widths[0] + widths[1] + 10.0 + extra) / 2.0;
        let mut clicked = [false; 2];
        for (i, w) in widths.into_iter().enumerate() {
            let r = Rect::from_min_size(pos2(x, bottom - btn), vec2(w, btn));
            x += w + 10.0;
            let (text, icon, fill, ink, tip) = if i == 0 {
                (
                    "Thanked",
                    Some(Icon::Done),
                    WHITE,
                    Color32::from_rgb(59, 20, 112),
                    "Done: it leaves the list too",
                )
            } else {
                (
                    "Later",
                    None,
                    Color32::from_rgb(112, 44, 110),
                    WHITE,
                    "Keep it in the list of people to thank",
                )
            };
            let id = ui.scope_id().with(("tiktok-big", i));
            let b = Button {
                text,
                icon,
                size,
                fill,
                ink,
                radius: 13.0 * s,
            };
            clicked[i] = button(ui, p, look, id, r, b).on_hover_text(tip).clicked();
        }
        let skipped = extra > 0.
            && button(
                ui,
                p,
                look,
                ui.scope_id().with("skip-large"),
                Rect::from_min_size(pos2(x, bottom - btn), vec2(skip, btn)),
                Button {
                    text: "Skip",
                    icon: None,
                    size,
                    fill: WHITE.gamma_multiply(0.09),
                    ink: SOFT,
                    radius: 13. * s,
                },
            )
            .on_hover_text("Skip this celebration")
            .clicked();
        if let (Some(act), true) = (act, clicked[0] || clicked[1] || skipped) {
            *act = Some(Act::BigDone(if skipped {
                GiftAction::Skip
            } else if clicked[0] {
                GiftAction::Thanked
            } else {
                GiftAction::Later
            }));
        }
        let duration =
            super::workflow::spotlight_duration(self.settings.spotlight_secs, self.big.len())
                .as_secs_f32();
        let progress = (1.0 - age / duration.max(1.0)).clamp(0.0, 1.0);
        let track = Rect::from_min_size(
            pos2(rect.left(), rect.bottom() - 2.0 * s),
            vec2(rect.width(), 2.0 * s),
        );
        p.rect_filled(track, s, Color32::from_white_alpha(44));
        p.rect_filled(
            Rect::from_min_size(track.min, vec2(track.width() * progress, track.height())),
            s,
            PINK,
        );
    }

    /// The filters over the chat; returns their height.
    fn filters(&mut self, ui: &mut egui::Ui, rect: Rect) -> f32 {
        let look = self.look.clone();
        let p = ui.painter().clone();
        let k = self.settings.text_scale;
        let questions = self.open_questions();
        let all = [
            (Tab::All, "Everything", 0, WHITE),
            (Tab::Questions, "Questions", questions, CYAN),
            (Tab::Gifts, "Gifts", self.stats.gifts as usize, GOLD),
            (Tab::Mods, "Mods", 0, WHITE),
        ];
        // As large as fits: the letters shrink a little, then "Everything" becomes "All".
        let measure = |size: f32, short: bool| -> f32 {
            let w = |t: &str| {
                p.layout_no_wrap(t.to_owned(), look.strong(size), WHITE)
                    .size()
                    .x
            };
            all.iter()
                .map(|(tab, t, n, _)| {
                    let t = if short && *tab == Tab::All { "All" } else { t };
                    let n = if *n > 0 {
                        w(&compact(*n as u64)) + 0.45 * size
                    } else {
                        0.0
                    };
                    w(t) + n + 1.7 * size
                })
                .sum::<f32>()
                + 3.0 * 6.0
        };
        let (mut size, mut short) = (14.0 * k, false);
        while measure(size, short) > rect.width() && size > 10.5 {
            if size < 13.0 && !short {
                short = true;
            } else {
                size -= 0.5;
            }
        }
        let h = (size * 2.35).round();
        let extra = ((rect.width() - measure(size, short)) / 4.0).max(0.0);
        let mut x = rect.left();
        for (tab, text, n, ink) in all {
            let text = if short && tab == Tab::All {
                "All"
            } else {
                text
            };
            let on = self.settings.tab == tab;
            let g = p.layout_no_wrap(
                text.to_owned(),
                look.strong(size),
                if on { WHITE } else { SOFT },
            );
            let c = (n > 0).then(|| p.layout_no_wrap(compact(n as u64), look.strong(size), ink));
            let w = g.size().x + c.as_ref().map_or(0.0, |c| c.size().x + 0.45 * size) + 1.7 * size;
            let r = Rect::from_min_size(pos2(x, rect.top()), vec2(w + extra, h));
            let hit = ui
                .interact(
                    r,
                    ui.scope_id().with(("tiktok-tab", text)),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            hit.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, text));
            if hit.hovered() && !on {
                p.rect_filled(r, 7.0, WHITE.gamma_multiply(0.08));
            }
            if on {
                p.rect_filled(r, 9., VIOLET.gamma_multiply(0.16));
                p.rect_filled(
                    Rect::from_min_max(
                        pos2(r.left() + 0.55 * size, r.bottom() - 3.0),
                        pos2(r.right() - 0.55 * size, r.bottom()),
                    ),
                    2.0,
                    PINK,
                );
            }
            if hit.has_focus() {
                p.rect_stroke(
                    r,
                    h / 2.0,
                    egui::Stroke::new(2.0, PINK),
                    egui::StrokeKind::Outside,
                );
            }
            let ty = r.center().y - g.size().y / 2.0;
            let tx = r.left() + 0.85 * size + extra * 0.5;
            let after = tx + g.size().x + 0.45 * size;
            p.galley(pos2(tx, ty), g, WHITE);
            if let Some(c) = c {
                if matches!(tab, Tab::Questions | Tab::Gifts) {
                    p.rect_filled(
                        Rect::from_min_size(pos2(after, ty), c.size()).expand2(vec2(3.0, 1.0)),
                        8.0,
                        ink.gamma_multiply(0.18),
                    );
                    p.galley_with_override_text_color(pos2(after, ty), c, ink);
                } else {
                    p.galley(pos2(after, ty), c, WHITE);
                }
            }
            if hit.clicked() && !on {
                self.settings.tab = tab;
                self.reset_feed_position();
            }
            x += w + extra + 6.0;
        }
        h
    }

    /// The line at the bottom: who came in, and how fast the hearts are coming.
    fn joined(&mut self, ui: &egui::Ui, rect: Rect, pad: f32, m: &mut Motion) {
        self.forget_old();
        let mut p = ui.painter().clone();
        let (look, y) = (&self.look, rect.center().y);
        let size = 13.5 * self.settings.text_scale.min(1.2);
        p.hline(rect.x_range(), rect.top(), egui::Stroke::new(1.0, PILL));
        let likes: u32 = self.likes.iter().map(|l| l.1).sum();
        let mut right = rect.right() - pad;
        if likes > 0 {
            let text = match likes {
                1 => "1 like a minute".to_owned(),
                n => format!("{} likes a minute", compact(u64::from(n))),
            };
            let r = line(
                &p,
                pos2(right, y),
                Align2::RIGHT_CENTER,
                &text,
                look.strong(size),
                PINK,
                rect.width() * 0.45,
            );
            right = r.left() - 12.0;
        }
        let enter = self.joins.back().map_or(1.0, |(when, _)| {
            if m.animate {
                ease(when.elapsed().as_secs_f32() / 0.45)
            } else {
                1.0
            }
        });
        if enter < 1.0 {
            p.multiply_opacity(0.65 + 0.35 * enter);
            m.moving = true;
        }
        let p = &p;
        let mut x = rect.left() + pad + (1.0 - enter) * 12.0;
        let mut newest: Vec<&Viewer> = Vec::new();
        for (_, v) in self.joins.iter().rev() {
            if !newest.iter().any(|n| n.id == v.id) {
                newest.push(v);
            }
            if newest.len() == 3 {
                break;
            }
        }
        let Some(first) = newest.first() else {
            let gifts = self.stats.gifts;
            let text = format!(
                "0 joined   ·   {gifts} {}",
                if gifts == 1 { "gift" } else { "gifts" }
            );
            line(
                p,
                pos2(x, y),
                Align2::LEFT_CENTER,
                &text,
                look.text(size),
                SUB,
                right - x,
            );
            return;
        };
        for (i, v) in newest.iter().enumerate().rev() {
            let c = pos2(x + 11.0 + i as f32 * 15.0, y);
            p.circle_filled(c, 12.5, look.base);
            avatar(p, look, &self.pictures, v, c, 22.0);
        }
        x += 22.0 + (newest.len() - 1) as f32 * 15.0 + 9.0;
        let text = match self.joins.len() {
            1 => format!("{} joined", first.display()),
            2 => format!("{} and 1 other joined", first.display()),
            n => format!("{} and {} others joined", first.display(), n - 1),
        };
        // Too narrow for that: the count says enough.
        let wide = p
            .layout_no_wrap(text.clone(), look.text(size), SUB)
            .size()
            .x;
        let text = match self.joins.len() {
            n if n > 1 && wide > right - x => format!("{n} joined"),
            _ => text,
        };
        line(
            p,
            pos2(x, y),
            Align2::LEFT_CENTER,
            &text,
            look.text(size),
            SUB,
            right - x,
        );
    }

    /// Before a LIVE: what the dock is for, and how to get it going.
    fn joining(&mut self, ui: &mut egui::Ui, account: Option<&str>, act: &mut Option<Act>) {
        let look = self.look.clone();
        let small = self.feed.len() >= 2;
        let (title, text, waiting) = match &self.state {
            State::Off => (
                "Your LIVE chat shows up here".to_owned(),
                "It connects by itself when you go live on TikTok from Ferrous Studio. You can also watch any account that is live now.".to_owned(),
                false,
            ),
            State::Connecting => (format!("Connecting to @{}", self.watching), "This takes a few seconds.".into(), true),
            State::Problem(why) => (format!("Couldn't connect to @{}", self.watching), why.clone(), false),
            State::Retrying(_, at) => {
                let s = at.saturating_duration_since(Instant::now()).as_secs();
                (format!("Reconnecting in {s} s"), format!("Lost touch with @{}. It keeps trying by itself.", self.watching), true)
            }
            State::Waiting | State::Live => (
                format!("Waiting for @{} to go live", self.watching),
                "Chat, gifts and viewers start here the moment the LIVE does.".into(),
                true,
            ),
        };
        if waiting {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            if !small {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(64.0), egui::Sense::hover());
                let (p, c) = (ui.painter(), r.center());
                p.circle_filled(c - vec2(3.0, 0.0), 29.0, CYAN.gamma_multiply(0.55));
                p.circle_filled(c + vec2(3.0, 0.0), 29.0, PINK.gamma_multiply(0.8));
                p.circle_filled(c, 28.0, look.base);
                let icon = if matches!(self.state, State::Problem(_)) {
                    Icon::Warn
                } else {
                    Icon::Chat
                };
                look.icon(p, c, 30.0, icon, WHITE);
                ui.add_space(4.0);
            }
            ui.add(
                egui::Label::new(RichText::new(title).font(look.strong(18.0)).color(WHITE)).wrap(),
            );
            ui.add(egui::Label::new(RichText::new(text).font(look.text(14.0)).color(SUB)).wrap());
            ui.add_space(6.0);
            let wide = ui.available_width().min(300.0);
            let (row, _) = ui.allocate_exact_size(vec2(wide, 40.0), egui::Sense::hover());
            let id = ui.scope_id();
            if !matches!(self.state, State::Off) {
                // Trying: the only thing to do is stop, or try again after a problem.
                let words: &[&str] = if waiting {
                    &["Stop"]
                } else {
                    &["Try again", "Stop"]
                };
                let w = words
                    .iter()
                    .map(|t| button_width(ui.painter(), &look, t, false, 14.0))
                    .collect::<Vec<_>>();
                let mut x =
                    row.center().x - (w.iter().sum::<f32>() + 8.0 * (w.len() - 1) as f32) / 2.0;
                for (t, w) in words.iter().zip(w) {
                    let r = Rect::from_min_size(pos2(x, row.top()), vec2(w, 40.0));
                    x += w + 8.0;
                    let (fill, ink) = if *t == "Stop" {
                        (PILL, WHITE)
                    } else {
                        (PINK, ON_PINK)
                    };
                    let b = Button {
                        text: t,
                        icon: None,
                        size: 14.0,
                        fill,
                        ink,
                        radius: 12.0,
                    };
                    if button(ui, ui.painter(), &look, id.with(*t), r, b).clicked() {
                        *act = Some(if *t == "Stop" {
                            Act::Disconnect
                        } else {
                            Act::Connect(self.watching.clone())
                        });
                    }
                }
                return;
            }
            self.watch_row(ui, row, account, act);
        });
    }

    /// Nobody is live and nothing was: what will be here, drawn faintly, and a way to somebody else's.
    fn before(
        &mut self,
        ui: &mut egui::Ui,
        room: Rect,
        account: Option<&str>,
        act: &mut Option<Act>,
    ) {
        let look = self.look.clone();
        let foot = 44.0;
        let row = Rect::from_min_max(pos2(room.left(), room.bottom() - foot - 10.0), room.max)
            .with_max_y(room.bottom() - 10.0);
        let feed = Rect::from_min_max(room.min, pos2(room.right(), row.top() - 8.0));
        let p = ui.painter_at(feed);
        let title = "Chat, gifts and viewers show up here";
        let text = match account {
            Some(_) => "It starts by itself when you go live",
            None => "Sign in on the TikTok LIVE panel to start",
        };
        let wide = (feed.width() - 40.0).clamp(120.0, 340.0);
        let lay = |t: &str, font, ink| {
            let mut job = egui::text::LayoutJob::simple(t.to_owned(), font, ink, wide);
            job.halign = egui::Align::Center;
            p.layout_job(job)
        };
        let title = lay(title, look.strong(17.0), WHITE);
        let text = lay(text, look.text(14.0), SUB);
        let tall = title.size().y + 5.0 + text.size().y;
        let c = pos2(
            feed.center().x,
            feed.center().y.max(feed.top() + tall / 2.0 + 8.0),
        );
        let y = c.y - tall / 2.0;
        let below = y + title.size().y + 5.0;
        p.galley(pos2(c.x, y), title, WHITE);
        p.galley(pos2(c.x, below), text, SUB);

        let above = c.y - tall / 2.0 - 6.0;
        let every = 44.0;
        // Name and words of each line, as parts of the width; the colours are TikTok's.
        const LINES: [(f32, f32, Color32); 6] = [
            (0.21, 0.58, CYAN),
            (0.16, 0.37, PINK),
            (0.26, 0.51, CYAN),
            (0.18, 0.44, PINK),
            (0.23, 0.32, CYAN),
            (0.17, 0.47, PINK),
        ];
        for (i, (name, words, ink)) in LINES.into_iter().enumerate() {
            let y = feed.top() + 22.0 + every * i as f32;
            // They fade out on their way to the words, and end before them.
            let seen = (above - y) / (above - feed.top()).max(1.0);
            if y + 26.0 > above {
                break;
            }
            let faint = |c: Color32, t: f32| c.gamma_multiply(t * seen);
            p.circle_filled(pos2(feed.left() + 17.0, y), 15.0, faint(ink, 0.3));
            for (dy, part, t) in [(-7.0, name, 0.22), (8.0, words, 0.12)] {
                let at = pos2(feed.left() + 43.0, y + dy - 4.0);
                let wide = (feed.width() - 43.0).clamp(0.0, 460.0) * part;
                let bar = Rect::from_min_size(at, vec2(wide, 8.0));
                p.rect_filled(bar, 4.0, faint(WHITE, t));
            }
        }

        self.watch_row(ui, row, account, act);
        ui.allocate_rect(room, egui::Sense::hover());
    }

    /// Somebody else's LIVE: a button that opens into a field for the account's name.
    fn watch_row(
        &mut self,
        ui: &mut egui::Ui,
        row: Rect,
        account: Option<&str>,
        act: &mut Option<Act>,
    ) {
        let look = self.look.clone();
        let id = ui.scope_id();
        let y = row.center().y;
        if !self.watch_open {
            let b = Button {
                text: "",
                icon: None,
                size: 14.0,
                fill: PILL,
                ink: WHITE,
                radius: 12.0,
            };
            let hit = button(ui, ui.painter(), &look, id.with("watch"), row, b);
            let text = "Watch a LIVE that is on now";
            hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
            let p = ui.painter();
            let blue = Color32::from_rgb(51, 203, 232);
            crate::look::tile(
                p,
                &look,
                pos2(row.left() + 23.0, y),
                27.0,
                Icon::Watch,
                blue,
            );
            let at = pos2(row.left() + 47.0, y);
            let font = look.text(14.5);
            line(
                p,
                at,
                Align2::LEFT_CENTER,
                text,
                font,
                WHITE,
                row.width() - 80.0,
            );
            look.icon(p, pos2(row.right() - 20.0, y), 14.0, Icon::Next, SUB);
            if hit.clicked() {
                self.watch_open = true;
                self.watch_opened = true;
            }
            return;
        }
        let close = Rect::from_min_max(pos2(row.right() - row.height(), row.top()), row.max);
        if crate::look::icon_button(ui, &look, close, Icon::Close, (PILL, WHITE), "Close").clicked()
        {
            self.watch_open = false;
            return;
        }
        let w = button_width(ui.painter(), &look, "Watch", false, 14.0);
        let at = Rect::from_min_max(
            pos2(close.left() - 8.0 - w, row.top()),
            pos2(close.left() - 8.0, row.bottom()),
        );
        let field = Rect::from_min_max(row.min, pos2(at.left() - 8.0, row.bottom()));
        let edge = egui::Stroke::new(1.0, mix(look.card, WHITE, 0.09));
        ui.painter()
            .rect(field, 12.0, look.field, edge, egui::StrokeKind::Inside);
        line(
            ui.painter(),
            pos2(field.left() + 12.0, y),
            Align2::LEFT_CENTER,
            "@",
            look.strong(15.0),
            SUB,
            20.0,
        );
        let edit = egui::TextEdit::singleline(&mut self.settings.username)
            .hint_text(account.unwrap_or("account name"))
            .font(look.text(15.0))
            .text_color(WHITE)
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::ZERO);
        let inside = field
            .with_min_x(field.left() + 30.0)
            .shrink2(vec2(4.0, 0.0));
        let r = crate::look::text_in(ui, inside, edit);
        if std::mem::take(&mut self.watch_opened) {
            crate::look::start_typing(ui, &r, &self.settings.username);
        }
        let user = match self.settings.username.trim() {
            "" => account.unwrap_or_default().to_owned(),
            name => name.to_owned(),
        };
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let ready = !user.is_empty();
        let b = Button {
            text: "Watch",
            icon: None,
            size: 14.0,
            fill: if ready { look.accent } else { PILL },
            ink: if ready { look.on_accent } else { SUB },
            radius: 12.0,
        };
        let pressed = button(ui, ui.painter(), &look, id.with("connect"), at, b).clicked();
        if (pressed || enter) && ready {
            self.watch_open = false;
            *act = Some(Act::Connect(user));
        }
    }

    /// The reminder to Repost: the only thing that sends followers a notification, and TikTok only
    /// has it in its phone app.
    pub(super) fn repost_ui(&mut self, ui: &mut egui::Ui) {
        if !self.settings.repost_reminder || self.state != State::Live {
            return;
        }
        let now = Instant::now();
        if self.repost.session != self.live_since {
            self.repost = Repost {
                session: self.live_since,
                done: false,
                show_at: Some(now),
                confirmed_at: None,
            };
        }
        let look = self.look.clone();
        let violet = Color32::from_rgb(47, 37, 82);
        let wide = ui.available_width();
        if let Some(at) = self.repost.confirmed_at {
            if at.elapsed() < Duration::from_secs(5) {
                let (r, _) = ui.allocate_exact_size(vec2(wide, 40.0), egui::Sense::hover());
                let p = ui.painter();
                p.rect_filled(r, 14.0, Color32::from_rgb(24, 52, 40));
                look.icon(
                    p,
                    pos2(r.left() + 22.0, r.center().y),
                    17.0,
                    Icon::Done,
                    GREEN,
                );
                line(
                    p,
                    pos2(r.left() + 40.0, r.center().y),
                    Align2::LEFT_CENTER,
                    "Your followers were told you're live",
                    look.strong(14.0),
                    WHITE,
                    wide - 50.0,
                );
            }
            return;
        }
        if self.repost.done {
            return;
        }
        let show_at = self.repost.show_at.unwrap_or(now);
        if now < show_at {
            ui.ctx().request_repaint_after(show_at - now);
            return;
        }
        let g = ui.painter().layout(
            "In the TikTok app on your phone, tap the share arrow, then Repost. Your followers get a notification.".to_owned(),
            look.text(14.0),
            Color32::from_rgb(208, 200, 232),
            wide - 28.0,
        );
        let (r, _) = ui.allocate_exact_size(vec2(wide, g.size().y + 100.0), egui::Sense::hover());
        let p = ui.painter();
        p.rect_filled(r, 16.0, violet);
        let y = r.top() + 24.0;
        look.icon(p, pos2(r.left() + 24.0, y), 20.0, Icon::Bell, VIOLET);
        line(
            p,
            pos2(r.left() + 42.0, y),
            Align2::LEFT_CENTER,
            "Repost your LIVE",
            look.strong(16.0),
            WHITE,
            wide - 90.0,
        );
        p.galley(pos2(r.left() + 14.0, r.top() + 42.0), g, WHITE);
        let id = ui.scope_id();
        let clear = |text, icon| Button {
            text,
            icon,
            size: 14.0,
            fill: violet,
            ink: SOFT,
            radius: 10.0,
        };
        let shut = Rect::from_center_size(pos2(r.right() - 22.0, y), Vec2::splat(28.0));
        let hide = button(
            ui,
            p,
            &look,
            id.with("hide"),
            shut,
            clear("", Some(Icon::Close)),
        );
        if hide.on_hover_text("Hide for this LIVE").clicked() {
            self.repost.done = true;
        }
        let mins = self.settings.repost_delay_min.max(1);
        let words = format!("Remind me in {mins} min");
        let done = Button {
            text: "I reposted",
            icon: Some(Icon::Done),
            size: 14.0,
            fill: VIOLET,
            ink: Color32::from_rgb(33, 14, 70),
            radius: 11.0,
        };
        let w = button_width(p, &look, done.text, true, 14.0);
        let at = Rect::from_min_size(pos2(r.left() + 14.0, r.bottom() - 48.0), vec2(w, 36.0));
        if button(ui, p, &look, id.with("done"), at, done).clicked() {
            self.repost.done = true;
            self.repost.confirmed_at = Some(now);
        }
        let mut w = button_width(p, &look, &words, false, 14.0);
        let mut words = words;
        if w > wide - at.width() - 36.0 {
            words = "Later".into();
            w = button_width(p, &look, &words, false, 14.0);
        }
        let at = Rect::from_min_size(pos2(at.right() + 8.0, at.top()), vec2(w, 36.0));
        let later = Button {
            fill: mix(violet, WHITE, 0.10),
            radius: 11.0,
            ..clear(&words, None)
        };
        if button(ui, p, &look, id.with("later"), at, later).clicked() {
            self.repost.show_at = Some(now + Duration::from_secs(u64::from(mins) * 60));
        }
    }
}

/// Everything a chat row needs to draw itself.
pub(super) struct Rows<'a> {
    pub look: &'a Look,
    pub pictures: &'a Pictures,
    pub gifters: &'a HashMap<i64, (Viewer, u64)>,
    pub big: u32,
    pub k: f32,
    pub pad: f32,
}

impl Rows<'_> {
    /// One row of the chat.
    pub(super) fn row(
        &self,
        ui: &mut egui::Ui,
        kind: &mut Kind,
        at: &str,
    ) -> Option<MessageAction> {
        let mut action = None;
        match kind {
            Kind::Chat {
                viewer,
                text,
                mention,
                question,
                answered,
                new_here,
            } => self.chat(
                ui,
                viewer,
                text,
                at,
                *mention,
                *question && !*answered,
                *new_here,
                *answered,
                &mut action,
            ),
            Kind::Gift {
                viewer,
                gift,
                count,
                done,
                ..
            } => self.gift(ui, viewer, gift, *count, *done, at),
            Kind::Follow(v) => self.event(ui, v, "followed you", Icon::Follower, GREEN),
            Kind::Share(v) => self.event(ui, v, "shared your LIVE", Icon::Share, CYAN),
            Kind::Join(v) => self.note(ui, &format!("{} joined", v.display())),
            Kind::Like { viewer, count: 1 } => {
                self.note(ui, &format!("{} liked", viewer.display()))
            }
            Kind::Like { viewer, count } => {
                self.note(ui, &format!("{} sent {count} likes", viewer.display()));
            }
            Kind::Note(n) => self.note(ui, n),
        }
        action
    }

    fn space(&self, ui: &mut egui::Ui, h: f32) -> Rect {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), egui::Sense::hover());
        r.shrink2(vec2(self.pad, 0.0))
    }

    #[allow(clippy::too_many_arguments)]
    fn chat(
        &self,
        ui: &mut egui::Ui,
        viewer: &Viewer,
        text: &str,
        at: &str,
        mention: bool,
        asks: bool,
        new_here: bool,
        answered: bool,
        action: &mut Option<MessageAction>,
    ) {
        let (k, look) = (self.k, self.look);
        let side = 38.0 * k;
        let gutter = side + 10.0 * k;
        let end = if asks { 34.0 * k } else { 0.0 };
        let wide = (ui.available_width() - 2.0 * self.pad - gutter - end).max(40.0);
        let g = ui
            .painter()
            .layout(text.to_owned(), look.text(15.5 * k), WHITE, wide);
        let name = 17.0 * k;
        let card = mention || asks;
        let air = if card { 7.0 * k } else { 2.0 * k };
        let r = self.space(ui, (name + g.size().y + 1.0).max(side) + 2.0 * air);
        if card {
            let fill = if asks {
                mix(look.base, TEAL, 0.58)
            } else {
                Color32::from_rgb(56, 32, 46)
            };
            ui.painter()
                .rect_filled(r.expand2(vec2(self.pad * 0.6, 0.0)), 14.0 * k, fill);
        }
        let (x, y) = (r.left() + gutter, r.top() + air);
        let p = ui.painter();
        avatar(
            p,
            look,
            self.pictures,
            viewer,
            pos2(r.left() + side / 2.0, y + side / 2.0 + 1.0),
            side,
        );
        let time_width = if wide >= 160.0 * k { 64.0 * k } else { 0.0 };
        let who = line(
            p,
            pos2(x, y + name / 2.0),
            Align2::LEFT_CENTER,
            viewer.display(),
            look.strong(14.5 * k),
            WHITE,
            (wide - time_width).max(1.0) * 0.72,
        );
        if time_width > 0.0 {
            line(
                p,
                pos2(x + wide, y + name / 2.0),
                Align2::RIGHT_CENTER,
                at,
                look.text(11.0 * k),
                SUB,
                time_width,
            );
        }
        let mut bx = who.right() + 7.0 * k;
        let gifter = self.gifters.get(&viewer.id).is_some_and(|g| g.1 > 0);
        for (on, word, fill, ink) in [
            (
                viewer.moderator,
                "Mod",
                Color32::from_rgb(58, 47, 99),
                Color32::from_rgb(217, 200, 255),
            ),
            (gifter, "Gifter", Color32::from_rgb(74, 61, 27), GOLD),
            (
                new_here,
                "New here",
                Color32::from_rgb(29, 71, 53),
                Color32::from_rgb(138, 240, 191),
            ),
        ] {
            if on && bx < x + wide - time_width - 40.0 * k {
                bx += badge(p, look, pos2(bx, y + name / 2.0), k, word, fill, ink) + 5.0 * k;
            }
        }
        let at = pos2(x, y + name + 1.0);
        let hit = Rect::from_min_size(at, g.size());
        // Drag selects the words to copy; a click goes through to the dock.
        let sel = ui.interact(
            hit,
            ui.next_auto_id().with("text"),
            egui::Sense::click_and_drag(),
        );
        if sel.dragged() {
            *action = Some(MessageAction::Pause);
        }
        egui::Popup::context_menu(&sel)
            .frame(super::menu::frame())
            .show(|ui| {
                *action = Some(MessageAction::Pause);
                if let Some(chosen) = super::menu::message_menu(
                    ui,
                    viewer.display(),
                    !viewer.handle.is_empty(),
                    asks,
                    answered,
                ) {
                    *action = Some(chosen);
                }
            });
        let name_hit = ui.interact(who, ui.next_auto_id().with("sender"), egui::Sense::click());
        egui::Popup::context_menu(&name_hit)
            .frame(super::menu::frame())
            .show(|ui| {
                *action = Some(MessageAction::Pause);
                if let Some(chosen) = super::menu::message_menu(
                    ui,
                    viewer.display(),
                    !viewer.handle.is_empty(),
                    asks,
                    answered,
                ) {
                    *action = Some(chosen);
                }
            });
        egui::text_selection::LabelSelectionState::label_text_selection(
            ui,
            &sel,
            at,
            g,
            WHITE,
            egui::Stroke::NONE,
        );
        if asks {
            let c = pos2(r.right() - 11.0 * k, r.center().y);
            let hit = Rect::from_center_size(c, Vec2::splat(30.0 * k));
            let b = ui
                .interact(
                    hit,
                    ui.next_auto_id().with("answered"),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Mark as answered");
            b.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "Mark as answered")
            });
            if b.hovered() || b.has_focus() {
                ui.painter()
                    .rect_filled(hit, 9.0 * k, WHITE.gamma_multiply(0.14));
            }
            let icon = if b.hovered() { Icon::Done } else { Icon::Reply };
            look.icon(ui.painter(), c, 21.0 * k, icon, CYAN);
            if b.clicked() {
                *action = Some(MessageAction::Answer);
            }
        }
    }

    fn gift(
        &self,
        ui: &mut egui::Ui,
        viewer: &Viewer,
        gift: &GiftInfo,
        count: u32,
        done: bool,
        at: &str,
    ) {
        let (k, look) = (self.k, self.look);
        let worth = u64::from(gift.diamonds) * u64::from(count);
        let verb = if done { "sent" } else { "is sending" };
        let said = format!("{verb} {}", say_gift(gift, count));
        let from = if self.big > 0 {
            self.big
        } else {
            ChatSettings::default().big_gift
        };
        if worth >= u64::from(from) {
            let r = self.space(ui, 62.0 * k);
            let card = r.shrink2(vec2(0.0, 3.0 * k));
            let p = ui.painter();
            banner(
                p,
                card,
                10.0 * k,
                [
                    Color32::from_rgb(43, 29, 47),
                    Color32::from_rgb(34, 30, 48),
                    Color32::from_rgb(53, 33, 55),
                ],
            );
            p.rect_stroke(
                card,
                10.0 * k,
                egui::Stroke::new(1.0, Color32::from_rgb(110, 60, 96)),
                egui::StrokeKind::Inside,
            );
            let y = card.center().y;
            let portrait = pos2(card.left() + 25.0 * k, y);
            p.circle_filled(portrait, 21.2 * k, PINK);
            avatar(p, look, self.pictures, viewer, portrait, 40.0 * k);
            let x = card.left() + 53.0 * k;
            let has_time = card.width() > 300.0 * k;
            let right = card.right() - 5.0 * k;
            let artwork = if has_time {
                right - 61.0 * k
            } else {
                right - 18.0 * k
            };
            gift_picture(p, self.pictures, gift, pos2(artwork, y + 4.0 * k), 46.0 * k);
            let wide = (artwork - 20.0 * k - x).max(1.0);
            line(
                p,
                pos2(x, y - 11.0 * k),
                Align2::LEFT_CENTER,
                viewer.display(),
                look.strong(15.0 * k),
                WHITE,
                wide,
            );
            if has_time {
                line(
                    p,
                    pos2(right, y - 12.0 * k),
                    Align2::RIGHT_CENTER,
                    at,
                    look.text(11.0 * k),
                    SUB,
                    54.0 * k,
                );
            }
            chrome_icon(p, 3, pos2(x + 9.0 * k, y + 10.0 * k), 17.0 * k);
            line(
                p,
                pos2(x + 23.0 * k, y + 10.0 * k),
                Align2::LEFT_CENTER,
                &format!("{said} · {} diamonds", group(worth)),
                look.strong(13.5 * k),
                PINK,
                (wide - 22.0 * k).max(1.0),
            );
            return;
        }
        let r = self.space(ui, 38.0 * k);
        let p = ui.painter();
        let side = 36.0 * k;
        gift_picture(
            p,
            self.pictures,
            gift,
            pos2(r.left() + 17.0 * k, r.center().y),
            side,
        );
        gem(p, pos2(r.right() - 8.0 * k, r.center().y), 16.0 * k);
        let n = line(
            p,
            pos2(r.right() - 22.0 * k, r.center().y),
            Align2::RIGHT_CENTER,
            &compact(worth),
            look.strong(15.0 * k),
            GOLD,
            90.0 * k,
        );
        self.sentence(
            p,
            pos2(r.left() + 44.0 * k, r.center().y),
            viewer.display(),
            &said,
            SOFT,
            n.left() - 10.0 * k,
        );
    }

    fn event(&self, ui: &mut egui::Ui, viewer: &Viewer, what: &str, icon: Icon, ink: Color32) {
        let k = self.k;
        let r = self.space(ui, 36.0 * k);
        let p = ui.painter();
        avatar(
            p,
            self.look,
            self.pictures,
            viewer,
            pos2(r.left() + 17.0 * k, r.center().y),
            34.0 * k,
        );
        self.look.icon(
            p,
            pos2(r.right() - 11.0 * k, r.center().y),
            20.0 * k,
            icon,
            ink,
        );
        self.sentence(
            p,
            pos2(r.left() + 44.0 * k, r.center().y),
            viewer.display(),
            what,
            ink,
            r.right() - 30.0 * k,
        );
    }

    /// **name** did something, cut at `right`: the name gives way first, so what happened stays.
    fn sentence(&self, p: &Painter, at: Pos2, who: &str, what: &str, ink: Color32, right: f32) {
        let k = self.k;
        let w = p
            .layout_no_wrap(what.to_owned(), self.look.text(15.0 * k), ink)
            .size()
            .x;
        let wide = right - at.x;
        let name = (wide - w - 5.0 * k).max(wide * 0.4);
        let r = line(
            p,
            at,
            Align2::LEFT_CENTER,
            who,
            self.look.strong(15.0 * k),
            WHITE,
            name,
        );
        let x = r.right() + 5.0 * k;
        line(
            p,
            pos2(x, at.y),
            Align2::LEFT_CENTER,
            what,
            self.look.text(15.0 * k),
            ink,
            right - x,
        );
    }

    fn note(&self, ui: &mut egui::Ui, text: &str) {
        let g = ui.painter().layout(
            text.to_owned(),
            self.look.text(13.0 * self.k),
            Color32::from_rgb(150, 155, 168),
            (ui.available_width() - 2.0 * self.pad).max(40.0),
        );
        let r = self.space(ui, g.size().y);
        ui.painter().galley(r.min, g, WHITE);
    }
}

/// Zero to one, starting and stopping at rest.
fn smoother(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// The TikTok colours as a thin line under a number.
fn tiktok_bar(p: &Painter, at: Pos2, width: f32, thick: f32) {
    let r = Rect::from_min_size(at, vec2(width.max(8.0), thick));
    p.rect_filled(r, thick / 2.0, PINK);
    let half = r.with_max_x(r.center().x);
    p.rect_filled(half, thick / 2.0, CYAN);
}

/// Pink light from the top left, teal from the top right, over the dock's own colour.
fn backdrop(p: &Painter, look: &Look, rect: Rect) {
    let (w, base) = (rect.width(), look.base);
    let glow =
        |x: f32, y: f32, rx: f32, ry: f32| (1.0 - (x / rx).hypot(y / ry) / 0.75).clamp(0.0, 1.0);
    wash(p, rect, 14, 10, |u, v| {
        let (x, y) = (u * w, v * rect.height());
        let pink = mix(
            base,
            Color32::from_rgb(84, 24, 56),
            glow(x, y, 0.92 * w, 260.0),
        );
        let both = mix(
            pink,
            Color32::from_rgb(14, 74, 82),
            glow(w - x, y - 14.0, 0.92 * w, 280.0),
        );
        // Gone by the bottom, so the graph stands on the dock itself.
        mix(both, base, ((v - 0.5) / 0.5).max(0.0).powf(1.4))
    });
}

/// A curve through every point that never swings past them.
fn smooth(points: &[Pos2]) -> Vec<Pos2> {
    let mut out = Vec::with_capacity(points.len() * 6);
    let slope = |a: Pos2, b: Pos2| (b.y - a.y) / (b.x - a.x).max(0.01);
    let tangent = |i: usize| {
        if i == 0 || i + 1 == points.len() {
            return 0.0;
        }
        let (a, b) = (
            slope(points[i - 1], points[i]),
            slope(points[i], points[i + 1]),
        );
        if a * b <= 0.0 {
            0.0
        } else {
            2.0 * a * b / (a + b)
        }
    };
    for (i, w) in points.windows(2).enumerate() {
        let (a, b, dx) = (w[0], w[1], w[1].x - w[0].x);
        let (ta, tb) = (tangent(i) * dx, tangent(i + 1) * dx);
        let n = ((dx / 5.0).ceil() as usize).clamp(1, 24);
        for j in 0..n {
            let t = j as f32 / n as f32;
            let (t2, t3) = (t * t, t * t * t);
            let y = a.y * (2.0 * t3 - 3.0 * t2 + 1.0)
                + ta * (t3 - 2.0 * t2 + t)
                + b.y * (3.0 * t2 - 2.0 * t3)
                + tb * (t3 - t2);
            out.push(pos2(a.x + dx * t, y));
        }
    }
    out.extend(points.last());
    out
}

/// Hearts drifting up the right side of the chat, one for each burst of likes.
fn hearts(ui: &egui::Ui, look: &Look, feed: Rect, view: &mut View) {
    const LIFE: f32 = 3.2;
    view.hearts
        .retain(|h| h.born.elapsed().as_secs_f32() < LIFE);
    if view.hearts.is_empty() {
        return;
    }
    let p = ui.painter().with_clip_rect(feed.intersect(ui.clip_rect()));
    for h in &view.hearts {
        let t = h.born.elapsed().as_secs_f32() / LIFE;
        let up = 1.0 - (1.0 - t).powi(2);
        let sway = (t * 5.0 + h.seed * 6.3).sin() * 11.0;
        let at = pos2(
            feed.right() - 34.0 - 34.0 * h.seed + sway,
            feed.bottom() - 18.0 - up * (feed.height() * 0.55).min(220.0),
        );
        let mut q = p.clone();
        q.multiply_opacity(smoother(t * 7.0) * (1.0 - smoother((t - 0.45) / 0.55)));
        let ink = [PINK, Color32::from_rgb(255, 143, 176), CYAN][(h.seed * 2.99) as usize];
        // Whole points: every other size is one more letter in the font atlas, on every frame.
        let side = ((17.0 + 13.0 * h.seed) * (0.6 + 0.4 * smoother(t * 5.0))).round();
        look.icon(&q, at, side, Icon::Heart, ink);
    }
    // Slow enough that half the screen's rate is as smooth.
    ui.ctx().request_repaint_after(Duration::from_millis(16));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_top_only_takes_what_the_dock_can_spare() {
        for height in [180.0, 300.0, 440.0, 520.0, 700.0, 900.0, 1400.0] {
            for width in [220.0, 340.0, 470.0, 900.0] {
                let level = level_for(height);
                let plan = Plan::new(level, width, 1.0, 3, level != Level::Line);
                assert!(
                    plan.height < height * 0.75,
                    "{width}x{height}: {}",
                    plan.height
                );
            }
        }
    }

    #[test]
    fn the_graph_line_goes_through_its_points_and_never_past_them() {
        let points: Vec<Pos2> = [5.0, 5.0, 40.0, 38.0, 12.0, 60.0]
            .iter()
            .enumerate()
            .map(|(i, y)| pos2(i as f32 * 20.0, *y))
            .collect();
        let line = smooth(&points);
        assert!(line.iter().all(|p| (4.99..=60.01).contains(&p.y)));
        assert!(points
            .iter()
            .all(|p| line.iter().any(|l| l.distance(*p) < 0.01)));
        assert!(line.windows(2).all(|w| w[1].x > w[0].x));
    }
}

//! The TikTok LIVE Chat dock: the room's chat with gifts, follows and shares mixed in, above a
//! row of live numbers (viewers, likes, follows, shares, diamonds) and a viewer graph.

use std::collections::{HashMap, VecDeque};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use egui::{Color32, RichText};
use serde::{Deserialize, Serialize};

use super::{Event, GiftInfo, LiveRoom, Viewer};

/// Diamonds the streamer receives per US dollar is not published; creators commonly see about half
/// a cent per diamond. Shown only as a rough "≈" figure, and can be turned off.
pub const USD_PER_DIAMOND: f64 = 0.005;
const FEED_MAX: usize = 400;
/// Viewer samples kept for the graph (one every 10 s = 1 hour).
const GRAPH_MAX: usize = 360;
/// Gift pictures kept as textures, and failed URLs remembered, before the oldest is evicted.
const TEXTURES_MAX: usize = 256;
const FAILED_MAX: usize = 512;
/// Gift-image downloads running at once.
const DOWNLOADS_MAX: usize = 4;
/// A gift picture is a small sticker; anything larger is not worth decoding on the chat runtime.
const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;
/// Rows are laid out a little beyond the viewport so fast wheel scrolling doesn't expose blank space
/// before the next frame catches up.
const FEED_OVERSCAN: f32 = 160.0;
/// Hard stop for a pathological viewport: a normal dock shows far fewer rows than this. When hit, the
/// rest of the viewport is left as spacer space rather than laying out an unbounded window.
const FEED_WINDOW_MAX: usize = 256;

/// What the dock remembers between runs.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatSettings {
    /// Account to watch; empty = the account signed in to the TikTok LIVE dock.
    pub username: String,
    /// Which part of the feed is shown.
    pub tab: Tab,
    /// The Activity tab also lists joins / likes.
    pub show_joins: bool,
    pub show_likes: bool,
    /// Show "≈ $" next to diamond values.
    pub show_usd: bool,
    /// US dollars per diamond for that figure (creators commonly see about half a cent).
    pub usd_per_diamond: f64,
    /// Size of the number tiles and of the chat (1.0 = medium).
    pub tile_scale: f32,
    pub text_scale: f32,
    /// Remind to Repost the LIVE in the TikTok app (the only way to push-notify followers).
    pub repost_reminder: bool,
    /// Minutes before "Remind me later" shows the card again.
    pub repost_delay_min: u32,
}

impl Default for ChatSettings {
    fn default() -> Self {
        Self {
            username: String::new(),
            tab: Tab::All,
            show_joins: false,
            show_likes: false,
            show_usd: true,
            usd_per_diamond: USD_PER_DIAMOND,
            tile_scale: 1.0,
            text_scale: 1.0,
            repost_reminder: true,
            repost_delay_min: 10,
        }
    }
}

/// Where the repost reminder is for the current LIVE.
#[derive(Default)]
struct Repost {
    /// The LIVE (its `live_since`) this belongs to; a new LIVE starts it afresh.
    session: Option<Instant>,
    done: bool,
    show_at: Option<Instant>,
    /// Briefly confirm after "I reposted".
    confirmed_at: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Tab {
    #[default]
    All,
    Chat,
    Gifts,
    Activity,
}

/// The size steps offered in the right-click menu.
const SIZES: [(&str, f32); 4] = [("S", 0.85), ("M", 1.0), ("L", 1.2), ("XL", 1.45)];

enum Kind {
    Chat {
        viewer: Viewer,
        text: String,
        mention: bool,
    },
    Gift {
        viewer: Viewer,
        gift: GiftInfo,
        count: u32,
        done: bool,
        key: (i64, u64),
    },
    Follow(Viewer),
    Share(Viewer),
    Join(Viewer),
    Like {
        viewer: Viewer,
        count: u32,
    },
    Note(String),
}

struct Item {
    kind: Kind,
    /// When it arrived, for its fade-in.
    born: Instant,
    /// Height measured when this row was last laid out. Rows in the window refresh it every frame;
    /// rows outside it use the last value (or an estimate) instead of being laid out.
    height: Option<f32>,
}

#[derive(Default)]
struct Stats {
    viewers: u64,
    peak: u64,
    likes: u64,
    follows: u32,
    shares: u32,
    diamonds: u64,
    gifts: u32,
    /// Diamonds per viewer id, for the top gifter.
    gifters: HashMap<i64, (String, u64)>,
}

/// Whether the current tab shows this kind of item.
fn shows(settings: &ChatSettings, kind: &Kind) -> bool {
    match (settings.tab, kind) {
        (_, Kind::Note(_)) => true,
        (Tab::All, Kind::Join(_)) => settings.show_joins,
        (Tab::All, Kind::Like { .. }) => settings.show_likes,
        (Tab::All, _) => true,
        (Tab::Chat, Kind::Chat { .. }) => true,
        (Tab::Gifts, Kind::Gift { .. }) => true,
        (Tab::Activity, Kind::Follow(_) | Kind::Share(_)) => true,
        (Tab::Activity, Kind::Join(_)) => settings.show_joins,
        (Tab::Activity, Kind::Like { .. }) => settings.show_likes,
        _ => false,
    }
}

/// What the visible-index cache was built from. Chat items are only added or removed by a push/clear,
/// and visibility itself only depends on the tab and the two Activity filters.
#[derive(Clone, Copy, PartialEq, Eq)]
struct VisibleStamp {
    feed_rev: u64,
    tab: Tab,
    show_joins: bool,
    show_likes: bool,
}

/// Indices into `feed` (oldest first) that the current tab shows. Rebuilt only when the feed or the
/// filters change, instead of every frame while the dock is open.
#[derive(Default)]
struct VisibleFeed {
    stamp: Option<VisibleStamp>,
    indices: Vec<usize>,
}

impl VisibleFeed {
    fn refresh(&mut self, feed: &VecDeque<Item>, settings: &ChatSettings, feed_rev: u64) {
        let stamp = VisibleStamp {
            feed_rev,
            tab: settings.tab,
            show_joins: settings.show_joins,
            show_likes: settings.show_likes,
        };
        if self.stamp == Some(stamp) {
            return;
        }
        self.indices.clear();
        self.indices.reserve(feed.len());
        for (i, item) in feed.iter().enumerate() {
            if shows(settings, &item.kind) {
                self.indices.push(i);
            }
        }
        self.stamp = Some(stamp);
    }
}

/// What the number-tile text was built from. Numbers only change on events; the graph revision
/// changes when a viewer sample is added.
#[derive(Clone, Copy, PartialEq)]
struct TileKey {
    viewers: u64,
    peak: u64,
    likes: u64,
    follows: u32,
    shares: u32,
    diamonds: u64,
    gifts: u32,
    show_usd: bool,
    usd_bits: u64,
    graph_rev: u64,
}

/// Formatted number-tile labels, rebuilt only when their numbers/settings change.
#[derive(Default)]
struct TileText {
    key: Option<TileKey>,
    watching: String,
    /// Prefix of the trend line (symbol, change and "in 5 min ·") and whether it is up.
    trend: Option<(String, bool)>,
    peak: String,
    diamonds: String,
    usd: Option<String>,
    gifts: String,
    likes: String,
    follows: String,
    shares: String,
    top_gifter: Option<String>,
}

impl TileText {
    fn refresh(
        &mut self,
        stats: &Stats,
        settings: &ChatSettings,
        graph: &VecDeque<u64>,
        graph_rev: u64,
    ) {
        let key = TileKey {
            viewers: stats.viewers,
            peak: stats.peak,
            likes: stats.likes,
            follows: stats.follows,
            shares: stats.shares,
            diamonds: stats.diamonds,
            gifts: stats.gifts,
            show_usd: settings.show_usd,
            usd_bits: settings.usd_per_diamond.to_bits(),
            graph_rev,
        };
        if self.key == Some(key) {
            return;
        }
        self.key = Some(key);
        self.watching = group(stats.viewers);
        self.peak = format!("peak {}", group(stats.peak));
        self.diamonds = group(stats.diamonds);
        self.usd = (settings.show_usd && stats.diamonds > 0).then(|| {
            format!(
                "≈ ${:.2} USD",
                stats.diamonds as f64 * settings.usd_per_diamond
            )
        });
        self.gifts = format!("{} gifts", stats.gifts);
        self.likes = format!("❤ {}", compact(stats.likes));
        self.follows = format!("➕ {}", stats.follows);
        self.shares = format!("↗ {}", stats.shares);
        self.top_gifter = stats
            .gifters
            .values()
            .max_by_key(|(_, d)| *d)
            .map(|(name, _)| format!("👑 {name}"));
        let trend = graph
            .len()
            .checked_sub(31)
            .map(|i| graph[i])
            .or(graph.front().copied())
            .map(|then| stats.viewers as i64 - then as i64);
        self.trend = trend.filter(|d| *d != 0).map(|d| {
            (
                format!("{} {} in 5 min · ", if d > 0 { "▲" } else { "▼" }, d.abs()),
                d > 0,
            )
        });
    }
}

#[derive(PartialEq)]
enum State {
    Off,
    Waiting,
    Connecting,
    Live,
    Retrying(u32, Instant),
    Problem(String),
}

/// Gift pictures, fetched once per URL and kept as textures. Both the loaded pictures and the
/// remembered failures are capped, so a long LIVE with many gift images can't grow memory forever.
struct Pictures {
    textures: HashMap<String, Option<egui::TextureHandle>>,
    /// Insertion order of `textures`, oldest first, for eviction.
    order: VecDeque<String>,
    failed: std::collections::HashSet<String>,
    /// Insertion order of `failed`, oldest first, for eviction.
    failed_order: VecDeque<String>,
    tx: mpsc::Sender<(String, Option<egui::ColorImage>)>,
    rx: mpsc::Receiver<(String, Option<egui::ColorImage>)>,
    http: reqwest::Client,
    /// At most a few gift images are fetched and decoded at once.
    downloads: Arc<tokio::sync::Semaphore>,
}

impl Pictures {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            textures: HashMap::new(),
            order: VecDeque::new(),
            failed: Default::default(),
            failed_order: VecDeque::new(),
            tx,
            rx,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .connect_timeout(Duration::from_secs(5))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            downloads: Arc::new(tokio::sync::Semaphore::new(DOWNLOADS_MAX)),
        }
    }

    /// Forgets every picture and remembered failure (a new room shouldn't show the old gifts).
    fn clear(&mut self) {
        self.textures.clear();
        self.order.clear();
        self.failed.clear();
        self.failed_order.clear();
    }

    /// Starts tracking a URL, evicting the oldest picture when the cap is reached.
    fn remember(&mut self, url: &str) {
        if self.textures.contains_key(url) {
            return;
        }
        self.textures.insert(url.to_string(), None);
        self.order.push_back(url.to_string());
        while self.order.len() > TEXTURES_MAX {
            if let Some(old) = self.order.pop_front() {
                self.textures.remove(&old);
            }
        }
    }

    fn note_failed(&mut self, url: String) {
        if !self.failed.insert(url.clone()) {
            return;
        }
        self.failed_order.push_back(url);
        while self.failed_order.len() > FAILED_MAX {
            if let Some(old) = self.failed_order.pop_front() {
                self.failed.remove(&old);
            }
        }
    }

    /// Whether this URL still needs a download (not loaded and not already known to fail).
    fn needs(&self, url: &str) -> bool {
        !url.is_empty() && !self.textures.contains_key(url) && !self.failed.contains(url)
    }

    fn get(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Handle,
        url: &str,
    ) -> Option<egui::TextureHandle> {
        if url.is_empty() || self.failed.contains(url) {
            return None;
        }
        if let Some(t) = self.textures.get(url) {
            return t.clone();
        }
        self.remember(url);
        let (tx, http, url, ctx, downloads) = (
            self.tx.clone(),
            self.http.clone(),
            url.to_string(),
            ctx.clone(),
            self.downloads.clone(),
        );
        rt.spawn(async move {
            let Ok(_permit) = downloads.acquire_owned().await else {
                return;
            };
            let img = async {
                let resp = http.get(&url).send().await.ok()?;
                if resp
                    .content_length()
                    .is_some_and(|n| n > MAX_IMAGE_BYTES as u64)
                {
                    return None;
                }
                let bytes = resp.bytes().await.ok()?;
                if bytes.len() > MAX_IMAGE_BYTES {
                    return None;
                }
                // Decoding is CPU work; it must not run on the single chat/network runtime thread.
                tokio::task::spawn_blocking(move || {
                    let rgba = image::load_from_memory(&bytes)
                        .ok()?
                        .thumbnail(64, 64)
                        .to_rgba8();
                    Some(egui::ColorImage::from_rgba_unmultiplied(
                        [rgba.width() as usize, rgba.height() as usize],
                        rgba.as_raw(),
                    ))
                })
                .await
                .ok()
                .flatten()
            }
            .await;
            let _ = tx.send((url, img));
            ctx.request_repaint();
        });
        None
    }

    /// `Some(Some(tex))` loaded, `Some(None)` loading or failed, `None` never asked for.
    fn cached(&self, url: &str) -> Option<Option<egui::TextureHandle>> {
        self.textures.get(url).cloned()
    }

    fn failed(&self, url: &str) -> bool {
        url.is_empty() || self.failed.contains(url)
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok((url, img)) = self.rx.try_recv() {
            // Dropped while downloading (evicted, or the room was reset): don't bring it back.
            if !self.textures.contains_key(&url) {
                continue;
            }
            if img.is_none() {
                self.note_failed(url.clone());
            }
            let tex = img.map(|i| {
                ctx.load_texture(
                    format!("tiktok-gift:{url}"),
                    i,
                    egui::TextureOptions::LINEAR,
                )
            });
            self.textures.insert(url, tex);
        }
    }
}

pub struct LiveChat {
    pub settings: ChatSettings,
    rt: tokio::runtime::Handle,
    ctx: egui::Context,
    room: Option<LiveRoom>,
    watching: String,
    /// `@mention` to look for, lowercased once per connect instead of per chat line.
    mention: String,
    state: State,
    feed: VecDeque<Item>,
    /// Monotonic revision bumped whenever an item is pushed or the feed is cleared. Used to keep the
    /// visible-index cache valid without rescanning the feed every frame.
    feed_rev: u64,
    visible: VisibleFeed,
    /// Scratch buffer of row heights for the visible feed, reused every frame.
    row_heights: Vec<f32>,
    /// The width and text scale the stored row heights were measured with.
    feed_width: f32,
    feed_scale: f32,
    /// Whether the gift rows were measured with the ≈ $ text shown.
    feed_usd: bool,
    stats: Stats,
    graph: VecDeque<u64>,
    graph_rev: u64,
    last_sample: Instant,
    pictures: Pictures,
    /// Formatted number-tile labels, refreshed only when the numbers change.
    tile_text: TileText,
    /// Scratch buffer for the viewer sparkline, reused every frame.
    spark_pts: Vec<egui::Pos2>,
    /// When the room was joined, for the LIVE timer.
    live_since: Option<Instant>,
    /// Follow ease: the feed glides to the newest message (S-curve) unless the person scrolled up.
    follow: bool,
    shown_offset: f32,
    eased_target: f32,
    velocity: f32,
    last_frame: Instant,
    /// Messages that arrived while scrolled up.
    unseen: usize,
    /// Whether Ferrous Studio's Animations setting allows motion.
    pub animate: bool,
    repost: Repost,
}

impl LiveChat {
    pub fn new(ctx: egui::Context, rt: tokio::runtime::Handle, settings: ChatSettings) -> Self {
        let feed_usd = settings.show_usd;
        Self {
            settings,
            rt,
            ctx,
            room: None,
            watching: String::new(),
            mention: String::new(),
            state: State::Off,
            feed: VecDeque::new(),
            feed_rev: 0,
            visible: VisibleFeed::default(),
            row_heights: Vec::new(),
            feed_width: -1.0,
            feed_scale: -1.0,
            feed_usd,
            stats: Stats::default(),
            graph: VecDeque::new(),
            graph_rev: 0,
            last_sample: Instant::now(),
            pictures: Pictures::new(),
            tile_text: TileText::default(),
            spark_pts: Vec::new(),
            live_since: None,
            follow: true,
            shown_offset: 0.0,
            eased_target: 0.0,
            velocity: 0.0,
            last_frame: Instant::now(),
            unseen: 0,
            animate: true,
            repost: Repost::default(),
        }
    }

    pub fn is_connected(&self) -> bool {
        self.room.is_some()
    }

    /// Joined the room and receiving its events.
    pub fn is_live(&self) -> bool {
        self.state == State::Live
    }

    /// Starts watching `@user`'s room (a fresh session: counters start at zero).
    pub fn connect(&mut self, user: &str) {
        let user = user.trim().trim_start_matches('@').to_string();
        if user.is_empty() {
            return;
        }
        let ctx = self.ctx.clone();
        self.room = Some(LiveRoom::connect(
            &self.rt,
            &user,
            Arc::new(move || ctx.request_repaint()),
        ));
        self.feed.clear();
        self.feed_rev = self.feed_rev.wrapping_add(1);
        self.row_heights.clear();
        self.stats = Stats::default();
        self.graph.clear();
        self.graph_rev = self.graph_rev.wrapping_add(1);
        self.tile_text.key = None;
        self.pictures.clear();
        self.live_since = None;
        self.state = State::Connecting;
        self.mention = format!("@{}", user.to_ascii_lowercase());
        self.watching = user;
    }

    pub fn disconnect(&mut self) {
        self.room = None;
        self.state = State::Off;
        self.live_since = None;
        self.pictures.clear();
        self.mention.clear();
    }

    /// Once a frame: takes in new events (cheap when nothing arrived).
    pub fn poll(&mut self) {
        self.pictures.receive(&self.ctx);
        let Some(room) = &mut self.room else { return };
        let events: Vec<Event> = room.drain().collect();
        for e in events {
            self.apply(e);
        }
        if self.state == State::Live && self.last_sample.elapsed() >= Duration::from_secs(10) {
            self.last_sample = Instant::now();
            if self.graph.len() == GRAPH_MAX {
                self.graph.pop_front();
            }
            self.graph.push_back(self.stats.viewers);
            self.graph_rev = self.graph_rev.wrapping_add(1);
        }
    }

    fn push(&mut self, kind: Kind) {
        if self.feed.len() == FEED_MAX {
            self.feed.pop_front();
        }
        if !self.follow && shows(&self.settings, &kind) {
            self.unseen += 1;
        }
        self.feed.push_back(Item {
            kind,
            born: Instant::now(),
            height: None,
        });
        self.feed_rev = self.feed_rev.wrapping_add(1);
    }

    fn apply(&mut self, e: Event) {
        match e {
            Event::Connected { .. } => {
                self.state = State::Live;
                self.live_since.get_or_insert_with(Instant::now);
                self.push(Kind::Note(format!(
                    "Connected to @{}'s LIVE",
                    self.watching
                )));
            }
            Event::Waiting => {
                self.state = State::Waiting;
            }
            Event::Reconnecting {
                attempt,
                delay_secs,
            } => {
                self.state =
                    State::Retrying(attempt, Instant::now() + Duration::from_secs(delay_secs));
            }
            Event::Blocked(why) | Event::Error(why) => {
                self.state = State::Problem(why);
            }
            Event::LiveEnded => {
                self.state = State::Waiting;
                self.live_since = None;
                self.push(Kind::Note("TikTok ended the LIVE".into()));
            }
            Event::Chat { viewer, text } => {
                let mention =
                    !self.mention.is_empty() && text.to_ascii_lowercase().contains(&self.mention);
                self.push(Kind::Chat {
                    viewer,
                    text,
                    mention,
                });
            }
            Event::Gift {
                viewer,
                gift,
                count,
                streak_done,
                group_id,
            } => {
                let key = (viewer.id, group_id);
                if streak_done {
                    let value = u64::from(gift.diamonds) * u64::from(count);
                    self.stats.diamonds += value;
                    self.stats.gifts += count;
                    let entry = self
                        .stats
                        .gifters
                        .entry(viewer.id)
                        .or_insert_with(|| (viewer.display().to_string(), 0));
                    entry.1 += value;
                }
                // A running combo updates its own line instead of adding one per tap.
                let open = self
                    .feed
                    .iter_mut()
                    .rev()
                    .take(60)
                    .find_map(|i| match &i.kind {
                        Kind::Gift {
                            key: k,
                            done: false,
                            gift: g,
                            ..
                        } if *k == key && g.id == gift.id => Some(i),
                        _ => None,
                    });
                match open {
                    Some(item) => {
                        if let Kind::Gift {
                            count: c, done: d, ..
                        } = &mut item.kind
                        {
                            *c = count;
                            *d = streak_done;
                        }
                        // The line's text (count, combo suffix) changed, so its cached height is stale.
                        item.height = None;
                    }
                    None => self.push(Kind::Gift {
                        viewer,
                        gift,
                        count,
                        done: streak_done,
                        key,
                    }),
                }
            }
            Event::Like {
                viewer,
                count,
                room_total,
            } => {
                // TikTok sends the room's running total; count taps ourselves only when it doesn't.
                self.stats.likes = if room_total > 0 {
                    self.stats.likes.max(room_total)
                } else {
                    self.stats.likes + u64::from(count)
                };
                self.push(Kind::Like { viewer, count });
            }
            Event::Join { viewer } => self.push(Kind::Join(viewer)),
            Event::Follow { viewer } => {
                self.stats.follows += 1;
                self.push(Kind::Follow(viewer));
            }
            Event::Share { viewer } => {
                self.stats.shares += 1;
                self.push(Kind::Share(viewer));
            }
            Event::Viewers { now, .. } => {
                self.stats.viewers = now;
                self.stats.peak = self.stats.peak.max(now);
            }
        }
    }

    /// The dock. `account` is the account signed in to the TikTok LIVE dock, if any.
    pub fn ui(&mut self, ui: &mut egui::Ui, account: Option<&str>) {
        // Everything below is sized from the width it is given, so give it the width that is actually
        // visible: the dock can report more room than its clip edge shows (tiles, tabs and text ran
        // off the right side). A small right margin keeps rounded tiles off the border.
        let visible = ui.clip_rect().right() - ui.cursor().left() - 8.0;
        let width = ui.available_width().min(visible).max(120.0);
        // The dock's room is fixed by the window, not by what the content asks for, so the panel is built
        // inside exactly that rectangle: it follows the dock when it grows or shrinks (both ways), and
        // whatever doesn't fit is clipped at the dock's edge instead of spilling past it.
        let room = egui::Rect::from_min_size(
            ui.cursor().min,
            egui::vec2(width, ui.available_height().max(160.0)),
        );
        let mut inner = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(room)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        inner.set_clip_rect(room.intersect(ui.clip_rect()));
        inner.set_width(width);
        self.ui_inner(&mut inner, account);
        // Hand back the room that was used, so the card around the panel keeps its size.
        ui.allocate_rect(room, egui::Sense::hover());
    }

    fn ui_inner(&mut self, ui: &mut egui::Ui, account: Option<&str>) {
        let whole = ui.available_rect_before_wrap();
        let bg = ui.interact(
            whole,
            ui.scope_id().with("tiktok-chat-bg"),
            egui::Sense::click(),
        );
        ui.spacing_mut().item_spacing.y = 8.0;
        self.header_ui(ui, account);
        self.repost_ui(ui);
        let tiles_top = ui.cursor().top();
        self.tiles_ui(ui);
        let tiles = egui::Rect::from_min_max(
            egui::pos2(whole.left(), tiles_top),
            egui::pos2(whole.right(), ui.cursor().top()),
        );
        self.tabs_ui(ui);
        let feed_top = ui.cursor().top();
        self.feed_ui(ui);
        let feed = egui::Rect::from_min_max(egui::pos2(whole.left(), feed_top), whole.max);

        // Ctrl + wheel over the tiles or the chat resizes that part.
        let (zoom, pointer) = ui.input(|i| (i.zoom_delta(), i.pointer.hover_pos()));
        if zoom != 1.0 {
            if let Some(p) = pointer {
                if tiles.contains(p) {
                    self.settings.tile_scale = (self.settings.tile_scale * zoom).clamp(0.7, 1.8);
                } else if feed.contains(p) {
                    self.settings.text_scale = (self.settings.text_scale * zoom).clamp(0.7, 1.8);
                }
            }
        }
        let on_tiles = pointer.is_some_and(|p| tiles.contains(p));
        bg.context_menu(|ui| self.menu_ui(ui, on_tiles));
    }

    fn menu_ui(&mut self, ui: &mut egui::Ui, tiles_first: bool) {
        let st = &mut self.settings;
        let row = |ui: &mut egui::Ui, label: &str, value: &mut f32| {
            ui.label(RichText::new(label).small().weak());
            ui.horizontal(|ui| {
                for (name, v) in SIZES {
                    let on = (*value - v).abs() < 0.04;
                    if ui
                        .add(
                            egui::Button::new(RichText::new(name).size(11.0 * v.sqrt()))
                                .selected(on)
                                .min_size(egui::vec2(34.0, 24.0)),
                        )
                        .clicked()
                    {
                        *value = v;
                    }
                }
            });
        };
        if tiles_first {
            row(ui, "▦ Number tiles", &mut st.tile_scale);
            row(ui, "💬 Chat text", &mut st.text_scale);
        } else {
            row(ui, "💬 Chat text", &mut st.text_scale);
            row(ui, "▦ Number tiles", &mut st.tile_scale);
        }
        ui.label(
            RichText::new("Ctrl + scroll over either to fine-tune")
                .small()
                .weak(),
        );
        if ui.button("⟲ Reset sizes").clicked() {
            st.tile_scale = 1.0;
            st.text_scale = 1.0;
        }
        ui.separator();
        ui.checkbox(&mut st.show_joins, "Show joins");
        ui.checkbox(&mut st.show_likes, "Show likes");
        ui.checkbox(&mut st.show_usd, "Show ≈ $ values");
        ui.checkbox(&mut st.repost_reminder, "Remind me to Repost my LIVE").on_hover_text("Reposting (TikTok app → share arrow → Repost) is what push-notifies your followers.");
        if st.repost_reminder {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Remind again after").small());
                for m in [5u32, 10, 15, 30] {
                    if ui
                        .selectable_label(st.repost_delay_min == m, format!("{m} min"))
                        .clicked()
                    {
                        st.repost_delay_min = m;
                    }
                }
            });
        }
        if st.show_usd {
            ui.horizontal(|ui| {
                ui.label(RichText::new("$ per diamond").small());
                ui.add(egui::DragValue::new(&mut st.usd_per_diamond).range(0.0..=0.05).speed(0.0001).max_decimals(4))
                    .on_hover_text("TikTok doesn't publish the rate. About $0.005 is commonly reported; use your own from your TikTok earnings.");
            });
        }
        if self.room.is_some() && ui.button("Disconnect").clicked() {
            self.disconnect();
            ui.close();
        }
    }

    fn header_ui(&mut self, ui: &mut egui::Ui, account: Option<&str>) {
        let default_user = if self.settings.username.trim().is_empty() {
            account.unwrap_or("").to_string()
        } else {
            self.settings.username.clone()
        };
        ui.horizontal(|ui| match &self.state {
            State::Off => {
                ui.label("@");
                let hint = account
                    .map(|a| format!("{a} (signed in)"))
                    .unwrap_or_else(|| "tiktok handle".into());
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.username)
                        .hint_text(hint)
                        .desired_width(140.0),
                );
                if ui
                    .add_enabled(
                        !default_user.trim().is_empty(),
                        egui::Button::new("Connect").corner_radius(99),
                    )
                    .clicked()
                {
                    self.connect(&default_user);
                }
            }
            state => {
                let (fill, text) = match state {
                    State::Live => (
                        RED,
                        format!(
                            "● LIVE {}",
                            self.live_since
                                .map(|t| clock(t.elapsed()))
                                .unwrap_or_default()
                        ),
                    ),
                    State::Waiting => (AMBER_DARK, "Waiting to go LIVE".to_string()),
                    State::Connecting => (AMBER_DARK, "Connecting…".to_string()),
                    State::Retrying(n, at) => (
                        AMBER_DARK,
                        format!(
                            "Reconnecting in {} s ({n})",
                            at.saturating_duration_since(Instant::now()).as_secs()
                        ),
                    ),
                    State::Problem(_) => (Color32::from_rgb(120, 30, 30), "Problem".to_string()),
                    State::Off => unreachable!(),
                };
                pill_label(ui, &text, fill, Color32::WHITE);
                ui.label(RichText::new(format!("@{}", self.watching)).strong());
                if let State::Problem(why) = state {
                    ui.label(
                        RichText::new(why)
                            .small()
                            .color(Color32::from_rgb(240, 130, 130)),
                    );
                }
                ui.ctx().request_repaint_after(Duration::from_secs(1));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new("⏏")
                                .corner_radius(99)
                                .min_size(egui::vec2(26.0, 26.0)),
                        )
                        .on_hover_text("Disconnect")
                        .clicked()
                    {
                        self.disconnect();
                    }
                });
            }
        });
    }

    fn tiles_ui(&mut self, ui: &mut egui::Ui) {
        let k = self.settings.tile_scale;
        self.tile_text
            .refresh(&self.stats, &self.settings, &self.graph, self.graph_rev);
        let t = &self.tile_text;
        let graph = &self.graph;
        let spark_pts = &mut self.spark_pts;
        let gap = 8.0;
        let w = ui.available_width();
        let left_w = ((w - gap) * 0.575).floor();
        let right_w = w - gap - left_w;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            tile(ui, left_w, TILE, "Watching now: viewers in your LIVE right now, with the 5-minute trend and the peak", |ui| {
                ui.label(RichText::new("👁 Watching now").size(11.0 * k).color(MUTED));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&t.watching).size(30.0 * k).strong().color(TEXT));
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0 * k), egui::Sense::hover());
                    sparkline(ui, rect, graph, spark_pts);
                });
                let mut line = egui::text::LayoutJob::default();
                if let Some((prefix, up)) = &t.trend {
                    let col = if *up { GREEN } else { Color32::from_rgb(240, 130, 130) };
                    line.append(prefix, 0.0, egui::TextFormat::simple(egui::FontId::proportional(11.0 * k), col));
                }
                line.append(&t.peak, 0.0, egui::TextFormat::simple(egui::FontId::proportional(11.0 * k), MUTED));
                ui.label(line);
            });
            tile(ui, right_w, GOLD_BG, "Diamonds: the value of gifts received this LIVE, with the estimated USD and the gift count", |ui| {
                ui.label(RichText::new("💎 Diamonds").size(11.0 * k).color(AMBER_DARK.gamma_multiply(1.6)));
                ui.label(RichText::new(&t.diamonds).size(24.0 * k).strong().color(GOLD));
                if let Some(usd) = &t.usd {
                    ui.label(RichText::new(usd).size(14.0 * k).strong().color(TEXT));
                }
                ui.label(RichText::new(&t.gifts).size(11.0 * k).color(MUTED));
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            chip(
                ui,
                &t.likes,
                k,
                "Likes: hearts tapped on your LIVE this session",
            );
            chip(ui, &t.follows, k, "New followers gained during this LIVE");
            chip(ui, &t.shares, k, "Shares: times viewers shared your LIVE");
            if let Some(top) = &t.top_gifter {
                chip(
                    ui,
                    top,
                    k,
                    "Top gifter: the viewer who has sent the most diamonds this LIVE",
                );
            }
        });
    }

    /// The "Repost your LIVE" reminder. Reposting is a TikTok app feature that push-notifies followers and
    /// has no API, so this just walks the person through it once per LIVE.
    fn repost_ui(&mut self, ui: &mut egui::Ui) {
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
        if let Some(at) = self.repost.confirmed_at {
            if at.elapsed() < Duration::from_secs(6) {
                egui::Frame::new()
                    .fill(Color32::from_rgb(22, 48, 31))
                    .corner_radius(10)
                    .inner_margin(egui::Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new("✔ Reposted. The reminder stays hidden for this LIVE.")
                                .small()
                                .color(Color32::from_rgb(191, 233, 199)),
                        );
                    });
                ui.ctx().request_repaint_after(Duration::from_secs(1));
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
        let mut done = false;
        let mut later = false;
        let mut dismiss = false;
        egui::Frame::new().fill(Color32::from_rgb(42, 23, 69)).stroke(egui::Stroke::new(1.0, Color32::from_rgb(139, 79, 196))).corner_radius(10).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("🔔 Repost your LIVE").strong().color(Color32::WHITE));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("✕").on_hover_text("Hide for this LIVE").clicked() {
                        dismiss = true;
                    }
                });
            });
            ui.label(RichText::new("Reposting sends your followers a push notification. TikTok only lets you do it in its app on your phone.").small().color(Color32::from_rgb(201, 184, 220)));
            ui.add_space(2.0);
            for (n, t) in [("1", "Tap the share arrow, bottom right"), ("2", "Tap Repost (the yellow button)")] {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(n).small().strong().color(Color32::WHITE).background_color(Color32::from_rgb(122, 47, 181)));
                    ui.label(RichText::new(t).small().color(TEXT));
                });
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if ui.add(egui::Button::new(RichText::new("✔ I reposted").color(Color32::WHITE)).fill(Color32::from_rgb(122, 47, 181)).corner_radius(99)).clicked() {
                    done = true;
                }
                if ui.add(egui::Button::new(format!("Remind me in {} min", self.settings.repost_delay_min.max(1))).corner_radius(99)).clicked() {
                    later = true;
                }
            });
        });
        if done {
            self.repost.done = true;
            self.repost.confirmed_at = Some(now);
        } else if dismiss {
            self.repost.done = true;
        } else if later {
            self.repost.show_at = Some(
                now + Duration::from_secs(u64::from(self.settings.repost_delay_min.max(1)) * 60),
            );
        }
    }

    fn tabs_ui(&mut self, ui: &mut egui::Ui) {
        let gifts = self
            .feed
            .iter()
            .filter(|i| matches!(i.kind, Kind::Gift { .. }))
            .count();
        let accent = ui.visuals().selection.bg_fill;
        egui::Frame::new()
            .fill(TILE)
            .corner_radius(10)
            .inner_margin(egui::Margin::same(3))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let w = (ui.available_width() - 3.0 * 4.0) / 4.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (tab, name) in [
                        (Tab::All, "All".to_string()),
                        (Tab::Chat, "Chat".into()),
                        (
                            Tab::Gifts,
                            if gifts > 0 {
                                format!("Gifts {gifts}")
                            } else {
                                "Gifts".into()
                            },
                        ),
                        (Tab::Activity, "Activity".into()),
                    ] {
                        let on = self.settings.tab == tab;
                        let b = egui::Button::new(RichText::new(name).size(12.0).color(if on {
                            Color32::WHITE
                        } else {
                            MUTED
                        }))
                        .fill(if on { accent } else { Color32::TRANSPARENT })
                        .stroke(egui::Stroke::NONE)
                        .corner_radius(8)
                        .min_size(egui::vec2(w, 24.0));
                        if ui.add(b).clicked() && !on {
                            self.settings.tab = tab;
                            self.follow = true;
                            self.unseen = 0;
                        }
                    }
                });
            });
    }

    fn feed_ui(&mut self, ui: &mut egui::Ui) {
        self.visible
            .refresh(&self.feed, &self.settings, self.feed_rev);
        if self.feed.len() < 2
            && self
                .visible
                .indices
                .iter()
                .all(|&i| matches!(self.feed[i].kind, Kind::Note(_)))
        {
            ui.label(RichText::new(match self.state {
                State::Off => "Connect to see your LIVE's chat, gifts and follows here. It connects by itself when you go live on TikTok from Ferrous Studio.",
                _ => "Nothing yet: chat, gifts and follows appear here as they happen.",
            }).small().weak());
            return;
        }
        let ctx = ui.ctx().clone();
        // Fill the newest gift pictures first, a few per frame. Requesting every URL in a 400-item
        // feed at once queued hundreds of download tasks on the single chat runtime.
        let mut budget = 8;
        for &i in self.visible.indices.iter().rev() {
            if budget == 0 {
                break;
            }
            if let Kind::Gift { gift, .. } = &self.feed[i].kind {
                if self.pictures.needs(&gift.image_url) {
                    self.pictures.get(&ctx, &self.rt, &gift.image_url);
                    budget -= 1;
                }
            }
        }
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.05);
        self.last_frame = now;
        let k = self.settings.text_scale;
        let animate = self.animate;
        let width = ui.available_width();

        // Row heights depend on the available width, the text scale and whether the gift lines show
        // their USD value. When any of those change, let the rendered window re-measure everything.
        if (self.feed_width - width).abs() > 0.5
            || (self.feed_scale - k).abs() > 0.001
            || self.feed_usd != self.settings.show_usd
        {
            self.feed_width = width;
            self.feed_scale = k;
            self.feed_usd = self.settings.show_usd;
            for item in &mut self.feed {
                item.height = None;
            }
        }

        // Only rows outside the viewport use these estimates; the rendered window replaces them with
        // measured heights, so the scrollbar settles after those rows have been seen once.
        self.row_heights.clear();
        self.row_heights.reserve(self.visible.indices.len());
        for &i in &self.visible.indices {
            let item = &self.feed[i];
            self.row_heights.push(
                item.height
                    .unwrap_or_else(|| estimate_row_height(&item.kind, k, width)),
            );
        }

        let feed_rect = ui.available_rect_before_wrap();
        let mut area = egui::ScrollArea::vertical()
            .id_salt("tiktok-feed")
            .auto_shrink([false, false])
            .max_height(ui.available_height().max(96.0));
        if self.follow {
            area = area.vertical_scroll_offset(self.shown_offset);
        }
        let spacing = 6.0 * k;
        let visible = &self.visible.indices;
        let heights = &self.row_heights;
        let pictures = &self.pictures;
        let settings = &self.settings;
        let feed = &mut self.feed;
        // Only the rows around the viewport are laid out; rows above and below it become spacers
        // sized from cached/measured heights (or a rough estimate the first time). That keeps the
        // per-frame cost flat instead of laying out all 400 rows, while the content size still
        // covers every message so the scrollbar can reach them all.
        let out = area.show_viewport(ui, |ui, viewport| {
            scale_fonts(ui, k);
            ui.spacing_mut().item_spacing.y = spacing;
            let (first, last, above) =
                feed_window(heights, spacing, viewport.y_range(), FEED_OVERSCAN);
            let last = last.min(first.saturating_add(FEED_WINDOW_MAX));
            if above > 0.0 {
                ui.add_space(above);
            }
            let view = ui.clip_rect();
            for &i in &visible[first..last] {
                // Fade in as it arrives, and fade out at the top edge instead of being cut.
                let born = if animate {
                    ease((now - feed[i].born).as_secs_f32() / 0.5)
                } else {
                    1.0
                };
                let top = ui.cursor().top();
                let edge = ((top - view.top() + 12.0) / 48.0).clamp(0.0, 1.0);
                let row = ui.scope(|ui| {
                    ui.multiply_opacity(born * (0.15 + 0.85 * ease(edge)));
                    LiveChat::item_ui(pictures, settings, ui, &feed[i].kind, k);
                });
                feed[i].height = Some(row.response.rect.height());
                if born < 1.0 {
                    ui.ctx().request_repaint();
                }
            }
            // Account for the rows outside the window so the scrollbar still reaches every message.
            let total = stack_height(heights, spacing);
            let below = (total - row_top(heights, spacing, last)).max(0.0);
            if below > 0.0 {
                ui.add_space(below);
            }
        });
        let max = (out.content_size.y - out.inner_rect.height()).max(0.0);
        // Following the newest message: glide there on an S-curve (an eased target, then a damped
        // spring), so arrivals never jump. Scrolling up stops it; scrolling back to the end resumes.
        if self.follow {
            if (out.state.clamped_offset().y - self.shown_offset).abs() > 1.5
                && out.state.clamped_offset().y < max - 4.0
            {
                self.follow = false;
            }
        } else if out.state.clamped_offset().y >= max - 4.0 {
            self.follow = true;
            self.unseen = 0;
            self.shown_offset = out.state.clamped_offset().y;
            self.eased_target = self.shown_offset;
        }
        if self.follow {
            if self.animate {
                self.eased_target += (max - self.eased_target) * (1.0 - (-dt * 9.0).exp());
                let (stiff, damp) = (60.0_f32, 2.0 * 60.0_f32.sqrt());
                self.velocity +=
                    (stiff * (self.eased_target - self.shown_offset) - damp * self.velocity) * dt;
                self.shown_offset += self.velocity * dt;
                if (max - self.shown_offset).abs() > 0.3 || self.velocity.abs() > 0.3 {
                    ui.ctx().request_repaint();
                } else {
                    self.shown_offset = max;
                    self.velocity = 0.0;
                }
            } else {
                self.shown_offset = max;
            }
        }
        if self.unseen > 0 {
            let pos = egui::pos2(feed_rect.center().x, feed_rect.bottom() - 18.0);
            let accent = ui.visuals().selection.bg_fill;
            let r = egui::Area::new(ui.scope_id().with("tiktok-unseen"))
                .fixed_pos(pos)
                .pivot(egui::Align2::CENTER_CENTER)
                .order(egui::Order::Foreground)
                .show(ui.ctx(), |ui| {
                    ui.add(
                        egui::Button::new(
                            RichText::new(format!("↓ {} new", self.unseen))
                                .color(Color32::WHITE)
                                .small(),
                        )
                        .fill(accent)
                        .corner_radius(99),
                    )
                });
            if r.inner.clicked() {
                self.follow = true;
                self.unseen = 0;
                self.shown_offset = out.state.clamped_offset().y;
                self.eased_target = self.shown_offset;
            }
        }
    }

    fn item_ui(
        pictures: &Pictures,
        settings: &ChatSettings,
        ui: &mut egui::Ui,
        kind: &Kind,
        k: f32,
    ) {
        match kind {
            Kind::Chat {
                viewer,
                text,
                mention,
            } => {
                let frame = egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(6, 3))
                    .corner_radius(8);
                let frame = if *mention { frame.fill(MENTION) } else { frame };
                frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        let col = if viewer.moderator {
                            MOD
                        } else {
                            name_color(viewer.id)
                        };
                        let mut name = String::new();
                        if viewer.moderator {
                            name.push_str("🛡 ");
                        }
                        name.push_str(viewer.display());
                        if viewer.subscriber {
                            name.push_str(" ⭐");
                        }
                        ui.label(RichText::new(name).strong().color(col))
                            .on_hover_text(format!(
                                "@{}{}",
                                viewer.handle,
                                if viewer.gift_giver {
                                    " · has sent you gifts"
                                } else {
                                    ""
                                }
                            ));
                        ui.label(RichText::new(text).color(TEXT));
                    });
                });
            }
            Kind::Gift {
                viewer,
                gift,
                count,
                done,
                ..
            } => {
                let pic = 44.0 * k;
                egui::Frame::new()
                    .fill(TILE)
                    .corner_radius(12)
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let (rect, _) =
                                ui.allocate_exact_size(egui::vec2(pic, pic), egui::Sense::hover());
                            ui.painter().rect_filled(rect, 10.0, GOLD_BG);
                            match pictures.cached(&gift.image_url) {
                                Some(Some(t)) => {
                                    egui::Image::new(&t).paint_at(ui, rect.shrink(4.0));
                                }
                                _ if pictures.failed(&gift.image_url) => {
                                    let short: String = gift.name.chars().take(6).collect();
                                    ui.painter().text(
                                        rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        short,
                                        egui::FontId::proportional(10.0 * k),
                                        GOLD,
                                    );
                                }
                                _ => {
                                    egui::Spinner::new().size(14.0).paint_at(
                                        ui,
                                        egui::Rect::from_center_size(
                                            rect.center(),
                                            egui::vec2(14.0, 14.0),
                                        ),
                                    );
                                }
                            }
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    ui.label(RichText::new(viewer.display()).strong().color(TEXT));
                                    ui.label(RichText::new("sent").color(MUTED));
                                    ui.label(
                                        RichText::new(if gift.name.is_empty() {
                                            format!("gift #{}", gift.id)
                                        } else {
                                            gift.name.clone()
                                        })
                                        .color(TEXT),
                                    );
                                });
                                let total = u64::from(gift.diamonds) * u64::from(*count);
                                let mut v = format!("{} 💎", group(total));
                                if let Some(usd) = usd(settings, total) {
                                    v.push_str(&format!(" · {usd}"));
                                }
                                if !done {
                                    v.push_str(" · combo…");
                                }
                                ui.label(RichText::new(v).small().color(GOLD));
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(format!("×{count}"))
                                            .size(18.0 * k)
                                            .strong()
                                            .color(GOLD),
                                    );
                                },
                            );
                        });
                    });
            }
            Kind::Follow(v) => {
                ui.label(
                    RichText::new(format!("➕ {} followed", v.display()))
                        .small()
                        .color(GREEN),
                );
            }
            Kind::Share(v) => {
                ui.label(
                    RichText::new(format!("↗ {} shared your LIVE", v.display()))
                        .small()
                        .color(BLUE),
                );
            }
            Kind::Join(v) => {
                ui.label(
                    RichText::new(format!("{} joined", v.display()))
                        .small()
                        .color(MUTED),
                );
            }
            Kind::Like { viewer, count } => {
                ui.label(
                    RichText::new(format!("❤ {} liked ×{count}", viewer.display()))
                        .small()
                        .color(PINK),
                );
            }
            Kind::Note(n) => {
                ui.label(RichText::new(n).small().italics().color(MUTED));
            }
        }
    }
}

const TEXT: Color32 = Color32::from_rgb(236, 235, 245);
const MUTED: Color32 = Color32::from_rgb(138, 136, 160);
const TILE: Color32 = Color32::from_rgb(27, 26, 36);
const GOLD: Color32 = Color32::from_rgb(250, 199, 117);
const GOLD_BG: Color32 = Color32::from_rgb(42, 32, 19);
const AMBER_DARK: Color32 = Color32::from_rgb(133, 79, 11);
const RED: Color32 = Color32::from_rgb(226, 75, 74);
const GREEN: Color32 = Color32::from_rgb(93, 202, 165);
const BLUE: Color32 = Color32::from_rgb(133, 183, 235);
const PINK: Color32 = Color32::from_rgb(237, 147, 177);
const MOD: Color32 = Color32::from_rgb(133, 183, 235);
const MENTION: Color32 = Color32::from_rgb(38, 33, 92);

fn name_color(id: i64) -> Color32 {
    const NAMES: [Color32; 6] = [
        Color32::from_rgb(175, 169, 236),
        Color32::from_rgb(240, 153, 123),
        Color32::from_rgb(237, 147, 177),
        Color32::from_rgb(93, 202, 165),
        Color32::from_rgb(250, 199, 117),
        Color32::from_rgb(133, 183, 235),
    ];
    NAMES[(id.unsigned_abs() % NAMES.len() as u64) as usize]
}

fn ease(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn usd(settings: &ChatSettings, diamonds: u64) -> Option<String> {
    (settings.show_usd && diamonds > 0)
        .then(|| format!("≈ ${:.2}", diamonds as f64 * settings.usd_per_diamond))
}

/// Rough height for a feed row that has not been laid out yet. Only rows outside the rendered window
/// use it; a row's measured height replaces it the first time the row is rendered.
fn estimate_row_height(kind: &Kind, k: f32, width: f32) -> f32 {
    let line = 18.0 * k;
    match kind {
        Kind::Chat { viewer, text, .. } => {
            let chars = viewer.display().chars().count() + text.chars().count() + 2;
            let usable = (width - 12.0).max(1.0);
            let lines = (chars as f32 * 7.0 * k / usable).ceil().max(1.0);
            lines * line + 6.0
        }
        Kind::Gift { .. } => (44.0 * k).max(line * 3.0) + 16.0,
        _ => line + 2.0,
    }
}

/// Total height of a stack of rows with `spacing` between them (but not after the last one).
fn stack_height(heights: &[f32], spacing: f32) -> f32 {
    if heights.is_empty() {
        0.0
    } else {
        heights.iter().sum::<f32>() + spacing * (heights.len() - 1) as f32
    }
}

/// Top of row `index` in content coordinates.
fn row_top(heights: &[f32], spacing: f32, index: usize) -> f32 {
    let index = index.min(heights.len());
    heights[..index].iter().sum::<f32>() + spacing * index as f32
}

/// The rows to lay out for a viewport: `(first, last, top_of_first)`, with `last` exclusive. Rows
/// outside the range are represented by the caller's spacer using the same heights, so every message
/// stays reachable even before its real height is known.
fn feed_window(
    heights: &[f32],
    spacing: f32,
    viewport: egui::Rangef,
    overscan: f32,
) -> (usize, usize, f32) {
    let n = heights.len();
    if n == 0 {
        return (0, 0, 0.0);
    }
    let start = (viewport.min - overscan).max(0.0);
    let end = viewport.max + overscan;
    let mut top = 0.0;
    let mut first = 0;
    while first + 1 < n && top + heights[first] + spacing <= start {
        top += heights[first] + spacing;
        first += 1;
    }
    let mut last = first;
    let mut y = top;
    while last < n && y < end {
        y += heights[last] + spacing;
        last += 1;
    }
    (first, last, top)
}

fn tile(ui: &mut egui::Ui, width: f32, fill: Color32, tip: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(fill)
        .corner_radius(12)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(width - 24.0);
            // The tiles sit in a horizontal row, and a frame inherits its parent's direction: without this
            // the lines inside flowed sideways and pushed the tile past the dock's edge.
            ui.vertical(|ui| {
                ui.set_width(width - 24.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                add(ui);
            });
        })
        .response
        .on_hover_text(tip);
}

fn chip(ui: &mut egui::Ui, text: &str, k: f32, tip: &str) {
    egui::Frame::new()
        .fill(TILE)
        .corner_radius(99)
        .inner_margin(egui::Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(12.0 * k.sqrt()).color(TEXT));
        })
        .response
        .on_hover_text(tip);
}

fn pill_label(ui: &mut egui::Ui, text: &str, fill: Color32, ink: Color32) {
    egui::Frame::new()
        .fill(fill)
        .corner_radius(99)
        .inner_margin(egui::Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().strong().color(ink));
        });
}

fn sparkline(ui: &egui::Ui, rect: egui::Rect, graph: &VecDeque<u64>, pts: &mut Vec<egui::Pos2>) {
    if graph.len() < 2 {
        pts.clear();
        return;
    }
    let max = graph.iter().copied().max().unwrap_or(1).max(1) as f32;
    let min = graph.iter().copied().min().unwrap_or(0) as f32;
    let span = (max - min).max(1.0);
    let n = (graph.len() - 1) as f32;
    pts.clear();
    pts.reserve(graph.len());
    pts.extend(graph.iter().enumerate().map(|(i, v)| {
        egui::pos2(
            rect.left() + rect.width() * i as f32 / n,
            rect.bottom() - 2.0 - (rect.height() - 4.0) * ((*v as f32 - min) / span),
        )
    }));
    let line = Color32::from_rgb(175, 169, 236);
    let mut mesh = egui::Mesh::default();
    let c = Color32::from_rgba_unmultiplied(127, 119, 221, 60);
    for w in pts.windows(2) {
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(w[0], c);
        mesh.colored_vertex(w[1], c);
        mesh.colored_vertex(egui::pos2(w[1].x, rect.bottom()), c);
        mesh.colored_vertex(egui::pos2(w[0].x, rect.bottom()), c);
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    ui.painter().add(mesh);
    // `Shape::line` takes ownership of its points, so hand it a copy and keep the scratch buffer for
    // the next frame.
    ui.painter()
        .add(egui::Shape::line(pts.clone(), egui::Stroke::new(2.0, line)));
}

/// Scales every text style in this Ui (the chat's size setting).
fn scale_fonts(ui: &mut egui::Ui, k: f32) {
    if (k - 1.0).abs() < 0.01 {
        return;
    }
    for font in ui.style_mut().text_styles.values_mut() {
        font.size *= k;
    }
}

/// 12400 → "12.4K".
fn compact(n: u64) -> String {
    match n {
        0..=9_999 => group(n),
        10_000..=999_999 => format!("{:.1}K", n as f64 / 1000.0),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }
}

/// 1:24:07.
fn clock(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// 12345 → "12,345".
fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(rt: &tokio::runtime::Runtime) -> LiveChat {
        LiveChat::new(
            egui::Context::default(),
            rt.handle().clone(),
            ChatSettings::default(),
        )
    }

    fn viewer(id: i64) -> Viewer {
        Viewer {
            id,
            handle: format!("v{id}"),
            nickname: format!("V{id}"),
            ..Default::default()
        }
    }

    #[test]
    fn combo_gifts_update_one_line_and_count_once() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut c = chat(&rt);
        let rose = GiftInfo {
            id: 5655,
            name: "Rose".into(),
            image_url: String::new(),
            diamonds: 1,
        };
        for (n, done) in [(1, false), (5, false), (9, true)] {
            c.apply(Event::Gift {
                viewer: viewer(1),
                gift: rose.clone(),
                count: n,
                streak_done: done,
                group_id: 77,
            });
        }
        assert_eq!(c.feed.len(), 1);
        assert!(matches!(
            c.feed[0].kind,
            Kind::Gift {
                count: 9,
                done: true,
                ..
            }
        ));
        assert_eq!((c.stats.gifts, c.stats.diamonds), (9, 9));
        // A new streak from the same viewer is a new line.
        c.apply(Event::Gift {
            viewer: viewer(1),
            gift: rose,
            count: 1,
            streak_done: true,
            group_id: 78,
        });
        assert_eq!((c.feed.len(), c.stats.diamonds), (2, 10));
    }

    #[test]
    fn counters_follow_the_room() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut c = chat(&rt);
        c.watching = "kelbolive".into();
        c.mention = "@kelbolive".into();
        c.apply(Event::Viewers {
            now: 40,
            total: 100,
        });
        c.apply(Event::Viewers {
            now: 25,
            total: 110,
        });
        c.apply(Event::Like {
            viewer: viewer(2),
            count: 15,
            room_total: 1200,
        });
        c.apply(Event::Follow { viewer: viewer(3) });
        c.apply(Event::Chat {
            viewer: viewer(4),
            text: "hi @KelboLive".into(),
        });
        assert_eq!(
            (
                c.stats.viewers,
                c.stats.peak,
                c.stats.likes,
                c.stats.follows
            ),
            (25, 40, 1200, 1)
        );
        assert!(matches!(
            c.feed.back().map(|i| &i.kind),
            Some(Kind::Chat { mention: true, .. })
        ));
        for i in 0..(FEED_MAX + 10) {
            c.apply(Event::Join {
                viewer: viewer(i as i64),
            });
        }
        assert_eq!(c.feed.len(), FEED_MAX);
        assert_eq!(group(1234567), "1,234,567");
    }

    #[test]
    fn gift_pictures_are_capped_and_cleared() {
        let mut p = Pictures::new();
        for i in 0..(TEXTURES_MAX + 5) {
            p.remember(&format!("u{i}"));
        }
        assert_eq!(p.textures.len(), TEXTURES_MAX);
        assert_eq!(p.order.len(), TEXTURES_MAX);
        assert!(!p.textures.contains_key("u0"));
        assert!(p.textures.contains_key(&format!("u{}", TEXTURES_MAX + 4)));
        // Asking for a URL that is already tracked doesn't grow anything.
        p.remember(&format!("u{}", TEXTURES_MAX + 4));
        assert_eq!(p.textures.len(), TEXTURES_MAX);

        for i in 0..(FAILED_MAX + 5) {
            p.note_failed(format!("f{i}"));
        }
        assert_eq!(p.failed.len(), FAILED_MAX);
        assert_eq!(p.failed_order.len(), FAILED_MAX);
        assert!(!p.failed.contains("f0"));
        assert!(p.failed.contains(&format!("f{}", FAILED_MAX + 4)));

        p.clear();
        assert!(p.textures.is_empty());
        assert!(p.order.is_empty());
        assert!(p.failed.is_empty());
        assert!(p.failed_order.is_empty());
    }

    #[test]
    fn failed_and_empty_gift_urls_are_not_fetched_again() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let ctx = egui::Context::default();
        let mut p = Pictures::new();
        p.note_failed("https://example.invalid/gift.webp".into());
        assert!(p
            .get(&ctx, rt.handle(), "https://example.invalid/gift.webp")
            .is_none());
        assert!(p.get(&ctx, rt.handle(), "").is_none());
        // Neither asked-for URL was started: nothing was added to the texture map.
        assert!(p.textures.is_empty());
    }

    #[test]
    fn feed_window_selects_rows_under_the_viewport() {
        let heights = vec![10.0; 100];
        let (first, last, top) = feed_window(&heights, 2.0, egui::Rangef::new(120.0, 180.0), 0.0);
        assert_eq!((first, last), (10, 15));
        assert_eq!(top, 120.0);
    }

    #[test]
    fn feed_window_adds_overscan_above_and_below() {
        let heights = vec![10.0; 100];
        let (first, last, top) = feed_window(&heights, 2.0, egui::Rangef::new(120.0, 180.0), 24.0);
        assert_eq!(first, 8);
        assert_eq!(top, 96.0);
        assert_eq!(last, 17);
    }

    #[test]
    fn feed_window_keeps_the_last_row_when_scrolled_past_the_end() {
        let heights = vec![10.0; 3];
        let (first, last, top) = feed_window(&heights, 2.0, egui::Rangef::new(500.0, 600.0), 0.0);
        assert_eq!(first, 2);
        assert_eq!(top, 24.0);
        assert_eq!(last, 3);
    }

    #[test]
    fn feed_window_handles_empty_and_single_rows() {
        assert_eq!(
            feed_window(&[], 2.0, egui::Rangef::new(0.0, 100.0), 10.0),
            (0, 0, 0.0)
        );
        assert_eq!(
            feed_window(&[10.0], 2.0, egui::Rangef::new(0.0, 100.0), 10.0),
            (0, 1, 0.0)
        );
    }

    #[test]
    fn row_heights_include_spacing_between_rows() {
        assert_eq!(stack_height(&[], 2.0), 0.0);
        assert_eq!(stack_height(&[10.0], 2.0), 10.0);
        assert_eq!(stack_height(&[10.0, 20.0, 30.0], 2.0), 64.0);
        assert_eq!(row_top(&[10.0, 20.0, 30.0], 2.0, 0), 0.0);
        assert_eq!(row_top(&[10.0, 20.0, 30.0], 2.0, 2), 34.0);
        // Past the end is clamped to the full stack height.
        assert_eq!(row_top(&[10.0, 20.0, 30.0], 2.0, 99), 66.0);
    }

    #[test]
    fn row_height_estimate_scales_and_follows_content() {
        let short = Kind::Chat {
            viewer: viewer(1),
            text: "hi".into(),
            mention: false,
        };
        let long = Kind::Chat {
            viewer: viewer(1),
            text: "a longer message ".repeat(20),
            mention: false,
        };
        let note = Kind::Note("note".into());
        let gift = Kind::Gift {
            viewer: viewer(1),
            gift: GiftInfo::default(),
            count: 1,
            done: true,
            key: (1, 2),
        };
        let short_h = estimate_row_height(&short, 1.0, 240.0);
        assert!(estimate_row_height(&long, 1.0, 240.0) > short_h);
        assert!(short_h > estimate_row_height(&note, 1.0, 240.0));
        assert!(estimate_row_height(&gift, 1.0, 240.0) > short_h);
        assert!(estimate_row_height(&short, 1.2, 240.0) > short_h);
    }

    #[test]
    fn visible_cache_rebuilds_only_when_its_stamp_changes() {
        let mut settings = ChatSettings {
            tab: Tab::Chat,
            ..Default::default()
        };
        let mut feed = VecDeque::new();
        feed.push_back(Item {
            kind: Kind::Note("note".into()),
            born: Instant::now(),
            height: None,
        });
        feed.push_back(Item {
            kind: Kind::Chat {
                viewer: viewer(1),
                text: "hi".into(),
                mention: false,
            },
            born: Instant::now(),
            height: None,
        });
        feed.push_back(Item {
            kind: Kind::Gift {
                viewer: viewer(2),
                gift: GiftInfo::default(),
                count: 1,
                done: true,
                key: (2, 3),
            },
            born: Instant::now(),
            height: None,
        });
        let mut visible = VisibleFeed::default();
        visible.refresh(&feed, &settings, 0);
        assert_eq!(visible.indices, vec![0, 1]);
        // Same revision: the cache is left alone even if the deque changed behind its back.
        feed.push_back(Item {
            kind: Kind::Chat {
                viewer: viewer(3),
                text: "again".into(),
                mention: false,
            },
            born: Instant::now(),
            height: None,
        });
        visible.refresh(&feed, &settings, 0);
        assert_eq!(visible.indices, vec![0, 1]);
        // A new revision (a push) or a filter change rebuilds it.
        visible.refresh(&feed, &settings, 1);
        assert_eq!(visible.indices, vec![0, 1, 3]);
        settings.tab = Tab::All;
        visible.refresh(&feed, &settings, 1);
        assert_eq!(visible.indices, vec![0, 1, 2, 3]);
    }
}

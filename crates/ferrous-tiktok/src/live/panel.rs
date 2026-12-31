//! The TikTok LIVE Chat dock: what the room is doing now, who to thank, and the chat. This file
//! keeps the numbers and the feed; `view` draws them.
mod wings;
use std::collections::{HashMap, VecDeque};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use egui::{Color32, RichText};
use serde::{Deserialize, Serialize};

use super::{Event, GiftInfo, LiveRoom, Viewer};

mod menu;
mod paint;
#[cfg(test)]
mod review;
mod roll;
mod view;
mod workflow;
use workflow::{Anchor, MessageAction, Workflow};

use crate::look::{Icon, Look};
use view::{GiftAction, Rows, View};

/// Diamonds the streamer receives per US dollar is not published; creators commonly see about half
/// a cent per diamond. Shown only as a rough "≈" figure, and can be turned off.
pub const USD_PER_DIAMOND: f64 = 0.005;
const FEED_MAX: usize = 2_000;
/// Space above each chat row but the first, at a text scale of 1.
const ROW_GAP: f32 = 13.0;
/// Viewer samples kept for the graph (one every 10 s = 1 hour).
const GRAPH_MAX: usize = 360;
/// Gift pictures kept as textures, and failed URLs remembered, before the oldest is evicted.
const TEXTURES_MAX: usize = 384;
const FAILED_MAX: usize = 512;
/// Gift-image downloads running at once.
const DOWNLOADS_MAX: usize = 4;
/// A gift picture is a small sticker; anything larger is not worth decoding on the chat runtime.
const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;
/// Side of a kept picture, in pixels: rows and badges, and the big gift that fills the top.
const PICTURE_PX: u32 = 96;
const LARGE_PX: u32 = 320;
/// Gifts still to be thanked, and gifts marked on the graph.
const THANKS_MAX: usize = 100;
const PINS_MAX: usize = 60;
/// Big gifts waiting for their turn at the top.
const BIG_MAX: usize = 20;
/// People who came in lately, and how long "lately" is.
const JOINS_MAX: usize = 500;
const LATELY: Duration = Duration::from_secs(60);
/// Viewers remembered as having written before, for the "New here" mark.
const KNOWN_MAX: usize = 20_000;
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
    /// "Everything" also lists joins / likes.
    pub show_joins: bool,
    pub show_likes: bool,
    /// Show what the diamonds are worth in dollars.
    pub show_usd: bool,
    /// Show the expanded graph, supporters and thank-you area above chat.
    pub show_details: bool,
    /// US dollars per diamond for that figure (creators commonly see about half a cent).
    pub usd_per_diamond: f64,
    /// Size of the number tiles and of the chat (1.0 = medium).
    pub tile_scale: f32,
    pub text_scale: f32,
    /// Remind to Repost the LIVE in the TikTok app (the only way to push-notify followers).
    pub repost_reminder: bool,
    /// Minutes before "Remind me later" shows the card again.
    pub repost_delay_min: u32,
    /// Diamonds from which a gift takes over the top of the dock; 0 never does.
    pub big_gift: u32,
    /// Hearts float up as likes come in.
    pub hearts: bool,
    /// Seconds per spotlight; busy queues shorten this automatically.
    pub spotlight_secs: u32,
    /// Most recently watched accounts, capped at eight.
    pub recent_accounts: Vec<String>,
}

impl Default for ChatSettings {
    fn default() -> Self {
        Self {
            username: String::new(),
            tab: Tab::All,
            show_joins: false,
            show_likes: false,
            show_usd: true,
            show_details: false,
            usd_per_diamond: USD_PER_DIAMOND,
            tile_scale: 1.0,
            text_scale: 1.0,
            repost_reminder: true,
            repost_delay_min: 10,
            big_gift: 500,
            hearts: true,
            spotlight_secs: 7,
            recent_accounts: Vec::new(),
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

/// Which kinds of live-chat rows the panel shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Tab {
    #[default]
    All,
    // The names before the redesign, so a saved choice still loads.
    #[serde(alias = "Chat")]
    Questions,
    Gifts,
    #[serde(alias = "Activity")]
    Mods,
}

enum Kind {
    Chat {
        viewer: Viewer,
        text: String,
        mention: bool,
        /// Asks something; `answered` once the streamer has clicked it away.
        question: bool,
        answered: bool,
        /// Their first message in this LIVE, and not a follower yet.
        new_here: bool,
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
    id: u64,
    kind: Kind,
    /// Local time when this item arrived, captured once for a stable timestamp.
    at: String,
    /// When its entrance begins; a short burst is staggered so rows can be read.
    born: Instant,
    /// Makes room for itself as it appears, because it does so between other messages.
    opens: bool,
    /// A large gift enters the feed when its takeover leaves the top.
    receipt_pending: bool,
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
    /// Diamonds per viewer, for the supporters.
    gifters: HashMap<i64, (Viewer, u64)>,
}

/// A gift the streamer has not said thanks for yet.
#[derive(Clone)]
struct Thanks {
    key: (i64, u64),
    viewer: Viewer,
    gift: GiftInfo,
    count: u32,
}

impl Thanks {
    fn diamonds(&self) -> u64 {
        u64::from(self.gift.diamonds) * u64::from(self.count)
    }
}

/// A gift on the viewer graph: which sample it came with.
struct Pin {
    sample: u64,
    gift: GiftInfo,
    diamonds: u64,
}

/// Whether a message asks something. Deliberately simple: a question mark, or a sentence that
/// starts like a question.
fn asks(text: &str) -> bool {
    if text.contains('?') || text.contains('\u{ff1f}') || text.contains('\u{61f}') {
        // Not "???" or a link with a query.
        return text.chars().any(char::is_alphabetic) && !text.contains("://");
    }
    let mut words = text.split_whitespace();
    let first = words.next().unwrap_or_default().to_ascii_lowercase();
    const ASKING: [&str; 21] = [
        "how", "what", "whats", "what's", "why", "when", "where", "who", "which", "can", "could",
        "do", "does", "did", "is", "are", "will", "would", "should", "have", "has",
    ];
    ASKING.contains(&first.as_str()) && words.count() >= 2
}

/// Whether the current tab shows this kind of item.
fn shows(settings: &ChatSettings, kind: &Kind) -> bool {
    match (settings.tab, kind) {
        (_, Kind::Note(_)) => true,
        (Tab::All, Kind::Join(_)) => settings.show_joins,
        (Tab::All, Kind::Like { .. }) => settings.show_likes,
        (Tab::All, _) => true,
        (
            Tab::Questions,
            Kind::Chat {
                question, answered, ..
            },
        ) => *question && !*answered,
        (Tab::Gifts, Kind::Gift { .. }) => true,
        (Tab::Mods, Kind::Chat { viewer, .. }) => viewer.moderator,
        _ => false,
    }
}

/// What the visible-index cache was built from. Chat items are only added or removed by a push/clear,
/// and visibility itself only depends on the tab and the two Activity filters.
#[derive(Clone, Copy, PartialEq, Eq)]
struct VisibleStamp {
    feed_rev: u64,
    viewer: Option<i64>,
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
    fn refresh(
        &mut self,
        feed: &VecDeque<Item>,
        settings: &ChatSettings,
        feed_rev: u64,
        viewer: Option<i64>,
    ) {
        let stamp = VisibleStamp {
            feed_rev,
            viewer,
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
            if shows(settings, &item.kind)
                && viewer.is_none_or(
                    |id| matches!(&item.kind, Kind::Chat { viewer, .. } if viewer.id == id),
                )
            {
                self.indices.push(i);
            }
        }
        self.stamp = Some(stamp);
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
    /// Asked for while drawing, fetched after.
    wanted: std::cell::RefCell<Vec<String>>,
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
            wanted: Default::default(),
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
                let side = if url.ends_with(LARGE) {
                    LARGE_PX
                } else {
                    PICTURE_PX
                };
                tokio::task::spawn_blocking(move || shrink(&bytes, side))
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

    /// The picture at `url` if it is here; otherwise it is on its way for a later frame. `large`
    /// is a second, sharper copy for when a gift is shown big.
    fn show(&self, url: &str, large: bool) -> Option<egui::TextureHandle> {
        if url.is_empty() {
            return None;
        }
        let key = if large {
            format!("{url}{LARGE}")
        } else {
            url.to_string()
        };
        match self.textures.get(&key) {
            Some(Some(t)) => return Some(t.clone()),
            Some(None) => {}
            None if self.failed.contains(&key) => {}
            None => {
                let mut wanted = self.wanted.borrow_mut();
                if wanted.len() < 8 && !wanted.contains(&key) {
                    wanted.push(key);
                }
            }
        }
        // The small one stands in while the large one loads.
        if large {
            self.show(url, false)
        } else {
            None
        }
    }

    /// Starts the downloads drawing asked for.
    fn fetch_wanted(&mut self, ctx: &egui::Context, rt: &tokio::runtime::Handle) {
        let wanted = std::mem::take(self.wanted.get_mut());
        for url in wanted {
            if self.needs(&url) {
                self.get(ctx, rt, &url);
            }
        }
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
                ctx.load_texture(format!("tiktok:{url}"), i, egui::TextureOptions::LINEAR)
            });
            self.textures.insert(url, tex);
        }
    }
}

/// The signed-in account's own profile picture.
pub(crate) struct Portrait {
    user: String,
    /// Where it is, once TikTok has said.
    url: Arc<std::sync::OnceLock<String>>,
    pictures: Pictures,
}

impl Portrait {
    pub(crate) fn new() -> Self {
        Self {
            user: String::new(),
            url: Arc::default(),
            pictures: Pictures::new(),
        }
    }

    /// `user`'s picture if it is here. The first call for an account asks TikTok for it.
    pub(crate) fn of(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Handle,
        user: &str,
    ) -> Option<egui::TextureHandle> {
        if self.user != user {
            self.user = user.to_owned();
            self.url = Arc::default();
            self.pictures.clear();
            let (user, url, ctx) = (user.to_owned(), self.url.clone(), ctx.clone());
            rt.spawn(async move {
                // The letter stands in meanwhile, so there is no hurry and no harm in giving up.
                for wait in [0, 5, 60] {
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                    match super::conn::profile_picture(&user).await {
                        Ok(Some(at)) => {
                            let _ = url.set(at);
                            ctx.request_repaint();
                            return;
                        }
                        Ok(None) => {
                            log::info!("TikTok: no profile picture in TikTok's answer");
                            return;
                        }
                        Err(e) => log::debug!("TikTok: profile picture: {e}"),
                    }
                }
            });
        }
        self.pictures.receive(ctx);
        let url = self.url.get()?.clone();
        self.pictures.get(ctx, rt, &url)
    }
}

/// Marks the sharper copy of a picture. A fragment: it names the texture and never leaves the PC.
const LARGE: &str = "#large";

/// A downloaded picture at the size it is kept in; never enlarged.
fn shrink(bytes: &[u8], side: u32) -> Option<egui::ColorImage> {
    let img = image::load_from_memory(bytes).ok()?;
    let img = if img.width().max(img.height()) > side {
        img.resize(side, side, image::imageops::FilterType::CatmullRom)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    ))
}

/// The live-chat panel: watches a room and shows its events.
pub struct LiveChat {
    pub settings: ChatSettings,
    workflow: Workflow,
    rt: tokio::runtime::Handle,
    ctx: egui::Context,
    room: Option<LiveRoom>,
    watching: String,
    draft: String,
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
    stats: Stats,
    graph: VecDeque<u64>,
    /// Samples taken since the LIVE was joined, the ones the graph has dropped included.
    samples: u64,
    pins: VecDeque<Pin>,
    thanks: VecDeque<Thanks>,
    /// Big gifts waiting for the top, the current one first, and since when it has been there.
    big: VecDeque<Thanks>,
    big_since: Option<Instant>,
    /// Who has written in this LIVE.
    known: std::collections::HashSet<i64>,
    joins: VecDeque<(Instant, Viewer)>,
    likes: VecDeque<(Instant, u32)>,
    view: View,
    /// The app's fonts and icons.
    pub look: Look,
    last_sample: Instant,
    pictures: Pictures,
    /// When the room was joined, for the LIVE timer.
    live_since: Option<Instant>,
    /// Follow ease: the feed glides to the newest message (S-curve) unless the person scrolled up.
    follow: bool,
    shown_offset: f32,
    eased_target: f32,
    velocity: f32,
    last_frame: Instant,
    /// Next entrance in a burst, bounded so a busy room never builds a long delay.
    arrival_tail: Instant,
    /// Messages that arrived while scrolled up.
    unseen: usize,
    /// Whether Ferrous Studio's Animations setting allows motion.
    pub animate: bool,
    repost: Repost,
    /// The field for another account's name is open.
    watch_open: bool,
    /// It has just been opened.
    watch_opened: bool,
}

impl LiveChat {
    /// Creates the panel for the given chat settings.
    pub fn new(ctx: egui::Context, rt: tokio::runtime::Handle, settings: ChatSettings) -> Self {
        Self {
            settings,
            workflow: Workflow::default(),
            rt,
            ctx,
            room: None,
            watching: String::new(),
            draft: String::new(),
            mention: String::new(),
            state: State::Off,
            feed: VecDeque::new(),
            feed_rev: 0,
            visible: VisibleFeed::default(),
            row_heights: Vec::new(),
            feed_width: -1.0,
            feed_scale: -1.0,
            stats: Stats::default(),
            graph: VecDeque::new(),
            samples: 0,
            pins: VecDeque::new(),
            thanks: VecDeque::new(),
            big: VecDeque::new(),
            big_since: None,
            known: Default::default(),
            joins: VecDeque::new(),
            likes: VecDeque::new(),
            view: View::default(),
            look: Look::default(),
            last_sample: Instant::now(),
            pictures: Pictures::new(),
            live_since: None,
            follow: true,
            shown_offset: 0.0,
            eased_target: 0.0,
            velocity: 0.0,
            last_frame: Instant::now(),
            arrival_tail: Instant::now() - Duration::from_millis(40),
            unseen: 0,
            animate: true,
            repost: Repost::default(),
            watch_open: false,
            watch_opened: false,
        }
    }

    /// Whether the panel is connected to a room.
    pub fn is_connected(&self) -> bool {
        self.room.is_some()
    }

    /// Watching `user`'s room, or waiting for it.
    pub fn is_watching(&self, user: &str) -> bool {
        self.room.is_some()
            && self
                .watching
                .eq_ignore_ascii_case(user.trim_start_matches('@'))
    }

    /// Joined the room and receiving its events.
    pub fn is_live(&self) -> bool {
        self.state == State::Live
    }

    /// Starts watching `@user`'s room (a fresh session: counters start at zero).
    pub fn connect(&mut self, user: &str) {
        let Some(user) = workflow::username(user) else {
            return;
        };
        self.settings
            .recent_accounts
            .retain(|name| !name.eq_ignore_ascii_case(&user));
        self.settings.recent_accounts.insert(0, user.clone());
        self.settings.recent_accounts.truncate(8);
        self.workflow = Workflow::default();
        self.reset_feed_position();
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
        self.samples = 0;
        self.pins.clear();
        self.thanks.clear();
        self.big.clear();
        self.big_since = None;
        self.known.clear();
        self.joins.clear();
        self.likes.clear();
        self.view = View::default();
        self.pictures.clear();
        self.live_since = None;
        self.state = State::Connecting;
        self.mention = format!("@{}", user.to_ascii_lowercase());
        self.draft.clear();
        self.watching = user;
    }

    /// Leaves the current room and resets the panel.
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
            self.samples += 1;
        }
    }

    /// The oldest message is gone from above the view, so the scroll position moves up with the
    /// rest. Without this a full chat snapped up by a whole row on every message and slid back.
    fn forget_height(&mut self, old: &Item) {
        let shown =
            shows(&self.settings, &old.kind)
                && self.workflow.filter.as_ref().is_none_or(
                    |f| matches!(&old.kind, Kind::Chat { viewer, .. } if viewer.id == f.0),
                );
        if !shown || old.receipt_pending {
            return;
        }
        let k = self.settings.text_scale;
        let row = old
            .height
            .unwrap_or_else(|| estimate_row_height(&old.kind, k, self.feed_width))
            + ROW_GAP * k;
        self.shown_offset = (self.shown_offset - row).max(0.0);
        self.eased_target = (self.eased_target - row).max(0.0);
    }

    fn push(&mut self, kind: Kind) {
        if self.feed.len() == FEED_MAX {
            if let Some(old) = self.feed.pop_front() {
                self.forget_height(&old);
            }
        }
        if !self.follow && shows(&self.settings, &kind) {
            self.unseen += 1;
        }
        let now = Instant::now();
        let born = (self.arrival_tail + Duration::from_millis(40))
            .max(now)
            .min(now + Duration::from_millis(240));
        self.arrival_tail = born;
        let receipt_pending = match &kind {
            Kind::Gift {
                key,
                gift,
                done: true,
                ..
            } => self
                .big
                .iter()
                .any(|big| big.key == *key && big.gift.id == gift.id),
            _ => false,
        };
        self.feed.push_back(Item {
            id: self.feed_rev,
            kind,
            at: chrono::Local::now().format("%-I:%M %p").to_string(),
            born,
            opens: receipt_pending,
            receipt_pending,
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
                let first = !self.known.contains(&viewer.id);
                if first && self.known.len() < KNOWN_MAX {
                    self.known.insert(viewer.id);
                }
                let question = !viewer.moderator && asks(&text);
                self.push(Kind::Chat {
                    new_here: first && !viewer.follower && !viewer.moderator,
                    viewer,
                    text,
                    mention,
                    question,
                    answered: false,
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
                        .or_insert_with(|| (viewer.clone(), 0));
                    entry.1 += value;
                    self.received(Thanks {
                        key,
                        viewer: viewer.clone(),
                        gift: gift.clone(),
                        count,
                    });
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
                        if streak_done
                            && self
                                .big
                                .iter()
                                .any(|big| big.key == key && big.gift.id == gift.id)
                        {
                            item.receipt_pending = true;
                            item.opens = true;
                        }
                        // The line's text (count, combo suffix) changed. Its last height stays until
                        // it is drawn again: a rough estimate in between made the chat twitch.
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
                self.likes.push_back((Instant::now(), count));
                self.forget_old();
                self.view.like(self.settings.hearts && self.animate);
                if self.settings.show_likes {
                    self.push(Kind::Like { viewer, count });
                }
            }
            Event::Join { viewer } => {
                self.joins.push_back((Instant::now(), viewer.clone()));
                self.forget_old();
                if self.settings.show_joins {
                    self.push(Kind::Join(viewer));
                }
            }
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

    /// A finished gift: to be thanked, marked on the graph, and on top of everything if it is big.
    /// Drops joins and likes older than a minute. Done as they arrive as well as when they are drawn:
    /// a panel that is not on screen still hears all of them.
    fn forget_old(&mut self) {
        while self.joins.len() > JOINS_MAX
            || self.joins.front().is_some_and(|j| j.0.elapsed() > LATELY)
        {
            self.joins.pop_front();
        }
        while self.likes.front().is_some_and(|l| l.0.elapsed() > LATELY) {
            self.likes.pop_front();
        }
    }

    fn received(&mut self, t: Thanks) {
        let diamonds = t.diamonds();
        self.view.gift(diamonds);
        self.pins.push_back(Pin {
            sample: self.samples,
            gift: t.gift.clone(),
            diamonds,
        });
        if self.pins.len() > PINS_MAX {
            self.pins.pop_front();
        }
        let big = self.settings.big_gift;
        if big > 0 && diamonds >= u64::from(big) {
            self.big.push_back(t.clone());
            // Shown one after another while the panel is drawn; nothing empties it while it isn't.
            if self.big.len() > BIG_MAX {
                self.next_big();
            }
        }
        // More of the same from the same person is one thank-you.
        let same = self
            .thanks
            .iter_mut()
            .find(|q| q.viewer.id == t.viewer.id && q.gift.id == t.gift.id);
        match same {
            Some(q) => q.count += t.count,
            None => {
                self.thanks.push_back(t);
                if self.thanks.len() > THANKS_MAX {
                    // The least of them is the one that can go unsaid.
                    let least = (0..self.thanks.len()).min_by_key(|i| self.thanks[*i].diamonds());
                    self.thanks.remove(least.unwrap_or(0));
                }
            }
        }
    }

    /// Thanks said for `viewer`'s `gift`.
    fn thanked(&mut self, viewer: i64, gift: i32) {
        self.thanks
            .retain(|t| t.viewer.id != viewer || t.gift.id != gift);
    }

    /// The big gift on top now, moving on to the next one when its time is up.
    fn on_top(&mut self) -> Option<(Thanks, Duration)> {
        let first = self.big.front()?.clone();
        let since = *self.big_since.get_or_insert_with(Instant::now);
        if since.elapsed()
            < workflow::spotlight_duration(self.settings.spotlight_secs, self.big.len())
        {
            return Some((first, since.elapsed()));
        }
        self.next_big();
        let next = self.big.front()?.clone();
        self.big_since = Some(Instant::now());
        Some((next, Duration::ZERO))
    }

    fn next_big(&mut self) {
        if let Some(finished) = self.big.pop_front() {
            if let Some(item) = self.feed.iter_mut().find(|item| {
                item.receipt_pending
                    && matches!(&item.kind, Kind::Gift { key, gift, .. }
                        if *key == finished.key && gift.id == finished.gift.id)
            }) {
                item.receipt_pending = false;
                item.born = Instant::now();
            }
        }
        self.big_since = None;
    }

    /// Applies a deliberate action to the current celebration.
    fn gift_action(&mut self, action: GiftAction) {
        if matches!(action, GiftAction::Thanked) {
            if let Some(t) = self.big.front() {
                self.thanked(t.viewer.id, t.gift.id);
            }
        }
        match action {
            GiftAction::Later if self.big.len() > 1 => {
                if let Some(t) = self.big.pop_front() {
                    self.big.push_back(t);
                }
                self.big_since = Some(Instant::now());
            }
            _ => self.next_big(),
        }
    }

    /// Viewers now against five minutes ago (or since the start, before that).
    fn trend(&self) -> Option<i64> {
        let then = self
            .graph
            .len()
            .checked_sub(31)
            .map(|i| self.graph[i])
            .or(self.graph.front().copied())?;
        Some(self.stats.viewers as i64 - then as i64).filter(|d| *d != 0)
    }

    fn open_questions(&self) -> usize {
        let open = |i: &&Item| {
            matches!(
                i.kind,
                Kind::Chat {
                    question: true,
                    answered: false,
                    ..
                }
            )
        };
        self.feed.iter().filter(open).count()
    }

    fn dollars(&self, diamonds: u64) -> f64 {
        diamonds as f64 * self.settings.usd_per_diamond
    }

    /// The dock. `account` is the account signed in to the TikTok LIVE dock, if any.
    pub fn ui(&mut self, ui: &mut egui::Ui, account: Option<&str>) {
        // Everything below is sized from the width it is given, so give it the width that is actually
        // visible: the dock can report more room than its clip edge shows (tiles, tabs and text ran
        // off the right side).
        let visible = ui.clip_rect().right() - ui.cursor().left();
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
        self.draw(&mut inner, account);
        // Hand back the room that was used, so the card around the panel keeps its size.
        ui.allocate_rect(room, egui::Sense::hover());
    }

    /// The chat inside `rect`, following the newest message until it is scrolled up.
    fn feed_ui(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        pad: f32,
        view: &mut View,
        m: &mut paint::Motion,
    ) {
        let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(rect));
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        self.visible.refresh(
            &self.feed,
            &self.settings,
            self.feed_rev,
            self.workflow.filter.as_ref().map(|v| v.0),
        );
        if self
            .visible
            .indices
            .iter()
            .all(|&i| matches!(self.feed[i].kind, Kind::Note(_)))
        {
            let text = match self.settings.tab {
                Tab::All => "Chat, gifts and follows appear here as they happen.",
                Tab::Questions => "Questions from chat collect here until you mark them answered.",
                Tab::Gifts => "No gifts yet.",
                Tab::Mods => "Nothing from your moderators yet.",
            };
            let font = self.look.text(14.0 * self.settings.text_scale);
            let g = ui
                .painter()
                .layout(text.into(), font, paint::SUB, rect.width() - 2.0 * pad);
            ui.painter()
                .galley(rect.min + egui::vec2(pad, 8.0), g, paint::SUB);
            return;
        }
        let now = Instant::now();
        let dt = view.dt;
        let k = self.settings.text_scale;
        let animate = self.animate;
        let width = ui.available_width();

        // Row heights depend on the width and the text scale. Re-measure everything only once
        // the width has moved well past the last invalidation: clearing on every resize frame
        // makes row_heights fall back to estimates each frame, so rows jump while dragging.
        // Rendered rows re-measure themselves below, so the window converges without this.
        if (self.feed_width - width).abs() > 16.0 || (self.feed_scale - k).abs() > 0.01 {
            self.feed_width = width;
            self.feed_scale = k;
            for item in &mut self.feed {
                item.height = None;
            }
        }

        // Each row owns its leading gap. A new message has its full height at once and only fades
        // in: it lands below the edge and the glide brings it up, so nothing but the list moves.
        // (Rows that grew squashed each other, and pushed one another down when several came
        // together.) A gift's receipt opens between messages that are already there, so that one
        // does grow. Rows outside the viewport still use their measured height or an estimate.
        let spacing = ROW_GAP * k;
        let mut revealing = false;
        self.row_heights.clear();
        self.row_heights.reserve(self.visible.indices.len());
        for (position, &i) in self.visible.indices.iter().enumerate() {
            let item = &self.feed[i];
            let full = item
                .height
                .unwrap_or_else(|| estimate_row_height(&item.kind, k, width));
            let progress = if item.receipt_pending {
                0.0
            } else {
                entrance(item.born, now, animate)
            };
            revealing |= !item.receipt_pending && progress < 1.0;
            let gap = if position == 0 { 0.0 } else { spacing };
            let open = if item.opens { progress } else { 1.0 };
            self.row_heights.push((full + gap) * open);
        }
        if revealing {
            ui.ctx().request_repaint();
        }

        // A wheel gesture takes control immediately. Otherwise the automatic follow offset can
        // override the same gesture before the scroll area reports its new position.
        let manual_scroll = ui.input(|input| {
            input.pointer.hover_pos().is_some_and(|p| rect.contains(p))
                && input.smooth_scroll_delta.y.abs() > 0.0
        });
        if manual_scroll {
            self.follow = false;
            self.velocity = 0.0;
            self.workflow.paused = false;
        }
        // Anchor to a stable message identity and screen position, including when a receipt
        // appears above it or the top/pinned card changes height.
        if !self.follow && !manual_scroll {
            if let Some(anchor) = self.workflow.anchor {
                if let Some(position) = self
                    .visible
                    .indices
                    .iter()
                    .position(|&i| self.feed[i].id == anchor.id)
                {
                    self.shown_offset = (rect.top() + row_top(&self.row_heights, 0.0, position)
                        - anchor.screen_y)
                        .max(0.0);
                }
            }
        }
        let hold = !manual_scroll;
        let mut area = egui::ScrollArea::vertical()
            .id_salt("tiktok-feed")
            .auto_shrink([false, false])
            .max_height(rect.height().max(1.0));
        if hold {
            area = area.vertical_scroll_offset(self.shown_offset);
        }
        let visible = &self.visible.indices;
        let heights = &self.row_heights;
        let rows = Rows {
            look: &self.look,
            pictures: &self.pictures,
            gifters: &self.stats.gifters,
            big: self.settings.big_gift,
            k,
            pad,
        };
        let feed = &mut self.feed;
        let mut actions = Vec::new();
        // Only the rows around the viewport are laid out; rows above and below it become spacers
        // sized from cached/measured heights (or a rough estimate the first time). That keeps the
        // per-frame cost flat instead of laying out all 2,000 rows, while the content size still
        // covers every message so the scrollbar can reach them all.
        let out = area.show_viewport(ui, |ui, viewport| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let (first, last, above) = feed_window(heights, 0.0, viewport.y_range(), FEED_OVERSCAN);
            let last = last.min(first.saturating_add(FEED_WINDOW_MAX));
            if above > 0.0 {
                ui.add_space(above);
            }
            for (offset, &i) in visible[first..last].iter().enumerate() {
                let position = first + offset;
                let progress = if feed[i].receipt_pending {
                    0.0
                } else {
                    entrance(feed[i].born, now, animate)
                };
                let full = feed[i]
                    .height
                    .unwrap_or_else(|| estimate_row_height(&feed[i].kind, k, width));
                let open = if feed[i].opens { progress } else { 1.0 };
                let gap = if position == 0 { 0.0 } else { spacing * open };
                let (slot, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), heights[position]),
                    egui::Sense::hover(),
                );
                let body = egui::Rect::from_min_size(
                    slot.min + egui::vec2(0.0, gap + (1.0 - open) * 9.0 * k),
                    egui::vec2(slot.width(), full),
                );
                let clip = slot.intersect(ui.clip_rect());
                let mut row = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("tiktok-row", feed[i].id))
                        .max_rect(body)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                row.set_clip_rect(clip);
                row.multiply_opacity(progress);
                let Item { id, kind, at, .. } = &mut feed[i];
                if let Some(action) = rows.row(&mut row, kind, at) {
                    actions.push((*id, action));
                }
                feed[i].height = Some(row.min_rect().height().max(0.0));
            }
            let total = stack_height(heights, 0.0);
            let below = (total - row_top(heights, 0.0, last)).max(0.0);
            if below > 0.0 {
                ui.add_space(below);
            }
            ui.add_space(2.0 * k);
        });
        let max = (out.content_size.y - out.inner_rect.height()).max(0.0);
        // Shrinking the top is worth it only when there is more chat to show for it.
        view.long =
            out.content_size.y > out.inner_rect.height() + 460.0 || (view.long && max > 0.0);
        m.moving |= view.grew != 0.0;
        // Following the newest message: glide there on an S-curve (an eased target, then a damped
        // spring), so arrivals never jump. Scrolling up stops it; scrolling back to the end resumes.
        let at = out.state.clamped_offset().y;
        if !self.follow {
            self.shown_offset = at;
        }
        if self.follow {
            if (out.state.clamped_offset().y - self.shown_offset).abs() > 1.5
                && out.state.clamped_offset().y < max - 4.0
            {
                self.follow = false;
            }
        } else if !manual_scroll
            && !self.workflow.paused
            && out.state.clamped_offset().y >= max - 4.0
        {
            self.follow = true;
            self.unseen = 0;
            self.shown_offset = out.state.clamped_offset().y;
            self.eased_target = self.shown_offset;
        }
        if self.follow {
            // Back from being hidden, with pages of new chat: start near the end, don't race past it.
            let page = out.inner_rect.height();
            if max - self.shown_offset > 3.0 * page {
                self.shown_offset = max - page;
                self.eased_target = self.shown_offset;
                self.velocity = 0.0;
            }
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
        for (id, action) in actions {
            self.message_action(id, action);
        }
        if !self.follow {
            let offset = out.state.clamped_offset().y;
            let mut top = 0.0;
            self.workflow.anchor = None;
            for (position, &i) in self.visible.indices.iter().enumerate() {
                let height = self.row_heights[position];
                if height > 0.0
                    && top + height > offset
                    && shows(&self.settings, &self.feed[i].kind)
                {
                    self.workflow.anchor = Some(Anchor {
                        id: self.feed[i].id,
                        screen_y: rect.top() + top - offset,
                    });
                    break;
                }
                top += height;
            }
            let words = match self.unseen {
                0 => "Resume live".to_owned(),
                1 => "Resume live · 1 new".to_owned(),
                n => format!("Resume live · {} new", group(n as u64)),
            };
            let size = 14.0 * k.min(1.2);
            let w = paint::button_width(ui.painter(), &self.look, &words, true, size);
            let at = egui::pos2(rect.center().x, rect.bottom() - 24.0);
            let r = egui::Rect::from_center_size(at, egui::vec2(w, size * 2.4));
            let b = paint::Button {
                text: &words,
                icon: Some(Icon::Down),
                size,
                fill: Color32::from_rgb(82, 28, 54),
                ink: Color32::WHITE,
                radius: r.height() / 2.0,
            };
            let id = ui.scope_id().with("tiktok-unseen");
            if paint::button(ui, ui.painter(), &self.look, id, r, b).clicked() {
                self.shown_offset = out.state.clamped_offset().y;
                self.resume_feed();
            }
        }
    }
}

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

/// How far a new row has faded in (and, for a gift's receipt, opened).
fn entrance(born: Instant, now: Instant, animate: bool) -> f32 {
    if animate {
        ease(now.saturating_duration_since(born).as_secs_f32() / 0.42)
    } else {
        1.0
    }
}

fn ease(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Rough height for a feed row that has not been laid out yet. Only rows outside the rendered window
/// use it; a row's measured height replaces it the first time the row is rendered.
fn estimate_row_height(kind: &Kind, k: f32, width: f32) -> f32 {
    match kind {
        Kind::Chat {
            text,
            question,
            answered,
            mention,
            ..
        } => {
            let usable = (width - 76.0 * k).max(40.0);
            let lines = (text.chars().count() as f32 * 7.6 * k / usable)
                .ceil()
                .max(1.0);
            let card = if (*question && !*answered) || *mention {
                18.0
            } else {
                0.0
            };
            (18.0 + lines * 19.0 + card) * k
        }
        Kind::Gift { gift, count, .. } if u64::from(gift.diamonds) * u64::from(*count) >= 500 => {
            62.0 * k
        }
        Kind::Gift { .. } => 38.0 * k,
        Kind::Follow(_) | Kind::Share(_) => 36.0 * k,
        _ => 16.0 * k,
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

    /// A panel nobody looks at still hears everything; it must not keep all of it.
    #[test]
    fn a_hidden_panel_forgets_old_joins_likes_and_gifts() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut c = chat(&rt);
        let old = Instant::now() - LATELY * 2;
        for i in 0..5_000 {
            c.joins.push_back((old, viewer(i)));
            c.likes.push_back((old, 1));
        }
        c.apply(Event::Join { viewer: viewer(1) });
        c.apply(Event::Like {
            viewer: viewer(1),
            count: 1,
            room_total: 0,
        });
        assert_eq!((c.joins.len(), c.likes.len()), (1, 1));
        for i in 0..2_000 {
            c.apply(Event::Join { viewer: viewer(i) });
        }
        assert_eq!(c.joins.len(), JOINS_MAX);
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
    fn large_gift_receipt_enters_after_its_takeover() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut c = chat(&rt);
        let gift = GiftInfo {
            id: 8,
            name: "Star Fall".into(),
            image_url: String::new(),
            diamonds: 1_000,
        };
        c.apply(Event::Gift {
            viewer: viewer(1),
            gift,
            count: 1,
            streak_done: true,
            group_id: 1,
        });
        assert_eq!(c.big.len(), 1);
        assert!(c.feed[0].receipt_pending);
        c.next_big();
        assert!(!c.feed[0].receipt_pending);
        assert!(c.feed[0].born.elapsed() < Duration::from_secs(1));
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
        c.settings.show_joins = true;
        for i in 0..(FEED_MAX + 10) {
            c.apply(Event::Join {
                viewer: viewer(i as i64),
            });
        }
        assert_eq!(c.feed.len(), FEED_MAX);
        assert_eq!(group(1234567), "1,234,567");
    }

    #[test]
    fn hidden_room_activity_does_not_evict_chat() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut c = chat(&rt);
        c.apply(Event::Chat {
            viewer: viewer(1),
            text: "keep this".into(),
        });
        for i in 0..(FEED_MAX + 10) {
            c.apply(Event::Join {
                viewer: viewer(i as i64),
            });
            c.apply(Event::Like {
                viewer: viewer(i as i64),
                count: 1,
                room_total: 0,
            });
        }
        assert_eq!(c.feed.len(), 1);
        assert!(matches!(
            c.feed.front().map(|i| &i.kind),
            Some(Kind::Chat { .. })
        ));
        let at = &c.feed.front().unwrap().at;
        assert!(at.ends_with(" AM") || at.ends_with(" PM"));
        assert!(at
            .split(':')
            .next()
            .and_then(|hour| hour.parse::<u8>().ok())
            .is_some_and(|hour| (1..=12).contains(&hour)));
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
            question: false,
            answered: false,
            new_here: false,
        };
        let long = Kind::Chat {
            viewer: viewer(1),
            text: "a longer message ".repeat(20),
            mention: false,
            question: false,
            answered: false,
            new_here: false,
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
        assert!(estimate_row_height(&gift, 1.2, 240.0) > short_h);
        assert!(estimate_row_height(&short, 1.2, 240.0) > short_h);
    }

    #[test]
    fn visible_cache_rebuilds_only_when_its_stamp_changes() {
        let mut settings = ChatSettings {
            tab: Tab::Questions,
            ..Default::default()
        };
        let mut feed = VecDeque::new();
        feed.push_back(Item {
            id: 0,
            kind: Kind::Note("note".into()),
            at: "12:34".into(),
            born: Instant::now(),
            opens: false,
            receipt_pending: false,
            height: None,
        });
        feed.push_back(Item {
            id: 0,
            kind: Kind::Chat {
                viewer: viewer(1),
                text: "hi".into(),
                mention: false,
                question: true,
                answered: false,
                new_here: false,
            },
            at: "12:34".into(),
            born: Instant::now(),
            opens: false,
            receipt_pending: false,
            height: None,
        });
        feed.push_back(Item {
            id: 0,
            kind: Kind::Gift {
                viewer: viewer(2),
                gift: GiftInfo::default(),
                count: 1,
                done: true,
                key: (2, 3),
            },
            at: "12:34".into(),
            born: Instant::now(),
            opens: false,
            receipt_pending: false,
            height: None,
        });
        let mut visible = VisibleFeed::default();
        visible.refresh(&feed, &settings, 0, None);
        assert_eq!(visible.indices, vec![0, 1]);
        // Same revision: the cache is left alone even if the deque changed behind its back.
        feed.push_back(Item {
            id: 0,
            kind: Kind::Chat {
                viewer: viewer(3),
                text: "again".into(),
                mention: false,
                question: true,
                answered: false,
                new_here: false,
            },
            at: "12:34".into(),
            born: Instant::now(),
            opens: false,
            receipt_pending: false,
            height: None,
        });
        visible.refresh(&feed, &settings, 0, None);
        assert_eq!(visible.indices, vec![0, 1]);
        // A new revision (a push) or a filter change rebuilds it.
        visible.refresh(&feed, &settings, 1, None);
        assert_eq!(visible.indices, vec![0, 1, 3]);
        settings.tab = Tab::All;
        visible.refresh(&feed, &settings, 1, None);
        assert_eq!(visible.indices, vec![0, 1, 2, 3]);
    }

    fn gift(id: i32, diamonds: u32) -> GiftInfo {
        GiftInfo {
            id,
            name: format!("Gift {id}"),
            image_url: String::new(),
            diamonds,
        }
    }

    fn send(c: &mut LiveChat, from: i64, gift: GiftInfo, count: u32) {
        let group_id = c.feed_rev;
        c.apply(Event::Gift {
            viewer: viewer(from),
            gift,
            count,
            streak_done: true,
            group_id,
        });
    }

    #[test]
    fn gifts_queue_up_to_be_thanked_and_big_ones_take_the_top() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut c = chat(&rt);
        send(&mut c, 1, gift(1, 1), 5);
        send(&mut c, 2, gift(1, 1), 1);
        send(&mut c, 1, gift(1, 1), 3);
        // More of the same from the same person is one thank-you.
        assert_eq!((c.thanks.len(), c.thanks[0].count), (2, 8));
        assert!(c.on_top().is_none());
        send(&mut c, 3, gift(2, 1000), 2);
        send(&mut c, 4, gift(3, 500), 1);
        assert_eq!(c.on_top().unwrap().0.viewer.id, 3);
        c.thanked(3, 2);
        c.next_big();
        assert_eq!(c.on_top().unwrap().0.viewer.id, 4);
        // Its time runs out: it leaves the top but still waits to be thanked.
        c.big_since = Some(Instant::now() - Duration::from_secs(21));
        assert!(c.on_top().is_none());
        assert_eq!(
            c.thanks.iter().map(|t| t.viewer.id).collect::<Vec<_>>(),
            [1, 2, 4]
        );
        for i in 0..(THANKS_MAX as i64 + 20) {
            send(&mut c, 100 + i, gift(1, 1), 1);
        }
        assert_eq!(c.thanks.len(), THANKS_MAX);
        assert!(c.thanks.iter().any(|t| t.diamonds() == 500));
        assert!(c.pins.len() <= PINS_MAX);
    }

    #[test]
    fn gift_actions_rotate_skip_and_remove_the_current_celebration() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut c = chat(&rt);
        send(&mut c, 3, gift(2, 1000), 1);
        send(&mut c, 4, gift(3, 500), 1);
        assert_eq!(
            c.big.iter().map(|t| t.viewer.id).collect::<Vec<_>>(),
            [3, 4]
        );
        c.gift_action(GiftAction::Later);
        assert_eq!(
            c.big.iter().map(|t| t.viewer.id).collect::<Vec<_>>(),
            [4, 3]
        );
        c.gift_action(GiftAction::Skip);
        assert_eq!(c.big.front().unwrap().viewer.id, 3);
        assert!(c.feed.iter().any(|item| !item.receipt_pending));
        c.gift_action(GiftAction::Thanked);
        assert!(c.thanks.iter().all(|t| t.viewer.id != 3));
    }

    #[test]
    fn questions_are_found_and_leave_when_answered() {
        for (text, is) in [
            ("what keyboard is that?", true),
            ("how long have you been live", true),
            ("???", false),
            ("see https://x.y/?a=1", false),
            ("clean clip holy", false),
            ("what", false),
            ("\u{ff1f}\u{4f60}\u{597d}", true),
        ] {
            assert_eq!(asks(text), is, "{text}");
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut c = chat(&rt);
        for id in [1, 1, 2] {
            c.apply(Event::Chat {
                viewer: viewer(id),
                text: "which game is this?".into(),
            });
        }
        assert_eq!(c.open_questions(), 3);
        let new: Vec<bool> = c
            .feed
            .iter()
            .map(|i| matches!(i.kind, Kind::Chat { new_here: true, .. }))
            .collect();
        assert_eq!(new, [true, false, true], "only a first message is new here");
        if let Kind::Chat { answered, .. } = &mut c.feed[0].kind {
            *answered = true;
        }
        assert_eq!(c.open_questions(), 2);
    }

    #[test]
    fn a_choice_saved_before_the_redesign_still_loads() {
        let old: ChatSettings =
            serde_json::from_str(r#"{"tab":"Activity","tile_scale":1.2}"#).unwrap();
        assert_eq!(
            (old.tab, old.tile_scale, old.big_gift),
            (Tab::Mods, 1.2, 500)
        );
        let old: ChatSettings = serde_json::from_str(r#"{"tab":"Chat"}"#).unwrap();
        assert_eq!(old.tab, Tab::Questions);
    }

    /// A message takes its place at once; a gift's receipt opens between the others.
    #[test]
    fn a_new_chat_row_has_its_height_at_once_and_a_receipt_opens() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut c = chat(&rt);
        c.state = State::Live;
        c.live_since = Some(Instant::now());
        c.apply(Event::Chat {
            viewer: viewer(1),
            text: "hello from chat".into(),
        });
        let ctx = egui::Context::default();
        let mut height = |born: Instant, animate: bool, opens: bool| {
            c.feed[0].born = born;
            c.feed[0].opens = opens;
            c.animate = animate;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(340.0, 560.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| c.ui(ui, None));
            out.textures_delta.clear();
            assert!(c.feed[0].height.unwrap_or_default() > 0.0);
            c.row_heights[0]
        };
        // Times are taken right before each frame: a slow first one must not eat the animation.
        let soon = || Instant::now() + Duration::from_secs(60);
        // The first frame goes by an estimate; drawing the row measures it.
        height(soon(), true, false);
        let settled = height(Instant::now() - Duration::from_secs(1), true, false);
        assert_eq!(height(soon(), true, false), settled);
        let waiting = height(soon(), true, true);
        let entering = height(Instant::now() - Duration::from_millis(120), true, true);
        assert!(waiting < entering && entering < settled);
        assert_eq!(height(Instant::now(), false, true), settled);
    }

    /// Where a painted text sits, looked up in what egui was really told to draw.
    fn painted_at(shapes: &[egui::epaint::ClippedShape], words: &str) -> Option<f32> {
        fn find(shape: &egui::Shape, words: &str) -> Option<f32> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == words => Some(t.pos.y),
                egui::Shape::Vec(all) => all.iter().find_map(|s| find(s, words)),
                _ => None,
            }
        }
        shapes.iter().find_map(|s| find(&s.shape, words))
    }

    /// Runs the dock for three seconds at 60 a second with `arrive` feeding it, and returns how the
    /// messages on screen moved: (largest step in one frame, total distance moved back down,
    /// largest empty space under the newest message).
    fn motion(before: usize, mut arrive: impl FnMut(&mut LiveChat, usize)) -> (f32, f32, f32) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut c = chat(&rt);
        c.state = State::Live;
        c.live_since = Some(Instant::now());
        for i in 0..before {
            c.apply(Event::Chat {
                viewer: viewer(i as i64 % 40),
                text: format!("message {i}"),
            });
        }
        let old = Instant::now() - Duration::from_secs(5);
        c.arrival_tail = old;
        c.animate = true;
        for item in &mut c.feed {
            item.born = old;
        }
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut frame = |c: &mut LiveChat| {
            time += 1.0 / 60.0;
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(375.0, 740.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| c.ui(ui, None));
            out.textures_delta.clear();
            std::thread::sleep(Duration::from_millis(16));
            let mut at = std::collections::HashMap::new();
            for item in c.feed.iter().rev().take(14) {
                if let Kind::Chat { text, .. } = &item.kind {
                    if let Some(y) = painted_at(&out.shapes, text) {
                        at.insert(text.clone(), y);
                    }
                }
            }
            at
        };
        for _ in 0..120 {
            frame(&mut c);
        }
        let mut was = frame(&mut c);
        let rest = was.values().copied().fold(0.0, f32::max);
        let (mut step, mut down, mut empty) = (0.0_f32, 0.0_f32, 0.0_f32);
        for n in 0..180 {
            arrive(&mut c, n);
            let now = frame(&mut c);
            let moved: Vec<f32> = was
                .iter()
                .filter_map(|(k, y)| now.get(k).map(|z| z - y))
                .collect();
            let up = moved.iter().copied().fold(0.0, f32::min);
            let dn = moved.iter().copied().fold(0.0, f32::max);
            step = step.max(-up).max(dn);
            if dn > 0.3 {
                down += dn;
            }
            empty = empty.max(rest - now.values().copied().fold(0.0, f32::max));
            was = now;
        }
        (step, down, empty)
    }

    fn three_a_second(c: &mut LiveChat, n: usize) {
        if n.is_multiple_of(20) {
            c.apply(Event::Chat {
                viewer: viewer(7),
                text: format!("new {n}"),
            });
        }
    }

    fn in_threes(c: &mut LiveChat, n: usize) {
        if n.is_multiple_of(60) {
            for i in 0..3 {
                c.apply(Event::Chat {
                    viewer: viewer(7),
                    text: format!("new {n} {i}"),
                });
            }
        }
    }

    fn with_a_combo(c: &mut LiveChat, n: usize) {
        three_a_second(c, n);
        if n % 12 == 5 {
            c.apply(Event::Gift {
                viewer: viewer(9),
                gift: GiftInfo {
                    id: 5655,
                    name: "Rose".into(),
                    image_url: String::new(),
                    diamonds: 1,
                },
                count: 1 + n as u32 / 12,
                streak_done: false,
                group_id: 77,
            });
        }
    }

    /// A full chat drops its oldest message for every new one. That used to snap the whole list up by
    /// a row (165 px for three at once) and let it slide back; a short one only pushed new rows down.
    #[test]
    fn a_busy_chat_only_glides_up() {
        for before in [60, FEED_MAX] {
            for (name, arrive) in [
                ("steady", three_a_second as fn(&mut LiveChat, usize)),
                ("in threes", in_threes),
                ("with a gift combo", with_a_combo),
            ] {
                let (step, down, empty) = motion(before, arrive);
                let seen = format!("{before} {name}: step {step}, down {down}, empty {empty}");
                assert!(down < 1.0, "it slid back down: {seen}");
                // Generous: a slow machine draws fewer, larger steps. A row is 55 px.
                assert!(step < 40.0, "it jumped: {seen}");
                assert!(empty < 40.0, "it left a hole at the bottom: {seen}");
            }
        }
    }

    /// Hearts swell as they rise. Drawing each at its exact size made new letters for the font
    /// atlas on every frame: it grew to 8192x8192, was thrown away, and was sent to the card again.
    #[test]
    fn hearts_do_not_fill_the_font_atlas() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut c = chat(&rt);
        c.state = State::Live;
        c.live_since = Some(Instant::now());
        c.animate = true;
        let ctx = egui::Context::default();
        let (mut uploads, mut pixels) = (0, 0);
        for n in 0..240 {
            if n % 10 == 0 {
                c.apply(Event::Like {
                    viewer: viewer(n),
                    count: 5,
                    room_total: 0,
                });
            }
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(375.0, 740.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| c.ui(ui, None));
            // The first second and a half warms the atlas up.
            for (id, deltas) in std::mem::take(&mut out.textures_delta.set) {
                if n >= 90 && id == egui::TextureId::default() {
                    for delta in &deltas {
                        uploads += 1;
                        pixels += delta.image.width() * delta.image.height();
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        // 138 uploads and 309,000 pixels at exact sizes; 3 and 263 at whole ones.
        assert!(uploads < 40, "{uploads} uploads, {pixels} pixels");
    }

    /// Draws the dock at many sizes in every state: nothing may panic, and it settles.
    #[test]
    fn it_draws_at_any_size_in_every_state() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut c = chat(&rt);
        let ctx = egui::Context::default();
        let draw = |c: &mut LiveChat, w: f32, h: f32| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w, h),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| c.ui(ui, None));
            out.textures_delta.clear();
        };
        let sizes = [
            (120.0, 90.0),
            (260.0, 300.0),
            (340.0, 560.0),
            (470.0, 970.0),
            (900.0, 400.0),
        ];
        for (w, h) in sizes {
            draw(&mut c, w, h);
        }
        c.state = State::Live;
        c.live_since = Some(Instant::now());
        for i in 0..80u64 {
            c.graph.push_back(i * 9 % 70);
            c.samples += 1;
        }
        for round in 0..3 {
            for i in 0..120 {
                c.apply(Event::Chat {
                    viewer: viewer(i),
                    text: "what is this? ".repeat(i as usize % 9 + 1),
                });
            }
            c.apply(Event::Follow { viewer: viewer(3) });
            c.apply(Event::Like {
                viewer: viewer(3),
                count: 4,
                room_total: 9,
            });
            send(&mut c, round, gift(1, 700 * round as u32 + 1), 2);
            c.apply(Event::Viewers { now: 900, total: 0 });
            c.follow = round != 1;
            for (w, h) in sizes {
                for _ in 0..3 {
                    draw(&mut c, w, h);
                }
            }
        }
        for state in [State::Off, State::Waiting, State::Problem("why".into())] {
            c.state = state;
            for since in [None, Some(Instant::now())] {
                c.live_since = since;
                draw(&mut c, 340.0, 560.0);
            }
        }
    }
}

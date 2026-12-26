//! Ferrous Link under a bad network, in one process: a real sender, a real receiver and a proxy between
//! them that slows down, freezes, corrupts and cuts the connection. Every picture that arrives is
//! checked, so a wrong one cannot hide behind a good frame rate.
//!
//! ```text
//! cargo run --release -p ferrous-link --example link_stress            # every scenario, ~3 minutes
//! cargo run --release -p ferrous-link --example link_stress -- cuts 60 # one of them, 60 seconds
//! ```
//!
//! Prints one line per scenario and exits with 1 if any failed. On Linux set `MALLOC_ARENA_MAX=1`, or
//! the C library's per-thread caches look like a leak in `remakes`.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrous_core::{LinkCodec, VideoFrame};
use ferrous_link::sender::SenderConfig;
use ferrous_link::{LinkReceiver, LinkSender};

const W: u32 = 640;
const H: u32 = 360;
const FPS: u32 = 60;

/// What the proxy does to the bytes on their way to the receiver.
#[derive(Default)]
struct Weather {
    /// Bytes a second; 0 = as fast as it goes.
    rate: AtomicU64,
    /// Nothing passes while this is set (the connection stays open).
    frozen: AtomicBool,
    /// Flip a bit in the next chunk.
    corrupt: AtomicBool,
    /// Bumped to cut every connection there is.
    cut: AtomicU64,
}

fn proxy(to: u16, weather: Arc<Weather>, stop: Arc<AtomicBool>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        while !stop.load(Relaxed) {
            let Ok((a, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let Ok(b) = TcpStream::connect(("127.0.0.1", to)) else {
                continue;
            };
            let _ = a.set_nonblocking(false);
            for s in [&a, &b] {
                let _ = s.set_nodelay(true);
                let _ = s.set_read_timeout(Some(Duration::from_millis(20)));
                // Small windows, like a real path: what is on its way is not megabytes.
                let _ = socket2::SockRef::from(s).set_send_buffer_size(128 * 1024);
                let _ = socket2::SockRef::from(s).set_recv_buffer_size(128 * 1024);
            }
            let born = weather.cut.load(Relaxed);
            for (from, to, down) in [
                (b.try_clone().unwrap(), a.try_clone().unwrap(), true),
                (a, b, false),
            ] {
                let (weather, stop) = (weather.clone(), stop.clone());
                std::thread::spawn(move || {
                    pump(from, to, down, born, &weather, &stop);
                });
            }
        }
    });
    port
}

fn pump(
    mut from: TcpStream,
    mut to: TcpStream,
    down: bool,
    born: u64,
    weather: &Weather,
    stop: &AtomicBool,
) {
    let mut buf = [0u8; 16 * 1024];
    let mut due = Instant::now();
    loop {
        if stop.load(Relaxed) || weather.cut.load(Relaxed) != born {
            break;
        }
        if weather.frozen.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        let n = match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue
            }
            Err(_) => break,
        };
        if down {
            if weather.corrupt.swap(false, Relaxed) {
                buf[n / 2] ^= 0x10;
            }
            let rate = weather.rate.load(Relaxed);
            if rate > 0 {
                due = due.max(Instant::now() - Duration::from_millis(20))
                    + Duration::from_secs_f64(n as f64 / rate as f64);
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
            }
        }
        if to.write_all(&buf[..n]).is_err() {
            break;
        }
    }
    let _ = from.shutdown(Shutdown::Both);
    let _ = to.shutdown(Shutdown::Both);
}

/// Picture `n`: noise that hardly compresses, moving, with its number written into every row's pixels.
fn picture(n: u32) -> Vec<u8> {
    let mut out = vec![0u8; (W * H * 4) as usize];
    let seed = n.wrapping_mul(0x9E37_79B9);
    for (i, p) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        // A third of the picture changes every time; the rest every sixteenth picture.
        let k = if i % 3 == 0 { seed } else { n / 16 };
        let v = (i as u32 ^ k).wrapping_mul(0x85EB_CA6B);
        *p = [(v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8, 255];
    }
    out[..4].copy_from_slice(&n.to_le_bytes());
    out
}

struct Rig {
    sender: Arc<LinkSender>,
    receiver: LinkReceiver,
    weather: Arc<Weather>,
    stop: Arc<AtomicBool>,
    /// The feeder repeats the same picture while this is set, as the engine does for a still scene.
    still: Arc<AtomicBool>,
    exact: bool,
    heard: Arc<AtomicU64>,
    feeder: Option<std::thread::JoinHandle<()>>,
}

#[derive(Default, Debug)]
struct Seen {
    /// Different pictures shown.
    pictures: u32,
    wrong: u32,
    /// The longest time without a new picture.
    gap: Duration,
    /// Picture numbers that went backwards.
    backwards: u32,
}

impl Rig {
    fn new(codec: LinkCodec, pin: &str) -> Self {
        let exact = matches!(codec, LinkCodec::Lossless);
        let sender = Arc::new(
            LinkSender::start(SenderConfig {
                name: "stress".into(),
                port: free_port(),
                pin: pin.into(),
                width: W,
                height: H,
                fps: FPS,
                codec,
                audio: true,
                ffmpeg: "ffmpeg".into(),
                external_stream: false,
            })
            .expect("sender"),
        );
        let (weather, stop, still) = (
            Arc::new(Weather::default()),
            Arc::<AtomicBool>::default(),
            Arc::<AtomicBool>::default(),
        );
        let port = proxy(sender.port, weather.clone(), stop.clone());
        let heard = Arc::<AtomicU64>::default();
        let h = heard.clone();
        let receiver = LinkReceiver::start(
            &format!("127.0.0.1:{port}"),
            pin,
            "ffmpeg".into(),
            Some(Arc::new(move |s: &[f32]| {
                h.fetch_add(s.len() as u64, Relaxed);
            })),
        );
        let feeder = {
            let (sender, stop, still) = (sender.clone(), stop.clone(), still.clone());
            std::thread::spawn(move || {
                let pictures: Vec<Vec<u8>> = (0..64).map(picture).collect();
                let tone = vec![0.1f32; 48_000 / FPS as usize * 2];
                let mut n = 0u32;
                let mut last = VideoFrame::new(W, H, picture(0));
                let started = Instant::now();
                let mut refreshed = Instant::now();
                for tick in 0u64.. {
                    if stop.load(Relaxed) {
                        break;
                    }
                    if !still.load(Relaxed) {
                        n += 1;
                        let mut p = pictures[n as usize % 64].clone();
                        p[..4].copy_from_slice(&n.to_le_bytes());
                        last = VideoFrame::new(W, H, p);
                        refreshed = Instant::now();
                    } else if refreshed.elapsed() > Duration::from_secs(1) {
                        // The engine draws a still scene once a second.
                        last = VideoFrame::new(W, H, last.data.to_vec());
                        refreshed = Instant::now();
                    }
                    sender.push_frame(&last);
                    sender.push_audio(&tone);
                    let due = Duration::from_secs_f64(tick as f64 / f64::from(FPS));
                    std::thread::sleep(due.saturating_sub(started.elapsed()));
                }
            })
        };
        Self {
            sender,
            receiver,
            weather,
            stop,
            still,
            exact,
            heard,
            feeder: Some(feeder),
        }
    }

    /// Draws the source like an engine does for `time`, and checks what it is given.
    fn watch(&self, time: Duration) -> Seen {
        let until = Instant::now() + time;
        let mut seen = Seen::default();
        let (mut last, mut last_at) = (None, Instant::now());
        while Instant::now() < until {
            if let Some(f) = self.receiver.latest_frame() {
                let ptr = Arc::as_ptr(&f.data);
                if last.as_ref().is_none_or(|(p, _): &(_, u32)| *p != ptr) {
                    let n = self.check(&f, &mut seen);
                    if last.is_some_and(|(_, before)| n < before) {
                        seen.backwards += 1;
                    }
                    last = Some((ptr, n));
                    seen.pictures += 1;
                    seen.gap = seen.gap.max(last_at.elapsed());
                    last_at = Instant::now();
                }
            }
            std::thread::sleep(Duration::from_micros(16_600));
        }
        seen.gap = seen.gap.max(last_at.elapsed());
        seen
    }

    fn check(&self, f: &VideoFrame, seen: &mut Seen) -> u32 {
        if !self.exact {
            return 0;
        }
        let n = u32::from_le_bytes(f.data[..4].try_into().unwrap());
        let mut want = picture(n % 64);
        want[..4].copy_from_slice(&n.to_le_bytes());
        if *f.data != want {
            seen.wrong += 1;
        }
        n
    }

    fn wait(&self, time: Duration) -> bool {
        let until = Instant::now() + time;
        while Instant::now() < until {
            if self.receiver.latest_frame().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(f) = self.feeder.take() {
            let _ = f.join();
        }
    }
}

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// (threads, open files, resident MB) of this process, where the system says.
fn holding() -> (usize, usize, f64) {
    let count = |p: &str| std::fs::read_dir(p).map_or(0, |d| d.count());
    let mb = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            let l = s.lines().find(|l| l.starts_with("VmRSS"))?;
            l.split_whitespace().nth(1)?.parse::<f64>().ok()
        })
        .unwrap_or(0.0)
        / 1024.0;
    (count("/proc/self/task"), count("/proc/self/fd"), mb)
}

fn jpeg() -> LinkCodec {
    LinkCodec::Jpeg {
        quality: 85,
        full_chroma: false,
    }
}

fn x264() -> LinkCodec {
    LinkCodec::Hardware {
        encoder: "libx264".into(),
        bitrate_kbps: 6_000,
        preset: 1,
    }
}

type Verdict = Result<String, String>;

fn verdict(good: bool, text: String) -> Verdict {
    if good {
        Ok(text)
    } else {
        Err(text)
    }
}

/// A clean network: every picture right, no gaps.
fn clean(secs: u64) -> Verdict {
    let mut text = String::new();
    for (name, codec, pin) in [
        ("jpeg", jpeg(), ""),
        ("jpeg+pin", jpeg(), "stress-1234"),
        ("lossless+pin", LinkCodec::Lossless, "stress-1234"),
    ] {
        let r = Rig::new(codec, pin);
        if !r.wait(Duration::from_secs(10)) {
            return Err(format!("{name}: no picture"));
        }
        r.watch(Duration::from_secs(1));
        let s = r.watch(Duration::from_secs(secs / 3));
        let rate = f64::from(s.pictures) / (secs / 3) as f64;
        text += &format!(
            "{name}: {rate:.0} pictures/s, longest gap {} ms, latency {} ms; ",
            s.gap.as_millis(),
            r.receiver.stats.latency_ms.load(Relaxed)
        );
        if s.wrong + s.backwards > 0 || rate < 50.0 || s.gap > Duration::from_millis(250) {
            return Err(format!("{text}{s:?}"));
        }
    }
    Ok(text)
}

/// Too little bandwidth for lossless: it may drop pictures, but never show a wrong one.
fn squeeze(secs: u64) -> Verdict {
    let r = Rig::new(LinkCodec::Lossless, "");
    if !r.wait(Duration::from_secs(10)) {
        return Err("no picture".into());
    }
    let mut all = Seen::default();
    for (i, rate) in [12, 5, 0, 8, 20, 0].iter().cycle().enumerate() {
        if i as u64 >= secs {
            break;
        }
        r.weather.rate.store(rate * 1_000_000, Relaxed);
        let s = r.watch(Duration::from_secs(1));
        all.pictures += s.pictures;
        all.wrong += s.wrong;
        all.backwards += s.backwards;
        all.gap = all.gap.max(s.gap);
    }
    verdict(
        all.wrong + all.backwards == 0 && all.pictures > secs as u32,
        format!(
            "{} pictures, {} wrong, {} backwards, longest gap {} ms, {} reconnects",
            all.pictures,
            all.wrong,
            all.backwards,
            all.gap.as_millis(),
            r.receiver.stats.unexpected_disconnects.load(Relaxed)
        ),
    )
}

/// The connection freezes for a moment, again and again: the picture must go on, and the delay must not
/// stay behind.
fn freezes(secs: u64) -> Verdict {
    let r = Rig::new(jpeg(), "stress-1234");
    if !r.wait(Duration::from_secs(10)) {
        return Err("no picture".into());
    }
    r.watch(Duration::from_secs(2));
    let before = r.receiver.stats.latency_ms.load(Relaxed);
    let (mut worst, mut pictures) = (Duration::ZERO, 0);
    let until = Instant::now() + Duration::from_secs(secs);
    let mut i = 0u64;
    while Instant::now() < until {
        let freeze = [60u64, 250, 900, 120, 2_500][i as usize % 5];
        i += 1;
        r.weather.frozen.store(true, Relaxed);
        r.watch(Duration::from_millis(freeze));
        r.weather.frozen.store(false, Relaxed);
        let s = r.watch(Duration::from_millis(1_500));
        pictures += s.pictures;
        worst = worst.max(s.gap);
    }
    r.watch(Duration::from_secs(12));
    let after = r.receiver.stats.latency_ms.load(Relaxed);
    verdict(
        pictures as u64 > i * 40 && after < before + 60 && worst < Duration::from_millis(900),
        format!(
            "{i} freezes; {pictures} pictures between them; back within {} ms at worst; delay {before} ms before, {after} ms after",
            worst.as_millis()
        ),
    )
}

/// The connection is cut every few hundred milliseconds. Nothing may pile up.
fn cuts(secs: u64) -> Verdict {
    let r = Rig::new(LinkCodec::Lossless, "stress-1234");
    if !r.wait(Duration::from_secs(10)) {
        return Err("no picture".into());
    }
    let mut base = None;
    let (mut n, mut worst, mut wrong, mut back) = (0u32, Duration::ZERO, 0, 0);
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        r.weather.cut.fetch_add(1, Relaxed);
        let cut = Instant::now();
        n += 1;
        // The old picture goes with the connection; then a new one comes.
        while r.receiver.latest_frame().is_some() && cut.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(2));
        }
        if !r.wait(Duration::from_secs(6)) {
            return Err(format!(
                "cut {n}: no picture for 6 s ({:?})",
                r.receiver.stats.error.lock()
            ));
        }
        back += 1;
        worst = worst.max(cut.elapsed());
        wrong += r.watch(Duration::from_millis(150)).wrong;
        if n == 10 {
            base = Some(holding());
        }
    }
    let (now, base) = (holding(), base.unwrap_or_else(holding));
    verdict(
        wrong == 0 && now.0 <= base.0 + 6 && now.1 <= base.1 + 12 && now.2 < base.2 + 40.0,
        format!(
            "{n} cuts, {back} returns, {} ms at worst, {wrong} wrong pictures; threads {} -> {}, files {} -> {}, memory {:.0} -> {:.0} MB",
            worst.as_millis(), base.0, now.0, base.1, now.1, base.2, now.2
        ),
    )
}

/// Flipped bits. With a PIN every one is caught; without, a damaged JPEG may show, but nothing may break.
fn damage(secs: u64) -> Verdict {
    let mut text = String::new();
    for (name, codec, pin) in [
        ("pin", LinkCodec::Lossless, "stress-1234"),
        ("open", jpeg(), ""),
    ] {
        let r = Rig::new(codec, pin);
        if !r.wait(Duration::from_secs(10)) {
            return Err(format!("{name}: no picture"));
        }
        let (mut wrong, mut n) = (0, 0);
        let until = Instant::now() + Duration::from_secs(secs / 2);
        while Instant::now() < until {
            r.weather.corrupt.store(true, Relaxed);
            n += 1;
            wrong += r.watch(Duration::from_millis(700)).wrong;
        }
        let ok = r.wait(Duration::from_secs(8));
        text += &format!("{name}: {n} hits, {wrong} wrong pictures shown; ");
        if !ok || wrong > 0 {
            return Err(format!("{text}recovered: {ok}"));
        }
    }
    Ok(text)
}

/// Strangers knock on the port with garbage, silence and half messages while somebody is watching.
fn strangers(secs: u64) -> Verdict {
    let r = Rig::new(jpeg(), "stress-1234");
    if !r.wait(Duration::from_secs(10)) {
        return Err("no picture".into());
    }
    r.watch(Duration::from_secs(1));
    let base = holding();
    let stop = Arc::new(AtomicBool::new(false));
    let port = r.sender.port;
    let knocks = Arc::<AtomicU64>::default();
    let threads: Vec<_> = (0..6)
        .map(|i| {
            let (stop, knocks) = (stop.clone(), knocks.clone());
            std::thread::spawn(move || {
                let mut quiet = Vec::new();
                while !stop.load(Relaxed) {
                    if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) {
                        knocks.fetch_add(1, Relaxed);
                        match i % 3 {
                            0 => drop(s.write_all(&[0xFF; 64])),
                            1 => drop(s.write_all(&[0, 0, 0, 32, 1, 2, 3])),
                            _ => quiet.push(s),
                        }
                        quiet.truncate(20);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
        })
        .collect();
    let s = r.watch(Duration::from_secs(secs));
    stop.store(true, Relaxed);
    for t in threads {
        let _ = t.join();
    }
    r.watch(Duration::from_secs(7));
    let now = holding();
    let rate = f64::from(s.pictures) / secs as f64;
    verdict(
        rate > 40.0 && now.0 <= base.0 + 4,
        format!(
            "{} knocks; the real one kept {rate:.0} pictures/s, longest gap {} ms; threads {} -> {}",
            knocks.load(Relaxed), s.gap.as_millis(), base.0, now.0
        ),
    )
}

/// Another scene is shown for a while, then the Link's again. The picture must be there at once and
/// new ones must follow, whatever the codec and even when the scene is still.
fn away(_: u64) -> Verdict {
    let mut text = String::new();
    let mut good = true;
    for (name, codec) in [
        ("jpeg", jpeg()),
        ("lossless", LinkCodec::Lossless),
        ("x264", x264()),
    ] {
        for still in [false, true] {
            let r = Rig::new(codec.clone(), "");
            if !r.wait(Duration::from_secs(20)) {
                return Err(format!("{name}: no picture"));
            }
            r.watch(Duration::from_secs(3));
            r.still.store(still, Relaxed);
            r.watch(Duration::from_secs(2));
            std::thread::sleep(Duration::from_secs(4));
            let at_once = r.receiver.latest_frame().is_some();
            let errors = r.receiver.stats.decode_errors.load(Relaxed);
            // Something new has to show even if the scene stays still: the sender moves again soon.
            r.watch(Duration::from_millis(500));
            r.still.store(false, Relaxed);
            let moved = Instant::now();
            let first = r.receiver.latest_frame().map(|f| Arc::as_ptr(&f.data));
            while r.receiver.latest_frame().map(|f| Arc::as_ptr(&f.data)) == first
                && moved.elapsed() < Duration::from_secs(12)
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            let took = moved.elapsed();
            let bad = r.receiver.stats.decode_errors.load(Relaxed) - errors;
            let lost = r.receiver.stats.unexpected_disconnects.load(Relaxed);
            let ok = at_once && took < Duration::from_millis(1_500) && lost == 0 && bad == 0;
            good &= ok;
            text += &format!(
                "{name}{}: there at once {at_once}, moving after {} ms, {lost} reconnects{}; ",
                if still { " (still)" } else { "" },
                took.as_millis(),
                if ok { "" } else { "  <-- BAD" }
            );
        }
    }
    verdict(good, text)
}

/// Hours in miniature: moving and still, watched and not, for as long as asked. Memory must level off.
fn soak(secs: u64) -> Verdict {
    let r = Rig::new(jpeg(), "stress-1234");
    if !r.wait(Duration::from_secs(10)) {
        return Err("no picture".into());
    }
    let started = Instant::now();
    let mut base = None;
    let mut worst = Duration::ZERO;
    let (mut heard, mut listened) = (0, 0.0);
    let mut i = 0;
    while started.elapsed() < Duration::from_secs(secs) {
        r.still.store(i % 4 == 2, Relaxed);
        let (h, t) = (r.heard.load(Relaxed), Instant::now());
        let s = r.watch(Duration::from_secs(5));
        heard += r.heard.load(Relaxed) - h;
        listened += t.elapsed().as_secs_f64();
        if i % 4 != 2 && i % 4 != 3 {
            worst = worst.max(s.gap);
        }
        i += 1;
        if base.is_none() && started.elapsed().as_secs() * 4 > secs {
            base = Some(holding());
        }
    }
    let (now, base) = (holding(), base.unwrap());
    let sound = heard as f64 / (listened * 96_000.0) * 100.0;
    verdict(
        now.2 < base.2 + 12.0
            && now.0 <= base.0
            && worst < Duration::from_millis(300)
            && (97.0..103.0).contains(&sound),
        format!(
            "{secs} s; longest gap {} ms; {sound:.1} % of the sound; threads {} -> {}, files {} -> {}, memory {:.1} -> {:.1} MB; {} reconnects",
            worst.as_millis(), base.0, now.0, base.1, now.1, base.2, now.2,
            r.receiver.stats.unexpected_disconnects.load(Relaxed)
        ),
    )
}

/// Links that are made and removed, over and over: nothing of the old ones may stay.
fn remakes(secs: u64) -> Verdict {
    let started = Instant::now();
    let (mut n, mut base) = (0u32, None);
    let codecs = [jpeg(), LinkCodec::Lossless, x264()];
    while started.elapsed() < Duration::from_secs(secs) || n < 12 {
        let r = Rig::new(codecs[n as usize % 3].clone(), "stress-1234");
        if !r.wait(Duration::from_secs(15)) {
            return Err(format!("link {n}: no picture"));
        }
        r.watch(Duration::from_millis(300));
        drop(r);
        n += 1;
        if n == 6 {
            std::thread::sleep(Duration::from_millis(500));
            base = Some(holding());
        }
    }
    std::thread::sleep(Duration::from_millis(500));
    let (now, base) = (holding(), base.expect("more than six"));
    verdict(
        now.0 <= base.0 && now.1 <= base.1 && now.2 < base.2 + 30.0,
        format!(
            "{n} links; threads {} -> {}, files {} -> {}, memory {:.0} -> {:.0} MB",
            base.0, now.0, base.1, now.1, base.2, now.2
        ),
    )
}

type Scenario = (&'static str, fn(u64) -> Verdict, u64);

fn main() {
    let all: [Scenario; 9] = [
        ("clean", clean, 15),
        ("squeeze", squeeze, 24),
        ("freezes", freezes, 20),
        ("cuts", cuts, 25),
        ("damage", damage, 20),
        ("strangers", strangers, 10),
        ("away", away, 0),
        ("remakes", remakes, 30),
        ("soak", soak, 40),
    ];
    let want = std::env::args().nth(1);
    let secs = std::env::args().nth(2).and_then(|s| s.parse().ok());
    let mut failed = false;
    for (name, run, default) in all {
        if want.as_deref().is_some_and(|w| w != name) {
            continue;
        }
        let (word, text) = match run(secs.unwrap_or(default)) {
            Ok(t) => ("ok  ", t),
            Err(t) => {
                failed = true;
                ("FAIL", t)
            }
        };
        println!("{word} {name}: {text}");
    }
    std::process::exit(i32::from(failed));
}

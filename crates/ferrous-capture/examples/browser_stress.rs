//! Browser sources under stress, with the real browser: many at once, made and removed over and over,
//! pages that crash, and a PC too busy to answer. After each, how many browsers and processes are there,
//! and how much memory do they hold?
//!
//! ```text
//! cargo run --release -p ferrous-capture --example browser_stress           # every scenario
//! cargo run --release -p ferrous-capture --example browser_stress -- crowd  # one of them
//! ```
//!
//! Prints one line per scenario and exits with 1 if any failed.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use ferrous_capture::browser::BrowserSource;
use ferrous_capture::Source;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// What our browsers hold right now.
#[derive(Clone, Copy, Debug, Default)]
#[allow(dead_code)]
struct Held {
    browsers: usize,
    processes: usize,
    mb: u64,
}

fn system() -> System {
    let mut sys = System::new().expect("process list");
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::Always)
            .with_memory(),
    );
    sys
}

/// The browsers' own first processes: started with one of our profiles, and not a helper.
fn roots(sys: &System) -> Vec<sysinfo::Pid> {
    sys.processes()
        .values()
        .filter(|p| p.thread_kind().is_none())
        .filter(|p| {
            let has = |start: &str, inside: &str| {
                p.cmd().iter().any(|a| {
                    let a = a.to_string_lossy();
                    a.starts_with(start) && a.contains(inside)
                })
            };
            has("--user-data-dir=", "ferrous-browser-") && !has("--type=", "")
        })
        .map(|p| p.pid())
        .collect()
}

fn held() -> Held {
    let sys = system();
    let roots = roots(&sys);
    let mut h = Held {
        browsers: roots.len(),
        ..Held::default()
    };
    for p in sys.processes().values() {
        if p.thread_kind().is_some() {
            continue;
        }
        let mut at = Some(p.pid());
        while let Some(pid) = at {
            if roots.contains(&pid) {
                h.processes += 1;
                h.mb += p.memory() / 1_000_000;
                break;
            }
            at = sys.process(pid).and_then(|p| p.parent());
        }
    }
    h
}

/// A small web server for test pages: `/clock` keeps moving, anything else does not.
fn pages() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            std::thread::spawn(move || answer(s));
        }
    });
    port
}

fn answer(mut s: TcpStream) {
    let mut buf = [0u8; 4096];
    let Ok(n) = s.read(&mut buf) else { return };
    let request = String::from_utf8_lossy(&buf[..n]);
    let body = if request.starts_with("GET /clock") {
        "<body style='margin:0;font:80px sans-serif;color:#fff'><div id=a></div><script>let n=0;\
         (function f(){a.textContent=++n;a.style.marginLeft=(n%300)+'px';requestAnimationFrame(f)})()\
         </script>"
    } else if request.starts_with("GET /popups") {
        "<body style='font:80px sans-serif;color:#fff'>popups<script>\
         setInterval(()=>window.open('/still?'+Math.random(),'_blank'),200)</script>"
    } else {
        "<body style='margin:0;font:80px sans-serif;color:#fff'>still"
    };
    let _ = write!(
        s,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn page(port: u16, path: &str) -> String {
    format!("http://127.0.0.1:{port}/{path}")
}

fn open(url: &str) -> anyhow::Result<BrowserSource> {
    BrowserSource::start(url, 640, 360, 30, "", false)
}

fn shows(s: &mut BrowserSource, time: Duration) -> bool {
    let until = Instant::now() + time;
    while Instant::now() < until {
        if s.latest_frame().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// A source that stays while others come and go.
fn one_that_stays(port: u16) -> Result<BrowserSource, String> {
    let mut s = open(&page(port, "clock")).map_err(|e| e.to_string())?;
    if !shows(&mut s, Duration::from_secs(20)) {
        return Err("no picture".into());
    }
    std::thread::sleep(Duration::from_secs(1));
    Ok(s)
}

/// What is left a moment after the last source is gone.
fn left() -> Held {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let h = held();
        if h.processes == 0 || Instant::now() > until {
            return h;
        }
        std::thread::sleep(Duration::from_millis(200));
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

/// Twelve sources, opened all at once: one browser.
fn crowd(port: u16) -> Verdict {
    let threads: Vec<_> = (0..12)
        .map(|i| std::thread::spawn(move || open(&page(port, &format!("clock?{i}")))))
        .collect();
    let mut all = Vec::new();
    for t in threads {
        all.push(t.join().unwrap().map_err(|e| e.to_string())?);
    }
    let mut showing = 0;
    for s in &mut all {
        showing += u32::from(shows(s, Duration::from_secs(30)));
    }
    let h = held();
    drop(all);
    let left = left();
    verdict(
        showing == 12 && h.browsers == 1 && left.processes == 0,
        format!("{showing}/12 show a picture; {h:?}; after closing them {left:?}"),
    )
}

/// Waits for the processes of closed pages to go, which takes the browser a few seconds.
fn settle(before: Held) -> (Held, Duration) {
    let at = Instant::now();
    loop {
        let now = held();
        if now.processes <= before.processes + 1 || at.elapsed() > Duration::from_secs(30) {
            return (now, at.elapsed());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// One source stays; many others come and go beside it.
fn churn(port: u16) -> Verdict {
    let stays = one_that_stays(port)?;
    let before = held();
    let mut worst = before;
    for i in 0..120 {
        let s = open(&page(port, &format!("still?{i}"))).map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(if i % 3 == 0 { 0 } else { 60 }));
        drop(s);
        if i % 10 == 9 {
            let h = held();
            worst.processes = worst.processes.max(h.processes);
            worst.browsers = worst.browsers.max(h.browsers);
            worst.mb = worst.mb.max(h.mb);
        }
    }
    let (after, settled) = settle(before);
    drop(stays);
    let left = left();
    verdict(
        after.processes <= before.processes + 2 && worst.browsers == 1 && left.processes == 0,
        format!(
            "before {before:?}, worst {worst:?}, after {settled:.0?} {after:?}, closed {left:?}"
        ),
    )
}

/// A page that crashes: notice it, then refuse an immediate retry while other pages keep running.
fn crash(port: u16) -> Verdict {
    let mut stays = one_that_stays(port)?;
    let before = held();
    let mut source = open("chrome://crash").map_err(|e| e.to_string())?;
    let at = Instant::now();
    while source.is_alive() && at.elapsed() < Duration::from_secs(12) {
        let _ = source.latest_frame();
        std::thread::sleep(Duration::from_millis(50));
    }
    let noticed = !source.is_alive();
    let elapsed = at.elapsed();
    drop(source);
    // A crash puts this URL on backoff. Four immediate retries would test the backoff,
    // not crash detection, and their transient renderer processes distort the count.
    let retry_blocked = open("chrome://crash").is_err();
    let other_alive = stays.is_alive() && stays.latest_frame().is_some();
    let (after, settled) = settle(before);
    drop(stays);
    let left = left();
    verdict(
        noticed
            && elapsed < Duration::from_secs(12)
            && retry_blocked
            && other_alive
            && after.processes <= before.processes + 2
            && left.processes == 0,
        format!(
            "noticed {noticed} in {elapsed:?}, retry blocked {retry_blocked}, other alive {other_alive}; before {before:?}, after {settled:.0?} {after:?}, closed {left:?}"
        ),
    )
}

/// A page that keeps opening windows.
fn popups(port: u16) -> Verdict {
    let mut stays = one_that_stays(port)?;
    let before = held();
    let mut s = open(&page(port, "popups")).map_err(|e| e.to_string())?;
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until {
        let _ = (s.latest_frame(), stays.latest_frame());
        std::thread::sleep(Duration::from_millis(30));
    }
    let during = held();
    drop(s);
    let (after, _) = settle(before);
    drop(stays);
    let left = left();
    verdict(
        during.processes <= before.processes + 6
            && after.processes <= before.processes + 2
            && left.processes == 0,
        format!("before {before:?}, during {during:?}, after {after:?}, closed {left:?}"),
    )
}

/// The PC is so busy that the browser does not answer, and the engine tries again and again (every two
/// seconds, as it does). When it is over, only what is in use may be there.
#[cfg(unix)]
fn busy(port: u16) -> Verdict {
    let stays = one_that_stays(port)?;
    let before = held();
    let root = roots(&system())[0].as_u32();
    let signal = |s: &str| {
        let _ = std::process::Command::new("kill")
            .args([s, &root.to_string()])
            .status();
    };
    signal("-STOP");
    let mut tries = 0;
    let mut waiting: Vec<BrowserSource> = Vec::new();
    let until = Instant::now() + Duration::from_secs(40);
    let mut worst = 0;
    while Instant::now() < until {
        tries += 1;
        if let Ok(s) = open(&page(port, &format!("clock?busy{tries}"))) {
            waiting.push(s);
        }
        // Dead ones are thrown away and replaced, as the engine does.
        waiting.retain(|s| s.is_alive());
        worst = worst.max(held().browsers);
        std::thread::sleep(Duration::from_secs(2));
    }
    signal("-CONT");
    std::thread::sleep(Duration::from_secs(4));
    drop(waiting);
    std::thread::sleep(Duration::from_secs(4));
    let after = held();
    drop(stays);
    let left = left();
    verdict(
        after.processes <= before.processes + 2 && worst <= 1 && left.processes == 0,
        format!("{tries} tries in 40 s, {worst} browsers at worst; before {before:?}, after {after:?}, closed {left:?}"),
    )
}

type Scenario = (&'static str, fn(u16) -> Verdict);

fn main() {
    let port = pages();
    let all: &[Scenario] = &[
        ("crowd", crowd),
        ("churn", churn),
        ("crash", crash),
        ("popups", popups),
        #[cfg(unix)]
        ("busy", busy),
    ];
    let want = std::env::args().nth(1);
    let mut failed = false;
    for (name, run) in all {
        if want.as_deref().is_some_and(|w| w != *name) {
            continue;
        }
        match run(port) {
            Ok(t) => println!("ok   {name}: {t}"),
            Err(t) => {
                failed = true;
                println!("FAIL {name}: {t}");
            }
        }
    }
    std::process::exit(i32::from(failed));
}

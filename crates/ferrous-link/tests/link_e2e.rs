//! Real sender ↔ receiver over loopback TCP.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrous_core::{LinkCodec, VideoFrame};
use ferrous_link::sender::SenderConfig;
use ferrous_link::{LinkReceiver, LinkSender};
use parking_lot::Mutex;

fn cfg(name: &str, codec: LinkCodec, pin: &str) -> SenderConfig {
    SenderConfig {
        name: name.into(),
        codec,
        width: 320,
        height: 180,
        fps: 30,
        port: 0,
        pin: pin.into(),
        audio: true,
        ffmpeg: PathBuf::from("ffmpeg"),
        external_stream: false,
    }
}

fn frame(t: u8) -> VideoFrame {
    frame_at(320, 180, t)
}

/// A BGRA test picture at `w`×`h`: red = `t`, green = x, blue = 200, and a dark left edge so a
/// shifted or stale picture is visible in a pixel check.
fn frame_at(w: u32, h: u32, t: u8) -> VideoFrame {
    let mut d = vec![0u8; (w * h * 4) as usize];
    let stride = w as usize;
    for (i, px) in d.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px.copy_from_slice(&[
            t,
            (i % stride) as u8,
            200,
            if i % stride < 20 { 64 } else { 255 },
        ]);
    }
    VideoFrame::new(w, h, d)
}

/// Pumps frames until the receiver has one (or times out).
fn pump(s: &LinkSender, r: &LinkReceiver, f: &VideoFrame, secs: u64) -> Option<VideoFrame> {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        s.push_frame(f);
        std::thread::sleep(Duration::from_millis(33));
        if let Some(got) = r.latest_frame() {
            return Some(got);
        }
    }
    None
}

#[test]
fn jpeg_link_with_pin_audio_and_stats() {
    let s = LinkSender::start(cfg(
        "Gaming PC",
        LinkCodec::Jpeg {
            quality: 90,
            full_chroma: false,
        },
        "4321",
    ))
    .unwrap();
    let heard: Arc<Mutex<Vec<f32>>> = Arc::default();
    let h2 = heard.clone();
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{}", s.port),
        "4321",
        PathBuf::from("ffmpeg"),
        Some(Arc::new(move |a: &[f32]| h2.lock().extend_from_slice(a))),
    );
    let f = frame(100);
    let got = pump(&s, &r, &f, 10).expect("no frame received");
    assert_eq!((got.width, got.height), (320, 180));
    assert!(
        (got.data[0] as i32 - 100).abs() < 8,
        "blue channel ~100, got {}",
        got.data[0]
    );
    for _ in 0..30 {
        s.push_frame(&f);
        s.push_audio(&[0.5f32; 960]);
        std::thread::sleep(Duration::from_millis(40));
    }
    let a = heard.lock();
    assert!(!a.is_empty(), "audio arrived");
    assert!((a[0] - 0.5).abs() < 0.001);
    assert!(r.stats.connected.load(Ordering::Relaxed));
    assert_eq!(*r.stats.sender_name.lock(), "Gaming PC");
    // Populated, not bounded (`HUNT-TESTS` §2 #2/#3): a 200 ms RTT and a 500 ms latency are
    // budgets, and a loaded machine misses them without the code being wrong. `latency_ms` is set
    // on every decoded frame, so it must be populated here. `rtt_ms` comes from a PING/PONG
    // (receiver.rs:4362) that this test does not wait for, so it is not asserted at all — the old
    // `< 200` passed because the value was 0, which is exactly the false confidence to avoid.
    assert!(
        r.stats.latency_ms.load(Ordering::Relaxed) > 0,
        "the latency was measured"
    );
    // B11 receive-path counters and rolling p50/p95 are populated from real traffic.
    assert!(
        r.stats.frames_received.load(Ordering::Relaxed) > 0,
        "frames received"
    );
    assert!(
        r.stats.frames_decoded.load(Ordering::Relaxed) > 0,
        "frames decoded"
    );
    assert!(
        r.stats.frames_displayed.load(Ordering::Relaxed) > 0,
        "frames displayed"
    );
    let (d50, d95) = r
        .stats
        .recv_to_decode_percentiles()
        .expect("receive->decode samples");
    let (p50, p95) = r
        .stats
        .recv_to_display_percentiles()
        .expect("receive->display samples");
    assert!(d50 <= d95 && p50 <= p95);
    assert!(r.stats.last_frame_received_us.load(Ordering::Relaxed) > 0);
    assert!(r.stats.last_frame_decoded_us.load(Ordering::Relaxed) > 0);
    assert!(r.stats.last_frame_displayed_us.load(Ordering::Relaxed) > 0);
    // Connection quality is populated from the same traffic, and its numbers are ordered. Loss is
    // deliberately not asserted to be zero: a sender that skips a frame at its own cadence is
    // indistinguishable from one that lost a frame on the wire (see quality.rs).
    let q = r.quality();
    assert!(q.samples > 0, "{q:?}");
    assert!(q.window_ms > 0.0, "{q:?}");
    assert!(q.decode_p50_ms > 0.0, "{q:?}");
    assert!(
        q.decode_p50_ms <= q.decode_p95_ms && q.decode_p95_ms <= q.decode_p99_ms,
        "{q:?}"
    );
    assert!(q.late_permille <= 1000 && q.loss_permille <= 1000, "{q:?}");
    println!("receive-path {}", r.stats.stats_line());
    assert_eq!(s.stats.clients.load(Ordering::Relaxed), 1);
    assert!(s.stats.kbps.load(Ordering::Relaxed) > 0);
    println!(
        "latency {} ms, rtt {} ms, {} kbps",
        r.stats.latency_ms.load(Ordering::Relaxed),
        r.stats.rtt_ms.load(Ordering::Relaxed),
        r.stats.kbps.load(Ordering::Relaxed)
    );
}

#[test]
fn wrong_or_missing_pin_is_refused() {
    let s = LinkSender::start(cfg(
        "Locked",
        LinkCodec::Jpeg {
            quality: 80,
            full_chroma: false,
        },
        "1111",
    ))
    .unwrap();
    let addr = format!("127.0.0.1:{}", s.port);
    let wrong = LinkReceiver::start(&addr, "2222", PathBuf::from("ffmpeg"), None);
    let none = LinkReceiver::start(&addr, "", PathBuf::from("ffmpeg"), None);
    assert!(pump(&s, &wrong, &frame(1), 3).is_none());
    std::thread::sleep(Duration::from_millis(300));
    let e1 = wrong.stats.error.lock().clone().unwrap_or_default();
    let e2 = none.stats.error.lock().clone().unwrap_or_default();
    assert!(!e1.is_empty(), "wrong PIN reported");
    assert!(e2.contains("PIN"), "{e2}");
    assert!(!wrong.stats.connected.load(Ordering::Relaxed));
}

#[test]
fn a_pin_receiver_refuses_an_unencrypted_sender() {
    let s = LinkSender::start(cfg(
        "Open",
        LinkCodec::Jpeg {
            quality: 90,
            full_chroma: false,
        },
        "",
    ))
    .unwrap();
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{}", s.port),
        "1234",
        PathBuf::from("ffmpeg"),
        None,
    );
    assert!(
        pump(&s, &r, &frame(1), 3).is_none(),
        "an unencrypted sender must not be accepted"
    );
    let e = r.stats.error.lock().clone().unwrap_or_default();
    assert!(e.contains("unencrypted"), "{e}");
}

#[test]
fn lossless_link_is_exact_including_alpha() {
    let s = LinkSender::start(cfg("Overlay", LinkCodec::Lossless, "")).unwrap();
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{}", s.port),
        "",
        PathBuf::from("ffmpeg"),
        None,
    );
    let f = frame(77);
    let got = pump(&s, &r, &f, 10).expect("no frame");
    assert_eq!(got.data, f.data);
}

#[test]
fn hardware_codec_stream_decodes() {
    if std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_err()
    {
        return;
    }
    let s = LinkSender::start(cfg(
        "H264",
        LinkCodec::Hardware {
            encoder: "libx264".into(),
            bitrate_kbps: 2000,
            preset: 6,
        },
        "",
    ))
    .unwrap();
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{}", s.port),
        "",
        PathBuf::from("ffmpeg"),
        None,
    );
    let f = frame(150);
    let got = pump(&s, &r, &f, 30).expect("no decoded frame from the H.264 link");
    assert_eq!((got.width, got.height), (320, 180));
    // Lossy, but colours should be close in the opaque area.
    let i = (90 * 320 + 200) * 4;
    assert!(
        (got.data[i + 2] as i32 - 200).abs() < 20,
        "red ~200, got {}",
        got.data[i + 2]
    );
}

/// A receiver that connects **mid-GOP** on a static scene: the sender serves the retained join
/// (tables + the newest keyframe and everything since it) on its next chunk, so the picture
/// arrives in about a second. Without it the joiner waits for the next *natural* keyframe —
/// a GOP is `fps × keyframe_interval` frames and a still picture feeds one frame a second, so
/// that wait is tens of seconds of wall time. This is the exact condition the runner's two
/// hardware tests timed out against (30 s GOP vs a 30.08 s pump), and the bound that keeps
/// the test honest: the pre-fix code cannot show a picture inside the window.
#[test]
fn a_mid_gop_receiver_gets_the_retained_join() {
    if std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_err()
    {
        return;
    }
    let s = LinkSender::start(cfg(
        "MidGOP",
        LinkCodec::Hardware {
            encoder: "libx264".into(),
            bitrate_kbps: 2000,
            preset: 6,
        },
        "",
    ))
    .unwrap();
    // One picture a second, forever: the scene never changes, so the stream is mid-GOP for
    // almost all of its life (keyframes 30 s apart in wall time at fps 30).
    let f = frame(200);
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        s.push_frame(&f);
        std::thread::sleep(Duration::from_millis(100));
    }
    // The receiver joins now — two seconds into a 30 s GOP.
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{}", s.port),
        "",
        PathBuf::from("ffmpeg"),
        None,
    );
    let got =
        pump(&s, &r, &f, 20).expect("a mid-GOP receiver never got the retained join's picture");
    assert_eq!((got.width, got.height), (320, 180));
    let i = (90 * 320 + 200) * 4;
    assert!(
        (got.data[i + 2] as i32 - 200).abs() < 20,
        "red ~200, got {}",
        got.data[i + 2]
    );
}

#[test]
fn discovered_by_name() {
    // Discovery uses a fixed port. Another Ferrous instance on this PC (or a parallel test) holding
    // it means beacons cannot be heard here: that is an environment skip, not a discovery failure.
    if std::net::UdpSocket::bind(("0.0.0.0", 47777)).is_err() {
        eprintln!("discovery port is already in use; skipping");
        return;
    }
    let s = LinkSender::start(cfg(
        "Discoverable PC",
        LinkCodec::Jpeg {
            quality: 80,
            full_chroma: false,
        },
        "",
    ))
    .unwrap();
    ferrous_link::discovery::start_listening();
    let mut found = false;
    // Senders announce once a second; CI runs test binaries concurrently and discovery is shared
    // by every process on the machine, so allow 10 s rather than assuming the first beacon lands.
    for _ in 0..100 {
        if ferrous_link::discovered()
            .iter()
            .any(|a| a.name == "Discoverable PC" && a.port == s.port)
        {
            found = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(found, "beacon heard: {:?}", ferrous_link::discovered());
    let r = LinkReceiver::start("Discoverable PC", "", PathBuf::from("ffmpeg"), None);
    assert!(pump(&s, &r, &frame(5), 10).is_some(), "connected by name");
}

#[test]
fn static_scene_repeats_and_late_joiners_get_the_picture() {
    for codec in [
        LinkCodec::Jpeg {
            quality: 90,
            full_chroma: false,
        },
        LinkCodec::Lossless,
    ] {
        let s = LinkSender::start(cfg("Static", codec.clone(), "")).unwrap();
        let f = frame(42);
        let first = LinkReceiver::start(
            &format!("127.0.0.1:{}", s.port),
            "",
            PathBuf::from("ffmpeg"),
            None,
        );
        assert!(
            pump(&s, &first, &f, 5).is_some(),
            "{codec:?}: first receiver gets a frame"
        );
        // Keep the picture static for a while, then a second receiver joins.
        for _ in 0..30 {
            s.push_frame(&f);
            std::thread::sleep(Duration::from_millis(10));
        }
        let late = LinkReceiver::start(
            &format!("127.0.0.1:{}", s.port),
            "",
            PathBuf::from("ffmpeg"),
            None,
        );
        let got = pump(&s, &late, &f, 5)
            .unwrap_or_else(|| panic!("{codec:?}: late joiner got no picture from a static scene"));
        if codec == LinkCodec::Lossless {
            assert_eq!(got.data, f.data, "lossless picture is exact");
        }
        let before = s.stats.bytes_sent.load(Ordering::Relaxed);
        for _ in 0..30 {
            s.push_frame(&f);
            std::thread::sleep(Duration::from_millis(10));
        }
        let per_frame = (s.stats.bytes_sent.load(Ordering::Relaxed) - before) / 30;
        assert!(
            per_frame < 200,
            "{codec:?}: static frames cost {per_frame} bytes each (should be tiny repeats)"
        );
        // Dropping each receiver must stop its thread, including one that joined a static scene.
        drop(late);
        drop(first);
        drop(s);
    }
}

/// Switching the encoder restarts the sender; a receiver that was watching
/// must come back with the new codec, on the same port, and show its picture.
#[test]
fn receiver_follows_encoder_switches() {
    if std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_err()
    {
        return;
    }
    let hw = |bitrate| LinkCodec::Hardware {
        encoder: "libx264".into(),
        bitrate_kbps: bitrate,
        preset: 6,
    };
    // A port of its own: the other tests start senders on the default range
    // in parallel and would take this one in the gap between two senders.
    let mut c0 = cfg("Switcher", hw(2000), "");
    c0.port = 47_930;
    let first = LinkSender::start(c0).unwrap();
    let port = first.port;
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{port}"),
        "",
        PathBuf::from("ffmpeg"),
        None,
    );
    assert!(
        pump(&first, &r, &frame(60), 15).is_some(),
        "no picture from the first encoder"
    );
    drop(first);

    for (n, codec) in [
        LinkCodec::Jpeg {
            quality: 90,
            full_chroma: false,
        },
        hw(3000),
        LinkCodec::Lossless,
        hw(2500),
    ]
    .into_iter()
    .enumerate()
    {
        let mut c = cfg("Switcher", codec, "");
        c.port = port;
        let s = LinkSender::start(c).unwrap();
        assert_eq!(
            s.port, port,
            "switch {n}: the sender must take its old port back"
        );
        // Only frames from the new sender count: forget the old picture.
        let marker = 120 + n as u8 * 20;
        let f = frame(marker);
        let end = Instant::now() + Duration::from_secs(20);
        let mut ok = false;
        while Instant::now() < end {
            s.push_frame(&f);
            std::thread::sleep(Duration::from_millis(33));
            if let Some(got) = r.latest_frame() {
                if (got.data[0] as i32 - marker as i32).abs() < 12 {
                    ok = true;
                    break;
                }
            }
        }
        assert!(
            ok,
            "switch {n}: the receiver never showed the new sender's picture"
        );
        drop(s);
    }
}

/// A sender that misbehaves (empty message, short audio, a zero-size lossless frame) must not
/// take the receiver down: it keeps running and reconnects.
#[test]
fn receiver_survives_a_hostile_sender() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let hello = br#"{"proto":4,"name":"evil","width":320,"height":180,"fps":30,"codec":"Lossless","audio":true,"encrypted":false}"#;
    let evil = std::thread::spawn(move || {
        let mut sessions = 0;
        listener.set_nonblocking(false).unwrap();
        let end = Instant::now() + Duration::from_secs(12);
        while sessions < 2 && Instant::now() < end {
            listener.set_nonblocking(true).unwrap();
            let Ok((mut s, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            };
            s.set_nonblocking(false).unwrap();
            let send = |s: &mut std::net::TcpStream, body: &[u8]| {
                s.write_all(&(body.len() as u32).to_be_bytes()).unwrap();
                s.write_all(body).unwrap();
            };
            send(&mut s, hello);
            let mut len = [0u8; 4];
            s.read_exact(&mut len).unwrap();
            let mut auth = vec![0u8; u32::from_be_bytes(len) as usize];
            s.read_exact(&mut auth).unwrap();
            send(&mut s, &[]); // zero-length message
            send(&mut s, &[4, 1, 2]); // audio, shorter than its timestamp
            let mut video = vec![2u8]; // VIDEO: header with a 0x0 picture, then junk
            video.extend_from_slice(&[0; 16]);
            video.extend_from_slice(&[1, 0xFF, 0xFF, 0xFF, 0xFF]);
            send(&mut s, &video);
            std::thread::sleep(Duration::from_millis(300));
            drop(s); // hang up: a healthy receiver reconnects
            sessions += 1;
        }
        sessions
    });
    let rx = LinkReceiver::start(&addr, "", PathBuf::from("ffmpeg"), None);
    assert_eq!(
        evil.join().unwrap(),
        2,
        "the receiver stopped reconnecting after hostile input"
    );
    drop(rx);
}

/// The receiver-side connection counters the dock publishes: a sender that hangs up is one
/// unexpected disconnect, and a sender that comes back on the same port is a reconnect with its
/// latency latched (from the end of the previous session, including the retry interval).
#[test]
fn a_dropped_sender_counts_an_unexpected_disconnect_and_the_next_one_a_reconnect() {
    let codec = || LinkCodec::Jpeg {
        quality: 80,
        full_chroma: false,
    };
    let s = LinkSender::start(cfg("Counting", codec(), "")).unwrap();
    let port = s.port;
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{port}"),
        "",
        PathBuf::from("ffmpeg"),
        None,
    );
    let f = frame(90);
    assert!(
        pump(&s, &r, &f, 10).is_some(),
        "the receiver never showed the sender's picture"
    );
    assert!(r.stats.connected.load(Ordering::Relaxed));
    assert_eq!(
        r.stats.unexpected_disconnects.load(Ordering::Relaxed),
        0,
        "a healthy session is not a disconnect"
    );
    assert!(
        r.stats.connect_ms.load(Ordering::Relaxed) < 10_000,
        "the connect latency is latched in ms"
    );
    assert!(
        r.stats.handoff_latency().is_some(),
        "the picture the consumer took is a hand-off sample"
    );

    drop(s); // deliberate hang-up: from the receiver this is an unexpected disconnect

    let end = Instant::now() + Duration::from_secs(8);
    while Instant::now() < end && r.stats.unexpected_disconnects.load(Ordering::Relaxed) == 0 {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        r.stats.unexpected_disconnects.load(Ordering::Relaxed),
        1,
        "the hung-up session counts exactly one unexpected disconnect"
    );
    assert!(!r.stats.connected.load(Ordering::Relaxed));
    assert_eq!(r.stats.connected_secs(), 0, "the connected clock stops");

    // A new sender on the same port: the receiver retries every 2 s and must count the reconnect.
    let mut c = cfg("Counting", codec(), "");
    c.port = port;
    let s2 = LinkSender::start(c).unwrap();
    let end = Instant::now() + Duration::from_secs(15);
    while Instant::now() < end && r.stats.reconnects.load(Ordering::Relaxed) == 0 {
        s2.push_frame(&f);
        std::thread::sleep(Duration::from_millis(33));
    }
    assert!(
        r.stats.reconnects.load(Ordering::Relaxed) >= 1,
        "the receiver did not reconnect after the sender returned"
    );
    assert!(
        r.stats.reconnect_ms.load(Ordering::Relaxed) > 0,
        "the reconnect latency includes the retry interval and must be latched"
    );
    // C10: the retry schedule is fast (250 ms) for the first window, so a returned sender comes back
    // in about a second instead of the old fixed 2 s sleep.
    assert!(
        r.stats.reconnect_ms.load(Ordering::Relaxed) <= 2_000,
        "reconnected after {} ms",
        r.stats.reconnect_ms.load(Ordering::Relaxed)
    );
    // C10's recovery half: the reconnected receiver shows a picture without waiting for a natural
    // refresh — the sender forces a keyframe/real picture for a joining client, which is the only
    // "keyframe request" the protocol needs (there is no wire message for it, by design).
    assert!(
        pump(&s2, &r, &f, 5).is_some(),
        "no picture after the reconnect (state {:?}, recv {}, dec {}, disp {}, sent {})",
        r.stats.session_state(),
        r.stats.frames_received.load(Ordering::Relaxed),
        r.stats.frames_decoded.load(Ordering::Relaxed),
        r.stats.frames_displayed.load(Ordering::Relaxed),
        s2.stats.frames_sent.load(Ordering::Relaxed),
    );
    assert_eq!(
        r.stats.session_state(),
        ferrous_link::receiver::LinkSession::Live,
        "the picture puts the session back to live"
    );
}

fn read_pake_share(port: u16) -> Vec<u8> {
    use std::io::Read;
    let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut len = [0u8; 4];
    c.read_exact(&mut len).unwrap();
    let mut body = vec![0u8; u32::from_be_bytes(len) as usize];
    c.read_exact(&mut body).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["proto"], 4);
    c.read_exact(&mut len).unwrap();
    let mut share = vec![0u8; u32::from_be_bytes(len) as usize];
    c.read_exact(&mut share).unwrap();
    share
}

/// Every connection must use fresh PAKE ephemeral secrets; the derived keys (and nonce counters,
/// which restart at 0) would otherwise repeat.
#[test]
fn each_connection_gets_a_fresh_pake_share() {
    let s = LinkSender::start(cfg(
        "Salty",
        LinkCodec::Jpeg {
            quality: 80,
            full_chroma: false,
        },
        "2468",
    ))
    .unwrap();
    let (a, b) = (read_pake_share(s.port), read_pake_share(s.port));
    assert!(!a.is_empty() && !b.is_empty());
    assert_ne!(a, b, "two connections shared a PAKE share");
}

/// A loopback proxy that changes the sender's `Hello` before the receiver sees it, then relays
/// everything else. Returns the port the receiver should connect to.
fn tampering_proxy(upstream: u16) -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let Ok((mut client, _)) = listener.accept() else {
            return;
        };
        let Ok(mut server) = std::net::TcpStream::connect(("127.0.0.1", upstream)) else {
            return;
        };
        // The first frame is the Hello. Parse it, change one field, and re-frame it.
        let mut len = [0u8; 4];
        if server.read_exact(&mut len).is_err() {
            return;
        }
        let mut body = vec![0u8; u32::from_be_bytes(len) as usize];
        if server.read_exact(&mut body).is_err() {
            return;
        }
        let Ok(mut hello) = serde_json::from_slice::<serde_json::Value>(&body) else {
            return;
        };
        hello["name"] = serde_json::Value::String("Tampered".into());
        let body = serde_json::to_vec(&hello).unwrap();
        let _ = client.write_all(&(body.len() as u32).to_be_bytes());
        let _ = client.write_all(&body);
        // Relay the rest both ways.
        let mut up = client.try_clone().unwrap();
        let mut down = server.try_clone().unwrap();
        let t = std::thread::spawn(move || {
            let _ = std::io::copy(&mut server, &mut up);
        });
        let _ = std::io::copy(&mut client, &mut down);
        let _ = t.join();
    });
    port
}

/// The Hello is the PAKE associated data: changing one field on the way must not produce a picture,
/// and the receiver must say the pairing failed.
#[test]
fn a_tampered_hello_is_refused() {
    let s = LinkSender::start(cfg(
        "Honest",
        LinkCodec::Jpeg {
            quality: 80,
            full_chroma: false,
        },
        "1357",
    ))
    .unwrap();
    let proxy = tampering_proxy(s.port);
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{proxy}"),
        "1357",
        PathBuf::from("ffmpeg"),
        None,
    );
    assert!(
        pump(&s, &r, &frame(3), 3).is_none(),
        "a changed Hello must not produce video"
    );
    std::thread::sleep(Duration::from_millis(300));
    let e = r
        .stats
        .error
        .lock()
        .clone()
        .unwrap_or_default()
        .to_lowercase();
    assert!(
        e.contains("pairing") || e.contains("confirmation"),
        "unexpected error: {e:?}"
    );
    assert!(!r.stats.connected.load(Ordering::Relaxed));
}

/// A peer that connects and never speaks must not stop others joining.
#[test]
fn a_silent_connection_does_not_block_real_receivers() {
    let s = LinkSender::start(cfg(
        "Busy",
        LinkCodec::Jpeg {
            quality: 80,
            full_chroma: false,
        },
        "",
    ))
    .unwrap();
    let _silent: Vec<_> = (0..3)
        .map(|_| std::net::TcpStream::connect(("127.0.0.1", s.port)).unwrap())
        .collect();
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{}", s.port),
        "",
        PathBuf::from("ffmpeg"),
        None,
    );
    assert!(
        pump(&s, &r, &frame(9), 4).is_some(),
        "a real receiver waited behind silent peers"
    );
}

/// A Hardware Link fed by the in-process GPU encoder stops promptly even while that encoder still
/// holds its channel open (restarting such a Link used to hang the settings window for good).
#[test]
fn externally_fed_link_stops_while_its_encoder_still_runs() {
    let mut c = cfg(
        "Restart",
        LinkCodec::Hardware {
            encoder: "hevc_nvenc".into(),
            bitrate_kbps: 20_000,
            preset: 6,
        },
        "",
    );
    c.external_stream = true;
    let s = LinkSender::start(c).expect("sender");
    let encoder_side = s.stream_input().expect("external input");
    // The encoder delivers a little, then keeps the channel open without sending (a static scene).
    let _ = encoder_side.send(vec![0x47; 188]);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(s);
        let _ = done_tx.send(());
    });
    assert!(
        done_rx.recv_timeout(Duration::from_secs(5)).is_ok(),
        "the Link stopped while its encoder still held the channel"
    );
    // And the encoder now finds the Link gone (it stops itself on that).
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while encoder_side.send(vec![0x47; 188]).is_ok() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        encoder_side.send(vec![0x47; 188]).is_err(),
        "the encoder's channel is closed"
    );
}

/// The in-process GPU encoder's path: MPEG-TS pushed into the sender (HEVC here, from a file made
/// with libx265 and wrapped by `EsMux`), decoded by a receiver.
#[test]
fn externally_fed_hevc_stream_decodes() {
    let Ok(ts) = std::fs::read("/tmp/tsx/out.ts") else {
        return;
    };
    let c = SenderConfig {
        width: 1280,
        height: 720,
        fps: 60,
        external_stream: true,
        ..cfg(
            "Ext",
            LinkCodec::Hardware {
                encoder: "hevc_nvenc".into(),
                bitrate_kbps: 20_000,
                preset: 6,
            },
            "",
        )
    };
    let s = LinkSender::start(c).unwrap();
    let input = s.stream_input().unwrap();
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{}", s.port),
        "",
        PathBuf::from("ffmpeg"),
        None,
    );
    let end = Instant::now() + Duration::from_secs(20);
    let mut got = 0;
    'outer: while Instant::now() < end {
        for chunk in ts.chunks(188 * 40) {
            input.send(chunk.to_vec()).unwrap();
            std::thread::sleep(Duration::from_millis(16));
            let _ = r.latest_frame();
            got = r.stats.frames.load(std::sync::atomic::Ordering::Relaxed);
            if got > 30 {
                break 'outer;
            }
        }
    }
    eprintln!("frames {got} error {:?}", r.stats.error.lock());
    assert!(got > 30, "decoded {got}; error {:?}", r.stats.error.lock());
}

/// C8/L9: a `latest_frame` poll that gets a picture which is already in memory must not disable the
/// GPU path. `latest_frame` only clears the process-wide preference when the picture it took is a
/// shared GPU one it cannot convert (receiver.rs), so a JPEG/lossless/CPU-NV12 link is never affected
/// - and the engine re-asserts the preference after `PIXELS_REQUEST_GRACE` even then (14.17).
#[test]
fn a_poll_on_a_cpu_picture_leaves_the_gpu_preference_alone() {
    let s = LinkSender::start(cfg(
        "Poll",
        LinkCodec::Jpeg {
            quality: 85,
            full_chroma: false,
        },
        "",
    ))
    .unwrap();
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{}", s.port),
        "",
        PathBuf::from("ffmpeg"),
        None,
    );
    // What the compositor's probe does when "Keep Link pictures on the GPU" is on.
    ferrous_link::set_gpu_frames(Some(4242));
    let f = frame(7);
    let got = pump(&s, &r, &f, 5).expect("a JPEG picture");
    assert_eq!(
        got.data.len(),
        f.data.len(),
        "the picture came back as BGRA"
    );
    // Poll it as pixels, exactly as a CPU consumer does, with both poll calls the engine uses.
    for i in 0..10 {
        s.push_frame(&frame(i));
        std::thread::sleep(Duration::from_millis(20));
        let _ = r.latest_nv12_frame();
        let _ = r.latest_frame();
    }
    assert_eq!(
        ferrous_link::gpu_frames_wanted(),
        Some(4242),
        "a poll of a picture that is already in memory is not a request to stop keeping \
         pictures on the GPU"
    );
    ferrous_link::set_gpu_frames(None);
    drop(r);
    drop(s);
}

/// C5(b): a JPEG Link that nobody draws gives its decode workers' pooled pictures back, and the
/// resume still shows a correct picture without waiting.
///
/// The idle gate is stepped by arriving records, not by a timer, so the sender must keep producing
/// while the consumer stops polling. `frame(t)` varies so the sender takes the VIDEO path (a static
/// sender would send REPEAT, which never reaches a decoder).
#[test]
fn an_idle_jpeg_link_releases_decoder_pools_and_resumes() {
    const PICTURE_BYTES: u64 = 320 * 180 * 4;
    let s = LinkSender::start(cfg(
        "Idle Pools",
        LinkCodec::Jpeg {
            quality: 90,
            full_chroma: false,
        },
        "",
    ))
    .unwrap();
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{}", s.port),
        "",
        PathBuf::from("ffmpeg"),
        None,
    );

    // Warm every worker: the source is drawn, so each of the JPEG workers decodes a few pictures and
    // its pool reaches its high-water mark.
    let warm = Instant::now();
    let mut t = 10u8;
    while warm.elapsed() < Duration::from_secs(3) {
        s.push_frame(&frame(t));
        t = 10 + (t % 8);
        let _ = r.latest_frame();
        std::thread::sleep(Duration::from_millis(33));
    }
    let pooled_before = r.stats.decoder_pooled_bytes.load(Ordering::Relaxed);
    assert!(
        pooled_before > 0,
        "warm decode workers should hold pooled pictures, got {pooled_before} B"
    );
    let released_before = r.stats.decoder_frames_released.load(Ordering::Relaxed);

    // Stop drawing the source while the sender keeps producing. After IDLE_AFTER_US (1 s) the
    // receive loop's idle edge must tell every worker to give its pooled pictures back.
    let idle_start = Instant::now();
    let mut t = 20u8;
    while idle_start.elapsed() < Duration::from_millis(1800) {
        s.push_frame(&frame(t));
        t = 20 + (t % 8);
        std::thread::sleep(Duration::from_millis(33));
    }

    assert_eq!(
        r.stats.decoder_pooled_frames.load(Ordering::Relaxed),
        0,
        "every worker released its pooled pictures while the source was un-drawn"
    );
    let released = r.stats.decoder_frames_released.load(Ordering::Relaxed) - released_before;
    assert!(released > 0, "no pictures were released");
    assert!(
        r.stats.decoder_pools_released.load(Ordering::Relaxed) > 0,
        "at least one worker released"
    );
    assert_eq!(
        r.stats.decoder_bytes_released.load(Ordering::Relaxed),
        r.stats.decoder_frames_released.load(Ordering::Relaxed) * PICTURE_BYTES,
        "each released picture is exactly one 320x180 BGRA frame"
    );

    // Resume. The picture kept by the timeline trim must be there on the first poll.
    let resume = Instant::now();
    let first = loop {
        if let Some(f) = r.latest_frame() {
            break f;
        }
        assert!(
            resume.elapsed() < Duration::from_secs(1),
            "no picture on the first poll after the idle pause"
        );
        std::thread::sleep(Duration::from_millis(2));
    };
    let first_ms = resume.elapsed().as_secs_f64() * 1000.0;
    assert_eq!((first.width, first.height), (320, 180));
    assert_eq!(first.data.len(), PICTURE_BYTES as usize);

    // The next *new* picture pays the fresh allocation. Distinguish it by content: the idle frames
    // were 20..=27 (red byte), the resume picture is 240; JPEG is lossy, so use a wide band.
    let new_start = Instant::now();
    let mut new_frame = None;
    while new_start.elapsed() < Duration::from_secs(2) {
        s.push_frame(&frame(240));
        std::thread::sleep(Duration::from_millis(16));
        if let Some(f) = r.latest_frame() {
            if f.data[2] > 150 {
                new_frame = Some(f);
                break;
            }
        }
    }
    let new_ms = new_start.elapsed().as_secs_f64() * 1000.0;
    assert!(
        new_frame.is_some(),
        "a new picture after the resume within 2 s"
    );
    let reacquired = wait_reacquired(&s, &r, &frame(240));
    assert!(
        reacquired > 0,
        "the resume allocated at least one fresh pooled picture"
    );
    eprintln!(
        "C5b idle pools: {:.1} MB pooled -> 0, {released} pictures released by {} worker(s), \
         {:.1} MB freed; first poll {first_ms:.2} ms, first new picture {new_ms:.2} ms, \
         {reacquired} picture(s) re-acquired",
        pooled_before as f64 / 1_000_000.0,
        r.stats.decoder_pools_released.load(Ordering::Relaxed),
        r.stats.decoder_bytes_released.load(Ordering::Relaxed) as f64 / 1_000_000.0,
    );
    drop(r);
    drop(s);
}

/// The pictures allocated again after an idle release. Only a worker that had pictures to give back
/// counts them, and any worker may take the first picture after the resume, so this keeps sending
/// until one of those has had its turn.
fn wait_reacquired(s: &LinkSender, r: &LinkReceiver, picture: &VideoFrame) -> u64 {
    let from = Instant::now();
    loop {
        let count = r.stats.decoder_frames_reacquired.load(Ordering::Relaxed);
        if count > 0 || from.elapsed() > Duration::from_secs(3) {
            return count;
        }
        s.push_frame(picture);
        let _ = r.latest_frame();
        std::thread::sleep(Duration::from_millis(16));
    }
}

/// C5(b) at the size in the inventory: 1080p, eight JPEG decode workers. Measures the pooled-picture
/// bytes and the record bodies released while un-drawn, then the resume; a second phase enables NV12
/// decode so the per-worker `planar` scratch is warmed and released too.
#[test]
fn an_idle_1080p_jpeg_link_releases_pools_bodies_and_decode_scratch() {
    const W: u32 = 1920;
    const H: u32 = 1080;
    const BGRA: u64 = (W as u64) * (H as u64) * 4;
    const NV12: u64 = (W as u64) * (H as u64) * 3 / 2;

    let mut c = cfg(
        "1080p Idle",
        LinkCodec::Jpeg {
            quality: 90,
            full_chroma: false,
        },
        "",
    );
    c.width = W;
    c.height = H;
    let s = LinkSender::start(c).unwrap();
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{}", s.port),
        "",
        PathBuf::from("ffmpeg"),
        None,
    );

    // Warm every JPEG worker: drawn source, each worker decodes and pools its pictures.
    let warm = Instant::now();
    let mut t = 10u8;
    while warm.elapsed() < Duration::from_secs(3) {
        s.push_frame(&frame_at(W, H, t));
        t = 10 + (t % 8);
        let _ = r.latest_frame();
        std::thread::sleep(Duration::from_millis(33));
    }
    let pooled_before = r.stats.decoder_pooled_bytes.load(Ordering::Relaxed);
    assert!(pooled_before > 0, "warm pools: {pooled_before} B");
    let released_before = r.stats.decoder_frames_released.load(Ordering::Relaxed);
    let bytes_before = r.stats.decoder_bytes_released.load(Ordering::Relaxed);
    let bodies_before = r.stats.decode_bodies_released.load(Ordering::Relaxed);
    let bodies_bytes_before = r.stats.decode_bodies_bytes_released.load(Ordering::Relaxed);

    // Un-drawn for longer than IDLE_AFTER_US, with the sender still producing.
    let idle = Instant::now();
    let mut t = 20u8;
    while idle.elapsed() < Duration::from_millis(1800) {
        s.push_frame(&frame_at(W, H, t));
        t = 20 + (t % 8);
        std::thread::sleep(Duration::from_millis(33));
    }
    assert_eq!(
        r.stats.decoder_pooled_frames.load(Ordering::Relaxed),
        0,
        "every worker released its pooled pictures"
    );
    let pictures = r.stats.decoder_frames_released.load(Ordering::Relaxed) - released_before;
    let bytes = r.stats.decoder_bytes_released.load(Ordering::Relaxed) - bytes_before;
    assert!(pictures > 0, "no pooled pictures released");
    assert_eq!(
        bytes,
        pictures * BGRA,
        "each released picture is one 1080p BGRA frame"
    );
    let bodies = r.stats.decode_bodies_released.load(Ordering::Relaxed) - bodies_before;
    let body_bytes =
        r.stats.decode_bodies_bytes_released.load(Ordering::Relaxed) - bodies_bytes_before;
    assert!(bodies > 0, "record bodies were not drained");
    assert!(body_bytes > 0);

    // Resume: the kept timeline picture on the first poll, then a new one (which re-allocates).
    let resume = Instant::now();
    let first = loop {
        if let Some(f) = r.latest_frame() {
            break f;
        }
        assert!(resume.elapsed() < Duration::from_secs(1), "no first poll");
        std::thread::sleep(Duration::from_millis(2));
    };
    let first_ms = resume.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(first.data.len() as u64, BGRA);

    let new_start = Instant::now();
    let mut new_frame = None;
    while new_start.elapsed() < Duration::from_secs(3) {
        s.push_frame(&frame_at(W, H, 240));
        std::thread::sleep(Duration::from_millis(16));
        if let Some(f) = r.latest_frame() {
            if f.data[2] > 150 {
                new_frame = Some(f);
                break;
            }
        }
    }
    let new_ms = new_start.elapsed().as_secs_f64() * 1000.0;
    assert!(new_frame.is_some(), "a new picture after resume");
    let reacquired = wait_reacquired(&s, &r, &frame_at(W, H, 240));
    assert!(reacquired > 0);

    // Phase 2: NV12 decode warms each worker's planar scratch (the `JpegDecoder::planar` row).
    r.set_nv12_decode(true);
    let warm = Instant::now();
    let mut t = 10u8;
    while warm.elapsed() < Duration::from_secs(2) {
        s.push_frame(&frame_at(W, H, t));
        t = 10 + (t % 8);
        let _ = r.latest_nv12_frame();
        std::thread::sleep(Duration::from_millis(33));
    }
    let scratch_before = r
        .stats
        .decoder_scratch_bytes_released
        .load(Ordering::Relaxed);
    let idle = Instant::now();
    while idle.elapsed() < Duration::from_millis(1800) {
        s.push_frame(&frame_at(W, H, t));
        t = 20 + (t % 8);
        std::thread::sleep(Duration::from_millis(33));
    }
    let scratch = r
        .stats
        .decoder_scratch_bytes_released
        .load(Ordering::Relaxed)
        - scratch_before;
    assert!(scratch > 0, "the NV12 planar scratch was not released");
    assert_eq!(
        r.stats.decoder_pooled_frames.load(Ordering::Relaxed),
        0,
        "the NV12 pool released too"
    );
    let kept = r
        .latest_nv12_frame()
        .expect("the kept NV12 picture on resume");
    assert_eq!(
        kept.src_nv12.as_ref().map(|n| n.len() as u64),
        Some(NV12),
        "a full 1080p NV12 picture is still correct after the release"
    );

    eprintln!(
        "C5b 1080p: BGRA pool {:.1} MB -> 0 ({pictures} pics, {:.1} MB), bodies {bodies} ({:.2} MB); \
         first poll {first_ms:.2} ms, first new {new_ms:.2} ms, reacquired {reacquired}; \
         NV12 planar scratch {:.1} MB released",
        pooled_before as f64 / 1e6,
        bytes as f64 / 1e6,
        body_bytes as f64 / 1e6,
        scratch as f64 / 1e6,
    );
    drop(r);
    drop(s);
}

/// HUNT-RSS §13: the sender's JPEG scratch (planar + compressed output, three bytes a pixel per
/// worker) is released when no picture has been encoded for the idle threshold - a static Link -
/// and is re-acquired on the resume. The resumed picture must be **identical**, and its delay must
/// be the re-allocation, not a stall. A live (changing) link must never release.
///
/// A `REPEAT` is not a job, so the static phase sends the same picture; the resume sends the same
/// **pixels** as a new buffer, which forces one real encode whose output can be compared
/// byte-for-byte with the one the warm phase produced.
#[test]
fn a_static_1080p_jpeg_link_releases_the_sender_scratch_and_resumes_identical() {
    const W: u32 = 1920;
    const H: u32 = 1080;
    const YUV: u64 = (W as u64) * (H as u64) * 3 / 2;

    /// A JFIF-range YCbCr picture (`nv12_jfif`), the way the compositor hands a JPEG Link its
    /// planes: no BGRA, so the encoder takes the shipping `planar` + `jpeg` path.
    fn jfif(w: u32, h: u32, y: u8, cb: u8, cr: u8) -> VideoFrame {
        let n = (w * h) as usize;
        let mut planes = vec![y; n + n / 2];
        for pair in planes[n..].as_chunks_mut::<2>().0 {
            pair.copy_from_slice(&[cb, cr]);
        }
        VideoFrame {
            width: w,
            height: h,
            data: Arc::new(Vec::new()),
            nv12: Some(Arc::new(planes)),
            nv12_jfif: true,
            gpu: None,
            src_nv12: None,
            changes: None,
        }
    }
    // Pure blue and pure red in JFIF: high chroma, so the decoded colour identifies the picture.
    let blue = jfif(W, H, 29, 255, 107);
    let red = jfif(W, H, 76, 84, 255);
    let green = jfif(W, H, 150, 43, 21);

    let mut c = cfg(
        "Static Scratch",
        LinkCodec::Jpeg {
            quality: 90,
            full_chroma: false,
        },
        "",
    );
    c.width = W;
    c.height = H;
    let s = LinkSender::start(c).unwrap();
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{}", s.port),
        "",
        PathBuf::from("ffmpeg"),
        None,
    );

    // Warm: alternating pictures for 3 s so every worker encodes and holds its scratch, and keep
    // the green decode as the reference for the identity check after the release.
    let warm = Instant::now();
    let mut green_ref = None;
    let mut warm_blue = true;
    while warm.elapsed() < Duration::from_secs(3) {
        s.push_frame(if warm_blue { &blue } else { &green });
        warm_blue = !warm_blue;
        std::thread::sleep(Duration::from_millis(33));
        if let Some(f) = r.latest_frame() {
            if f.data[1] > 120 && f.data[2] < 80 {
                green_ref = green_ref.or(Some(f));
            }
        }
    }
    let green_ref = green_ref.expect("the warm green picture never arrived");
    assert_eq!(green_ref.data.len() as u64, W as u64 * H as u64 * 4);
    assert!(
        s.stats.frames_from_gpu_yuv.load(Ordering::Relaxed) > 0,
        "the test must exercise the GPU-YCbCr path, not the BGRA fallback"
    );
    // Let the last encodes land before reading the gauge.
    std::thread::sleep(Duration::from_millis(120));
    let scratch_before = s.stats.encoder_scratch_bytes.load(Ordering::Relaxed);
    assert!(
        scratch_before >= YUV / 2,
        "warm workers should hold the planar + JPEG scratch, got {scratch_before} B"
    );
    let released_before = s.stats.encoder_scratch_released.load(Ordering::Relaxed);

    // Static for 3.5 s: the dispatcher sees only repeats, so 2 s in it sends one release token per
    // worker and the gauge must reach zero.
    let idle = Instant::now();
    let mut fired: Option<Duration> = None;
    while idle.elapsed() < Duration::from_millis(3500) {
        s.push_frame(&red);
        std::thread::sleep(Duration::from_millis(33));
        if fired.is_none() && s.stats.encoder_scratch_bytes.load(Ordering::Relaxed) == 0 {
            fired = Some(idle.elapsed());
        }
    }
    let fired = fired.expect("the idle edge never fired");
    assert_eq!(
        s.stats.encoder_scratch_bytes.load(Ordering::Relaxed),
        0,
        "the sender's JPEG scratch is released while the picture is static"
    );
    let workers = s.stats.encoder_scratch_released.load(Ordering::Relaxed) - released_before;
    assert!(workers > 0, "no worker released");
    assert!(
        s.stats.encoder_idle_releases.load(Ordering::Relaxed) >= 1,
        "the release is not visible in the sender's counters"
    );
    let released_bytes = s
        .stats
        .encoder_scratch_bytes_released
        .load(Ordering::Relaxed);
    assert!(
        released_bytes >= workers * YUV,
        "{workers} workers x >= {YUV} planar bytes, got {released_bytes}"
    );

    // Resume with **the same green pixels in a new buffer**: one real encode through a worker that
    // had released, whose output must be byte-identical to the warm one.
    let resume_frame = jfif(W, H, 150, 43, 21);
    let resume = Instant::now();
    let mut after = None;
    while resume.elapsed() < Duration::from_secs(2) {
        // The first push is a changed picture; the repeats after it change nothing.
        s.push_frame(&resume_frame);
        std::thread::sleep(Duration::from_millis(3));
        if let Some(f) = r.latest_frame() {
            if f.data[1] > 120 && f.data[2] < 80 {
                after = Some(f);
                break;
            }
        }
    }
    let resume_ms = resume.elapsed().as_secs_f64() * 1000.0;
    let after = after.expect("the picture after the release never arrived");
    // The counters are written just after the encode that produced that picture.
    let counts = Instant::now();
    while s.stats.encoder_scratch_reacquired.load(Ordering::Relaxed) == 0
        && counts.elapsed() < Duration::from_millis(500)
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    let reacquired = s.stats.encoder_scratch_reacquired.load(Ordering::Relaxed);
    assert!(
        reacquired > 0,
        "the resume's fresh allocation is not counted"
    );
    assert!(
        s.stats.encoder_scratch_bytes.load(Ordering::Relaxed) > 0,
        "the gauge shows the scratch back"
    );
    // Same pixels in, same JPEG out: the resumed picture is bit-for-bit the warm one.
    assert_eq!(
        after.data, green_ref.data,
        "a frame encoded after the release differs from the same frame before it"
    );

    // Falsifier: a live link is not idle. 5 s of changing pictures (longer than the backoff's
    // threshold) must release nothing, whatever the timer says.
    let live = Instant::now();
    let released_live = s.stats.encoder_scratch_released.load(Ordering::Relaxed);
    let episodes_live = s.stats.encoder_idle_releases.load(Ordering::Relaxed);
    while live.elapsed() < Duration::from_secs(5) {
        s.push_frame(&blue);
        std::thread::sleep(Duration::from_millis(33));
        s.push_frame(&red);
        std::thread::sleep(Duration::from_millis(33));
    }
    assert_eq!(
        s.stats.encoder_scratch_released.load(Ordering::Relaxed),
        released_live,
        "a changing link released its scratch: the signal is not 'no picture'"
    );
    assert_eq!(
        s.stats.encoder_idle_releases.load(Ordering::Relaxed),
        episodes_live
    );

    eprintln!(
        "HUNT-RSS §13: 1080p sender scratch {:.1} MB -> 0 after {:.0} ms of static ({workers} \
         workers, {:.1} MB released, {reacquired} re-acquired); resume picture identical after \
         {resume_ms:.1} ms",
        scratch_before as f64 / 1e6,
        fired.as_secs_f64() * 1000.0,
        released_bytes as f64 / 1e6,
    );
    drop(r);
    drop(s);
}

/// C5(b): the lossless decoder's reference and target are a working pair; releasing them on the idle
/// edge is safe because the existing gate asks for a keyframe on resume, and the next keyframe
/// rebuilds them. The picture after the resume must still be exact.
#[test]
fn an_idle_lossless_link_releases_the_decoder_pair_and_resumes_exact() {
    let s = LinkSender::start(cfg("Lossless Idle", LinkCodec::Lossless, "")).unwrap();
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{}", s.port),
        "",
        PathBuf::from("ffmpeg"),
        None,
    );

    let warm = Instant::now();
    let mut t = 10u8;
    while warm.elapsed() < Duration::from_secs(2) {
        s.push_frame(&frame_at(320, 180, t));
        t = 10 + (t % 8);
        let _ = r.latest_frame();
        std::thread::sleep(Duration::from_millis(33));
    }
    assert!(
        r.stats.frames_decoded.load(Ordering::Relaxed) > 0,
        "a lossless picture was decoded"
    );
    let before = r.stats.lossless_bytes_released.load(Ordering::Relaxed);

    let idle = Instant::now();
    let mut t = 20u8;
    while idle.elapsed() < Duration::from_millis(1800) {
        s.push_frame(&frame_at(320, 180, t));
        t = 20 + (t % 8);
        std::thread::sleep(Duration::from_millis(33));
    }
    let released = r.stats.lossless_bytes_released.load(Ordering::Relaxed) - before;
    assert!(
        released >= 2 * 320 * 180 * 4,
        "the reference and target were released: {released} B"
    );
    assert!(r.stats.lossless_frames_released.load(Ordering::Relaxed) >= 2);

    // Resume: the sender answers the gate's WANT_KEY with a keyframe; the picture must be exact.
    let resume = Instant::now();
    let mut exact = None;
    while resume.elapsed() < Duration::from_secs(5) {
        s.push_frame(&frame_at(320, 180, 200));
        std::thread::sleep(Duration::from_millis(33));
        if let Some(f) = r.latest_frame() {
            if f.data[2] == 200 && f.data.as_slice() == frame_at(320, 180, 200).data.as_slice() {
                exact = Some(f);
                break;
            }
        }
    }
    assert!(
        exact.is_some(),
        "an exact picture after the lossless resume"
    );
    eprintln!(
        "C5b lossless: {:.2} MB released ({} buffers); resume exact after {:.1} ms",
        released as f64 / 1e6,
        r.stats.lossless_frames_released.load(Ordering::Relaxed),
        resume.elapsed().as_secs_f64() * 1000.0,
    );
    drop(r);
    drop(s);
}

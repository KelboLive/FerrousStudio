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
    let mut d = vec![0u8; 320 * 180 * 4];
    for (i, px) in d.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px.copy_from_slice(&[t, (i % 320) as u8, 200, if i % 320 < 20 { 64 } else { 255 }]);
    }
    VideoFrame::new(320, 180, d)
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
    assert!(r.stats.rtt_ms.load(Ordering::Relaxed) < 200);
    assert!(
        r.stats.latency_ms.load(Ordering::Relaxed) < 500,
        "latency {}",
        r.stats.latency_ms.load(Ordering::Relaxed)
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

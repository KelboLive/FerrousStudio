//! Tries every graphics card's encoder and writes down how it went. For someone with an AMD or Intel
//! card to run once: `cargo run --release -p ferrous-mf-encode --example check`, or the app started
//! with `--check-encoders`.

use std::fmt::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::{has_parameter_sets, Backend, Codec, Config, Encoder, Error, OwnedPacket, Picture};
use crate::{probe, Rate, Result};

/// A moving NV12 test picture: a ramp that drifts, and a bright square that crosses it.
pub fn test_picture(w: u32, h: u32, n: u32) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let mut p = vec![0u8; w * h * 3 / 2];
    let (luma, chroma) = p.split_at_mut(w * h);
    let side = h / 5;
    // `w - side` underflows and `% (w - side)` divides by zero on a portrait picture (w ≤ h/5);
    // keep the drift in range and never divide by zero.
    let span = w.saturating_sub(side).max(1);
    let (x0, y0) = (n as usize * 11 % span, h / 3);
    for (y, row) in luma.chunks_exact_mut(w).enumerate() {
        for (x, v) in row.iter_mut().enumerate() {
            let inside = (x0..x0 + side).contains(&x) && (y0..y0 + side).contains(&y);
            *v = if inside {
                220
            } else {
                32 + ((x + y + n as usize * 3) / 8 % 160) as u8
            };
        }
    }
    for (y, row) in chroma.chunks_exact_mut(w).enumerate() {
        for (x, uv) in row.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            *uv = [96 + (x / 8 % 64) as u8, 96 + (y / 6 % 64) as u8];
        }
    }
    p
}

/// What a run gave back.
pub struct Outcome {
    pub name: String,
    pub packets: Vec<OwnedPacket>,
    pub took: Duration,
    /// The longest a single picture took from going in to coming out.
    pub slowest: Duration,
}

/// Encodes `frames` test pictures, asking for a keyframe at `idr_at`.
pub fn encode(config: &Config, backend: Backend, frames: u32, idr_at: u32) -> Result<Outcome> {
    type Out = Vec<(Instant, OwnedPacket)>;
    let out: Arc<Mutex<Out>> = Arc::default();
    let sink = out.clone();
    let encoder = Encoder::open(
        config.clone(),
        backend,
        None,
        Box::new(move |p| {
            let owned = OwnedPacket {
                data: p.data.to_vec(),
                pts: p.pts,
                dts: p.dts,
                keyframe: p.keyframe,
            };
            sink.lock()
                .expect("no panic here")
                .push((Instant::now(), owned));
            true
        }),
    )?;
    let name = encoder.name().to_string();
    // Drawn first, so the time is the encoder's.
    let (w, h) = config.input;
    let pictures: Vec<_> = (0..30).map(|n| Arc::new(test_picture(w, h, n))).collect();
    let started = Instant::now();
    let mut sent = Vec::new();
    for n in 0..frames {
        if n == idr_at {
            encoder.request_idr();
        }
        let picture = Picture::Nv12(pictures[n as usize % pictures.len()].clone());
        let patience = Instant::now() + Duration::from_secs(5);
        sent.push(Instant::now());
        while !encoder.submit(picture.clone(), u64::from(n))? {
            if Instant::now() > patience {
                return Err(Error::Device(format!("{name} stopped taking pictures")));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    encoder.stop()?;
    let took = started.elapsed();
    let out = std::mem::take(&mut *out.lock().expect("no panic here"));
    let slowest = out
        .iter()
        .filter_map(|(at, p)| Some(at.duration_since(*sent.get(p.pts as usize)?)))
        .max()
        .unwrap_or_default();
    Ok(Outcome {
        name,
        packets: out.into_iter().map(|(_, p)| p).collect(),
        took,
        slowest,
    })
}

/// What is wrong with a run's packets. Empty is good.
pub fn faults(config: &Config, frames: u32, idr_at: u32, packets: &[OwnedPacket]) -> Vec<String> {
    let mut bad = Vec::new();
    if packets.len() != frames as usize {
        bad.push(format!("{} packets for {frames} pictures", packets.len()));
    }
    if !packets.iter().map(|p| p.pts).eq(0..packets.len() as u64) {
        bad.push("the packets are out of order".into());
    }
    match packets.first() {
        Some(p) if !p.keyframe => bad.push("the first packet is not a keyframe".into()),
        _ => {}
    }
    for p in packets.iter().filter(|p| p.keyframe) {
        if !has_parameter_sets(config.codec, &p.data) {
            bad.push(format!("keyframe {} can't be joined at", p.pts));
        }
    }
    // Some encoders take the request up one picture later.
    let near = u64::from(idr_at)..=u64::from(idr_at) + 1;
    if idr_at < frames && !packets.iter().any(|p| p.keyframe && near.contains(&p.pts)) {
        bad.push("a keyframe that was asked for never came".into());
    }
    bad
}

/// Tries H.264 and HEVC on every card. Writes each stream to `folder`, and returns the report.
pub fn run(folder: &Path) -> String {
    let mut r = String::from("Ferrous Studio encoder check\n\n");
    let found = match probe::probe() {
        Ok(f) => f,
        Err(e) => return format!("{r}Could not look for encoders: {e}\n"),
    };
    let _ = writeln!(r, "{found}");
    for card in found.adapters.iter().filter(|a| !a.software) {
        for (codec, ext) in [(Codec::H264, "h264"), (Codec::Hevc, "hevc")] {
            for rate in [Rate::Cbr(6000), Rate::Vbr(12000), Rate::Quality(70)] {
                let config = Config {
                    codec,
                    input: (1920, 1080),
                    output: (1920, 1080),
                    fps: 60,
                    rate,
                    preset: 50,
                    keyframe_interval_frames: 120,
                };
                let _ = write!(r, "{}, {codec:?}, {rate:?}: ", card.name);
                match encode(&config, Backend::Hardware(card.luid), 120, 45) {
                    Err(e) => {
                        let _ = writeln!(r, "no ({e})");
                    }
                    Ok(o) => {
                        let bytes: usize = o.packets.iter().map(|p| p.data.len()).sum();
                        let kind = match rate {
                            Rate::Cbr(_) => "cbr",
                            Rate::Vbr(_) => "vbr",
                            Rate::Quality(_) => "quality",
                        };
                        let file = format!("{:x}-{kind}.{ext}", card.luid);
                        let whole: Vec<u8> =
                            o.packets.iter().flat_map(|p| p.data.clone()).collect();
                        let saved = std::fs::write(folder.join(&file), whole).is_ok();
                        let bad = faults(&config, 120, 45, &o.packets);
                        let _ =
                            writeln!(
                            r,
                            "{} ({}; {:.0} pictures a second; slowest {:.1} ms; {:.1} Mbit/s; {})",
                            if bad.is_empty() { "yes".into() } else { bad.join("; ") },
                            o.name,
                            120.0 / o.took.as_secs_f64().max(1e-6),
                            o.slowest.as_secs_f64() * 1e3,
                            bytes as f64 * 8.0 / 2.0 / 1e6,
                            if saved { file.as_str() } else { "not saved" }
                        );
                    }
                }
            }
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(rate: Rate) -> Config {
        Config {
            codec: Codec::H264,
            input: (640, 360),
            output: (640, 360),
            fps: 30,
            rate,
            preset: 50,
            keyframe_interval_frames: 60,
        }
    }

    /// The whole path but the graphics card: Microsoft's encoder, on the processor.
    #[test]
    fn the_software_encoder_gives_back_every_picture() {
        for rate in [Rate::Cbr(2000), Rate::Vbr(2000)] {
            let config = config(rate);
            let o = match encode(&config, Backend::Software, 90, 40) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("no software encoder here, skipped: {e}");
                    return;
                }
            };
            let bad = faults(&config, 90, 40, &o.packets);
            eprintln!(
                "{}: {} packets, {} bytes, {:?}, slowest {:?}",
                o.name,
                o.packets.len(),
                o.packets.iter().map(|p| p.data.len()).sum::<usize>(),
                o.took,
                o.slowest
            );
            assert!(bad.is_empty(), "{rate:?}: {bad:?}");
            if let Some(dir) = std::env::var_os("FERROUS_MF_KEEP") {
                let whole: Vec<u8> = o.packets.iter().flat_map(|p| p.data.clone()).collect();
                std::fs::write(Path::new(&dir).join("software.h264"), whole).unwrap();
            }
        }
    }

    #[test]
    fn a_size_it_cannot_do_is_refused_not_guessed() {
        let mut c = config(Rate::Cbr(2000));
        c.input = (1280, 720);
        assert!(matches!(
            Encoder::open(c, Backend::Software, None, Box::new(|_| true)),
            Err(Error::Encoder(_))
        ));
        let mut c = config(Rate::Cbr(2000));
        (c.input, c.output) = ((641, 360), (641, 360));
        assert!(Encoder::open(c, Backend::Software, None, Box::new(|_| true)).is_err());
    }

    #[test]
    fn a_broken_stream_is_noticed() {
        let c = config(Rate::Cbr(2000));
        let packet = |pts: u64, keyframe: bool| OwnedPacket {
            data: vec![0, 0, 0, 1, if keyframe { 0x67 } else { 0x41 }],
            pts,
            dts: pts as i64,
            keyframe,
        };
        let good: Vec<_> = (0..4).map(|n| packet(n, n == 0 || n == 2)).collect();
        assert!(faults(&c, 4, 2, &good).is_empty());
        assert!(!faults(&c, 5, 2, &good).is_empty());
        assert!(!faults(&c, 4, 1, &good[..2]).is_empty());
        let mut swapped = good.clone();
        swapped.swap(1, 2);
        assert!(!faults(&c, 4, 2, &swapped).is_empty());
    }

    #[test]
    #[ignore = "needs a graphics card with an encoder: prints the report"]
    fn every_card_on_this_pc() {
        println!("{}", run(&std::env::temp_dir()));
    }
}

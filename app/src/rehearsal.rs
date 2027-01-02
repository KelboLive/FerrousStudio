//! What a rehearsal is judged by, and how it is watched back.
//!
//! A rehearsal is half a minute made exactly as the stream would be, kept on this PC. Afterwards it is
//! gone over here: can the voice be heard over the game, is it loud enough, were pictures missed, is
//! the webcam dark. What can be put right with one click carries the numbers for it, and the same
//! half minute is mixed again with them, so the difference can be heard at once.
//!
//! Nothing in here draws; `app/rehearse.rs` does.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};

use ferrous_audio::rehearse::{loudness, mix_down, Stems};
use ferrous_core::filters::VideoFilter;

/// How long a rehearsal lasts.
pub const LENGTH: f32 = 30.0;

/// The voice should stand this far above everything else, and is called drowned below the second.
const CLEAR_DB: f32 = 10.0;
const DROWNED_DB: f32 = 5.0;
/// A stream quieter than this (LUFS) makes people reach for their volume; raised to the second.
const QUIET_LUFS: f32 = -26.0;
const GOOD_LUFS: f32 = -17.0;
/// More missed pictures than this can be seen.
const STUTTER: f32 = 0.01;

/// A webcam's place in the picture, as parts of its width and height.
#[derive(Clone, Debug, PartialEq)]
pub struct Cam {
    pub item: u64,
    pub name: String,
    /// Left, top, right, bottom.
    pub at: [f32; 4],
}

/// What was written down while the rehearsal ran.
#[derive(Clone, Debug, Default)]
pub struct Notes {
    /// How long it ran. The file is a little longer: the encoder gets going during the countdown.
    pub ran: f32,
    pub stems: Stems,
    /// The channels besides the voice that were heard, by id and name.
    pub others: Vec<(String, String)>,
    /// The webcam from that second on, `None` while none was shown.
    pub cams: Vec<(f32, Option<Cam>)>,
    /// Pictures missed up to that second.
    pub missed: Vec<(f32, u64)>,
    pub fps: u32,
    /// The microphone was muted.
    pub muted: bool,
    /// How much further up the faders go, all together (1.0 = not at all).
    pub headroom: f32,
}

/// One thing worth saying.
#[derive(Clone, Debug, PartialEq)]
pub enum Finding {
    /// The voice is buried. Every channel in `others` goes down by `db`.
    Drowned {
        db: f32,
        others: Vec<String>,
    },
    /// No voice at all.
    Silent {
        muted: bool,
    },
    /// All of it is quiet, by `short` dB; every fader goes up by `gain`, when it can.
    Quiet {
        gain: f32,
        short: f32,
    },
    /// The webcam is dark; `gamma` lifts it.
    Dark {
        cam: Cam,
        gamma: f32,
    },
    /// The picture is black.
    Black,
    Stutter {
        missed: u64,
    },
}

impl Finding {
    /// How far below other streams the sound still is once the faders are up, in dB.
    pub fn still_short(&self) -> f32 {
        match self {
            Self::Quiet { gain, short } => short - 20.0 * gain.max(0.001).log10(),
            _ => 0.0,
        }
    }

    /// Whether one click puts it right.
    pub fn can_fix(&self) -> bool {
        match self {
            Self::Drowned { .. } | Self::Dark { .. } => true,
            Self::Silent { muted } => *muted,
            Self::Quiet { gain, .. } => *gain > 1.1,
            Self::Black | Self::Stutter { .. } => false,
        }
    }
}

/// What came out of it.
pub struct Report {
    pub path: PathBuf,
    pub seconds: f32,
    /// Where in the file it begins; every other time counts from there.
    pub lead: f32,
    /// Each with the second it is best heard or seen at.
    pub findings: Vec<(Finding, Option<f32>)>,
    /// The sound as viewers would have heard it, and with the fixes.
    pub before: Vec<f32>,
    pub after: Vec<f32>,
    pub look: Look,
}

const RATE: f32 = 48_000.0;
/// A tenth of a second of interleaved stereo.
const BLOCK: usize = 9_600;

fn db(power: f32) -> f32 {
    10.0 * (power + 1e-12).log10()
}

fn gain_of(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// The power of each tenth of a second. The deep end is left out, as ears do: a rumbling game is not
/// as loud as its numbers.
fn powers(sound: &[f32]) -> Vec<f32> {
    const KEEP: f32 = 0.974; // high-pass at about 200 Hz
    let (mut was, mut out) = ([0f32; 2], [0f32; 2]);
    sound
        .chunks(BLOCK)
        .map(|block| {
            let mut sum = 0.0;
            for (i, s) in block.iter().enumerate() {
                let side = i % 2;
                out[side] = KEEP * (out[side] + s - was[side]);
                was[side] = *s;
                sum += out[side] * out[side];
            }
            // Both sides count, as in LUFS.
            sum * 2.0 / block.len().max(1) as f32
        })
        .collect()
}

fn sorted(mut v: Vec<f32>) -> Vec<f32> {
    v.sort_by(f32::total_cmp);
    v
}

/// What the ears say.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Heard {
    /// Somebody spoke.
    spoke: bool,
    /// How far the voice stood above the rest while there was both, and where it was worst.
    above: Option<(f32, f32)>,
    /// Its LUFS, where there is sound.
    loud: Option<f32>,
}

fn listen(stems: &Stems) -> Heard {
    let (voice, rest) = (powers(&stems.voice), powers(&stems.rest));
    let peak = sorted(voice.clone())
        .get(voice.len().saturating_sub(1) * 95 / 100)
        .copied()
        .unwrap_or(0.0);
    let floor = (db(peak) - 18.0).max(-50.0);
    let speech: Vec<usize> = (0..voice.len()).filter(|i| db(voice[*i]) > floor).collect();
    let spoke = speech.len() >= 5;
    let mut above = None;
    if spoke {
        // A second at a time: between two words the game is always louder.
        let seconds: Vec<(f32, f32)> = speech
            .chunks(10)
            .filter_map(|part| {
                let sum = |of: &[f32]| part.iter().map(|i| of[*i]).sum::<f32>() / part.len() as f32;
                let (v, r) = (db(sum(&voice)), db(sum(&rest)));
                (r > -50.0).then_some((v - r, part[0] as f32 / 10.0))
            })
            .collect();
        let middle = sorted(seconds.iter().map(|s| s.0).collect());
        above = seconds
            .iter()
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|worst| (middle[middle.len() / 2], worst.1));
    }
    let loud = loudness(&mix_down(stems, 1.0, 1.0));
    Heard { spoke, above, loud }
}

/// How many samples `late` comes after `early`, when both are the same sound. The file's sound and
/// the parts are taken from the mixer at slightly different moments.
fn lag(early: &[f32], late: &[f32]) -> isize {
    const STEP: usize = 480 * 2; // 10 ms
    let shape = |v: &[f32]| -> Vec<f32> {
        let p: Vec<f32> = v
            .chunks(STEP)
            .map(|c| c.iter().map(|s| s.abs()).sum::<f32>())
            .collect();
        let mean = p.iter().sum::<f32>() / p.len().max(1) as f32;
        p.into_iter().map(|x| x - mean).collect()
    };
    let (a, b) = (shape(early), shape(late));
    if a.len() < 100 || b.len() < 100 {
        return 0;
    }
    let score = |shift: isize| -> f32 {
        (0..a.len())
            .filter_map(|i| {
                let j = usize::try_from(i as isize + shift).ok()?;
                Some(a[i] * b.get(j)?)
            })
            .sum()
    };
    let best = (-300..=300)
        .max_by(|x, y| score(*x).total_cmp(&score(*y)))
        .unwrap_or(0);
    if score(best) <= 0.0 {
        return 0;
    }
    best * STEP as isize
}

/// `sound` moved by `shift` samples and made as long as `len`.
fn moved(sound: &[f32], shift: isize, len: usize) -> Vec<f32> {
    let mut out = vec![0.0; len];
    for (i, o) in out.iter_mut().enumerate() {
        if let Some(s) = usize::try_from(i as isize - shift)
            .ok()
            .and_then(|j| sound.get(j))
        {
            *o = *s;
        }
    }
    out
}

/// A small picture every half second, to look over.
const LOOK_W: usize = 160;
const LOOK_H: usize = 90;
const LOOKS: f32 = 2.0;

/// How bright a pixel looks, 0 to 1.
fn luma(px: &[u8]) -> f32 {
    (0.2126 * f32::from(px[0]) + 0.7152 * f32::from(px[1]) + 0.0722 * f32::from(px[2])) / 255.0
}

/// The webcam at `t`.
fn cam_at(cams: &[(f32, Option<Cam>)], t: f32) -> Option<&Cam> {
    cams.iter()
        .take_while(|(from, _)| *from <= t)
        .last()
        .and_then(|(_, cam)| cam.as_ref())
}

/// What the eyes say: black for most of it, and the webcam when it is dark.
fn watch(pictures: &[Vec<u8>], cams: &[(f32, Option<Cam>)]) -> Vec<(Finding, Option<f32>)> {
    let mut found = Vec::new();
    let black = pictures
        .iter()
        .filter(|p| {
            let sum: f32 = p.as_chunks::<4>().0.iter().map(|px| luma(px)).sum();
            sum / ((LOOK_W * LOOK_H) as f32) < 0.01
        })
        .count();
    if !pictures.is_empty() && black * 10 >= pictures.len() * 8 {
        return vec![(Finding::Black, None)];
    }
    // The brightest tenth is the face and what the light falls on; a dark room behind is no fault.
    let mut shown: Vec<(&Cam, f32, f32, f32)> = Vec::new();
    for (i, p) in pictures.iter().enumerate() {
        let t = i as f32 / LOOKS;
        let Some(cam) = cam_at(cams, t) else { continue };
        let px = |v: f32, n: usize| ((v * n as f32).round().max(0.0) as usize).min(n);
        let (x0, x1) = (px(cam.at[0], LOOK_W), px(cam.at[2], LOOK_W));
        let (y0, y1) = (px(cam.at[1], LOOK_H), px(cam.at[3], LOOK_H));
        let light = sorted(
            (y0..y1)
                .flat_map(|y| (x0..x1).map(move |x| (y * LOOK_W + x) * 4))
                .filter_map(|o| p.get(o..o + 4).map(luma))
                .collect(),
        );
        if light.len() < 20 {
            continue;
        }
        let mean = light.iter().sum::<f32>() / light.len() as f32;
        shown.push((cam, mean, light[light.len() * 9 / 10], t));
    }
    if shown.len() >= 4 {
        let middle = |of: fn(&(&Cam, f32, f32, f32)) -> f32| {
            sorted(shown.iter().map(of).collect())[shown.len() / 2]
        };
        let (mean, bright) = (middle(|s| s.1), middle(|s| s.2));
        // Nothing at all is a covered lens or a camera that is off, and light does not help that.
        if mean < 0.25 && bright < 0.42 && bright > 0.03 {
            // The filter raises to 1 / (1 + gamma): towards a healthy 0.55 for the face, and no
            // further than still looks like a picture.
            let gamma = (bright.ln() / 0.55f32.ln() - 1.0).clamp(0.2, 1.0);
            let darkest = shown.iter().min_by(|a, b| a.2.total_cmp(&b.2));
            if let Some((cam, _, _, t)) = darkest {
                let gamma = (gamma * 20.0).round() / 20.0;
                found.push((
                    Finding::Dark {
                        cam: (*cam).clone(),
                        gamma,
                    },
                    Some(*t),
                ));
            }
        }
    }
    found
}

fn stutter(missed: &[(f32, u64)], fps: u32, seconds: f32) -> Option<(Finding, Option<f32>)> {
    let first = missed.first()?.1;
    let total = missed.last()?.1.saturating_sub(first);
    if (total as f32) <= STUTTER * fps as f32 * seconds.max(1.0) {
        return None;
    }
    let worst = missed
        .windows(2)
        .max_by_key(|w| w[1].1.saturating_sub(w[0].1))
        .map(|w| w[0].0);
    Some((Finding::Stutter { missed: total }, worst))
}

fn ffmpeg(ffmpeg: &Path, args: &[&str], path: &Path, out: &[&str]) -> std::process::Command {
    let mut c = ferrous_encode::ffmpeg::command(ffmpeg);
    c.args(["-hide_banner", "-loglevel", "error", "-nostdin"])
        .args(args)
        .arg("-i")
        .arg(path)
        .args(out)
        .arg("pipe:1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    c
}

/// Goes over a finished rehearsal. It reads the whole file, so never on the window's thread.
pub fn examine(ffmpeg_path: &Path, path: &Path, notes: Notes) -> Result<Report, String> {
    let run = |from: &[&str], out: &[&str]| -> Result<Vec<u8>, String> {
        let done = ffmpeg(ffmpeg_path, from, path, out)
            .output()
            .map_err(|e| format!("FFmpeg didn't start: {e}"))?;
        Ok(done.stdout)
    };
    let raw = run(&[], &["-vn", "-f", "f32le", "-ar", "48000", "-ac", "2"])?;
    let mut before: Vec<f32> = raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    let whole = before.len() as f32 / 2.0 / RATE;
    let lead = if notes.ran > 0.0 {
        (whole - notes.ran).clamp(0.0, 5.0)
    } else {
        0.0
    };
    before.drain(..((lead * RATE) as usize * 2).min(before.len()));
    let from = format!("{lead:.3}");
    let scale = format!("fps={LOOKS},scale={LOOK_W}:{LOOK_H}");
    let raw = run(
        &["-ss", &from],
        &["-an", "-vf", &scale, "-f", "rawvideo", "-pix_fmt", "rgba"],
    )?;
    let pictures: Vec<Vec<u8>> = raw
        .as_chunks::<{ LOOK_W * LOOK_H * 4 }>()
        .0
        .iter()
        .map(|p| p.to_vec())
        .collect();
    if pictures.is_empty() {
        return Err("The test has no picture in it.".into());
    }
    let seconds = (before.len() as f32 / 2.0 / RATE).max(pictures.len() as f32 / LOOKS);

    let mixed = mix_down(&notes.stems, 1.0, 1.0);
    let shift = lag(&mixed, &before);
    let heard = listen(&notes.stems);
    let on_file = |t: f32| (t + shift as f32 / 2.0 / RATE).clamp(0.0, seconds);

    let mut findings = Vec::new();
    let (mut rest_gain, mut gain) = (1.0, 1.0);
    if !heard.spoke {
        findings.push((Finding::Silent { muted: notes.muted }, None));
    } else if let Some((above, worst)) = heard.above.filter(|a| a.0 < DROWNED_DB) {
        let down = (CLEAR_DB - above).clamp(3.0, 20.0).round();
        rest_gain = gain_of(-down);
        findings.push((
            Finding::Drowned {
                db: down,
                others: notes.others.iter().map(|o| o.0.clone()).collect(),
            },
            Some(on_file(worst)),
        ));
    }
    if let Some(loud) = heard.loud.filter(|l| *l < QUIET_LUFS) {
        let short = GOOD_LUFS - loud;
        gain = gain_of(short).clamp(1.0, notes.headroom.max(1.0));
        findings.push((Finding::Quiet { gain, short }, None));
    }
    let seen = watch(&pictures, &notes.cams);
    let mut look = Look::default();
    for (f, _) in &seen {
        if let Finding::Dark { cam, gamma } = f {
            look = Look::new(&notes.cams, cam.item, *gamma);
        }
    }
    findings.extend(seen);
    findings.extend(stutter(&notes.missed, notes.fps, seconds));

    let after = if rest_gain == 1.0 && gain == 1.0 {
        before.clone()
    } else {
        moved(
            &mix_down(&notes.stems, rest_gain, gain),
            shift,
            before.len(),
        )
    };
    Ok(Report {
        path: path.to_path_buf(),
        seconds,
        lead,
        findings,
        before,
        after,
        look,
    })
}

/// Lifting alone leaves a grey haze; this much contrast takes it away again.
const LIFT_CONTRAST: f32 = 0.15;

/// The filter that lifts a dark webcam.
pub fn brighten(gamma: f32) -> VideoFilter {
    VideoFilter::ColorCorrection {
        gamma,
        contrast: LIFT_CONTRAST,
        brightness: 0.0,
        saturation: 0.0,
        hue_shift: 0.0,
        opacity: 1.0,
    }
}

/// Shows the brighter webcam on the finished picture, where the webcam is in it.
#[derive(Clone, Debug, Default)]
pub struct Look {
    cams: Vec<(f32, Option<Cam>)>,
    /// What each of the 256 levels becomes, by the same rule as the filter.
    curve: Vec<u8>,
}

impl Look {
    fn new(cams: &[(f32, Option<Cam>)], item: u64, gamma: f32) -> Self {
        let cams = cams
            .iter()
            .map(|(t, c)| (*t, c.clone().filter(|c| c.item == item)))
            .collect();
        let curve = (0..256)
            .map(|i| {
                let v = (i as f32 / 255.0).powf(1.0 / (1.0 + gamma));
                let v = (v - 0.5) * (1.0 + LIFT_CONTRAST) + 0.5;
                (v.clamp(0.0, 1.0) * 255.0).round() as u8
            })
            .collect();
        Self { cams, curve }
    }

    /// Lifts the webcam in an RGBA picture shown at `t`.
    pub fn apply(&self, rgba: &mut [u8], (w, h): (usize, usize), t: f32) {
        if self.curve.len() != 256 {
            return;
        }
        let Some(cam) = cam_at(&self.cams, t) else {
            return;
        };
        let px = |v: f32, n: usize| ((v * n as f32).round().max(0.0) as usize).min(n);
        let (x0, x1) = (px(cam.at[0], w), px(cam.at[2], w));
        for y in px(cam.at[1], h)..px(cam.at[3], h) {
            let Some(row) = rgba.get_mut((y * w + x0) * 4..(y * w + x1.max(x0)) * 4) else {
                return;
            };
            for p in row.as_chunks_mut::<4>().0 {
                for c in &mut p[..3] {
                    *c = self.curve[usize::from(*c)];
                }
            }
        }
    }
}

/// One decoded picture and when it is due.
pub struct Picture {
    pub at: f64,
    pub rgba: Vec<u8>,
}

/// Decodes the file from some second on (after `lead`), a few pictures ahead. FFmpeg waits while they are full, and
/// ends with this.
pub struct Reel {
    child: Child,
    pictures: Receiver<Picture>,
    next: Option<Picture>,
    ended: bool,
}

impl Reel {
    pub fn open(
        ffmpeg_path: &Path,
        path: &Path,
        (lead, from): (f32, f64),
        size: (usize, usize),
        fps: u32,
    ) -> std::io::Result<Self> {
        let start = format!("{:.3}", f64::from(lead) + from);
        let scale = format!("fps={fps},scale={}:{}:flags=bilinear", size.0, size.1);
        let mut child = ffmpeg(
            ffmpeg_path,
            &["-ss", &start],
            path,
            &["-an", "-vf", &scale, "-f", "rawvideo", "-pix_fmt", "rgba"],
        )
        .spawn()?;
        let (tx, pictures) = sync_channel(4);
        let Some(mut out) = child.stdout.take() else {
            return Err(std::io::Error::other("no pipe"));
        };
        let spawned = std::thread::Builder::new()
            .name("rehearsal-reel".into())
            .spawn(move || {
                for n in 0u32.. {
                    let mut rgba = vec![0; size.0 * size.1 * 4];
                    if out.read_exact(&mut rgba).is_err() {
                        return;
                    }
                    let at = from + f64::from(n) / f64::from(fps.max(1));
                    if tx.send(Picture { at, rgba }).is_err() {
                        return;
                    }
                }
            });
        if let Err(e) = spawned {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        Ok(Self {
            child,
            pictures,
            next: None,
            ended: false,
        })
    }

    /// The newest picture that is due at `now`, if there is a new one.
    pub fn due(&mut self, now: f64) -> Option<Picture> {
        let mut show = None;
        loop {
            if self.next.is_none() {
                match self.pictures.try_recv() {
                    Ok(p) => self.next = Some(p),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.ended = true;
                        break;
                    }
                }
            }
            if self.next.as_ref().is_some_and(|p| p.at > now) {
                break;
            }
            show = self.next.take();
        }
        show
    }

    /// Nothing more comes.
    pub fn ended(&self) -> bool {
        self.ended && self.next.is_none()
    }
}

impl Drop for Reel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten seconds: a voice that says something every other half second, over a steady game.
    fn stems(voice: f32, game: f32) -> Stems {
        let n: usize = 48_000 * 2 * 10;
        let tone = |i: usize, hz: f32| (i as f32 / 2.0 / RATE * hz * std::f32::consts::TAU).sin();
        Stems {
            voice: (0..n)
                .map(|i| {
                    let speaks = (i / 48_000).is_multiple_of(2);
                    if speaks {
                        tone(i, 700.0) * voice
                    } else {
                        0.0
                    }
                })
                .collect(),
            rest: (0..n).map(|i| tone(i, 430.0) * game).collect(),
        }
    }

    #[test]
    fn a_voice_under_the_game_is_noticed_and_one_above_it_is_not() {
        let drowned = listen(&stems(0.1, 0.2));
        assert!(drowned.spoke);
        let (above, at) = drowned.above.unwrap();
        assert!((above + 6.0).abs() < 1.0, "{above}");
        assert!((0.0..10.0).contains(&at));
        let clear = listen(&stems(0.3, 0.05)).above.unwrap().0;
        assert!(clear > 13.0, "{clear}");
        assert_eq!(listen(&stems(0.3, 0.0)).above, None, "nothing to drown in");
    }

    #[test]
    fn silence_is_no_voice_and_a_soft_stream_is_quiet() {
        assert!(!listen(&stems(0.0, 0.2)).spoke);
        assert!(!listen(&Stems::default()).spoke);
        assert!(listen(&stems(0.02, 0.005)).loud.unwrap() < QUIET_LUFS);
        assert!(listen(&stems(0.3, 0.05)).loud.unwrap() > QUIET_LUFS);
    }

    /// The faders may end before the sound is loud enough, and then it must not be called so.
    #[test]
    fn a_fix_knows_how_far_it_got() {
        let quiet = |gain, short| Finding::Quiet { gain, short };
        assert!(quiet(gain_of(9.0), 9.0).still_short().abs() < 0.01);
        assert!((quiet(2.0, 16.0).still_short() - 9.98).abs() < 0.01);
    }

    #[test]
    fn the_same_sound_is_lined_up() {
        let s = mix_down(&stems(0.3, 0.02), 1.0, 1.0);
        for shift in [-96_000isize, 0, 9_600, 57_600] {
            let late = moved(&s, shift, s.len());
            // It repeats every second, so a whole second more or less is as good.
            let got = lag(&s, &late);
            assert_eq!((got - shift).rem_euclid(96_000), 0, "{shift} {got}");
        }
        assert_eq!(lag(&[], &s), 0);
    }

    fn cams() -> Vec<(f32, Option<Cam>)> {
        let cam = Cam {
            item: 7,
            name: "Webcam".into(),
            at: [0.5, 0.5, 1.0, 1.0],
        };
        vec![(0.0, None), (1.0, Some(cam))]
    }

    /// Five seconds of a bright picture with a webcam of `face` in its corner.
    fn pictures(face: u8) -> Vec<Vec<u8>> {
        (0..10)
            .map(|_| {
                (0..LOOK_W * LOOK_H)
                    .flat_map(|i| {
                        let cam = i % LOOK_W >= LOOK_W / 2 && i / LOOK_W >= LOOK_H / 2;
                        let v = if cam { face } else { 200 };
                        [v, v, v, 255]
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_dark_webcam_is_noticed_and_lifted() {
        let found = watch(&pictures(40), &cams());
        let Some((Finding::Dark { cam, gamma }, Some(at))) = found.first().cloned() else {
            panic!("{found:?}");
        };
        assert_eq!(cam.item, 7);
        assert!(at >= 1.0, "only while it was shown");
        let look = Look::new(&cams(), cam.item, gamma);
        let mut p = pictures(40).remove(0);
        look.apply(&mut p, (LOOK_W, LOOK_H), 0.0);
        assert_eq!(p, pictures(40)[0], "not on screen yet");
        look.apply(&mut p, (LOOK_W, LOOK_H), 2.0);
        assert_eq!(p[0], 200, "the game stays as it is");
        assert!(p[(LOOK_W * LOOK_H - 1) * 4] > 85, "the face is lit");

        assert!(watch(&pictures(160), &cams()).is_empty(), "well lit");
        assert!(watch(&pictures(0), &cams()).is_empty(), "switched off");
        assert!(watch(&pictures(40), &[]).is_empty(), "no webcam");
    }

    /// What the watched picture shows is what the filter will do.
    #[test]
    fn the_preview_of_the_fix_is_the_fix() {
        let gamma = 0.8;
        let look = Look::new(&cams(), 7, gamma);
        for v in [0u8, 12, 90, 200, 255] {
            let frame = ferrous_core::VideoFrame::solid(1, 1, [v, v, v, 255]);
            let real = ferrous_render::filters::color_correction(
                &frame,
                gamma,
                LIFT_CONTRAST,
                0.0,
                0.0,
                0.0,
                1.0,
            );
            assert!(real.data[0].abs_diff(look.curve[usize::from(v)]) <= 1);
        }
    }

    #[test]
    fn a_black_picture_says_only_that() {
        let black = vec![vec![0; LOOK_W * LOOK_H * 4]; 10];
        assert_eq!(watch(&black, &cams()), vec![(Finding::Black, None)]);
    }

    #[test]
    fn a_few_missed_pictures_are_fine_and_many_are_not() {
        assert_eq!(stutter(&[], 60, 30.0), None);
        assert_eq!(stutter(&[(0.0, 100), (30.0, 110)], 60, 30.0), None);
        let many = [(0.0, 100), (10.0, 105), (11.0, 150), (30.0, 160)];
        assert_eq!(
            stutter(&many, 60, 30.0),
            Some((Finding::Stutter { missed: 60 }, Some(10.0)))
        );
    }

    #[test]
    fn a_real_file_is_gone_over_and_played() {
        let ffmpeg_path = Path::new("ffmpeg");
        let path =
            std::env::temp_dir().join(format!("ferrous-rehearsal-test-{}.mkv", std::process::id()));
        let made = ferrous_encode::ffmpeg::command(ffmpeg_path)
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg("testsrc2=s=320x180:r=30:d=3")
            .args(["-f", "lavfi", "-i", "sine=frequency=500:duration=3"])
            .args(["-c:v", "libx264", "-c:a", "aac"])
            .arg(&path)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let report = examine(ffmpeg_path, &path, Notes::default()).expect("gone over");
        assert!((report.seconds - 3.0).abs() < 0.6, "{}", report.seconds);
        assert_eq!(report.before.len(), report.after.len());
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        assert_eq!(report.findings[0].0, Finding::Silent { muted: false });

        // The countdown is cut off the front.
        let notes = Notes {
            ran: 2.0,
            ..Notes::default()
        };
        let cut = examine(ffmpeg_path, &path, notes).expect("gone over");
        assert!((cut.lead - 1.0).abs() < 0.1, "{}", cut.lead);
        assert!((cut.seconds - 2.0).abs() < 0.6, "{}", cut.seconds);

        let mut reel = Reel::open(ffmpeg_path, &path, (0.0, 1.0), (160, 90), 30).expect("opens");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let (mut last, mut seen) = (0.0, 0);
        while !reel.ended() && std::time::Instant::now() < deadline {
            if let Some(p) = reel.due(99.0) {
                assert!(p.at >= last && p.rgba.len() == 160 * 90 * 4);
                last = p.at;
                seen += 1;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(seen > 0 && (2.5..3.2).contains(&last), "{seen} to {last}");
        drop(reel);
        let _ = std::fs::remove_file(&path);
    }
}

//! What each recording file type can hold, checked against FFmpeg itself: `RecordingFormat` says
//! which sound and picture formats go together, Settings offers only those, and a wrong answer is
//! a recording that fails to start or plays without sound.

use std::path::Path;
use std::process::Command;

use ferrous_core::{AudioCodec, RecordingFormat};

/// FFmpeg on PATH, if it is at least version 7. The app ships a newer one, and an old one can hold
/// less, which says nothing about the app.
fn ffmpeg_is_current() -> bool {
    let Ok(out) = Command::new("ffmpeg").arg("-version").output() else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let version = text.split_whitespace().nth(2).unwrap_or_default();
    // A build from the development branch is called N-129410-g…, a release 7.1.
    let major = version
        .split('.')
        .next()
        .and_then(|v| v.parse::<u32>().ok());
    version.starts_with("N-") || major.is_some_and(|v| v >= 7)
}

/// Writes one second in `format` and says whether what was asked for can be read back.
fn holds(dir: &Path, format: RecordingFormat, codec: &[String], kind: &str) -> bool {
    let file = dir.join(format!("t.{}", format.extension()));
    let _ = std::fs::remove_file(&file);
    let source = if kind == "a" {
        "sine=r=48000:d=1"
    } else {
        "testsrc=s=320x180:r=30:d=1"
    };
    let mut write = Command::new("ffmpeg");
    write.args(["-v", "error", "-y", "-f", "lavfi", "-i", source]);
    write.args(codec);
    if matches!(
        format,
        RecordingFormat::Mp4 | RecordingFormat::Mov | RecordingFormat::FragmentedMp4
    ) {
        // As a recording is written, see `build_args`.
        write.args(["-movflags", "+frag_keyframe+empty_moov+default_base_moof"]);
    }
    write.args(["-f", format.ffmpeg_muxer()]).arg(&file);
    let wrote = write.output().is_ok_and(|o| o.status.success());
    // `-map 0:a` fails when there is no such stream, which is how MPEG-TS loses one.
    let mut read = Command::new("ffmpeg");
    read.args(["-v", "error", "-i"]).arg(&file);
    read.args(["-map", &format!("0:{kind}"), "-f", "null", "-"]);
    wrote && read.output().is_ok_and(|o| o.status.success())
}

#[test]
fn every_file_type_keeps_what_it_says() {
    if !ffmpeg_is_current() {
        eprintln!("no current ffmpeg on PATH; skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferrous-containers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a folder to write in");
    let mut wrong = Vec::new();
    for format in RecordingFormat::ALL {
        for codec in AudioCodec::ALL {
            let args = ferrous_encode::args::audio_args(codec, 160);
            if holds(&dir, format, &args, "a") != format.holds_audio(codec) {
                wrong.push(format!("{} with {}", format.label(), codec.label()));
            }
        }
        for encoder in ["libx264", "libx265", "libsvtav1"] {
            let args = ["-c:v".to_string(), encoder.to_string()];
            if holds(&dir, format, &args, "v") != format.holds_video(encoder) {
                wrong.push(format!("{} with {encoder}", format.label()));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(wrong.is_empty(), "FFmpeg disagrees about: {wrong:#?}");
}

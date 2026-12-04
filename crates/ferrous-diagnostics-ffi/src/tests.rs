//! Deterministic unit tests that need the internal clock and a stored (uncompressed) archive.

use std::fs;
use std::io::Read;
use std::path::PathBuf;

use crate::bundle::{build, write_archive};
use crate::clock::Utc;
use crate::config::parse;
use crate::error::*;

const KEY: &str = "live_SECRETSTREAMKEY_9f8e7d6c5b";

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fdiag_unit_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn cfg_for(dir: &std::path::Path, log: &str) -> String {
    serde_json::json!({
        "output_dir": dir.join("out"),
        "settings_json": {"stream": {"server": "rtmp://live.example/app", "key": KEY}, "fps": 60},
        "log_path": dir.join("app.log"),
        "notes": format!("it died when I pasted {KEY} here"),
        "gpu": "Test GPU",
        "versions": {"app": "1.2.3"},
        "engine_running": true,
    })
    .to_string()
    .replace("%LOG%", log)
}

#[test]
fn stored_archive_raw_bytes_hold_no_key_and_the_same_files_as_the_preview() {
    let d = tmp("raw");
    fs::write(
        d.join("app.log"),
        format!("line one\nconnect rtmp://live.example/app/{KEY}\nkey={KEY}\n"),
    )
    .unwrap();
    let cfg = parse(&cfg_for(&d, "")).unwrap();
    let now = Utc::from_unix(1_796_324_825);
    let built = build(&cfg, now).unwrap();
    let preview = built.preview_json();
    let path = write_archive(&built, zip::CompressionMethod::Stored).unwrap();
    assert!(path.ends_with("diagnostics-20261203-190705.zip"));
    let raw = fs::read(&path).unwrap();
    // Stored members: the raw archive is the uncompressed text, so this scan means something.
    assert!(!raw.windows(KEY.len()).any(|w| w == KEY.as_bytes()));
    assert!(raw.windows(b"<redacted>".len()).any(|w| w == b"<redacted>"));
    let mut zr = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
    let files = preview["files"].as_array().unwrap();
    assert_eq!(zr.len(), files.len());
    for f in files {
        let mut e = zr.by_name(f["path"].as_str().unwrap()).unwrap();
        let mut buf = Vec::new();
        e.read_to_end(&mut buf).unwrap();
        assert_eq!(buf.len() as u64, f["bytes"].as_u64().unwrap());
    }
}

#[test]
fn the_second_write_in_the_same_second_is_refused_and_leaves_the_first_alone() {
    let d = tmp("exists");
    fs::write(d.join("app.log"), "hello\n").unwrap();
    let cfg = parse(&cfg_for(&d, "")).unwrap();
    let now = Utc::from_unix(1_796_324_825);
    let first =
        write_archive(&build(&cfg, now).unwrap(), zip::CompressionMethod::Deflated).unwrap();
    let before = fs::read(&first).unwrap();
    let err =
        write_archive(&build(&cfg, now).unwrap(), zip::CompressionMethod::Deflated).unwrap_err();
    assert_eq!(err.code, FERROUS_DIAGNOSTICS_E_EXISTS);
    assert_eq!(fs::read(&first).unwrap(), before);
    let names: Vec<_> = fs::read_dir(d.join("out"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
}

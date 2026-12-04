//! Fake `ffmpeg` executables: a shell script on Unix, a `.cmd` on Windows. They print canned
//! output taken from text files next to them.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

pub enum Shim {
    /// libx264, aac and all three NVENC encoders.
    Full,
    /// libx264 and aac only.
    NoNvenc,
    /// aac and NVENC, no libx264.
    NoX264,
    /// Never answers.
    Hang,
    /// Prints "boom" on stderr and exits with this code.
    Exit(i32),
    /// Exits 0 but is not FFmpeg.
    Junk,
}

const HEADER: &str = "Encoders:\n V..... = Video\n A..... = Audio\n S..... = Subtitle\n ------\n";

fn encoders(list: &[&str]) -> String {
    let mut s = HEADER.to_string();
    for n in list {
        let kind = if *n == "aac" { 'A' } else { 'V' };
        s.push_str(&format!(" {kind}....D {n:<20} {n} (fake)\n"));
    }
    s
}

pub fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fpf_{tag}_{}_{}", std::process::id(), tag.len()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn make_shim(dir: &Path, kind: Shim) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let list: Vec<&str> = match kind {
        Shim::Full => vec!["libx264", "aac", "h264_nvenc", "hevc_nvenc", "av1_nvenc"],
        Shim::NoNvenc => vec!["libx264", "aac"],
        Shim::NoX264 => vec!["aac", "h264_nvenc"],
        _ => vec![],
    };
    std::fs::write(dir.join("encoders.txt"), encoders(&list)).unwrap();
    let version = match kind {
        Shim::Junk => "hello from not-ffmpeg\n",
        _ => "ffmpeg version 6.1.1-test Copyright (c) 2000-2023 the FFmpeg developers\nbuilt with a fake compiler\n",
    };
    std::fs::write(dir.join("version.txt"), version).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let body = match kind {
            Shim::Hang => "exec sleep 30".to_string(),
            Shim::Exit(n) => format!("echo boom >&2\nexit {n}"),
            _ => "d=$(dirname \"$0\")\ncase \"$*\" in\n  *-version*) cat \"$d/version.txt\" ;;\n  *-encoders*) cat \"$d/encoders.txt\" ;;\nesac\nexit 0".to_string(),
        };
        let p = dir.join("ffmpeg-shim");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }
    #[cfg(windows)]
    {
        let body = match kind {
            Shim::Hang => "ping -n 30 127.0.0.1 >nul".to_string(),
            Shim::Exit(n) => format!("echo boom 1>&2\r\nexit /b {n}"),
            _ => "echo %* | findstr /C:\"-version\" >nul && type \"%~dp0version.txt\" && exit /b 0\r\necho %* | findstr /C:\"-encoders\" >nul && type \"%~dp0encoders.txt\" && exit /b 0\r\nexit /b 0".to_string(),
        };
        let p = dir.join("ffmpeg-shim.cmd");
        std::fs::write(&p, format!("@echo off\r\n{body}\r\n")).unwrap();
        p
    }
}

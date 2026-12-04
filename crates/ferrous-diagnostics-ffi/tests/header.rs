//! Compiles `include/ferrous_diagnostics.h` as C (C11, warnings as errors) and as C++ (C++17), links
//! the result against the built library and runs it. Skipped when no C compiler is on PATH.
//! The MSVC equivalent for Windows is `tests/header/check.bat`.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").output().is_ok()
}

fn library_dir() -> PathBuf {
    // target/<profile>/deps/header-xxxx -> target/<profile>
    let exe = std::env::current_exe().unwrap();
    exe.parent().unwrap().parent().unwrap().to_path_buf()
}

/// `cargo test` does not always build the cdylib; build it into the same target directory.
fn ensure_library() {
    let lib = library_dir();
    let present = ["so", "dylib", "a"].iter().any(|ext| {
        lib.join(format!("libferrous_diagnostics_ffi.{ext}"))
            .exists()
    });
    if present {
        return;
    }
    let mut cmd = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cmd.args(["build", "-p", "ferrous-diagnostics-ffi", "--target-dir"])
        .arg(lib.parent().unwrap());
    if lib.file_name().is_some_and(|n| n == "release") {
        cmd.arg("--release");
    }
    assert!(cmd.status().unwrap().success(), "cargo build failed");
}

fn build(compiler: &str, source: &str, std_flag: &str, out: &Path) {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let lib = library_dir();
    let status = Command::new(compiler)
        .arg(std_flag)
        .args(["-Wall", "-Wextra", "-Wpedantic", "-Werror"])
        .arg("-I")
        .arg(manifest.join("include"))
        .arg(manifest.join("tests/header").join(source))
        .arg("-o")
        .arg(out)
        .arg("-L")
        .arg(&lib)
        .arg("-lferrous_diagnostics_ffi")
        .arg(format!("-Wl,-rpath,{}", lib.display()))
        .status()
        .unwrap();
    assert!(status.success(), "{compiler} failed on {source}");
    // The smoke test writes a bundle into ./fdiag_smoke_out, so give it its own working folder.
    let work = out.with_extension("work");
    std::fs::create_dir_all(&work).unwrap();
    let run = Command::new(out).current_dir(&work).output().unwrap();
    assert!(
        run.status.success(),
        "smoke test exited with {:?}",
        run.status.code()
    );
    assert!(String::from_utf8_lossy(&run.stdout).contains("smoke test ok"));
}

#[test]
#[cfg(unix)]
fn header_compiles_and_links_as_c_and_cpp() {
    let tmp = std::env::temp_dir().join(format!("ferrous-diagnostics-hdr-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    ensure_library();
    if have("cc") {
        build("cc", "smoke.c", "-std=c11", &tmp.join("smoke_c"));
    } else {
        eprintln!("skipping C: no cc");
    }
    if have("c++") {
        build("c++", "smoke.cpp", "-std=c++17", &tmp.join("smoke_cpp"));
    } else {
        eprintln!("skipping C++: no c++");
    }
}

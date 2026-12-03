//! Compile-checks the committed cbindgen header with the MSVC C and C++ compilers.
//!
//! The probes are small translation units that call every exported declaration, so a stale or
//! malformed `include/ferrous_webdock.h` fails the build with `/W4 /WX` (C) and `/W4 /WX /EHsc`
//! (C++). They define no `main`; the resulting static libraries are linked into the test binary.

use std::env;
use std::path::PathBuf;

fn main() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("manifest dir"));
    println!("cargo:rerun-if-changed=include/ferrous_webdock.h");
    println!("cargo:rerun-if-changed=tests/header/abi.c");
    println!("cargo:rerun-if-changed=tests/header/abi.cpp");

    // The crate is Windows/MSVC-only. Other targets never link WebView2; skip the probe rather
    // than fail on a missing cl.exe.
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let include = root.join("include");

    cc::Build::new()
        .file(root.join("tests/header/abi.c"))
        .include(&include)
        .warnings(true)
        .flag("/W4")
        .flag("/WX")
        .compile("ferrous_webdock_header_c");

    cc::Build::new()
        .cpp(true)
        .file(root.join("tests/header/abi.cpp"))
        .include(&include)
        .warnings(true)
        .flag("/W4")
        .flag("/WX")
        .flag("/EHsc")
        .compile("ferrous_webdock_header_cpp");
}

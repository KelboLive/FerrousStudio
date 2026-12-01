//! Embeds the application icon and the Windows application manifest (Common Controls v6, Windows
//! 10/11 compatibility, long paths) into ferrous.exe.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=windows/ferrous.rc");
    println!("cargo:rerun-if-changed=windows/ferrous.manifest");
    println!("cargo:rerun-if-changed=windows/ferrous.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // The version in the .rc must follow Cargo.toml, or every installed build claims to be
        // whatever was typed there (1.0.0) and users can't tell which build they are running.
        let version = std::env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
        let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
        let major = parts.next().unwrap_or(0);
        let minor = parts.next().unwrap_or(0);
        let patch = parts.next().unwrap_or(0);
        let src = PathBuf::from("windows");
        let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
        let rc = std::fs::read_to_string(src.join("ferrous.rc")).expect("read ferrous.rc");
        let rc = rc
            .replace(
                "FILEVERSION 1,0,0,0",
                &format!("FILEVERSION {major},{minor},{patch},0"),
            )
            .replace(
                "PRODUCTVERSION 1,0,0,0",
                &format!("PRODUCTVERSION {major},{minor},{patch},0"),
            )
            .replace(
                "\"FileVersion\", \"1.0.0\"",
                &format!("\"FileVersion\", \"{version}\""),
            )
            .replace(
                "\"ProductVersion\", \"1.0.0\"",
                &format!("\"ProductVersion\", \"{version}\""),
            );
        // The .rc refers to its neighbours by name; keep them together in OUT_DIR.
        for f in ["ferrous.manifest", "ferrous.ico"] {
            std::fs::copy(src.join(f), out.join(f)).expect("copy resource");
        }
        let out_rc = out.join("ferrous.rc");
        std::fs::write(&out_rc, rc).expect("write ferrous.rc");
        embed_resource::compile(out_rc, embed_resource::NONE)
            .manifest_required()
            .unwrap();
    }
}

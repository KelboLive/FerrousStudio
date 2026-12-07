//! `ferrous-update-tool`: the offline signing helper behind `tools/update-manifest.ps1`.
//!
//! It is **not** part of the shell and not part of the C ABI. It exists because PowerShell has no
//! Ed25519 implementation worth trusting, and the crypto must be the same code the verifier uses.
//! Build/run it through the wrapper:
//!
//! ```text
//! pwsh -File tools/update-manifest.ps1 New-Key
//! pwsh -File tools/update-manifest.ps1 Sign -ManifestPath update.json
//! pwsh -File tools/update-manifest.ps1 Verify -ManifestPath update.json
//! ```
//!
//! Output is one JSON object on stdout (`ok` is true/false). Exit codes: 0 success, 2 any failure
//! (the JSON carries the verifier's error code and message).

use std::path::PathBuf;
use std::process::ExitCode;

use ferrous_update_ffi::tooling::{self, ToolError};
use serde_json::json;

const USAGE: &str = "\
ferrous-update-tool <command> [options]

Commands:
  new-key --key <file> [--force]                       generate a raw 32-byte Ed25519 seed
  sign    --key <file> --manifest <file> [--signature <file>]
                                                       sign the manifest's exact bytes
  verify  --key <64-hex | key file> --manifest <file> [--signature <file>]
                                                       verify the detached signature
";

fn option(args: &[String], name: &str) -> Option<String> {
    let mut i = 0;
    while i + 1 < args.len() {
        if args[i] == name {
            return Some(args[i + 1].clone());
        }
        i += 1;
    }
    None
}

fn fail(code: i32, message: impl Into<String>) -> ExitCode {
    let value = json!({
        "ok": false,
        "error": { "code": code, "message": message.into() },
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&value).unwrap_or_default()
    );
    ExitCode::from(2)
}

fn from_tool_error(error: ToolError) -> ExitCode {
    fail(error.code, error.message)
}

fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        print!("{USAGE}");
        return ExitCode::from(2);
    };
    if command == "--help" || command == "-h" || command == "help" {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let rest = &args[1..];

    match command {
        "new-key" => {
            let Some(key) = option(rest, "--key") else {
                return fail(-1, "new-key needs --key <file>");
            };
            match tooling::new_key(&PathBuf::from(key), rest.iter().any(|a| a == "--force")) {
                Ok(value) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&value).unwrap_or_default()
                    );
                    ExitCode::SUCCESS
                }
                Err(error) => from_tool_error(error),
            }
        }
        "sign" => {
            let (Some(key), Some(manifest)) = (option(rest, "--key"), option(rest, "--manifest"))
            else {
                return fail(-1, "sign needs --key <file> and --manifest <file>");
            };
            let signature = option(rest, "--signature").map(PathBuf::from);
            match tooling::sign_manifest(
                &PathBuf::from(key),
                &PathBuf::from(manifest),
                signature.as_deref(),
            ) {
                Ok(value) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&value).unwrap_or_default()
                    );
                    ExitCode::SUCCESS
                }
                Err(error) => from_tool_error(error),
            }
        }
        "verify" => {
            let (Some(key), Some(manifest)) = (option(rest, "--key"), option(rest, "--manifest"))
            else {
                return fail(
                    -1,
                    "verify needs --key <64-hex | key file> and --manifest <file>",
                );
            };
            let signature = option(rest, "--signature").map(PathBuf::from);
            match tooling::verify_manifest(&key, &PathBuf::from(manifest), signature.as_deref()) {
                Ok(value) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&value).unwrap_or_default()
                    );
                    ExitCode::SUCCESS
                }
                Err(error) => from_tool_error(error),
            }
        }
        other => fail(-1, format!("unknown command \"{other}\"; try --help")),
    }
}

fn main() -> ExitCode {
    run()
}

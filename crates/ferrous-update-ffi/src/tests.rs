//! Update FFI tests: signature verification and update package handling.
//!
//! These tests verify the update system: signature verification (ed25519),
//! update package parsing, and update application. Agents working on the
//! update system should read this first.

use std::ffi::{c_char, CStr, CString};
use std::path::{Path, PathBuf};

use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::*;

// ---- fixtures --------------------------------------------------------------------------------

fn tmp(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!(
        "ferrous-update-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// A keypair generated for the test: the 32-byte seed is the SHA-256 of a label, so each name is a
/// different key and every run is reproducible.
fn keypair(label: &str) -> (SigningKey, String) {
    let seed: [u8; 32] = Sha256::digest(label.as_bytes()).into();
    let sk = SigningKey::from_bytes(&seed);
    let hex = io::hex(&sk.verifying_key().to_bytes());
    (sk, hex)
}

fn sig_text(sk: &SigningKey, bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(sk.sign(bytes).to_bytes())
}

struct Release {
    dir: PathBuf,
    manifest: PathBuf,
    sig: PathBuf,
    key: String,
}

fn host_os() -> String {
    std::env::consts::OS.to_string()
}
fn host_arch() -> String {
    std::env::consts::ARCH.to_string()
}

fn asset(os: &str, arch: &str, kind: &str, n: u64) -> Value {
    json!({
        "os": os, "arch": arch, "kind": kind,
        "url": format!("https://example.invalid/ferrous/{os}-{arch}-{kind}-{n}"),
        "size": 1000 + n,
        "sha256": io::sha256_hex(format!("asset {n}").as_bytes()),
    })
}

fn doc(version: &str, channel: &str, min: &str, assets: Vec<Value>) -> Value {
    json!({
        "schema": "ferrous.update/1",
        "version": version,
        "channel": channel,
        "published_at": "2026-12-03T18:30:00Z",
        "notes_url": "https://example.invalid/notes",
        "min_supported": min,
        "assets": assets,
    })
}

/// A manifest for this host with both kinds.
fn host_doc(version: &str, channel: &str, min: &str) -> Value {
    doc(
        version,
        channel,
        min,
        vec![
            asset(&host_os(), &host_arch(), "installer", 1),
            asset(&host_os(), &host_arch(), "portable", 2),
        ],
    )
}

/// Writes `text` as the manifest and signs exactly those bytes with `signer`.
fn release_raw(text: &[u8], signer: &SigningKey, key: &str) -> Release {
    let dir = tmp("rel");
    let manifest = dir.join("update.json");
    let sig = dir.join("update.json.sig");
    std::fs::write(&manifest, text).unwrap();
    std::fs::write(&sig, format!("{}\n", sig_text(signer, text))).unwrap();
    Release {
        dir,
        manifest,
        sig,
        key: key.to_string(),
    }
}

fn release(v: &Value) -> (Release, SigningKey) {
    let (sk, key) = keypair("release-key");
    let text = serde_json::to_string_pretty(v).unwrap();
    (release_raw(text.as_bytes(), &sk, &key), sk)
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn last_error() -> String {
    let p = ferrous_update_last_error();
    assert!(!p.is_null());
    unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_string()
}

fn take(out: *mut c_char) -> Value {
    assert!(!out.is_null());
    let v = serde_json::from_str(unsafe { CStr::from_ptr(out) }.to_str().unwrap()).unwrap();
    unsafe { ferrous_update_string_free(out) };
    v
}

fn verify_at(manifest: &Path, sig: &Path, key: &str) -> Result<Value, i32> {
    let mut out = std::ptr::null_mut();
    let (m, s, k) = (
        c(manifest.to_str().unwrap()),
        c(sig.to_str().unwrap()),
        c(key),
    );
    let code = unsafe {
        ferrous_update_verify_manifest_json(m.as_ptr(), s.as_ptr(), k.as_ptr(), &mut out)
    };
    if code == 0 {
        Ok(take(out))
    } else {
        assert!(out.is_null());
        Err(code)
    }
}

fn verify(r: &Release) -> Result<Value, i32> {
    verify_at(&r.manifest, &r.sig, &r.key)
}

fn check(r: &Release, current: &str, channel: &str) -> Result<Value, i32> {
    check_for(r, current, channel, None)
}

fn check_for(
    r: &Release,
    current: &str,
    channel: &str,
    target: Option<(&str, &str, &str)>,
) -> Result<Value, i32> {
    let mut out = std::ptr::null_mut();
    let (cur, ch) = (c(current), c(channel));
    let (m, s, k) = (
        c(r.manifest.to_str().unwrap()),
        c(r.sig.to_str().unwrap()),
        c(&r.key),
    );
    let code = unsafe {
        match target {
            None => ferrous_update_check_json(
                cur.as_ptr(),
                ch.as_ptr(),
                m.as_ptr(),
                s.as_ptr(),
                k.as_ptr(),
                &mut out,
            ),
            Some((os, arch, kind)) => {
                let (os, arch, kind) = (c(os), c(arch), c(kind));
                ferrous_update_check_for_json(
                    cur.as_ptr(),
                    ch.as_ptr(),
                    m.as_ptr(),
                    s.as_ptr(),
                    k.as_ptr(),
                    os.as_ptr(),
                    arch.as_ptr(),
                    kind.as_ptr(),
                    &mut out,
                )
            }
        }
    };
    if code == 0 {
        Ok(take(out))
    } else {
        assert!(out.is_null());
        Err(code)
    }
}

fn verify_asset(path: &Path, sha: &str, size: u64) -> Result<Value, i32> {
    let mut out = std::ptr::null_mut();
    let (p, h) = (c(path.to_str().unwrap()), c(sha));
    let code = unsafe { ferrous_update_verify_asset_json(p.as_ptr(), h.as_ptr(), size, &mut out) };
    if code == 0 {
        Ok(take(out))
    } else {
        assert!(out.is_null());
        Err(code)
    }
}

// ---- preamble and example --------------------------------------------------------------------

#[test]
fn preamble() {
    assert_eq!(ferrous_update_abi_version(), 0x10000);
    let v = unsafe { CStr::from_ptr(ferrous_update_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-update-ffi "));
    unsafe { ferrous_update_string_free(std::ptr::null_mut()) };
}

#[test]
fn the_example_is_a_valid_manifest_with_a_placeholder_signature() {
    let mut out = std::ptr::null_mut();
    assert_eq!(unsafe { ferrous_update_manifest_example_json(&mut out) }, 0);
    let ex = take(out);
    assert_eq!(ex["schema"], "ferrous.update.example/1");
    let text = ex["manifest_text"].as_str().unwrap();
    let m = manifest::parse(text.as_bytes()).unwrap_or_else(|f| panic!("{}", f.1));
    assert_eq!(m.version, "1.2.0");
    assert_eq!(m.assets.len(), 2);
    // The placeholder never verifies, and says so rather than looking real.
    let dir = tmp("example");
    std::fs::write(dir.join("m.json"), text).unwrap();
    std::fs::write(dir.join("m.sig"), ex["signature_text"].as_str().unwrap()).unwrap();
    assert_eq!(
        verify_at(
            &dir.join("m.json"),
            &dir.join("m.sig"),
            ex["public_key_hex"].as_str().unwrap()
        ),
        Err(FERROUS_UPDATE_E_BAD_SIGNATURE)
    );
    assert!(ex["notes"].as_array().unwrap().len() >= 3);
}

// ---- signature coverage ----------------------------------------------------------------------

#[test]
fn a_valid_manifest_is_accepted() {
    let (r, sk) = release(&host_doc("1.2.0", "stable", "1.0.0"));
    let v = verify(&r).unwrap();
    assert_eq!(v["valid"], true);
    assert_eq!(v["manifest"]["version"], "1.2.0");
    assert_eq!(v["manifest"]["assets"].as_array().unwrap().len(), 2);
    assert_eq!(v["manifest"]["schema"], "ferrous.update/1");
    // The key id is the first 8 bytes of SHA-256 of the raw key, as hex.
    let raw = sk.verifying_key().to_bytes();
    assert_eq!(v["key_id"], io::hex(&Sha256::digest(raw)[..8]));
    assert_eq!(v["key_id"].as_str().unwrap().len(), 16);
    assert_eq!(
        v["manifest_sha256"],
        io::sha256_hex(&std::fs::read(&r.manifest).unwrap())
    );
    // Uppercase key hex and a signature file wrapped at 76 columns with CRLF also work.
    let mut r2 = release_raw(
        &std::fs::read(&r.manifest).unwrap(),
        &sk,
        &r.key.to_uppercase(),
    );
    let wrapped: String = sig_text(&sk, &std::fs::read(&r2.manifest).unwrap())
        .as_bytes()
        .chunks(76)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join("\r\n");
    std::fs::write(&r2.sig, format!("{wrapped}\r\n")).unwrap();
    assert!(verify(&r2).is_ok());
    r2.key = format!("  {}\n", r.key);
    assert!(verify(&r2).is_ok());
}

#[test]
fn any_one_byte_change_to_the_manifest_is_rejected() {
    let (r, _) = release(&host_doc("1.2.0", "stable", "1.0.0"));
    let good = std::fs::read(&r.manifest).unwrap();
    let mut rejected = 0;
    // Flip one bit in every byte position: the signature must fail every time, whether or not the
    // result is still valid JSON.
    for i in 0..good.len() {
        let mut bad = good.clone();
        bad[i] ^= 0x01;
        std::fs::write(&r.manifest, &bad).unwrap();
        let got = verify(&r);
        assert_eq!(got, Err(FERROUS_UPDATE_E_BAD_SIGNATURE), "byte {i}");
        rejected += 1;
    }
    assert_eq!(rejected, good.len());
    std::fs::write(&r.manifest, &good).unwrap();
    assert!(verify(&r).is_ok());
}

#[test]
fn a_one_byte_change_to_the_signature_is_rejected() {
    let (r, sk) = release(&host_doc("1.2.0", "stable", "1.0.0"));
    let bytes = std::fs::read(&r.manifest).unwrap();
    let raw = sk.sign(&bytes).to_bytes();
    for i in 0..64 {
        let mut bad = raw;
        bad[i] ^= 0x01;
        std::fs::write(
            &r.sig,
            base64::engine::general_purpose::STANDARD.encode(bad),
        )
        .unwrap();
        assert_eq!(
            verify(&r),
            Err(FERROUS_UPDATE_E_BAD_SIGNATURE),
            "signature byte {i}"
        );
    }
    // A signature of the wrong length or not base64 is a format error, not a verification failure.
    std::fs::write(
        &r.sig,
        base64::engine::general_purpose::STANDARD.encode(&raw[..63]),
    )
    .unwrap();
    assert_eq!(verify(&r), Err(FERROUS_UPDATE_E_SIGNATURE_FORMAT));
    assert!(last_error().contains("64 bytes"));
    for junk in ["not base64 !!", "", "   \n", "AAAA", "AA==AA=="] {
        std::fs::write(&r.sig, junk).unwrap();
        assert_eq!(
            verify(&r),
            Err(FERROUS_UPDATE_E_SIGNATURE_FORMAT),
            "{junk:?}"
        );
    }
    std::fs::write(&r.sig, [0xffu8, 0xfe, 0x00]).unwrap();
    assert_eq!(verify(&r), Err(FERROUS_UPDATE_E_SIGNATURE_FORMAT));
}

#[test]
fn the_wrong_key_is_rejected() {
    let (r, _) = release(&host_doc("1.2.0", "stable", "1.0.0"));
    let (_, other) = keypair("someone-else");
    assert_eq!(
        verify_at(&r.manifest, &r.sig, &other),
        Err(FERROUS_UPDATE_E_BAD_SIGNATURE)
    );
    // A manifest signed by the wrong key, verified with the right one.
    let (wrong_sk, _) = keypair("someone-else");
    let r2 = release_raw(&std::fs::read(&r.manifest).unwrap(), &wrong_sk, &r.key);
    assert_eq!(verify(&r2), Err(FERROUS_UPDATE_E_BAD_SIGNATURE));
}

#[test]
fn key_length_and_format_errors_are_specific() {
    let (r, _) = release(&host_doc("1.2.0", "stable", "1.0.0"));
    for (key, code) in [
        ("", FERROUS_UPDATE_E_INVALID),
        ("abcd", FERROUS_UPDATE_E_KEY_LENGTH),
        (&r.key[..62], FERROUS_UPDATE_E_KEY_LENGTH),
        (&format!("{}00", r.key), FERROUS_UPDATE_E_KEY_LENGTH),
        (&"zz".repeat(32), FERROUS_UPDATE_E_KEY_FORMAT),
    ] {
        let mut out = std::ptr::null_mut();
        let (m, s, k) = (
            c(r.manifest.to_str().unwrap()),
            c(r.sig.to_str().unwrap()),
            c(key),
        );
        let got = unsafe {
            ferrous_update_verify_manifest_json(m.as_ptr(), s.as_ptr(), k.as_ptr(), &mut out)
        };
        assert_eq!(got, code, "{key:?}");
        assert!(out.is_null());
    }
    assert!(last_error().contains("hexadecimal"));
    // 32 bytes that are not a point on the curve.
    let off_curve = format!("{}02", "ff".repeat(31));
    assert!(matches!(
        verify_at(&r.manifest, &r.sig, &off_curve),
        Err(FERROUS_UPDATE_E_KEY_FORMAT) | Err(FERROUS_UPDATE_E_BAD_SIGNATURE)
    ));
    // A weak (small-order) key never validates anything.
    let identity = format!("01{}", "00".repeat(31));
    assert!(verify_at(&r.manifest, &r.sig, &identity).is_err());
}

#[test]
fn malformed_oversized_and_unsupported_manifests_are_rejected_even_when_signed() {
    let (sk, key) = keypair("release-key");
    // Signed but not JSON, not an object, not UTF-8, with a BOM: the signature is fine, the document is not.
    for (text, what) in [
        (&b"not json"[..], "valid JSON"),
        (&b"[1,2,3]"[..], "object"),
        (&b"{\"schema\": \"ferrous.update/1\""[..], "valid JSON"),
        (&b"\xff\xfe{}"[..], "UTF-8"),
        (&b"\xEF\xBB\xBF{}"[..], "valid JSON"),
    ] {
        let r = release_raw(text, &sk, &key);
        assert_eq!(verify(&r), Err(FERROUS_UPDATE_E_MALFORMED), "{text:?}");
        assert!(last_error().contains(what), "{} for {text:?}", last_error());
    }
    // Unsupported schema: a different version, a different product, a missing field.
    for schema in ["ferrous.update/2", "ferrous.update/0", "other/1", ""] {
        let mut d = host_doc("1.2.0", "stable", "1.0.0");
        d["schema"] = json!(schema);
        let (r, _) = release(&d);
        assert_eq!(verify(&r), Err(FERROUS_UPDATE_E_SCHEMA), "{schema:?}");
        assert!(last_error().contains("unsupported manifest schema"));
    }
    // A /2 document with a different shape is still "unsupported schema", not "malformed".
    let r = release_raw(br#"{"schema":"ferrous.update/2","releases":[]}"#, &sk, &key);
    assert_eq!(verify(&r), Err(FERROUS_UPDATE_E_SCHEMA));
    let mut d = host_doc("1.2.0", "stable", "1.0.0");
    d.as_object_mut().unwrap().remove("schema");
    assert_eq!(verify(&release(&d).0), Err(FERROUS_UPDATE_E_MALFORMED));

    // Oversized: over 1 MiB is refused before it is read (and before it is verified).
    let big = vec![b' '; 1024 * 1024 + 1];
    let r = release_raw(&big, &sk, &key);
    assert_eq!(verify(&r), Err(FERROUS_UPDATE_E_TOO_LARGE));
    assert!(last_error().contains("manifest"));
    // Exactly 1 MiB is read (and is then malformed: a blank document).
    let edge = vec![b' '; 1024 * 1024];
    assert_eq!(
        verify(&release_raw(&edge, &sk, &key)),
        Err(FERROUS_UPDATE_E_MALFORMED)
    );
    // The signature file is bounded at 4 KiB.
    let (r, _) = release(&host_doc("1.2.0", "stable", "1.0.0"));
    std::fs::write(&r.sig, vec![b'A'; 4097]).unwrap();
    assert_eq!(verify(&r), Err(FERROUS_UPDATE_E_TOO_LARGE));
    assert!(last_error().contains("signature"));
    // Missing files, a folder.
    assert_eq!(
        verify_at(&r.dir.join("nope.json"), &r.sig, &r.key),
        Err(FERROUS_UPDATE_E_NOT_FOUND)
    );
    assert_eq!(
        verify_at(&r.manifest, &r.dir.join("nope.sig"), &r.key),
        Err(FERROUS_UPDATE_E_NOT_FOUND)
    );
    assert_eq!(
        verify_at(&r.dir, &r.sig, &r.key),
        Err(FERROUS_UPDATE_E_INVALID)
    );
}

#[test]
fn a_reserialised_manifest_fails_instead_of_being_fixed() {
    // The signed bytes are compact with a particular key order; the "same" document re-serialised
    // (pretty-printed, keys sorted) is semantically identical and must NOT verify.
    let (sk, key) = keypair("release-key");
    let compact = br#"{"version":"1.2.0","schema":"ferrous.update/1","channel":"stable","published_at":"2026-12-03T18:30:00Z","notes_url":"https://example.invalid/n","min_supported":"1.0.0","assets":[]}"#;
    let r = release_raw(compact, &sk, &key);
    assert!(verify(&r).is_ok());
    let value: Value = serde_json::from_slice(compact).unwrap();
    for reserialised in [
        serde_json::to_string_pretty(&value).unwrap(),
        serde_json::to_string(&value).unwrap(),
        format!("{}\n", String::from_utf8_lossy(compact)),
        String::from_utf8_lossy(compact).replace(',', ", "),
        String::from_utf8_lossy(compact).replace('\n', "\r\n") + "\r\n",
    ] {
        assert_ne!(reserialised.as_bytes(), compact.as_slice());
        std::fs::write(&r.manifest, &reserialised).unwrap();
        assert_eq!(
            verify(&r),
            Err(FERROUS_UPDATE_E_BAD_SIGNATURE),
            "{reserialised}"
        );
    }
}

#[test]
fn a_file_rewritten_after_signing_is_rejected() {
    let (r, _) = release(&host_doc("1.2.0", "stable", "1.0.0"));
    assert!(verify(&r).is_ok());
    // An attacker swaps in a manifest pointing at their own asset (still valid JSON), keeping the old .sig.
    let mut d = host_doc("1.2.0", "stable", "1.0.0");
    d["assets"][0]["url"] = json!("https://evil.invalid/Setup.exe");
    std::fs::write(&r.manifest, serde_json::to_string_pretty(&d).unwrap()).unwrap();
    assert_eq!(verify(&r), Err(FERROUS_UPDATE_E_BAD_SIGNATURE));
    assert_eq!(
        check(&r, "1.0.0", "stable"),
        Err(FERROUS_UPDATE_E_BAD_SIGNATURE)
    );
}

// ---- manifest rules --------------------------------------------------------------------------

#[test]
fn manifest_fields_are_validated_with_paths() {
    type Mutation = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(Mutation, &str)> = vec![
        (Box::new(|d| d["version"] = json!("1.2")), "version"),
        (Box::new(|d| d["version"] = json!("v1.2.0")), "version"),
        (Box::new(|d| d["version"] = json!(1)), "version"),
        (Box::new(|d| d["channel"] = json!("canary")), "channel"),
        (
            Box::new(|d| d["version"] = json!("1.2.0-beta.1")),
            "a stable release cannot be a pre-release",
        ),
        (
            Box::new(|d| d["published_at"] = json!("2026-12-03 18:30:00")),
            "published_at",
        ),
        (
            Box::new(|d| d["published_at"] = json!("2026-12-03T18:30:00+01:00")),
            "published_at",
        ),
        (
            Box::new(|d| d["published_at"] = json!("2026-02-30T00:00:00Z")),
            "published_at",
        ),
        (
            Box::new(|d| d["published_at"] = json!("2026-12-03T24:00:00Z")),
            "published_at",
        ),
        (
            Box::new(|d| d["notes_url"] = json!("http://example.invalid/n")),
            "notes_url",
        ),
        (Box::new(|d| d["notes_url"] = json!("")), "notes_url"),
        (
            Box::new(|d| d["min_supported"] = json!("2.0.0")),
            "min_supported",
        ),
        (
            Box::new(|d| d["min_supported"] = json!("one")),
            "min_supported",
        ),
        (Box::new(|d| d["assets"] = json!({})), "assets"),
        (
            Box::new(|d| d["assets"][0]["os"] = json!("Windows")),
            "assets[0].os",
        ),
        (
            Box::new(|d| d["assets"][0]["arch"] = json!("")),
            "assets[0].arch",
        ),
        (
            Box::new(|d| d["assets"][0]["kind"] = json!("msi")),
            "assets[0].kind",
        ),
        (
            Box::new(|d| d["assets"][0]["url"] = json!("ftp://x/y")),
            "assets[0].url",
        ),
        (
            Box::new(|d| d["assets"][0]["size"] = json!(0)),
            "assets[0].size",
        ),
        (
            Box::new(|d| d["assets"][0]["size"] = json!(-5)),
            "assets[0].size",
        ),
        (
            Box::new(|d| d["assets"][0]["size"] = json!(1.5)),
            "assets[0].size",
        ),
        (
            Box::new(|d| d["assets"][0]["size"] = json!("10")),
            "assets[0].size",
        ),
        (
            Box::new(|d| d["assets"][0]["sha256"] = json!("abc")),
            "assets[0].sha256",
        ),
        (
            Box::new(|d| d["assets"][0]["sha256"] = json!("g".repeat(64))),
            "assets[0].sha256",
        ),
        (
            Box::new(|d| {
                d["assets"][0].as_object_mut().unwrap().remove("url");
            }),
            "assets[0].url",
        ),
        (
            Box::new(|d| d["assets"][1] = d["assets"][0].clone()),
            "assets[1]",
        ),
    ];
    for (mutate, expect) in cases {
        let mut d = host_doc("1.2.0", "stable", "1.0.0");
        mutate(&mut d);
        let (r, _) = release(&d);
        assert_eq!(verify(&r), Err(FERROUS_UPDATE_E_MALFORMED), "{expect}");
        assert!(
            last_error().contains(expect),
            "wanted {expect}, got {}",
            last_error()
        );
    }
    // Things that are fine: fractional seconds, a pre-release on beta, uppercase hash (normalised),
    // unknown extra fields, an empty asset list.
    let mut d = host_doc("1.3.0-beta.2", "beta", "1.0.0");
    d["published_at"] = json!("2026-12-03T18:30:00.123Z");
    d["assets"][0]["sha256"] = json!("AB".repeat(32));
    d["future_field"] = json!({ "anything": true });
    d["assets"][1]["extra"] = json!(1);
    let (r, _) = release(&d);
    let v = verify(&r).unwrap();
    assert_eq!(v["manifest"]["assets"][0]["sha256"], "ab".repeat(32));
    assert!(verify(&release(&doc("1.2.0", "stable", "1.0.0", vec![])).0).is_ok());
    // Leap days are real dates.
    assert!(manifest::valid_timestamp("2028-02-29T00:00:00Z"));
    assert!(!manifest::valid_timestamp("2026-02-29T00:00:00Z"));
    assert!(!manifest::valid_timestamp("2026-12-03T18:30:00"));
}

// ---- check: channels, versions, min_supported, assets ----------------------------------------

#[test]
fn channel_filtering() {
    // (manifest channel, client channel, allowed)
    for (m, client, allowed) in [
        ("stable", "stable", true),
        ("stable", "beta", true),
        ("stable", "nightly", true),
        ("beta", "stable", false),
        ("beta", "beta", true),
        ("beta", "nightly", true),
        ("nightly", "stable", false),
        ("nightly", "beta", false),
        ("nightly", "nightly", true),
    ] {
        let version = if m == "stable" { "1.3.0" } else { "1.3.0-rc.1" };
        let (r, _) = release(&host_doc(version, m, "1.0.0"));
        let got = check(&r, "1.2.0", client).unwrap();
        assert_eq!(got["available"], allowed, "{m} manifest, {client} client");
        assert_eq!(
            got["reason"],
            if allowed {
                "update_available"
            } else {
                "channel_not_allowed"
            }
        );
        assert_eq!(got["channel"], m);
        assert_eq!(got["client_channel"], client);
        // A refused channel never leaks an asset.
        assert_eq!(got["asset"].is_null(), !allowed);
    }
    // Unknown client channels and bad current versions are argument errors.
    let (r, _) = release(&host_doc("1.3.0", "stable", "1.0.0"));
    assert_eq!(check(&r, "1.2.0", "canary"), Err(FERROUS_UPDATE_E_INVALID));
    assert_eq!(check(&r, "1.2.0", "Stable"), Err(FERROUS_UPDATE_E_INVALID));
    assert_eq!(check(&r, "1.2", "stable"), Err(FERROUS_UPDATE_E_INVALID));
    assert_eq!(check(&r, "latest", "stable"), Err(FERROUS_UPDATE_E_INVALID));
    assert!(last_error().contains("semantic version") || last_error().contains("channel"));
}

#[test]
fn older_equal_and_newer_versions() {
    let (r, _) = release(&host_doc("1.2.0", "stable", "1.0.0"));
    let cases = [
        ("1.1.9", true, "update_available"),
        ("1.0.0", true, "update_available"),
        ("1.2.0-rc.1", true, "update_available"), // a pre-release of 1.2.0 is older than 1.2.0
        ("1.2.0", false, "up_to_date"),
        ("1.2.0+build.7", false, "up_to_date"), // build metadata is ignored
        ("1.2.1", false, "older_than_current"),
        ("1.3.0", false, "older_than_current"),
        ("2.0.0", false, "older_than_current"),
        ("1.2.1-beta.1", false, "older_than_current"),
    ];
    for (current, available, reason) in cases {
        let got = check(&r, current, "stable").unwrap();
        assert_eq!(got["available"], available, "{current}");
        assert_eq!(got["reason"], reason, "{current}");
        assert_eq!(got["newer"], available, "{current}");
        assert_eq!(got["version"], "1.2.0");
        assert_eq!(
            got["current_version"]
                .as_str()
                .unwrap()
                .split('+')
                .next()
                .unwrap(),
            current.split('+').next().unwrap()
        );
    }
    // An old signed manifest replayed at a newer client never rolls it back, whatever its min_supported.
    let (old, _) = release(&host_doc("1.1.0", "stable", "1.0.0"));
    let got = check(&old, "1.2.0", "stable").unwrap();
    assert_eq!(
        (got["available"].clone(), got["reason"].clone()),
        (json!(false), json!("older_than_current"))
    );
    assert!(got["asset"].is_null());
    // Semver precedence: 10 > 9, not a string compare.
    let (r10, _) = release(&host_doc("1.10.0", "stable", "1.0.0"));
    assert_eq!(check(&r10, "1.9.0", "stable").unwrap()["available"], true);
    // A beta user moves to the final release of that version.
    let (fin, _) = release(&host_doc("1.3.0", "stable", "1.0.0"));
    assert_eq!(
        check(&fin, "1.3.0-beta.4", "beta").unwrap()["available"],
        true
    );
}

#[test]
fn min_supported_boundary() {
    let (r, _) = release(&host_doc("1.4.0", "stable", "1.2.0"));
    // Exactly at the floor: supported, an optional update.
    let at = check(&r, "1.2.0", "stable").unwrap();
    assert_eq!(
        (
            at["available"].clone(),
            at["supported"].clone(),
            at["mandatory"].clone()
        ),
        (json!(true), json!(true), json!(false))
    );
    // One patch below: unsupported, the update is mandatory.
    let below = check(&r, "1.1.9", "stable").unwrap();
    assert_eq!(
        (
            below["available"].clone(),
            below["supported"].clone(),
            below["mandatory"].clone()
        ),
        (json!(true), json!(false), json!(true))
    );
    assert_eq!(below["min_supported"], "1.2.0");
    // A pre-release of the floor is below it.
    assert_eq!(
        check(&r, "1.2.0-rc.1", "stable").unwrap()["mandatory"],
        true
    );
    // Above the floor, optional.
    assert_eq!(check(&r, "1.3.9", "stable").unwrap()["mandatory"], false);
    // min_supported never authorises a downgrade of a supported client, even one exactly at the floor.
    let (d, _) = release(&host_doc("1.2.0", "stable", "1.2.0"));
    let got = check(&d, "1.3.0", "stable").unwrap();
    assert_eq!(
        (
            got["available"].clone(),
            got["reason"].clone(),
            got["mandatory"].clone()
        ),
        (json!(false), json!("older_than_current"), json!(false))
    );
    // Up to date is never mandatory.
    assert_eq!(check(&d, "1.2.0", "stable").unwrap()["mandatory"], false);
}

#[test]
fn asset_selection_for_os_arch_and_kind() {
    let d = doc(
        "1.3.0",
        "stable",
        "1.0.0",
        vec![
            asset("windows", "x86_64", "portable", 1),
            asset("windows", "x86_64", "installer", 2),
            asset("windows", "aarch64", "portable", 3),
            asset("linux", "x86_64", "portable", 4),
        ],
    );
    let (r, _) = release(&d);
    let pick = |os, arch, kind| check_for(&r, "1.2.0", "stable", Some((os, arch, kind))).unwrap();

    // No kind asked: the installer wins over portable.
    let got = pick("windows", "x86_64", "");
    assert_eq!(got["available"], true);
    assert_eq!(got["asset"]["kind"], "installer");
    assert_eq!(
        got["asset"]["url"],
        "https://example.invalid/ferrous/windows-x86_64-installer-2"
    );
    assert_eq!(got["asset"]["size"], 1002);
    assert_eq!(got["asset"]["sha256"], io::sha256_hex(b"asset 2"));
    // A kind asked for is exact.
    assert_eq!(
        pick("windows", "x86_64", "portable")["asset"]["kind"],
        "portable"
    );
    // Only portable exists for aarch64: with no kind it falls back, with installer it is "no asset".
    assert_eq!(pick("windows", "aarch64", "")["asset"]["kind"], "portable");
    let none = pick("windows", "aarch64", "installer");
    assert_eq!(
        (
            none["available"].clone(),
            none["reason"].clone(),
            none["newer"].clone()
        ),
        (json!(false), json!("no_asset_for_this_build"), json!(true))
    );
    assert!(none["asset"].is_null());
    assert_eq!(none["version"], "1.3.0");
    // Wrong OS or architecture: a normal result, not an error.
    for (os, arch) in [
        ("macos", "aarch64"),
        ("windows", "x86"),
        ("linux", "aarch64"),
        ("freebsd", "x86_64"),
    ] {
        let got = pick(os, arch, "");
        assert_eq!(got["reason"], "no_asset_for_this_build", "{os}/{arch}");
        assert_eq!(got["available"], false);
        assert_eq!(
            got["target"],
            json!({ "os": os, "arch": arch, "kind": null })
        );
    }
    // Case matters: the manifest uses lowercase tokens.
    assert_eq!(
        pick("Windows", "x86_64", "")["reason"],
        "no_asset_for_this_build"
    );
    // A bad kind is an argument error.
    let mut out = std::ptr::null_mut();
    let (cur, ch, m, s, k) = (
        c("1.2.0"),
        c("stable"),
        c(r.manifest.to_str().unwrap()),
        c(r.sig.to_str().unwrap()),
        c(&r.key),
    );
    let (os, arch, kind) = (c("windows"), c("x86_64"), c("msi"));
    let code = unsafe {
        ferrous_update_check_for_json(
            cur.as_ptr(),
            ch.as_ptr(),
            m.as_ptr(),
            s.as_ptr(),
            k.as_ptr(),
            os.as_ptr(),
            arch.as_ptr(),
            kind.as_ptr(),
            &mut out,
        )
    };
    assert_eq!(code, FERROUS_UPDATE_E_INVALID);
    // Nothing matching and the version is not newer: the version rule wins, no asset is looked up.
    let (_, key) = keypair("release-key");
    assert_eq!(key, r.key);
    assert_eq!(
        check_for(&r, "1.3.0", "stable", Some(("macos", "aarch64", ""))).unwrap()["reason"],
        "up_to_date"
    );
}

#[test]
fn the_host_default_target_selects_this_builds_asset() {
    let (r, _) = release(&host_doc("1.3.0", "stable", "1.0.0"));
    let got = check(&r, "1.2.0", "stable").unwrap();
    assert_eq!(got["available"], true);
    assert_eq!(got["asset"]["kind"], "installer");
    assert_eq!(got["target"]["os"], std::env::consts::OS);
    assert_eq!(got["target"]["arch"], std::env::consts::ARCH);
    // A manifest for another platform: no asset for this build.
    let (other, _) = release(&doc(
        "1.3.0",
        "stable",
        "1.0.0",
        vec![asset("plan9", "mips", "installer", 1)],
    ));
    assert_eq!(
        check(&other, "1.2.0", "stable").unwrap()["reason"],
        "no_asset_for_this_build"
    );
    // Verification failures are errors, never "no update".
    let (sk, _) = keypair("release-key");
    let (_, wrong) = keypair("other");
    let r2 = release_raw(&std::fs::read(&r.manifest).unwrap(), &sk, &wrong);
    assert_eq!(
        check(&r2, "1.2.0", "stable"),
        Err(FERROUS_UPDATE_E_BAD_SIGNATURE)
    );
}

#[test]
fn check_output_is_deterministic_and_carries_the_provenance() {
    let (r, _) = release(&host_doc("1.3.0", "stable", "1.0.0"));
    let a = check(&r, "1.2.0", "stable").unwrap();
    let b = check(&r, "1.2.0", "stable").unwrap();
    assert_eq!(a.to_string(), b.to_string());
    for k in [
        "key_id",
        "manifest_sha256",
        "notes_url",
        "published_at",
        "min_supported",
    ] {
        assert!(a[k].is_string(), "{k}");
    }
}

// ---- asset verification ----------------------------------------------------------------------

#[test]
fn asset_hash_and_size() {
    let dir = tmp("asset");
    let file = dir.join("Setup.exe");
    let body = b"the installer bytes".repeat(1000);
    std::fs::write(&file, &body).unwrap();
    let sha = io::sha256_hex(&body);
    let ok = verify_asset(&file, &sha, body.len() as u64).unwrap();
    assert_eq!(
        ok,
        json!({ "ok": true, "actual_sha256": sha, "actual_size": body.len() })
    );
    // Uppercase expected hash and surrounding whitespace are accepted.
    assert!(verify_asset(
        &file,
        &format!(" {} ", sha.to_uppercase()),
        body.len() as u64
    )
    .is_ok());

    // One wrong hash digit; the message carries both values.
    let mut bad = sha.clone().into_bytes();
    bad[10] = if bad[10] == b'0' { b'1' } else { b'0' };
    let bad = String::from_utf8(bad).unwrap();
    assert_eq!(
        verify_asset(&file, &bad, body.len() as u64),
        Err(FERROUS_UPDATE_E_HASH_MISMATCH)
    );
    let m = last_error();
    assert!(m.contains(&bad) && m.contains(&sha), "{m}");
    // Size too small and too large for the same bytes.
    for size in [body.len() as u64 - 1, body.len() as u64 + 1, 0, u64::MAX] {
        assert_eq!(
            verify_asset(&file, &sha, size),
            Err(FERROUS_UPDATE_E_SIZE_MISMATCH),
            "{size}"
        );
    }
    assert!(last_error().contains("size mismatch"));
    // A truncated download: right hash of the full file, wrong size.
    std::fs::write(&file, &body[..body.len() / 2]).unwrap();
    assert_eq!(
        verify_asset(&file, &sha, body.len() as u64),
        Err(FERROUS_UPDATE_E_SIZE_MISMATCH)
    );
    // A same-size file with one byte changed.
    let mut tampered = body.clone();
    tampered[500] ^= 1;
    std::fs::write(&file, &tampered).unwrap();
    assert_eq!(
        verify_asset(&file, &sha, body.len() as u64),
        Err(FERROUS_UPDATE_E_HASH_MISMATCH)
    );
    // Argument and file errors.
    assert_eq!(
        verify_asset(&dir.join("none.exe"), &sha, 1),
        Err(FERROUS_UPDATE_E_NOT_FOUND)
    );
    assert_eq!(verify_asset(&dir, &sha, 1), Err(FERROUS_UPDATE_E_INVALID));
    assert_eq!(verify_asset(&file, "abc", 1), Err(FERROUS_UPDATE_E_INVALID));
    assert_eq!(
        verify_asset(&file, &"g".repeat(64), 1),
        Err(FERROUS_UPDATE_E_INVALID)
    );
    // An empty file with the right hash of nothing.
    std::fs::write(&file, b"").unwrap();
    assert!(verify_asset(&file, &io::sha256_hex(b""), 0).is_ok());
}

#[test]
fn the_hash_is_streamed_across_chunks() {
    // 3.5 chunks, so the loop runs several times and ends on a partial chunk.
    let n = io::HASH_CHUNK * 3 + io::HASH_CHUNK / 2 + 7;
    let body: Vec<u8> = (0..n).map(|i| (i * 31 % 251) as u8).collect();
    let dir = tmp("stream");
    let file = dir.join("big.bin");
    std::fs::write(&file, &body).unwrap();
    let ok = verify_asset(&file, &io::sha256_hex(&body), n as u64).unwrap();
    assert_eq!(ok["actual_size"], n);
    let (h, total) = io::hash_file(&file, n as u64).unwrap();
    assert_eq!((h, total), (io::sha256_hex(&body), n as u64));
    // A file that grew past the expected size is caught by the one-byte probe, not hashed forever.
    let (_, total) = io::hash_file(&file, n as u64 - 10).unwrap();
    assert_eq!(total, n as u64 - 9);
    // A sparse 300 MB file is hashed without being held in memory (the buffer is one chunk).
    let sparse = dir.join("sparse.bin");
    let f = std::fs::File::create(&sparse).unwrap();
    f.set_len(300 * 1024 * 1024).unwrap();
    drop(f);
    let (h, total) = io::hash_file(&sparse, 300 * 1024 * 1024).unwrap();
    assert_eq!(total, 300 * 1024 * 1024);
    let mut reference = Sha256::new();
    let zeros = vec![0u8; 1 << 20];
    for _ in 0..300 {
        reference.update(&zeros);
    }
    assert_eq!(h, io::hex(&reference.finalize()));
}

// ---- no side effects and ABI behaviour -------------------------------------------------------

#[test]
fn nothing_is_written() {
    let (r, _) = release(&host_doc("1.3.0", "stable", "1.0.0"));
    let snap = |d: &Path| -> Vec<(String, Vec<u8>, std::time::SystemTime)> {
        let mut v: Vec<_> = std::fs::read_dir(d)
            .unwrap()
            .flatten()
            .map(|e| {
                (
                    e.file_name().to_string_lossy().into_owned(),
                    std::fs::read(e.path()).unwrap(),
                    e.metadata().unwrap().modified().unwrap(),
                )
            })
            .collect();
        v.sort();
        v
    };
    let before = snap(&r.dir);
    let _ = verify(&r);
    let _ = check(&r, "1.2.0", "stable");
    let _ = verify_asset(&r.manifest, &"0".repeat(64), 1);
    assert_eq!(snap(&r.dir), before);
}

#[test]
fn null_and_bad_arguments_are_errors_not_crashes() {
    let mut out: *mut c_char = std::ptr::null_mut();
    let (r, _) = release(&host_doc("1.3.0", "stable", "1.0.0"));
    let (m, s, k, v, ch) = (
        c(r.manifest.to_str().unwrap()),
        c(r.sig.to_str().unwrap()),
        c(&r.key),
        c("1.2.0"),
        c("stable"),
    );
    unsafe {
        assert_eq!(
            ferrous_update_manifest_example_json(std::ptr::null_mut()),
            FERROUS_UPDATE_E_INVALID
        );
        assert_eq!(
            ferrous_update_verify_manifest_json(std::ptr::null(), s.as_ptr(), k.as_ptr(), &mut out),
            FERROUS_UPDATE_E_INVALID
        );
        assert!(out.is_null());
        assert!(last_error().contains("null"));
        assert_eq!(
            ferrous_update_verify_manifest_json(m.as_ptr(), std::ptr::null(), k.as_ptr(), &mut out),
            FERROUS_UPDATE_E_INVALID
        );
        assert_eq!(
            ferrous_update_verify_manifest_json(m.as_ptr(), s.as_ptr(), std::ptr::null(), &mut out),
            FERROUS_UPDATE_E_INVALID
        );
        assert_eq!(
            ferrous_update_verify_manifest_json(
                m.as_ptr(),
                s.as_ptr(),
                k.as_ptr(),
                std::ptr::null_mut()
            ),
            FERROUS_UPDATE_E_INVALID
        );
        let empty = c("");
        assert_eq!(
            ferrous_update_verify_manifest_json(empty.as_ptr(), s.as_ptr(), k.as_ptr(), &mut out),
            FERROUS_UPDATE_E_INVALID
        );
        assert!(last_error().contains("empty"));
        let bad = [0xffu8, 0xfe, 0];
        assert_eq!(
            ferrous_update_verify_manifest_json(
                bad.as_ptr().cast(),
                s.as_ptr(),
                k.as_ptr(),
                &mut out
            ),
            FERROUS_UPDATE_E_INVALID
        );
        assert!(last_error().contains("UTF-8"));
        for a in 0..5 {
            let p = [v.as_ptr(), ch.as_ptr(), m.as_ptr(), s.as_ptr(), k.as_ptr()];
            let mut q = p;
            q[a] = std::ptr::null();
            assert_eq!(
                ferrous_update_check_json(q[0], q[1], q[2], q[3], q[4], &mut out),
                FERROUS_UPDATE_E_INVALID,
                "arg {a}"
            );
        }
        assert_eq!(
            ferrous_update_check_json(
                v.as_ptr(),
                ch.as_ptr(),
                m.as_ptr(),
                s.as_ptr(),
                k.as_ptr(),
                std::ptr::null_mut()
            ),
            FERROUS_UPDATE_E_INVALID
        );
        assert_eq!(
            ferrous_update_verify_asset_json(std::ptr::null(), k.as_ptr(), 1, &mut out),
            FERROUS_UPDATE_E_INVALID
        );
        assert_eq!(
            ferrous_update_verify_asset_json(m.as_ptr(), std::ptr::null(), 1, &mut out),
            FERROUS_UPDATE_E_INVALID
        );
        assert_eq!(
            ferrous_update_verify_asset_json(m.as_ptr(), k.as_ptr(), 1, std::ptr::null_mut()),
            FERROUS_UPDATE_E_INVALID
        );
        // A success does not clear the last error.
        let before = last_error();
        assert_eq!(ferrous_update_manifest_example_json(&mut out), 0);
        take(out);
        assert_eq!(last_error(), before);
    }
}

#[test]
fn panics_are_contained() {
    assert_eq!(error::guard(|| panic!("boom")), FERROUS_UPDATE_E_PANIC);
    assert!(last_error().contains("boom"));
}

// ---- interop with the documented offline signing procedure -----------------------------------

#[test]
fn a_manifest_signed_with_openssl_verifies() {
    use std::process::Command;
    // The README's offline procedure: an Ed25519 key from `openssl genpkey`, the signature from
    // `openssl pkeyutl -sign -rawin` over the manifest file, base64 into the .sig. Skipped where
    // OpenSSL 3 is not installed.
    let ok = Command::new("openssl")
        .arg("version")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("OpenSSL 3"))
        .unwrap_or(false);
    if !ok {
        eprintln!("skipping: no OpenSSL 3");
        return;
    }
    let dir = tmp("openssl");
    let run = |args: &[&str]| {
        let o = Command::new("openssl")
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "openssl {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        o.stdout
    };
    run(&["genpkey", "-algorithm", "ed25519", "-out", "key.pem"]);
    let text = serde_json::to_string_pretty(&host_doc("2.0.0", "stable", "1.0.0")).unwrap();
    std::fs::write(dir.join("update.json"), &text).unwrap();
    let sig = run(&[
        "pkeyutl",
        "-sign",
        "-rawin",
        "-inkey",
        "key.pem",
        "-in",
        "update.json",
    ]);
    assert_eq!(sig.len(), 64);
    // `base64 -w0` on Linux; here the same text, wrapped like `base64` does by default.
    let b64 = base64::engine::general_purpose::STANDARD.encode(&sig);
    let wrapped: Vec<&str> = b64
        .as_bytes()
        .chunks(76)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    std::fs::write(dir.join("update.json.sig"), wrapped.join("\n") + "\n").unwrap();
    // The 32 raw key bytes are the last 32 of the DER SubjectPublicKeyInfo.
    let der = run(&["pkey", "-in", "key.pem", "-pubout", "-outform", "DER"]);
    let key = io::hex(&der[der.len() - 32..]);
    let v = verify_at(&dir.join("update.json"), &dir.join("update.json.sig"), &key).unwrap();
    assert_eq!(v["manifest"]["version"], "2.0.0");
    // And a one-byte change still fails.
    let mut bad = text.into_bytes();
    bad[10] ^= 1;
    std::fs::write(dir.join("update.json"), bad).unwrap();
    assert_eq!(
        verify_at(&dir.join("update.json"), &dir.join("update.json.sig"), &key),
        Err(FERROUS_UPDATE_E_BAD_SIGNATURE)
    );
}

// ---- semver precedence ----------------------------------------------------------------------

#[test]
fn prerelease_identifiers_follow_semver_precedence() {
    // (manifest version, client version, client channel, expected reason)
    let cases = [
        ("1.2.0-beta.2", "1.2.0-beta.1", "beta", "update_available"),
        ("1.2.0-beta.1", "1.2.0-beta.2", "beta", "older_than_current"),
        // Numeric identifiers compare numerically, not as strings.
        ("1.2.0-beta.10", "1.2.0-beta.2", "beta", "update_available"),
        (
            "1.2.0-beta.2",
            "1.2.0-beta.10",
            "beta",
            "older_than_current",
        ),
        // A shorter pre-release list is lower than a longer one with the same prefix.
        ("1.2.0-beta.1", "1.2.0-beta", "beta", "update_available"),
        ("1.2.0-beta", "1.2.0-beta.1", "beta", "older_than_current"),
        // Alphanumeric order: alpha < beta < rc; a numeric identifier is lower than alphanumeric.
        ("1.2.0-beta.1", "1.2.0-alpha.1", "beta", "update_available"),
        ("1.2.0-rc.1", "1.2.0-beta.10", "beta", "update_available"),
        ("1.2.0-alpha.1", "1.2.0-1", "beta", "update_available"),
        // A release is newer than any of its pre-releases, including a beta client moving up.
        ("1.2.0", "1.2.0-beta.2", "beta", "update_available"),
        // Build metadata never affects precedence.
        ("1.2.0+build.9", "1.2.0", "stable", "up_to_date"),
        // Core components are numeric, not lexical.
        ("1.10.0", "1.9.9", "stable", "update_available"),
    ];
    for (latest, current, channel, reason) in cases {
        let (r, _) = release(&host_doc(latest, channel, "1.0.0"));
        let got = check(&r, current, channel)
            .unwrap_or_else(|code| panic!("{latest} vs {current}: unexpected error code {code}"));
        assert_eq!(got["reason"], reason, "{latest} vs {current}");
        assert_eq!(
            got["available"],
            reason == "update_available",
            "{latest} vs {current}"
        );
    }

    // Genuinely malformed input stays "cannot be compared", never a guessed order.
    let (r, _) = release(&host_doc("1.2.0", "stable", "1.0.0"));
    for bad in [
        "1.2.0-",
        "1.2.0-beta..1",
        "1.2.0-beta.01",
        "1.2.0.1",
        "dev",
        "",
    ] {
        assert_eq!(
            check(&r, bad, "stable"),
            Err(FERROUS_UPDATE_E_INVALID),
            "{bad:?}"
        );
    }
    // A signed manifest whose version is not semver is an error, not a crash.
    let (bad_manifest, _) = release(&host_doc("1.2.0-", "beta", "1.0.0"));
    assert_eq!(
        check(&bad_manifest, "1.2.0-beta.1", "beta"),
        Err(FERROUS_UPDATE_E_MALFORMED)
    );
}

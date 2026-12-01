# Contributing

Ferrous Studio is a Windows recording and streaming studio written in Rust. The crate layout and
the data path are described in the [README](README.md#architecture); the runtime view (ownership,
threads, where to add a source/filter/encoder) is in
[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md), and what has and hasn't run on real hardware is in
[`docs/HARDWARE.md`](docs/HARDWARE.md).

## Setup

- Windows 10 1809+ (64-bit), the Visual Studio "Desktop development with C++" workload, and the
  Windows SDK.
- Rust **1.100.0**, pinned by `rust-toolchain.toml`; rustup installs it on the first cargo command.
- FFmpeg on `PATH` or set in Settings → Advanced. The BtbN GPL build the releases use is pinned in
  `.github/workflows/windows.yml`.
- `cargo install cargo-nextest --locked` and `cargo install cargo-deny --locked` for the same
  checks CI runs.

```powershell
cargo run --release -p ferrous
```

## Checks before a pull request

These are exactly what the `checks` and `test` jobs run:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo deny check
cargo nextest run --workspace --profile ci --cargo-profile ci-test --locked
cargo test --workspace --doc --locked --profile ci-test
$env:RUSTDOCFLAGS='-D warnings'; cargo doc --workspace --no-deps --locked; Remove-Item Env:RUSTDOCFLAGS
python tools/check_links.py
```

`ci-test` is a CI-only Cargo profile: dependencies compile unoptimised and the test bins keep line
tables, which cuts a cold test build substantially. It does not affect release builds or the shipped
binary.

`cargo deny` reads `deny.toml` (licences, advisories, sources). If a new dependency needs a licence
that is not listed, add it to the allow list with a reason, or pick another dependency.

For changes to `.github/workflows/`, run [actionlint](https://github.com/rhysd/actionlint) on the
workflow before pushing; the YAML parser alone does not catch expression or pinning mistakes.

The end-to-end suites start real FFmpeg and need it on `PATH`. GPU compositor tests skip when the
adapter is software (WARP/llvmpipe); see `docs/HARDWARE.md`. Some tests need Edge/WebView2 (browser
source) or an OBS install (plugin bridge) and skip or fail without them.

## Performance and quality

Performance changes are welcome, but **the picture comes first**. Removing a copy, an allocation, a
lock or a redundant pass is lossless. Changing scaling, filtering, colour conversion, encoder
settings, frame timing or the policy for dropping frames is not: measure it with the procedure in
[`docs/BENCHMARKS.md`](docs/BENCHMARKS.md), comparing **quality (SSIM/VMAF, or PSNR where VMAF is not
available) as well as speed**, and explain the result in the pull request. Do not trade picture
quality for speed without that evidence and an explicit decision.

## Pull requests

- One reviewable behaviour per pull request; unrelated refactors and formatting go separately.
- Include the exact command and the observed result, and say whether a passing result is a
  hardware pass or a capability skip.
- UI changes: include a screenshot. Public capability or build changes: update the README or
  `docs/` in the same pull request.
- Keep credentials, captures and `out/` out of the repository.
- Contributions are accepted under GPL-2.0-or-later.

## Releases

Tagging is documented in [`docs/RELEASING.md`](docs/RELEASING.md). Pushing a `v*` tag publishes the
installer, the portable zip and `SHA256SUMS` with build provenance.

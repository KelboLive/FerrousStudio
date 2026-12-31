# Contributing

Bug reports, fixes and ideas are welcome. [Report a problem](https://github.com/KelboLive/FerrousStudio/issues) if you
don't want to write code: **Help → Save diagnostics…** in the app makes a zip to attach.

To change the code, start with [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). It says what each part does and where new
things go. **For agents**: Read [docs/CODE-MAP.md](docs/CODE-MAP.md) first to find the right file without scanning the codebase. For anything large, or that changes how the app looks, open an issue first so we can agree on it.

## Setup

You need 64-bit Windows 10 (1903 or newer) or Windows 11, and:

- Visual Studio Build Tools with **Desktop development with C++**, which includes the Windows SDK.
- [Rust](https://rustup.rs). Automatic checks use **1.100.0**, set in `.github/workflows/windows.yml`.
- FFmpeg on your `PATH`, or chosen in **Settings → Advanced**. Releases use the exact build listed in
  [docs/FFMPEG_SOURCE.md](docs/FFMPEG_SOURCE.md).

```powershell
git clone https://github.com/KelboLive/FerrousStudio.git
cd FerrousStudio
cargo run --release -p ferrous
```

The first build takes several minutes. After that, `cargo check -p ferrous` is the quick way to see if a change
compiles. [docs/BUILD-DISCIPLINE.md](docs/BUILD-DISCIPLINE.md) has more on keeping builds fast.

The app also builds and runs on Linux, which is handy for interface work. Screen capture, sound devices, the virtual
camera and NVIDIA encoding only work on Windows.

**Branches:** `ui/modern-shell` is the main branch. Start from it and send pull requests to it. `main` is an older
version and is no longer developed.

## Before a pull request

Every pull request runs these checks. Running them first saves a round trip. For the
day-to-day edit loop use `pwsh -File tools/verify.ps1 -Crate <package>` (check, test,
clippy, fmt and the doc gates for one crate); `pwsh -File tools/verify.ps1 -Full` runs
the workspace gates. The full list:

```powershell
cargo install cargo-nextest cargo-deny cargo-machete --locked   # once

cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo machete
cargo deny check
cargo nextest run --workspace --profile ci --cargo-profile ci-test --locked
cargo test --workspace --doc --locked --profile ci-test
python tools/check_links.py
python -m unittest discover -s tools -p "test_*.py"
pwsh -File tools/check-file-size.ps1
python tools/generate-code-map.py  # Update CODE-MAP.md to prevent drift
python tools/generate-env-index.py  # Update docs/ENV-VARS.md to prevent drift
pwsh -File tools/check-doc-claims.ps1
```

The documentation build is checked too:

```powershell
$env:RUSTDOCFLAGS='-D warnings -A rustdoc::broken_intra_doc_links -A rustdoc::private_intra_doc_links'; cargo doc --workspace --no-deps --locked; Remove-Item Env:RUSTDOCFLAGS
```

Good to know:

- Some tests start real FFmpeg, so it has to be on your `PATH`.
- Tests that compare graphics card output skip themselves on a software graphics adapter. A skip is not a pass.
- Browser and OBS plugin tests need Microsoft Edge or an OBS install, and skip or fail without them.
- `ci-test` is a build profile for tests only. It doesn't change the app.
- `cargo deny` checks licenses and known security problems. If a new dependency needs a license that isn't in
  `deny.toml`, add it there with the reason, or use another dependency.
- If you change a file in `.github/workflows/`, check it with [actionlint](https://github.com/rhysd/actionlint).

## What we look for

- **One change per pull request.** Keep unrelated clean-up and formatting separate.
- **Say what you ran and what happened**, including the graphics card if it matters.
- **Interface changes need a screenshot.** Use the shared pieces in `app/src/kit.rs`, `sheet.rs`, `theme.rs` and
  `icons.rs`, so new things match the rest. Write labels in plain words.
- **Update the docs in the same pull request** if you change what the app does or how it is built.
- **Keep files small.** A tracked `.rs` file over 6,000 lines fails `tools/check-file-size.ps1`. Split in the
  same change, or add an allowlist entry with a reason and a linked task — the register only shrinks.
- **A new setting** needs a default for people who already have a profile, and a line in both
  `crates/ferrous-core/tests/fixtures/new-user*.json` files. A test fails until it is there.
- **Don't include** stream keys, recordings or anything from `out/` or `target/`.

### Speed and picture quality

Ferrous Studio should stay light enough to run next to a game, so speed improvements are welcome. The picture comes
first, though. Removing a needless copy, wait or redraw is always fine. Changing scaling, colors, encoder settings or
which frames are dropped is not, unless you measure quality as well as speed with the steps in
[docs/BENCHMARKS.md](docs/BENCHMARKS.md) and put the numbers in the pull request.

Changes that make the graphics card do more need a good reason and before-and-after numbers. The rules are in
[docs/GPU-BUDGET.md](docs/GPU-BUDGET.md).

## License

Ferrous Studio is licensed under [GPL-3.0-or-later](LICENSE), and contributions are accepted under the same license. The
plugin interface (`crates/ferrous-plugin-api`) and the example plugins are MIT or Apache-2.0, so plugins can use any
license.

Found a security problem? Please report it privately, as described in [SECURITY.md](SECURITY.md).

Maintainers: making a release is described in [docs/RELEASING.md](docs/RELEASING.md).

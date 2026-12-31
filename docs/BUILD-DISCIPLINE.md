# Build discipline

Measured on this machine (2026-12-08, release row re-measured 2026-12-31), because the numbers decide the rules:

| command | time | when |
|---|---:|---|
| `cargo check -p <crate>` | **1.7 s** | every edit, to know it compiles |
| `cargo test -p <crate>` (dev) | ~40 s first time, seconds after | unit tests for the crate you changed |
| `cargo nextest run -p <crate>` | similar, better output | preferred for test runs (installed) |
| `cargo test --workspace` | ~7 min | **once per batch**, not per task |
| `cargo build -p ferrous --release` | **~7 m 56 s** (fat LTO, 2026-12-31) | only when a screenshot, bench or probe needs the binary |

The ratio is the point: a release build costs **~280×** a `cargo check`. A task that verifies each
edit with a release build spends almost all of its time linking.

## Rules

1. **Iterate with `cargo check`.** It answers "does this compile" in under two seconds. Never use a
   release build to find a compile error.
2. **Test the crate you touched**, with the dev profile: `cargo test -p ferrous`, `-p ferrous-engine`,
   etc. The full `cargo test --workspace` belongs to the merge, once.
3. **Build release once per batch.** Plan the screenshots, benches and probes that need the binary,
   build once, then do all of them. If a lane asks for "build and capture" after every edit, that is
   the expensive pattern - batch it.
4. **Do not touch `ferrous-core` casually.** It is a dependency of everything; one field there
   rebuilds the world. Land settings changes in one pass.
5. **Look in `docs/ARCHITECTURE.md` before grepping.** `ferrous-render/src/gpu.rs` (~8,200 lines) and
   `ferrous-engine/src/lib.rs` (~12,800 lines) are the two monoliths; reading them from the top is the most
   expensive thing a task can do. `docs/CODE-MAP.md` lists their public items.
6. **One app instance, one GPU.** Probes, screenshots and benches serialise. Take the lock, do the
   work, release it - do not run two lanes' captures at once and then wonder why the numbers moved.
7. **If several lanes rebuild the same crates**, use `sccache` (installed; cache at `D:\sccache`
   via the user env var `SCCACHE_DIR`, 10 GiB cap) and set `RUSTC_WRAPPER=sccache` per shell.
   It pays off when worktrees or `cargo clean` force cold builds.
8. **Update the generated indexes before pushing.** Run `python tools/generate-code-map.py` and
   `python tools/generate-env-index.py`; CI runs both with `--check` and fails on drift.

## What a task should look like

```
edit -> pwsh -File tools/verify.ps1 -Crate <crate>   (check, test, clippy, fmt, doc gates)
     -> (batch) cargo build -p ferrous --release once
     -> (batch) screenshots / probes / benches
```

`tools/verify.ps1 -Full` is the merge equivalent (workspace clippy, fmt, tests, doc gates) but
**not** CI-equivalent: CI additionally runs actionlint, `python -m unittest discover -s tools`,
`cargo machete`, `cargo deny check`, `cargo doc` and nextest plus doc tests (see `CONTRIBUTING.md`).

The merge adds `cargo test --workspace` and `cargo clippy --workspace` once, on a quiet machine.

**CI release LTO override:** `.github/workflows/windows.yml` (build job) sets
`CARGO_PROFILE_RELEASE_LTO` to `thin` on `refs/tags/v*` and `off` otherwise, and
`CARGO_PROFILE_RELEASE_CODEGEN_UNITS` to `1` / `16` respectively, overriding the local
`lto = "fat"` in `Cargo.toml` — so a CI release build is not bit-identical in optimisation to a
local fat-LTO build.

## sccache (installed 2026-12-08; opt-in since 2026-12-09)

`cargo install sccache --locked` → **sccache 0.21.0** at `D:\Rust\cargo\bin\sccache.exe` (the
`CARGO_HOME` bin, not `~/.cargo/bin`).

It is **no longer wired into the committed `.cargo/config.toml`**. That config is read by every
machine that checks the repo out, including the CI runner and a fresh clone, and cargo refuses to
build with a wrapper that is not installed: "could not execute process `sccache ...` (never
executed) ... program not found". That is what made the first Windows build on `ui/modern-shell`
fail on 2026-12-09, at the `cargo build` step, before any of our code compiled.

Enable it per machine, never in the repo:

```powershell
# either, for every cargo invocation in this shell
$env:RUSTC_WRAPPER = 'sccache'
# or, permanently, for this user (not this repository)
Add-Content "$env:USERPROFILE\.cargo\config.toml" '[build]'
Add-Content "$env:USERPROFILE\.cargo\config.toml" 'rustc-wrapper = "sccache"'
```

Measured on a single crate (`ferrous-audio`, `cargo clean -p` between runs):

```
Compile requests 12 · executed 6 · cache hits 1 · misses 5 · errors 0 · cache 955 KiB
Non-cacheable reasons: incremental 2 · missing input 2 · crate-type (cdylib) 1
```

So: **incremental units are not cached** (by design), and neither are cdylib crates. That is fine -
local iteration keeps its incremental speed, and the cache pays off on cold builds, `cargo clean`
and worktrees, which is the case that hurt tonight (several lanes rebuilding the same dependencies).

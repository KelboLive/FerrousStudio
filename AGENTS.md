# AGENTS.md: notes for an AI collaborator

Read `docs/CODE-MAP.md` **first** — one row per source file with its size and public items. Use it to find the right file before grepping the whole repository. Then read `docs/ARCHITECTURE.md`. For navigation, testing patterns and symptom routing, see `docs/AGENT-GUIDE.md`.

Ferrous Studio is a Windows recording and streaming app in Rust. `app/` is the window (egui); `crates/` is the engine (capture, drawing, NVENC and FFmpeg outputs, sound, Ferrous Link). Work happens on `ui/modern-shell`, the default branch; `main` is the older 1.1.4 line.

The full collaborator notes — commands, ground rules, gotchas — are in `CLAUDE.md`. The rules below are the ones that matter most; read CLAUDE.md for the rest.

## Ground rules

- **Nothing is published, tagged, signed or merged without the owner's approval.** That includes `main`. Stage by explicit paths; never `git add -A`.
- Measure. A speed change needs before-and-after numbers; a change to the picture needs a quality comparison. Never present an unmeasured claim as fact.
- Say what was not tested. The automatic checks have no graphics card, microphone or camera.
- Keep `README.md`, `docs/GUIDE.md` and `docs/KNOWN-ISSUES.md` true in the same change, and add a line under `## Unreleased` in `CHANGELOG.md` for anything a user would notice.
- After a change to the Link, run `cargo run --release -p ferrous-link --example link_stress` (all scenarios).

## Checks

```powershell
cargo check -p ferrous
cargo test -p ferrous
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fmt --all -- --check
python tools/check_links.py
```

`CONTRIBUTING.md` lists the full set. `docs/GPU-BUDGET.md` governs graphics-card use.
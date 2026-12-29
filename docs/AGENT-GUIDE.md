# Agent Navigation Guide

This guide helps AI agents (Claude, local LLMs, Codex) work effectively with the Ferrous Studio codebase.

## Table of Contents

1. [Finding the Right File](#finding-the-right-file)
2. [Understanding the Architecture](#understanding-the-architecture)
3. [Common Patterns and Conventions](#common-patterns-and-conventions)
4. [Where to Add New Code](#where-to-add-new-code)
5. [Testing Patterns](#testing-patterns)
6. [Running Gates](#running-gates)
7. [Common Tasks](#common-tasks)

## Finding the Right File

### Use CODE-MAP.md First

**Always start with `docs/CODE-MAP.md`** - it's an auto-generated index of all 288 .rs files in the codebase.

```markdown
## How to use CODE-MAP.md

1. Open `docs/CODE-MAP.md`
2. Search for the crate or module you need
3. Find the file that matches your task
4. Read the file's module-level doc (`//!`) to understand its purpose
5. Only then read the implementation code
```

Reading the map first avoids scanning multiple files and grepping the whole tree.

### Module-Level Docs

Nearly every source file has a `//!` doc comment at the top explaining what the file does and its
role. The only two without one are auto-generated and cannot be hand-documented: `ferrous-nvenc/src/sys.rs`
(bindgen from FFmpeg's nv-codec-headers) and `app/src/icon_table.rs` (tools/build_ui_fonts.py). For
those, read the CODE-MAP row or the first few declarations.

**Example:**
```rust
//! GPU compositor for Ferrous Studio.
//!
//! This module implements the GPU-accelerated compositor that draws
//! scene layers to a canvas using wgpu. It handles texture management,
//! shader compilation, and frame composition.
```

The doc comment tells you the file's purpose without reading the implementation.

### Rustdoc Comments

`ferrous-core` and `ferrous-audio` document every public function with `///`. The engine-side crates —
`ferrous-render`, `ferrous-engine`, `ferrous-capture`, `ferrous-output` and `ferrous-link` — document
most public functions, with some gaps. `ferrous-nvenc` is only partially documented (its `sys.rs` is
auto-generated from FFmpeg's headers), as is `ferrous-bench`. A doc comment tells you what a function
does without reading the body; where one is missing, the name and body are the guide.

## Understanding the Architecture

### Read ARCHITECTURE.md

`docs/ARCHITECTURE.md` explains:
- How the crates fit together
- Data flow from capture to output
- Key design decisions
- Performance considerations

### Key Crates

Sizes are total `src/` lines, measured from the tree:

| Crate | Purpose | Size (src lines) |
|-------|---------|------|
| `ferrous-core` | Settings, scene, frame types | ~11k |
| `ferrous-render` | GPU/CPU compositing | ~30k |
| `ferrous-engine` | Engine orchestration | ~24k |
| `ferrous-capture` | Screen/window capture | ~21k |
| `ferrous-output` | Recording/streaming | ~10k |
| `ferrous-audio` | Audio mixing/capture | ~7k |
| `app` | egui window | ~66k |

For how the crates fit together and the data flow from capture to output, read `docs/ARCHITECTURE.md`.

## Common Patterns and Conventions

### Naming Conventions

- **Functions:** snake_case, descriptive verbs (`start_recording`, `compose_scene`). There is no
  enforced `get_`/`set_`/`is_` prefix scheme; names follow the domain.
- **Types:** PascalCase nouns (`Engine`, `Compositor`, `SceneCollection`)
- **Modules:** lowercase with underscores, single responsibility
- **Tests:** descriptive sentences naming the behavior, no `test_` prefix
  (e.g. `the_mode_maps_the_primary_canvas_for_a_stream_and_a_recording`)

### Error Handling

- Use `anyhow::Result` for fallible operations
- Provide context with `.context()` or `.with_context()`
- Error messages should be actionable

### Async Patterns

- Use `tokio` for async runtime
- Prefer `async fn` over manual futures
- Use channels for communication between threads

### Memory Management

- Use `Arc<Mutex<T>>` for shared state
- Prefer `Arc<T>` for read-only shared data
- Avoid unnecessary clones

## Where to Add New Code

### New Features

1. **Identify the crate** using CODE-MAP.md
2. **Check if a module exists** for your feature
3. **Add to existing module** if it fits, or create new module
4. **Add tests** in the crate's test directory
5. **Update docs** (module-level doc, rustdoc comments)

### New Crates

1. **Add to `Cargo.toml`** workspace
2. **Create `src/lib.rs`** with module-level doc
3. **Add tests** in `src/tests/` or `tests/`
4. **Update CODE-MAP.md** (auto-generated)
5. **Update ARCHITECTURE.md** if it changes the architecture

### Bug Fixes

1. **Find the file** using CODE-MAP.md
2. **Read the module-level doc** to understand context
3. **Read the function's rustdoc** to understand the API
4. **Make the fix** (pure code motion if possible)
5. **Add a test** if the bug was not covered
6. **Update CHANGELOG.md** if user-noticeable

## Testing Patterns

### Test Organization

- **Unit tests:** In the same file as the code (`#[cfg(test)] mod tests`)
- **Integration tests:** In `tests/` directory
- **Test modules:** In `src/tests/` for large crates

### Test Naming

Use descriptive sentences that name the behavior. There is no `test_` prefix:
```rust
#[test]
fn the_mode_maps_the_primary_canvas_for_a_stream_and_a_recording() {
    // ...
}
```

### Test Structure

Follow Arrange-Act-Assert:
```rust
#[test]
fn the_engine_starts_not_recording() {
    // Arrange
    let settings = Settings::default();
    let scenes = SceneCollection::default();

    // Act
    let engine = Engine::start(settings, scenes);

    // Assert
    assert!(!engine.is_recording());
}
```

### Running Tests

```powershell
# Test a specific crate
cargo test -p ferrous-engine

# Test with dev profile (faster)
cargo test -p ferrous-engine --lib

# Test all crates
cargo test --workspace
```

## Running Gates

Before committing, run these gates:

```powershell
# 1. Check compilation
cargo check -p <crate>

# 2. Run tests
cargo test -p <crate>

# 3. Run clippy
cargo clippy --workspace --all-targets --locked -- -D warnings

# 4. Check formatting
cargo fmt --all -- --check

# 5. Check doc claims
pwsh -File tools/check-doc-claims.ps1

# 6. Check links
python tools/check_links.py

# 7. Check file sizes
pwsh -File tools/check-file-size.ps1

# 8. Update CODE-MAP
python tools/generate-code-map.py
```

**All gates must pass before committing.**

## Common Tasks

### Adding a New Setting

1. **Add field to `ferrous-core/src/settings.rs`**
2. **Add UI control in `app/src/settings_ui/`**
3. **Add validation in engine**
4. **Add tests**
5. **Update docs**

### Adding a New Source Type

1. **Add to `ferrous-capture/src/`**
2. **Add scene integration in `ferrous-core/src/scene.rs`**
3. **Add UI in `app/`**
4. **Add tests**
5. **Update docs**

### Adding a New Output Format

1. **Add to `ferrous-output/src/`**
2. **Add encoder support in `ferrous-encode/`**
3. **Add UI in `app/src/settings_ui/`**
4. **Add tests**
5. **Update docs**

### Fixing a Bug

1. **Reproduce the bug** with a test
2. **Find the file** using CODE-MAP.md
3. **Read the module doc** and function docs
4. **Make the fix** (pure code motion if possible)
5. **Verify the test passes**
6. **Run all gates**
7. **Update CHANGELOG.md** if user-noticeable

## Token Optimization Tips

1. **Always read CODE-MAP.md first** — it points you to the right file without scanning the tree.
2. **Read module-level docs** — they tell you a file's purpose without reading the code.
3. **Read rustdoc comments** — they tell you what a function does without reading the body.
4. **Use grep instead of reading entire files** — narrow to the relevant lines.
5. **Read only the relevant sections** — use line numbers from CODE-MAP.

## Getting Help

- **ARCHITECTURE.md** - Overall architecture
- **CODE-MAP.md** - File index
- **BUILD-DISCIPLINE.md** - Build and test discipline
- **CONTRIBUTING.md** - Contribution guidelines
- **CLAUDE.md** - Notes for AI collaborators

## Summary

The codebase is designed to be agent-friendly:
- **CODE-MAP.md** for quick file discovery
- **Module-level docs** for file understanding
- **Rustdoc comments** for API understanding
- **Strong gates** for quality assurance
- **Clear patterns** for consistency

Use these tools to work effectively with the codebase and save tokens on every task.
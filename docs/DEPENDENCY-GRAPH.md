# Dependency Graph

This document shows the crate dependency structure of Ferrous Studio and helps agents understand the ripple effects of changes.

## Crate Dependency Overview

```
ferrous-core (foundation)
    ↓
    ├── ferrous-render (compositing)
    ├── ferrous-capture (source capture)
    ├── ferrous-audio (audio processing)
    ├── ferrous-output (recording/streaming)
    └── ferrous-encode (encoding)
         ↓
         ferrous-link (network streaming)
         ↓
         ferrous-engine (orchestration)
         ↓
         app (egui window)
```

## Detailed Dependencies

### ferrous-core (Foundation)

**Depends on:** None (foundation crate)

**Dependents:**
- ferrous-render
- ferrous-capture
- ferrous-audio
- ferrous-output
- ferrous-encode
- ferrous-engine
- app

**Ripple effect:** Changes here affect everything. Be extremely careful.

**Key types:**
- `Settings` - Application settings
- `SceneCollection` - Scene definitions
- `VideoFrame` - Frame data
- `Transform` - Spatial transforms

### ferrous-render (Compositing)

**Depends on:** ferrous-core

**Dependents:**
- ferrous-engine
- app

**Ripple effect:** Changes affect rendering and preview.

**Key types:**
- `Renderer` - Main compositor
- `GpuCompositor` - GPU backend
- `Compositor` - CPU backend
- `Layer` - Scene layer

### ferrous-capture (Source Capture)

**Depends on:** ferrous-core

**Dependents:**
- ferrous-engine
- app

**Ripple effect:** Changes affect screen/window capture.

**Key types:**
- `CaptureSource` - Capture source trait
- `DisplayCapture` - Screen capture
- `WindowCapture` - Window capture
- `BrowserCapture` - Browser capture

### ferrous-audio (Audio Processing)

**Depends on:** ferrous-core

**Dependents:**
- ferrous-engine
- app

**Ripple effect:** Changes affect audio mixing and capture.

**Key types:**
- `Mixer` - Audio mixer
- `AudioSource` - Audio source trait
- `DeviceNotice` - Device change notification

### ferrous-output (Recording/Streaming)

**Depends on:** ferrous-core, ferrous-encode

**Dependents:**
- ferrous-engine
- app

**Ripple effect:** Changes affect recording and streaming.

**Key types:**
- `Output` - Output trait
- `RecordingOutput` - File recording
- `StreamOutput` - Network streaming
- `StopOutcome` - Stop result

### ferrous-encode (Encoding)

**Depends on:** ferrous-core

**Dependents:**
- ferrous-output
- ferrous-link

**Ripple effect:** Changes affect encoding performance and quality.

**Key types:**
- `Encoder` - Encoder trait
- `NvencEncoder` - NVIDIA encoding
- `SoftwareEncoder` - CPU encoding

### ferrous-link (Network Streaming)

**Depends on:** ferrous-core, ferrous-encode

**Dependents:**
- ferrous-engine

**Ripple effect:** Changes affect network streaming reliability.

**Key types:**
- `LinkSender` - Stream sender
- `LinkReceiver` - Stream receiver
- `ConnectionState` - Connection status

### ferrous-engine (Orchestration)

**Depends on:** ferrous-core, ferrous-render, ferrous-capture, ferrous-audio, ferrous-output, ferrous-link

**Dependents:**
- app

**Ripple effect:** Changes affect the entire application.

**Key types:**
- `Engine` - Main engine
- `Control` - Control handle
- `EngineStatus` - Engine status
- `EngineEvent` - Engine events

### app (egui Window)

**Depends on:** ferrous-core, ferrous-render, ferrous-capture, ferrous-audio, ferrous-output, ferrous-engine

**Dependents:** None (top-level)

**Ripple effect:** Changes affect the user interface.

**Key types:**
- `FerrousApp` - Main app
- `SettingsUi` - Settings UI
- `PreviewPane` - Preview display

## Change Impact Analysis

### High-Impact Changes (Affect Many Crates)

1. **ferrous-core changes**
   - Affects: All crates
   - Risk: Very high
   - Mitigation: Land in one pass, test thoroughly

2. **ferrous-engine changes**
   - Affects: app, all subsystems
   - Risk: High
   - Mitigation: Test all integration points

3. **ferrous-render changes**
   - Affects: ferrous-engine, app
   - Risk: Medium-high
   - Mitigation: Test preview and recording

### Medium-Impact Changes (Affect Few Crates)

1. **ferrous-capture changes**
   - Affects: ferrous-engine, app
   - Risk: Medium
   - Mitigation: Test all source types

2. **ferrous-audio changes**
   - Affects: ferrous-engine, app
   - Risk: Medium
   - Mitigation: Test all audio devices

3. **ferrous-output changes**
   - Affects: ferrous-engine, app
   - Risk: Medium
   - Mitigation: Test all output formats

### Low-Impact Changes (Affect One Crate)

1. **ferrous-encode changes**
   - Affects: ferrous-output, ferrous-link
   - Risk: Low-medium
   - Mitigation: Test encoding quality

2. **ferrous-link changes**
   - Affects: ferrous-engine
   - Risk: Low
   - Mitigation: Test network reliability

3. **app changes**
   - Affects: None (top-level)
   - Risk: Low
   - Mitigation: Test UI responsiveness

## Dependency Rules

### Rule 1: Never Create Circular Dependencies

- ferrous-core must never depend on other crates
- Lower-level crates must not depend on higher-level crates

### Rule 2: Minimize Cross-Crate Dependencies

- Prefer dependency injection over direct dependencies
- Use traits to decouple crates

### Rule 3: Keep ferrous-core Stable

- Changes to ferrous-core require careful review
- Test all dependents after changes

### Rule 4: Test Integration Points

- When changing a crate, test all dependents
- Use integration tests for cross-crate interactions

## Using This Graph

### Before Making Changes

1. **Identify the crate** you're changing
2. **Check dependents** in this graph
3. **Plan tests** for all affected crates
4. **Run gates** for all affected crates

### After Making Changes

1. **Run tests** for the changed crate
2. **Run tests** for all dependents
3. **Run integration tests** if needed
4. **Update documentation** if architecture changed

## Common Patterns

### Dependency Injection

Instead of direct dependencies, use traits:

```rust
// Good: Dependency injection
trait CaptureSource {
    fn capture(&mut self) -> Option<VideoFrame>;
}

// Bad: Direct dependency
use ferrous_capture::DisplayCapture;
```

### Event-Driven Communication

Use events instead of direct calls:

```rust
// Good: Event-driven
engine.send_event(EngineEvent::RecordingStarted);

// Bad: Direct call
output.start_recording();
```

### Shared State

Use `Arc<Mutex<T>>` for shared state:

```rust
// Good: Shared state
let shared = Arc::new(Mutex::new(State::default()));

// Bad: Direct dependency
use crate::state::State;
```

## Summary

This dependency graph helps agents:
- Understand ripple effects of changes
- Plan tests for affected crates
- Avoid circular dependencies
- Minimize cross-crate dependencies

Use this graph before making changes to understand the impact.
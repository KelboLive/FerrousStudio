# Naming Conventions

This document describes the naming conventions used in Ferrous Studio to help agents understand and follow consistent patterns.

## Function Naming

### Common Prefixes

| Prefix | Purpose | Example |
|--------|---------|---------|
| `get_*` | Get a value | `get_settings()`, `get_status()` |
| `set_*` | Set a value | `set_scenes()`, `set_size()` |
| `is_*` | Boolean check | `is_recording()`, `is_gpu()` |
| `has_*` | Boolean check (possession) | `has_scene()`, `has_layer()` |
| `start_*` | Start an operation | `start_recording()`, `start_streaming()` |
| `stop_*` | Stop an operation | `stop_recording()`, `stop_streaming()` |
| `create_*` | Create a new instance | `create_compositor()`, `create_encoder()` |
| `new` | Constructor | `Compositor::new()` |
| `from_*` | Convert from another type | `from_settings()`, `from_frame()` |
| `to_*` | Convert to another type | `to_bgra()`, `to_nv12()` |
| `as_*` | Cast or view | `as_slice()`, `as_ref()` |
| `into_*` | Consume and convert | `into_frame()`, `into_vec()` |
| `with_*` | Builder pattern | `with_context()`, `with_suggestion()` |
| `add_*` | Add to collection | `add_layer()`, `add_source()` |
| `remove_*` | Remove from collection | `remove_layer()`, `remove_source()` |
| `update_*` | Update existing | `update_settings()`, `update_status()` |
| `check_*` | Validate or verify | `check_permissions()`, `check_availability()` |
| `render_*` | Rendering operations | `render_frame()`, `render_preview()` |
| `compose_*` | Composition operations | `compose_scene()`, `compose_layers()` |
| `encode_*` | Encoding operations | `encode_frame()`, `encode_video()` |
| `decode_*` | Decoding operations | `decode_frame()`, `decode_video()` |
| `capture_*` | Capture operations | `capture_screen()`, `capture_window()` |
| `play_*` | Playback operations | `play_audio()`, `play_video()` |
| `pause_*` | Pause operations | `pause_recording()`, `pause_streaming()` |
| `resume_*` | Resume operations | `resume_recording()`, `resume_streaming()` |

### Function Naming Rules

1. **Use verbs for actions**: `start_recording()`, `stop_streaming()`
2. **Use nouns for getters**: `get_settings()`, `get_status()`
3. **Use adjectives for boolean checks**: `is_recording()`, `is_gpu()`
4. **Be descriptive**: Prefer `start_recording()` over `start()`
5. **Use snake_case**: All function names use snake_case
6. **Avoid abbreviations**: Prefer `configuration()` over `config()`

## Type Naming

### Type Naming Rules

1. **Use nouns**: `Engine`, `Compositor`, `SceneCollection`
2. **Use PascalCase**: All type names use PascalCase
3. **Be descriptive**: Prefer `SceneCollection` over `Scenes`
4. **Avoid abbreviations**: Prefer `Configuration` over `Config`
5. **Use singular for types**: `Layer` not `Layers`
6. **Use plural for collections**: `SceneCollection`, `LayerList`

### Common Type Patterns

| Pattern | Purpose | Example |
|---------|---------|---------|
| `*Engine` | Main orchestration type | `Engine`, `AudioEngine` |
| `*Compositor` | Compositing type | `Compositor`, `GpuCompositor` |
| `*Collection` | Collection type | `SceneCollection`, `LayerCollection` |
| `*Config` | Configuration type | `OutputConfig`, `EncoderConfig` |
| `*Status` | Status type | `EngineStatus`, `LinkStatus` |
| `*Event` | Event type | `EngineEvent`, `AudioEvent` |
| `*State` | State type | `ConnectionState`, `PlaybackState` |
| `*Handle` | Handle type | `Control`, `SharedPreview` |
| `*Error` | Error type | `StudioError`, `LinkError` |
| `*Result` | Result type | `StopOutcome`, `StopReport` |

## Module Naming

### Module Naming Rules

1. **Use snake_case**: All module names use snake_case
2. **Be descriptive**: Prefer `composition` over `comp`
3. **Use singular**: `composition` not `compositions`
4. **Avoid abbreviations**: Prefer `configuration` over `config`
5. **Group related items**: `settings_ui`, `settings_pages`

### Common Module Patterns

| Pattern | Purpose | Example |
|---------|---------|---------|
| `*tests` | Test modules | `tests`, `gpu_tests` |
| `*_ui` | UI modules | `settings_ui`, `preview_ui` |
| `*_engine` | Engine modules | `audio_engine`, `render_engine` |
| `*_config` | Configuration modules | `output_config`, `encoder_config` |

## Variable Naming

### Variable Naming Rules

1. **Use snake_case**: All variable names use snake_case
2. **Be descriptive**: Prefer `recording_path` over `path`
3. **Use singular/plural appropriately**: `layer` for one, `layers` for many
4. **Avoid abbreviations**: Prefer `configuration` over `cfg`
5. **Use prefixes for booleans**: `is_*`, `has_*`, `can_*`

### Common Variable Patterns

| Pattern | Purpose | Example |
|---------|---------|---------|
| `is_*` | Boolean | `is_recording`, `is_gpu` |
| `has_*` | Boolean (possession) | `has_scene`, `has_layer` |
| `can_*` | Boolean (capability) | `can_capture`, `can_encode` |
| `*_path` | Path variable | `recording_path`, `config_path` |
| `*_count` | Count variable | `layer_count`, `encoder_count` |
| `*_id` | Identifier | `scene_id`, `layer_id` |
| `*_name` | Name | `scene_name`, `layer_name` |
| `*_time` | Time | `start_time`, `end_time` |
| `*_duration` | Duration | `recording_duration`, `timeout_duration` |

## Constant Naming

### Constant Naming Rules

1. **Use SCREAMING_SNAKE_CASE**: All constants use SCREAMING_SNAKE_CASE
2. **Be descriptive**: Prefer `MAX_LAYER_COUNT` over `MAX_LAYERS`
3. **Use prefixes for limits**: `MAX_*`, `MIN_*`, `DEFAULT_*`
4. **Avoid abbreviations**: Prefer `MAXIMUM` over `MAX`

### Common Constant Patterns

| Pattern | Purpose | Example |
|---------|---------|---------|
| `MAX_*` | Maximum value | `MAX_LAYER_COUNT`, `MAX_FPS` |
| `MIN_*` | Minimum value | `MIN_FPS`, `MIN_WIDTH` |
| `DEFAULT_*` | Default value | `DEFAULT_FPS`, `DEFAULT_QUALITY` |
| `*_TIMEOUT` | Timeout value | `CONNECTION_TIMEOUT`, `RECORDING_TIMEOUT` |

## Test Naming

### Test Naming Rules

1. **Use descriptive sentences**: `test_preview_updates_when_scene_changes`
2. **Start with `test_`**: All test functions start with `test_`
3. **Describe the behavior**: `test_engine_starts_with_default_settings`
4. **Use snake_case**: All test names use snake_case
5. **Be specific**: Prefer `test_nvenc_encoder_fails_on_invalid_settings` over `test_encoder`

### Test Naming Patterns

| Pattern | Purpose | Example |
|---------|---------|---------|
| `test_*_when_*` | Test behavior on condition | `test_preview_updates_when_scene_changes` |
| `test_*_with_*` | Test behavior with input | `test_engine_with_custom_settings` |
| `test_*_without_*` | Test behavior without input | `test_engine_without_audio` |
| `test_*_fails_on_*` | Test error handling | `test_encoder_fails_on_invalid_settings` |
| `test_*_succeeds_with_*` | Test success case | `test_recording_succeeds_with_valid_path` |

## Examples

### Good Examples

```rust
// Good: Descriptive function name
pub fn start_recording(&self) -> Result<PathBuf> { ... }

// Good: Descriptive type name
pub struct SceneCollection { ... }

// Good: Descriptive variable name
let recording_path = engine.start_recording()?;

// Good: Descriptive constant name
const MAX_LAYER_COUNT: usize = 100;

// Good: Descriptive test name
#[test]
fn test_preview_updates_when_scene_changes() { ... }
```

### Bad Examples

```rust
// Bad: Too generic
pub fn start(&self) -> Result<()> { ... }

// Bad: Too short
pub struct Scenes { ... }

// Bad: Not descriptive
let path = engine.start_recording()?;

// Bad: Abbreviation
const MAX_LAYERS: usize = 100;

// Bad: Not descriptive
#[test]
fn test_preview() { ... }
```

## Summary

Following these naming conventions helps:
- **Agents** understand the codebase quickly
- **Humans** read and maintain the code
- **Consistency** across the codebase
- **Token savings** through clearer names

Use these conventions when adding new code to maintain consistency.
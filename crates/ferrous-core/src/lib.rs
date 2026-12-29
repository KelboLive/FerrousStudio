//! Shared types for Ferrous: video frames, the scene model and user settings.

pub mod capability;
pub mod cpu;
pub mod errors;
pub mod filters;
pub mod frame;
pub mod groups;
pub mod import_obs;
pub mod library;
pub mod paths;
pub mod scene;
pub mod settings;
pub mod source_id;

pub use cpu::{CpuMode, Topology};
pub use errors::{
    audio_error, busy_error, cancelled_error, capture_error, config_error, decoding_error,
    encoding_error, file_error, gpu_error, network_error, not_found_error, timeout_error,
    DescriptiveError, ErrorCode, ResultExt,
};
pub use frame::{nv12_to_bgra, Changes, FramePool, SharedFence, SharedFrame, VideoFrame};
pub use groups::{GroupMap, GroupState, SceneWalk, MAX_GROUP_DEPTH, SCHEMA_VERSION};
pub use scene::{
    BlendMode, HandleDrag, ItemTransition, ItemTransitionKind, ScaleFilter, Scene, SceneCollection,
    SceneItem, SourceConfig, TextAlign, Transform, Transition, TransitionDirection, TransitionKind,
};
pub use settings::*;
pub use source_id::{DisplayId, WindowId};

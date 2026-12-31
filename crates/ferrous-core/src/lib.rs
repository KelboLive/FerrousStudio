//! Shared types for Ferrous: video frames, the scene model and user settings.

pub mod capability;
pub mod cpu;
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
pub use frame::{nv12_to_bgra, Changes, FramePool, SharedFence, SharedFrame, VideoFrame};
pub use groups::{GroupMap, GroupState, SceneWalk, MAX_GROUP_DEPTH, SCHEMA_VERSION};
pub use scene::{
    BlendMode, ClockMode, HandleDrag, ItemTransition, ItemTransitionKind, ScaleFilter, Scene,
    SceneCollection, SceneItem, SourceConfig, TextAlign, Transform, Transition,
    TransitionDirection, TransitionKind,
};
pub use settings::*;
pub use source_id::{DisplayId, WindowId};

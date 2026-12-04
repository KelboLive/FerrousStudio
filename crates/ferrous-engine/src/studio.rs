//! Studio mode state: the enabled flag and the preview scene, owned by the engine.
//!
//! This module is state only. It composes nothing, publishes nothing and owns no GPU object: the
//! render loop still reads the one index `Shared::studio_scene` and still composes the studio scene
//! exactly as it does today. What is new is that the *meaning* of that index lives here, by scene
//! **name**, so it survives the edits that shift indices (remove, move, rename, a whole-collection
//! replace through `apply_settings`) and so the engine, not the shell, is the source of the events.
//!
//! ## Rules (documented in `docs/PLAN-STUDIO-RENDER.md` §0)
//!
//! * **Off by default.** `enabled == false`, no preview scene.
//! * **Enable** sets the preview to the program scene (OBS: studio mode starts with preview ==
//!   program). Enabling when already enabled is a no-op, not an error. There is no "enable with no
//!   preview selected" state to refuse: the preview is always defined while enabled. A caller that
//!   wants a different preview calls `set_preview` right after.
//! * **Disable** clears the preview (it is not remembered) and leaves the program untouched.
//! * **Set preview** needs studio mode on and an existing scene name. The program does not change.
//! * **Program change while on** (`ferrous_scene_set_current`, remote `SetCurrentProgramScene`)
//!   keeps today's meaning: the program changes through the collection's transition and the
//!   preview is unaffected. Studio mode adds a preview; it does not redirect program changes.
//! * **Take** (`TriggerStudioModeTransition`) makes the preview the program through that same
//!   path, then the preview becomes the scene that was the program (OBS "swap scenes").
//! * **Collection edits.** A removed preview scene falls back to the program scene; a renamed one
//!   is followed (see [`StudioState::reconcile`]).
//!
//! **Unverified here:** written without a compiler or a run.

use ferrous_core::SceneCollection;

/// Whether the engine publishes a studio preview target the shell can display.
///
/// `false` until the render half (`docs/PLAN-STUDIO-RENDER.md`) lands; the commit that lands it
/// flips this constant (or replaces it with an atomic the render thread sets per device epoch, if
/// the plan's §5 decides availability can change at run time). While it is `false` the FFI reports
/// `available:false`, `ferrous_studio_set_enabled(1)` is refused with `FERROUS_E_UNSUPPORTED`, and
/// the Qt shell keeps answering the remote requests with the same 506 it does today.
pub const STUDIO_PREVIEW_PUBLISHED: bool = false;

/// Debug builds only: `FERROUS_STUDIO_FORCE_AVAILABLE=1` pretends the preview target exists so the
/// state machine and the remote mapping can be exercised before the render half. It does **not**
/// make a preview appear, and it is compiled out of release builds.
fn forced_available() -> bool {
    cfg!(debug_assertions)
        && std::env::var("FERROUS_STUDIO_FORCE_AVAILABLE").is_ok_and(|value| value == "1")
}

/// See [`STUDIO_PREVIEW_PUBLISHED`].
pub fn studio_available() -> bool {
    STUDIO_PREVIEW_PUBLISHED || forced_available()
}

/// Why a studio request was refused. The text is what the FFI puts in `ferrous_engine_last_error`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StudioError {
    /// The preview target does not exist in this build (see [`STUDIO_PREVIEW_PUBLISHED`]).
    Unavailable,
    /// The collection has no scenes.
    NoScenes,
    /// Studio mode is off.
    NotEnabled,
    /// No scene has this name.
    UnknownScene(String),
    /// Studio mode is on but the preview scene cannot be resolved (a collection edit raced it).
    NoPreview,
}

impl std::fmt::Display for StudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => f.write_str(
                "studio mode is not available: this build does not publish a preview target yet",
            ),
            Self::NoScenes => f.write_str("the collection has no scenes"),
            Self::NotEnabled => f.write_str("studio mode is off"),
            Self::UnknownScene(name) => write!(f, "unknown preview scene \"{name}\""),
            Self::NoPreview => f.write_str("studio mode has no preview scene"),
        }
    }
}

impl std::error::Error for StudioError {}

/// One observable change, in the order it should be reported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StudioChange {
    /// Studio mode was switched on or off.
    Mode(bool),
    /// The preview scene changed; `None` when studio mode went off.
    Preview(Option<String>),
}

/// What a take will do, computed before the program is changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TakePlan {
    /// Index of the preview scene in the collection the plan was made from.
    pub preview_index: usize,
    pub preview_name: String,
    /// The scene that is the program now; it becomes the preview after the take.
    pub program_name: String,
}

/// The enabled flag and the preview scene's name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StudioState {
    enabled: bool,
    preview: Option<String>,
}

/// The program scene's index, clamped the way the render loop clamps it.
pub fn program_index(scenes: &SceneCollection) -> Option<usize> {
    if scenes.scenes.is_empty() {
        None
    } else {
        Some(scenes.current.min(scenes.scenes.len() - 1))
    }
}

fn program_name(scenes: &SceneCollection) -> Option<String> {
    program_index(scenes).map(|i| scenes.scenes[i].name.clone())
}

impl StudioState {
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn preview(&self) -> Option<&str> {
        self.preview.as_deref()
    }

    /// The preview scene's index in `scenes`, or `None` when studio mode is off or the scene is
    /// gone. This is the value the render loop reads as `Shared::studio_scene`.
    pub fn index_in(&self, scenes: &SceneCollection) -> Option<usize> {
        if !self.enabled {
            return None;
        }
        let name = self.preview.as_deref()?;
        scenes.scenes.iter().position(|scene| scene.name == name)
    }

    /// Makes `name` the preview, switching studio mode on if it was off.
    fn select(&mut self, name: String) -> Vec<StudioChange> {
        let mut changes = Vec::new();
        if !self.enabled {
            self.enabled = true;
            changes.push(StudioChange::Mode(true));
        }
        if self.preview.as_deref() != Some(name.as_str()) {
            self.preview = Some(name.clone());
            changes.push(StudioChange::Preview(Some(name)));
        }
        changes
    }

    /// Turns studio mode on with the preview at the program scene. A no-op when already on.
    pub fn enable(&mut self, scenes: &SceneCollection) -> Result<Vec<StudioChange>, StudioError> {
        if self.enabled {
            return Ok(Vec::new());
        }
        let name = program_name(scenes).ok_or(StudioError::NoScenes)?;
        Ok(self.select(name))
    }

    /// Turns studio mode off and forgets the preview. A no-op when already off.
    pub fn disable(&mut self) -> Vec<StudioChange> {
        if !self.enabled {
            return Vec::new();
        }
        self.enabled = false;
        self.preview = None;
        vec![StudioChange::Preview(None), StudioChange::Mode(false)]
    }

    /// Sets the preview scene. Refused while studio mode is off or for an unknown name; the
    /// program is not involved.
    pub fn set_preview(
        &mut self,
        scenes: &SceneCollection,
        name: &str,
    ) -> Result<Vec<StudioChange>, StudioError> {
        if !self.enabled {
            return Err(StudioError::NotEnabled);
        }
        if !scenes.scenes.iter().any(|scene| scene.name == name) {
            return Err(StudioError::UnknownScene(name.to_string()));
        }
        Ok(self.select(name.to_string()))
    }

    /// The old `Engine::set_studio_scene(Option<usize>)` contract, kept for the egui shell, which
    /// calls it every frame: `Some(i)` is "on, preview = scene i", `None` is "off". An index out of
    /// range changes nothing.
    pub fn legacy_set(
        &mut self,
        scenes: &SceneCollection,
        index: Option<usize>,
    ) -> Vec<StudioChange> {
        match index {
            None => self.disable(),
            Some(i) => match scenes.scenes.get(i) {
                Some(scene) => self.select(scene.name.clone()),
                None => Vec::new(),
            },
        }
    }

    /// Follows a collection replacement (`Engine::set_scenes`): a preview scene that still exists
    /// stays; one that was **renamed** is followed; one that was removed falls back to the program
    /// scene of the new collection.
    ///
    /// A rename is recognised structurally, because the engine only ever sees whole collections:
    /// the scene count is unchanged, the scene that sat at the preview's old index now has a name
    /// that did not exist before, and the preview's old name is gone. A rename plus an unrelated
    /// removal in one replace is therefore read as a removal (fallback to program): the safe
    /// reading.
    pub fn reconcile(&mut self, old: &SceneCollection, new: &SceneCollection) -> Vec<StudioChange> {
        if !self.enabled || new.scenes.is_empty() {
            return Vec::new();
        }
        let Some(name) = self.preview.clone() else {
            return Vec::new();
        };
        if new.scenes.iter().any(|scene| scene.name == name) {
            return Vec::new();
        }
        let renamed = old
            .scenes
            .iter()
            .position(|scene| scene.name == name)
            .filter(|_| old.scenes.len() == new.scenes.len())
            .and_then(|i| new.scenes.get(i))
            .filter(|scene| !old.scenes.iter().any(|before| before.name == scene.name))
            .map(|scene| scene.name.clone());
        let Some(next) = renamed.or_else(|| program_name(new)) else {
            return Vec::new();
        };
        self.preview = Some(next.clone());
        vec![StudioChange::Preview(Some(next))]
    }

    /// What a take would do, without doing it. The caller changes the program, then calls
    /// [`Self::finish_take`].
    pub fn take_plan(&self, scenes: &SceneCollection) -> Result<TakePlan, StudioError> {
        if !self.enabled {
            return Err(StudioError::NotEnabled);
        }
        let preview_index = self.index_in(scenes).ok_or(StudioError::NoPreview)?;
        Ok(TakePlan {
            preview_index,
            preview_name: scenes.scenes[preview_index].name.clone(),
            program_name: program_name(scenes).ok_or(StudioError::NoScenes)?,
        })
    }

    /// After a take: the preview becomes the scene that was the program, if it still exists,
    /// otherwise the (new) program scene.
    pub fn finish_take(
        &mut self,
        scenes: &SceneCollection,
        previous_program: &str,
    ) -> Vec<StudioChange> {
        if !self.enabled {
            return Vec::new();
        }
        let target = if scenes
            .scenes
            .iter()
            .any(|scene| scene.name == previous_program)
        {
            Some(previous_program.to_string())
        } else {
            program_name(scenes)
        };
        match target {
            Some(name) if self.preview.as_deref() != Some(name.as_str()) => {
                self.preview = Some(name.clone());
                vec![StudioChange::Preview(Some(name))]
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrous_core::scene::Scene;

    fn collection(names: &[&str], current: usize) -> SceneCollection {
        let mut c = SceneCollection::default();
        c.scenes = names.iter().map(|name| Scene::new(*name)).collect();
        c.current = current;
        c
    }

    #[test]
    fn off_by_default_with_no_preview() {
        let state = StudioState::default();
        let scenes = collection(&["A", "B"], 0);
        assert!(!state.enabled());
        assert_eq!(state.preview(), None);
        assert_eq!(state.index_in(&scenes), None);
    }

    #[test]
    fn enable_starts_the_preview_at_the_program_scene() {
        let mut state = StudioState::default();
        let scenes = collection(&["A", "B", "C"], 1);
        let changes = state.enable(&scenes).unwrap();
        assert_eq!(
            changes,
            [
                StudioChange::Mode(true),
                StudioChange::Preview(Some("B".into()))
            ]
        );
        assert_eq!(state.index_in(&scenes), Some(1));
    }

    #[test]
    fn enable_twice_is_a_no_op() {
        let mut state = StudioState::default();
        let scenes = collection(&["A", "B"], 0);
        state.enable(&scenes).unwrap();
        state.set_preview(&scenes, "B").unwrap();
        assert!(state.enable(&scenes).unwrap().is_empty());
        assert_eq!(
            state.preview(),
            Some("B"),
            "a second enable must not reset the preview"
        );
    }

    #[test]
    fn enable_clamps_an_out_of_range_program_index_like_the_render_loop() {
        let mut state = StudioState::default();
        let scenes = collection(&["A", "B"], 9);
        state.enable(&scenes).unwrap();
        assert_eq!(state.preview(), Some("B"));
    }

    #[test]
    fn enable_with_no_scenes_is_refused() {
        let mut state = StudioState::default();
        let scenes = collection(&[], 0);
        assert_eq!(state.enable(&scenes), Err(StudioError::NoScenes));
        assert!(!state.enabled());
    }

    #[test]
    fn disable_clears_the_preview_and_reports_both_changes() {
        let mut state = StudioState::default();
        let scenes = collection(&["A", "B"], 0);
        state.enable(&scenes).unwrap();
        assert_eq!(
            state.disable(),
            [StudioChange::Preview(None), StudioChange::Mode(false)]
        );
        assert_eq!(state.index_in(&scenes), None);
        assert!(
            state.disable().is_empty(),
            "disabling twice reports nothing"
        );
    }

    #[test]
    fn set_preview_needs_studio_mode_and_an_existing_scene() {
        let mut state = StudioState::default();
        let scenes = collection(&["A", "B"], 0);
        assert_eq!(
            state.set_preview(&scenes, "B"),
            Err(StudioError::NotEnabled)
        );
        state.enable(&scenes).unwrap();
        let error = state.set_preview(&scenes, "Nope").unwrap_err();
        assert_eq!(error, StudioError::UnknownScene("Nope".into()));
        assert_eq!(error.to_string(), "unknown preview scene \"Nope\"");
        assert_eq!(state.preview(), Some("A"), "a refused call changes nothing");
    }

    #[test]
    fn set_preview_to_the_same_scene_reports_nothing() {
        let mut state = StudioState::default();
        let scenes = collection(&["A", "B"], 0);
        state.enable(&scenes).unwrap();
        assert!(state.set_preview(&scenes, "A").unwrap().is_empty());
        assert_eq!(
            state.set_preview(&scenes, "B").unwrap(),
            [StudioChange::Preview(Some("B".into()))]
        );
    }

    #[test]
    fn the_preview_follows_a_move() {
        let mut state = StudioState::default();
        let old = collection(&["A", "B", "C"], 0);
        state.enable(&old).unwrap();
        state.set_preview(&old, "C").unwrap();
        let moved = collection(&["C", "A", "B"], 1);
        assert!(state.reconcile(&old, &moved).is_empty());
        assert_eq!(state.index_in(&moved), Some(0));
    }

    #[test]
    fn the_preview_follows_a_rename() {
        let mut state = StudioState::default();
        let old = collection(&["A", "B", "C"], 0);
        state.enable(&old).unwrap();
        state.set_preview(&old, "B").unwrap();
        let renamed = collection(&["A", "Bee", "C"], 0);
        assert_eq!(
            state.reconcile(&old, &renamed),
            [StudioChange::Preview(Some("Bee".into()))]
        );
        assert_eq!(state.index_in(&renamed), Some(1));
    }

    #[test]
    fn a_removed_preview_falls_back_to_the_program() {
        let mut state = StudioState::default();
        let old = collection(&["A", "B", "C"], 0);
        state.enable(&old).unwrap();
        state.set_preview(&old, "C").unwrap();
        let removed = collection(&["A", "B"], 1);
        assert_eq!(
            state.reconcile(&old, &removed),
            [StudioChange::Preview(Some("B".into()))]
        );
    }

    #[test]
    fn a_rename_plus_a_removal_is_read_as_a_removal() {
        let mut state = StudioState::default();
        let old = collection(&["A", "B", "C"], 0);
        state.enable(&old).unwrap();
        state.set_preview(&old, "B").unwrap();
        // "B" renamed to "Bee" and "C" removed in one replace: the count changed.
        let both = collection(&["A", "Bee"], 0);
        assert_eq!(
            state.reconcile(&old, &both),
            [StudioChange::Preview(Some("A".into()))]
        );
    }

    #[test]
    fn reconcile_does_nothing_while_off() {
        let mut state = StudioState::default();
        let old = collection(&["A", "B"], 0);
        assert!(state.reconcile(&old, &collection(&["Z"], 0)).is_empty());
    }

    #[test]
    fn a_program_change_leaves_the_preview_alone() {
        let mut state = StudioState::default();
        let scenes = collection(&["A", "B", "C"], 0);
        state.enable(&scenes).unwrap();
        state.set_preview(&scenes, "C").unwrap();
        let program_moved = collection(&["A", "B", "C"], 1);
        assert!(state.reconcile(&scenes, &program_moved).is_empty());
        assert_eq!(state.preview(), Some("C"));
    }

    #[test]
    fn take_swaps_preview_and_program() {
        let mut state = StudioState::default();
        let scenes = collection(&["A", "B"], 0);
        state.enable(&scenes).unwrap();
        state.set_preview(&scenes, "B").unwrap();
        let plan = state.take_plan(&scenes).unwrap();
        assert_eq!(
            plan,
            TakePlan {
                preview_index: 1,
                preview_name: "B".into(),
                program_name: "A".into()
            }
        );
        let after = collection(&["A", "B"], plan.preview_index);
        assert_eq!(
            state.finish_take(&after, &plan.program_name),
            [StudioChange::Preview(Some("A".into()))]
        );
        assert_eq!(state.index_in(&after), Some(0));
    }

    #[test]
    fn take_when_preview_is_the_program_changes_nothing() {
        let mut state = StudioState::default();
        let scenes = collection(&["A", "B"], 0);
        state.enable(&scenes).unwrap();
        let plan = state.take_plan(&scenes).unwrap();
        assert_eq!(plan.preview_name, plan.program_name);
        assert!(state.finish_take(&scenes, &plan.program_name).is_empty());
    }

    #[test]
    fn take_is_refused_while_off() {
        let state = StudioState::default();
        assert_eq!(
            state.take_plan(&collection(&["A"], 0)),
            Err(StudioError::NotEnabled)
        );
    }

    #[test]
    fn legacy_set_matches_the_old_option_contract() {
        let mut state = StudioState::default();
        let scenes = collection(&["A", "B"], 0);
        assert_eq!(
            state.legacy_set(&scenes, Some(1)),
            [
                StudioChange::Mode(true),
                StudioChange::Preview(Some("B".into()))
            ]
        );
        // The egui shell repeats the call every frame: no change, no events.
        assert!(state.legacy_set(&scenes, Some(1)).is_empty());
        assert!(
            state.legacy_set(&scenes, Some(7)).is_empty(),
            "out of range is ignored"
        );
        assert_eq!(state.index_in(&scenes), Some(1));
        assert_eq!(
            state.legacy_set(&scenes, None),
            [StudioChange::Preview(None), StudioChange::Mode(false)]
        );
    }

    // `STUDIO_PREVIEW_PUBLISHED` is the build-time half of availability; the runtime bit is
    // `Shared::studio_preview_ring`. A test asserting a constant is an assertion on a constant,
    // so the check is a compile-time one instead.
    const _: () = assert!(!STUDIO_PREVIEW_PUBLISHED);
}

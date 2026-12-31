//! Stingers made for Ferrous Studio (no third-party pictures or sounds). They are inside the exe, and one
//! is written to the settings folder when it is picked, so the transition has a real file to play.

use ferrous_core::{Transition, TransitionKind};
use std::path::{Path, PathBuf};

/// A built-in stinger transition.
pub struct StarterStinger {
    pub id: &'static str,
    pub name: &'static str,
    pub duration_ms: u32,
    /// When the picture is fully covered, so the scenes can change unseen.
    pub cut_point_ms: u32,
    pub thumb: &'static [u8],
    video: &'static [u8],
}

/// All built-in stingers.
pub const STINGERS: &[StarterStinger] = &[
    StarterStinger {
        id: "molten",
        name: "Molten",
        duration_ms: 1200,
        cut_point_ms: 600,
        thumb: include_bytes!("../../assets/stingers/molten.jpg"),
        video: include_bytes!("../../assets/stingers/molten.webm"),
    },
    StarterStinger {
        id: "burn",
        name: "Burn",
        duration_ms: 1300,
        cut_point_ms: 600,
        thumb: include_bytes!("../../assets/stingers/burn.jpg"),
        video: include_bytes!("../../assets/stingers/burn.webm"),
    },
    StarterStinger {
        id: "forge",
        name: "Forge",
        duration_ms: 1300,
        cut_point_ms: 650,
        thumb: include_bytes!("../../assets/stingers/forge.jpg"),
        video: include_bytes!("../../assets/stingers/forge.webm"),
    },
];

fn folder() -> PathBuf {
    ferrous_core::paths::config_dir().join("stingers")
}

impl StarterStinger {
    fn path_in(&self, folder: &Path) -> PathBuf {
        folder.join(format!("{}.webm", self.id))
    }

    /// Whether `path` is this stinger's written file.
    pub fn is_playing_from(&self, path: &Path) -> bool {
        path == self.path_in(&folder())
    }

    /// Makes `transition` this stinger, with its own length and cut.
    pub fn use_in(&self, transition: &mut Transition) -> std::io::Result<()> {
        let path = self.write_to(&folder())?;
        transition.kind = TransitionKind::Stinger {
            path,
            cut_point_ms: self.cut_point_ms,
        };
        transition.duration_ms = self.duration_ms;
        Ok(())
    }

    /// The file, written if it is not there or is not this version of it.
    fn write_to(&self, folder: &Path) -> std::io::Result<PathBuf> {
        let path = self.path_in(folder);
        let there = std::fs::metadata(&path).is_ok_and(|m| m.len() == self.video.len() as u64);
        if !there {
            std::fs::create_dir_all(folder)?;
            std::fs::write(&path, self.video)?;
        }
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stinger_is_written_once_and_again_when_it_is_damaged() {
        let dir = std::env::temp_dir().join(format!("ferrous-stingers-{}", std::process::id()));
        for s in STINGERS {
            let path = s.write_to(&dir).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), s.video);
            std::fs::write(&path, b"short").unwrap();
            s.write_to(&dir).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), s.video);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn every_stinger_cuts_while_it_plays_and_has_a_picture() {
        for s in STINGERS {
            assert!(
                s.cut_point_ms > 0 && s.cut_point_ms < s.duration_ms,
                "{}",
                s.id
            );
            let img = image::load_from_memory(s.thumb).unwrap();
            assert_eq!(img.width() * 9, img.height() * 16, "{}", s.id);
        }
    }
}

//! "Paste image as source": take a picture off the clipboard, write it into the app's config
//! folder as `clipboard/clipboard-<stamp>.png`, and hand the path back for the existing Image
//! source to load. Nothing goes over the network.
//!
//! The clipboard read is `arboard`, which is already compiled into the app through eframe's
//! clipboard support (see `app/Cargo.toml`); this module only promotes it to a direct dependency.
//! The clipboard access sits behind [`ImageClipboard`] so the refusal cases can be tested without
//! a real desktop session.

use std::path::{Path, PathBuf};

/// A picture straight from the clipboard: RGBA, 8 bits per channel, first row at the top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

impl Image {
    /// `None` when the byte count does not match the size, or the size is empty.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let expected = width as usize * height as usize * 4;
        (width > 0 && height > 0 && rgba.len() == expected).then_some(Self {
            width,
            height,
            rgba,
        })
    }
}

/// The bit of the system clipboard this module needs; a stub in tests.
pub trait ImageClipboard {
    /// `Ok(None)` when the clipboard holds no picture (text only, or nothing at all).
    fn image(&mut self) -> Result<Option<Image>, String>;
}

/// [`ImageClipboard`] over the real Windows clipboard.
struct SystemClipboard(arboard::Clipboard);

impl ImageClipboard for SystemClipboard {
    fn image(&mut self) -> Result<Option<Image>, String> {
        match self.0.get_image() {
            Ok(data) => Image::new(
                data.width as u32,
                data.height as u32,
                data.bytes.into_owned(),
            )
            .map(Some)
            .ok_or_else(|| "The clipboard picture is not a whole number of pixels.".to_string()),
            // Text, a file list, or an empty clipboard: not an error, just no picture.
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(arboard::Error::ClipboardOccupied) => {
                Err("Another program is using the clipboard. Try again in a moment.".to_string())
            }
            Err(e) => Err(format!("Could not read the clipboard: {e}")),
        }
    }
}

/// Reads a picture from the clipboard and writes it to
/// `<config>/clipboard/clipboard-<stamp>.png`.
///
/// The returned path goes straight into `SourceConfig::Image { path }` via the existing add-source
/// path; the caller shows the error text in a toast if this returns `Err`.
pub fn paste_image_as_source() -> Result<PathBuf, String> {
    let clipboard =
        arboard::Clipboard::new().map_err(|e| format!("Could not open the clipboard: {e}"))?;
    paste_from(
        &mut SystemClipboard(clipboard),
        &clipboard_dir(),
        now_stamp(),
    )
}

/// The folder pasted pictures live in: `clipboard/` inside the app's config folder.
pub fn clipboard_dir() -> PathBuf {
    ferrous_core::paths::config_dir().join("clipboard")
}

/// `clipboard-<stamp>.png`.
pub fn clipboard_name(stamp: u64) -> String {
    format!("clipboard-{stamp}.png")
}

/// `dir/clipboard-<stamp>.png`, with `-2`, `-3`… when that name is taken (two pastes in the same
/// second must not overwrite each other, or the first source would follow the second picture).
pub fn clipboard_path(dir: &Path, stamp: u64) -> PathBuf {
    let first = dir.join(clipboard_name(stamp));
    if !first.exists() {
        return first;
    }
    (2u32..)
        .map(|n| dir.join(format!("clipboard-{stamp}-{n}.png")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

/// What to call the source the caller adds.
pub fn source_name() -> &'static str {
    "Pasted image"
}

fn paste_from(src: &mut impl ImageClipboard, dir: &Path, stamp: u64) -> Result<PathBuf, String> {
    match src.image()? {
        Some(image) => write_png(image, dir, stamp),
        None => Err(
            "The clipboard has no picture. Copy a screenshot or an image (Ctrl+C), then try again."
                .to_string(),
        ),
    }
}

fn write_png(image: Image, dir: &Path, stamp: u64) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    let path = clipboard_path(dir, stamp);
    let rgba = image::RgbaImage::from_raw(image.width, image.height, image.rgba)
        .ok_or_else(|| "The clipboard picture has the wrong number of pixels.".to_string())?;
    rgba.save(&path)
        .map_err(|e| format!("Could not save {}: {e}", path.display()))?;
    Ok(path)
}

/// Seconds since the Unix epoch, matching the rest of the app's file names.
fn now_stamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clipboard that answers with whatever the test says.
    struct Stub(Result<Option<Image>, String>);

    impl ImageClipboard for Stub {
        fn image(&mut self) -> Result<Option<Image>, String> {
            self.0.clone()
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ferrous-clipboard-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn picture() -> Image {
        Image::new(
            2,
            2,
            vec![
                255, 0, 0, 255, // red, top left
                0, 255, 0, 255, // green, top right
                0, 0, 255, 255, // blue, bottom left
                255, 255, 255, 255, // white, bottom right
            ],
        )
        .expect("2x2 RGBA")
    }

    #[test]
    fn names_are_stamped_and_safe_on_windows() {
        let name = clipboard_name(1_700_000_000);
        assert_eq!(name, "clipboard-1700000000.png");
        for bad in [':', '/', '\\', '*', '?', '"', '<', '>', '|'] {
            assert!(!name.contains(bad), "{name} contains {bad}");
        }
    }

    #[test]
    fn a_taken_name_gets_a_suffix_instead_of_being_overwritten() {
        let dir = temp_dir("suffix");
        let first = clipboard_path(&dir, 7);
        assert_eq!(first.file_name().unwrap(), "clipboard-7.png");
        std::fs::write(&first, b"first").expect("write first");
        let second = clipboard_path(&dir, 7);
        assert_eq!(second.file_name().unwrap(), "clipboard-7-2.png");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_clipboard_without_a_picture_is_refused_and_writes_nothing() {
        let dir = temp_dir("empty");
        let err = paste_from(&mut Stub(Ok(None)), &dir, 1).expect_err("must refuse");
        assert!(err.contains("no picture"), "{err}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_busy_clipboard_passes_its_message_through() {
        let dir = temp_dir("busy");
        let err = paste_from(
            &mut Stub(Err("Another program is using the clipboard.".into())),
            &dir,
            1,
        )
        .expect_err("must fail");
        assert!(err.contains("using the clipboard"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_picture_is_written_as_a_png_the_image_source_can_read() {
        let dir = temp_dir("png");
        let path = paste_from(&mut Stub(Ok(Some(picture()))), &dir, 99).expect("write png");
        assert_eq!(path, dir.join("clipboard-99.png"));
        let read = image::open(&path).expect("decode png").to_rgba8();
        assert_eq!(read.dimensions(), (2, 2));
        assert_eq!(read.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(read.get_pixel(1, 0).0, [0, 255, 0, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_paste_in_the_same_second_keeps_both_files() {
        let dir = temp_dir("twice");
        let a = paste_from(&mut Stub(Ok(Some(picture()))), &dir, 5).expect("first");
        let b = paste_from(&mut Stub(Ok(Some(picture()))), &dir, 5).expect("second");
        assert_ne!(a, b);
        assert!(a.exists() && b.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_picture_with_the_wrong_byte_count_is_not_accepted() {
        assert!(Image::new(2, 2, vec![0; 15]).is_none());
        assert!(Image::new(0, 0, Vec::new()).is_none());
        assert!(Image::new(1, 1, vec![0; 4]).is_some());
    }
}

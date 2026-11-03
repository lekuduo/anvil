//! The picture shown for the current user wherever Anvil draws them.
//!
//! A picture the user chooses in Settings > Account takes the place of their account photo.
//! It is kept as a square PNG in the data directory rather than referenced where it was
//! picked, so it keeps showing after the original is moved, and a camera-sized photo is not
//! decoded again on every launch.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};

use anyhow::Context as _;
use image::imageops::FilterType;
use image::{ImageFormat, ImageReader};

/// Side of the stored picture, in pixels. Avatars are drawn at 40 points at most, so this
/// stays sharp on high-density displays.
const STORED_SIDE: u32 = 256;

/// Pictures larger than this are refused rather than decoded.
const MAX_SOURCE_BYTES: u64 = 20 * 1024 * 1024;

/// The picture the user chose, read from disk once and then kept in step with every change.
static CUSTOM_IMAGE: LazyLock<RwLock<Option<String>>> = LazyLock::new(|| {
    let path = stored_image_path();
    RwLock::new(path.is_file().then(|| path.to_string_lossy().into_owned()))
});

fn stored_image_path() -> PathBuf {
    warp_core::paths::data_dir().join("avatar.png")
}

/// The picture the user chose, if they have.
pub(crate) fn custom_image() -> Option<String> {
    CUSTOM_IMAGE
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// The picture to draw for the current user: the one they chose, else `account_photo`.
pub(crate) fn current_user_image(account_photo: Option<String>) -> Option<String> {
    preferred_image(custom_image(), account_photo)
}

fn preferred_image(custom: Option<String>, account_photo: Option<String>) -> Option<String> {
    custom.or_else(|| account_photo.filter(|url| !url.is_empty()))
}

/// Makes the picture at `source` the user's avatar.
///
/// Decodes the whole picture, so it is meant to run off the main thread.
pub(crate) fn set_custom_image(source: &Path) -> anyhow::Result<()> {
    let destination = stored_image_path();
    store_square_png(source, &destination)?;
    *CUSTOM_IMAGE
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(destination.to_string_lossy().into_owned());
    Ok(())
}

/// Goes back to the account photo.
pub(crate) fn clear_custom_image() -> anyhow::Result<()> {
    match std::fs::remove_file(stored_image_path()) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("没能删除自定义头像"),
    }
    *CUSTOM_IMAGE
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    Ok(())
}

/// Writes the centre square of the picture at `source` to `destination` as a PNG.
///
/// The picture is written beside `destination` first and then moved over it, so a failure
/// part way leaves the previous avatar in place rather than a broken file.
fn store_square_png(source: &Path, destination: &Path) -> anyhow::Result<()> {
    let size = std::fs::metadata(source)
        .context("读不到这张图片")?
        .len();
    anyhow::ensure!(size <= MAX_SOURCE_BYTES, "图片超过 20 MB，请换一张小一点的");

    let picture = ImageReader::open(source)
        .context("读不到这张图片")?
        .with_guessed_format()
        .context("读不到这张图片")?
        .decode()
        .context("无法识别这张图片，请选择 PNG 或 JPG")?;

    let side = picture.width().min(picture.height());
    let avatar = picture
        .crop_imm(
            (picture.width() - side) / 2,
            (picture.height() - side) / 2,
            side,
            side,
        )
        .resize_exact(STORED_SIDE, STORED_SIDE, FilterType::Lanczos3);

    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).context("没能保存头像")?;
    }
    let staging = destination.with_extension("png.partial");
    let saved = avatar
        .save_with_format(&staging, ImageFormat::Png)
        .map_err(anyhow::Error::from)
        .and_then(|()| std::fs::rename(&staging, destination).map_err(anyhow::Error::from));
    if saved.is_err() {
        let _ = std::fs::remove_file(&staging);
    }
    saved.context("没能保存头像")
}

#[cfg(test)]
#[path = "user_avatar_tests.rs"]
mod tests;

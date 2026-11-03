use image::{GenericImageView, Rgba, RgbaImage};

use super::*;

const RED: Rgba<u8> = Rgba([255, 0, 0, 255]);
const BLUE: Rgba<u8> = Rgba([0, 0, 255, 255]);

/// A landscape picture: blue bands at both ends around a red square in the middle.
fn landscape_picture(dir: &Path) -> PathBuf {
    let picture = RgbaImage::from_fn(300, 100, |x, _| {
        if (100..200).contains(&x) { RED } else { BLUE }
    });
    let path = dir.join("landscape.png");
    picture.save_with_format(&path, ImageFormat::Png).unwrap();
    path
}

#[test]
fn a_picture_is_kept_as_its_centre_square() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("avatar.png");

    store_square_png(&landscape_picture(dir.path()), &destination).unwrap();

    let stored = image::open(&destination).unwrap();
    assert_eq!(stored.dimensions(), (STORED_SIDE, STORED_SIDE));
    // Only the red middle survives the crop, edge to edge.
    for (x, y) in [(0, 0), (STORED_SIDE - 1, STORED_SIDE / 2), (STORED_SIDE / 2, 0)] {
        let Rgba([red, _, blue, _]) = stored.get_pixel(x, y);
        assert!(red > 200 && blue < 50, "pixel ({x}, {y}) is not red");
    }
    assert!(!destination.with_extension("png.partial").exists());
}

#[test]
fn a_file_that_is_not_a_picture_leaves_the_avatar_alone() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("avatar.png");
    store_square_png(&landscape_picture(dir.path()), &destination).unwrap();
    let before = std::fs::read(&destination).unwrap();

    let not_a_picture = dir.path().join("notes.png");
    std::fs::write(&not_a_picture, "just text").unwrap();

    assert!(store_square_png(&not_a_picture, &destination).is_err());
    assert_eq!(std::fs::read(&destination).unwrap(), before);
    assert!(!destination.with_extension("png.partial").exists());
}

#[test]
fn a_missing_file_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let error = store_square_png(&dir.path().join("gone.png"), &dir.path().join("avatar.png"))
        .unwrap_err();
    assert_eq!(error.to_string(), "读不到这张图片");
}

#[test]
fn the_chosen_picture_comes_before_the_account_photo() {
    let custom = Some("/data/avatar.png".to_owned());
    let account_photo = Some("https://example.com/me.png".to_owned());

    assert_eq!(preferred_image(custom.clone(), account_photo.clone()), custom);
    assert_eq!(preferred_image(None, account_photo.clone()), account_photo);
    // An account without a photo reports an empty URL rather than none.
    assert_eq!(preferred_image(None, Some(String::new())), None);
}

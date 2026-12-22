//! A picture of tod's own window, for a problem report. The window draws it
//! from what it last showed, so it never holds the desktop or another program.

use zgx::widgets::WeakUi;

/// Wider than any window; larger ones are scaled down to it.
const WIDEST: u32 = 8192;

/// A picture: RGBA8 pixels, row by row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: std::sync::Arc<[u8]>,
}

/// The window as it was last drawn. Call it on the UI thread.
pub fn take(ui: &WeakUi) -> Result<Picture, String> {
    let ui = ui.upgrade().ok_or("The window closed.")?;
    let image = ui.snapshot(ui.root(), WIDEST).ok_or(if cfg!(target_os = "macos") {
        "The window gave none."
    } else {
        "tod can take one only on macOS."
    })?;
    Ok(Picture { width: image.width(), height: image.height(), pixels: image.pixels_arc() })
}

/// `picture` as a PNG file.
pub fn png(picture: &Picture) -> Result<Vec<u8>, String> {
    use image::{ExtendedColorType, ImageEncoder as _, codecs::png::PngEncoder};
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(&picture.pixels, picture.width, picture.height, ExtendedColorType::Rgba8)
        .map_err(|error| format!("Could not make the picture's file. {error}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_makes_a_png_with_its_pixels() {
        let picture = Picture { width: 1, height: 2, pixels: vec![3, 2, 1, 255, 6, 5, 4, 255].into() };
        let read = image::load_from_memory(&png(&picture).unwrap()).unwrap().into_rgba8();
        assert_eq!((read.width(), read.height()), (1, 2));
        assert_eq!(read.as_raw().as_slice(), &*picture.pixels);
    }
}

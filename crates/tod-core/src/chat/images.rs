//! Images attached to a chat's message: one off the clipboard or a file, made
//! into an image agents take (PNG, JPEG, GIF or WebP, small enough to send)
//! and kept with the conversation's other attachments, from where the host
//! sends it with the message (`chats::Send::attachments`).

use anyhow::{Context, Result, bail};
use image::{DynamicImage, GenericImageView, ImageFormat, ImageReader, RgbaImage};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use tod_store::conversation::TurnAttachment;
use uuid::Uuid;

/// Past this many bytes an image is shrunk: base64 grows it by a third, and
/// agents take up to 5 MB.
const MAX_BYTES: usize = 3_750_000;
/// Past this many pixels on the long edge an image is shrunk. Agents scale a
/// larger one down themselves; sending it only costs time.
const MAX_EDGE: u32 = 2_048;

pub enum Picture {
    /// RGBA, four bytes a pixel, as the clipboard gives one.
    Pixels { width: u32, height: u32, rgba: Vec<u8> },
    File(PathBuf),
}

/// Keep `picture` for a message to `conversation`. Decodes and may re-encode
/// it: never on the UI thread.
pub fn attach(root: &Path, conversation: Uuid, picture: Picture) -> Result<TurnAttachment> {
    let (mime, data) = match picture {
        Picture::Pixels { width, height, rgba } => {
            let image = RgbaImage::from_raw(width, height, rgba).context("the image on the clipboard is not whole")?;
            shrunk(DynamicImage::ImageRgba8(image))?
        }
        Picture::File(path) => {
            let name = path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned());
            let bytes = std::fs::read(&path).with_context(|| format!("read {name}"))?;
            encode(bytes).with_context(|| format!("{name} was not attached"))?
        }
    };
    TurnAttachment::save(root, conversation, mime, &data)
}

/// Past this many pixels on the long edge an image is shown smaller than kept.
const SHOWN_EDGE: u32 = 1_280;

/// A kept image to show: its width, height and RGBA pixels. Never on the UI
/// thread.
pub fn pixels(path: &Path) -> Result<(u32, u32, Vec<u8>)> {
    let read = || -> Result<DynamicImage> { Ok(ImageReader::open(path)?.with_guessed_format()?.decode()?) };
    let image = read().with_context(|| format!("the image {} cannot be shown", path.display()))?;
    let (width, height) = image.dimensions();
    let image = if width.max(height) > SHOWN_EDGE { image.thumbnail(SHOWN_EDGE, SHOWN_EDGE) } else { image }.into_rgba8();
    Ok((image.width(), image.height(), image.into_raw()))
}

fn encode(bytes: Vec<u8>) -> Result<(&'static str, Vec<u8>)> {
    let reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
    let as_it_is = match reader.format() {
        Some(ImageFormat::Png) => Some("image/png"),
        Some(ImageFormat::Jpeg) => Some("image/jpeg"),
        Some(ImageFormat::Gif) => Some("image/gif"),
        Some(ImageFormat::WebP) => Some("image/webp"),
        Some(_) => None,
        None => bail!("it is not an image; a message takes PNG, JPEG, GIF, WebP, BMP and TIFF images"),
    };
    let image = reader.decode().context("the image could not be read")?;
    let (width, height) = image.dimensions();
    match as_it_is {
        Some(mime) if bytes.len() <= MAX_BYTES && width.max(height) <= MAX_EDGE => Ok((mime, bytes)),
        _ => shrunk(image),
    }
}

fn shrunk(image: DynamicImage) -> Result<(&'static str, Vec<u8>)> {
    let (width, height) = image.dimensions();
    let image = if width.max(height) > MAX_EDGE {
        image.resize(MAX_EDGE, MAX_EDGE, image::imageops::FilterType::Triangle)
    } else {
        image
    };
    let png = write(&image, ImageFormat::Png)?;
    if png.len() <= MAX_BYTES {
        return Ok(("image/png", png));
    }
    // A photo is smaller as a JPEG, which has no alpha.
    let jpeg = write(&DynamicImage::ImageRgb8(image.to_rgb8()), ImageFormat::Jpeg)?;
    if jpeg.len() <= MAX_BYTES {
        return Ok(("image/jpeg", jpeg));
    }
    bail!("the image is too large to send")
}

fn write(image: &DynamicImage, format: ImageFormat) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    image.write_to(&mut Cursor::new(&mut out), format).context("encoding the image")?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(root: &Path, name: &str, image: &RgbaImage, format: ImageFormat) -> Picture {
        let path = root.join(name);
        std::fs::write(&path, write(&DynamicImage::ImageRgba8(image.clone()), format).unwrap()).unwrap();
        Picture::File(path)
    }

    fn kept(root: &Path, picture: Picture) -> (String, Vec<u8>) {
        let kept = attach(root, Uuid::from_u128(1), picture).unwrap();
        (kept.mime_type.clone(), kept.read(root).unwrap())
    }

    #[test]
    fn an_image_agents_take_is_kept_as_it_is_and_others_become_png() {
        let root = tod_test_util::scratch_dir("chat-images");
        let small = RgbaImage::from_pixel(4, 3, image::Rgba([1, 2, 3, 255]));
        let png = file(&root, "a.png", &small, ImageFormat::Png);
        assert_eq!(kept(&root, png), ("image/png".into(), std::fs::read(root.join("a.png")).unwrap()));

        let bmp = file(&root, "b.bmp", &small, ImageFormat::Bmp);
        let (mime, data) = kept(&root, bmp);
        assert_eq!((mime.as_str(), image::load_from_memory(&data).unwrap().dimensions()), ("image/png", (4, 3)));

        let pixels = Picture::Pixels { width: 4, height: 3, rgba: small.clone().into_raw() };
        let (mime, data) = kept(&root, pixels);
        assert_eq!((mime.as_str(), image::load_from_memory(&data).unwrap().to_rgba8()), ("image/png", small));
    }

    #[test]
    fn a_large_image_is_shrunk() {
        let root = tod_test_util::scratch_dir("chat-images");
        let wide = file(&root, "wide.png", &RgbaImage::new(MAX_EDGE * 2, 10), ImageFormat::Png);
        let (_, data) = kept(&root, wide);
        assert_eq!(image::load_from_memory(&data).unwrap().width(), MAX_EDGE);
    }

    #[test]
    fn what_is_no_image_is_refused_by_name() {
        let root = tod_test_util::scratch_dir("chat-images");
        for (name, bytes) in [("notes.txt", &b"some notes"[..]), ("cut.png", &b"\x89PNG\r\n\x1a\nshort"[..])] {
            std::fs::write(root.join(name), bytes).unwrap();
            let error = format!("{:#}", attach(&root, Uuid::from_u128(1), Picture::File(root.join(name))).unwrap_err());
            assert!(error.starts_with(name), "{error}");
        }
        assert!(!root.join("conversation-attachments").exists());
    }

    #[test]
    fn a_kept_image_is_shown_no_larger_than_needed_and_a_missing_one_says_so() {
        let root = tod_test_util::scratch_dir(format!("tod-chat-pixels-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("wide.png");
        RgbaImage::from_pixel(2 * SHOWN_EDGE, 10, image::Rgba([9, 8, 7, 255])).save(&path).unwrap();
        let (width, height, rgba) = pixels(&path).unwrap();
        assert_eq!((width, height, &rgba[..4]), (SHOWN_EDGE, 5, &[9, 8, 7, 255][..]));
        let error = format!("{:#}", pixels(&root.join("gone.png")).unwrap_err());
        assert!(error.contains("gone.png cannot be shown"), "{error}");
    }
}

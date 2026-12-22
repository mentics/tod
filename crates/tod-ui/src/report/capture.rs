//! A picture of one of tod's own windows, for a problem report. It is read back
//! from the window itself, so it is right while the window is covered, and it
//! never holds the desktop or another program's window.

/// A picture: RGBA8 pixels, row by row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: std::sync::Arc<[u8]>,
}

/// One of this program's windows, as the system knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target(isize);

/// Take the picture. Call it off the UI thread.
pub fn take(target: Target) -> Result<Picture, String> {
    platform::take(target)
}

/// The window in use, else the largest of this program's. Call it on the UI thread.
pub fn target() -> Result<Target, String> {
    platform::target()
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

/// RGBA rows from the system's BGRA ones, each `stride` bytes long.
#[cfg_attr(not(any(target_os = "macos", windows, test)), allow(dead_code))]
fn from_bgra(width: usize, height: usize, stride: usize, bytes: &[u8]) -> Result<Picture, String> {
    if width == 0 || height == 0 || stride < width * 4 || bytes.len() < stride * (height - 1) + width * 4 {
        return Err("The window’s picture came back incomplete.".into());
    }
    let mut pixels = Vec::with_capacity(width * height * 4);
    for line in bytes.chunks(stride).take(height) {
        for px in line[..width * 4].chunks_exact(4) {
            pixels.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
    }
    Ok(Picture { width: width as u32, height: height as u32, pixels: pixels.into() })
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{Picture, Target, from_bgra};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSWindow};
    use objc2_core_graphics::{CGDataProvider, CGImage, CGRectNull, CGWindowImageOption, CGWindowListOption};

    pub fn target() -> Result<Target, String> {
        let main = MainThreadMarker::new().ok_or("The window can only be found on the main thread.")?;
        let app = NSApplication::sharedApplication(main);
        let area = |window: &NSWindow| {
            let size = window.frame().size;
            size.width * size.height
        };
        let window = app.keyWindow().or_else(|| app.mainWindow()).or_else(|| {
            app.windows().iter().filter(|window| window.windowNumber() > 0).max_by(|a, b| area(a).total_cmp(&area(b)))
        });
        let window = window.ok_or("tod’s window was not found.")?;
        Ok(Target(window.windowNumber()))
    }

    /// A program may read its own windows without the Screen Recording
    /// permission this way; ScreenCaptureKit would ask for it.
    #[allow(deprecated)]
    pub fn take(Target(window): Target) -> Result<Picture, String> {
        let id = u32::try_from(window).map_err(|_| format!("tod’s window has no picture (window {window})."))?;
        let image = objc2_core_graphics::CGWindowListCreateImage(
            // SAFETY: a constant of the system's.
            unsafe { CGRectNull },
            CGWindowListOption::OptionIncludingWindow,
            id,
            CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::BestResolution,
        )
        .ok_or("macOS gave no picture of tod’s window.")?;
        let image = Some(&*image);
        let bits = CGImage::bits_per_pixel(image);
        if bits != 32 {
            return Err(format!("The window’s picture has {bits} bits a pixel, which tod does not read."));
        }
        let data = CGDataProvider::data(CGImage::data_provider(image).as_deref()).ok_or("The window’s picture could not be read.")?;
        from_bgra(CGImage::width(image), CGImage::height(image), CGImage::bytes_per_row(image), &data.to_vec())
    }
}

#[cfg(windows)]
mod platform {
    use super::{Picture, Target, from_bgra};
    use windows::Win32::{
        Foundation::{BOOL, HWND, LPARAM, RECT},
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
            DeleteObject, GetDC, GetDIBits, HDC, HGDIOBJ, ReleaseDC, SelectObject,
        },
        UI::WindowsAndMessaging::{EnumWindows, GetClientRect, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible},
    };

    #[link(name = "user32")]
    unsafe extern "system" {
        fn PrintWindow(window: HWND, onto: HDC, flags: u32) -> BOOL;
    }
    /// The window's inside, without its frame.
    const CLIENT_ONLY: u32 = 1;
    /// What the GPU drew too, also while the window is covered.
    const RENDER_FULL_CONTENT: u32 = 2;

    fn size(window: HWND) -> Option<(i32, i32)> {
        let mut rect = RECT::default();
        // SAFETY: `rect` outlives the call.
        unsafe { GetClientRect(window, &mut rect) }.ok()?;
        let size = (rect.right - rect.left, rect.bottom - rect.top);
        (size.0 > 0 && size.1 > 0).then_some(size)
    }

    fn own(window: HWND) -> bool {
        let mut process = 0_u32;
        // SAFETY: `process` outlives the call; a window that is gone leaves it 0.
        unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
        process == std::process::id()
    }

    unsafe extern "system" fn largest(window: HWND, best: LPARAM) -> BOOL {
        // SAFETY: `target` passes a pointer to its `best`, which outlives the listing.
        let best = unsafe { &mut *(best.0 as *mut Option<(isize, i32)>) };
        if own(window)
            && unsafe { IsWindowVisible(window) }.as_bool()
            && let Some((width, height)) = size(window)
        {
            let area = width.saturating_mul(height);
            if best.is_none_or(|(_, most)| area > most) {
                *best = Some((window.0, area));
            }
        }
        BOOL(1)
    }

    pub fn target() -> Result<Target, String> {
        // SAFETY: takes nothing.
        let front = unsafe { GetForegroundWindow() };
        if own(front) && size(front).is_some() {
            return Ok(Target(front.0));
        }
        let mut best: Option<(isize, i32)> = None;
        // SAFETY: `largest` is only called until this returns.
        unsafe { EnumWindows(Some(largest), LPARAM(&mut best as *mut _ as isize)) }
            .map_err(|error| format!("Could not list the windows. {error}"))?;
        best.map(|(window, _)| Target(window)).ok_or_else(|| "tod’s window was not found.".into())
    }

    pub fn take(Target(window): Target) -> Result<Picture, String> {
        let window = HWND(window);
        let (width, height) = size(window).ok_or("tod’s window has no size.")?;
        // SAFETY: every handle made here is released here, on every path out.
        unsafe {
            let screen = GetDC(window);
            if screen.is_invalid() {
                return Err("Windows gave no access to tod’s window.".into());
            }
            let memory = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, width, height);
            let before = SelectObject(memory, HGDIOBJ(bitmap.0));
            let drawn = PrintWindow(window, memory, CLIENT_ONLY | RENDER_FULL_CONTENT).as_bool();
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    // From the top down.
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let (width, height) = (width as usize, height as usize);
            let mut bytes = vec![0_u8; width * height * 4];
            let lines = if drawn {
                GetDIBits(memory, bitmap, 0, height as u32, Some(bytes.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS)
            } else {
                0
            };
            SelectObject(memory, before);
            // Nothing can be done about a handle Windows will not take back.
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(memory);
            ReleaseDC(window, screen);
            if lines as usize != height {
                return Err("Windows gave no picture of tod’s window.".into());
            }
            // The fourth byte is not used, and comes back 0.
            bytes.chunks_exact_mut(4).for_each(|px| px[3] = 255);
            from_bgra(width, height, width * 4, &bytes)
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use super::{Picture, Target};
    const NONE: &str = "tod cannot take a picture of its window on this system.";

    pub fn target() -> Result<Target, String> {
        Err(NONE.into())
    }

    pub fn take(_: Target) -> Result<Picture, String> {
        Err(NONE.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_read_without_its_row_padding_and_makes_a_png() {
        // Two rows of one pixel, each padded to eight bytes.
        let bytes = [1, 2, 3, 255, 9, 9, 9, 9, 4, 5, 6, 255, 9, 9, 9, 9];
        let picture = from_bgra(1, 2, 8, &bytes).unwrap();
        assert_eq!(&*picture.pixels, [3, 2, 1, 255, 6, 5, 4, 255]);
        let png = png(&picture).unwrap();
        let read = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!((read.width(), read.height()), (1, 2));
        assert_eq!(read.as_raw().as_slice(), &*picture.pixels);
        assert!(from_bgra(1, 2, 8, &bytes[..8]).is_err(), "half a picture is refused");
    }
}

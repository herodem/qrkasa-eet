//! QR code → Slint image.

use qrcode::{Color, EcLevel, QrCode};
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

/// Pixels per QR module; the UI scales the image down to its box.
const SCALE: usize = 8;
/// White border in modules (the UI adds more white padding around it).
const QUIET: usize = 2;

/// Renders `data` as a black-on-white QR code. `None` if it does not fit into a QR code.
pub fn render(data: &str) -> Option<Image> {
    let code = QrCode::with_error_correction_level(data.as_bytes(), EcLevel::M).ok()?;
    let w = code.width();
    let colors = code.to_colors();
    let size = (w + 2 * QUIET) * SCALE;

    let mut buf = SharedPixelBuffer::<Rgb8Pixel>::new(size as u32, size as u32);
    let bytes = buf.make_mut_bytes();
    bytes.fill(255);
    for y in 0..w {
        for x in 0..w {
            if colors[y * w + x] != Color::Dark {
                continue;
            }
            for dy in 0..SCALE {
                let row = (y + QUIET) * SCALE + dy;
                let start = (row * size + (x + QUIET) * SCALE) * 3;
                bytes[start..start + SCALE * 3].fill(0);
            }
        }
    }
    Some(Image::from_rgb8(buf))
}

//! Window / dock icon for `tm-gui`.

use egui::IconData;
use image::ImageReader;
use std::io::Cursor;

/// Decode the embedded app icon into egui `IconData` (RGBA8).
pub fn load_icon() -> Option<IconData> {
    const BYTES: &[u8] = include_bytes!("../assets/icon.png");
    let reader = ImageReader::new(Cursor::new(BYTES))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let rgba = reader.to_rgba8();
    let (width, height) = rgba.dimensions();
    Some(IconData {
        rgba: rgba.into_raw(),
        width,
        height,
    })
}

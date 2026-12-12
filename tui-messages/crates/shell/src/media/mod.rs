//! Terminal-agnostic image previews (Unicode braille, no Kitty required).
//!
//! Decodes common formats via the `image` crate; HEIC/HEIF falls back to
//! ImageMagick (`magick`) when available. The selected message gets a large
//! aspect-correct braille preview; other image bubbles stay as labels.

mod cache;
mod halfblocks;

pub use cache::{ImageCache, ReadyImage, ThumbStatus};
pub use halfblocks::{
    encode_halfblocks, encode_preview_fit, ImageCell, ImageThumb, PREVIEW_MAX_COLS,
    PREVIEW_MAX_ROWS, THUMB_MAX_COLS, THUMB_ROWS,
};

use std::path::Path;
use std::process::Command;

use image::DynamicImage;

/// Braille placeholder sized like the large preview (layout slot for pixel overlay).
pub fn placeholder_preview_slot() -> ImageThumb {
    // Encode a near-black 2×2 so layout height matches a real preview without painting detail.
    let img = image::DynamicImage::new_rgb8(8, 8);
    encode_preview_fit(&img, PREVIEW_MAX_COLS, PREVIEW_MAX_ROWS)
}

/// True when mime/name looks like something we can try to thumbnail.
pub fn looks_like_image(mime: Option<&str>, name: Option<&str>) -> bool {
    if let Some(m) = mime {
        let m = m.to_ascii_lowercase();
        if m.starts_with("image/") {
            return true;
        }
    }
    if let Some(n) = name {
        let lower = n.to_ascii_lowercase();
        return lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".png")
            || lower.ends_with(".gif")
            || lower.ends_with(".webp")
            || lower.ends_with(".heic")
            || lower.ends_with(".heif")
            || lower.ends_with(".tif")
            || lower.ends_with(".tiff")
            || lower.ends_with(".bmp");
    }
    false
}

/// Decode attachment bytes into a full `DynamicImage` (HEIC via magick).
/// Applies EXIF Orientation when present so phone photos aren't sideways.
pub fn decode_image(
    bytes: &[u8],
    mime: Option<&str>,
    name: Option<&str>,
) -> Result<DynamicImage, String> {
    match image::load_from_memory(bytes) {
        Ok(img) => Ok(apply_exif_orientation(bytes, img)),
        Err(first) => {
            if is_heic_like(mime, name) || looks_heic_magic(bytes) {
                // magick -auto-orient already corrects rotation.
                let converted = convert_via_magick(bytes, "heic")?;
                image::load_from_memory(&converted).map_err(|e| format!("decode after magick: {e}"))
            } else {
                Err(format!("decode image: {first}"))
            }
        }
    }
}

/// EXIF Orientation tag (1–8) → rotate/flip so pixels match how the photo was taken.
fn apply_exif_orientation(bytes: &[u8], img: DynamicImage) -> DynamicImage {
    let orientation = exif_orientation(bytes).unwrap_or(1);
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img, // 1 or unknown
    }
}

fn exif_orientation(bytes: &[u8]) -> Option<u32> {
    let exif = exif::Reader::new()
        .read_from_container(&mut std::io::Cursor::new(bytes))
        .ok()?;
    let field = exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?;
    field.value.get_uint(0)
}

/// Decode a downloaded local file.
pub fn decode_image_path(path: &Path, mime: Option<&str>) -> Result<DynamicImage, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read: {e}"))?;
    let name = path.file_name().and_then(|n| n.to_str());
    decode_image(&bytes, mime, name)
}

fn is_heic_like(mime: Option<&str>, name: Option<&str>) -> bool {
    if let Some(m) = mime {
        let m = m.to_ascii_lowercase();
        if m.contains("heic") || m.contains("heif") {
            return true;
        }
    }
    if let Some(n) = name {
        let n = n.to_ascii_lowercase();
        return n.ends_with(".heic") || n.ends_with(".heif");
    }
    false
}

fn looks_heic_magic(bytes: &[u8]) -> bool {
    if bytes.len() < 12 {
        return false;
    }
    &bytes[4..8] == b"ftyp"
        && (bytes[8..12] == *b"heic"
            || bytes[8..12] == *b"heif"
            || bytes[8..12] == *b"mif1"
            || bytes[8..12] == *b"msf1")
}

fn convert_via_magick(bytes: &[u8], hint_ext: &str) -> Result<Vec<u8>, String> {
    let magick = which_magick().ok_or_else(|| {
        "HEIC needs ImageMagick (`magick`); press o to open externally".to_string()
    })?;
    let dir = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    let input = dir.path().join(format!("in.{hint_ext}"));
    let output = dir.path().join("out.jpg");
    std::fs::write(&input, bytes).map_err(|e| format!("write temp: {e}"))?;
    let status = Command::new(&magick)
        .arg(&input)
        .arg("-auto-orient")
        .arg("-quality")
        .arg("90")
        .arg(&output)
        .status()
        .map_err(|e| format!("magick: {e}"))?;
    if !status.success() {
        return Err("magick failed to convert HEIC".into());
    }
    std::fs::read(&output).map_err(|e| format!("read converted: {e}"))
}

fn which_magick() -> Option<String> {
    for cand in ["magick", "convert"] {
        if Command::new(cand)
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .ok()?
            .success()
        {
            return Some(cand.into());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_jpeg_name() {
        assert!(looks_like_image(None, Some("photo.JPG")));
        assert!(!looks_like_image(None, Some("notes.txt")));
    }

    #[test]
    fn decodes_solid_png() {
        use image::{ImageFormat, RgbImage};
        let mut img = RgbImage::new(4, 4);
        for p in img.pixels_mut() {
            *p = image::Rgb([200, 40, 40]);
        }
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut buf), ImageFormat::Png)
            .unwrap();
        let decoded = decode_image(&buf, Some("image/png"), Some("x.png")).unwrap();
        assert_eq!(decoded.width(), 4);
    }

    #[test]
    fn placeholder_has_rows() {
        let slot = placeholder_preview_slot();
        assert!(!slot.rows.is_empty());
    }
}

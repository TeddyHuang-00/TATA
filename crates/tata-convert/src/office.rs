//! Word, `PowerPoint`, and Excel files → Markdown (via `anytomd`, pure Rust).

use anytomd::{ConversionOptions, convert_bytes};

use crate::{ConvertError, Converted, Image};

/// Embedded images above this total are not extracted (the text still is).
const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
/// Office files larger than this are refused instead of exhausting memory.
const MAX_INPUT_BYTES: usize = 256 * 1024 * 1024;

/// Converts `bytes` of a `.docx`, `.pptx`, or `.xlsx` file. Embedded images
/// are returned as figures named `<stem>_<original name>`.
pub fn convert(bytes: &[u8], extension: &str, stem: &str) -> Result<Converted, ConvertError> {
    let options = ConversionOptions {
        extract_images: true,
        max_total_image_bytes: MAX_IMAGE_BYTES,
        max_input_bytes: MAX_INPUT_BYTES,
        max_uncompressed_zip_bytes: 4 * MAX_INPUT_BYTES,
        ..ConversionOptions::default()
    };
    let result = convert_bytes(bytes, extension, &options)
        .map_err(|e| ConvertError::Invalid(format!("{extension}: {e}")))?;
    let images = result
        .images
        .into_iter()
        .map(|(name, bytes)| Image {
            mime: mime_for(&name).to_owned(),
            name: format!("{stem}_{name}"),
            bytes,
        })
        .collect();
    let warnings = result
        .warnings
        .into_iter()
        .map(|w| match w.location {
            Some(at) => format!("{} ({at})", w.message),
            None => w.message,
        })
        .collect();
    Ok(Converted {
        markdown: result.markdown,
        images,
        warnings,
    })
}

fn mime_for(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("bmp") => "image/bmp",
        Some("tif" | "tiff") => "image/tiff",
        Some("emf") => "image/emf",
        Some("wmf") => "image/wmf",
        Some("svg") => "image/svg+xml",
        _ => "image/png",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        assert!(convert(b"not a zip", "docx", "s").is_err());
    }

    #[test]
    fn image_mime_from_name() {
        assert_eq!(mime_for("image1.JPEG"), "image/jpeg");
        assert_eq!(mime_for("x"), "image/png");
    }
}

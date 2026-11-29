//! Word, PowerPoint, and Excel files → Markdown (via `anytomd`, pure Rust).

use anytomd::{ConversionOptions, convert_bytes};

use crate::{ConvertError, Converted, Image};

/// Embedded images above this total are not extracted (the text still is).
const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
/// Office files larger than this are refused instead of exhausting memory.
const MAX_INPUT_BYTES: usize = 256 * 1024 * 1024;

/// Converts `bytes` of a `.docx`, `.pptx`, or `.xlsx` file. Embedded images
/// are returned as figures named `<stem>_<original name>`.
pub fn convert(bytes: &[u8], extension: &str, stem: &str) -> Result<Converted, ConvertError> {
    // Office Open XML files are ZIP archives. Refusing anything else keeps
    // legacy OLE2 content (an .xls renamed to .xlsx) away from calamine's
    // CFB parser (RUSTSEC-2026-0436) and gives a clear message for fakes.
    if !bytes.starts_with(b"PK\x03\x04") {
        return Err(ConvertError::Invalid(format!(
            "this .{extension} file is not a valid Office document (maybe an old .doc/.xls/.ppt \
             renamed); ask the student to re-save it in the current format"
        )));
    }
    let options = ConversionOptions {
        extract_images: true,
        max_total_image_bytes: MAX_IMAGE_BYTES,
        max_input_bytes: MAX_INPUT_BYTES,
        max_uncompressed_zip_bytes: 4 * MAX_INPUT_BYTES,
        ..ConversionOptions::default()
    };
    // Student files are untrusted: a parser panic must fail this file only.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        convert_bytes(bytes, extension, &options)
    }))
    .map_err(|_| ConvertError::Invalid(format!("{extension}: the file is malformed")))?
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
        assert!(convert(b"PK\x03\x04 truncated", "xlsx", "s").is_err());
    }

    #[test]
    fn legacy_ole2_files_are_refused_before_parsing() {
        let ole2 = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0, 0];
        let err = convert(&ole2, "xlsx", "s").unwrap_err().to_string();
        assert!(err.contains("not a valid Office document"), "{err}");
    }

    #[test]
    fn image_mime_from_name() {
        assert_eq!(mime_for("image1.JPEG"), "image/jpeg");
        assert_eq!(mime_for("x"), "image/png");
    }
}

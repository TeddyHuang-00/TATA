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
    if extension == "xlsx" {
        reject_non_xlsx_workbook(bytes)?;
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

/// ZIP entries (lower-cased, `/`-separated, as calamine looks them up) that
/// make calamine's format sniffing hand the file to its `.xlsb` or `.ods`
/// reader once the `.xlsx` reader gives up.
const FOREIGN_WORKBOOK_PARTS: [&str; 5] = [
    "mimetype",
    "xl/workbook.bin",
    "xl/sharedstrings.bin",
    "xl/styles.bin",
    "xl/_rels/workbook.bin.rels",
];

/// anytomd opens spreadsheets with calamine's `open_workbook_auto_from_rs`,
/// which falls back to the `.xlsb` and `.ods` parsers when `.xlsx` parsing
/// fails. Those parsers can panic or allocate without bound on crafted input
/// (RUSTSEC-2026-0628), so a ZIP carrying their parts is refused up front.
fn reject_non_xlsx_workbook(bytes: &[u8]) -> Result<(), ConvertError> {
    let invalid = |why: &str| {
        ConvertError::Invalid(format!(
            "this .xlsx file {why}; ask the student to re-save it as an Excel Workbook (.xlsx)"
        ))
    };
    let zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|_| invalid("is not a readable ZIP archive"))?;
    // An entry name that cannot be read is treated as foreign (fail closed).
    let foreign = zip.file_names().any(|name| {
        name.map_or(true, |name| {
            let name = name.replace('\\', "/").to_ascii_lowercase();
            FOREIGN_WORKBOOK_PARTS.contains(&name.as_str())
        })
    });
    if foreign {
        return Err(invalid(
            "is really a binary (.xlsb) or OpenDocument (.ods) spreadsheet",
        ));
    }
    Ok(())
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

    fn zip_with(names: &[&str]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for name in names {
            zip.start_file(*name, opts).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn xlsb_and_ods_disguised_as_xlsx_are_refused_before_parsing() {
        for part in ["xl/workbook.bin", "XL\\sharedStrings.bin", "mimetype"] {
            let err = convert(&zip_with(&[part]), "xlsx", "s")
                .unwrap_err()
                .to_string();
            assert!(
                err.contains(".xlsb") && err.contains(".ods"),
                "{part}: {err}"
            );
        }
    }

    #[test]
    fn xlsx_parts_pass_the_workbook_check() {
        let bytes = zip_with(&["xl/workbook.xml", "xl/vbaProject.bin"]);
        assert!(reject_non_xlsx_workbook(&bytes).is_ok());
    }

    #[test]
    fn image_mime_from_name() {
        assert_eq!(mime_for("image1.JPEG"), "image/jpeg");
        assert_eq!(mime_for("x"), "image/png");
    }
}

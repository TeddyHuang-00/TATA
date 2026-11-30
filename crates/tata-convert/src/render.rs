//! Page images for visual evaluation.
//!
//! PDFs render in-process. Word and PowerPoint files are first turned into a
//! PDF by LibreOffice when it is installed; without it, only the images
//! embedded in the document are available.

use std::{
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use pdf_oxide::{
    PdfDocument,
    rendering::{RenderOptions, render_page},
};

use crate::{ConvertError, Format, Image};

/// Pages rendered per document; long reports rarely need more for grading.
pub const MAX_PAGES: usize = 20;
/// Resolution: legible for vision models without huge payloads.
pub const DPI: u32 = 110;
const SOFFICE_TIMEOUT: Duration = Duration::from_secs(120);

/// Renders up to [`MAX_PAGES`] pages of a PDF as PNGs named `<stem>_p<n>.png`.
pub fn render_pdf(bytes: Vec<u8>, stem: &str) -> Result<Vec<Image>, ConvertError> {
    let doc =
        PdfDocument::from_bytes(bytes).map_err(|e| ConvertError::Invalid(format!("PDF: {e}")))?;
    let pages = doc
        .page_count()
        .map_err(|e| ConvertError::Invalid(format!("PDF: {e}")))?;
    let options = RenderOptions::with_dpi(DPI);
    let mut images = Vec::new();
    for page in 0..pages.min(MAX_PAGES) {
        let rendered = render_page(&doc, page, &options)
            .map_err(|e| ConvertError::Invalid(format!("PDF page {}: {e}", page + 1)))?;
        images.push(Image {
            name: format!("{stem}_p{}.png", page + 1),
            mime: "image/png".to_owned(),
            bytes: rendered.data,
        });
    }
    Ok(images)
}

/// Page images for one file, or an empty list for formats without pages
/// (notebook and image figures come from conversion instead).
pub fn page_images(path: &Path) -> Result<Vec<Image>, ConvertError> {
    let stem = path
        .file_stem()
        .map_or_else(|| "file".to_owned(), |s| s.to_string_lossy().into_owned());
    match Format::detect(path) {
        Some(Format::Pdf) => render_pdf(read(path)?, &stem),
        Some(Format::Docx | Format::Pptx) => {
            office_to_pdf(path)?.map_or_else(|| Ok(Vec::new()), |pdf| render_pdf(pdf, &stem))
        }
        _ => Ok(Vec::new()),
    }
}

/// Whether LibreOffice (`soffice`) is available for Office page images.
pub fn office_renderer_available() -> bool {
    Command::new("soffice")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Converts an Office file to PDF with headless LibreOffice. `Ok(None)` when
/// LibreOffice is not installed.
fn office_to_pdf(path: &Path) -> Result<Option<Vec<u8>>, ConvertError> {
    let out = tempfile_dir()?;
    // A private profile keeps parallel conversions from fighting over one.
    let profile = format!(
        "-env:UserInstallation=file://{}",
        out.path().join("profile").display()
    );
    let child = Command::new("soffice")
        .args([&profile, "--headless", "--convert-to", "pdf", "--outdir"])
        .arg(out.path())
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ConvertError::Io {
                path: path.to_owned(),
                source,
            });
        }
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() > SOFFICE_TIMEOUT => {
                let _ = child.kill();
                return Err(ConvertError::Invalid(
                    "LibreOffice took too long to render this file".to_owned(),
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(source) => {
                return Err(ConvertError::Io {
                    path: path.to_owned(),
                    source,
                });
            }
        }
    }
    // LibreOffice names the PDF after the whole file name (`14.8.docx` →
    // `14.8.pdf`), not after the stem Rust would derive.
    let expected = out
        .path()
        .join(path.file_name().unwrap_or_default())
        .with_extension("pdf");
    if let Ok(bytes) = std::fs::read(&expected) {
        return Ok(Some(bytes));
    }
    // Otherwise take whatever single PDF it did write.
    let pdfs: Vec<std::path::PathBuf> = std::fs::read_dir(out.path())
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")))
        .collect();
    match pdfs.len() {
        1 => Ok(Some(read(&pdfs[0])?)),
        _ => Err(ConvertError::Invalid(
            "LibreOffice could not render this file".to_owned(),
        )),
    }
}

fn tempfile_dir() -> Result<tempfile::TempDir, ConvertError> {
    tempfile::tempdir().map_err(|source| ConvertError::Io {
        path: std::env::temp_dir(),
        source,
    })
}

fn read(path: &Path) -> Result<Vec<u8>, ConvertError> {
    std::fs::read(path).map_err(|source| ConvertError::Io {
        path: path.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_paged_formats_have_no_page_images() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ipynb");
        std::fs::write(&path, "{}").unwrap();
        assert_eq!(page_images(&path).unwrap(), vec![]);
    }

    #[test]
    fn dotted_docx_name_renders() {
        // `14.8.docx` makes LibreOffice write `14.8.pdf`; deriving the path
        // from the stem looked for `14.pdf` and failed.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("14.8.docx");
        std::fs::write(&path, include_bytes!("../tests/fixtures/minimal.docx")).unwrap();
        let images = page_images(&path).unwrap();
        if office_renderer_available() {
            assert!(!images.is_empty(), "a dotted name must still render");
            assert_eq!(images[0].name, "14.8_p1.png");
        }
    }

    #[test]
    fn docx_pages_render_or_warn() {
        // Extension-less uploads must render too; LibreOffice detects the
        // format by content.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report");
        std::fs::write(&path, include_bytes!("../tests/fixtures/minimal.docx")).unwrap();
        let images = page_images(&path).unwrap();
        if office_renderer_available() {
            assert!(
                !images.is_empty(),
                "soffice is installed but rendered nothing"
            );
            assert_eq!(images[0].name, "report_p1.png");
            assert!(images[0].bytes.starts_with(b"\x89PNG"));
        } else {
            assert!(images.is_empty(), "no soffice, so only figures remain");
        }
    }
}

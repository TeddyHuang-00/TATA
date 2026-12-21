//! Student submissions → Markdown for grading.
//!
//! [`convert_file`] handles one file; [`convert_submission`] turns a whole
//! student folder (`raw/<student id>/`) into one document, with a heading per
//! file. Figures found along the way (notebook plots, pasted screenshots,
//! image uploads) come back as [`Image`]s for visual evaluation.

pub mod clean;
pub mod discussion;
pub mod html;
pub mod notebook;
pub mod office;
pub mod pdf;
pub mod quiz;
pub mod render;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// Result of converting a file or a submission.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Converted {
    pub markdown: String,
    pub images: Vec<Image>,
    /// Recoverable problems worth showing to the TA.
    pub warnings: Vec<String>,
}

/// An image extracted from a submission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Image {
    /// Unique file name within the submission, e.g. `lab_fig2.png`.
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub enum ConvertError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
    #[error("{0}")]
    Invalid(String),
    #[error("{0} files are not supported")]
    Unsupported(String),
}

/// Kinds of files a submission can contain.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Format {
    Notebook,
    Html,
    /// Markdown or plain text, used as is.
    Text,
    /// Source code, wrapped in a fenced block.
    Code(&'static str),
    /// A submitted website address.
    Link,
    /// A student's discussion entries (`discussion.json`).
    Discussion,
    /// A student's quiz answers (`quiz.json`).
    Quiz,
    Docx,
    Pptx,
    Xlsx,
    Pdf,
    Image(&'static str),
}

impl Format {
    /// Detects the format from the file name.
    pub fn of(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?.to_ascii_lowercase();
        if name == "submission-url.txt" {
            return Some(Self::Link);
        }
        if name == tata_core::quiz::FILE {
            return Some(Self::Quiz);
        }
        if name == tata_core::discussion::FILE {
            return Some(Self::Discussion);
        }
        let ext = name.rsplit_once('.').map(|(_, e)| e)?;
        Some(match ext {
            "ipynb" => Self::Notebook,
            "html" | "htm" => Self::Html,
            "md" | "markdown" | "txt" | "rst" => Self::Text,
            "py" => Self::Code("python"),
            "r" => Self::Code("r"),
            "java" => Self::Code("java"),
            "c" | "h" => Self::Code("c"),
            "cpp" | "cc" | "hpp" => Self::Code("cpp"),
            "js" => Self::Code("javascript"),
            "ts" => Self::Code("typescript"),
            "sql" => Self::Code("sql"),
            "sh" => Self::Code("bash"),
            "json" => Self::Code("json"),
            "csv" => Self::Code("csv"),
            "docx" => Self::Docx,
            "pptx" => Self::Pptx,
            "xlsx" => Self::Xlsx,
            "pdf" => Self::Pdf,
            "png" => Self::Image("image/png"),
            "jpg" | "jpeg" => Self::Image("image/jpeg"),
            "gif" => Self::Image("image/gif"),
            "webp" => Self::Image("image/webp"),
            _ => return None,
        })
    }

    /// Detects the format from the first bytes, for uploads that lost their
    /// extension.
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"%PDF") {
            return Some(Self::Pdf);
        }
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Some(Self::Image("image/png"));
        }
        if bytes.starts_with(b"\xFF\xD8\xFF") {
            return Some(Self::Image("image/jpeg"));
        }
        // Executables whose magic is ASCII would otherwise pass as text.
        if bytes.starts_with(b"MZ") || bytes.starts_with(b"\x7fELF") {
            return None;
        }
        if bytes.starts_with(b"PK\x03\x04") {
            // Office Open XML files are ZIPs; entry names are stored
            // uncompressed in the archive headers.
            if !bytes.windows(19).any(|w| w == b"[Content_Types].xml") {
                return None;
            }
            return if bytes.windows(5).any(|w| w == b"word/") {
                Some(Self::Docx)
            } else if bytes.windows(4).any(|w| w == b"ppt/") {
                Some(Self::Pptx)
            } else if bytes.windows(3).any(|w| w == b"xl/") {
                Some(Self::Xlsx)
            } else {
                None
            };
        }
        let text =
            std::str::from_utf8(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)).ok()?;
        let head = text.trim_start();
        if head.starts_with('{') && head.contains("\"cells\"") {
            return Some(Self::Notebook);
        }
        let lower = head.get(..14).unwrap_or(head).to_ascii_lowercase();
        if lower.starts_with("<!doctype html") || lower.starts_with("<html") {
            return Some(Self::Html);
        }
        // Control characters are the honest sign of binary content.
        text.chars()
            .all(|c| !c.is_control() || c.is_whitespace())
            .then_some(Self::Text)
    }

    /// Detects the format from the file name, falling back to the contents
    /// when the name has no usable extension.
    pub fn detect(path: &Path) -> Option<Self> {
        Self::of(path).or_else(|| Self::sniff(&std::fs::read(path).ok()?))
    }
}

/// Conversion switches (from `[processing]` settings).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Options {
    /// Drop inline base64 images from the Markdown.
    pub remove_base64_images: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            remove_base64_images: true,
        }
    }
}

fn read(path: &Path) -> Result<Vec<u8>, ConvertError> {
    std::fs::read(path).map_err(|source| ConvertError::Io {
        path: path.to_owned(),
        source,
    })
}

/// Text with a lossy fallback for files that are not valid UTF-8.
fn text_of(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

/// Converts one file.
pub fn convert_file(path: &Path, options: Options) -> Result<Converted, ConvertError> {
    let format = if let Some(format) = Format::of(path) {
        format
    } else {
        let bytes = read(path)?;
        Format::sniff(&bytes).ok_or_else(|| {
            ConvertError::Unsupported(path.extension().map_or_else(
                || "extension-less".to_owned(),
                |e| format!(".{}", e.to_string_lossy()),
            ))
        })?
    };
    let stem = path
        .file_stem()
        .map_or_else(|| "file".to_owned(), |s| s.to_string_lossy().into_owned());
    let mut converted = match format {
        Format::Notebook => {
            let bytes = read(path)?;
            match notebook::convert(&bytes, &stem) {
                Ok(converted) => converted,
                // Students sometimes rename a script to .ipynb; grade it as
                // code.
                Err(_) if !text_of(&bytes).trim_start().starts_with('{') => Converted {
                    markdown: fenced("python", &text_of(&bytes)),
                    images: Vec::new(),
                    warnings: vec![
                        "not a real notebook (plain text named .ipynb); read as code".to_owned(),
                    ],
                },
                Err(err) => return Err(err),
            }
        }
        Format::Html => Converted {
            markdown: html::to_markdown(&text_of(&read(path)?)),
            ..Converted::default()
        },
        Format::Text => Converted {
            markdown: text_of(&read(path)?),
            ..Converted::default()
        },
        Format::Code(lang) => Converted {
            markdown: fenced(lang, &text_of(&read(path)?)),
            ..Converted::default()
        },
        Format::Link => {
            let url = text_of(&read(path)?);
            Converted {
                markdown: format!("Submitted website: <{}>", url.trim()),
                ..Converted::default()
            }
        }
        Format::Discussion => Converted {
            markdown: discussion::convert(&text_of(&read(path)?))?,
            ..Converted::default()
        },
        Format::Quiz => Converted {
            markdown: quiz::convert(&text_of(&read(path)?))?,
            ..Converted::default()
        },
        Format::Image(mime) => Converted {
            markdown: notebook::figure_marker(1),
            images: vec![Image {
                name: path
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                mime: mime.to_owned(),
                bytes: read(path)?,
            }],
            warnings: Vec::new(),
        },
        Format::Docx => office::convert(&read(path)?, "docx", &stem)?,
        Format::Pptx => office::convert(&read(path)?, "pptx", &stem)?,
        Format::Xlsx => office::convert(&read(path)?, "xlsx", &stem)?,
        Format::Pdf => pdf::convert(read(path)?)?,
    };
    if options.remove_base64_images {
        converted.markdown = clean::remove_base64_images(&converted.markdown);
    }
    converted.markdown = clean::tidy(&converted.markdown);
    Ok(converted)
}

fn fenced(lang: &str, body: &str) -> String {
    let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let ticks = "`".repeat(longest.max(2) + 1);
    format!("{ticks}{lang}\n{}\n{ticks}", body.trim_end())
}

/// Fewer visible characters than this means there is nothing to grade.
const MIN_GRADABLE_CHARS: usize = 4;

/// A conversion-failure stub written by [`convert_submission`].
fn is_stub(line: &str) -> bool {
    let line = line.trim();
    line.starts_with("*[") && line.ends_with("]*") && line.contains("could not be converted")
}

/// A fence line (delimiter or its info string, e.g. ` ```python `) has no
/// content of its own; an empty fenced block is therefore empty.
fn is_fence(line: &str) -> bool {
    let line = line.trim();
    line.starts_with("```") && !line[3..].contains("```")
}

/// Why `markdown` cannot be graded, if it cannot: every file failed to
/// convert (leaving only stubs) or the text is empty.
pub fn ungradable(markdown: &str) -> Option<String> {
    let stub = markdown.lines().find(|line| is_stub(line)).map(str::trim);
    let chars = markdown
        .lines()
        .filter(|line| {
            !line.trim_start().starts_with("## ")
                && !is_stub(line)
                && !is_fence(line)
                && !notebook::is_figure_marker(line)
        })
        .flat_map(str::chars)
        .filter(|c| c.is_alphanumeric())
        .count();
    if chars >= MIN_GRADABLE_CHARS {
        return None;
    }
    Some(stub.map_or_else(
        || "the converted document is empty; check the submission file".to_owned(),
        |stub| {
            format!(
                "conversion produced no usable text ({stub}); fix the submission file and \
                 rerun convert"
            )
        },
    ))
}

/// Converts every supported file in a student's folder into one document.
///
/// Files are ordered by name (the text entry first); each gets a
/// `## <file name>` heading when there is more than one. Unsupported or broken
/// files are noted in the document and in `warnings` instead of failing the
/// whole submission. Figure markers are renumbered across files.
pub fn convert_submission(dir: &Path, options: Options) -> Result<Converted, ConvertError> {
    let files = submission_files(dir)?;

    let multiple = files.len() > 1;
    let mut out = Converted::default();
    let mut sections = Vec::new();
    for path in &files {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let body = match convert_file(path, options) {
            Ok(mut converted) => {
                let offset = out.images.len();
                if offset > 0 {
                    converted.markdown =
                        renumber_figures(&converted.markdown, converted.images.len(), offset);
                }
                out.images.append(&mut converted.images);
                out.warnings.extend(
                    converted
                        .warnings
                        .into_iter()
                        .map(|w| format!("{name}: {w}")),
                );
                converted.markdown
            }
            Err(err) => {
                out.warnings.push(format!("{name}: {err}"));
                format!("*[{name} could not be converted: {err}]*")
            }
        };
        if multiple && !matches!(Format::of(path), Some(Format::Discussion | Format::Quiz)) {
            sections.push(format!("## {name}\n\n{body}"));
        } else {
            sections.push(body);
        }
    }
    out.markdown = sections.join("\n\n");
    Ok(out)
}

/// A student's files in the order [`convert_submission`] reads them (the
/// text entry first, then by name).
pub fn submission_files(dir: &Path) -> Result<Vec<PathBuf>, ConvertError> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .map_err(|source| ConvertError::Io {
            path: dir.to_owned(),
            source,
        })?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort_by_key(|p| {
        let name = p
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let first = name.starts_with("submission")
            || name == tata_core::discussion::FILE
            || name == tata_core::quiz::FILE;
        (!first, name.to_lowercase())
    });
    Ok(files)
}

/// Where each figure marker's image was saved: figure number → file in
/// `images_dir` (the folder the convert stage writes [`Image`]s to). Works
/// from the file names alone, so earlier conversions resolve too.
pub fn figure_files(raw_dir: &Path, images_dir: &Path) -> BTreeMap<usize, PathBuf> {
    let mut found = BTreeMap::new();
    let Ok(files) = submission_files(raw_dir) else {
        return found;
    };
    let saved: Vec<String> = std::fs::read_dir(images_dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let stems: Vec<String> = files
        .iter()
        .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .collect();
    let mut offset = 0;
    for path in &files {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let stem = path
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        match Format::detect(path) {
            Some(Format::Image(_)) => {
                if saved.contains(&name) {
                    found.insert(offset + 1, images_dir.join(&name));
                }
                offset += 1;
            }
            Some(Format::Notebook) => {
                let prefix = format!("{stem}_fig");
                let mut count = 0;
                for file in &saved {
                    let Some(n) = file
                        .strip_prefix(&prefix)
                        .and_then(|rest| rest.split_once('.'))
                        .and_then(|(n, _)| n.parse::<usize>().ok())
                    else {
                        continue;
                    };
                    count = count.max(n);
                    found.insert(offset + n, images_dir.join(file));
                }
                offset += count;
            }
            Some(Format::Docx | Format::Pptx | Format::Xlsx) => {
                // Embedded images carry no marker but count toward the
                // numbering. A longer stem's files ("lab_1_…" next to
                // "lab") are not this file's.
                let prefix = format!("{stem}_");
                offset += saved
                    .iter()
                    .filter(|f| f.starts_with(&prefix))
                    .filter(|f| {
                        !stems
                            .iter()
                            .any(|o| o.len() > stem.len() && f.starts_with(&format!("{o}_")))
                    })
                    .filter(|f| !is_page_render(f, &stem))
                    .count();
            }
            _ => {}
        }
    }
    found
}

/// `<stem>_p<n>.png`: a page rendered for visual grading.
pub fn is_page_render(file: &str, stem: &str) -> bool {
    file.strip_prefix(stem)
        .and_then(|r| r.strip_prefix("_p"))
        .and_then(|r| r.strip_suffix(".png"))
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// Shifts figure numbers `1..=count` in `markdown` by `offset`.
fn renumber_figures(markdown: &str, count: usize, offset: usize) -> String {
    let mut text = markdown.to_owned();
    // Highest first so "figure 1" does not clobber the freshly written "figure
    // 11".
    for n in (1..=count).rev() {
        text = text.replace(
            &notebook::figure_marker(n),
            &notebook::figure_marker(n + offset),
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn formats_are_detected_by_name() {
        assert_eq!(
            Format::of(Path::new("a/Lab 1.IPYNB")),
            Some(Format::Notebook)
        );
        assert_eq!(
            Format::of(Path::new("submission-url.txt")),
            Some(Format::Link)
        );
        assert_eq!(Format::of(Path::new("x.py")), Some(Format::Code("python")));
        assert_eq!(Format::of(Path::new("README")), None);
        assert_eq!(Format::of(Path::new("x.exe")), None);
    }

    #[test]
    fn formats_are_sniffed_from_content() {
        assert_eq!(Format::sniff(b"%PDF-1.7"), Some(Format::Pdf));
        assert_eq!(
            Format::sniff(b"<!DOCTYPE html><p>x</p>"),
            Some(Format::Html)
        );
        assert_eq!(Format::sniff(b"{\"cells\":[]}"), Some(Format::Notebook));
        assert_eq!(Format::sniff(b"# Notes\n"), Some(Format::Text));
        assert_eq!(
            Format::sniff(include_bytes!("../tests/fixtures/minimal.docx")),
            Some(Format::Docx)
        );
        assert_eq!(Format::sniff(&[0x00, 0xff]), None);
        assert_eq!(Format::sniff(b"MZ"), None);
        assert_eq!(
            Format::sniff(b"\x89PNG\r\n\x1a\nmore"),
            Some(Format::Image("image/png"))
        );
        assert_eq!(
            Format::sniff(b"\xFF\xD8\xFF\xE0more"),
            Some(Format::Image("image/jpeg"))
        );
    }

    #[test]
    fn extensionless_image_and_text_are_read_by_content() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("390029");
        std::fs::write(&image, b"\x89PNG\r\n\x1a\nmore").unwrap();
        let out = convert_file(&image, Options::default()).unwrap();
        assert_eq!(out.images.len(), 1);
        assert_eq!(out.images[0].mime, "image/png");

        // An unknown extension over valid text converts as text.
        let text = dir.path().join("notes.exe");
        std::fs::write(&text, "plain words\n").unwrap();
        assert_eq!(
            convert_file(&text, Options::default()).unwrap().markdown,
            "plain words"
        );
    }

    #[test]
    fn empty_code_and_notebooks_are_ungradable() {
        let dir = tempfile::tempdir().unwrap();
        let code = dir.path().join("empty.py");
        std::fs::write(&code, "").unwrap();
        let out = convert_file(&code, Options::default()).unwrap();
        assert!(ungradable(&out.markdown).is_some(), "{:?}", out.markdown);

        let notebook = dir.path().join("empty.ipynb");
        std::fs::write(
            &notebook,
            r#"{"cells":[],"metadata":{},"nbformat":4,"nbformat_minor":5}"#,
        )
        .unwrap();
        let out = convert_file(&notebook, Options::default()).unwrap();
        assert!(ungradable(&out.markdown).is_some(), "{:?}", out.markdown);
    }

    #[test]
    fn extensionless_notebook_converts_by_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("390028");
        std::fs::write(
            &path,
            r##"{"cells":[
                {"cell_type":"markdown","metadata":{},"source":["# Lab"]},
                {"cell_type":"code","metadata":{},"source":["print(42)"],"outputs":[],"execution_count":1}
            ],"metadata":{},"nbformat":4,"nbformat_minor":5}"##,
        )
        .unwrap();
        let out = convert_file(&path, Options::default()).unwrap();
        assert!(out.markdown.contains("# Lab"), "{}", out.markdown);
        assert!(out.markdown.contains("print(42)"), "{}", out.markdown);
    }

    #[test]
    fn stubs_and_empty_documents_are_ungradable() {
        for text in [
            "*[lab.ipynb could not be converted: extension-less files are not supported]*",
            "## a.docx\n\n*[a.docx could not be converted: .exe files are not supported]*",
            " \n\t\n",
        ] {
            assert!(ungradable(text).is_some(), "{text:?}");
        }
        assert!(ungradable("# Lab\n\nsome real text").is_none());
        // An image-only document is only a figure marker, so it is refused
        // rather than graded with no images to look at.
        assert!(ungradable(&notebook::figure_marker(1)).is_some());
        assert!(ungradable(&notebook::figure_marker(12)).is_some());
        assert!(
            ungradable(&format!(
                "{}\n\nthe answer is in the figure",
                notebook::figure_marker(2)
            ))
            .is_none()
        );
        // The predicate must accept whatever the generator writes.
        assert!(notebook::is_figure_marker(&notebook::figure_marker(1)));
        assert!(notebook::is_figure_marker(&notebook::figure_marker(42)));
        assert!(!notebook::is_figure_marker("the answer is here"));
        // One broken file next to real work is still graded.
        assert!(
            ungradable(
                "## a.md\n\nthe answer is here\n\n## b.md\n\n\
                 *[b.md could not be converted: .exe files are not supported]*"
            )
            .is_none()
        );
    }

    #[test]
    fn submission_folder_becomes_one_document() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("submission.html"), "<p>See attached.</p>").unwrap();
        std::fs::write(dir.path().join("b.py"), "print(1)\n").unwrap();
        std::fs::write(dir.path().join("a.png"), [0x89, b'P', b'N', b'G']).unwrap();
        std::fs::write(dir.path().join("notes.exe"), [0x00, 0xff]).unwrap();
        let out = convert_submission(dir.path(), Options::default()).unwrap();
        assert_eq!(
            out.markdown,
            format!(
                "## submission.html\n\nSee attached.\n\n## a.png\n\n{}\n\n\
                 ## b.py\n\n```python\nprint(1)\n```\n\n\
                 ## notes.exe\n\n*[notes.exe could not be converted: .exe files are not supported]*",
                notebook::figure_marker(1)
            )
        );
        assert_eq!(out.images.len(), 1);
        assert_eq!(out.warnings.len(), 1);
    }

    #[test]
    fn single_file_has_no_heading_and_figures_renumber_across_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("only.md"), "# Title\n\n\n\nbody").unwrap();
        let out = convert_submission(dir.path(), Options::default()).unwrap();
        assert_eq!(out.markdown, "# Title\n\nbody");

        assert_eq!(
            renumber_figures(
                &format!(
                    "{} {}",
                    notebook::figure_marker(1),
                    notebook::figure_marker(2)
                ),
                2,
                10
            ),
            format!(
                "{} {}",
                notebook::figure_marker(11),
                notebook::figure_marker(12)
            )
        );
    }

    #[test]
    fn script_renamed_to_ipynb_is_read_as_code() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lab.ipynb");
        std::fs::write(&path, "print('Hello AI')\n").unwrap();
        let out = convert_file(&path, Options::default()).unwrap();
        assert_eq!(out.markdown, "```python\nprint('Hello AI')\n```");
        assert_eq!(out.warnings.len(), 1);
        std::fs::write(&path, "{broken").unwrap();
        assert!(convert_file(&path, Options::default()).is_err());
    }

    #[test]
    fn link_and_bom_text() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("submission-url.txt");
        std::fs::write(&link, "https://colab.research.google.com/x\n").unwrap();
        assert_eq!(
            convert_file(&link, Options::default()).unwrap().markdown,
            "Submitted website: <https://colab.research.google.com/x>"
        );
        let bom = dir.path().join("a.txt");
        std::fs::write(&bom, b"\xEF\xBB\xBFhello").unwrap();
        assert_eq!(
            convert_file(&bom, Options::default()).unwrap().markdown,
            "hello"
        );
    }

    #[test]
    fn figures_map_back_to_saved_images() {
        let root = tempfile::tempdir().unwrap();
        let (raw, images) = (root.path().join("raw"), root.path().join("img"));
        std::fs::create_dir_all(&raw).unwrap();
        std::fs::create_dir_all(&images).unwrap();
        for file in ["lab.ipynb", "lab_1.ipynb", "photo.png"] {
            std::fs::write(raw.join(file), b"").unwrap();
        }
        for file in [
            "lab_fig1.png",
            "lab_fig2.webp",
            "lab_1_fig1.png",
            "photo.png",
            "lab_p1.png",
        ] {
            std::fs::write(images.join(file), b"").unwrap();
        }
        let found = figure_files(&raw, &images);
        let names: Vec<_> = found
            .iter()
            .map(|(n, p)| (*n, p.file_name().unwrap().to_str().unwrap()))
            .collect();
        assert_eq!(
            names,
            [
                (1, "lab_fig1.png"),
                (2, "lab_fig2.webp"),
                (3, "lab_1_fig1.png"),
                (4, "photo.png")
            ]
        );
        assert!(is_page_render("lab_p12.png", "lab"));
        assert!(!is_page_render("lab_photo.png", "lab"));
    }

    #[test]
    fn markdown_splits_at_figures() {
        let text = format!(
            "intro\n{}\nmiddle {} end",
            notebook::figure_marker(1),
            notebook::figure_marker(12)
        );
        assert_eq!(
            notebook::split_figures(&text),
            [
                notebook::Piece::Text("intro\n"),
                notebook::Piece::Figure(1),
                notebook::Piece::Text("\nmiddle "),
                notebook::Piece::Figure(12),
                notebook::Piece::Text(" end"),
            ]
        );
    }
}

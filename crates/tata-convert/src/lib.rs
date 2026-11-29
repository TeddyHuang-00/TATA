//! Student submissions → Markdown for grading.
//!
//! [`convert_file`] handles one file; [`convert_submission`] turns a whole
//! student folder (`raw/<student id>/`) into one document, with a heading per
//! file. Figures found along the way (notebook plots, pasted screenshots,
//! image uploads) come back as [`Image`]s for visual evaluation.

pub mod clean;
pub mod html;
pub mod notebook;
pub mod office;
pub mod pdf;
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
    let format = Format::of(path).ok_or_else(|| {
        ConvertError::Unsupported(path.extension().map_or_else(
            || "extension-less".to_owned(),
            |e| format!(".{}", e.to_string_lossy()),
        ))
    })?;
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
        if multiple {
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
        (!name.starts_with("submission"), name.to_lowercase())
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
        match Format::of(path) {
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
    fn submission_folder_becomes_one_document() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("submission.html"), "<p>See attached.</p>").unwrap();
        std::fs::write(dir.path().join("b.py"), "print(1)\n").unwrap();
        std::fs::write(dir.path().join("a.png"), [0x89, b'P', b'N', b'G']).unwrap();
        std::fs::write(dir.path().join("notes.exe"), "x").unwrap();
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

//! PDF → Markdown (via `pdf_oxide`, pure Rust).
//!
//! Pages without a text layer (scans, photos of handwriting) produce a
//! warning instead of silent emptiness; with visual evaluation on, their
//! rendered pages reach a vision model instead.

use pdf_oxide::{PdfDocument, converters::ConversionOptions};

use crate::{ConvertError, Converted};

/// Pages with fewer visible characters than this count as having no text.
const MIN_PAGE_CHARS: usize = 20;

/// Converts PDF bytes. Pages are separated by horizontal rules.
pub fn convert(bytes: Vec<u8>) -> Result<Converted, ConvertError> {
    let doc =
        PdfDocument::from_bytes(bytes).map_err(|e| ConvertError::Invalid(format!("PDF: {e}")))?;
    let pages = doc
        .page_count()
        .map_err(|e| ConvertError::Invalid(format!("PDF: {e}")))?;
    let options = ConversionOptions::default();
    let mut sections = Vec::with_capacity(pages);
    let mut textless = Vec::new();
    let mut warnings = Vec::new();
    for page in 0..pages {
        match doc.to_markdown(page, &options) {
            Ok(markdown) => {
                let visible = markdown.chars().filter(|c| c.is_alphanumeric()).count();
                if visible < MIN_PAGE_CHARS {
                    textless.push(page + 1);
                }
                sections.push(reflow(markdown.trim()));
            }
            Err(e) => {
                warnings.push(format!("page {}: {e}", page + 1));
                sections.push(format!("*[page {} could not be read]*", page + 1));
            }
        }
    }
    if !textless.is_empty() {
        warnings.push(format!(
            "{} of {pages} page(s) have little or no text (scanned?): {}. \
             Turn on visual evaluation to grade them from images.",
            textless.len(),
            textless
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let markdown = sections
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n---\n\n");
    Ok(Converted {
        markdown,
        images: Vec::new(),
        warnings,
    })
}

/// Repairs paragraphs split at PDF line wraps: a blank line between a line
/// ending mid-sentence and one starting in lowercase is joined with a space.
/// Runs of spaces collapse to one (outside fenced code).
fn reflow(markdown: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut blank_pending = false;
    let mut in_code = false;
    for line in markdown.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
        }
        if line.trim().is_empty() {
            blank_pending = true;
            continue;
        }
        let line = if in_code {
            line.to_owned()
        } else {
            line.split(' ')
                .filter(|w| !w.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let joins = !in_code
            && line.starts_with(|c: char| c.is_lowercase())
            && out.last().is_some_and(|prev| {
                prev.ends_with(|c: char| c.is_alphanumeric() || c == ',')
                    && !prev.starts_with(['#', '|', '-', '*'])
            });
        match out.last_mut() {
            Some(prev) if joins => {
                prev.push(' ');
                prev.push_str(&line);
            }
            _ => {
                if blank_pending && !out.is_empty() {
                    out.push(String::new());
                }
                out.push(line);
            }
        }
        blank_pending = false;
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn reflow_joins_wrapped_paragraphs_only() {
        let text = "Many people have learned to\n\nidentify  fraud.\n\nNext paragraph.\n\n\
                    ## Heading\n\nlower after heading\n\n```\na  =  1\n```";
        assert_eq!(
            reflow(text),
            "Many people have learned to identify fraud.\n\nNext paragraph.\n\n## Heading\n\n\
             lower after heading\n\n```\na  =  1\n```"
        );
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        assert!(convert(b"not a pdf".to_vec()).is_err());
    }
}

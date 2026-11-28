//! Final clean-up applied to every converted document.

use std::sync::LazyLock;

use regex::Regex;

static MD_DATA_IMAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"!\[[^\]]*\]\(\s*data:image/[^;]+;base64,[^)]+\)").expect("valid regex")
});
static HTML_DATA_IMAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)<img\b[^>]*\bsrc\s*=\s*["']?data:[^"'\s>]*["']?[^>]*>"#).expect("valid regex")
});
/// A bare data URI alone on its line (PDF converters emit these).
static BARE_DATA_URI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*data:image/[\w.+-]+;base64,[A-Za-z0-9+/]{100,}={0,2}[ \t]*\r?$")
        .expect("valid regex")
});
static BLANK_RUNS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\n[ \t]*\n(?:[ \t]*\n)+").expect("valid regex"));

/// Removes embedded base64 images. One such blob (hundreds of KB) in a
/// grading prompt makes models waste their output budget and return nothing.
pub fn remove_base64_images(text: &str) -> String {
    let text = MD_DATA_IMAGE.replace_all(text, "");
    let text = HTML_DATA_IMAGE.replace_all(&text, "");
    BARE_DATA_URI.replace_all(&text, "").into_owned()
}

/// Collapses runs of blank lines and trims trailing whitespace.
pub fn tidy(text: &str) -> String {
    let trimmed_lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let joined = trimmed_lines.join("\n");
    BLANK_RUNS.replace_all(&joined, "\n\n").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_images_in_all_three_forms_are_removed() {
        let blob = "A".repeat(120);
        let text = format!(
            "a ![x](data:image/png;base64,{blob}) b\n<img alt=y src=\"data:image/png;base64,{blob}\">\n\
             data:image/png;base64,{blob}\nkeep img = \"data:image/png;base64,AAAA\""
        );
        let cleaned = remove_base64_images(&text);
        assert_eq!(
            cleaned,
            "a  b\n\n\nkeep img = \"data:image/png;base64,AAAA\""
        );
    }

    #[test]
    fn tidy_collapses_blank_runs() {
        assert_eq!(tidy("a  \n\n\n\n b\n\n"), "a\n\n b");
    }
}

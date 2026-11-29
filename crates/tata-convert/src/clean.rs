//! Final clean-up applied to every converted document.

use lazy_regex::{Regex, regex};

fn md_data_image() -> &'static Regex {
    regex!(r"!\[[^\]]*\]\(\s*data:image/[^;]+;base64,[^)]+\)")
}
fn html_data_image() -> &'static Regex {
    regex!(r#"(?i)<img\b[^>]*\bsrc\s*=\s*["']?data:[^"'\s>]*["']?[^>]*>"#)
}
/// A bare data URI alone on its line (PDF converters emit these).
fn bare_data_uri() -> &'static Regex {
    regex!(r"(?m)^[ \t]*data:image/[\w.+-]+;base64,[A-Za-z0-9+/]{100,}={0,2}[ \t]*\r?$")
}
fn blank_runs() -> &'static Regex {
    regex!(r"\n[ \t]*\n(?:[ \t]*\n)+")
}

/// Removes embedded base64 images. One such blob (hundreds of KB) in a
/// grading prompt makes models waste their output budget and return nothing.
pub fn remove_base64_images(text: &str) -> String {
    let text = md_data_image().replace_all(text, "");
    let text = html_data_image().replace_all(&text, "");
    bare_data_uri().replace_all(&text, "").into_owned()
}

/// Collapses runs of blank lines and trims trailing whitespace.
pub fn tidy(text: &str) -> String {
    let trimmed_lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let joined = trimmed_lines.join("\n");
    blank_runs().replace_all(&joined, "\n\n").trim().to_owned()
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

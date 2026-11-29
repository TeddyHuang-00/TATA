//! HTML (Canvas text entries, notebook HTML outputs) → Markdown.

use std::sync::LazyLock;

use htmd::HtmlToMarkdown;
use lazy_regex::{Captures, Regex, regex};
use scraper::{Html, Selector};

/// Tags whose content is never useful to a grader.
const SKIPPED: &[&str] = &[
    "script", "style", "svg", "button", "noscript", "iframe", "head", "link", "meta",
];

static CONVERTER: LazyLock<HtmlToMarkdown> = LazyLock::new(|| {
    HtmlToMarkdown::builder()
        .skip_tags(SKIPPED.to_vec())
        .build()
});

fn table_tag() -> &'static Regex {
    regex!(r"(?is)<table\b.*?</table\s*>")
}
#[expect(clippy::expect_used, reason = "a constant selector")]
static ROW: LazyLock<Selector> = LazyLock::new(|| Selector::parse("tr").expect("valid selector"));
#[expect(clippy::expect_used, reason = "a constant selector")]
static CELL: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("th, td").expect("valid selector"));

/// Converts an HTML fragment or document. Malformed HTML is handled
/// leniently; if conversion fails outright the text with tags stripped is
/// returned instead.
pub fn to_markdown(html: &str) -> String {
    // Tables are converted separately: htmd drops row-header cells (pandas'
    // index column), which shifts every value under the wrong heading.
    let (html, tables) = extract_tables(html);
    let mut markdown = CONVERTER
        .convert(&html)
        .unwrap_or_else(|_| strip_tags(&html));
    for (i, table) in tables.iter().enumerate() {
        markdown = markdown.replace(&placeholder(i), table);
    }
    crate::clean::tidy(&markdown)
}

fn placeholder(i: usize) -> String {
    format!("TATATABLEPLACEHOLDER{i}X")
}

/// Replaces each `<table>` with a placeholder paragraph and returns the
/// tables rendered as Markdown.
fn extract_tables(html: &str) -> (String, Vec<String>) {
    let mut tables = Vec::new();
    let replaced = table_tag().replace_all(html, |caps: &Captures<'_>| {
        let i = tables.len();
        tables.push(table_to_markdown(&caps[0]));
        format!("<p>{}</p>", placeholder(i))
    });
    (replaced.into_owned(), tables)
}

/// Renders an HTML table as a Markdown pipe table: the first row is the
/// header, ragged rows are padded, pipes inside cells are escaped.
pub fn table_to_markdown(table_html: &str) -> String {
    let fragment = Html::parse_fragment(table_html);
    let rows: Vec<Vec<String>> = fragment
        .select(&ROW)
        .map(|row| {
            row.select(&CELL)
                .map(|cell| {
                    let text = cell.text().collect::<Vec<_>>().join(" ");
                    text.split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .replace('|', "\\|")
                })
                .collect::<Vec<_>>()
        })
        .filter(|cells| !cells.is_empty())
        .collect();
    let Some(width) = rows.iter().map(Vec::len).max() else {
        return String::new();
    };
    let line = |cells: &[String]| {
        let mut padded: Vec<&str> = cells.iter().map(String::as_str).collect();
        padded.resize(width, "");
        format!("| {} |", padded.join(" | "))
    };
    let mut out = vec![line(&rows[0]), format!("|{}", " --- |".repeat(width))];
    out.extend(rows[1..].iter().map(|r| line(r)));
    out.join("\n")
}

fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn canvas_text_entry() {
        let md = to_markdown(
            "<p>My <strong>answer</strong>:</p><ul><li>one</li><li>two</li></ul>\
             <style>p{}</style><script>x()</script>",
        );
        assert_eq!(md, "My **answer**:\n\n*   one\n*   two");
    }

    #[test]
    fn simple_table() {
        let md = to_markdown(
            "<table><tr><th>a</th><th>b</th></tr><tr><td>1</td><td>2</td></tr></table>",
        );
        assert_eq!(md, "| a | b |\n| --- | --- |\n| 1 | 2 |");
    }

    #[test]
    fn dataframe_index_column_is_kept() {
        let html = "<table class=\"dataframe\"><thead><tr><th></th><th>bill_length_mm</th></tr>\
                    </thead><tbody><tr><th>0</th><td>39.1</td></tr><tr><th>1</th><td>a|b</td>\
                    </tr></tbody></table>";
        assert_eq!(
            to_markdown(&format!("<p>before</p>{html}<p>after</p>")),
            "before\n\n|  | bill_length_mm |\n| --- | --- |\n| 0 | 39.1 |\n| 1 | a\\|b |\n\nafter"
        );
    }
}

//! Jupyter notebooks → Markdown, straight from the `.ipynb` JSON.
//!
//! Each cell becomes Markdown the grader can read: Markdown cells verbatim,
//! code cells as fenced blocks, outputs as fenced text. Plain-text output
//! representations are preferred over HTML (except tables, which become
//! Markdown tables), and DataFrame widgets, Colab buttons, and scripts are
//! dropped. Figures (plot outputs and
//! screenshots pasted into Markdown cells) are replaced by a short marker and
//! returned separately for visual evaluation.

use base64::Engine as _;
use lazy_regex::{Regex, regex};
use serde::Deserialize;
use serde_json::Value;

use crate::{ConvertError, Converted, Image};

/// Longest output kept per cell output; the rest is summarized.
pub const MAX_OUTPUT_CHARS: usize = 6_000;

#[derive(Deserialize)]
struct Notebook {
    #[serde(default)]
    cells: Vec<Cell>,
    #[serde(default)]
    metadata: Value,
}

#[derive(Deserialize)]
struct Cell {
    #[serde(rename = "cell_type")]
    kind: String,
    #[serde(default)]
    source: MultiLine,
    #[serde(default)]
    outputs: Vec<Output>,
    #[serde(default)]
    attachments: Option<serde_json::Map<String, Value>>,
}

#[derive(Deserialize)]
#[serde(tag = "output_type", rename_all = "snake_case")]
enum Output {
    Stream {
        #[serde(default)]
        text: MultiLine,
    },
    ExecuteResult {
        #[serde(default)]
        data: serde_json::Map<String, Value>,
    },
    DisplayData {
        #[serde(default)]
        data: serde_json::Map<String, Value>,
    },
    Error {
        #[serde(default)]
        ename: String,
        #[serde(default)]
        evalue: String,
        #[serde(default)]
        traceback: Vec<String>,
    },
    #[serde(other)]
    Unknown,
}

/// nbformat stores text either as one string or as a list of lines.
#[derive(Default, Deserialize)]
#[serde(untagged)]
enum MultiLine {
    #[default]
    Empty,
    One(String),
    Lines(Vec<String>),
}

impl MultiLine {
    fn text(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::One(s) => s.clone(),
            Self::Lines(lines) => lines.concat(),
        }
    }
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(Value::as_str).collect(),
        _ => String::new(),
    }
}

/// Marker left where a figure was; the image itself goes to
/// `Converted::images`.
pub fn figure_marker(n: usize) -> String {
    format!("*[figure {n} — see the submission's images]*")
}

/// A converted document cut at its figure markers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Piece<'a> {
    Text(&'a str),
    /// Figure number, as in [`figure_marker`].
    Figure(usize),
}

/// Splits `markdown` at every [`figure_marker`].
pub fn split_figures(markdown: &str) -> Vec<Piece<'_>> {
    let mut pieces = Vec::new();
    let mut at = 0;
    for caps in
        regex!(r"\*\[figure (\d+) — see the submission's images\]\*").captures_iter(markdown)
    {
        let (Some(whole), Some(n)) = (caps.get(0), caps.get(1)) else {
            continue;
        };
        let Ok(n) = n.as_str().parse() else { continue };
        if whole.start() > at {
            pieces.push(Piece::Text(&markdown[at..whole.start()]));
        }
        pieces.push(Piece::Figure(n));
        at = whole.end();
    }
    if at < markdown.len() {
        pieces.push(Piece::Text(&markdown[at..]));
    }
    pieces
}

/// True when `line` holds nothing but one [`figure_marker`], which carries no
/// gradeable content of its own.
pub(crate) fn is_figure_marker(line: &str) -> bool {
    matches!(split_figures(line.trim()).as_slice(), [Piece::Figure(_)])
}

fn md_data_uri() -> &'static Regex {
    regex!(r"!\[[^\]\n]*\]\(\s*data:image/(?P<mime>[\w.+-]+);base64,(?P<payload>[^)\s]+?)\s*\)")
}
fn html_data_uri() -> &'static Regex {
    regex!(
        r#"(?i)<img\b[^>]*\bsrc\s*=\s*["']?data:image/(?P<mime>[\w.+-]+);base64,(?P<payload>[^"'\s>]+)["']?[^>]*>"#
    )
}
fn md_attachment() -> &'static Regex {
    regex!(r"!\[[^\]\n]*\]\(\s*attachment:(?P<name>[^)\s]+)\s*\)")
}
fn ansi() -> &'static Regex {
    regex!(r"\x1b\[[0-9;?]*[ -/]*[@-~]")
}

struct Builder {
    markdown: String,
    images: Vec<Image>,
    warnings: Vec<String>,
    stem: String,
}

impl Builder {
    fn add_image(&mut self, mime: &str, payload: &str) -> String {
        let n = self.images.len() + 1;
        let cleaned: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(cleaned.as_bytes()) else {
            self.warnings
                .push(format!("figure {n} has invalid image data and was skipped"));
            return "*[figure with unreadable image data]*".to_owned();
        };
        let ext = mime_extension(mime);
        self.images.push(Image {
            name: format!("{}_fig{n}.{ext}", self.stem),
            mime: format!("image/{}", mime.trim_start_matches("image/")),
            bytes,
        });
        figure_marker(n)
    }
}

fn mime_extension(mime: &str) -> &'static str {
    match mime.trim_start_matches("image/") {
        "jpeg" | "jpg" => "jpg",
        "gif" => "gif",
        "svg+xml" => "svg",
        "webp" => "webp",
        _ => "png",
    }
}

/// Converts notebook JSON. `stem` names extracted figures (`<stem>_fig1.png`).
pub fn convert(json: &[u8], stem: &str) -> Result<Converted, ConvertError> {
    let notebook: Notebook = serde_json::from_slice(json)
        .map_err(|e| ConvertError::Invalid(format!("notebook: {e}")))?;
    let language = notebook
        .metadata
        .pointer("/kernelspec/language")
        .or_else(|| notebook.metadata.pointer("/language_info/name"))
        .and_then(Value::as_str)
        .unwrap_or("python")
        .to_owned();

    let mut b = Builder {
        markdown: String::new(),
        images: Vec::new(),
        warnings: Vec::new(),
        stem: stem.to_owned(),
    };

    for cell in &notebook.cells {
        let source = cell.source.text();
        match cell.kind.as_str() {
            "markdown" => {
                let text = markdown_cell(&mut b, &source, cell.attachments.as_ref());
                push_block(&mut b.markdown, text.trim_end());
            }
            "code" => {
                let code = source.trim_end();
                if !code.is_empty() {
                    push_block(&mut b.markdown, &fence(&language, code));
                }
                for output in &cell.outputs {
                    if let Some(text) = output_markdown(&mut b, output) {
                        push_block(&mut b.markdown, &text);
                    }
                }
            }
            // Raw cells: keep their text; graders occasionally use them.
            _ => push_block(&mut b.markdown, source.trim_end()),
        }
    }
    Ok(Converted {
        markdown: b.markdown,
        images: b.images,
        warnings: b.warnings,
    })
}

/// Replaces pasted figures (data URIs and `attachment:` references) with
/// markers.
fn markdown_cell(
    b: &mut Builder,
    source: &str,
    attachments: Option<&serde_json::Map<String, Value>>,
) -> String {
    let mut spans: Vec<(usize, usize, String, String)> = Vec::new();
    for re in [md_data_uri(), html_data_uri()] {
        for caps in re.captures_iter(source) {
            let Some(m) = caps.get(0) else { continue };
            spans.push((
                m.start(),
                m.end(),
                caps["mime"].to_owned(),
                caps["payload"].to_owned(),
            ));
        }
    }
    for caps in md_attachment().captures_iter(source) {
        let Some(m) = caps.get(0) else { continue };
        let bundle = attachments
            .and_then(|a| a.get(&caps["name"]))
            .and_then(Value::as_object);
        if let Some((mime, payload)) = bundle.and_then(|bundle| {
            bundle
                .iter()
                .find(|(mime, _)| mime.starts_with("image/"))
                .map(|(mime, payload)| (mime.clone(), value_text(payload)))
        }) {
            spans.push((m.start(), m.end(), mime, payload));
        }
    }
    spans.sort_by_key(|s| s.0);
    let mut out = String::with_capacity(source.len());
    let mut at = 0;
    for (start, end, mime, payload) in spans {
        if start < at {
            continue; // overlapping match (e.g. both patterns hit one tag)
        }
        out.push_str(&source[at..start]);
        let marker = b.add_image(&mime, &payload);
        out.push_str(&marker);
        at = end;
    }
    out.push_str(&source[at..]);
    out
}

fn output_markdown(b: &mut Builder, output: &Output) -> Option<String> {
    match output {
        Output::Stream { text } => {
            let text = ansi().replace_all(&text.text(), "").into_owned();
            non_empty(&text).map(|t| fence("text", &truncate(t)))
        }
        Output::ExecuteResult { data } | Output::DisplayData { data } => rich_output(b, data),
        Output::Error {
            ename,
            evalue,
            traceback,
        } => {
            let body = if traceback.is_empty() {
                format!("{ename}: {evalue}")
            } else {
                ansi().replace_all(&traceback.join("\n"), "").into_owned()
            };
            Some(fence("text", &truncate(body.trim_end())))
        }
        Output::Unknown => None,
    }
}

/// Picks the most readable representation of a rich output.
fn rich_output(b: &mut Builder, data: &serde_json::Map<String, Value>) -> Option<String> {
    if let Some((mime, payload)) = data
        .iter()
        .find(|(mime, _)| mime.starts_with("image/") && mime.as_str() != "image/svg+xml")
    {
        let marker = b.add_image(mime, &value_text(payload));
        // Plots often carry a useless text repr like "<Figure size 640x480>".
        return Some(marker);
    }
    if let Some(md) = data
        .get("text/markdown")
        .map(value_text)
        .filter(|t| !t.trim().is_empty())
    {
        return Some(truncate(md.trim_end()));
    }
    // DataFrames: the HTML table reads better than pandas' wrapped text repr.
    if let Some(html) = data.get("text/html").map(value_text)
        && html.contains("<table")
    {
        let md = crate::html::to_markdown(&html);
        if let Some(md) = non_empty(&md) {
            return Some(truncate(md));
        }
    }
    if let Some(plain) = data.get("text/plain").map(value_text)
        && let Some(plain) = non_empty(&plain)
    {
        return Some(fence("text", &truncate(plain)));
    }
    if let Some(html) = data.get("text/html").map(value_text) {
        let md = crate::html::to_markdown(&html);
        return non_empty(&md).map(truncate);
    }
    None
}

fn non_empty(text: &str) -> Option<&str> {
    let trimmed = text.trim_end();
    (!trimmed.trim().is_empty()).then_some(trimmed)
}

fn truncate(text: &str) -> String {
    let total = text.chars().count();
    if total <= MAX_OUTPUT_CHARS {
        return text.to_owned();
    }
    let kept: String = text.chars().take(MAX_OUTPUT_CHARS).collect();
    format!(
        "{kept}\n… [output truncated: {} more characters]",
        total - MAX_OUTPUT_CHARS
    )
}

/// A fenced block whose fence is longer than any backtick run inside.
fn fence(lang: &str, body: &str) -> String {
    let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let ticks = "`".repeat(longest.max(2) + 1);
    format!("{ticks}{lang}\n{body}\n{ticks}")
}

fn push_block(out: &mut String, block: &str) {
    if block.trim().is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(block);
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    const PNG_1X1: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    fn run(nb: &Value) -> Converted {
        convert(nb.to_string().as_bytes(), "s").unwrap()
    }

    #[test]
    fn cells_become_markdown_with_fenced_code_and_outputs() {
        let nb = json!({
            "metadata": {"kernelspec": {"language": "python"}},
            "cells": [
                {"cell_type": "markdown", "source": ["# Lab 1\n", "Answer below."]},
                {"cell_type": "code", "source": "print('hi')", "outputs": [
                    {"output_type": "stream", "name": "stdout", "text": ["hi\n"]}
                ]},
                {"cell_type": "code", "source": "", "outputs": []}
            ]
        });
        assert_eq!(
            run(&nb).markdown,
            "# Lab 1\nAnswer below.\n\n```python\nprint('hi')\n```\n\n```text\nhi\n```"
        );
    }

    #[test]
    fn dataframes_become_markdown_tables_without_widgets() {
        let nb = json!({"cells": [{"cell_type": "code", "source": "df", "outputs": [
            {"output_type": "execute_result", "data": {
                "text/html": "<div><style>.x{}</style><table class=\"dataframe\"><thead><tr><th></th>\
                              <th>a</th></tr></thead><tbody><tr><th>0</th><td>1</td></tr></tbody></table>\
                              <button class=\"colab-df-convert\">x</button>\
                              <script>google.colab.output</script></div>",
                "text/plain": "   a\n0  1"
            }}
        ]}]});
        let md = run(&nb).markdown;
        assert!(md.contains("| 0 | 1 |"), "{md}");
        assert!(!md.contains("colab") && !md.contains(".x{}"), "{md}");
    }

    #[test]
    fn plain_text_wins_over_non_table_html() {
        let nb = json!({"cells": [{"cell_type": "code", "source": "m", "outputs": [
            {"output_type": "execute_result", "data": {
                "text/html": "<pre>LinearRegression()</pre>",
                "text/plain": "LinearRegression()"
            }}
        ]}]});
        assert!(
            run(&nb)
                .markdown
                .contains("```text\nLinearRegression()\n```")
        );
    }

    #[test]
    fn html_only_output_is_converted() {
        let nb = json!({"cells": [{"cell_type": "code", "source": "x", "outputs": [
            {"output_type": "display_data", "data": {"text/html": "<p><b>Done</b></p><script>alert(1)</script>"}}
        ]}]});
        let md = run(&nb).markdown;
        assert!(md.contains("**Done**"), "{md}");
        assert!(!md.contains("alert"));
    }

    #[test]
    fn plot_outputs_and_pasted_figures_are_extracted() {
        let nb = json!({"cells": [
            {"cell_type": "markdown",
             "source": format!("See ![shot](data:image/png;base64,{PNG_1X1}) and ![a](attachment:p.png)"),
             "attachments": {"p.png": {"image/png": PNG_1X1}}},
            {"cell_type": "code", "source": "plt.plot()", "outputs": [
                {"output_type": "display_data", "data": {"image/png": PNG_1X1, "text/plain": "<Figure>"}}
            ]}
        ]});
        let out = run(&nb);
        assert_eq!(out.images.len(), 3);
        assert_eq!(out.images[0].name, "s_fig1.png");
        assert_eq!(out.images[2].mime, "image/png");
        assert!(out.markdown.starts_with(&format!(
            "See {} and {}",
            figure_marker(1),
            figure_marker(2)
        )));
        assert!(out.markdown.ends_with(&figure_marker(3)));
        assert!(!out.markdown.contains("base64") && !out.markdown.contains("<Figure>"));
    }

    #[test]
    fn errors_lose_ansi_colors() {
        let nb = json!({"cells": [{"cell_type": "code", "source": "1/0", "outputs": [
            {"output_type": "error", "ename": "ZeroDivisionError", "evalue": "division by zero",
             "traceback": ["\u{1b}[0;31mZeroDivisionError\u{1b}[0m: division by zero"]}
        ]}]});
        assert!(
            run(&nb)
                .markdown
                .contains("```text\nZeroDivisionError: division by zero\n```")
        );
    }

    #[test]
    fn long_outputs_are_truncated_and_fences_survive_backticks() {
        let long = "x".repeat(MAX_OUTPUT_CHARS + 10);
        let nb = json!({"cells": [
            {"cell_type": "code", "source": "s = '```'", "outputs": [
                {"output_type": "stream", "text": long}
            ]}
        ]});
        let md = run(&nb).markdown;
        assert!(md.starts_with("````python\ns = '```'\n````"), "{md}");
        assert!(md.contains("[output truncated: 10 more characters]"));
    }

    #[test]
    fn invalid_json_is_an_error() {
        assert!(convert(b"{not json", "s").is_err());
    }
}

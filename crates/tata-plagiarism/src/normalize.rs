//! Turning submissions into the strings that get fingerprinted.
//!
//! Every normalized character remembers the byte range it came from in the
//! original Markdown, so matches can be highlighted where the student wrote
//! them.

use std::ops::Range;

/// A normalized channel of a document.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Normalized {
    pub chars: Vec<char>,
    /// Original byte range for each normalized char.
    pub origin: Vec<Range<usize>>,
}

impl Normalized {
    fn push(&mut self, ch: char, origin: Range<usize>) {
        self.chars.push(ch);
        self.origin.push(origin);
    }

    pub const fn len(&self) -> usize {
        self.chars.len()
    }

    pub const fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }
}

/// Python keywords and builtins kept verbatim; every other identifier becomes
/// `V`, as copydetect does with Pygments' name tokens.
const KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield", "print", "len", "range", "self",
];

/// Normalizes source code.
///
/// Identifiers become `V` and string literals `S`; comments and whitespace
/// are dropped; keywords, numbers, and operators are kept. Renaming variables
/// or reformatting therefore does not hide copying.
pub fn code(source: &str, base: usize, out: &mut Normalized) {
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let start = i;
        if c == b'#' || (c == b'/' && bytes.get(i + 1) == Some(&b'/')) {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'"' || c == b'\'' {
            // Triple quotes, then single-line strings, honoring escapes.
            let triple = bytes
                .get(i..i + 3)
                .is_some_and(|t| t.iter().all(|&b| b == c));
            i += if triple { 3 } else { 1 };
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if triple {
                    if bytes
                        .get(i..i + 3)
                        .is_some_and(|t| t.iter().all(|&b| b == c))
                    {
                        i += 3;
                        break;
                    }
                } else if bytes[i] == c || bytes[i] == b'\n' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let i = i.min(bytes.len());
            out.push('S', base + start..base + i);
        } else if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 {
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] >= 0x80)
            {
                i += 1;
            }
            let word = &source[start..i];
            if KEYWORDS.contains(&word) {
                for (k, ch) in word.char_indices() {
                    out.push(ch, base + start + k..base + start + k + ch.len_utf8());
                }
            } else {
                out.push('V', base + start..base + i);
            }
        } else {
            let ch = source[i..].chars().next().unwrap_or(' ');
            i += ch.len_utf8();
            out.push(ch, base + start..base + i);
        }
    }
}

/// Normalizes prose: lowercase letters and digits, one space between words.
pub fn text(source: &str, base: usize, out: &mut Normalized) {
    let mut pending_space = false;
    for (offset, ch) in source.char_indices() {
        let range = base + offset..base + offset + ch.len_utf8();
        if ch.is_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ', range.start..range.start);
            }
            pending_space = false;
            for lower in ch.to_lowercase() {
                out.push(lower, range.clone());
            }
        } else {
            pending_space = true;
        }
    }
}

/// A submission split into its code and its prose.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Split {
    pub code: Normalized,
    pub text: Normalized,
}

/// Splits TATA's submission Markdown into code and prose.
///
/// Fenced blocks with a language other than `text` are code; `text` blocks
/// (program output, identical across students) are skipped; everything else is
/// prose. File headings and figure markers added by the converter are skipped
/// too.
pub fn split(markdown: &str) -> Split {
    let mut out = Split::default();
    let mut offset = 0;
    let mut fence: Option<(String, bool)> = None; // (backticks, is_code)
    for line in markdown.split_inclusive('\n') {
        let trimmed = line.trim_end();
        let start = offset;
        offset += line.len();
        if let Some((ticks, is_code)) = &fence {
            if trimmed.trim_start() == ticks {
                fence = None;
            } else if *is_code {
                code(line, start, &mut out.code);
                out.code.push('\n', start + line.len()..start + line.len());
            }
            continue;
        }
        let lead = trimmed.trim_start();
        if lead.starts_with("```") {
            let ticks: String = lead.chars().take_while(|&c| c == '`').collect();
            let lang = lead[ticks.len()..].trim();
            fence = Some((ticks, lang != "text"));
            continue;
        }
        if lead.starts_with("## ") || lead.starts_with("*[figure") {
            continue;
        }
        text(line, start, &mut out.text);
    }
    // Code newlines only separate statements; drop the markers we added.
    let Normalized { chars, origin } = std::mem::take(&mut out.code);
    for (c, o) in chars.into_iter().zip(origin) {
        if c != '\n' {
            out.code.push(c, o);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn s(n: &Normalized) -> String {
        n.chars.iter().collect()
    }

    #[test]
    fn code_hides_names_strings_comments_and_layout() {
        let mut a = Normalized::default();
        code("total = sum(prices)  # add up\nprint('hi')", 0, &mut a);
        let mut b = Normalized::default();
        code("t=sum( p )\nprint(\"hello world\")", 0, &mut b);
        assert_eq!(s(&a), "V=V(V)print(S)");
        assert_eq!(s(&a), s(&b));
        assert_eq!(a.origin[0], 0..5, "V maps back to `total`");
    }

    #[test]
    fn text_is_lowercase_words() {
        let mut n = Normalized::default();
        text("Hello,   World!\n2 cats.", 10, &mut n);
        assert_eq!(s(&n), "hello world 2 cats");
        assert_eq!(n.origin[0], 10..11);
    }

    #[test]
    fn markdown_is_split_into_code_and_prose() {
        let md = "## lab.ipynb\n\nMy answer is here.\n\n```python\nx = 1\n```\n\n```text\n1\n```\n\n*[figure 1 — x]*\n";
        let split = split(md);
        assert_eq!(s(&split.code), "V=1");
        assert_eq!(s(&split.text), "my answer is here");
        let v = &split.code.origin[0];
        assert_eq!(&md[v.clone()], "x");
    }
}

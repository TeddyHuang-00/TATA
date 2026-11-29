//! A model's reasoning, split along the template in
//! [`CHAIN_OF_THOUGHT`](crate::schema::CHAIN_OF_THOUGHT).
//!
//! Models follow the template loosely: sections run together on one line
//! ("1. DIFFERENCES: … 2. RATING: … 3. FEEDBACK: …"), and the differences
//! come as `- ` bullets, `(a)`/`(1)` enumerations (inline or one per line),
//! numbered lines, or prose. [`Reasoning::parse`] finds the sections
//! anywhere and cuts the differences into single [`Difference`]s, each with
//! the kind the model gave it, so a reader can scan them.

use lazy_regex::regex;

/// A model's reasoning, in its three parts.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Reasoning {
    /// Text before the first section (or all of it when the model ignored
    /// the template).
    pub preamble: Option<String>,
    pub differences: Differences,
    /// Why the rating was chosen.
    pub rating: Option<String>,
    /// The feedback the model drafted while reasoning (`None` when it
    /// said there is none to give).
    pub feedback: Option<String>,
}

/// The differences between the expected answer and the student's.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Differences {
    /// What comes before the list ("Checking all six questions:").
    pub intro: Option<String>,
    pub items: Vec<Difference>,
    /// What comes after it (a "Classification: …" summary).
    pub outro: Option<String>,
}

impl Differences {
    pub const fn is_empty(&self) -> bool {
        self.intro.is_none() && self.items.is_empty() && self.outro.is_none()
    }
}

/// One difference.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Difference {
    pub text: String,
    pub kind: Option<DiffKind>,
}

/// The template's classes, and the check marks models add.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiffKind {
    /// Met (✓).
    Met,
    Cosmetic,
    Functional,
    Missing,
    /// A line introducing the items below it ("Adaptivity explanation:").
    Heading,
}

impl DiffKind {
    /// The kind a piece of text claims: the template's capitalised words
    /// win over check marks.
    pub fn of(text: &str) -> Option<Self> {
        // "No FUNCTIONAL or MISSING differences" claims neither.
        let text = &*regex!(
            r"(?i)\b(?:no|not|nor|without|nothing)\b[^.;:]{0,30}?\b(?:cosmetic|functional|missing)\b(?:\s*(?:,|or|and|/)\s*(?:cosmetic|functional|missing)\b)*"
        )
        .replace_all(text, "");
        if text.contains("MISSING") || text.contains('✗') || text.contains('❌') {
            Some(Self::Missing)
        } else if text.contains("FUNCTIONAL") {
            Some(Self::Functional)
        } else if text.contains("COSMETIC") {
            Some(Self::Cosmetic)
        } else if text.contains('✓') || text.contains('✔') || text.contains('✅') {
            Some(Self::Met)
        } else {
            None
        }
    }
}

const LABELS: [&str; 3] = ["DIFFERENCES", "RATING", "FEEDBACK"];

impl Reasoning {
    pub fn parse(text: &str) -> Self {
        let mut cuts: Vec<(usize, usize, usize)> = Vec::new(); // (section, start, body start)
        let mut last = 0;
        for caps in regex!(
            r"(?i)(?:^|[\s(*])(?:\*\*)?(?:(?P<n>[123])[.)]\s*)?(?:\*\*|#+\s*)?(?P<label>differences|rating|feedback)(?:\*\*)?\s*:(?:\*\*)?"
        )
        .captures_iter(text)
        {
            let (Some(whole), Some(label)) = (caps.get(0), caps.get(2)) else {
                continue;
            };
            let section = LABELS
                .iter()
                .position(|l| l.eq_ignore_ascii_case(label.as_str()))
                .map_or(0, |i| i + 1);
            let numbered = caps.get(1).is_some();
            // Only markup between the label and the start of its line.
            let line_start = text[..label.start()]
                .rsplit('\n')
                .next()
                .is_some_and(|before| before.chars().all(|c| " \t*#_".contains(c)));
            let shouting = label.as_str() == LABELS[section - 1];
            // Sections only move forward; a "rating:" inside the rating's
            // own text is just text.
            if section > last && (numbered || line_start || shouting) {
                cuts.push((section, whole.start(), whole.end()));
                last = section;
            }
        }
        let mut out = Self::default();
        let first = cuts.first().map_or(text.len(), |c| c.1);
        out.preamble = tidy(&text[..first]);
        for (i, (section, _, body)) in cuts.iter().enumerate() {
            let end = cuts.get(i + 1).map_or(text.len(), |c| c.1);
            let part = &text[*body..end];
            match section {
                1 => out.differences = split_differences(part),
                2 => out.rating = tidy(part),
                _ => out.feedback = tidy(part).filter(|f| !says_nothing(f)),
            }
        }
        out
    }
}

/// "null", "None needed.", "No improvement needed": no feedback.
fn says_nothing(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    t.starts_with("null")
        || t.starts_with("none")
        || t.starts_with("n/a")
        || t.starts_with("no improvement")
        || t.starts_with("no feedback")
        || t.starts_with("no major improvement")
}

fn tidy(text: &str) -> Option<String> {
    let t = text.trim().trim_matches('*').trim();
    (!t.is_empty()).then(|| t.to_owned())
}

/// Cuts the differences into items: per line when the model used list
/// lines, else at inline `(a) (b)` or ` - ` markers, else one paragraph.
fn split_differences(body: &str) -> Differences {
    // A closing "Classification: …" (or "Summary: …") is the outro.
    let (body, mut outro) = regex!(r"(?i)(?:^|\s)(?:classification|summary|overall)\s*:")
        .find_iter(body)
        .last()
        .map_or((body, None), |m| {
            (&body[..m.start()], tidy(&body[m.start()..]))
        });
    let mut out = by_lines(body)
        .or_else(|| by_enumeration(body))
        .or_else(|| by_dashes(body))
        .unwrap_or_else(|| Differences {
            intro: None,
            items: tidy(body).map_or_else(Vec::new, |t| {
                vec![Difference {
                    kind: DiffKind::of(&t),
                    text: t,
                }]
            }),
            outro: None,
        });
    if let Some(o) = outro.take() {
        out.outro = Some(match out.outro.take() {
            Some(before) => format!("{before}\n\n{o}"),
            None => o,
        });
    }
    out
}

/// A list marker at the start of `line`, and the text after it.
fn list_item(line: &str) -> Option<&str> {
    let m = regex!(r"^\s*(?:[-*•]\s+|\(?(?:[a-z]|\d{1,2})\)\s*|\d{1,2}\.\s+)").find(line)?;
    Some(&line[m.end()..])
}

fn by_lines(body: &str) -> Option<Differences> {
    let lines: Vec<&str> = body.lines().collect();
    if lines.iter().filter(|l| list_item(l).is_some()).count() < 2 {
        return None;
    }
    let mut out = Differences::default();
    let mut intro = String::new();
    let mut outro = String::new();
    let mut blank_after_item = false;
    for line in lines {
        if line.trim().is_empty() {
            blank_after_item = !out.items.is_empty();
            continue;
        }
        if let Some(text) = list_item(line) {
            out.items.push(Difference {
                kind: DiffKind::of(text),
                text: text.trim().to_owned(),
            });
            blank_after_item = false;
        } else if out.items.is_empty() {
            push_line(&mut intro, line);
        } else if line.trim_end().ends_with(':') {
            // A group heading between items.
            out.items.push(Difference {
                text: line.trim().trim_end_matches(':').to_owned(),
                kind: Some(DiffKind::Heading),
            });
            outro.clear();
        } else if blank_after_item || !outro.is_empty() {
            push_line(&mut outro, line);
        } else if let Some(item) = out.items.last_mut() {
            // A wrapped item.
            item.text.push(' ');
            item.text.push_str(line.trim());
            if item.kind.is_none() {
                item.kind = DiffKind::of(&item.text);
            }
        }
    }
    // A heading with nothing under it is a sentence ending in a colon.
    out.items
        .retain(|i| i.kind != Some(DiffKind::Heading) || !i.text.is_empty());
    out.intro = tidy(&intro);
    out.outro = tidy(&outro);
    Some(out)
}

fn push_line(into: &mut String, line: &str) {
    if !into.is_empty() {
        into.push('\n');
    }
    into.push_str(line.trim());
}

/// Inline `(a) … (b) …` or `(1) … (2) …`, in sequence.
fn by_enumeration(body: &str) -> Option<Differences> {
    let mut cuts = Vec::new();
    let mut expected: Option<char> = None;
    for m in regex!(r"\((?P<l>[a-z]|\d)\)\s").captures_iter(body) {
        let (Some(whole), Some(label)) = (m.get(0), m.get(1)) else {
            continue;
        };
        let c = label.as_str().chars().next()?;
        let next_ok = expected.map_or(c == 'a' || c == '1', |e| c == e);
        if next_ok {
            cuts.push((whole.start(), whole.end()));
            expected = char::from_u32(c as u32 + 1);
        }
    }
    if cuts.len() < 2 {
        return None;
    }
    let mut out = Differences {
        intro: tidy(&body[..cuts[0].0]),
        ..Differences::default()
    };
    for (i, (_, start)) in cuts.iter().enumerate() {
        let end = cuts.get(i + 1).map_or(body.len(), |c| c.0);
        let text = body[*start..end].trim().trim_end_matches([';', ',']).trim();
        let text = text
            .strip_suffix(" and")
            .unwrap_or(text)
            .trim_end_matches([';', ',']);
        out.items.push(Difference {
            kind: DiffKind::of(text),
            text: text.to_owned(),
        });
    }
    Some(out)
}

/// `- a. - b. - c.` on one line.
fn by_dashes(body: &str) -> Option<Differences> {
    let body = body.trim();
    let rest = body.strip_prefix("- ")?;
    let parts: Vec<&str> = rest.split(" - ").collect();
    (parts.len() >= 2).then(|| Differences {
        intro: None,
        items: parts
            .into_iter()
            .filter_map(tidy)
            .map(|t| Difference {
                kind: DiffKind::of(&t),
                text: t,
            })
            .collect(),
        outro: None,
    })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn texts(d: &Differences) -> Vec<&str> {
        d.items.iter().map(|i| i.text.as_str()).collect()
    }

    #[test]
    fn sections_on_separate_lines() {
        let r = Reasoning::parse(
            "1. DIFFERENCES: The output is `144`. No differences.\n\n2. RATING: correct — \
             exact.\n\n3. FEEDBACK: None needed.",
        );
        assert_eq!(r.preamble, None);
        assert_eq!(
            texts(&r.differences),
            ["The output is `144`. No differences."]
        );
        assert_eq!(r.rating.as_deref(), Some("correct — exact."));
        assert_eq!(r.feedback, None, "'None needed' is no feedback");
    }

    #[test]
    fn sections_on_one_line_with_inline_enumeration() {
        let r = Reasoning::parse(
            "1. DIFFERENCES: (a) Two failure modes are given — good. (b) The human role is \
             vague; MISSING concrete decisions. 2. RATING: partial because one point lacks \
             examples. 3. FEEDBACK: Name the decisions.",
        );
        assert_eq!(
            texts(&r.differences),
            [
                "Two failure modes are given — good.",
                "The human role is vague; MISSING concrete decisions."
            ]
        );
        assert_eq!(r.differences.items[1].kind, Some(DiffKind::Missing));
        assert_eq!(
            r.rating.as_deref(),
            Some("partial because one point lacks examples.")
        );
        assert_eq!(r.feedback.as_deref(), Some("Name the decisions."));
    }

    #[test]
    fn inline_dashes_and_a_classification() {
        let r = Reasoning::parse(
            "1. DIFFERENCES: - No value_counts() output. - No discussion of the distribution. \
             Classification: the display is MISSING. 2. RATING: incorrect. 3. FEEDBACK: null",
        );
        assert_eq!(
            texts(&r.differences),
            [
                "No value_counts() output.",
                "No discussion of the distribution."
            ]
        );
        assert_eq!(
            r.differences.outro.as_deref(),
            Some("Classification: the display is MISSING.")
        );
        assert_eq!(r.feedback, None);
    }

    #[test]
    fn list_lines_with_intro_groups_and_outro() {
        let r = Reasoning::parse(
            "1. DIFFERENCES: Checking all questions:\n(1) Perceives: answered ✓\n(2) Actions: \
             MISSING — no answer.\n\nThe function:\n- Three inputs ✓\n- Runs and prints \
             sensible output\n  for every case ✓\n\n5 of 6 questions addressed.\n\n2. RATING: \
             partial.",
        );
        let d = &r.differences;
        assert_eq!(d.intro.as_deref(), Some("Checking all questions:"));
        assert_eq!(
            texts(d),
            [
                "Perceives: answered ✓",
                "Actions: MISSING — no answer.",
                "The function",
                "Three inputs ✓",
                "Runs and prints sensible output for every case ✓"
            ]
        );
        let kinds: Vec<_> = d.items.iter().map(|i| i.kind).collect();
        assert_eq!(
            kinds,
            [
                Some(DiffKind::Met),
                Some(DiffKind::Missing),
                Some(DiffKind::Heading),
                Some(DiffKind::Met),
                Some(DiffKind::Met)
            ]
        );
        assert_eq!(d.outro.as_deref(), Some("5 of 6 questions addressed."));
        assert_eq!(r.rating.as_deref(), Some("partial."));
    }

    #[test]
    fn negated_classes_do_not_count() {
        assert_eq!(DiffKind::of("No FUNCTIONAL or MISSING differences."), None);
        assert_eq!(
            DiffKind::of("Only COSMETIC differences; no functional or missing ones."),
            Some(DiffKind::Cosmetic)
        );
        assert_eq!(
            DiffKind::of("Histogram — MISSING. Not FUNCTIONAL either way."),
            Some(DiffKind::Missing)
        );
    }

    #[test]
    fn bold_headings_and_free_text() {
        let bold = Reasoning::parse("Intro\n**Differences:** none\n**Rating**: full");
        assert_eq!(bold.preamble.as_deref(), Some("Intro"));
        assert_eq!(texts(&bold.differences), ["none"]);
        assert_eq!(bold.rating.as_deref(), Some("full"));

        let free = Reasoning::parse("The rating is partial because the plot lacks labels.");
        assert!(free.differences.is_empty());
        assert!(free.preamble.is_some());

        // "rating:" inside the rating's text does not start a new section.
        let nested = Reasoning::parse("2. RATING: the rating: partial");
        assert_eq!(nested.rating.as_deref(), Some("the rating: partial"));
    }
}

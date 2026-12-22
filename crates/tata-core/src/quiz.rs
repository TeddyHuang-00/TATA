//! A quiz's questions and each student's answers, as graded per question.
//!
//! A quiz is a list of question *slots* (`Q1`, `Q2`, …). Each student sees
//! one *variant* of every slot (a quiz may draw each question from a bank),
//! identified by its item id. `quiz/questions.json` in the assignment holds
//! the slots; `raw/<student>/quiz.json` holds one student's answers.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

/// The assignment's question list, relative to its folder.
pub const QUESTIONS_FILE: &str = "quiz/questions.json";
/// One student's answers, in their raw folder.
pub const FILE: &str = "quiz.json";
/// Reference answers for grading, relative to the assignment's folder.
pub const KEY_FILE: &str = "quiz/key.toml";
/// Marks the start of a question's section in a converted submission:
/// `<!-- tata:question Q3 -->`.
pub const QUESTION_MARK: &str = "<!-- tata:question ";

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Questions {
    pub title: String,
    pub slots: Vec<Slot>,
}

/// One question as students see it: every variant that can stand in it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Slot {
    /// `Q1`, `Q2`, … in quiz order.
    pub label: String,
    /// Points the question is worth, when the source says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<f64>,
    pub variants: Vec<Variant>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Variant {
    pub item_id: String,
    /// `essay`, `multiple_choice`, … as the source names it.
    #[serde(default)]
    pub kind: String,
    /// The question text (HTML or plain).
    pub prompt: String,
}

/// One student's quiz.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[expect(clippy::struct_field_names, reason = "the student's answers")]
pub struct Answers {
    pub quiz: String,
    pub student: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_at: Option<String>,
    pub answers: Vec<Answer>,
}

/// A student's answer to one slot.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[expect(clippy::struct_field_names, reason = "what they answered")]
pub struct Answer {
    pub slot: String,
    pub item_id: String,
    pub prompt: String,
    /// What they wrote; `None` when they left it blank.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// Points the quiz already gave (auto-graded items).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<f64>,
}

impl Answer {
    pub fn is_blank(&self) -> bool {
        self.answer.as_deref().is_none_or(|a| a.trim().is_empty())
    }
}

/// Groups items into slots from who answered what.
///
/// Items in quiz order fall into one slot until a student answered two of
/// them, which only happens across slots. `answered` holds, per student, the
/// indexes of items they answered; items no one answered join the slot they
/// sit in.
pub fn infer_slots<S: std::hash::BuildHasher>(
    items: usize,
    answered: &[HashSet<usize, S>],
) -> Vec<Vec<usize>> {
    let mut slots: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    for item in 0..items {
        let clashes = answered
            .iter()
            .any(|a| a.contains(&item) && current.iter().any(|c| a.contains(c)));
        if clashes {
            slots.push(std::mem::take(&mut current));
        }
        current.push(item);
    }
    if !current.is_empty() {
        slots.push(current);
    }
    slots
}

/// Splits converted Markdown at question marks: `(label, section)` for each
/// question, in order. Text before the first mark is left out.
pub fn sections(markdown: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in markdown.split_inclusive('\n') {
        if let Some(rest) = line.trim_start().strip_prefix(QUESTION_MARK)
            && let Some(label) = rest.trim_end().strip_suffix("-->")
        {
            out.push((label.trim().to_owned(), String::new()));
            continue;
        }
        if let Some((_, text)) = out.last_mut() {
            text.push_str(line);
        }
    }
    out
}

/// Which variant of each slot every student saw, by item id.
pub fn variants_by_item(questions: &Questions) -> BTreeMap<&str, (&Slot, &Variant)> {
    questions
        .slots
        .iter()
        .flat_map(|s| s.variants.iter().map(move |v| (v.item_id.as_str(), (s, v))))
        .collect()
}

/// Reference answers (`quiz/key.toml`): one per question, and optionally
/// one per version of it.
///
/// ```toml
/// [[question]]
/// label = "Q1"
/// answer = "What every version should cover."
/// [[question.version]]
/// item = "1221367"
/// answer = "What this version's answer looks like."
/// ```
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Key {
    #[serde(default)]
    pub question: Vec<KeyQuestion>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KeyQuestion {
    pub label: String,
    #[serde(default)]
    pub answer: String,
    #[serde(default)]
    pub version: Vec<KeyVersion>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KeyVersion {
    pub item: String,
    #[serde(default)]
    pub answer: String,
}

/// What the key file says first, for whoever opens it.
const KEY_HEADER: &str = "# Reference answers for grading. Write what a full answer covers; the \
model treats\n# it as one acceptable answer, not the only one. A question's answer applies to \
all\n# of its versions; a version's answer is added for that version only.\n";

impl Key {
    /// Sets a question's reference answer, or with `item` one version's;
    /// an empty answer removes it.
    pub fn set(&mut self, label: &str, item: Option<&str>, answer: &str) {
        let answer = answer.trim().to_owned();
        let index = self
            .question
            .iter()
            .position(|q| q.label == label)
            .unwrap_or_else(|| {
                self.question.push(KeyQuestion {
                    label: label.to_owned(),
                    ..KeyQuestion::default()
                });
                self.question.len() - 1
            });
        let question = &mut self.question[index];
        match item {
            None => question.answer = answer,
            Some(item) => {
                question.version.retain(|v| v.item != item);
                if !answer.is_empty() {
                    question.version.push(KeyVersion {
                        item: item.to_owned(),
                        answer,
                    });
                }
            }
        }
    }

    /// The answer written for a question (`item: None`) or one version.
    pub fn written(&self, label: &str, item: Option<&str>) -> String {
        let Some(question) = self.question.iter().find(|q| q.label == label) else {
            return String::new();
        };
        item.map_or_else(
            || question.answer.clone(),
            |item| {
                question
                    .version
                    .iter()
                    .find(|v| v.item == item)
                    .map_or_else(String::new, |v| v.answer.clone())
            },
        )
    }

    /// Saves the key to `quiz/key.toml` in `dir`.
    pub fn write(&self, dir: &std::path::Path) -> Result<(), String> {
        let path = dir.join(KEY_FILE);
        let body = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&path, format!("{KEY_HEADER}\n{body}"))
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The assignment's key (`quiz/key.toml` in `dir`): empty when there is
    /// none, an error when it does not parse.
    pub fn read(dir: &std::path::Path) -> Result<Self, String> {
        let path = dir.join(KEY_FILE);
        std::fs::read_to_string(&path).map_or_else(
            |_| Ok(Self::default()),
            |text| {
                toml::from_str(&text).map_err(|e| format!("{}: {}", path.display(), e.message()))
            },
        )
    }

    /// The reference for `label` as the student saw it (`item`): the
    /// question's answer, then the version's; `None` when both are blank.
    pub fn answer_for(&self, label: &str, item: &str) -> Option<String> {
        let question = self.question.iter().find(|q| q.label == label)?;
        let version = question
            .version
            .iter()
            .find(|v| v.item == item)
            .map_or("", |v| v.answer.trim());
        let parts: Vec<&str> = [question.answer.trim(), version]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// What has no answer written yet: a question as a whole (`Q2`), or
    /// the versions of it still missing one (`Q1 (1001)`).
    pub fn gaps(&self, questions: &Questions) -> Vec<String> {
        let mut out = Vec::new();
        for slot in &questions.slots {
            let missing: Vec<&str> = slot
                .variants
                .iter()
                .filter(|v| self.answer_for(&slot.label, &v.item_id).is_none())
                .map(|v| v.item_id.as_str())
                .collect();
            if missing.len() == slot.variants.len() {
                out.push(slot.label.clone());
            } else {
                out.extend(
                    missing
                        .iter()
                        .map(|item| format!("{} ({item})", slot.label)),
                );
            }
        }
        out
    }
}

/// A rubric to start from: one criterion per question, worth the question's
/// points on Canvas, graded against the question's reference answer.
pub fn starter_rubric(questions: &Questions) -> crate::rubric::Rubric {
    use crate::rubric::{Criterion, Grading, RatingScale, Rubric};
    let criteria = questions
        .slots
        .iter()
        .map(|slot| {
            let prompt: String = slot
                .variants
                .first()
                .map_or_else(String::new, |v| strip_tags(&v.prompt))
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                // A tag closed before punctuation leaves a space there.
                .replace(" .", ".")
                .replace(" ,", ",")
                .replace(" ?", "?")
                .replace(" :", ":");
            let short: String = prompt.chars().take(60).collect();
            let name = if short.is_empty() {
                slot.label.clone()
            } else if short.len() < prompt.len() {
                format!("{}: {}…", slot.label, short.trim_end())
            } else {
                format!("{}: {short}", slot.label)
            };
            let desc = if slot.variants.len() > 1 {
                "Answers the question correctly and completely, as the reference answer for the \
                 version given describes. A partial answer is right but misses part of it."
                    .to_owned()
            } else {
                format!(
                    "Answers \"{prompt}\" correctly and completely, as the reference answer \
                     describes. A partial answer is right but misses part of it."
                )
            };
            Criterion {
                name,
                desc,
                pts: slot.points.filter(|p| *p > 0.0).unwrap_or(1.0),
                rating: RatingScale::Ternary,
                grading: Grading::Standard,
                custom_scale: None,
                levels: Vec::new(),
                question: Some(slot.label.clone()),
                each: None,
            }
        })
        .collect();
    Rubric { criteria }
}

/// A key to fill in: every question, and for a question with several
/// versions, each version with the start of its text as a reminder.
pub fn key_skeleton(questions: &Questions) -> String {
    use std::fmt::Write as _;
    let mut out = String::from(KEY_HEADER);
    for slot in &questions.slots {
        let _ = write!(
            out,
            "\n[[question]]\nlabel = \"{}\"\nanswer = \"\"\"\n\"\"\"\n",
            slot.label
        );
        if slot.variants.len() < 2 {
            continue;
        }
        for variant in &slot.variants {
            let text: String = strip_tags(&variant.prompt)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(90)
                .collect();
            let _ = write!(
                out,
                "\n[[question.version]]\n# {text}…\nitem = \"{}\"\nanswer = \"\"\"\n\"\"\"\n",
                variant.item_id
            );
        }
    }
    out
}

fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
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
    fn slots_split_where_one_student_answered_two_items() {
        // Items 0–1 are variants of Q1, 2–4 of Q2, 5 is Q3.
        let answered = [
            HashSet::from([0, 2, 5]),
            HashSet::from([1, 3, 5]),
            HashSet::from([0, 4, 5]),
        ];
        assert_eq!(
            infer_slots(6, &answered),
            vec![vec![0, 1], vec![2, 3, 4], vec![5]]
        );
        assert_eq!(infer_slots(0, &answered), Vec::<Vec<usize>>::new());
    }

    #[test]
    fn sections_follow_the_question_marks() {
        let md = "# Quiz: Ada\n\n<!-- tata:question Q1 -->\n## Q1\nOne\n\
                  <!-- tata:question Q2 -->\n## Q2\nTwo\n";
        let got = sections(md);
        assert_eq!(
            got,
            vec![
                ("Q1".to_owned(), "## Q1\nOne\n".to_owned()),
                ("Q2".to_owned(), "## Q2\nTwo\n".to_owned())
            ]
        );
    }

    #[test]
    fn a_starter_rubric_has_one_criterion_per_question() {
        let variant = |id: &str, prompt: &str| Variant {
            item_id: id.into(),
            kind: "essay".into(),
            prompt: prompt.into(),
        };
        let questions = Questions {
            title: "Quiz".into(),
            slots: vec![
                Slot {
                    label: "Q1".into(),
                    points: Some(4.0),
                    variants: vec![variant("1", "<p>Define an <b>agent</b>.</p>")],
                },
                Slot {
                    label: "Q2".into(),
                    points: None,
                    variants: vec![variant("2", "<p>A</p>"), variant("3", "<p>B</p>")],
                },
            ],
        };
        let rubric = starter_rubric(&questions);
        let got: Vec<(&str, f64, Option<&str>)> = rubric
            .criteria
            .iter()
            .map(|c| (c.name.as_str(), c.pts, c.question.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                ("Q1: Define an agent.", 4.0, Some("Q1")),
                ("Q2: A", 1.0, Some("Q2")),
            ]
        );
        assert!(rubric.criteria[0].desc.contains("\"Define an agent.\""));
        assert!(rubric.criteria[1].desc.contains("version given"));
    }

    #[test]
    fn a_blank_answer_is_blank() {
        let mut a = Answer::default();
        assert!(a.is_blank());
        a.answer = Some("  \n".into());
        assert!(a.is_blank());
        a.answer = Some("x".into());
        assert!(!a.is_blank());
    }

    #[test]
    fn a_key_combines_the_question_and_the_version() {
        let questions = Questions {
            title: "Midterm".into(),
            slots: vec![
                Slot {
                    label: "Q1".into(),
                    points: None,
                    variants: vec![
                        Variant {
                            item_id: "101".into(),
                            kind: "essay".into(),
                            prompt: "<p>RouteGuard predicts late deliveries.</p>".into(),
                        },
                        Variant {
                            item_id: "102".into(),
                            kind: "essay".into(),
                            prompt: "FactoryGuard".into(),
                        },
                    ],
                },
                Slot {
                    label: "Q2".into(),
                    points: None,
                    variants: vec![Variant {
                        item_id: "103".into(),
                        kind: "essay".into(),
                        prompt: "Two".into(),
                    }],
                },
            ],
        };
        let skeleton = key_skeleton(&questions);
        let empty: Key = toml::from_str(&skeleton).unwrap();
        assert_eq!(empty.question.len(), 2);
        assert_eq!(empty.question[0].version.len(), 2);
        assert!(
            skeleton.contains("# RouteGuard predicts late deliveries."),
            "{skeleton}"
        );
        assert_eq!(
            empty.gaps(&questions),
            ["Q1", "Q2"],
            "nothing is written yet"
        );

        let key: Key = toml::from_str(
            "[[question]]\nlabel = 'Q1'\nanswer = 'Name a measure.'\n\
             [[question.version]]\nitem = '101'\nanswer = 'On-time rate.'\n",
        )
        .unwrap();
        assert_eq!(
            key.answer_for("Q1", "101").as_deref(),
            Some("Name a measure.\n\nOn-time rate.")
        );
        assert_eq!(
            key.answer_for("Q1", "102").as_deref(),
            Some("Name a measure.")
        );
        assert_eq!(key.answer_for("Q2", "103"), None);
        assert_eq!(key.gaps(&questions), ["Q2"]);
        let one_version: Key = toml::from_str(
            "[[question]]\nlabel = 'Q1'\n[[question.version]]\nitem = '101'\nanswer = 'x'\n",
        )
        .unwrap();
        assert_eq!(one_version.gaps(&questions), ["Q1 (102)", "Q2"]);
    }
}

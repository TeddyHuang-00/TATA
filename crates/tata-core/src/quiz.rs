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
    fn a_blank_answer_is_blank() {
        let mut a = Answer::default();
        assert!(a.is_blank());
        a.answer = Some("  \n".into());
        assert!(a.is_blank());
        a.answer = Some("x".into());
        assert!(!a.is_blank());
    }
}

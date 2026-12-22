//! A classic quiz's answers, read from Canvas itself.
//!
//! Its questions, and each student's latest attempt from their submission
//! history, give the same [`Report`] as the Student Analysis export, without
//! one, and include the course's Test Student, whom exports leave out.
//!
//! New Quizzes have no such API; their answers come from the export only.

use std::collections::HashMap;

use serde::Deserialize;

use crate::{
    CanvasClient, CanvasError,
    models::User,
    quiz_report::{Cell, Item, Report, assemble},
};

/// A question of a classic quiz, as its teacher sees it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct QuizQuestion {
    pub id: u64,
    #[serde(default)]
    pub position: Option<u32>,
    #[serde(default)]
    pub question_type: String,
    #[serde(default)]
    pub question_text: String,
    #[serde(default)]
    pub points_possible: Option<f64>,
    /// Choices, for questions answered by picking one.
    #[serde(default)]
    pub answers: Vec<Choice>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Choice {
    pub id: u64,
    #[serde(default)]
    pub text: String,
}

/// A submission with every attempt.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct HistoryOf {
    pub user_id: u64,
    #[serde(default)]
    pub user: Option<User>,
    #[serde(default)]
    pub submission_history: Vec<Attempt>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[expect(clippy::struct_field_names, reason = "Canvas API field names")]
pub struct Attempt {
    #[serde(default)]
    pub attempt: Option<u32>,
    #[serde(default)]
    pub submitted_at: Option<String>,
    /// One entry per question the student was given.
    #[serde(default)]
    pub submission_data: Option<Vec<Datum>>,
}

/// What a student gave for one question.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Datum {
    pub question_id: u64,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub points: Option<f64>,
    /// The choice picked, for multiple choice (a number or a string).
    #[serde(default)]
    pub answer_id: Option<serde_json::Value>,
}

/// Reads every student's latest attempt at classic quiz `quiz_id`, the
/// quiz behind assignment `assignment_id`.
pub async fn read(
    client: &CanvasClient,
    course_id: u64,
    assignment_id: u64,
    quiz_id: u64,
    title: &str,
) -> Result<Report, CanvasError> {
    let questions = client.quiz_questions(course_id, quiz_id).await?;
    let histories = client
        .submission_histories(course_id, assignment_id)
        .await?;
    Ok(report(title, questions, &histories))
}

/// The report from what Canvas returned.
pub(crate) fn report(
    title: &str,
    mut questions: Vec<QuizQuestion>,
    histories: &[HistoryOf],
) -> Report {
    questions.retain(|q| q.question_type != "text_only_question");
    questions.sort_by_key(|q| q.position.unwrap_or(u32::MAX));
    let mut items: Vec<Item> = questions
        .iter()
        .map(|q| Item {
            id: q.id.to_string(),
            kind: q.question_type.trim_end_matches("_question").to_owned(),
            prompt: q.question_text.clone(),
            points: q.points_possible,
        })
        .collect();
    let choices: HashMap<String, &str> = questions
        .iter()
        .flat_map(|q| &q.answers)
        .map(|c| (c.id.to_string(), c.text.as_str()))
        .collect();
    let mut taken = Vec::new();
    for history in histories {
        let Some(latest) = history
            .submission_history
            .iter()
            .filter(|a| a.submission_data.is_some())
            .max_by_key(|a| a.attempt.unwrap_or(0))
        else {
            continue;
        };
        let data = latest.submission_data.as_deref().unwrap_or_default();
        // Questions drawn from a bank are not listed with the quiz.
        for d in data {
            let id = d.question_id.to_string();
            if !items.iter().any(|i| i.id == id) {
                items.push(Item {
                    id,
                    kind: String::new(),
                    prompt: String::new(),
                    points: None,
                });
            }
        }
        taken.push((history, latest, data));
    }
    let mut cells = Vec::new();
    let mut people = Vec::new();
    for (history, latest, data) in taken {
        let row = items
            .iter()
            .map(|item| {
                let d = data.iter().find(|d| d.question_id.to_string() == item.id);
                Cell {
                    given: d.is_some(),
                    answer: d.and_then(|d| answer_text(d, &choices)),
                    points: d.and_then(|d| d.points),
                }
            })
            .collect();
        cells.push(row);
        people.push((
            history.user_id,
            history
                .user
                .as_ref()
                .map_or_else(|| history.user_id.to_string(), |u| u.name.clone()),
            latest.submitted_at.clone(),
        ));
    }
    assemble(title, &items, cells, people)
}

/// The words a student gave: their text, or the text of the choice picked.
fn answer_text(d: &Datum, choices: &HashMap<String, &str>) -> Option<String> {
    if let Some(text) = d.text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return Some(text.to_owned());
    }
    let picked = match d.answer_id.as_ref()? {
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => s.clone(),
        _ => return None,
    };
    choices.get(&picked).map(|t| (*t).to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn attempts_become_answers_with_the_test_student_included() {
        let questions: Vec<QuizQuestion> = serde_json::from_value(json!([
            {"id": 502, "position": 2, "question_type": "multiple_choice_question",
             "question_text": "<p>Pick one</p>", "points_possible": 2.0,
             "answers": [{"id": 7, "text": "Camera"}, {"id": 8, "text": "Speaker"}]},
            {"id": 501, "position": 1, "question_type": "essay_question",
             "question_text": "<p>Define an agent.</p>", "points_possible": 4.0},
            {"id": 500, "position": 0, "question_type": "text_only_question"}
        ]))
        .unwrap();
        let histories: Vec<HistoryOf> = serde_json::from_value(json!([
            {"user_id": 10, "user": {"id": 10, "name": "Test Student", "sortable_name": ""},
             "submission_history": [
                {"attempt": 1, "submitted_at": "2026-12-22T19:00:00Z", "submission_data": [
                    {"question_id": 501, "text": "<p>Old</p>", "points": 0.0}]},
                {"attempt": 2, "submitted_at": "2026-12-22T20:00:00Z", "submission_data": [
                    {"question_id": 501, "text": "<p>It acts.</p>", "points": 0.0},
                    {"question_id": 502, "text": "", "answer_id": 7, "points": 2.0}]}
             ]},
            {"user_id": 11, "submission_history": [{"attempt": null, "submission_data": null}]}
        ]))
        .unwrap();
        let report = report("Zeta", questions, &histories);
        let labels: Vec<(&str, usize, Option<f64>)> = report
            .questions
            .slots
            .iter()
            .map(|s| (s.label.as_str(), s.variants.len(), s.points))
            .collect();
        assert_eq!(labels, [("Q1", 1, Some(4.0)), ("Q2", 1, Some(2.0))]);
        assert_eq!(report.students.len(), 1, "no attempt, no answers");
        let ada = &report.students[0].answers;
        assert_eq!(ada.student, "Test Student");
        assert_eq!(ada.submitted_at.as_deref(), Some("2026-12-22T20:00:00Z"));
        let answers: Vec<(&str, &str, Option<&str>)> = ada
            .answers
            .iter()
            .map(|a| (a.slot.as_str(), a.item_id.as_str(), a.answer.as_deref()))
            .collect();
        assert_eq!(
            answers,
            [
                ("Q1", "501", Some("<p>It acts.</p>")),
                ("Q2", "502", Some("Camera"))
            ]
        );
    }
}

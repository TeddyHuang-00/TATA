//! Reads Canvas's quiz "Student Analysis" export into questions and answers.
//!
//! Two layouts are understood:
//!
//! - **New Quizzes**: `Name, ID, …, Attempt`, then for every item a block of
//!   `ItemID, ItemType, <question text>, EarnedPoints, Status`, then totals.
//!   `Status` is `Not Attempted` for items the student was not given.
//! - **Classic quizzes**: `name, id, sis_id, …, attempt`, then for every
//!   question a `"<id>: <question text>"` column of answers followed by a
//!   column of points (headed by the points possible), then totals.
//!
//! Items drawn from a bank become variants of one question slot, inferred
//! from who answered what ([`quiz::infer_slots`]).

use std::collections::HashSet;

use tata_core::quiz::{self, Answer, Answers, Questions, Slot, Variant};

/// One student's row.
#[derive(Clone, Debug, PartialEq)]
pub struct StudentRow {
    pub student_id: u64,
    pub name: String,
    pub answers: Answers,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub questions: Questions,
    pub students: Vec<StudentRow>,
}

#[derive(Debug, thiserror::Error)]
pub enum ReportError {
    #[error("not a CSV file: {0}")]
    Csv(#[from] csv::Error),
    #[error("{0}")]
    Layout(String),
}

/// One question as given to students, whatever the source.
pub(crate) struct Item {
    pub id: String,
    pub kind: String,
    pub prompt: String,
    pub points: Option<f64>,
}

/// One student's values for an item: whether they were given it, what they
/// wrote, and the points it earned.
pub(crate) struct Cell {
    pub given: bool,
    pub answer: Option<String>,
    pub points: Option<f64>,
}

/// Parses an export; `title` names the quiz.
pub fn parse(title: &str, text: &str) -> Result<Report, ReportError> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(text.trim_start_matches('\u{feff}').as_bytes());
    let rows: Vec<Vec<String>> = reader
        .records()
        .map(|r| r.map(|r| r.iter().map(str::to_owned).collect()))
        .collect::<Result<_, _>>()?;
    let Some((header, data)) = rows.split_first() else {
        return Err(ReportError::Layout("the file is empty".into()));
    };
    let (items, cells, people) = if header.iter().any(|h| h == "ItemID") {
        new_quizzes(header, data)?
    } else {
        classic(header, data)?
    };
    if items.is_empty() {
        return Err(ReportError::Layout(
            "no questions found: export the quiz's Student Analysis report from Canvas".into(),
        ));
    }
    Ok(assemble(title, &items, cells, people))
}

/// Questions (bank items grouped into slots) and every student's answers,
/// from items in quiz order and each student's cells for them.
pub(crate) fn assemble(
    title: &str,
    items: &[Item],
    cells: Vec<Vec<Cell>>,
    people: Vec<(u64, String, Option<String>)>,
) -> Report {
    let given: Vec<HashSet<usize>> = cells
        .iter()
        .map(|row| (0..items.len()).filter(|&i| row[i].given).collect())
        .collect();
    let slots = quiz::infer_slots(items.len(), &given);
    let mut slot_of = vec![String::new(); items.len()];
    let questions = Questions {
        title: title.to_owned(),
        slots: slots
            .iter()
            .enumerate()
            .map(|(n, members)| {
                let label = format!("Q{}", n + 1);
                for &i in members {
                    slot_of[i].clone_from(&label);
                }
                Slot {
                    label,
                    // The variants of a slot are worth the same.
                    points: members.iter().find_map(|&i| items[i].points),
                    variants: members
                        .iter()
                        .map(|&i| Variant {
                            item_id: items[i].id.clone(),
                            kind: items[i].kind.clone(),
                            prompt: items[i].prompt.clone(),
                        })
                        .collect(),
                }
            })
            .collect(),
    };
    let students = people
        .into_iter()
        .zip(cells)
        .map(|((student_id, name, submitted_at), row)| StudentRow {
            student_id,
            answers: Answers {
                quiz: title.to_owned(),
                student: name.clone(),
                submitted_at,
                answers: row
                    .into_iter()
                    .enumerate()
                    .filter(|(_, c)| c.given)
                    .map(|(i, c)| Answer {
                        slot: slot_of[i].clone(),
                        item_id: items[i].id.clone(),
                        prompt: items[i].prompt.clone(),
                        answer: c.answer,
                        points: c.points,
                    })
                    .collect(),
            },
            name,
        })
        .collect();
    Report {
        questions,
        students,
    }
}

type Parsed = (
    Vec<Item>,
    Vec<Vec<Cell>>,
    Vec<(u64, String, Option<String>)>,
);

fn new_quizzes(header: &[String], data: &[Vec<String>]) -> Result<Parsed, ReportError> {
    let col = |name: &str| header.iter().position(|h| h == name);
    let (Some(name_col), Some(id_col)) = (col("Name"), col("ID")) else {
        return Err(ReportError::Layout("no Name and ID columns".into()));
    };
    let submitted_col = col("Submitted");
    let starts: Vec<usize> = header
        .iter()
        .enumerate()
        .filter(|(i, h)| *h == "ItemID" && header.get(i + 1).is_some_and(|t| t == "ItemType"))
        .map(|(i, _)| i)
        .collect();
    let mut items: Vec<Item> = starts
        .iter()
        .map(|&s| Item {
            id: String::new(),
            kind: String::new(),
            prompt: header.get(s + 2).cloned().unwrap_or_default(),
            points: None,
        })
        .collect();
    let mut cells = Vec::new();
    let mut people = Vec::new();
    for row in data.iter().filter(|r| r.len() > id_col) {
        let Ok(id) = row[id_col].trim().parse::<u64>() else {
            continue;
        };
        let get = |i: usize| row.get(i).map_or("", |v| v.as_str());
        let mut student = Vec::with_capacity(starts.len());
        for (n, &s) in starts.iter().enumerate() {
            if items[n].id.is_empty() && !get(s).is_empty() {
                get(s).clone_into(&mut items[n].id);
                get(s + 1).clone_into(&mut items[n].kind);
            }
            let answer = get(s + 2).trim();
            student.push(Cell {
                given: get(s + 4) != "Not Attempted",
                answer: (!answer.is_empty()).then(|| answer.to_owned()),
                points: get(s + 3).trim().parse().ok(),
            });
        }
        cells.push(student);
        people.push((
            id,
            get(name_col).to_owned(),
            submitted_col.and_then(|c| rfc3339(get(c))),
        ));
    }
    for (n, item) in items.iter_mut().enumerate() {
        if item.id.is_empty() {
            item.id = format!("item{}", n + 1);
        }
    }
    Ok((items, cells, people))
}

fn classic(header: &[String], data: &[Vec<String>]) -> Result<Parsed, ReportError> {
    let lower: Vec<String> = header.iter().map(|h| h.trim().to_lowercase()).collect();
    let col = |name: &str| lower.iter().position(|h| h == name);
    let (Some(name_col), Some(id_col)) = (col("name"), col("id")) else {
        return Err(ReportError::Layout(
            "neither a New Quizzes nor a classic quiz Student Analysis report".into(),
        ));
    };
    let submitted_col = col("submitted");
    // "<id>: <text>" answer columns, each followed by its points column.
    let mut items = Vec::new();
    let mut columns = Vec::new();
    for (i, h) in header.iter().enumerate() {
        let Some((id, prompt)) = h.split_once(": ") else {
            continue;
        };
        if id.chars().all(|c| c.is_ascii_digit()) && !id.is_empty() {
            let points_col = header
                .get(i + 1)
                .filter(|p| p.trim().parse::<f64>().is_ok())
                .map(|_| i + 1);
            items.push(Item {
                id: id.to_owned(),
                kind: String::new(),
                prompt: prompt.to_owned(),
                points: points_col.and_then(|p| header[p].trim().parse().ok()),
            });
            columns.push((i, points_col));
        }
    }
    let mut cells = Vec::new();
    let mut people = Vec::new();
    for row in data.iter().filter(|r| r.len() > id_col) {
        let Ok(id) = row[id_col].trim().parse::<u64>() else {
            continue;
        };
        let get = |i: usize| row.get(i).map_or("", |v| v.as_str());
        cells.push(
            columns
                .iter()
                .map(|&(a, p)| {
                    let answer = get(a).trim();
                    let points = p.and_then(|p| get(p).trim().parse().ok());
                    Cell {
                        // Classic reports leave both empty for questions a
                        // student was not given.
                        given: !answer.is_empty() || points.is_some(),
                        answer: (!answer.is_empty()).then(|| answer.to_owned()),
                        points,
                    }
                })
                .collect(),
        );
        people.push((
            id,
            get(name_col).to_owned(),
            submitted_col.and_then(|c| rfc3339(get(c))),
        ));
    }
    Ok((items, cells, people))
}

/// `2026-10-10 18:32:22 UTC` (or already RFC 3339) → `2026-10-10T18:32:22Z`.
fn rfc3339(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(t) = text.parse::<jiff::Timestamp>() {
        return Some(t.to_string());
    }
    let plain = text.trim_end_matches(" UTC").replace(' ', "T");
    format!("{plain}Z")
        .parse::<jiff::Timestamp>()
        .ok()
        .map(|t| t.to_string())
        .or_else(|| Some(text.to_owned()))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn new_quizzes_blocks_become_slots_with_variants() {
        let csv = "\u{feff}Name,ID,SectionIDs,SectionNames,Submitted,ElapsedTime,Attempt,\
            ItemID,ItemType,Variant A of one,EarnedPoints,Status,\
            ItemID,ItemType,Variant B of one,EarnedPoints,Status,\
            ItemID,ItemType,Question two,EarnedPoints,Status,\
            NumberOfCorrect,NumberOfIncorrect,NoResponse,PointsPossible,OverallScore\n\
            Ada Lovelace,10,1,S,2026-10-10 18:32:22 UTC,01:00:00,1,\
            101,essay,\"My answer, with a comma\",,Not Graded,\
            102,essay,,,Not Attempted,\
            103,essay,,,No Answer,0,0,1,10,0\n\
            Alan Turing,11,1,S,2026-10-10 19:00:00 UTC,01:00:00,1,\
            101,essay,,,Not Attempted,\
            102,essay,B answer,2,Not Graded,\
            103,essay,Two,,Not Graded,0,0,0,10,0\n";
        let report = parse("Midterm", csv).unwrap();
        let q = &report.questions;
        assert_eq!(q.slots.len(), 2);
        assert_eq!(q.slots[0].label, "Q1");
        let ids: Vec<&str> = q.slots[0]
            .variants
            .iter()
            .map(|v| v.item_id.as_str())
            .collect();
        assert_eq!(ids, ["101", "102"]);
        assert_eq!(q.slots[0].variants[1].prompt, "Variant B of one");
        assert_eq!(q.slots[1].variants[0].kind, "essay");

        let ada = &report.students[0];
        assert_eq!((ada.student_id, ada.name.as_str()), (10, "Ada Lovelace"));
        assert_eq!(
            ada.answers.submitted_at.as_deref(),
            Some("2026-10-10T18:32:22Z")
        );
        let given: Vec<(&str, &str, bool)> = ada
            .answers
            .answers
            .iter()
            .map(|a| (a.slot.as_str(), a.item_id.as_str(), a.is_blank()))
            .collect();
        assert_eq!(given, [("Q1", "101", false), ("Q2", "103", true)]);
        assert_eq!(
            ada.answers.answers[0].answer.as_deref(),
            Some("My answer, with a comma")
        );
        let alan = &report.students[1];
        assert_eq!(alan.answers.answers[0].item_id, "102");
        assert_eq!(alan.answers.answers[0].points, Some(2.0));
    }

    #[test]
    fn classic_reports_pair_answers_with_points() {
        let csv = "name,id,sis_id,section,section_id,section_sis_id,submitted,attempt,\
            \"501: What is an agent?\",2.0,\"502: Name a sensor\",1.0,n correct,n incorrect,score\n\
            Ada Lovelace,10,,S,1,,2026-10-10T18:32:22Z,1,Something that acts,1.5,,,0,0,1.5\n\
            Alan Turing,11,,S,1,,2026-10-10T19:00:00Z,1,,,Camera,1.0,1,0,1\n";
        let report = parse("Quiz", csv).unwrap();
        // Nobody answered both, so the two questions look like one bank:
        // with real classes, most students answer every question.
        assert_eq!(report.questions.slots.len(), 1);
        assert_eq!(report.questions.slots[0].points, Some(2.0));
        let ada = &report.students[0].answers;
        assert_eq!(ada.answers[0].item_id, "501");
        assert_eq!(ada.answers[0].points, Some(1.5));
        assert_eq!(report.students[1].answers.answers[0].item_id, "502");
    }

    #[test]
    fn something_else_is_refused() {
        let err = parse("Q", "a,b\n1,2\n").unwrap_err().to_string();
        assert!(err.contains("Student Analysis"), "{err}");
    }
}

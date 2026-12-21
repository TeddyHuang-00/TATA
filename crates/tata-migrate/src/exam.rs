//! v1 exams (`[exam]` in `config.toml`) become quizzes. Each student's exam
//! markdown, as v1 wrote it from the quiz report, becomes their answers; the
//! v1 variant key (`[[variant_key]]`) becomes `quiz/key.toml`.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use tata_core::{
    quiz::{self, Answer, Answers, Key, KeyQuestion, KeyVersion, Questions, Slot, Variant},
    workspace::Assignment,
};

use crate::{Result, write};

/// What v1 left of one exam.
pub(crate) struct Exam {
    pub questions: Questions,
    pub students: BTreeMap<u64, Answers>,
}

/// Reads every student's exam markdown (`raw/<id>.md`).
pub(crate) fn read(title: &str, raw: &BTreeMap<u64, Vec<(PathBuf, String)>>) -> Exam {
    let mut students = BTreeMap::new();
    let mut slots: Vec<Slot> = Vec::new();
    for (&id, files) in raw {
        let Some((name, answers)) = files
            .iter()
            .filter(|(_, n)| n.to_lowercase().ends_with(".md"))
            .find_map(|(path, _)| parse_student(&std::fs::read_to_string(path).ok()?))
        else {
            continue;
        };
        for (answer, prompt) in &answers {
            let at = slots
                .iter()
                .position(|s| s.label == answer.slot)
                .unwrap_or_else(|| {
                    slots.push(Slot {
                        label: answer.slot.clone(),
                        points: None,
                        variants: Vec::new(),
                    });
                    slots.len() - 1
                });
            if !slots[at]
                .variants
                .iter()
                .any(|v| v.item_id == answer.item_id)
            {
                slots[at].variants.push(Variant {
                    item_id: answer.item_id.clone(),
                    kind: "essay".into(),
                    prompt: prompt.clone(),
                });
            }
        }
        students.insert(
            id,
            Answers {
                quiz: title.to_owned(),
                student: name,
                submitted_at: None,
                answers: answers.into_iter().map(|(a, _)| a).collect(),
            },
        );
    }
    slots.sort_by_key(|s| question_number(&s.label));
    Exam {
        questions: Questions {
            title: title.to_owned(),
            slots,
        },
        students,
    }
}

/// One v1 exam file: `# … — Name (id)`, then per question
/// `## Q3 variant B (item 1221660, status Not Graded)` with `### Question`
/// and `### Response` under it.
fn parse_student(text: &str) -> Option<(String, Vec<(Answer, String)>)> {
    let mut lines = text.lines().peekable();
    let name = lines
        .peek()
        .and_then(|l| l.strip_prefix("# "))
        .and_then(|l| l.rsplit_once(" — ").map(|(_, rest)| rest))
        .and_then(|rest| {
            rest.rsplit_once(" (")
                .map(|(name, _)| name.trim().to_owned())
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    let mut current: Option<(String, String, String, Vec<&str>)> = None;
    let finish = |(slot, item, status, body): (String, String, String, Vec<&str>)| {
        let body = body.join("\n");
        let question_at = body.find("### Question")?;
        let response_at = body.find("### Response")?;
        let prompt = body
            .get(question_at + "### Question".len()..response_at)?
            .trim()
            .to_owned();
        let response = body[response_at + "### Response".len()..].trim().to_owned();
        let blank = response.is_empty() || status == "No Answer";
        Some((
            Answer {
                slot,
                item_id: item,
                prompt: prompt.clone(),
                answer: (!blank).then_some(response),
                points: None,
            },
            prompt,
        ))
    };
    for line in lines {
        if let Some(heading) = question_heading(line) {
            if let Some(done) = current.take().and_then(finish) {
                out.push(done);
            }
            current = Some((heading.0, heading.1, heading.2, Vec::new()));
        } else if let Some((_, _, _, body)) = &mut current {
            body.push(line);
        }
    }
    if let Some(done) = current.and_then(finish) {
        out.push(done);
    }
    (!out.is_empty()).then_some((name, out))
}

/// `## Q3 variant B (item 1221660, status Not Graded)` → `("Q3", "1221660",
/// "Not Graded")`.
fn question_heading(line: &str) -> Option<(String, String, String)> {
    let rest = line.strip_prefix("## Q")?;
    let (number, rest) = rest.split_once(" variant ")?;
    let n: u32 = number.trim().parse().ok()?;
    let (_, rest) = rest.split_once(" (item ")?;
    let (item, rest) = rest.split_once(", status ")?;
    let status = rest.strip_suffix(')')?;
    Some((
        format!("Q{n}"),
        item.trim().to_owned(),
        status.trim().to_owned(),
    ))
}

fn question_number(label: &str) -> u32 {
    label.trim_start_matches('Q').parse().unwrap_or(u32::MAX)
}

/// The v1 variant key as a v2 key: each `[[variant_key]]` becomes a version
/// of its question.
pub(crate) fn key(path: &Path) -> std::result::Result<Key, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let table: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| format!("{}: {}", path.display(), e.message()))?;
    let mut by_question: BTreeMap<u32, Vec<KeyVersion>> = BTreeMap::new();
    for entry in table
        .get("variant_key")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
    {
        let question = entry
            .get("question")
            .and_then(toml::Value::as_integer)
            .and_then(|n| u32::try_from(n).ok());
        let item = entry.get("item_id").and_then(|v| {
            v.as_str()
                .map(str::to_owned)
                .or_else(|| v.as_integer().map(|n| n.to_string()))
        });
        let answer = entry.get("text").and_then(toml::Value::as_str);
        if let (Some(question), Some(item), Some(answer)) = (question, item, answer) {
            by_question.entry(question).or_default().push(KeyVersion {
                item,
                answer: answer.trim().to_owned(),
            });
        }
    }
    Ok(Key {
        question: by_question
            .into_iter()
            .map(|(n, version)| KeyQuestion {
                label: format!("Q{n}"),
                answer: String::new(),
                version,
            })
            .collect(),
    })
}

/// Writes the quiz's questions, each student's answers, and the key.
pub(crate) fn save(assignment: &Assignment, exam: &Exam, key: Option<&Key>) -> Result<()> {
    write(
        &assignment.dir.join(quiz::QUESTIONS_FILE),
        to_json(&exam.questions).as_bytes(),
    )?;
    for (id, answers) in &exam.students {
        write(
            &assignment.raw_dir().join(id.to_string()).join(quiz::FILE),
            to_json(answers).as_bytes(),
        )?;
    }
    if let Some(key) = key {
        let text = toml::to_string(key).unwrap_or_default();
        write(
            &assignment.dir.join(quiz::KEY_FILE),
            format!("# From the v1 exam's variant key.\n{text}").as_bytes(),
        )?;
    }
    Ok(())
}

fn to_json(value: &impl serde::Serialize) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default() + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_v1_exam_file_becomes_answers() {
        let text = "# Midterm — Ada Lovelace (10)\n\n\
            ## Q1 variant A (item 501, status Not Graded)\n\n### Question\n\nWhat acts?\n\n\
            ### Response\n\nAn agent.\n\n\
            ## Q2 variant B (item 602, status No Answer)\n\n### Question\n\nName one.\n\n\
            ### Response\n\n\n";
        let (name, answers) = parse_student(text).unwrap();
        assert_eq!(name, "Ada Lovelace");
        let got: Vec<(&str, &str, &str, Option<&str>)> = answers
            .iter()
            .map(|(a, _)| {
                (
                    a.slot.as_str(),
                    a.item_id.as_str(),
                    a.prompt.as_str(),
                    a.answer.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("Q1", "501", "What acts?", Some("An agent.")),
                ("Q2", "602", "Name one.", None)
            ]
        );
        assert!(parse_student("# Notes\n\nnothing here").is_none());
    }
}

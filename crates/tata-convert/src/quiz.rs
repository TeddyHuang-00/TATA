//! A student's quiz answers (`quiz.json`) as Markdown, one section per
//! question.
//!
//! Each section starts with a question mark (`<!-- tata:question Q3 -->`)
//! so grading can take questions one at a time. The question text is quoted
//! between context markers: the model reads it, similarity leaves it out.

use tata_core::{
    discussion::{CONTEXT_END, CONTEXT_START},
    quiz::{Answers, QUESTION_MARK},
};

use crate::{ConvertError, html};

pub fn convert(json: &str) -> Result<String, ConvertError> {
    let answers: Answers = serde_json::from_str(json)
        .map_err(|e| ConvertError::Invalid(format!("not a quiz file: {e}")))?;
    Ok(render(&answers))
}

pub fn render(answers: &Answers) -> String {
    let blank = answers.answers.iter().filter(|a| a.is_blank()).count();
    let mut out = vec![format!("# {}: {}", answers.quiz, answers.student)];
    let total = answers.answers.len();
    out.push(if blank == 0 {
        format!("{} answered all {total} questions.", answers.student)
    } else {
        format!(
            "{} answered {} of {total} questions.",
            answers.student,
            total - blank
        )
    });
    for answer in &answers.answers {
        out.push(format!(
            "{QUESTION_MARK}{} -->\n## {}",
            answer.slot, answer.slot
        ));
        let prompt = html::to_markdown(&answer.prompt);
        if !prompt.trim().is_empty() {
            let quoted: Vec<String> = format!("**Question:**\n\n{prompt}")
                .lines()
                .map(|l| {
                    if l.is_empty() {
                        ">".to_owned()
                    } else {
                        format!("> {l}")
                    }
                })
                .collect();
            out.push(format!(
                "{CONTEXT_START}\n{}\n{CONTEXT_END}",
                quoted.join("\n")
            ));
        }
        out.push(match answer.answer.as_deref().map(html::to_markdown) {
            Some(text) if !text.trim().is_empty() => text,
            _ => "*No answer.*".to_owned(),
        });
    }
    out.join("\n\n")
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use tata_core::{
        discussion::strip_context,
        quiz::{Answer, sections},
    };

    use super::*;

    fn answers() -> Answers {
        Answers {
            quiz: "Midterm".into(),
            student: "Ada".into(),
            submitted_at: None,
            answers: vec![
                Answer {
                    slot: "Q1".into(),
                    item_id: "101".into(),
                    prompt: "<p>What is an agent?</p>".into(),
                    answer: Some("Something that acts.".into()),
                    points: None,
                },
                Answer {
                    slot: "Q2".into(),
                    item_id: "103".into(),
                    prompt: "Name a sensor.".into(),
                    answer: None,
                    points: None,
                },
            ],
        }
    }

    #[test]
    fn each_question_gets_a_marked_section() {
        let md = render(&answers());
        assert_eq!(
            md,
            "# Midterm: Ada\n\nAda answered 1 of 2 questions.\n\n\
             <!-- tata:question Q1 -->\n## Q1\n\n\
             <!-- tata:context -->\n> **Question:**\n>\n> What is an agent?\n<!-- /tata:context -->\n\n\
             Something that acts.\n\n\
             <!-- tata:question Q2 -->\n## Q2\n\n\
             <!-- tata:context -->\n> **Question:**\n>\n> Name a sensor.\n<!-- /tata:context -->\n\n\
             *No answer.*"
        );
        let parts = sections(&md);
        assert_eq!(parts.len(), 2);
        assert!(parts[0].1.contains("Something that acts."));
        assert!(!strip_context(&md).contains("What is an agent"));
    }
}

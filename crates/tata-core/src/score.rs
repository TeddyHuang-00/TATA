//! Turning a grading response into points and a feedback report.
//!
//! [`score`] does the arithmetic and returns structured [`ScoreRow`]s (what
//! the review screen shows); [`ScoreReport::render`] formats them for
//! students as Markdown, plain text, or HTML.

use std::{collections::BTreeMap, fmt::Write as _};

use serde::{Deserialize, Serialize};

use crate::rubric::{Rubric, fmt_pts};

/// Feedback exam mode writes for a blank answer. A question whose criteria
/// *all* carry it is shown as one row.
pub const NOT_ANSWERED: &str = "No answer submitted.";

/// The model's verdict on one criterion.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CriterionGrade {
    /// A level label from the criterion's rating scale.
    pub rating: String,
    #[serde(default)]
    pub feedback: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain_of_thought: Option<String>,
    /// For a criterion that rates items one by one, each item's rating;
    /// `rating` is what they combine to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<ItemRating>,
}

/// One item's rating under a criterion that rates items one by one.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ItemRating {
    /// Which item, as the model names it ("Reply to Alan").
    pub item: String,
    pub rating: String,
}

/// A whole grading response, keyed by criterion slug.
pub type GradeResponse = BTreeMap<String, CriterionGrade>;

/// How much of the rubric a report shows.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReportDetail {
    /// Every criterion.
    #[default]
    Full,
    /// Only criteria that lost points.
    Slim,
}

/// Output format of a report.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReportStyle {
    #[default]
    Markdown,
    Plain,
    Html,
}

impl ReportStyle {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Plain => "txt",
            Self::Html => "html",
        }
    }
}

/// One scored criterion.
#[derive(Clone, Debug, PartialEq)]
pub struct ScoreRow {
    /// Criterion slug (the key in the grading response).
    pub slug: String,
    pub name: String,
    pub rating: String,
    pub feedback: Option<String>,
    pub points: f64,
    pub max_points: f64,
    /// The question the criterion belongs to, if any.
    pub question: Option<String>,
}

impl ScoreRow {
    pub fn is_full_marks(&self) -> bool {
        self.points >= self.max_points
    }
}

/// A scored submission.
#[derive(Clone, Debug, PartialEq)]
pub struct ScoreReport {
    pub rows: Vec<ScoreRow>,
    pub total: f64,
    pub max: f64,
}

#[derive(Clone, Debug, Eq, thiserror::Error, PartialEq)]
pub enum ScoreError {
    #[error("criterion '{name}' (id '{slug}') is missing from the grading response")]
    Missing { name: String, slug: String },
    #[error("criterion '{name}': rating '{rating}' is not on its {scale} scale")]
    UnknownRating {
        name: String,
        rating: String,
        scale: String,
    },
}

/// Scores `response` against `rubric`.
pub fn score(rubric: &Rubric, response: &GradeResponse) -> Result<ScoreReport, ScoreError> {
    let mut rows = Vec::with_capacity(rubric.criteria.len());
    for criterion in &rubric.criteria {
        // Loaded rubrics are validated, so every slug exists.
        let slug = criterion.slug().unwrap_or_default();
        let grade = response.get(&slug).ok_or_else(|| ScoreError::Missing {
            name: criterion.name.clone(),
            slug: slug.clone(),
        })?;
        let points =
            criterion
                .points_for_label(&grade.rating)
                .ok_or_else(|| ScoreError::UnknownRating {
                    name: criterion.name.clone(),
                    rating: grade.rating.clone(),
                    scale: criterion.rating.to_string(),
                })?;
        rows.push(ScoreRow {
            slug,
            name: criterion.name.clone(),
            rating: grade.rating.trim().to_owned(),
            feedback: grade.feedback.clone(),
            points,
            max_points: criterion.pts,
            question: criterion.question.clone(),
        });
    }
    let total = rows.iter().map(|r| r.points).sum();
    Ok(ScoreReport {
        rows,
        total,
        max: rubric.max_points(),
    })
}

/// Question number of an exam criterion named like `"Q3.1 …"`.
fn question_number(name: &str) -> Option<u32> {
    let rest = name.trim().strip_prefix('Q')?;
    let digits_end = rest.find(|c: char| !c.is_ascii_digit())?;
    if digits_end == 0 || !rest[digits_end..].starts_with('.') {
        return None;
    }
    rest[..digits_end].parse().ok()
}

impl ScoreRow {
    /// The question this row belongs to: the criterion's own, else read
    /// from a name like `"Q3.1 …"`.
    pub fn question_label(&self) -> Option<String> {
        self.question
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_owned)
            .or_else(|| question_number(&self.name).map(|q| format!("Q{q}")))
    }
}

fn is_blank(row: &ScoreRow) -> bool {
    row.feedback.as_deref().map(str::trim) == Some(NOT_ANSWERED)
}

/// A row as displayed: fully blank exam questions are folded into one.
struct DisplayRow<'a> {
    name: String,
    rating: &'a str,
    feedback: Option<&'a str>,
    points: f64,
    max_points: f64,
}

impl ScoreReport {
    /// Rows as shown to students: every criterion, except that an exam
    /// question whose criteria were all left blank collapses into one row.
    fn display_rows(&self, detail: ReportDetail) -> Vec<DisplayRow<'_>> {
        let mut by_question: BTreeMap<String, Vec<&ScoreRow>> = BTreeMap::new();
        for row in &self.rows {
            if let Some(q) = row.question_label() {
                by_question.entry(q).or_default().push(row);
            }
        }
        let blank: BTreeMap<String, f64> = by_question
            .into_iter()
            .filter(|(_, rows)| rows.iter().all(|r| is_blank(r)))
            .map(|(q, rows)| (q, rows.iter().map(|r| r.max_points).sum()))
            .collect();

        let mut shown = Vec::new();
        let mut folded: Vec<String> = Vec::new();
        for row in &self.rows {
            if detail == ReportDetail::Slim && row.is_full_marks() {
                continue;
            }
            let blank_question = row
                .question_label()
                .and_then(|q| blank.get(&q).map(|m| (q, *m)));
            match blank_question {
                Some((q, max_points)) => {
                    if folded.contains(&q) {
                        continue;
                    }
                    shown.push(DisplayRow {
                        name: q.clone(),
                        rating: &row.rating,
                        feedback: Some(NOT_ANSWERED),
                        points: 0.0,
                        max_points,
                    });
                    folded.push(q);
                }
                None => shown.push(DisplayRow {
                    name: row.name.clone(),
                    rating: &row.rating,
                    feedback: row.feedback.as_deref(),
                    points: row.points,
                    max_points: row.max_points,
                }),
            }
        }
        shown
    }

    /// Formats the report for a student. `title` is usually the submission
    /// name.
    pub fn render(&self, title: &str, style: ReportStyle, detail: ReportDetail) -> String {
        let rows = self.display_rows(detail);
        let all_full = detail == ReportDetail::Slim && rows.is_empty();
        let total = format!("{:.1}/{:.1}", self.total, self.max);
        let mut out = String::new();
        let feedback_of = |r: &DisplayRow<'_>| {
            r.feedback
                .filter(|f| !f.trim().is_empty())
                .unwrap_or("No additional feedback.")
                .to_owned()
        };
        match style {
            ReportStyle::Markdown => {
                let _ = writeln!(out, "## Grading Summary: {title}\n");
                if all_full {
                    out.push_str("- All criteria received full marks.\n");
                }
                for r in &rows {
                    let _ = writeln!(
                        out,
                        "### {} ({:.1}/{} pts)\n**Rating**: {}\n**Feedback**: {}\n",
                        r.name,
                        r.points,
                        fmt_pts(r.max_points),
                        r.rating.to_uppercase(),
                        feedback_of(r)
                    );
                }
                let _ = write!(out, "### Total Score: {total}");
            }
            ReportStyle::Plain => {
                let _ = writeln!(out, "Grading Summary: {title}");
                if all_full {
                    out.push_str("- All criteria received full marks.\n");
                }
                for r in &rows {
                    let _ = writeln!(
                        out,
                        "- {} ({:.1}/{} pts)\n  - Rating: {}\n  - Feedback: {}",
                        r.name,
                        r.points,
                        fmt_pts(r.max_points),
                        r.rating.to_uppercase(),
                        feedback_of(r)
                    );
                }
                let _ = write!(out, "Total Score: {total}");
            }
            ReportStyle::Html => {
                let _ = write!(
                    out,
                    "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
                     <title>Grading Summary</title>\n<style>{HTML_STYLE}</style>\n</head>\n<body>\n\
                     <h1>Grading Summary: {}</h1>\n",
                    escape_html(title)
                );
                if all_full {
                    out.push_str("<p>All criteria received full marks.</p>\n");
                }
                for r in &rows {
                    let _ = writeln!(
                        out,
                        "<section class=\"criterion\"><h3>{} ({:.1}/{} pts)</h3>\
                         <p><strong>Rating:</strong> {}</p>\
                         <p><strong>Feedback:</strong> {}</p></section>",
                        escape_html(&r.name),
                        r.points,
                        fmt_pts(r.max_points),
                        escape_html(&r.rating.to_uppercase()),
                        escape_html(&feedback_of(r))
                    );
                }
                let _ = write!(
                    out,
                    "<footer>Total Score: {total}</footer>\n</body>\n</html>"
                );
            }
        }
        out
    }
}

const HTML_STYLE: &str = "body{font-family:system-ui,sans-serif;max-width:900px;margin:2rem auto;\
padding:0 1rem;line-height:1.5}h1,h2,h3{margin:0.6rem 0}section.criterion{border:1px solid #ddd;\
border-radius:8px;padding:0.8rem 1rem;margin:0.8rem 0}footer{margin-top:1.5rem;font-weight:700}";

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // expected values are exact binary fractions
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    const EXAM_RUBRIC: &str = r#"
        [[criterion]]
        name = "Q1.1 first"
        desc = "d"
        rating = "ternary"
        pts = 10
        [[criterion]]
        name = "Q1.2 second"
        desc = "d"
        rating = "binary"
        pts = 10
        [[criterion]]
        name = "Q2.1 third"
        desc = "d"
        rating = "ternary"
        pts = 15
        [[criterion]]
        name = "Q2.2 fourth"
        desc = "d"
        rating = "binary"
        pts = 5
    "#;

    fn grade(rating: &str, feedback: &str) -> CriterionGrade {
        CriterionGrade {
            rating: rating.into(),
            feedback: Some(feedback.into()),
            chain_of_thought: None,
            items: Vec::new(),
        }
    }

    fn exam_response(q2: (&str, &str)) -> GradeResponse {
        BTreeMap::from([
            ("q1_1_first".into(), grade("correct", "ok")),
            ("q1_2_second".into(), grade("incorrect", "no")),
            ("q2_1_third".into(), grade("incorrect", q2.0)),
            ("q2_2_fourth".into(), grade("incorrect", q2.1)),
        ])
    }

    fn md(report: &ScoreReport) -> String {
        report.render("s", ReportStyle::Markdown, ReportDetail::Full)
    }

    #[test]
    fn fully_blank_question_renders_one_row() {
        let rubric: Rubric = EXAM_RUBRIC.parse().unwrap();
        let report = score(&rubric, &exam_response((NOT_ANSWERED, NOT_ANSWERED))).unwrap();
        assert_eq!(report.total, 10.0);
        let text = md(&report);
        assert!(text.contains("### Q1.1 first (10.0/10 pts)"), "{text}");
        assert!(text.contains("### Q1.2 second (0.0/10 pts)"));
        assert!(text.contains("### Q2 (0.0/20 pts)"));
        assert!(!text.contains("Q2.1") && !text.contains("Q2.2"));
        assert!(text.ends_with("### Total Score: 10.0/40.0"));
    }

    #[test]
    fn a_question_field_groups_criteria_whatever_their_names() {
        let rubric: Rubric = "[[criterion]]\nname='Accuracy'\ndesc='d'\nrating='binary'\npts=3\n\
             question='Q4'\n\
             [[criterion]]\nname='Interpretation'\ndesc='d'\nrating='binary'\npts=2\n\
             question='Q4'\n"
            .parse()
            .unwrap();
        let blank = |rating: &str| CriterionGrade {
            rating: rating.into(),
            feedback: Some(NOT_ANSWERED.into()),
            chain_of_thought: None,
            items: Vec::new(),
        };
        let response = BTreeMap::from([
            ("accuracy".into(), blank("incorrect")),
            ("interpretation".into(), blank("incorrect")),
        ]);
        let report = score(&rubric, &response).unwrap();
        assert_eq!(report.rows[0].question_label().as_deref(), Some("Q4"));
        let text = md(&report);
        assert!(text.contains("### Q4 (0.0/5 pts)"), "{text}");
        assert!(!text.contains("Accuracy"));
        // The field survives a round trip through TOML.
        assert!(rubric.to_toml().contains("question = \"Q4\""));
    }

    #[test]
    fn partially_blank_question_does_not_collapse() {
        let rubric: Rubric = EXAM_RUBRIC.parse().unwrap();
        let report = score(&rubric, &exam_response((NOT_ANSWERED, "marked wrong"))).unwrap();
        let control = score(&rubric, &exam_response(("wrong", "wrong"))).unwrap();
        assert_eq!(report.total, control.total);
        let text = md(&report);
        assert!(text.contains("### Q2.1 third (0.0/15 pts)"));
        assert!(text.contains("### Q2.2 fourth (0.0/5 pts)"));
        assert!(!text.contains("### Q2 ("));
    }

    #[test]
    fn markdown_matches_python_layout() {
        let rubric: Rubric = "[[criterion]]\nname='A'\ndesc='d'\nrating='ternary'\npts=4\n"
            .parse()
            .unwrap();
        let response = BTreeMap::from([(
            "a".into(),
            CriterionGrade {
                rating: "partial".into(),
                feedback: None,
                chain_of_thought: None,
                items: Vec::new(),
            },
        )]);
        let report = score(&rubric, &response).unwrap();
        assert_eq!(
            md(&report),
            "## Grading Summary: s\n\n### A (2.0/4 pts)\n**Rating**: PARTIAL\n\
             **Feedback**: No additional feedback.\n\n### Total Score: 2.0/4.0"
        );
    }

    #[test]
    fn slim_hides_full_marks_and_says_so_when_empty() {
        let rubric: Rubric = "[[criterion]]\nname='A'\ndesc='d'\nrating='binary'\npts=1\n"
            .parse()
            .unwrap();
        let response = BTreeMap::from([("a".into(), grade("correct", "fine"))]);
        let report = score(&rubric, &response).unwrap();
        let plain = report.render("s", ReportStyle::Plain, ReportDetail::Slim);
        assert_eq!(
            plain,
            "Grading Summary: s\n- All criteria received full marks.\nTotal Score: 1.0/1.0"
        );
    }

    #[test]
    fn html_escapes_student_text() {
        let rubric: Rubric = "[[criterion]]\nname='A'\ndesc='d'\nrating='binary'\npts=1\n"
            .parse()
            .unwrap();
        let response = BTreeMap::from([("a".into(), grade("incorrect", "<script>x</script>"))]);
        let html =
            score(&rubric, &response)
                .unwrap()
                .render("<b>", ReportStyle::Html, ReportDetail::Full);
        assert!(html.contains("&lt;script&gt;x&lt;/script&gt;"));
        assert!(html.contains("Grading Summary: &lt;b&gt;"));
        assert!(!html.contains("<script>"));
    }

    #[test]
    fn missing_and_unknown_ratings_are_errors() {
        let rubric: Rubric = "[[criterion]]\nname='A'\ndesc='d'\nrating='binary'\npts=1\n"
            .parse()
            .unwrap();
        assert!(matches!(
            score(&rubric, &GradeResponse::new()),
            Err(ScoreError::Missing { .. })
        ));
        let bad = BTreeMap::from([("a".into(), grade("partial", ""))]);
        assert!(matches!(
            score(&rubric, &bad),
            Err(ScoreError::UnknownRating { .. })
        ));
    }

    #[test]
    fn question_number_parsing() {
        assert_eq!(question_number("Q12.3 x"), Some(12));
        assert_eq!(question_number(" Q1. x"), Some(1));
        assert_eq!(question_number("Q.1"), None);
        assert_eq!(question_number("Quality"), None);
        assert_eq!(question_number("Q3 x"), None);
    }
}

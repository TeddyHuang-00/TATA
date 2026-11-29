//! Publishing grades to Canvas: a grading rubric plus each student's score
//! and per-criterion assessment.
//!
//! [`plan`] only reads Canvas and says exactly what would happen; [`execute`]
//! performs a plan and then re-reads Canvas to verify every row. Callers
//! (the service layer) only execute when the user explicitly confirms.
//!
//! What students see is deliberately minimal: criterion names and generic
//! rating labels (Correct/Partial/Incorrect for coding work, Perfect/Flawed/
//! Invalid otherwise) — never criterion descriptions, prompts, or the model's
//! reasoning. Feedback is the effective feedback (a TA's edit when present).

use std::collections::HashMap;

use serde_json::json;
use tata_core::rubric::{Criterion, Grading, RatingLevel, Rubric};

use crate::{CanvasClient, CanvasError, models};

const EPS: f64 = 1e-6;
/// Canvas cuts long criterion names; a stored prefix this long still matches.
const TRUNCATED_NAME_MIN: usize = 20;

#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    #[error(transparent)]
    Canvas(#[from] CanvasError),
    #[error("{0}")]
    Mismatch(String),
}

/// A rating as students see it.
#[derive(Clone, Debug, PartialEq)]
pub struct PublicRating {
    /// The rubric's own level label (what grades are recorded in).
    pub level: String,
    /// Generic label shown on Canvas.
    pub label: String,
    pub points: f64,
}

/// A criterion as it exists on Canvas.
#[derive(Clone, Debug, PartialEq)]
pub struct PublicCriterion {
    pub name: String,
    pub points: f64,
    /// Highest level first.
    pub ratings: Vec<PublicRating>,
}

impl PublicCriterion {
    fn points_for(&self, level: &str) -> Option<f64> {
        self.ratings
            .iter()
            .find(|r| r.level.eq_ignore_ascii_case(level.trim()))
            .map(|r| r.points)
    }
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// Compact number for Canvas fields (`3.0` → `3`, `2.5` → `2.5`).
fn num(x: f64) -> String {
    let r = round2(x);
    if r.fract() == 0.0 {
        format!("{r:.0}")
    } else {
        format!("{r}")
    }
}

/// Rounds criterion points to the half-point grid, keeping the total.
fn snap_half(points: &[f64], total: f64) -> Vec<f64> {
    let mut snapped: Vec<f64> = points
        .iter()
        .map(|p| (p * 2.0 + 0.5).floor() / 2.0)
        .collect();
    let diff = round2(total - snapped.iter().sum::<f64>());
    // Like Python's max(): the first of equal largest criteria absorbs the
    // drift.
    let largest = (0..snapped.len()).fold(None, |best: Option<usize>, i| match best {
        Some(b) if snapped[b] >= snapped[i] => Some(b),
        _ => Some(i),
    });
    if diff != 0.0
        && let Some(largest) = largest
    {
        snapped[largest] = round2(snapped[largest] + diff);
    }
    snapped
}

fn labels(count: usize, coding: bool) -> Vec<&'static str> {
    let (top, middle, bottom) = if coding {
        ("Correct", "Partial", "Incorrect")
    } else {
        ("Perfect", "Flawed", "Invalid")
    };
    let mut out = vec![top];
    out.extend(std::iter::repeat_n(middle, count.saturating_sub(2)));
    out.push(bottom);
    out
}

/// The rubric rescaled to `points_possible`. Non-custom criteria use
/// half-up partial credit so no rating step is smaller than half a point.
pub fn build_criteria(
    rubric: &Rubric,
    points_possible: f64,
    coding: bool,
) -> Result<Vec<PublicCriterion>, PublishError> {
    let local_total = rubric.max_points();
    if local_total <= 0.0 {
        return Err(PublishError::Mismatch(
            "the rubric's criteria add up to zero points".into(),
        ));
    }
    let scale = points_possible / local_total;
    let raw: Vec<f64> = rubric.criteria.iter().map(|c| c.pts * scale).collect();
    let snapped = snap_half(&raw, points_possible);
    Ok(rubric
        .criteria
        .iter()
        .zip(snapped)
        .map(|(criterion, pts)| {
            let public = Criterion {
                pts,
                grading: if criterion.grading == Grading::Custom {
                    Grading::Custom
                } else {
                    Grading::HalfUp
                },
                custom_scale: criterion
                    .custom_scale
                    .as_ref()
                    .map(|s| s.iter().map(|v| round2(v * scale)).collect()),
                ..criterion.clone()
            };
            let levels = criterion.rating.levels();
            let names = labels(levels.len(), coding);
            let ratings = (0..levels.len())
                .rev()
                .zip(names)
                .map(|(i, label)| PublicRating {
                    level: levels[i].label.to_owned(),
                    label: label.to_owned(),
                    points: round2(public.points_for(RatingLevel(i))),
                })
                .collect();
            PublicCriterion {
                name: criterion.name.clone(),
                points: pts,
                ratings,
            }
        })
        .collect())
}

/// Indexed form fields for `POST /courses/:id/rubrics`.
fn rubric_form(
    criteria: &[PublicCriterion],
    assignment_id: u64,
    title: &str,
) -> Vec<(String, String)> {
    let mut form = vec![
        ("rubric[title]".to_owned(), title.to_owned()),
        (
            "rubric[free_form_criterion_comments]".to_owned(),
            "false".to_owned(),
        ),
    ];
    for (i, c) in criteria.iter().enumerate() {
        let prefix = format!("rubric[criteria][{i}]");
        form.push((format!("{prefix}[description]"), c.name.clone()));
        form.push((format!("{prefix}[points]"), num(c.points)));
        for (j, r) in c.ratings.iter().enumerate() {
            form.push((
                format!("{prefix}[ratings][{j}][description]"),
                r.label.clone(),
            ));
            form.push((format!("{prefix}[ratings][{j}][points]"), num(r.points)));
        }
    }
    form.extend([
        (
            "rubric_association[association_id]".to_owned(),
            assignment_id.to_string(),
        ),
        (
            "rubric_association[association_type]".to_owned(),
            "Assignment".to_owned(),
        ),
        // Must be the string "1": Canvas compares the parameter to 1.
        (
            "rubric_association[use_for_grading]".to_owned(),
            "1".to_owned(),
        ),
        (
            "rubric_association[purpose]".to_owned(),
            "grading".to_owned(),
        ),
    ]);
    form
}

/// A student's effective grade, in rubric order: (level label, feedback).
#[derive(Clone, Debug)]
pub struct StudentGrade {
    pub student_id: u64,
    pub ratings: Vec<(String, Option<String>)>,
}

/// One grade as it will be posted.
#[derive(Clone, Debug, PartialEq)]
pub struct PlannedGrade {
    pub student_id: u64,
    pub score: f64,
    /// Points and comment per criterion, in rubric order.
    pub criteria: Vec<(f64, String)>,
    /// The score Canvas currently has, if any.
    pub current: Option<f64>,
}

/// Exactly what publishing would do.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub course_id: u64,
    pub assignment_id: u64,
    pub title: String,
    pub points_possible: f64,
    pub criteria: Vec<PublicCriterion>,
    /// Rubric already attached on Canvas (reused, after checking it matches).
    pub existing_rubric: Option<u64>,
    pub grades: Vec<PlannedGrade>,
    /// Graded locally but not postable, with the reason.
    pub skipped: Vec<(u64, String)>,
    /// Never submitted: marked "missing" so Canvas's missing policy applies.
    pub mark_missing: Vec<u64>,
    /// Already carry a late deduction on Canvas (kept on re-post).
    pub late_deductions: Vec<u64>,
}

/// Reads Canvas and builds the plan. Writes nothing.
pub async fn plan(
    client: &CanvasClient,
    course_id: u64,
    assignment_id: u64,
    rubric: &Rubric,
    coding: bool,
    grades: &[StudentGrade],
) -> Result<Plan, PublishError> {
    let assignment = client.assignment(course_id, assignment_id).await?;
    let points_possible = assignment
        .points_possible
        .filter(|p| *p > 0.0)
        .ok_or_else(|| {
            PublishError::Mismatch(
                "the Canvas assignment has no points possible; set them on Canvas first".into(),
            )
        })?;
    let criteria = build_criteria(rubric, points_possible, coding)?;
    let submissions: HashMap<u64, models::Submission> = client
        .submissions_with_assessments(course_id, assignment_id)
        .await?
        .into_iter()
        .map(|s| (s.user_id, s))
        .collect();

    let mut planned = Vec::new();
    let mut skipped = Vec::new();
    for grade in grades {
        let Some(sub) = submissions.get(&grade.student_id) else {
            skipped.push((grade.student_id, "not in the Canvas roster".to_owned()));
            continue;
        };
        if sub.submitted_at.is_none() {
            skipped.push((grade.student_id, "no submission on Canvas".to_owned()));
            continue;
        }
        let mut per = Vec::with_capacity(criteria.len());
        for (criterion, (level, feedback)) in criteria.iter().zip(&grade.ratings) {
            let points = criterion.points_for(level).ok_or_else(|| {
                PublishError::Mismatch(format!(
                    "student {}: '{level}' is not a rating of '{}'",
                    grade.student_id, criterion.name
                ))
            })?;
            per.push((
                points,
                feedback.clone().unwrap_or_default().trim().to_owned(),
            ));
        }
        planned.push(PlannedGrade {
            student_id: grade.student_id,
            score: round2(per.iter().map(|(p, _)| p).sum()),
            criteria: per,
            current: sub.entered_score,
        });
    }
    let mut mark_missing: Vec<u64> = submissions
        .values()
        .filter(|s| s.submitted_at.is_none())
        .filter(|s| !s.excused.unwrap_or(false))
        .filter(|s| s.late_policy_status.as_deref() != Some("missing"))
        .map(|s| s.user_id)
        .collect();
    mark_missing.sort_unstable();
    // Check an attached rubric now (read-only), so a dry run already shows a
    // mismatch instead of the confirmed run failing halfway.
    let existing_rubric = assignment.rubric_settings.map(|r| r.id);
    if let Some(id) = existing_rubric {
        criterion_ids(&client.rubric(course_id, id).await?, &criteria)?;
    }
    let mut late_deductions: Vec<u64> = submissions
        .values()
        .filter(|s| s.points_deducted.unwrap_or(0.0) > 0.0)
        .map(|s| s.user_id)
        .collect();
    late_deductions.sort_unstable();
    Ok(Plan {
        course_id,
        assignment_id,
        title: assignment.name,
        points_possible,
        criteria,
        existing_rubric,
        grades: planned,
        skipped,
        mark_missing,
        late_deductions,
    })
}

/// What [`execute`] did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outcome {
    pub rubric_id: u64,
    pub created_rubric: bool,
    pub posted: usize,
    pub marked_missing: usize,
    /// Differences found when re-reading Canvas afterwards (empty = verified).
    pub mismatches: Vec<String>,
}

/// Maps our criteria to the Canvas rubric's criterion ids, refusing on any
/// name or point mismatch.
fn criterion_ids(
    rubric: &models::Rubric,
    criteria: &[PublicCriterion],
) -> Result<Vec<String>, PublishError> {
    let mut ids = Vec::new();
    let mut problems = Vec::new();
    for c in criteria {
        let exact = rubric.data.iter().find(|r| r.description == c.name);
        let found = exact.or_else(|| {
            let prefixed: Vec<_> = rubric
                .data
                .iter()
                .filter(|r| {
                    r.description.len() >= TRUNCATED_NAME_MIN && c.name.starts_with(&r.description)
                })
                .collect();
            (prefixed.len() == 1).then(|| prefixed[0])
        });
        match found {
            None => problems.push(format!("no criterion named '{}'", c.name)),
            Some(f) if (f.points - c.points).abs() > EPS => problems.push(format!(
                "'{}' is {} pts on Canvas but {} pts here",
                c.name,
                num(f.points),
                num(c.points)
            )),
            Some(f) => ids.push(f.id.clone()),
        }
    }
    if problems.is_empty() {
        Ok(ids)
    } else {
        Err(PublishError::Mismatch(format!(
            "the rubric attached on Canvas (id {}) does not match this assignment's rubric, so \
             nothing will be posted: {}. Align the rubric on Canvas (or remove it so TATA can \
             create one), or change the local rubric",
            rubric.id,
            problems.join("; ")
        )))
    }
}

/// Performs a plan: rubric, grades, missing marks, then verification.
pub async fn execute(client: &CanvasClient, plan: &Plan) -> Result<Outcome, PublishError> {
    let (rubric, created) = if let Some(id) = plan.existing_rubric {
        (client.rubric(plan.course_id, id).await?, false)
    } else {
        let form = rubric_form(&plan.criteria, plan.assignment_id, &plan.title);
        (client.create_rubric(plan.course_id, &form).await?, true)
    };
    let ids = criterion_ids(&rubric, &plan.criteria)?;

    for grade in &plan.grades {
        let assessment: serde_json::Map<String, serde_json::Value> = ids
            .iter()
            .zip(&grade.criteria)
            .map(|(id, (points, comment))| {
                let mut entry = json!({"points": num(*points)});
                if !comment.is_empty() {
                    entry["comments"] = json!(comment);
                }
                (id.clone(), entry)
            })
            .collect();
        let body = json!({
            "submission": {"posted_grade": num(grade.score)},
            "rubric_assessment": assessment,
        });
        client
            .update_submission(plan.course_id, plan.assignment_id, grade.student_id, &body)
            .await?;
    }
    for student in &plan.mark_missing {
        let body = json!({"submission": {"late_policy_status": "missing"}});
        client
            .update_submission(plan.course_id, plan.assignment_id, *student, &body)
            .await?;
    }

    let after: HashMap<u64, models::Submission> = client
        .submissions_with_assessments(plan.course_id, plan.assignment_id)
        .await?
        .into_iter()
        .map(|s| (s.user_id, s))
        .collect();
    let mut mismatches = Vec::new();
    for grade in &plan.grades {
        let Some(sub) = after.get(&grade.student_id) else {
            mismatches.push(format!(
                "student {}: missing after posting",
                grade.student_id
            ));
            continue;
        };
        if sub
            .entered_score
            .is_none_or(|s| (s - grade.score).abs() > EPS)
        {
            mismatches.push(format!(
                "student {}: Canvas has {:?}, expected {}",
                grade.student_id,
                sub.entered_score,
                num(grade.score)
            ));
        }
        let assessed = sub.rubric_assessment.clone().unwrap_or_default();
        for (id, (points, _)) in ids.iter().zip(&grade.criteria) {
            let got = assessed.get(id).and_then(|a| a.points);
            if got.is_none_or(|g| (g - points).abs() > EPS) {
                mismatches.push(format!(
                    "student {}: criterion {id} has {got:?}, expected {}",
                    grade.student_id,
                    num(*points)
                ));
            }
        }
    }
    Ok(Outcome {
        rubric_id: rubric.id,
        created_rubric: created,
        posted: plan.grades.len(),
        marked_missing: plan.mark_missing.len(),
        mismatches,
    })
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use wiremock::{
        Mock, MockServer, Request, ResponseTemplate,
        matchers::{method, path},
    };

    use super::*;

    fn rubric() -> Rubric {
        "[[criterion]]\nname='Load data'\ndesc='secret detail'\nrating='ternary'\npts=30\n\
         [[criterion]]\nname='Explain'\ndesc='d'\nrating='binary'\npts=70\n"
            .parse()
            .unwrap()
    }

    #[test]
    fn criteria_rescale_snap_and_use_generic_labels() {
        let c = build_criteria(&rubric(), 5.0, true).unwrap();
        assert_eq!((c[0].points, c[1].points), (1.5, 3.5));
        let labels: Vec<_> = c[0]
            .ratings
            .iter()
            .map(|r| (r.label.as_str(), r.points))
            .collect();
        assert_eq!(
            labels,
            [("Correct", 1.5), ("Partial", 1.0), ("Incorrect", 0.0)],
            "half up"
        );
        let essay = build_criteria(&rubric(), 10.0, false).unwrap();
        assert_eq!(essay[1].ratings[0].label, "Perfect");
        assert_eq!(snap_half(&[3.3, 3.3, 3.4], 10.0), [3.0, 3.5, 3.5]);
        assert_eq!(num(3.0), "3");
        assert_eq!(num(2.25), "2.25");
    }

    #[test]
    fn rubric_form_carries_names_and_labels_only() {
        let c = build_criteria(&rubric(), 10.0, true).unwrap();
        let form = rubric_form(&c, 42, "Lab 1");
        assert!(
            form.iter().all(|(_, v)| !v.contains("secret")),
            "descriptions never leave"
        );
        assert!(form.contains(&(
            "rubric[criteria][0][ratings][1][description]".into(),
            "Partial".into()
        )));
        assert!(form.contains(&("rubric_association[use_for_grading]".into(), "1".into())));
    }

    fn grade(id: u64, a: &str, b: &str) -> StudentGrade {
        StudentGrade {
            student_id: id,
            ratings: vec![(a.into(), Some("Check the NaNs.".into())), (b.into(), None)],
        }
    }

    async fn canvas(existing_rubric: bool) -> MockServer {
        let server = MockServer::start().await;
        let mut assignment = json!({"id": 2, "name": "Lab 1", "points_possible": 10.0});
        if existing_rubric {
            assignment["rubric_settings"] = json!({"id": 77});
        }
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/assignments/2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(assignment))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/assignments/2/submissions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 9.0,
                 "rubric_assessment": {"_a": {"points": 3.0}, "_b": {"points": 7.0}}},
                {"user_id": 11, "submitted_at": null, "late_policy_status": null},
                {"user_id": 12, "submitted_at": null, "excused": true},
                {"user_id": 13, "submitted_at": "2026-11-01T00:00:00Z", "points_deducted": 1.0}
            ])))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn planning_reads_only() {
        let server = canvas(false).await;
        // Any write would hit these and fail the test.
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        let plan = plan(
            &client,
            1,
            2,
            &rubric(),
            true,
            &[
                grade(10, "partial", "correct"),
                grade(11, "correct", "correct"),
            ],
        )
        .await
        .unwrap();
        assert_eq!(plan.points_possible, 10.0);
        assert_eq!(plan.grades.len(), 1);
        assert_eq!(plan.grades[0].score, 8.5, "partial on 3 pts = 1.5, plus 7");
        assert_eq!(plan.grades[0].current, Some(9.0));
        assert_eq!(plan.skipped, vec![(11, "no submission on Canvas".into())]);
        assert_eq!(plan.mark_missing, vec![11], "excused 12 untouched");
        assert_eq!(plan.late_deductions, vec![13]);
        assert_eq!(plan.existing_rubric, None);
    }

    #[tokio::test]
    async fn executing_creates_rubric_posts_grades_marks_missing_and_verifies() {
        let server = canvas(false).await;
        Mock::given(method("POST"))
            .and(path("/api/v1/courses/1/rubrics"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({"rubric": {"id": 77, "data": [
                    {"id": "_a", "description": "Load data", "points": 3.0},
                    {"id": "_b", "description": "Explain", "points": 7.0}
                ]}}),
            ))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(2)
            .mount(&server)
            .await;
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        let mut planned = plan(
            &client,
            1,
            2,
            &rubric(),
            true,
            &[grade(10, "correct", "correct")],
        )
        .await
        .unwrap();
        // The mock's verification read still reports 9, so verification must
        // notice.
        let outcome = execute(&client, &planned).await.unwrap();
        assert!(outcome.created_rubric);
        assert_eq!((outcome.posted, outcome.marked_missing), (1, 1));
        assert!(
            outcome.mismatches.iter().any(|m| m.contains("expected 10")),
            "{:?}",
            outcome.mismatches
        );

        let requests: Vec<Request> = server.received_requests().await.unwrap();
        let put = requests
            .iter()
            .find(|r| r.method.as_str() == "PUT" && r.url.path().ends_with("/submissions/10"))
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&put.body).unwrap();
        assert_eq!(body["submission"]["posted_grade"], "10");
        assert_eq!(
            body["rubric_assessment"]["_a"]["comments"],
            "Check the NaNs."
        );
        assert!(body["rubric_assessment"]["_b"].get("comments").is_none());
        let post = requests
            .iter()
            .find(|r| r.method.as_str() == "POST")
            .unwrap();
        assert!(!String::from_utf8_lossy(&post.body).contains("secret"));

        planned.grades.clear();
        planned.mark_missing.clear();
        planned.existing_rubric = Some(77);
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/rubrics/77"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"id": 77, "data": [
                    {"id": "_a", "description": "Load data", "points": 4.0},
                    {"id": "_b", "description": "Explain", "points": 6.0}
                ]})),
            )
            .mount(&server)
            .await;
        let err = execute(&client, &planned).await.unwrap_err().to_string();
        assert!(
            err.contains("does not match") && err.contains("4 pts on Canvas"),
            "{err}"
        );
    }
}

//! The subset of Canvas REST objects TATA uses.

use serde::{Deserialize, Serialize};

/// `GET /api/v1/users/self`
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Profile {
    pub id: u64,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Term {
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[expect(clippy::struct_field_names, reason = "Canvas API field names")]
pub struct Course {
    pub id: u64,
    /// Absent on courses the user can only partially see.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub course_code: String,
    #[serde(default)]
    pub term: Option<Term>,
    /// The current user's roles in this course.
    #[serde(default)]
    pub enrollments: Vec<Enrollment>,
}

impl Course {
    /// Whether the user grades in this course (TA, teacher, or designer).
    pub fn is_teaching(&self) -> bool {
        self.enrollments.iter().any(|e| {
            matches!(
                e.kind.as_str(),
                "ta" | "teacher" | "designer" | "TaEnrollment" | "TeacherEnrollment"
            )
        })
    }
}

/// `GET /api/v1/courses/:id/modules`
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Module {
    pub id: u64,
    #[serde(default)]
    pub name: String,
}

/// `GET /api/v1/courses/:id/modules/:module_id/items`
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct ModuleItem {
    /// `Assignment`, `Quiz`, `Discussion`, `Page`, `File`, …
    #[serde(rename = "type", default)]
    pub kind: String,
    /// The assignment id for an `Assignment` item (other kinds point at
    /// their own objects).
    #[serde(default)]
    pub content_id: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Enrollment {
    /// `ta`, `teacher`, `student`, `observer`, or `designer`.
    #[serde(rename = "type", default)]
    pub kind: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Assignment {
    pub id: u64,
    pub name: String,
    /// HTML instructions shown to students.
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub due_at: Option<String>,
    #[serde(default)]
    pub points_possible: Option<f64>,
    #[serde(default)]
    pub submission_types: Vec<String>,
    #[serde(default)]
    pub published: bool,
    /// The rubric attached for grading, if any.
    #[serde(default)]
    pub rubric_settings: Option<RubricSettings>,
    /// Grades stay hidden from students until someone posts them in the
    /// gradebook.
    #[serde(default)]
    pub post_manually: Option<bool>,
    /// True while some of the assignment's grades are hidden from students.
    /// Not a promise about new grades: an assignment that posts grades
    /// automatically reads as muted until its first grade is posted. See
    /// [`Assignment::grades_hidden`]. Response-only: Canvas ignores writes.
    #[serde(default)]
    pub muted: Option<bool>,
    /// The attached rubric's criteria, with their rating ids.
    #[serde(default)]
    pub rubric: Option<Vec<RubricCriterion>>,
}

impl Assignment {
    /// Whether grades entered now stay hidden from students until someone
    /// posts them: the grade posting policy is Manual. `muted` only says
    /// whether some grades are hidden right now (an automatic assignment
    /// with ungraded work reads as muted), so it decides only when Canvas
    /// gives no posting policy.
    pub fn grades_hidden(&self) -> bool {
        self.post_manually
            .unwrap_or_else(|| self.muted == Some(true))
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RubricSettings {
    pub id: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub points_possible: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct User {
    pub id: u64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub sortable_name: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Attachment {
    pub id: u64,
    /// Name as uploaded (may be sanitized by Canvas).
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub display_name: String,
    /// Pre-signed download URL.
    pub url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub updated_at: Option<String>,
}

impl Attachment {
    /// The best available file name.
    pub fn name(&self) -> &str {
        if self.display_name.is_empty() {
            &self.filename
        } else {
            &self.display_name
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[expect(clippy::struct_field_names, reason = "Canvas API field names")]
pub struct Submission {
    pub user_id: u64,
    #[serde(default)]
    pub user: Option<User>,
    /// Text-entry submissions.
    #[serde(default)]
    pub body: Option<String>,
    /// Website-URL submissions.
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub submission_type: Option<String>,
    #[serde(default)]
    pub submitted_at: Option<String>,
    /// This student's due date, with any override for them applied.
    #[serde(default)]
    pub cached_due_date: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub attempt: Option<u32>,
    #[serde(default)]
    pub late: bool,
    #[serde(default)]
    pub missing: bool,
    #[serde(default)]
    pub workflow_state: String,
    #[serde(default)]
    pub score: Option<f64>,
    /// Score as entered by the grader, before late deductions.
    #[serde(default)]
    pub entered_score: Option<f64>,
    #[serde(default)]
    pub points_deducted: Option<f64>,
    /// `missing`, `late`, `none`, or `extended` as set in `SpeedGrader`.
    #[serde(default)]
    pub late_policy_status: Option<String>,
    /// Seconds Canvas counts the submission as late.
    #[serde(default)]
    pub seconds_late: Option<i64>,
    #[serde(default)]
    pub excused: Option<bool>,
    /// When the grade was released to the student; `None` while it is
    /// hidden. The only proof a grade reached the student.
    #[serde(default)]
    pub posted_at: Option<String>,
    /// Criterion id → assessed points and comment (with
    /// `include[]=rubric_assessment`).
    #[serde(default)]
    pub rubric_assessment: Option<std::collections::HashMap<String, AssessedCriterion>>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct AssessedCriterion {
    #[serde(default)]
    pub points: Option<f64>,
    #[serde(default)]
    pub comments: Option<String>,
}

/// A rubric as Canvas returns it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Rubric {
    pub id: u64,
    #[serde(default)]
    pub title: String,
    /// Criteria (Canvas calls this `data`).
    #[serde(default, alias = "criteria")]
    pub data: Vec<RubricCriterion>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RubricCriterion {
    /// String id such as `_4367`; keys the rubric assessment.
    pub id: String,
    /// The criterion's name as students see it.
    #[serde(default)]
    pub description: String,
    /// Its longer explanation, also shown to students.
    #[serde(default, deserialize_with = "null_as_empty")]
    pub long_description: String,
    #[serde(default)]
    pub points: f64,
    /// Points may fall anywhere between ratings.
    #[serde(default)]
    pub criterion_use_range: bool,
    /// Set for a criterion that measures a learning outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub learning_outcome_id: Option<serde_json::Value>,
    /// Highest first, as Canvas lists them.
    #[serde(default)]
    pub ratings: Vec<RubricRating>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RubricRating {
    pub id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub long_description: String,
    #[serde(default)]
    pub points: f64,
}

fn null_as_empty<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

impl Submission {
    /// Whether the student handed in anything.
    pub fn has_content(&self) -> bool {
        self.body.as_deref().is_some_and(|b| !b.trim().is_empty())
            || self.url.as_deref().is_some_and(|u| !u.trim().is_empty())
            || !self.attachments.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_posting_policy_decides_whether_grades_stay_hidden() {
        let assignment = |manual: Option<bool>, muted: Option<bool>| Assignment {
            post_manually: manual,
            muted,
            ..serde_json::from_value(serde_json::json!({"id": 1, "name": "Lab"})).unwrap()
        };
        // Canvas reads an automatic assignment as muted until a grade posts.
        assert!(!assignment(Some(false), Some(true)).grades_hidden());
        assert!(assignment(Some(true), Some(false)).grades_hidden());
        // No posting policy given: the muted flag is all there is.
        assert!(assignment(None, Some(true)).grades_hidden());
        assert!(!assignment(None, None).grades_hidden());
    }

    #[test]
    fn teaching_roles() {
        let course: Course = serde_json::from_value(serde_json::json!({
            "id": 1, "enrollments": [{"type": "student"}, {"type": "ta"}]
        }))
        .unwrap();
        assert!(course.is_teaching());
        let student: Course = serde_json::from_value(serde_json::json!({
            "id": 2, "enrollments": [{"type": "student"}]
        }))
        .unwrap();
        assert!(!student.is_teaching());
    }

    #[test]
    fn submissions_decode_with_or_without_status_fields() {
        let bare: Submission = serde_json::from_value(serde_json::json!({"user_id": 10})).unwrap();
        assert_eq!(bare.seconds_late, None);
        assert_eq!(bare.late_policy_status, None);

        let nulls: Submission = serde_json::from_value(serde_json::json!({
            "user_id": 10, "user": null, "submitted_at": null, "late": false,
            "missing": true, "excused": null, "late_policy_status": null,
            "seconds_late": null, "points_deducted": null, "entered_score": null,
            "score": null, "workflow_state": "unsubmitted"
        }))
        .unwrap();
        assert!(nulls.missing);
        assert_eq!(nulls.points_deducted, None);

        let late: Submission = serde_json::from_value(serde_json::json!({
            "user_id": 11, "late": true, "late_policy_status": "late",
            "seconds_late": 7200, "points_deducted": 4.5, "score": 2.5
        }))
        .unwrap();
        assert_eq!(late.seconds_late, Some(7200));
        assert_eq!(late.late_policy_status.as_deref(), Some("late"));
    }
}

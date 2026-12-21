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
#[expect(clippy::struct_field_names, reason = "Canvas API field names")]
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
    /// The topic of a graded discussion.
    #[serde(default)]
    pub discussion_topic: Option<DiscussionTopic>,
    /// The classic quiz behind a quiz assignment.
    #[serde(default)]
    pub quiz_id: Option<u64>,
    /// A New Quizzes assignment (an external tool, not a classic quiz).
    #[serde(default)]
    pub is_quiz_lti_assignment: bool,
}

/// What an assignment collects from students, as far as TATA treats it
/// differently.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssignmentKind {
    /// Files, text, or a URL handed in on the assignment.
    Submission,
    /// Posts in a graded discussion topic.
    Discussion { topic_id: u64 },
    /// A classic quiz.
    Quiz { quiz_id: u64 },
    /// A New Quizzes quiz.
    NewQuiz,
}

impl Assignment {
    /// What students hand in, from the fields Canvas sends.
    pub const fn kind(&self) -> AssignmentKind {
        if let Some(topic) = &self.discussion_topic {
            return AssignmentKind::Discussion { topic_id: topic.id };
        }
        if let Some(quiz_id) = self.quiz_id {
            return AssignmentKind::Quiz { quiz_id };
        }
        if self.is_quiz_lti_assignment {
            return AssignmentKind::NewQuiz;
        }
        AssignmentKind::Submission
    }
}

/// `GET /api/v1/courses/:id/discussion_topics/:topic_id`
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct DiscussionTopic {
    pub id: u64,
    #[serde(default)]
    pub title: String,
    /// The prompt, as HTML.
    #[serde(default)]
    pub message: Option<String>,
    /// Set when the topic is graded.
    #[serde(default)]
    pub assignment_id: Option<u64>,
    /// Set for a group discussion: each group has its own copy.
    #[serde(default)]
    pub group_category_id: Option<u64>,
    /// The per-group copies of a group discussion.
    #[serde(default)]
    pub group_topic_children: Vec<GroupTopicChild>,
    #[serde(default)]
    pub published: bool,
    #[serde(default)]
    pub posted_at: Option<String>,
    /// Students must post before they see others' posts.
    #[serde(default)]
    pub require_initial_post: Option<bool>,
    /// `announcement`s are discussion topics too; TATA leaves them out.
    #[serde(default)]
    pub is_announcement: bool,
}

impl DiscussionTopic {
    pub const fn is_graded(&self) -> bool {
        self.assignment_id.is_some()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
pub struct GroupTopicChild {
    /// The group's own topic id.
    pub id: u64,
    pub group_id: u64,
}

/// `GET /api/v1/courses/:id/discussion_topics/:topic_id/view`: the whole
/// thread at once.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct DiscussionView {
    #[serde(default)]
    pub participants: Vec<Participant>,
    /// Top-level entries, each with its replies nested.
    #[serde(default)]
    pub view: Vec<DiscussionEntry>,
    /// Entries too recent to be in `view` yet (with
    /// `include_new_entries=1`), flat with `parent_id`.
    #[serde(default)]
    pub new_entries: Vec<DiscussionEntry>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Participant {
    pub id: u64,
    #[serde(default)]
    pub display_name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct DiscussionEntry {
    pub id: u64,
    /// Absent on deleted entries.
    #[serde(default)]
    pub user_id: Option<u64>,
    #[serde(default)]
    pub parent_id: Option<u64>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub deleted: bool,
    /// Files attached to the post.
    #[serde(default, alias = "attachments", deserialize_with = "one_or_many")]
    pub attachment: Vec<Attachment>,
    #[serde(default)]
    pub replies: Vec<Self>,
}

/// Canvas sends an entry's file as `attachment` (one object) in the topic
/// view and as `attachments` (a list) elsewhere.
fn one_or_many<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Attachment>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(Attachment),
        Many(Vec<Attachment>),
    }
    Ok(match Option::<OneOrMany>::deserialize(d)? {
        None => Vec::new(),
        Some(OneOrMany::One(a)) => vec![a],
        Some(OneOrMany::Many(v)) => v,
    })
}

impl DiscussionView {
    /// Every live entry once, flat, each with its `parent_id` set; replies
    /// carry no nested children. New entries replace their older copies.
    pub fn entries(&self) -> Vec<DiscussionEntry> {
        fn walk(entry: &DiscussionEntry, parent: Option<u64>, out: &mut Vec<DiscussionEntry>) {
            let mut flat = entry.clone();
            flat.parent_id = entry.parent_id.or(parent);
            flat.replies = Vec::new();
            out.push(flat);
            for reply in &entry.replies {
                walk(reply, Some(entry.id), out);
            }
        }
        let mut out = Vec::new();
        for entry in &self.view {
            walk(entry, None, &mut out);
        }
        for entry in &self.new_entries {
            let mut fresh = Vec::new();
            walk(entry, entry.parent_id, &mut fresh);
            for e in fresh {
                match out.iter_mut().find(|o| o.id == e.id) {
                    Some(old) => *old = e,
                    None => out.push(e),
                }
            }
        }
        out.retain(|e| !e.deleted && e.user_id.is_some());
        out
    }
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

/// One student's attempt at a classic quiz (the latest one).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct QuizSubmission {
    /// The quiz submission's own id (not the assignment submission's).
    pub id: u64,
    pub user_id: u64,
    pub attempt: Option<u32>,
    /// `untaken`, `pending_review`, `complete`, `settings_only`, `preview`.
    #[serde(default)]
    pub workflow_state: String,
    pub score: Option<f64>,
}

impl QuizSubmission {
    /// Questions can be scored: the attempt was handed in.
    pub fn is_scorable(&self) -> bool {
        self.attempt.is_some()
            && matches!(self.workflow_state.as_str(), "complete" | "pending_review")
    }
}

/// What a quiz question gets on one attempt.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct QuestionScore {
    pub score: f64,
    /// Shown to the student beside the question; empty keeps none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub comment: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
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
    fn assignment_kind_follows_canvas_fields() {
        let kind = |extra: serde_json::Value| {
            let mut value = serde_json::json!({"id": 1, "name": "X"});
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value::<Assignment>(value).unwrap().kind()
        };
        assert_eq!(kind(serde_json::json!({})), AssignmentKind::Submission);
        assert_eq!(
            kind(serde_json::json!({"discussion_topic": {"id": 7, "title": "T"}})),
            AssignmentKind::Discussion { topic_id: 7 }
        );
        assert_eq!(
            kind(serde_json::json!({"quiz_id": 9})),
            AssignmentKind::Quiz { quiz_id: 9 }
        );
        assert_eq!(
            kind(serde_json::json!({"is_quiz_lti_assignment": true})),
            AssignmentKind::NewQuiz
        );
    }

    #[test]
    fn discussion_view_flattens_threads_and_takes_new_entries() {
        let view: DiscussionView = serde_json::from_value(serde_json::json!({
            "participants": [{"id": 1, "display_name": "Ada"}],
            "view": [
                {"id": 10, "user_id": 1, "message": "<p>post</p>",
                 "attachment": {"id": 5, "display_name": "a.pdf", "url": "https://x/a"},
                 "replies": [
                    {"id": 11, "user_id": 2, "message": "reply", "replies": [
                        {"id": 12, "user_id": 1, "message": "nested"}
                    ]},
                    {"id": 13, "deleted": true}
                 ]}
            ],
            "new_entries": [
                {"id": 12, "user_id": 1, "parent_id": 11, "message": "edited"},
                {"id": 14, "user_id": 3, "parent_id": 10, "message": "new"}
            ]
        }))
        .unwrap();
        let entries = view.entries();
        let ids: Vec<(u64, Option<u64>)> = entries.iter().map(|e| (e.id, e.parent_id)).collect();
        assert_eq!(
            ids,
            [(10, None), (11, Some(10)), (12, Some(11)), (14, Some(10))]
        );
        assert_eq!(entries[0].attachment.len(), 1);
        assert_eq!(entries[2].message.as_deref(), Some("edited"));
        assert!(entries.iter().all(|e| e.replies.is_empty()));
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

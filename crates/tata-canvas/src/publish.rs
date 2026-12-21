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

use std::collections::{HashMap, HashSet};

use serde_json::json;
use tata_core::rubric::{Criterion, CustomLevel, RatingLevel, RatingScale, Rubric};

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
    /// The level's guidance; sent only when descriptions are shared.
    pub guidance: String,
}

/// A criterion as it exists on Canvas.
#[derive(Clone, Debug, PartialEq)]
pub struct PublicCriterion {
    pub name: String,
    /// The local criterion's id, which a rubric link maps to Canvas.
    pub slug: String,
    /// What earns credit; sent only when descriptions are shared.
    pub description: String,
    pub points: f64,
    /// Highest level first.
    pub ratings: Vec<PublicRating>,
}

impl PublicCriterion {
    /// Points this criterion awards for one of its rating labels, exactly as
    /// Canvas will record it.
    pub fn points_for(&self, level: &str) -> Option<f64> {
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
    let five: [&'static str; 5] = if coding {
        [
            "Correct",
            "Mostly correct",
            "Partial",
            "Mostly incorrect",
            "Incorrect",
        ]
    } else {
        ["Perfect", "Good", "Fair", "Poor", "Invalid"]
    };
    let (top, middle, bottom) = if coding {
        ("Correct", "Partial", "Incorrect")
    } else {
        ("Perfect", "Flawed", "Invalid")
    };
    if count == five.len() {
        return five.to_vec();
    }
    // Every bundled scale is covered above; any other length repeats the
    // middle label rather than inventing words.
    let mut out = vec![top];
    out.extend(std::iter::repeat_n(middle, count.saturating_sub(2)));
    out.push(bottom);
    out
}

/// The rubric rescaled to `points_possible`. Each criterion keeps its own
/// grading rule, so Canvas awards exactly what TATA's report does on Canvas's
/// scale.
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
            // Points per level follow the criterion's own (snapped) points,
            // so its top level is worth exactly the criterion.
            let factor = if criterion.pts > 0.0 {
                pts / criterion.pts
            } else {
                scale
            };
            let public = Criterion {
                pts,
                custom_scale: criterion
                    .custom_scale
                    .as_ref()
                    .map(|s| s.iter().map(|v| round2(v * factor)).collect()),
                levels: criterion
                    .levels
                    .iter()
                    .map(|l| CustomLevel {
                        points: round2(l.points * factor),
                        ..l.clone()
                    })
                    .collect(),
                ..criterion.clone()
            };
            let levels = criterion.levels();
            // A criterion's own levels are already words for students (they
            // usually come from Canvas); built-in scales get generic ones.
            let names: Vec<String> = if criterion.rating == RatingScale::Levels {
                levels.iter().rev().map(|l| l.label.to_owned()).collect()
            } else {
                labels(levels.len(), coding)
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            };
            let ratings = (0..levels.len())
                .rev()
                .zip(names)
                .map(|(i, label)| PublicRating {
                    level: levels[i].label.to_owned(),
                    label,
                    points: round2(public.points_for(RatingLevel(i))),
                    guidance: levels[i].guidance.to_owned(),
                })
                .collect();
            PublicCriterion {
                name: criterion.name.clone(),
                slug: criterion.slug().unwrap_or_default(),
                description: criterion.desc.clone(),
                points: pts,
                ratings,
            }
        })
        .collect())
}

/// The Canvas id a renamed criterion keeps, when this position is the one
/// criterion unmatched on each side, Canvas's ratings are unchanged, and the
/// names share a word.
///
/// Without these guards a swapped criterion (same count, same rating grid)
/// would take its neighbour's id and Canvas would hand that neighbour's
/// assessments to it. The description is compared only when `share` is set:
/// descriptions then reach Canvas, so a rewrite is evidence of a new
/// criterion; with `share` off the local notes never reach Canvas and prove
/// nothing.
fn positional_id<'a>(
    link: &'a crate::rubric::RubricLink,
    criteria: &[PublicCriterion],
    c: &PublicCriterion,
    i: usize,
    current: &models::Rubric,
    share: bool,
) -> Option<&'a str> {
    if link.criteria.len() != criteria.len()
        || link.canvas_id(&c.slug).is_some()
        || criteria.iter().any(|x| x.slug == link.criteria[i].slug)
    {
        return None;
    }
    let old_unmatched = link
        .criteria
        .iter()
        .filter(|lc| !criteria.iter().any(|x| x.slug == lc.slug))
        .count();
    let new_unmatched = criteria
        .iter()
        .filter(|x| link.canvas_id(&x.slug).is_none())
        .count();
    if old_unmatched != 1 || new_unmatched != 1 {
        return None;
    }
    let id = link.criteria[i].canvas_id.as_str();
    let old = current.data.iter().find(|x| x.id == id)?;
    let same = c.ratings.len() == old.ratings.len()
        && c.ratings.iter().all(|r| {
            old.ratings.iter().any(|o| {
                o.description.trim().eq_ignore_ascii_case(r.label.trim())
                    && (o.points - r.points).abs() < EPS
            })
        });
    // Same rating grid is not enough: a replacement can keep it. A rename
    // keeps a word (≥3 chars) of the name, allowing for a plural ending.
    let words = |s: &str| -> Vec<String> {
        s.split(|ch: char| !ch.is_alphanumeric())
            .filter(|w| w.chars().count() >= 3)
            .map(|w| w.to_lowercase().trim_end_matches('s').to_owned())
            .collect()
    };
    let (before, after) = (words(&old.description), words(&c.name));
    let text_same = old
        .long_description
        .trim()
        .eq_ignore_ascii_case(c.description.trim());
    let renamed = (!share || text_same) && before.iter().any(|w| after.contains(w));
    (same && renamed).then_some(id)
}

/// Our criteria as Canvas should hold them.
///
/// Criteria and ratings already on `current` keep their ids (so assessments
/// keep pointing at them) and, unless `share` is set, their long
/// descriptions: Canvas erases any field a rubric update leaves out, and our
/// private notes are never sent without `share`. Adopted positional pairings
/// are described in `notes`.
pub fn canvas_criteria(
    criteria: &[PublicCriterion],
    current: Option<&models::Rubric>,
    link: Option<&crate::rubric::RubricLink>,
    share: bool,
    notes: &mut Vec<String>,
) -> Vec<models::RubricCriterion> {
    criteria
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let positional = link.and_then(|l| {
                current.and_then(|r| positional_id(l, criteria, c, i, r, share).map(|id| (id, r)))
            });
            if let Some((id, r)) = positional
                && let Some(old) = r.data.iter().find(|x| x.id == id)
            {
                notes.push(format!(
                    "'{}' takes the place of Canvas's '{}'",
                    c.name, old.description
                ));
            }
            let existing = current.and_then(|r| {
                positional
                    .map(|(id, _)| id)
                    .or_else(|| link.and_then(|l| l.canvas_id(&c.slug)))
                    .and_then(|id| r.data.iter().find(|x| x.id == id))
                    .or_else(|| r.data.iter().find(|x| x.description == c.name))
            });
            let ratings = c
                .ratings
                .iter()
                .map(|r| {
                    let old = existing.and_then(|e| {
                        e.ratings
                            .iter()
                            .find(|x| x.description.trim().eq_ignore_ascii_case(r.label.trim()))
                            .or_else(|| {
                                e.ratings.iter().find(|x| (x.points - r.points).abs() < EPS)
                            })
                    });
                    models::RubricRating {
                        id: old.map_or_else(String::new, |o| o.id.clone()),
                        description: r.label.clone(),
                        long_description: if share {
                            r.guidance.clone()
                        } else {
                            old.map_or_else(String::new, |o| o.long_description.clone())
                        },
                        points: r.points,
                    }
                })
                .collect();
            models::RubricCriterion {
                id: existing.map_or_else(String::new, |e| e.id.clone()),
                description: c.name.clone(),
                long_description: if share {
                    c.description.clone()
                } else {
                    existing.map_or_else(String::new, |e| e.long_description.clone())
                },
                points: c.points,
                criterion_use_range: existing.is_some_and(|e| e.criterion_use_range),
                learning_outcome_id: None,
                ratings,
            }
        })
        .collect()
}

/// Indexed form fields for creating (`POST`) or rewriting (`PUT`) a rubric
/// attached to `assignment_id` for grading. Ids are sent when known.
pub fn rubric_form(
    criteria: &[models::RubricCriterion],
    assignment_id: u64,
    title: &str,
) -> Vec<(String, String)> {
    let mut form = vec![
        ("rubric[title]".to_owned(), title.to_owned()),
        (
            "rubric[free_form_criterion_comments]".to_owned(),
            "false".to_owned(),
        ),
        // A rubric update would otherwise change the assignment's points.
        (
            "rubric[skip_updating_points_possible]".to_owned(),
            "true".to_owned(),
        ),
    ];
    for (i, c) in criteria.iter().enumerate() {
        let prefix = format!("rubric[criteria][{i}]");
        if !c.id.is_empty() {
            form.push((format!("{prefix}[id]"), c.id.clone()));
        }
        form.push((format!("{prefix}[description]"), c.description.clone()));
        form.push((
            format!("{prefix}[long_description]"),
            c.long_description.clone(),
        ));
        form.push((format!("{prefix}[points]"), num(c.points)));
        if c.criterion_use_range {
            form.push((format!("{prefix}[criterion_use_range]"), "true".to_owned()));
        }
        for (j, r) in c.ratings.iter().enumerate() {
            let rating = format!("{prefix}[ratings][{j}]");
            if !r.id.is_empty() {
                form.push((format!("{rating}[id]"), r.id.clone()));
            }
            form.push((format!("{rating}[description]"), r.description.clone()));
            form.push((
                format!("{rating}[long_description]"),
                r.long_description.clone(),
            ));
            form.push((format!("{rating}[points]"), num(r.points)));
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

/// Canvas's grade state for one student when the plan was made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CanvasRow {
    pub workflow_state: String,
    pub entered_score: Option<f64>,
    pub excused: bool,
    /// Criterion id → points and comment.
    pub assessed: HashMap<String, models::AssessedCriterion>,
    /// The student can already see this row's grade (`posted_at` set), so a
    /// new grade shows at once, whatever the posting policy.
    pub posted: bool,
}

impl CanvasRow {
    /// Whether Canvas already settled this row: graded, scored, or excused
    /// (an excused submission is graded with no score).
    pub fn is_graded(&self) -> bool {
        self.excused || self.workflow_state == "graded" || self.entered_score.is_some()
    }
}

impl From<&models::Submission> for CanvasRow {
    fn from(sub: &models::Submission) -> Self {
        Self {
            workflow_state: sub.workflow_state.clone(),
            entered_score: sub.entered_score,
            excused: sub.excused.unwrap_or(false),
            assessed: sub.rubric_assessment.clone().unwrap_or_default(),
            posted: sub.posted_at.is_some(),
        }
    }
}

/// One grade as it will be posted.
#[derive(Clone, Debug, PartialEq)]
pub struct PlannedGrade {
    pub student_id: u64,
    pub score: f64,
    /// Points and comment per criterion, in rubric order.
    pub criteria: Vec<(f64, String)>,
    /// The level chosen per criterion, in rubric order.
    pub levels: Vec<String>,
    /// What Canvas currently has for this student.
    pub current: CanvasRow,
    /// Whether sending changes anything on Canvas: the score, a criterion's
    /// points or comment, or a rubric to attach.
    pub differs: bool,
}

/// Exactly what publishing would do.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts read from Canvas, not a state machine"
)]
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub course_id: u64,
    pub assignment_id: u64,
    pub title: String,
    pub points_possible: f64,
    pub criteria: Vec<PublicCriterion>,
    /// Rubric already attached on Canvas (reused, after checking it matches).
    pub existing_rubric: Option<u64>,
    /// Why the attached rubric cannot be used; nothing with rubric
    /// assessments can be sent while this is set.
    pub rubric_problem: Option<String>,
    /// The mismatched rubric a new one replaces on send.
    pub replaces_rubric: Option<u64>,
    /// Scores only: no Canvas rubric is read, created, or verified.
    pub no_rubric: bool,
    pub grades: Vec<PlannedGrade>,
    /// Graded locally but not postable, with the reason.
    pub skipped: Vec<(u64, String)>,
    /// Graded on Canvas with a score TATA did not post (someone entered it
    /// by hand): left alone unless the plan overwrites.
    pub hand_graded: Vec<HandGraded>,
    /// Canvas shows a score for a submission it does not count as graded
    /// (often a 0): left alone unless the plan overwrites.
    pub placeholders: Vec<Placeholder>,
    /// Submitted on Canvas, but not among the grades the plan was made from.
    pub ungraded_submitters: Vec<UngradedSubmitter>,
    /// Never submitted: marked "missing" so Canvas's missing policy applies.
    pub mark_missing: Vec<u64>,
    /// Never submitted, but not marked missing: the due date has not passed
    /// (or there is none), or the plan leaves missing marks alone. With the
    /// reason.
    pub not_marked: Vec<(u64, String)>,
    /// Already carry a late deduction on Canvas (kept on re-post).
    pub late_deductions: Vec<u64>,
    /// New grades stay hidden from students until a teacher posts them
    /// (the posting policy is Manual; see
    /// [`models::Assignment::grades_hidden`]). `false` when Canvas does not
    /// say, so an unknown state is treated as visible. Rows already posted show
    /// a change at once regardless: see [`CanvasRow::posted`].
    pub hidden: bool,
    /// A Canvas rubric already used by another assignment of the course,
    /// attached on send instead of creating a copy.
    pub reuse_rubric: Option<u64>,
    /// Which Canvas criterion each local one is, when they are linked.
    pub link: Option<crate::rubric::RubricLink>,
    /// Things worth knowing about how the rubric maps onto Canvas.
    pub notes: Vec<String>,
    /// Criterion descriptions and level guidance go into a rubric this plan
    /// creates.
    pub share_descriptions: bool,
}

/// A student who submitted on Canvas and has no local grade.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UngradedSubmitter {
    pub student_id: u64,
    /// The student's name on Canvas, when it says.
    pub name: Option<String>,
    pub submitted_at: String,
}

/// A student whose Canvas grade someone entered by hand.
#[derive(Clone, Debug, PartialEq)]
pub struct HandGraded {
    pub student_id: u64,
    /// The score on Canvas now.
    pub canvas: f64,
    /// What TATA would post.
    pub planned: f64,
}

/// A student whose Canvas score belongs to a submission Canvas does not count
/// as graded: an automatic 0, or a score left from before a resubmission.
#[derive(Clone, Debug, PartialEq)]
pub struct Placeholder {
    pub student_id: u64,
    /// The score on Canvas now.
    pub canvas: f64,
    /// What TATA would post.
    pub planned: f64,
}

/// Choices that shape a plan.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent publishing switches, not a state machine"
)]
#[derive(Clone, Debug, Default)]
pub struct PlanOptions {
    /// Scores only: no Canvas rubric is read, created, or verified.
    pub no_rubric: bool,
    /// Post even over placeholder scores and grades someone entered on Canvas
    /// by hand.
    pub overwrite: bool,
    /// The score TATA last posted for each student; a Canvas score that is
    /// not one of these was entered by someone else.
    pub last_posted: HashMap<u64, f64>,
    /// Leave non-submitters as they are instead of marking them missing.
    pub no_mark_missing: bool,
    /// Attach a new rubric when the one on Canvas does not match.
    pub replace_rubric: bool,
    /// Which Canvas criterion each local one is.
    pub link: Option<crate::rubric::RubricLink>,
    /// A Canvas rubric another assignment of the course already uses for
    /// this rubric: attached instead of creating a copy, when it matches.
    pub reuse: Option<u64>,
    /// Put criterion descriptions and level guidance on Canvas.
    pub share_descriptions: bool,
    /// Students who handed their work in somewhere other than this
    /// assignment (posting in a discussion it is linked to): they count as
    /// submitted though Canvas shows no submission.
    pub handed_in_elsewhere: HashSet<u64>,
}

/// Where one locally graded student lands in a plan.
enum Placement {
    Post(PlannedGrade),
    Skip(String),
    Hand(HandGraded),
    Placeholder(Placeholder),
}

fn place(
    grade: &StudentGrade,
    sub: Option<&models::Submission>,
    criteria: &[PublicCriterion],
    options: &PlanOptions,
) -> Result<Placement, PublishError> {
    let Some(sub) = sub else {
        return Ok(Placement::Skip("not in the Canvas roster".to_owned()));
    };
    if sub.excused.unwrap_or(false) {
        return Ok(Placement::Skip("excused on Canvas".to_owned()));
    }
    if sub.submitted_at.is_none() && !options.handed_in_elsewhere.contains(&sub.user_id) {
        return Ok(Placement::Skip("no submission on Canvas".to_owned()));
    }
    let mut per = Vec::with_capacity(criteria.len());
    let levels = grade
        .ratings
        .iter()
        .map(|(level, _)| level.clone())
        .collect();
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
    let score = round2(per.iter().map(|(p, _)| p).sum());
    if !options.overwrite
        && let Some(canvas) = sub.entered_score
        && (canvas - score).abs() > EPS
        && options
            .last_posted
            .get(&grade.student_id)
            .is_none_or(|posted| (posted - canvas).abs() > EPS)
    {
        let student_id = grade.student_id;
        return Ok(if sub.workflow_state == "graded" {
            Placement::Hand(HandGraded {
                student_id,
                canvas,
                planned: score,
            })
        } else {
            Placement::Placeholder(Placeholder {
                student_id,
                canvas,
                planned: score,
            })
        });
    }
    Ok(Placement::Post(PlannedGrade {
        student_id: grade.student_id,
        score,
        criteria: per,
        levels,
        current: CanvasRow::from(sub),
        differs: true,
    }))
}

/// How the rubric maps onto Canvas for a plan.
struct RubricCheck {
    /// Our criteria at the scale Canvas will use.
    criteria: Vec<PublicCriterion>,
    /// Canvas criterion ids, when a Canvas rubric matches.
    ids: Option<Vec<String>>,
    existing: Option<u64>,
    problem: Option<String>,
    replaces: Option<u64>,
    reuse: Option<u64>,
    notes: Vec<String>,
}

/// Finds the Canvas rubric a plan posts to: the attached one (at the
/// assignment's points, else at its own total), a sibling assignment's, or
/// none (one is created on send).
#[allow(
    clippy::too_many_arguments,
    reason = "the plan's inputs, passed through"
)]
async fn check_rubric(
    client: &CanvasClient,
    course_id: u64,
    rubric: &Rubric,
    coding: bool,
    points_possible: f64,
    attached: Option<u64>,
    options: &PlanOptions,
    criteria: Vec<PublicCriterion>,
) -> Result<RubricCheck, PublishError> {
    let link = options.link.as_ref();
    let mut check = RubricCheck {
        criteria,
        ids: None,
        existing: None,
        problem: None,
        replaces: None,
        reuse: None,
        notes: Vec::new(),
    };
    let Some(id) = attached else {
        if !options.no_rubric
            && let Some(candidate) = options.reuse
            && let Ok(other) = client.rubric(course_id, candidate).await
            && let Ok(map) = map_rubric(&other, &check.criteria, link)
        {
            check.reuse = Some(candidate);
            check.ids = Some(map.criterion_ids);
        }
        return Ok(check);
    };
    let canvas = client.rubric(course_id, id).await?;
    let mut mapped = map_rubric(&canvas, &check.criteria, link);
    // A rubric whose total differs from the assignment's points (Canvas
    // allows it) is matched at its own total.
    let canvas_total: f64 = canvas.data.iter().map(|c| c.points).sum();
    if mapped.is_err() && canvas_total > 0.0 && (canvas_total - points_possible).abs() > EPS {
        let rescaled = build_criteria(rubric, canvas_total, coding)?;
        if let Ok(map) = map_rubric(&canvas, &rescaled, link) {
            check.criteria = rescaled;
            mapped = Ok(map);
            check.notes.push(format!(
                "the rubric on Canvas totals {} points but the assignment is worth {}; grades \
                 are posted as the rubric scores them",
                num(canvas_total),
                num(points_possible)
            ));
        }
    }
    match mapped {
        Ok(map) => {
            check.ids = Some(map.criterion_ids);
            check.existing = Some(id);
        }
        Err(PublishError::Mismatch(_)) if options.replace_rubric => check.replaces = Some(id),
        Err(PublishError::Mismatch(problem)) => {
            check.existing = Some(id);
            check.problem = Some(problem);
        }
        Err(e) => return Err(e),
    }
    Ok(check)
}

/// Reads Canvas and builds the plan. Writes nothing.
pub async fn plan(
    client: &CanvasClient,
    course_id: u64,
    assignment_id: u64,
    rubric: &Rubric,
    coding: bool,
    grades: &[StudentGrade],
    options: &PlanOptions,
) -> Result<Plan, PublishError> {
    let no_rubric = options.no_rubric;
    let assignment = client.assignment(course_id, assignment_id).await?;
    let points_possible = assignment
        .points_possible
        .filter(|p| *p > 0.0)
        .ok_or_else(|| {
            PublishError::Mismatch(
                "the Canvas assignment has no points possible; set them on Canvas first".into(),
            )
        })?;
    let submissions: HashMap<u64, models::Submission> = client
        .submissions_with_assessments(course_id, assignment_id)
        .await?
        .into_iter()
        .map(|s| (s.user_id, s))
        .collect();

    // Check an attached rubric now (read-only), so a dry run already shows a
    // mismatch instead of the confirmed run failing halfway. Scores-only
    // publishes never read it.
    let attached = if no_rubric {
        None
    } else {
        assignment.rubric_settings.as_ref().map(|r| r.id)
    };
    let check = check_rubric(
        client,
        course_id,
        rubric,
        coding,
        points_possible,
        attached,
        options,
        build_criteria(rubric, points_possible, coding)?,
    )
    .await?;
    let criteria = check.criteria;
    let (existing_rubric, rubric_problem, replaces_rubric, reuse_rubric, notes) = (
        check.existing,
        check.problem,
        check.replaces,
        check.reuse,
        check.notes,
    );
    let ids = check.ids;
    let mut planned = Vec::new();
    let mut skipped = Vec::new();
    let mut hand_graded = Vec::new();
    let mut placeholders = Vec::new();
    for grade in grades {
        match place(
            grade,
            submissions.get(&grade.student_id),
            &criteria,
            options,
        )? {
            Placement::Post(row) => planned.push(row),
            Placement::Skip(why) => skipped.push((grade.student_id, why)),
            Placement::Hand(row) => hand_graded.push(row),
            Placement::Placeholder(row) => placeholders.push(row),
        }
    }
    let ungraded_submitters = ungraded_submitters(&submissions, grades);
    let (mark_missing, not_marked) = missing_marks(&submissions, options);
    // Without a rubric to compare against (one is created on send), every
    // grade carries new rubric assessments.
    let ids = if no_rubric { Some(Vec::new()) } else { ids };
    for grade in &mut planned {
        grade.differs = ids
            .as_ref()
            .is_none_or(|ids| !row_mismatches(&grade.current, grade, &criteria, ids).is_empty());
    }
    let mut late_deductions: Vec<u64> = submissions
        .values()
        .filter(|s| s.points_deducted.unwrap_or(0.0) > 0.0)
        .map(|s| s.user_id)
        .collect();
    late_deductions.sort_unstable();
    let hidden = assignment.grades_hidden();
    Ok(Plan {
        course_id,
        assignment_id,
        title: assignment.name,
        points_possible,
        criteria,
        existing_rubric,
        rubric_problem,
        replaces_rubric,
        no_rubric,
        grades: planned,
        skipped,
        hand_graded,
        placeholders,
        ungraded_submitters,
        mark_missing,
        not_marked,
        late_deductions,
        hidden,
        reuse_rubric,
        link: options.link.clone(),
        notes,
        share_descriptions: options.share_descriptions,
    })
}

/// Who submitted on Canvas but is not in `grades`. Excused students need no
/// grade.
fn ungraded_submitters(
    submissions: &HashMap<u64, models::Submission>,
    grades: &[StudentGrade],
) -> Vec<UngradedSubmitter> {
    let mut out: Vec<UngradedSubmitter> = submissions
        .values()
        .filter(|s| !s.excused.unwrap_or(false))
        .filter(|s| grades.iter().all(|g| g.student_id != s.user_id))
        .filter_map(|s| {
            Some(UngradedSubmitter {
                student_id: s.user_id,
                name: s
                    .user
                    .as_ref()
                    .map(|u| u.name.clone())
                    .filter(|name| !name.is_empty()),
                submitted_at: s.submitted_at.clone()?,
            })
        })
        .collect();
    out.sort_unstable_by_key(|s| s.student_id);
    out
}

/// Who never submitted and is marked missing now, and who is not (with why).
fn missing_marks(
    submissions: &HashMap<u64, models::Submission>,
    options: &PlanOptions,
) -> (Vec<u64>, Vec<(u64, String)>) {
    let now = jiff::Timestamp::now();
    let mut mark = Vec::new();
    let mut not = Vec::new();
    for sub in submissions.values().filter(|s| {
        s.submitted_at.is_none()
            && !options.handed_in_elsewhere.contains(&s.user_id)
            && !s.excused.unwrap_or(false)
            && s.late_policy_status.as_deref().is_none_or(str::is_empty)
    }) {
        match missing_mark(sub, now, options.no_mark_missing) {
            Ok(()) => mark.push(sub.user_id),
            Err(why) => not.push((sub.user_id, why)),
        }
    }
    mark.sort_unstable();
    not.sort_unstable();
    (mark, not)
}

/// Whether a student who never submitted is marked missing now, or why not.
fn missing_mark(
    sub: &models::Submission,
    now: jiff::Timestamp,
    leave_alone: bool,
) -> Result<(), String> {
    if leave_alone {
        return Err("missing marks are turned off for this publish".to_owned());
    }
    let Some(due) = sub.cached_due_date.as_deref() else {
        return Err("no due date".to_owned());
    };
    match due.parse::<jiff::Timestamp>() {
        Ok(due) if due <= now => Ok(()),
        Ok(_) => Err(format!("not due yet ({due})")),
        Err(_) => Err(format!("unreadable due date '{due}'")),
    }
}

/// What [`execute`] or [`verify`] found.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    /// The Canvas rubric as used, for the rubric link.
    pub rubric: Option<models::Rubric>,
    /// The Canvas rubric used, or `None` when this run posted scores only.
    pub rubric_id: Option<u64>,
    pub created_rubric: bool,
    /// Student ids actually posted.
    pub posted: Vec<u64>,
    /// Student ids already matching the plan; nothing was sent.
    pub unchanged: Vec<u64>,
    pub marked_missing: usize,
    /// Student ids that still differ when Canvas is read back.
    pub failed: Vec<u64>,
    /// Checked rows Canvas has released to students (`posted_at` set): the
    /// rows posted by [`execute`], or every planned row for [`verify`].
    pub visible: Vec<u64>,
    /// The Canvas rubric's criterion ids, in plan order.
    pub criterion_ids: Vec<String>,
    /// Differences found when reading Canvas back (empty = verified).
    pub mismatches: Vec<String>,
}

/// Where each of our criteria and ratings is on a Canvas rubric.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RubricMap {
    /// The Canvas criterion id per criterion, in plan order.
    pub criterion_ids: Vec<String>,
    /// Per criterion, the Canvas rating id of each of our ratings (same
    /// order), when one has exactly its points.
    pub rating_ids: Vec<Vec<Option<String>>>,
}

/// Maps our criteria onto a Canvas rubric: by the linked criterion id first,
/// then by name. Refuses on any missing criterion or point difference.
fn map_rubric(
    rubric: &models::Rubric,
    criteria: &[PublicCriterion],
    link: Option<&crate::rubric::RubricLink>,
) -> Result<RubricMap, PublishError> {
    let mut map = RubricMap {
        criterion_ids: Vec::new(),
        rating_ids: Vec::new(),
    };
    let mut problems = Vec::new();
    for c in criteria {
        let linked = link
            .and_then(|l| l.canvas_id(&c.slug))
            .and_then(|id| rubric.data.iter().find(|r| r.id == id));
        let exact = || rubric.data.iter().find(|r| r.description == c.name);
        let prefixed = || {
            let prefixed: Vec<_> = rubric
                .data
                .iter()
                .filter(|r| {
                    r.description.len() >= TRUNCATED_NAME_MIN && c.name.starts_with(&r.description)
                })
                .collect();
            (prefixed.len() == 1).then(|| prefixed[0])
        };
        match linked.or_else(exact).or_else(prefixed) {
            None => problems.push(format!("no criterion named '{}'", c.name)),
            Some(f) if (f.points - c.points).abs() > EPS => problems.push(format!(
                "'{}' is {} pts on Canvas but {} pts here",
                c.name,
                num(f.points),
                num(c.points)
            )),
            Some(f) => {
                map.criterion_ids.push(f.id.clone());
                map.rating_ids
                    .push(c.ratings.iter().map(|r| rating_id(f, r)).collect());
            }
        }
    }
    if problems.is_empty() {
        Ok(map)
    } else {
        Err(PublishError::Mismatch(format!(
            "the rubric attached on Canvas (id {}) does not match this assignment's rubric: {}. \
             Replace it with this rubric, publish scores only, or align the two",
            rubric.id,
            problems.join("; ")
        )))
    }
}

/// The Canvas rating worth exactly this rating's points, preferring the one
/// with the same label. Canvas stores whatever id it is sent, so a rating id
/// whose points differ is never sent.
fn rating_id(criterion: &models::RubricCriterion, ours: &PublicRating) -> Option<String> {
    let same_points: Vec<_> = criterion
        .ratings
        .iter()
        .filter(|r| (r.points - ours.points).abs() < EPS)
        .collect();
    same_points
        .iter()
        .find(|r| r.description.trim().eq_ignore_ascii_case(ours.label.trim()))
        .or_else(|| (same_points.len() == 1).then(|| &same_points[0]))
        .map(|r| r.id.clone())
}

/// Every difference between one Canvas row and its planned grade.
fn row_mismatches(
    row: &CanvasRow,
    grade: &PlannedGrade,
    criteria: &[PublicCriterion],
    ids: &[String],
) -> Vec<String> {
    let uid = grade.student_id;
    let mut found = Vec::new();
    if row.workflow_state != "graded" {
        found.push(format!(
            "student {uid}: workflow_state is '{}', expected 'graded'",
            row.workflow_state
        ));
    }
    if row
        .entered_score
        .is_none_or(|s| (s - grade.score).abs() > EPS)
    {
        found.push(format!(
            "student {uid}: Canvas has {:?}, expected {}",
            row.entered_score,
            num(grade.score)
        ));
    }
    for ((criterion, id), (points, comment)) in criteria.iter().zip(ids).zip(&grade.criteria) {
        let entry = row.assessed.get(id);
        let got = entry.and_then(|a| a.points);
        if got.is_none_or(|g| (g - points).abs() > EPS) {
            found.push(format!(
                "student {uid}: '{}' has {got:?}, expected {}",
                criterion.name,
                num(*points)
            ));
        }
        let want = comment.trim();
        let have = entry
            .and_then(|a| a.comments.as_deref())
            .unwrap_or_default()
            .trim();
        if want != have {
            found.push(format!(
                "student {uid}: '{}' comment differs (Canvas {have:?}, expected {want:?})",
                criterion.name
            ));
        }
    }
    found
}

/// Re-reads every planned submission and diffs it against the plan, including
/// the `late_policy_status` of rows that should be marked missing.
///
/// Also returns which of `released` students can see now (`posted_at` set).
async fn verify_rows(
    client: &CanvasClient,
    plan: &Plan,
    ids: &[String],
    released: &[u64],
) -> Result<Checked, PublishError> {
    let after: HashMap<u64, models::Submission> = client
        .submissions_with_assessments(plan.course_id, plan.assignment_id)
        .await?
        .into_iter()
        .map(|s| (s.user_id, s))
        .collect();
    let mut failed = Vec::new();
    let mut mismatches = Vec::new();
    for grade in &plan.grades {
        let found = after.get(&grade.student_id).map_or_else(
            || {
                vec![format!(
                    "student {}: no submission row on Canvas",
                    grade.student_id
                )]
            },
            |sub| row_mismatches(&CanvasRow::from(sub), grade, &plan.criteria, ids),
        );
        if !found.is_empty() {
            failed.push(grade.student_id);
            mismatches.extend(found);
        }
    }
    for student in &plan.mark_missing {
        let state = after
            .get(student)
            .and_then(|s| s.late_policy_status.as_deref());
        if state != Some("missing") {
            failed.push(*student);
            mismatches.push(format!(
                "student {student}: late_policy_status is {state:?}, expected 'missing'"
            ));
        }
    }
    let visible = released
        .iter()
        .copied()
        .filter(|id| after.get(id).is_some_and(|s| s.posted_at.is_some()))
        .collect();
    Ok(Checked {
        failed,
        mismatches,
        visible,
    })
}

/// What re-reading Canvas found.
struct Checked {
    failed: Vec<u64>,
    mismatches: Vec<String>,
    visible: Vec<u64>,
}

/// Refuses to write when a planned row's grade or workflow changed on Canvas
/// since the plan was made (e.g. a grade entered in `SpeedGrader`).
async fn reject_drifted_rows(client: &CanvasClient, plan: &Plan) -> Result<(), PublishError> {
    if plan.grades.is_empty() {
        return Ok(());
    }
    let now: HashMap<u64, models::Submission> = client
        .submissions_with_assessments(plan.course_id, plan.assignment_id)
        .await?
        .into_iter()
        .map(|s| (s.user_id, s))
        .collect();
    let mut drifted = Vec::new();
    for grade in &plan.grades {
        let Some(sub) = now.get(&grade.student_id) else {
            drifted.push(format!("{} (gone from Canvas)", grade.student_id));
            continue;
        };
        let row = CanvasRow::from(sub);
        let changed = row.workflow_state != grade.current.workflow_state
            || row.entered_score.map(f64::to_bits) != grade.current.entered_score.map(f64::to_bits);
        if changed {
            drifted.push(match &sub.user {
                Some(user) if !user.name.is_empty() => {
                    format!("{} ({})", user.name, grade.student_id)
                }
                _ => grade.student_id.to_string(),
            });
        }
    }
    if drifted.is_empty() {
        Ok(())
    } else {
        Err(PublishError::Mismatch(format!(
            "Canvas changed since planning for {}; re-plan before sending",
            drifted.join(", ")
        )))
    }
}

/// Performs a plan: rubric (unless scores-only), grades, missing marks, then
/// verification. Rows already matching the plan are left alone.
pub async fn execute(client: &CanvasClient, plan: &Plan) -> Result<Outcome, PublishError> {
    reject_drifted_rows(client, plan).await?;
    // Marking missing rows needs no rubric: build or check one only when a
    // grade carries rubric assessments.
    let (rubric, created) = if plan.no_rubric || plan.grades.is_empty() {
        (None, false)
    } else if let Some(id) = plan.existing_rubric {
        (Some(client.rubric(plan.course_id, id).await?), false)
    } else if let Some(id) = plan.reuse_rubric {
        client
            .associate_rubric(plan.course_id, id, plan.assignment_id)
            .await?;
        (Some(client.rubric(plan.course_id, id).await?), false)
    } else {
        let criteria = canvas_criteria(
            &plan.criteria,
            None,
            None,
            plan.share_descriptions,
            &mut Vec::new(),
        );
        let form = rubric_form(&criteria, plan.assignment_id, &plan.title);
        (
            Some(client.create_rubric(plan.course_id, &form).await?),
            true,
        )
    };
    let map = match &rubric {
        Some(rubric) => map_rubric(rubric, &plan.criteria, plan.link.as_ref())?,
        None => RubricMap {
            criterion_ids: Vec::new(),
            rating_ids: Vec::new(),
        },
    };
    let ids = &map.criterion_ids;

    let mut posted = Vec::new();
    let mut unchanged = Vec::new();
    for grade in &plan.grades {
        if row_mismatches(&grade.current, grade, &plan.criteria, ids).is_empty() {
            unchanged.push(grade.student_id);
            continue;
        }
        let mut body = json!({
            "submission": {"posted_grade": num(grade.score)},
        });
        if !plan.no_rubric {
            body["rubric_assessment"] = json!(assessment(plan, &map, grade));
        }
        client
            .update_submission_json(plan.course_id, plan.assignment_id, grade.student_id, &body)
            .await?;
        posted.push(grade.student_id);
    }
    for student in &plan.mark_missing {
        let body = json!({"submission": {"late_policy_status": "missing"}});
        client
            .update_submission_json(plan.course_id, plan.assignment_id, *student, &body)
            .await?;
    }

    // Every posted row is re-read: a `posted_at` means the grade reached
    // the student.
    let checked = verify_rows(client, plan, ids, &posted).await?;
    Ok(Outcome {
        rubric_id: rubric.as_ref().map(|r| r.id),
        rubric,
        created_rubric: created,
        posted,
        unchanged,
        marked_missing: plan.mark_missing.len(),
        failed: checked.failed,
        visible: checked.visible,
        criterion_ids: map.criterion_ids,
        mismatches: checked.mismatches,
    })
}

/// One student's rubric assessment: points, the matching Canvas rating, and
/// the comment for every criterion. An empty comment is sent too, so clearing
/// feedback here clears the old comment on Canvas; leaving a criterion out
/// would erase its assessment.
fn assessment(
    plan: &Plan,
    map: &RubricMap,
    grade: &PlannedGrade,
) -> serde_json::Map<String, serde_json::Value> {
    map.criterion_ids
        .iter()
        .enumerate()
        .zip(&grade.criteria)
        .map(|((i, id), (points, comment))| {
            let mut entry = json!({"points": num(*points), "comments": comment});
            let rating = grade.levels.get(i).and_then(|level| {
                let at = plan
                    .criteria
                    .get(i)?
                    .ratings
                    .iter()
                    .position(|r| r.level.eq_ignore_ascii_case(level.trim()))?;
                map.rating_ids.get(i)?.get(at)?.clone()
            });
            if let Some(rating) = rating {
                entry["rating_id"] = json!(rating);
            }
            (id.clone(), entry)
        })
        .collect()
}

/// Reads Canvas against the plan without writing anything. Needs the rubric
/// already attached to the assignment, unless the plan is scores-only.
pub async fn verify(client: &CanvasClient, plan: &Plan) -> Result<Outcome, PublishError> {
    let (rubric_id, ids) = if plan.no_rubric {
        // Nothing to compare but scores.
        (None, Vec::new())
    } else {
        let rubric_id = plan.existing_rubric.ok_or_else(|| {
            PublishError::Mismatch(
                "no rubric is attached on Canvas yet; publish once before verifying".into(),
            )
        })?;
        let rubric = client.rubric(plan.course_id, rubric_id).await?;
        (
            Some(rubric_id),
            map_rubric(&rubric, &plan.criteria, plan.link.as_ref())?.criterion_ids,
        )
    };
    // Verify-only sends nothing, so it cannot expect missing marks to exist.
    let mut checked = plan.clone();
    checked.mark_missing.clear();
    let planned: Vec<u64> = plan.grades.iter().map(|g| g.student_id).collect();
    let found = verify_rows(client, &checked, &ids, &planned).await?;
    Ok(Outcome {
        rubric_id,
        rubric: None,
        created_rubric: false,
        posted: Vec::new(),
        unchanged: Vec::new(),
        marked_missing: 0,
        failed: found.failed,
        visible: found.visible,
        criterion_ids: ids,
        mismatches: found.mismatches,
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
            [("Correct", 1.5), ("Partial", 0.75), ("Incorrect", 0.0)],
            "the local standard rule, on Canvas's scale"
        );
        let essay = build_criteria(&rubric(), 10.0, false).unwrap();
        assert_eq!(essay[1].ratings[0].label, "Perfect");
        assert_eq!(snap_half(&[3.3, 3.3, 3.4], 10.0), [3.0, 3.5, 3.5]);
        assert_eq!(num(3.0), "3");
        assert_eq!(num(2.25), "2.25");
    }

    #[test]
    fn criteria_keep_their_grading_rule_and_likert_labels_differ() {
        let strict: Rubric =
            "[[criterion]]\nname='A'\ndesc='d'\nrating='ternary'\npts=4\ngrading='strict'\n\
             [[criterion]]\nname='B'\ndesc='d'\nrating='likert'\npts=4\n"
                .parse()
                .unwrap();
        let c = build_criteria(&strict, 8.0, true).unwrap();
        let points: Vec<_> = c[0].ratings.iter().map(|r| r.points).collect();
        assert_eq!(points, [4.0, 0.0, 0.0], "strict stays strict on Canvas");
        let likert: Vec<_> = c[1].ratings.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(
            likert,
            [
                "Correct",
                "Mostly correct",
                "Partial",
                "Mostly incorrect",
                "Incorrect"
            ]
        );
        let general = build_criteria(&strict, 8.0, false).unwrap();
        assert_eq!(general[1].ratings[1].label, "Good");
    }

    #[test]
    fn own_levels_keep_their_labels_and_scale() {
        let rubric: Rubric = "[[criterion]]\nname='Plot'\ndesc='secret'\npts=4\nrating='levels'\n\
            [[criterion.level]]\nlabel='No plot'\npoints=0\n\
            [[criterion.level]]\nlabel='Some plot'\npoints=2\nguidance='secret too'\n\
            [[criterion.level]]\nlabel='Clear plot'\npoints=4\n"
            .parse()
            .unwrap();
        let c = build_criteria(&rubric, 8.0, true).unwrap();
        let ratings: Vec<_> = c[0]
            .ratings
            .iter()
            .map(|r| (r.label.as_str(), r.points))
            .collect();
        assert_eq!(
            ratings,
            [("Clear plot", 8.0), ("Some plot", 4.0), ("No plot", 0.0)]
        );
        let form = rubric_form(
            &canvas_criteria(&c, None, None, false, &mut Vec::new()),
            42,
            "Lab 1",
        );
        assert!(form.iter().all(|(_, v)| !v.contains("secret")));
    }

    #[test]
    fn scaled_levels_never_exceed_their_snapped_criterion() {
        let rubric: Rubric = "[[criterion]]\nname='A'\ndesc='d'\npts=4\nrating='levels'\n\
            [[criterion.level]]\nlabel='None'\npoints=0\n[[criterion.level]]\nlabel='Most'\npoints=3\n\
            [[criterion.level]]\nlabel='All'\npoints=4\n\
            [[criterion]]\nname='B'\ndesc='d'\npts=8\nrating='binary'\n"
            .parse()
            .unwrap();
        let c = build_criteria(&rubric, 11.0, false).unwrap();
        assert_eq!((c[0].points, c[1].points), (3.5, 7.5));
        let top = c[0].ratings[0].points;
        assert_eq!(top, c[0].points, "the top level is the criterion's points");
        assert_eq!(c[0].ratings[1].points, 2.63, "3 × 3.5 / 4, rounded");
    }

    #[test]
    fn rubric_form_carries_names_and_labels_only() {
        let c = build_criteria(&rubric(), 10.0, true).unwrap();
        let form = rubric_form(
            &canvas_criteria(&c, None, None, false, &mut Vec::new()),
            42,
            "Lab 1",
        );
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

    /// Options for a plan where TATA itself posted `score` for `student`.
    fn posted(student: u64, score: f64) -> PlanOptions {
        PlanOptions {
            last_posted: HashMap::from([(student, score)]),
            ..PlanOptions::default()
        }
    }

    async fn canvas_with(existing_rubric: bool, submissions: serde_json::Value) -> MockServer {
        canvas_then(existing_rubric, submissions.clone(), submissions).await
    }

    /// Canvas whose submissions read changes after two reads (plan and the
    /// pre-write drift guard), as it would after our PUTs.
    async fn canvas_then(
        existing_rubric: bool,
        before: serde_json::Value,
        after: serde_json::Value,
    ) -> MockServer {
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
            .respond_with(ResponseTemplate::new(200).set_body_json(before))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/assignments/2/submissions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(after))
            .mount(&server)
            .await;
        server
    }

    async fn canvas(existing_rubric: bool) -> MockServer {
        canvas_with(
            existing_rubric,
            json!([
                {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 9.0,
                 "workflow_state": "graded", "rubric_assessment": {"_a": {"points": 3.0}, "_b": {"points": 7.0}}},
                {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": null},
                {"user_id": 12, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "excused": true},
                {"user_id": 13, "submitted_at": "2026-11-01T00:00:00Z", "points_deducted": 1.0}
            ]),
        )
        .await
    }

    async fn mount_rubric(server: &MockServer) {
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/rubrics/77"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"id": 77, "data": [
                    {"id": "_a", "description": "Load data", "points": 3.0},
                    {"id": "_b", "description": "Explain", "points": 7.0}
                ]})),
            )
            .mount(server)
            .await;
    }

    #[test]
    fn excused_and_graded_rows_are_already_graded() {
        let graded = CanvasRow {
            workflow_state: "graded".into(),
            ..CanvasRow::default()
        };
        assert!(graded.is_graded());
        let excused = CanvasRow {
            excused: true,
            ..CanvasRow::default()
        };
        assert!(excused.is_graded(), "excused rows carry no score");
        let ungraded = CanvasRow {
            workflow_state: "unsubmitted".into(),
            ..CanvasRow::default()
        };
        assert!(!ungraded.is_graded());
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
            &posted(10, 9.0),
        )
        .await
        .unwrap();
        assert_eq!(plan.points_possible, 10.0);
        assert_eq!(plan.grades.len(), 1);
        assert_eq!(plan.grades[0].score, 8.5, "partial on 3 pts = 1.5, plus 7");
        assert_eq!(plan.grades[0].current.entered_score, Some(9.0));
        assert_eq!(plan.skipped, vec![(11, "no submission on Canvas".into())]);
        assert_eq!(plan.mark_missing, vec![11], "excused 12 untouched");
        assert_eq!(plan.late_deductions, vec![13]);
        assert_eq!(plan.existing_rubric, None);
        let requests = server.received_requests().await.unwrap();
        assert!(
            requests.iter().all(|r| r.method.as_str() == "GET"),
            "dry run: {:?}",
            requests
                .iter()
                .map(|r| r.method.as_str())
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn a_score_on_an_ungraded_submission_is_a_placeholder_not_a_hand_grade() {
        let server = canvas_with(
            false,
            json!([{"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 0.0,
                    "workflow_state": "submitted", "grade_matches_current_submission": false}]),
        )
        .await;
        for write in ["POST", "PUT"] {
            Mock::given(method(write))
                .respond_with(ResponseTemplate::new(500))
                .expect(0)
                .mount(&server)
                .await;
        }
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        // Partial on "Load data" is 1.5 of 3: 8.5 of 10.
        let grades = [grade(10, "partial", "correct")];
        let options = PlanOptions {
            no_rubric: true,
            ..PlanOptions::default()
        };
        let kept = plan(&client, 1, 2, &rubric(), true, &grades, &options)
            .await
            .unwrap();
        assert_eq!(kept.grades, Vec::new());
        assert_eq!(kept.hand_graded, Vec::new(), "nobody graded it by hand");
        assert_eq!(
            kept.placeholders,
            vec![Placeholder {
                student_id: 10,
                canvas: 0.0,
                planned: 8.5
            }]
        );

        let over = plan(
            &client,
            1,
            2,
            &rubric(),
            true,
            &grades,
            &PlanOptions {
                overwrite: true,
                ..options
            },
        )
        .await
        .unwrap();
        assert_eq!((over.grades.len(), over.placeholders.len()), (1, 0));
        assert!(over.grades[0].differs);
    }

    #[tokio::test]
    async fn grades_entered_on_canvas_by_hand_are_kept_unless_overwritten() {
        let server = canvas(false).await;
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        let grades = [grade(10, "correct", "correct")];
        let kept = plan(
            &client,
            1,
            2,
            &rubric(),
            true,
            &grades,
            &PlanOptions::default(),
        )
        .await
        .unwrap();
        assert!(
            kept.grades.is_empty(),
            "9 on Canvas was never posted by TATA"
        );
        assert_eq!(
            kept.hand_graded,
            vec![HandGraded {
                student_id: 10,
                canvas: 9.0,
                planned: 10.0
            }]
        );
        let ours = plan(&client, 1, 2, &rubric(), true, &grades, &posted(10, 9.0))
            .await
            .unwrap();
        assert_eq!(ours.grades.len(), 1, "TATA posted the 9 itself");
        let forced = PlanOptions {
            overwrite: true,
            ..PlanOptions::default()
        };
        let over = plan(&client, 1, 2, &rubric(), true, &grades, &forced)
            .await
            .unwrap();
        assert_eq!((over.grades.len(), over.hand_graded.len()), (1, 0));
    }

    #[tokio::test]
    async fn a_mismatched_canvas_rubric_is_reported_or_replaced() {
        let server = canvas(true).await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/rubrics/77"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"id": 77, "data": [
                    {"id": "_a", "description": "Load data", "points": 4.0}
                ]})),
            )
            .mount(&server)
            .await;
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        let grades = [grade(10, "correct", "correct")];
        let kept = plan(&client, 1, 2, &rubric(), true, &grades, &posted(10, 9.0))
            .await
            .unwrap();
        assert_eq!(kept.existing_rubric, Some(77));
        let problem = kept.rubric_problem.unwrap();
        assert!(
            problem.contains("4 pts on Canvas") && problem.contains("no criterion named 'Explain'"),
            "{problem}"
        );
        let replace = PlanOptions {
            replace_rubric: true,
            ..posted(10, 9.0)
        };
        let replaced = plan(&client, 1, 2, &rubric(), true, &grades, &replace)
            .await
            .unwrap();
        assert_eq!(
            (
                replaced.existing_rubric,
                replaced.replaces_rubric,
                replaced.rubric_problem
            ),
            (None, Some(77), None),
            "a new rubric is created on send"
        );
    }

    /// Canvas whose rubric 77 is a renamed, 20-point copy of `rubric()` on a
    /// 10-point assignment, with rating ids.
    async fn canvas_renamed_rubric() -> MockServer {
        let server = canvas_with(
            true,
            json!([{"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "workflow_state": "submitted"}]),
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/rubrics/77"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 77, "data": [
                {"id": "_a", "description": "Data loading (renamed)", "points": 6.0, "ratings": [
                    {"id": "ra2", "description": "Correct", "points": 6.0},
                    {"id": "ra1", "description": "Partial", "points": 3.0},
                    {"id": "ra0", "description": "Incorrect", "points": 0.0}]},
                {"id": "_b", "description": "Explanation (renamed)", "points": 14.0, "ratings": [
                    {"id": "rb1", "description": "Correct", "points": 14.0},
                    {"id": "rb0", "description": "Incorrect", "points": 0.0}]}
            ]})))
            .mount(&server)
            .await;
        server
    }

    fn link_ab() -> crate::rubric::RubricLink {
        crate::rubric::RubricLink {
            rubric_id: 77,
            library_rubric: "lab".into(),
            owner: crate::rubric::Owner::Canvas,
            criteria: vec![
                crate::rubric::LinkedCriterion {
                    slug: "load_data".into(),
                    canvas_id: "_a".into(),
                },
                crate::rubric::LinkedCriterion {
                    slug: "explain".into(),
                    canvas_id: "_b".into(),
                },
            ],
            synced: crate::rubric::CanvasRubric {
                id: 77,
                title: "Lab".into(),
                points_possible: None,
                criteria: Vec::new(),
            },
            synced_at: 0,
        }
    }

    #[tokio::test]
    async fn a_linked_rubric_posts_by_id_with_rating_ids_at_its_own_scale() {
        let server = canvas_renamed_rubric().await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .mount(&server)
            .await;
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        let grades = [grade(10, "partial", "correct")];
        let unlinked = plan(
            &client,
            1,
            2,
            &rubric(),
            true,
            &grades,
            &PlanOptions::default(),
        )
        .await
        .unwrap();
        assert!(unlinked.rubric_problem.is_some(), "names differ on Canvas");

        let options = PlanOptions {
            link: Some(link_ab()),
            ..PlanOptions::default()
        };
        let planned = plan(&client, 1, 2, &rubric(), true, &grades, &options)
            .await
            .unwrap();
        assert_eq!(planned.rubric_problem, None);
        assert_eq!(
            planned.grades[0].score, 17.0,
            "3 + 14 on the rubric's own 20 points"
        );
        assert!(
            planned.notes[0].contains("totals 20"),
            "{:?}",
            planned.notes
        );
        execute(&client, &planned).await.unwrap();
        let requests = server.received_requests().await.unwrap();
        let put = requests
            .iter()
            .find(|r| r.method.as_str() == "PUT")
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&put.body).unwrap();
        assert_eq!(body["rubric_assessment"]["_a"]["rating_id"], "ra1");
        assert_eq!(body["rubric_assessment"]["_a"]["points"], "3");
        assert_eq!(body["rubric_assessment"]["_b"]["rating_id"], "rb1");
    }

    #[tokio::test]
    async fn a_rubric_from_another_assignment_is_attached_not_copied() {
        let server = canvas(false).await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/rubrics/88"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"id": 88, "data": [
                    {"id": "_a", "description": "Load data", "points": 3.0, "ratings": []},
                    {"id": "_b", "description": "Explain", "points": 7.0, "ratings": []}
                ]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/courses/1/rubric_associations"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 5})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/courses/1/rubrics"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .mount(&server)
            .await;
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        let options = PlanOptions {
            reuse: Some(88),
            ..posted(10, 9.0)
        };
        let planned = plan(
            &client,
            1,
            2,
            &rubric(),
            true,
            &[grade(10, "correct", "correct")],
            &options,
        )
        .await
        .unwrap();
        assert_eq!(
            (planned.existing_rubric, planned.reuse_rubric),
            (None, Some(88))
        );
        let outcome = execute(&client, &planned).await.unwrap();
        assert_eq!(
            (outcome.rubric_id, outcome.created_rubric),
            (Some(88), false)
        );
    }

    #[tokio::test]
    async fn only_unmarked_non_submitters_are_marked_missing() {
        let server = canvas_with(
            false,
            json!([
                {"user_id": 10, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": "extended"},
                {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": "none"},
                {"user_id": 12, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": null},
                {"user_id": 13, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": "missing"},
                {"user_id": 14, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": ""}
            ]),
        )
        .await;
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        let plan = plan(&client, 1, 2, &rubric(), true, &[], &PlanOptions::default())
            .await
            .unwrap();
        assert_eq!(
            plan.mark_missing,
            vec![12, 14],
            "only rows Canvas has no status for are marked missing"
        );
    }

    #[tokio::test]
    async fn posting_in_a_linked_discussion_counts_as_submitting() {
        let server = canvas_with(
            false,
            json!([
                {"user_id": 10, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z"},
                {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z"}
            ]),
        )
        .await;
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        let options = PlanOptions {
            handed_in_elsewhere: HashSet::from([10]),
            ..PlanOptions::default()
        };
        let planned = plan(
            &client,
            1,
            2,
            &rubric(),
            true,
            &[grade(10, "partial", "correct")],
            &options,
        )
        .await
        .unwrap();
        assert_eq!(planned.grades.len(), 1, "{:?}", planned.skipped);
        assert_eq!(planned.grades[0].student_id, 10);
        assert_eq!(planned.mark_missing, vec![11], "the poster is not missing");
    }

    #[tokio::test]
    async fn only_students_past_their_due_date_are_marked_missing() {
        let server = canvas_with(
            false,
            json!([
                {"user_id": 10, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z"},
                {"user_id": 11, "submitted_at": null, "cached_due_date": "2999-01-01T00:00:00Z"},
                {"user_id": 12, "submitted_at": null, "cached_due_date": null}
            ]),
        )
        .await;
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        let planned = plan(&client, 1, 2, &rubric(), true, &[], &PlanOptions::default())
            .await
            .unwrap();
        assert_eq!(planned.mark_missing, vec![10]);
        assert_eq!(
            planned.not_marked,
            vec![
                (11, "not due yet (2999-01-01T00:00:00Z)".into()),
                (12, "no due date".into())
            ]
        );
        let off = PlanOptions {
            no_mark_missing: true,
            ..PlanOptions::default()
        };
        let planned = plan(&client, 1, 2, &rubric(), true, &[], &off)
            .await
            .unwrap();
        assert_eq!(planned.mark_missing, Vec::<u64>::new());
        assert_eq!(planned.not_marked.len(), 3);
    }

    #[tokio::test]
    async fn excused_rows_are_skipped_even_when_they_submitted() {
        let server = canvas_with(
            false,
            json!([
                {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "excused": true}
            ]),
        )
        .await;
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        let plan = plan(
            &client,
            1,
            2,
            &rubric(),
            true,
            &[grade(10, "correct", "correct")],
            &PlanOptions::default(),
        )
        .await
        .unwrap();
        assert!(plan.grades.is_empty(), "no grade for an excused student");
        assert_eq!(plan.skipped, vec![(10, "excused on Canvas".into())]);
        assert_eq!(plan.mark_missing, Vec::<u64>::new());
    }

    #[tokio::test]
    async fn verify_only_does_not_expect_missing_marks() {
        let server = canvas_with(
            true,
            json!([
                {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 10.0,
                 "workflow_state": "graded",
                 "rubric_assessment": {
                    "_a": {"points": 3.0, "comments": "Check the NaNs."},
                    "_b": {"points": 7.0}
                 }},
                {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": null}
            ]),
        )
        .await;
        mount_rubric(&server).await;
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        let plan = plan(
            &client,
            1,
            2,
            &rubric(),
            true,
            &[grade(10, "correct", "correct")],
            &PlanOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(plan.mark_missing, vec![11]);
        let outcome = verify(&client, &plan).await.unwrap();
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        assert!(
            outcome.mismatches.is_empty(),
            "verify-only sends nothing, so missing marks are not expected: {:?}",
            outcome.mismatches
        );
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
            &posted(10, 9.0),
        )
        .await
        .unwrap();
        // The mock's verification read still reports 9, so verification must
        // notice.
        let outcome = execute(&client, &planned).await.unwrap();
        assert!(outcome.created_rubric);
        assert_eq!((outcome.posted.len(), outcome.marked_missing), (1, 1));
        assert!(
            outcome.mismatches.iter().any(|m| m.contains("expected 10")),
            "{:?}",
            outcome.mismatches
        );
        assert!(
            outcome
                .mismatches
                .iter()
                .any(|m| m.contains("late_policy_status is None, expected 'missing'")),
            "a missing mark Canvas did not take must fail verification: {:?}",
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
        assert_eq!(
            body["rubric_assessment"]["_b"]["comments"], "",
            "no feedback clears an old comment"
        );
        let post = requests
            .iter()
            .find(|r| r.method.as_str() == "POST")
            .unwrap();
        assert!(!String::from_utf8_lossy(&post.body).contains("secret"));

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

    #[tokio::test]
    async fn executing_skips_rows_already_matching_the_plan() {
        let row = json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 10.0,
             "workflow_state": "graded",
             "rubric_assessment": {
                "_a": {"points": 3.0, "comments": "Check the NaNs."},
                "_b": {"points": 7.0}
             }},
            {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": null}
        ]);
        let mut marked = row.clone();
        marked[1]["late_policy_status"] = json!("missing");
        let server = canvas_then(true, row, marked).await;
        mount_rubric(&server).await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .mount(&server)
            .await;
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        let planned = plan(
            &client,
            1,
            2,
            &rubric(),
            true,
            &[grade(10, "correct", "correct")],
            &PlanOptions::default(),
        )
        .await
        .unwrap();
        assert!(!planned.grades[0].differs, "Canvas already matches");
        let outcome = execute(&client, &planned).await.unwrap();
        assert_eq!(outcome.unchanged, vec![10]);
        assert_eq!(outcome.posted, Vec::<u64>::new());
        assert_eq!(outcome.marked_missing, 1);
        assert!(outcome.mismatches.is_empty(), "{:?}", outcome.mismatches);
        let requests = server.received_requests().await.unwrap();
        let puts: Vec<_> = requests
            .iter()
            .filter(|r| r.method.as_str() == "PUT")
            .map(|r| r.url.path().to_owned())
            .collect();
        assert_eq!(puts, ["/api/v1/courses/1/assignments/2/submissions/11"]);
    }

    #[tokio::test]
    async fn executing_refuses_rows_changed_on_canvas_since_planning() {
        let server = MockServer::start().await;
        let read = |score: f64| json!([{"user_id": 10, "entered_score": score, "workflow_state": "graded"}]);
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/assignments/2/submissions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(read(10.0)))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        let planned = Plan {
            course_id: 1,
            assignment_id: 2,
            title: "Lab 1".into(),
            points_possible: 10.0,
            criteria: Vec::new(),
            existing_rubric: Some(77),
            rubric_problem: None,
            replaces_rubric: None,
            no_rubric: false,
            grades: vec![PlannedGrade {
                student_id: 10,
                score: 10.0,
                criteria: Vec::new(),
                levels: Vec::new(),
                current: CanvasRow {
                    workflow_state: "graded".into(),
                    entered_score: Some(9.0),
                    ..CanvasRow::default()
                },
                differs: true,
            }],
            skipped: Vec::new(),
            hand_graded: Vec::new(),
            placeholders: Vec::new(),
            ungraded_submitters: Vec::new(),
            mark_missing: Vec::new(),
            not_marked: Vec::new(),
            late_deductions: Vec::new(),
            hidden: true,
            reuse_rubric: None,
            link: None,
            notes: Vec::new(),
            share_descriptions: false,
        };
        let err = execute(&client, &planned).await.unwrap_err().to_string();
        assert!(
            err.contains("changed since planning") && err.contains("10"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn verifying_reports_score_criterion_workflow_and_comment_mismatches() {
        let server = canvas_with(
            true,
            json!([
                {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 9.0,
                 "workflow_state": "submitted",
                 "rubric_assessment": {
                    "_a": {"points": 3.0, "comments": "Wrong."},
                    "_b": {"points": 6.0}
                 }}
            ]),
        )
        .await;
        mount_rubric(&server).await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        let planned = plan(
            &client,
            1,
            2,
            &rubric(),
            true,
            &[grade(10, "correct", "correct")],
            &posted(10, 9.0),
        )
        .await
        .unwrap();
        assert!(planned.grades[0].differs);
        let outcome = verify(&client, &planned).await.unwrap();
        assert_eq!(outcome.failed, vec![10]);
        let all = outcome.mismatches.join("; ");
        assert!(all.contains("workflow_state is 'submitted'"), "{all}");
        assert!(all.contains("Canvas has Some(9.0), expected 10"), "{all}");
        assert!(all.contains("'Explain' has Some(6.0), expected 7"), "{all}");
        assert!(all.contains("comment differs"), "{all}");
        let requests = server.received_requests().await.unwrap();
        assert!(requests.iter().all(|r| r.method.as_str() == "GET"));
    }
}

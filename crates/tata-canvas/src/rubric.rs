//! Rubrics that live on Canvas: the one attached to an assignment, turning it
//! into a local rubric, and the link that remembers which Canvas criterion
//! each local one is.
//!
//! What Canvas does with rubrics (checked on a sandbox course, see
//! `docs/canvas.md`): one rubric can be attached to several assignments;
//! editing a rubric attached to more than one assignment copies it for the
//! assignment named in the request (criterion and rating ids survive if they
//! are sent); editing one attached to a single assignment changes it in
//! place, its points included, even when it has been used for grading.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use tata_core::rubric::{Criterion, CustomLevel, Grading, RatingScale, Rubric, fmt_pts, slugify};

use crate::models;

/// The rubric attached on Canvas, saved next to `raw/` by fetch, under
/// `canvas/`.
pub const ATTACHED_FILE: &str = "attached-rubric.json";
/// How this assignment's local rubric maps onto the Canvas one, under
/// `canvas/`.
pub const LINK_FILE: &str = "rubric-link.json";

/// A rubric on Canvas with every criterion and rating id.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct CanvasRubric {
    pub id: u64,
    pub title: String,
    #[serde(default)]
    pub points_possible: Option<f64>,
    pub criteria: Vec<models::RubricCriterion>,
}

impl CanvasRubric {
    /// The rubric attached to an assignment, as the assignment read returns
    /// it.
    pub fn attached(assignment: &models::Assignment) -> Option<Self> {
        let settings = assignment.rubric_settings.as_ref()?;
        Some(Self {
            id: settings.id,
            title: settings.title.clone(),
            points_possible: settings.points_possible,
            criteria: assignment.rubric.clone().unwrap_or_default(),
        })
    }

    pub fn from_rubric(rubric: &models::Rubric) -> Self {
        Self {
            id: rubric.id,
            title: rubric.title.clone(),
            points_possible: None,
            criteria: rubric.data.clone(),
        }
    }

    pub fn total(&self) -> f64 {
        self.criteria.iter().map(|c| c.points).sum()
    }
}

/// Who decides a linked rubric's structure.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    /// Imported from Canvas: criteria, levels, and points follow Canvas.
    Canvas,
    /// Made in TATA and published: TATA's rubric is the source.
    Tata,
}

/// One local criterion and the Canvas criterion it is.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LinkedCriterion {
    /// The local criterion's id (its slug).
    pub slug: String,
    pub canvas_id: String,
}

/// How an assignment's local rubric maps onto its Canvas rubric.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RubricLink {
    pub rubric_id: u64,
    /// The library rubric this assignment grades with.
    pub library_rubric: String,
    pub owner: Owner,
    pub criteria: Vec<LinkedCriterion>,
    /// The Canvas rubric as it was when the two last agreed.
    pub synced: CanvasRubric,
    /// Unix seconds.
    pub synced_at: i64,
}

impl RubricLink {
    /// The Canvas criterion id for a local criterion.
    pub fn canvas_id(&self, slug: &str) -> Option<&str> {
        self.criteria
            .iter()
            .find(|c| c.slug == slug)
            .map(|c| c.canvas_id.as_str())
    }
}

/// A Canvas rubric turned into a local one.
#[derive(Clone, Debug)]
pub struct Imported {
    pub rubric: Rubric,
    /// Local criterion slug ↔ Canvas criterion id, in order.
    pub criteria: Vec<LinkedCriterion>,
    /// Names of criteria with nothing for the model to go on (no
    /// description, no level guidance): worth filling in.
    pub gaps: Vec<String>,
    /// What was adjusted to make the rubric gradable, in words.
    pub notes: Vec<String>,
}

/// A name unique among `taken` (by slug), from `wanted` or `fallback`.
fn unique_name(wanted: &str, fallback: &str, taken: &mut HashSet<String>) -> String {
    let base = if slugify(wanted).is_ok() {
        wanted.trim().to_owned()
    } else {
        fallback.to_owned()
    };
    let mut name = base.clone();
    let mut n = 2;
    while slugify(&name).map_or(true, |slug| taken.contains(&slug)) {
        name = format!("{base} ({n})");
        n += 1;
    }
    if let Ok(slug) = slugify(&name) {
        taken.insert(slug);
    }
    name
}

/// Turns a Canvas rubric into a local one with the criterion's own levels.
/// Names, points, and labels are kept; Canvas's long descriptions become the
/// model's instructions.
pub fn to_local(canvas: &CanvasRubric) -> Imported {
    let mut taken = HashSet::new();
    let mut criteria = Vec::new();
    let mut linked = Vec::new();
    let mut gaps = Vec::new();
    let mut notes = Vec::new();
    for (i, c) in canvas.criteria.iter().enumerate() {
        let name = unique_name(&c.description, &format!("Criterion {}", i + 1), &mut taken);
        // Lowest first; Canvas lists highest first.
        let mut ratings = c.ratings.clone();
        ratings.reverse();
        ratings.sort_by(|a, b| a.points.total_cmp(&b.points));
        let mut labels = HashSet::new();
        let mut levels: Vec<CustomLevel> = ratings
            .iter()
            .map(|r| {
                let mut label = r.description.trim().to_owned();
                if label.is_empty() {
                    label = format!("{} pts", fmt_pts(r.points));
                }
                if !labels.insert(label.to_lowercase()) {
                    label = format!("{label} ({} pts)", fmt_pts(r.points));
                    labels.insert(label.to_lowercase());
                }
                CustomLevel {
                    label,
                    points: r.points,
                    guidance: r.long_description.trim().to_owned(),
                }
            })
            .collect();
        let pts = levels.iter().map(|l| l.points).fold(c.points, f64::max);
        if levels.first().is_none_or(|l| l.points > 0.0) {
            levels.insert(
                0,
                CustomLevel {
                    label: "No credit".to_owned(),
                    points: 0.0,
                    guidance: String::new(),
                },
            );
            notes.push(format!(
                "'{name}' has no zero-point rating on Canvas; TATA added \"No credit\""
            ));
        }
        if levels.len() < 2 {
            levels.push(CustomLevel {
                label: "Full credit".to_owned(),
                points: pts,
                guidance: String::new(),
            });
            notes.push(format!(
                "'{name}' has a single rating on Canvas; TATA added \"Full credit\""
            ));
        }
        if c.criterion_use_range {
            notes.push(format!(
                "'{name}' is a range on Canvas; TATA gives each level's points"
            ));
        }
        if c.learning_outcome_id.is_some() {
            notes.push(format!(
                "'{name}' measures a learning outcome; TATA grades it but never changes it on \
                 Canvas"
            ));
        }
        let desc = c.long_description.trim().to_owned();
        if desc.is_empty() && levels.iter().all(|l| l.guidance.is_empty()) {
            gaps.push(name.clone());
        }
        if let Ok(slug) = slugify(&name) {
            linked.push(LinkedCriterion {
                slug,
                canvas_id: c.id.clone(),
            });
        }
        criteria.push(Criterion {
            name,
            desc,
            pts,
            rating: RatingScale::Levels,
            grading: Grading::Standard,
            custom_scale: None,
            levels,
            question: None,
            each: None,
        });
    }
    Imported {
        rubric: Rubric { criteria },
        criteria: linked,
        gaps,
        notes,
    }
}

/// One difference between two versions of a rubric.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Change {
    /// The criterion's name (as it reads now, or as it did if removed).
    pub criterion: String,
    /// What changed, in words.
    pub what: String,
    /// Points, levels, or criteria added or removed (anything that changes
    /// scores), rather than wording.
    pub structural: bool,
}

fn points_of(c: &models::RubricCriterion) -> Vec<f64> {
    let mut points: Vec<f64> = c.ratings.iter().map(|r| r.points).collect();
    points.sort_by(f64::total_cmp);
    points
}

/// What differs from `before` to `after`, criteria matched by id (a criterion
/// with no id is new). Descriptions count only with `descriptions`.
pub fn changes(
    before: &[models::RubricCriterion],
    after: &[models::RubricCriterion],
    descriptions: bool,
) -> Vec<Change> {
    let mut out = Vec::new();
    let mut push = |criterion: &str, what: String, structural: bool| {
        out.push(Change {
            criterion: criterion.to_owned(),
            what,
            structural,
        });
    };
    for now in after {
        let Some(old) = before.iter().find(|b| !now.id.is_empty() && b.id == now.id) else {
            push(&now.description, "added".to_owned(), true);
            continue;
        };
        if old.description.trim() != now.description.trim() {
            push(
                &now.description,
                format!("renamed from '{}'", old.description.trim()),
                false,
            );
        }
        if (old.points - now.points).abs() > 1e-6 {
            push(
                &now.description,
                format!("{} → {} pts", fmt_pts(old.points), fmt_pts(now.points)),
                true,
            );
        }
        let (a, b) = (points_of(old), points_of(now));
        if a.len() != b.len() || a.iter().zip(&b).any(|(x, y)| (x - y).abs() > 1e-6) {
            push(
                &now.description,
                "levels or their points changed".to_owned(),
                true,
            );
        } else {
            let label = |c: &models::RubricCriterion, p: f64| {
                c.ratings
                    .iter()
                    .find(|r| (r.points - p).abs() < 1e-6)
                    .map(|r| r.description.trim().to_owned())
            };
            if b.iter().any(|p| label(old, *p) != label(now, *p)) {
                push(&now.description, "level names changed".to_owned(), false);
            }
            let guidance = |c: &models::RubricCriterion| {
                let mut all: Vec<_> = c
                    .ratings
                    .iter()
                    .map(|r| (r.points.to_bits(), r.long_description.trim().to_owned()))
                    .collect();
                all.sort();
                all
            };
            if descriptions && guidance(old) != guidance(now) {
                push(
                    &now.description,
                    "level descriptions changed".to_owned(),
                    false,
                );
            }
        }
        if descriptions && old.long_description.trim() != now.long_description.trim() {
            push(&now.description, "description changed".to_owned(), false);
        }
    }
    for old in before {
        if !after.iter().any(|a| a.id == old.id) {
            push(&old.description, "removed".to_owned(), true);
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    fn canvas() -> CanvasRubric {
        let assignment: models::Assignment = serde_json::from_value(json!({
            "id": 2, "name": "Lab",
            "rubric_settings": {"id": 77, "title": "Lab rubric", "points_possible": 10},
            "rubric": [
                {"id": "_a", "description": "Loads the dataset", "points": 4,
                 "long_description": "Reads data.csv and drops empty rows.",
                 "ratings": [
                    {"id": "r1", "description": "Full marks", "points": 4, "long_description": ""},
                    {"id": "r2", "description": "Minor issues", "points": 3, "long_description": null},
                    {"id": "r3", "description": "No marks", "points": 0}
                 ]},
                {"id": "_b", "description": "Plots", "points": 4, "long_description": "",
                 "criterion_use_range": true,
                 "ratings": [
                    {"id": "r4", "description": "Good", "points": 4},
                    {"id": "r5", "description": "good", "points": 2}
                 ]},
                {"id": "_c", "description": "Plots", "points": 2, "long_description": null,
                 "ratings": [{"id": "r6", "description": "", "points": 2}]}
            ]
        }))
        .unwrap();
        CanvasRubric::attached(&assignment).unwrap()
    }

    #[test]
    fn changes_tell_wording_from_structure() {
        let before = canvas().criteria;
        let mut after = before.clone();
        after[0].description = "Loads data".into();
        after[0].long_description = "New text".into();
        after[1].ratings[1].points = 1.0;
        after[2].ratings[0].description = "Done".into();
        after.remove(1);
        after.push(models::RubricCriterion {
            id: String::new(),
            description: "Tests".into(),
            long_description: String::new(),
            points: 1.0,
            criterion_use_range: false,
            learning_outcome_id: None,
            ratings: Vec::new(),
        });
        let found: Vec<_> = changes(&before, &after, false)
            .into_iter()
            .map(|c| (c.criterion, c.what, c.structural))
            .collect();
        assert_eq!(
            found,
            [
                (
                    "Loads data".to_owned(),
                    "renamed from 'Loads the dataset'".to_owned(),
                    false
                ),
                ("Plots".to_owned(), "level names changed".to_owned(), false),
                ("Tests".to_owned(), "added".to_owned(), true),
                ("Plots".to_owned(), "removed".to_owned(), true),
            ]
        );
        assert!(
            changes(&before, &after, true)
                .iter()
                .any(|c| c.what == "description changed"),
            "descriptions count only when shared"
        );
    }

    #[test]
    fn a_canvas_rubric_becomes_a_gradable_local_one() {
        let r = canvas();
        assert_eq!(
            (r.id, r.title.as_str(), r.total()),
            (77, "Lab rubric", 10.0)
        );
        let imported = to_local(&r);
        imported.rubric.validate().unwrap();
        let c = &imported.rubric.criteria;
        assert_eq!(
            c.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["Loads the dataset", "Plots", "Plots (2)"]
        );
        assert_eq!(c[0].desc, "Reads data.csv and drops empty rows.");
        let labels: Vec<_> = c[0]
            .levels
            .iter()
            .map(|l| (l.label.as_str(), l.points))
            .collect();
        assert_eq!(
            labels,
            [
                ("No marks", 0.0),
                ("Minor issues", 3.0),
                ("Full marks", 4.0)
            ]
        );
        let plots: Vec<_> = c[1].levels.iter().map(|l| l.label.as_str()).collect();
        assert_eq!(
            plots,
            ["No credit", "good", "Good (4 pts)"],
            "a zero level is added; duplicate labels are told apart"
        );
        assert_eq!(c[2].levels.len(), 2, "a single rating gets a zero level");
        assert_eq!(imported.gaps, ["Plots", "Plots (2)"]);
        assert!(
            imported.notes.iter().any(|n| n.contains("range")),
            "{:?}",
            imported.notes
        );
        assert_eq!(
            imported.criteria[2],
            LinkedCriterion {
                slug: "plots_2".into(),
                canvas_id: "_c".into()
            }
        );
    }
}

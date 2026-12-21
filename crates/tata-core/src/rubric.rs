//! Rubrics: criteria, rating scales, and grading schemes.
//!
//! The on-disk format is the TOML used since the Python version:
//!
//! ```toml
//! [[criterion]]
//! name = "Data loading"
//! desc = "Reads the CSV with pandas and drops empty rows."
//! pts = 10
//! rating = "ternary"        # binary | ternary | likert | levels
//! grading = "half up"       # standard (default) | strict | round up | half up | custom
//! # custom_scale = [0, 4, 10]  # only with grading = "custom", lowest → highest
//! ```
//!
//! A criterion can also name its own levels (as a rubric made on Canvas does),
//! lowest first, each with its points and optional guidance for the model:
//!
//! ```toml
//! [[criterion]]
//! name = "Plots the trend"
//! desc = "A line plot of the yearly mean with labelled axes."
//! pts = 4
//! rating = "levels"
//! [[criterion.level]]
//! label = "No plot"
//! points = 0
//! [[criterion.level]]
//! label = "Clear plot"
//! points = 4
//! guidance = "Both axes labelled and the trend visible."
//! ```
//!
//! Criteria can be grouped by question (`question = "Q3"`), as a quiz's
//! are; older rubrics name them `"Q3.1 …"` instead, which still works.
//!
//! A criterion can rate several items of the same kind one by one (each
//! reply in a discussion, each figure in a report) and combine the ratings:
//!
//! ```toml
//! [criterion.each]
//! item = "reply to a classmate"
//! combine = "mean"   # mean (default) | best | worst
//! count = 2          # optional: only the best 2 count; missing ones rate lowest
//! ```

use std::{collections::HashSet, fmt, path::Path, str::FromStr};

use serde::{Deserialize, Serialize};

/// One level of a rating scale: the label the model answers with and the
/// guidance that tells it when to pick this level.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Level {
    pub label: &'static str,
    pub guidance: &'static str,
}

/// How many correctness levels a criterion distinguishes.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RatingScale {
    /// Correct or incorrect.
    Binary,
    /// Correct, partial, or incorrect.
    Ternary,
    /// Five levels from completely incorrect to completely correct.
    Likert,
    /// The criterion's own [`CustomLevel`]s, e.g. a rubric imported from
    /// Canvas.
    Levels,
}

/// One level of a criterion with its own scale.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CustomLevel {
    /// What the model answers with, and what students see on Canvas.
    pub label: String,
    pub points: f64,
    /// When to pick this level; for the model only.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub guidance: String,
}

/// A level of any scale, borrowed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LevelRef<'a> {
    pub label: &'a str,
    pub guidance: &'a str,
}

const COSMETIC_OK: &str = "Differences that are only cosmetic (variable names, formatting, \
     equivalent API calls or constructs, statement order) do not lower the rating.";

const BINARY: &[Level] = &[
    Level {
        label: "incorrect",
        guidance: "Would produce a wrong result, uses a fundamentally wrong approach, errors, \
                   or is missing (pass, NotImplementedError, empty cell).",
    },
    Level {
        label: "correct",
        guidance: "Functionally equivalent to the reference answer. Mark incorrect only when \
                   the result, output, or behavior would differ.",
    },
];

const TERNARY: &[Level] = &[
    Level {
        label: "incorrect",
        guidance: "Fundamentally wrong result, wrong algorithm, errors, or missing entirely.",
    },
    Level {
        label: "partial",
        guidance: "Some correct elements but at least one functional issue: a minor mistake \
                   that changes output, a missing secondary step, or an approach that misses \
                   edge cases. Never for cosmetic differences alone.",
    },
    Level {
        label: "correct",
        guidance: "Functionally equivalent to the reference answer.",
    },
];

const LIKERT: &[Level] = &[
    Level {
        label: "completely incorrect",
        guidance: "Fundamentally wrong, wrong approach, errors, or missing entirely.",
    },
    Level {
        label: "somewhat incorrect",
        guidance: "Shows some awareness of the approach but the implementation is mostly wrong.",
    },
    Level {
        label: "neutral",
        guidance: "Substantial parts correct and substantial parts wrong; errors or omissions \
                   affect the output.",
    },
    Level {
        label: "somewhat correct",
        guidance: "Core logic correct with one minor functional difference (an unhandled edge \
                   case, a slightly-off secondary step).",
    },
    Level {
        label: "completely correct",
        guidance: "Identical to the reference or differs only cosmetically; same output and \
                   behavior.",
    },
];

/// Fraction of a criterion's points each level earns under
/// [`Grading::Standard`], lowest level first.
const BINARY_FRACTIONS: &[f64] = &[0.0, 1.0];
const TERNARY_FRACTIONS: &[f64] = &[0.0, 0.5, 1.0];
const LIKERT_FRACTIONS: &[f64] = &[0.0, 0.0, 0.25, 0.75, 1.0];

impl RatingScale {
    /// The built-in scales (not [`Self::Levels`], which a criterion defines).
    pub const ALL: [Self; 3] = [Self::Binary, Self::Ternary, Self::Likert];

    /// A built-in scale's levels, lowest first; empty for [`Self::Levels`]
    /// (see [`Criterion::levels`]).
    pub const fn preset_levels(self) -> &'static [Level] {
        match self {
            Self::Binary => BINARY,
            Self::Ternary => TERNARY,
            Self::Likert => LIKERT,
            Self::Levels => &[],
        }
    }

    /// Guidance shared by every level of every scale.
    pub const fn general_guidance() -> &'static str {
        COSMETIC_OK
    }

    const fn standard_fractions(self) -> &'static [f64] {
        match self {
            Self::Binary => BINARY_FRACTIONS,
            Self::Ternary => TERNARY_FRACTIONS,
            Self::Likert => LIKERT_FRACTIONS,
            Self::Levels => &[],
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Binary => "binary",
            Self::Ternary => "ternary",
            Self::Likert => "likert",
            Self::Levels => "levels",
        }
    }
}

impl fmt::Display for RatingScale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Position of a level within its [`RatingScale`]; 0 is the lowest.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RatingLevel(pub usize);

/// How a rating turns into points.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum Grading {
    /// Each level earns a fixed fraction of the points (e.g. ternary partial =
    /// ½).
    #[default]
    #[serde(rename = "standard")]
    Standard,
    /// Only the top level earns points.
    #[serde(rename = "strict")]
    Strict,
    /// Standard, rounded up to the next whole point.
    #[serde(rename = "round up")]
    RoundUp,
    /// Standard, rounded up to the next half point.
    #[serde(rename = "half up")]
    HalfUp,
    /// Points per level come from the criterion's `custom_scale`.
    #[serde(rename = "custom")]
    Custom,
}

impl Grading {
    pub const ALL: [Self; 5] = [
        Self::Standard,
        Self::Strict,
        Self::RoundUp,
        Self::HalfUp,
        Self::Custom,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Strict => "strict",
            Self::RoundUp => "round up",
            Self::HalfUp => "half up",
            Self::Custom => "custom",
        }
    }
}

impl fmt::Display for Grading {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One rubric criterion.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Criterion {
    /// Display name; also the source of the criterion's [`slug`](Self::slug).
    pub name: String,
    /// What the grader looks for. Specific enough to locate the relevant part
    /// of the answer.
    pub desc: String,
    /// Points available. `0` is only meaningful for penalty criteria scored
    /// through a custom scale.
    pub pts: f64,
    pub rating: RatingScale,
    #[serde(default)]
    pub grading: Grading,
    /// Points per level, lowest level first. Required for (and only used by)
    /// [`Grading::Custom`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_scale: Option<Vec<f64>>,
    /// The criterion's own levels, lowest first, for
    /// `rating = "levels"`.
    #[serde(default, rename = "level", skip_serializing_if = "Vec::is_empty")]
    pub levels: Vec<CustomLevel>,
    /// The question this criterion belongs to (e.g. `"Q3"` on a quiz).
    /// Criteria of one question are shown together, and a question left
    /// blank is reported as one row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// Rate each item of a kind on its own and combine the ratings into
    /// this criterion's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub each: Option<Each>,
}

/// The question a criterion belongs to: its own `question`, else read from
/// a name like `"Q3.1 …"` (older rubrics).
pub fn question_label(question: Option<&str>, name: &str) -> Option<String> {
    if let Some(q) = question.map(str::trim).filter(|q| !q.is_empty()) {
        return Some(q.to_owned());
    }
    let rest = name.trim().strip_prefix('Q')?;
    let digits_end = rest.find(|c: char| !c.is_ascii_digit())?;
    if digits_end == 0 || !rest[digits_end..].starts_with('.') {
        return None;
    }
    let n: u32 = rest[..digits_end].parse().ok()?;
    Some(format!("Q{n}"))
}

/// How a criterion rates items one by one; see the module docs.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Each {
    /// What is rated, in the singular ("reply to a classmate").
    pub item: String,
    #[serde(default)]
    pub combine: Combine,
    /// Only the best `count` items count, and fewer than `count` items
    /// rate the missing ones at the lowest level. `None` counts every item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}

/// How per-item ratings become one.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Combine {
    /// The level nearest the mean of the items' points (ties go up).
    #[default]
    Mean,
    Best,
    Worst,
}

impl Combine {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mean => "mean",
            Self::Best => "best",
            Self::Worst => "worst",
        }
    }
}

impl Each {
    /// One line for the model on how its item ratings are used.
    pub fn instructions(&self) -> String {
        let how = match self.combine {
            Combine::Mean => "averaged",
            Combine::Best => "the best one counts",
            Combine::Worst => "the weakest one counts",
        };
        let count = self.count.map_or_else(String::new, |n| {
            format!(
                " Only the best {n} count; if there are fewer than {n}, each missing one counts \
                 as the lowest level."
            )
        });
        format!(
            "Rate every {item} in the submission on its own, one entry per {item}, and do not \
             rate anything else. Give an empty list when there is none. Their ratings are \
             {how}.{count}",
            item = self.item
        )
    }
}

impl Criterion {
    /// The question this criterion belongs to, if any.
    pub fn question_label(&self) -> Option<String> {
        question_label(self.question.as_deref(), &self.name)
    }

    /// The level that `item_ratings` (labels; unknown ones ignored) combine
    /// to under [`Each`]; the lowest level when nothing counts. `None` for a
    /// criterion that does not rate items.
    pub fn combine(&self, item_ratings: &[&str]) -> Option<String> {
        let each = self.each.as_ref()?;
        let levels = self.levels();
        let lowest = levels.first()?.label.to_owned();
        let low = self.points_for(RatingLevel(0));
        let mut points: Vec<f64> = item_ratings
            .iter()
            .filter_map(|r| self.points_for_label(r))
            .collect();
        points.sort_by(|a, b| b.total_cmp(a));
        if let Some(n) = each.count {
            let n = n as usize;
            points.truncate(n);
            points.resize(n, low);
        }
        if points.is_empty() {
            return Some(lowest);
        }
        let target = match each.combine {
            Combine::Best => points[0],
            Combine::Worst => points[points.len() - 1],
            #[allow(clippy::cast_precision_loss)]
            Combine::Mean => points.iter().sum::<f64>() / points.len() as f64,
        };
        // The nearest level; on a tie the higher one, so the student gets
        // the benefit of the doubt.
        (0..self.level_count())
            .map(|i| (i, self.points_for(RatingLevel(i))))
            .min_by(|(i, a), (j, b)| {
                (a - target)
                    .abs()
                    .total_cmp(&(b - target).abs())
                    .then(j.cmp(i))
            })
            .map(|(i, _)| levels[i].label.to_owned())
    }

    /// Levels ordered from lowest to highest.
    pub fn levels(&self) -> Vec<LevelRef<'_>> {
        match self.rating {
            RatingScale::Levels => self
                .levels
                .iter()
                .map(|l| LevelRef {
                    label: &l.label,
                    guidance: &l.guidance,
                })
                .collect(),
            preset => preset
                .preset_levels()
                .iter()
                .map(|l| LevelRef {
                    label: l.label,
                    guidance: l.guidance,
                })
                .collect(),
        }
    }

    /// Number of levels.
    pub const fn level_count(&self) -> usize {
        match self.rating {
            RatingScale::Levels => self.levels.len(),
            preset => preset.preset_levels().len(),
        }
    }

    /// The highest level.
    pub const fn top(&self) -> RatingLevel {
        RatingLevel(self.level_count().saturating_sub(1))
    }

    /// Parses a level label case-insensitively (`"Partial"` → ternary level 1).
    pub fn parse_level(&self, label: &str) -> Option<RatingLevel> {
        let label = label.trim();
        self.levels()
            .iter()
            .position(|level| level.label.eq_ignore_ascii_case(label))
            .map(RatingLevel)
    }

    /// The label of `level`, if the scale has it.
    pub fn level_label(&self, level: RatingLevel) -> Option<&str> {
        match self.rating {
            RatingScale::Levels => self.levels.get(level.0).map(|l| l.label.as_str()),
            preset => preset.preset_levels().get(level.0).map(|l| l.label),
        }
    }

    /// Stable identifier used as the key in grading responses.
    pub fn slug(&self) -> Result<String, RubricError> {
        slugify(&self.name)
    }

    /// Points earned at `level`.
    ///
    /// # Panics
    /// If `level` is outside this criterion's scale; [`Rubric::validate`]
    /// rules that out for loaded rubrics.
    pub fn points_for(&self, level: RatingLevel) -> f64 {
        assert!(level.0 < self.level_count(), "level outside rating scale");
        if self.rating == RatingScale::Levels {
            return self.levels[level.0].points;
        }
        let standard = self.pts * self.rating.standard_fractions()[level.0];
        match self.grading {
            Grading::Standard => standard,
            Grading::Strict => {
                if level == self.top() {
                    self.pts
                } else {
                    0.0
                }
            }
            // The epsilon keeps float noise from lifting exact values.
            Grading::RoundUp => (standard - 1e-9).ceil().max(0.0),
            Grading::HalfUp => (standard.mul_add(2.0, -1e-9).ceil() / 2.0).max(0.0),
            // Validated rubrics always have the scale; standard points
            // otherwise.
            Grading::Custom => self
                .custom_scale
                .as_ref()
                .and_then(|scale| scale.get(level.0))
                .copied()
                .unwrap_or(standard),
        }
    }

    /// Points for a rating label, or `None` if the label is not on this
    /// criterion's scale.
    pub fn points_for_label(&self, label: &str) -> Option<f64> {
        self.parse_level(label).map(|level| self.points_for(level))
    }

    fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        let name = &self.name;
        if let Some(each) = &self.each {
            if each.item.trim().is_empty() {
                out.push(format!("'{name}': each.item must say what is rated"));
            }
            if each.count == Some(0) {
                out.push(format!("'{name}': each.count must be 1 or more"));
            }
        }
        if name.trim().is_empty() {
            out.push("criterion name cannot be empty".to_owned());
        }
        if !self.pts.is_finite() || self.pts < 0.0 {
            out.push(format!(
                "'{name}': pts must be 0 or more (got {})",
                fmt_pts(self.pts)
            ));
        }
        if self.rating == RatingScale::Levels {
            out.extend(self.level_problems());
            return out;
        }
        if !self.levels.is_empty() {
            out.push(format!(
                "'{name}': [[criterion.level]] is only used with rating = \"levels\""
            ));
        }
        match (&self.grading, &self.custom_scale) {
            (Grading::Custom, None) => out.push(format!(
                "'{name}': grading = \"custom\" needs a custom_scale"
            )),
            (Grading::Custom, Some(scale)) => {
                let want = self.level_count();
                if scale.len() != want {
                    out.push(format!(
                        "'{name}': custom_scale needs {want} values for a {} scale (got {})",
                        self.rating,
                        scale.len()
                    ));
                }
                if scale.windows(2).any(|w| w[0] > w[1]) {
                    out.push(format!(
                        "'{name}': custom_scale must go from lowest to highest"
                    ));
                }
                if let Some(max) = scale.iter().copied().reduce(f64::max)
                    && max > self.pts
                {
                    out.push(format!(
                        "'{name}': custom_scale values must not exceed pts ({}); highest is {}",
                        fmt_pts(self.pts),
                        fmt_pts(max)
                    ));
                }
            }
            (_, Some(_)) => out.push(format!(
                "'{name}': custom_scale is only used with grading = \"custom\""
            )),
            (_, None) => {}
        }
        out
    }
}

impl Criterion {
    /// Problems with a criterion's own levels.
    fn level_problems(&self) -> Vec<String> {
        let name = &self.name;
        let mut out = Vec::new();
        if self.levels.len() < 2 {
            out.push(format!(
                "'{name}': rating = \"levels\" needs at least two [[criterion.level]]"
            ));
        }
        if self.grading != Grading::Standard || self.custom_scale.is_some() {
            out.push(format!(
                "'{name}': with rating = \"levels\" each level has its own points; drop \
                 grading and custom_scale"
            ));
        }
        let mut labels = HashSet::new();
        for level in &self.levels {
            if level.label.trim().is_empty() {
                out.push(format!("'{name}': a level has no label"));
            } else if !labels.insert(level.label.trim().to_lowercase()) {
                out.push(format!(
                    "'{name}': two levels are labelled '{}'",
                    level.label.trim()
                ));
            }
            if !level.points.is_finite() || level.points > self.pts + 1e-9 {
                out.push(format!(
                    "'{name}': level '{}' is worth {} but the criterion only {}",
                    level.label,
                    fmt_pts(level.points),
                    fmt_pts(self.pts)
                ));
            }
        }
        if self.levels.windows(2).any(|w| w[0].points > w[1].points) {
            out.push(format!(
                "'{name}': levels must go from lowest to highest points"
            ));
        }
        out
    }
}

/// A whole rubric: an ordered list of criteria.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rubric {
    #[serde(default, rename = "criterion")]
    pub criteria: Vec<Criterion>,
}

impl Rubric {
    /// Reads and validates a rubric TOML file.
    pub fn load(path: &Path) -> Result<Self, RubricError> {
        let text = std::fs::read_to_string(path).map_err(|source| RubricError::Io {
            path: path.to_owned(),
            source,
        })?;
        text.parse()
    }

    /// Maximum attainable score (sum of all criterion points).
    pub fn max_points(&self) -> f64 {
        self.criteria.iter().map(|c| c.pts).sum()
    }

    /// Checks every rule a rubric must satisfy and reports all problems at
    /// once.
    pub fn validate(&self) -> Result<(), RubricError> {
        let mut problems = Vec::new();
        if self.criteria.is_empty() {
            problems.push("the rubric has no criteria".to_owned());
        }
        let mut slugs = HashSet::new();
        for criterion in &self.criteria {
            problems.extend(criterion.problems());
            match criterion.slug() {
                Ok(slug) => {
                    if !slugs.insert(slug.clone()) {
                        problems.push(format!(
                            "'{}': another criterion has the same id '{slug}'; rename one",
                            criterion.name
                        ));
                    }
                }
                Err(err) => problems.push(err.to_string()),
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(RubricError::Invalid(problems))
        }
    }

    /// Serializes the rubric back to TOML.
    #[expect(clippy::expect_used, reason = "every field maps onto a TOML value")]
    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).expect("rubric serializes to TOML")
    }
}

impl FromStr for Rubric {
    type Err = RubricError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let rubric: Self = toml::from_str(text).map_err(|e| RubricError::Parse(e.to_string()))?;
        rubric.validate()?;
        Ok(rubric)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RubricError {
    #[error("cannot read rubric {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
    #[error("rubric is not valid TOML: {0}")]
    Parse(String),
    #[error("rubric has problems:\n- {}", .0.join("\n- "))]
    Invalid(Vec<String>),
    #[error("criterion name '{0}' has no letters or digits")]
    EmptySlug(String),
}

/// Converts a criterion name into a `snake_case` identifier.
///
/// `"Q1.2 Plot the data!"` → `"q1_2_plot_the_data"`; names starting with a
/// digit get a `c_` prefix so the result is a valid identifier.
pub fn slugify(name: &str) -> Result<String, RubricError> {
    let mut slug = String::with_capacity(name.len());
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('_') {
            slug.push('_');
        }
    }
    while slug.ends_with('_') {
        slug.pop();
    }
    if slug.is_empty() {
        return Err(RubricError::EmptySlug(name.to_owned()));
    }
    if slug.starts_with(|c: char| c.is_ascii_digit()) {
        slug.insert_str(0, "c_");
    }
    Ok(slug)
}

/// Formats points without a trailing `.0` for whole numbers (`10`, `2.5`).
pub fn fmt_pts(pts: f64) -> String {
    if pts.fract() == 0.0 && pts.abs() < 1e15 {
        format!("{pts:.0}")
    } else {
        format!("{pts}")
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // expected values are exact binary fractions
mod tests {
    use super::*;

    fn criterion(rating: RatingScale, grading: Grading, pts: f64) -> Criterion {
        Criterion {
            name: "X".into(),
            desc: "d".into(),
            pts,
            rating,
            grading,
            custom_scale: None,
            levels: Vec::new(),
            question: None,
            each: None,
        }
    }

    fn custom(rating: RatingScale, pts: f64, scale: &[f64]) -> Criterion {
        Criterion {
            custom_scale: Some(scale.to_vec()),
            ..criterion(rating, Grading::Custom, pts)
        }
    }

    fn pts(c: &Criterion, label: &str) -> f64 {
        c.points_for_label(label).expect("known label")
    }

    #[test]
    fn bundled_rubrics_are_valid() {
        for text in [
            include_str!("../assets/rubrics/example.toml"),
            include_str!("../assets/rubrics/discussion.toml"),
        ] {
            text.parse::<Rubric>().unwrap();
        }
        let discussion: Rubric = include_str!("../assets/rubrics/discussion.toml")
            .parse()
            .unwrap();
        assert!(discussion.criteria.iter().any(|c| c.each.is_some()));
    }

    #[test]
    fn item_ratings_combine_into_one_level() {
        let rubric: Rubric = "[[criterion]]\nname='Replies'\ndesc='d'\npts=6\nrating='ternary'\n\
                              [criterion.each]\nitem='reply'\n"
            .parse()
            .unwrap();
        let mut c = rubric.criteria[0].clone();
        let labels: Vec<String> = c.levels().iter().map(|l| l.label.to_owned()).collect();
        let (low, mid, high) = (labels[0].as_str(), labels[1].as_str(), labels[2].as_str());
        // Mean: 6 + 0 → 3, which is the middle level exactly.
        assert_eq!(c.combine(&[high, low]).as_deref(), Some(mid));
        // 6 + 6 + 0 → 4: nearer the middle (3) than the top (6).
        assert_eq!(c.combine(&[high, high, low]).as_deref(), Some(mid));
        assert_eq!(c.combine(&[]).as_deref(), Some(low), "none rates lowest");
        assert_eq!(c.combine(&["nonsense"]).as_deref(), Some(low));

        c.each.as_mut().unwrap().count = Some(2);
        assert_eq!(
            c.combine(&[high]).as_deref(),
            Some(mid),
            "a missing second reply counts as the lowest"
        );
        assert_eq!(
            c.combine(&[low, high, high]).as_deref(),
            Some(high),
            "best two"
        );

        c.each.as_mut().unwrap().combine = Combine::Worst;
        assert_eq!(c.combine(&[high]).as_deref(), Some(low));
        c.each.as_mut().unwrap().combine = Combine::Best;
        assert_eq!(c.combine(&[low, mid]).as_deref(), Some(mid));

        c.each = None;
        assert_eq!(c.combine(&[high]), None);
    }

    #[test]
    fn mean_ties_go_to_the_higher_level() {
        let rubric: Rubric = "[[criterion]]\nname='R'\ndesc='d'\npts=4\nrating='binary'\n\
                              [criterion.each]\nitem='reply'\n"
            .parse()
            .unwrap();
        let c = &rubric.criteria[0];
        let labels: Vec<&str> = c.levels().iter().map(|l| l.label).collect();
        assert_eq!(
            c.combine(&[labels[0], labels[1]]).as_deref(),
            Some(labels[1])
        );
    }

    #[test]
    fn each_needs_an_item_and_a_positive_count() {
        let err = "[[criterion]]\nname='R'\ndesc='d'\npts=4\nrating='binary'\n\
                   [criterion.each]\nitem=' '\ncount=0\n"
            .parse::<Rubric>()
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("each.item") && err.contains("each.count"),
            "{err}"
        );
    }

    #[test]
    fn custom_likert_maps_lowest_to_highest() {
        let c = custom(RatingScale::Likert, 8.0, &[0.0, 2.0, 4.0, 6.0, 8.0]);
        for (label, want) in [
            ("completely incorrect", 0.0),
            ("somewhat incorrect", 2.0),
            ("neutral", 4.0),
            ("somewhat correct", 6.0),
            ("completely correct", 8.0),
        ] {
            assert!((pts(&c, label) - want).abs() < 1e-12, "{label}");
        }
    }

    #[test]
    fn custom_ternary_and_binary_penalty() {
        let c = custom(RatingScale::Ternary, 6.0, &[0.0, 3.0, 6.0]);
        assert_eq!(
            [pts(&c, "incorrect"), pts(&c, "partial"), pts(&c, "correct")],
            [0.0, 3.0, 6.0]
        );
        let penalty = custom(RatingScale::Binary, 0.0, &[-2.0, 0.0]);
        assert_eq!(penalty.problems(), Vec::<String>::new());
        assert_eq!(pts(&penalty, "correct"), 0.0);
        assert_eq!(pts(&penalty, "incorrect"), -2.0);
    }

    #[test]
    fn labels_are_case_insensitive_and_unknown_is_none() {
        let c = criterion(RatingScale::Ternary, Grading::Standard, 4.0);
        assert_eq!(pts(&c, "  PARTIAL "), 2.0);
        assert_eq!(c.points_for_label("maybe"), None);
        assert_eq!(
            c.points_for_label("neutral"),
            None,
            "likert label on ternary"
        );
    }

    #[test]
    fn round_up() {
        let partial = |p| {
            pts(
                &criterion(RatingScale::Ternary, Grading::RoundUp, p),
                "partial",
            )
        };
        assert_eq!(partial(1.0), 1.0);
        assert_eq!(
            pts(
                &criterion(RatingScale::Ternary, Grading::RoundUp, 4.0),
                "correct"
            ),
            4.0
        );
        assert_eq!(
            pts(
                &criterion(RatingScale::Ternary, Grading::RoundUp, 2.0),
                "incorrect"
            ),
            0.0
        );
    }

    #[test]
    fn half_up_partial_earns_next_half_point() {
        for (p, want) in [
            (0.5, 0.5),
            (1.0, 0.5),
            (1.5, 1.0),
            (2.0, 1.0),
            (2.5, 1.5),
            (3.0, 1.5),
        ] {
            let c = criterion(RatingScale::Ternary, Grading::HalfUp, p);
            assert_eq!(pts(&c, "partial"), want, "pts {p}");
            assert_eq!(pts(&c, "correct"), p);
            assert_eq!(pts(&c, "incorrect"), 0.0);
        }
    }

    #[test]
    fn standard_fractions() {
        let ternary = criterion(RatingScale::Ternary, Grading::Standard, 1.0);
        assert_eq!(pts(&ternary, "partial"), 0.5);
        let likert = criterion(RatingScale::Likert, Grading::Standard, 8.0);
        assert_eq!(pts(&likert, "completely correct"), 8.0);
        assert_eq!(pts(&likert, "somewhat correct"), 6.0);
        assert_eq!(pts(&likert, "neutral"), 2.0);
        assert_eq!(pts(&likert, "somewhat incorrect"), 0.0);
        assert_eq!(pts(&likert, "completely incorrect"), 0.0);
    }

    #[test]
    fn strict_awards_top_level_of_any_scale() {
        // The Python version compared against "correct" and so gave a likert
        // "completely correct" zero under strict; the top level now always
        // wins.
        let likert = criterion(RatingScale::Likert, Grading::Strict, 5.0);
        assert_eq!(pts(&likert, "completely correct"), 5.0);
        assert_eq!(pts(&likert, "somewhat correct"), 0.0);
        let ternary = criterion(RatingScale::Ternary, Grading::Strict, 5.0);
        assert_eq!(pts(&ternary, "partial"), 0.0);
    }

    #[test]
    fn grading_defaults_to_standard() {
        let r: Rubric = "[[criterion]]\nname='X'\ndesc='d'\nrating='binary'\npts=1\n"
            .parse()
            .unwrap();
        assert_eq!(r.criteria[0].grading, Grading::Standard);
    }

    #[test]
    fn validation_reports_every_problem() {
        let text = r#"
            [[criterion]]
            name = "Neg"
            desc = "d"
            rating = "ternary"
            pts = -1

            [[criterion]]
            name = "Over"
            desc = "d"
            rating = "ternary"
            grading = "custom"
            custom_scale = [0, 3, 6]
            pts = 5

            [[criterion]]
            name = "over!"
            desc = "d"
            rating = "binary"
            pts = 1
        "#;
        let Err(RubricError::Invalid(problems)) = text.parse::<Rubric>() else {
            panic!("expected validation failure");
        };
        let joined = problems.join("\n");
        assert!(joined.contains("pts must be 0 or more"), "{joined}");
        assert!(joined.contains("must not exceed pts (5)"), "{joined}");
        assert!(joined.contains("same id 'over'"), "{joined}");
    }

    #[test]
    fn custom_scale_shape_is_checked() {
        let c = Criterion {
            custom_scale: Some(vec![2.0, 1.0]),
            ..criterion(RatingScale::Ternary, Grading::Custom, 5.0)
        };
        let problems = c.problems().join("\n");
        assert!(problems.contains("needs 3 values"));
        assert!(problems.contains("lowest to highest"));
        let missing = criterion(RatingScale::Binary, Grading::Custom, 1.0);
        assert!(missing.problems()[0].contains("needs a custom_scale"));
    }

    #[test]
    fn slugify_matches_python_rules() {
        assert_eq!(slugify("Q1.1 first").unwrap(), "q1_1_first");
        assert_eq!(slugify("  Data  Loading!! ").unwrap(), "data_loading");
        assert_eq!(slugify("1st part").unwrap(), "c_1st_part");
        assert_eq!(slugify("__a__b__").unwrap(), "a_b");
        assert!(slugify("!!!").is_err());
    }

    #[test]
    fn v1_example_rubric_loads_and_round_trips() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1/example_rubric.toml");
        let rubric = Rubric::load(&path).unwrap();
        assert_eq!(rubric.criteria.len(), 2);
        assert_eq!(rubric.max_points(), 30.0);
        let again: Rubric = rubric.to_toml().parse().unwrap();
        assert_eq!(again, rubric);
    }

    #[test]
    fn own_levels_score_round_trip_and_validate() {
        let text = "[[criterion]]\nname='Plot'\ndesc='d'\npts=4\nrating='levels'\n\
            [[criterion.level]]\nlabel='No plot'\npoints=0\n\
            [[criterion.level]]\nlabel='Some plot'\npoints=2\nguidance='Axes missing'\n\
            [[criterion.level]]\nlabel='Clear plot'\npoints=4\n";
        let r: Rubric = text.parse().unwrap();
        let c = &r.criteria[0];
        assert_eq!(c.level_count(), 3);
        assert_eq!(c.points_for_label("some PLOT"), Some(2.0));
        assert_eq!(c.top(), RatingLevel(2));
        assert_eq!(c.levels()[1].guidance, "Axes missing");
        assert_eq!(c.level_label(RatingLevel(2)), Some("Clear plot"));
        let again: Rubric = r.to_toml().parse().unwrap();
        assert_eq!(again, r);

        let bad = "[[criterion]]\nname='P'\ndesc='d'\npts=2\nrating='levels'\ngrading='strict'\n\
            [[criterion.level]]\nlabel='A'\npoints=3\n[[criterion.level]]\nlabel='a'\npoints=1\n";
        let Err(RubricError::Invalid(problems)) = bad.parse::<Rubric>() else {
            panic!("expected problems");
        };
        let joined = problems.join("\n");
        for want in [
            "drop grading",
            "labelled 'a'",
            "worth 3",
            "lowest to highest",
        ] {
            assert!(joined.contains(want), "{want}: {joined}");
        }
        let stray = "[[criterion]]\nname='P'\ndesc='d'\npts=2\nrating='binary'\n\
            [[criterion.level]]\nlabel='A'\npoints=1\n";
        assert!(stray.parse::<Rubric>().is_err());
    }

    #[test]
    fn fmt_pts_drops_trailing_zero() {
        assert_eq!(fmt_pts(10.0), "10");
        assert_eq!(fmt_pts(2.5), "2.5");
    }
}

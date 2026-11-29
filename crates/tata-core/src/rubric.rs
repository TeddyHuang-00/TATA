//! Rubrics: criteria, rating scales, and grading schemes.
//!
//! The on-disk format is the TOML used since the Python version:
//!
//! ```toml
//! [[criterion]]
//! name = "Data loading"
//! desc = "Reads the CSV with pandas and drops empty rows."
//! pts = 10
//! rating = "ternary"        # binary | ternary | likert
//! grading = "half up"       # standard (default) | strict | round up | half up | custom
//! # custom_scale = [0, 4, 10]  # only with grading = "custom", lowest → highest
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
    pub const ALL: [Self; 3] = [Self::Binary, Self::Ternary, Self::Likert];

    /// Levels ordered from lowest to highest correctness.
    pub const fn levels(self) -> &'static [Level] {
        match self {
            Self::Binary => BINARY,
            Self::Ternary => TERNARY,
            Self::Likert => LIKERT,
        }
    }

    /// Guidance shared by every level of every scale.
    pub const fn general_guidance() -> &'static str {
        COSMETIC_OK
    }

    /// Number of levels on this scale.
    pub const fn level_count(self) -> usize {
        self.levels().len()
    }

    /// The highest (fully correct) level.
    pub const fn top(self) -> RatingLevel {
        RatingLevel(self.level_count() - 1)
    }

    /// Parses a level label case-insensitively (`"Partial"` → ternary level 1).
    pub fn parse_level(self, label: &str) -> Option<RatingLevel> {
        let label = label.trim();
        self.levels()
            .iter()
            .position(|level| level.label.eq_ignore_ascii_case(label))
            .map(RatingLevel)
    }

    /// The label of `level`. Panics if the level does not belong to this scale.
    pub const fn label(self, level: RatingLevel) -> &'static str {
        self.levels()[level.0].label
    }

    const fn standard_fraction(self, level: RatingLevel) -> f64 {
        let fractions = match self {
            Self::Binary => BINARY_FRACTIONS,
            Self::Ternary => TERNARY_FRACTIONS,
            Self::Likert => LIKERT_FRACTIONS,
        };
        fractions[level.0]
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Binary => "binary",
            Self::Ternary => "ternary",
            Self::Likert => "likert",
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
}

impl Criterion {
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
        assert!(
            level.0 < self.rating.level_count(),
            "level outside rating scale"
        );
        let standard = self.pts * self.rating.standard_fraction(level);
        match self.grading {
            Grading::Standard => standard,
            Grading::Strict => {
                if level == self.rating.top() {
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
        self.rating
            .parse_level(label)
            .map(|level| self.points_for(level))
    }

    fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        let name = &self.name;
        if name.trim().is_empty() {
            out.push("criterion name cannot be empty".to_owned());
        }
        if !self.pts.is_finite() || self.pts < 0.0 {
            out.push(format!(
                "'{name}': pts must be 0 or more (got {})",
                fmt_pts(self.pts)
            ));
        }
        match (&self.grading, &self.custom_scale) {
            (Grading::Custom, None) => out.push(format!(
                "'{name}': grading = \"custom\" needs a custom_scale"
            )),
            (Grading::Custom, Some(scale)) => {
                let want = self.rating.level_count();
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
    fn fmt_pts_drops_trailing_zero() {
        assert_eq!(fmt_pts(10.0), "10");
        assert_eq!(fmt_pts(2.5), "2.5");
    }
}

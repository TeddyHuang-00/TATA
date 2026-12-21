//! Grading settings, layered workspace → course → assignment.
//!
//! Each of `tata.toml`, `course.toml`, and `assignment.toml` may carry any of
//! the sections below. Lower layers override higher ones key by key inside a
//! section, so a course can set `[grading] provider` once and an assignment
//! only needs `[grading] rubric`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Submission formats the converter understands.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InputFormat {
    Ipynb,
    Python,
    Html,
    Markdown,
    Docx,
    Pptx,
    Pdf,
    Image,
}

/// Every section an assignment can be configured with, after layering.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub processing: Processing,
    pub grading: Grading,
    pub scoring: Scoring,
    pub plagiarism: Plagiarism,
    pub publish: Publish,
    pub hooks: Hooks,
    pub discussion: Discussion,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exam: Option<Exam>,
}

/// What a discussion asks of each student, for participation checks. Zero
/// means no requirement.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Discussion {
    /// Posts that start a thread.
    pub required_posts: u32,
    /// Replies to others.
    pub required_replies: u32,
    /// Words an entry needs to count toward the requirements.
    pub min_words: u32,
}

impl Discussion {
    /// Whether anything is required at all.
    pub const fn is_set(&self) -> bool {
        self.required_posts > 0 || self.required_replies > 0
    }
}

/// Turning raw submissions into Markdown.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Processing {
    /// Formats to accept; `None` accepts everything the converter knows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_formats: Option<Vec<InputFormat>>,
    /// Render page/figure screenshots and send them to a vision model.
    pub visual_evaluation: bool,
    /// Drop embedded base64 images from the Markdown sent to the model.
    pub remove_base64_images: bool,
    /// Strip HTML noise (styles, scripts, widgets, buttons, SVG, callouts).
    pub clean_html: bool,
}

impl Default for Processing {
    fn default() -> Self {
        Self {
            input_formats: None,
            visual_evaluation: false,
            remove_base64_images: true,
            clean_html: true,
        }
    }
}

/// What to grade with.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Grading {
    /// Rubric name in `library/rubrics/` (without `.toml`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rubric: Option<String>,
    /// Prompt names in `library/prompts/` (without `.md`), concatenated in
    /// order.
    pub prompts: Vec<String>,
    /// Provider name in `library/providers/` (without `.toml`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Reference solution, relative to the assignment folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_file: Option<String>,
    /// Submissions graded at the same time.
    pub max_parallel: u32,
}

impl Default for Grading {
    fn default() -> Self {
        Self {
            rubric: None,
            prompts: vec!["system".to_owned()],
            provider: None,
            reference_file: None,
            max_parallel: 8,
        }
    }
}

/// How scores are reported to students.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Scoring {
    pub report_detail: crate::score::ReportDetail,
    pub output_style: crate::score::ReportStyle,
}

/// Rating labels students see on Canvas.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RatingLabels {
    /// Coding labels when the `lab` prompt is used, general ones otherwise.
    #[default]
    Auto,
    /// Correct / Partial / Incorrect.
    Coding,
    /// Perfect / Flawed / Invalid.
    General,
}

impl RatingLabels {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Coding, Self::General];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Coding => "coding",
            Self::General => "general",
        }
    }

    /// Whether coding labels apply, given the prompts an assignment uses.
    pub fn coding(self, prompts: &[String]) -> bool {
        match self {
            Self::Auto => prompts.iter().any(|p| p == "lab"),
            Self::Coding => true,
            Self::General => false,
        }
    }
}

impl std::str::FromStr for RatingLabels {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|l| l.as_str() == s.trim())
            .ok_or_else(|| format!("unknown labels '{s}'; expected auto, coding, or general"))
    }
}

/// Publishing grades to Canvas.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Publish {
    /// Which rating labels the Canvas rubric shows.
    pub labels: RatingLabels,
    /// Send criterion descriptions and level guidance to Canvas, where every
    /// student can read them. Off by default: they often say what a correct
    /// answer is.
    pub sync_descriptions: bool,
}

/// Similarity detection.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Plagiarism {
    /// Pairs at or above this similarity (0–1) are flagged.
    pub display_threshold: f64,
    /// Starter code or notebook handed to students, relative to the
    /// assignment folder; its contents never count as copying.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template_file: Option<String>,
    /// File extensions compared as code.
    pub code_extensions: Vec<String>,
    /// Weight of fingerprint (winnowing) similarity in the blended score.
    pub fingerprint_weight: f64,
    /// Weight of embedding similarity in the blended score.
    pub embedding_weight: f64,
    /// Compute text embeddings (downloads a model on first use).
    pub embedding_enabled: bool,
    pub embedding_model: String,
    /// One-sided significance threshold for flagged pairs across assignments.
    pub pairwise_alpha: f64,
    /// One-sided significance threshold for flagged students across
    /// assignments.
    pub individual_alpha: f64,
    pub score_floor: f64,
    pub score_cap: f64,
}

impl Default for Plagiarism {
    fn default() -> Self {
        Self {
            display_threshold: 0.8,
            template_file: None,
            code_extensions: vec![".py".to_owned()],
            fingerprint_weight: 0.95,
            embedding_weight: 0.05,
            embedding_enabled: false,
            embedding_model: "jinaai/jina-embeddings-v5-omni-small-text-matching".to_owned(),
            pairwise_alpha: 0.01,
            individual_alpha: 0.01,
            score_floor: 0.001,
            score_cap: 0.999,
        }
    }
}

/// Lifecycle points where user scripts can rewrite the payload.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookPoint {
    BeforePreprocess,
    AfterPreprocessFile,
    AfterPreprocess,
    BeforeGrade,
    BeforeGradeSubmission,
    AfterGradeSubmission,
    AfterGrade,
    BeforeScore,
    AfterScore,
}

/// One script or several run in order.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    pub fn as_slice(&self) -> &[String] {
        match self {
            Self::One(s) => std::slice::from_ref(s),
            Self::Many(v) => v,
        }
    }
}

/// Hook scripts (see `docs/guide.md#hooks`): JSON on stdin, JSON on stdout.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hooks {
    /// Script folder, relative to the workspace root.
    pub dir: String,
    pub mounts: BTreeMap<HookPoint, OneOrMany>,
}

impl Default for Hooks {
    fn default() -> Self {
        Self {
            dir: "hooks".to_owned(),
            mounts: BTreeMap::new(),
        }
    }
}

/// Marks an assignment as an exam graded per question.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Exam {
    /// Variant-key TOML, relative to the assignment folder.
    pub keys: String,
}

/// A problem with one settings field, for inline display next to it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Issue {
    /// Dotted path such as `grading.max_parallel`.
    pub field: &'static str,
    pub message: String,
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.field, self.message)
    }
}

impl Settings {
    /// Range and consistency checks. Missing grading inputs (rubric, provider)
    /// are not issues here; see [`Settings::missing_for_grading`].
    pub fn issues(&self) -> Vec<Issue> {
        let mut out = Vec::new();
        let mut push = |field, message: String| out.push(Issue { field, message });

        if !(1..=64).contains(&self.grading.max_parallel) {
            push(
                "grading.max_parallel",
                "must be between 1 and 64".to_owned(),
            );
        }
        if self.grading.prompts.iter().any(|p| p.trim().is_empty()) {
            push("grading.prompts", "prompt names cannot be empty".to_owned());
        }

        let p = &self.plagiarism;
        for (field, value) in [
            ("plagiarism.display_threshold", p.display_threshold),
            ("plagiarism.fingerprint_weight", p.fingerprint_weight),
            ("plagiarism.embedding_weight", p.embedding_weight),
        ] {
            if !(0.0..=1.0).contains(&value) {
                push(field, format!("must be between 0 and 1 (got {value})"));
            }
        }
        if (p.fingerprint_weight + p.embedding_weight - 1.0).abs() > 1e-6 {
            push(
                "plagiarism.embedding_weight",
                format!(
                    "fingerprint_weight + embedding_weight must add up to 1 (got {})",
                    p.fingerprint_weight + p.embedding_weight
                ),
            );
        }
        for (field, value) in [
            ("plagiarism.pairwise_alpha", p.pairwise_alpha),
            ("plagiarism.individual_alpha", p.individual_alpha),
        ] {
            if !(value > 0.0 && value <= 1.0) {
                push(
                    field,
                    format!("must be above 0 and at most 1 (got {value})"),
                );
            }
        }
        if !(p.score_floor > 0.0 && p.score_floor < 0.5) {
            push(
                "plagiarism.score_floor",
                "must be between 0 and 0.5".to_owned(),
            );
        }
        if !(p.score_cap > 0.5 && p.score_cap < 1.0) {
            push(
                "plagiarism.score_cap",
                "must be between 0.5 and 1".to_owned(),
            );
        }
        if p.code_extensions.is_empty() {
            push(
                "plagiarism.code_extensions",
                "list at least one extension".to_owned(),
            );
        }

        for (point, scripts) in &self.hooks.mounts {
            if scripts.as_slice().is_empty()
                || scripts.as_slice().iter().any(|s| s.trim().is_empty())
            {
                push(
                    "hooks.mounts",
                    format!("{point:?}: script paths cannot be empty"),
                );
            }
        }
        if let Some(exam) = &self.exam
            && exam.keys.trim().is_empty()
        {
            push("exam.keys", "cannot be empty".to_owned());
        }
        out
    }

    /// What still has to be chosen before this assignment can be graded.
    pub fn missing_for_grading(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.grading.rubric.is_none() {
            out.push("rubric");
        }
        if self.grading.provider.is_none() {
            out.push("provider");
        }
        if self.grading.prompts.is_empty() {
            out.push("prompt");
        }
        out
    }

    /// Normalizes user input: extensions get a leading dot and lowercase.
    pub fn normalize(&mut self) {
        for ext in &mut self.plagiarism.code_extensions {
            let trimmed = ext.trim().to_lowercase();
            *ext = if trimmed.starts_with('.') {
                trimmed
            } else {
                format!(".{trimmed}")
            };
        }
    }
}

/// Section names that are settings (everything else in a file is identity).
pub const SECTIONS: [&str; 8] = [
    "processing",
    "grading",
    "scoring",
    "plagiarism",
    "publish",
    "hooks",
    "discussion",
    "exam",
];

/// Merges `layer` over `base`: for each settings section, keys in `layer`
/// win; tables nested one level deeper (e.g. `hooks.mounts`) merge too.
pub fn merge_layer(base: &mut toml::Table, layer: &toml::Table) {
    for section in SECTIONS {
        let Some(toml::Value::Table(overrides)) = layer.get(section) else {
            continue;
        };
        let entry = base
            .entry(section)
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        let toml::Value::Table(target) = entry else {
            *entry = toml::Value::Table(overrides.clone());
            continue;
        };
        for (key, value) in overrides {
            match (target.get_mut(key), value) {
                (Some(toml::Value::Table(inner)), toml::Value::Table(more)) => {
                    for (k, v) in more {
                        inner.insert(k.clone(), v.clone());
                    }
                }
                _ => {
                    target.insert(key.clone(), value.clone());
                }
            }
        }
    }
}

/// Builds [`Settings`] from layers ordered from most general to most specific.
pub fn resolve<'a>(
    layers: impl IntoIterator<Item = &'a toml::Table>,
) -> Result<Settings, toml::de::Error> {
    let mut merged = toml::Table::new();
    for layer in layers {
        merge_layer(&mut merged, layer);
    }
    let mut settings: Settings = merged.try_into()?;
    settings.normalize();
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn table(text: &str) -> toml::Table {
        text.parse().unwrap()
    }

    #[test]
    fn defaults_are_valid() {
        let s = Settings::default();
        assert_eq!(s.issues(), vec![]);
        assert_eq!(s.missing_for_grading(), vec!["rubric", "provider"]);
    }

    #[test]
    fn lower_layers_win_key_by_key() {
        let workspace = table(
            "[grading]\nprovider = 'ollama'\nmax_parallel = 4\n\
             [hooks.mounts]\nbefore_grade = 'a.py'\nafter_grade = 'b.py'\n",
        );
        let course = table("[grading]\nprovider = 'deepseek'\n[course]\nid = 1\n");
        let assignment = table(
            "[grading]\nrubric = 'lab1'\n[hooks.mounts]\nafter_grade = ['c.py', 'd.py']\n\
             [assignment]\nid = 2\n",
        );
        let s = resolve([&workspace, &course, &assignment]).unwrap();
        assert_eq!(s.grading.provider.as_deref(), Some("deepseek"));
        assert_eq!(s.grading.rubric.as_deref(), Some("lab1"));
        assert_eq!(s.grading.max_parallel, 4);
        assert_eq!(
            s.hooks.mounts[&HookPoint::BeforeGrade],
            OneOrMany::One("a.py".into())
        );
        assert_eq!(
            s.hooks.mounts[&HookPoint::AfterGrade].as_slice(),
            ["c.py", "d.py"]
        );
        assert_eq!(s.missing_for_grading(), Vec::<&str>::new());
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let err = resolve([&table("[grading]\nrubrik = 'x'\n")]).unwrap_err();
        assert!(err.to_string().contains("rubrik"), "{err}");
    }

    #[test]
    fn issues_name_the_field() {
        let s = resolve([&table(
            "[grading]\nmax_parallel = 0\n[plagiarism]\nembedding_weight = 0.5\nscore_cap = 1.0\n",
        )])
        .unwrap();
        let fields: Vec<_> = s.issues().iter().map(|i| i.field).collect();
        assert_eq!(
            fields,
            vec![
                "grading.max_parallel",
                "plagiarism.embedding_weight",
                "plagiarism.score_cap"
            ]
        );
    }

    #[test]
    fn rating_labels_follow_the_lab_prompt_only_on_auto() {
        let lab = ["system".to_owned(), "lab".to_owned()];
        assert!(RatingLabels::Auto.coding(&lab));
        assert!(!RatingLabels::Auto.coding(&["system".to_owned()]));
        assert!(!RatingLabels::General.coding(&lab));
        assert!(RatingLabels::Coding.coding(&[]));
        let s = resolve([&table("[publish]\nlabels = 'general'\n")]).unwrap();
        assert_eq!(s.publish.labels, RatingLabels::General);
        assert_eq!("coding".parse(), Ok(RatingLabels::Coding));
    }

    #[test]
    fn extensions_are_normalized() {
        let s = resolve([&table("[plagiarism]\ncode_extensions = ['PY', ' .R ']\n")]).unwrap();
        assert_eq!(s.plagiarism.code_extensions, vec![".py", ".r"]);
    }
}

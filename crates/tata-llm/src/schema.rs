//! The JSON schema a grading reply must follow, built from the rubric.
//!
//! One property per criterion (keyed by slug). Each holds the model's
//! reasoning *first*, then the rating (an enum of the scale's labels, with
//! level guidance), then student-facing feedback.

use std::fmt::Write as _;

use serde_json::{Value, json};
use struct_llm::ToolDefinition;
use tata_core::rubric::{RatingScale, Rubric, RubricError};

/// Name of the forced tool in tool-call mode.
pub const TOOL_NAME: &str = "submit_grades";

/// Reasoning template the model fills before choosing a rating.
pub const CHAIN_OF_THOUGHT: &str = "Your reasoning MUST follow this template:\n\n\
1. DIFFERENCES: List every difference between the reference and the student answer. \
Classify each as FUNCTIONAL (changes output/behavior or errors), COSMETIC (naming, \
formatting, an equivalent approach with the same result), or MISSING (a required element \
is absent).\n\
2. RATING: Based on the differences, the rating is ___ because ___. Only COSMETIC \
differences → the highest level; some FUNCTIONAL or MISSING with core understanding shown \
→ an intermediate level; fundamentally wrong or empty → the lowest level.\n\
3. FEEDBACK: Brief, actionable feedback (null if only cosmetic differences).";

const FEEDBACK: &str = "Actionable feedback for the student on this criterion, or null \
when the answer is correct and has no major flaw.";

fn rating_description(scale: RatingScale, criterion_desc: &str) -> String {
    let mut text = format!("What this criterion checks: {criterion_desc}\n\nLevels:");
    for level in scale.levels().iter().rev() {
        let _ = write!(text, "\n- \"{}\": {}", level.label, level.guidance);
    }
    text.push_str("\n\n");
    text.push_str(RatingScale::general_guidance());
    text
}

/// The grading reply schema for `rubric` (strict: no extra properties).
/// Fails only for an unvalidated rubric (a criterion name with no slug).
pub fn grading_schema(rubric: &Rubric) -> Result<Value, RubricError> {
    let mut properties = serde_json::Map::new();
    let mut required = Vec::new();
    for criterion in &rubric.criteria {
        let slug = criterion.slug()?;
        // Highest level first: models tend to read enums top-down.
        let labels: Vec<&str> = criterion
            .rating
            .levels()
            .iter()
            .rev()
            .map(|l| l.label)
            .collect();
        properties.insert(
            slug.clone(),
            json!({
                "type": "object",
                "description": format!("Result for criterion: {}", criterion.name),
                "properties": {
                    "chain_of_thought": {"type": "string", "description": CHAIN_OF_THOUGHT},
                    "rating": {
                        "type": "string",
                        "enum": labels,
                        "description": rating_description(criterion.rating, &criterion.desc),
                    },
                    "feedback": {"type": ["string", "null"], "description": FEEDBACK},
                },
                "required": ["chain_of_thought", "rating", "feedback"],
                "additionalProperties": false,
            }),
        );
        required.push(slug);
    }
    Ok(json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    }))
}

/// The schema wrapped as the tool the model must call.
pub fn grading_tool(rubric: &Rubric) -> Result<ToolDefinition, RubricError> {
    Ok(ToolDefinition {
        name: TOOL_NAME.to_owned(),
        description: "Submit the grade for every rubric criterion.".to_owned(),
        parameters: grading_schema(rubric)?,
    })
}

/// Lower-cases rating values that match an allowed label case-insensitively
/// ("Correct" → "correct"), so trivial casing slips do not cost a retry.
pub fn normalize_ratings(reply: &mut Value, schema: &Value) {
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return;
    };
    for (slug, prop) in props {
        let Some(labels) = prop
            .pointer("/properties/rating/enum")
            .and_then(Value::as_array)
        else {
            continue;
        };
        let Some(rating) = reply.pointer_mut(&format!("/{slug}/rating")) else {
            continue;
        };
        if let Some(given) = rating.as_str().map(str::trim)
            && let Some(label) = labels
                .iter()
                .filter_map(Value::as_str)
                .find(|l| l.eq_ignore_ascii_case(given))
        {
            *rating = Value::String(label.to_owned());
        }
    }
}

/// A model's reasoning split along [`CHAIN_OF_THOUGHT`]'s template.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Reasoning {
    /// Text before the first section (or all of it when the model ignored
    /// the template).
    pub preamble: Option<String>,
    pub differences: Option<String>,
    /// Why the rating was chosen.
    pub rating: Option<String>,
    /// The feedback the model drafted while reasoning.
    pub feedback: Option<String>,
}

impl Reasoning {
    /// Splits `text` at `1. DIFFERENCES:`, `2. RATING:`, `3. FEEDBACK:`
    /// (numbers, bold, and case optional; each at the start of a line).
    pub fn parse(text: &str) -> Self {
        let mut out = Self::default();
        let mut current: Option<usize> = None;
        let mut parts: [String; 4] = Default::default();
        for line in text.lines() {
            if let Some((section, rest)) = section_heading(line) {
                current = Some(section);
                parts[section].push_str(rest);
                parts[section].push('\n');
            } else {
                let part = &mut parts[current.unwrap_or(0)];
                part.push_str(line);
                part.push('\n');
            }
        }
        let tidy = |s: &str| {
            let s = s.trim();
            (!s.is_empty()).then(|| s.to_owned())
        };
        out.preamble = tidy(&parts[0]);
        out.differences = tidy(&parts[1]);
        out.rating = tidy(&parts[2]);
        out.feedback = tidy(&parts[3]);
        out
    }
}

/// `(section index 1–3, text after the colon)` when `line` opens a section.
fn section_heading(line: &str) -> Option<(usize, &str)> {
    let mut rest = line.trim_start();
    rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    rest = rest.strip_prefix(['.', ')']).unwrap_or(rest).trim_start();
    rest = rest.trim_start_matches(['*', '#', '_']).trim_start();
    for (index, label) in [(1, "DIFFERENCES"), (2, "RATING"), (3, "FEEDBACK")] {
        let Some(head) = rest.get(..label.len()) else {
            continue;
        };
        if !head.eq_ignore_ascii_case(label) {
            continue;
        }
        let after = rest[label.len()..].trim_start_matches(['*', '_']);
        if let Some(body) = after.strip_prefix(':') {
            return Some((index, body.trim_start_matches(['*', '_']).trim()));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn rubric() -> Rubric {
        "[[criterion]]\nname = 'Q1 Load data'\ndesc = 'Reads the CSV'\nrating = 'ternary'\npts = 2\n\
         [[criterion]]\nname = 'Style'\ndesc = 'Readable'\nrating = 'binary'\npts = 1\n"
            .parse()
            .unwrap()
    }

    #[test]
    fn schema_has_one_strict_object_per_criterion() {
        let schema = grading_schema(&rubric()).unwrap();
        assert_eq!(schema["required"], json!(["q1_load_data", "style"]));
        let q1 = &schema["properties"]["q1_load_data"];
        assert_eq!(
            q1["properties"]["rating"]["enum"],
            json!(["correct", "partial", "incorrect"])
        );
        let keys: Vec<_> = q1["properties"].as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            ["chain_of_thought", "rating", "feedback"],
            "reasoning first"
        );
        let desc = q1["properties"]["rating"]["description"].as_str().unwrap();
        assert!(desc.contains("Reads the CSV") && desc.contains("\"partial\":"));
        assert_eq!(schema["additionalProperties"], json!(false));
    }

    #[test]
    fn schema_validates_good_and_rejects_bad_replies() {
        let schema = grading_schema(&rubric()).unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        let good = json!({
            "q1_load_data": {"chain_of_thought": "…", "rating": "partial", "feedback": "Check NaNs."},
            "style": {"chain_of_thought": "…", "rating": "correct", "feedback": null}
        });
        assert!(validator.is_valid(&good));
        let mut bad = good;
        bad["style"]["rating"] = json!("neutral");
        assert!(!validator.is_valid(&bad));
    }

    #[test]
    fn rating_case_is_normalized() {
        let schema = grading_schema(&rubric()).unwrap();
        let mut reply =
            json!({"style": {"rating": " Correct "}, "q1_load_data": {"rating": "nope"}});
        normalize_ratings(&mut reply, &schema);
        assert_eq!(reply["style"]["rating"], "correct");
        assert_eq!(reply["q1_load_data"]["rating"], "nope");
    }

    #[test]
    fn reasoning_splits_into_sections() {
        let r = Reasoning::parse(
            "1. DIFFERENCES: The output is `144`.\n- one\n\n2. RATING: correct — exact.\n\n3. \
             FEEDBACK: None needed.",
        );
        assert_eq!(r.preamble, None);
        assert_eq!(
            r.differences.as_deref(),
            Some("The output is `144`.\n- one")
        );
        assert_eq!(r.rating.as_deref(), Some("correct — exact."));
        assert_eq!(r.feedback.as_deref(), Some("None needed."));

        let bold = Reasoning::parse("Intro\n**Differences:** none\n**Rating**: full");
        assert_eq!(bold.preamble.as_deref(), Some("Intro"));
        assert_eq!(bold.differences.as_deref(), Some("none"));
        assert_eq!(bold.rating.as_deref(), Some("full"));

        let free = Reasoning::parse("The rating is partial because the plot lacks labels.");
        assert_eq!(free.differences, None);
        assert!(free.preamble.is_some());
    }
}

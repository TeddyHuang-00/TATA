//! The JSON schema a grading reply must follow, built from the rubric.
//!
//! One property per criterion (keyed by slug). Each holds the model's
//! reasoning *first*, then the rating (an enum of the scale's labels, with
//! level guidance), then student-facing feedback.
//!
//! A criterion that rates items one by one ([`Each`]) asks instead for a
//! list of items with their ratings; [`combine_items`] then fills in the
//! criterion's rating, so the model never does the arithmetic.

use std::fmt::Write as _;

use serde_json::{Value, json};
use struct_llm::ToolDefinition;
use tata_core::rubric::{Criterion, Each, RatingScale, Rubric, RubricError};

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

fn rating_description(criterion: &Criterion) -> String {
    let mut text = format!("What this criterion checks: {}\n\nLevels:", criterion.desc);
    for level in criterion.levels().iter().rev() {
        if level.guidance.is_empty() {
            let _ = write!(text, "\n- \"{}\"", level.label);
        } else {
            let _ = write!(text, "\n- \"{}\": {}", level.label, level.guidance);
        }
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
        let labels: Vec<&str> = criterion.levels().iter().rev().map(|l| l.label).collect();
        if let Some(each) = &criterion.each {
            properties.insert(slug.clone(), each_schema(criterion, each, &labels));
            required.push(slug);
            continue;
        }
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
                        "description": rating_description(criterion),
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

/// A criterion that rates items one by one: a list of `{item, rating}`
/// instead of one rating.
fn each_schema(criterion: &Criterion, each: &Each, labels: &[&str]) -> Value {
    json!({
        "type": "object",
        "description": format!(
            "Result for criterion: {}. {}",
            criterion.name,
            each.instructions()
        ),
        "properties": {
            "chain_of_thought": {"type": "string", "description": CHAIN_OF_THOUGHT},
            "items": {
                "type": "array",
                "description": each.instructions(),
                "items": {
                    "type": "object",
                    "properties": {
                        "item": {
                            "type": "string",
                            "description": format!(
                                "Which {}, by its heading in the submission.",
                                each.item
                            ),
                        },
                        "rating": {
                            "type": "string",
                            "enum": labels,
                            "description": rating_description(criterion),
                        },
                    },
                    "required": ["item", "rating"],
                    "additionalProperties": false,
                },
            },
            "feedback": {"type": ["string", "null"], "description": FEEDBACK},
        },
        "required": ["chain_of_thought", "items", "feedback"],
        "additionalProperties": false,
    })
}

/// Fills in the rating of every criterion that rates items one by one,
/// from its items' ratings. Run after validation: the schema has no
/// `rating` for those criteria.
pub fn combine_items(reply: &mut Value, rubric: &Rubric) {
    for criterion in rubric.criteria.iter().filter(|c| c.each.is_some()) {
        let Ok(slug) = criterion.slug() else {
            continue;
        };
        let Some(result) = reply.get_mut(&slug).and_then(Value::as_object_mut) else {
            continue;
        };
        let ratings: Vec<&str> = result
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|i| i.get("rating").and_then(Value::as_str))
            .collect();
        if let Some(rating) = criterion.combine(&ratings) {
            result.insert("rating".to_owned(), Value::String(rating));
        }
    }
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
    let fix = |rating: &mut Value, labels: &[Value]| {
        if let Some(given) = rating.as_str().map(str::trim)
            && let Some(label) = labels
                .iter()
                .filter_map(Value::as_str)
                .find(|l| l.eq_ignore_ascii_case(given))
        {
            *rating = Value::String(label.to_owned());
        }
    };
    for (slug, prop) in props {
        if let Some(labels) = prop
            .pointer("/properties/rating/enum")
            .and_then(Value::as_array)
            && let Some(rating) = reply.pointer_mut(&format!("/{slug}/rating"))
        {
            fix(rating, labels);
        }
        if let Some(labels) = prop
            .pointer("/properties/items/items/properties/rating/enum")
            .and_then(Value::as_array)
            && let Some(items) = reply
                .pointer_mut(&format!("/{slug}/items"))
                .and_then(Value::as_array_mut)
        {
            for item in items {
                if let Some(rating) = item.get_mut("rating") {
                    fix(rating, labels);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn own_levels_become_the_choices_with_their_guidance() {
        let rubric: Rubric =
            "[[criterion]]\nname='Plot'\ndesc='A trend plot'\npts=4\nrating='levels'\n\
            [[criterion.level]]\nlabel='No plot'\npoints=0\n\
            [[criterion.level]]\nlabel='Clear plot'\npoints=4\nguidance='Axes labelled'\n"
                .parse()
                .unwrap();
        let schema = grading_schema(&rubric).unwrap();
        let rating = &schema["properties"]["plot"]["properties"]["rating"];
        assert_eq!(rating["enum"], json!(["Clear plot", "No plot"]));
        let text = rating["description"].as_str().unwrap();
        assert!(
            text.contains("\"Clear plot\": Axes labelled") && text.contains("- \"No plot\""),
            "{text}"
        );
    }

    fn rubric() -> Rubric {
        "[[criterion]]\nname = 'Q1 Load data'\ndesc = 'Reads the CSV'\nrating = 'ternary'\npts = 2\n\
         [[criterion]]\nname = 'Style'\ndesc = 'Readable'\nrating = 'binary'\npts = 1\n"
            .parse()
            .unwrap()
    }

    #[test]
    fn items_are_rated_one_by_one_and_combined_here() {
        let rubric: Rubric = "[[criterion]]\nname='Replies'\ndesc='Engages'\npts=4\n\
                              rating='binary'\n[criterion.each]\nitem='reply'\ncombine='best'\n"
            .parse()
            .unwrap();
        let schema = grading_schema(&rubric).unwrap();
        let replies = &schema["properties"]["replies"];
        assert_eq!(
            replies["required"],
            json!(["chain_of_thought", "items", "feedback"])
        );
        let text = replies["properties"]["items"]["description"]
            .as_str()
            .unwrap();
        assert!(
            text.contains("every reply") && text.contains("best one counts"),
            "{text}"
        );

        let labels = &replies["properties"]["items"]["items"]["properties"]["rating"]["enum"];
        let (top, bottom) = (labels[0].as_str().unwrap(), labels[1].as_str().unwrap());
        let mut reply = json!({"replies": {
            "chain_of_thought": "…",
            "items": [
                {"item": "Reply to Alan", "rating": bottom.to_uppercase()},
                {"item": "Reply to Grace", "rating": top},
            ],
            "feedback": null,
        }});
        normalize_ratings(&mut reply, &schema);
        assert_eq!(
            reply["replies"]["items"][0]["rating"], bottom,
            "casing fixed"
        );
        let validator = jsonschema::validator_for(&schema).unwrap();
        assert!(validator.is_valid(&reply));
        combine_items(&mut reply, &rubric);
        assert_eq!(reply["replies"]["rating"], top, "the best reply counts");
        let parsed: tata_core::score::GradeResponse = serde_json::from_value(reply).unwrap();
        assert_eq!(parsed["replies"].items.len(), 2);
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
}

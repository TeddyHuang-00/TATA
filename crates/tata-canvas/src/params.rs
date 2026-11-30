//! The body of a submission status update.

use serde_json::{Map, Value, json};

/// Canvas's status fields for `PUT …/submissions/:user_id`.
///
/// Built through [`SubmissionParams::status`] so `seconds_late_override`
/// can never travel without `late_policy_status = "late"`.
#[derive(Clone, Debug, Default)]
pub struct SubmissionParams {
    fields: Map<String, Value>,
}

impl SubmissionParams {
    pub fn new() -> Self {
        Self::default()
    }

    /// `none`, `late`, `missing`, `extended`, or `excused`. Every status but
    /// `excused` clears the excuse.
    #[must_use]
    pub fn status(mut self, status: &str) -> Self {
        if status == "excused" {
            self.fields.remove("late_policy_status");
            self.fields.insert("excuse".into(), Value::Bool(true));
        } else {
            self.fields.remove("excuse");
            self.fields
                .insert("late_policy_status".into(), status.into());
        }
        self
    }

    /// Seconds late, for a `late` status; dropped by [`Self::body`] otherwise.
    #[must_use]
    pub fn seconds_late(mut self, seconds: u64) -> Self {
        self.fields
            .insert("seconds_late_override".into(), seconds.into());
        self
    }

    /// The JSON Canvas expects.
    pub fn body(&self) -> Value {
        let mut fields = self.fields.clone();
        if fields.get("late_policy_status").and_then(Value::as_str) != Some("late") {
            fields.remove("seconds_late_override");
        }
        json!({ "submission": fields })
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn late_carries_its_seconds_override() {
        let params = SubmissionParams::new().status("late").seconds_late(7200);
        assert_eq!(
            params.body(),
            json!({"submission": {"late_policy_status": "late", "seconds_late_override": 7200}})
        );
    }

    #[test]
    fn excused_is_an_excuse_and_never_late_seconds() {
        let params = SubmissionParams::new().status("late").seconds_late(60);
        assert_eq!(
            params.status("excused").body(),
            json!({"submission": {"excuse": true}})
        );
    }

    #[test]
    fn seconds_never_travel_without_late() {
        let body = SubmissionParams::new()
            .status("missing")
            .seconds_late(60)
            .body();
        assert_eq!(
            body,
            json!({"submission": {"late_policy_status": "missing"}})
        );
    }

    #[test]
    fn switching_back_to_late_drops_the_excuse() {
        let body = SubmissionParams::new()
            .status("excused")
            .status("none")
            .body();
        assert_eq!(body, json!({"submission": {"late_policy_status": "none"}}));
    }
}

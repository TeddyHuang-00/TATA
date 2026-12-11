//! LLM grading for TATA.
//!
//! [`schema`] builds the reply schema from a rubric at run time (struct-llm
//! tool definitions take a runtime schema, which compile-time derives
//! cannot); [`Grader`] sends a submission to any OpenAI-compatible endpoint
//! in tool-call, JSON-schema, or JSON mode, validates the reply, and re-asks
//! when it does not fit. [`agent`] reaches models through Claude Code or
//! Codex instead, on the TA's own plan.

pub mod agent;
pub mod catalog;
mod grader;
pub mod local;
pub mod probe;
pub mod reasoning;
pub mod rubric_gen;
pub mod schema;

pub use grader::{GradeError, GradeInput, GradeOutput, Grader, ImageInput, MAX_IMAGES, Usage};

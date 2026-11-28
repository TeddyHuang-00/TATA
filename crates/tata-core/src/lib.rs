//! TATA domain model.
//!
//! Pure, GUI-free types shared by the pipeline, the CLI, and the desktop app:
//! rubrics and rating scales ([`rubric`]), score arithmetic and reports
//! ([`score`]), and LLM endpoints ([`provider`]).

pub mod provider;
pub mod rubric;
pub mod score;

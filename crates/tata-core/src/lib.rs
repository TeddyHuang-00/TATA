//! TATA domain model.
//!
//! Pure, GUI-free types shared by the pipeline, the CLI, and the desktop app:
//! rubrics and rating scales ([`rubric`]), score arithmetic and reports
//! ([`score`]), LLM endpoints ([`provider`]), and layered settings
//! ([`settings`]).

pub mod provider;
pub mod rubric;
pub mod score;
pub mod settings;

//! TATA domain model.
//!
//! Pure, GUI-free types shared by the pipeline, the CLI, and the desktop app:
//! rubrics and rating scales ([`rubric`]), score arithmetic and reports
//! ([`score`]), LLM endpoints ([`provider`]), and layered settings
//! ([`settings`]), the on-disk workspace ([`workspace`]), a student's part of a
//! discussion ([`discussion`]), quiz answers ([`quiz`]), and machine state
//! ([`store`], [`hash`]).

pub mod discussion;
pub mod edit;
pub mod hash;
pub mod provider;
pub mod quiz;
pub mod rubric;
pub mod score;
pub mod settings;
pub mod store;
pub mod workspace;

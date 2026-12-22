//! Canvas LMS access for TATA.
//!
//! [`CanvasClient`] wraps the REST endpoints TATA needs (profile, courses,
//! assignments, submissions, file downloads) with pagination, retries on
//! rate limits, and errors worded for the person using the app. [`fetch`]
//! downloads an assignment's submissions into the workspace; for a
//! discussion, [`discussion`] cuts the thread into each student's part.

mod client;
pub mod models;
mod params;

pub use client::{CanvasClient, CanvasError};
pub use params::SubmissionParams;
pub mod discussion;
pub mod fetch;
pub mod publish;
pub mod quiz_api;
pub mod quiz_report;
pub mod rubric;

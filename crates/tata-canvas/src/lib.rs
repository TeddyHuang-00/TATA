//! Canvas LMS access for TATA.
//!
//! [`CanvasClient`] wraps the REST endpoints TATA needs (profile, courses,
//! assignments, submissions, file downloads) with pagination, retries on
//! rate limits, and errors worded for the person using the app.

mod client;
pub mod models;

pub use client::{CanvasClient, CanvasError};

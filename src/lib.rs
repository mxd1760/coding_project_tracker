//! Personal project tracker: domain model, persistence, and import sources.
//!
//! The GUI lives in the binary (`main.rs` / `app.rs`); this library holds
//! everything that can be tested without a window.

pub mod db;
pub mod github;
pub mod import;
pub mod model;
pub mod scan;

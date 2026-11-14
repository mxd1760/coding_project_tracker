//! Personal project tracker: domain model and persistence.
//!
//! The GUI lives in the binary (`main.rs` / `app.rs`); this library holds
//! everything that can be tested without a window.

pub mod db;
pub mod model;

//! Core ReadKnit library and export coordinator. Stores documents as IR in
//! SQLite, executes fetches through the [`rknit_api::contract::Source`] trait,
//! forwards progress to [`rknit_api::contract::ProgressTracker`], and packages
//! plugin outputs via [`export`] and [`export_together`].
//!
//! This crate names no export format; clients register whichever plugins they
//! support (`rknit-plugins` for Rust clients, or JavaScript plugins in the
//! browser). The web source is re-exported as [`web`].

mod export;
mod library;
mod search;

/// Converts the errors of the storage, and of the JSON it stores, into
/// ReadKnit's errors.
trait Stored<T> {
    fn stored(self) -> Result<T>;
}

impl<T, E: std::fmt::Display> Stored<T> for std::result::Result<T, E> {
    fn stored(self) -> Result<T> {
        self.map_err(|e| Error::new(format!("Library error: {}", e)))
    }
}

pub use export::{export, export_together, Exported, Exporting};
pub use library::{DocumentOutline, DocumentSummary, FetchInto, Library, OutlineSection};
pub use search::{ExcerptPart, SearchHit};

pub use rknit_api::contract::{Error, Output, Rendering, Result};
pub use rknit_api::ir::Document;

pub use rknit_api::{contract, ir};
pub use rknit_sources::web;

//! The core of ReadKnit. It stores every document of the library as IR and
//! carries out the user's requests. A fetch reads a `Source` into the
//! library. An export turns the files that a client's plugins write for a
//! stored document into the file the client saves (`export`). Progress is
//! passed to the caller's `ProgressTracker` as the source reports it.
//!
//! The core reaches a source through its trait (`rknit_api::contract`) and a
//! renderer through the plugin contract (`rknit_api::plugin`). It names no
//! export format. Every format is a plugin that its client registers: a
//! browser's plugins are scripts, and ReadKnit's built-in Rust plugins are
//! `rknit-plugins`. The web is the only source, and this crate re-exports it
//! (`web`).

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

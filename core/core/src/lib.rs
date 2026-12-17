mod export;
mod library;
mod search;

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

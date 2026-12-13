//! Trait implemented by content sources that produce IR documents.

use crate::contract::{ProgressTracker, Result};
use crate::ir::Document;
use std::sync::Arc;

/// Input source that reads content into a [`Document`] (such as the web source
/// in `rknit-sources`).
pub trait Source {
    /// Reads the source into a [`Document`], reporting progress and errors to
    /// `progress` (which decides whether to skip failed items or abort).
    /// Returns inferred metadata in `Document::details`, which the caller may
    /// keep or override.
    fn read(&self, progress: &Arc<dyn ProgressTracker>) -> Result<Document>;

    /// Retries downloading missing pages and images in `document`, updating it
    /// in place. Any item that succeeds is inserted at its original position.
    /// Failed pages remain in `document.missing` regardless of error kind;
    /// failed images remain only on transient errors. Defaults to a no-op for
    /// sources that never leave missing items.
    fn read_missing(&self, _document: &mut Document, _progress: &Arc<dyn ProgressTracker>) -> Result<()> {
        Ok(())
    }
}

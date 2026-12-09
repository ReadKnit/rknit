//! The trait for the inputs that documents are read from.

use crate::contract::{ProgressTracker, Result};
use crate::ir::Document;
use std::sync::Arc;

/// An input that a document is read from: the web (`rknit-sources`), or any
/// other input that can be read into the IR.
pub trait Source {
    /// Reads the input into a document and reports each step to `progress`.
    /// A failed item is reported to `progress`, which decides whether the
    /// read continues without it. The document's details come from the
    /// input. The caller can keep or replace them.
    fn read(&self, progress: &Arc<dyn ProgressTracker>) -> Result<Document>;

    /// Reads the items that `document` is missing again, in place. An item
    /// that arrives is inserted at its position in the content. An item that
    /// fails again with a transient error stays in `document.missing`. A
    /// source that never leaves anything missing has nothing to read, which
    /// is the default.
    fn read_missing(&self, _document: &mut Document, _progress: &Arc<dyn ProgressTracker>) -> Result<()> {
        Ok(())
    }
}

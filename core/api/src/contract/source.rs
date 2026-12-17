use crate::contract::{ProgressTracker, Result};
use crate::ir::Document;
use std::sync::Arc;

pub trait Source {
    fn read(&self, progress: &Arc<dyn ProgressTracker>) -> Result<Document>;

    fn read_missing(&self, _document: &mut Document, _progress: &Arc<dyn ProgressTracker>) -> Result<()> {
        Ok(())
    }
}

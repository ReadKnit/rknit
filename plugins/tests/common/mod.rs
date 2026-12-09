//! Helpers shared by the format tests.

use rknit_api::plugin::RendererPlugin;
use rknit_core::contract::{Disk, Output, Rendering};
use rknit_core::ir::Document;
use std::path::Path;

/// Saves the output of `plugin` for `document` at `file`, the way a client that saves one file
/// does.
pub fn save(plugin: &dyn RendererPlugin, document: &Document, file: &Path) -> Rendering {
    let exported = rknit_core::export(document, plugin, &()).unwrap();
    let mut output = Disk::at(file);
    output.write("", &exported.bytes).unwrap();
    Rendering::at(&output)
}

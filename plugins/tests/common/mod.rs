use rknit_api::plugin::RendererPlugin;
use rknit_core::contract::{Disk, Output, Rendering};
use rknit_core::ir::Document;
use std::path::Path;

pub fn save(plugin: &dyn RendererPlugin, document: &Document, file: &Path) -> Rendering {
    let exported = rknit_core::export(document, plugin, &()).unwrap();
    let mut output = Disk::at(file);
    output.write("", &exported.bytes).unwrap();
    Rendering::at(&output)
}

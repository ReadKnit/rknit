//! Export: turns the files that plugins write for a document into the single
//! file that a client saves. Every client exports through this module,
//! whatever language its plugins are written in.

use rknit_api::contract::{safe_export_stem, Error, Memory, Output, Result, ZipArchive};
use rknit_api::ir::Document;
use rknit_api::plugin::{CapabilitiesProvider, RendererPlugin};

/// An export that is ready to save: the file's name and its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    /// The name the plugin gave its single file, or the name of the zip of
    /// its files, which is named after the document
    pub filename: String,
    pub bytes: Vec<u8>,
}

/// A plugin to export together with others: the capabilities the user
/// approved for it, and the folder of the zip where its client puts its
/// format.
pub struct Exporting<'a> {
    pub plugin: &'a dyn RendererPlugin,
    pub capabilities: &'a dyn CapabilitiesProvider,
    pub folder: &'a str,
}

/// Renders `document` with `plugin` and returns the files it wrote. If the
/// plugin wrote exactly one file, outside any folder, also returns that
/// file's path: that file is the plugin's export, unchanged.
fn written(
    document: &Document,
    plugin: &dyn RendererPlugin,
    capabilities: &dyn CapabilitiesProvider,
) -> Result<(Memory, Option<String>)> {
    let mut files = Memory::default();
    plugin.render(document, capabilities, &mut files)?;
    if files.files.is_empty() {
        return Err(Error::new(format!(
            "{} wrote no file of the document",
            plugin.metadata().name
        )));
    }
    let alone = match files.files.keys().collect::<Vec<_>>()[..] {
        [path] if !path.is_empty() && !path.contains('/') => Some(path.clone()),
        _ => None,
    };
    Ok((files, alone))
}

/// Exports `document` in the format of `plugin`, which receives
/// `capabilities`. If the plugin wrote a single file, the export is that
/// file, under the name the plugin gave it. Otherwise the export is a zip of
/// the files, in a folder named after the document. The zip is named after
/// the document and the plugin's id.
pub fn export(
    document: &Document,
    plugin: &dyn RendererPlugin,
    capabilities: &dyn CapabilitiesProvider,
) -> Result<Exported> {
    let (mut files, alone) = written(document, plugin, capabilities)?;
    if let Some(filename) = alone {
        let bytes = files.files.remove(&filename).unwrap_or_default();
        return Ok(Exported { filename, bytes });
    }
    let stem = safe_export_stem(&document.details.title);
    let mut archive = ZipArchive::new();
    for (path, content) in &files.files {
        archive.write(&format!("{}/{}", stem, path), content)?;
    }
    Ok(Exported {
        filename: format!("{}.{}.zip", stem, plugin.metadata().id),
        bytes: archive.finish()?,
    })
}

/// Exports `document` in the formats of several plugins, as one zip. A
/// plugin's single file is in the plugin's folder, under the name the plugin
/// gave it. The files of a plugin that wrote several are in a subfolder of
/// that folder, named with the plugin's id. `every` indicates that the
/// plugins are all the formats the client has, and the zip is named
/// accordingly.
pub fn export_together(document: &Document, plugins: &[Exporting], every: bool) -> Result<Exported> {
    let mut archive = ZipArchive::new();
    for Exporting {
        plugin,
        capabilities,
        folder,
    } in plugins
    {
        let (files, alone) = written(document, *plugin, *capabilities)?;
        let inside = match alone {
            Some(_) => folder.to_string(),
            None => format!("{}/{}", folder, plugin.metadata().id),
        };
        for (path, content) in &files.files {
            archive.write(&format!("{}/{}", inside, path), content)?;
        }
    }
    Ok(Exported {
        filename: format!(
            "{}-{}.zip",
            safe_export_stem(&document.details.title),
            if every { "all-formats" } else { "export" }
        ),
        bytes: archive.finish()?,
    })
}

//! Export packaging: converts the files written by one or more renderer
//! plugins into a single downloadable file or `.zip` archive. Shared by all
//! ReadKnit clients regardless of plugin runtime.

use rknit_api::contract::{safe_export_stem, Error, Memory, Output, Result, ZipArchive};
use rknit_api::ir::Document;
use rknit_api::plugin::{CapabilitiesProvider, RendererPlugin};

/// Packaged export ready to save to disk or download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    /// Suggested filename: either the plugin's single output file or a `.zip`
    /// archive named after the document.
    pub filename: String,
    pub bytes: Vec<u8>,
}

/// Plugin export descriptor for bundled multi-format exports: the plugin, its
/// approved capabilities, and the archive folder assigned to its format group.
pub struct Exporting<'a> {
    pub plugin: &'a dyn RendererPlugin,
    pub capabilities: &'a dyn CapabilitiesProvider,
    pub folder: &'a str,
}

/// Renders `document` into memory using `plugin`. If the plugin writes a
/// single top-level file (no `/` in its path), also returns that filename so
/// callers can emit it directly without wrapping it in a zip archive.
fn written(
    document: &Document,
    plugin: &dyn RendererPlugin,
    capabilities: &dyn CapabilitiesProvider,
) -> Result<(Memory, Option<String>)> {
    let mut files = Memory::default();
    plugin.render(document, capabilities, &mut files)?;
    if files.files.is_empty() {
        return Err(Error::new(format!(
            "{} wrote no files for the document",
            plugin.metadata().name
        )));
    }
    let alone = match files.files.keys().collect::<Vec<_>>()[..] {
        [path] if !path.is_empty() && !path.contains('/') => Some(path.clone()),
        _ => None,
    };
    Ok((files, alone))
}

/// Exports `document` using `plugin` and `capabilities`. If the plugin writes
/// a single top-level file, returns that file directly under the plugin's
/// chosen name; otherwise returns a `.zip` archive named `<title>.<id>.zip`
/// containing the files inside a folder named after the document.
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

/// Exports `document` across multiple plugins into a single `.zip` archive.
/// A plugin that writes a single top-level file is placed directly inside its
/// `Exporting::folder`; otherwise its files are placed in
/// `<Exporting::folder>/<plugin_id>/`. Set `every` to `true` when exporting
/// all available formats so the archive is named `<title>-all-formats.zip`
/// instead of `<title>-export.zip`.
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

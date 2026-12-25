use rknit_api::contract::{safe_export_stem, section_count, Error, Memory, Output, Result, ZipArchive};
use rknit_api::ir::Document;
use rknit_api::plugin::{CapabilitiesProvider, RendererPlugin};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    pub filename: String,
    pub bytes: Vec<u8>,
}

pub struct Exporting<'a> {
    pub plugin: &'a dyn RendererPlugin,
    pub capabilities: &'a dyn CapabilitiesProvider,
    pub folder: &'a str,
}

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

pub fn export(
    document: &Document,
    plugin: &dyn RendererPlugin,
    capabilities: &dyn CapabilitiesProvider,
) -> Result<Exported> {
    section_count(document)?;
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

pub fn export_together(document: &Document, plugins: &[Exporting], every: bool) -> Result<Exported> {
    let mut archive = ZipArchive::new();
    section_count(document)?;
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

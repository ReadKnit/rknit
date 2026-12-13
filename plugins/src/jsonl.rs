//! A document as a JSONL corpus: one record per section, in reading order.

use crate::html::{image_src_as_is, Html};
use rknit_api::contract::{plain_text, safe_export_stem, sections_in_order, Error, Rendering, Result};
use rknit_api::ir::Document;
use rknit_api::plugin::{CapabilitiesProvider, PluginMetadata, RendererPlugin, RendererPluginOutput};
use serde_json::json;

/// Writes one line per section: {title, by_line, display_order, source_url,
/// published, book_title, book_author, text, html}.
pub struct Jsonl;

impl RendererPlugin for Jsonl {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "jsonl".to_string(),
            name: "Sections JSONL (.jsonl)".to_string(),
            description: "One JSON record per section with plain text, XHTML, and metadata.".to_string(),
            icon: None,
            version: env!("CARGO_PKG_VERSION").to_string(),
            approved_deps: vec![],
        }
    }

    /// Writes the `.jsonl` file, named after the book.
    fn render(
        &self,
        document: &Document,
        _: &dyn CapabilitiesProvider,
        output: &mut dyn RendererPluginOutput,
    ) -> Result<Rendering> {
        let html = Html {
            href: &|href| href.to_string(),
            image_src: &image_src_as_is,
        };
        let mut lines = String::new();
        for (section, order) in sections_in_order(document).into_iter().zip(1u16..) {
            let record = json!({
                "title": section.title,
                "by_line": section.attribution.author,
                "display_order": order,
                "source_url": section.attribution.source,
                "published": section.attribution.published,
                "book_title": document.details.title,
                "book_author": document.details.author,
                "text": plain_text(&section.blocks),
                "html": html.blocks(&section.blocks),
            });
            let line = serde_json::to_string(&record)
                .map_err(|e| Error::new(format!("Failed to serialize JSONL record: {}", e)))?;
            lines.push_str(&line);
            lines.push('\n');
        }
        output.write(
            &format!("{}.jsonl", safe_export_stem(&document.details.title)),
            lines.as_bytes(),
        )?;
        Ok(Rendering::at(output))
    }
}

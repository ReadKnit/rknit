//! TextBundle v2 `.textpack` exporter (`TextPack`) for Bear, Ulysses, Craft,
//! Marked 2, Zettlr, and iA Writer.
//!
//! Writes a single zipped `.textpack` archive containing `info.json`,
//! `text.md` (the full book with TOC and localized internal `#` links), and
//! `assets/<file>` for every downloaded image.

use crate::markdown::{escape_text, link_destination, Markdown};
use rknit_api::contract::ZipArchive;
use rknit_api::contract::{
    missing_page, published, safe_export_stem, sections_in_order, source_host, visit_inlines, visit_inlines_mut, Error,
    Links, Output, Rendering, Result,
};
use rknit_api::ir::{Block, BlockKind, Definition, Document, ImageSource, Inline, Missing, Section};
use rknit_api::plugin::{CapabilitiesProvider, PluginMetadata, RendererPlugin, RendererPluginOutput};
use serde_json::json;
use std::collections::{HashMap, HashSet};

/// Renders a `Document` as a single TextBundle v2 `.textpack` zip file.
#[derive(Debug, Clone, Copy, Default)]
pub struct TextPack;

impl RendererPlugin for TextPack {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "textpack".to_string(),
            name: "TextPack (.textpack — Bear, Ulysses, Craft)".to_string(),
            description: "Single-file TextBundle v2 archive with info.json, text.md, and assets/. ReadKnit is not affiliated with Bear, Ulysses, or Craft.".to_string(),
            icon: None,
            version: env!("CARGO_PKG_VERSION").to_string(),
            approved_deps: vec![],
        }
    }

    fn render(
        &self,
        document: &Document,
        _: &dyn CapabilitiesProvider,
        output: &mut dyn RendererPluginOutput,
    ) -> Result<Rendering> {
        let mut archive = ZipArchive::new();

        // Map `Images/foo.png` -> `assets/foo.png` (disambiguating duplicate basenames)
        let mut asset_map: HashMap<String, String> = HashMap::new();
        let mut used_names: HashSet<String> = HashSet::new();
        for asset in &document.assets {
            let base = asset
                .path
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("image");
            let mut candidate = base.to_string();
            let mut counter = 2usize;
            while !used_names.insert(candidate.clone()) {
                match base.rsplit_once('.') {
                    Some((stem, ext)) => candidate = format!("{}-{}.{}", stem, counter, ext),
                    None => candidate = format!("{}-{}", base, counter),
                }
                counter += 1;
            }
            let target_path = format!("assets/{}", candidate);
            archive.write(&target_path, &asset.data)?;
            asset_map.insert(asset.path.clone(), target_path);
        }

        let first_source = sections_in_order(document).into_iter().find_map(|s| {
            let u = s.attribution.source.trim();
            (!u.is_empty()).then(|| u.to_string())
        });
        let mut info = json!({
            "version": 2,
            "type": "net.daringfireball.markdown",
            "transient": false,
            "creatorIdentifier": "org.ahmed.ReadKnit",
        });
        if let Some(url) = first_source {
            info["sourceURL"] = json!(url);
        }
        let info_bytes = serde_json::to_vec_pretty(&info)
            .map_err(|e| Error::new(format!("Failed to serialize TextPack info.json: {}", e)))?;
        archive.write("info.json", &info_bytes)?;

        let markdown = build_textpack_markdown(document, &asset_map);
        archive.write("text.md", markdown.as_bytes())?;

        let zipped = archive.finish()?;
        output.write(
            &format!("{}.textpack", safe_export_stem(&document.details.title)),
            &zipped,
        )?;
        Ok(Rendering::at(output))
    }
}

fn prepare_section_blocks(blocks: &[Block], order: u16, asset_map: &HashMap<String, String>) -> Vec<Block> {
    let prefix = |id: &str| format!("s{}-{}", order, id);
    let mut cloned = blocks.to_vec();
    fn walk(blocks: &mut [Block], prefix: &dyn Fn(&str) -> String) {
        for block in blocks.iter_mut() {
            if let Some(id) = &mut block.id {
                if !id.is_empty() {
                    *id = prefix(id);
                }
            }
            for anchor in &mut block.anchors {
                if !anchor.is_empty() {
                    *anchor = prefix(anchor);
                }
            }
            match &mut block.kind {
                BlockKind::Heading { level, .. } => {
                    *level = (*level).saturating_add(1).clamp(3, 6);
                }
                BlockKind::List { items, .. } => {
                    for item in items {
                        walk(item, prefix);
                    }
                }
                BlockKind::Quote { blocks } => walk(blocks, prefix),
                BlockKind::Definitions { entries } => {
                    for entry in entries {
                        if let Definition::Description { blocks } = entry {
                            walk(blocks, prefix);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    walk(&mut cloned, &prefix);
    visit_inlines_mut(&mut cloned, &mut |inline| match inline {
        Inline::Anchor { id } => {
            if !id.is_empty() {
                *id = prefix(id);
            }
        }
        Inline::Image {
            source: ImageSource::Asset { path },
            ..
        } => {
            if let Some(mapped) = asset_map.get(path) {
                *path = mapped.clone();
            }
        }
        _ => {}
    });
    cloned
}

fn localize_textpack_href(links: &Links, href: &str) -> String {
    let localized = links.localize(href, "__textpack__");
    if let Some(rest) = localized.strip_prefix("__sec_") {
        if let Some((num_part, tail)) = rest.split_once("__") {
            return match tail.strip_prefix('#') {
                Some(anchor) if !anchor.is_empty() => format!("#s{}-{}", num_part, anchor),
                _ => format!("#section-{}", num_part),
            };
        }
    }
    localized
}

fn build_textpack_markdown(document: &Document, asset_map: &HashMap<String, String>) -> String {
    let details = &document.details;
    let title = if details.title.trim().is_empty() {
        "Untitled"
    } else {
        details.title.trim()
    };
    let mut out = format!("# {}\n", escape_text(title));
    let mut meta = Vec::new();
    if !details.author.trim().is_empty() {
        meta.push(format!("By {}", escape_text(details.author.trim())));
    }
    if !details.publisher.trim().is_empty() {
        meta.push(escape_text(details.publisher.trim()));
    }
    if !meta.is_empty() {
        out.push_str(&format!("\n*{}*\n", meta.join(" · ")));
    }
    if !details.description.trim().is_empty() {
        out.push_str(&format!("\n{}\n", escape_text(details.description.trim())));
    }

    let sections = sections_in_order(document);
    let links = Links::new(document, |order, _| format!("__sec_{}__", order));

    // Pre-scan which internal anchors are actually targeted so only linked anchors emit `<a id>`
    let mut linked_anchors = HashSet::new();
    for section in &sections {
        visit_inlines(&section.blocks, &mut |inline| {
            if let Inline::Link { href, .. } = inline {
                let dest = localize_textpack_href(&links, href);
                if let Some(anchor) = dest.strip_prefix('#') {
                    if !anchor.is_empty() {
                        linked_anchors.insert(anchor.to_string());
                    }
                }
            }
        });
    }

    if sections.len() > 1 {
        out.push_str("\n## Contents\n\n");
        fn write_toc(sections: &[Section], depth: usize, order: &mut u16, out: &mut String) {
            for section in sections {
                let cur = *order;
                *order += 1;
                let label = if section.title.trim().is_empty() {
                    format!("Section {}", cur)
                } else {
                    section.title.trim().to_string()
                };
                out.push_str(&format!(
                    "{}- [{}](#section-{})\n",
                    "  ".repeat(depth),
                    escape_text(&label),
                    cur
                ));
                write_toc(&section.sections, depth + 1, order, out);
            }
        }
        let mut toc_order = 1u16;
        write_toc(&document.sections, 0, &mut toc_order, &mut out);
    }

    for (section, order) in sections.into_iter().zip(1u16..) {
        let heading = if section.title.trim().is_empty() {
            format!("Section {}", order)
        } else {
            section.title.trim().to_string()
        };
        out.push_str(&format!(
            "\n---\n\n## <a id=\"section-{}\"></a>{}\n",
            order,
            escape_text(&heading)
        ));

        let mut credits = Vec::new();
        if !section.attribution.author.trim().is_empty() {
            credits.push(format!("By {}", escape_text(section.attribution.author.trim())));
        }
        if let Some(host) = source_host(section) {
            credits.push(format!(
                "Source: [{}]({})",
                escape_text(&host),
                link_destination(&section.attribution.source)
            ));
        }
        if let Some(pub_date) = published(section) {
            credits.push(format!("Published {}", escape_text(&pub_date.text)));
        }
        if !credits.is_empty() {
            out.push_str(&format!("\n*{}*\n", credits.join(" · ")));
        }

        if let Some(Missing { reason, .. }) = missing_page(document, section) {
            out.push_str(&format!(
                "\n> **This page couldn't be read.** {}\n",
                escape_text(reason)
            ));
        }

        let blocks = prepare_section_blocks(&section.blocks, order, asset_map);
        let body = Markdown {
            href: &|href| localize_textpack_href(&links, href),
            linked_anchors: &linked_anchors,
        }
        .blocks(&blocks);
        if !body.is_empty() {
            out.push_str(&format!("\n{}\n", body));
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::contract::Memory;
    use rknit_api::ir::{Asset, Attribution, Details, MimeType};
    use std::io::Read;

    #[test]
    fn textpack_writes_valid_textbundle_v2_zip_with_info_json_markdown_and_assets() {
        let doc = Document {
            details: Details {
                title: "Craft & Bear Book".to_string(),
                author: "ReadKnit".to_string(),
                ..Default::default()
            },
            sections: vec![
                Section {
                    title: "Intro".to_string(),
                    attribution: Attribution {
                        source: "https://site.example/intro".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![
                        Block::paragraph(vec![
                            Inline::text("Next: "),
                            Inline::Link {
                                href: "https://site.example/part2#metrics".to_string(),
                                content: vec![Inline::text("Metrics")],
                            },
                        ]),
                        Block::paragraph(vec![Inline::Image {
                            source: ImageSource::Asset {
                                path: "Images/chart.png".to_string(),
                            },
                            alt: "Benchmark chart".to_string(),
                        }]),
                    ],
                    sections: vec![],
                },
                Section {
                    title: "Part 2".to_string(),
                    attribution: Attribution {
                        source: "https://site.example/part2".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![Block {
                        id: Some("metrics".to_string()),
                        anchors: vec![],
                        kind: BlockKind::Heading {
                            level: 2,
                            content: vec![Inline::text("Metrics")],
                        },
                    }],
                    sections: vec![],
                },
            ],
            assets: vec![Asset {
                path: "Images/chart.png".to_string(),
                mime_type: MimeType::PNG,
                data: b"\x89PNG\r\n\x1a\n".to_vec(),
            }],
            ..Default::default()
        };

        let mut mem = Memory::default();
        let rendering = TextPack.render(&doc, &(), &mut mem).unwrap();
        assert!(rendering.paths.is_empty(), "files in memory are stored at no path");

        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&mem.files["Craft & Bear Book.textpack"])).unwrap();
        let mut info_str = String::new();
        zip.by_name("info.json").unwrap().read_to_string(&mut info_str).unwrap();
        let info: serde_json::Value = serde_json::from_str(&info_str).unwrap();
        assert_eq!(info["version"], 2);
        assert_eq!(info["type"], "net.daringfireball.markdown");

        let mut md = String::new();
        zip.by_name("text.md").unwrap().read_to_string(&mut md).unwrap();
        assert!(md.contains("![Benchmark chart](assets/chart.png)"), "{}", md);
        assert!(md.contains("[Metrics](#s2-metrics)"), "{}", md);
        assert!(md.contains("### <a id=\"s2-metrics\"></a>Metrics"), "{}", md);

        let mut asset_bytes = Vec::new();
        zip.by_name("assets/chart.png")
            .unwrap()
            .read_to_end(&mut asset_bytes)
            .unwrap();
        assert_eq!(asset_bytes, b"\x89PNG\r\n\x1a\n");
    }
}

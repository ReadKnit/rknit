//! Writes a document as one self-contained HTML file with inline CSS, a linked table of contents,
//! every section in reading order with collision-free internal anchors, and every downloaded image
//! embedded as a `data:` URI. The file opens or imports cleanly in Google Docs, Confluence, Word,
//! or a browser.

use crate::html::{push_escaped, Html};
use rknit_api::contract::{
    encode_base64, missing_page, published, safe_export_stem, sections_in_order, source_host, visit_inlines_mut, Links,
    Rendering, Result,
};
use rknit_api::ir::{Asset, Block, BlockKind, Document, ImageSource, Inline, Missing, Section};
use rknit_api::plugin::{CapabilitiesProvider, PluginMetadata, RendererPlugin, RendererPluginOutput};
use std::collections::HashMap;

const STYLESHEET: &str = "\
body { max-width: 48rem; margin: 2rem auto; padding: 0 1.25rem; font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Georgia, serif; line-height: 1.65; color: #1a1a1a; }\
header.book-head { border-bottom: 1px solid #d8dee4; padding-bottom: 1.25rem; margin-bottom: 1.75rem; }\
header.book-head h1 { margin: 0 0 0.4rem; font-size: 2rem; line-height: 1.25; }\
.book-meta, .chapter-credits { color: #57606a; font-size: 0.92rem; margin: 0.35rem 0; }\
nav.book-toc { background: #f6f8fa; border: 1px solid #d8dee4; border-radius: 6px; padding: 1rem 1.25rem; margin-bottom: 2.25rem; }\
nav.book-toc h2 { margin: 0 0 0.6rem; font-size: 1.15rem; }\
nav.book-toc ol { margin: 0.25rem 0; padding-left: 1.4rem; }\
section.chapter { margin-top: 2.5rem; padding-top: 1.5rem; border-top: 1px solid #eaeef2; }\
section.chapter:first-of-type { border-top: none; padding-top: 0; }\
pre { background: #f6f8fa; border: 1px solid #d8dee4; border-radius: 6px; padding: 0.85rem 1rem; overflow-x: auto; font-size: 0.9rem; line-height: 1.45; }\
code { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 0.9em; }\
p code, li code, td code { background: #f3f4f6; padding: 0.12em 0.32em; border-radius: 4px; }\
table { border-collapse: collapse; width: 100%; margin: 1.1rem 0; }\
th, td { border: 1px solid #d0d7de; padding: 0.45rem 0.65rem; text-align: left; vertical-align: top; }\
th { background: #f6f8fa; font-weight: 600; }\
caption { caption-side: top; text-align: left; font-weight: 600; margin-bottom: 0.4rem; }\
blockquote { margin: 1rem 0; padding: 0.25rem 1rem; border-left: 4px solid #d0d7de; color: #374151; }\
img { max-width: 100%; height: auto; }\
";

/// Writes a `Document` as a single self-contained `.html` file with embedded
/// `data:` images and localized intra-document links.
#[derive(Debug, Clone, Copy, Default)]
pub struct StandaloneHtml;

impl RendererPlugin for StandaloneHtml {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "html".to_string(),
            name: "Google Docs & Confluence (.html)".to_string(),
            description: "Single self-contained HTML file with embedded base64 images and table of contents. ReadKnit is not affiliated with Google or Atlassian.".to_string(),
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
        let html = render_standalone_html(document);
        output.write(
            &format!("{}.html", safe_export_stem(&document.details.title)),
            html.as_bytes(),
        )?;
        Ok(Rendering::at(output))
    }
}

/// Returns an asset as a `data:` URI, which a file can display without any accompanying file.
fn data_uri(asset: &Asset) -> String {
    format!(
        "data:{};base64,{}",
        asset.mime_type.to_str(),
        encode_base64(&asset.data)
    )
}

fn render_standalone_html(document: &Document) -> String {
    let assets: HashMap<&str, String> = document
        .assets
        .iter()
        .map(|asset| (asset.path.as_str(), data_uri(asset)))
        .collect();

    let links = Links::new(document, |order, _| format!("__sec_{}__", order));

    let mut out = String::from("<!DOCTYPE html>\n<html");
    if !document.details.lang_code.trim().is_empty() {
        out.push_str(" lang=\"");
        push_escaped(document.details.lang_code.trim(), true, &mut out);
        out.push('"');
    }
    out.push_str(">\n<head>\n<meta charset=\"utf-8\" />\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\" />\n<title>");
    let title = if document.details.title.trim().is_empty() {
        "Untitled"
    } else {
        document.details.title.trim()
    };
    push_escaped(title, false, &mut out);
    out.push_str("</title>\n");
    if !document.details.author.trim().is_empty() {
        out.push_str("<meta name=\"author\" content=\"");
        push_escaped(document.details.author.trim(), true, &mut out);
        out.push_str("\" />\n");
    }
    if !document.details.description.trim().is_empty() {
        out.push_str("<meta name=\"description\" content=\"");
        push_escaped(document.details.description.trim(), true, &mut out);
        out.push_str("\" />\n");
    }
    out.push_str("<style>");
    out.push_str(STYLESHEET);
    out.push_str("</style>\n</head>\n<body>\n<header class=\"book-head\">\n<h1>");
    push_escaped(title, false, &mut out);
    out.push_str("</h1>\n");

    let mut meta_parts = Vec::new();
    if !document.details.author.trim().is_empty() {
        let mut s = String::from("By ");
        push_escaped(document.details.author.trim(), false, &mut s);
        meta_parts.push(s);
    }
    if !document.details.publisher.trim().is_empty() {
        let mut s = String::new();
        push_escaped(document.details.publisher.trim(), false, &mut s);
        meta_parts.push(s);
    }
    if !meta_parts.is_empty() {
        out.push_str("<p class=\"book-meta\">");
        out.push_str(&meta_parts.join(" · "));
        out.push_str("</p>\n");
    }
    if !document.details.description.trim().is_empty() {
        out.push_str("<p>");
        push_escaped(document.details.description.trim(), false, &mut out);
        out.push_str("</p>\n");
    }
    out.push_str("</header>\n");

    let sections = sections_in_order(document);
    if sections.len() > 1 {
        out.push_str("<nav class=\"book-toc\" id=\"contents\">\n<h2>Contents</h2>\n");
        let mut toc_order = 1u16;
        write_toc(&document.sections, &mut toc_order, &mut out);
        out.push_str("</nav>\n");
    }

    out.push_str("<main>\n");
    for (section, order) in sections.into_iter().zip(1u16..) {
        write_chapter(
            section,
            order,
            missing_page(document, section),
            &links,
            &assets,
            &mut out,
        );
    }
    out.push_str("</main>\n</body>\n</html>\n");
    out
}

fn write_toc(sections: &[Section], order: &mut u16, out: &mut String) {
    if sections.is_empty() {
        return;
    }
    out.push_str("<ol>\n");
    for section in sections {
        let current = *order;
        *order += 1;
        out.push_str(&format!("<li><a href=\"#section-{}\">", current));
        let label = if section.title.trim().is_empty() {
            format!("Section {}", current)
        } else {
            section.title.trim().to_string()
        };
        push_escaped(&label, false, out);
        out.push_str("</a>");
        if !section.sections.is_empty() {
            out.push('\n');
            write_toc(&section.sections, order, out);
        }
        out.push_str("</li>\n");
    }
    out.push_str("</ol>\n");
}

fn prefix_blocks(blocks: &[Block], order: u16) -> Vec<Block> {
    let prefix_id = |id: &str| format!("s{}-{}", order, id);
    let mut cloned = blocks.to_vec();
    fn walk_blocks(blocks: &mut [Block], prefix_id: &dyn Fn(&str) -> String) {
        for block in blocks.iter_mut() {
            if let Some(id) = &mut block.id {
                if !id.is_empty() {
                    *id = prefix_id(id);
                }
            }
            for anchor in &mut block.anchors {
                if !anchor.is_empty() {
                    *anchor = prefix_id(anchor);
                }
            }
            match &mut block.kind {
                BlockKind::Heading { level, .. } => {
                    // Book title is h1 and chapter title is h2, so inner headings are shifted into h3..h6
                    *level = (*level).saturating_add(1).clamp(3, 6);
                }
                BlockKind::List { items, .. } => {
                    for item in items {
                        walk_blocks(item, prefix_id);
                    }
                }
                BlockKind::Quote { blocks } => walk_blocks(blocks, prefix_id),
                BlockKind::Definitions { entries } => {
                    for entry in entries {
                        if let rknit_api::ir::Definition::Description { blocks } = entry {
                            walk_blocks(blocks, prefix_id);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    walk_blocks(&mut cloned, &prefix_id);
    visit_inlines_mut(&mut cloned, &mut |inline| {
        if let Inline::Anchor { id } = inline {
            if !id.is_empty() {
                *id = prefix_id(id);
            }
        }
    });
    cloned
}

fn localize_single_html_href(links: &Links, href: &str) -> String {
    let localized = links.localize(href, "__standalone__");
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

fn write_chapter(
    section: &Section,
    order: u16,
    failed: Option<&Missing>,
    links: &Links,
    assets: &HashMap<&str, String>,
    out: &mut String,
) {
    out.push_str(&format!("<section class=\"chapter\" id=\"section-{}\">\n<h2>", order));
    let heading = if section.title.trim().is_empty() {
        format!("Section {}", order)
    } else {
        section.title.trim().to_string()
    };
    push_escaped(&heading, false, out);
    out.push_str("</h2>\n");

    let mut credits = Vec::new();
    if !section.attribution.author.trim().is_empty() {
        let mut by = String::from("By ");
        push_escaped(section.attribution.author.trim(), false, &mut by);
        credits.push(by);
    }
    if let Some(host) = source_host(section) {
        let mut src = String::from("Source: <a href=\"");
        push_escaped(&section.attribution.source, true, &mut src);
        src.push_str("\">");
        push_escaped(&host, false, &mut src);
        src.push_str("</a>");
        credits.push(src);
    }
    if let Some(pub_date) = published(section) {
        let mut p = String::from("Published ");
        push_escaped(&pub_date.text, false, &mut p);
        credits.push(p);
    }
    if !credits.is_empty() {
        out.push_str("<p class=\"chapter-credits\">");
        out.push_str(&credits.join(" · "));
        out.push_str("</p>\n");
    }

    if let Some(failed) = failed {
        out.push_str("<blockquote><p><strong>This page couldn't be read.</strong> ");
        push_escaped(&failed.reason, false, out);
        out.push_str("</p></blockquote>\n");
    }

    let blocks = prefix_blocks(&section.blocks, order);
    let body = Html {
        href: &|href| localize_single_html_href(links, href),
        image_src: &|source| match source {
            ImageSource::Asset { path } => assets.get(path.as_str()).cloned(),
            ImageSource::Remote { url, .. } => Some(url.clone()),
        },
    }
    .blocks(&blocks);
    if !body.is_empty() {
        out.push_str(&body);
        out.push('\n');
    }
    out.push_str("</section>\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::contract::Memory;
    use rknit_api::ir::{Asset, Attribution, Details, MimeType};

    #[test]
    fn standalone_html_embeds_base64_images_and_resolves_cross_section_anchors() {
        let doc = Document {
            details: Details {
                title: "Architecture Guide".to_string(),
                author: "ReadKnit".to_string(),
                lang_code: "en".to_string(),
                ..Default::default()
            },
            sections: vec![
                Section {
                    title: "Overview".to_string(),
                    attribution: Attribution {
                        source: "https://docs.example/overview".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![
                        Block::paragraph(vec![
                            Inline::text("Jump to "),
                            Inline::Link {
                                href: "https://docs.example/details#deep-dive".to_string(),
                                content: vec![Inline::text("Deep Dive")],
                            },
                        ]),
                        Block::paragraph(vec![Inline::Image {
                            source: ImageSource::Asset {
                                path: "Images/fig1.png".to_string(),
                            },
                            alt: "Capability diagram".to_string(),
                        }]),
                    ],
                    sections: vec![],
                },
                Section {
                    title: "Details".to_string(),
                    attribution: Attribution {
                        source: "https://docs.example/details".to_string(),
                        published: "2026-12-01".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![
                        Block {
                            id: Some("deep-dive".to_string()),
                            anchors: vec![],
                            kind: BlockKind::Heading {
                                level: 2,
                                content: vec![Inline::text("Deep Dive")],
                            },
                        },
                        Block::paragraph(vec![Inline::text("Body paragraph.")]),
                    ],
                    sections: vec![],
                },
            ],
            assets: vec![Asset {
                path: "Images/fig1.png".to_string(),
                mime_type: MimeType::PNG,
                data: b"\x89PNG\r\n\x1a\n".to_vec(),
            }],
            ..Default::default()
        };

        let mut mem = Memory::default();
        let rendering = StandaloneHtml.render(&doc, &(), &mut mem).unwrap();
        assert!(rendering.paths.is_empty(), "files in memory are stored at no path");
        let html = std::str::from_utf8(&mem.files["Architecture Guide.html"]).unwrap();
        assert!(html.starts_with("<!DOCTYPE html>\n<html lang=\"en\">"));
        assert!(html.contains("<nav class=\"book-toc\" id=\"contents\">"));
        assert!(html.contains("href=\"#section-2\">Details</a>"));
        assert!(html.contains("href=\"#s2-deep-dive\">Deep Dive</a>"));
        assert!(html.contains("<h3 id=\"s2-deep-dive\">Deep Dive</h3>"));
        assert!(html.contains("src=\"data:image/png;base64,iVBORw0KGgo=\""));
        assert!(html.contains("alt=\"Capability diagram\""));
    }
}

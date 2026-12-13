//! Notion "Markdown & CSV" `.notion.zip` archive exporter (`NotionZip`).
//!
//! Packages a book into Notion's native nested subpage folder hierarchy
//! (`<Book>.md`, `<Book>/<NN> <Chapter>.md`, `<Book>/<NN> <Chapter>/<MM> <Sub>.md`),
//! includes a `Chapters.csv` database index, writes depth-accurate relative
//! links to `Images/*` and other pages without raw `<a id>` HTML tags, and
//! formats formulas with Notion's `$$tex$$` KaTeX delimiters.

use crate::markdown::{escape_text, link_destination, Markdown};
use crate::pkb::obsidian::safe_note_title;
use rknit_api::contract::{
    missing_page, published, safe_export_stem, sections_in_order, source_host, visit_inlines_mut, Links, Output,
    Rendering, Result, Target, ZipArchive,
};
use rknit_api::ir::{Block, Document, ImageSource, Inline, Missing, Section};
use rknit_api::plugin::{CapabilitiesProvider, PluginMetadata, RendererPlugin, RendererPluginOutput};
use std::collections::{HashMap, HashSet};

/// Renders a `Document` as a Notion-importable `.zip` archive (`Markdown & CSV`).
#[derive(Debug, Clone, Copy, Default)]
pub struct NotionZip;

fn csv_escape(field: &str) -> String {
    let clean = field.replace(['\r', '\n'], " ");
    if clean.contains([',', '"']) {
        format!("\"{}\"", clean.replace('"', "\"\""))
    } else {
        clean
    }
}

/// Computes a POSIX relative path from the directory of `from_file` to `to_path`.
fn relative_path(from_file: &str, to_path: &str) -> String {
    let from_dir: Vec<&str> = from_file
        .split('/')
        .collect::<Vec<_>>()
        .split_last()
        .map(|(_, dir)| dir.to_vec())
        .unwrap_or_default();
    let to_parts: Vec<&str> = to_path.split('/').collect();

    let mut common = 0usize;
    while common < from_dir.len() && common + 1 < to_parts.len() && from_dir[common] == to_parts[common] {
        common += 1;
    }

    let mut rel: Vec<&str> = vec![".."; from_dir.len() - common];
    rel.extend_from_slice(&to_parts[common..]);
    rel.join("/")
}

/// Assigns nested Notion subpage paths (`<Book>/<01 Title>.md`, `<Book>/<01 Title>/<02 Sub>.md`).
fn assign_notion_paths(
    sections: &[Section],
    parent_dir: &str,
    digits: usize,
    order: &mut u16,
    out: &mut HashMap<u16, String>,
) {
    for section in sections {
        let cur = *order;
        *order += 1;
        let stem = format!(
            "{:0digits$} {}",
            cur,
            safe_note_title(&section.title, "Chapter"),
            digits = digits
        );
        let md_path = format!("{}/{}.md", parent_dir, stem);
        let child_dir = format!("{}/{}", parent_dir, stem);
        out.insert(cur, md_path);
        if !section.sections.is_empty() {
            assign_notion_paths(&section.sections, &child_dir, digits, order, out);
        }
    }
}

fn render_notion_markdown(blocks: &[Block], current_file: &str, assets_prefix: &str, links: &Links) -> String {
    let mut cloned = blocks.to_vec();
    let mut math_tokens: Vec<(String, String)> = Vec::new();
    visit_inlines_mut(&mut cloned, &mut |inline| match inline {
        Inline::Image {
            source: ImageSource::Asset { path },
            ..
        } => {
            let full_asset = format!("{}/{}", assets_prefix, path);
            *path = relative_path(current_file, &full_asset);
        }
        Inline::Math { tex, text, display, .. } => {
            let clean_tex = tex.split_whitespace().collect::<Vec<_>>().join(" ");
            if !clean_tex.is_empty() {
                let sentinel = format!("NOTIONMATH{}END", math_tokens.len());
                let expr = if *display {
                    format!("$$\n{}\n$$", clean_tex)
                } else {
                    format!("$${}$$", clean_tex)
                };
                math_tokens.push((sentinel.clone(), expr));
                *inline = Inline::Text { text: sentinel };
            } else {
                let plain = text.clone();
                *inline = Inline::Text { text: plain };
            }
        }
        _ => {}
    });

    // Empty `linked_anchors` suppresses raw `<a id="..."></a>` tags that Notion prints literally
    let no_anchors = HashSet::new();
    let mut md = Markdown {
        // A link to another page of the book points to that page, because Notion does not follow an
        // anchor into another page. A link to an anchor on the current page keeps its `#id`, and
        // any other link is unchanged.
        href: &|href| match links.target(href) {
            None => href.to_string(),
            Some(Target { file, id: Some(id), .. }) if file == current_file => format!("#{}", id),
            Some(target) => relative_path(current_file, &target.file),
        },
        linked_anchors: &no_anchors,
    }
    .blocks(&cloned);

    for (sentinel, expr) in math_tokens {
        md = md.replace(&sentinel, &expr);
    }
    md
}

impl RendererPlugin for NotionZip {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "notion".to_string(),
            name: "Notion Import (.notion.zip)".to_string(),
            description: "Nested subpage folders, Chapters.csv database, and $$tex$$ equations. ReadKnit is not affiliated with Notion.".to_string(),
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
        let book_folder = safe_note_title(&document.details.title, "ReadKnit Book");
        let root_md_path = format!("{}.md", book_folder);
        let sections = sections_in_order(document);
        let digits = sections.len().to_string().len().max(2);

        let mut paths_by_order: HashMap<u16, String> = HashMap::new();
        let mut order_counter = 1u16;
        assign_notion_paths(
            &document.sections,
            &book_folder,
            digits,
            &mut order_counter,
            &mut paths_by_order,
        );

        let file_of = |order: u16, _: &Section| {
            paths_by_order
                .get(&order)
                .cloned()
                .unwrap_or_else(|| format!("{}/{:02} Chapter.md", book_folder, order))
        };
        let links = Links::new(document, file_of);

        // Root `<Book>.md` page
        let book_title = if document.details.title.trim().is_empty() {
            book_folder.as_str()
        } else {
            document.details.title.trim()
        };
        let mut root_md = format!("# {}\n", escape_text(book_title));
        let mut meta = Vec::new();
        if !document.details.author.trim().is_empty() {
            meta.push(format!("By {}", escape_text(document.details.author.trim())));
        }
        if !document.details.publisher.trim().is_empty() {
            meta.push(escape_text(document.details.publisher.trim()));
        }
        if !meta.is_empty() {
            root_md.push_str(&format!("\n*{}*\n", meta.join(" · ")));
        }
        if !document.details.description.trim().is_empty() {
            root_md.push_str(&format!("\n{}\n", escape_text(document.details.description.trim())));
        }
        root_md.push_str("\n## Contents\n\n");
        fn write_root_toc(
            sections: &[Section],
            depth: usize,
            order: &mut u16,
            paths: &HashMap<u16, String>,
            out: &mut String,
        ) {
            for section in sections {
                let cur = *order;
                *order += 1;
                let path = paths.get(&cur).map(String::as_str).unwrap_or_default();
                let label = if section.title.trim().is_empty() {
                    format!("Section {}", cur)
                } else {
                    section.title.trim().to_string()
                };
                out.push_str(&format!(
                    "{}- [{}]({})\n",
                    "  ".repeat(depth),
                    escape_text(&label),
                    link_destination(path)
                ));
                write_root_toc(&section.sections, depth + 1, order, paths, out);
            }
        }
        let mut toc_order = 1u16;
        write_root_toc(&document.sections, 0, &mut toc_order, &paths_by_order, &mut root_md);
        archive.write(&root_md_path, root_md.as_bytes())?;

        // `Chapters.csv` Notion database table
        let mut csv = String::from("Order,Title,Author,Published,Source,Page\n");
        for (section, order) in sections.iter().zip(1u16..) {
            let file_path = file_of(order, section);
            let title = if section.title.trim().is_empty() {
                format!("Section {}", order)
            } else {
                section.title.trim().to_string()
            };
            let author = if !section.attribution.author.trim().is_empty() {
                section.attribution.author.trim()
            } else {
                document.details.author.trim()
            };
            csv.push_str(&format!(
                "{},{},{},{},{},{}\n",
                order,
                csv_escape(&title),
                csv_escape(author),
                csv_escape(section.attribution.published.trim()),
                csv_escape(section.attribution.source.trim()),
                csv_escape(&file_path),
            ));

            // Write each subpage `.md`
            let mut page = format!("# {}\n", escape_text(&title));
            let mut credits = Vec::new();
            if !author.is_empty() {
                credits.push(format!("By {}", escape_text(author)));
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
                page.push_str(&format!("\n*{}*\n", credits.join(" · ")));
            }
            if let Some(Missing { reason, .. }) = missing_page(document, section) {
                page.push_str(&format!(
                    "\n> ⚠️ **This page couldn't be read.** {}\n",
                    escape_text(reason)
                ));
            }

            let body = render_notion_markdown(&section.blocks, &file_path, &book_folder, &links);
            if !body.is_empty() {
                page.push_str(&format!("\n{}\n", body));
            }
            archive.write(&file_path, page.as_bytes())?;
        }
        archive.write(&format!("{}/Chapters.csv", book_folder), csv.as_bytes())?;

        for asset in &document.assets {
            archive.write(&format!("{}/{}", book_folder, asset.path), &asset.data)?;
        }

        let zipped = archive.finish()?;
        output.write(
            &format!("{}.notion.zip", safe_export_stem(&document.details.title)),
            &zipped,
        )?;
        Ok(Rendering::at(output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::contract::Memory;
    use rknit_api::ir::{Asset, Attribution, Details, MimeType};
    use std::io::Read;

    #[test]
    fn notion_zip_nests_subpage_folders_writes_csv_index_and_formats_relative_assets_and_math() {
        let untitled = Section::default();
        let doc = Document {
            details: Details {
                title: "Notion Guide".to_string(),
                author: "Ahmed".to_string(),
                ..Default::default()
            },
            sections: vec![
                untitled,
                Section {
                    title: "Part 1".to_string(),
                    attribution: Attribution {
                        source: "https://site.example/p1".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![Block::paragraph(vec![
                        Inline::text("Child: "),
                        Inline::Link {
                            href: "https://site.example/p1-sub#sec".to_string(),
                            content: vec![Inline::text("Subpage")],
                        },
                        Inline::Link {
                            href: "tel:+15550100".to_string(),
                            content: vec![Inline::text("Call")],
                        },
                        Inline::Link {
                            href: "notes.html#more".to_string(),
                            content: vec![Inline::text("Notes")],
                        },
                    ])],
                    sections: vec![Section {
                        title: "Subpage".to_string(),
                        attribution: Attribution {
                            source: "https://site.example/p1-sub".to_string(),
                            published: "2026-12-01".to_string(),
                            ..Default::default()
                        },
                        blocks: vec![
                            Block::paragraph(vec![Inline::Math {
                                mathml: String::new(),
                                tex: "x^2 + y^2".to_string(),
                                text: "x² + y²".to_string(),
                                display: false,
                            }]),
                            Block::paragraph(vec![Inline::Image {
                                source: ImageSource::Asset {
                                    path: "Images/plot.png".to_string(),
                                },
                                alt: "Plot".to_string(),
                            }]),
                        ],
                        sections: vec![],
                    }],
                },
            ],
            assets: vec![Asset {
                path: "Images/plot.png".to_string(),
                mime_type: MimeType::PNG,
                data: vec![9, 8, 7],
            }],
            ..Default::default()
        };

        let mut mem = Memory::default();
        let rendering = NotionZip.render(&doc, &(), &mut mem).unwrap();
        assert!(rendering.paths.is_empty(), "files in memory are stored at no path");

        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&mem.files["Notion Guide.notion.zip"])).unwrap();
        let mut csv = String::new();
        zip.by_name("Notion Guide/Chapters.csv")
            .unwrap()
            .read_to_string(&mut csv)
            .unwrap();
        assert!(csv.contains("1,Section 1,Ahmed,,,Notion Guide/01 Chapter.md"));
        assert!(csv.contains("2,Part 1,Ahmed,,https://site.example/p1,Notion Guide/02 Part 1.md"));
        assert!(
            csv.contains("3,Subpage,Ahmed,2026-12-01,https://site.example/p1-sub,Notion Guide/02 Part 1/03 Subpage.md")
        );

        // A section without a title is listed the same way it is headed: by its position
        let mut root = String::new();
        zip.by_name("Notion Guide.md")
            .unwrap()
            .read_to_string(&mut root)
            .unwrap();
        assert!(
            root.contains("- [Section 1](Notion%20Guide/01%20Chapter.md)\n- [Part 1]("),
            "{}",
            root
        );

        let mut p1 = String::new();
        zip.by_name("Notion Guide/02 Part 1.md")
            .unwrap()
            .read_to_string(&mut p1)
            .unwrap();
        assert!(p1.contains("[Subpage](02%20Part%201/03%20Subpage.md)"), "{}", p1);
        // A link that points to no page of the book is unchanged
        assert!(p1.contains("[Call](tel:+15550100)[Notes](notes.html#more)"), "{}", p1);
        assert!(!p1.contains("<a id="));

        let mut sub = String::new();
        zip.by_name("Notion Guide/02 Part 1/03 Subpage.md")
            .unwrap()
            .read_to_string(&mut sub)
            .unwrap();
        assert!(sub.contains("$$x^2 + y^2$$"), "{}", sub);
        assert!(sub.contains("![Plot](../Images/plot.png)"), "{}", sub);
    }
}

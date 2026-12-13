//! Logseq outliner graph exporter (`LogseqPages`).
//!
//! Writes `pages/<Book>.md` plus `pages/<Book>___<NN> <Section>.md`
//! (Logseq's namespace filename convention for `[[<Book>/<NN> <Section>]]`)
//! and `assets/<asset.path>`, with `property:: value` page headers,
//! tab-indented bullet hierarchies under headings, and deterministic
//! `id:: <uuid>` / `((<uuid>))` block references for deep anchor links.

use crate::markdown::{escape_text, Markdown};
use crate::pkb::obsidian::safe_note_title;
use rknit_api::contract::{
    missing_page, sections_in_order, visit_inlines, visit_inlines_mut, Links, Rendering, Result,
};
use rknit_api::ir::{Block, BlockKind, Definition, Document, ImageSource, Inline, Missing, Section};
use rknit_api::plugin::{CapabilitiesProvider, PluginMetadata, RendererPlugin, RendererPluginOutput};
use std::collections::{HashMap, HashSet};

/// Renders a `Document` as a Logseq `pages/` + `assets/` folder.
#[derive(Debug, Clone, Copy, Default)]
pub struct LogseqPages;

fn clean_prop_value(s: &str) -> String {
    s.replace(['\n', '\r'], " ").trim().to_string()
}

/// Deterministic UUID v4-shaped identifier for `(doc_key, file, anchor)` so
/// Logseq `id:: <uuid>` and `((<uuid>))` block references resolve cleanly.
fn deterministic_uuid(doc_key: &str, file: &str, anchor: &str) -> String {
    fn fnv64(seed: u64, parts: &[&str]) -> u64 {
        let mut h = seed;
        for part in parts {
            for &b in part.as_bytes() {
                h ^= b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
            h ^= 0xff;
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }
    let hi = fnv64(0xcbf29ce484222325, &[doc_key, file, anchor]);
    let lo = fnv64(0x84222325cbf29ce4, &[anchor, file, doc_key]);
    let a = (hi >> 32) as u32;
    let b = ((hi >> 16) & 0xffff) as u16;
    let c = ((hi & 0x0fff) as u16) | 0x4000;
    let d = (((lo >> 48) & 0x3fff) as u16) | 0x8000;
    let e = lo & 0x0000_ffff_ffff_ffff;
    format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}", a, b, c, d, e)
}

/// Formats a block's Markdown (`block`, after its list `number`) as a single Logseq bullet at
/// `depth`, indenting every continuation line by `\t * depth + "  "` so multi-line fenced code,
/// tables, and block properties stay inside one outliner node. The `id::` property goes under the
/// first line when that line is text. The first line of a code block, table or quote is markup,
/// which a property after it would break. There the property goes before the first line, where
/// Logseq keeps the properties of a block that does not start with text.
fn format_bullet(depth: usize, number: &str, block: &str, block_uuid: Option<&str>) -> String {
    let tabs = "\t".repeat(depth);
    let cont_prefix = format!("{}  ", tabs);
    let content = format!("{}{}", number, block);
    let id = block_uuid.map(|uuid| format!("id:: {}", uuid));
    let mut lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    if let Some(id) = &id {
        let opens_with_text = !["```", "|", ">"].iter().any(|markup| block.starts_with(markup));
        lines.insert(usize::from(opens_with_text), id);
    }
    let mut out = format!("{}- {}", tabs, lines[0]);
    for line in &lines[1..] {
        out.push('\n');
        if line.is_empty() {
            out.push_str(cont_prefix.trim_end());
        } else {
            out.push_str(&cont_prefix);
            out.push_str(line);
        }
    }
    out
}

fn rewrite_asset_paths(blocks: &[Block]) -> Vec<Block> {
    let mut cloned = blocks.to_vec();
    visit_inlines_mut(&mut cloned, &mut |inline| {
        if let Inline::Image {
            source: ImageSource::Asset { path },
            ..
        } = inline
        {
            if !path.starts_with("../assets/") {
                *path = format!("../assets/{}", path);
            }
        }
    });
    cloned
}

/// One outliner node: the block written in it, its depth, its list number, and every anchor that
/// points to it.
struct Bullet<'b> {
    depth: usize,
    number: String,
    block: &'b Block,
    anchors: Vec<String>,
    uuid: Option<String>,
}

/// Collects the ids of `block` and of every block inside it, and the anchors in its text.
fn anchors_in(block: &Block, into: &mut Vec<String>) {
    into.extend(
        block
            .id
            .iter()
            .chain(block.anchors.iter())
            .filter(|id| !id.is_empty())
            .cloned(),
    );
    match &block.kind {
        BlockKind::List { items, .. } => {
            for inner in items.iter().flatten() {
                anchors_in(inner, into);
            }
            return;
        }
        BlockKind::Quote { blocks } => {
            for inner in blocks {
                anchors_in(inner, into);
            }
            return;
        }
        BlockKind::Definitions { entries } => {
            for entry in entries {
                match entry {
                    Definition::Term { content } => inline_anchors(&[Block::paragraph(content.clone())], into),
                    Definition::Description { blocks } => {
                        for inner in blocks {
                            anchors_in(inner, into);
                        }
                    }
                }
            }
            return;
        }
        _ => {}
    }
    inline_anchors(std::slice::from_ref(block), into);
}

fn inline_anchors(blocks: &[Block], into: &mut Vec<String>) {
    visit_inlines(blocks, &mut |inline| {
        if let Inline::Anchor { id } = inline {
            if !id.is_empty() {
                into.push(id.clone());
            }
        }
    });
}

/// Lays `blocks` out as bullets. Everything under a heading nests in it. A list item's first block
/// is its bullet, and the rest nest under it. The anchors of a list or a rule are assigned to the
/// next bullet written.
fn plan_bullets<'b>(blocks: &'b [Block], base_depth: usize, pending: &mut Vec<String>, out: &mut Vec<Bullet<'b>>) {
    let mut heading_stack: Vec<u8> = Vec::new();
    let bullet = |depth: usize, number: String, block: &'b Block, pending: &mut Vec<String>| {
        let mut anchors = std::mem::take(pending);
        anchors_in(block, &mut anchors);
        Bullet {
            depth,
            number,
            block,
            anchors,
            uuid: None,
        }
    };
    for block in blocks {
        let cur_depth = base_depth + heading_stack.len();
        match &block.kind {
            BlockKind::Heading { level, .. } => {
                while heading_stack.last().is_some_and(|&l| l >= *level) {
                    heading_stack.pop();
                }
                out.push(bullet(base_depth + heading_stack.len(), String::new(), block, pending));
                heading_stack.push(*level);
            }
            BlockKind::List { ordered, start, items } => {
                pending.extend(
                    block
                        .id
                        .iter()
                        .chain(block.anchors.iter())
                        .filter(|id| !id.is_empty())
                        .cloned(),
                );
                for (idx, item) in items.iter().enumerate() {
                    let Some(first) = item.first() else {
                        continue;
                    };
                    let number = if *ordered {
                        format!("{}. ", *start as u64 + idx as u64)
                    } else {
                        String::new()
                    };
                    out.push(bullet(cur_depth, number, first, pending));
                    plan_bullets(&item[1..], cur_depth + 1, pending, out);
                }
            }
            BlockKind::Rule => anchors_in(block, pending),
            _ => out.push(bullet(cur_depth, String::new(), block, pending)),
        }
    }
}

struct LogseqSectionWriter<'a> {
    current_file: &'a str,
    links: &'a Links,
    page_names_by_file: &'a HashMap<String, String>,
    /// The `id::` of the bullet that each linked anchor points to, by file and anchor
    anchor_uuids: &'a HashMap<(String, String), String>,
}

impl LogseqSectionWriter<'_> {
    fn render_md(&self, block: &Block) -> String {
        let none = HashSet::new();
        let blocks = rewrite_asset_paths(std::slice::from_ref(block));
        let mut replacements: Vec<(String, String)> = Vec::new();
        let converted = self.rewrite_links_for_logseq(blocks, &mut replacements);
        let mut rendered = Markdown {
            href: &|href| href.to_string(),
            linked_anchors: &none,
        }
        .blocks(&converted);
        for (token, target) in replacements {
            rendered = rendered.replace(&format!("]({})", token), &format!("]({})", target));
        }
        rendered
    }

    fn rewrite_links_for_logseq(&self, mut blocks: Vec<Block>, replacements: &mut Vec<(String, String)>) -> Vec<Block> {
        visit_inlines_mut(&mut blocks, &mut |inline| {
            if let Inline::Link { href, .. } = inline {
                let local = self.links.localize(href, self.current_file);
                if !local.contains("://") && !local.starts_with("mailto:") {
                    let (target_file, frag) = match local.split_once('#') {
                        Some((f, id)) => (
                            if f.is_empty() { self.current_file } else { f },
                            Some(id).filter(|s| !s.is_empty()),
                        ),
                        None => (local.as_str(), None),
                    };
                    // A block reference when the anchor points to a block, otherwise the page that
                    // contains it
                    let target = frag
                        .and_then(|anchor| self.anchor_uuids.get(&(target_file.to_string(), anchor.to_string())))
                        .map(|uuid| format!("(({}))", uuid))
                        .or_else(|| {
                            self.page_names_by_file
                                .get(target_file)
                                .map(|page_name| format!("[[{}]]", page_name))
                        });
                    if let Some(target) = target {
                        let token = format!("logseq-ref-{}", replacements.len());
                        replacements.push((token.clone(), target));
                        *href = token;
                    }
                }
            }
        });
        blocks
    }

    fn write_bullets(&self, bullets: &[Bullet], out: &mut Vec<String>) {
        for bullet in bullets {
            let block = self.render_md(bullet.block);
            if !(bullet.number.is_empty() && block.is_empty()) {
                out.push(format_bullet(
                    bullet.depth,
                    &bullet.number,
                    &block,
                    bullet.uuid.as_deref(),
                ));
            }
        }
    }
}

impl RendererPlugin for LogseqPages {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "logseq".to_string(),
            name: "Logseq Outliner".to_string(),
            description: "Namespaced pages/*.md with property:: headers and outliner block trees. ReadKnit is not affiliated with Logseq.".to_string(),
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
        let book_name = safe_note_title(&document.details.title, "ReadKnit Book");
        let doc_key = if document.identifier.trim().is_empty() {
            book_name.as_str()
        } else {
            document.identifier.trim()
        };
        let sections = sections_in_order(document);
        let digits = sections.len().to_string().len().max(2);

        let page_name_of = |order: u16, section: &Section| {
            let sec = safe_note_title(&section.title, "Chapter");
            format!("{}/{:0digits$} {}", book_name, order, sec, digits = digits)
        };
        let file_of = |order: u16, section: &Section| {
            let sec = safe_note_title(&section.title, "Chapter");
            format!("pages/{}___{:0digits$} {}.md", book_name, order, sec, digits = digits)
        };

        let page_names: Vec<String> = sections
            .iter()
            .zip(1u16..)
            .map(|(s, order)| page_name_of(order, s))
            .collect();
        let files: Vec<String> = sections
            .iter()
            .zip(1u16..)
            .map(|(s, order)| file_of(order, s))
            .collect();
        let page_names_by_file: HashMap<String, String> =
            files.iter().cloned().zip(page_names.iter().cloned()).collect();

        let links = Links::new(document, file_of);

        // Find anchors targeted by links across sections
        let mut linked_by_file: HashMap<String, HashSet<String>> = HashMap::new();
        for (section, file) in sections.iter().zip(&files) {
            visit_inlines(&section.blocks, &mut |inline| {
                if let Inline::Link { href, .. } = inline {
                    let local = links.localize(href, file);
                    if !local.contains("://") && !local.starts_with("mailto:") {
                        if let Some((target, id)) = local.split_once('#') {
                            if !id.is_empty() {
                                let target_file = if target.is_empty() { file.as_str() } else { target };
                                linked_by_file
                                    .entry(target_file.to_string())
                                    .or_default()
                                    .insert(id.to_string());
                            }
                        }
                    }
                }
            });
        }

        // Every section's bullets, each with the `id::` of the first linked anchor on it, so that a
        // link to any of its anchors resolves
        let empty_set = HashSet::new();
        let mut anchor_uuids: HashMap<(String, String), String> = HashMap::new();
        let mut plans: Vec<Vec<Bullet>> = Vec::with_capacity(sections.len());
        for (section, file) in sections.iter().zip(&files) {
            let linked = linked_by_file.get(file).unwrap_or(&empty_set);
            let mut bullets = Vec::new();
            plan_bullets(&section.blocks, 0, &mut Vec::new(), &mut bullets);
            for bullet in &mut bullets {
                let mut landing = bullet.anchors.iter().filter(|a| linked.contains(*a));
                if let Some(first) = landing.next() {
                    let uuid = deterministic_uuid(doc_key, file, first);
                    for anchor in std::iter::once(first).chain(landing) {
                        anchor_uuids
                            .entry((file.clone(), anchor.clone()))
                            .or_insert_with(|| uuid.clone());
                    }
                    bullet.uuid = Some(uuid);
                }
            }
            plans.push(bullets);
        }

        // Write book index page (`pages/<Book>.md`)
        let mut root_page = format!("title:: {}\ntags:: readknit, book\n", clean_prop_value(&book_name));
        if !document.details.author.trim().is_empty() {
            root_page.push_str(&format!("author:: {}\n", clean_prop_value(&document.details.author)));
        }
        if !document.details.publisher.trim().is_empty() {
            root_page.push_str(&format!(
                "publisher:: {}\n",
                clean_prop_value(&document.details.publisher)
            ));
        }
        root_page.push('\n');
        if !document.details.description.trim().is_empty() {
            root_page.push_str(&format!(
                "{}\n",
                format_bullet(0, "", &escape_text(document.details.description.trim()), None)
            ));
        }
        root_page.push_str("- ## Contents\n");
        fn write_outline(sections: &[Section], depth: usize, names: &mut std::slice::Iter<String>, out: &mut String) {
            for section in sections {
                let page_name = names.next().map(String::as_str).unwrap_or_default();
                let label = if section.title.trim().is_empty() {
                    page_name
                } else {
                    section.title.trim()
                };
                out.push_str(&format!(
                    "{}- [{}]([[{}]])\n",
                    "\t".repeat(depth),
                    escape_text(label),
                    page_name
                ));
                write_outline(&section.sections, depth + 1, names, out);
            }
        }
        write_outline(&document.sections, 1, &mut page_names.iter(), &mut root_page);
        output.write(&format!("pages/{}.md", book_name), root_page.as_bytes())?;

        for (idx, (section, file)) in sections.iter().zip(&files).enumerate() {
            let order = (idx + 1) as u16;
            let page_name = &page_names[idx];
            let mut page = format!(
                "title:: {}\nbook:: [[{}]]\norder:: {}\ntags:: readknit\n",
                clean_prop_value(page_name),
                clean_prop_value(&book_name),
                order
            );
            let author = if !section.attribution.author.trim().is_empty() {
                section.attribution.author.trim()
            } else {
                document.details.author.trim()
            };
            if !author.is_empty() {
                page.push_str(&format!("author:: {}\n", clean_prop_value(author)));
            }
            if !section.attribution.source.trim().is_empty() {
                page.push_str(&format!("source:: {}\n", clean_prop_value(&section.attribution.source)));
            }
            if !section.attribution.published.trim().is_empty() {
                page.push_str(&format!(
                    "published:: {}\n",
                    clean_prop_value(&section.attribution.published)
                ));
            }
            page.push('\n');

            let mut bullets = Vec::new();
            if let Some(Missing { reason, .. }) = missing_page(document, section) {
                bullets.push(format_bullet(
                    0,
                    "",
                    &format!("**This page couldn't be read.** {}", escape_text(reason)),
                    None,
                ));
            }

            let writer = LogseqSectionWriter {
                current_file: file,
                links: &links,
                page_names_by_file: &page_names_by_file,
                anchor_uuids: &anchor_uuids,
            };
            writer.write_bullets(&plans[idx], &mut bullets);
            if !bullets.is_empty() {
                page.push_str(&bullets.join("\n"));
                page.push('\n');
            }
            output.write(file, page.as_bytes())?;
        }

        for asset in &document.assets {
            output.write(&format!("assets/{}", asset.path), &asset.data)?;
        }

        Ok(Rendering::at(output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::contract::Memory;
    use rknit_api::ir::{Asset, Attribution, Cell, Details, MimeType};

    #[test]
    fn logseq_renders_page_properties_indented_outliner_bullets_and_block_uuid_refs() {
        let doc = Document {
            details: Details {
                title: "Tally Book".to_string(),
                author: "Ahmed".to_string(),
                ..Default::default()
            },
            identifier: "tally-book".to_string(),
            sections: vec![
                Section {
                    title: "Intro".to_string(),
                    attribution: Attribution {
                        source: "https://site.example/intro".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![
                        Block::new(BlockKind::Heading {
                            level: 2,
                            content: vec![Inline::text("Motivation")],
                        }),
                        Block::paragraph(vec![
                            Inline::text("Jump to "),
                            Inline::Link {
                                href: "https://site.example/rules#rule-1".to_string(),
                                content: vec![Inline::text("Rule 1")],
                            },
                        ]),
                        Block::paragraph(vec![Inline::Image {
                            source: ImageSource::Asset {
                                path: "Images/fig.png".to_string(),
                            },
                            alt: "Diagram".to_string(),
                        }]),
                    ],
                    sections: vec![],
                },
                Section {
                    title: "Rules (Core)".to_string(),
                    attribution: Attribution {
                        source: "https://site.example/rules".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![Block {
                        id: Some("rule-1".to_string()),
                        anchors: vec![],
                        kind: BlockKind::Paragraph {
                            content: vec![Inline::text("Only one mutable borrow.")],
                        },
                    }],
                    sections: vec![],
                },
            ],
            assets: vec![Asset {
                path: "Images/fig.png".to_string(),
                mime_type: MimeType::PNG,
                data: vec![1, 2, 3],
            }],
            ..Default::default()
        };

        let mut mem = Memory::default();
        let rendering = LogseqPages.render(&doc, &(), &mut mem).unwrap();
        assert!(rendering.paths.is_empty(), "files in memory are stored at no path");
        assert!(mem.files.contains_key("pages/Tally Book.md"));
        assert!(mem.files.contains_key("assets/Images/fig.png"));

        let intro = std::str::from_utf8(&mem.files["pages/Tally Book___01 Intro.md"]).unwrap();
        assert!(intro.starts_with("title:: Tally Book/01 Intro\nbook:: [[Tally Book]]\norder:: 1\n"));
        assert!(intro.contains("\n- ## Motivation\n\t- Jump to "), "{}", intro);
        assert!(intro.contains("![Diagram](../assets/Images/fig.png)"), "{}", intro);

        let root = std::str::from_utf8(&mem.files["pages/Tally Book.md"]).unwrap();
        assert!(
            root.contains("\t- [Rules (Core)]([[Tally Book/02 Rules (Core)]])"),
            "{}",
            root
        );

        let rules = std::str::from_utf8(&mem.files["pages/Tally Book___02 Rules (Core).md"]).unwrap();
        let expected_uuid = deterministic_uuid("tally-book", "pages/Tally Book___02 Rules (Core).md", "rule-1");
        assert!(rules.contains(&format!("id:: {}", expected_uuid)), "{}", rules);
        assert!(intro.contains(&expected_uuid), "{}", intro);
    }

    #[test]
    fn logseq_links_to_a_lists_anchor_land_on_its_first_bullet() {
        let doc = Document {
            details: Details {
                title: "Steps".to_string(),
                ..Default::default()
            },
            identifier: "steps".to_string(),
            sections: vec![
                Section {
                    title: "A".to_string(),
                    attribution: Attribution {
                        source: "https://site.example/a".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![Block::paragraph(vec![Inline::Link {
                        href: "https://site.example/b#steps".to_string(),
                        content: vec![Inline::text("the steps")],
                    }])],
                    sections: vec![],
                },
                Section {
                    title: "B".to_string(),
                    attribution: Attribution {
                        source: "https://site.example/b".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![Block {
                        id: Some("steps".to_string()),
                        anchors: vec![],
                        kind: BlockKind::List {
                            ordered: false,
                            start: 1,
                            items: vec![
                                vec![Block::paragraph(vec![Inline::text("one")])],
                                vec![Block::paragraph(vec![Inline::text("two")])],
                            ],
                        },
                    }],
                    sections: vec![],
                },
            ],
            ..Default::default()
        };

        let mut mem = Memory::default();
        LogseqPages.render(&doc, &(), &mut mem).unwrap();

        let uuid = deterministic_uuid("steps", "pages/Steps___02 B.md", "steps");
        let a = std::str::from_utf8(&mem.files["pages/Steps___01 A.md"]).unwrap();
        let b = std::str::from_utf8(&mem.files["pages/Steps___02 B.md"]).unwrap();
        assert!(a.contains(&format!("- [the steps]((({})))", uuid)), "{}", a);
        assert!(b.contains(&format!("- one\n  id:: {}\n- two", uuid)), "{}", b);
    }

    #[test]
    fn logseq_writes_the_id_of_a_listing_a_table_or_a_quote_before_it() {
        let named = |id: &str, kind: BlockKind| Block {
            id: Some(id.to_string()),
            anchors: vec![],
            kind,
        };
        let link = |id: &str| Inline::Link {
            href: format!("https://site.example/b#{}", id),
            content: vec![Inline::text(id)],
        };
        let cell = |text: &str| Cell {
            header: false,
            content: vec![Inline::text(text)],
        };
        let section = |title: &str, blocks: Vec<Block>| Section {
            title: title.to_string(),
            attribution: Attribution {
                source: format!("https://site.example/{}", title.to_lowercase()),
                ..Default::default()
            },
            blocks,
            sections: vec![],
        };
        let doc = Document {
            details: Details {
                title: "Kinds".to_string(),
                ..Default::default()
            },
            identifier: "kinds".to_string(),
            sections: vec![
                section(
                    "A",
                    vec![Block::paragraph(vec![
                        link("listing"),
                        link("sizes"),
                        link("said"),
                        link("last"),
                    ])],
                ),
                section(
                    "B",
                    vec![
                        named(
                            "listing",
                            BlockKind::Code {
                                language: "rust".to_string(),
                                text: "let a = 1;\nlet b = 2;".to_string(),
                            },
                        ),
                        named(
                            "sizes",
                            BlockKind::Table {
                                caption: vec![],
                                rows: vec![vec![cell("Name")], vec![cell("a")]],
                            },
                        ),
                        named(
                            "said",
                            BlockKind::Quote {
                                blocks: vec![Block::paragraph(vec![
                                    Inline::text("one"),
                                    Inline::LineBreak,
                                    Inline::text("two"),
                                ])],
                            },
                        ),
                        Block::new(BlockKind::List {
                            ordered: true,
                            start: u32::MAX,
                            items: vec![
                                vec![Block::paragraph(vec![Inline::text("first")])],
                                vec![named(
                                    "last",
                                    BlockKind::Code {
                                        language: String::new(),
                                        text: "x".to_string(),
                                    },
                                )],
                            ],
                        }),
                    ],
                ),
            ],
            ..Default::default()
        };

        let mut mem = Memory::default();
        LogseqPages.render(&doc, &(), &mut mem).unwrap();

        let id = |anchor: &str| deterministic_uuid("kinds", "pages/Kinds___02 B.md", anchor);
        let b = std::str::from_utf8(&mem.files["pages/Kinds___02 B.md"]).unwrap();
        let bullets = format!(
            concat!(
                "- id:: {}\n  ```rust\n  let a = 1;\n  let b = 2;\n  ```\n",
                "- id:: {}\n  | Name |\n  | --- |\n  | a |\n",
                "- id:: {}\n  > one\\\n  > two\n",
                // A list that starts at the largest start number continues counting past it
                "- 4294967295. first\n",
                "- id:: {}\n  4294967296. ```\n  x\n  ```\n",
            ),
            id("listing"),
            id("sizes"),
            id("said"),
            id("last")
        );
        assert!(b.ends_with(&bullets), "{}", b);
    }
}

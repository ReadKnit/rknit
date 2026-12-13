//! Roam Research `.roam.json` graph exporter (`RoamJson`).
//!
//! Writes a single JSON array of Roam pages (`title`, `create-time`,
//! `edit-time`, `children`), nesting blocks under headings (`heading: 1..=3`),
//! representing tables with Roam's native `{{[[table]]}}` nested cell chain,
//! using `$$tex$$` for math and `__italic__` for emphasis, and assigning
//! deterministic 9-character `uid`s so cross-section `#anchor` links resolve
//! directly to `((uid))` block references.

use crate::markdown::fence;
use crate::pkb::obsidian::safe_note_title;
use rknit_api::contract::{
    inlines_text, missing_page, safe_export_stem, sections_in_order, visit_inlines, Error, Links, Rendering, Result,
};
use rknit_api::ir::{Block, BlockKind, Cell, Date, Definition, Document, ImageSource, Inline, Missing, Section, Style};
use rknit_api::plugin::{CapabilitiesProvider, PluginMetadata, RendererPlugin, RendererPluginOutput};
use serde::Serialize;
use std::collections::HashMap;

/// Renders a `Document` as a Roam Research import `.json` file.
#[derive(Debug, Clone, Copy, Default)]
pub struct RoamJson;

/// A page of the graph, in the form Roam's JSON import expects.
#[derive(Debug, Clone, Serialize)]
struct RoamPage {
    title: String,
    #[serde(rename = "create-time")]
    create_time: i64,
    #[serde(rename = "edit-time")]
    edit_time: i64,
    children: Vec<RoamBlock>,
}

/// A block of a page, with the blocks nested under it.
#[derive(Debug, Clone, Serialize)]
struct RoamBlock {
    string: String,
    uid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    heading: Option<u8>,
    #[serde(rename = "create-time")]
    create_time: i64,
    #[serde(rename = "edit-time")]
    edit_time: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    children: Vec<RoamBlock>,
}

const UID_CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Deterministic 9-character Roam block `uid`.
fn make_uid(doc_key: &str, scope: &str, key: &str) -> String {
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for part in [doc_key, "|", scope, "|", key] {
        for &b in part.as_bytes() {
            h1 ^= b as u64;
            h1 = h1.wrapping_mul(0x100000001b3);
            h2 = h2.wrapping_add(b as u64).wrapping_mul(0x9e3779b97f4a7c15);
        }
    }
    let mut out = String::with_capacity(9);
    let mut bits = h1 ^ h2.rotate_left(17);
    for idx in 0..9 {
        let v = ((bits >> ((idx * 6) % 54)) & 0x3f) as usize;
        out.push(UID_CHARS[v] as char);
        bits = bits.rotate_right(7) ^ h2.wrapping_mul((idx as u64) + 1);
    }
    out
}

/// Converts a `rknit_api::ir::Date` to epoch milliseconds UTC (fallback: 2026-01-01).
fn epoch_ms_of(date: Date) -> i64 {
    if date.year < 1970 || date.month == 0 || date.day == 0 {
        return 1_767_225_600_000;
    }
    let y = date.year as i64 - i64::from(date.month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = date.month as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + date.day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400_000
}

/// Precomputes the deterministic `uid` for every Roam block a section emits (in
/// `build_tree` order) and maps each anchor to its target block `uid`. Because
/// lists, blockquotes, and definition lists do not emit wrapper blocks of their
/// own, their anchors attach to the first emitted block inside them.
struct UidPlan<'a> {
    doc_key: &'a str,
    file_key: &'a str,
    anchor_to_uid: &'a mut HashMap<(String, String), String>,
    uids: Vec<String>,
    pending: Vec<String>,
}

impl UidPlan<'_> {
    fn plan(&mut self, blocks: &[Block]) {
        for block in blocks {
            self.pending.extend(
                block
                    .id
                    .iter()
                    .chain(block.anchors.iter())
                    .filter(|id| !id.is_empty())
                    .cloned(),
            );
            match &block.kind {
                BlockKind::List { items, .. } => {
                    for item in items {
                        self.plan(item);
                    }
                }
                BlockKind::Quote { blocks: inner } => self.plan(inner),
                BlockKind::Definitions { entries } => {
                    for entry in entries {
                        match entry {
                            Definition::Term { content } => self.written(&[Block::paragraph(content.clone())]),
                            Definition::Description { blocks: inner } => self.plan(inner),
                        }
                    }
                }
                _ => self.written(std::slice::from_ref(block)),
            }
        }
    }

    /// Records a block that produces its own Roam block. The pending anchors and the anchors inside
    /// it point to that block.
    fn written(&mut self, content: &[Block]) {
        let uid = make_uid(self.doc_key, self.file_key, &format!("blk-{}", self.uids.len()));
        let mut ids = std::mem::take(&mut self.pending);
        visit_inlines(content, &mut |inl| {
            if let Inline::Anchor { id } = inl {
                if !id.is_empty() {
                    ids.push(id.clone());
                }
            }
        });
        for id in ids {
            self.anchor_to_uid
                .entry((self.file_key.to_string(), id))
                .or_insert_with(|| uid.clone());
        }
        self.uids.push(uid);
    }
}

struct RoamSectionBuilder<'a> {
    doc_key: &'a str,
    file_key: &'a str,
    timestamp: i64,
    links: &'a Links,
    titles_by_file: &'a HashMap<String, String>,
    anchor_to_uid: &'a HashMap<(String, String), String>,
    block_uids: &'a [String],
    cursor: usize,
    extra_counter: usize,
}

impl RoamSectionBuilder<'_> {
    fn next_planned_uid(&mut self) -> String {
        if let Some(uid) = self.block_uids.get(self.cursor) {
            self.cursor += 1;
            uid.clone()
        } else {
            self.extra_counter += 1;
            make_uid(self.doc_key, self.file_key, &format!("extra-{}", self.extra_counter))
        }
    }

    fn extra_uid(&mut self, tag: &str) -> String {
        self.extra_counter += 1;
        make_uid(self.doc_key, self.file_key, &format!("{}-{}", tag, self.extra_counter))
    }

    fn make_block(&self, uid: String, string: String, heading: Option<u8>, children: Vec<RoamBlock>) -> RoamBlock {
        RoamBlock {
            string,
            uid,
            heading,
            create_time: self.timestamp,
            edit_time: self.timestamp,
            children,
        }
    }

    fn build_tree(&mut self, blocks: &[Block]) -> Vec<RoamBlock> {
        // Stack of `(heading_level, RoamBlock)` so subordinate blocks nest under active headings
        let mut root: Vec<RoamBlock> = Vec::new();
        let mut stack: Vec<(u8, RoamBlock)> = Vec::new();

        let push_node = |node: RoamBlock, stack: &mut Vec<(u8, RoamBlock)>, root: &mut Vec<RoamBlock>| {
            if let Some((_, parent)) = stack.last_mut() {
                parent.children.push(node);
            } else {
                root.push(node);
            }
        };

        let pop_to = |level: u8, stack: &mut Vec<(u8, RoamBlock)>, root: &mut Vec<RoamBlock>| {
            while stack.last().is_some_and(|(l, _)| *l >= level) {
                let (_, finished) = stack.pop().unwrap();
                if let Some((_, parent)) = stack.last_mut() {
                    parent.children.push(finished);
                } else {
                    root.push(finished);
                }
            }
        };

        for block in blocks {
            match &block.kind {
                BlockKind::Heading { level, content } => {
                    let uid = self.next_planned_uid();
                    pop_to(*level, &mut stack, &mut root);
                    let text = self.inlines(content).replace('\n', " ").trim().to_string();
                    let roam_level = Some((*level).clamp(1, 3));
                    let node = self.make_block(uid, text, roam_level, Vec::new());
                    stack.push((*level, node));
                }
                BlockKind::Paragraph { content } => {
                    let uid = self.next_planned_uid();
                    let text = self.inlines(content).trim().to_string();
                    if !text.is_empty() {
                        let node = self.make_block(uid, text, None, Vec::new());
                        push_node(node, &mut stack, &mut root);
                    }
                }
                BlockKind::Code { language, text } => {
                    let uid = self.next_planned_uid();
                    let clean = text.trim_matches('\n');
                    let lang = if language.is_empty() {
                        "plain text"
                    } else {
                        language.as_str()
                    };
                    let fence = fence(clean);
                    let formatted = format!("{}{}\n{}\n{}", fence, lang, clean, fence);
                    let node = self.make_block(uid, formatted, None, Vec::new());
                    push_node(node, &mut stack, &mut root);
                }
                BlockKind::List { ordered, start, items } => {
                    for (idx, item) in items.iter().enumerate() {
                        let mut item_nodes = self.build_tree(item);
                        if item_nodes.is_empty() {
                            continue;
                        }
                        let mut first = item_nodes.remove(0);
                        if *ordered {
                            first.string = format!("{}. {}", *start as u64 + idx as u64, first.string);
                        }
                        first.children.extend(item_nodes);
                        push_node(first, &mut stack, &mut root);
                    }
                }
                BlockKind::Quote { blocks: inner } => {
                    let mut children = self.build_tree(inner);
                    if !children.is_empty() {
                        let mut first = children.remove(0);
                        first.string = format!("> {}", first.string);
                        first.children.extend(children);
                        push_node(first, &mut stack, &mut root);
                    }
                }
                BlockKind::Definitions { entries } => {
                    let mut current_term: Option<RoamBlock> = None;
                    for entry in entries {
                        match entry {
                            Definition::Term { content } => {
                                if let Some(prev) = current_term.take() {
                                    push_node(prev, &mut stack, &mut root);
                                }
                                let t_uid = self.next_planned_uid();
                                let text = format!("**{}**", self.inlines(content).trim());
                                current_term = Some(self.make_block(t_uid, text, None, Vec::new()));
                            }
                            Definition::Description { blocks: inner } => {
                                let desc_nodes = self.build_tree(inner);
                                if let Some(ref mut term) = current_term {
                                    term.children.extend(desc_nodes);
                                } else {
                                    for n in desc_nodes {
                                        push_node(n, &mut stack, &mut root);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(last) = current_term {
                        push_node(last, &mut stack, &mut root);
                    }
                }
                BlockKind::Table { caption, rows } => {
                    let uid = self.next_planned_uid();
                    let table_node = self.build_table(uid, caption, rows);
                    push_node(table_node, &mut stack, &mut root);
                }
                BlockKind::Rule => {
                    let uid = self.next_planned_uid();
                    let node = self.make_block(uid, "---".to_string(), None, Vec::new());
                    push_node(node, &mut stack, &mut root);
                }
            }
        }

        pop_to(0, &mut stack, &mut root);
        root
    }

    fn build_table(&mut self, uid: String, caption: &[Inline], rows: &[Vec<Cell>]) -> RoamBlock {
        let mut row_blocks = Vec::new();
        for row in rows {
            if row.is_empty() {
                continue;
            }
            // Roam encodes each row as a singly-linked chain of child blocks: col0 -> col1 -> col2
            let mut chain: Option<RoamBlock> = None;
            for cell in row.iter().rev() {
                let cell_uid = self.extra_uid("cell");
                let text = self.inlines(&cell.content).replace('\n', " ").trim().to_string();
                let formatted = if cell.header && !text.is_empty() {
                    format!("**{}**", text)
                } else {
                    text
                };
                let children = chain.into_iter().collect();
                chain = Some(self.make_block(cell_uid, formatted, None, children));
            }
            if let Some(head) = chain {
                row_blocks.push(head);
            }
        }
        let cap = self.inlines(caption).trim().to_string();
        let label = if cap.is_empty() {
            "{{[[table]]}}".to_string()
        } else {
            format!("{{{{[[table]]}}}} {}", cap)
        };
        self.make_block(uid, label, None, row_blocks)
    }

    fn inlines(&self, content: &[Inline]) -> String {
        let mut out = String::new();
        self.write_inlines(content, false, &mut out);
        out
    }

    fn write_inlines(&self, content: &[Inline], in_link: bool, out: &mut String) {
        for inline in content {
            match inline {
                Inline::Text { text } => out.push_str(text),
                Inline::Styled { style, content } => {
                    let (open, close) = match style {
                        Style::Strong => ("**", "**"),
                        // Roam uses `__italic__` for italics
                        Style::Emphasis => ("__", "__"),
                        Style::Strikethrough => ("~~", "~~"),
                        Style::Superscript => ("^^", "^^"),
                        Style::Subscript => ("", ""),
                        Style::Keyboard => ("`", "`"),
                    };
                    out.push_str(open);
                    self.write_inlines(content, in_link, out);
                    out.push_str(close);
                }
                Inline::Code { text } => {
                    out.push('`');
                    out.push_str(&text.replace('`', "'"));
                    out.push('`');
                }
                Inline::Link { href, content } => {
                    if in_link {
                        self.write_inlines(content, true, out);
                        continue;
                    }
                    let label = inlines_text(content).trim().to_string();
                    let local = self.links.localize(href, self.file_key);
                    if !local.contains("://") && !local.starts_with("mailto:") {
                        let (target_file, frag) = match local.split_once('#') {
                            Some((f, id)) => (
                                if f.is_empty() { self.file_key } else { f },
                                Some(id).filter(|s| !s.is_empty()),
                            ),
                            None => (local.as_str(), None),
                        };
                        if let Some(anchor) = frag {
                            if let Some(target_uid) =
                                self.anchor_to_uid.get(&(target_file.to_string(), anchor.to_string()))
                            {
                                if label.is_empty() {
                                    out.push_str(&format!("(({}))", target_uid));
                                } else {
                                    out.push_str(&format!("[{}]((({})))", label, target_uid));
                                }
                                continue;
                            }
                        }
                        if let Some(page_title) = self.titles_by_file.get(target_file) {
                            if label.is_empty() || label == *page_title {
                                out.push_str(&format!("[[{}]]", page_title));
                            } else {
                                out.push_str(&format!("[{}]([[{}]])", label, page_title));
                            }
                            continue;
                        }
                    }
                    let display = if label.is_empty() {
                        href.as_str()
                    } else {
                        label.as_str()
                    };
                    out.push_str(&format!("[{}]({})", display, local));
                }
                Inline::Image { source, alt } => match source {
                    // A Roam graph is one JSON file and cannot contain images, so an image stored
                    // in the document is replaced by its description
                    ImageSource::Asset { .. } => out.push_str(alt.trim()),
                    ImageSource::Remote { url, .. } => out.push_str(&format!("![{}]({})", alt.trim(), url)),
                },
                Inline::LineBreak => out.push('\n'),
                Inline::Anchor { .. } => {}
                Inline::Math { tex, text, .. } => {
                    let clean_tex = tex.split_whitespace().collect::<Vec<_>>().join(" ");
                    if clean_tex.is_empty() {
                        out.push_str(text);
                    } else {
                        // Roam uses `$$...$$` for KaTeX formulas
                        out.push_str(&format!("$${}$$", clean_tex));
                    }
                }
            }
        }
    }
}

impl RendererPlugin for RoamJson {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "roam".to_string(),
            name: "Roam Research (.roam.json)".to_string(),
            description: "Import-ready graph JSON with nested heading blocks and ((uid)) references. ReadKnit is not affiliated with Roam Research.".to_string(),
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
        let book_title = safe_note_title(&document.details.title, "ReadKnit Book");
        let doc_key = if document.identifier.trim().is_empty() {
            book_title.as_str()
        } else {
            document.identifier.trim()
        };
        let timestamp = epoch_ms_of(document.date);
        let sections = sections_in_order(document);
        let digits = sections.len().to_string().len().max(2);

        let file_key_of = |order: u16, _: &Section| format!("sec-{}", order);
        let page_title_of = |order: u16, section: &Section| {
            let sec = safe_note_title(&section.title, "Chapter");
            // A Roam namespace: the book's page lists its sections. Roam identifies a page by its
            // title, so the number distinguishes two sections that have the same title.
            format!("{}/{:0digits$} {}", book_title, order, sec, digits = digits)
        };

        let file_keys: Vec<String> = sections
            .iter()
            .zip(1u16..)
            .map(|(s, order)| file_key_of(order, s))
            .collect();
        let page_titles: Vec<String> = sections
            .iter()
            .zip(1u16..)
            .map(|(s, order)| page_title_of(order, s))
            .collect();
        let titles_by_file: HashMap<String, String> =
            file_keys.iter().cloned().zip(page_titles.iter().cloned()).collect();

        let links = Links::new(document, file_key_of);

        let mut anchor_to_uid: HashMap<(String, String), String> = HashMap::new();
        let mut planned_uids: Vec<Vec<String>> = Vec::with_capacity(sections.len());
        for (section, file_key) in sections.iter().zip(&file_keys) {
            let mut plan = UidPlan {
                doc_key,
                file_key,
                anchor_to_uid: &mut anchor_to_uid,
                uids: Vec::new(),
                pending: Vec::new(),
            };
            plan.plan(&section.blocks);
            planned_uids.push(plan.uids);
        }

        let mut pages: Vec<RoamPage> = Vec::with_capacity(sections.len() + 1);

        // Book index page
        let mut index_children = Vec::new();
        if !document.details.author.trim().is_empty() {
            index_children.push(RoamBlock {
                string: format!("Author:: {}", document.details.author.trim()),
                uid: make_uid(doc_key, "index", "author"),
                heading: None,
                create_time: timestamp,
                edit_time: timestamp,
                children: Vec::new(),
            });
        }
        if !document.details.description.trim().is_empty() {
            index_children.push(RoamBlock {
                string: document.details.description.trim().to_string(),
                uid: make_uid(doc_key, "index", "desc"),
                heading: None,
                create_time: timestamp,
                edit_time: timestamp,
                children: Vec::new(),
            });
        }

        fn build_outline_blocks(
            doc_key: &str,
            timestamp: i64,
            sections: &[Section],
            titles: &mut std::slice::Iter<String>,
            counter: &mut usize,
        ) -> Vec<RoamBlock> {
            let mut out = Vec::new();
            for section in sections {
                *counter += 1;
                let page_title = titles.next().cloned().unwrap_or_default();
                let uid = make_uid(doc_key, "index-toc", &counter.to_string());
                let children = build_outline_blocks(doc_key, timestamp, &section.sections, titles, counter);
                out.push(RoamBlock {
                    string: format!("[[{}]]", page_title),
                    uid,
                    heading: None,
                    create_time: timestamp,
                    edit_time: timestamp,
                    children,
                });
            }
            out
        }
        let mut toc_counter = 0usize;
        let outline_blocks = build_outline_blocks(
            doc_key,
            timestamp,
            &document.sections,
            &mut page_titles.iter(),
            &mut toc_counter,
        );
        index_children.push(RoamBlock {
            string: "Contents".to_string(),
            uid: make_uid(doc_key, "index", "contents"),
            heading: Some(2),
            create_time: timestamp,
            edit_time: timestamp,
            children: outline_blocks,
        });
        pages.push(RoamPage {
            title: book_title.clone(),
            create_time: timestamp,
            edit_time: timestamp,
            children: index_children,
        });

        // Section pages
        for (idx, section) in sections.iter().enumerate() {
            let mut children = Vec::new();
            let file_key = &file_keys[idx];
            children.push(RoamBlock {
                string: format!("Book:: [[{}]]", book_title),
                uid: make_uid(doc_key, file_key, "prop-book"),
                heading: None,
                create_time: timestamp,
                edit_time: timestamp,
                children: Vec::new(),
            });
            if !section.attribution.source.trim().is_empty() {
                children.push(RoamBlock {
                    string: format!("Source:: {}", section.attribution.source.trim()),
                    uid: make_uid(doc_key, file_key, "prop-source"),
                    heading: None,
                    create_time: timestamp,
                    edit_time: timestamp,
                    children: Vec::new(),
                });
            }
            if !section.attribution.published.trim().is_empty() {
                children.push(RoamBlock {
                    string: format!("Published:: {}", section.attribution.published.trim()),
                    uid: make_uid(doc_key, file_key, "prop-published"),
                    heading: None,
                    create_time: timestamp,
                    edit_time: timestamp,
                    children: Vec::new(),
                });
            }
            if let Some(Missing { reason, .. }) = missing_page(document, section) {
                children.push(RoamBlock {
                    string: format!("**This page couldn't be read.** {}", reason),
                    uid: make_uid(doc_key, file_key, "missing"),
                    heading: None,
                    create_time: timestamp,
                    edit_time: timestamp,
                    children: Vec::new(),
                });
            }

            let mut builder = RoamSectionBuilder {
                doc_key,
                file_key,
                timestamp,
                links: &links,
                titles_by_file: &titles_by_file,
                anchor_to_uid: &anchor_to_uid,
                block_uids: &planned_uids[idx],
                cursor: 0,
                extra_counter: 0,
            };
            children.extend(builder.build_tree(&section.blocks));

            pages.push(RoamPage {
                title: page_titles[idx].clone(),
                create_time: timestamp,
                edit_time: timestamp,
                children,
            });
        }

        let json_bytes = serde_json::to_vec_pretty(&pages)
            .map_err(|e| Error::new(format!("Failed to serialize Roam JSON: {}", e)))?;
        output.write(
            &format!("{}.roam.json", safe_export_stem(&document.details.title)),
            &json_bytes,
        )?;
        Ok(Rendering::at(output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::contract::Memory;
    use rknit_api::ir::{Attribution, Details};

    #[test]
    fn roam_json_nests_blocks_under_headings_formats_tables_and_resolves_block_uid_links() {
        let doc = Document {
            details: Details {
                title: "Roam Handbook".to_string(),
                author: "Ahmed".to_string(),
                ..Default::default()
            },
            identifier: "roam-test".to_string(),
            date: Date {
                day: 8,
                month: 12,
                year: 2026,
            },
            sections: vec![
                Section {
                    title: "Overview".to_string(),
                    attribution: Attribution {
                        source: "https://site.example/overview".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![
                        Block::new(BlockKind::Heading {
                            level: 2,
                            content: vec![Inline::text("Architecture")],
                        }),
                        Block::paragraph(vec![
                            Inline::text("See "),
                            Inline::Link {
                                href: "https://site.example/details#target-block".to_string(),
                                content: vec![Inline::text("target detail")],
                            },
                            Inline::text(" with "),
                            Inline::Math {
                                mathml: String::new(),
                                tex: "E_0 = mc^2".to_string(),
                                text: "E₀ = mc²".to_string(),
                                display: false,
                            },
                        ]),
                    ],
                    sections: vec![],
                },
                Section {
                    title: "Details".to_string(),
                    attribution: Attribution {
                        source: "https://site.example/details".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![
                        Block {
                            id: Some("target-block".to_string()),
                            anchors: vec![],
                            kind: BlockKind::Paragraph {
                                content: vec![Inline::text("The exact referenced paragraph.")],
                            },
                        },
                        Block::paragraph(vec![Inline::Image {
                            source: ImageSource::Asset {
                                path: "Images/plot.png".to_string(),
                            },
                            alt: "Error plot".to_string(),
                        }]),
                        Block::new(BlockKind::Table {
                            caption: vec![],
                            rows: vec![vec![
                                Cell {
                                    header: true,
                                    content: vec![Inline::text("Col A")],
                                },
                                Cell {
                                    header: true,
                                    content: vec![Inline::text("Col B")],
                                },
                            ]],
                        }),
                    ],
                    sections: vec![],
                },
            ],
            ..Default::default()
        };

        let mut mem = Memory::default();
        let rendering = RoamJson.render(&doc, &(), &mut mem).unwrap();
        assert!(rendering.paths.is_empty(), "files in memory are stored at no path");

        let parsed: Vec<serde_json::Value> = serde_json::from_slice(&mem.files["Roam Handbook.roam.json"]).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0]["title"], "Roam Handbook");
        assert_eq!(parsed[1]["title"], "Roam Handbook/01 Overview");
        assert_eq!(parsed[2]["title"], "Roam Handbook/02 Details");

        // Paragraph nested inside heading `Architecture`'s children
        let arch = parsed[1]["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["string"] == "Architecture")
            .unwrap();
        assert_eq!(arch["heading"], 2);
        let child_str = arch["children"][0]["string"].as_str().unwrap();
        assert!(child_str.contains("$$E_0 = mc^2$$"), "{}", child_str);

        // Target block's 9-char uid matches the `((uid))` reference in Overview
        let target_blk = parsed[2]["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["string"] == "The exact referenced paragraph.")
            .unwrap();
        let target_uid = target_blk["uid"].as_str().unwrap();
        assert_eq!(target_uid.len(), 9);
        assert!(
            child_str.contains(&format!("[target detail]((({})))", target_uid)),
            "{}",
            child_str
        );

        // The graph cannot contain images, so an image stored in the document is replaced by its
        // description
        assert!(parsed[2]["children"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["string"] == "Error plot"));

        // Table rendered as `{{[[table]]}}` with chained column blocks
        let table_blk = parsed[2]["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["string"] == "{{[[table]]}}")
            .unwrap();
        assert_eq!(table_blk["children"][0]["string"], "**Col A**");
        assert_eq!(table_blk["children"][0]["children"][0]["string"], "**Col B**");
    }

    #[test]
    fn roam_block_refs_to_lists_quotes_and_definitions_land_on_their_first_written_block() {
        let link = |id: &str| Inline::Link {
            href: format!("https://site.example/b#{}", id),
            content: vec![Inline::text(id)],
        };
        let anchored = |id: &str, kind: BlockKind| Block {
            id: Some(id.to_string()),
            anchors: vec![],
            kind,
        };
        let doc = Document {
            details: Details {
                title: "Refs".to_string(),
                ..Default::default()
            },
            identifier: "refs".to_string(),
            sections: vec![
                Section {
                    title: "A".to_string(),
                    attribution: Attribution {
                        source: "https://site.example/a".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![Block::paragraph(vec![link("steps"), link("quote"), link("terms")])],
                    sections: vec![],
                },
                Section {
                    title: "B".to_string(),
                    attribution: Attribution {
                        source: "https://site.example/b".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![
                        anchored(
                            "steps",
                            BlockKind::List {
                                ordered: false,
                                start: 1,
                                items: vec![vec![Block::paragraph(vec![Inline::text("one")])]],
                            },
                        ),
                        anchored(
                            "quote",
                            BlockKind::Quote {
                                blocks: vec![Block::paragraph(vec![Inline::text("said")])],
                            },
                        ),
                        anchored(
                            "terms",
                            BlockKind::Definitions {
                                entries: vec![Definition::Term {
                                    content: vec![Inline::text("Tally")],
                                }],
                            },
                        ),
                        Block::new(BlockKind::List {
                            ordered: true,
                            start: u32::MAX,
                            items: vec![
                                vec![Block::paragraph(vec![Inline::text("last")])],
                                vec![Block::new(BlockKind::Code {
                                    language: String::new(),
                                    text: "a ``` b".to_string(),
                                })],
                            ],
                        }),
                    ],
                    sections: vec![],
                },
            ],
            ..Default::default()
        };

        let mut mem = Memory::default();
        RoamJson.render(&doc, &(), &mut mem).unwrap();

        let parsed: Vec<serde_json::Value> = serde_json::from_slice(&mem.files["Refs.roam.json"]).unwrap();
        let blocks = parsed[2]["children"].as_array().unwrap();
        let uid_of = |string: &str| {
            blocks.iter().find(|b| b["string"] == string).unwrap()["uid"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let refs = parsed[1]["children"][2]["string"].as_str().unwrap();
        assert_eq!(
            refs,
            format!(
                "[steps]((({})))[quote]((({})))[terms]((({})))",
                uid_of("one"),
                uid_of("> said"),
                uid_of("**Tally**")
            )
        );
        // A list that starts at the largest start number continues counting past it, and a code
        // block's fence is longer than any run of backticks in it
        let written: Vec<&str> = blocks.iter().map(|b| b["string"].as_str().unwrap()).collect();
        assert!(
            written.ends_with(&["4294967295. last", "4294967296. ````plain text\na ``` b\n````"]),
            "{:?}",
            written
        );
    }
}

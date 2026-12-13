//! Obsidian and Foam vault exporter (`ObsidianVault`).
//!
//! Writes `_Index.md` (Map of Content) plus one `.md` note per section and
//! `Images/*`, using YAML frontmatter, `[[Note#Heading|Alias]]` /
//! `[[Note#^block-id|Alias]]` wikilinks (with `^block-id` markers instead of
//! raw HTML `<a id>` tags), and `![[Images/...|alt]]` asset embeds.

use crate::markdown::{code_span, escape_line_start, escape_text, fence, link_destination};
use rknit_api::contract::{inlines_text, missing_page, sections_in_order, visit_inlines, Links, Rendering, Result};
use rknit_api::ir::{
    Attribution, Block, BlockKind, Cell, Definition, Document, ImageSource, Inline, Missing, Section, Style,
};
use rknit_api::plugin::{CapabilitiesProvider, PluginMetadata, RendererPlugin, RendererPluginOutput};
use std::collections::{HashMap, HashSet};

const INDEX_STEM: &str = "_Index";
const INDEX_FILE: &str = "_Index.md";

/// Renders a `Document` as an Obsidian / Foam vault folder.
#[derive(Debug, Clone, Copy, Default)]
pub struct ObsidianVault;

#[derive(Clone, Debug)]
enum AnchorTarget {
    Heading(String),
    BlockId(String),
}

pub(crate) fn yaml_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Vault-safe note title: keeps spaces, letters, and numbers while replacing
/// characters forbidden in filenames or wikilinks.
pub(crate) fn safe_note_title(raw: &str, fallback: &str) -> String {
    let mut cleaned = String::new();
    let mut last_space = false;
    for c in raw.trim().chars() {
        let mapped = match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '#' | '^' | '[' | ']' => '-',
            c if c.is_control() => ' ',
            c => c,
        };
        if mapped.is_whitespace() {
            if !cleaned.is_empty() && !last_space {
                cleaned.push(' ');
                last_space = true;
            }
        } else {
            cleaned.push(mapped);
            last_space = false;
        }
        if cleaned.chars().count() >= 64 {
            break;
        }
    }
    // A replaced character at either end ("What Is a Tally?") must not leave a dash behind
    let trimmed = cleaned.trim_matches(|c: char| c == '.' || c == '-' || c.is_whitespace());
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn clean_heading_target(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '#' | '^' | '|' | '[' | ']' | '\n' | '\r' => ' ',
            other => other,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn clean_block_id(id: &str) -> String {
    let s: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
        .collect();
    let trimmed = s.trim_matches('-');
    if trimmed.is_empty() {
        "ref".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Collects every anchor inside `blocks`, mapping heading anchors to their
/// Obsidian `#Heading Text` target and other anchors to `^block-id`.
fn index_section_anchors(blocks: &[Block], into: &mut HashMap<String, AnchorTarget>) {
    for block in blocks {
        match &block.kind {
            BlockKind::Heading { content, .. } => {
                let heading = clean_heading_target(&inlines_text(content));
                let target = if heading.is_empty() {
                    None
                } else {
                    Some(AnchorTarget::Heading(heading))
                };
                for id in block.anchors.iter().chain(block.id.iter()) {
                    if !id.is_empty() {
                        let entry = target
                            .clone()
                            .unwrap_or_else(|| AnchorTarget::BlockId(clean_block_id(id)));
                        into.entry(id.clone()).or_insert(entry);
                    }
                }
                let mut inline_ids = Vec::new();
                visit_inlines(std::slice::from_ref(block), &mut |inl| {
                    if let Inline::Anchor { id } = inl {
                        if !id.is_empty() {
                            inline_ids.push(id.clone());
                        }
                    }
                });
                for id in inline_ids {
                    let entry = target
                        .clone()
                        .unwrap_or_else(|| AnchorTarget::BlockId(clean_block_id(&id)));
                    into.entry(id).or_insert(entry);
                }
            }
            BlockKind::List { items, .. } => {
                for id in block.anchors.iter().chain(block.id.iter()) {
                    if !id.is_empty() {
                        into.entry(id.clone())
                            .or_insert_with(|| AnchorTarget::BlockId(clean_block_id(id)));
                    }
                }
                for item in items {
                    index_section_anchors(item, into);
                }
            }
            BlockKind::Quote { blocks: inner } => {
                for id in block.anchors.iter().chain(block.id.iter()) {
                    if !id.is_empty() {
                        into.entry(id.clone())
                            .or_insert_with(|| AnchorTarget::BlockId(clean_block_id(id)));
                    }
                }
                index_section_anchors(inner, into);
            }
            BlockKind::Definitions { entries } => {
                for id in block.anchors.iter().chain(block.id.iter()) {
                    if !id.is_empty() {
                        into.entry(id.clone())
                            .or_insert_with(|| AnchorTarget::BlockId(clean_block_id(id)));
                    }
                }
                for entry in entries {
                    if let Definition::Description { blocks: inner } = entry {
                        index_section_anchors(inner, into);
                    }
                }
            }
            _ => {
                for id in block.anchors.iter().chain(block.id.iter()) {
                    if !id.is_empty() {
                        into.entry(id.clone())
                            .or_insert_with(|| AnchorTarget::BlockId(clean_block_id(id)));
                    }
                }
                let mut inline_ids = Vec::new();
                visit_inlines(std::slice::from_ref(block), &mut |inl| {
                    if let Inline::Anchor { id } = inl {
                        if !id.is_empty() {
                            inline_ids.push(id.clone());
                        }
                    }
                });
                for id in inline_ids {
                    into.entry(id.clone())
                        .or_insert_with(|| AnchorTarget::BlockId(clean_block_id(&id)));
                }
            }
        }
    }
}

fn wikilink(target_stem: Option<&str>, subpath: Option<&str>, label: &str) -> String {
    let dest = match (target_stem, subpath) {
        (Some(stem), Some(sub)) => format!("{}#{}", stem, sub),
        (Some(stem), None) => stem.to_string(),
        (None, Some(sub)) => format!("#{}", sub),
        (None, None) => String::new(),
    };
    // A bracket in the alias would end the link early
    let clean_label = label
        .replace('|', "\\|")
        .replace(['\n', '\r', '[', ']'], " ")
        .trim()
        .to_string();
    if clean_label.is_empty() || clean_label == dest {
        format!("[[{}]]", dest)
    } else {
        format!("[[{}|{}]]", dest, clean_label)
    }
}

struct ObsidianWriter<'a> {
    current_file: &'a str,
    links: &'a Links,
    stems_by_file: &'a HashMap<String, String>,
    anchors_by_file: &'a HashMap<String, HashMap<String, AnchorTarget>>,
    linked_block_ids: &'a HashSet<String>,
}

impl ObsidianWriter<'_> {
    fn blocks(&self, blocks: &[Block]) -> String {
        let mut out = Vec::new();
        for block in blocks {
            let rendered = self.block(block);
            if !rendered.is_empty() {
                out.push(rendered);
            }
        }
        out.join("\n\n")
    }

    fn linked_id_of(&self, block: &Block) -> Option<String> {
        if matches!(block.kind, BlockKind::Heading { .. }) {
            return None;
        }
        for raw in block.id.iter().chain(block.anchors.iter()) {
            let bid = clean_block_id(raw);
            if self.linked_block_ids.contains(&bid) {
                return Some(bid);
            }
        }
        let mut found = None;
        if !matches!(
            block.kind,
            BlockKind::List { .. } | BlockKind::Quote { .. } | BlockKind::Definitions { .. }
        ) {
            visit_inlines(std::slice::from_ref(block), &mut |inl| {
                if found.is_none() {
                    if let Inline::Anchor { id } = inl {
                        let bid = clean_block_id(id);
                        if self.linked_block_ids.contains(&bid) {
                            found = Some(bid);
                        }
                    }
                }
            });
        }
        found
    }

    fn block(&self, block: &Block) -> String {
        let block_id = self.linked_id_of(block);
        let body = match &block.kind {
            BlockKind::Heading { level, content } => {
                let text = self.inlines(content, false).replace('\n', " ");
                format!("{} {}", "#".repeat((*level).clamp(1, 6) as usize), text.trim())
            }
            BlockKind::Paragraph { content } => self
                .inlines(content, false)
                .lines()
                .map(|line| escape_line_start(line.trim()))
                .collect::<Vec<_>>()
                .join("\\\n"),
            BlockKind::List { ordered, start, items } => self.list(*ordered, *start, items),
            BlockKind::Quote { blocks } => self
                .blocks(blocks)
                .lines()
                .map(|l| {
                    if l.is_empty() {
                        ">".to_string()
                    } else {
                        format!("> {}", l)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
            BlockKind::Code { language, text } => {
                let clean = text.trim_matches('\n');
                let fence = fence(clean);
                format!("{}{}\n{}\n{}", fence, language, clean, fence)
            }
            BlockKind::Definitions { entries } => {
                let mut parts = Vec::new();
                for entry in entries {
                    match entry {
                        Definition::Term { content } => {
                            parts.push(format!("**{}**", self.inlines(content, false).trim()));
                        }
                        Definition::Description { blocks } => {
                            let d = self.blocks(blocks);
                            if !d.is_empty() {
                                parts.push(d);
                            }
                        }
                    }
                }
                parts.join("\n\n")
            }
            BlockKind::Table { caption, rows } => {
                let mut parts = Vec::new();
                if !caption.is_empty() {
                    parts.push(format!("*{}*", self.inlines(caption, false).trim()));
                }
                let table = self.table(rows);
                if !table.is_empty() {
                    parts.push(table);
                }
                parts.join("\n\n")
            }
            BlockKind::Rule => "---".to_string(),
        };

        match block_id {
            Some(bid) if !body.is_empty() => match &block.kind {
                // Obsidian requires block IDs for fenced code, tables, lists, and quotes on their own line
                BlockKind::Code { .. } | BlockKind::Table { .. } | BlockKind::List { .. } | BlockKind::Quote { .. } => {
                    format!("{}\n\n^{}", body, bid)
                }
                _ => format!("{} ^{}", body, bid),
            },
            _ => body,
        }
    }

    fn list(&self, ordered: bool, start: u32, items: &[Vec<Block>]) -> String {
        let mut out = Vec::new();
        for (number, item) in (start as u64..).zip(items) {
            let marker = if ordered {
                format!("{}. ", number)
            } else {
                "- ".to_string()
            };
            let indent = " ".repeat(marker.len());
            let mut body_parts = Vec::new();
            for b in item {
                let rendered = self.block(b);
                if !rendered.is_empty() {
                    body_parts.push((matches!(b.kind, BlockKind::List { .. }), rendered));
                }
            }
            let mut joined = String::new();
            for (is_list, text) in body_parts {
                if !joined.is_empty() {
                    joined.push_str(if is_list { "\n" } else { "\n\n" });
                }
                joined.push_str(&text);
            }
            let indented = joined
                .lines()
                .enumerate()
                .map(|(idx, line)| {
                    if idx == 0 || line.is_empty() {
                        line.to_string()
                    } else {
                        format!("{}{}", indent, line)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            out.push(format!("{}{}", marker, indented).trim_end().to_string());
        }
        let sep = if out.iter().any(|item| item.contains("\n\n")) {
            "\n\n"
        } else {
            "\n"
        };
        out.join(sep)
    }

    fn table(&self, rows: &[Vec<Cell>]) -> String {
        if rows.is_empty() {
            return String::new();
        }
        let rendered_rows: Vec<Vec<String>> = rows
            .iter()
            .map(|r| {
                r.iter()
                    .map(|cell| {
                        // Inside GFM table cells, pipes inside wikilinks/embeds must be escaped as `\|`
                        self.inlines(&cell.content, true)
                            .lines()
                            .map(str::trim)
                            .collect::<Vec<_>>()
                            .join("<br>")
                    })
                    .collect()
            })
            .collect();
        let width = rendered_rows.iter().map(Vec::len).max().unwrap_or(0);
        let format_row = |cells: &[String]| {
            let mut padded: Vec<&str> = cells.iter().map(String::as_str).collect();
            padded.resize(width, "");
            format!("| {} |", padded.join(" | "))
        };
        let mut lines = vec![
            format_row(&rendered_rows[0]),
            format_row(&vec!["---".to_string(); width]),
        ];
        lines.extend(rendered_rows[1..].iter().map(|r| format_row(r)));
        lines.join("\n")
    }

    fn inlines(&self, content: &[Inline], in_table: bool) -> String {
        let mut out = String::new();
        for inline in content {
            self.inline(inline, in_table, false, &mut out);
        }
        out
    }

    fn inline(&self, inline: &Inline, in_table: bool, in_link: bool, out: &mut String) {
        let esc_pipe = |s: String| if in_table { s.replace('|', "\\|") } else { s };
        match inline {
            Inline::Text { text } => out.push_str(&esc_pipe(escape_text(text))),
            Inline::Styled { style, content } => {
                let (open, close) = match style {
                    Style::Strong => ("**", "**"),
                    Style::Emphasis => ("*", "*"),
                    Style::Strikethrough => ("~~", "~~"),
                    Style::Superscript => ("<sup>", "</sup>"),
                    Style::Subscript => ("<sub>", "</sub>"),
                    Style::Keyboard => ("<kbd>", "</kbd>"),
                };
                out.push_str(open);
                for child in content {
                    self.inline(child, in_table, in_link, out);
                }
                out.push_str(close);
            }
            Inline::Code { text } => {
                let span = esc_pipe(code_span(text, out));
                out.push_str(&span);
            }
            Inline::Link { href, content } => {
                if in_link {
                    for child in content {
                        self.inline(child, in_table, true, out);
                    }
                    return;
                }
                let mut label_buf = String::new();
                for child in content {
                    self.inline(child, false, true, &mut label_buf);
                }
                let local = self.links.localize(href, self.current_file);
                if !local.contains("://") && !local.starts_with("mailto:") {
                    let (target_file, frag) = match local.split_once('#') {
                        Some((f, id)) => (if f.is_empty() { self.current_file } else { f }, Some(id)),
                        None => (local.as_str(), None),
                    };
                    if let Some(target_stem) = self.stems_by_file.get(target_file) {
                        let subpath = frag.filter(|f| !f.is_empty()).map(|f| {
                            match self.anchors_by_file.get(target_file).and_then(|m| m.get(f)) {
                                Some(AnchorTarget::Heading(h)) => h.clone(),
                                Some(AnchorTarget::BlockId(b)) => format!("^{}", b),
                                None => format!("^{}", clean_block_id(f)),
                            }
                        });
                        let stem_opt = if target_file == self.current_file {
                            None
                        } else {
                            Some(target_stem.as_str())
                        };
                        let plain_label = inlines_text(content);
                        let label = if plain_label.trim().is_empty() {
                            target_stem.as_str()
                        } else {
                            plain_label.trim()
                        };
                        let wl = wikilink(stem_opt, subpath.as_deref(), label);
                        out.push_str(&if in_table {
                            // Obsidian requires `\|` before alias inside Markdown table cells
                            wl.replacen('|', "\\|", 1)
                        } else {
                            wl
                        });
                        return;
                    }
                }
                out.push('[');
                out.push_str(&esc_pipe(label_buf));
                out.push_str(&format!("]({})", link_destination(&local)));
            }
            Inline::Image { source, alt } => match source {
                ImageSource::Asset { path } if !in_link => {
                    let clean_alt = alt.replace(['\n', '\r', ']'], " ").trim().to_string();
                    let embed = if clean_alt.is_empty() {
                        format!("![[{}]]", path)
                    } else if in_table {
                        format!("![[{}\\|{}]]", path, clean_alt.replace('|', " "))
                    } else {
                        format!("![[{}|{}]]", path, clean_alt.replace('|', " "))
                    };
                    out.push_str(&embed);
                }
                _ => {
                    let src = match source {
                        ImageSource::Asset { path } => path.as_str(),
                        ImageSource::Remote { url, .. } => url.as_str(),
                    };
                    out.push_str(&esc_pipe(format!("![{}]({})", escape_text(alt), link_destination(src))));
                }
            },
            Inline::LineBreak => out.push('\n'),
            Inline::Anchor { .. } => {}
            Inline::Math { tex, text, display, .. } => {
                let clean_tex = tex.split_whitespace().collect::<Vec<_>>().join(" ");
                if clean_tex.is_empty() {
                    out.push_str(&esc_pipe(escape_text(text)));
                } else {
                    let delim = if *display { "$$" } else { "$" };
                    out.push_str(&esc_pipe(format!("{}{}{}", delim, clean_tex, delim)));
                }
            }
        }
    }
}

impl ObsidianVault {
    /// Returns a note's YAML frontmatter: each field that has a value, including the fields in
    /// `credits`, then its tags.
    fn frontmatter(
        title: &str,
        book_title: &str,
        order: Option<u16>,
        credits: &Attribution,
        extra_tag: Option<&str>,
    ) -> String {
        let [author, source, published_raw, lang] =
            [&credits.author, &credits.source, &credits.published, &credits.language].map(|field| field.trim());
        let mut out = String::from("---\n");
        out.push_str(&format!("title: {}\n", yaml_quote(title)));
        if !book_title.is_empty() {
            out.push_str(&format!("book: {}\n", yaml_quote(book_title)));
        }
        if let Some(order) = order {
            out.push_str(&format!("order: {}\n", order));
        }
        if !author.is_empty() {
            out.push_str(&format!("author: {}\n", yaml_quote(author)));
        }
        if !source.is_empty() {
            out.push_str(&format!("source: {}\n", yaml_quote(source)));
        }
        if !published_raw.is_empty() {
            out.push_str(&format!("published: {}\n", yaml_quote(published_raw)));
        }
        if !lang.is_empty() {
            out.push_str(&format!("lang: {}\n", yaml_quote(lang)));
        }
        out.push_str("tags:\n  - readknit\n");
        if let Some(tag) = extra_tag {
            out.push_str(&format!("  - {}\n", tag));
        }
        out.push_str("---\n");
        out
    }

    fn index_note(document: &Document, stems: &[String]) -> String {
        let details = &document.details;
        let book_title = if details.title.trim().is_empty() {
            "ReadKnit Vault"
        } else {
            details.title.trim()
        };
        let credits = Attribution {
            author: details.author.clone(),
            language: details.lang_code.clone(),
            ..Default::default()
        };
        let mut out = Self::frontmatter(book_title, "", None, &credits, Some("moc"));
        out.push_str(&format!("\n# {}\n", escape_text(book_title)));
        if !details.description.trim().is_empty() {
            out.push_str(&format!("\n{}\n", escape_text(details.description.trim())));
        }
        out.push_str("\n## Contents\n\n");

        fn write_tree(sections: &[Section], depth: usize, stems: &mut std::slice::Iter<String>, out: &mut String) {
            for section in sections {
                let stem = stems.next().map(String::as_str).unwrap_or_default();
                let label = if section.title.trim().is_empty() {
                    stem
                } else {
                    section.title.trim()
                };
                out.push_str(&format!(
                    "{}- {}\n",
                    "  ".repeat(depth),
                    wikilink(Some(stem), None, label)
                ));
                write_tree(&section.sections, depth + 1, stems, out);
            }
        }
        write_tree(&document.sections, 0, &mut stems.iter(), &mut out);
        out
    }
}

impl RendererPlugin for ObsidianVault {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "obsidian".to_string(),
            name: "Obsidian / Foam Vault".to_string(),
            description: "YAML frontmatter, _Index.md MOC, [[Wikilinks#Heading]], and ![[Images]]. ReadKnit is not affiliated with Obsidian or Foam.".to_string(),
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
        let sections = sections_in_order(document);
        let digits = sections.len().to_string().len().max(2);
        let stem_of = |order: u16, section: &Section| {
            let clean = safe_note_title(&section.title, "Chapter");
            format!("{:0digits$} {}", order, clean, digits = digits)
        };
        let file_of = |order: u16, section: &Section| format!("{}.md", stem_of(order, section));

        let stems: Vec<String> = sections
            .iter()
            .zip(1u16..)
            .map(|(s, order)| stem_of(order, s))
            .collect();
        let files: Vec<String> = stems.iter().map(|stem| format!("{}.md", stem)).collect();
        let stems_by_file: HashMap<String, String> = files.iter().cloned().zip(stems.iter().cloned()).collect();

        let links = Links::new(document, file_of);

        let mut anchors_by_file: HashMap<String, HashMap<String, AnchorTarget>> = HashMap::new();
        for (section, file) in sections.iter().zip(&files) {
            let mut map = HashMap::new();
            index_section_anchors(&section.blocks, &mut map);
            anchors_by_file.insert(file.clone(), map);
        }

        // Record which non-heading `^block-id` anchors are actually targeted by links
        let mut linked_blocks_by_file: HashMap<String, HashSet<String>> = HashMap::new();
        for (section, file) in sections.iter().zip(&files) {
            visit_inlines(&section.blocks, &mut |inline| {
                if let Inline::Link { href, .. } = inline {
                    let local = links.localize(href, file);
                    if !local.contains("://") && !local.starts_with("mailto:") {
                        if let Some((target, id)) = local.split_once('#') {
                            if !id.is_empty() {
                                let target_file = if target.is_empty() { file.as_str() } else { target };
                                let is_heading = anchors_by_file
                                    .get(target_file)
                                    .and_then(|m| m.get(id))
                                    .is_some_and(|t| matches!(t, AnchorTarget::Heading(_)));
                                if !is_heading {
                                    linked_blocks_by_file
                                        .entry(target_file.to_string())
                                        .or_default()
                                        .insert(clean_block_id(id));
                                }
                            }
                        }
                    }
                }
            });
        }

        let empty_set = HashSet::new();
        let book_title = document.details.title.trim();

        for (idx, (section, file)) in sections.iter().zip(&files).enumerate() {
            let order = (idx + 1) as u16;
            let title = if section.title.trim().is_empty() {
                stems[idx].as_str()
            } else {
                section.title.trim()
            };
            // A section that specifies no author or language is credited with the book's
            let own_or = |own: &String, books: &String| {
                if own.trim().is_empty() {
                    books.clone()
                } else {
                    own.clone()
                }
            };
            let credits = Attribution {
                author: own_or(&section.attribution.author, &document.details.author),
                language: own_or(&section.attribution.language, &document.details.lang_code),
                ..section.attribution.clone()
            };
            let mut note = Self::frontmatter(title, book_title, Some(order), &credits, None);
            note.push_str(&format!("\n# {}\n", escape_text(title)));

            if let Some(Missing { reason, .. }) = missing_page(document, section) {
                note.push_str(&format!(
                    "\n> [!warning] This page couldn't be read\n> {}\n",
                    escape_text(reason)
                ));
            }

            let writer = ObsidianWriter {
                current_file: file,
                links: &links,
                stems_by_file: &stems_by_file,
                anchors_by_file: &anchors_by_file,
                linked_block_ids: linked_blocks_by_file.get(file).unwrap_or(&empty_set),
            };
            let body = writer.blocks(&section.blocks);
            if !body.is_empty() {
                note.push_str(&format!("\n{}\n", body));
            }

            let mut nav = Vec::new();
            if let Some(prev) = idx.checked_sub(1) {
                let prev_title = if sections[prev].title.trim().is_empty() {
                    stems[prev].as_str()
                } else {
                    sections[prev].title.trim()
                };
                nav.push(wikilink(Some(&stems[prev]), None, &format!("← {}", prev_title)));
            }
            nav.push(wikilink(Some(INDEX_STEM), None, "Contents"));
            if let Some(next_sec) = sections.get(idx + 1) {
                let next_title = if next_sec.title.trim().is_empty() {
                    stems[idx + 1].as_str()
                } else {
                    next_sec.title.trim()
                };
                nav.push(wikilink(Some(&stems[idx + 1]), None, &format!("{} →", next_title)));
            }
            note.push_str(&format!("\n---\n\n{}\n", nav.join(" · ")));
            output.write(file, note.as_bytes())?;
        }

        output.write(INDEX_FILE, Self::index_note(document, &stems).as_bytes())?;
        for asset in &document.assets {
            output.write(&asset.path, &asset.data)?;
        }

        Ok(Rendering::at(output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::contract::Memory;
    use rknit_api::ir::{Asset, Details, MimeType};

    #[test]
    fn obsidian_vault_writes_frontmatter_wikilinks_heading_and_block_refs_and_image_embeds() {
        let doc = Document {
            details: Details {
                title: "Tally Guide".to_string(),
                author: "Ahmed".to_string(),
                lang_code: "en".to_string(),
                ..Default::default()
            },
            sections: vec![
                Section {
                    title: "What Is a Tally?".to_string(),
                    attribution: Attribution {
                        source: "https://handbook.example/one".to_string(),
                        published: "2026-12-01".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![
                        Block::paragraph(vec![
                            Inline::text("See "),
                            Inline::Link {
                                href: "https://handbook.example/two#borrow-rules".to_string(),
                                content: vec![Inline::text("the rules")],
                            },
                            Inline::text(" and "),
                            Inline::Link {
                                href: "https://handbook.example/two#note-box".to_string(),
                                content: vec![Inline::text("this note")],
                            },
                        ]),
                        Block::paragraph(vec![Inline::Image {
                            source: ImageSource::Asset {
                                path: "Images/diagram.png".to_string(),
                            },
                            alt: "Architecture overview".to_string(),
                        }]),
                    ],
                    sections: vec![],
                },
                Section {
                    title: "Borrowing".to_string(),
                    attribution: Attribution {
                        source: "https://handbook.example/two".to_string(),
                        ..Default::default()
                    },
                    blocks: vec![
                        Block {
                            id: Some("borrow-rules".to_string()),
                            anchors: vec![],
                            kind: BlockKind::Heading {
                                level: 2,
                                content: vec![Inline::text("The Borrow Rules")],
                            },
                        },
                        Block {
                            id: Some("note-box".to_string()),
                            anchors: vec![],
                            kind: BlockKind::Paragraph {
                                content: vec![Inline::text("Important detail.")],
                            },
                        },
                        Block::paragraph(vec![
                            Inline::text("#not-a-tag, then "),
                            Inline::Code { text: "a".to_string() },
                            Inline::Code {
                                text: "b|c".to_string(),
                            },
                            Inline::LineBreak,
                            Inline::text("> no quote, "),
                            Inline::Link {
                                href: "https://handbook.example/one".to_string(),
                                content: vec![Inline::text("see [1]")],
                            },
                        ]),
                    ],
                    sections: vec![],
                },
            ],
            assets: vec![Asset {
                path: "Images/diagram.png".to_string(),
                mime_type: MimeType::PNG,
                data: vec![1, 2, 3],
            }],
            ..Default::default()
        };

        let mut mem = Memory::default();
        let rendering = ObsidianVault.render(&doc, &(), &mut mem).unwrap();
        assert!(rendering.paths.is_empty(), "files in memory are stored at no path");

        let index = std::str::from_utf8(&mem.files["_Index.md"]).unwrap();
        assert!(index.contains("title: \"Tally Guide\""));
        assert!(index.contains("- [[01 What Is a Tally|What Is a Tally?]]"));
        assert!(index.contains("- [[02 Borrowing|Borrowing]]"));

        let first = std::str::from_utf8(&mem.files["01 What Is a Tally.md"]).unwrap();
        assert!(first.starts_with("---\ntitle: \"What Is a Tally?\"\nbook: \"Tally Guide\"\norder: 1\n"));
        assert!(
            first.contains("[[02 Borrowing#The Borrow Rules|the rules]]"),
            "{}",
            first
        );
        assert!(first.contains("[[02 Borrowing#^note-box|this note]]"), "{}", first);
        assert!(
            first.contains("![[Images/diagram.png|Architecture overview]]"),
            "{}",
            first
        );
        assert!(!first.contains("<a id="));

        let second = std::str::from_utf8(&mem.files["02 Borrowing.md"]).unwrap();
        assert!(second.contains("## The Borrow Rules"));
        assert!(second.contains("Important detail. ^note-box"), "{}", second);
        // A line of a paragraph is read as text, a code span directly after another does not form
        // one longer span, and a bracket does not end a link's alias
        assert!(
            second
                .contains("\n\\#not-a-tag, then `a`<code>b|c</code>\\\n\\> no quote, [[01 What Is a Tally|see  1]]\n"),
            "{}",
            second
        );
        assert!(mem.files.contains_key("Images/diagram.png"));
    }
}

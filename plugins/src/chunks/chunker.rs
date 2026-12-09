//! AST-aware, structure-preserving chunking over `rknit_api::ir::Document`.
//!
//! Walks `Section` hierarchies and `Block` trees directly rather than
//! flattening to raw text first:
//! - Tracks full heading breadcrumbs (`Book > Chapter > Sub-section > H2 > H3`)
//!   and never strands an orphan heading at the end of a chunk.
//! - Keeps tables, code listings, list items, and definition pairs whole when
//!   they fit `max_tokens`.
//! - Repeats table captions and header rows across split table chunks,
//!   preserves code language fences across split code blocks, and preserves
//!   ordered list numbering across split lists.
//! - Carries exact `source_url#anchor` citations, deterministic `chunk_id` and
//!   `content_hash` fields, and referenced `ChunkImage` metadata (`src` + `alt`).

use crate::chunks::tokenizer::Tokenizer;
use crate::markdown::Markdown;
use rknit_api::contract::{
    anchor_id, plain_text, safe_export_stem, visit_inlines, visit_inlines_mut, Error, Rendering, Result,
};
use rknit_api::ir::{Block, BlockKind, Cell, Definition, Document, ImageSource, Inline, Section};
use rknit_api::plugin::{CapabilitiesProvider, PluginMetadata, RendererPlugin, RendererPluginOutput};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Controls how a document is split and formatted into embedding chunks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChunkConfig {
    /// Maximum tokens allowed in a chunk (`markdown` and `text` both stay
    /// within this budget).
    pub max_tokens: usize,
    /// Target trailing token overlap carried into the next chunk within the
    /// same section (`0` disables overlap).
    pub overlap_tokens: usize,
    /// Prepend the active `Book > Section > Heading` breadcrumb line to each
    /// chunk's `markdown` and `text` (counted against `max_tokens`).
    pub prepend_heading_path: bool,
    /// Include non-empty image `alt` descriptions inside each chunk's `text`.
    pub include_image_alt: bool,
}

impl Default for ChunkConfig {
    fn default() -> ChunkConfig {
        ChunkConfig {
            max_tokens: 512,
            overlap_tokens: 64,
            prepend_heading_path: true,
            include_image_alt: true,
        }
    }
}

impl ChunkConfig {
    pub fn validate(&self) -> Result<()> {
        if self.max_tokens == 0 {
            return Err(Error::new("Chunk max_tokens must be at least 1"));
        }
        if self.overlap_tokens >= self.max_tokens {
            return Err(Error::new(format!(
                "Chunk overlap_tokens ({}) must be smaller than max_tokens ({})",
                self.overlap_tokens, self.max_tokens
            )));
        }
        Ok(())
    }
}

/// An image referenced inside a chunk, pairing its local asset path (or remote
/// URL) with its `alt` description.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkImage {
    pub src: String,
    pub alt: String,
}

/// One retrieval-ready passage produced from an `ir::Document`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    /// Stable identifier within the document (`<doc_key>-s<section>-c<index>`).
    pub chunk_id: String,
    /// 0-based index across the whole document.
    pub chunk_index: usize,
    /// 0-based index within this section.
    pub section_chunk_index: usize,
    /// 1-based position of the section among the document's sections in reading order
    /// (`rknit_api::contract::sections_in_order`).
    pub display_order: u16,
    pub book_title: String,
    pub book_author: String,
    pub section_title: String,
    pub by_line: String,
    pub published: String,
    pub lang: String,
    pub source_url: String,
    /// `source_url#anchor` when an anchor is active, else `source_url`.
    pub citation_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    /// Full ancestor breadcrumb: book title, section hierarchy, and active headings.
    pub heading_path: Vec<String>,
    /// Deterministic 64-bit FNV-1a hex digest of `markdown` for diff-only re-embedding.
    pub content_hash: String,
    /// Name of the `Tokenizer` used to size this chunk.
    pub tokenizer: String,
    /// Token count of `markdown` according to `tokenizer`.
    pub token_count: usize,
    /// Token count of `text` according to `tokenizer`.
    pub text_token_count: usize,
    /// Clean GFM Markdown (code fences with language, `$tex$` math, tables, links).
    pub markdown: String,
    /// Clean plain text (formulas as plain text, image `alt` descriptions when enabled).
    pub text: String,
    /// Images appearing in this chunk, in reading order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ChunkImage>,
}

/// Renders a `Document` as a `.jsonl` stream of `Chunk` records.
pub struct Chunks<'a> {
    pub config: ChunkConfig,
    pub tokenizer: &'a dyn Tokenizer,
}

impl<'a> Chunks<'a> {
    pub fn new(config: ChunkConfig, tokenizer: &'a dyn Tokenizer) -> Chunks<'a> {
        Chunks { config, tokenizer }
    }
}

impl RendererPlugin for Chunks<'_> {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "chunks".to_string(),
            name: "Embedding Chunks (.chunks.jsonl)".to_string(),
            description: "AST-aware token-budgeted passages with citations and image descriptions".to_string(),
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
        let chunks = chunk_document(document, &self.config, self.tokenizer)?;
        let mut lines = String::new();
        for chunk in &chunks {
            let line = serde_json::to_string(chunk)
                .map_err(|e| Error::new(format!("Failed to serialize chunk record: {}", e)))?;
            lines.push_str(&line);
            lines.push('\n');
        }
        output.write(
            &format!("{}.chunks.jsonl", safe_export_stem(&document.details.title)),
            lines.as_bytes(),
        )?;
        Ok(Rendering::at(output))
    }
}

/// Splits `document` into `Chunk`s using `config` and `tokenizer`.
pub fn chunk_document(document: &Document, config: &ChunkConfig, tokenizer: &dyn Tokenizer) -> Result<Vec<Chunk>> {
    config.validate()?;
    let doc_key = document_key(document);
    let mut out = Vec::new();
    let mut display_order = 1u16;
    let mut initial_ancestors = Vec::new();
    if !document.details.title.trim().is_empty() {
        initial_ancestors.push(document.details.title.trim().to_string());
    }
    walk_sections(
        document,
        &document.sections,
        &initial_ancestors,
        &doc_key,
        config,
        tokenizer,
        &mut display_order,
        &mut out,
    );
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn walk_sections(
    document: &Document,
    sections: &[Section],
    ancestors: &[String],
    doc_key: &str,
    config: &ChunkConfig,
    tokenizer: &dyn Tokenizer,
    display_order: &mut u16,
    out: &mut Vec<Chunk>,
) {
    for section in sections {
        let order = *display_order;
        *display_order += 1;

        let mut section_path = ancestors.to_vec();
        let clean_title = section.title.trim();
        if !clean_title.is_empty()
            && section_path
                .last()
                .is_none_or(|last| !last.eq_ignore_ascii_case(clean_title))
        {
            section_path.push(clean_title.to_string());
        }

        // A section with no content of its own (a part's title, a page that failed to download)
        // produces no chunk
        if !section.blocks.is_empty() {
            chunk_section(document, section, order, &section_path, doc_key, config, tokenizer, out);
        }

        walk_sections(
            document,
            &section.sections,
            &section_path,
            doc_key,
            config,
            tokenizer,
            display_order,
            out,
        );
    }
}

/// An indivisible or pre-split content piece ready to be packed into chunks.
#[derive(Clone, Debug)]
struct Unit {
    markdown: String,
    text: String,
    heading_path: Vec<String>,
    anchor: Option<String>,
    images: Vec<ChunkImage>,
}

impl Unit {
    fn is_empty(&self) -> bool {
        self.markdown.trim().is_empty() && self.text.trim().is_empty()
    }
}

#[allow(clippy::too_many_arguments)]
fn chunk_section(
    document: &Document,
    section: &Section,
    display_order: u16,
    section_path: &[String],
    doc_key: &str,
    config: &ChunkConfig,
    tokenizer: &dyn Tokenizer,
    out: &mut Vec<Chunk>,
) {
    let mut heading_stack: Vec<(u8, String)> = Vec::new();
    let mut active_anchor: Option<String> = None;
    let mut pending_headings: Vec<(Block, Option<String>)> = Vec::new();
    let mut units: Vec<Unit> = Vec::new();

    for block in &section.blocks {
        if let Some(found) = first_anchor_of_block(block) {
            active_anchor = Some(found);
        }
        if let BlockKind::Heading { level, content } = &block.kind {
            let heading_text = inlines_plain(content, config.include_image_alt);
            let trimmed = heading_text.trim();
            while heading_stack.last().is_some_and(|(l, _)| *l >= *level) {
                heading_stack.pop();
            }
            if !trimmed.is_empty()
                && section_path
                    .last()
                    .is_none_or(|last| !last.eq_ignore_ascii_case(trimmed))
            {
                heading_stack.push((*level, trimmed.to_string()));
            }
            pending_headings.push((block.clone(), active_anchor.clone()));
            continue;
        }

        if matches!(block.kind, BlockKind::Rule) {
            continue;
        }

        let path = build_path(section_path, &heading_stack);
        let prefix_budget = header_budget(&path, config, tokenizer);
        let content_budget = config.max_tokens.saturating_sub(prefix_budget).max(1);

        if !pending_headings.is_empty() {
            let heading_blocks: Vec<Block> = pending_headings.iter().map(|(b, _)| b.clone()).collect();
            let heading_anchor = pending_headings
                .iter()
                .find_map(|(_, a)| a.clone())
                .or_else(|| active_anchor.clone());
            pending_headings.clear();

            // Try keeping the heading(s) and the entire following block together
            let mut combined = heading_blocks.clone();
            combined.push(block.clone());
            let whole = render_blocks_unit(&combined, &path, heading_anchor.clone(), config.include_image_alt);
            if !whole.is_empty() && unit_tokens(&whole, tokenizer) <= content_budget {
                units.push(whole);
                continue;
            }

            // Otherwise decompose the block and glue the heading(s) onto its first sub-unit
            let heading_unit =
                render_blocks_unit(&heading_blocks, &path, heading_anchor.clone(), config.include_image_alt);
            let head_cost = unit_tokens(&heading_unit, tokenizer);
            let first_budget = content_budget.saturating_sub(head_cost + 1).max(1);
            let mut sub_units = decompose_block(
                block,
                &path,
                active_anchor.clone(),
                content_budget,
                config.include_image_alt,
                tokenizer,
            );
            if let Some(first) = sub_units.first() {
                let merged = merge_two_units(&heading_unit, first);
                if unit_tokens(&merged, tokenizer) <= content_budget {
                    sub_units[0] = merged;
                } else {
                    // Re-split the block with room for the heading in its first sub-unit
                    let tighter = decompose_block(
                        block,
                        &path,
                        active_anchor.clone(),
                        first_budget,
                        config.include_image_alt,
                        tokenizer,
                    );
                    let mut rebuilt = Vec::new();
                    let mut iter = tighter.into_iter();
                    if let Some(first_tight) = iter.next() {
                        let merged_tight = merge_two_units(&heading_unit, &first_tight);
                        if unit_tokens(&merged_tight, tokenizer) <= content_budget {
                            rebuilt.push(merged_tight);
                        } else {
                            rebuilt.extend(enforce_unit_budget(heading_unit, content_budget, tokenizer));
                            rebuilt.push(first_tight);
                        }
                    } else {
                        rebuilt.extend(enforce_unit_budget(heading_unit, content_budget, tokenizer));
                    }
                    rebuilt.extend(iter);
                    sub_units = rebuilt;
                }
            } else if !heading_unit.is_empty() {
                sub_units.extend(enforce_unit_budget(heading_unit, content_budget, tokenizer));
            }
            units.extend(sub_units);
        } else {
            let sub_units = decompose_block(
                block,
                &path,
                active_anchor.clone(),
                content_budget,
                config.include_image_alt,
                tokenizer,
            );
            units.extend(sub_units);
        }
    }

    // Flush any trailing heading at the very end of a section
    if !pending_headings.is_empty() {
        let path = build_path(section_path, &heading_stack);
        let anchor = pending_headings.iter().find_map(|(_, a)| a.clone()).or(active_anchor);
        let prefix_budget = header_budget(&path, config, tokenizer);
        let content_budget = config.max_tokens.saturating_sub(prefix_budget).max(1);
        let blocks: Vec<Block> = pending_headings.into_iter().map(|(b, _)| b).collect();
        let trailing = render_blocks_unit(&blocks, &path, anchor, config.include_image_alt);
        if !trailing.is_empty() {
            units.extend(enforce_unit_budget(trailing, content_budget, tokenizer));
        }
    }

    if units.is_empty() {
        return;
    }

    pack_section_units(
        document,
        section,
        display_order,
        doc_key,
        &units,
        config,
        tokenizer,
        out,
    );
}

#[allow(clippy::too_many_arguments)]
fn pack_section_units(
    document: &Document,
    section: &Section,
    display_order: u16,
    doc_key: &str,
    units: &[Unit],
    config: &ChunkConfig,
    tokenizer: &dyn Tokenizer,
    out: &mut Vec<Chunk>,
) {
    let lang = if !section.attribution.language.is_empty() {
        section.attribution.language.clone()
    } else {
        document.details.lang_code.clone()
    };
    let by_line = if !section.attribution.author.is_empty() {
        section.attribution.author.clone()
    } else {
        document.details.author.clone()
    };

    let mut cursor = 0usize;
    let mut section_chunk_index = 0usize;

    while cursor < units.len() {
        let primary_path = &units[cursor].heading_path;
        let prefix = formatted_header(primary_path, config, tokenizer);

        // Determine overlap prefix units from before `cursor` (within the same section)
        let mut window: Vec<(bool, Unit)> = Vec::new();
        if cursor > 0 && config.overlap_tokens > 0 {
            let mut overlap_selected: Vec<Unit> = Vec::new();
            let mut back = cursor;
            while back > 0 {
                let candidate = &units[back - 1];
                let mut probe = vec![candidate.clone()];
                probe.extend(overlap_selected.iter().cloned());
                let (md, txt) = assemble_payload(&prefix, &probe);
                let overlap_cost = tokenizer
                    .count(&md)
                    .max(tokenizer.count(&txt))
                    .saturating_sub(prefix.as_deref().map_or(0, |p| tokenizer.count(p)));
                // Ensure overlap fits `overlap_tokens` AND still leaves room for `units[cursor]`
                let mut with_next = probe.clone();
                with_next.push(units[cursor].clone());
                let (next_md, next_txt) = assemble_payload(&prefix, &with_next);
                if overlap_cost <= config.overlap_tokens
                    && tokenizer.count(&next_md).max(tokenizer.count(&next_txt)) <= config.max_tokens
                {
                    overlap_selected = probe;
                    back -= 1;
                } else {
                    break;
                }
            }

            // If even the immediately preceding unit alone was larger than `overlap_tokens`,
            // take a trailing sentence/token tail from it when room permits.
            if overlap_selected.is_empty() {
                if let Some(tail_unit) = trailing_overlap_slice(&units[cursor - 1], config.overlap_tokens, tokenizer) {
                    let probe = vec![tail_unit.clone(), units[cursor].clone()];
                    let (next_md, next_txt) = assemble_payload(&prefix, &probe);
                    if tokenizer.count(&next_md).max(tokenizer.count(&next_txt)) <= config.max_tokens {
                        overlap_selected.push(tail_unit);
                    }
                }
            }

            for u in overlap_selected {
                window.push((true, u));
            }
        }

        // Always consume at least `units[cursor]` so forward progress is guaranteed
        window.push((false, units[cursor].clone()));
        let mut next_cursor = cursor + 1;

        while next_cursor < units.len() {
            let candidate = &units[next_cursor];
            let mut probe_units: Vec<Unit> = window.iter().map(|(_, u)| u.clone()).collect();
            probe_units.push(candidate.clone());
            let (md, txt) = assemble_payload(&prefix, &probe_units);
            if tokenizer.count(&md).max(tokenizer.count(&txt)) <= config.max_tokens {
                window.push((false, candidate.clone()));
                next_cursor += 1;
            } else {
                break;
            }
        }

        let plain_units: Vec<Unit> = window.iter().map(|(_, u)| u.clone()).collect();
        let (mut markdown, mut text) = assemble_payload(&prefix, &plain_units);
        // Final safety clamp if joining delimiters pushed a boundary unit 1 token over `max_tokens`
        if tokenizer.count(&markdown) > config.max_tokens {
            let end = tokenizer.prefix_within(&markdown, config.max_tokens);
            markdown.truncate(end);
            markdown = markdown.trim_end().to_string();
        }
        if tokenizer.count(&text) > config.max_tokens {
            let end = tokenizer.prefix_within(&text, config.max_tokens);
            text.truncate(end);
            text = text.trim_end().to_string();
        }

        let anchor = window
            .iter()
            .filter(|(is_overlap, _)| !*is_overlap)
            .find_map(|(_, u)| u.anchor.clone())
            .or_else(|| window.iter().find_map(|(_, u)| u.anchor.clone()));

        let mut seen_images = HashSet::new();
        let mut images = Vec::new();
        for (_, u) in &window {
            for img in &u.images {
                if seen_images.insert((img.src.clone(), img.alt.clone())) {
                    images.push(img.clone());
                }
            }
        }

        let source_url = section.attribution.source.clone();
        let citation_url = make_citation_url(&source_url, anchor.as_deref());
        let token_count = tokenizer.count(&markdown);
        let text_token_count = tokenizer.count(&text);
        let content_hash = fnv1a_hex(markdown.as_bytes());
        let chunk_index = out.len();
        let chunk_id = format!("{}-s{:03}-c{:03}", doc_key, display_order, section_chunk_index);

        out.push(Chunk {
            chunk_id,
            chunk_index,
            section_chunk_index,
            display_order,
            book_title: document.details.title.clone(),
            book_author: document.details.author.clone(),
            section_title: section.title.clone(),
            by_line: by_line.clone(),
            published: section.attribution.published.clone(),
            lang: lang.clone(),
            source_url,
            citation_url,
            anchor,
            heading_path: primary_path.clone(),
            content_hash,
            tokenizer: tokenizer.name().to_string(),
            token_count,
            text_token_count,
            markdown,
            text,
            images,
        });

        section_chunk_index += 1;
        cursor = next_cursor;
    }
}

fn trailing_overlap_slice(unit: &Unit, overlap_tokens: usize, tokenizer: &dyn Tokenizer) -> Option<Unit> {
    // A raw suffix of fenced code or a GFM table, wherever it is in the unit (after a heading,
    // inside a quote), would carry a lone closing fence or headerless rows into the next chunk
    let holds_fence_or_table = unit.markdown.lines().any(|line| {
        let line = line.trim_start_matches(|c: char| c == '>' || c.is_whitespace());
        line.starts_with("```") || line.starts_with('|')
    });
    if holds_fence_or_table {
        return None;
    }
    let start_txt = tokenizer.suffix_within(&unit.text, overlap_tokens);
    let tail_txt = snap_to_word_start(&unit.text, start_txt).trim();
    let start_md = tokenizer.suffix_within(&unit.markdown, overlap_tokens);
    let tail_md = snap_to_word_start(&unit.markdown, start_md).trim();
    if tail_txt.is_empty() || tail_md.is_empty() {
        return None;
    }
    Some(Unit {
        markdown: tail_md.to_string(),
        text: tail_txt.to_string(),
        heading_path: unit.heading_path.clone(),
        anchor: unit.anchor.clone(),
        images: vec![],
    })
}

fn snap_to_word_start(text: &str, start: usize) -> &str {
    if start == 0 || start >= text.len() {
        return &text[start.min(text.len())..];
    }
    let prev = text[..start].chars().next_back();
    if prev.is_some_and(char::is_whitespace) {
        return &text[start..];
    }
    if let Some(ws) = text[start..].find(char::is_whitespace) {
        let next = start + ws;
        if next < text.len() {
            return text[next..].trim_start();
        }
    }
    &text[start..]
}

fn assemble_payload(prefix: &Option<String>, units: &[Unit]) -> (String, String) {
    let body_md = units
        .iter()
        .map(|u| u.markdown.as_str())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let body_txt = units
        .iter()
        .map(|u| u.text.as_str())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    match prefix {
        Some(p) if !p.is_empty() => (
            if body_md.is_empty() {
                p.trim_end().to_string()
            } else {
                format!("{}{}", p, body_md)
            },
            if body_txt.is_empty() {
                p.trim_end().to_string()
            } else {
                format!("{}{}", p, body_txt)
            },
        ),
        _ => (body_md, body_txt),
    }
}

/// Computes the formatted breadcrumb header (`"Book > Chapter > Heading\n\n"`),
/// capping its cost at `max_tokens / 3` so small `max_tokens` budgets still
/// leave at least two-thirds of the chunk for actual content.
fn formatted_header(heading_path: &[String], config: &ChunkConfig, tokenizer: &dyn Tokenizer) -> Option<String> {
    if !config.prepend_heading_path || heading_path.is_empty() {
        return None;
    }
    let max_header_tokens = config.max_tokens / 3;
    if max_header_tokens == 0 {
        return None;
    }
    // Try full path first; if too long for a small `max_tokens`, keep deepest suffix segments
    for start in 0..heading_path.len() {
        let candidate = format!("{}\n\n", heading_path[start..].join(" > "));
        if tokenizer.count(&candidate) <= max_header_tokens {
            return Some(candidate);
        }
    }
    None
}

fn header_budget(heading_path: &[String], config: &ChunkConfig, tokenizer: &dyn Tokenizer) -> usize {
    formatted_header(heading_path, config, tokenizer).map_or(0, |h| tokenizer.count(&h) + 1)
}

fn build_path(section_path: &[String], heading_stack: &[(u8, String)]) -> Vec<String> {
    let mut out = section_path.to_vec();
    for (_, title) in heading_stack {
        if out.last().is_none_or(|last| !last.eq_ignore_ascii_case(title)) {
            out.push(title.clone());
        }
    }
    out
}

fn unit_tokens(unit: &Unit, tokenizer: &dyn Tokenizer) -> usize {
    tokenizer.count(&unit.markdown).max(tokenizer.count(&unit.text))
}

fn merge_two_units(first: &Unit, second: &Unit) -> Unit {
    let mut images = first.images.clone();
    for img in &second.images {
        if !images.contains(img) {
            images.push(img.clone());
        }
    }
    Unit {
        markdown: match (first.markdown.is_empty(), second.markdown.is_empty()) {
            (true, _) => second.markdown.clone(),
            (_, true) => first.markdown.clone(),
            _ => format!("{}\n\n{}", first.markdown, second.markdown),
        },
        text: match (first.text.is_empty(), second.text.is_empty()) {
            (true, _) => second.text.clone(),
            (_, true) => first.text.clone(),
            _ => format!("{}\n\n{}", first.text, second.text),
        },
        heading_path: second.heading_path.clone(),
        anchor: first.anchor.clone().or_else(|| second.anchor.clone()),
        images,
    }
}

/// Decomposes a single `Block` into `Unit`s that each fit within `budget` tokens,
/// preserving tables, code fences, list numbering, definitions, quotes, and inline spans.
fn decompose_block(
    block: &Block,
    heading_path: &[String],
    anchor: Option<String>,
    budget: usize,
    include_image_alt: bool,
    tokenizer: &dyn Tokenizer,
) -> Vec<Unit> {
    let budget = budget.max(1);
    let whole = render_blocks_unit(
        std::slice::from_ref(block),
        heading_path,
        anchor.clone(),
        include_image_alt,
    );
    if whole.is_empty() {
        return vec![];
    }
    if unit_tokens(&whole, tokenizer) <= budget {
        return vec![whole];
    }

    match &block.kind {
        BlockKind::Table { caption, rows } => decompose_table(
            caption,
            rows,
            heading_path,
            anchor,
            budget,
            include_image_alt,
            tokenizer,
        ),
        BlockKind::Code { language, text } => decompose_code(language, text, heading_path, anchor, budget, tokenizer),
        BlockKind::List { ordered, start, items } => decompose_list(
            *ordered,
            *start,
            items,
            heading_path,
            anchor,
            budget,
            include_image_alt,
            tokenizer,
        ),
        BlockKind::Definitions { entries } => {
            decompose_definitions(entries, heading_path, anchor, budget, include_image_alt, tokenizer)
        }
        BlockKind::Quote { blocks } => {
            decompose_quote(blocks, heading_path, anchor, budget, include_image_alt, tokenizer)
        }
        BlockKind::Paragraph { content } | BlockKind::Heading { content, .. } => {
            decompose_inlines(content, heading_path, anchor, budget, include_image_alt, tokenizer)
        }
        BlockKind::Rule => vec![],
    }
}

fn decompose_table(
    caption: &[Inline],
    rows: &[Vec<Cell>],
    heading_path: &[String],
    anchor: Option<String>,
    budget: usize,
    include_image_alt: bool,
    tokenizer: &dyn Tokenizer,
) -> Vec<Unit> {
    if rows.is_empty() {
        return decompose_inlines(caption, heading_path, anchor, budget, include_image_alt, tokenizer);
    }
    let header_row = &rows[0];
    let header_only = Block::new(BlockKind::Table {
        caption: caption.to_vec(),
        rows: vec![header_row.clone()],
    });
    let header_unit = render_blocks_unit(&[header_only], heading_path, anchor.clone(), include_image_alt);

    // If only 1 row or header alone exceeds budget, linearize rows with column names
    if rows.len() == 1 || unit_tokens(&header_unit, tokenizer) >= budget {
        return linearize_oversized_table(
            caption,
            rows,
            heading_path,
            anchor,
            budget,
            include_image_alt,
            tokenizer,
        );
    }

    let mut out = Vec::new();
    let mut i = 1usize;
    while i < rows.len() {
        let mut batch = vec![header_row.clone()];
        let mut j = i;
        while j < rows.len() {
            let mut probe = batch.clone();
            probe.push(rows[j].clone());
            let table_block = Block::new(BlockKind::Table {
                caption: caption.to_vec(),
                rows: probe.clone(),
            });
            let unit = render_blocks_unit(&[table_block], heading_path, anchor.clone(), include_image_alt);
            if unit_tokens(&unit, tokenizer) <= budget {
                batch = probe;
                j += 1;
            } else {
                break;
            }
        }
        if j > i {
            let table_block = Block::new(BlockKind::Table {
                caption: caption.to_vec(),
                rows: batch,
            });
            out.push(render_blocks_unit(
                &[table_block],
                heading_path,
                anchor.clone(),
                include_image_alt,
            ));
            i = j;
        } else {
            // Single row + header exceeded `budget`: linearize just this row with column headers
            out.extend(linearize_oversized_table(
                caption,
                &[header_row.clone(), rows[i].clone()],
                heading_path,
                anchor.clone(),
                budget,
                include_image_alt,
                tokenizer,
            ));
            i += 1;
        }
    }
    out
}

fn linearize_oversized_table(
    caption: &[Inline],
    rows: &[Vec<Cell>],
    heading_path: &[String],
    anchor: Option<String>,
    budget: usize,
    include_image_alt: bool,
    tokenizer: &dyn Tokenizer,
) -> Vec<Unit> {
    let headers: Vec<String> = rows
        .first()
        .map(|r| r.iter().map(|c| inlines_plain(&c.content, include_image_alt)).collect())
        .unwrap_or_default();
    let caption_txt = inlines_plain(caption, include_image_alt);
    let body_rows = if rows.len() > 1 { &rows[1..] } else { rows };
    let mut lines = Vec::new();
    if !caption_txt.trim().is_empty() {
        lines.push(caption_txt);
    }
    for row in body_rows {
        let pairs: Vec<String> = row
            .iter()
            .enumerate()
            .map(|(idx, cell)| {
                let val = inlines_plain(&cell.content, include_image_alt);
                match headers.get(idx).map(|h| h.trim()).filter(|h| !h.is_empty()) {
                    Some(h) if rows.len() > 1 => format!("{}: {}", h, val),
                    _ => val,
                }
            })
            .filter(|s| !s.trim().is_empty())
            .collect();
        if !pairs.is_empty() {
            lines.push(pairs.join(" | "));
        }
    }
    let joined = lines.join("\n");
    let mut images = Vec::new();
    for row in body_rows {
        for cell in row {
            collect_inline_images(&cell.content, &mut images);
        }
    }
    enforce_unit_budget(
        Unit {
            markdown: joined.clone(),
            text: joined,
            heading_path: heading_path.to_vec(),
            anchor,
            images,
        },
        budget,
        tokenizer,
    )
}

fn decompose_code(
    language: &str,
    text: &str,
    heading_path: &[String],
    anchor: Option<String>,
    budget: usize,
    tokenizer: &dyn Tokenizer,
) -> Vec<Unit> {
    let clean = text.trim_matches('\n');
    if clean.is_empty() {
        return vec![];
    }
    let mut fence = String::from("```");
    while clean.contains(fence.as_str()) {
        fence.push('`');
    }
    let wrap = |slice: &str| Unit {
        markdown: format!("{}{}\n{}\n{}", fence, language, slice, fence),
        text: slice.to_string(),
        heading_path: heading_path.to_vec(),
        anchor: anchor.clone(),
        images: vec![],
    };

    let empty_fence_cost = tokenizer.count(&format!("{}{}\n\n{}", fence, language, fence));
    if empty_fence_cost >= budget {
        // Tiny artificial budget where even ```lang\n``` doesn't fit: slice raw code lines
        return split_plain_string(clean, budget, tokenizer)
            .into_iter()
            .map(|s| Unit {
                markdown: s.clone(),
                text: s,
                heading_path: heading_path.to_vec(),
                anchor: anchor.clone(),
                images: vec![],
            })
            .collect();
    }

    // Each line is kept whole, or split into parts when it alone exceeds `budget`
    let mut atomic_lines: Vec<String> = Vec::new();
    for line in clean.split('\n') {
        let probed = wrap(line);
        if unit_tokens(&probed, tokenizer) <= budget {
            atomic_lines.push(line.to_string());
        } else {
            let inner_budget = budget.saturating_sub(empty_fence_cost + 1).max(1);
            for part in split_plain_string(line, inner_budget, tokenizer) {
                atomic_lines.push(part);
            }
        }
    }

    // Prefer breaking at blank lines when packing lines into fenced blocks
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < atomic_lines.len() {
        let mut j = i + 1;
        let mut last_blank_break = None;
        while j <= atomic_lines.len() {
            let candidate_slice = atomic_lines[i..j].join("\n");
            if unit_tokens(&wrap(&candidate_slice), tokenizer) <= budget {
                if atomic_lines[j - 1].trim().is_empty() && j - 1 > i {
                    last_blank_break = Some(j - 1);
                }
                j += 1;
            } else {
                break;
            }
        }
        let accepted_end = (j - 1).max(i + 1);
        let end = if accepted_end < atomic_lines.len() {
            last_blank_break.unwrap_or(accepted_end)
        } else {
            accepted_end
        };
        let slice = atomic_lines[i..end].join("\n");
        let trimmed = slice.trim_matches('\n');
        if !trimmed.is_empty() {
            out.extend(enforce_unit_budget(wrap(trimmed), budget, tokenizer));
        }
        i = end;
        while i < atomic_lines.len() && atomic_lines[i].trim().is_empty() {
            i += 1;
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn decompose_list(
    ordered: bool,
    start: u32,
    items: &[Vec<Block>],
    heading_path: &[String],
    anchor: Option<String>,
    budget: usize,
    include_image_alt: bool,
    tokenizer: &dyn Tokenizer,
) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < items.len() {
        let mut j = i + 1;
        let mut fits = 0usize;
        while j <= items.len() {
            let sub_list = Block::new(BlockKind::List {
                ordered,
                start: start.saturating_add(i as u32),
                items: items[i..j].to_vec(),
            });
            let unit = render_blocks_unit(&[sub_list], heading_path, anchor.clone(), include_image_alt);
            if unit_tokens(&unit, tokenizer) <= budget {
                fits = j;
                j += 1;
            } else {
                break;
            }
        }
        if fits > i {
            let sub_list = Block::new(BlockKind::List {
                ordered,
                start: start.saturating_add(i as u32),
                items: items[i..fits].to_vec(),
            });
            out.push(render_blocks_unit(
                &[sub_list],
                heading_path,
                anchor.clone(),
                include_image_alt,
            ));
            i = fits;
        } else {
            // Single list item exceeds `budget`: decompose its inner blocks
            let item_anchor = items[i]
                .iter()
                .find_map(first_anchor_of_block)
                .or_else(|| anchor.clone());
            let marker = if ordered {
                format!("{}. ", start as u64 + i as u64)
            } else {
                "- ".to_string()
            };
            let marker_cost = tokenizer.count(&marker) + 1;
            let inner_budget = budget.saturating_sub(marker_cost).max(1);
            let mut item_units = Vec::new();
            for inner_block in &items[i] {
                item_units.extend(decompose_block(
                    inner_block,
                    heading_path,
                    item_anchor.clone(),
                    inner_budget,
                    include_image_alt,
                    tokenizer,
                ));
            }
            if let Some(first) = item_units.first_mut() {
                if !first.markdown.starts_with("```") && !first.markdown.starts_with('|') {
                    first.markdown = format!("{}{}", marker, first.markdown);
                }
            }
            for u in item_units {
                out.extend(enforce_unit_budget(u, budget, tokenizer));
            }
            i += 1;
        }
    }
    out
}

fn decompose_definitions(
    entries: &[Definition],
    heading_path: &[String],
    anchor: Option<String>,
    budget: usize,
    include_image_alt: bool,
    tokenizer: &dyn Tokenizer,
) -> Vec<Unit> {
    // Group runs of Term(s) with their following Description(s)
    let mut groups: Vec<Vec<Definition>> = Vec::new();
    for entry in entries {
        match entry {
            Definition::Term { .. } => {
                if groups
                    .last()
                    .is_some_and(|g| g.iter().all(|e| matches!(e, Definition::Term { .. })))
                {
                    groups.last_mut().unwrap().push(entry.clone());
                } else {
                    groups.push(vec![entry.clone()]);
                }
            }
            Definition::Description { .. } => {
                if let Some(last) = groups.last_mut() {
                    last.push(entry.clone());
                } else {
                    groups.push(vec![entry.clone()]);
                }
            }
        }
    }

    let mut out = Vec::new();
    let mut i = 0usize;
    while i < groups.len() {
        let mut j = i + 1;
        let mut fits = 0usize;
        while j <= groups.len() {
            let flat: Vec<Definition> = groups[i..j].iter().flatten().cloned().collect();
            let dl = Block::new(BlockKind::Definitions { entries: flat });
            let unit = render_blocks_unit(&[dl], heading_path, anchor.clone(), include_image_alt);
            if unit_tokens(&unit, tokenizer) <= budget {
                fits = j;
                j += 1;
            } else {
                break;
            }
        }
        if fits > i {
            let flat: Vec<Definition> = groups[i..fits].iter().flatten().cloned().collect();
            let dl = Block::new(BlockKind::Definitions { entries: flat });
            out.push(render_blocks_unit(
                &[dl],
                heading_path,
                anchor.clone(),
                include_image_alt,
            ));
            i = fits;
        } else {
            // Decompose oversized single term+description group
            let mut pending_term: Option<Unit> = None;
            for entry in &groups[i] {
                match entry {
                    Definition::Term { content } => {
                        let term_block = Block::new(BlockKind::Definitions {
                            entries: vec![Definition::Term {
                                content: content.clone(),
                            }],
                        });
                        let u = render_blocks_unit(&[term_block], heading_path, anchor.clone(), include_image_alt);
                        pending_term = Some(match pending_term {
                            Some(prev) => merge_two_units(&prev, &u),
                            None => u,
                        });
                    }
                    Definition::Description { blocks } => {
                        for b in blocks {
                            let subs =
                                decompose_block(b, heading_path, anchor.clone(), budget, include_image_alt, tokenizer);
                            for sub in subs {
                                if let Some(term) = pending_term.take() {
                                    let merged = merge_two_units(&term, &sub);
                                    if unit_tokens(&merged, tokenizer) <= budget {
                                        out.push(merged);
                                    } else {
                                        out.extend(enforce_unit_budget(term, budget, tokenizer));
                                        out.extend(enforce_unit_budget(sub, budget, tokenizer));
                                    }
                                } else {
                                    out.extend(enforce_unit_budget(sub, budget, tokenizer));
                                }
                            }
                        }
                    }
                }
            }
            if let Some(term) = pending_term {
                out.extend(enforce_unit_budget(term, budget, tokenizer));
            }
            i += 1;
        }
    }
    out
}

fn decompose_quote(
    blocks: &[Block],
    heading_path: &[String],
    anchor: Option<String>,
    budget: usize,
    include_image_alt: bool,
    tokenizer: &dyn Tokenizer,
) -> Vec<Unit> {
    let quote_budget = (budget * 4 / 5).max(1);
    let mut out = Vec::new();
    for inner in blocks {
        let inner_anchor = first_anchor_of_block(inner).or_else(|| anchor.clone());
        let subs = decompose_block(
            inner,
            heading_path,
            inner_anchor,
            quote_budget,
            include_image_alt,
            tokenizer,
        );
        for mut sub in subs {
            sub.markdown = sub
                .markdown
                .lines()
                .map(|line| {
                    if line.is_empty() {
                        ">".to_string()
                    } else {
                        format!("> {}", line)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            out.extend(enforce_unit_budget(sub, budget, tokenizer));
        }
    }
    out
}

/// Splits an oversized inline sequence (`Paragraph` / `Heading`) while keeping
/// inline formulas (`$tex$`), code spans, links, and images atomic whenever they fit.
fn decompose_inlines(
    content: &[Inline],
    heading_path: &[String],
    anchor: Option<String>,
    budget: usize,
    include_image_alt: bool,
    tokenizer: &dyn Tokenizer,
) -> Vec<Unit> {
    let atoms = inline_atoms(content, include_image_alt);
    let mut out = Vec::new();
    let mut cur_md = String::new();
    let mut cur_txt = String::new();
    let mut cur_imgs: Vec<ChunkImage> = Vec::new();
    let mut cur_anchor = anchor.clone();

    let flush =
        |md: &mut String, txt: &mut String, imgs: &mut Vec<ChunkImage>, anc: &Option<String>, out: &mut Vec<Unit>| {
            let clean_md = md.trim().to_string();
            let clean_txt = txt.trim().to_string();
            md.clear();
            txt.clear();
            let taken_imgs = std::mem::take(imgs);
            if !clean_md.is_empty() || !clean_txt.is_empty() {
                out.push(Unit {
                    markdown: clean_md,
                    text: clean_txt,
                    heading_path: heading_path.to_vec(),
                    anchor: anc.clone(),
                    images: taken_imgs,
                });
            }
        };

    for atom in atoms {
        if let Some(a) = &atom.anchor {
            cur_anchor = Some(a.clone());
        }
        if atom.md.is_empty() && atom.txt.is_empty() {
            continue;
        }
        let candidate_md = format!("{}{}", cur_md, atom.md);
        let candidate_txt = format!("{}{}", cur_txt, atom.txt);
        if tokenizer
            .count(candidate_md.trim())
            .max(tokenizer.count(candidate_txt.trim()))
            <= budget
        {
            cur_md = candidate_md;
            cur_txt = candidate_txt;
            for img in atom.images {
                if !cur_imgs.contains(&img) {
                    cur_imgs.push(img);
                }
            }
        } else {
            flush(&mut cur_md, &mut cur_txt, &mut cur_imgs, &cur_anchor, &mut out);
            if tokenizer.count(atom.md.trim()).max(tokenizer.count(atom.txt.trim())) <= budget {
                cur_md = atom.md;
                cur_txt = atom.txt;
                cur_imgs = atom.images;
            } else {
                // Single atom exceeds `budget` (e.g. giant run-on sentence): slice cleanly
                let atom_unit = Unit {
                    markdown: atom.md.trim().to_string(),
                    text: atom.txt.trim().to_string(),
                    heading_path: heading_path.to_vec(),
                    anchor: cur_anchor.clone(),
                    images: atom.images,
                };
                out.extend(enforce_unit_budget(atom_unit, budget, tokenizer));
            }
        }
    }
    flush(&mut cur_md, &mut cur_txt, &mut cur_imgs, &cur_anchor, &mut out);
    out
}

struct InlineAtom {
    md: String,
    txt: String,
    anchor: Option<String>,
    images: Vec<ChunkImage>,
}

fn inline_atoms(content: &[Inline], include_image_alt: bool) -> Vec<InlineAtom> {
    let none = HashSet::new();
    let md_renderer = Markdown {
        href: &|href| href.to_string(),
        linked_anchors: &none,
    };
    let mut atoms = Vec::new();
    for inline in content {
        match inline {
            Inline::Text { text } => {
                for sentence in split_sentences(text) {
                    let md = crate::markdown::escape_text(&sentence);
                    atoms.push(InlineAtom {
                        md,
                        txt: sentence,
                        anchor: None,
                        images: vec![],
                    });
                }
            }
            Inline::LineBreak => atoms.push(InlineAtom {
                md: "\n".to_string(),
                txt: "\n".to_string(),
                anchor: None,
                images: vec![],
            }),
            Inline::Anchor { id } => atoms.push(InlineAtom {
                md: String::new(),
                txt: String::new(),
                anchor: Some(id.clone()),
                images: vec![],
            }),
            other => {
                let alone = [Block::paragraph(vec![other.clone()])];
                let md = md_renderer.blocks(&alone);
                let txt = blocks_plain(&alone, include_image_alt);
                let mut images = Vec::new();
                collect_images(&alone, &mut images);
                let mut found_anchor = None;
                visit_inlines(&alone, &mut |inl| {
                    if found_anchor.is_none() {
                        if let Inline::Anchor { id } = inl {
                            found_anchor = Some(id.clone());
                        }
                    }
                });
                atoms.push(InlineAtom {
                    md,
                    txt,
                    anchor: found_anchor,
                    images,
                });
            }
        }
    }
    atoms
}

/// Splits prose text into sentence-level spans (keeping trailing whitespace attached).
fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let (_, c) = chars[i];
        if matches!(c, '.' | '!' | '?' | ';') {
            if let Some(&(ws_idx, next)) = chars.get(i + 1) {
                if next.is_whitespace() {
                    let mut end = ws_idx + next.len_utf8();
                    let mut k = i + 2;
                    while let Some(&(idx, w)) = chars.get(k) {
                        if w.is_whitespace() {
                            end = idx + w.len_utf8();
                            k += 1;
                        } else {
                            break;
                        }
                    }
                    out.push(text[start..end].to_string());
                    start = end;
                    i = k;
                    continue;
                }
            }
        }
        i += 1;
    }
    if start < text.len() {
        out.push(text[start..].to_string());
    }
    out
}

/// Final fallback guaranteeing `unit` fits `budget` tokens even for giant
/// unpunctuated strings or single giant tokens.
fn enforce_unit_budget(unit: Unit, budget: usize, tokenizer: &dyn Tokenizer) -> Vec<Unit> {
    let budget = budget.max(1);
    if unit_tokens(&unit, tokenizer) <= budget {
        return vec![unit];
    }
    let md_parts = split_plain_string(&unit.markdown, budget, tokenizer);
    let txt_parts = split_plain_string(&unit.text, budget, tokenizer);
    let len = md_parts.len().max(txt_parts.len());
    let mut out = Vec::with_capacity(len);
    for idx in 0..len {
        let md = md_parts.get(idx).cloned().unwrap_or_default();
        let txt = txt_parts.get(idx).cloned().unwrap_or_else(|| md.clone());
        if !md.trim().is_empty() || !txt.trim().is_empty() {
            out.push(Unit {
                markdown: md,
                text: txt,
                heading_path: unit.heading_path.clone(),
                anchor: unit.anchor.clone(),
                images: if idx == 0 { unit.images.clone() } else { vec![] },
            });
        }
    }
    out
}

fn split_plain_string(text: &str, budget: usize, tokenizer: &dyn Tokenizer) -> Vec<String> {
    let budget = budget.max(1);
    let mut remaining = text.trim();
    let mut out = Vec::new();
    while !remaining.is_empty() {
        if tokenizer.count(remaining) <= budget {
            out.push(remaining.to_string());
            break;
        }
        let max_end = tokenizer.prefix_within(remaining, budget);
        let cut = snap_to_word_end(remaining, max_end);
        let slice = remaining[..cut].trim();
        if !slice.is_empty() {
            out.push(slice.to_string());
        }
        remaining = remaining[cut..].trim_start();
    }
    out
}

fn snap_to_word_end(text: &str, max_end: usize) -> usize {
    if max_end >= text.len() {
        return text.len();
    }
    if max_end == 0 {
        return text.chars().next().map_or(0, char::len_utf8);
    }
    let next_char = text[max_end..].chars().next();
    if next_char.is_some_and(char::is_whitespace) {
        return max_end;
    }
    if let Some(ws) = text[..max_end].rfind(char::is_whitespace) {
        if ws > 0 && !text[..ws].trim().is_empty() {
            return ws;
        }
    }
    max_end
}

fn render_blocks_unit(
    blocks: &[Block],
    heading_path: &[String],
    anchor: Option<String>,
    include_image_alt: bool,
) -> Unit {
    let none = HashSet::new();
    let markdown = Markdown {
        href: &|href| href.to_string(),
        linked_anchors: &none,
    }
    .blocks(blocks);
    let text = blocks_plain(blocks, include_image_alt);
    let mut images = Vec::new();
    collect_images(blocks, &mut images);
    Unit {
        markdown,
        text,
        heading_path: heading_path.to_vec(),
        anchor,
        images,
    }
}

fn collect_inline_images(content: &[Inline], out: &mut Vec<ChunkImage>) {
    collect_images(&[Block::paragraph(content.to_vec())], out);
}

/// Adds the images of `blocks` to `out` in reading order, each once.
fn collect_images(blocks: &[Block], out: &mut Vec<ChunkImage>) {
    visit_inlines(blocks, &mut |inline| {
        if let Inline::Image { source, alt } = inline {
            let src = match source {
                ImageSource::Asset { path } => path.clone(),
                ImageSource::Remote { url, .. } => url.clone(),
            };
            let img = ChunkImage { src, alt: alt.clone() };
            if !out.contains(&img) {
                out.push(img);
            }
        }
    });
}

/// Returns the plain text of `blocks` (`plain_text`). Each image is represented by its `alt`
/// description, or omitted when `include_image_alt` is false.
fn blocks_plain(blocks: &[Block], include_image_alt: bool) -> String {
    if include_image_alt {
        return plain_text(blocks);
    }
    let mut undescribed = blocks.to_vec();
    visit_inlines_mut(&mut undescribed, &mut |inline| {
        if let Inline::Image { alt, .. } = inline {
            alt.clear();
        }
    });
    plain_text(&undescribed)
}

fn inlines_plain(content: &[Inline], include_image_alt: bool) -> String {
    blocks_plain(&[Block::paragraph(content.to_vec())], include_image_alt)
}

fn first_anchor_of_block(block: &Block) -> Option<String> {
    if let Some(id) = &block.id {
        if !id.is_empty() {
            return Some(id.clone());
        }
    }
    if let Some(first) = block.anchors.iter().find(|a| !a.is_empty()) {
        return Some(first.clone());
    }
    let mut inline_anchor = None;
    visit_inlines(std::slice::from_ref(block), &mut |inline| {
        if inline_anchor.is_none() {
            if let Inline::Anchor { id } = inline {
                if !id.is_empty() {
                    inline_anchor = Some(id.clone());
                }
            }
        }
    });
    inline_anchor
}

fn make_citation_url(source_url: &str, anchor: Option<&str>) -> String {
    if source_url.is_empty() {
        return String::new();
    }
    let base = source_url.split('#').next().unwrap_or(source_url);
    match anchor.filter(|a| !a.is_empty()) {
        Some(a) => format!("{}#{}", base, a),
        None => source_url.to_string(),
    }
}

fn document_key(document: &Document) -> String {
    let cleaned = anchor_id(&document.identifier);
    if !cleaned.is_empty() {
        return cleaned;
    }
    fnv1a_hex(document.details.title.as_bytes())[..12].to_string()
}

pub(crate) fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", hash)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunks::tokenizer::HeuristicTokenizer;
    use rknit_api::contract::Memory;
    use rknit_api::ir::{Attribution, Details};
    use rknit_sources::web::html::read_html;

    fn doc_from_html(title: &str, section_title: &str, url: &str, html: &str) -> Document {
        let blocks = read_html(html, url, &HashSet::new());
        Document {
            details: Details {
                title: title.to_string(),
                author: "Author".to_string(),
                lang_code: "en".to_string(),
                ..Default::default()
            },
            identifier: "test-doc".to_string(),
            sections: vec![Section {
                title: section_title.to_string(),
                attribution: Attribution {
                    source: url.to_string(),
                    published: "2026-12-01".to_string(),
                    ..Default::default()
                },
                blocks,
                sections: vec![],
            }],
            ..Default::default()
        }
    }

    #[test]
    fn repeats_table_headers_and_never_orphans_headings() {
        let mut rows_html = String::from(
            "<h2 id=\"metrics\">Benchmark Metrics</h2><table><caption>Model Scores</caption><thead><tr><th>Model</th><th>Score</th></tr></thead><tbody>",
        );
        for idx in 1..=14 {
            rows_html.push_str(&format!(
                "<tr><td>ModelVariant{}</td><td>{}.42 points across four weighted capability groups</td></tr>",
                idx,
                80 + idx
            ));
        }
        rows_html.push_str("</tbody></table>");

        let doc = doc_from_html("Benchmarks", "Evaluation", "local://eval", &rows_html);
        let config = ChunkConfig {
            max_tokens: 80,
            overlap_tokens: 0,
            prepend_heading_path: true,
            include_image_alt: true,
        };
        let tok = HeuristicTokenizer;
        let chunks = chunk_document(&doc, &config, &tok).unwrap();

        assert!(chunks.len() >= 2, "expected table to split across multiple chunks");
        for chunk in &chunks {
            assert!(chunk.token_count <= config.max_tokens);
            assert!(chunk.text_token_count <= config.max_tokens);
            assert_eq!(
                chunk.heading_path,
                vec!["Benchmarks", "Evaluation", "Benchmark Metrics"]
            );
            assert_eq!(chunk.citation_url, "local://eval#metrics");
            // Every table chunk retains the column header row
            assert!(chunk.markdown.contains("| Model | Score |"), "{}", chunk.markdown);
        }
        // First chunk carries the heading together with the start of the table (not orphaned)
        assert!(chunks[0].markdown.contains("## Benchmark Metrics"));
        assert!(chunks[0].markdown.contains("ModelVariant1"));
    }

    #[test]
    fn preserves_code_fences_ordered_list_numbers_and_image_alt_metadata() {
        let html = r#"
            <h2 id="impl">Implementation</h2>
            <p><img src="Images/arch.png" alt="Diagram of four weighted capability groups"></p>
            <pre><code class="language-rust">fn step_one() -> usize { 1 }

fn step_two() -> usize { 2 }

fn step_three() -> usize { 3 }

fn step_four() -> usize { 4 }</code></pre>
            <ol start="3">
                <li>First numbered item with detailed explanation text to consume token budget cleanly.</li>
                <li>Second numbered item with detailed explanation text to consume token budget cleanly.</li>
                <li>Third numbered item with detailed explanation text to consume token budget cleanly.</li>
            </ol>
        "#;
        let mut assets = HashSet::new();
        assets.insert("Images/arch.png".to_string());
        let blocks = read_html(html, "local://impl", &assets);
        let doc = Document {
            details: Details {
                title: "Guide".to_string(),
                ..Default::default()
            },
            identifier: "guide".to_string(),
            sections: vec![Section {
                title: "Chapter 1".to_string(),
                attribution: Attribution {
                    source: "local://impl".to_string(),
                    ..Default::default()
                },
                blocks,
                sections: vec![],
            }],
            ..Default::default()
        };

        let tok = HeuristicTokenizer;
        let config = ChunkConfig {
            max_tokens: 45,
            overlap_tokens: 8,
            prepend_heading_path: false,
            include_image_alt: true,
        };
        let chunks = chunk_document(&doc, &config, &tok).unwrap();
        assert!(chunks.len() >= 3);
        for chunk in &chunks {
            assert!(chunk.token_count <= config.max_tokens, "overflow: {}", chunk.markdown);
            assert!(chunk.text_token_count <= config.max_tokens);
        }
        // Image alt appears both in `text` and in structured `images`
        let img_chunk = chunks.iter().find(|c| !c.images.is_empty()).unwrap();
        assert_eq!(img_chunk.images[0].src, "Images/arch.png");
        assert!(img_chunk.text.contains("Diagram of four weighted capability groups"));

        // Every split code chunk retains ```rust fences
        let code_chunks: Vec<&Chunk> = chunks.iter().filter(|c| c.markdown.contains("fn step_")).collect();
        assert!(code_chunks.len() >= 2);
        for c in code_chunks {
            assert!(c.markdown.contains("```rust\n"), "missing fence: {}", c.markdown);
            assert!(c.markdown.trim_end().ends_with("```"), "unclosed fence: {}", c.markdown);
        }

        // Renderer writes valid JSONL lines to Output
        let mut mem = Memory::default();
        let rendering = Chunks::new(config, &tok).render(&doc, &(), &mut mem).unwrap();
        assert!(rendering.paths.is_empty(), "files in memory are stored at no path");
        let lines: Vec<Chunk> = std::str::from_utf8(&mem.files["Guide.chunks.jsonl"])
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines, chunks);
    }

    #[test]
    fn leaves_image_descriptions_out_of_text_only_when_asked() {
        let image = Inline::Image {
            source: ImageSource::Asset {
                path: "Images/arch.png".to_string(),
            },
            alt: "A diagram".to_string(),
        };
        let doc = Document {
            sections: vec![Section {
                blocks: vec![Block::paragraph(vec![
                    Inline::text("Before "),
                    Inline::Link {
                        href: "https://example.com/arch".to_string(),
                        content: vec![image, Inline::text(" linked")],
                    },
                    Inline::text(" after."),
                ])],
                ..Default::default()
            }],
            ..Default::default()
        };
        let chunked = |include_image_alt: bool| {
            let config = ChunkConfig {
                include_image_alt,
                ..Default::default()
            };
            chunk_document(&doc, &config, &HeuristicTokenizer).unwrap().remove(0)
        };
        assert_eq!(chunked(true).text, "Before A diagram linked after.");
        assert_eq!(chunked(false).text, "Before  linked after.");
        // The image is listed with its description in both cases
        assert_eq!(chunked(false).images, chunked(true).images);
        assert_eq!(chunked(false).images[0].alt, "A diagram");
    }

    #[test]
    fn splits_a_list_numbered_up_to_the_largest_start() {
        let item = |text: &str| vec![Block::paragraph(vec![Inline::text(text)])];
        let doc = Document {
            sections: vec![Section {
                blocks: vec![Block::new(BlockKind::List {
                    ordered: true,
                    start: u32::MAX - 1,
                    items: vec![
                        item("First numbered item with enough words to fill a chunk alone."),
                        item("Second numbered item with enough words to fill a chunk alone."),
                        item("Third numbered item with enough words to fill a chunk alone."),
                    ],
                })],
                ..Default::default()
            }],
            ..Default::default()
        };
        let config = ChunkConfig {
            max_tokens: 20,
            overlap_tokens: 0,
            prepend_heading_path: false,
            include_image_alt: true,
        };
        let chunks = chunk_document(&doc, &config, &HeuristicTokenizer).unwrap();
        assert_eq!(chunks.len(), 3);
        assert!(
            chunks[0].markdown.starts_with("4294967294. First"),
            "{}",
            chunks[0].markdown
        );
        assert!(
            chunks[1].markdown.starts_with("4294967295. Second"),
            "{}",
            chunks[1].markdown
        );
        assert!(chunks[2].markdown.contains("Third"), "{}", chunks[2].markdown);
    }

    #[test]
    fn overlap_never_carries_a_code_tail_into_the_next_chunk() {
        let code = (1..=12)
            .map(|i| format!("let value_{i} = compute_something({i});"))
            .collect::<Vec<_>>()
            .join("\n");
        let doc = Document {
            details: Details {
                title: "Book".to_string(),
                ..Default::default()
            },
            identifier: "book".to_string(),
            sections: vec![Section {
                title: "Chapter".to_string(),
                blocks: vec![
                    Block::new(BlockKind::Heading {
                        level: 2,
                        content: vec![Inline::text("Example")],
                    }),
                    Block::new(BlockKind::Code {
                        language: "rust".to_string(),
                        text: code,
                    }),
                    Block::paragraph(vec![Inline::text(
                        "Afterwards we explain the code in detail with many words here. ".repeat(6),
                    )]),
                ],
                ..Default::default()
            }],
            ..Default::default()
        };
        let config = ChunkConfig {
            max_tokens: 160,
            overlap_tokens: 24,
            prepend_heading_path: false,
            include_image_alt: true,
        };

        let chunks = chunk_document(&doc, &config, &HeuristicTokenizer).unwrap();

        assert!(chunks.len() >= 2);
        for chunk in &chunks {
            assert_eq!(chunk.markdown.matches("```").count() % 2, 0, "{}", chunk.markdown);
        }
    }
}

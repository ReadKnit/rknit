use crate::chunks::tokenizer::Tokenizer;
use crate::markdown::Markdown;
use rknit_api::contract::{
    anchor_id, plain_text, safe_export_stem, visit_inlines, visit_inlines_mut, Error, Rendering, Result,
};
use rknit_api::ir::{Block, BlockKind, Cell, Definition, Document, ImageSource, Inline, Section};
use rknit_api::plugin::{CapabilitiesProvider, PluginMetadata, RendererPlugin, RendererPluginOutput};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChunkConfig {
    pub max_tokens: usize,
    pub overlap_tokens: usize,
    pub prepend_heading_path: bool,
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
            return Err(Error::new("Max tokens must be at least 1"));
        }
        if self.overlap_tokens >= self.max_tokens {
            return Err(Error::new(format!(
                "Overlap tokens ({}) must be smaller than Max tokens ({})",
                self.overlap_tokens, self.max_tokens
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkImage {
    pub src: String,
    pub alt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    pub chunk_id: String,
    pub chunk_index: usize,
    pub section_chunk_index: usize,
    pub display_order: u32,
    pub book_title: String,
    pub book_author: String,
    pub section_title: String,
    pub by_line: String,
    pub published: String,
    pub lang: String,
    pub source_url: String,
    pub citation_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    pub heading_path: Vec<String>,
    pub content_hash: String,
    pub tokenizer: String,
    pub token_count: usize,
    pub text_token_count: usize,
    pub markdown: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ChunkImage>,
}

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
            description: "Structure-aware, token-budgeted passages with citations and image descriptions.".to_string(),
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

pub fn chunk_document(document: &Document, config: &ChunkConfig, tokenizer: &dyn Tokenizer) -> Result<Vec<Chunk>> {
    config.validate()?;
    rknit_api::contract::section_count(document)?;
    let doc_key = document_key(document);
    let mut out = Vec::new();
    let mut display_order = 0u32;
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
    if out
        .iter()
        .any(|chunk| chunk.token_count.max(chunk.text_token_count) > config.max_tokens)
    {
        return Err(Error::new(
            "A chunk cannot fit within max_tokens. Increase the token limit.",
        ));
    }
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
    display_order: &mut u32,
    out: &mut Vec<Chunk>,
) {
    for section in sections {
        *display_order += 1;
        let order = *display_order;

        let mut section_path = ancestors.to_vec();
        let clean_title = section.title.trim();
        if !clean_title.is_empty()
            && section_path
                .last()
                .is_none_or(|last| !last.eq_ignore_ascii_case(clean_title))
        {
            section_path.push(clean_title.to_string());
        }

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

#[derive(Clone, Debug, Default)]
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
    display_order: u32,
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

            let mut combined = heading_blocks.clone();
            combined.push(block.clone());
            let whole = render_blocks_unit(&combined, &path, heading_anchor.clone(), config.include_image_alt);
            if !whole.is_empty() && unit_tokens(&whole, tokenizer) <= content_budget {
                units.push(whole);
                continue;
            }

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
    display_order: u32,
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

        // Whole overlap units and new content are contiguous. Only a partial
        // tail needs its own storage while probing different window sizes.
        let cost = |slice: &[Unit], tail: Option<&Unit>| {
            let (md, text) = assemble_payload(prefix.as_deref(), tail, slice);
            tokenizer.count(&md).max(tokenizer.count(&text))
        };
        let mut start = cursor;
        let mut tail = None;
        if cursor > 0 && config.overlap_tokens > 0 {
            let header_cost = prefix.as_deref().map_or(0, |p| tokenizer.count(p));
            while start > 0 {
                let overlap = cost(&units[start - 1..cursor], None).saturating_sub(header_cost);
                if overlap > config.overlap_tokens || cost(&units[start - 1..=cursor], None) > config.max_tokens {
                    break;
                }
                start -= 1;
            }
            if start == cursor {
                tail = trailing_overlap_slice(&units[cursor - 1], config.overlap_tokens, tokenizer)
                    .filter(|part| cost(&units[cursor..=cursor], Some(part)) <= config.max_tokens);
            }
        }

        let mut next_cursor = cursor + 1;
        while next_cursor < units.len() && cost(&units[start..=next_cursor], tail.as_ref()) <= config.max_tokens {
            next_cursor += 1;
        }
        let window = &units[start..next_cursor];
        let (mut markdown, mut text) = assemble_payload(prefix.as_deref(), tail.as_ref(), window);
        let mut token_count = tokenizer.count(&markdown);
        let mut text_token_count = tokenizer.count(&text);
        // A separator can cost more tokens when the body follows it.
        // Omit the repeated heading before giving up on the complete body.
        if prefix.is_some() && token_count.max(text_token_count) > config.max_tokens {
            (markdown, text) = assemble_payload(None, tail.as_ref(), window);
            token_count = tokenizer.count(&markdown);
            text_token_count = tokenizer.count(&text);
        }

        let anchor = units[cursor..next_cursor]
            .iter()
            .chain(tail.iter())
            .chain(&units[start..cursor])
            .find_map(|unit| unit.anchor.clone());
        let mut seen_images = HashSet::new();
        let images = tail
            .iter()
            .chain(window)
            .flat_map(|unit| &unit.images)
            .filter(|img| seen_images.insert((&img.src, &img.alt)))
            .cloned()
            .collect();

        let source_url = section.attribution.source.clone();
        let citation_url = make_citation_url(&source_url, anchor.as_deref());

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
    let holds_fence_or_table = unit.markdown.lines().any(|line| {
        let line = line.trim_start_matches(|c: char| c == '>' || c.is_whitespace());
        line.starts_with("```") || line.starts_with('|')
    });
    if holds_fence_or_table {
        return None;
    }
    let start_txt = tokenizer.suffix_within(&unit.text, overlap_tokens);
    let tail_txt = snap_to_word_start(&unit.text, start_txt).trim();
    // Overlap is a single source span. A Markdown suffix can start inside
    // a destination or closing delimiter even when the visible words fit.
    if tail_txt.is_empty() {
        return None;
    }
    let markdown = crate::markdown::escape_text(tail_txt);
    if tokenizer.count(&markdown) > overlap_tokens {
        return None;
    }
    Some(Unit {
        markdown,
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

fn assemble_payload(prefix: Option<&str>, tail: Option<&Unit>, units: &[Unit]) -> (String, String) {
    let prefix = prefix.unwrap_or_default();
    let join = |field: fn(&Unit) -> &str| {
        let mut parts = tail.into_iter().chain(units).map(field).filter(|s| !s.is_empty());
        let Some(first) = parts.next() else {
            return prefix.trim_end().to_owned();
        };
        let mut body = format!("{prefix}{first}");
        for part in parts {
            body.push_str("\n\n");
            body.push_str(part);
        }
        body
    };
    (join(|u| &u.markdown), join(|u| &u.text))
}

fn formatted_header(heading_path: &[String], config: &ChunkConfig, tokenizer: &dyn Tokenizer) -> Option<String> {
    if !config.prepend_heading_path || heading_path.is_empty() {
        return None;
    }
    let max_header_tokens = config.max_tokens / 3;
    if max_header_tokens == 0 {
        return None;
    }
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
    fn join(a: &str, b: &str) -> String {
        if a.is_empty() || b.is_empty() {
            return format!("{a}{b}");
        }
        format!("{a}\n\n{b}")
    }
    Unit {
        markdown: join(&first.markdown, &second.markdown),
        text: join(&first.text, &second.text),
        heading_path: second.heading_path.clone(),
        anchor: first.anchor.clone().or_else(|| second.anchor.clone()),
        images,
    }
}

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
        // Grow exponentially, then bisect the last interval. Reuse the
        // largest measured fit instead of rendering every prefix twice.
        let mut fits = i;
        let mut end = i + 1;
        let mut over = None;
        let mut best = None;
        while end > fits {
            let mut batch = vec![header_row.clone()];
            batch.extend_from_slice(&rows[i..end]);
            let table = Block::new(BlockKind::Table {
                caption: caption.to_vec(),
                rows: batch,
            });
            let unit = render_blocks_unit(&[table], heading_path, anchor.clone(), include_image_alt);
            if unit_tokens(&unit, tokenizer) <= budget {
                best = Some(unit);
                fits = end;
            } else {
                over = Some(end);
            }
            end = match over {
                Some(limit) => fits + (limit - fits) / 2,
                None => (fits + (fits - i)).min(rows.len()),
            };
        }
        if let Some(unit) = best {
            out.push(unit);
            i = fits;
        } else {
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

// Lists and definition groups stop at the first oversized prefix. Keep
// the last successful rendering instead of rebuilding it after the search.
fn fitting_prefix(
    start: usize,
    len: usize,
    budget: usize,
    tokenizer: &dyn Tokenizer,
    render: impl Fn(usize) -> Unit,
) -> Option<(usize, Unit)> {
    (start + 1..=len)
        .map(|end| (end, render(end)))
        .take_while(|(_, unit)| unit_tokens(unit, tokenizer) <= budget)
        .last()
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
        let prefix = fitting_prefix(i, items.len(), budget, tokenizer, |end| {
            let list = Block::new(BlockKind::List {
                ordered,
                start: start.saturating_add(i as u32),
                items: items[i..end].to_vec(),
            });
            render_blocks_unit(&[list], heading_path, anchor.clone(), include_image_alt)
        });
        if let Some((fits, unit)) = prefix {
            out.push(unit);
            i = fits;
        } else {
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
    // Consecutive terms share the descriptions that follow them.
    let groups: Vec<_> = entries
        .chunk_by(|a, b| !matches!((a, b), (Definition::Description { .. }, Definition::Term { .. })))
        .collect();
    let render = |entries| {
        let block = Block::new(BlockKind::Definitions { entries });
        render_blocks_unit(&[block], heading_path, anchor.clone(), include_image_alt)
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < groups.len() {
        let prefix = fitting_prefix(i, groups.len(), budget, tokenizer, |end| {
            render(groups[i..end].concat())
        });
        if let Some((fits, unit)) = prefix {
            out.push(unit);
            i = fits;
        } else {
            let mut pending_term: Option<Unit> = None;
            for entry in groups[i] {
                match entry {
                    Definition::Term { .. } => {
                        let u = render(vec![entry.clone()]);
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
                                        continue;
                                    }
                                    out.extend(enforce_unit_budget(term, budget, tokenizer));
                                }
                                out.extend(enforce_unit_budget(sub, budget, tokenizer));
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

fn decompose_inlines(
    content: &[Inline],
    heading_path: &[String],
    anchor: Option<String>,
    budget: usize,
    include_image_alt: bool,
    tokenizer: &dyn Tokenizer,
) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut current = Unit {
        anchor,
        ..Unit::default()
    };
    let fits = |md: &str, text: &str| tokenizer.count(md.trim()).max(tokenizer.count(text.trim())) <= budget;
    let take = |unit: &mut Unit| {
        let mut part = std::mem::take(unit);
        unit.anchor.clone_from(&part.anchor);
        part.markdown = part.markdown.trim().to_owned();
        part.text = part.text.trim().to_owned();
        part.heading_path = heading_path.to_vec();
        part
    };
    let mut append = |mut part: Unit, href: Option<&str>| {
        if part.anchor.is_some() {
            current.anchor = part.anchor.take();
        }
        if part.markdown.is_empty() && part.text.is_empty() {
            return;
        }
        let md = format!("{}{}", current.markdown, part.markdown);
        let text = format!("{}{}", current.text, part.text);
        if !fits(&md, &text) {
            let previous = take(&mut current);
            if !previous.is_empty() {
                out.push(previous);
            }
            part.anchor = current.anchor.take();
            current = part;
            if !fits(&current.markdown, &current.text) {
                out.extend(split_spans(take(&mut current), href, budget, tokenizer));
            }
            return;
        }
        current.markdown = md;
        current.text = text;
        for image in part.images {
            if !current.images.contains(&image) {
                current.images.push(image);
            }
        }
    };

    let plain = |text: &str| Unit {
        markdown: crate::markdown::escape_text(text),
        text: text.into(),
        ..Unit::default()
    };
    for inline in content {
        match inline {
            Inline::Text { text } => {
                for sentence in split_sentences(text) {
                    append(plain(sentence), None);
                }
            }
            Inline::LineBreak => append(plain("\n"), None),
            Inline::Anchor { id } => append(
                Unit {
                    anchor: Some(id.clone()),
                    ..Unit::default()
                },
                None,
            ),
            other => {
                let block = Block::paragraph(vec![other.clone()]);
                let anchor = first_anchor_of_block(&block);
                let href = match other {
                    Inline::Link { href, .. } => Some(href.as_str()),
                    _ => None,
                };
                append(render_blocks_unit(&[block], &[], anchor, include_image_alt), href);
            }
        }
    }
    if !current.is_empty() {
        out.push(take(&mut current));
    }
    out
}

fn split_sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    for (at, mark) in text.match_indices(['.', '!', '?', ';']) {
        let rest = &text[at + mark.len()..];
        let next = rest.trim_start();
        if rest.len() != next.len() {
            let end = text.len() - next.len();
            out.push(&text[start..end]);
            start = end;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

fn enforce_unit_budget(unit: Unit, budget: usize, tokenizer: &dyn Tokenizer) -> Vec<Unit> {
    let budget = budget.max(1);
    if unit_tokens(&unit, tokenizer) <= budget {
        return vec![unit];
    }
    split_spans(unit, None, budget, tokenizer)
}

// Split visible content once. Retain a link on each slice when its syntax
// fits. If even the destination is too long, keep the complete visible label.
fn split_spans(unit: Unit, href: Option<&str>, budget: usize, tokenizer: &dyn Tokenizer) -> Vec<Unit> {
    let visible = !unit.text.is_empty();
    let destination = href.filter(|_| visible).map(crate::markdown::link_destination);
    let overhead = destination
        .as_ref()
        .map_or(0, |url| tokenizer.count(&format!("[]({url})")));
    let available = if overhead < budget { budget - overhead } else { budget };
    // Never put the path of an unlabelled image in the embedding text.
    let source = if visible { &unit.text } else { &unit.markdown };
    let mut images = unit.images;
    split_plain_string(source, available, tokenizer)
        .into_iter()
        .map(|part| {
            let mut markdown = if visible && unit.markdown != unit.text {
                crate::markdown::escape_text(&part)
            } else {
                part.clone()
            };
            if tokenizer.count(&markdown) > budget {
                markdown.clone_from(&part);
            }
            if let Some(url) = &destination {
                let linked = format!("[{markdown}]({url})");
                if tokenizer.count(&linked) <= budget {
                    markdown = linked;
                }
            }
            Unit {
                markdown,
                text: if visible { part } else { String::new() },
                heading_path: unit.heading_path.clone(),
                anchor: unit.anchor.clone(),
                images: std::mem::take(&mut images),
            }
        })
        .collect()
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
    fn byte_token_budgets_preserve_all_text_or_fail() {
        #[derive(Deserialize)]
        struct Case {
            #[serde(default)]
            text: String,
            max_tokens: usize,
            #[serde(default)]
            fits: bool,
            #[serde(default)]
            blocks: Vec<Block>,
            #[serde(default)]
            overlap_tokens: usize,
            expected: Option<Vec<(String, String)>>,
        }
        let cases: Vec<Case> = serde_json::from_str(include_str!("../../../fixtures/chunk-budgets.json")).unwrap();
        let tokenizer = crate::chunks::tokenizer::TiktokenTokenizer::from_bytes("bytes", b"YQ== 0").unwrap();
        for case in cases {
            let mut doc = doc_from_html("", "", "https://example.org/", &format!("<p>{}</p>", case.text));
            if !case.blocks.is_empty() {
                doc.sections[0].blocks = case.blocks;
            }
            let config = ChunkConfig {
                max_tokens: case.max_tokens,
                overlap_tokens: case.overlap_tokens,
                prepend_heading_path: false,
                ..Default::default()
            };
            let result = chunk_document(&doc, &config, &tokenizer);
            if let Some(expected) = case.expected {
                let pairs: Vec<_> = result.unwrap().into_iter().map(|c| (c.markdown, c.text)).collect();
                assert_eq!(pairs, expected);
            } else if case.fits {
                let chunks = result.unwrap();
                assert_eq!(
                    chunks.iter().map(|chunk| chunk.text.as_str()).collect::<String>(),
                    case.text
                );
            } else {
                assert!(result.unwrap_err().cause.contains("max_tokens"));
            }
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
            assert!(chunk.markdown.contains("| Model | Score |"), "{}", chunk.markdown);
        }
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
        let img_chunk = chunks.iter().find(|c| !c.images.is_empty()).unwrap();
        assert_eq!(img_chunk.images[0].src, "Images/arch.png");
        assert!(img_chunk.text.contains("Diagram of four weighted capability groups"));

        let code_chunks: Vec<&Chunk> = chunks.iter().filter(|c| c.markdown.contains("fn step_")).collect();
        assert!(code_chunks.len() >= 2);
        for c in code_chunks {
            assert!(c.markdown.contains("```rust\n"), "missing fence: {}", c.markdown);
            assert!(c.markdown.trim_end().ends_with("```"), "unclosed fence: {}", c.markdown);
        }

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

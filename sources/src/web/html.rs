use super::dom::{normalize_text, parse_html_document, runs_a_script, NodeExt, NodeRef};
use super::math::formula;
use kuchikikiki::NodeData;
use rknit_api::contract::*;
use rknit_api::ir::*;
use std::cell::RefCell;
use std::collections::HashSet;
use url::Url;

pub fn read_html(html: &str, base_url: &str, assets: &HashSet<String>) -> Vec<Block> {
    let document = parse_html_document(html);
    let body = document
        .select_first("body")
        .map(|body| body.as_node().clone())
        .unwrap_or(document);
    read_blocks(&body, base_url, assets)
}

pub(crate) fn read_blocks(node: &NodeRef, base_url: &str, assets: &HashSet<String>) -> Vec<Block> {
    let reader = Reader::new(base_url, assets);
    let mut blocks = Blocks::default();
    reader.anchor_into(node, &mut blocks.pending);
    reader.blocks_into(node, &mut blocks);
    let mut blocks = blocks.finish();
    unwrap_missing_local_links(&mut blocks, base_url);
    blocks
}

fn is_empty_scheme_link(href: &str) -> bool {
    Url::parse(href).is_ok_and(|url| {
        url.cannot_be_a_base() && url.path().is_empty() && url.query().is_none() && url.fragment().is_none()
    })
}

fn is_skipped(name: &str) -> bool {
    matches!(name, "script" | "style" | "noscript" | "template" | "head")
}

fn is_inline(name: &str) -> bool {
    matches!(
        name,
        "a" | "abbr"
            | "acronym"
            | "b"
            | "bdo"
            | "big"
            | "br"
            | "cite"
            | "code"
            | "del"
            | "dfn"
            | "em"
            | "font"
            | "i"
            | "img"
            | "ins"
            | "kbd"
            | "label"
            | "mark"
            | "math"
            | "q"
            | "s"
            | "samp"
            | "small"
            | "span"
            | "strike"
            | "strong"
            | "sub"
            | "sup"
            | "time"
            | "tt"
            | "u"
            | "var"
    )
}

fn is_container(name: &str) -> bool {
    matches!(
        name,
        "address"
            | "article"
            | "aside"
            | "body"
            | "caption"
            | "center"
            | "dd"
            | "details"
            | "div"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "header"
            | "hgroup"
            | "html"
            | "li"
            | "main"
            | "nav"
            | "p"
            | "section"
            | "summary"
            | "tbody"
            | "td"
            | "tfoot"
            | "th"
            | "thead"
            | "tr"
    )
}

fn heading_level(name: &str) -> Option<u8> {
    match name {
        "h1" => Some(1),
        "h2" => Some(2),
        "h3" => Some(3),
        "h4" => Some(4),
        "h5" => Some(5),
        "h6" => Some(6),
        _ => None,
    }
}

fn is_block_level(name: &str) -> bool {
    is_container(name)
        || heading_level(name).is_some()
        || matches!(name, "ul" | "ol" | "pre" | "blockquote" | "dl" | "table" | "hr")
}

fn has_block_descendant(node: &NodeRef) -> bool {
    for child in node.children() {
        let Some(name) = child.element_name() else {
            continue;
        };
        if is_skipped(name) || matches!(name, "a" | "code" | "samp" | "tt" | "math") {
            continue;
        }
        if is_block_level(name) || has_block_descendant(&child) {
            return true;
        }
    }
    false
}

fn srcset_copies(srcset: &str) -> Vec<(&str, &str)> {
    let mut copies = vec![];
    let mut rest = srcset;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if rest.is_empty() {
            return copies;
        }
        let (address, after) = rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len()));
        let alone = address.trim_end_matches(',');
        if alone.len() < address.len() {
            copies.push((alone, ""));
            rest = after;
        } else {
            let (description, after) = after.split_at(after.find(',').unwrap_or(after.len()));
            copies.push((address, description.trim()));
            rest = after;
        }
    }
}

fn image_copies(img: &NodeRef) -> Vec<String> {
    let src = img
        .attr_value("src")
        .map(|src| src.trim().to_string())
        .filter(|src| !src.is_empty());
    let mut widths = vec![];
    let mut densities = vec![];
    for (address, description) in srcset_copies(&img.attr_value("srcset").unwrap_or_default()) {
        let descriptor = if description.is_empty() { "1x" } else { description };
        let value = |unit: char| descriptor.strip_suffix(unit).and_then(|n| n.parse::<f64>().ok());
        if let Some(width) = value('w') {
            widths.push((width, address.to_string()));
        } else if let Some(density) = value('x') {
            densities.push((density, address.to_string()));
        }
    }
    if widths.is_empty() {
        densities.extend(src.clone().map(|src| (1.0, src)));
    }
    let mut copies = if widths.is_empty() { densities } else { widths };
    copies.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut addresses: Vec<String> = vec![];
    for address in copies.into_iter().map(|(_, address)| address).chain(src) {
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    addresses
}

fn has_content(content: &[Inline]) -> bool {
    content.iter().any(|inline| match inline {
        Inline::Text { text } => !text.trim().is_empty(),
        Inline::Code { .. } | Inline::Image { .. } | Inline::Math { .. } => true,
        Inline::Styled { content, .. } | Inline::Link { content, .. } => has_content(content),
        Inline::LineBreak | Inline::Anchor { .. } => false,
    })
}

fn anchors_in(content: &[Inline]) -> Vec<String> {
    let mut anchors = vec![];
    visit_inlines(&[Block::paragraph(content.to_vec())], &mut |inline| {
        if let Inline::Anchor { id } = inline {
            anchors.push(id.clone());
        }
    });
    anchors
}

fn push_text(text: &str, run: &mut Vec<Inline>, space: &mut bool) {
    let mut collapsed = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_whitespace() {
            if !*space {
                collapsed.push(' ');
            }
            *space = true;
        } else {
            collapsed.push(c);
            *space = false;
        }
    }
    if collapsed.is_empty() {
        return;
    }
    match run.last_mut() {
        Some(Inline::Text { text }) => text.push_str(&collapsed),
        _ => run.push(Inline::text(collapsed)),
    }
}

fn append_inlines(run: &mut Vec<Inline>, inlines: Vec<Inline>) {
    for inline in inlines {
        match (run.last_mut(), inline) {
            (Some(Inline::Text { text }), Inline::Text { text: more }) => text.push_str(&more),
            (_, inline) => run.push(inline),
        }
    }
}

fn push_space(run: &mut Vec<Inline>, space: &mut bool) {
    push_text(" ", run, space);
}

fn trim_end_space(run: &mut Vec<Inline>) {
    if let Some(Inline::Text { text }) = run.last_mut() {
        let trimmed = text.trim_end_matches(' ').len();
        text.truncate(trimmed);
        if text.is_empty() {
            run.pop();
        }
    }
}

fn take_edges(content: &mut Vec<Inline>) -> (Vec<Inline>, Vec<Inline>) {
    let mut leading = vec![];
    loop {
        match content.first_mut() {
            Some(Inline::LineBreak) => leading.push(content.remove(0)),
            Some(Inline::Text { text }) if text.starts_with(' ') => {
                *text = text.trim_start_matches(' ').to_string();
                leading.push(Inline::text(" "));
                if text.is_empty() {
                    content.remove(0);
                }
            }
            _ => break,
        }
    }
    let mut trailing = vec![];
    loop {
        match content.last_mut() {
            Some(Inline::LineBreak) => trailing.insert(0, content.pop().unwrap()),
            Some(Inline::Text { text }) if text.ends_with(' ') => {
                trim_end_space(content);
                trailing.insert(0, Inline::text(" "));
            }
            _ => break,
        }
    }
    (leading, trailing)
}

fn tidy(run: Vec<Inline>) -> Vec<Inline> {
    let mut out: Vec<Inline> = vec![];
    for inline in run {
        match inline {
            Inline::LineBreak => {
                trim_end_space(&mut out);
                out.push(Inline::LineBreak);
            }
            Inline::Text { text } if text.is_empty() => {}
            inline => out.push(inline),
        }
    }
    trim_end_space(&mut out);
    while matches!(out.last(), Some(Inline::LineBreak)) {
        out.pop();
        trim_end_space(&mut out);
    }
    while matches!(out.first(), Some(Inline::LineBreak)) {
        out.remove(0);
    }
    if let Some(Inline::Text { text }) = out.first_mut() {
        *text = text.trim_start().to_string();
        if text.is_empty() {
            out.remove(0);
        }
    }
    out
}

fn is_heading_permalink(node: &NodeRef) -> bool {
    if node.element_name() != Some("a") {
        return false;
    }
    let has_class = node.attr_value("class").is_some_and(|classes| {
        classes.split_whitespace().any(|name| {
            matches!(
                name,
                "headerlink" | "header-anchor" | "anchor-link" | "anchor" | "pilcrow"
            )
        })
    });
    let text = normalize_text(&node.text_contents());
    let is_symbol = matches!(text.as_str(), "¶" | "#" | "§" | "🔗");
    let local_hash = node.attr_value("href").is_some_and(|href| href.trim().starts_with('#'));
    has_class && (text.is_empty() || is_symbol) || (local_hash && is_symbol)
}

fn is_pre_line(name: Option<&str>) -> bool {
    matches!(name, Some("div" | "p" | "li" | "tr"))
}

fn preformatted_text(node: &NodeRef, out: &mut String) {
    let mut broke = false;
    for child in node.children() {
        match child.data() {
            NodeData::Text(text) => {
                let value = text.borrow();
                if broke && !value.is_empty() && !value.starts_with('\n') && !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(&value);
                broke = false;
            }
            NodeData::Element(_) if child.element_name() == Some("br") => {
                out.push('\n');
                broke = false;
            }
            NodeData::Element(_) if is_pre_line(child.element_name()) => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                let before = out.len();
                preformatted_text(&child, out);
                broke = out.len() > before && !out.ends_with('\n');
            }
            NodeData::Element(_) => {
                if broke && !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                preformatted_text(&child, out);
                broke = false;
            }
            _ => {}
        }
    }
}

fn declared_language(node: &NodeRef) -> Option<String> {
    let from_class = node.attr_value("class").and_then(|class| {
        let mut tokens = class.split_whitespace();
        while let Some(token) = tokens.next() {
            if let Some(lang) = token.strip_prefix("language-").or_else(|| token.strip_prefix("lang-")) {
                return Some(lang.to_string());
            }
            if token == "brush:" {
                if let Some(lang) = tokens.next() {
                    return Some(lang.trim_end_matches(';').to_string());
                }
            } else if let Some(lang) = token.strip_prefix("brush:") {
                let lang = lang.trim_end_matches(';');
                if !lang.is_empty() {
                    return Some(lang.to_string());
                }
            }
        }
        None
    });
    from_class
        .or_else(|| node.attr_value("lang"))
        .or_else(|| node.attr_value("data-lang"))
        .or_else(|| node.attr_value("data-language"))
        .map(|language| {
            language
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '#' | '_'))
                .collect::<String>()
                .to_lowercase()
        })
        .filter(|language| !language.is_empty() && language != "none")
}

fn code_language(pre: &NodeRef) -> String {
    declared_language(pre)
        .or_else(|| {
            pre.children()
                .filter(|child| child.element_name() == Some("code"))
                .find_map(|code| declared_language(&code))
        })
        .unwrap_or_default()
}

struct Blocks {
    blocks: Vec<Block>,
    run: Vec<Inline>,
    space: bool,
    pending: Vec<String>,
    paragraph_id: Option<String>,
}

impl Default for Blocks {
    fn default() -> Blocks {
        Blocks {
            blocks: vec![],
            run: vec![],
            space: true,
            pending: vec![],
            paragraph_id: None,
        }
    }
}

impl Blocks {
    fn flush(&mut self) {
        let content = tidy(std::mem::take(&mut self.run));
        self.space = true;
        if has_content(&content) {
            self.push(BlockKind::Paragraph { content });
        } else {
            self.pending.extend(anchors_in(&content));
        }
    }

    fn push(&mut self, kind: BlockKind) {
        self.push_named(None, kind);
    }

    fn push_named(&mut self, id: Option<String>, kind: BlockKind) {
        if !self.run.is_empty() {
            self.flush();
        }
        let id = match (id, self.paragraph_id.take()) {
            (Some(id), Some(paragraph_id)) => {
                self.pending.push(paragraph_id);
                Some(id)
            }
            (id, paragraph_id) => id.or(paragraph_id),
        };
        self.blocks.push(Block {
            id,
            anchors: std::mem::take(&mut self.pending),
            kind,
        });
    }

    fn left_out(&mut self, id: Option<String>) {
        self.pending.extend(id);
    }

    fn push_block(&mut self, mut block: Block) {
        if !self.run.is_empty() {
            self.flush();
        }
        if !self.pending.is_empty() {
            let mut anchors = std::mem::take(&mut self.pending);
            anchors.append(&mut block.anchors);
            block.anchors = anchors;
        }
        self.blocks.push(block);
    }

    fn finish(mut self) -> Vec<Block> {
        self.flush();
        if let Some(last) = self.blocks.last_mut() {
            last.anchors.append(&mut self.pending);
        }
        self.blocks
    }
}

struct Reader<'a> {
    base: Option<Url>,
    assets: &'a HashSet<String>,
    seen_ids: RefCell<HashSet<String>>,
}

impl<'a> Reader<'a> {
    fn new(base_url: &str, assets: &'a HashSet<String>) -> Reader<'a> {
        Reader {
            base: Url::parse(base_url).ok(),
            assets,
            seen_ids: RefCell::new(HashSet::new()),
        }
    }

    fn anchor_of(&self, node: &NodeRef) -> Option<String> {
        let id = anchor_id(node.attr_value("id")?.as_str());
        if id.is_empty() || !self.seen_ids.borrow_mut().insert(id.clone()) {
            return None;
        }
        Some(id)
    }

    fn anchor_into(&self, node: &NodeRef, pending: &mut Vec<String>) {
        if let Some(id) = self.anchor_of(node) {
            pending.push(id);
        }
    }

    fn resolve(&self, address: &str) -> String {
        match Url::parse(address) {
            Ok(url) => url.to_string(),
            Err(_) => self
                .base
                .as_ref()
                .and_then(|base| base.join(address).ok())
                .map(|url| url.to_string())
                .unwrap_or_else(|| address.to_string()),
        }
    }

    fn blocks_into(&self, parent: &NodeRef, out: &mut Blocks) {
        for child in parent.children() {
            self.block_node(&child, out);
        }
    }

    fn blocks_of(&self, node: &NodeRef) -> Vec<Block> {
        let mut blocks = Blocks::default();
        self.anchor_into(node, &mut blocks.pending);
        self.blocks_into(node, &mut blocks);
        blocks.finish()
    }

    fn block_node(&self, node: &NodeRef, out: &mut Blocks) {
        if let NodeData::Text(text) = node.data() {
            push_text(&text.borrow(), &mut out.run, &mut out.space);
            return;
        }
        let Some(name) = node.element_name() else {
            return;
        };
        if is_skipped(name) {
            return;
        }
        if is_inline(name) {
            if !matches!(name, "a" | "code" | "samp" | "tt" | "math" | "img" | "br") && has_block_descendant(node) {
                if let Some(id) = self.anchor_of(node) {
                    if out.run.is_empty() {
                        out.pending.push(id);
                    } else {
                        out.run.push(Inline::Anchor { id });
                    }
                }
                self.blocks_into(node, out);
                return;
            }
            self.inline_node(node, &mut out.run, &mut out.space);
            return;
        }
        if let Some(level) = heading_level(name) {
            out.flush();
            let id = self.anchor_of(node);
            let content = self.heading_inlines_of(node);
            if has_content(&content) {
                out.push_named(id, BlockKind::Heading { level, content });
            } else {
                out.left_out(id);
                out.pending.extend(anchors_in(&content));
            }
            return;
        }
        match name {
            "ul" | "ol" => {
                out.flush();
                let id = self.anchor_of(node);
                let items = self.list_items(node);
                if items.is_empty() {
                    return out.left_out(id);
                }
                let start = node
                    .attr_value("start")
                    .and_then(|start| start.trim().parse::<u32>().ok())
                    .unwrap_or(1);
                out.push_named(
                    id,
                    BlockKind::List {
                        ordered: name == "ol",
                        start,
                        items,
                    },
                );
            }
            "pre" => {
                out.flush();
                let id = self.anchor_of(node);
                let mut text = String::new();
                preformatted_text(node, &mut text);
                if text.trim().is_empty() {
                    return out.left_out(id);
                }
                let language = code_language(node);
                out.push_named(id, BlockKind::Code { language, text });
            }
            "blockquote" => {
                out.flush();
                let id = self.anchor_of(node);
                let mut blocks = Blocks::default();
                self.blocks_into(node, &mut blocks);
                let blocks = blocks.finish();
                if blocks.is_empty() {
                    return out.left_out(id);
                }
                out.push_named(id, BlockKind::Quote { blocks });
            }
            "dl" => {
                out.flush();
                let id = self.anchor_of(node);
                let mut entries = vec![];
                self.definitions_into(node, &mut entries);
                if entries.is_empty() {
                    return out.left_out(id);
                }
                self.push_definitions(id, entries, out);
            }
            "table" => {
                out.flush();
                let id = self.anchor_of(node);
                self.table_into(id, node, out);
            }
            "hr" => {
                out.flush();
                let id = self.anchor_of(node);
                out.push_named(id, BlockKind::Rule);
            }
            "p" | "figcaption" => {
                out.flush();
                out.paragraph_id = self.anchor_of(node);
                self.blocks_into(node, out);
                out.flush();
                let left_out = out.paragraph_id.take();
                out.left_out(left_out);
            }
            _ if is_container(name) => {
                out.flush();
                self.anchor_into(node, &mut out.pending);
                self.blocks_into(node, out);
                out.flush();
            }
            _ => {
                if let Some(id) = self.anchor_of(node) {
                    out.run.push(Inline::Anchor { id });
                }
                self.blocks_into(node, out);
            }
        }
    }

    fn list_items(&self, list: &NodeRef) -> Vec<Vec<Block>> {
        let mut items: Vec<Blocks> = vec![];
        for child in list.children() {
            if child.element_name() == Some("li") {
                let mut item = Blocks::default();
                self.anchor_into(&child, &mut item.pending);
                self.blocks_into(&child, &mut item);
                items.push(item);
                continue;
            }
            let is_blank_text = child.as_text().is_some_and(|text| text.borrow().trim().is_empty());
            if is_blank_text || child.as_element().is_none() && child.as_text().is_none() {
                continue;
            }
            if items.is_empty() {
                items.push(Blocks::default());
            }
            self.block_node(&child, items.last_mut().unwrap());
        }
        items
            .into_iter()
            .map(Blocks::finish)
            .filter(|item| !item.is_empty())
            .collect()
    }

    fn push_definitions(&self, mut id: Option<String>, entries: Vec<Definition>, out: &mut Blocks) {
        let first_term = entries
            .iter()
            .position(|entry| matches!(entry, Definition::Term { .. }))
            .unwrap_or(entries.len());
        let mut iter = entries.into_iter();
        for entry in iter.by_ref().take(first_term) {
            if let Definition::Description { blocks } = entry {
                out.left_out(id.take());
                for block in blocks {
                    out.push_block(block);
                }
            }
        }
        let mut remaining: Vec<Definition> = iter.collect();
        if remaining.is_empty() {
            out.left_out(id);
            return;
        }
        let last_description = remaining
            .iter()
            .rposition(|entry| matches!(entry, Definition::Description { .. }));
        let trailing = match last_description {
            Some(index) => remaining.split_off(index + 1),
            None => std::mem::take(&mut remaining),
        };
        if !remaining.is_empty() {
            out.push_named(id.take(), BlockKind::Definitions { entries: remaining });
        }
        for entry in trailing {
            if let Definition::Term { content } = entry {
                out.push_named(id.take(), BlockKind::Paragraph { content });
            }
        }
        out.left_out(id);
    }

    fn definitions_into(&self, list: &NodeRef, entries: &mut Vec<Definition>) {
        for child in list.children() {
            match child.element_name() {
                Some("dt") => {
                    let mut content = self.inlines_of(&child);
                    if let Some(id) = self.anchor_of(&child) {
                        content.insert(0, Inline::Anchor { id });
                    }
                    if has_content(&content) {
                        entries.push(Definition::Term { content });
                    }
                }
                Some("dd") => {
                    let blocks = self.blocks_of(&child);
                    if !blocks.is_empty() {
                        entries.push(Definition::Description { blocks });
                    }
                }
                Some(_) if child.select_first("dt, dd").is_ok() => self.definitions_into(&child, entries),
                _ => {
                    let mut blocks = Blocks::default();
                    self.block_node(&child, &mut blocks);
                    let blocks = blocks.finish();
                    if !blocks.is_empty() {
                        entries.push(Definition::Description { blocks });
                    }
                }
            }
        }
    }

    fn table_into(&self, id: Option<String>, table: &NodeRef, out: &mut Blocks) {
        let belongs_here = |node: &NodeRef| {
            node.ancestors()
                .find(|ancestor| ancestor.element_name() == Some("table"))
                .is_some_and(|closest| closest == *table)
        };
        let mut caption = vec![];
        let mut rows = vec![];
        for descendant in table.descendants() {
            match descendant.element_name() {
                Some("caption") if belongs_here(&descendant) => caption = self.inlines_of(&descendant),
                Some("tr") if belongs_here(&descendant) => {
                    let cells: Vec<Cell> = descendant
                        .children()
                        .filter(|cell| matches!(cell.element_name(), Some("td") | Some("th")))
                        .map(|cell| {
                            let mut content = self.inlines_of(&cell);
                            if let Some(id) = self.anchor_of(&cell) {
                                content.insert(0, Inline::Anchor { id });
                            }
                            Cell {
                                header: cell.element_name() == Some("th"),
                                content,
                            }
                        })
                        .collect();
                    if !cells.is_empty() {
                        rows.push(cells);
                    }
                }
                _ => {}
            }
        }
        if !rows.is_empty() {
            out.push_named(id, BlockKind::Table { caption, rows });
        } else if has_content(&caption) {
            out.push_named(id, BlockKind::Paragraph { content: caption });
        } else {
            out.left_out(id);
        }
    }

    fn inlines_of(&self, node: &NodeRef) -> Vec<Inline> {
        let mut run = vec![];
        let mut space = true;
        for child in node.children() {
            self.inline_node(&child, &mut run, &mut space);
        }
        tidy(run)
    }

    fn heading_inlines_of(&self, node: &NodeRef) -> Vec<Inline> {
        let mut run = vec![];
        let mut space = true;
        for child in node.children() {
            if is_heading_permalink(&child) {
                if let Some(id) = self.anchor_of(&child) {
                    run.push(Inline::Anchor { id });
                }
                continue;
            }
            self.inline_node(&child, &mut run, &mut space);
        }
        tidy(run)
    }

    fn inline_node(&self, node: &NodeRef, run: &mut Vec<Inline>, space: &mut bool) {
        if let NodeData::Text(text) = node.data() {
            push_text(&text.borrow(), run, space);
            return;
        }
        let Some(name) = node.element_name() else {
            return;
        };
        if is_skipped(name) {
            return;
        }
        if let Some(id) = self.anchor_of(node) {
            run.push(Inline::Anchor { id });
        }
        let style = match name {
            "strong" | "b" => Some(Style::Strong),
            "em" | "i" | "cite" | "dfn" | "var" => Some(Style::Emphasis),
            "del" | "s" | "strike" => Some(Style::Strikethrough),
            "sup" => Some(Style::Superscript),
            "sub" => Some(Style::Subscript),
            "kbd" => Some(Style::Keyboard),
            _ => None,
        };
        if let Some(style) = style {
            if let Some((content, trailing)) = self.marked_up(node, run, space) {
                run.push(Inline::Styled { style, content });
                append_inlines(run, trailing);
            }
            return;
        }
        match name {
            "br" => {
                run.push(Inline::LineBreak);
                *space = true;
            }
            "math" => {
                if let Some(formula) = formula(node) {
                    run.push(formula);
                    *space = false;
                }
            }
            "code" | "samp" | "tt" => {
                let text = node.text_contents();
                if !text.trim().is_empty() {
                    run.push(Inline::Code { text });
                    *space = false;
                }
            }
            "a" => {
                let href = node.attr_value("href").unwrap_or_default();
                let href = href.trim();
                if href.is_empty() || runs_a_script(href) || is_empty_scheme_link(href) {
                    self.inline_children(node, run, space);
                    return;
                }
                let resolved = self.resolve(href);
                if self.base.is_some() && Url::parse(&resolved).is_err() {
                    self.inline_children(node, run, space);
                    return;
                }
                if let Some((content, trailing)) = self.marked_up(node, run, space) {
                    run.push(Inline::Link {
                        href: resolved,
                        content,
                    });
                    append_inlines(run, trailing);
                }
            }
            "img" => {
                let copies = image_copies(node);
                let Some(src) = copies.first().map(String::as_str) else {
                    return;
                };
                let source = if self.assets.contains(src) {
                    ImageSource::Asset { path: src.to_string() }
                } else {
                    ImageSource::Remote {
                        url: self.resolve(src),
                        smaller: copies[1..].iter().map(|copy| self.resolve(copy)).collect(),
                    }
                };
                let alt = node.attr_value("alt").unwrap_or_default();
                run.push(Inline::Image {
                    source,
                    alt: normalize_text(alt.as_str()),
                });
                *space = false;
            }
            _ if is_block_level(name) => {
                push_space(run, space);
                self.inline_children(node, run, space);
                push_space(run, space);
            }
            _ => self.inline_children(node, run, space),
        }
    }

    fn inline_children(&self, node: &NodeRef, run: &mut Vec<Inline>, space: &mut bool) {
        for child in node.children() {
            self.inline_node(&child, run, space);
        }
    }

    fn marked_up(&self, node: &NodeRef, run: &mut Vec<Inline>, space: &mut bool) -> Option<(Vec<Inline>, Vec<Inline>)> {
        let mut content = vec![];
        self.inline_children(node, &mut content, space);
        if !has_content(&content) {
            append_inlines(run, content);
            return None;
        }
        let (leading, trailing) = take_edges(&mut content);
        append_inlines(run, leading);
        Some((content, trailing))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_plugins::html::{image_src_as_is, Html};

    fn read(html: &str) -> String {
        let doc = parse_html_document(html);
        let body = doc.select_first("body").unwrap();
        let blocks = read_blocks(body.as_node(), "", &HashSet::new());
        Html {
            href: &|href| href.to_string(),
            image_src: &image_src_as_is,
        }
        .blocks(&blocks)
    }

    #[test]
    fn elements_no_format_knows_leave_their_content_in_place() {
        assert_eq!(
            read(concat!(
                r#"<div><p>one <mark>two</mark> three</p>"#,
                r#"<section><p>four</p></section>"#,
                r#"<figure id="listing-1"><pre>five</pre><figcaption>six</figcaption></figure>"#,
                r#"<p>seven <time id="when">eight</time> nine</p><video></video></div>"#,
            )),
            concat!(
                r#"<p>one two three</p><p>four</p>"#,
                r#"<div id="listing-1"></div><pre><code>five</code></pre><p>six</p>"#,
                r#"<p>seven <span id="when"></span>eight nine</p>"#,
            )
        );
    }

    #[test]
    fn blocks_inside_links_and_code_join_their_text() {
        assert_eq!(
            read(concat!(
                r#"<figure><a href="big.png"><div><div id="pic"><img src="small.png" alt=""></div></div></a>"#,
                r#"<figcaption>Figure 1</figcaption></figure><div><p>kept</p></div>"#,
                r#"<pre><p><a href="x">run</a></p>let a = 1;</pre>"#,
            )),
            concat!(
                r#"<p><a href="big.png"><span id="pic"></span><img src="small.png" alt="" /></a></p>"#,
                r#"<p>Figure 1</p><p>kept</p><pre><code>run"#,
                "\nlet a = 1;</code></pre>",
            )
        );
    }

    #[test]
    fn repeated_ids_and_stray_list_content_are_repaired() {
        assert_eq!(
            read(concat!(
                r#"<p id="a">one</p><p id="a">two</p>"#,
                r#"<ul><p>before</p> <li>first</li> <div>note</div>text<li>second</li><ol><li>inner</li></ol></ul>"#,
            )),
            concat!(
                r#"<p id="a">one</p><p>two</p>"#,
                r#"<ul><li>before</li><li>first<p>note</p><p>text</p></li><li>second<ol><li>inner</li></ol></li></ul>"#,
            )
        );
    }

    #[test]
    fn definition_lists_hold_only_terms_and_descriptions() {
        assert_eq!(
            read(concat!(
                r#"<dl><p></p><dt>Scale</dt><dd>671B</dd><p></p>"#,
                r#"<div><dt>Date</dt><div><dd>2024</dd></div></div><p>a note</p>loose<p><img src="a.png"></p></dl>"#,
            )),
            concat!(
                r#"<dl><dt>Scale</dt><dd><p>671B</p></dd><dt>Date</dt><dd><p>2024</p></dd>"#,
                r#"<dd><p>a note</p></dd><dd><p>loose</p></dd><dd><p><img src="a.png" alt="" /></p></dd></dl>"#,
            )
        );
    }

    #[test]
    fn site_styling_goes_and_code_languages_stay() {
        assert_eq!(
            read(concat!(
                r#"<div class="post-body" style="color:red"><p class="lead" id="first.one">Text</p><p id="2 b">B</p>"#,
                r#"<pre lang="Swift" class="hljs">let a = 1</pre>"#,
                r#"<pre><code class="hljs lang-rust">fn a() {}</code></pre>"#,
                r#"<pre lang="none">plain</pre></div>"#,
            )),
            concat!(
                r#"<p id="first.one">Text</p><p id="id-2-b">B</p>"#,
                r#"<pre><code class="language-swift">let a = 1</code></pre>"#,
                r#"<pre><code class="language-rust">fn a() {}</code></pre>"#,
                r#"<pre><code>plain</code></pre>"#,
            )
        );
    }

    #[test]
    fn an_image_is_its_largest_copy_with_the_smaller_ones_after_it() {
        let doc = parse_html_document(concat!(
            r#"<p><img src="a-650.png" srcset="a-650.png 650w, a-480.png 480w, a.png 685w" alt="a">"#,
            r#"<img src="b.png" srcset="b@2x.png 2x" alt="b"><img src="c.png" alt="c">"#,
            r#"<img srcset="d-small.png 1x, d-large.png 3x" alt="d">"#,
            r#"<img srcset="e/w_480,q_80/e.png 480w,e/w_960,q_80/e.png 960w, e/plain.png" alt="e"></p>"#,
        ));
        let blocks = read_blocks(
            doc.select_first("body").unwrap().as_node(),
            "https://example.com/",
            &HashSet::new(),
        );
        let mut sources = vec![];
        visit_inlines(&blocks, &mut |inline| {
            if let Inline::Image {
                source: ImageSource::Remote { url, smaller },
                ..
            } = inline
            {
                sources.push((
                    url.trim_start_matches("https://example.com/").to_string(),
                    smaller
                        .iter()
                        .map(|copy| copy.trim_start_matches("https://example.com/").to_string())
                        .collect::<Vec<_>>(),
                ));
            }
        });
        let copies = |url: &str, smaller: &[&str]| {
            (
                url.to_string(),
                smaller.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            sources,
            [
                copies("a.png", &["a-650.png", "a-480.png"]),
                copies("b@2x.png", &["b.png"]),
                copies("c.png", &[]),
                copies("d-large.png", &["d-small.png"]),
                copies("e/w_960,q_80/e.png", &["e/w_480,q_80/e.png"]),
            ]
        );
    }

    #[test]
    fn broken_local_links_keep_their_formatted_labels() {
        assert_eq!(
            read(r##"<p>See <a href="#gone">the <code>old</code> API</a> or <em><a href="#">here</a></em>.</p>"##),
            "<p>See the <code>old</code> API or <em>here</em>.</p>"
        );
    }

    #[test]
    fn local_links_are_checked_against_the_whole_chapter() {
        let blocks = read_html(
            r##"<p><a href="one#gone">Gone</a> <a href="#part%202">Next</a> <a href="two#gone">Other</a></p>
                <h2 id="part 2">Part two</h2>"##,
            "https://example.com/one",
            &HashSet::new(),
        );
        let mut links = vec![];
        visit_inlines(&blocks, &mut |inline| {
            if let Inline::Link { href, .. } = inline {
                links.push(href.clone());
            }
        });
        assert_eq!(
            links,
            ["https://example.com/one#part%202", "https://example.com/two#gone"]
        );
    }

    #[test]
    fn addresses_resolve_against_the_page_and_assets_are_found() {
        let doc = parse_html_document(
            r##"<p id="top"><a href="two#part">two</a> <a href="#top">top</a> <img src="Images/a.png" alt="a"> <img src="b.png" alt="b"></p>"##,
        );
        let assets: HashSet<String> = vec!["Images/a.png".to_string()].into_iter().collect();
        let blocks = read_blocks(
            doc.select_first("body").unwrap().as_node(),
            "https://example.com/guide/one",
            &assets,
        );
        let mut found = vec![];
        visit_inlines(&blocks, &mut |inline| match inline {
            Inline::Link { href, .. } => found.push(href.clone()),
            Inline::Image {
                source: ImageSource::Asset { path },
                ..
            } => found.push(format!("asset {}", path)),
            Inline::Image {
                source: ImageSource::Remote { url, .. },
                ..
            } => found.push(format!("remote {}", url)),
            _ => {}
        });
        assert_eq!(
            found,
            [
                "https://example.com/guide/two#part",
                "https://example.com/guide/one#top",
                "asset Images/a.png",
                "remote https://example.com/guide/b.png",
            ]
        );
    }

    #[test]
    fn preformatted_blocks_keep_line_breaks_across_div_wrappers_and_mdn_brush_language() {
        let blocks = read_html(
            r#"<pre class="brush: js notranslate"><code><div>function f() {</div><div>  return 1;</div><div>}</div></code></pre>"#,
            "https://example.com/",
            &HashSet::new(),
        );
        let [Block {
            kind: BlockKind::Code { language, text },
            ..
        }] = blocks.as_slice()
        else {
            panic!("expected code block, got {blocks:?}");
        };
        assert_eq!(language, "js");
        assert_eq!(text, "function f() {\n  return 1;\n}");
    }

    #[test]
    fn heading_permalink_symbols_are_stripped() {
        assert_eq!(
            read(
                r##"<h2 id="more-on-lists">5.1. More on Lists<a class="headerlink" href="#more-on-lists" title="Link to this heading">¶</a></h2>"##
            ),
            r##"<h2 id="more-on-lists">5.1. More on Lists</h2>"##
        );
    }

    #[test]
    fn blocks_inside_inline_wrappers_keep_their_paragraph_breaks() {
        assert_eq!(
            read(r#"<span>July 2023<p>First paragraph.</p><p>Second paragraph.</p></span>"#),
            "<p>July 2023</p><p>First paragraph.</p><p>Second paragraph.</p>"
        );
    }

    #[test]
    fn definition_lists_without_leading_terms_or_trailing_descriptions_stay_valid_html() {
        assert_eq!(
            read(r#"<dl id="eq-1"><dd><p>Equation</p></dd></dl>"#),
            r#"<div id="eq-1"></div><p>Equation</p>"#
        );
        assert_eq!(
            read(r#"<dl><dd>Before</dd><dt>Term</dt><dd>Body</dd><dt>Trailing</dt></dl>"#),
            "<p>Before</p><dl><dt>Term</dt><dd><p>Body</p></dd></dl><p>Trailing</p>"
        );
    }

    #[test]
    fn empty_scheme_links_unwrap_to_their_text() {
        assert_eq!(
            read(r#"<p>Email: <a href="mailto:">author@example.com</a> and <a href="tel:">555</a>.</p>"#),
            "<p>Email: author@example.com and 555.</p>"
        );
    }
}

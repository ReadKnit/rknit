//! Document traversal and inspection helpers for sources and renderers:
//! flattening sections in reading order, resolving missing-page placeholders,
//! sanitizing anchor IDs, visiting inline nodes, and extracting plain text.

use crate::ir::{Block, BlockKind, Definition, Document, Inline, Missing, MissingKind, Section};

/// Returns every section of `document` in reading order, including nested
/// subsections. A section's 1-based index in this list is its display order.
pub fn sections_in_order(document: &Document) -> Vec<&Section> {
    fn collect<'a>(sections: &'a [Section], out: &mut Vec<&'a Section>) {
        for section in sections {
            out.push(section);
            collect(&section.sections, out);
        }
    }
    let mut out = vec![];
    collect(&document.sections, &mut out);
    out
}

/// Returns the [`Missing`] page record corresponding to `section`, if its
/// source page failed to fetch and `section` is an empty placeholder.
pub fn missing_page<'a>(document: &'a Document, section: &Section) -> Option<&'a Missing> {
    document
        .missing
        .iter()
        .find(|item| item.kind == MissingKind::Page && item.address == section.attribution.source)
}

/// Returns `true` if no pages were fetched for `document` (either it has no
/// sections or every section is a missing-page placeholder).
pub fn has_no_page(document: &Document) -> bool {
    sections_in_order(document)
        .into_iter()
        .all(|section| missing_page(document, section).is_some())
}

/// Converts `raw` into an ASCII anchor id: letters, digits, `-`, `_` and `.`,
/// starting with a letter (prefixed with `id-` when needed). Leading and
/// trailing whitespace is trimmed, blank input returns an empty string, and
/// any other character becomes `-`.
pub fn anchor_id(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned.starts_with(|c: char| c.is_ascii_alphabetic()) {
        cleaned
    } else {
        format!("id-{}", cleaned)
    }
}

fn visit_inline(inline: &Inline, visit: &mut impl FnMut(&Inline)) {
    visit(inline);
    if let Inline::Styled { content, .. } | Inline::Link { content, .. } = inline {
        content.iter().for_each(|inline| visit_inline(inline, visit));
    }
}

fn visit_inline_mut(inline: &mut Inline, visit: &mut impl FnMut(&mut Inline)) {
    visit(inline);
    if let Inline::Styled { content, .. } | Inline::Link { content, .. } = inline {
        content.iter_mut().for_each(|inline| visit_inline_mut(inline, visit));
    }
}

/// Visits every [`Inline`] in `blocks` (including nested inlines) in reading
/// order.
pub fn visit_inlines(blocks: &[Block], visit: &mut impl FnMut(&Inline)) {
    fn inlines(content: &[Inline], visit: &mut impl FnMut(&Inline)) {
        content.iter().for_each(|inline| visit_inline(inline, visit))
    }
    for block in blocks {
        match &block.kind {
            BlockKind::Heading { content, .. } | BlockKind::Paragraph { content } => inlines(content, visit),
            BlockKind::List { items, .. } => items.iter().for_each(|item| visit_inlines(item, visit)),
            BlockKind::Quote { blocks } => visit_inlines(blocks, visit),
            BlockKind::Definitions { entries } => {
                for entry in entries {
                    match entry {
                        Definition::Term { content } => inlines(content, visit),
                        Definition::Description { blocks } => visit_inlines(blocks, visit),
                    }
                }
            }
            BlockKind::Table { caption, rows } => {
                inlines(caption, visit);
                rows.iter().flatten().for_each(|cell| inlines(&cell.content, visit));
            }
            BlockKind::Code { .. } | BlockKind::Rule => {}
        }
    }
}

/// Mutably visits every [`Inline`] in `blocks` (including nested inlines) in
/// reading order.
pub fn visit_inlines_mut(blocks: &mut [Block], visit: &mut impl FnMut(&mut Inline)) {
    fn inlines(content: &mut [Inline], visit: &mut impl FnMut(&mut Inline)) {
        content.iter_mut().for_each(|inline| visit_inline_mut(inline, visit))
    }
    for block in blocks {
        match &mut block.kind {
            BlockKind::Heading { content, .. } | BlockKind::Paragraph { content } => inlines(content, visit),
            BlockKind::List { items, .. } => items.iter_mut().for_each(|item| visit_inlines_mut(item, visit)),
            BlockKind::Quote { blocks } => visit_inlines_mut(blocks, visit),
            BlockKind::Definitions { entries } => {
                for entry in entries {
                    match entry {
                        Definition::Term { content } => inlines(content, visit),
                        Definition::Description { blocks } => visit_inlines_mut(blocks, visit),
                    }
                }
            }
            BlockKind::Table { caption, rows } => {
                inlines(caption, visit);
                rows.iter_mut()
                    .flatten()
                    .for_each(|cell| inlines(&mut cell.content, visit));
            }
            BlockKind::Code { .. } | BlockKind::Rule => {}
        }
    }
}

/// Extracts plain text from `content` without markup, using each image's
/// `alt` text as its text representation.
pub fn inlines_text(content: &[Inline]) -> String {
    fn write(content: &[Inline], out: &mut String, after_image: &mut bool) {
        for inline in content {
            match inline {
                Inline::Text { text } | Inline::Code { text } | Inline::Math { text, .. } => {
                    if !text.is_empty() {
                        out.push_str(text);
                        *after_image = false;
                    }
                }
                Inline::Image { alt, .. } => {
                    if !alt.is_empty() {
                        if *after_image {
                            out.push(' ');
                        }
                        out.push_str(alt);
                        *after_image = true;
                    }
                }
                Inline::Styled { content, .. } | Inline::Link { content, .. } => {
                    write(content, out, after_image);
                }
                Inline::LineBreak => {
                    out.push('\n');
                    *after_image = false;
                }
                Inline::Anchor { .. } => {}
            }
        }
    }
    let mut out = String::new();
    let mut after_image = false;
    write(content, &mut out, &mut after_image);
    out
}

/// Extracts plain text from `blocks` without markup, separating blocks with
/// blank lines.
pub fn plain_text(blocks: &[Block]) -> String {
    let mut parts: Vec<String> = vec![];
    for block in blocks {
        let text = match &block.kind {
            BlockKind::Heading { content, .. } | BlockKind::Paragraph { content } => inlines_text(content),
            BlockKind::List { items, .. } => items.iter().map(|item| plain_text(item)).collect::<Vec<_>>().join("\n"),
            BlockKind::Quote { blocks } => plain_text(blocks),
            BlockKind::Code { text, .. } => text.clone(),
            BlockKind::Definitions { entries } => entries
                .iter()
                .map(|entry| match entry {
                    Definition::Term { content } => inlines_text(content),
                    Definition::Description { blocks } => plain_text(blocks),
                })
                .collect::<Vec<_>>()
                .join("\n"),
            BlockKind::Table { caption, rows } => {
                let mut lines = vec![inlines_text(caption)];
                lines.extend(rows.iter().map(|row| {
                    row.iter()
                        .map(|cell| inlines_text(&cell.content))
                        .collect::<Vec<_>>()
                        .join("\t")
                }));
                lines.retain(|line| !line.is_empty());
                lines.join("\n")
            }
            BlockKind::Rule => String::new(),
        };
        if !text.is_empty() {
            parts.push(text);
        }
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::ImageSource;

    fn image(alt: &str) -> Inline {
        Inline::Image {
            source: ImageSource::Asset {
                path: "Images/diagram.png".to_string(),
            },
            alt: alt.to_string(),
        }
    }

    #[test]
    fn plain_text_includes_image_descriptions_and_skips_empty_ones() {
        let blocks = vec![
            Block::paragraph(vec![Inline::text("Before the figure.")]),
            Block::paragraph(vec![image("A pie chart of five slices")]),
            Block::paragraph(vec![image("")]),
            Block::paragraph(vec![
                Inline::Link {
                    href: "one".to_string(),
                    content: vec![image("First badge")],
                },
                Inline::Link {
                    href: "two".to_string(),
                    content: vec![image("Second badge")],
                },
            ]),
        ];
        assert_eq!(
            plain_text(&blocks),
            "Before the figure.\n\nA pie chart of five slices\n\nFirst badge Second badge"
        );
    }
}

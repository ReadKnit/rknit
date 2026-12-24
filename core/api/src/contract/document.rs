use crate::ir::{Block, BlockKind, Definition, Document, Inline, Missing, MissingKind, Section};

/// One-based section numbers in document order, including nested sections.
pub const SECTION_NUMBERS: std::ops::RangeInclusive<u32> = 1..=u32::MAX;

/// Check that every section has a number without allocating a flattened copy.
pub fn section_count(document: &Document) -> super::Result<u32> {
    fn count(sections: &[Section]) -> usize {
        sections.len() + sections.iter().map(|section| count(&section.sections)).sum::<usize>()
    }
    u32::try_from(count(&document.sections))
        .map_err(|_| super::Error::new("Too many sections for 32-bit section numbers"))
}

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

pub fn missing_page<'a>(document: &'a Document, section: &Section) -> Option<&'a Missing> {
    document
        .missing
        .iter()
        .find(|item| item.kind == MissingKind::Page && item.address == section.attribution.source)
}

pub fn has_no_page(document: &Document) -> bool {
    fn all_missing(document: &Document, sections: &[Section]) -> bool {
        sections
            .iter()
            .all(|section| missing_page(document, section).is_some() && all_missing(document, &section.sections))
    }
    all_missing(document, &document.sections)
}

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

pub fn visit_inlines(blocks: &[Block], visit: &mut impl FnMut(&Inline)) {
    visit_content(blocks, &mut |_| {}, visit);
}

pub(super) fn visit_content(blocks: &[Block], visit_block: &mut impl FnMut(&Block), visit: &mut impl FnMut(&Inline)) {
    fn inlines(content: &[Inline], visit: &mut impl FnMut(&Inline)) {
        content.iter().for_each(|inline| visit_inline(inline, visit))
    }
    for block in blocks {
        visit_block(block);
        match &block.kind {
            BlockKind::Heading { content, .. } | BlockKind::Paragraph { content } => inlines(content, visit),
            BlockKind::List { items, .. } => items.iter().for_each(|item| visit_content(item, visit_block, visit)),
            BlockKind::Quote { blocks } => visit_content(blocks, visit_block, visit),
            BlockKind::Definitions { entries } => {
                for entry in entries {
                    match entry {
                        Definition::Term { content } => inlines(content, visit),
                        Definition::Description { blocks } => visit_content(blocks, visit_block, visit),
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

pub fn visit_inlines_mut(blocks: &mut [Block], visit: &mut impl FnMut(&mut Inline)) {
    visit_content_mut(blocks, &mut |_| {}, visit);
}

/// Visit each block before descending into its nested blocks and inlines.
pub fn visit_content_mut(
    blocks: &mut [Block],
    visit_block: &mut impl FnMut(&mut Block),
    visit: &mut impl FnMut(&mut Inline),
) {
    visit_runs_mut(blocks, visit_block, &mut |content| {
        content.iter_mut().for_each(|inline| visit_inline_mut(inline, visit))
    });
}

pub(super) fn visit_runs_mut(
    blocks: &mut [Block],
    visit_block: &mut impl FnMut(&mut Block),
    visit: &mut impl FnMut(&mut Vec<Inline>),
) {
    for block in blocks {
        visit_block(block);
        match &mut block.kind {
            BlockKind::Heading { content, .. } | BlockKind::Paragraph { content } => visit(content),
            BlockKind::List { items, .. } => items
                .iter_mut()
                .for_each(|item| visit_runs_mut(item, visit_block, visit)),
            BlockKind::Quote { blocks } => visit_runs_mut(blocks, visit_block, visit),
            BlockKind::Definitions { entries } => {
                for entry in entries {
                    match entry {
                        Definition::Term { content } => visit(content),
                        Definition::Description { blocks } => visit_runs_mut(blocks, visit_block, visit),
                    }
                }
            }
            BlockKind::Table { caption, rows } => {
                visit(caption);
                rows.iter_mut().flatten().for_each(|cell| visit(&mut cell.content));
            }
            BlockKind::Code { .. } | BlockKind::Rule => {}
        }
    }
}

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

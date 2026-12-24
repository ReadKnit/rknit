use super::document::{visit_content, visit_runs_mut};
use crate::contract::{anchor_id, sections_in_order, SECTION_NUMBERS};
use crate::ir::{Block, Document, Inline, Section};
use std::collections::{HashMap, HashSet};
use url::Url;

pub fn page_key(address: &str) -> String {
    match Url::parse(address) {
        Ok(mut url) => {
            url.set_fragment(None);
            url.to_string()
        }
        Err(_) => address.split('#').next().unwrap_or_default().to_string(),
    }
}

pub struct Links {
    files: HashMap<String, Page>,
}

struct Page {
    order: u32,
    file: String,
    anchors: HashSet<String>,
}

fn anchors_in(blocks: &[Block]) -> HashSet<String> {
    let mut anchors = HashSet::new();
    let mut inline_ids = Vec::new();
    visit_content(
        blocks,
        &mut |block| anchors.extend(block.id.iter().chain(&block.anchors).cloned()),
        &mut |inline| {
            if let Inline::Anchor { id } = inline {
                inline_ids.push(id.clone());
            }
        },
    );
    anchors.extend(inline_ids);
    anchors
}

fn fragment_id(href: &str) -> String {
    let fragment = href.split_once('#').map(|(_, fragment)| fragment).unwrap_or("");
    anchor_id(&percent_encoding::percent_decode_str(fragment).decode_utf8_lossy())
}

/// Unwrap broken links after all anchors, including forward references, are known.
pub fn unwrap_missing_local_links(blocks: &mut [Block], source: &str) {
    fn unwrap_links(run: &mut Vec<Inline>, missing: &impl Fn(&str) -> bool) {
        for i in (0..run.len()).rev() {
            match &mut run[i] {
                Inline::Styled { content, .. } => unwrap_links(content, missing),
                Inline::Link { href, content } if missing(href) => {
                    let label = std::mem::take(content);
                    run.splice(i..=i, label);
                }
                _ => {}
            }
        }
    }

    let page = page_key(source);
    let anchors = anchors_in(blocks);
    let missing = |href: &str| href.contains('#') && page_key(href) == page && !anchors.contains(&fragment_id(href));
    visit_runs_mut(blocks, &mut |_| {}, &mut |run| unwrap_links(run, &missing));
}

#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub order: u32,
    pub file: String,
    pub id: Option<String>,
}

impl Links {
    pub fn new(document: &Document, file_of: impl Fn(u32, &Section) -> String) -> Links {
        Self::from_sections(&sections_in_order(document), file_of)
    }

    /// Build a link index from sections already in reading order.
    pub fn from_sections(sections: &[&Section], file_of: impl Fn(u32, &Section) -> String) -> Links {
        Links {
            files: sections
                .iter()
                .copied()
                .zip(SECTION_NUMBERS)
                .filter(|(section, _)| !section.attribution.source.is_empty())
                .map(|(section, order)| {
                    let page = Page {
                        order,
                        file: file_of(order, section),
                        anchors: anchors_in(&section.blocks),
                    };
                    (page_key(&section.attribution.source), page)
                })
                .collect(),
        }
    }

    pub fn target(&self, href: &str) -> Option<Target> {
        let page = self.files.get(&page_key(href))?;
        let id = fragment_id(href);
        Some(Target {
            order: page.order,
            file: page.file.clone(),
            id: (!id.is_empty() && page.anchors.contains(&id)).then_some(id),
        })
    }

    pub fn localize(&self, href: &str, file: &str) -> String {
        match self.target(href) {
            None => href.to_string(),
            Some(Target {
                file: target, id: None, ..
            }) => target,
            Some(Target {
                file: target,
                id: Some(id),
                ..
            }) if target == file => format!("#{}", id),
            Some(Target {
                file: target,
                id: Some(id),
                ..
            }) => format!("{}#{}", target, id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{Attribution, Block, BlockKind, Inline};

    fn section(source: &str) -> Section {
        Section {
            attribution: Attribution {
                source: source.to_string(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn missing_cross_chapter_anchors_fall_back_to_the_destination_page() {
        let mut first = section("https://example.com/one");
        first.blocks.push(Block {
            id: Some("intro".into()),
            ..Block::paragraph(vec![Inline::text("Introduction")])
        });
        let document = Document {
            sections: vec![first, section("https://example.com/two")],
            ..Default::default()
        };
        let links = Links::new(&document, |order, _| format!("{order}.html"));
        let localize = |href: &str| links.localize(href, "1.html");
        assert_eq!(localize("https://example.com/two#intro"), "2.html");
        assert_eq!(localize("https://example.com/two#"), "2.html");
        assert_eq!(localize("https://example.com/one#intro"), "#intro");
        assert_eq!(
            localize("https://elsewhere.org/#missing"),
            "https://elsewhere.org/#missing"
        );
    }

    #[test]
    fn links_between_sections_point_at_the_renderers_files() {
        let mut one = section("https://example.com/guide/one");
        one.blocks
            .push(Block::paragraph(vec![Inline::Anchor { id: "top-1".into() }]));
        let mut two = section("https://example.com/guide/two#intro");
        two.blocks.push(Block::new(BlockKind::Quote {
            blocks: vec![Block {
                id: Some("part-2".into()),
                anchors: vec!["caf-".into()],
                ..Block::paragraph(vec![Inline::text("Part two")])
            }],
        }));
        let document = Document {
            sections: vec![one, two, section("https://example.com")],
            ..Default::default()
        };
        let links = Links::new(&document, |order, _| format!("file-{}.html", order));
        let localize = |href: &str| links.localize(href, "file-1.html");
        assert_eq!(localize("https://example.com/guide/two#part-2"), "file-2.html#part-2");
        assert_eq!(localize("https://example.com/guide/two"), "file-2.html");
        assert_eq!(localize("https://example.com/guide/one#top%201"), "#top-1");
        assert_eq!(localize("https://example.com/guide/one"), "file-1.html");
        assert_eq!(localize("https://example.com/guide/two#caf%C3%A9"), "file-2.html#caf-");
        assert_eq!(localize("https://example.com/"), "file-3.html");
        assert_eq!(localize("https://elsewhere.org/x#y"), "https://elsewhere.org/x#y");
    }
}

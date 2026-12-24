use rknit_api::contract::{visit_content_mut, visit_inlines, Links, Target};
use rknit_api::ir::{Block, BlockKind, ImageSource, Inline, Section};
use std::collections::{HashMap, HashSet};

pub(crate) fn section_label(section: &Section, order: u32) -> String {
    if section.title.trim().is_empty() {
        format!("Section {}", order)
    } else {
        section.title.clone()
    }
}

pub(crate) fn file_links(sections: &[&Section], files: &[String]) -> Links {
    Links::from_sections(sections, |order, _| files[order as usize - 1].clone())
}

pub(crate) fn linked_anchors(sections: &[&Section], links: &Links) -> Vec<HashSet<String>> {
    let mut linked = vec![HashSet::new(); sections.len()];
    for section in sections {
        visit_inlines(&section.blocks, &mut |inline| {
            if let Inline::Link { href, .. } = inline {
                if let Some(Target {
                    order, id: Some(id), ..
                }) = links.target(href)
                {
                    linked[order as usize - 1].insert(id);
                }
            }
        });
    }
    linked
}

// HTML and TextPack combine chapters in one file. Prefix each anchor
// with the section number so the same ID can appear on different pages.
fn anchor(order: u32, id: &str) -> String {
    format!("s{order}-{id}")
}

pub(crate) fn single_file_href(sections: &[&Section]) -> impl Fn(&str) -> String {
    let links = Links::from_sections(sections, |_, _| String::new());
    move |href| match links.target(href) {
        Some(Target {
            order, id: Some(id), ..
        }) => format!("#{}", anchor(order, &id)),
        Some(Target { order, .. }) => format!("#section-{order}"),
        None => href.to_owned(),
    }
}

pub(crate) fn single_file_blocks(blocks: &[Block], order: u32, assets: Option<&HashMap<String, String>>) -> Vec<Block> {
    let prefix = |id: &mut String| {
        if !id.is_empty() {
            *id = anchor(order, id);
        }
    };
    let mut copy = blocks.to_vec();
    visit_content_mut(
        &mut copy,
        &mut |block| {
            block.id.iter_mut().chain(&mut block.anchors).for_each(prefix);
            if let BlockKind::Heading { level, .. } = &mut block.kind {
                *level = level.saturating_add(1).clamp(3, 6);
            }
        },
        &mut |inline| match inline {
            Inline::Anchor { id } => prefix(id),
            Inline::Image {
                source: ImageSource::Asset { path },
                ..
            } => {
                if let Some(mapped) = assets.and_then(|files| files.get(path)) {
                    path.clone_from(mapped);
                }
            }
            _ => {}
        },
    );
    copy
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::ir::{Attribution, Definition};

    #[test]
    fn single_file_links_match_nested_anchors_without_changing_the_source() {
        let section = Section {
            attribution: Attribution {
                source: "https://example.org/notes".into(),
                ..Default::default()
            },
            blocks: vec![Block::new(BlockKind::Definitions {
                entries: vec![Definition::Description {
                    blocks: vec![Block {
                        id: Some("topic".into()),
                        anchors: vec!["alias".into()],
                        kind: BlockKind::Heading {
                            level: 6,
                            content: vec![Inline::Anchor { id: "inside".into() }],
                        },
                    }],
                }],
            })],
            ..Default::default()
        };
        let original = section.blocks.clone();
        let sections = [&Section::default(), &section];
        let href = single_file_href(&sections);
        let blocks = single_file_blocks(&section.blocks, 2, None);
        let BlockKind::Definitions { entries } = &blocks[0].kind else {
            panic!()
        };
        let Definition::Description { blocks } = &entries[0] else {
            panic!()
        };
        let BlockKind::Heading { level, content } = &blocks[0].kind else {
            panic!()
        };
        assert_eq!(*level, 6);
        assert_eq!(blocks[0].id.as_deref(), Some("s2-topic"));
        assert_eq!(blocks[0].anchors, ["s2-alias"]);
        assert_eq!(content, &[Inline::Anchor { id: "s2-inside".into() }]);
        for id in ["topic", "alias", "inside"] {
            assert_eq!(href(&format!("https://example.org/notes#{id}")), format!("#s2-{id}"));
        }
        assert_eq!(href("__sec_9__#zz"), "__sec_9__#zz");
        assert_eq!(section.blocks, original);
    }
}

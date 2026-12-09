//! Links between sections, for a renderer that writes one file per section.
//! A link to a page that the document contains points to that page's file,
//! including the anchor. Links to pages outside the document are unchanged.

use crate::contract::{anchor_id, sections_in_order};
use crate::ir::{Document, Section};
use std::collections::HashMap;
use url::Url;

/// Returns a page address without its fragment, normalized the same way as a
/// link resolved against a page (a bare host gains its trailing slash).
pub fn page_key(address: &str) -> String {
    match Url::parse(address) {
        Ok(mut url) => {
            url.set_fragment(None);
            url.to_string()
        }
        Err(_) => address.split('#').next().unwrap_or_default().to_string(),
    }
}

/// The links between the sections of a document, for a renderer that writes
/// one file per section. It records the file each page of the document is
/// written to.
pub struct Links {
    /// Maps each section's page to the section's display order and file
    files: HashMap<String, (u16, String)>,
}

/// The destination of a link to a page of the document: the section's
/// display order and file, and the anchor the link names. The anchor is
/// cleaned like every other anchor. It is `None` when the link points to the
/// page itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub order: u16,
    pub file: String,
    pub id: Option<String>,
}

impl Links {
    /// Creates the links of `document`. `file_of` returns the name of the file a section is written to, given the
    /// section's display order.
    pub fn new(document: &Document, file_of: impl Fn(u16, &Section) -> String) -> Links {
        Links {
            files: sections_in_order(document)
                .into_iter()
                .zip(1..)
                .filter(|(section, _)| !section.attribution.source.is_empty())
                .map(|(section, order)| (page_key(&section.attribution.source), (order, file_of(order, section))))
                .collect(),
        }
    }

    /// Returns the destination of `href` in the document, or `None` if the
    /// document does not contain that page.
    pub fn target(&self, href: &str) -> Option<Target> {
        let (order, file) = self.files.get(&page_key(href))?;
        // A link's fragment is percent-encoded. The anchor it names was
        // cleaned like every other anchor
        let fragment = href.split_once('#').map(|(_, fragment)| fragment).unwrap_or("");
        let id = anchor_id(&percent_encoding::percent_decode_str(fragment).decode_utf8_lossy());
        Some(Target {
            order: *order,
            file: file.clone(),
            id: (!id.is_empty()).then_some(id),
        })
    }

    /// Returns `href` as it is written in the file `file`.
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
    use crate::ir::Attribution;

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
    fn links_between_sections_point_at_the_renderers_files() {
        let document = Document {
            sections: vec![
                section("https://example.com/guide/one"),
                section("https://example.com/guide/two#intro"),
                section("https://example.com"),
            ],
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

//! The crate's HTML parsing, with its own parser. readable-rs returns the
//! readable part of a page as HTML, and none of its parser's types are
//! used here or exposed by the crate.

use html5ever::{local_name, ns, QualName};
use kuchikikiki::traits::TendrilSink;
pub(crate) use kuchikikiki::NodeRef;
use url::Url;

/// Parses `html` as a document. An `<html>`, `<head>` and `<body>` are
/// created where it has none.
pub(crate) fn parse_html_document(html: &str) -> NodeRef {
    kuchikikiki::parse_html().one(html)
}

/// The operations the crate needs on an element.
pub(crate) trait NodeExt {
    /// The element's local name, or `None` for a node that is not an element.
    fn element_name(&self) -> Option<&str>;
    fn attr_value(&self, name: &str) -> Option<String>;
    fn element_children(&self) -> Vec<NodeRef>;
    fn next_element_sibling(&self) -> Option<NodeRef>;
    fn previous_element_sibling(&self) -> Option<NodeRef>;
}

impl NodeExt for NodeRef {
    fn element_name(&self) -> Option<&str> {
        self.as_element().map(|element| element.name.local.as_ref())
    }

    fn attr_value(&self, name: &str) -> Option<String> {
        self.as_element()
            .and_then(|element| element.attributes.borrow().get(name).map(str::to_string))
    }

    fn element_children(&self) -> Vec<NodeRef> {
        self.children().filter(|child| child.as_element().is_some()).collect()
    }

    fn next_element_sibling(&self) -> Option<NodeRef> {
        self.following_siblings().find(|sibling| sibling.as_element().is_some())
    }

    fn previous_element_sibling(&self) -> Option<NodeRef> {
        self.preceding_siblings().find(|sibling| sibling.as_element().is_some())
    }
}

/// Normalizes whitespace: single spaces, none at the ends.
pub(crate) fn normalize_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Makes the links under `node`, a list of links on the page at
/// `base_url`, absolute. It removes the links that lead nowhere, as
/// Readability does: a `javascript:` link, and a link to itself
/// (`href="#x"` on the element whose id is x). The link's text stays in
/// place, in a `<span>` that keeps its `id` or `name`.
pub(crate) fn absolute_links_to_follow(node: &NodeRef, base_url: &str) {
    let links: Vec<NodeRef> = match node.select("a[href]") {
        Ok(links) => links.map(|link| link.as_node().clone()).collect(),
        Err(_) => return,
    };
    for link in links {
        let href = link.attr_value("href").unwrap_or_default();
        let id = link.attr_value("id");
        if runs_a_script(&href) {
            let named = id.is_some() || link.attr_value("name").is_some();
            take_link_out(&link, named);
        } else if id.is_some_and(|id| href == format!("#{id}")) {
            take_link_out(&link, true);
        } else if let Some(absolute) = absolute_address(href.trim(), base_url) {
            if let Some(element) = link.as_element() {
                element.attributes.borrow_mut().insert("href", absolute);
            }
        }
    }
}

/// Returns whether `href` is a `javascript:` URL, in any letter case. Such
/// a link leads to nothing readable.
pub(crate) fn runs_a_script(href: &str) -> bool {
    href.trim_start()
        .get(..11)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("javascript:"))
}

/// Returns `href` as an absolute URL: unchanged when it is already
/// absolute, resolved against `base_url` when it is relative. A link into
/// the page itself (`#…`) stays relative.
fn absolute_address(href: &str, base_url: &str) -> Option<String> {
    if let Ok(address) = Url::parse(href) {
        return Some(address.into());
    }
    if href.starts_with('#') {
        return None;
    }
    Url::parse(base_url).ok()?.join(href).ok().map(Into::into)
}

/// Replaces `link` with its text when text is all it contains and no
/// attributes are kept. Otherwise replaces it with a `<span>` that has its
/// content, and its attributes except `href` when `keep_attributes` is set.
fn take_link_out(link: &NodeRef, keep_attributes: bool) {
    let only_text = {
        let mut children = link.children();
        matches!((children.next(), children.next()), (Some(child), None) if child.as_text().is_some())
    };
    if only_text && !keep_attributes {
        link.insert_before(NodeRef::new_text(link.text_contents()));
        link.detach();
        return;
    }
    let attributes = if keep_attributes {
        link.as_element()
            .map(|element| {
                element
                    .attributes
                    .borrow()
                    .map
                    .iter()
                    .filter(|(name, _)| &*name.local != "href")
                    .map(|(name, attribute)| (name.clone(), attribute.clone()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    } else {
        vec![]
    };
    let span = NodeRef::new_element(QualName::new(None, ns!(html), local_name!("span")), attributes);
    while let Some(child) = link.first_child() {
        span.append(child);
    }
    link.insert_before(span);
    link.detach();
}

/// Rewrites relative href/src attributes to absolute URLs using base_url/base_path.
/// Every link stays in place, unlike readability's function of the same
/// name, which also removes the `javascript:` links.
pub(crate) fn replace_relative_urls_with_absolute(node: &NodeRef, base_url: &str, base_path: &str) {
    let base = match Url::parse(base_url) {
        Ok(url) => url,
        Err(_) => return,
    };

    let base = if base_path.is_empty() {
        base
    } else if let Ok(abs) = Url::parse(base_path) {
        abs
    } else if let Ok(joined) = base.join(base_path) {
        joined
    } else {
        base
    };

    for (selector, attr_name) in [("[href]", "href"), ("[src]", "src")] {
        if let Ok(nodes) = node.select(selector) {
            for n in nodes {
                let current = match n.as_node().attr_value(attr_name) {
                    Some(value) => value,
                    None => continue,
                };
                if current.is_empty()
                    || current.starts_with('#')
                    || current.starts_with("mailto:")
                    || runs_a_script(&current)
                {
                    continue;
                }
                if Url::parse(current.as_str()).is_ok() {
                    continue;
                }
                if let Ok(abs) = base.join(current.as_str()) {
                    n.attributes.borrow_mut().insert(attr_name, abs.to_string());
                }
            }
        }
    }
}

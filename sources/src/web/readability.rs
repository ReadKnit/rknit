//! Extracts the readable part of a page with readability, and removes the
//! page's own title heading, because every renderer writes the title.

use super::dom::{normalize_text, parse_html_document, NodeExt, NodeRef};
use super::math::with_formulas_as_mathml;
use super::UrlDesc;
use kuchikikiki::iter::NodeIterator;
use readable_rs::ExtractOptions;

/// The readable part of one downloaded page.
#[derive(Debug, Default, Clone)]
pub struct Page {
    /// The page's name from its `<title>`: its own title, often with the
    /// site's name. Empty when it has none.
    pub name: String,
    pub title: String,
    pub by_line: String,
    pub site: String,
    pub published: String,
    /// From the page's metadata, or its first paragraph when it has none.
    pub description: String,
    pub language: String,
    pub content: Option<NodeRef>,
}

/// Extracts the readable part of `html`, the page at `url_desc`. The title
/// the user gave the page takes precedence over the page's own.
pub fn readable_page(html: &str, url_desc: &UrlDesc) -> Page {
    let html = with_formulas_as_mathml(html);
    let html = html.as_ref();
    let product = readable_rs::extract(
        html,
        url_desc.url.as_str(),
        // A book needs its sections above their sub-sections.
        ExtractOptions {
            keep_heading_hierarchy: true,
            ..ExtractOptions::default()
        },
    );
    let page_title = normalize_text(product.title.as_str());
    let page = parse_html_document(html);
    // readable-rs returns the content as a node of its own parser. It is
    // serialized to HTML and parsed again with this crate's parser, so no type
    // of readable-rs's parser is used past this line.
    let content = product
        .content
        .as_ref()
        .map(|content| content_root(parse_html_document(&readable_rs::NodeExt::inner_html(content))));
    let mut description = normalize_text(product.excerpt.as_str());
    let content = content.map(|taken| {
        let content = main_content(&taken);
        // If the description is a paragraph of the removed part, use the main
        // content's first paragraph instead.
        let says = |part: &NodeRef| normalize_text(part.text_contents().as_str()).contains(description.as_str());
        if content != taken && says(&taken) && !says(&content) {
            description = content
                .select_first("p")
                .map(|first| normalize_text(first.text_contents().as_str()))
                .unwrap_or_default();
        }
        content
    });
    if let Some(content) = &content {
        let titles = [page_title.as_str(), url_desc.title.as_str()];
        remove_title_heading(content, &titles);
        keep_title_anchor(content, &page, &titles);
    }
    Page {
        name: page
            .select_first("title")
            .map(|title| normalize_text(title.text_contents().as_str()))
            .unwrap_or_default(),
        title: if url_desc.title.is_empty() {
            page_title
        } else {
            url_desc.title.clone()
        },
        by_line: author_name(normalize_text(product.by_line.as_str()).as_str()),
        site: normalize_text(product.sitename.as_str()),
        published: product.published_time.trim().to_string(),
        description,
        language: product.lang,
        content,
    }
}

/// Returns the element that contains the content in `document`, which is
/// readable-rs's content parsed again: its body.
fn content_root(document: NodeRef) -> NodeRef {
    document
        .select_first("body")
        .map(|body| body.as_node().clone())
        .unwrap_or(document)
}

/// Returns the page's main content within `taken`, when readability
/// extracted more than that. If the page marks its main content (`<main>`,
/// `role="main"`) exactly once, and that element contains most of the
/// extracted text, the content around it is dropped (a help box hidden by
/// the stylesheet, a menu).
fn main_content(taken: &NodeRef) -> NodeRef {
    let mains: Vec<NodeRef> = taken
        .select("main, [role=main]")
        .unwrap()
        .map(|main| main.as_node().clone())
        .collect();
    let length = |part: &NodeRef| normalize_text(part.text_contents().as_str()).chars().count();
    match mains.as_slice() {
        [main] if length(main) * 2 >= length(taken) => {
            main.detach();
            main.clone()
        }
        _ => taken.clone(),
    }
}

/// Reduces a title to the form in which two spellings of it compare equal:
/// its letters and digits, in lower case.
fn title_key(title: &str) -> String {
    title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Returns whether `heading` has the same text as `title`. A table of
/// contents often numbers its entries ("4.1. What is Ownership?"), so a
/// title may have a number that the heading does not.
fn repeats_title(heading: &str, title: &str) -> bool {
    let heading_key = title_key(heading);
    if heading_key.is_empty() {
        return false;
    }
    let unnumbered = title.trim_start_matches(|c: char| !c.is_alphabetic());
    heading_key == title_key(title) || heading_key == title_key(unnumbered)
}

/// Removes the page's own title heading from the content: the first
/// top-level heading that matches one of `titles`. A sub-section with the
/// same name as the page is kept. An `id` on the heading is kept at the same
/// position, so links to it still point to the top.
fn remove_title_heading(content: &NodeRef, titles: &[&str]) {
    let headings = content
        .select("h1, h2, h3, h4, h5, h6")
        .unwrap()
        .map(|heading| heading.as_node().clone())
        .collect::<Vec<_>>();
    let top_level = headings.iter().filter_map(|heading| heading.element_name()).min();
    let title_heading = headings.iter().find(|heading| {
        let text = heading.text_contents();
        heading.element_name() == top_level && titles.iter().any(|title| repeats_title(text.as_str(), title))
    });
    let Some(heading) = title_heading else {
        return;
    };
    let id = heading
        .as_element()
        .and_then(|element| element.attributes.borrow().get("id").map(str::to_string));
    if let Some(id) = id {
        heading.insert_before(anchor(id));
    }
    heading.detach();
}

/// Readability itself removes a heading that repeats the page's title.
/// When the page's title heading had an `id` that the content no longer
/// contains, the `id` is restored at the top of the content, so links to it
/// still point there.
fn keep_title_anchor(content: &NodeRef, page: &NodeRef, titles: &[&str]) {
    let id = page.select("h1[id], h2[id]").unwrap().find_map(|heading| {
        let text = heading.as_node().text_contents();
        if titles.iter().any(|title| repeats_title(text.as_str(), title)) {
            heading.attributes.borrow().get("id").map(str::to_string)
        } else {
            None
        }
    });
    let Some(id) = id else {
        return;
    };
    let held = content
        .inclusive_descendants()
        .elements()
        .any(|element| element.attributes.borrow().get("id") == Some(id.as_str()));
    if !held {
        content.prepend(anchor(id));
    }
}

/// Creates an empty element with `id` that only marks a position.
fn anchor(id: String) -> NodeRef {
    let anchor = parse_html_document(r#"<div id=""></div>"#)
        .select_first("div")
        .unwrap()
        .as_node()
        .clone();
    anchor.detach();
    anchor.as_element().unwrap().attributes.borrow_mut().insert("id", id);
    anchor
}

/// Returns the byline without the "By" that pages put before the name.
/// Exporters add their own.
fn author_name(by_line: &str) -> String {
    match by_line.get(..3) {
        Some(prefix) if prefix.eq_ignore_ascii_case("by ") => by_line[3..].trim_start().to_string(),
        _ => by_line.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the markup inside `node`, without its own tags.
    fn inner_html(node: &NodeRef) -> String {
        node.children().map(|child| child.to_string()).collect()
    }

    #[test]
    fn byline_loses_its_leading_by() {
        assert_eq!(author_name("By Shai Mishali"), "Shai Mishali");
        assert_eq!(author_name("Byron Katie"), "Byron Katie");
        assert_eq!(author_name(""), "");
    }

    #[test]
    fn the_heading_that_repeats_the_title_goes() {
        let cleaned = |html: &str, titles: &[&str]| {
            let doc = parse_html_document(html);
            let body = doc.select_first("body").unwrap();
            remove_title_heading(body.as_node(), titles);
            inner_html(body.as_node())
        };
        // The table-of-contents entry has its own numbering and letter case. The id is kept.
        assert_eq!(
            cleaned(
                r##"<p>intro</p><h1 id="top"><a href="#top">What Is Ownership?</a></h1><h2>Rules</h2>"##,
                &["", "4.1. What is Ownership?"],
            ),
            r#"<p>intro</p><div id="top"></div><h2>Rules</h2>"#
        );
        // The title is searched for among the top-level headings, at any position.
        assert_eq!(
            cleaned(r#"<h2>Menu</h2><h1>My Post</h1><p>text</p>"#, &["My Post"]),
            r#"<h2>Menu</h2><p>text</p>"#
        );
        // A sub-section that happens to have the same name as the title is not a repeat of it.
        let kept = r#"<h2>Intro</h2><h2>My Post</h2><h1>2024</h1>"#;
        assert_eq!(cleaned(kept, &["My Post", "", "Chapter 2024 in review"]), kept);
    }

    #[test]
    fn a_title_keeps_the_tag_it_names() {
        let html =
            "<html><head><title>How to  Center a &lt;div&gt;</title></head><body><p>In a flex box.</p></body></html>";
        let page = readable_page(
            html,
            &UrlDesc {
                url: "https://site.com/center.html".to_string(),
                ..Default::default()
            },
        );
        assert_eq!(page.name, "How to Center a <div>");
    }

    #[test]
    fn the_title_headings_id_stays_when_readability_takes_the_heading_out() {
        let paragraph =
            "<p>This paragraph is long enough, with commas, for the page to be read as an article, which it is.</p>";
        let html = format!(
            r##"<html><head><title>Storing Text</title></head><body><article>
            <h2 id="storing-text"><a href="#storing-text">Storing Text</a></h2>{paragraph}{paragraph}{paragraph}
            </article></body></html>"##
        );
        let page = readable_page(
            &html,
            &UrlDesc {
                url: "https://site.com/text.html".to_string(),
                ..Default::default()
            },
        );
        let content = inner_html(&page.content.unwrap());
        assert!(!content.contains("<h2"), "{content}");
        assert_eq!(content.matches(r#"id="storing-text""#).count(), 1, "{content}");
    }

    #[test]
    fn what_stands_around_the_pages_main_content_is_left_out() {
        let paragraph =
            "<p>Ownership is a set of rules, checked as the program is built, that say how its memory is managed.</p>";
        let read = {
            let html = format!(
                r##"<html><head><title>Ownership</title></head><body>
                <div id="help"><h2>Keyboard shortcuts</h2><div><p>Press the left or the right arrow to go from a chapter to the next</p>
                <p>Press S or the slash to search in the book</p><p>Press the question mark to show this help</p></div></div>
                <div id="page"><nav><a href="a.html">One</a></nav><div><main>{paragraph}{paragraph}{paragraph}</main></div></div>
                </body></html>"##
            );
            readable_page(
                &html,
                &UrlDesc {
                    url: "https://site.com/ownership.html".to_string(),
                    ..Default::default()
                },
            )
        };
        let content = inner_html(&read.content.unwrap());
        assert!(
            !content.contains("Keyboard shortcuts") && !content.contains("Press"),
            "{content}"
        );
        assert_eq!(content.matches("Ownership is a set of rules").count(), 3, "{content}");
        assert!(
            read.description.starts_with("Ownership is a set of rules"),
            "{}",
            read.description
        );

        // When most of the extracted text is outside the element the page marks,
        // or when two elements are marked, the extracted content is unchanged.
        for taken in [
            format!("<div>{paragraph}{paragraph}</div><main>{paragraph}</main>"),
            format!("<main>{paragraph}</main><main>{paragraph}</main>"),
        ] {
            let taken = content_root(parse_html_document(taken.as_str()));
            assert_eq!(main_content(&taken), taken);
        }
    }
}

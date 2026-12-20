use std::borrow::Cow;

use super::dom::{normalize_text, parse_html_document, NodeExt, NodeRef};
use super::math::with_formulas_as_mathml;
use super::UrlDesc;
use kuchikikiki::iter::NodeIterator;
use readable_rs::ExtractOptions;

#[derive(Debug, Default, Clone)]
pub struct Page {
    pub name: String,
    pub title: String,
    pub by_line: String,
    pub site: String,
    pub published: String,
    pub description: String,
    pub language: String,
    pub content: Option<NodeRef>,
}

pub fn readable_page(html: &str, url_desc: &UrlDesc) -> Page {
    let html = with_formulas_as_mathml(html);
    let html = without_page_chrome(html.as_ref());
    let html = html.as_ref();
    let product = readable_rs::extract(
        html,
        url_desc.url.as_str(),
        ExtractOptions {
            keep_heading_hierarchy: true,
            ..ExtractOptions::default()
        },
    );
    let page_title = normalize_text(product.title.as_str());
    let page = parse_html_document(html);
    let content = product
        .content
        .as_ref()
        .map(|content| content_root(parse_html_document(&readable_rs::NodeExt::inner_html(content))));
    let mut description = normalize_text(product.excerpt.as_str());
    let content = content.map(|taken| {
        let content = main_content(&taken);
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
    let preferred_title =
        if url_desc.title.is_empty() || (is_chrome_tab_label(&url_desc.title) && !page_title.is_empty()) {
            page_title
        } else {
            url_desc.title.clone()
        };
    Page {
        name: page
            .select_first("title")
            .map(|title| normalize_text(title.text_contents().as_str()))
            .unwrap_or_default(),
        title: preferred_title,
        by_line: author_name(normalize_text(product.by_line.as_str()).as_str()),
        site: normalize_text(product.sitename.as_str()),
        published: product.published_time.trim().to_string(),
        description,
        language: product.lang,
        content,
    }
}

fn content_root(document: NodeRef) -> NodeRef {
    document
        .select_first("body")
        .map(|body| body.as_node().clone())
        .unwrap_or(document)
}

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

fn title_key(title: &str) -> String {
    title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn repeats_title(heading: &str, title: &str) -> bool {
    let heading_key = title_key(heading);
    if heading_key.is_empty() {
        return false;
    }
    let matches = |candidate: &str| {
        let unnumbered = candidate.trim_start_matches(|c: char| !c.is_alphabetic());
        heading_key == title_key(candidate) || heading_key == title_key(unnumbered)
    };
    let mut current = title.trim();
    loop {
        if matches(current) {
            return true;
        }
        let next = [" - ", " | ", " – ", " — ", " :: "]
            .iter()
            .filter_map(|separator| current.rfind(separator))
            .max();
        match next {
            Some(pos) => {
                let prefix = current[..pos].trim();
                if prefix.is_empty() || prefix == current {
                    return false;
                }
                current = prefix;
            }
            None => return false,
        }
    }
}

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

fn unwrap_node(node: &NodeRef) {
    while let Some(child) = node.first_child() {
        node.insert_before(child);
    }
    node.detach();
}

fn has_article_prose(node: &NodeRef) -> bool {
    let paragraphs: usize = node
        .select("p")
        .map(|ps| ps.map(|p| normalize_text(&p.text_contents()).chars().count()).sum())
        .unwrap_or(0);
    paragraphs >= 80
}

fn looks_like_unlikely_header_wrapper(node: &NodeRef) -> bool {
    if node.element_name() != Some("div") {
        return false;
    }
    let naming = format!(
        "{} {}",
        node.attr_value("class").unwrap_or_default(),
        node.attr_value("id").unwrap_or_default()
    )
    .to_ascii_lowercase();
    if !naming.contains("header") {
        return false;
    }
    let kept_by_readability = [
        "and", "article", "body", "column", "content", "main", "mathjax", "shadow",
    ]
    .iter()
    .any(|word| naming.contains(word));
    !kept_by_readability
}

fn without_page_chrome(html: &str) -> Cow<'_, str> {
    if !html.contains("mw-editsection") && !html.contains("example-header") && !html.contains("header") {
        return Cow::Borrowed(html);
    }
    let document = parse_html_document(html);
    let selectors =
        ".mw-editsection, .code-example > .example-header, mdn-code-example > .example-header, ul.prev-next";
    let mut changed = false;
    if let Ok(nodes) = document.select(selectors) {
        for node in nodes.map(|n| n.as_node().clone()).collect::<Vec<_>>() {
            node.detach();
            changed = true;
        }
    }
    if let Ok(containers) = document.select("main, [role=main], article") {
        let containers: Vec<NodeRef> = containers.map(|n| n.as_node().clone()).collect();
        for container in containers {
            let children: Vec<NodeRef> = container.element_children();
            let mut unwrapped_header = false;
            for child in &children {
                if looks_like_unlikely_header_wrapper(child) && has_article_prose(child) {
                    unwrap_node(child);
                    unwrapped_header = true;
                    changed = true;
                }
            }
            if unwrapped_header {
                for child in container.element_children() {
                    if child.element_name() == Some("div")
                        && child
                            .attr_value("class")
                            .is_some_and(|c| c.to_ascii_lowercase().contains("body"))
                        && child.select_first("section").is_ok()
                    {
                        unwrap_node(&child);
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        Cow::Owned(document.to_string())
    } else {
        Cow::Borrowed(html)
    }
}

fn is_chrome_tab_label(title: &str) -> bool {
    matches!(
        title.trim().to_ascii_lowercase().as_str(),
        "read" | "view" | "article" | "view source" | "edit" | "view history"
    )
}

fn author_name(by_line: &str) -> String {
    match by_line.get(..3) {
        Some(prefix) if prefix.eq_ignore_ascii_case("by ") => by_line[3..].trim_start().to_string(),
        _ => by_line.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            cleaned(
                r##"<p>intro</p><h1 id="top"><a href="#top">What Is Ownership?</a></h1><h2>Rules</h2>"##,
                &["", "4.1. What is Ownership?"],
            ),
            r#"<p>intro</p><div id="top"></div><h2>Rules</h2>"#
        );
        assert_eq!(
            cleaned(r#"<h2>Menu</h2><h1>My Post</h1><p>text</p>"#, &["My Post"]),
            r#"<h2>Menu</h2><p>text</p>"#
        );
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

        for taken in [
            format!("<div>{paragraph}{paragraph}</div><main>{paragraph}</main>"),
            format!("<main>{paragraph}</main><main>{paragraph}</main>"),
        ] {
            let taken = content_root(parse_html_document(taken.as_str()));
            assert_eq!(main_content(&taken), taken);
        }
    }

    #[test]
    fn wikipedia_edit_chrome_and_read_tab_label_do_not_pollute_the_page() {
        let paragraph =
            "<p>The Fourier transform decomposes a function into its constituent frequencies, with many applications across science.</p>";
        let html = format!(
            r#"<html><head><title>Fourier transform - Wikipedia</title></head><body><article>
            <h1>Fourier transform</h1>
            <h2>Definition<span class="mw-editsection">[<a href="/w/index.php?action=edit">edit</a>]</span></h2>
            <div class="code-example"><div class="example-header"><span class="language-name">js</span></div><pre><code>let x = 1;</code></pre></div>
            <mdn-code-example><div class="example-header"><span class="language-name">ts</span></div><pre><code>let y: number = 2;</code></pre></mdn-code-example>
            {paragraph}{paragraph}{paragraph}
            </article></body></html>"#
        );
        let page = readable_page(
            &html,
            &UrlDesc {
                url: "https://en.wikipedia.org/wiki/Fourier_transform".to_string(),
                title: "Read".to_string(),
                ..Default::default()
            },
        );
        assert_eq!(page.title, "Fourier transform - Wikipedia");
        let content = inner_html(&page.content.unwrap());
        assert!(!content.contains("edit"), "{content}");
        assert!(!content.contains(">js<"), "{content}");
        assert!(!content.contains(">ts<"), "{content}");
        assert!(content.contains("let x = 1;"), "{content}");
        assert!(content.contains("let y: number = 2;"), "{content}");
    }

    #[test]
    fn site_suffixed_titles_strip_duplicate_headings_and_prose_headers_stay() {
        let html = r##"<html><head><title>Using promises - JavaScript | MDN</title></head><body>
            <main id="content" class="layout__content">
              <div class="layout__header reference-layout__header">
                <h1>Using promises</h1>
                <section class="content-section">
                  <ul class="prev-next"><li><a href="/prev">Previous</a></li><li><a href="/next">Next</a></li></ul>
                  <p>A Promise is an object representing the eventual completion or failure of an asynchronous operation in JavaScript.</p>
                </section>
              </div>
              <aside class="layout__right-sidebar"><h2>In this article</h2><a href="#chaining">Chaining</a></aside>
              <div class="layout__body reference-layout__body">
                <section class="content-section">
                  <h2 id="chaining">Chaining</h2>
                  <p>A common need is to execute two or more asynchronous operations back to back, where each subsequent operation starts when the previous succeeds.</p>
                  <p>With promises, we accomplish this by creating a promise chain that attaches callbacks to the returned promise object.</p>
                </section>
              </div>
            </main>
        </body></html>"##;
        let page = readable_page(
            html,
            &UrlDesc {
                url: "https://developer.mozilla.org/en-US/docs/Web/JavaScript/Guide/Using_promises".to_string(),
                ..Default::default()
            },
        );
        let content = inner_html(&page.content.unwrap());
        assert!(
            content.contains("A Promise is an object"),
            "intro paragraph inside layout__header was dropped: {content}"
        );
        assert!(content.contains("Chaining"), "{content}");
        assert!(!content.contains("<h1"), "duplicate title heading remained: {content}");
        assert!(!content.contains("Previous"), "prev-next chrome remained: {content}");
    }

    #[test]
    fn mathml_elements_with_parsoid_ids_matching_unlikely_candidates_survive_readability() {
        let paragraph =
            "<p>The Fourier transform of a Chebyshev polynomial weighted by an inverse square root uses a fraction inside the rectangular function.</p>";
        let html = format!(
            r#"<html><head><title>Fourier transform</title></head><body><article>
            {paragraph}{paragraph}
            <p>Formula: <math class="mwe-math-element" xmlns="http://www.w3.org/1998/Math/MathML" data-mw='{{"body":{{"extsrc":"\\frac{{\\omega}}{{2}}"}}}}'><mrow id="mwRSc"><mfrac id="mwRSg"><mrow id="mwRSk"><mi id="mwRSo">ω</mi></mrow><mrow id="mwRSs"><mn id="mwRSw">2</mn></mrow></mfrac></mrow></math></p>
            {paragraph}
            </article></body></html>"#
        );
        let page = readable_page(
            &html,
            &UrlDesc {
                url: "https://en.wikipedia.org/wiki/Fourier_transform".to_string(),
                ..Default::default()
            },
        );
        let content = inner_html(&page.content.unwrap());
        assert!(
            content.contains("<mn>2</mn>"),
            "denominator with id=mwRSs was stripped: {content}"
        );
    }
}

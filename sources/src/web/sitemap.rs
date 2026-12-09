//! Reads the links in a part of a page as the entries of a table of
//! contents: nested as the markup nests them, each titled with its link text.

use super::dom::{absolute_links_to_follow, normalize_text, parse_html_document, NodeExt, NodeRef};
use super::UrlDesc;
use readable_rs::shared_utils::word_count;

/// A link text longer than this contains more than a title (a whole card),
/// so the title is left empty and the fetch reads it from the page itself.
const MAX_TITLE_WORDS: usize = 10;

/// Returns the title that a link's text gives the page it points to, or an
/// empty string when the text is too long to be a title.
pub(crate) fn link_title(text: &str) -> String {
    let title = normalize_text(text);
    if word_count(title.as_str()) > MAX_TITLE_WORDS {
        return String::new();
    }
    title
}

/// Returns the links under `node`, nested as its markup nests them.
pub(crate) fn sitemap_from_node(node: &NodeRef) -> Vec<UrlDesc> {
    simplify_content_node(node);
    fetch_sitemap_from_node(node)
}

/// Unwraps each link under `node` from the elements that contain nothing
/// but that link, at any depth (`div > div > p > a`), so the remaining
/// nesting reflects the structure the page intends. A list item is not
/// unwrapped: without it, its link would read as a heading for the items
/// that follow. A wrapper that follows a link the page itself wrote next to
/// it is not unwrapped either, so its content nests under that link. A
/// preceding link that is there only because it was unwrapped does not
/// count: nothing nests under it.
fn simplify_content_node(node: &NodeRef) {
    let links = node.select("a").unwrap().collect::<Vec<_>>();
    for link in links {
        let link_node = link.as_node();
        while let Some(holder) = link_node.parent() {
            if holder == *node || holder.element_name() == Some("li") || holder.element_children().len() != 1 {
                break;
            }
            let mut before = holder.previous_element_sibling();
            while before
                .as_ref()
                .is_some_and(|element| element.element_name() != Some("a"))
            {
                before = before.and_then(|element| element.previous_element_sibling());
            }
            if before.is_some_and(|link| link.attr_value("moved_up").is_none()) {
                break;
            }
            holder.insert_after(link_node.clone());
            holder.detach();
            link.attributes.borrow_mut().insert("moved_up", String::from("true"));
        }
    }
}

/// Returns the links under `node` as entries. Its direct links are listed in
/// order, and each one gets the links of the elements that follow it, up to
/// the next direct link, as its sub-entries. When `node` has no direct
/// link, its entries are those of each of its child elements.
fn fetch_sitemap_from_node(node: &NodeRef) -> Vec<UrlDesc> {
    let mut urls: Vec<UrlDesc> = vec![];
    let children = node.element_children();
    let links: Vec<&NodeRef> = children
        .iter()
        .filter(|element| element.element_name() == Some("a") && element.attr_value("href").is_some())
        .collect();
    if links.is_empty() {
        for element in children.iter().filter(|element| element.element_name() != Some("a")) {
            let mut sub = fetch_sitemap_from_node(element);
            // An item that contains only lists (mdBook writes a chapter's
            // sections this way) continues the previous item.
            let holds_only_lists = element.element_name() == Some("li")
                && element
                    .element_children()
                    .iter()
                    .all(|child| matches!(child.element_name(), Some("ul") | Some("ol")));
            match urls.last_mut() {
                Some(previous) if holds_only_lists => previous.sub_urls.append(&mut sub),
                _ => urls.append(&mut sub),
            }
        }
        return urls;
    }
    for link in links {
        let mut url = UrlDesc {
            url: link.attr_value("href").unwrap_or_default(),
            title: link_title(link.text_contents().as_str()),
            ..Default::default()
        };
        let mut next = link.next_element_sibling();
        while let Some(element) = next.filter(|element| element.element_name() != Some("a")) {
            url.sub_urls.append(&mut fetch_sitemap_from_node(&element));
            next = element.next_element_sibling();
        }
        urls.push(url);
    }
    urls
}

/// Returns the links in `container`, a part of the page at `base_url`,
/// nested as its markup nests them.
pub fn sitemap_from_html_str(container: &str, base_url: &str) -> Vec<UrlDesc> {
    let doc = parse_html_document(container);
    let base_url = if base_url.ends_with('/') {
        base_url.to_string()
    } else {
        format!("{}/", base_url)
    };
    absolute_links_to_follow(&doc, base_url.as_str());
    sitemap_from_node(&doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the expected entry for each `(path, title)`, with no sub-entries, on `site`.
    fn entries(site: &str, links: &[(&str, &str)]) -> Vec<UrlDesc> {
        links
            .iter()
            .map(|(path, title)| UrlDesc {
                url: format!("{}{}", site, path),
                title: title.to_string(),
                sub_urls: vec![],
            })
            .collect()
    }

    /// A numbered entry of an mdBook sidebar, as `<li><a href><strong>N.</strong> Title</a></li>`.
    fn entry(site: &str, path: &str, title: &str, sub_urls: Vec<UrlDesc>) -> UrlDesc {
        UrlDesc {
            url: format!("{}{}", site, path),
            title: title.to_string(),
            sub_urls,
        }
    }

    #[test]
    fn an_archive_kept_as_a_table_lists_its_posts() {
        // An archive laid out as a table: each row has a date cell, an empty cell
        // and the title cell, after the author's introduction and a heading.
        let container = r##"<section class="archive">
    <p>
      Notes from a year of counting birds at the same pond, written up as I
      went. The early ones are rough; the later ones less so.
    </p>
    <h2>Archive</h2>
    <table class="posts">

      <tbody><tr>
        <td class="date"><time datetime="2023-11-02">02 Nov 2023</time></td>
        <td class="separator"></td>
        <td class="title"><a href="/2023/11/02/the_last_count_of_the_year">The last count of the year</a></td>
      </tr>

      <tr>
        <td class="date"><time datetime="2023-09-14">14 Sep 2023</time></td>
        <td class="separator"></td>
        <td class="title"><a href="/2023/09/14/herons-part-3-the-quiet-month">Herons, part 3: the quiet month</a></td>
      </tr>

      <tr>
        <td class="date"><time datetime="2023-08-20">20 Aug 2023</time></td>
        <td class="separator"></td>
        <td class="title"><a href="/2023/08/20/herons-part-2-two-nests">Herons, part 2: two nests</a></td>
      </tr>

      <tr>
        <td class="date"><time datetime="2023-07-30">30 Jul 2023</time></td>
        <td class="separator"></td>
        <td class="title"><a href="/2023/07/30/herons">Herons: where, when, how many?</a></td>
      </tr>

      <tr>
        <td class="date"><time datetime="2023-05-11">11 May 2023</time></td>
        <td class="separator"></td>
        <td class="title"><a href="/2023/05/11/counting_by_ear_and_counting_by_eye">Counting by ear and counting by eye</a></td>
      </tr>

      <tr>
        <td class="date"><time datetime="2023-03-03">03 Mar 2023</time></td>
        <td class="separator"></td>
        <td class="title"><a href="/2023/03/03/cold-mornings-and-wet-notebooks">Cold mornings and wet notebooks</a></td>
      </tr>

      <tr>
        <td class="date"><time datetime="2023-01-01">01 Jan 2023</time></td>
        <td class="separator"></td>
        <td class="title"><a href="/2023/01/01/start">Start</a></td>
      </tr>

    </tbody></table>
  </section>"##;
        let actual = sitemap_from_html_str(container, "https://pond-notes.example");
        assert_eq!(
            actual,
            entries(
                "https://pond-notes.example",
                &[
                    ("/2023/11/02/the_last_count_of_the_year", "The last count of the year"),
                    (
                        "/2023/09/14/herons-part-3-the-quiet-month",
                        "Herons, part 3: the quiet month"
                    ),
                    ("/2023/08/20/herons-part-2-two-nests", "Herons, part 2: two nests"),
                    ("/2023/07/30/herons", "Herons: where, when, how many?"),
                    (
                        "/2023/05/11/counting_by_ear_and_counting_by_eye",
                        "Counting by ear and counting by eye"
                    ),
                    (
                        "/2023/03/03/cold-mornings-and-wet-notebooks",
                        "Cold mornings and wet notebooks"
                    ),
                    ("/2023/01/01/start", "Start"),
                ]
            )
        );
    }

    #[test]
    fn a_sidebar_three_levels_deep_nests_as_its_lists_do() {
        // An mdBook sidebar three levels deep, inside a scroll box, with an
        // unnumbered first entry and a resize handle after the list. The site's
        // address has no trailing slash.
        let container = r##"<nav id="sidebar" class="sidebar" aria-label="Table of contents" aria-hidden="false">
    <div class="sidebar-scrollbox">
        <ol class="chapter">
            <li class="affix"><a href="index.html" tabindex="0">Introduction</a></li>
            <li><a href="first-count.html" tabindex="0"><strong aria-hidden="true">1.</strong> A First Count</a></li>
            <li>
                <ol class="section">
                    <li><a href="first-count/labels.html" tabindex="0"><strong aria-hidden="true">1.1.</strong> Labels</a></li>
                    <li><a href="first-count/report.html" tabindex="0"><strong aria-hidden="true">1.2.</strong> Reporting a count</a></li>
                    <li>
                        <ol class="section">
                            <li><a href="first-count/report/as_table.html" tabindex="0"><strong aria-hidden="true">1.2.1.</strong> As a Table</a></li>
                            <li><a href="first-count/report/as_chart.html" tabindex="0"><strong aria-hidden="true">1.2.2.</strong> As a Chart</a></li>
                            <li>
                                <ol class="section">
                                    <li><a href="first-count/report/as_chart/exercise_bars.html" tabindex="0"><strong aria-hidden="true">1.2.2.1.</strong> Exercise: Bars</a></li>
                                </ol>
                            </li>
                            <li><a href="first-count/report/rounding.html" tabindex="0"><strong aria-hidden="true">1.2.3.</strong> Rounding</a></li>
                        </ol>
                    </li>
                </ol>
            </li>
        </ol>
    </div>
    <div id="sidebar-resize-handle" class="sidebar-resize-handle"></div>
</nav>
"##;
        let site = "https://handbook.example/by-example/";
        let actual = sitemap_from_html_str(container, "https://handbook.example/by-example");
        let expected = vec![
            entry(site, "index.html", "Introduction", vec![]),
            entry(
                site,
                "first-count.html",
                "1. A First Count",
                vec![
                    entry(site, "first-count/labels.html", "1.1. Labels", vec![]),
                    entry(
                        site,
                        "first-count/report.html",
                        "1.2. Reporting a count",
                        vec![
                            entry(site, "first-count/report/as_table.html", "1.2.1. As a Table", vec![]),
                            entry(
                                site,
                                "first-count/report/as_chart.html",
                                "1.2.2. As a Chart",
                                vec![entry(
                                    site,
                                    "first-count/report/as_chart/exercise_bars.html",
                                    "1.2.2.1. Exercise: Bars",
                                    vec![],
                                )],
                            ),
                            entry(site, "first-count/report/rounding.html", "1.2.3. Rounding", vec![]),
                        ],
                    ),
                ],
            ),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn a_sidebar_that_skips_numbers_nests_as_its_lists_do() {
        // A sidebar whose sections skip numbers, nest one level under a
        // section, and mark the current page as active.
        let container = r##"
<nav id="sidebar" class="sidebar" aria-label="Table of contents" aria-hidden="false">
  <ol class="chapter">
    <li class="affix"><a href="introduction.html" class="active" tabindex="0">Introduction</a></li>
    <li><a href="notation.html" tabindex="0"><strong aria-hidden="true">2.</strong> Notation</a></li>
    <li>
      <ol class="section">
        <li><a href="marks.html" tabindex="0"><strong aria-hidden="true">2.1.</strong> Marks</a></li>
        <li><a href="gates.html" tabindex="0"><strong aria-hidden="true">2.2.</strong> Gates of five</a></li>
      </ol>
    </li>
    <li><a href="sums.html" tabindex="0"><strong aria-hidden="true">3.</strong> Sums</a></li>
    <li>
      <ol class="section">
        <li><a href="running-sums.html" tabindex="0"><strong aria-hidden="true">3.1.</strong> Running Sums</a></li>
        <li>
          <ol class="section">
            <li><a href="kinds/whole.html" tabindex="0"><strong aria-hidden="true">10.1.1.</strong> Whole counts</a></li>
          </ol>
        </li>
      </ol>
    </li>
  </ol>
</nav>"##;
        let site = "https://handbook.example/reference/";
        let actual = sitemap_from_html_str(container, site);
        let expected = vec![
            entry(site, "introduction.html", "Introduction", vec![]),
            entry(
                site,
                "notation.html",
                "2. Notation",
                vec![
                    entry(site, "marks.html", "2.1. Marks", vec![]),
                    entry(site, "gates.html", "2.2. Gates of five", vec![]),
                ],
            ),
            entry(
                site,
                "sums.html",
                "3. Sums",
                vec![entry(
                    site,
                    "running-sums.html",
                    "3.1. Running Sums",
                    vec![entry(site, "kinds/whole.html", "10.1.1. Whole counts", vec![])],
                )],
            ),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn a_menu_of_links_and_divs_nests_what_follows_a_link_under_it() {
        let container = r#"
<div>
  <a href="index.html">Intro</a>
  <a href="with_sub.html">With Sub</a>
  <div>
    <a href="sub1.html">Sub section 1</a>
  </div>
  <a href="nested_subs.html">With Nested Subs</a>
  <div>
    <a href="sub2.html">Sub section 2</a>
    <div>
      <a href="sub_of_sub2.html">Sub of section 2</a>
    </div>
    <a href="sub3.html">Sub section 3</a>
  </div>
</div>"#;
        assert_eq!(sitemap_from_html_str(container, "https://example.com"), nested_menu());
    }

    #[test]
    fn links_wrapped_to_different_depths_are_all_listed() {
        let container = r#"
<div class="cards">
  <div><div><h3><a href="one.html">One</a></h3></div></div>
  <div><a href="two.html">Two</a></div>
  <section><div><div><p><a href="three.html">Three</a></p></div></div></section>
</div>"#;
        assert_eq!(
            sitemap_from_html_str(container, "https://example.com"),
            entries(
                "https://example.com/",
                &[("one.html", "One"), ("two.html", "Two"), ("three.html", "Three")]
            )
        );
    }

    #[test]
    fn a_whole_page_lists_the_links_of_its_archive() {
        // A whole page: the links, metadata and JSON-LD in its head, the site's
        // header, a list whose items have a date after their link, and a
        // script at the end.
        let container = r###"
<!DOCTYPE html>
<html lang="en">
    <head>
        <meta charset="utf-8">
        <meta http-equiv="X-UA-Compatible" content="IE=edge">
        <meta name="viewport" content="width=device-width, initial-scale=1">
        <title>Counting Articles</title>
        <link type="text/css" rel="stylesheet" href="/css/site.min.css"/>
        <link type="text/css" rel="stylesheet" href="/css/style.css"/>
  <link type="application/atom+xml" rel="alternate" href="https://example.com/atom.xml" title="A Field Journal" />
<title>Counting Articles | A Field Journal</title>
<meta name="generator" content="a static site generator" />
<meta property="og:title" content="Counting Articles" />
<meta name="author" content="The Field Journal" />
<meta property="og:locale" content="en_US" />
<link rel="canonical" href="https://example.com/tags/counting.html" />
<meta property="og:url" content="https://example.com/tags/counting.html" />
<meta property="og:site_name" content="A Field Journal" />
<script type="application/ld+json">
{"@type":"WebPage","headline":"Counting Articles","url":"https://example.com/tags/counting.html","author":{"@type":"Organization","name":"The Field Journal"},"@context":"http://schema.org"}</script>

    </head>
    <body>
        <div class="container">
            <div class="row">
                <div class="col-md-8 col-md-offset-2">
                    <header>
  <h1>A Field Journal</h1>
</header>


<article>
  <header>
    <h1>Counting Articles</h1>
  </header>
  <ul>
    
      <li>
        <a href="/2024/04/01/counting-geese-in-flight.html">Counting geese in flight</a>  - <small>01 Apr 2024</small>
      </li>
    
      <li>
        <a href="/2024/03/31/tallies-in-five-minutes.html">tally/sheets in five minutes</a>  - <small>31 Mar 2024</small>
      </li>
    
      <li>
        <a href="/2023/03/29/leaving-out-the-doubles.html">Leaving Out The Doubles</a>  - <small>29 Mar 2023</small>
      </li>  
    
  </ul>
</article>

                </div>
            </div>
        </div>
        
            <script>
  window.visits = (window.visits || 0) + 1;
  document.documentElement.dataset.visits = String(window.visits);
</script>

        
    </body>
</html>
"###;
        let actual = sitemap_from_html_str(container, "https://example.com");
        assert_eq!(
            actual,
            entries(
                "https://example.com",
                &[
                    ("/2024/04/01/counting-geese-in-flight.html", "Counting geese in flight"),
                    (
                        "/2024/03/31/tallies-in-five-minutes.html",
                        "tally/sheets in five minutes"
                    ),
                    ("/2023/03/29/leaving-out-the-doubles.html", "Leaving Out The Doubles"),
                ]
            )
        );
    }

    fn nested_menu() -> Vec<UrlDesc> {
        vec![
            UrlDesc {
                url: "https://example.com/index.html".to_string(),
                title: "Intro".to_string(),
                sub_urls: vec![],
            },
            UrlDesc {
                url: "https://example.com/with_sub.html".to_string(),
                title: "With Sub".to_string(),
                sub_urls: vec![UrlDesc {
                    url: "https://example.com/sub1.html".to_string(),
                    title: "Sub section 1".to_string(),
                    sub_urls: vec![],
                }],
            },
            UrlDesc {
                url: "https://example.com/nested_subs.html".to_string(),
                title: "With Nested Subs".to_string(),
                sub_urls: vec![
                    UrlDesc {
                        url: "https://example.com/sub2.html".to_string(),
                        title: "Sub section 2".to_string(),
                        sub_urls: vec![UrlDesc {
                            url: "https://example.com/sub_of_sub2.html".to_string(),
                            title: "Sub of section 2".to_string(),
                            sub_urls: vec![],
                        }],
                    },
                    UrlDesc {
                        url: "https://example.com/sub3.html".to_string(),
                        title: "Sub section 3".to_string(),
                        sub_urls: vec![],
                    },
                ],
            },
        ]
    }
}

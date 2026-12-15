//! Runs table-of-contents discovery over the test sites.

#[path = "../../fixtures/test_sites.rs"]
#[allow(dead_code)]
mod test_sites;

use kuchikikiki::traits::TendrilSink;
use rknit_sources::web::sitemap::*;
use rknit_sources::web::toc_discovery::*;
use rknit_sources::web::*;
use std::collections::HashSet;
use test_sites::*;

fn handbook(page: &str) -> String {
    format!("{}{}", HANDBOOK_URL, page)
}

/// Returns every URL a page links to on its own site, excluding its own
/// anchors: the content of a table of contents made from the whole page.
fn site_links(html: &str, page_url: &str) -> HashSet<String> {
    let page = url::Url::parse(page_url).unwrap();
    kuchikikiki::parse_html()
        .one(html)
        .select("a[href]")
        .unwrap()
        .filter_map(|a| {
            let mut target = page.join(a.attributes.borrow().get("href")?).ok()?;
            let to_own_anchor = target.fragment().is_some() && {
                let mut without = target.clone();
                without.set_fragment(None);
                without == page
            };
            target.set_fragment(None);
            (target.host_str() == page.host_str() && !to_own_anchor).then(|| target.to_string())
        })
        .collect()
}

fn all_urls(urls: &[UrlDesc], all: &mut HashSet<String>) {
    for url in urls {
        all.insert(url.url.clone());
        all_urls(&url.sub_urls, all);
    }
}

#[test]
fn a_books_contents_page_gives_its_chapters_with_their_nesting() {
    let url = handbook("toc.html");
    let html = saved_page(HANDBOOK, url.as_str());

    let candidates = toc_candidates_in_page(html.as_str(), url.as_str());

    // The page is only the contents list, so there is one candidate, and it
    // contains every chapter the page links to.
    assert_eq!(candidates.len(), 1);
    let toc = &candidates[0];
    assert_eq!(toc.source, TocSource::Navigation);
    let mut found = HashSet::new();
    all_urls(&toc.urls, &mut found);
    assert_eq!(found, site_links(html.as_str(), url.as_str()));
    assert_eq!(toc.url_count as usize, found.len());

    // Chapter 4 contains its three sections, in the book's order.
    let chapter_4 = toc
        .urls
        .iter()
        .find(|entry| entry.url == handbook("ch04-00-understanding-tallies.html"))
        .unwrap();
    assert_eq!(chapter_4.title, "4. Understanding Tallies");
    assert_eq!(
        chapter_4.sub_urls.iter().map(|u| u.url.clone()).collect::<Vec<_>>(),
        [
            handbook("ch04-01-what-is-a-tally.html"),
            handbook("ch04-02-counting-and-borrowing.html"),
            handbook("ch04-03-windows.html"),
        ]
    );
    assert_eq!(chapter_4.sub_urls[0].title, "4.1. What Is a Tally?");
}

#[test]
fn a_chapter_with_a_scripted_sidebar_advertises_the_same_tree_as_the_contents_page() {
    let url = handbook("ch04-01-what-is-a-tally.html");
    let html = saved_page(HANDBOOK, url.as_str());
    // Only the site search can load the sidebar's noscript iframe.
    assert!(toc_candidates_in_page(html.as_str(), url.as_str()).is_empty());
    let site = DownloaderFromLocalCache {
        site: HANDBOOK,
        latency: std::time::Duration::ZERO,
    };
    let contents = handbook("toc.html");
    let expected = toc_candidates_in_page(&saved_page(HANDBOOK, &contents), &contents);
    let found = discover_toc(&html, &url, &site);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].source, TocSource::Navigation);
    assert_eq!(found[0].urls, expected[0].urls);
    assert_eq!(Origin::found(&url, &found[0]).pages(&site).unwrap(), expected[0].urls);
}

#[test]
fn a_tutorials_archive_gives_every_tutorial() {
    let url = "https://www.tutorials.example/library";
    let html = saved_file(TUTORIALS_ARCHIVE);

    let candidates = toc_candidates_in_page(html.as_str(), url);

    let mut found = HashSet::new();
    all_urls(&candidates[0].urls, &mut found);
    assert_eq!(found, site_links(html.as_str(), url));
    // Including the five that the user used to select by hand.
    let selected = sitemap_from_html_str(SITEMAP_CONTAINER, TUTORIALS_URL);
    assert!(selected.iter().all(|url| found.contains(&url.url)));
}

#[test]
fn an_article_page_proposes_only_its_small_menus() {
    // A tutorial is not a contents page. Its candidates are the site's menus
    // and its related-tutorials box, and none of them has enough links for a book.
    let url = "https://www.tutorials.example/3107-testing-view-models";
    let html = saved_page(TUTORIALS, url);

    let candidates = toc_candidates_in_page(html.as_str(), url);

    assert!(!candidates.is_empty());
    assert!(candidates.iter().all(|candidate| candidate.url_count <= 10));
}

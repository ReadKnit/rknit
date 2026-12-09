//! The origin of a document's pages. It is stored with the document so that
//! the document can be fetched again the same way: the page where its table
//! of contents was found, which table of contents it was, and which pages
//! were excluded.

use super::dom::parse_html_document;
use super::robots::Robots;
use super::toc_discovery::{discover_toc, links_in_html, TocCandidate};
use super::{Downloader, UrlDesc, WebSource};
use rknit_api::contract::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;

/// The origin of a document's pages. As JSON, it is the `source` a library
/// stores with a document (see the description of `Library::fetch`). Its
/// fields are written in alphabetical order of their names, as every client
/// writes them, so the same origin always produces the same text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    /// The page where the table of contents was found.
    pub address: String,
    /// The pages in the order the user arranged them by hand, including the
    /// links the user added among them. A refetch keeps that order and puts
    /// the pages listed since then after them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arranged: Option<Vec<UrlDesc>>,
    /// The pages of the table of contents that were excluded. A refetch
    /// excludes them too.
    #[serde(default)]
    pub excluded: Vec<String>,
    /// Whether the same-site pages that the kept pages link to are fetched too.
    #[serde(default)]
    pub follow_internal_links: bool,
    /// Whether the page at `address` is one of the document's pages. It is
    /// the first page, unless the listed pages already include it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub includes_address: bool,
    /// The pages themselves, when they were given directly instead of discovered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<UrlDesc>>,
    /// The parts of the page where the links were picked, as CSS selectors,
    /// used to extract the links again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picked: Option<Vec<String>>,
    /// How the table of contents was found, as the name of a `TocSource`
    /// ("navigation", "feed"), or a client-defined name for
    /// links that were given or picked.
    pub toc: String,
    /// Its label, which distinguishes tables of contents of the same kind.
    #[serde(default)]
    pub toc_label: String,
}

impl Origin {
    /// Creates the origin of a document made from the table of contents
    /// `candidate`, found in the page at `address`, with nothing excluded.
    pub fn found(address: &str, candidate: &TocCandidate) -> Origin {
        Origin {
            address: address.to_string(),
            toc: candidate.source.name(),
            toc_label: candidate.label.clone(),
            ..Default::default()
        }
    }

    /// Parses the origin a document stores as its `source`. Fails for a
    /// document stored before origins were recorded, or one whose client
    /// described its source in its own format.
    pub fn of(source: &str) -> Result<Origin> {
        serde_json::from_str(source).map_err(|_| {
            Error::new("This document does not say where its pages came from, so it cannot be fetched again")
        })
    }

    /// Returns the origin as the `source` string a document stores.
    pub fn json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Returns the pages of `urls` that were not excluded, with their nesting.
    /// The pages nested under an excluded page take that page's position.
    fn kept(&self, urls: &[UrlDesc]) -> Vec<UrlDesc> {
        without(urls, &self.excluded.iter().map(String::as_str).collect())
    }

    /// Orders `listed`, the pages a page lists now that were not excluded, as
    /// the document has them. The pages arranged by hand come first, followed
    /// by the listed pages that are not among them. The page at `address` is
    /// inserted first when it is one of the document's pages and is not
    /// already among them.
    fn placed(&self, listed: Vec<UrlDesc>) -> Vec<UrlDesc> {
        let mut pages = match &self.arranged {
            Some(arranged) => {
                let since = without(&listed, &addresses(arranged));
                arranged.iter().cloned().chain(since).collect()
            }
            None => listed,
        };
        let page = |url: &str| url.split('#').next().unwrap_or_default().to_string();
        if self.includes_address && !addresses(&pages).iter().any(|url| page(url) == page(&self.address)) {
            pages.insert(
                0,
                UrlDesc {
                    url: self.address.clone(),
                    ..Default::default()
                },
            );
        }
        pages
    }

    /// Returns the pages to fetch the document from again, in their current
    /// state. If links were given, they are returned unchanged. Otherwise the
    /// page at `address` is downloaded again through `downloader`, and the
    /// links are taken from the parts of it where they were picked, or from
    /// its table of contents of the same kind (the one with the same label,
    /// when there are several), including new pages. The excluded pages stay
    /// excluded. The page itself is included when it is one of the document's
    /// pages (`includes_address`), and the pages arranged by hand come first,
    /// in their order (`arranged`).
    pub fn pages(&self, downloader: &dyn Downloader) -> Result<Vec<UrlDesc>> {
        if let Some(links) = &self.links {
            return Ok(self.kept(links));
        }
        let page = downloader.download_url_content_as_string(&self.address)?;
        let (listed, lister) = match &self.picked {
            Some(selectors) => (self.picked_links(&page, selectors)?, "part of the page that was picked"),
            None => (self.table_of_contents(&page, downloader)?, "table of contents"),
        };
        let kept = self.kept(&listed);
        if kept.is_empty() && self.arranged.is_none() {
            return Err(Error::new(format!(
                "The {} at {} lists none of the pages that were kept",
                lister, self.address
            )));
        }
        Ok(self.placed(kept))
    }

    /// Returns those pages for a check the user did not request (the check
    /// of a watched source). It behaves like `pages`, but fails if the site's
    /// `robots.txt` disallows the page that lists them.
    pub fn pages_unasked(&self, downloader: &dyn Downloader) -> Result<Vec<UrlDesc>> {
        if self.links.is_none() && !Robots::of(&self.address, downloader).allows(&self.address) {
            return Err(Error::new(format!(
                "The site's robots.txt asks programs not to fetch {}: it is checked only when you ask",
                self.address
            )));
        }
        self.pages(downloader)
    }

    /// Returns the read of those pages through `downloader`. This read
    /// fetches the document again.
    pub fn source(&self, downloader: Arc<dyn Downloader>) -> Result<WebSource> {
        Ok(self.source_of(&self.pages(downloader.as_ref())?, downloader))
    }

    /// Returns the read of the pages in `listed` that were not excluded,
    /// through `downloader`. This read fetches the document the first time,
    /// when its table of contents is already available.
    pub fn source_of(&self, listed: &[UrlDesc], downloader: Arc<dyn Downloader>) -> WebSource {
        WebSource {
            follow_internal_links: self.follow_internal_links,
            ..WebSource::new(self.kept(listed), downloader)
        }
    }

    /// Returns the links in the parts of `page` that `selectors` match.
    fn picked_links(&self, page: &str, selectors: &[String]) -> Result<Vec<UrlDesc>> {
        let document = parse_html_document(page);
        let parts: String = selectors
            .iter()
            .filter_map(|selector| document.select_first(selector).ok())
            .map(|part| format!("<div>{}</div>", part.as_node()))
            .collect();
        if parts.is_empty() {
            return Err(Error::new(format!(
                "The part of {} the links were picked in is no longer there",
                self.address
            )));
        }
        Ok(links_in_html(&parts, &self.address))
    }

    /// Returns the pages of the table of contents of `page` that is found the
    /// same way as the original: the one with the same label, or another of
    /// the same kind when the site has changed its label.
    fn table_of_contents(&self, page: &str, downloader: &dyn Downloader) -> Result<Vec<UrlDesc>> {
        let mut candidates = discover_toc(page, &self.address, downloader);
        candidates.retain(|candidate| candidate.source.name() == self.toc);
        let same_label = candidates
            .iter()
            .position(|candidate| candidate.label == self.toc_label);
        if candidates.is_empty() {
            return Err(Error::new(format!(
                "{} has no table of contents found as {} ({})",
                self.address, self.toc, self.toc_label
            )));
        }
        Ok(candidates.swap_remove(same_label.unwrap_or(0)).urls)
    }
}

/// Returns the pages of `urls` that are not in `left_out`, with their
/// nesting. The pages nested under an excluded page take that page's
/// position.
fn without(urls: &[UrlDesc], left_out: &HashSet<&str>) -> Vec<UrlDesc> {
    urls.iter()
        .flat_map(|entry| {
            let under = without(&entry.sub_urls, left_out);
            if left_out.contains(entry.url.as_str()) {
                return under;
            }
            vec![UrlDesc {
                url: entry.url.clone(),
                title: entry.title.clone(),
                sub_urls: under,
            }]
        })
        .collect()
}

/// Returns every address `urls` lists, including nested ones.
fn addresses(urls: &[UrlDesc]) -> HashSet<&str> {
    urls.iter()
        .flat_map(|entry| std::iter::once(entry.url.as_str()).chain(addresses(&entry.sub_urls)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Serves pages from a map.
    struct Site(HashMap<&'static str, &'static str>);

    impl Downloader for Site {
        fn download_url_content_as_string(&self, url: &str) -> Result<String> {
            self.0
                .get(url)
                .map(|page| page.to_string())
                .ok_or_else(|| Error::new(format!("No page {}", url)))
        }

        fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
            Err(Error::new(format!("No file {}", url)))
        }
    }

    const CONTENTS: &str = r#"<html><body>
        <nav class="toc"><ul>
            <li><a href="/book/one">One</a><ul><li><a href="/book/one/a">One A</a></li></ul></li>
            <li><a href="/book/two">Two</a></li>
            <li><a href="/book/three">Three</a></li>
            <li><a href="/book/four">Four</a></li>
        </ul></nav>
        <div id="more"><a href="/book/five">Five</a> <a href="/book/six">Six</a></div>
    </body></html>"#;

    fn site() -> Site {
        Site(HashMap::from([("http://example.com/book/", CONTENTS)]))
    }

    fn in_order(urls: &[UrlDesc]) -> Vec<String> {
        urls.iter()
            .flat_map(|entry| std::iter::once(entry.url.clone()).chain(in_order(&entry.sub_urls)))
            .collect()
    }

    #[test]
    fn an_origin_is_the_json_the_apps_keep_with_a_book() {
        let kept = r#"{"address":"http://example.com/book/","excluded":["http://example.com/book/two"],"follow_internal_links":true,"toc":"navigation","toc_label":"Contents"}"#;
        let origin = Origin::of(kept).unwrap();
        assert_eq!(origin.excluded, ["http://example.com/book/two"]);
        assert!(origin.follow_internal_links && origin.links.is_none() && origin.picked.is_none());
        assert_eq!(origin.json(), kept);
        // A document stored with no source.
        assert!(Origin::of("null").is_err());
    }

    #[test]
    fn a_check_no_one_asked_for_leaves_a_page_robots_txt_forbids() {
        let origin = Origin::of(
            r#"{"address":"http://example.com/book/","excluded":[],"toc":"navigation","toc_label":"Contents"}"#,
        )
        .unwrap();
        let open = Site(HashMap::from([
            ("http://example.com/book/", CONTENTS),
            ("http://example.com/robots.txt", "User-agent: *\nDisallow: /admin/\n"),
        ]));
        assert_eq!(origin.pages_unasked(&open).unwrap(), origin.pages(&open).unwrap());
        let closed = Site(HashMap::from([
            ("http://example.com/book/", CONTENTS),
            ("http://example.com/robots.txt", "User-agent: *\nDisallow: /book/\n"),
        ]));
        assert_eq!(
            origin.pages_unasked(&closed).unwrap_err().cause,
            "The site's robots.txt asks programs not to fetch http://example.com/book/: it is checked only when you ask"
        );
        // When the user requests it, the page is read as before.
        assert!(!origin.pages(&closed).unwrap().is_empty());
    }

    #[test]
    fn links_that_were_given_are_fetched_again_as_they_are_without_loading_a_page() {
        let origin = Origin::of(
            r#"{"address":"http://example.com/a","excluded":[],"follow_internal_links":true,
                "links":[{"url":"http://example.com/a"},{"url":"http://example.com/b","title":"B"}],
                "toc":"links","toc_label":"Links given in the menu bar"}"#,
        )
        .unwrap();
        let source = origin.source(Arc::new(Site(HashMap::new()))).unwrap();
        assert_eq!(in_order(&source.urls), ["http://example.com/a", "http://example.com/b"]);
        assert_eq!(source.urls[1].title, "B");
        assert!(source.follow_internal_links);
    }

    #[test]
    fn the_table_of_contents_is_found_again_by_its_kind_without_the_pages_left_out() {
        let origin = Origin {
            address: "http://example.com/book/".to_string(),
            toc: "navigation".to_string(),
            // The site uses a different label now.
            toc_label: "What it was called".to_string(),
            excluded: vec![
                "http://example.com/book/one".to_string(),
                "http://example.com/book/three".to_string(),
            ],
            ..Default::default()
        };
        // The pages nested under an excluded page take its position.
        assert_eq!(
            in_order(&origin.pages(&site()).unwrap()),
            [
                "http://example.com/book/one/a",
                "http://example.com/book/two",
                "http://example.com/book/four"
            ]
        );
    }

    #[test]
    fn the_origin_of_a_table_of_contents_finds_it_again_and_reads_what_was_kept_of_it() {
        let site = Arc::new(site());
        let contents = discover_toc(CONTENTS, "http://example.com/book/", site.as_ref()).remove(0);
        let origin = Origin {
            excluded: vec!["http://example.com/book/two".to_string()],
            ..Origin::found("http://example.com/book/", &contents)
        };
        assert_eq!(
            (origin.toc.as_str(), origin.toc_label.as_str()),
            ("navigation", contents.label.as_str())
        );
        // The first read, with the pages already available, and a later one, discovered again.
        let kept = [
            "http://example.com/book/one",
            "http://example.com/book/one/a",
            "http://example.com/book/three",
            "http://example.com/book/four",
        ];
        assert_eq!(in_order(&origin.source_of(&contents.urls, site.clone()).urls), kept);
        assert_eq!(
            in_order(&Origin::of(&origin.json()).unwrap().source(site).unwrap().urls),
            kept
        );
    }

    #[test]
    fn the_page_itself_is_first_unless_it_is_listed_and_pages_put_in_order_by_hand_stay_so() {
        let mut origin = Origin {
            address: "http://example.com/book/".to_string(),
            toc: "navigation".to_string(),
            excluded: vec![
                "http://example.com/book/one".to_string(),
                "http://example.com/book/one/a".to_string(),
            ],
            includes_address: true,
            ..Default::default()
        };
        assert_eq!(
            in_order(&origin.pages(&site()).unwrap()),
            [
                "http://example.com/book/",
                "http://example.com/book/two",
                "http://example.com/book/three",
                "http://example.com/book/four"
            ]
        );
        // Arranged by hand, with a link added among them. The pages the page
        // lists that are neither among them nor excluded come after.
        let page = |url: &str| UrlDesc {
            url: url.to_string(),
            ..Default::default()
        };
        origin.arranged = Some(vec![
            page("http://example.com/book/three"),
            page("http://example.com/elsewhere"),
            page("http://example.com/book/#top"),
            page("http://example.com/book/two"),
        ]);
        let kept = r#"{"address":"http://example.com/book/","arranged":[{"url":"http://example.com/book/three","title":"","sub_urls":[]},{"url":"http://example.com/elsewhere","title":"","sub_urls":[]},{"url":"http://example.com/book/#top","title":"","sub_urls":[]},{"url":"http://example.com/book/two","title":"","sub_urls":[]}],"excluded":["http://example.com/book/one","http://example.com/book/one/a"],"follow_internal_links":false,"includes_address":true,"toc":"navigation","toc_label":""}"#;
        assert_eq!(origin.json(), kept);
        assert_eq!(
            in_order(&Origin::of(kept).unwrap().pages(&site()).unwrap()),
            [
                "http://example.com/book/three",
                "http://example.com/elsewhere",
                "http://example.com/book/#top",
                "http://example.com/book/two",
                "http://example.com/book/four"
            ]
        );
        // With every listed page excluded, the arranged pages are the document's pages.
        origin
            .excluded
            .extend(["two", "three", "four"].map(|name| format!("http://example.com/book/{}", name)));
        assert_eq!(origin.pages(&site()).unwrap().len(), 4);
    }

    #[test]
    fn a_table_of_contents_of_a_kind_the_page_no_longer_has_is_not_found() {
        let origin = Origin {
            address: "http://example.com/book/".to_string(),
            toc: "feed".to_string(),
            toc_label: "Posts".to_string(),
            ..Default::default()
        };
        assert_eq!(
            origin.pages(&site()).unwrap_err().cause,
            "http://example.com/book/ has no table of contents found as feed (Posts)"
        );
    }

    #[test]
    fn picked_links_are_taken_again_from_the_same_part_of_the_page() {
        let mut origin = Origin {
            address: "http://example.com/book/".to_string(),
            toc: "selection".to_string(),
            picked: Some(vec!["#more".to_string()]),
            ..Default::default()
        };
        assert_eq!(
            in_order(&origin.pages(&site()).unwrap()),
            ["http://example.com/book/five", "http://example.com/book/six"]
        );
        origin.picked = Some(vec!["#gone".to_string()]);
        assert_eq!(
            origin.pages(&site()).unwrap_err().cause,
            "The part of http://example.com/book/ the links were picked in is no longer there"
        );
    }
}

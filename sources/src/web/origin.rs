use super::dom::parse_html_document;
use super::robots::Robots;
use super::toc_discovery::{discover_toc_at, links_in_html, merged_pages, TocCandidate, TocSource};
use super::{Downloader, UrlDesc, WebSource};
use rknit_api::contract::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arranged: Option<Vec<UrlDesc>>,
    #[serde(default)]
    pub excluded: Vec<String>,
    #[serde(default)]
    pub follow_internal_links: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub includes_address: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<UrlDesc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picked: Option<Vec<String>>,
    pub toc: String,
    #[serde(default)]
    pub toc_label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toc_pages: Vec<String>,
}

impl Origin {
    pub fn found(address: &str, candidate: &TocCandidate) -> Origin {
        // Feeds and sitemaps can rotate their entire contents between reads.
        let mut toc_pages = Vec::new();
        if matches!(candidate.source, TocSource::Navigation | TocSource::ArticleList) {
            toc_pages.extend(addresses(&candidate.urls).into_iter().map(str::to_owned));
            toc_pages.sort_unstable();
        }
        Origin {
            toc_pages,
            address: address.to_string(),
            toc: candidate.source.name(),
            toc_label: candidate.label.clone(),
            ..Default::default()
        }
    }

    pub fn of(source: &str) -> Result<Origin> {
        serde_json::from_str(source).map_err(|_| {
            Error::new("This document does not say where its pages came from, so it cannot be fetched again")
        })
    }

    pub fn json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    fn kept(&self, urls: &[UrlDesc]) -> Vec<UrlDesc> {
        without(urls, &self.excluded.iter().map(String::as_str).collect())
    }

    fn placed(&self, listed: Vec<UrlDesc>) -> Vec<UrlDesc> {
        let mut pages = match &self.arranged {
            Some(arranged) => {
                let mut placed = addresses(arranged);
                if self.toc == "merged" {
                    placed = placed.into_iter().filter_map(|url| url.split('#').next()).collect();
                }
                let since = without(&listed, &placed);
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

    pub fn pages(&self, downloader: &dyn Downloader) -> Result<Vec<UrlDesc>> {
        if let Some(links) = &self.links {
            return Ok(self.kept(links));
        }
        let listed = match &self.picked {
            Some(selectors) => {
                let (page, address) = downloader.download_page(&self.address)?;
                self.picked_links(&page, &address, selectors)?
            }
            None => self.table_of_contents(downloader)?,
        };
        let kept = self.kept(&listed);
        if kept.is_empty() && self.arranged.is_none() {
            let source = match &self.picked {
                Some(_) => format!("The picked part of {}", self.address),
                None => format!("The table of contents at {}", self.address),
            };
            let reason = if listed.is_empty() {
                "lists no pages"
            } else {
                "lists none of the kept pages"
            };
            return Err(Error::new(format!("{} {}", source, reason)));
        }
        Ok(self.placed(kept))
    }

    pub fn pages_unasked(&self, downloader: &dyn Downloader) -> Result<Vec<UrlDesc>> {
        if self.links.is_none() && !Robots::of(&self.address, downloader).allows(&self.address) {
            return Err(Error::new(format!(
                "The site's robots.txt asks programs not to fetch {}: it is checked only when you ask",
                self.address
            )));
        }
        self.pages(downloader)
    }

    pub fn source(&self, downloader: Arc<dyn Downloader>) -> Result<WebSource> {
        let downloader = super::Retrying::for_discovery(downloader);
        Ok(self.source_of(&self.pages(downloader.as_ref())?, downloader))
    }

    pub fn source_of(&self, listed: &[UrlDesc], downloader: Arc<dyn Downloader>) -> WebSource {
        WebSource {
            excluded: self.excluded.clone(),
            follow_internal_links: self.follow_internal_links,
            ..WebSource::new(self.kept(listed), downloader)
        }
    }

    fn picked_links(&self, page: &str, address: &str, selectors: &[String]) -> Result<Vec<UrlDesc>> {
        let document = parse_html_document(page);
        let parts: String = selectors
            .iter()
            .filter_map(|selector| document.select_first(selector).ok())
            .map(|part| format!("<div>{}</div>", part.as_node()))
            .collect();
        if parts.is_empty() {
            return Err(Error::new(format!(
                "The selected link region on {} is no longer present",
                self.address
            )));
        }
        Ok(links_in_html(&parts, address))
    }

    fn table_of_contents(&self, downloader: &dyn Downloader) -> Result<Vec<UrlDesc>> {
        let mut candidates = discover_toc_at(&self.address, downloader)?;
        if self.toc == "merged" {
            let pages = merged_pages(candidates);
            let listed = addresses(&pages);
            if !self.toc_pages.is_empty() && !self.toc_pages.iter().any(|url| listed.contains(url.as_str())) {
                return Err(Error::new(format!("{} lists none of the saved chapters", self.address)));
            }
            return Ok(pages);
        }
        candidates.retain(|candidate| candidate.source.name() == self.toc);
        if candidates.is_empty() {
            let message = if self.toc_label.is_empty() {
                format!("{} has no '{}' table of contents", self.address, self.toc)
            } else {
                format!(
                    "{} has no '{}' table of contents ({})",
                    self.address, self.toc, self.toc_label
                )
            };
            return Err(Error::new(message));
        }
        let ambiguous = || {
            Error::new(format!(
                "Cannot identify the saved table of contents at {}. Check the available tables and fetch a new book.",
                self.address
            ))
        };
        if self.toc_pages.is_empty() {
            if candidates.iter().any(|candidate| candidate.label == self.toc_label) {
                candidates.retain(|candidate| candidate.label == self.toc_label);
            }
        } else {
            let saved: HashSet<_> = self.toc_pages.iter().map(String::as_str).collect();
            let score = |candidate: &TocCandidate| {
                let pages = addresses(&candidate.urls);
                let shared = saved.intersection(&pages).count();
                (shared, pages == saved, candidate.label == self.toc_label)
            };
            let best = candidates.iter().map(score).max().ok_or_else(ambiguous)?;
            if best.0 == 0 {
                return Err(ambiguous());
            }
            candidates.retain(|candidate| score(candidate) == best);
        }
        if candidates.len() != 1 {
            return Err(ambiguous());
        }
        Ok(candidates.remove(0).urls)
    }
}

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

fn addresses(urls: &[UrlDesc]) -> HashSet<&str> {
    urls.iter()
        .flat_map(|entry| std::iter::once(entry.url.as_str()).chain(addresses(&entry.sub_urls)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::toc_discovery::discover_toc;
    use std::collections::HashMap;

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
            toc_label: "What it was called".to_string(),
            excluded: vec![
                "http://example.com/book/one".to_string(),
                "http://example.com/book/three".to_string(),
            ],
            ..Default::default()
        };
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
            "http://example.com/book/ has no 'feed' table of contents (Posts)"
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
            "The selected link region on http://example.com/book/ is no longer present"
        );
    }
}

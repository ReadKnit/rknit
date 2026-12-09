//! Reads a site's AI-use reservations: whether it reserves its pages from
//! AI training or from text and data mining. A site states this in its
//! `robots.txt` (a `Content-Signal`) or in `/.well-known/tdmrep.json` (an
//! entry with `tdm-reservation` 1). A read checks the site of each of its
//! pages after the pages are read. The document stores the result
//! (`Document::reserved`), so a client can inform the user before the
//! document is sent to a model. A reservation does not block anything.

use super::robots::Robots;
use super::{Downloader, UrlDesc};
use rknit_api::ir::Reservation;
use url::Url;

const FILES: [&str; 2] = ["robots.txt", "tdmrep.json"];

/// Collects the sites of `urls` and of their nested pages, each once, in order.
fn sites(urls: &[UrlDesc], into: &mut Vec<Url>) {
    for url_desc in urls {
        if let Ok(site) = Url::parse(&url_desc.url).and_then(|url| url.join("/")) {
            if !into.contains(&site) {
                into.push(site);
            }
        }
        sites(&url_desc.sub_urls, into);
    }
}

/// Returns the location of each file that may contain a reservation, for the sites of `urls`.
fn addresses(urls: &[UrlDesc]) -> Vec<(Url, [String; 2])> {
    let mut found = vec![];
    sites(urls, &mut found);
    found
        .into_iter()
        .map(|site| {
            let at = |path| site.join(path).map(String::from).unwrap_or_default();
            let files = [at("/robots.txt"), at("/.well-known/tdmrep.json")];
            (site, files)
        })
        .collect()
}

/// Returns whether the `tdmrep.json` with this `text` reserves any part of its site.
fn reserved_in_policy(text: &str) -> bool {
    serde_json::from_str::<Vec<serde_json::Value>>(text).is_ok_and(|entries| {
        entries
            .iter()
            .any(|entry| entry.get("tdm-reservation").and_then(|reserved| reserved.as_u64()) == Some(1))
    })
}

/// Returns the sites of `urls` that reserve their pages, each with the
/// file that states it. A file that a site does not have states nothing.
pub(crate) fn reservations(urls: &[UrlDesc], downloader: &dyn Downloader) -> Vec<Reservation> {
    addresses(urls)
        .into_iter()
        .filter_map(|(site, [robots, policy])| {
            let text = |address: &str| downloader.download_url_content_as_string(address).unwrap_or_default();
            let file = if Robots::parse(&text(&robots)).reserves_ai() {
                FILES[0]
            } else if reserved_in_policy(&text(&policy)) {
                FILES[1]
            } else {
                return None;
            };
            Some(Reservation {
                site: site.host_str().unwrap_or_default().to_string(),
                file: file.to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::contract::{Error, Result};
    use std::collections::HashMap;

    struct Site(HashMap<&'static str, &'static str>);

    impl Downloader for Site {
        fn download_url_content_as_string(&self, url: &str) -> Result<String> {
            self.0
                .get(url)
                .map(|text| text.to_string())
                .ok_or_else(|| Error::new(format!("No file {}", url)))
        }

        fn download_url_content(&self, _url: &str) -> Result<Vec<u8>> {
            Ok(vec![])
        }
    }

    #[test]
    fn a_site_reserves_its_pages_in_its_robots_txt_or_its_tdmrep_json() {
        let page = |url: &str| UrlDesc {
            url: url.to_string(),
            ..Default::default()
        };
        let urls = [
            page("https://signal.com/a"),
            page("https://signal.com/b"),
            page("https://policy.com/a"),
            page("https://open.com/a"),
        ];
        let site = Site(HashMap::from([
            (
                "https://signal.com/robots.txt",
                "User-agent: *\nContent-Signal: search=yes, ai-train=no\nAllow: /\n",
            ),
            ("https://policy.com/robots.txt", "User-agent: *\nDisallow: /private/\n"),
            (
                "https://policy.com/.well-known/tdmrep.json",
                r#"[{"location": "/", "tdm-reservation": 1}]"#,
            ),
            (
                "https://open.com/robots.txt",
                "User-agent: *\nContent-Signal: ai-train=yes\n",
            ),
            (
                "https://open.com/.well-known/tdmrep.json",
                r#"[{"location": "/", "tdm-reservation": 0}]"#,
            ),
        ]));
        let reserved: Vec<(String, String)> = reservations(&urls, &site)
            .into_iter()
            .map(|reservation| (reservation.site, reservation.file))
            .collect();
        assert_eq!(
            reserved,
            vec![
                ("signal.com".to_string(), "robots.txt".to_string()),
                ("policy.com".to_string(), "tdmrep.json".to_string())
            ]
        );
    }
}

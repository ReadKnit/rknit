//! Reads what a site's `robots.txt` asks of automated clients. Pages that a
//! person chose are fetched as chosen, as a browser does. Pages that no one
//! chose individually are subject to the file:
//! - the pages a sitemap offers as a table of contents,
//! - the pages followed from a chosen page's links,
//! - the check of a watched source.
//!
//! A site with no `robots.txt`, or one that cannot be read, has no rules.

use super::Downloader;
use url::Url;

/// The user-agent name ReadKnit matches in a `robots.txt`.
const NAME: &str = "readknit";

/// The rules of the group that applies to ReadKnit: the group that names
/// it, otherwise the group for every client (`*`).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Robots {
    /// Each rule is a path pattern and whether it allows the path.
    rules: Vec<(String, bool)>,
    /// Whether the group reserves the site's pages from AI training or
    /// from being passed to a model (a `Content-Signal` with `ai-train=no`
    /// or `ai-input=no`).
    reserved: bool,
}

impl Robots {
    /// Parses the rules of the `robots.txt` with this `text`.
    pub fn parse(text: &str) -> Robots {
        let mut named: Option<Vec<(String, bool)>> = None;
        let mut any: Vec<(String, bool)> = vec![];
        let (mut named_reserved, mut any_reserved) = (false, false);
        // Which clients the current group applies to, and whether its rules
        // have started: a `User-agent` line after them starts another group.
        let (mut to_named, mut to_any, mut in_rules) = (false, false, false);
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or_default();
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
            match key.as_str() {
                "user-agent" => {
                    if in_rules {
                        (to_named, to_any, in_rules) = (false, false, false);
                    }
                    let agent = value.to_ascii_lowercase();
                    to_any |= agent == "*";
                    if agent == NAME {
                        to_named = true;
                        named.get_or_insert_with(Vec::new);
                    }
                }
                "allow" | "disallow" => {
                    in_rules = true;
                    // An empty Disallow disallows nothing.
                    if value.is_empty() {
                        continue;
                    }
                    let rule = (value.to_string(), key == "allow");
                    if to_named {
                        named.get_or_insert_with(Vec::new).push(rule.clone());
                    }
                    if to_any {
                        any.push(rule);
                    }
                }
                "content-signal" => {
                    let reserved = value.split(',').any(|signal| {
                        let signal: String = signal
                            .chars()
                            .filter(|c| !c.is_whitespace())
                            .collect::<String>()
                            .to_ascii_lowercase();
                        signal == "ai-train=no" || signal == "ai-input=no"
                    });
                    named_reserved |= reserved && to_named;
                    any_reserved |= reserved && to_any;
                }
                _ => {}
            }
        }
        match named {
            Some(rules) => Robots {
                rules,
                reserved: named_reserved,
            },
            None => Robots {
                rules: any,
                reserved: any_reserved,
            },
        }
    }

    /// Returns whether the site reserves its pages from AI uses.
    pub fn reserves_ai(&self) -> bool {
        self.reserved
    }

    /// Returns the rules of the site of `page_url`, reading its `robots.txt`
    /// through `downloader`. Returns no rules for a downloader whose client
    /// does not honor robots.txt.
    pub fn of(page_url: &str, downloader: &dyn Downloader) -> Robots {
        if !downloader.courtesy().robots {
            return Robots::default();
        }
        Url::parse(page_url)
            .ok()
            .and_then(|page| page.join("/robots.txt").ok())
            .and_then(|robots| downloader.download_url_content_as_string(robots.as_str()).ok())
            .map(|text| Robots::parse(&text))
            .unwrap_or_default()
    }

    /// Returns whether the page at `url` may be fetched. The longest rule
    /// that matches its path decides. The page is allowed when an allow rule
    /// and a disallow rule of the same length match, and when no rule matches.
    pub fn allows(&self, url: &str) -> bool {
        let Ok(url) = Url::parse(url) else {
            return true;
        };
        let path = match url.query() {
            Some(query) => format!("{}?{}", url.path(), query),
            None => url.path().to_string(),
        };
        self.rules
            .iter()
            .filter(|(pattern, _)| matches(pattern, &path))
            .max_by_key(|(pattern, allow)| (pattern.len(), *allow))
            .is_none_or(|(_, allow)| *allow)
    }
}

/// Returns whether `path` starts with `pattern`. `*` matches any
/// characters, and `$` at the end of the pattern matches the end of the path.
fn matches(pattern: &str, path: &str) -> bool {
    let (pattern, to_end) = match pattern.strip_suffix('$') {
        Some(pattern) => (pattern, true),
        None => (pattern, false),
    };
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = path.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    for (place, part) in parts.iter().enumerate() {
        if to_end && place == parts.len() - 1 {
            return rest.ends_with(part);
        }
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    !to_end || rest.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_longest_rule_that_matches_a_path_decides() {
        let robots = Robots::parse(
            "User-agent: *\nDisallow: /private/\nAllow: /private/open/\nDisallow: /*.pdf$\nDisallow: /search?q=\n\n\
             User-agent: Other\nDisallow: /\n",
        );
        for (path, allowed) in [
            ("/", true),
            ("/docs/intro", true),
            ("/private/notes", false),
            ("/private/open/notes", true),
            ("/files/book.pdf", false),
            ("/files/book.pdf.html", true),
            ("/search?q=rust", false),
        ] {
            assert_eq!(robots.allows(&format!("https://site.com{}", path)), allowed, "{}", path);
        }
    }

    #[test]
    fn the_group_that_names_readknit_is_the_one_it_follows() {
        let robots = Robots::parse("User-agent: *\nDisallow: /\n\nUser-agent: ReadKnit\nDisallow: /drafts/\n");
        assert!(robots.allows("https://site.com/docs/intro"));
        assert!(!robots.allows("https://site.com/drafts/one"));
        // A group that names ReadKnit and disallows nothing lets it fetch everything.
        let open = Robots::parse("User-agent: *\nDisallow: /\n\nUser-agent: readknit\nDisallow:\n");
        assert!(open.allows("https://site.com/anything"));
    }

    #[test]
    fn a_site_that_says_nothing_asks_nothing() {
        assert!(Robots::default().allows("https://site.com/anything"));
        assert!(Robots::parse("Sitemap: https://site.com/sitemap.xml\n").allows("https://site.com/anything"));
    }
}

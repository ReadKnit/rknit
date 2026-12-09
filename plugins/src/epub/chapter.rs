use crate::html::{escaped, Html};
use rknit_api::contract::{published, source_host};
use rknit_api::ir::{Missing, Section};

/// The text of a chapter whose section has no content.
const BLANK_CHAPTER: &str = "<div>This page has no content.</div>";

/// Renders one section as its XHTML file in the EPUB: its title (`label`), its source, author and
/// publication date, then its content. For a page that could not be read (`failed`), the file
/// states the reason. `stylesheets` are hrefs relative to the chapter file, linked in order.
pub(crate) fn chapter_xhtml(
    section: &Section,
    label: &str,
    failed: Option<&Missing>,
    content: &Html,
    stylesheets: &[String],
) -> String {
    let title = escaped(label, false);
    let mut head = format!("    <title>{}</title>\n", title);
    for href in stylesheets {
        head.push_str(&format!(
            "    <link rel=\"stylesheet\" type=\"text/css\" href=\"{}\" />\n",
            escaped(href, true)
        ));
    }
    let mut body = format!("    <h1 class=\"title_head\">{}</h1>\n", title);
    if let Some(host) = source_host(section) {
        body.push_str(&format!(
            "    <div class=\"source_host\">Source: <a href=\"{}\">{}</a></div>\n",
            escaped(&section.attribution.source, true),
            escaped(&host, false)
        ));
    }
    // The author and the publication date, on one line
    let mut credits = vec![];
    if !section.attribution.author.is_empty() {
        credits.push(format!(
            "By <span class=\"author\">{}</span>",
            escaped(&section.attribution.author, false)
        ));
    }
    if let Some(published) = published(section) {
        let text = escaped(&published.text, false);
        credits.push(match published.date {
            Some(date) => format!(
                "<span class=\"published\">Published <time datetime=\"{}\">{}</time></span>",
                date, text
            ),
            None => format!("<span class=\"published\">Published {}</span>", text),
        });
    }
    if !credits.is_empty() {
        body.push_str(&format!("    <div class=\"credits\">{}</div>\n", credits.join(" · ")));
    }
    if let Some(failed) = failed {
        body.push_str(&format!(
            "    <div class=\"failed_page\"><b>This page couldn't be read.</b> {}</div>\n",
            escaped(&failed.reason, false)
        ));
    } else if section.blocks.is_empty() {
        body.push_str(BLANK_CHAPTER);
    } else {
        body.push_str(&content.blocks(&section.blocks));
    }
    format!(
        r###"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
    <head>
    <meta charset="utf-8" />
{head}    </head>
    <body>
{body}
    </body>
</html>"###,
        head = head,
        body = body
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::ir::{Attribution, Block, Inline};

    #[test]
    fn a_chapter_credits_its_source() {
        let section = Section {
            title: "Q & A".to_string(),
            attribution: Attribution {
                source: "https://example.com/a?b=1&c=2".to_string(),
                author: "Ann".to_string(),
                ..Default::default()
            },
            blocks: vec![Block::paragraph(vec![Inline::text("text")])],
            sections: vec![],
        };
        let content = Html {
            href: &|href| href.to_string(),
            image_src: &crate::html::image_src_as_is,
        };
        let xhtml = chapter_xhtml(&section, &section.title, None, &content, &[]);
        assert!(xhtml.contains("<title>Q &amp; A</title>"));
        assert!(xhtml.contains(r#"<a href="https://example.com/a?b=1&amp;c=2">example.com</a>"#));
        assert!(xhtml.contains(r#"By <span class="author">Ann</span>"#));
        assert!(xhtml.contains("<p>text</p>"));
        assert!(!xhtml.contains("Published"));
    }

    fn content() -> Html<'static> {
        Html {
            href: &|href| href.to_string(),
            image_src: &crate::html::image_src_as_is,
        }
    }

    #[test]
    fn a_chapter_says_when_its_page_was_published() {
        let published = |stated: &str| {
            let section = Section {
                title: "News".to_string(),
                attribution: Attribution {
                    published: stated.to_string(),
                    ..Default::default()
                },
                ..Default::default()
            };
            chapter_xhtml(&section, &section.title, None, &content(), &[])
        };
        assert!(published("2019-09-02T12:59:44Z").contains(
            r#"<div class="credits"><span class="published">Published <time datetime="2019-09-02">2 September 2019</time></span></div>"#
        ));
        // A date that the source states in another form is displayed as the source states it
        assert!(published("Spring & summer 2020")
            .contains(r#"<span class="published">Published Spring &amp; summer 2020</span>"#));
    }

    #[test]
    fn a_page_that_could_not_be_read_says_why() {
        let section = Section {
            title: "https://example.com/gone".to_string(),
            attribution: Attribution {
                source: "https://example.com/gone".to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let failed = Missing {
            address: "https://example.com/gone".to_string(),
            kind: rknit_api::ir::MissingKind::Page,
            reason: "HTTP error with code 404 for https://example.com/gone".to_string(),
        };
        let xhtml = chapter_xhtml(&section, &section.title, Some(&failed), &content(), &[]);
        assert!(
            xhtml.contains("<b>This page couldn't be read.</b> HTTP error with code 404 for https://example.com/gone")
        );
        assert!(xhtml.contains(r#"<a href="https://example.com/gone">example.com</a>"#));
        assert!(!xhtml.contains(BLANK_CHAPTER));
    }
}

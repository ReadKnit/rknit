//! IR → Markdown (CommonMark with GFM tables and strikethrough).

use regex::Regex;
use rknit_api::ir::*;
use std::collections::HashSet;
use std::sync::LazyLock;

/// A placeholder for a line break while inline content is assembled. Each context then writes the
/// line break in its own way.
const LINE_BREAK: char = '\u{E000}';

static ENTITY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"&(#[0-9]+|#[xX][0-9a-fA-F]+|[a-zA-Z][a-zA-Z0-9]*);").unwrap());
static ORDERED_MARKER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]+)([.)])(\s|$)").unwrap());
static RULE_LIKE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(=+|-+)\s*$").unwrap());

/// Escapes text so that Markdown displays it literally.
pub fn escape_text(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for (i, c) in chars.iter().enumerate() {
        match c {
            '\\' | '`' | '*' | '[' | ']' | '<' => {
                out.push('\\');
                out.push(*c);
            }
            // An underscore inside a word never starts emphasis
            '_' => {
                let inside_word = i > 0
                    && chars[i - 1].is_alphanumeric()
                    && chars.get(i + 1).is_some_and(|next| next.is_alphanumeric());
                if !inside_word {
                    out.push('\\');
                }
                out.push('_');
            }
            _ => out.push(*c),
        }
    }
    ENTITY.replace_all(out.as_str(), "&amp;$1;").to_string()
}

/// Returns a link or image destination that cannot end early.
pub fn link_destination(url: &str) -> String {
    url.trim()
        .replace(' ', "%20")
        .replace('(', "%28")
        .replace(')', "%29")
        .replace('<', "%3C")
        .replace('>', "%3E")
}

/// Splits assembled inline content at its line breaks.
fn inline_lines(raw: &str) -> Vec<&str> {
    raw.split(LINE_BREAK).map(str::trim).collect()
}

/// Escapes a line of text so that it is not parsed as a heading, quote, list item or rule.
pub fn escape_line_start(line: &str) -> String {
    if line.starts_with('#') || line.starts_with('>') || RULE_LIKE.is_match(line) {
        return format!("\\{}", line);
    }
    if line.starts_with("- ") || line.starts_with("+ ") || line == "-" || line == "+" {
        return format!("\\{}", line);
    }
    if let Some(found) = ORDERED_MARKER.captures(line) {
        let digits = found.get(1).unwrap().end();
        return format!("{}\\{}", &line[..digits], &line[digits..]);
    }
    line.to_string()
}

fn indent_continuation_lines(text: &str, indent: &str) -> String {
    text.lines()
        .enumerate()
        .map(|(i, line)| {
            if i == 0 || line.is_empty() {
                line.to_string()
            } else {
                format!("{}{}", indent, line)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn style_markers(style: Style) -> (&'static str, &'static str) {
    match style {
        Style::Strong => ("**", "**"),
        Style::Emphasis => ("*", "*"),
        Style::Strikethrough => ("~~", "~~"),
        Style::Superscript => ("<sup>", "</sup>"),
        Style::Subscript => ("<sub>", "</sub>"),
        Style::Keyboard => ("<kbd>", "</kbd>"),
    }
}

/// Returns the fence for a code block containing `text`: three or more backticks, long enough that
/// no run of backticks in the text closes the block early.
pub fn fence(text: &str) -> String {
    let mut fence = String::from("```");
    while text.contains(fence.as_str()) {
        fence.push('`');
    }
    fence
}

/// Returns a code span to be written after `before`.
pub fn code_span(text: &str, before: &str) -> String {
    let text = text.replace(['\n', '\r'], " ");
    // Two adjacent code spans would be parsed as one longer delimiter, so the second is written as
    // HTML instead
    if before.ends_with('`') {
        return format!("<code>{}</code>", htmlescape::encode_minimal(&text));
    }
    let mut longest_run = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest_run = longest_run.max(run);
    }
    let fence = "`".repeat(longest_run + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{}{}{}{}{}", fence, pad, text, pad, fence)
}

/// A rendered block. `is_list` keeps a list tight under the text of the item that contains it.
/// `is_text` marks a block that starts with a line of text, which can carry an anchor. The first
/// line of a code block, quote, table or rule is markup and cannot.
struct Written {
    is_list: bool,
    is_text: bool,
    text: String,
}

/// Context for rendering a section's IR blocks to Markdown: resolves link
/// destinations and emits `<a id="..."></a>` markers only for anchors in
/// `linked_anchors` (since Markdown has no native block IDs). Images keep
/// their original source (asset path or remote URL).
pub struct Markdown<'a> {
    pub href: &'a dyn Fn(&str) -> String,
    pub linked_anchors: &'a HashSet<String>,
}

impl Markdown<'_> {
    pub fn blocks(&self, blocks: &[Block]) -> String {
        join(self.written(blocks))
    }

    fn anchors(&self, anchors: &[String]) -> String {
        anchors
            .iter()
            .filter(|id| self.linked_anchors.contains(*id))
            .map(|id| format!("<a id=\"{}\"></a>", id))
            .collect()
    }

    fn written(&self, blocks: &[Block]) -> Vec<Written> {
        let mut out = vec![];
        for block in blocks {
            self.block(block, &mut out);
        }
        out
    }

    fn block(&self, block: &Block, out: &mut Vec<Written>) {
        // The anchors that precede the block go on a line of their own
        let before = self.anchors(&block.anchors);
        if !before.is_empty() {
            out.push(Written {
                is_list: false,
                is_text: true,
                text: before,
            });
        }
        let anchor = self.anchors(block.id.as_slice());
        let mut own: Vec<Written> = vec![];
        let mut push = |written: Written| {
            if !written.text.is_empty() {
                own.push(written);
            }
        };
        let text = |text: String| Written {
            is_list: false,
            is_text: true,
            text,
        };
        let markup = |text: String| Written {
            is_list: false,
            is_text: false,
            text,
        };
        match &block.kind {
            BlockKind::Heading { level, content } => {
                let heading = inline_lines(&self.inlines(content)).join(" ");
                out.push(markup(format!(
                    "{} {}{}",
                    "#".repeat((*level).clamp(1, 6) as usize),
                    anchor,
                    heading
                )));
                return;
            }
            BlockKind::Paragraph { content } => push(text(self.paragraph(content))),
            BlockKind::List { ordered, start, items } => push(Written {
                is_list: true,
                is_text: false,
                text: self.list(*ordered, *start, items),
            }),
            BlockKind::Quote { blocks } => {
                let quoted = self
                    .blocks(blocks)
                    .lines()
                    .map(|line| {
                        if line.is_empty() {
                            ">".to_string()
                        } else {
                            format!("> {}", line)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                push(markup(quoted));
            }
            BlockKind::Code { language, text } => {
                let text = text.trim_matches('\n');
                let fence = fence(text);
                push(markup(format!("{}{}\n{}\n{}", fence, language, text, fence)));
            }
            BlockKind::Definitions { entries } => {
                for entry in entries {
                    match entry {
                        Definition::Term { content } => {
                            let term = inline_lines(&self.inlines(content)).join(" ");
                            push(text(format!("**{}**", term)));
                        }
                        Definition::Description { blocks } => self.written(blocks).into_iter().for_each(&mut push),
                    }
                }
            }
            BlockKind::Table { caption, rows } => {
                if !caption.is_empty() {
                    push(text(self.paragraph(caption)));
                }
                push(markup(self.table(rows)));
            }
            BlockKind::Rule => push(markup("---".to_string())),
        }
        if !anchor.is_empty() {
            // Place the anchor inline on the block's first line when it is plain text;
            // otherwise emit it on its own line immediately before the block.
            match own.first_mut() {
                Some(first) if first.is_text => first.text = format!("{}{}", anchor, first.text),
                _ => own.insert(0, text(anchor)),
            }
        }
        out.append(&mut own);
    }

    fn paragraph(&self, content: &[Inline]) -> String {
        inline_lines(&self.inlines(content))
            .into_iter()
            .map(escape_line_start)
            .collect::<Vec<_>>()
            .join("\\\n")
    }

    fn list(&self, ordered: bool, start: u32, items: &[Vec<Block>]) -> String {
        let mut written_items: Vec<String> = vec![];
        for (number, item) in (start as u64..).zip(items) {
            let marker = if ordered {
                format!("{}. ", number)
            } else {
                "- ".to_string()
            };
            let mut body = String::new();
            for block in self.written(item) {
                if !body.is_empty() {
                    // A list directly under its item's text stays tight
                    body.push_str(if block.is_list { "\n" } else { "\n\n" });
                }
                body.push_str(block.text.as_str());
            }
            let indent = " ".repeat(marker.len());
            written_items.push(
                format!("{}{}", marker, indent_continuation_lines(&body, &indent))
                    .trim_end()
                    .to_string(),
            );
        }
        let separator = if written_items.iter().any(|item| item.contains("\n\n")) {
            "\n\n"
        } else {
            "\n"
        };
        written_items.join(separator)
    }

    fn table(&self, rows: &[Vec<Cell>]) -> String {
        let rows: Vec<Vec<String>> = rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| {
                        inline_lines(&self.inlines(&cell.content))
                            .join("<br>")
                            .replace('|', "\\|")
                    })
                    .collect()
            })
            .collect();
        if rows.is_empty() {
            return String::new();
        }
        let width = rows.iter().map(Vec::len).max().unwrap_or(0);
        let line = |cells: &[String]| {
            let mut padded: Vec<&str> = cells.iter().map(String::as_str).collect();
            padded.resize(width, "");
            format!("| {} |", padded.join(" | "))
        };
        let mut lines = vec![line(&rows[0]), line(&vec!["---".to_string(); width])];
        lines.extend(rows[1..].iter().map(|row| line(row)));
        lines.join("\n")
    }

    fn inlines(&self, content: &[Inline]) -> String {
        let mut out = String::new();
        for inline in content {
            self.inline(inline, &mut out);
        }
        out
    }

    fn inline(&self, inline: &Inline, out: &mut String) {
        match inline {
            Inline::Text { text } => out.push_str(&escape_text(text)),
            Inline::Styled { style, content } => {
                let (open, close) = style_markers(*style);
                out.push_str(open);
                out.push_str(&self.inlines(content));
                out.push_str(close);
            }
            Inline::Code { text } => {
                let span = code_span(text, out);
                out.push_str(&span);
            }
            Inline::Link { href, content } => {
                out.push('[');
                out.push_str(&self.inlines(content));
                out.push_str(&format!("]({})", link_destination(&(self.href)(href))));
            }
            Inline::Image { source, alt } => {
                let src = match source {
                    ImageSource::Asset { path } => path,
                    ImageSource::Remote { url, .. } => url,
                };
                out.push_str(&format!("![{}]({})", escape_text(alt), link_destination(src)));
            }
            Inline::LineBreak => out.push(LINE_BREAK),
            Inline::Anchor { id } => {
                if self.linked_anchors.contains(id) {
                    out.push_str(&format!("<a id=\"{}\"></a>", id));
                }
            }
            // Math is written as TeX between dollar signs, which Markdown math extensions parse.
            // When the page provided no TeX, the formula's plain text is written instead.
            Inline::Math { tex, text, display, .. } => {
                let tex = tex.split_whitespace().collect::<Vec<_>>().join(" ");
                if tex.is_empty() {
                    out.push_str(&escape_text(text));
                } else {
                    let dollars = if *display { "$$" } else { "$" };
                    out.push_str(&format!("{dollars}{tex}{dollars}"));
                }
            }
        }
    }
}

fn join(written: Vec<Written>) -> String {
    written
        .into_iter()
        .map(|written| written.text)
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_sources::web::html::read_html;

    fn write(blocks: &[Block], linked_anchors: &HashSet<String>) -> String {
        Markdown {
            href: &|href| href.to_string(),
            linked_anchors,
        }
        .blocks(blocks)
    }

    /// Converts an HTML fragment to Markdown by parsing it into the IR first. URLs stay relative,
    /// because there is no page URL to resolve them against.
    fn html_to_markdown(html: &str) -> String {
        write(&read_html(html, "", &HashSet::new()), &HashSet::new())
    }

    #[test]
    fn inline_formatting() {
        assert_eq!(html_to_markdown("<p>Hello world</p>"), "Hello world");
        assert_eq!(
            html_to_markdown("<p><strong>bold</strong> and <em>italic</em>, <del>gone</del></p>"),
            "**bold** and *italic*, ~~gone~~"
        );
        assert_eq!(
            html_to_markdown("<p>Use <code>println!</code> macro</p>"),
            "Use `println!` macro"
        );
        assert_eq!(html_to_markdown("<p><code>a `tick` b</code></p>"), "``a `tick` b``");
        assert_eq!(
            html_to_markdown("<p><code>&amp;String</code><code>s</code></p>"),
            "`&String`<code>s</code>"
        );
        assert_eq!(
            html_to_markdown(r#"<p><a href="https://example.com/a (b)">Example</a></p>"#),
            "[Example](https://example.com/a%20%28b%29)"
        );
        assert_eq!(
            html_to_markdown(r#"<p><img src="Images/a.png" alt="A  pic"></p>"#),
            "![A pic](Images/a.png)"
        );
    }

    #[test]
    fn emphasis_markers_hug_their_content() {
        assert_eq!(html_to_markdown("<p>one<b> two </b>three</p>"), "one **two** three");
    }

    #[test]
    fn whitespace_collapses_and_breaks_survive() {
        assert_eq!(html_to_markdown("<p>hello    world\n\ntest</p>"), "hello world test");
        assert_eq!(
            html_to_markdown("<p>line one<br>line two<br></p>"),
            "line one\\\nline two"
        );
    }

    #[test]
    fn text_that_looks_like_markdown_is_escaped() {
        assert_eq!(
            html_to_markdown("<p>2 * 3 [x] snake_case _private &amp;amp; a&lt;b</p>"),
            "2 \\* 3 \\[x\\] snake_case \\_private &amp;amp; a\\<b"
        );
        assert_eq!(html_to_markdown("<p># not a heading</p>"), "\\# not a heading");
        assert_eq!(html_to_markdown("<p>1. not a list</p>"), "1\\. not a list");
        assert_eq!(html_to_markdown("<p>- not a list</p>"), "\\- not a list");
    }

    #[test]
    fn blocks() {
        assert_eq!(
            html_to_markdown("<h1>Title</h1><h2>Sub <em>title</em></h2><p>Text</p><hr>"),
            "# Title\n\n## Sub *title*\n\nText\n\n---"
        );
        assert_eq!(
            html_to_markdown("<blockquote><p>A wise quote</p><p>Twice</p></blockquote>"),
            "> A wise quote\n>\n> Twice"
        );
        assert_eq!(
            html_to_markdown("<div>loose text<p>a paragraph</p>more</div>"),
            "loose text\n\na paragraph\n\nmore"
        );
    }

    #[test]
    fn code_blocks() {
        assert_eq!(
            html_to_markdown("<pre><code>fn main() {}</code></pre>"),
            "```\nfn main() {}\n```"
        );
        assert_eq!(
            html_to_markdown("<pre class=\"language-swift\">let a = 1\n  let *b* = 2\n</pre>"),
            "```swift\nlet a = 1\n  let *b* = 2\n```"
        );
        assert_eq!(
            html_to_markdown("<pre><code class=\"language-md\">```\nx\n```</code></pre>"),
            "````md\n```\nx\n```\n````"
        );
    }

    #[test]
    fn lists() {
        assert_eq!(html_to_markdown("<ul><li>one</li><li>two</li></ul>"), "- one\n- two");
        assert_eq!(
            html_to_markdown("<ol start=\"3\"><li>three</li><li>four</li></ol>"),
            "3. three\n4. four"
        );
        assert_eq!(
            html_to_markdown("<ul><li>one<ol><li>inner a</li><li>inner b</li></ol></li><li>two</li></ul>"),
            "- one\n  1. inner a\n  2. inner b\n- two"
        );
        // Markup that a browser accepts, although a list may only contain items
        assert_eq!(
            html_to_markdown("<ul><li>one</li><ul><li>inner</li></ul><div><p>a note</p></div><li>two</li></ul>"),
            "- one\n  - inner\n\n  a note\n\n- two"
        );
        assert_eq!(
            html_to_markdown("<ol><li><p>one</p><pre>code</pre></li><li><p>two</p></li></ol>"),
            "1. one\n\n   ```\n   code\n   ```\n\n2. two"
        );
    }

    #[test]
    fn tables() {
        assert_eq!(
            html_to_markdown(concat!(
                "<table><caption>Sizes</caption>",
                "<thead><tr><th>Name</th><th>Size</th></tr></thead>",
                "<tbody><tr><td>a|b</td><td>1<br>2</td></tr><tr><td>only</td></tr></tbody></table>"
            )),
            "Sizes\n\n| Name | Size |\n| --- | --- |\n| a\\|b | 1<br>2 |\n| only |  |"
        );
    }

    #[test]
    fn definitions() {
        assert_eq!(
            html_to_markdown("<dl><div><dt>Term</dt><dd>Meaning</dd></div><p>stray</p></dl>"),
            "**Term**\n\nMeaning\n\nstray"
        );
    }

    #[test]
    fn blocks_inside_text_join_it() {
        assert_eq!(
            html_to_markdown(
                r#"<div><a href="https://x.org/"><div><img src="https://x.org/i.png" alt="i"></div></a> after</div>"#
            ),
            "[![i](https://x.org/i.png)](https://x.org/) after"
        );
    }

    #[test]
    fn linked_anchors_are_written() {
        let blocks = read_html(
            r#"<h2 id="intro">Intro</h2><p id="unlinked">Text <span id="here">here</span></p><pre id="listing">x</pre>"#,
            "",
            &HashSet::new(),
        );
        let anchors: HashSet<String> = ["intro", "here", "listing"].iter().map(|id| id.to_string()).collect();
        assert_eq!(
            write(&blocks, &anchors),
            "## <a id=\"intro\"></a>Intro\n\nText <a id=\"here\"></a>here\n\n<a id=\"listing\"></a>\n\n```\nx\n```"
        );
    }

    #[test]
    fn an_anchor_sits_on_a_line_of_text_or_on_a_line_of_its_own() {
        let blocks = read_html(
            concat!(
                r#"<table id="sizes"><tr><th>Name</th></tr><tr><td>a</td></tr></table>"#,
                r#"<table id="named"><caption>Named</caption><tr><th>Name</th></tr></table>"#,
                r#"<blockquote id="said"><p>A wise quote</p></blockquote><hr id="break">"#,
                r#"<dl id="terms"><dt>Term</dt><dd>Meaning</dd></dl>"#,
            ),
            "",
            &HashSet::new(),
        );
        let anchors: HashSet<String> = ["sizes", "named", "said", "break", "terms"]
            .iter()
            .map(|id| id.to_string())
            .collect();
        assert_eq!(
            write(&blocks, &anchors),
            concat!(
                "<a id=\"sizes\"></a>\n\n| Name |\n| --- |\n| a |\n\n",
                "<a id=\"named\"></a>Named\n\n| Name |\n| --- |\n\n",
                "<a id=\"said\"></a>\n\n> A wise quote\n\n",
                "<a id=\"break\"></a>\n\n---\n\n",
                "<a id=\"terms\"></a>**Term**\n\nMeaning",
            )
        );
    }

    #[test]
    fn a_heading_is_one_of_markdowns_six_levels() {
        let heading = |level| {
            Block::new(BlockKind::Heading {
                level,
                content: vec![Inline::text("Title")],
            })
        };
        assert_eq!(
            write(&[heading(0), heading(9)], &HashSet::new()),
            "# Title\n\n###### Title"
        );
    }
}

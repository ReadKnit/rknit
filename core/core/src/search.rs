//! The library's full-text index. It contains every section's title and
//! text, and is kept in sync with the sections. A search finds the sections
//! that contain the query. It matches any part of a word ("torch" finds
//! "PyTorch") and ignores case and accents.

use crate::Stored;
use rknit_api::contract::{plain_text, Result};
use rknit_api::ir::{Block, Section};
use rusqlite::{params, Connection};
use serde::Serialize;

/// The index, and the trigger that keeps it in sync with the stored
/// sections: when a section is removed (its document is deleted or
/// replaced), its entry is removed from the index. A section is indexed
/// under its own id.
pub(crate) const SCHEMA: &str = r#"
CREATE VIRTUAL TABLE IF NOT EXISTS section_text USING fts5(
    title, text, tokenize = 'trigram remove_diacritics 1'
);
CREATE TRIGGER IF NOT EXISTS section_text_removed AFTER DELETE ON sections BEGIN
    DELETE FROM section_text WHERE rowid = old.id;
END;
"#;

/// A section of the library that matches a search.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchHit {
    pub document_id: i64,
    pub document_title: String,
    pub display_order: u16,
    pub title: String,
    /// The section's text around its first match, in parts; the start of
    /// the text when only the title matches
    pub excerpt: Vec<ExcerptPart>,
}

/// A part of an excerpt: matched text (`matched`), or the text around it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExcerptPart {
    pub text: String,
    pub matched: bool,
}

/// The number of characters of text an excerpt shows before the first match,
/// and in total.
const BEFORE: usize = 60;
const LENGTH: usize = 220;
/// The markers the index puts around a match in the text it returns: two
/// characters from Unicode's private use area. They have no meaning in a
/// page's text and are removed from the text that is indexed.
const OPEN: char = '\u{E000}';
const CLOSE: char = '\u{E001}';

/// Indexes `section`, stored as row `section_id`, replacing the index's
/// previous entry for it.
pub(crate) fn index(connection: &Connection, section_id: i64, section: &Section) -> Result<()> {
    index_text(connection, section_id, &section.title, &section.blocks)
}

fn index_text(connection: &Connection, section_id: i64, title: &str, blocks: &[Block]) -> Result<()> {
    let unmarked = |text: &str| text.replace([OPEN, CLOSE], "");
    connection
        .execute("DELETE FROM section_text WHERE rowid = ?1", [section_id])
        .stored()?;
    connection
        .execute(
            "INSERT INTO section_text (rowid, title, text) VALUES (?1, ?2, ?3)",
            params![section_id, unmarked(title), unmarked(&plain_text(blocks))],
        )
        .stored()?;
    Ok(())
}

/// Builds the index query for `query`. Every word of `query` is required,
/// matches any part of a word, and has its quotes removed. A word shorter
/// than three characters matches nothing by itself, so it is dropped.
/// Returns `None` when no word remains.
fn index_query(query: &str) -> Option<String> {
    let words: Vec<String> = query
        .split_whitespace()
        .map(|word| word.replace('"', ""))
        .filter(|word| word.chars().count() >= 3)
        .map(|word| format!("\"{}\"", word))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// Returns the sections of the library that contain every word of `query`,
/// at most `limit`. The section whose first match is nearest its start comes
/// first:
///
/// - a section with a match in its title comes before one with matches in
///   its text only;
/// - within each group, sections are ordered by the position of the first
///   match, in the title or in the text;
/// - sections whose first matches are at the same position are ordered by
///   how much of their content is the query's words (bm25).
pub(crate) fn search(connection: &Connection, query: &str, limit: u32) -> Result<Vec<SearchHit>> {
    let Some(asked) = index_query(query) else {
        return Ok(vec![]);
    };
    let mut statement = connection
        .prepare(
            "SELECT s.document_id, d.title, s.display_order, s.title,
                highlight(section_text, 1, char(57344), char(57345)) AS marked_text,
                instr(highlight(section_text, 0, char(57344), char(57345)), char(57344)) AS title_at
         FROM section_text
         JOIN sections s ON s.id = section_text.rowid
         JOIN documents d ON d.id = s.document_id
         WHERE section_text MATCH ?1
         ORDER BY title_at = 0,
                  CASE WHEN title_at > 0 THEN title_at ELSE instr(marked_text, char(57344)) END,
                  bm25(section_text, 4.0, 1.0)
         LIMIT ?2",
        )
        .stored()?;
    let rows = statement
        .query_map(params![asked, limit], |row| {
            Ok(SearchHit {
                document_id: row.get(0)?,
                document_title: row.get(1)?,
                display_order: row.get(2)?,
                title: row.get(3)?,
                excerpt: excerpt(&row.get::<_, String>(4)?),
            })
        })
        .stored()?;
    rows.collect::<std::result::Result<Vec<_>, _>>().stored()
}

/// Returns the part of `highlighted` (a section's text with its matches
/// marked) around its first match, on one line and cut between words.
fn excerpt(highlighted: &str) -> Vec<ExcerptPart> {
    let text: String = {
        let words: Vec<&str> = highlighted.split_whitespace().collect();
        words.join(" ")
    };
    let chars: Vec<char> = text.chars().collect();
    let first = chars.iter().position(|c| *c == OPEN).unwrap_or(0);
    let mut start = first.saturating_sub(BEFORE);
    // Start at the beginning of a word, unless that would cut the match itself
    while start > 0 && start < first && chars[start - 1] != ' ' {
        start += 1;
    }
    let mut end = (start + LENGTH).min(chars.len());
    while end < chars.len() && end > start && chars[end - 1] != ' ' {
        end -= 1;
    }
    if end == start {
        end = (start + LENGTH).min(chars.len());
    }
    let mut parts: Vec<ExcerptPart> = vec![];
    let mut matched =
        chars[..start].iter().filter(|c| **c == OPEN).count() > chars[..start].iter().filter(|c| **c == CLOSE).count();
    let mut part = String::new();
    if start > 0 {
        part.push('…');
    }
    for &c in &chars[start..end] {
        if c == OPEN || c == CLOSE {
            if !part.is_empty() {
                parts.push(ExcerptPart {
                    text: std::mem::take(&mut part),
                    matched,
                });
            }
            matched = c == OPEN;
        } else {
            part.push(c);
        }
    }
    let part = part.trim_end().to_string();
    if !part.is_empty() || end < chars.len() {
        parts.push(ExcerptPart { text: part, matched });
    }
    if end < chars.len() {
        match parts.last_mut() {
            Some(last) if !last.matched => last.text.push('…'),
            _ => parts.push(ExcerptPart {
                text: "…".to_string(),
                matched: false,
            }),
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(parts: &[ExcerptPart]) -> String {
        parts
            .iter()
            .map(|part| {
                if part.matched {
                    format!("[{}]", part.text)
                } else {
                    part.text.clone()
                }
            })
            .collect()
    }

    #[test]
    fn a_query_asks_for_each_word_of_three_letters_or_more() {
        assert_eq!(index_query("py torch \"x\""), Some("\"torch\"".to_string()));
        assert_eq!(index_query("\"say\" hi there"), Some("\"say\" \"there\"".to_string()));
        assert_eq!(index_query("a to"), None);
    }

    #[test]
    fn an_excerpt_is_the_text_around_the_first_match_cut_between_words() {
        let text = format!(
            "{} the \u{E000}torch\u{E001} lit {}",
            "word ".repeat(40),
            "after ".repeat(60)
        );
        let parts = excerpt(&text);
        let read = read(&parts);
        assert!(read.starts_with("…word "), "{}", read);
        assert!(read.contains("the [torch] lit after"), "{}", read);
        assert!(read.ends_with("after…"), "{}", read);
        assert!(read.chars().count() <= LENGTH + 2, "{}", read);
    }

    #[test]
    fn a_short_text_is_its_excerpt_whole() {
        assert_eq!(
            read(&excerpt("Learn \u{E000}PyTo\u{E001}rch\n\nfast")),
            "Learn [PyTo]rch fast"
        );
        assert_eq!(read(&excerpt("Nothing marked")), "Nothing marked");
    }
}

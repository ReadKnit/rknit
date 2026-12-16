//! SQLite-backed document library storing documents as IR alongside their
//! nested sections, embedded images, and full-text search index. Documents are
//! fetched once and can then be read, searched, or exported in any format.

use super::search::{self, SearchHit};
use crate::Stored;
use rknit_api::contract::{has_no_page, sections_in_order, Error, ProgressTracker, Result, Source};
use rknit_api::ir::{
    Asset, Attribution, Date, Details, Document, MimeType, Missing, MissingKind, Reservation, Section,
};
use rusqlite::{params, Connection, Row};
use serde::Serialize;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS documents (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    title       TEXT NOT NULL,
    author      TEXT NOT NULL,
    publisher   TEXT NOT NULL,
    description TEXT NOT NULL,
    lang_code   TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    source      TEXT NOT NULL DEFAULT 'null',
    missing     TEXT NOT NULL DEFAULT '[]',
    reserved    TEXT NOT NULL DEFAULT '[]'
);
CREATE TABLE IF NOT EXISTS mcp_scope (
    singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
    filter TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS mcp_books (
    document_id INTEGER PRIMARY KEY REFERENCES documents(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS sections (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    document_id   INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    parent_id     INTEGER REFERENCES sections(id) ON DELETE CASCADE,
    display_order INTEGER NOT NULL,
    title         TEXT NOT NULL,
    attribution   TEXT NOT NULL,
    blocks        TEXT NOT NULL,
    UNIQUE (document_id, display_order)
);
CREATE TABLE IF NOT EXISTS assets (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    document_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    path      TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    data      BLOB NOT NULL,
    UNIQUE (document_id, path)
);
CREATE INDEX IF NOT EXISTS sections_parent ON sections(parent_id);
"#;

/// Metadata summary for a stored document (without section content or images).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DocumentSummary {
    pub id: i64,
    #[serde(flatten)]
    pub details: Details,
    pub section_count: u32,
    /// Creation timestamp (Unix seconds since 1970-01-01 UTC).
    pub created_at: i64,
    /// Serialized JSON origin describing where the document's pages came from
    /// so it can be refetched later (`"null"` if unknown).
    pub source: String,
    /// Missing pages and transient image failures from the most recent fetch.
    pub missing: Vec<Missing>,
    /// Sites that declared AI or data-mining reservations during the fetch.
    pub reserved: Vec<Reservation>,
}

/// Entry in a document's nested section outline.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutlineSection {
    pub title: String,
    pub source_url: String,
    pub display_order: u16,
    pub sections: Vec<OutlineSection>,
}

/// Document metadata together with its nested section outline.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DocumentOutline {
    pub id: i64,
    pub details: Details,
    pub sections: Vec<OutlineSection>,
}

/// Target destination when storing a fetched document.
#[derive(Debug, Clone, Copy)]
pub enum FetchInto<'a> {
    /// Insert as a new document, falling back to source-inferred metadata for
    /// any empty field in `Details`.
    NewDocument(&'a Details),
    /// Replace sections and images of an existing document while keeping its
    /// ID and metadata.
    Replacing(i64),
}

/// SQLite-backed library of saved documents with full-text search.
pub struct Library {
    connection: Connection,
}

/// Returns the UTC date of a timestamp (the civil-from-days algorithm).
fn date_of(seconds_since_epoch: i64) -> Date {
    let days = seconds_since_epoch.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
    Date {
        day: day as u8,
        month: month as u8,
        year: year as u16,
    }
}

fn no_document(id: i64) -> Error {
    Error::new(format!("The library has no document {}", id))
}

/// Stores `assets` as images of document `document_id`, in addition to the
/// images it already has.
fn store_assets<'a>(
    transaction: &rusqlite::Transaction,
    document_id: i64,
    assets: impl Iterator<Item = &'a Asset>,
) -> Result<()> {
    for asset in assets {
        transaction
            .execute(
                "INSERT OR IGNORE INTO assets (document_id, path, mime_type, data) VALUES (?1, ?2, ?3, ?4)",
                params![document_id, asset.path, asset.mime_type.to_str(), asset.data],
            )
            .stored()?;
    }
    Ok(())
}

/// Stores `missing` as the missing items of document `document_id`, replacing the previous list.
fn store_missing(transaction: &rusqlite::Transaction, document_id: i64, missing: &[Missing]) -> Result<()> {
    transaction
        .execute(
            "UPDATE documents SET missing = ?1 WHERE id = ?2",
            params![serde_json::to_string(missing).stored()?, document_id],
        )
        .stored()?;
    Ok(())
}

/// Stores the nested sections of `document`, its images and its missing
/// items as the content of document `document_id`, replacing the previous
/// content.
fn store_content(transaction: &rusqlite::Transaction, document_id: i64, document: &Document) -> Result<()> {
    transaction
        .execute("DELETE FROM assets WHERE document_id = ?1", [document_id])
        .stored()?;
    transaction
        .execute("DELETE FROM sections WHERE document_id = ?1", [document_id])
        .stored()?;
    store_missing(transaction, document_id, &document.missing)?;
    transaction
        .execute(
            "UPDATE documents SET reserved = ?1 WHERE id = ?2",
            params![serde_json::to_string(&document.reserved).stored()?, document_id],
        )
        .stored()?;
    fn add_sections(
        transaction: &rusqlite::Transaction,
        document_id: i64,
        parent_id: Option<i64>,
        sections: &[Section],
        display_order: &mut u16,
    ) -> Result<()> {
        for section in sections {
            transaction
                .execute(
                    "INSERT INTO sections (document_id, parent_id, display_order, title, attribution, blocks)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        document_id,
                        parent_id,
                        *display_order,
                        section.title,
                        serde_json::to_string(&section.attribution).stored()?,
                        serde_json::to_string(&section.blocks).stored()?
                    ],
                )
                .stored()?;
            *display_order += 1;
            let section_id = transaction.last_insert_rowid();
            search::index(transaction, section_id, section)?;
            add_sections(
                transaction,
                document_id,
                Some(section_id),
                &section.sections,
                display_order,
            )?;
        }
        Ok(())
    }

    add_sections(transaction, document_id, None, &document.sections, &mut 1)?;
    store_assets(transaction, document_id, document.assets.iter())
}

/// The stored row of a section: its title, its attribution and its blocks as
/// JSON, and the number of its direct sub-sections.
#[derive(PartialEq)]
struct SectionRow {
    title: String,
    attribution: String,
    blocks: String,
    sections: usize,
}

impl SectionRow {
    fn of(section: &Section) -> Result<SectionRow> {
        Ok(SectionRow {
            title: section.title.clone(),
            attribution: serde_json::to_string(&section.attribution).stored()?,
            blocks: serde_json::to_string(&section.blocks).stored()?,
            sections: section.sections.len(),
        })
    }
}

/// Persists updates produced by retrying missing items for `document_id`:
///
/// - updates sections whose serialized row differs from `stored`;
/// - inserts assets whose path is not already in `had`;
/// - replaces the document's `missing` list.
///
/// All other rows remain untouched. The section tree structure must match the
/// stored document.
fn store_changes(
    transaction: &rusqlite::Transaction,
    document_id: i64,
    document: &Document,
    stored: &[SectionRow],
    had: &HashSet<String>,
) -> Result<()> {
    let other_sections = || Error::new(format!("The read changed which sections document {} has", document_id));
    let sections = sections_in_order(document);
    if sections.len() != stored.len() {
        return Err(other_sections());
    }
    for (place, (section, was)) in sections.into_iter().zip(stored).enumerate() {
        let row = SectionRow::of(section)?;
        if row.sections != was.sections {
            return Err(other_sections());
        }
        if row == *was {
            continue;
        }
        let changed = transaction
            .execute(
                "UPDATE sections SET title = ?1, attribution = ?2, blocks = ?3
             WHERE document_id = ?4 AND display_order = ?5",
                params![row.title, row.attribution, row.blocks, document_id, place as i64 + 1],
            )
            .stored()?;
        if changed != 1 {
            return Err(Error::new(format!(
                "Document {} has no section {}",
                document_id,
                place + 1
            )));
        }
        let section_id: i64 = transaction
            .query_row(
                "SELECT id FROM sections WHERE document_id = ?1 AND display_order = ?2",
                params![document_id, place as i64 + 1],
                |row| row.get(0),
            )
            .stored()?;
        search::index(transaction, section_id, section)?;
    }
    store_assets(
        transaction,
        document_id,
        document.assets.iter().filter(|asset| !had.contains(&asset.path)),
    )?;
    store_missing(transaction, document_id, &document.missing)
}

/// Nests each row under the row it names as its parent. Rows are in reading
/// order, in which a parent always comes before its children.
fn nest<T>(rows: Vec<(i64, Option<i64>, T)>, children: impl Fn(&mut T) -> &mut Vec<T>) -> Result<Vec<T>> {
    let mut top: Vec<T> = vec![];
    let mut pending = rows;
    // Built from the last row backwards, so that each row is complete when
    // it is placed under its parent
    while let Some((row_id, parent_id, item)) = pending.pop() {
        match parent_id {
            None => top.insert(0, item),
            Some(parent_id) => {
                let parent = pending
                    .iter_mut()
                    .find(|(id, _, _)| *id == parent_id)
                    .ok_or_else(|| Error::new(format!("Section {} has no parent", row_id)))?;
                children(&mut parent.2).insert(0, item);
            }
        }
    }
    Ok(top)
}

/// Returns the details the user provided. Each detail the user left empty
/// takes the value the source proposes.
fn given_or_proposed(given: &Details, proposed: &Details) -> Details {
    let or = |given: &String, proposed: &String| if given.is_empty() { proposed } else { given }.clone();
    Details {
        title: or(&given.title, &proposed.title),
        author: or(&given.author, &proposed.author),
        publisher: or(&given.publisher, &proposed.publisher),
        description: or(&given.description, &proposed.description),
        lang_code: or(&given.lang_code, &proposed.lang_code),
    }
}

/// Reads a section without its sub-sections from the `title, attribution,
/// blocks` columns of its row, which start at column `first`.
fn section_of(row: &Row, first: usize) -> Result<Section> {
    Ok(Section {
        title: row.get(first).stored()?,
        attribution: serde_json::from_str(&row.get::<_, String>(first + 1).stored()?).stored()?,
        blocks: serde_json::from_str(&row.get::<_, String>(first + 2).stored()?).stored()?,
        sections: vec![],
    })
}

/// Older versions used the macOS location on Linux too. Keep opening that
/// file when it exists, including when a browser host already points at it.
fn default_library_path(os: &str, home: Option<&str>, data_home: Option<&str>) -> Result<String> {
    let home = home.filter(|path| !path.is_empty()).map(Path::new);
    let missing = || Error::new("HOME is not set. Set READKNIT_LIBRARY to the library file.");
    if let Some(home) = home {
        let original = home.join("Library/Application Support/org.ahmed.ReadKnitApp/library.sqlite");
        if os != "linux" || original.try_exists()? {
            return Ok(original.display().to_string());
        }
    }
    if os != "linux" {
        return Err(missing());
    }
    let data = match data_home.map(Path::new).filter(|path| path.is_absolute()) {
        Some(path) => path.to_owned(),
        None => home.ok_or_else(missing)?.join(".local/share"),
    };
    Ok(data.join("readknit/library.sqlite").display().to_string())
}

impl Library {
    /// Returns the nonempty `READKNIT_LIBRARY` override or the platform's
    /// library path. New Linux libraries use the XDG data directory.
    pub fn shared_path() -> Result<String> {
        if let Some(named) = std::env::var("READKNIT_LIBRARY").ok().filter(|named| !named.is_empty()) {
            return Ok(named);
        }
        default_library_path(
            std::env::consts::OS,
            std::env::var("HOME").ok().as_deref(),
            std::env::var("XDG_DATA_HOME").ok().as_deref(),
        )
    }

    /// Opens the SQLite library at `path`, creating parent directories and
    /// initializing the schema if needed.
    pub fn open(path: &str) -> Result<Library> {
        if let Some(parent) = Path::new(path).parent() {
            std::fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path).stored()?;
        // Set on each connection, and outside a transaction, which is where
        // SQLite applies it
        connection.execute_batch("PRAGMA foreign_keys = ON").stored()?;
        connection
            .execute_batch(&format!("{}{}", SCHEMA, search::SCHEMA))
            .stored()?;
        Ok(Library { connection })
    }

    /// A missing scope preserves unrestricted access for standalone CLI libraries.
    /// An empty selection is distinct: no books are accessible.
    pub fn mcp_scope(&self) -> Result<Option<(String, Vec<i64>)>> {
        use rusqlite::OptionalExtension;
        let filter = self
            .connection
            .query_row("SELECT filter FROM mcp_scope", [], |row| row.get(0))
            .optional()
            .stored()?;
        let Some(filter) = filter else { return Ok(None) };
        let mut statement = self
            .connection
            .prepare("SELECT document_id FROM mcp_books ORDER BY document_id")
            .stored()?;
        let ids = statement
            .query_map([], |row| row.get(0))
            .stored()?
            .collect::<std::result::Result<Vec<_>, _>>()
            .stored()?;
        Ok(Some((filter, ids)))
    }

    /// Replace the entire allowance atomically. Only the native host can set it.
    pub fn set_mcp_scope(&mut self, scope: Option<(&str, &[i64])>) -> Result<()> {
        let tx = self.connection.transaction().stored()?;
        tx.execute_batch("DELETE FROM mcp_books; DELETE FROM mcp_scope;")
            .stored()?;
        if let Some((filter, ids)) = scope {
            tx.execute("INSERT INTO mcp_scope VALUES (1, ?1)", [filter]).stored()?;
            for id in ids {
                tx.execute("INSERT INTO mcp_books VALUES (?1)", [id]).stored()?;
            }
        }
        tx.commit().stored()
    }

    /// Open a new connection per MCP request. Shadow all content tables on
    /// restricted connections so even direct section reads and ranked search
    /// apply the allowance in SQL, before LIMIT. Browser/CLI connections are unaffected.
    pub fn open_mcp(path: &str, writing: bool) -> Result<Library> {
        let library = Self::open(path)?;
        let restricted: bool = library
            .connection
            .query_row("SELECT EXISTS(SELECT 1 FROM mcp_scope)", [], |row| row.get(0))
            .stored()?;
        if restricted {
            if writing {
                return Err(Error::new("Filtered MCP access is read-only"));
            }
            library.connection.execute_batch(
                "CREATE TEMP VIEW documents AS SELECT * FROM main.documents WHERE id IN (SELECT document_id FROM main.mcp_books);
                 CREATE TEMP VIEW sections AS SELECT * FROM main.sections WHERE document_id IN (SELECT document_id FROM main.mcp_books);
                 CREATE TEMP VIEW assets AS SELECT * FROM main.assets WHERE document_id IN (SELECT document_id FROM main.mcp_books);
                 PRAGMA query_only = ON;"
            ).stored()?;
        }
        Ok(library)
    }

    /// Fetches `source` and stores the resulting document according to `into`,
    /// recording `description` as its `source` origin. Returns the document ID.
    /// Stores nothing if the tracker cancels the fetch.
    pub fn fetch(
        &mut self,
        source: &dyn Source,
        into: FetchInto,
        description: &str,
        progress: &Arc<dyn ProgressTracker>,
    ) -> Result<i64> {
        let document = source.read(progress)?;
        if progress.is_cancelled() {
            return Err(Error::cancelled());
        }
        self.store(&document, into, description)
    }

    /// Stores a previously fetched [`Document`] according to `into`, saving
    /// `description` as its origin JSON for future refetches, and returns the
    /// document ID.
    ///
    /// Fails without modifying the library if no page in `document` could be
    /// read (preventing empty documents or wiping out an existing document).
    /// Clients that run fetching and storage in separate workers call `store`
    /// directly; other clients call [`Library::fetch`].
    pub fn store(&mut self, document: &Document, into: FetchInto, description: &str) -> Result<i64> {
        if has_no_page(document) {
            let why = document
                .missing
                .iter()
                .find(|missing| missing.kind == MissingKind::Page)
                .map(|missing| format!(": {}", missing.reason))
                .unwrap_or_default();
            return Err(Error::new(format!("None of the pages could be read{}", why)));
        }
        match into {
            FetchInto::NewDocument(details) => {
                self.add_document(&given_or_proposed(details, &document.details), description, document)
            }
            FetchInto::Replacing(id) => self.replace_document(id, description, document).map(|_| id),
        }
    }

    /// Searches all sections in the library for those containing every word in
    /// `query` (case- and accent-insensitive substring match), returning up to
    /// `limit` hits ranked best match first. Words shorter than three
    /// characters are ignored.
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<SearchHit>> {
        search::search(&self.connection, query, limit)
    }

    /// Stores a document with `details`. Its creation time is the current
    /// time of the storage's clock. Returns its id.
    fn add_document(&mut self, details: &Details, description: &str, document: &Document) -> Result<i64> {
        let transaction = self.connection.transaction().stored()?;
        transaction
            .execute(
                "INSERT INTO documents (title, author, publisher, description, lang_code, created_at, source)
             VALUES (?1, ?2, ?3, ?4, ?5, unixepoch(), ?6)",
                params![
                    details.title,
                    details.author,
                    details.publisher,
                    details.description,
                    details.lang_code,
                    description
                ],
            )
            .stored()?;
        let document_id = transaction.last_insert_rowid();
        store_content(&transaction, document_id, document)?;
        transaction.commit().stored()?;
        Ok(document_id)
    }

    /// Replaces document `id` with a document: its sections and images are
    /// replaced, and its details are kept.
    fn replace_document(&mut self, id: i64, description: &str, document: &Document) -> Result<()> {
        let transaction = self.connection.transaction().stored()?;
        let changed = transaction
            .execute(
                "UPDATE documents SET source = ?1 WHERE id = ?2",
                params![description, id],
            )
            .stored()?;
        if changed == 0 {
            return Err(no_document(id));
        }
        store_content(&transaction, id, document)?;
        transaction.commit().stored()?;
        Ok(())
    }

    /// Retries downloading missing pages and images for document `id` via
    /// `source`, storing each newly retrieved item at its original position
    /// ([`Library::store_missing_read`]). Failed pages stay missing regardless
    /// of error kind; failed images stay missing only on transient errors.
    /// Returns the remaining missing items. Stores nothing if cancelled.
    pub fn read_missing(
        &mut self,
        id: i64,
        source: &dyn Source,
        progress: &Arc<dyn ProgressTracker>,
    ) -> Result<Vec<Missing>> {
        let mut document = self.document(id)?;
        source.read_missing(&mut document, progress)?;
        if progress.is_cancelled() {
            return Err(Error::cancelled());
        }
        self.store_missing_read(id, &document)?;
        Ok(document.missing)
    }

    /// Persists the changes produced by [`Source::read_missing`] for document
    /// `id`: updates modified sections, inserts newly downloaded assets, and
    /// replaces the `missing` list. Used directly by clients that run fetching
    /// and storage in separate workers.
    pub fn store_missing_read(&mut self, id: i64, document: &Document) -> Result<()> {
        // Read the stored document inside an IMMEDIATE write transaction so no
        // concurrent writer can interleave between reading and updating. A
        // deferred transaction that upgrades mid-flight would fail with
        // SQLITE_BUSY instead of waiting for the other writer to commit.
        let transaction =
            rusqlite::Transaction::new_unchecked(&self.connection, rusqlite::TransactionBehavior::Immediate)
                .stored()?;
        let before = self.document(id)?;
        let stored = sections_in_order(&before)
            .into_iter()
            .map(SectionRow::of)
            .collect::<Result<Vec<_>>>()?;
        let had: HashSet<String> = before.assets.iter().map(|asset| asset.path.clone()).collect();
        store_changes(&transaction, id, document, &stored, &had)?;
        transaction.commit().stored()?;
        Ok(())
    }

    /// Returns every document in the library, newest first.
    pub fn documents(&self) -> Result<Vec<DocumentSummary>> {
        self.summaries(None)
    }

    /// Returns document `id` without its content: its details, its source
    /// and its missing items.
    pub fn summary(&self, id: i64) -> Result<DocumentSummary> {
        self.summaries(Some(id))?.pop().ok_or_else(|| no_document(id))
    }

    /// Returns every document, newest first, or only the document `only`
    /// when it is given.
    fn summaries(&self, only: Option<i64>) -> Result<Vec<DocumentSummary>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT d.id, d.title, d.author, d.publisher, d.description, d.lang_code, d.created_at,
                    (SELECT COUNT(*) FROM sections s WHERE s.document_id = d.id), d.source, d.missing, d.reserved
             FROM documents d WHERE ?1 IS NULL OR d.id = ?1 ORDER BY d.created_at DESC, d.id DESC",
            )
            .stored()?;
        let documents = statement
            .query_map([only], |row| {
                let missing: String = row.get(9)?;
                let reserved: String = row.get(10)?;
                let summary = DocumentSummary {
                    id: row.get(0)?,
                    details: Details {
                        title: row.get(1)?,
                        author: row.get(2)?,
                        publisher: row.get(3)?,
                        description: row.get(4)?,
                        lang_code: row.get(5)?,
                    },
                    created_at: row.get(6)?,
                    section_count: row.get(7)?,
                    source: row.get(8)?,
                    missing: vec![],
                    reserved: vec![],
                };
                Ok((summary, missing, reserved))
            })
            .stored()?
            .collect::<std::result::Result<Vec<_>, _>>()
            .stored()?;
        documents
            .into_iter()
            .map(|(summary, missing, reserved)| {
                Ok(DocumentSummary {
                    missing: serde_json::from_str(&missing).stored()?,
                    reserved: serde_json::from_str(&reserved).stored()?,
                    ..summary
                })
            })
            .collect()
    }

    /// Returns the sections of document `id` in reading order, nested as
    /// they are stored. `read` reads each section from the `columns` of its
    /// row, which start at column 2.
    fn sections<T>(
        &self,
        id: i64,
        columns: &str,
        read: impl Fn(&Row) -> Result<T>,
        children: impl Fn(&mut T) -> &mut Vec<T>,
    ) -> Result<Vec<T>> {
        let mut statement = self
            .connection
            .prepare(&format!(
                "SELECT id, parent_id, {} FROM sections WHERE document_id = ?1 ORDER BY display_order",
                columns
            ))
            .stored()?;
        let mut rows = statement.query([id]).stored()?;
        let mut sections = vec![];
        while let Some(row) = rows.next().stored()? {
            sections.push((row.get(0).stored()?, row.get(1).stored()?, read(row)?));
        }
        nest(sections, children)
    }

    /// Returns the outline of document `id`: its sections, without their
    /// content.
    pub fn outline(&self, id: i64) -> Result<DocumentOutline> {
        let summary = self.summary(id)?;
        let sections = self.sections(
            id,
            "display_order, title, attribution",
            |row| {
                let attribution: Attribution = serde_json::from_str(&row.get::<_, String>(4).stored()?).stored()?;
                Ok(OutlineSection {
                    title: row.get(3).stored()?,
                    source_url: attribution.source,
                    display_order: row.get(2).stored()?,
                    sections: vec![],
                })
            },
            |section| &mut section.sections,
        )?;
        Ok(DocumentOutline {
            id,
            details: summary.details,
            sections,
        })
    }

    /// Returns the single section of document `id` at 1-based `display_order`
    /// without its nested subsections, sibling sections, or images.
    pub fn section(&self, id: i64, display_order: u16) -> Result<Section> {
        let mut statement = self
            .connection
            .prepare("SELECT title, attribution, blocks FROM sections WHERE document_id = ?1 AND display_order = ?2")
            .stored()?;
        let mut rows = statement.query(params![id, display_order]).stored()?;
        match rows.next().stored()? {
            Some(row) => section_of(row, 0),
            None => {
                self.summary(id)?;
                Err(Error::new(format!("Document {} has no section {}", id, display_order)))
            }
        }
    }

    /// Loads the complete [`Document`] (metadata, nested sections, and image
    /// assets) for document `id`.
    pub fn document(&self, id: i64) -> Result<Document> {
        let summary = self.summary(id)?;
        let sections = self.sections(
            id,
            "title, attribution, blocks",
            |row| section_of(row, 2),
            |section| &mut section.sections,
        )?;

        let mut statement = self
            .connection
            .prepare("SELECT path, mime_type, data FROM assets WHERE document_id = ?1 ORDER BY id")
            .stored()?;
        let mut rows = statement.query([id]).stored()?;
        let mut assets = vec![];
        while let Some(row) = rows.next().stored()? {
            let mime_type: String = row.get(1).stored()?;
            assets.push(Asset {
                path: row.get(0).stored()?,
                mime_type: MimeType::named(&mime_type)
                    .ok_or_else(|| Error::new(format!("Unknown asset MIME type in library: {}", mime_type)))?,
                data: row.get(2).stored()?,
            });
        }

        Ok(Document {
            details: summary.details,
            identifier: format!("readknit-{}-{}", id, summary.created_at),
            date: date_of(summary.created_at),
            sections,
            assets,
            missing: summary.missing,
            reserved: summary.reserved,
        })
    }

    /// Updates the details of a document.
    pub fn update_details(&mut self, id: i64, details: &Details) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE documents SET title = ?1, author = ?2, publisher = ?3, description = ?4, lang_code = ?5 WHERE id = ?6",
            params![
                details.title,
                details.author,
                details.publisher,
                details.description,
                details.lang_code,
                id
            ],
        ).stored()?;
        if changed == 0 {
            return Err(no_document(id));
        }
        Ok(())
    }

    /// Deletes a document with its sections and images.
    pub fn delete_document(&mut self, id: i64) -> Result<()> {
        let removed = self
            .connection
            .execute("DELETE FROM documents WHERE id = ?1", [id])
            .stored()?;
        if removed == 0 {
            return Err(no_document(id));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::contract::{plain_text, NullTracker};
    use rknit_api::ir::{Block, ImageSource, Inline};

    #[test]
    fn linux_uses_xdg_for_new_libraries_and_keeps_existing_libraries_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_str();
        let data = dir.path().join("my data");
        let linux = |base| default_library_path("linux", home, base).unwrap();
        for base in [None, Some(""), Some("relative")] {
            assert_eq!(
                Path::new(&linux(base)),
                dir.path().join(".local/share/readknit/library.sqlite")
            );
        }
        assert_eq!(Path::new(&linux(data.to_str())), data.join("readknit/library.sqlite"));
        assert_eq!(
            default_library_path("linux", None, data.to_str()).unwrap(),
            linux(data.to_str())
        );
        assert!(default_library_path("linux", None, None).is_err());

        let original = default_library_path("macos", home, data.to_str()).unwrap();
        assert_eq!(
            Path::new(&original),
            dir.path()
                .join("Library/Application Support/org.ahmed.ReadKnitApp/library.sqlite")
        );
        Library::open(&linux(data.to_str())).unwrap();
        Library::open(&original).unwrap();
        assert_eq!(linux(data.to_str()), original);
        assert_eq!(linux(None), original);
    }

    /// A source that reads nothing, like a fetch in which every page failed.
    struct NothingRead;

    impl Source for NothingRead {
        fn read(&self, _progress: &Arc<dyn ProgressTracker>) -> Result<Document> {
            Ok(Document::default())
        }
    }

    #[test]
    fn a_read_of_no_section_stores_nothing() {
        let mut library = Library::open(":memory:").unwrap();
        let progress: Arc<dyn ProgressTracker> = Arc::new(NullTracker);
        let details = Details {
            title: "Book".to_string(),
            ..Default::default()
        };
        let error = library
            .fetch(&NothingRead, FetchInto::NewDocument(&details), "null", &progress)
            .unwrap_err();
        assert_eq!(error.cause, "None of the pages could be read");
        assert!(library.documents().unwrap().is_empty());

        // A document containing only empty missing-page placeholders must not be stored either.
        let gone = "https://example.com/gone";
        let only_missing = Document {
            sections: vec![Section {
                title: gone.to_string(),
                attribution: Attribution {
                    source: gone.to_string(),
                    ..Default::default()
                },
                ..Default::default()
            }],
            missing: vec![Missing {
                address: gone.to_string(),
                kind: MissingKind::Page,
                reason: "Gone".to_string(),
            }],
            ..Default::default()
        };
        let error = library
            .store(&only_missing, FetchInto::NewDocument(&details), "null")
            .unwrap_err();
        assert_eq!(error.cause, "None of the pages could be read: Gone");
        assert!(library.documents().unwrap().is_empty());
    }

    /// A source that reads the document it contains. Its read of the missing
    /// items fills the second chapter and adds an image.
    struct Reads(Document);

    impl Source for Reads {
        fn read(&self, _progress: &Arc<dyn ProgressTracker>) -> Result<Document> {
            Ok(self.0.clone())
        }

        fn read_missing(&self, document: &mut Document, _progress: &Arc<dyn ProgressTracker>) -> Result<()> {
            document.sections[1].blocks = vec![Block::paragraph(vec![Inline::text("Now here.")])];
            document.assets.push(image("images/now-here.png"));
            document.missing.clear();
            Ok(())
        }
    }

    fn image(path: &str) -> Asset {
        Asset {
            path: path.to_string(),
            mime_type: MimeType::PNG,
            data: path.as_bytes().to_vec(),
        }
    }

    fn chapter(title: &str, text: &str) -> Section {
        Section {
            title: title.to_string(),
            blocks: vec![Block::paragraph(vec![Inline::text(text)])],
            ..Default::default()
        }
    }

    /// A source of two chapters, the first with a sub-section, with the
    /// details the source proposes for them.
    fn two_chapters() -> Reads {
        Reads(Document {
            details: Details {
                title: "As The Page Says".to_string(),
                author: "The Page's Author".to_string(),
                lang_code: "nl".to_string(),
                ..Default::default()
            },
            sections: vec![
                Section {
                    sections: vec![chapter("Under One", "The section under it.")],
                    ..chapter("One", "The first chapter.")
                },
                chapter("Two", "The second chapter."),
            ],
            ..Default::default()
        })
    }

    #[test]
    fn a_new_document_is_what_its_source_says_where_the_user_says_nothing() {
        let mut library = Library::open(":memory:").unwrap();
        let progress: Arc<dyn ProgressTracker> = Arc::new(NullTracker);
        let given = Details {
            author: "The User's Author".to_string(),
            ..Default::default()
        };
        let id = library
            .fetch(&two_chapters(), FetchInto::NewDocument(&given), "null", &progress)
            .unwrap();
        let details = library.summary(id).unwrap().details;
        assert_eq!(details.title, "As The Page Says");
        assert_eq!(details.author, "The User's Author");
        assert_eq!(details.lang_code, "nl");
    }

    #[test]
    fn a_section_is_read_alone_by_its_place_in_the_outline() {
        let mut library = Library::open(":memory:").unwrap();
        let progress: Arc<dyn ProgressTracker> = Arc::new(NullTracker);
        let id = library
            .fetch(
                &two_chapters(),
                FetchInto::NewDocument(&Details::default()),
                "null",
                &progress,
            )
            .unwrap();
        let one = library.section(id, 1).unwrap();
        assert_eq!(
            (one.title.as_str(), plain_text(&one.blocks).as_str()),
            ("One", "The first chapter.")
        );
        assert!(one.sections.is_empty());
        assert_eq!(library.section(id, 2).unwrap().title, "Under One");
        assert_eq!(library.section(id, 3).unwrap().title, "Two");
        assert_eq!(
            library.section(id, 4).unwrap_err().cause,
            format!("Document {} has no section 4", id)
        );
        assert_eq!(
            library.section(id + 1, 1).unwrap_err().cause,
            format!("The library has no document {}", id + 1)
        );
    }

    #[test]
    fn what_a_document_is_missing_is_read_by_its_source_and_stored() {
        let mut library = Library::open(":memory:").unwrap();
        let progress: Arc<dyn ProgressTracker> = Arc::new(NullTracker);
        let mut source = two_chapters();
        source.0.missing = vec![Missing {
            address: "http://example.com/two".to_string(),
            kind: MissingKind::Page,
            reason: "Timed out".to_string(),
        }];
        let reserved = vec![Reservation {
            site: "example.com".to_string(),
            file: "robots.txt".to_string(),
        }];
        source.0.reserved = reserved.clone();
        let id = library
            .fetch(&source, FetchInto::NewDocument(&Details::default()), "null", &progress)
            .unwrap();
        assert_eq!(library.summary(id).unwrap().missing.len(), 1);
        assert!(library.read_missing(id, &source, &progress).unwrap().is_empty());
        assert!(library.summary(id).unwrap().missing.is_empty());
        // AI reservations recorded during the initial fetch are preserved after retrying missing items.
        assert_eq!(library.summary(id).unwrap().reserved, reserved);
        assert_eq!(library.document(id).unwrap().reserved, reserved);
        assert_eq!(plain_text(&library.section(id, 3).unwrap().blocks), "Now here.");
    }

    /// Returns the id and `column` of every row of `table`, in the order the
    /// rows were written. A row that is rewritten gets a new id.
    fn rows(library: &Library, table: &str, column: &str) -> Vec<(i64, String)> {
        let mut statement = library
            .connection
            .prepare(&format!("SELECT id, {} FROM {} ORDER BY id", column, table))
            .unwrap();
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        rows.collect::<std::result::Result<_, _>>().unwrap()
    }

    #[test]
    fn reading_what_is_missing_writes_only_what_changed() {
        let mut library = Library::open(":memory:").unwrap();
        let progress: Arc<dyn ProgressTracker> = Arc::new(NullTracker);
        let mut source = two_chapters();
        source.0.assets = vec![image("images/had.png")];
        let id = library
            .fetch(&source, FetchInto::NewDocument(&Details::default()), "null", &progress)
            .unwrap();
        let sections = rows(&library, "sections", "title");
        let assets = rows(&library, "assets", "path");
        // Records which sections are overwritten
        library
            .connection
            .execute_batch(
                "CREATE TEMP TABLE written (display_order INTEGER);
             CREATE TEMP TRIGGER section_written AFTER UPDATE ON sections BEGIN
                 INSERT INTO written VALUES (old.display_order);
             END;",
            )
            .unwrap();

        library.read_missing(id, &source, &progress).unwrap();

        // Only the second chapter's row
        let written: Vec<i64> = library
            .connection
            .prepare("SELECT display_order FROM written")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(written, [3]);
        assert_eq!(rows(&library, "sections", "title"), sections);
        assert_eq!(plain_text(&library.section(id, 3).unwrap().blocks), "Now here.");
        assert_eq!(
            plain_text(&library.section(id, 1).unwrap().blocks),
            "The first chapter."
        );
        let now = rows(&library, "assets", "path");
        assert_eq!(now[..1], assets[..]);
        assert_eq!(now[1].1, "images/now-here.png");
        assert_eq!(
            library.document(id).unwrap().assets,
            vec![image("images/had.png"), image("images/now-here.png")]
        );
    }

    /// Returns the results of a search for `query`: each section's document
    /// title, section title and excerpt, with the matches in brackets.
    fn found(library: &Library, query: &str) -> Vec<(String, String, String)> {
        library
            .search(query, 10)
            .unwrap()
            .into_iter()
            .map(|hit| {
                let excerpt = hit
                    .excerpt
                    .iter()
                    .map(|part| {
                        if part.matched {
                            format!("[{}]", part.text)
                        } else {
                            part.text.clone()
                        }
                    })
                    .collect();
                (hit.document_title, hit.title, excerpt)
            })
            .collect()
    }

    fn notes() -> Reads {
        Reads(Document {
            details: Details {
                title: "Notes".to_string(),
                ..Default::default()
            },
            sections: vec![
                chapter("Learn by Doing", "We work with PyTorch at the café."),
                Section {
                    title: "Deep Learning".to_string(),
                    blocks: vec![
                        Block::paragraph(vec![Inline::text("Arrays, then tensors.")]),
                        Block::paragraph(vec![Inline::Image {
                            source: ImageSource::Asset {
                                path: "Images/chart.png".to_string(),
                            },
                            alt: "A diagram of four weighted groups".to_string(),
                        }]),
                    ],
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
    }

    #[test]
    fn a_search_finds_the_sections_that_say_every_word_in_any_part_of_one() {
        let mut library = Library::open(":memory:").unwrap();
        let progress: Arc<dyn ProgressTracker> = Arc::new(NullTracker);
        library
            .fetch(&notes(), FetchInto::NewDocument(&Details::default()), "null", &progress)
            .unwrap();
        let hit = |title: &str, excerpt: &str| ("Notes".to_string(), title.to_string(), excerpt.to_string());
        assert_eq!(
            found(&library, "torch"),
            [hit("Learn by Doing", "We work with Py[Torch] at the café.")]
        );
        // Case and accents are ignored
        assert_eq!(
            found(&library, "CAFE"),
            [hit("Learn by Doing", "We work with PyTorch at the [café].")]
        );
        // Words in an image's alt description are indexed and excerpted too
        assert_eq!(
            found(&library, "weighted groups"),
            [hit(
                "Deep Learning",
                "Arrays, then tensors. A diagram of four [weighted] [groups]"
            )]
        );
        // Every word is required, and the section with the match nearest its start comes first
        assert_eq!(found(&library, "torch tensor"), []);
        assert_eq!(
            found(&library, "learn"),
            [
                hit("Learn by Doing", "We work with PyTorch at the café."),
                hit(
                    "Deep Learning",
                    "Arrays, then tensors. A diagram of four weighted groups"
                ),
            ]
        );
        // Matches in the text only: the section with the earlier match comes first
        assert_eq!(
            found(&library, "the"),
            [
                hit(
                    "Deep Learning",
                    "Arrays, [the]n tensors. A diagram of four weighted groups"
                ),
                hit("Learn by Doing", "We work with PyTorch at [the] café."),
            ]
        );
        // Too short to match anything by itself
        assert_eq!(found(&library, "py"), []);
        assert_eq!(library.search("then", 10).unwrap()[0].display_order, 2);
    }

    #[test]
    fn a_page_that_carries_the_marks_of_a_match_is_excerpted_without_them() {
        let mut library = Library::open(":memory:").unwrap();
        let progress: Arc<dyn ProgressTracker> = Arc::new(NullTracker);
        let marked = Reads(Document {
            sections: vec![chapter("Glyphs", "An \u{E000}icon\u{E001} font draws its arrows here.")],
            ..Default::default()
        });
        library
            .fetch(&marked, FetchInto::NewDocument(&Details::default()), "null", &progress)
            .unwrap();
        assert_eq!(found(&library, "arrows")[0].2, "An icon font draws its [arrows] here.");
    }

    #[test]
    fn a_search_finds_what_the_library_holds_now() {
        let mut library = Library::open(":memory:").unwrap();
        let progress: Arc<dyn ProgressTracker> = Arc::new(NullTracker);
        let id = library
            .fetch(
                &two_chapters(),
                FetchInto::NewDocument(&Details::default()),
                "null",
                &progress,
            )
            .unwrap();
        assert_eq!(found(&library, "second").len(), 1);

        // After the missing items are read again
        library.read_missing(id, &two_chapters(), &progress).unwrap();
        assert_eq!(found(&library, "second"), []);
        assert_eq!(found(&library, "now here")[0].1, "Two");

        // After the document is renamed
        let details = Details {
            title: "Renamed".to_string(),
            ..library.summary(id).unwrap().details
        };
        library.update_details(id, &details).unwrap();
        assert_eq!(found(&library, "now here")[0].0, "Renamed");

        // After the document is replaced by a new fetch
        library
            .fetch(&notes(), FetchInto::Replacing(id), "null", &progress)
            .unwrap();
        assert_eq!(found(&library, "now here"), []);
        assert_eq!(found(&library, "torch").len(), 1);

        library.delete_document(id).unwrap();
        assert_eq!(found(&library, "torch"), []);
    }

    #[test]
    fn a_document_that_is_not_there_cannot_be_changed_or_removed() {
        let mut library = Library::open(":memory:").unwrap();
        let no_document = "The library has no document 7";
        assert_eq!(
            library.update_details(7, &Details::default()).unwrap_err().cause,
            no_document
        );
        assert_eq!(library.delete_document(7).unwrap_err().cause, no_document);
    }

    #[test]
    fn a_timestamp_gives_its_utc_date() {
        let date = date_of(1_795_824_000); // 2026-11-28 00:00:00 UTC
        assert_eq!((date.year, date.month, date.day), (2026, 11, 28));
        let date = date_of(951_782_399); // 2000-02-28 23:59:59 UTC
        assert_eq!((date.year, date.month, date.day), (2000, 2, 28));
        let date = date_of(951_782_400 + 86_400); // 2000-03-01
        assert_eq!((date.year, date.month, date.day), (2000, 3, 1));
        let date = date_of(0);
        assert_eq!((date.year, date.month, date.day), (1970, 1, 1));
    }
}

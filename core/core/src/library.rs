use super::search::{self, SearchHit};
use crate::Stored;
use rknit_api::contract::{
    has_no_page, sections_in_order, unwrap_missing_local_links, Error, ProgressTracker, Result, Source,
};
use rknit_api::ir::{
    Asset, Attribution, Date, Details, Document, MimeType, Missing, MissingKind, Reservation, Section,
};
use rusqlite::{params, Connection, Row};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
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
-- Both replacements and retries write missing, even if the list is empty.
-- A trigger also tracks writes by older clients sharing this library.
CREATE TABLE IF NOT EXISTS content_revisions (
    document_id INTEGER PRIMARY KEY REFERENCES documents(id) ON DELETE CASCADE,
    revision TEXT NOT NULL
);
CREATE TRIGGER IF NOT EXISTS content_changed AFTER UPDATE OF missing ON documents
BEGIN
    INSERT OR REPLACE INTO content_revisions VALUES (NEW.id, hex(randomblob(16)));
END;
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

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DocumentSummary {
    pub id: i64,
    #[serde(flatten)]
    pub details: Details,
    pub section_count: u32,
    pub created_at: i64,
    pub source: String,
    pub missing: Vec<Missing>,
    pub reserved: Vec<Reservation>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutlineSection {
    pub title: String,
    pub source_url: String,
    pub display_order: u32,
    pub sections: Vec<OutlineSection>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DocumentOutline {
    pub id: i64,
    pub details: Details,
    pub sections: Vec<OutlineSection>,
}

#[derive(Debug, Clone, Copy)]
pub enum FetchInto<'a> {
    NewDocument(&'a Details),
    Replacing(i64),
}

pub struct Library {
    connection: Connection,
}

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

fn store_missing(transaction: &rusqlite::Transaction, document_id: i64, missing: &[Missing]) -> Result<()> {
    transaction
        .execute(
            "UPDATE documents SET missing = ?1 WHERE id = ?2",
            params![serde_json::to_string(missing).stored()?, document_id],
        )
        .stored()?;
    Ok(())
}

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
        display_order: &mut u32,
    ) -> Result<()> {
        for section in sections {
            *display_order += 1;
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

    add_sections(transaction, document_id, None, &document.sections, &mut 0)?;
    store_assets(transaction, document_id, document.assets.iter())
}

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

fn nest<T>(rows: Vec<(i64, Option<i64>, T)>, children: impl Fn(&mut T) -> &mut Vec<T>) -> Result<Vec<T>> {
    let mut top: Vec<T> = vec![];
    let mut pending = HashMap::<i64, Vec<T>>::new();
    for (row_id, parent_id, mut item) in rows.into_iter().rev() {
        if let Some(mut nested) = pending.remove(&row_id) {
            nested.reverse();
            *children(&mut item) = nested;
        }
        match parent_id {
            None => top.push(item),
            Some(parent_id) => pending.entry(parent_id).or_default().push(item),
        }
    }
    if let Some(id) = pending.keys().next() {
        return Err(Error::new(format!("Missing parent section {}", id)));
    }
    top.reverse();
    Ok(top)
}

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

fn asset_of(row: &Row) -> Result<Asset> {
    let mime_type: String = row.get(1).stored()?;
    Ok(Asset {
        path: row.get(0).stored()?,
        mime_type: MimeType::named(&mime_type)
            .ok_or_else(|| Error::new(format!("Unknown asset MIME type in library: {}", mime_type)))?,
        data: row.get(2).stored()?,
    })
}

fn section_of(row: &Row, first: usize) -> Result<Section> {
    let mut section = Section {
        title: row.get(first).stored()?,
        attribution: serde_json::from_str(&row.get::<_, String>(first + 1).stored()?).stored()?,
        blocks: serde_json::from_str(&row.get::<_, String>(first + 2).stored()?).stored()?,
        sections: vec![],
    };
    // Older imports may still contain links to anchors removed during extraction.
    unwrap_missing_local_links(&mut section.blocks, &section.attribution.source);
    Ok(section)
}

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

    pub fn open(path: &str) -> Result<Library> {
        if let Some(parent) = Path::new(path).parent() {
            std::fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path).stored()?;
        connection.execute_batch("PRAGMA foreign_keys = ON").stored()?;
        connection
            .execute_batch(&format!("{}{}", SCHEMA, search::SCHEMA))
            .stored()?;
        Ok(Library { connection })
    }

    pub fn open_mcp(path: &str) -> Result<Library> {
        let connection = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).stored()?;
        let legacy: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='mcp_scope')",
                [],
                |row| row.get(0),
            )
            .stored()?;
        if legacy
            && connection
                .query_row("SELECT EXISTS(SELECT 1 FROM mcp_scope)", [], |row| {
                    row.get::<_, bool>(0)
                })
                .stored()?
        {
            connection.execute_batch(
                "CREATE TEMP VIEW documents AS SELECT * FROM main.documents WHERE id IN (SELECT document_id FROM main.mcp_books);
                 CREATE TEMP VIEW sections AS SELECT * FROM main.sections WHERE document_id IN (SELECT document_id FROM main.mcp_books);
                 CREATE TEMP VIEW assets AS SELECT * FROM main.assets WHERE document_id IN (SELECT document_id FROM main.mcp_books);"
            ).stored()?;
        }
        connection.execute_batch("PRAGMA query_only = ON").stored()?;
        Ok(Library { connection })
    }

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

    pub fn store(&mut self, document: &Document, into: FetchInto, description: &str) -> Result<i64> {
        rknit_api::contract::section_count(document)?;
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

    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<SearchHit>> {
        search::search(&self.connection, query, limit)
    }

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

    pub fn read_missing(
        &mut self,
        id: i64,
        source: &dyn Source,
        progress: &Arc<dyn ProgressTracker>,
    ) -> Result<Vec<Missing>> {
        let (mut document, revision) = self.document_for_retry(id)?;
        source.read_missing(&mut document, progress)?;
        if progress.is_cancelled() {
            return Err(Error::cancelled());
        }
        self.store_missing_read(id, &document, &revision)?;
        Ok(document.missing)
    }

    fn revision(&self, id: i64) -> Result<String> {
        // Existing books acquire a revision on the first content write after upgrade.
        self.connection
            .query_row(
                "SELECT coalesce((SELECT revision FROM content_revisions WHERE document_id = ?1), 'legacy-' || ?1) FROM documents WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .stored()
    }

    pub fn document_for_retry(&self, id: i64) -> Result<(Document, String)> {
        let snapshot = self.connection.unchecked_transaction().stored()?;
        let document = self.document(id)?;
        let revision = self.revision(id)?;
        snapshot.commit().stored()?;
        Ok((document, revision))
    }

    pub fn store_missing_read(&mut self, id: i64, document: &Document, revision: &str) -> Result<()> {
        let transaction =
            rusqlite::Transaction::new_unchecked(&self.connection, rusqlite::TransactionBehavior::Immediate)
                .stored()?;
        if self.revision(id)? != revision {
            return Err(Error::new(
                "The book changed during the download. Retry with the latest version.",
            ));
        }
        // Compare the persisted fields directly. Retrying an image-heavy book
        // should not load every existing image again while holding the write lock.
        let stored = transaction
            .prepare(
                "SELECT title, attribution, blocks, (SELECT count(*) FROM sections child WHERE child.parent_id = s.id)
                 FROM sections s WHERE document_id = ?1 ORDER BY display_order",
            )
            .stored()?
            .query_map([id], |row| {
                Ok(SectionRow {
                    title: row.get(0)?,
                    attribution: row.get(1)?,
                    blocks: row.get(2)?,
                    sections: row.get::<_, u32>(3)? as usize,
                })
            })
            .stored()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .stored()?;
        let had = transaction
            .prepare("SELECT path FROM assets WHERE document_id = ?1")
            .stored()?
            .query_map([id], |row| row.get(0))
            .stored()?
            .collect::<rusqlite::Result<HashSet<String>>>()
            .stored()?;
        store_changes(&transaction, id, document, &stored, &had)?;
        transaction.commit().stored()?;
        Ok(())
    }

    pub fn documents(&self) -> Result<Vec<DocumentSummary>> {
        self.summaries(None)
    }

    pub fn summary(&self, id: i64) -> Result<DocumentSummary> {
        self.summaries(Some(id))?.pop().ok_or_else(|| no_document(id))
    }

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

    pub fn section(&self, id: i64, display_order: u32) -> Result<Section> {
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

    /// Read one bundled file by its path within a document.
    pub fn asset(&self, id: i64, path: &str) -> Result<Option<Asset>> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT path, mime_type, data FROM assets WHERE document_id = ?1 AND path = ?2")
            .stored()?;
        let mut rows = statement.query(params![id, path]).stored()?;
        rows.next().stored()?.map(asset_of).transpose()
    }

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
            assets.push(asset_of(row)?);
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
    fn mcp_never_creates_or_changes_a_library_and_honors_old_selections() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("books.sqlite");
        let path = file.to_str().unwrap();
        assert!(Library::open_mcp(path).is_err());
        assert!(!file.exists());
        let mut library = Library::open(path).unwrap();
        let details = Details::default();
        let mut add = || {
            library
                .store(&two_chapters().0, FetchInto::NewDocument(&details), "null")
                .unwrap()
        };
        let hidden = add();
        let allowed = add();
        let mut reader = Library::open_mcp(path).unwrap();
        assert_eq!(reader.documents().unwrap().len(), 2);
        assert!(reader.delete_document(allowed).is_err());
        assert!(reader.update_details(allowed, &details).is_err());
        drop(reader);
        library
            .connection
            .execute_batch(
                "CREATE TABLE mcp_scope (filter TEXT);
             CREATE TABLE mcp_books (document_id INTEGER PRIMARY KEY);
             INSERT INTO mcp_scope VALUES ('');",
            )
            .unwrap();
        assert!(Library::open_mcp(path).unwrap().documents().unwrap().is_empty());
        library
            .connection
            .execute("INSERT INTO mcp_books VALUES (?)", [allowed])
            .unwrap();
        let reader = Library::open_mcp(path).unwrap();
        assert_eq!(reader.documents().unwrap().len(), 1);
        assert!(reader.section(hidden, 1).is_err());
        assert_eq!(reader.section(allowed, 2).unwrap().title, "Under One");
        assert_eq!(reader.search("chapter", 1).unwrap()[0].document_id, allowed);
        assert_eq!(library.documents().unwrap().len(), 2);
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
    fn saved_chapters_lose_broken_local_links_when_read() {
        let mut library = Library::open(":memory:").unwrap();
        let mut book = two_chapters().0;
        let first = &mut book.sections[0];
        first.attribution.source = "https://example.com/one".into();
        first.blocks = vec![Block::paragraph(vec![Inline::Link {
            href: "https://example.com/one#gone".into(),
            content: vec![Inline::text("Old heading")],
        }])];
        let id = library
            .store(&book, FetchInto::NewDocument(&Details::default()), "null")
            .unwrap();
        let expected = vec![Block::paragraph(vec![Inline::text("Old heading")])];
        assert_eq!(library.section(id, 1).unwrap().blocks, expected);
        assert_eq!(library.document(id).unwrap().sections[0].blocks, expected);
    }

    #[test]
    fn reading_one_section_and_asset_does_not_decode_other_rows() {
        let mut library = Library::open(":memory:").unwrap();
        let mut book = two_chapters().0;
        let wanted = image("images/one.png");
        book.assets = vec![wanted.clone(), image("images/two.png")];
        let id = library
            .store(&book, FetchInto::NewDocument(&Details::default()), "null")
            .unwrap();
        library
            .connection
            .execute_batch(
                "UPDATE sections SET blocks = 'invalid' WHERE display_order > 1;
                 UPDATE assets SET mime_type = 'invalid' WHERE path = 'images/two.png';",
            )
            .unwrap();
        assert_eq!(library.section(id, 1).unwrap().title, "One");
        assert_eq!(library.asset(id, &wanted.path).unwrap().as_ref(), Some(&wanted));
        assert_eq!(library.asset(id + 1, &wanted.path).unwrap(), None);
        assert_eq!(library.asset(id, "missing").unwrap(), None);
        assert!(library.asset(id, "images/two.png").is_err());
        assert!(library.document(id).is_err());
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
    fn section_numbers_span_the_whole_book_past_16_bits() {
        let mut library = Library::open(":memory:").unwrap();
        let mut book = two_chapters().0;
        book.sections[0].sections.resize(65_534, Section::default());
        book.sections[0].sections.push(chapter("Last child", "Nested chapter."));
        let id = library
            .store(&book, FetchInto::NewDocument(&Details::default()), "source")
            .unwrap();

        assert_eq!(library.summary(id).unwrap().section_count, 65_537);
        assert_eq!(library.section(id, 65_536).unwrap().title, "Last child");
        assert_eq!(library.section(id, 65_537).unwrap().title, "Two");
        let outline = library.outline(id).unwrap();
        assert_eq!(outline.sections[0].sections.last().unwrap().display_order, 65_536);
        assert_eq!(outline.sections[1].display_order, 65_537);
        assert_eq!(library.search("second", 10).unwrap()[0].display_order, 65_537);
    }

    #[test]
    fn a_retry_cannot_overwrite_a_replacement_or_a_more_recent_retry() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("library.sqlite");
        let mut library = Library::open(path.to_str().unwrap()).unwrap();
        let mut book = two_chapters().0;
        let id = library
            .store(&book, FetchInto::NewDocument(&Details::default()), "first")
            .unwrap();
        // Simulate a book written before content revisions existed.
        library.connection.execute("DELETE FROM content_revisions", []).unwrap();
        let (old, revision) = library.document_for_retry(id).unwrap();
        let mut other = Library::open(path.to_str().unwrap()).unwrap();
        book.sections[1].title = "New".to_string();
        other.store(&book, FetchInto::Replacing(id), "second").unwrap();
        assert!(library.store_missing_read(id, &old, &revision).is_err());
        let (fresh, revision) = library.document_for_retry(id).unwrap();
        assert_eq!(fresh.sections[1].title, "New");
        library.update_details(id, &Details::default()).unwrap();
        other.store_missing_read(id, &fresh, &revision).unwrap();
        assert!(library.store_missing_read(id, &old, &revision).is_err());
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
        assert_eq!(library.summary(id).unwrap().reserved, reserved);
        assert_eq!(library.document(id).unwrap().reserved, reserved);
        assert_eq!(plain_text(&library.section(id, 3).unwrap().blocks), "Now here.");
    }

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
        assert_eq!(
            found(&library, "CAFE"),
            [hit("Learn by Doing", "We work with PyTorch at the [café].")]
        );
        assert_eq!(
            found(&library, "weighted groups"),
            [hit(
                "Deep Learning",
                "Arrays, then tensors. A diagram of four [weighted] [groups]"
            )]
        );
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

        library.read_missing(id, &two_chapters(), &progress).unwrap();
        assert_eq!(found(&library, "second"), []);
        assert_eq!(found(&library, "now here")[0].1, "Two");

        let details = Details {
            title: "Renamed".to_string(),
            ..library.summary(id).unwrap().details
        };
        library.update_details(id, &details).unwrap();
        assert_eq!(found(&library, "now here")[0].0, "Renamed");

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
        let date = date_of(1_795_824_000);
        assert_eq!((date.year, date.month, date.day), (2026, 11, 28));
        let date = date_of(951_782_399);
        assert_eq!((date.year, date.month, date.day), (2000, 2, 28));
        let date = date_of(951_782_400 + 86_400);
        assert_eq!((date.year, date.month, date.day), (2000, 3, 1));
        let date = date_of(0);
        assert_eq!((date.year, date.month, date.day), (1970, 1, 1));
    }
}

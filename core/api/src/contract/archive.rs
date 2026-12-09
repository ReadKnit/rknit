//! The single zip writer that ReadKnit uses. It works in memory and adds
//! files in the order they are written. Each folder gets its own entry,
//! because some unzip tools require it. The same files always produce the
//! same bytes, regardless of when they are zipped.
//!
//! EPUB's `mimetype` and files that are already compressed (PNG, JPEG, GIF
//! and WebP images; EPUB, ZIP and TextPack files) are stored uncompressed.
//! All other files are deflated.
//!
//! It writes every format whose file is a zip (EPUB, TextPack, Notion, and a
//! plugin's format that declares it) and every export of several formats.

use crate::contract::render::inside;
use crate::contract::{Error, Output, Result};
use std::collections::HashSet;
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

fn archive_error(e: impl std::fmt::Display) -> Error {
    Error::new(format!("Could not write zip archive: {}", e))
}

/// An in-memory zip archive. Each file is zipped when it is written, and `finish` returns the zip's bytes.
pub struct ZipArchive {
    writer: ZipWriter<Cursor<Vec<u8>>>,
    folders: HashSet<String>,
}

impl Default for ZipArchive {
    fn default() -> Self {
        Self::new()
    }
}

impl ZipArchive {
    /// Creates an empty zip archive.
    pub fn new() -> ZipArchive {
        ZipArchive {
            writer: ZipWriter::new(Cursor::new(Vec::new())),
            folders: HashSet::new(),
        }
    }

    /// Finishes the archive and returns its bytes.
    pub fn finish(self) -> Result<Vec<u8>> {
        Ok(self.writer.finish().map_err(archive_error)?.into_inner())
    }
}

impl Output for ZipArchive {
    fn write(&mut self, path: &str, content: &[u8]) -> Result<()> {
        inside(path)?;
        // Every entry carries the zip format's earliest date, never the current date
        let options = SimpleFileOptions::default().last_modified_time(DateTime::DEFAULT);

        let mut folder = String::new();
        let folders = path.rsplit_once('/').map(|(folders, _)| folders.split('/'));
        for part in folders.into_iter().flatten() {
            folder.push_str(part);
            folder.push('/');
            if self.folders.insert(folder.clone()) {
                self.writer
                    .add_directory(folder.as_str(), options.unix_permissions(0o755))
                    .map_err(archive_error)?;
            }
        }

        let ext = path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
        let stored = path == "mimetype"
            || matches!(
                ext.as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "epub" | "zip" | "textpack"
            );
        let method = if stored {
            CompressionMethod::Stored
        } else {
            CompressionMethod::Deflated
        };
        self.writer
            .start_file(path, options.unix_permissions(0o644).compression_method(method))
            .map_err(archive_error)?;
        self.writer.write_all(content).map_err(archive_error)
    }

    fn location(&self) -> String {
        String::new()
    }
}

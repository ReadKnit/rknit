//! The destination a renderer writes a document to (`Output`), and the
//! naming helpers that renderers share. Every renderer that writes one file
//! per section points the links between sections to its own files (`Links`).

use crate::contract::{Error, Result};
use crate::ir::Section;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The destination a renderer writes its files to.
pub trait Output {
    /// Writes `content` as the file at `path`, relative to the output. The
    /// path is the file's folders and its name, separated by `/`. The empty
    /// path is the output itself, for a client that saves a single file.
    fn write(&mut self, path: &str, content: &[u8]) -> Result<()>;
    /// Returns the location of the output, which the paths of a rendering
    /// are relative to.
    fn location(&self) -> String;
}

/// Checks that `path` names a file inside an output, whatever the output is.
/// A valid path is a name, or folders and a name separated by `/`. No part
/// is empty, `.` or `..`. The path contains no `\\`, which some unzip tools
/// treat as a separator.
pub(crate) fn inside(path: &str) -> Result<()> {
    let names = |part: &str| !matches!(part, "" | "." | "..");
    if path.contains('\\') || !path.split('/').all(names) {
        return Err(Error::new(format!(
            "Can't write {:?}: a file's path stays inside its output",
            path
        )));
    }
    Ok(())
}

/// An output that writes files to disk, in the folder at `path`. It creates
/// the folders the files need. The empty path is the file at `path` itself.
pub struct Disk {
    pub path: PathBuf,
}

impl Disk {
    /// Creates an output for the folder, or the single file, at `path`.
    pub fn at(path: impl Into<PathBuf>) -> Disk {
        Disk { path: path.into() }
    }
}

impl Output for Disk {
    fn write(&mut self, path: &str, content: &[u8]) -> Result<()> {
        let file = if path.is_empty() {
            self.path.clone()
        } else {
            inside(path)?;
            self.path.join(path)
        };
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&file, content).map_err(|e| Error::new(format!("Failed to write {}: {}", file.display(), e)))
    }

    fn location(&self) -> String {
        self.path.to_string_lossy().to_string()
    }
}

/// An output that keeps files in memory, by path.
#[derive(Debug, Default)]
pub struct Memory {
    /// The written files, by path
    pub files: BTreeMap<String, Vec<u8>>,
}

impl Output for Memory {
    fn write(&mut self, path: &str, content: &[u8]) -> Result<()> {
        if !path.is_empty() {
            inside(path)?;
        }
        self.files.insert(path.to_string(), content.to_vec());
        Ok(())
    }

    fn location(&self) -> String {
        String::new()
    }
}

/// The locations where a renderer stored its files: zero or more paths, as
/// its output names them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rendering {
    pub paths: Vec<String>,
}

impl Rendering {
    /// Returns a rendering stored at the location of `output`. It has no
    /// paths for an output that has no location (`Memory`).
    pub fn at(output: &dyn Output) -> Rendering {
        let location = output.location();
        Rendering {
            paths: if location.is_empty() { vec![] } else { vec![location] },
        }
    }
}

/// The publication date of the page a section was read from, used to credit
/// the page.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Published {
    /// The date in readable form: "2 September 2019" for a date the source
    /// states in ISO 8601, otherwise the date as the source states it
    pub text: String,
    /// The day in ISO 8601 ("2019-09-02"), when the source states the date
    /// in ISO 8601
    pub date: Option<String>,
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Returns the publication date of the page `section` was read from, as its
/// source states it, or `None` if the source does not state one.
pub fn published(section: &Section) -> Option<Published> {
    let stated = section.attribution.published.trim();
    if stated.is_empty() {
        return None;
    }
    // ISO 8601 starts with the day: "2019-09-02", "2019-09-02T12:59:44Z"
    let day = stated.get(..10).filter(|day| {
        let bytes = day.as_bytes();
        bytes[4] == b'-'
            && bytes[7] == b'-'
            && day
                .chars()
                .enumerate()
                .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    });
    let parts = day.and_then(|day| {
        let number = |range: std::ops::Range<usize>| day[range].parse::<usize>().ok();
        let (year, month, of_month) = (number(0..4)?, number(5..7)?, number(8..10)?);
        ((1..=12).contains(&month) && (1..=31).contains(&of_month)).then_some((year, month, of_month))
    });
    Some(match (day, parts) {
        (Some(day), Some((year, month, of_month))) => Published {
            text: format!("{} {} {}", of_month, MONTHS[month - 1], year),
            date: Some(day.to_string()),
        },
        _ => Published {
            text: stated.to_string(),
            date: None,
        },
    })
}

/// Returns a book's title as a file name without the extension. A
/// single-file format uses it to name its file.
pub fn safe_export_stem(title: &str) -> String {
    let mut cleaned = String::new();
    let mut last_space = false;
    for c in title.trim().chars() {
        let mapped = match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => ' ',
            c => c,
        };
        if mapped.is_whitespace() {
            if !cleaned.is_empty() && !last_space {
                cleaned.push(' ');
                last_space = true;
            }
        } else {
            cleaned.push(mapped);
            last_space = false;
        }
        if cleaned.chars().count() >= 80 {
            break;
        }
    }
    let trimmed = cleaned.trim().trim_matches('.').trim();
    if trimmed.is_empty() {
        "Book".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Returns a file-name-safe form of a section title.
pub fn slug(title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars() {
        if c.is_alphanumeric() {
            slug.extend(c.to_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.chars().count() >= 60 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "chapter".to_string()
    } else {
        slug.to_string()
    }
}

/// Returns the host a section was read from, used to credit it.
pub fn source_host(section: &Section) -> Option<String> {
    url::Url::parse(section.attribution.source.as_str())
        .ok()
        .and_then(|url| url.host_str().map(String::from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::ZipArchive;

    #[test]
    fn a_file_is_written_inside_its_output_or_not_at_all() {
        for path in [
            "../notes.md",
            "pages/../../notes.md",
            "/notes.md",
            "pages//notes.md",
            "pages/",
            "./notes.md",
            "pages\\notes.md",
        ] {
            let refused = format!("Can't write {:?}: a file's path stays inside its output", path);
            assert_eq!(
                Memory::default().write(path, b"").map_err(|error| error.cause),
                Err(refused.clone())
            );
            assert_eq!(
                ZipArchive::new().write(path, b"").map_err(|error| error.cause),
                Err(refused.clone())
            );
            assert_eq!(
                Disk::at("nowhere").write(path, b"").map_err(|error| error.cause),
                Err(refused)
            );
        }
        let mut memory = Memory::default();
        memory.write("pages/notes.md", b"kept").unwrap();
        memory.write("", b"the output itself").unwrap();
        assert_eq!(memory.files.keys().collect::<Vec<_>>(), ["", "pages/notes.md"]);
    }

    #[test]
    fn the_same_files_zip_to_the_same_bytes() {
        let zipped = || {
            let mut archive = ZipArchive::new();
            archive.write("mimetype", b"application/epub+zip").unwrap();
            archive.write("pages/one/notes.md", b"# Notes").unwrap();
            archive.write("pages/cover.webp", b"RIFF").unwrap();
            archive.finish().unwrap()
        };
        let bytes = zipped();
        assert_eq!(bytes, zipped());
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let entries: Vec<(String, zip::CompressionMethod, Option<zip::DateTime>)> = (0..zip.len())
            .map(|index| {
                let entry = zip.by_index(index).unwrap();
                (entry.name().to_string(), entry.compression(), entry.last_modified())
            })
            .collect();
        let day_one = Some(zip::DateTime::DEFAULT);
        assert_eq!(
            entries,
            [
                ("mimetype".to_string(), zip::CompressionMethod::Stored, day_one),
                ("pages/".to_string(), zip::CompressionMethod::Stored, day_one),
                ("pages/one/".to_string(), zip::CompressionMethod::Stored, day_one),
                (
                    "pages/one/notes.md".to_string(),
                    zip::CompressionMethod::Deflated,
                    day_one
                ),
                ("pages/cover.webp".to_string(), zip::CompressionMethod::Stored, day_one),
            ]
        );
    }
}

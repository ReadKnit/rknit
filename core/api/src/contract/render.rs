use crate::contract::{Error, Result};
use crate::ir::Section;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub trait Output {
    fn write(&mut self, path: &str, content: &[u8]) -> Result<()>;
    fn location(&self) -> String;
}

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

pub struct Disk {
    pub path: PathBuf,
}

impl Disk {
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

#[derive(Debug, Default)]
pub struct Memory {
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rendering {
    pub paths: Vec<String>,
}

impl Rendering {
    pub fn at(output: &dyn Output) -> Rendering {
        let location = output.location();
        Rendering {
            paths: if location.is_empty() { vec![] } else { vec![location] },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Published {
    pub text: String,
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

pub fn published(section: &Section) -> Option<Published> {
    let stated = section.attribution.published.trim();
    if stated.is_empty() {
        return None;
    }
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

fn clean_stem(title: &str, limit: usize, extra: &str) -> String {
    let mut cleaned = String::new();
    let mut length = 0;
    for c in title.trim().chars() {
        let mapped = match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if extra.contains(c) => '-',
            c if c.is_control() => ' ',
            c => c,
        };
        if mapped.is_whitespace() {
            if cleaned.is_empty() || cleaned.ends_with(' ') {
                continue;
            }
            cleaned.push(' ');
        } else {
            cleaned.push(mapped);
        }
        length += 1;
        if length == limit {
            break;
        }
    }
    cleaned
}

pub fn safe_note_title(raw: &str, fallback: &str) -> String {
    let cleaned = clean_stem(raw, 64, "#^[]");
    let trimmed = cleaned.trim_matches(|c: char| c == '.' || c == '-' || c.is_whitespace());
    if trimmed.is_empty() { fallback } else { trimmed }.to_owned()
}

pub fn safe_export_stem(title: &str) -> String {
    let cleaned = clean_stem(title, 80, "");
    let trimmed = cleaned.trim().trim_matches('.').trim();
    if trimmed.is_empty() {
        "Book".to_string()
    } else {
        trimmed.to_string()
    }
}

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

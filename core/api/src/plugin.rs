//! A plugin: a renderer written outside ReadKnit's code, which a client
//! loads in its own runtime. The contract has two parts:
//!
//! - `PluginMetadata`: the information about the plugin that the user sees,
//!   and the dependencies that the user approves for it
//!   (`ApprovedDependency`);
//! - `RendererPlugin`: renders a document to an output, with the
//!   capabilities that the user approved (`CapabilitiesProvider`).
//!
//! Every renderer is a plugin. ReadKnit's built-in formats are plugins
//! written in Rust, which the Rust clients register, in the same way that a
//! browser client registers its scripts.
//!
//! A plugin receives its dependencies as data, never as code.

use crate::contract::{Error, Output, Rendering, Result, ZipArchive};
use crate::ir::Document;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use url::Url;

/// The destination a plugin writes to: an `Output` that can also zip files
/// into a single file.
pub trait RendererPluginOutput: Output {
    /// Zips `files` in order and writes the archive as the file at `path`.
    /// Each entry of `files` is a file's path in the archive and its
    /// content.
    fn zip(&mut self, path: &str, files: &[(&str, &[u8])]) -> Result<()>;
}

impl<O: Output + ?Sized> RendererPluginOutput for O {
    fn zip(&mut self, path: &str, files: &[(&str, &[u8])]) -> Result<()> {
        let mut archive = ZipArchive::new();
        for (entry, content) in files {
            archive.write(entry, content)?;
        }
        self.write(path, &archive.finish()?)
    }
}

/// A plugin that writes a document in a format: an exporter.
pub trait RendererPlugin {
    /// Returns the information about the plugin that the user sees, and the
    /// plugin's dependencies.
    fn metadata(&self) -> PluginMetadata;

    /// Writes `document` to `output`, as one file or several depending on
    /// the format, and returns where it stored them.
    fn render(
        &self,
        document: &Document,
        capabilities: &dyn CapabilitiesProvider,
        output: &mut dyn RendererPluginOutput,
    ) -> Result<Rendering>;
}

/// The type of an asset that a plugin downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetType {
    /// Binary data: a picture, a font, a sound
    Media,
    /// A JSON file, such as a tokenizer's
    Json,
    /// Plain text
    Text,
}

/// The source of an asset that a plugin downloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetSource {
    /// This URL
    Url(String),
    /// A URL that the user enters. This text describes what the URL is for
    UserSelectedUrl(String),
    /// One of the URLs that the page at this URL lists, chosen by the user
    OptionsFromWebsite(String),
}

/// An asset that a plugin downloads: its type and its source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetDownload {
    pub asset_type: AssetType,
    pub source: AssetSource,
}

/// A dependency that a plugin may use once the user approves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginDependency {
    /// A file that the plugin downloads
    AssetDownload(AssetDownload),
}

/// A dependency of the plugin, with the id the plugin requests it by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovedDependency {
    pub id: String,
    pub dependency: PluginDependency,
}

/// Gives a plugin access to the dependencies that the user approved. A
/// client implements it and passes it to the plugin.
pub trait CapabilitiesProvider {
    /// Returns the downloader of the asset approved as `approval_id`.
    fn downloader(&self, approval_id: &str) -> Result<&dyn AssetDownloader>;
}

/// A provider with nothing approved, passed to a plugin that has no
/// dependencies.
impl CapabilitiesProvider for () {
    fn downloader(&self, approval_id: &str) -> Result<&dyn AssetDownloader> {
        Err(Error::new(format!("{:?} wasn't approved", approval_id)))
    }
}

/// Downloads an asset that the user approved, for the plugin that requested
/// it.
pub trait AssetDownloader {
    /// Returns the asset's bytes, in the form its type defines. They are
    /// downloaded, or reused from an earlier download.
    fn download(&self) -> Result<Vec<u8>>;
}

/// A plugin's description of itself: the information that the user sees,
/// and the dependencies it asks the user to approve. The record is the same
/// in every language a plugin is written in. `check` validates that a client
/// can display it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginMetadata {
    /// The format's id, unique among all formats: lowercase letters, digits
    /// and `-`, starting with a letter ("asciidoc")
    pub id: String,
    /// The format's display name, kept brief ("AsciiDoc")
    pub name: String,
    /// A description of the format, in a sentence or two
    pub description: String,
    /// An image shown beside the name: an SVG or a PNG, as a base64 `data:`
    /// URI
    #[serde(default)]
    pub icon: Option<String>,
    /// The plugin's version, as its author numbers it ("1.0.0")
    pub version: String,
    /// The plugin's dependencies, for the user to approve
    #[serde(default)]
    pub approved_deps: Vec<ApprovedDependency>,
}

impl PluginMetadata {
    /// Checks that a client can display the metadata and request its
    /// dependencies. Returns an error that states the reason if it cannot.
    pub fn check(&self) -> Result<()> {
        let refuse = |why: String| Err(Error::new(format!("The plugin's metadata {}", why)));
        if !is_id(&self.id) {
            return refuse(format!(
                "names its id {:?}, which isn't lowercase letters, digits and -, starting with a letter",
                self.id
            ));
        }
        for (field, value) in [
            ("name", &self.name),
            ("description", &self.description),
            ("version", &self.version),
        ] {
            if value.trim().is_empty() {
                return refuse(format!("has no {}", field));
            }
        }
        if let Some(icon) = &self.icon {
            if !["data:image/svg+xml;base64,", "data:image/png;base64,"]
                .iter()
                .any(|start| icon.starts_with(start))
            {
                return refuse("has an icon that is no SVG or PNG data: URI in base64".to_string());
            }
        }
        let mut ids = HashSet::new();
        for approved in &self.approved_deps {
            if !is_id(&approved.id) {
                return refuse(format!(
                    "names a dependency {:?}, which isn't lowercase letters, digits and -, starting with a letter",
                    approved.id
                ));
            }
            if !ids.insert(approved.id.as_str()) {
                return refuse(format!("names the dependency {:?} twice", approved.id));
            }
            let PluginDependency::AssetDownload(download) = &approved.dependency;
            let address = match &download.source {
                AssetSource::Url(address) | AssetSource::OptionsFromWebsite(address) => Some(address),
                AssetSource::UserSelectedUrl(_) => None,
            };
            if let Some(address) = address.filter(|address| !is_secure(address)) {
                return refuse(format!(
                    "downloads {:?} for {:?}, which is no https address",
                    address, approved.id
                ));
            }
        }
        Ok(())
    }
}

/// Returns whether `address` is an https URL, or an http URL of the local
/// machine, where a plugin is tested while it is being written.
fn is_secure(address: &str) -> bool {
    Url::parse(address).is_ok_and(|url| match url.scheme() {
        "https" => true,
        "http" => matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        _ => false,
    })
}

/// Returns whether `id` consists of lowercase letters, digits and `-`, and
/// starts with a letter.
fn is_id(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_lowercase())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{sections_in_order, Memory};
    use crate::ir::Section;

    fn metadata() -> PluginMetadata {
        serde_json::from_value(serde_json::json!({
            "id": "outline",
            "name": "Outline",
            "description": "The titles of the sections, and the words of a list",
            "version": "1.0.0",
            "approved_deps": [{
                "id": "words",
                "dependency": { "asset_download": { "asset_type": "text", "source": { "url": "https://example.com/words.txt" } } }
            }]
        }))
        .unwrap()
    }

    /// A plugin that writes a zip of the titles of a document's sections and
    /// the words that its dependency downloads.
    struct Outline;

    impl RendererPlugin for Outline {
        fn metadata(&self) -> PluginMetadata {
            metadata()
        }

        fn render(
            &self,
            document: &Document,
            capabilities: &dyn CapabilitiesProvider,
            output: &mut dyn RendererPluginOutput,
        ) -> Result<Rendering> {
            let titles: Vec<&str> = sections_in_order(document)
                .iter()
                .map(|section| section.title.as_str())
                .collect();
            let words = capabilities.downloader("words")?.download()?;
            output.zip(
                "outline.zip",
                &[("titles.txt", titles.join("\n").as_bytes()), ("words.txt", &words)],
            )?;
            Ok(Rendering::at(output))
        }
    }

    struct Words;

    impl AssetDownloader for Words {
        fn download(&self) -> Result<Vec<u8>> {
            Ok(b"one two".to_vec())
        }
    }

    impl CapabilitiesProvider for Words {
        fn downloader(&self, approval_id: &str) -> Result<&dyn AssetDownloader> {
            match approval_id {
                "words" => Ok(self),
                _ => Err(Error::new(format!("{:?} wasn't approved", approval_id))),
            }
        }
    }

    #[test]
    fn a_plugin_renders_a_document_with_what_the_user_approved() {
        assert_eq!(Outline.metadata().check().map_err(|error| error.cause), Ok(()));
        assert_eq!(
            ().downloader("words").err().map(|error| error.cause),
            Some("\"words\" wasn't approved".to_string())
        );
        let section = |title: &str| Section {
            title: title.to_string(),
            ..Default::default()
        };
        let document = Document {
            sections: vec![Section {
                sections: vec![section("Two")],
                ..section("One")
            }],
            ..Default::default()
        };
        let mut output = Memory::default();
        let rendering = Outline.render(&document, &Words, &mut output).unwrap();
        assert!(rendering.paths.is_empty(), "files in memory are stored at no path");
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&output.files["outline.zip"])).unwrap();
        let read =
            |zip: &mut zip::ZipArchive<_>, name: &str| std::io::read_to_string(zip.by_name(name).unwrap()).unwrap();
        assert_eq!(read(&mut zip, "titles.txt"), "One\nTwo");
        assert_eq!(read(&mut zip, "words.txt"), "one two");
    }

    #[test]
    fn metadata_a_client_cant_show_or_ask_for_is_refused_with_why() {
        let refused = |change: fn(&mut PluginMetadata)| {
            let mut metadata = metadata();
            change(&mut metadata);
            metadata.check().err().map(|error| error.cause)
        };
        assert_eq!(
            refused(|metadata| metadata.id = "Outline".to_string()),
            Some("The plugin's metadata names its id \"Outline\", which isn't lowercase letters, digits and -, starting with a letter".to_string())
        );
        assert_eq!(
            refused(|metadata| metadata.name = " ".to_string()),
            Some("The plugin's metadata has no name".to_string())
        );
        assert_eq!(
            refused(|metadata| metadata.icon = Some("data:image/gif;base64,R0lG".to_string())),
            Some("The plugin's metadata has an icon that is no SVG or PNG data: URI in base64".to_string())
        );
        assert_eq!(
            refused(|metadata| metadata.approved_deps.push(metadata.approved_deps[0].clone())),
            Some("The plugin's metadata names the dependency \"words\" twice".to_string())
        );
        assert_eq!(
            refused(|metadata| {
                metadata.approved_deps[0].dependency = PluginDependency::AssetDownload(AssetDownload {
                    asset_type: AssetType::Json,
                    source: AssetSource::OptionsFromWebsite("http://example.com/models".to_string()),
                })
            }),
            Some("The plugin's metadata downloads \"http://example.com/models\" for \"words\", which is no https address".to_string())
        );
        assert_eq!(
            [
                "https://example.com/a",
                "http://localhost:8080/a",
                "http://127.0.0.1/a",
                "http://[::1]:8080/a",
                "http://localhost.example.com/a",
                "http://localhost:80@example.com/a",
                "http://example.com/a",
                "ftp://localhost/a",
            ]
            .map(is_secure),
            [true, true, true, true, false, false, false, false]
        );
        let unknown = serde_json::from_value::<PluginMetadata>(serde_json::json!({
            "id": "outline", "name": "Outline", "description": "d", "version": "1", "colour": "red"
        }));
        assert!(unknown.unwrap_err().to_string().starts_with("unknown field `colour`"));
        let mut nested = serde_json::to_value(metadata()).unwrap();
        nested["approved_deps"][0]["colour"] = "red".into();
        assert!(serde_json::from_value::<PluginMetadata>(nested)
            .unwrap_err()
            .to_string()
            .starts_with("unknown field `colour`"));
    }
}

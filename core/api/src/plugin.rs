//! Renderer plugin contract. Every export format in ReadKnit implements this
//! contract—built-in formats in Rust as well as third-party plugins loaded by
//! a client runtime.
//!
//! The contract has two parts:
//! - `PluginMetadata`: user-facing plugin metadata and any external asset
//!   dependencies requiring user approval (`ApprovedDependency`).
//! - `RendererPlugin`: renders a `Document` to a `RendererPluginOutput` using
//!   approved capabilities (`CapabilitiesProvider`).
//!
//! Plugins receive their dependencies strictly as data, never as executable code.

use crate::contract::{Error, Output, Rendering, Result, ZipArchive};
use crate::ir::Document;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use url::Url;

/// Output sink passed to a plugin: an `Output` that can also bundle entries
/// into a single zip archive.
pub trait RendererPluginOutput: Output {
    /// Zips `files` in order (`(archive_path, bytes)`) and writes the archive to `path`.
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

/// Renderer plugin that exports a `Document` in a specific format.
pub trait RendererPlugin {
    /// Returns user-facing metadata and declared dependencies for this plugin.
    fn metadata(&self) -> PluginMetadata;

    /// Renders `document` into `output` as one or more files and returns the
    /// resulting output paths.
    fn render(
        &self,
        document: &Document,
        capabilities: &dyn CapabilitiesProvider,
        output: &mut dyn RendererPluginOutput,
    ) -> Result<Rendering>;
}

/// Kind of external asset a plugin may request to download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetType {
    /// Binary media such as an image, font, or audio file.
    Media,
    /// JSON data such as a tokenizer vocabulary.
    Json,
    /// Plain text data.
    Text,
}

/// Where an approved asset is downloaded from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetSource {
    /// A fixed HTTPS URL.
    Url(String),
    /// A URL entered by the user; the string explains what URL is expected.
    UserSelectedUrl(String),
    /// A URL chosen by the user from a list published at the given HTTPS URL.
    OptionsFromWebsite(String),
}

/// External asset declared by a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetDownload {
    pub asset_type: AssetType,
    pub source: AssetSource,
}

/// Dependency that requires user approval before the plugin can access it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginDependency {
    /// External file downloaded on the plugin's behalf.
    AssetDownload(AssetDownload),
}

/// Named plugin dependency paired with the approval ID used to look it up at render time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovedDependency {
    pub id: String,
    pub dependency: PluginDependency,
}

/// Provides a plugin with access to user-approved dependencies.
pub trait CapabilitiesProvider {
    /// Returns the downloader for the dependency approved under `approval_id`.
    fn downloader(&self, approval_id: &str) -> Result<&dyn AssetDownloader>;
}

/// Empty capability provider for plugins with no approved dependencies.
impl CapabilitiesProvider for () {
    fn downloader(&self, approval_id: &str) -> Result<&dyn AssetDownloader> {
        Err(Error::new(format!("{:?} wasn't approved", approval_id)))
    }
}

/// Downloads or retrieves cached bytes for a single user-approved asset.
pub trait AssetDownloader {
    /// Returns the asset's bytes (downloaded on demand or served from cache).
    fn download(&self) -> Result<Vec<u8>>;
}

/// Self-describing plugin metadata shared across all client runtimes.
/// Call [`PluginMetadata::check`] to validate that a client can display the
/// plugin and safely request its dependencies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginMetadata {
    /// Unique format ID: lowercase ASCII letters, digits, and `-`, starting
    /// with a letter (for example, `"asciidoc"`).
    pub id: String,
    /// Short display name for the format (for example, `"AsciiDoc"`).
    pub name: String,
    /// Brief one- or two-sentence description of the format.
    pub description: String,
    /// Optional icon shown beside the name: a base64 SVG or PNG `data:` URI.
    #[serde(default)]
    pub icon: Option<String>,
    /// Plugin version string (for example, `"1.0.0"`).
    pub version: String,
    /// External dependencies requiring user approval.
    #[serde(default)]
    pub approved_deps: Vec<ApprovedDependency>,
}

impl PluginMetadata {
    /// Validates that a client can display this metadata and request its
    /// dependencies, returning a descriptive error otherwise.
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
            "id": "outline", "name": "Outline", "description": "d", "version": "1", "color": "red"
        }));
        assert!(unknown.unwrap_err().to_string().starts_with("unknown field `color`"));
        let mut nested = serde_json::to_value(metadata()).unwrap();
        nested["approved_deps"][0]["color"] = "red".into();
        assert!(serde_json::from_value::<PluginMetadata>(nested)
            .unwrap_err()
            .to_string()
            .starts_with("unknown field `color`"));
    }
}

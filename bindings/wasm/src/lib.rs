//! WebAssembly bindings for ReadKnit via `wasm-bindgen`, serving browser
//! clients such as the Chrome extension. Core types cross the boundary as
//! plain JavaScript objects keeping the engine's snake_case field names
//! (`section_count`, `lang_code`).
//!
//! All calls are synchronous and blocking, so run this module inside a
//! dedicated Web Worker whose [`PageLoader`] blocks via `Atomics.wait` while
//! the host page performs network requests. Retry backoffs also use
//! `Atomics.wait` on a `SharedArrayBuffer`, requiring cross-origin isolation
//! (or an extension context that permits `SharedArrayBuffer`).
//!
//! Only one dedicated worker can open the OPFS SQLite library at a time. To
//! keep the library readable during a fetch, run [`read_pages`],
//! [`read_pages_again`], or [`read_missing_of`] in a separate fetch worker and
//! pass the returned document to the library worker's [`Library::store`] or
//! [`Library::store_missing_read`]. [`Library::fetch`], [`Library::refetch`],
//! and [`Library::read_missing`] perform both steps in one call.
#![cfg(target_arch = "wasm32")]

use js_sys::{Array, Function, Object, Reflect, Uint8Array};
use rknit_api::plugin::{AssetDownloader, CapabilitiesProvider, PluginMetadata, RendererPlugin, RendererPluginOutput};
use rknit_core::contract::{Download, Error, ErrorCode, ProgressTracker, Result, Source};
use rknit_core::ir::{Details, Document};
use rknit_core::web::toc_discovery;
use rknit_core::web::{Courtesy, Downloader, Origin, UrlDesc, WebSource};
use rknit_core::{Exported, Exporting, FetchInto, Rendering};
use serde::{Deserialize, Serialize};
use sqlite_wasm_vfs::sahpool::{self, OpfsSAHPoolCfg};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(typescript_custom_section)]
const INTERFACES: &str = r#"
/** Classifies a failure by whether a retry may succeed. */
export type ErrorCode = "unspecified" | "content_not_found" | "transient";

/** Error thrown by the engine or by a `PageLoader`: a standard `Error` with a
 * `code`. Loaders may also attach `status` (the HTTP status code) and
 * `retryAfter` (delay in seconds from a `Retry-After` header). The engine
 * honors `retryAfter` delays and stops requesting a site after repeated 403 or
 * 429 refusals. */
export interface ReadKnitError extends Error { code: ErrorCode; status?: number; retryAfter?: number }

/** Site-courtesy policies honored during a fetch. */
export interface Courtesy {
  /** Honor `robots.txt` for pages not explicitly selected by the user. */
  robots: boolean;
  /** Honor `Retry-After` delays and consecutive-refusal cutoffs. */
  refusals: boolean;
}

/** Synchronous download adapter using the browser page's session cookies. */
export interface PageLoader {
  /** Returns text at `url`: rendered page HTML, or plain text such as a feed,
   * sitemap, `robots.txt`, or `tdmrep.json`. */
  page(url: string): string;
  /** Returns raw bytes at `url`, such as an image or tokenizer file. */
  file(url: string): Uint8Array;
  /** Optional. Receives upcoming batch URLs ahead of time so the loader can
   * prefetch them concurrently before the engine requests them one by one. */
  willDownload?(urls: string[]): void;
  /** Optional. Notifies the loader to pause queued requests for `site` (an
   * origin) for `seconds`, or drop remaining queued requests for the rest of
   * this fetch when `seconds` is omitted. */
  hold?(site: string, seconds?: number): void;
  /** Optional (debug builds only): overrides which site-courtesy rules are
   * honored. All rules are honored when omitted. */
  courtesy?: Courtesy;
}

/** Single downloaded resource: a page or an image. */
export interface Download {
  url: string;
  /** `"text/html"` for a page, or the image's MIME type. */
  media_type: string;
}

/** Progress callback interface for a fetch. If `didDownload`, `didFail`,
 * `willDownloadPages`, or `willDownloadImages` throws, the fetch aborts and
 * rethrows that error; errors thrown by `wantsReadSoFar` or `readSoFar` are
 * ignored. */
export interface FetchObserver {
  didDownload(download: Download): void;
  /** Called when a download fails. Return `true` to continue without the
   * failed item, or `false` to abort the fetch. */
  didFail(download: Download, reason: string): boolean;
  willDownloadPages(count: number): void;
  willDownloadImages(count: number): void;
  /** Optional. Return `true` to receive a partial `Document` snapshot via
   * `readSoFar` after the latest page arrives. */
  wantsReadSoFar?(): boolean;
  /** Optional. Receives a partial `Document` when `wantsReadSoFar` returns
   * `true`. Fetched pages appear in place; unread pages appear as empty
   * placeholder sections listed in `missing`. */
  readSoFar?(document: Document): void;
}

export interface Details {
  title: string;
  author: string;
  publisher: string;
  description: string;
  /** For example "en"; empty when unknown */
  lang_code: string;
}

/** The origin of a section's content. Each field is empty when unknown. */
export interface Attribution {
  source: string;
  author: string;
  site: string;
  /** As the source states it (ISO 8601 when the source uses it) */
  published: string;
  description: string;
  language: string;
}

/** Full document representation stored by the library and passed to plugins. */
export interface Document {
  details: Details;
  /** Unique document identifier for formats that require one. */
  identifier: string;
  date: { day: number; month: number; year: number };
  /** Top-level sections in reading order (nested). */
  sections: Section[];
  /** Embedded image assets referenced by `path`. */
  assets: { path: string; mime_type: "PNG" | "JPEG" | "SVG" | "GIF" | "WEBP"; data: Uint8Array }[];
  /** Failed pages and transient image failures retained for retry. Each
   * missing page has an empty placeholder section whose `attribution.source`
   * matches `address`. */
  missing: { address: string; kind: "page" | "image"; reason: string }[];
  /** Sites that declared AI training or text-and-data-mining reservations
   * (`robots.txt` or `tdmrep.json`) when the document was fetched. */
  reserved: { site: string; file: string }[];
}

export interface Section {
  title: string;
  attribution: Attribution;
  blocks: Block[];
  sections: Section[];
}

/** An external renderer plugin. `metadata` describes the plugin in the UI,
 * and `render` synchronously writes `document` to `output` using the
 * user-approved capabilities. */
export interface ReadKnitPlugin {
  metadata: PluginMetadata;
  render(document: Document, capabilities: PluginCapabilities, output: PluginOutput): void;
}

/** Plugin metadata shown to the user, including dependencies requiring approval. */
export interface PluginMetadata {
  /** Lowercase letters, digits and `-`, starting with a letter */
  id: string;
  name: string;
  description: string;
  /** An SVG or a PNG, as a base64 `data:` URI */
  icon?: string | null;
  version: string;
  approved_deps?: ApprovedDependency[];
}

export interface ApprovedDependency {
  id: string;
  dependency: { asset_download: AssetDownload };
}

export interface AssetDownload {
  asset_type: "media" | "json" | "text";
  /** One of: `{ url }` (a fixed URL), `{ user_selected_url }` (prompt text
   * describing the URL the user should enter), or `{ options_from_website }`
   * (a page URL listing choices for the user). */
  source: { url: string } | { user_selected_url: string } | { options_from_website: string };
}

/** Provides plugins access to user-approved dependencies. */
export interface PluginCapabilities {
  /** Returns the downloader for the dependency approved under `approvalId`.
   * Throws if no dependency was approved with that ID. */
  downloader(approvalId: string): { download(): Uint8Array };
}

/** Output sink a plugin writes to using relative paths (one file or many). */
export interface PluginOutput {
  write(path: string, data: string | Uint8Array): void;
  /** Writes a zip archive at `path`. Each entry in `files` is
   * `[archivePath, data]`, archived in the provided order. */
  zip(path: string, files: [string, string | Uint8Array][]): void;
}

/** A content block with link targets: the block's `id` and any `anchors`
 * positioned at the start of the block. */
export type Block = { id?: string; anchors?: string[] } & (
  | { type: "heading"; level: number; content: Inline[] }
  | { type: "paragraph"; content: Inline[] }
  | { type: "list"; ordered: boolean; start: number; items: Block[][] }
  | { type: "quote"; blocks: Block[] }
  | { type: "code"; language: string; text: string }
  | { type: "definitions"; entries: Definition[] }
  | { type: "table"; caption: Inline[]; rows: Cell[][] }
  | { type: "rule" }
);

export type Definition = { type: "term"; content: Inline[] } | { type: "description"; blocks: Block[] };

export interface Cell {
  header: boolean;
  content: Inline[];
}

export type Inline =
  | { type: "text"; text: string }
  | { type: "styled"; style: "strong" | "emphasis" | "strikethrough" | "superscript" | "subscript" | "keyboard"; content: Inline[] }
  | { type: "code"; text: string }
  | { type: "link"; href: string; content: Inline[] }
  | { type: "image"; source: { type: "asset"; path: string } | { type: "remote"; url: string; smaller?: string[] }; alt: string }
  | { type: "line_break" }
  | { type: "anchor"; id: string }
  /** `mathml` is the content of a `<math>` element. `tex` is the TeX source
   * of the formula, when the page provides it */
  | { type: "math"; mathml: string; tex?: string; text: string; display: boolean };
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "PageLoader")]
    pub type PageLoader;

    #[wasm_bindgen(method, catch)]
    fn page(this: &PageLoader, url: &str) -> std::result::Result<String, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn file(this: &PageLoader, url: &str) -> std::result::Result<Vec<u8>, JsValue>;

    #[wasm_bindgen(method, catch, js_name = willDownload)]
    fn will_download(this: &PageLoader, urls: Vec<String>) -> std::result::Result<(), JsValue>;

    #[wasm_bindgen(method, catch)]
    fn hold(this: &PageLoader, site: &str, seconds: Option<f64>) -> std::result::Result<(), JsValue>;

    #[wasm_bindgen(method, getter)]
    fn courtesy(this: &PageLoader) -> JsValue;

    #[wasm_bindgen(typescript_type = "FetchObserver")]
    pub type FetchObserver;

    #[wasm_bindgen(method, catch, js_name = didDownload)]
    fn did_download(this: &FetchObserver, download: JsValue) -> std::result::Result<(), JsValue>;

    #[wasm_bindgen(method, catch, js_name = didFail)]
    fn did_fail(this: &FetchObserver, download: JsValue, reason: &str) -> std::result::Result<bool, JsValue>;

    #[wasm_bindgen(method, catch, js_name = willDownloadPages)]
    fn will_download_pages(this: &FetchObserver, count: u16) -> std::result::Result<(), JsValue>;

    #[wasm_bindgen(method, catch, js_name = willDownloadImages)]
    fn will_download_images(this: &FetchObserver, count: u16) -> std::result::Result<(), JsValue>;

    #[wasm_bindgen(method, catch, js_name = wantsReadSoFar)]
    fn wants_read_so_far(this: &FetchObserver) -> std::result::Result<bool, JsValue>;

    #[wasm_bindgen(method, catch, js_name = readSoFar)]
    fn take_read_so_far(this: &FetchObserver, document: JsValue) -> std::result::Result<(), JsValue>;
}

/// Returns an error code under its JavaScript name: "unspecified",
/// "content_not_found" or "transient".
fn code_name(code: ErrorCode) -> JsValue {
    serde_wasm_bindgen::to_value(&code).unwrap_or(JsValue::NULL)
}

/// Converts an engine error into the value that JavaScript throws: an
/// `Error` with its `code`.
fn thrown(error: Error) -> JsValue {
    let thrown = js_sys::Error::new(&error.cause);
    let _ = Reflect::set(&thrown, &"code".into(), &code_name(error.code));
    thrown.into()
}

/// Converts a value that JavaScript threw (from a loader or a plugin) into
/// an engine error, with its message and its `code`.
fn caught(thrown: JsValue) -> Error {
    let field = |name: &str| Reflect::get(&thrown, &name.into()).ok();
    let reason = field("message")
        .and_then(|message| message.as_string())
        .or_else(|| thrown.as_string())
        .unwrap_or_else(|| format!("{:?}", thrown));
    let code: Option<ErrorCode> = field("code").and_then(|code| serde_wasm_bindgen::from_value(code).ok());
    let number = |name: &str| {
        field(name)
            .and_then(|number| number.as_f64())
            .filter(|number| *number >= 0.0)
    };
    let retry_after = number("retryAfter").map(Duration::from_secs_f64);
    match number("status") {
        // The status determines the code when the loader provides none
        Some(status) => {
            let answered = Error::of_http_status(reason, status as u16, retry_after);
            Error {
                code: code.unwrap_or(answered.code),
                ..answered
            }
        }
        None => Error::with_details(reason, code.unwrap_or_default()),
    }
}

fn to_js<T: Serialize + ?Sized>(value: &T) -> std::result::Result<JsValue, JsValue> {
    value
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|e| thrown(Error::new(e.to_string())))
}

/// Converts a document into the form that JavaScript reads, with its images'
/// data as `Uint8Array`s. A plugin receives it in this form, and a read
/// passes it on in this form to be stored.
fn document_of(document: &Document) -> std::result::Result<JsValue, JsValue> {
    let serializer = serde_wasm_bindgen::Serializer::new()
        .serialize_missing_as_null(true)
        .serialize_maps_as_objects(true);
    document
        .serialize(&serializer)
        .map_err(|e| thrown(Error::new(e.to_string())))
}

fn from_js<T: for<'a> Deserialize<'a>>(value: JsValue) -> std::result::Result<T, JsValue> {
    serde_wasm_bindgen::from_value(value).map_err(|e| thrown(Error::new(e.to_string())))
}

/// Wraps the JS `PageLoader` for the engine. Because browser WebAssembly runs
/// on a single thread, the loader is only ever invoked on its owning thread,
/// making `unsafe impl Send + Sync` sound to satisfy the engine's trait bounds.
struct Loader(PageLoader);

unsafe impl Send for Loader {}
unsafe impl Sync for Loader {}

impl Downloader for Loader {
    fn download_url_content_as_string(&self, url: &str) -> Result<String> {
        self.0.page(url).map_err(caught)
    }

    fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
        self.0.file(url).map_err(caught)
    }

    /// A loader without `willDownload` loads each URL when it is requested.
    fn will_download(&self, urls: &[String]) {
        let _ = self.0.will_download(urls.to_vec());
    }

    fn courtesy(&self) -> Courtesy {
        serde_wasm_bindgen::from_value(self.0.courtesy()).unwrap_or_default()
    }

    /// A loader without `hold` has started no download in advance.
    fn hold(&self, site: &str, wait: Option<Duration>) {
        let _ = self.0.hold(site, wait.map(|wait| wait.as_secs_f64()));
    }
}

/// Converts one download of a fetch into the value the observer receives.
fn download_of(download: Download) -> JsValue {
    to_js(&download).unwrap_or(JsValue::NULL)
}

/// Wraps the JS `FetchObserver`. Like `Loader`, it runs on a single thread.
/// The first JS exception thrown by an observer callback is recorded and stops
/// the fetch.
struct Progress {
    observer: FetchObserver,
    threw: RefCell<Option<JsValue>>,
}

unsafe impl Send for Progress {}
unsafe impl Sync for Progress {}

impl Progress {
    /// Records the first JS exception thrown by an observer callback.
    fn told(&self, told: std::result::Result<(), JsValue>) {
        if let Err(threw) = told {
            self.threw.borrow_mut().get_or_insert(threw);
        }
    }
}

impl ProgressTracker for Progress {
    fn did_download(&self, download: Download) {
        self.told(self.observer.did_download(download_of(download)));
    }

    fn did_fail(&self, download: Download, error: Error) -> Result<()> {
        match self.observer.did_fail(download_of(download), &error.cause) {
            Ok(true) => Ok(()),
            Ok(false) => Err(error),
            Err(threw) => {
                self.told(Err(threw));
                Err(error)
            }
        }
    }

    fn will_download_pages(&self, count: u16) {
        self.told(self.observer.will_download_pages(count));
    }

    fn will_download_images(&self, count: u16) {
        self.told(self.observer.will_download_images(count));
    }

    fn is_cancelled(&self) -> bool {
        self.threw.borrow().is_some()
    }

    fn read_so_far(&self, so_far: &dyn Fn() -> Document) {
        // An observer without these two methods receives no document
        if self.observer.wants_read_so_far().unwrap_or(false) {
            if let Ok(document) = document_of(&so_far()) {
                let _ = self.observer.take_read_so_far(document);
            }
        }
    }
}

/// Runs `read` with `observer` attached and returns its result. If the
/// observer throws, the fetch stops and returns the thrown JS value.
fn followed<T>(observer: FetchObserver, read: impl FnOnce(&Arc<dyn ProgressTracker>) -> Result<T>) -> Answer<T> {
    let progress = Arc::new(Progress {
        observer,
        threw: RefCell::new(None),
    });
    let tracker: Arc<dyn ProgressTracker> = progress.clone();
    let read = read(&tracker);
    match progress.threw.take() {
        Some(threw) => Err(threw),
        None => read.map_err(thrown),
    }
}

/// Parameters for fetching pages or storing an already-fetched document.
#[derive(Deserialize)]
struct FetchRequest {
    /// Pages to fetch, mirroring the document's section hierarchy; empty when
    /// storing a document that was already fetched.
    #[serde(default)]
    urls: Vec<UrlDesc>,
    /// Optional document ID to replace in place (replacing sections and images
    /// while preserving metadata). `None` creates a new document.
    #[serde(default)]
    replacing: Option<i64>,
    /// Metadata for a new document; ignored when `replacing` is set.
    #[serde(default)]
    details: Details,
    /// Serialized origin JSON used to re-fetch the document later.
    #[serde(default)]
    source: String,
    /// Whether to also fetch linked same-site pages into an appendix.
    #[serde(default)]
    follow_internal_links: bool,
}

impl FetchRequest {
    /// Builds a `WebSource` for this request's URLs using `loader`.
    fn source(&self, loader: PageLoader) -> WebSource {
        WebSource {
            follow_internal_links: self.follow_internal_links,
            ..WebSource::new(self.urls.clone(), Arc::new(Loader(loader)))
        }
    }

    /// Returns whether this request creates a new document or replaces an existing one.
    fn fills(&self) -> FetchInto<'_> {
        match self.replacing {
            Some(id) => FetchInto::Replacing(id),
            None => FetchInto::NewDocument(&self.details),
        }
    }
}

type Answer<T> = std::result::Result<T, JsValue>;

/// JavaScript plugin adapter (`ReadKnitPlugin`). Renders synchronously just
/// like a native renderer: receives the document, approved capabilities, and
/// an output sink whose writes are flushed after `render` returns.
struct JsPlugin {
    metadata: PluginMetadata,
    plugin: JsValue,
}

/// The content a plugin wrote at a path: a file, or files zipped into one.
enum Written {
    File(Vec<u8>),
    Zip(Vec<(String, Vec<u8>)>),
}

/// Converts a file's data from JavaScript, where it is text or bytes.
fn data_of(data: &JsValue) -> Answer<Vec<u8>> {
    match data.as_string() {
        Some(text) => Ok(text.into_bytes()),
        None if data.is_instance_of::<Uint8Array>() => Ok(Uint8Array::new(data).to_vec()),
        None => Err(thrown(Error::new("Plugin output data must be a string or Uint8Array"))),
    }
}

impl RendererPlugin for JsPlugin {
    fn metadata(&self) -> PluginMetadata {
        self.metadata.clone()
    }

    fn render(
        &self,
        document: &Document,
        capabilities: &dyn CapabilitiesProvider,
        output: &mut dyn RendererPluginOutput,
    ) -> Result<Rendering> {
        // Pre-resolve each approved dependency into its bytes (or error) before
        // invoking the JS renderer.
        let assets: HashMap<String, Result<Vec<u8>>> = self
            .metadata
            .approved_deps
            .iter()
            .map(|approved| {
                let bytes = capabilities
                    .downloader(&approved.id)
                    .and_then(|downloader| downloader.download());
                (approved.id.clone(), bytes)
            })
            .collect();
        let downloader = Closure::<dyn FnMut(String) -> Answer<JsValue>>::new(move |id: String| {
            let bytes = match assets.get(&id) {
                Some(Ok(bytes)) => Uint8Array::from(bytes.as_slice()),
                Some(Err(error)) => return Err(thrown(error.clone())),
                None => return Err(thrown(Error::new(format!("The plugin depends on no {:?}", id)))),
            };
            // `download` is the `slice` method of the bytes, which returns a new copy each time
            let slice: Function = Reflect::get(&bytes, &"slice".into())?.dyn_into()?;
            let asset = Object::new();
            Reflect::set(&asset, &"download".into(), &slice.bind0(&bytes))?;
            Ok(asset.into())
        });
        let capabilities = Object::new();
        Reflect::set(&capabilities, &"downloader".into(), downloader.as_ref()).map_err(caught)?;

        let written: Rc<RefCell<Vec<(String, Written)>>> = Rc::default();
        let writes = written.clone();
        let write = Closure::<dyn FnMut(String, JsValue) -> Answer<()>>::new(move |path: String, data: JsValue| {
            writes.borrow_mut().push((path, Written::File(data_of(&data)?)));
            Ok(())
        });
        let zips = written.clone();
        let zip = Closure::<dyn FnMut(String, JsValue) -> Answer<()>>::new(move |path: String, files: JsValue| {
            let mut entries = vec![];
            for entry in Array::from(&files) {
                let entry = Array::from(&entry);
                let name = entry
                    .get(0)
                    .as_string()
                    .ok_or_else(|| thrown(Error::new("Each zipped entry must be a [path, data] pair")))?;
                entries.push((name, data_of(&entry.get(1))?));
            }
            zips.borrow_mut().push((path, Written::Zip(entries)));
            Ok(())
        });
        let out = Object::new();
        Reflect::set(&out, &"write".into(), write.as_ref()).map_err(caught)?;
        Reflect::set(&out, &"zip".into(), zip.as_ref()).map_err(caught)?;

        let render: Function = Reflect::get(&self.plugin, &"render".into())
            .map_err(caught)?
            .dyn_into()
            .map_err(|_| Error::new("The plugin has no render function"))?;
        let returned = render
            .call3(
                &self.plugin,
                &document_of(document).map_err(caught)?,
                &capabilities,
                &out,
            )
            .map_err(caught)?;
        if returned.is_instance_of::<js_sys::Promise>() {
            return Err(Error::new(
                "The plugin renders asynchronously, which the engine does not support",
            ));
        }
        for (path, written) in written.take() {
            match written {
                Written::File(data) => output.write(&path, &data)?,
                Written::Zip(files) => {
                    let files: Vec<(&str, &[u8])> = files
                        .iter()
                        .map(|(name, data)| (name.as_str(), data.as_slice()))
                        .collect();
                    output.zip(&path, &files)?
                }
            }
        }
        Ok(Rendering::at(output))
    }
}

/// The assets that a client downloaded for the dependencies the user
/// approved, by approval id.
struct Assets(HashMap<String, Asset>);

struct Asset(Vec<u8>);

impl AssetDownloader for Asset {
    fn download(&self) -> Result<Vec<u8>> {
        Ok(self.0.clone())
    }
}

impl CapabilitiesProvider for Assets {
    fn downloader(&self, approval_id: &str) -> Result<&dyn AssetDownloader> {
        match self.0.get(approval_id) {
            Some(asset) => Ok(asset),
            None => Err(Error::new(format!("{:?} wasn't downloaded", approval_id))),
        }
    }
}

/// Reads the assets as a client passes them: `{[approval id]: Uint8Array}`.
fn assets_of(assets: JsValue) -> Answer<Assets> {
    let mut downloaded = HashMap::new();
    if !assets.is_null() && !assets.is_undefined() {
        for entry in Object::entries(&Object::from(assets)) {
            let entry = Array::from(&entry);
            downloaded.insert(
                entry.get(0).as_string().unwrap_or_default(),
                Asset(data_of(&entry.get(1))?),
            );
        }
    }
    Ok(Assets(downloaded))
}

/// Wraps `plugin` (a `ReadKnitPlugin`) for the engine to export with, after
/// checking its metadata.
fn plugin_of(plugin: JsValue) -> Answer<JsPlugin> {
    Ok(JsPlugin {
        metadata: checked(Reflect::get(&plugin, &"metadata".into())?)?,
        plugin,
    })
}

/// Converts an export into the object that JavaScript receives:
/// `{filename, bytes}`.
fn exported(exported: Exported) -> Answer<JsValue> {
    let out = Object::new();
    Reflect::set(&out, &"filename".into(), &exported.filename.into())?;
    Reflect::set(&out, &"bytes".into(), &Uint8Array::from(exported.bytes.as_slice()))?;
    Ok(out.into())
}

/// Deserializes and validates plugin metadata against the contract, rejecting
/// any unknown fields.
fn checked(metadata: JsValue) -> Answer<PluginMetadata> {
    let text = js_sys::JSON::stringify(&metadata)?.as_string().unwrap_or_default();
    let metadata: PluginMetadata = serde_json::from_str(&text).map_err(|error| {
        thrown(Error::new(format!(
            "The plugin's metadata does not match the contract: {}",
            error
        )))
    })?;
    metadata.check().map_err(thrown)?;
    Ok(metadata)
}

/// The library of documents, stored in SQLite.
#[wasm_bindgen]
pub struct Library(rknit_core::Library);

#[wasm_bindgen]
impl Library {
    /// Opens the library stored under `name` in the origin private file
    /// system, and creates it if it does not exist. Only a dedicated worker
    /// can access that storage.
    pub async fn open(name: String) -> Answer<Library> {
        sahpool::install::<sqlite_wasm_rs::WasmOsCallback>(&OpfsSAHPoolCfg::default(), true)
            .await
            .map_err(|e| thrown(Error::new(format!("Browser OPFS storage is unavailable: {}", e))))?;
        Ok(Library(rknit_core::Library::open(&name).map_err(thrown)?))
    }

    /// Creates an in-memory library, which is discarded with this object.
    #[wasm_bindgen(js_name = inMemory)]
    pub fn in_memory() -> Answer<Library> {
        Ok(Library(rknit_core::Library::open(":memory:").map_err(thrown)?))
    }

    /// Returns every document in the library, newest first.
    pub fn documents(&self) -> Answer<JsValue> {
        to_js(&self.0.documents().map_err(thrown)?)
    }

    /// Returns the outline of a document: its sections, without their
    /// content.
    pub fn outline(&self, id: f64) -> Answer<JsValue> {
        to_js(&self.0.outline(id as i64).map_err(thrown)?)
    }

    /// Returns the sections of the library that contain every word of
    /// `query`, best match first, at most `limit`. Only words of three
    /// characters or more are searched for, and they match any part of a word.
    /// Each result is `{ document_id, document_title, display_order, title,
    /// excerpt: [{ text, matched }] }`.
    pub fn search(&self, query: String, limit: u32) -> Answer<JsValue> {
        to_js(&self.0.search(&query, limit).map_err(thrown)?)
    }

    /// Updates the details of a document.
    #[wasm_bindgen(js_name = updateDetails)]
    pub fn update_details(
        &mut self,
        id: f64,
        #[wasm_bindgen(unchecked_param_type = "Details")] details: JsValue,
    ) -> Answer<()> {
        let details: Details = from_js(details)?;
        self.0.update_details(id as i64, &details).map_err(thrown)
    }

    /// Deletes a document with its sections and images.
    #[wasm_bindgen(js_name = deleteDocument)]
    pub fn delete_document(&mut self, id: f64) -> Answer<()> {
        self.0.delete_document(id as i64).map_err(thrown)
    }

    /// Fetches pages into the library through `loader`, and returns the
    /// document's id. `request` is `{urls, replacing, details, source,
    /// follow_internal_links}`.
    pub fn fetch(&mut self, request: JsValue, loader: PageLoader, observer: FetchObserver) -> Answer<f64> {
        let request: FetchRequest = from_js(request)?;
        let source = request.source(loader);
        let id = followed(observer, |progress| {
            self.0.fetch(&source, request.fills(), &request.source, progress)
        })?;
        Ok(id as f64)
    }

    /// Stores a document fetched outside the library (via `readPages`,
    /// `readPagesAgain`, or another worker) using the same `{replacing,
    /// details, source}` request fields as `fetch`, and returns its document
    /// ID. Fails without storing if the document has no fetched pages.
    pub fn store(
        &mut self,
        #[wasm_bindgen(unchecked_param_type = "Document")] document: JsValue,
        request: JsValue,
    ) -> Answer<f64> {
        let document: Document = from_js(document)?;
        let request: FetchRequest = from_js(request)?;
        let id = self
            .0
            .store(&document, request.fills(), &request.source)
            .map_err(thrown)?;
        Ok(id as f64)
    }

    /// Returns a document with all its content and images (as
    /// `Uint8Array`s), in the form a plugin receives. Pass it to
    /// `readMissingOf`, or render it in a client.
    #[wasm_bindgen(unchecked_return_type = "Document")]
    pub fn document(&self, id: f64) -> Answer<JsValue> {
        document_of(&self.0.document(id as i64).map_err(thrown)?)
    }

    /// Stores the result of `readMissingOf` into document `id`, and returns
    /// the items that are still missing.
    #[wasm_bindgen(js_name = storeMissingRead, unchecked_return_type = "Document[\"missing\"]")]
    pub fn store_missing_read(
        &mut self,
        id: f64,
        #[wasm_bindgen(unchecked_param_type = "Document")] document: JsValue,
    ) -> Answer<JsValue> {
        let document: Document = from_js(document)?;
        self.0.store_missing_read(id as i64, &document).map_err(thrown)?;
        to_js(&document.missing)
    }

    /// Re-fetches a document from its stored origin through `loader`, replacing
    /// its sections and images in place while preserving its ID and metadata.
    /// Fails if the document has no recorded origin. Returns the document ID.
    pub fn refetch(&mut self, id: f64, loader: PageLoader, observer: FetchObserver) -> Answer<f64> {
        let kept = self.0.summary(id as i64).map_err(thrown)?.source;
        let source = Origin::of(&kept)
            .and_then(|origin| origin.source(Arc::new(Loader(loader))))
            .map_err(thrown)?;
        followed(observer, |progress| {
            self.0.fetch(&source, FetchInto::Replacing(id as i64), &kept, progress)
        })?;
        Ok(id)
    }

    /// Retries missing pages and images for document `id` through `loader`,
    /// storing each newly retrieved item at its original position, and returns
    /// any items still missing.
    #[wasm_bindgen(js_name = readMissing, unchecked_return_type = "Document[\"missing\"]")]
    pub fn read_missing(&mut self, id: f64, loader: PageLoader, observer: FetchObserver) -> Answer<JsValue> {
        let source = WebSource::new(vec![], Arc::new(Loader(loader)));
        to_js(&followed(observer, |progress| {
            self.0.read_missing(id as i64, &source, progress)
        })?)
    }

    /// Exports a document using `plugin` (`ReadKnitPlugin`) and its approved
    /// dependency `assets` (keyed by approval ID), returning `{filename, bytes}`.
    /// If the plugin writes a single top-level file, that file is returned
    /// directly under its chosen filename; otherwise all emitted files are
    /// zipped under a folder named after the document (`<title>.<id>.zip`).
    #[wasm_bindgen(js_name = exportPlugin)]
    pub fn export_plugin(
        &self,
        id: f64,
        #[wasm_bindgen(unchecked_param_type = "ReadKnitPlugin")] plugin: JsValue,
        assets: JsValue,
    ) -> Answer<JsValue> {
        export_of(&self.0.document(id as i64).map_err(thrown)?, plugin, assets)
    }

    /// Exports a document across multiple plugins into a single zip archive
    /// (`{filename, bytes}`). Each entry in `exports` is
    /// `{plugin, assets, folder}`: single-file plugins go directly inside
    /// `folder`, while multi-file plugins go into `<folder>/<plugin-id>/`.
    /// Setting `every` to `true` names the archive `<title>-all-formats.zip`.
    #[wasm_bindgen(js_name = exportPlugins)]
    pub fn export_plugins(&self, id: f64, exports: JsValue, every: bool) -> Answer<JsValue> {
        export_together_of(&self.0.document(id as i64).map_err(thrown)?, exports, every)
    }
}

/// Exports `document` through `plugin` with pre-downloaded `assets`.
fn export_of(document: &Document, plugin: JsValue, assets: JsValue) -> Answer<JsValue> {
    exported(rknit_core::export(document, &plugin_of(plugin)?, &assets_of(assets)?).map_err(thrown)?)
}

/// Exports `document` through all plugins in `exports` as a single zip archive.
fn export_together_of(document: &Document, exports: JsValue, every: bool) -> Answer<JsValue> {
    let mut plugins = vec![];
    for export in Array::from(&exports) {
        let folder = Reflect::get(&export, &"folder".into())?.as_string().ok_or_else(|| {
            thrown(Error::new(
                "Each plugin exported with others must specify a `folder` string",
            ))
        })?;
        let plugin = plugin_of(Reflect::get(&export, &"plugin".into())?)?;
        plugins.push((plugin, assets_of(Reflect::get(&export, &"assets".into())?)?, folder));
    }
    let exporting: Vec<Exporting> = plugins
        .iter()
        .map(|(plugin, assets, folder)| Exporting {
            plugin,
            capabilities: assets,
            folder,
        })
        .collect();
    exported(rknit_core::export_together(document, &exporting, every).map_err(thrown)?)
}

/// Exports a document that a client has (from `Library.document`, or from a
/// library stored elsewhere) in the format of `plugin`. It works like
/// `Library.exportPlugin` for a stored document, but needs no library.
#[wasm_bindgen(js_name = exportPluginOf)]
pub fn export_plugin_of(
    #[wasm_bindgen(unchecked_param_type = "Document")] document: JsValue,
    #[wasm_bindgen(unchecked_param_type = "ReadKnitPlugin")] plugin: JsValue,
    assets: JsValue,
) -> Answer<JsValue> {
    export_of(&from_js(document)?, plugin, assets)
}

/// Exports a document that a client has in the formats of several plugins.
/// It works like `Library.exportPlugins` for a stored document, but needs no
/// library.
#[wasm_bindgen(js_name = exportPluginsOf)]
pub fn export_plugins_of(
    #[wasm_bindgen(unchecked_param_type = "Document")] document: JsValue,
    exports: JsValue,
    every: bool,
) -> Answer<JsValue> {
    export_together_of(&from_js(document)?, exports, every)
}

/// Reads the pages that `request` names (`{urls, follow_internal_links}`,
/// the same as for `fetch`) through `loader`, without a library. Returns the
/// document, to pass to `Library.store`. The document's details come from
/// its first readable page.
#[wasm_bindgen(js_name = readPages, unchecked_return_type = "Document")]
pub fn read_pages(request: JsValue, loader: PageLoader, observer: FetchObserver) -> Answer<JsValue> {
    let request: FetchRequest = from_js(request)?;
    let source = request.source(loader);
    document_of(&followed(observer, |progress| source.read(progress))?)
}

/// Re-fetches a document's pages from its stored origin JSON (`source`)
/// through `loader` without opening a library. Pass the returned `Document`
/// to `Library.store` with `{ replacing: id, source }`.
#[wasm_bindgen(js_name = readPagesAgain, unchecked_return_type = "Document")]
pub fn read_pages_again(source: String, loader: PageLoader, observer: FetchObserver) -> Answer<JsValue> {
    let source = Origin::of(&source)
        .and_then(|origin| origin.source(Arc::new(Loader(loader))))
        .map_err(thrown)?;
    document_of(&followed(observer, |progress| source.read(progress))?)
}

/// Discovers the current page list (`[{url, title, sub_urls}]`) from a
/// document's stored origin JSON (`source`) without downloading the chapters,
/// so clients can check for newly published pages.
#[wasm_bindgen(js_name = pagesAgain)]
pub fn pages_again(source: String, loader: PageLoader) -> Answer<JsValue> {
    let pages = Origin::of(&source)
        .and_then(|origin| origin.pages(&Loader(loader)))
        .map_err(thrown)?;
    to_js(&pages)
}

/// Background-check variant of `pagesAgain` for watched sources. Respects the
/// site's `robots.txt` and throws without downloading further pages if the
/// listing page is disallowed.
#[wasm_bindgen(js_name = pagesUnasked)]
pub fn pages_unasked(source: String, loader: PageLoader) -> Answer<JsValue> {
    let pages = Origin::of(&source)
        .and_then(|origin| origin.pages_unasked(&Loader(loader)))
        .map_err(thrown)?;
    to_js(&pages)
}

/// Retries missing pages and images on a detached `Document` (from
/// `Library.document`) through `loader` and returns the updated `Document` to
/// pass to `Library.storeMissingRead`.
#[wasm_bindgen(js_name = readMissingOf, unchecked_return_type = "Document")]
pub fn read_missing_of(
    #[wasm_bindgen(unchecked_param_type = "Document")] document: JsValue,
    loader: PageLoader,
    observer: FetchObserver,
) -> Answer<JsValue> {
    let mut document: Document = from_js(document)?;
    let source = WebSource::new(vec![], Arc::new(Loader(loader)));
    followed(observer, |progress| source.read_missing(&mut document, progress))?;
    document_of(&document)
}

/// Returns the error code for an unsuccessful HTTP status, so that a loader
/// can report its failures the same way the engine does.
#[wasm_bindgen(js_name = errorCodeForHttpStatus, unchecked_return_type = "ErrorCode")]
pub fn error_code_for_http_status(status: u16) -> JsValue {
    code_name(ErrorCode::of_http_status(status))
}

/// Returns the tables of contents of a page, best first. With `search_site`,
/// also includes linked contents pages, feeds and the sitemap fetched through
/// `loader`.
#[wasm_bindgen(js_name = discoverToc)]
pub fn discover_toc(page_html: String, page_url: String, search_site: bool, loader: PageLoader) -> Answer<JsValue> {
    let found = if search_site {
        toc_discovery::discover_toc(&page_html, &page_url, &Loader(loader))
    } else {
        toc_discovery::toc_candidates_in_page(&page_html, &page_url)
    };
    to_js(&found)
}

/// Extracts deduplicated web page links from a user-selected HTML fragment
/// (`html`) on `page_url`, preserving the markup's nesting hierarchy.
#[wasm_bindgen(js_name = linksInHtml)]
pub fn links_in_html(html: String, page_url: String) -> Answer<JsValue> {
    to_js(&toc_discovery::links_in_html(&html, &page_url))
}

/// Validates plugin `metadata` against the contract and returns the normalized
/// `PluginMetadata`, or throws an Error explaining why it was rejected.
#[wasm_bindgen(js_name = checkPluginMetadata, unchecked_return_type = "PluginMetadata")]
pub fn check_plugin_metadata(
    #[wasm_bindgen(unchecked_param_type = "PluginMetadata")] metadata: JsValue,
) -> Answer<JsValue> {
    to_js(&checked(metadata)?)
}

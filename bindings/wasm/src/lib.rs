//! ReadKnit for JavaScript, as WebAssembly through wasm-bindgen. It is for a
//! browser what `rknit-ffi` is for Swift. The core's types cross the
//! boundary as plain JavaScript objects whose fields keep the engine's names
//! (`section_count`, `lang_code`), so no type is declared twice.
//!
//! Every call blocks until it completes, as the engine's downloads do. Run
//! the module in a dedicated worker whose `PageLoader` returns
//! synchronously: a worker can wait with `Atomics.wait` while the page that
//! started it loads a page. A retried download waits the same way, so the
//! worker needs `SharedArrayBuffer`, which is available to a cross-origin
//! isolated page or extension. In a browser, the downloads of a fetch run
//! one after the other.
//!
//! The library is in a file that only one worker can hold. A client that
//! keeps the library readable while a fetch downloads therefore reads in
//! another worker (`readPages`, `readPagesAgain`, `readMissingOf`, which
//! need no library) and passes the document to the library's worker to store
//! (`store`, `storeMissingRead`). `fetch`, `refetch` and `readMissing` do
//! both in one call.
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

/** The error that the engine throws, and the error that a `PageLoader`
 * throws: an `Error` whose message is the reason, with a `code`. A loader's
 * error may also set `status`, the HTTP status that the server returned, and
 * `retryAfter`, the number of seconds that the server's `Retry-After` header
 * requests. A read waits that long before it requests the site again. It
 * stops requesting a site that keeps returning 403 or 429. */
export interface ReadKnitError extends Error { code: ErrorCode; status?: number; retryAfter?: number }

/** Which of a site's requests to automated clients a read honors. */
export interface Courtesy {
  /** Honor the site's `robots.txt`, for pages that no one chose individually */
  robots: boolean;
  /** Honor the delay that the site requests, and its refusals */
  refusals: boolean;
}

/** Downloads what the engine reads. It runs in the page, so it has the
 * user's session, which the engine does not have. Both methods return
 * synchronously. */
export interface PageLoader {
  /** Returns the HTML of the page at `url`, once the page has loaded. */
  page(url: string): string;
  /** Returns the bytes of the file at `url`: an image that a page shows. */
  file(url: string): Uint8Array;
  /** Optional. Receives the URLs of the pages or files that a fetch is
   * about to request one at a time, so that the loader can start the
   * downloads concurrently. */
  willDownload?(urls: string[]): void;
  /** Optional. Notifies the loader that `site` (an origin) must not be
   * requested for `seconds`, as the site asked, or not again during this
   * read when `seconds` is omitted. A loader that starts downloads ahead
   * delays, or drops, the downloads for that site that it has not started. */
  hold?(site: string, seconds?: number): void;
  /** Optional, for a debug build: which of a site's requests the read
   * honors. When omitted, the read honors all of them. */
  courtesy?: Courtesy;
}

/** One download of a fetch: a page or an image. */
export interface Download {
  url: string;
  /** `text/html` for a page; the image's media type for an image */
  media_type: string;
}

/** Tracks a fetch as it runs. If a method throws, the fetch stops and fails
 * with the thrown value. */
export interface FetchObserver {
  didDownload(download: Download): void;
  /** Returns whether the fetch continues without the failed download. */
  didFail(download: Download, reason: string): boolean;
  willDownloadPages(count: number): void;
  willDownloadImages(count: number): void;
  /** Returns whether the observer accepts the document as read so far,
   * which the fetch offers now. An observer without this method receives no
   * document. */
  wantsReadSoFar?(): boolean;
  /** Receives the document as read so far, when `wantsReadSoFar` returned
   * `true`. The pages already read are in their positions. The pages not
   * read yet are empty sections, listed in `missing`. */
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

/** A document, as the library stores it and as a plugin receives it. */
export interface Document {
  details: Details;
  /** Identifies the document among others, for formats that include an identifier */
  identifier: string;
  date: { day: number; month: number; year: number };
  /** In reading order, nested */
  sections: Section[];
  /** The images that the content shows, referenced by `path` */
  assets: { path: string; mime_type: "PNG" | "JPEG" | "SVG" | "GIF" | "WEBP"; data: Uint8Array }[];
  /** The items that a read could not download, kept for a retry. Each is a
   * page or an image. A missing page's section is empty in its position, and
   * its `attribution.source` is the page's address */
  missing: { address: string; kind: "page" | "image"; reason: string }[];
  /** The sites of its pages that, when the pages were read, reserved them
   * from AI training or from text and data mining. Each entry names the file
   * that states the reservation (`robots.txt` or `tdmrep.json`) */
  reserved: { site: string; file: string }[];
}

export interface Section {
  title: string;
  attribution: Attribution;
  blocks: Block[];
  sections: Section[];
}

/** A renderer written outside ReadKnit. `metadata` is what the user sees of
 * the plugin. `render` synchronously writes `document` to `output`, using
 * the capabilities that the user approved. */
export interface ReadKnitPlugin {
  metadata: PluginMetadata;
  render(document: Document, capabilities: PluginCapabilities, output: PluginOutput): void;
}

/** A plugin's description of itself, and the dependencies that the user
 * must approve. */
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
  /** One of: this URL; a URL that the user enters, where the text describes
   * what the URL is for; or one of the URLs that the page at this URL lists,
   * chosen by the user */
  source: { url: string } | { user_selected_url: string } | { options_from_website: string };
}

/** Gives a plugin access to what the user approved. */
export interface PluginCapabilities {
  /** Returns the downloader of the asset that the user approved as
   * `approvalId`. Throws if no asset was approved under that id. */
  downloader(approvalId: string): { download(): Uint8Array };
}

/** The destination that a plugin writes to, at paths the plugin chooses:
 * one file, or many. */
export interface PluginOutput {
  write(path: string, data: string | Uint8Array): void;
  /** Writes a zip archive as the file at `path`. Each entry of `files` is
   * `[path in the archive, data]`, and the entries are archived in the given
   * order. */
  zip(path: string, files: [string, string | Uint8Array][]): void;
}

/** A block of content, with the names that links target: the block's `id`,
 * and the `anchors` at the position where the block starts. */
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

/// The page's loader, which the engine's downloads go through. WebAssembly
/// in a browser has one thread, so the loader is only ever called on the
/// thread that owns it. That is what the engine's `Send + Sync` bounds
/// require.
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

/// The page's observer of a fetch. Like `Loader`, it is called on the single
/// thread. The first value it throws is kept and stops the read.
struct Progress {
    observer: FetchObserver,
    threw: RefCell<Option<JsValue>>,
}

unsafe impl Send for Progress {}
unsafe impl Sync for Progress {}

impl Progress {
    /// Keeps the value the observer threw when it was notified of the read
    /// (`told`), unless it has thrown before.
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

/// Runs `read` while `observer` tracks it, and returns its result. An
/// observer that throws stops the read, which fails with the thrown value.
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

/// The pages to fetch, and the document to fetch them into.
#[derive(Deserialize)]
struct FetchRequest {
    /// The pages, nested the same way as the document's sections; empty for
    /// a request to store a document that was already read
    #[serde(default)]
    urls: Vec<UrlDesc>,
    /// The document that the pages replace: its sections and images are
    /// replaced and its details are kept. None for a new document.
    #[serde(default)]
    replacing: Option<i64>,
    /// The details of a new document, as the user provides them; used for a
    /// new document only
    #[serde(default)]
    details: Details,
    /// The origin of the pages, as JSON that the page writes and reads back
    /// to fetch them again the same way
    #[serde(default)]
    source: String,
    /// Whether to also fetch the pages of the same site that they link to,
    /// into an appendix
    #[serde(default)]
    follow_internal_links: bool,
}

impl FetchRequest {
    /// Returns the web source that reads the pages the request names,
    /// through `loader`.
    fn source(&self, loader: PageLoader) -> WebSource {
        WebSource {
            follow_internal_links: self.follow_internal_links,
            ..WebSource::new(self.urls.clone(), Arc::new(Loader(loader)))
        }
    }

    /// Returns the document that the request is stored into.
    fn fills(&self) -> FetchInto<'_> {
        match self.replacing {
            Some(id) => FetchInto::Replacing(id),
            None => FetchInto::NewDocument(&self.details),
        }
    }
}

type Answer<T> = std::result::Result<T, JsValue>;

/// A plugin provided by JavaScript (`ReadKnitPlugin`). It renders like a
/// native renderer: it receives the document, the capabilities that the user
/// approved, and an output. Its writes are applied to the output it renders
/// to after its `render` function returns.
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
        None => Err(thrown(Error::new("A plugin writes text or a Uint8Array"))),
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
        // The approved assets that the plugin receives, as the capabilities
        // provide them: each approved asset's bytes, or the error that
        // explains why there are none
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
                    .ok_or_else(|| thrown(Error::new("A file zipped is [path, data]")))?;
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
                "The plugin renders asynchronously; the engine waits for none",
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

/// Checks a plugin's metadata against the contract and returns it. The
/// metadata is read as JSON, which rejects a field that the contract does
/// not have.
fn checked(metadata: JsValue) -> Answer<PluginMetadata> {
    let text = js_sys::JSON::stringify(&metadata)?.as_string().unwrap_or_default();
    let metadata: PluginMetadata = serde_json::from_str(&text).map_err(|error| {
        thrown(Error::new(format!(
            "The plugin's metadata is not the contract's: {}",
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
            .map_err(|e| thrown(Error::new(format!("The browser's storage is not available: {}", e))))?;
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
    /// letters or more are searched for, and they match any part of a word.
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

    /// Stores a document that `readPages`, `readPagesAgain` or another
    /// worker read, as `request` specifies (`{replacing, details, source}`,
    /// the same as for `fetch`), and returns its id. A read that fetched
    /// none of its pages stores nothing and fails.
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

    /// Fetches a document again from the start through `loader`, the same
    /// way it was created, and replaces it in place. Its pages are
    /// discovered again as they are now:
    ///
    /// - the links that were given; or
    /// - the table of contents of the same kind, or the links in the parts
    ///   of the page that were picked, without the pages that were excluded
    ///   and with the new pages.
    ///
    /// Fails for a document that does not record where its pages came from.
    /// Returns the document's id.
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

    /// Reads the missing items of a document again through `loader`, and
    /// stores the items that arrived at their positions. Returns the items
    /// that are still missing.
    #[wasm_bindgen(js_name = readMissing, unchecked_return_type = "Document[\"missing\"]")]
    pub fn read_missing(&mut self, id: f64, loader: PageLoader, observer: FetchObserver) -> Answer<JsValue> {
        let source = WebSource::new(vec![], Arc::new(Loader(loader)));
        to_js(&followed(observer, |progress| {
            self.0.read_missing(id as i64, &source, progress)
        })?)
    }

    /// Exports a document in the format of `plugin` (a `ReadKnitPlugin`).
    /// `assets` are the assets downloaded for the dependencies the user
    /// approved, by approval id. Returns `{filename, bytes}`. If the plugin
    /// wrote a single file, the export is that file, under the name the
    /// plugin gave it. Otherwise the export is a zip of the files, in a
    /// folder named after the document. The zip is named after the document
    /// and the plugin's id.
    #[wasm_bindgen(js_name = exportPlugin)]
    pub fn export_plugin(
        &self,
        id: f64,
        #[wasm_bindgen(unchecked_param_type = "ReadKnitPlugin")] plugin: JsValue,
        assets: JsValue,
    ) -> Answer<JsValue> {
        export_of(&self.0.document(id as i64).map_err(thrown)?, plugin, assets)
    }

    /// Exports a document in the formats of several plugins, as one zip:
    /// `{filename, bytes}`. `exports` is `[{plugin, assets, folder}]`. Each
    /// entry is a plugin and its assets, the same as for `exportPlugin`, and
    /// the folder of the zip that its format goes in. A plugin's single file
    /// is in its folder, under the name the plugin gave it. The files of a
    /// plugin that wrote several are in a subfolder of that folder, named
    /// with the plugin's id. `every` indicates that the plugins are all the
    /// formats the client has, and the zip is named accordingly.
    #[wasm_bindgen(js_name = exportPlugins)]
    pub fn export_plugins(&self, id: f64, exports: JsValue, every: bool) -> Answer<JsValue> {
        export_together_of(&self.0.document(id as i64).map_err(thrown)?, exports, every)
    }
}

/// Exports `document` in the format of `plugin`, which receives `assets`.
fn export_of(document: &Document, plugin: JsValue, assets: JsValue) -> Answer<JsValue> {
    exported(rknit_core::export(document, &plugin_of(plugin)?, &assets_of(assets)?).map_err(thrown)?)
}

/// Exports `document` in the formats of the plugins in `exports`, as one zip.
fn export_together_of(document: &Document, exports: JsValue, every: bool) -> Answer<JsValue> {
    let mut plugins = vec![];
    for export in Array::from(&exports) {
        let folder = Reflect::get(&export, &"folder".into())?
            .as_string()
            .ok_or_else(|| thrown(Error::new("A plugin exported with others has the folder it is kept in")))?;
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
/// its first page.
#[wasm_bindgen(js_name = readPages, unchecked_return_type = "Document")]
pub fn read_pages(request: JsValue, loader: PageLoader, observer: FetchObserver) -> Answer<JsValue> {
    let request: FetchRequest = from_js(request)?;
    let source = request.source(loader);
    document_of(&followed(observer, |progress| source.read(progress))?)
}

/// Reads a document's pages again as they are now, through `loader`. The
/// pages are discovered from `source`, the JSON stored with the document, as
/// `refetch` does. Returns the document, to pass to `Library.store` as the
/// replacement for the document that `source` was stored with.
#[wasm_bindgen(js_name = readPagesAgain, unchecked_return_type = "Document")]
pub fn read_pages_again(source: String, loader: PageLoader, observer: FetchObserver) -> Answer<JsValue> {
    let source = Origin::of(&source)
        .and_then(|origin| origin.source(Arc::new(Loader(loader))))
        .map_err(thrown)?;
    document_of(&followed(observer, |progress| source.read(progress))?)
}

/// Returns the pages that a document would be fetched again from, as they
/// are now, without reading them. The pages are discovered from `source`,
/// the JSON stored with the document, through `loader`, as `readPagesAgain`
/// discovers them. The result is `[{url, title, sub_urls}]`, so that a
/// client can tell which pages are new.
#[wasm_bindgen(js_name = pagesAgain)]
pub fn pages_again(source: String, loader: PageLoader) -> Answer<JsValue> {
    let pages = Origin::of(&source)
        .and_then(|origin| origin.pages(&Loader(loader)))
        .map_err(thrown)?;
    to_js(&pages)
}

/// Returns the same pages as `pagesAgain`, for a check that the user did not
/// request (the check of a watched source). Unlike `pagesAgain`, it throws,
/// and downloads nothing more, when the site's `robots.txt` asks automated
/// clients not to fetch the page that lists them.
#[wasm_bindgen(js_name = pagesUnasked)]
pub fn pages_unasked(source: String, loader: PageLoader) -> Answer<JsValue> {
    let pages = Origin::of(&source)
        .and_then(|origin| origin.pages_unasked(&Loader(loader)))
        .map_err(thrown)?;
    to_js(&pages)
}

/// Reads the missing items of `document` (from `Library.document`) into it,
/// through `loader`. Returns the document as the read left it, to pass to
/// `Library.storeMissingRead`.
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
/// also includes the page's feeds and the site's sitemap, fetched through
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

/// Returns the links in `html`, a part of the page at `page_url` that the
/// user picked: the web pages they lead to, each listed once, nested the
/// same way as the markup.
#[wasm_bindgen(js_name = linksInHtml)]
pub fn links_in_html(html: String, page_url: String) -> Answer<JsValue> {
    to_js(&toc_discovery::links_in_html(&html, &page_url))
}

/// Returns a plugin's metadata (`PluginMetadata`) if a client can display it
/// and request its dependencies. Otherwise throws an error that states the
/// reason.
#[wasm_bindgen(js_name = checkPluginMetadata, unchecked_return_type = "PluginMetadata")]
pub fn check_plugin_metadata(
    #[wasm_bindgen(unchecked_param_type = "PluginMetadata")] metadata: JsValue,
) -> Answer<JsValue> {
    to_js(&checked(metadata)?)
}

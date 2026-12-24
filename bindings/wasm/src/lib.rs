#![cfg(target_arch = "wasm32")]

use js_sys::{Array, Function, Object, Reflect, Uint8Array};
use rknit_api::plugin::{AssetDownloader, CapabilitiesProvider, PluginMetadata, RendererPlugin, RendererPluginOutput};
use rknit_core::contract::{Download, Error, ErrorCode, ProgressTracker, Result, Source};
use rknit_core::ir::{Details, Document};
use rknit_core::web::toc_discovery;
use rknit_core::web::{Courtesy, Downloader, Origin, Retrying, UrlDesc, WebSource};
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
export type ErrorCode = "unspecified" | "content_not_found" | "transient";

export interface ReadKnitError extends Error { code: ErrorCode; status?: number; retryAfter?: number }

export interface Courtesy {
  robots: boolean;
  refusals: boolean;
}

export interface PageLoader {
  page(url: string, chapter: boolean): string | { text: string; url: string };
  file(url: string): Uint8Array;
  willDownload?(urls: string[]): void;
  hold?(site: string, seconds?: number): void;
  courtesy?: Courtesy;
}

export interface Download {
  url: string;
  media_type: string;
}

export interface FetchObserver {
  didDownload(download: Download): void;
  didFail(download: Download, reason: string): boolean;
  willDownloadPages(count: number): void;
  willDownloadImages(count: number): void;
  wantsReadSoFar?(): boolean;
  readSoFar?(document: Document): void;
}

export interface Details {
  title: string;
  author: string;
  publisher: string;
  description: string;
  lang_code: string;
}

export interface Attribution {
  source: string;
  author: string;
  site: string;
  published: string;
  description: string;
  language: string;
}

export interface Document {
  revision?: string;
  details: Details;
  identifier: string;
  date: { day: number; month: number; year: number };
  sections: Section[];
  assets: { path: string; mime_type: "PNG" | "JPEG" | "SVG" | "GIF" | "WEBP"; data: Uint8Array }[];
  missing: { address: string; kind: "page" | "image"; reason: string }[];
  reserved: { site: string; file: string }[];
}

export interface Section {
  title: string;
  attribution: Attribution;
  blocks: Block[];
  sections: Section[];
}

export interface ReadKnitPlugin {
  metadata: PluginMetadata;
  render(document: Document, capabilities: PluginCapabilities, output: PluginOutput): void;
}

export interface PluginMetadata {
  id: string;
  name: string;
  description: string;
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
  source: { url: string } | { user_selected_url: string } | { options_from_website: string };
}

export interface PluginCapabilities {
  downloader(approvalId: string): { download(): Uint8Array };
}

export interface PluginOutput {
  write(path: string, data: string | Uint8Array): void;
  zip(path: string, files: [string, string | Uint8Array][]): void;
}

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
  | { type: "math"; mathml: string; tex?: string; text: string; display: boolean };
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "PageLoader")]
    pub type PageLoader;

    #[wasm_bindgen(method, catch)]
    fn page(this: &PageLoader, url: &str, chapter: bool) -> std::result::Result<JsValue, JsValue>;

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
    fn will_download_pages(this: &FetchObserver, count: u32) -> std::result::Result<(), JsValue>;

    #[wasm_bindgen(method, catch, js_name = willDownloadImages)]
    fn will_download_images(this: &FetchObserver, count: u32) -> std::result::Result<(), JsValue>;

    #[wasm_bindgen(method, catch, js_name = wantsReadSoFar)]
    fn wants_read_so_far(this: &FetchObserver) -> std::result::Result<bool, JsValue>;

    #[wasm_bindgen(method, catch, js_name = readSoFar)]
    fn take_read_so_far(this: &FetchObserver, document: JsValue) -> std::result::Result<(), JsValue>;
}

fn code_name(code: ErrorCode) -> JsValue {
    serde_wasm_bindgen::to_value(&code).unwrap_or(JsValue::NULL)
}

fn thrown(error: Error) -> JsValue {
    let thrown = js_sys::Error::new(&error.cause);
    let _ = Reflect::set(&thrown, &"code".into(), &code_name(error.code));
    thrown.into()
}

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
            .filter(|number| number.is_finite() && *number >= 0.0)
    };
    let retry_after = number("retryAfter").map(|seconds| Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX));
    match number("status") {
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

fn with_bytes(value: &impl Serialize) -> std::result::Result<JsValue, JsValue> {
    let serializer = serde_wasm_bindgen::Serializer::new()
        .serialize_missing_as_null(true)
        .serialize_maps_as_objects(true);
    value
        .serialize(&serializer)
        .map_err(|e| thrown(Error::new(e.to_string())))
}

fn from_js<T: for<'a> Deserialize<'a>>(value: JsValue) -> std::result::Result<T, JsValue> {
    serde_wasm_bindgen::from_value(value).map_err(|e| thrown(Error::new(e.to_string())))
}

struct Loader(PageLoader);

unsafe impl Send for Loader {}
unsafe impl Sync for Loader {}

impl Loader {
    fn page(&self, url: &str, chapter: bool) -> Result<(String, String)> {
        #[derive(Deserialize)]
        struct Page {
            text: String,
            url: String,
        }

        let response = self.0.page(url, chapter).map_err(caught)?;
        if let Some(text) = response.as_string() {
            return Ok((text, url.to_string()));
        }
        let page: Page = serde_wasm_bindgen::from_value(response)
            .map_err(|error| Error::new(format!("Invalid page response for {url}: {error}")))?;
        Ok((page.text, page.url))
    }
}

impl Downloader for Loader {
    fn download_url_content_as_string(&self, url: &str) -> Result<String> {
        self.download_page(url).map(|(text, _)| text)
    }

    fn download_page(&self, url: &str) -> Result<(String, String)> {
        self.page(url, false)
    }

    fn download_chapter(&self, url: &str) -> Result<(String, String)> {
        self.page(url, true)
    }

    fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
        self.0.file(url).map_err(caught)
    }

    fn will_download(&self, urls: &[String]) {
        let _ = self.0.will_download(urls.to_vec());
    }

    fn courtesy(&self) -> Courtesy {
        serde_wasm_bindgen::from_value(self.0.courtesy()).unwrap_or_default()
    }

    fn hold(&self, site: &str, wait: Option<Duration>) {
        let _ = self.0.hold(site, wait.map(|wait| wait.as_secs_f64()));
    }
}

fn download_of(download: Download) -> JsValue {
    to_js(&download).unwrap_or(JsValue::NULL)
}

struct Progress {
    observer: FetchObserver,
    threw: RefCell<Option<JsValue>>,
}

unsafe impl Send for Progress {}
unsafe impl Sync for Progress {}

impl Progress {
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

    fn will_download_pages(&self, count: u32) {
        self.told(self.observer.will_download_pages(count));
    }

    fn will_download_images(&self, count: u32) {
        self.told(self.observer.will_download_images(count));
    }

    fn is_cancelled(&self) -> bool {
        self.threw.borrow().is_some()
    }

    fn read_so_far(&self, so_far: &dyn Fn() -> Document) {
        if self.observer.wants_read_so_far().unwrap_or(false) {
            if let Ok(document) = with_bytes(&so_far()) {
                let _ = self.observer.take_read_so_far(document);
            }
        }
    }
}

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

#[derive(Deserialize)]
struct FetchRequest {
    #[serde(default)]
    urls: Vec<UrlDesc>,
    #[serde(default)]
    replacing: Option<i64>,
    #[serde(default)]
    details: Details,
    #[serde(default)]
    source: String,
    #[serde(default)]
    follow_internal_links: bool,
}

impl FetchRequest {
    fn source(&self, loader: PageLoader) -> WebSource {
        WebSource {
            excluded: Origin::of(&self.source).unwrap_or_default().excluded,
            follow_internal_links: self.follow_internal_links,
            ..WebSource::new(self.urls.clone(), Arc::new(Loader(loader)))
        }
    }

    fn fills(&self) -> FetchInto<'_> {
        match self.replacing {
            Some(id) => FetchInto::Replacing(id),
            None => FetchInto::NewDocument(&self.details),
        }
    }
}

type Answer<T> = std::result::Result<T, JsValue>;

struct JsPlugin {
    metadata: PluginMetadata,
    plugin: JsValue,
}

enum Written {
    File(Vec<u8>),
    Zip(Vec<(String, Vec<u8>)>),
}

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
                &with_bytes(document).map_err(caught)?,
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

fn plugin_of(plugin: JsValue) -> Answer<JsPlugin> {
    Ok(JsPlugin {
        metadata: checked(Reflect::get(&plugin, &"metadata".into())?)?,
        plugin,
    })
}

fn exported(exported: Exported) -> Answer<JsValue> {
    let out = Object::new();
    Reflect::set(&out, &"filename".into(), &exported.filename.into())?;
    Reflect::set(&out, &"bytes".into(), &Uint8Array::from(exported.bytes.as_slice()))?;
    Ok(out.into())
}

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

#[wasm_bindgen]
pub struct Library(rknit_core::Library);

#[wasm_bindgen]
impl Library {
    pub async fn open(name: String) -> Answer<Library> {
        sahpool::install::<sqlite_wasm_rs::WasmOsCallback>(&OpfsSAHPoolCfg::default(), true)
            .await
            .map_err(|e| thrown(Error::new(format!("Browser OPFS storage is unavailable: {}", e))))?;
        Ok(Library(rknit_core::Library::open(&name).map_err(thrown)?))
    }

    #[wasm_bindgen(js_name = inMemory)]
    pub fn in_memory() -> Answer<Library> {
        Ok(Library(rknit_core::Library::open(":memory:").map_err(thrown)?))
    }

    pub fn documents(&self) -> Answer<JsValue> {
        to_js(&self.0.documents().map_err(thrown)?)
    }

    pub fn outline(&self, id: f64) -> Answer<JsValue> {
        to_js(&self.0.outline(id as i64).map_err(thrown)?)
    }

    pub fn search(&self, query: String, limit: u32) -> Answer<JsValue> {
        to_js(&self.0.search(&query, limit).map_err(thrown)?)
    }

    #[wasm_bindgen(js_name = updateDetails)]
    pub fn update_details(
        &mut self,
        id: f64,
        #[wasm_bindgen(unchecked_param_type = "Details")] details: JsValue,
    ) -> Answer<()> {
        let details: Details = from_js(details)?;
        self.0.update_details(id as i64, &details).map_err(thrown)
    }

    #[wasm_bindgen(js_name = deleteDocument)]
    pub fn delete_document(&mut self, id: f64) -> Answer<()> {
        self.0.delete_document(id as i64).map_err(thrown)
    }

    pub fn fetch(&mut self, request: JsValue, loader: PageLoader, observer: FetchObserver) -> Answer<f64> {
        let request: FetchRequest = from_js(request)?;
        let source = request.source(loader);
        let id = followed(observer, |progress| {
            self.0.fetch(&source, request.fills(), &request.source, progress)
        })?;
        Ok(id as f64)
    }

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

    #[wasm_bindgen(unchecked_return_type = "Section")]
    pub fn section(&self, id: f64, order: f64) -> Answer<JsValue> {
        if order < 1.0 || order > u32::MAX as f64 || order.fract() != 0.0 {
            return Err(thrown(Error::new("Invalid section number")));
        }
        to_js(&self.0.section(id as i64, order as u32).map_err(thrown)?)
    }

    #[wasm_bindgen(unchecked_return_type = "Document['assets'][number] | null")]
    pub fn asset(&self, id: f64, path: &str) -> Answer<JsValue> {
        with_bytes(&self.0.asset(id as i64, path).map_err(thrown)?)
    }

    #[wasm_bindgen(unchecked_return_type = "Document")]
    pub fn document(&self, id: f64) -> Answer<JsValue> {
        let (document, revision) = self.0.document_for_retry(id as i64).map_err(thrown)?;
        let value = with_bytes(&document)?;
        Reflect::set(&value, &"revision".into(), &revision.into())?;
        Ok(value)
    }

    #[wasm_bindgen(js_name = storeMissingRead, unchecked_return_type = "Document[\"missing\"]")]
    pub fn store_missing_read(
        &mut self,
        id: f64,
        #[wasm_bindgen(unchecked_param_type = "Document")] document: JsValue,
    ) -> Answer<JsValue> {
        let revision = Reflect::get(&document, &"revision".into())?
            .as_string()
            .ok_or_else(|| thrown(Error::new("Retry requires a document loaded from the library")))?;
        let document: Document = from_js(document)?;
        self.0
            .store_missing_read(id as i64, &document, &revision)
            .map_err(thrown)?;
        to_js(&document.missing)
    }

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

    #[wasm_bindgen(js_name = readMissing, unchecked_return_type = "Document[\"missing\"]")]
    pub fn read_missing(&mut self, id: f64, loader: PageLoader, observer: FetchObserver) -> Answer<JsValue> {
        let source = WebSource::new(vec![], Arc::new(Loader(loader)));
        to_js(&followed(observer, |progress| {
            self.0.read_missing(id as i64, &source, progress)
        })?)
    }

    #[wasm_bindgen(js_name = exportPlugin)]
    pub fn export_plugin(
        &self,
        id: f64,
        #[wasm_bindgen(unchecked_param_type = "ReadKnitPlugin")] plugin: JsValue,
        assets: JsValue,
    ) -> Answer<JsValue> {
        export_of(&self.0.document(id as i64).map_err(thrown)?, plugin, assets)
    }

    #[wasm_bindgen(js_name = exportPlugins)]
    pub fn export_plugins(&self, id: f64, exports: JsValue, every: bool) -> Answer<JsValue> {
        export_together_of(&self.0.document(id as i64).map_err(thrown)?, exports, every)
    }
}

fn export_of(document: &Document, plugin: JsValue, assets: JsValue) -> Answer<JsValue> {
    exported(rknit_core::export(document, &plugin_of(plugin)?, &assets_of(assets)?).map_err(thrown)?)
}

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

#[wasm_bindgen(js_name = exportPluginOf)]
pub fn export_plugin_of(
    #[wasm_bindgen(unchecked_param_type = "Document")] document: JsValue,
    #[wasm_bindgen(unchecked_param_type = "ReadKnitPlugin")] plugin: JsValue,
    assets: JsValue,
) -> Answer<JsValue> {
    export_of(&from_js(document)?, plugin, assets)
}

#[wasm_bindgen(js_name = exportPluginsOf)]
pub fn export_plugins_of(
    #[wasm_bindgen(unchecked_param_type = "Document")] document: JsValue,
    exports: JsValue,
    every: bool,
) -> Answer<JsValue> {
    export_together_of(&from_js(document)?, exports, every)
}

#[wasm_bindgen(js_name = readPages, unchecked_return_type = "Document")]
pub fn read_pages(request: JsValue, loader: PageLoader, observer: FetchObserver) -> Answer<JsValue> {
    let request: FetchRequest = from_js(request)?;
    let source = request.source(loader);
    with_bytes(&followed(observer, |progress| source.read(progress))?)
}

#[wasm_bindgen(js_name = readPagesAgain, unchecked_return_type = "Document")]
pub fn read_pages_again(source: String, loader: PageLoader, observer: FetchObserver) -> Answer<JsValue> {
    let source = Origin::of(&source)
        .and_then(|origin| origin.source(Arc::new(Loader(loader))))
        .map_err(thrown)?;
    with_bytes(&followed(observer, |progress| source.read(progress))?)
}

#[wasm_bindgen(js_name = pagesAgain)]
pub fn pages_again(source: String, loader: PageLoader) -> Answer<JsValue> {
    let pages = Origin::of(&source)
        .and_then(|origin| origin.pages(Retrying::for_discovery(Arc::new(Loader(loader))).as_ref()))
        .map_err(thrown)?;
    to_js(&pages)
}

#[wasm_bindgen(js_name = pagesUnasked)]
pub fn pages_unasked(source: String, loader: PageLoader) -> Answer<JsValue> {
    let pages = Origin::of(&source)
        .and_then(|origin| origin.pages_unasked(Retrying::for_discovery(Arc::new(Loader(loader))).as_ref()))
        .map_err(thrown)?;
    to_js(&pages)
}

#[wasm_bindgen(js_name = readMissingOf, unchecked_return_type = "Document")]
pub fn read_missing_of(
    #[wasm_bindgen(unchecked_param_type = "Document")] document: JsValue,
    loader: PageLoader,
    observer: FetchObserver,
) -> Answer<JsValue> {
    let revision = Reflect::get(&document, &"revision".into())?;
    let mut document: Document = from_js(document)?;
    let source = WebSource::new(vec![], Arc::new(Loader(loader)));
    followed(observer, |progress| source.read_missing(&mut document, progress))?;
    let value = with_bytes(&document)?;
    if !revision.is_undefined() {
        Reflect::set(&value, &"revision".into(), &revision)?;
    }
    Ok(value)
}

#[wasm_bindgen(js_name = errorCodeForHttpStatus, unchecked_return_type = "ErrorCode")]
pub fn error_code_for_http_status(status: u16) -> JsValue {
    code_name(ErrorCode::of_http_status(status))
}

fn candidates(
    page_html: &str,
    page_url: &str,
    search_site: bool,
    loader: PageLoader,
) -> Vec<toc_discovery::TocCandidate> {
    if search_site {
        toc_discovery::discover_toc(
            page_html,
            page_url,
            Retrying::for_discovery(Arc::new(Loader(loader))).as_ref(),
        )
    } else {
        toc_discovery::toc_candidates_in_page(page_html, page_url)
    }
}

#[wasm_bindgen(js_name = discoverToc)]
pub fn discover_toc(page_html: String, page_url: String, search_site: bool, loader: PageLoader) -> Answer<JsValue> {
    to_js(&candidates(&page_html, &page_url, search_site, loader))
}

#[wasm_bindgen(js_name = discoverPages)]
pub fn discover_pages(page_html: String, page_url: String, search_site: bool, loader: PageLoader) -> Answer<JsValue> {
    to_js(&toc_discovery::merged_pages(candidates(
        &page_html,
        &page_url,
        search_site,
        loader,
    )))
}

#[wasm_bindgen(js_name = linksInHtml)]
pub fn links_in_html(html: String, page_url: String) -> Answer<JsValue> {
    to_js(&toc_discovery::links_in_html(&html, &page_url))
}

#[wasm_bindgen(js_name = checkPluginMetadata, unchecked_return_type = "PluginMetadata")]
pub fn check_plugin_metadata(
    #[wasm_bindgen(unchecked_param_type = "PluginMetadata")] metadata: JsValue,
) -> Answer<JsValue> {
    to_js(&checked(metadata)?)
}

use rknit_api::plugin::RendererPlugin;
use rknit_core::contract;
use rknit_core::contract::{Disk, Error, ErrorCode, Output, ProgressTracker, Rendering, Result};
use rknit_core::ir::{Details, Missing, MissingKind, Reservation};
use rknit_core::web::toc_discovery::{self, TocCandidate, TocSource};
use rknit_core::web::{DefaultDownloader, Downloader, Origin, Retrying, UrlDesc, WebSource};
use rknit_core::{DocumentOutline, DocumentSummary, ExcerptPart, Exporting, FetchInto, OutlineSection, SearchHit};
use rknit_plugins::chunks::{
    chunk_document as build_chunks, load_spec_uncached, load_tokenizer, load_tokenizer_auto, resolve_tokenizer_spec,
    tokenizer_presets as core_tokenizer_presets, Chunk, ChunkConfig, ChunkImage, HeuristicTokenizer, Tokenizer,
    TokenizerCache, TokenizerFormat, TokenizerPreset,
};
use rknit_plugins::epub::{chapter_paths, cover_from_file, EpubPackage};
use rknit_plugins::{plugin_named, plugins, ExportGroupId, Settings};
use std::sync::Arc;

uniffi::setup_scaffolding!();

#[uniffi::remote(Record)]
pub struct Details {
    pub title: String,
    pub author: String,
    pub publisher: String,
    pub description: String,
    pub lang_code: String,
}

#[uniffi::remote(Enum)]
pub enum MissingKind {
    Page,
    Image,
}

#[uniffi::remote(Record)]
pub struct Missing {
    pub address: String,
    pub kind: MissingKind,
    pub reason: String,
}

#[uniffi::remote(Record)]
pub struct Reservation {
    pub site: String,
    pub file: String,
}

#[uniffi::remote(Record)]
pub struct DocumentSummary {
    pub id: i64,
    pub details: Details,
    pub section_count: u32,
    pub created_at: i64,
    pub source: String,
    pub missing: Vec<Missing>,
    pub reserved: Vec<Reservation>,
}

#[uniffi::remote(Enum)]
pub enum ErrorCode {
    Unspecified,
    ContentNotFound,
    Transient,
}

#[uniffi::remote(Record)]
pub struct OutlineSection {
    pub title: String,
    pub source_url: String,
    pub display_order: u32,
    pub sections: Vec<OutlineSection>,
}

#[uniffi::remote(Record)]
pub struct DocumentOutline {
    pub id: i64,
    pub details: Details,
    pub sections: Vec<OutlineSection>,
}

#[uniffi::remote(Record)]
pub struct SearchHit {
    pub document_id: i64,
    pub document_title: String,
    pub display_order: u32,
    pub title: String,
    pub excerpt: Vec<ExcerptPart>,
}

#[uniffi::remote(Record)]
pub struct ExcerptPart {
    pub text: String,
    pub matched: bool,
}

#[uniffi::remote(Record)]
pub struct Rendering {
    pub paths: Vec<String>,
}

#[uniffi::remote(Record)]
pub struct UrlDesc {
    pub url: String,
    pub title: String,
    pub sub_urls: Vec<UrlDesc>,
}

#[uniffi::remote(Enum)]
pub enum TocSource {
    Navigation,
    ArticleList,
    Feed,
    SitemapXml,
}

#[uniffi::remote(Record)]
pub struct TocCandidate {
    pub source: TocSource,
    pub label: String,
    pub url_count: u32,
    pub urls: Vec<UrlDesc>,
}

#[uniffi::remote(Enum)]
pub enum TokenizerFormat {
    Tiktoken,
    HuggingFaceJson,
}

#[uniffi::remote(Record)]
pub struct TokenizerPreset {
    pub id: String,
    pub label: String,
    pub models: Vec<String>,
    pub format: Option<TokenizerFormat>,
    pub download_url: String,
    pub size_bytes: u64,
}

#[uniffi::remote(Record)]
pub struct ChunkImage {
    pub src: String,
    pub alt: String,
}

#[uniffi::remote(Enum)]
pub enum ExportGroupId {
    Reading,
    Embedding,
    Pkb,
    CloudDocs,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ExportFormatInfo {
    pub id: String,
    pub group: ExportGroupId,
    pub group_label: String,
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct BundleExportOptions {
    pub formats: Vec<String>,
    pub epub_css: String,
    pub epub_cover_file: Option<String>,
    pub chunk_options: Option<ChunkOptions>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BundleExportResult {
    pub filename: String,
    pub formats: Vec<String>,
    pub output_path: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ChunkOptions {
    pub max_tokens: u32,
    pub overlap_tokens: u32,
    pub prepend_heading_path: bool,
    pub include_image_alt: bool,
}

impl From<ChunkOptions> for ChunkConfig {
    fn from(options: ChunkOptions) -> ChunkConfig {
        ChunkConfig {
            max_tokens: options.max_tokens as usize,
            overlap_tokens: options.overlap_tokens as usize,
            prepend_heading_path: options.prepend_heading_path,
            include_image_alt: options.include_image_alt,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ChunkRecord {
    pub chunk_id: String,
    pub chunk_index: u32,
    pub section_chunk_index: u32,
    pub display_order: u32,
    pub book_title: String,
    pub book_author: String,
    pub section_title: String,
    pub by_line: String,
    pub published: String,
    pub lang: String,
    pub source_url: String,
    pub citation_url: String,
    pub anchor: Option<String>,
    pub heading_path: Vec<String>,
    pub content_hash: String,
    pub tokenizer: String,
    pub token_count: u32,
    pub text_token_count: u32,
    pub markdown: String,
    pub text: String,
    pub images: Vec<ChunkImage>,
}

impl From<Chunk> for ChunkRecord {
    fn from(c: Chunk) -> ChunkRecord {
        ChunkRecord {
            chunk_id: c.chunk_id,
            chunk_index: c.chunk_index as u32,
            section_chunk_index: c.section_chunk_index as u32,
            display_order: c.display_order,
            book_title: c.book_title,
            book_author: c.book_author,
            section_title: c.section_title,
            by_line: c.by_line,
            published: c.published,
            lang: c.lang,
            source_url: c.source_url,
            citation_url: c.citation_url,
            anchor: c.anchor,
            heading_path: c.heading_path,
            content_hash: c.content_hash,
            tokenizer: c.tokenizer,
            token_count: c.token_count as u32,
            text_token_count: c.text_token_count as u32,
            markdown: c.markdown,
            text: c.text,
            images: c.images,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait TokenCounter: Send + Sync {
    fn name(&self) -> String;
    fn count(&self, text: String) -> u32;
}

struct ForeignTokenizer {
    label: String,
    counter: Arc<dyn TokenCounter>,
}

impl Tokenizer for ForeignTokenizer {
    fn name(&self) -> &str {
        &self.label
    }

    fn count(&self, text: &str) -> usize {
        self.counter.count(text.to_string()) as usize
    }
}

#[derive(uniffi::Object)]
pub struct RuntimeTokenizer(Box<dyn Tokenizer>);

#[uniffi::export]
impl RuntimeTokenizer {
    #[uniffi::constructor]
    pub fn heuristic() -> Arc<RuntimeTokenizer> {
        Arc::new(RuntimeTokenizer(Box::new(HeuristicTokenizer)))
    }

    #[uniffi::constructor]
    pub fn from_bytes(name: String, format: TokenizerFormat, bytes: Vec<u8>) -> Answer<Arc<RuntimeTokenizer>> {
        Ok(Arc::new(RuntimeTokenizer(load_tokenizer(name, format, &bytes)?)))
    }

    #[uniffi::constructor]
    pub fn from_auto_bytes(name: String, bytes: Vec<u8>) -> Answer<Arc<RuntimeTokenizer>> {
        Ok(Arc::new(RuntimeTokenizer(load_tokenizer_auto(name, &bytes)?)))
    }

    #[uniffi::constructor]
    pub fn from_counter(counter: Arc<dyn TokenCounter>) -> Arc<RuntimeTokenizer> {
        let label = counter.name();
        Arc::new(RuntimeTokenizer(Box::new(ForeignTokenizer { label, counter })))
    }

    pub fn name(&self) -> String {
        self.0.name().to_string()
    }

    pub fn count(&self, text: String) -> u32 {
        self.0.count(&text) as u32
    }
}

#[derive(Debug, uniffi::Error)]
pub enum ReadKnitError {
    Failed {
        reason: String,
        code: ErrorCode,
    },
    Http {
        reason: String,
        status: u16,
        retry_after: Option<String>,
    },
}

impl std::fmt::Display for ReadKnitError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (ReadKnitError::Failed { reason, .. } | ReadKnitError::Http { reason, .. }) = self;
        write!(f, "{}", reason)
    }
}

impl From<Error> for ReadKnitError {
    fn from(error: Error) -> ReadKnitError {
        ReadKnitError::Failed {
            reason: error.cause,
            code: error.code,
        }
    }
}

impl From<ReadKnitError> for Error {
    fn from(error: ReadKnitError) -> Error {
        match error {
            ReadKnitError::Failed { reason, code } => Error::with_details(reason, code),
            ReadKnitError::Http {
                reason,
                status,
                retry_after,
            } => Error::of_http_status(
                reason,
                status,
                retry_after.as_deref().and_then(rknit_core::web::retry_after),
            ),
        }
    }
}

impl From<uniffi::UnexpectedUniFFICallbackError> for ReadKnitError {
    fn from(error: uniffi::UnexpectedUniFFICallbackError) -> ReadKnitError {
        ReadKnitError::Failed {
            reason: error.reason,
            code: ErrorCode::Unspecified,
        }
    }
}

#[uniffi::export]
pub fn error_code_for_http_status(status: u16) -> ErrorCode {
    ErrorCode::of_http_status(status)
}

#[derive(uniffi::Record)]
pub struct PageResponse {
    pub text: String,
    pub url: String,
}

#[uniffi::export(with_foreign)]
pub trait PageLoader: Send + Sync {
    fn page(&self, url: String) -> std::result::Result<String, ReadKnitError>;
    fn page_response(&self, url: String) -> std::result::Result<PageResponse, ReadKnitError>;
    fn file(&self, url: String) -> std::result::Result<Vec<u8>, ReadKnitError>;
}

struct Loader(Arc<dyn PageLoader>);

impl Downloader for Loader {
    fn download_url_content_as_string(&self, url: &str) -> Result<String> {
        Ok(self.0.page(url.to_string())?)
    }

    fn download_page(&self, url: &str) -> Result<(String, String)> {
        let response = self.0.page_response(url.to_string())?;
        Ok((response.text, response.url))
    }

    fn download_chapter(&self, url: &str) -> Result<(String, String)> {
        self.download_page(url)
    }

    fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
        Ok(self.0.file(url.to_string())?)
    }
}

fn downloader(loader: Option<Arc<dyn PageLoader>>) -> Arc<dyn Downloader> {
    match loader {
        Some(loader) => Arc::new(Loader(loader)),
        None => Arc::new(DefaultDownloader {}),
    }
}

// Only the saved contents page needs the supplied session during discovery.
// Other pages and files use the same downloader as the subsequent fetch.
struct PageThrough<'a> {
    address: &'a str,
    page: Loader,
    rest: &'a dyn Downloader,
}

impl PageThrough<'_> {
    fn for_url(&self, url: &str) -> &dyn Downloader {
        if url == self.address {
            &self.page
        } else {
            self.rest
        }
    }
}

impl Downloader for PageThrough<'_> {
    fn download_page(&self, url: &str) -> Result<(String, String)> {
        self.for_url(url).download_page(url)
    }

    fn download_url_content_as_string(&self, url: &str) -> Result<String> {
        self.for_url(url).download_url_content_as_string(url)
    }

    fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
        self.rest.download_url_content(url)
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Download {
    pub url: String,
    pub media_type: String,
}

#[uniffi::export(with_foreign)]
pub trait FetchObserver: Send + Sync {
    fn did_download(&self, download: Download);
    fn did_fail(&self, download: Download, reason: String) -> bool;
    fn will_download_pages(&self, count: u32);
    fn will_download_images(&self, count: u32);
    fn is_cancelled(&self) -> bool;
}

struct Progress(Arc<dyn FetchObserver>);

impl From<contract::Download<'_>> for Download {
    fn from(download: contract::Download) -> Download {
        Download {
            url: download.url.to_string(),
            media_type: download.media_type.to_string(),
        }
    }
}

impl ProgressTracker for Progress {
    fn takes_snapshots(&self) -> bool {
        false
    }

    fn did_download(&self, download: contract::Download) {
        self.0.did_download(download.into());
    }

    fn did_fail(&self, download: contract::Download, error: Error) -> Result<()> {
        if self.0.did_fail(download.into(), error.cause.clone()) {
            Ok(())
        } else {
            Err(error)
        }
    }

    fn will_download_pages(&self, count: u32) {
        self.0.will_download_pages(count);
    }

    fn will_download_images(&self, count: u32) {
        self.0.will_download_images(count);
    }

    fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FetchRequest {
    pub urls: Vec<UrlDesc>,
    pub replacing: Option<i64>,
    pub details: Details,
    pub source: String,
    pub follow_internal_links: bool,
    pub jobs: u32,
}

#[derive(uniffi::Object)]
pub struct Library {
    path: String,
}

impl Library {
    fn open(&self) -> Result<rknit_core::Library> {
        rknit_core::Library::open(&self.path)
    }

    fn export_file(&self, id: i64, format: &str, settings: Settings, file: String) -> Answer<Rendering> {
        let document = self.open()?.document(id)?;
        let plugins = plugins(settings);
        let mut output = Disk::at(file);
        output.write(
            "",
            &rknit_core::export(&document, registered(&plugins, format)?, &())?.bytes,
        )?;
        Ok(Rendering::at(&output))
    }

    fn export_folder(&self, id: i64, format: &str, folder: String) -> Answer<Rendering> {
        let document = self.open()?.document(id)?;
        let plugins = plugins(Settings::default());
        Ok(registered(&plugins, format)?.render(&document, &(), &mut Disk::at(folder))?)
    }
}

type Answer<T> = std::result::Result<T, ReadKnitError>;

#[uniffi::export]
impl Library {
    #[uniffi::constructor]
    pub fn new(path: String) -> Arc<Library> {
        Arc::new(Library { path })
    }

    pub fn documents(&self) -> Answer<Vec<DocumentSummary>> {
        Ok(self.open()?.documents()?)
    }

    pub fn outline(&self, id: i64) -> Answer<DocumentOutline> {
        Ok(self.open()?.outline(id)?)
    }

    pub fn search(&self, query: String, limit: u32) -> Answer<Vec<SearchHit>> {
        Ok(self.open()?.search(&query, limit)?)
    }

    pub fn update_details(&self, id: i64, details: Details) -> Answer<()> {
        Ok(self.open()?.update_details(id, &details)?)
    }

    pub fn delete_document(&self, id: i64) -> Answer<()> {
        Ok(self.open()?.delete_document(id)?)
    }

    pub fn fetch(
        &self,
        request: FetchRequest,
        loader: Option<Arc<dyn PageLoader>>,
        observer: Arc<dyn FetchObserver>,
    ) -> Answer<i64> {
        let source = WebSource {
            excluded: Origin::of(&request.source).unwrap_or_default().excluded,
            follow_internal_links: request.follow_internal_links,
            jobs: request.jobs.max(1) as usize,
            ..WebSource::new(request.urls, downloader(loader))
        };
        let into = match request.replacing {
            Some(id) => FetchInto::Replacing(id),
            None => FetchInto::NewDocument(&request.details),
        };
        let progress: Arc<dyn ProgressTracker> = Arc::new(Progress(observer));
        Ok(self.open()?.fetch(&source, into, &request.source, &progress)?)
    }

    pub fn refetch(
        &self,
        id: i64,
        page: Arc<dyn PageLoader>,
        loader: Option<Arc<dyn PageLoader>>,
        jobs: u32,
        observer: Arc<dyn FetchObserver>,
    ) -> Answer<i64> {
        let mut library = self.open()?;
        let kept = library.summary(id)?.source;
        let origin = Origin::of(&kept)?;
        let downloader = Retrying::for_discovery(downloader(loader));
        let pages = origin.pages(&PageThrough {
            address: &origin.address,
            page: Loader(page),
            rest: downloader.as_ref(),
        })?;
        let source = WebSource {
            jobs: jobs.max(1) as usize,
            ..origin.source_of(&pages, downloader)
        };
        let progress: Arc<dyn ProgressTracker> = Arc::new(Progress(observer));
        Ok(library.fetch(&source, FetchInto::Replacing(id), &kept, &progress)?)
    }

    pub fn read_missing(
        &self,
        id: i64,
        loader: Option<Arc<dyn PageLoader>>,
        observer: Arc<dyn FetchObserver>,
    ) -> Answer<Vec<Missing>> {
        let progress: Arc<dyn ProgressTracker> = Arc::new(Progress(observer));
        Ok(self
            .open()?
            .read_missing(id, &WebSource::new(vec![], downloader(loader)), &progress)?)
    }

    pub fn lay_out_preview(&self, id: i64, css: String, folder: String) -> Answer<Vec<String>> {
        let document = self.open()?.document(id)?;
        let package = EpubPackage { css, cover: None };
        package.lay_out(&document, &mut Disk::at(folder))?;
        Ok(chapter_paths(&document))
    }

    pub fn export_epub(&self, id: i64, cover_image_file: String, css: String, file: String) -> Answer<Rendering> {
        let settings = Settings {
            css,
            cover: Some(cover_from_file(&cover_image_file)?),
            ..Settings::default()
        };
        self.export_file(id, "epub", settings, file)
    }

    pub fn export_markdown(&self, id: i64, folder: String) -> Answer<Rendering> {
        self.export_folder(id, "markdown", folder)
    }

    pub fn export_jsonl(&self, id: i64, file: String) -> Answer<Rendering> {
        self.export_file(id, "jsonl", Settings::default(), file)
    }

    pub fn export_html(&self, id: i64, file: String) -> Answer<Rendering> {
        self.export_file(id, "html", Settings::default(), file)
    }

    pub fn export_obsidian(&self, id: i64, folder: String) -> Answer<Rendering> {
        self.export_folder(id, "obsidian", folder)
    }

    pub fn export_textpack(&self, id: i64, file: String) -> Answer<Rendering> {
        self.export_file(id, "textpack", Settings::default(), file)
    }

    pub fn export_logseq(&self, id: i64, folder: String) -> Answer<Rendering> {
        self.export_folder(id, "logseq", folder)
    }

    pub fn export_roam(&self, id: i64, file: String) -> Answer<Rendering> {
        self.export_file(id, "roam", Settings::default(), file)
    }

    pub fn export_notion(&self, id: i64, file: String) -> Answer<Rendering> {
        self.export_file(id, "notion", Settings::default(), file)
    }

    pub fn export_bundle(
        &self,
        id: i64,
        output_file: String,
        options: BundleExportOptions,
        tokenizer: Option<Arc<RuntimeTokenizer>>,
    ) -> Answer<BundleExportResult> {
        let document = self.open()?.document(id)?;
        let cover = match options.epub_cover_file {
            Some(path) if !path.is_empty() => Some(cover_from_file(&path)?),
            _ => None,
        };
        let plugins = plugins(Settings {
            css: options.epub_css,
            cover,
            chunks: options.chunk_options.map(ChunkConfig::from).unwrap_or_default(),
            tokenizer: counting_with(&tokenizer),
        });
        for format in &options.formats {
            registered(&plugins, format)?;
        }
        let chosen: Vec<_> = plugins
            .iter()
            .map(|(group, plugin)| {
                (
                    plugin.metadata().id,
                    Exporting {
                        plugin: plugin.as_ref(),
                        capabilities: &(),
                        folder: group.folder_name(),
                    },
                )
            })
            .filter(|(format, _)| options.formats.contains(format))
            .collect();
        let (formats, exporting): (Vec<String>, Vec<Exporting>) = chosen.into_iter().unzip();
        let exported = match &exporting[..] {
            [] => return Err(Error::new("Select at least one export format").into()),
            [one] => rknit_core::export(&document, one.plugin, one.capabilities)?,
            several => rknit_core::export_together(&document, several, several.len() == plugins.len())?,
        };
        let mut disk = Disk::at(&output_file);
        disk.write("", &exported.bytes)?;
        Ok(BundleExportResult {
            filename: exported.filename,
            formats,
            output_path: disk.location(),
        })
    }

    pub fn cached_tokenizer_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = TokenizerCache::beside_library(&self.path)
            .map(|cache| cache.cached_preset_ids().into_iter().collect())
            .unwrap_or_else(|| vec!["heuristic".to_string()]);
        ids.sort();
        ids
    }

    pub fn load_tokenizer(&self, spec: String, loader: Option<Arc<dyn PageLoader>>) -> Answer<Arc<RuntimeTokenizer>> {
        let dl = downloader(loader);
        let tok = match TokenizerCache::beside_library(&self.path) {
            Some(cache) => cache.load_or_download(&spec, |url| dl.download_url_content(url))?.0,
            None => load_spec_uncached(&spec, |url| dl.download_url_content(url))?,
        };
        Ok(Arc::new(RuntimeTokenizer(tok)))
    }

    pub fn export_chunks(
        &self,
        id: i64,
        file: String,
        options: ChunkOptions,
        tokenizer: Option<Arc<RuntimeTokenizer>>,
    ) -> Answer<Rendering> {
        let settings = Settings {
            chunks: options.into(),
            tokenizer: counting_with(&tokenizer),
            ..Settings::default()
        };
        self.export_file(id, "chunks", settings, file)
    }

    pub fn chunk_document(
        &self,
        id: i64,
        options: ChunkOptions,
        tokenizer: Option<Arc<RuntimeTokenizer>>,
    ) -> Answer<Vec<ChunkRecord>> {
        let doc = self.open()?.document(id)?;
        let chunks = build_chunks(&doc, &options.into(), counting_with(&tokenizer))?;
        Ok(chunks.into_iter().map(ChunkRecord::from).collect())
    }
}

fn registered<'p, 'a>(
    plugins: &'p [(ExportGroupId, Box<dyn RendererPlugin + 'a>)],
    format: &str,
) -> Result<&'p (dyn RendererPlugin + 'a)> {
    plugin_named(plugins, format).ok_or_else(|| Error::new(format!("Unsupported export format: {:?}", format)))
}

fn counting_with(tokenizer: &Option<Arc<RuntimeTokenizer>>) -> &dyn Tokenizer {
    match tokenizer {
        Some(loaded) => loaded.0.as_ref(),
        None => &HeuristicTokenizer,
    }
}

#[uniffi::export]
pub fn discover_toc(
    page_html: String,
    page_url: String,
    search_site: bool,
    loader: Option<Arc<dyn PageLoader>>,
) -> Vec<TocCandidate> {
    if search_site {
        toc_discovery::discover_toc(
            &page_html,
            &page_url,
            Retrying::for_discovery(downloader(loader)).as_ref(),
        )
    } else {
        toc_discovery::toc_candidates_in_page(&page_html, &page_url)
    }
}

#[uniffi::export]
pub fn links_in_html(html: String, page_url: String) -> Vec<UrlDesc> {
    toc_discovery::links_in_html(&html, &page_url)
}

#[uniffi::export]
pub fn export_catalog() -> Vec<ExportFormatInfo> {
    plugins(Settings::default())
        .into_iter()
        .map(|(group, plugin)| {
            let metadata = plugin.metadata();
            ExportFormatInfo {
                id: metadata.id,
                group,
                group_label: group.label().to_string(),
                label: metadata.name,
                description: metadata.description,
            }
        })
        .collect()
}

#[uniffi::export]
pub fn tokenizer_presets() -> Vec<TokenizerPreset> {
    core_tokenizer_presets()
}

#[uniffi::export]
pub fn default_chunk_options() -> ChunkOptions {
    let d = ChunkConfig::default();
    ChunkOptions {
        max_tokens: d.max_tokens as u32,
        overlap_tokens: d.overlap_tokens as u32,
        prepend_heading_path: d.prepend_heading_path,
        include_image_alt: d.include_image_alt,
    }
}

#[uniffi::export]
pub fn tokenizer_download_url(spec: String) -> Answer<String> {
    Ok(match resolve_tokenizer_spec(&spec)? {
        rknit_plugins::chunks::ResolvedTokenizer::Remote { url, .. } => url,
        _ => String::new(),
    })
}

#[cfg(test)]
mod tests;

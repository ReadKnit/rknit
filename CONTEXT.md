# How ReadKnit works

## What the engine is

ReadKnit reads content into a common **intermediate representation (IR)** and renders the IR for the user. Its crates form one workspace, this repository, with one folder for each part: `core/` (`api`, `core`), `sources/`, `plugins/`, `bindings/` (`ffi`, `wasm`) and `rknit/`. The crates define the boundaries:

| Crate | Depends on | Contains |
|---|---|---|
| `rknit-api` (`core/api`) | no ReadKnit crate | The interfaces the other parts are written against, in three modules. `ir` is the IR: plain storable data with no behavior. `contract` is how the core reaches its parts: the `Source` trait, a renderer's `Output`, progress, errors, and the helpers a source and a renderer use to read a document (`sections_in_order`, `missing_page`, `plain_text`, `Links`). `plugin` is the plugin contract: `PluginMetadata`, `RendererPlugin`, and the values a plugin receives. |
| `rknit-sources` (`sources`) | api | The sources that read input into the IR, one module per source. `web` is the web source. |
| `rknit-core` (`core/core`) | api, sources | The library and the coordinator. It reaches a source and a renderer only through their traits and names no export format. It re-exports the IR, the contract and the web source. |
| `rknit-plugins` (`plugins`) | api | ReadKnit's built-in formats. Each format is a plugin, and each kind has a module: `html` (IR → XHTML, and the single-file `StandaloneHtml` for Google Docs and Confluence), `epub` (the EPUB plugin and the package layout), `markdown`, `jsonl`, `chunks` (the embedding chunks and the tokenizers loaded at runtime) and `pkb` (`ObsidianVault`, `TextPack`, `LogseqPages`, `RoamJson`, `NotionZip`). The crate root lists them for a Rust client to register: `plugins(settings)` returns the ten plugins in their groups, configured with the settings the client supplies. |
| `rknit` (`rknit`) | core, plugins | The program: the command line, the MCP server (`mcp`), and the native messaging host that a browser runs for its extension, with its installer (`browser`). |
| `rknit-ffi` (`bindings/ffi`) | core, plugins | The engine for Swift, through UniFFI: the `Library` object, the discovery functions, and the traits the app implements. |
| `rknit-wasm` (`bindings/wasm`) | core, api | The same for JavaScript, as WebAssembly through wasm-bindgen. The Chrome extension ([chrome-extension](https://github.com/ReadKnit/chrome-extension)) runs it. |

A source and a plugin depend only on `rknit-api`, so neither can reach the library. The core depends on no plugin. The renderer tests read their fixtures as pages, and the web source's tests write what they read as XHTML. For that reason `rknit-plugins` and `rknit-sources` list each other as a dev-dependency; their libraries do not depend on each other. Tests locate the fixtures through the `READKNIT_FIXTURES` environment variable, which `.cargo/config.toml` sets to the `fixtures` folder for every crate.

- **The IR**: the content representation that every other crate uses. It contains no HTML but renders to it. Every part records its source, so output generated from it can be attributed.
- **Sources**: the components that read an input into the IR, each behind the `Source` trait. The web source (`web` in `rknit-sources`) is the first. It downloads pages through the caller's `Downloader` (the app's web view, with the user's session), extracts the readable part, reads it into the IR, and downloads the images into the document's assets.
- **Renderers**: the components that write the IR out. Each renderer is a plugin (`RendererPlugin`, in the `plugin` module of `rknit-api`) that a client registers, in whatever language it is written.
  - ReadKnit's ten built-in renderers are `rknit-plugins`, written in Rust. Each has metadata: the id, name and description that a client lists it by. A browser client ships the same ten as scripts.
  - A plugin writes to an `Output`: `Disk` (a folder of files) or `Memory` (the files by path). A single-file format names its file after the book (`safe_export_stem`).
  - The EPUB layout (`EpubPackage::lay_out`) is also what a preview shows.
  - Every renderer that writes one file per section rewrites the links between sections to point at its own files, including the anchor.
- **The core**: the library and the coordinator.
  - The library is a SQLite file that stores documents as the IR.
  - `Library::fetch` reads a `Source` into the library, either as a new document or replacing an existing one.
  - An export is the output that a client's plugins write for a stored document, returned as the file the client saves (`rknit_core::export`, `export_together`).
  - Progress goes to the caller's `ProgressTracker` as the source reports it.
- **Clients**: the programs through which a person or another program uses the engine. They are the command line and the MCP server in this repository, the Mac app ([swiftui](https://github.com/ReadKnit/swiftui), through [swift](https://github.com/ReadKnit/swift)), the Chrome extension ([chrome-extension](https://github.com/ReadKnit/chrome-extension)), and any future client. A client talks only to the core and does not reimplement anything the engine does (see *What a client does*).

## Technical Overview (Components + Responsibilities)

### What a client does

A client needs only the core's public API (`rknit-core`, which re-exports `ir`, `contract` and `web`) and, to export, the plugins it registers (`rknit-plugins` for the built-in ones). A Rust client uses them directly. A client in another language uses a binding (`rknit-ffi`, `rknit-wasm`) that only converts types. A client supplies exactly three things:

- **How pages are downloaded**: a `web::Downloader`. `DefaultDownloader` uses plain HTTP without a session. An app with a web view or the user's cookies implements `download_url_content_as_string` (a page) and `download_url_content` (a file) and keeps the default implementations of the other methods.
- **How a read is tracked**: a `contract::ProgressTracker`.
  - The tracker is notified of each `Download` (`url`, and `media_type`: `text/html` for a page).
  - Before each batch of a read starts, the tracker receives the number of pages and images in that batch. The counts add up to everything the read downloads, so a client does not count anything itself.
  - At each failure, the tracker decides whether the read continues (`did_fail` returns `Ok`) or stops (`Err`).
  - Before each download starts, and before the result of the read is stored, the read asks the tracker whether the user has cancelled it (`is_cancelled`, which returns false by default). A cancelled read starts no further download, finishes the downloads in progress, fails with `Error::cancelled()` and stores nothing.
  - `NullTracker` tracks nothing and stops at the first failure.
  - `contract::Following` is the tracker for a client that shows the progress of a read. It keeps the read's `Progress`: the pages and images done out of the totals announced, and every `Failure` with its cause and code. It calls the client's closure each time a download finishes. It continues past each failure, or stops at the first one in strict mode.
  - A read that is stopped stores nothing, whether a page or an image failed. A read that continues never fails because of something it could not download.
  - A tracker can also receive the document as read so far (`read_so_far`; the default implementation ignores it). The web source offers it as the requested pages arrive, starting once the first readable page has arrived, because that page determines the document's metadata. In that document, each page already read is in its place. Each page that failed or is not read yet is an empty section, recorded as missing with the reason `The fetch stopped before reading it`. The linked pages and the images arrive only with the complete read. The document is built only when the tracker accepts it, and the tracker can accept it as rarely as it wants.
- **Where renderings go**: a `contract::Output`, either `Disk::at(path)` or `Memory`.

With those, a client can do the following:

- **Find the pages**: `web::toc_discovery::discover_toc(page_html, page_url, downloader)` proposes tables of contents. `toc_candidates_in_page` does the same for the page alone, and `links_in_html` for a part of the page.
- **Fetch**: `Library::fetch(&WebSource { .. }, FetchInto::NewDocument(&details), description, progress)`.
  - This call is `Source::read` followed by `Library::store(&document, into, description)`. A client whose read and library run separately (a browser, where one worker owns the library) calls the two itself. The `Document` passes between them unchanged, through serde.
  - `WebSource::new(urls, downloader)` creates a read with the defaults: only the pages named, four downloads at a time, and the default retries. A client overrides a default by setting the field.
  - For every field that `details` leaves empty, the source supplies the value. The title is the first page's own name (its `<title>`). The description and language come from the first page. The publisher is the page's host. The author is the page's author, or the publisher when the page names none.
  - `description` is the document's `source`: a `web::Origin` as JSON (`Origin::json`, described below). The origin also produces the read itself, so a client describes a fetch once. `Origin::found(address, &candidate)` is the origin of a table of contents that `discover_toc` proposed. `origin.source_of(&candidate.urls, downloader)` is the read of the pages the user kept from it. `origin.source(downloader)` finds the pages itself.
- **Read**:
  - `Library::documents()` and `summary(id)` return the details, `source` and `missing`.
  - `outline(id)` returns the sections without content.
  - `section(id, display_order)` returns one section's own content, without the rest of the document or its images. `rknit_plugins::markdown::Markdown` or `contract::plain_text` convert its blocks to text.
  - `document(id)` returns the whole document.
- **Search**: `Library::search(query, limit)` returns the sections, across all documents, that contain every word of `query`.
  - A word must have three letters or more. It matches in any part of a word, regardless of case and accents.
  - The section whose first match is nearest its start comes first. A section with the words in its title ranks before a section with the words only in its text. Sections are ordered by the position of the first match in the title, then in the text. Sections whose matches are equally early are ordered by bm25.
  - Each result is a `SearchHit { document_id, document_title, display_order, title, excerpt }`. Its `excerpt` is the section's text around the first match, as a list of `ExcerptPart { text, matched }`.
- **Export**:
  - A client registers its plugins. `rknit_plugins::plugins(Settings)` returns ReadKnit's ten, configured with the client's settings: the EPUB's CSS and cover, and the chunks' sizes and tokenizer.
  - The client finds the plugin for a format by name (`plugin_named`) and exports the stored document with it. `rknit_core::export(&document, plugin, capabilities)` returns the single file the plugin wrote, under the name the plugin gave it. If the plugin wrote several files, it returns them zipped in a folder named after the book; the zip is named after the book and the plugin's id.
  - `export_together` returns the output of several plugins as one zip, each in the folder the client assigns to its format.
  - The CLI, the MCP server, the Swift binding and the JavaScript binding all export this way. A client that wants a folder of files renders the plugin to a `Disk` itself.
  - A renderer returns the locations where it stored its output (`Rendering::paths`) and nothing about sections. A preview gets the chapter files from the EPUB exporter (`epub::chapter_paths`).
- **Fetch again**:
  - `Library::read_missing(id, &source, progress)` reads the items a document is missing. It calls `document(id)`, `Source::read_missing`, then `store_missing_read(id, &document)`. A client whose read runs separately calls `store_missing_read` itself.
  - `web::Origin::of(&summary.source)?.source(downloader)` is the read of the document's pages as they are now, found again from its `source`. A client passes it to `Library::fetch` with `FetchInto::Replacing(id)`. The bindings export the two steps as `refetch`.
- **Change**: `update_details` and `delete_document`. Both fail for a document that is not in the library.

Errors are `contract::Error { cause, code }`. `ErrorCode` (`unspecified`, `content_not_found`, `transient`) indicates whether a retry may help. serde serializes it under those names, as it does every other engine name that reaches a client.

`web::Origin { address, toc, toc_label, links, picked, excluded, includes_address, arranged, follow_internal_links }` records where a document's pages came from:

- the page in which the table of contents was found, how it was found, and its label;
- or the links themselves, when the user gave them;
- or the parts of the page in which the links were picked;
- the pages that were excluded;
- whether the page at `address` is itself one of the document's pages (the first, unless the listed pages already include it);
- the pages in the order the user arranged them by hand, including links the user added among them. A later fetch uses that order and appends the pages listed since then.

The apps store this JSON as a document's `source` (snake_case, with keys ordered by name), so a document that one client fetched can be fetched again by another. The core stores that text and never parses it.

### The IR (`rknit-api`'s `ir`)

- `Document { details, identifier, date, sections, assets, missing }` is what a source returns, the library stores, and a renderer reads. `Details` is the metadata the user provides: title, author, publisher, description, language.
- `Section { title, attribution, blocks, sections }` is a chapter and the sections under it.
  - `Attribution { source, author, site, published, description, language }` records where the content was read from and the metadata the source gives for it. The appendix of referenced pages, which the engine generates itself, has an empty `source`.
  - A section's display order is its position in `sections_in_order(document)` (`rknit-api`'s `contract`), starting from 1.
- `Block { id, anchors, kind }` is one of the following: a heading, a paragraph, a list (each item is a list of blocks), a quote, a code listing (its exact text, with its language), definitions (terms and descriptions in order), a table (a caption and rows of cells) or a rule.
  - `id` is the block's own identifier. `anchors` identify the position where the block starts: an element around it, or an element that was removed, such as the page's title heading.
  - Every identifier is unique in its section and is generated by `anchor_id`, so every format accepts it. `source#anchor` cites a position.
- `Inline` is one of the following:
  - text (whitespace collapsed);
  - styled text (strong, emphasis, strikethrough, super/subscript, keyboard);
  - inline code;
  - a link (`href` absolute);
  - an image (one of the document's assets by path, or a remote image by URL);
  - a line break;
  - an anchor in the middle of a block;
  - a formula: `Math { mathml, tex, text, display }`. `mathml` is the content of its `<math>` element, as XML. `tex` is the TeX source, when the page provides it. `text` is its nearest plain text, such as `E₀`, `x²`, `(a + b)/c`. `display` indicates whether the formula is on its own line. Each renderer displays a formula in its own way.
- `Missing { address, kind, reason }` is a page or image that a read could not download, with the reason. It is stored with the document so that the user can see it and retry.
  - A page the user requested is recorded whatever the cause of the failure. An image is recorded when it failed for a transient reason.
  - A missing page appears as an empty section in its place, titled as it was listed (or by its URL). Its chapter states why the page could not be read.
  - A missing image is displayed from the web in the meantime.
  - `missing_page(document, section)` returns the failure that a section represents.
- `Asset { path, mime_type, data }` is an image with its bytes. Content refers to it by `path`. A renderer that writes files also writes the image at that path.

### The web source (`rknit-sources`' `web`)

- Errors carry an `ErrorCode`: `ContentNotFound` (404, 410), `Transient` (a timeout, a lost connection, 408, 425, 429, a 5xx) or `Unspecified`. `ErrorCode::of_http_status` is the single rule for this mapping, and the app's loader uses it too.
  - Every download of a read is retried on a transient failure (`Retries`: 3 attempts, waiting 0.5 s, then doubling the wait).
  - A requested page that still fails, for any reason (a 404, a file that is not a page, a page with no readable content, a timeout), appears as an empty section in its place. It is recorded as missing with the reason, so the user sees it among the chapters and can retry.
  - A page that the read found itself (a linked page, for the appendix) is recorded only when it failed for a transient reason. Otherwise it is omitted. The same applies to an image.
  - `WebSource`'s `Source::read_missing` reads only the items a document is missing, in place.
  - An error built from a server response (`Error::of_http_status`) also indicates whether the response was a refusal (`refused`: 403, 429) and the wait that its `Retry-After` header requested (`retry_after`).
- `mod.rs`: `WebSource { urls, follow_internal_links, jobs, downloader, retries }`, with `WebSource::new(urls, downloader)` for the defaults.
  - A new document takes its metadata from the first page that was read. A placeholder section for a failed page provides no metadata.
  - Every page a read is asked for, including sub-urls, downloads in one batch on a thread pool. Each page is read into a section on its thread. The images of all those pages download afterwards, in another batch.
  - Sub-urls become sub-sections. The sub-sections of a page that could not be read take that page's place.
  - With `follow_internal_links`, the same-site pages that the sections link to form one more batch of pages, and one more of images, fetched into an appendix. Each page is fetched once, without the fragment a link points at, and only if the book does not already contain it.
  - Before each batch starts, the read reports to the tracker how many pages or images the batch contains. It then reports each one as it is read or fails, so the completed count adds up to the announced total.
  - A URL requested as a page that is not a page (a file, according to the server's response) fails as a page.
  - Before a read requests its pages, and again before its images, it tells the downloader what it is about to request (`Downloader::will_download`). A downloader that can start those downloads in parallel does so. This is how downloads still run in parallel in a browser, where the read requests them one after the other.
- `readability.rs`: the readability extraction (`readable-rs`). The heading that repeats the page's title is removed, because every renderer writes the title.
  - Sometimes readability extracts more than the page's main content. The main content is the single `<main>` or `role="main"` element within the extracted content that contains most of its text. In that case the content around it is dropped. An example is a help box that the page's stylesheet hides; the engine reads no stylesheet, so it cannot detect the hiding. If the description came from the dropped content, the description becomes the main content's first paragraph instead.
  - The `id` of the removed title heading stays at the heading's position, or moves to the top when readability removed the heading itself, so links to it still resolve.
  - The page's author, publish date, description and site come from its JSON-LD or meta tags. Its language comes from `<html lang>`. A new document proposes the first page's description and language.
- `math.rs`: formulas.
  - A page renders formulas with a script (MathJax 2, 3 and 4, KaTeX) or shows an image (Wikipedia), next to a hidden MathML copy or the TeX source. Readability would keep the rendered output, which is not text, and drop the hidden copy.
  - Therefore, before readability runs, each formula is converted into one `<math>` element. It contains the page's own MathML, or MathML generated from its TeX by `math-core` (MathJax 4 keeps only the TeX, in `data-latex`), with the TeX in `alttext`.
  - The reader treats every `<math>` element as a formula. It keeps the MathML without the page's classes, styles and annotations, and the formula's nearest plain text.
- `html.rs`: HTML → IR. Reading also repairs common errors in pages:
  - an element that no format supports is replaced by its content;
  - a block inside a link or a `span` is merged into the surrounding text;
  - stray content in a list is merged into the preceding item;
  - an `id` used twice identifies only its first position.

  A code listing keeps its language, taken from the attributes that sites use for it. An image is the largest copy its `srcset` lists, followed by its smaller copies and its `src`. The download falls back to these when a larger copy cannot be downloaded.
- `images.rs`: downloads the images that the sections of a read display from the web, in parallel, into assets, once per document.
  - An image's type comes from its bytes, not its URL (a CDN may answer a `.png` URL with a JPEG).
  - An image is stored as the site served it, including WebP. A format that cannot contain an image type converts the image itself.
  - An image's path is a hash of its URL, so the same document renders the same files.
  - An image that fails to download stays remote.
- `robots.rs`: parses the rules that a site's `robots.txt` sets for programs. `Robots` uses the group that names `ReadKnit`, or else the `*` group. The longest rule that matches a path decides. `*` and `$` are supported in patterns.
  - Pages that a person chose are fetched regardless of `robots.txt`.
  - `robots.txt` applies to fetches that no person chose page by page: the pages of a sitemap offered as a table of contents (`toc_discovery.rs`), the pages followed from a chosen page's links (`follow_internal_links`), and an unrequested check of the page that lists a document's pages (`Origin::pages_unasked`, for a watched source).
- `retry.rs`: the downloader of a read (`Retrying`), which retries a transient failure as `Retries` specifies.
  - It retries after the wait the site requests. Every other download from that site then waits for the same time.
  - It does not retry when the site requests a wait longer than `longest_wait`.
  - When a site refuses `refusals` downloads in a row, the read sends it no further requests. The remaining requests to that site fail immediately.
  - The read notifies the client's downloader (`Downloader::hold`), so that it holds or drops the downloads it started in advance.
- `reservation.rs`: after the pages of a read are downloaded, the read requests each site's `robots.txt` (looking for a `Content-Signal` with `ai-train=no` or `ai-input=no`) and its `/.well-known/tdmrep.json` (`tdm-reservation` 1). The document records which sites reserved their pages (`Document::reserved`, the library's `documents.reserved`, also included in a summary). A client can show this before the document is sent to a model. A reservation does not block or withhold any content.
- `Courtesy` is the set of these rules that a read follows: `robots` and `refusals`, both enabled. The read gets it from the downloader (`Downloader::courtesy`). A client disables one only in a debug build: `rknit` built without `--release` accepts `--ignore-robots` and `--ignore-refusals`, and the extension loaded unpacked has both options in Settings → Debugging.
- `toc_discovery.rs`: proposes tables of contents for a page as ranked `TocCandidate`s. The candidates are link clusters in the page (with their nesting), post lists, the feeds the page advertises, and the site's `sitemap.xml` narrowed to the page's folder.
  - It works on the HTML it receives, so the app passes the page as its web view rendered it. A page that itself proposes tables of contents is not downloaded again. A URL that may be a feed, and that the web view rendered as a page with no proposals, is downloaded again.
  - Every candidate, whichever method found it (a link cluster, a post list, a feed, the sitemap), contains web pages only, each once and without its fragment. `TocCandidate::new` enforces this.
  - A link to a file that is not a web page (a PDF, an archive, an image, a feed, judged by its extension) is not a chapter. The apps' loaders treat every URL as a page, and a web view fails on such a file.
  - `links_in_html` reads the user's selection in a page the same way. It returns the web pages that the links lead to, on any site, each once and without its fragment, nested as the markup nests them. It omits a link to a position in the page itself and `mailto:` or `javascript:` links.
- `sitemap.rs`: URL hierarchies from HTML containers.
- `origin.rs`: `Origin`, which records where a document's pages came from and finds those pages again.
- `network.rs`: plain HTTP, for the `DefaultDownloader`.
- `dom.rs`: the crate's HTML parser (`kuchikikiki`) and its helpers. One helper rewrites link lists: it makes links absolute and removes links that lead nowhere to follow.

### The renderers (`rknit-plugins`: `html`, `epub`, `markdown`, `jsonl`, `chunks`, `pkb`)

- Every renderer that writes one page per section adds a credit under the section's title: its source, its author, and its publication date (`contract::published`). A date that the page states in ISO 8601 is shown as "2 September 2019", and as `<time datetime="2019-09-02">` in XHTML. Any other date is shown as the page states it. JSONL has it in the `published` field.
- `html`: IR → well-formed XHTML, given the targets of links and images. An anchor that a block cannot carry as its own `id` is written as a marker just before the block. A formula is MathML, with its TeX (or its text) as `alttext` for a reader that does not render MathML.
- `Links` (in `rknit-api`'s `contract`): maps each section's page to the file a renderer writes it to, and rewrites links to those pages as local links.
- `Output` (in `rknit-api`'s `contract`): the destination a renderer writes to, using paths relative to it. The empty path is the output itself, for a single-file format (the epub file, the JSONL file). `Disk::at(path)` writes to disk and creates the folders. `Memory` keeps the files in a map. `Rendering::paths` returns where the output is stored (nothing for memory).
- `epub`: an EPUB 3 package. MathML requires EPUB 3.
  - `EpubPackage { css, cover }` lays the package out. Older readers cannot display WebP, so a WebP image is converted to PNG when it has transparency and to JPEG otherwise, and the content references the converted file.
  - The package contains, in order: `mimetype` first, `Texts/file-N.html` as XHTML5, `Styles/reader.css`, `Styles/book_stylesheet.css`, the images, `content.opf`, `nav.xhtml` (the table of contents a reading system shows), `toc.ncx` (the same, for reading systems older than EPUB 3), and the container files.
  - A chapter with formulas is marked `mathml` in the manifest.
  - An author, publisher or date that the book does not have is omitted from the package, because EPUB 3 does not allow an empty one.
  - `Epub { package }` writes the package into an in-memory zip as it proceeds, and writes the zip as its single file (`zip.rs`). `mimetype` and the images that are already compressed (PNG, JPEG, GIF) are stored. The rest is deflated. Each folder has an entry. Entries carry no timestamp, so the same document produces the same bytes.
  - An image that the EPUB does not include becomes a link.
  - `reader.css` is the stylesheet applied to every EPUB, with light and dark modes. The book's own CSS is linked after it.
  - `cover(extension, data)` creates a PNG, JPEG or SVG cover. `cover_from_file` reads one from a file.
- `markdown`: IR → Markdown (CommonMark + GFM tables), and `MarkdownFolder`: `README.md` with the table of contents, one `NN-title.md` per section with previous/next links, and the images alongside. Markdown has no ids, so an anchor that a link targets gets an `<a id>`. A formula is its TeX between `$` (`$$` on its own line), or its text when the page gave no TeX. The JSONL text uses the formula's text.
- `jsonl`: one record per section.
- `chunks`: the sections split into chunks for embedding and retrieval, as JSONL. It splits at block boundaries, so a table, a code fence, a formula and a list of definitions stay whole when they fit. A chunk's size is counted by a tokenizer the client loads (a `.tiktoken` file or a HuggingFace `tokenizer.json`), or estimated when the client loads none. The crate includes no vocabulary.
- `pkb`: the formats that note-taking apps import: an Obsidian or Foam vault, a TextPack, a Logseq graph, Roam's JSON, and Notion's zip of Markdown and CSV.

### Plugins (`plugins/`)

- A plugin is a renderer written outside ReadKnit. A client runs it in its own runtime (the Chrome extension runs it in a sandboxed page). Its contract (`plugin` in `rknit-api`, `core/api/src/plugin.rs`) has two parts:
  - `PluginMetadata`: the id, name, description, icon, version, and the dependencies the user approves. A dependency is an asset to download: from a fixed URL, from a URL the user gives, or from a list on a page, from which the user picks one.
  - `RendererPlugin`: `metadata()` and `render(document, capabilities, output)`. `render` receives the stored document, the `CapabilitiesProvider` for the approved dependencies (`downloader(id)`, whose `download()` returns the bytes), and a `RendererPluginOutput`, which is an `Output` that can also zip files into one.

  A plugin receives its dependencies as data, never as code.
- Plugins belong to their client. The Chrome extension ships ReadKnit's ten formats as plugins, with the library they share (`chrome-extension/extension/plugins`). `plugins/README.md` documents the contract that a plugin implements.

### The core (`rknit-core`)

- Tables:
  - `documents`: the details, `created_at`, `missing` as JSON, and `source`. `source` is the JSON with which the app describes the fetch, so the document can be fetched again the same way.
  - `sections`: one row per section, with `parent_id` for nesting, `display_order` unique per document, the title, the attribution, and the blocks as JSON.
  - `assets`: image bytes by path.
  - Deleting a document deletes its sections and images.
  - `section_text` (`search.rs`) is the text index. It stores each section's title and plain text, under the section's id, in an FTS5 table with the `trigram` tokenizer, which matches any part of a word. Both the bundled SQLite and the WebAssembly one include FTS5. An index row is written with its section and removed with it by a trigger. A library created before the index existed is indexed when it is opened.
- Fetching a document again (`FetchInto::Replacing`) replaces its sections and images in one transaction and keeps its id and details. A read that got none of its pages stores nothing: this is the case when every section is a placeholder for a failed page, or when there are no sections. `Library::store` then fails with "None of the pages could be read" and the reason the first page failed. Therefore no document of empty sections is added, and no existing document is emptied.
- `Library::read_missing` reads only the items a document is missing, with the source it receives (`Source::read_missing`). It writes only what changed: the sections that were filled, the images that were downloaded, and the list of what is still missing. The app offers it as Retry Missing on the book screen.
- The library knows sources and renderers only through their traits. From the web source it uses only the page reader, to convert the chapters that a library created before the IR stored as HTML (`migration.rs`).
- `Library::outline` lists a document's sections without their content, for the app. `Library::section` reads one section's content. `Library::document` reads the whole document, for renderers.
- The cover is not stored. The app draws it from the title and publisher and passes the image file to the export.
- A document's `source` is stored as the JSON text the app wrote. The engine never parses it.

### WebAssembly

The engine builds for `wasm32-unknown-unknown` without changes. Each feature that a browser lacks is handled at the point of use:

- Threads: `sources/src/web/jobs.rs` runs downloads on a thread pool. On wasm it runs them one after the other, in the order given.
- A blocking HTTP client: `network.rs` and `DefaultDownloader` exist only outside wasm. In a browser every download goes through the caller's downloader.
- Sleeping: a retry waits with `std::thread::sleep`. On wasm it waits with `Atomics.wait` on a `SharedArrayBuffer`, which a worker of a cross-origin isolated page is allowed to do (`retry.rs`).
- The clock: a document's `created_at` is SQLite's `unixepoch()`, not `SystemTime`, which a browser does not provide.

SQLite comes from the wasm support in `rusqlite` (`sqlite-wasm-rs`): C compiled with LLVM's clang and archived with `llvm-ar`. Apple's `ar` omits the symbol index that `wasm-ld` needs.

### JavaScript (`rknit-wasm`)

- `rknit-wasm` is the counterpart of `rknit-ffi`. It has the same calls, except for the exports, which a browser client writes with plugins.
  - The `Library` class has `open(name)`, `inMemory()`, `documents`, `outline`, `search`, `updateDetails`, `deleteDocument`, `fetch`, `refetch`, `readMissing`, `exportPlugin` and `exportPlugins`.
  - The module functions are `discoverToc`, `linksInHtml`, `pagesAgain`, `checkPluginMetadata` and `errorCodeForHttpStatus`. `pagesAgain` returns the pages a document would be fetched again from, found from its source as they are now, without reading them.
  - The library is a file that one worker owns. A read that runs outside that worker therefore uses calls that need no library: `readPages(request)`, `readPagesAgain(source)` and `readMissingOf(document)`. Each returns the `Document` as a plain object, with its images as `Uint8Array`s. An exception thrown by an observer stops the read, and the read fails with that exception.
  - The library's worker stores the result with `Library.store(document, request)` (`{replacing, details, source}`) or `Library.storeMissingRead(id, document)`. The document for `readMissingOf` comes from `Library.document(id)`, which returns the document in the form a plugin receives; a client also renders it with its own plugins.
  - The extension runs its fetches this way. The library stays readable while a fetch downloads, and the extension cancels a fetch by stopping its worker.
  - The core's types cross as plain objects through serde (`serde-wasm-bindgen`). Their fields have the engine's names (`section_count`, `lang_code`, `sub_urls`), so no type is declared twice.
  - The binding links no exporter. A browser client lays out its preview with its own plugins, and also lists, finds and checks its tokenizers with them.
- The page implements `PageLoader` (`page(url)`, `file(url)`) and `FetchObserver`, as the app does on the Mac. Both answer synchronously. Errors cross in both directions as an `Error` whose message is the reason, with a `code` (`unspecified`, `content_not_found`, `transient`).
- Every call blocks, as on the Mac. The module runs in a dedicated worker, which waits with `Atomics.wait` for the page to load what it requests. The loader may also implement `willDownload(urls)`. It receives the URLs that the read is about to request one after the other, so it can start them in parallel.
- `Library.open(name)` stores the library in the origin private file system (the `sahpool` VFS of `sqlite-wasm-vfs`). Only a dedicated worker can access it, with one owner at a time.
- A plugin (`ReadKnitPlugin`: `{metadata, render(document, capabilities, output)}`, the contract of `plugins/`) renders through `Library.exportPlugin(id, plugin, assets)`.
  - The binding implements `RendererPlugin` over the plugin. It passes `render` the stored document (its images as `Uint8Array`s), the capabilities built from `assets` (the files the client downloaded for the dependencies the user approved, by approval id), and an output. The output's `write` and `zip` calls are applied to a `Memory` once `render` returns.
  - If the plugin wrote one file, that file is the export, under the name the plugin gave it. If it wrote several, they are zipped in a folder named after the document; the zip is named after the document and the plugin's id.
  - `Library.exportPlugins(id, [{plugin, assets, folder}], every)` renders several plugins into one zip, each in the folder the client gives for it.
  - `exportPluginOf(document, plugin, assets)` and `exportPluginsOf(document, exports, every)` export in the same way from a document that the client already has. They serve a client whose library is stored elsewhere (the browser's host, below).
  - `checkPluginMetadata(metadata)` throws the reason why a client cannot show a plugin or request its dependencies. Metadata is parsed through `serde_json`, because `serde-wasm-bindgen` reads only a struct's declared fields and would accept an unknown field.
- `scripts/build_wasm.sh` builds the module and generates the bindings (`wasm-bindgen --target web`) into `bindings/wasm/generated`, which git ignores. In release mode it also packs them as the npm package `rknit-wasm` (`dist/rknit-wasm-<version>.tgz`). A release includes that package, and the Chrome extension installs it.
- `scripts/release.sh` creates the release. It runs the build, then creates `v<version>` of the repository with the package, places its tag on the repository's current commit, and publishes the crates to crates.io from the repository at that tag. It releases only what is committed and public. It requires `rustup target add wasm32-unknown-unknown`, `cargo install wasm-bindgen-cli` at the crate's wasm-bindgen version, and `brew install llvm`.

### The command line (`rknit`)

- `rknit` exposes the core on the command line. The commands `toc`, `fetch`, `list`, `show`, `search`, `read`, `edit`, `delete`, `export`, `tokenizers`, `retry` and `refetch` each map to one core call. `mcp` runs the MCP server. `share` and `browser-host` are the browser's host. `main` parses the arguments with `clap` and passes the command to `run`, with `DefaultDownloader` (plain HTTP, no session) and stdout. The tests call `run` with the handbook from the fixtures.
- `fetch <url>...` fetches the given pages. `fetch --toc N <url>` fetches the table of contents that `toc` lists as N, without the pages that `--exclude` names. A fetch stores a `web::Origin` as the book's `source`, so the apps can fetch the command line's books again, and the command line can fetch theirs.
- `search <word>...` lists the sections, across all books, that contain every word (`Library::search`, at most `--limit`, 20 by default). Each result shows its book's id and its section number, which `read` accepts, with its excerpt. Matches are marked `**so**`.
- Results go to stdout (`--json` prints the engine's types as serde serializes them). The progress of a read goes to stderr (`contract::Following`). A read continues past failures and lists them at the end, unless `--strict` is set.
- The library is the path given by `--library`, or else by the `READKNIT_LIBRARY` environment variable, or else the Mac app's library (`~/Library/Application Support/org.ahmed.ReadKnitApp/library.sqlite`).

### The MCP server (`rknit mcp`)

- The `mcp` module of `rknit` exposes the engine to assistants. It is a Model Context Protocol server over stdio (`rmcp`), started by `rknit mcp`, with the tools `discover_toc`, `fetch`, `list_documents`, `get_document`, `read_section`, `search`, `update_details`, `delete_document`, `list_tokenizers`, `export`, `retry_missing` and `refetch`.
- `tools.rs` implements each tool as a blocking call over the library file (opened per call) and a `Downloader`. `server.rs` runs the call on a blocking thread and returns the engine's own types as JSON. `read_section` returns Markdown. `search` returns the engine's `SearchHit`s (at most `limit`, 20 when omitted). An engine error is returned as the tool's result (`isError`), with its `cause` and `code`.
- A fetch stores a `web::Origin` as the book's `source`. It continues past failures and returns them (`failed`). It reports the progress of the read to a client that requests it with a progress token.
- The library is the path given by `--library`, or else by `READKNIT_LIBRARY`, or else the Mac app's library. An MCP client is configured to run `rknit` with `--library <path> mcp`.

### The browser's host (`rknit browser-host`)

- The `browser` module of `rknit` serves the library file to a browser extension. Without it, the extension keeps its own library inside the browser, where no other client can access it. When sharing is enabled in the extension's Settings, the extension sends the host the requests it would otherwise send to its own library. The extension continues to read pages itself, with the user's sign-ins, and to write exports with its plugins.
- `rknit share --extension ID` installs the host (`install.rs`).
  - A browser runs a native messaging host when it finds the host's manifest (`org.readknit.library.json`) in its per-user folder for such manifests, and only for the extensions the manifest lists. `hosts_folder` returns that folder: Chrome's, or that of the browser `--browser` names, on a Mac and on Linux. `--into` specifies the folder directly.
  - A manifest names a program without arguments. It therefore names a script written next to it, which runs this `rknit` with `--library`, the library the command was given, and `browser-host`.
  - Installing again replaces the previous installation.
- `serve` answers one request at a time over the browser's pipes until the browser closes its end. It opens the library for each request, as the MCP server's tools do.
  - `calls.rs` defines the requests. Each is a library call under the name the JavaScript binding gives it, with named parameters: `library` (the path of the file the host serves, which the extension passes on to an assistant's client), `documents`, `outline`, `search`, `updateDetails`, `deleteDocument`, `document`, `store` (`document`, and `replacing`, `details`, `source`) and `storeMissingRead`.
  - Each response is `{result}`, in the form the binding's `Library` returns, or `{error: {message, code}}`.
- The protocol (`wire.rs`):
  - A browser transfers JSON messages, each preceded by its length (four bytes, in native byte order). A message from a host is at most 1 MB.
  - A request or a response is a payload of any size, so it is sent as frames. A frame is a message `{id, data, more}`. `data` is the next bytes of the payload in base64 (512 KiB of payload per frame). `more` is false in the last frame. `id` is the request's id, and the response carries the same id.
  - A payload consists of a head and the images of the document it carries. The head is the JSON of the request or the response. The images are sent separately because JSON encodes binary data inefficiently. The layout is: the head's length, the head, then each image's length and bytes, in the order of the document's `assets`. The head leaves the `data` of each asset empty. Every length is four bytes, big-endian.
- Several clients can work on the file at the same time. SQLite waits for another client's write to finish (five seconds, the default of `rusqlite`). A write that reads first (`store_missing_read`) acquires the write lock before it reads, because SQLite would not wait on behalf of a transaction that had already read.

### Swift (`rknit-ffi`)

- `rknit-ffi` exports the engine with UniFFI. The core's types cross as records (`#[uniffi::remote]`: `Details`, `DocumentSummary`, `DocumentOutline`, `Rendering`, `UrlDesc`, `TocCandidate`), so nothing is encoded as JSON in transit. `Library` opens the library file on each call and builds the source or renderer that the call requires. `refetch` fetches a book again from its `Origin`; the page that contains its table of contents is loaded through the app's web view. `discover_toc` and `links_in_html` serve a client's New Book screen.
- The app implements two traits: `PageLoader` (returns a page's HTML and a file's bytes) and `FetchObserver` (receives a fetch's downloads and failures, and reports whether the user has cancelled it: `is_cancelled`). With a loader, every download of a fetch goes through it. Without one, downloads use plain HTTP (`DefaultDownloader`). Every call blocks, so a client calls them off its main thread.
- `scripts/build_xcframework.sh` builds the library, generates the bindings, and wraps the static library as `ReadKnitFFI.xcframework`, in `dist/`, together with the bindings file `ReadKnit.swift`. The Swift package ([swift](https://github.com/ReadKnit/swift)) builds them with this script from this repository's source, at the version it specifies. It adds one hand-written file, which gives `ReadKnitError` a description from its reason.
- The crate builds as a static library and a dynamic library, not as a Rust library. The static library is therefore optimized as a whole at link time and contains only the code the bindings reach. `rknit-ffi-bindgen` (`bindings/ffi/bindgen`, not published) is the bindings generator, kept out of the library.

## Visuals

### Component Map

```
  input ──> [sources]  Source::read ──> ir::Document ──> [renderers]  RendererPlugin::render
             web: pages through the app's                 EpubPackage / Epub
             Downloader, readability,                     MarkdownFolder
             html → IR, images                            Jsonl
                                                          RendererPlugin: a client's plugin
                              \                         /
                               [core]  Library: stores the IR (SQLite),
                                       fetch(source) / export(plugin),
                                       progress to the caller
```

## Origin Story (Product Motivation)

- The original purpose was **offline reading on an e‑ink reader**, especially during long UK train travels.
- The workflow worked “like magic” for offline reading.
- This motivation generalizes well for **LLM data packaging** and other offline/air‑gapped contexts.

## Dependencies

- `readable-rs = "0.2.1"`, from crates.io. Its output is converted to HTML in one place (`readability.rs`). No type of the parser it uses is exposed beyond that point.
- `kuchikikiki = "0.13.0"`, the HTML parser of the web crate, wrapped by `dom.rs`. None of its types leave the crate. Other crates read HTML through `html::read_html`, which accepts the markup.

## Tests

- Run with `cargo test`. The EPUB tests require EPUBCheck on the PATH (`brew install epubcheck`).
- `fixtures/` contains the fixtures that all crates' tests share. All of them were written for the tests. No page or image is copied from a real website.
  - `fixtures/test_sites.rs` serves three purpose-built sites instead of the network. Each has the structure of the real sites the engine must read.
  - `fixtures/tutorials`: tutorials whose images are displayed as smaller copies of larger ones, in PNG, JPEG, GIF and WebP, with code marked up in five ways, untidy markup, and an archive page of cards.
  - `fixtures/handbook`: a handbook structured like an mdBook site. It has eight chapters that link to sections of each other, a contents page, next links, hidden lines in listings, and SVG figures.
  - `fixtures/formulas`: posts whose formulas are rendered the way MathJax 4, MathJax 3, MathJax 2, KaTeX and a wiki render them.
  - `fixtures/test_book.rs` reads `fixtures/test_book` into a document.
  - A page that does not exist in the fixtures returns `ContentNotFound`. The tests track a fetch with `SavedPagesAlone`, which skips such a page and stops at any other failure, because every other page a test fetches has a saved copy.
- `plugins/tests/end_to_end_test.rs`: reads each saved site once, then checks the document and every renderer:
  - reading keeps the readable text in order, and code blocks character for character;
  - each section's Markdown, rendered back with `pulldown-cmark`, has the same text as its HTML;
  - every link between chapters resolves, and a link to a section targets that section, in Markdown and in EPUB;
  - the EPUBs pass EPUBCheck with no findings;
  - the formulas of the MathJax 4 post are read as math (including those in its table's header and first column), and are output as MathML in the EPUB (validated by EPUBCheck), as TeX in Markdown, and as text in plain text;
  - "Select All" bundles the ten formats into one zip, and a single format is exported as its own file.
- `sources/tests/toc_discovery_test.rs`: discovery over the saved pages.
- `sources/src/web/math.rs`: every formula of the five math pages becomes a `<math>` element with its TeX, and none is left in its rendered form. A formula has its MathML, TeX and nearest text.
- `plugins/tests/epub_tests.rs`: the EPUB package files (`content.opf`, `nav.xhtml`, `toc.ncx`, a chapter) against `fixtures/test_book`, and the zip against the laid-out package.
- Every image that a test fetch needs has a saved copy, so no download depends on the network. The tests track a fetch with `SavedPagesAlone`, which stops the fetch at an image that fails. An image is fetched as its largest copy, with a fallback to smaller ones. The tutorials contain only the copies their pages display, so the fetch requests the larger copies and falls back, without any network access.
- `core/core/tests/library_test.rs`: documents read into the library, listed, renamed, deleted, and fetched again in place.
- `plugins/tests/stored_and_exported_test.rs`: a stored document renders the same as the document that was read.
- `bindings/wasm/tests/binding.test.mjs` (`node --test bindings/wasm/tests/` after building the module): tests the binding as JavaScript uses it, in Node, over the handbook served by a loader in the test. It covers:
  - a fetch and the notifications its observer receives;
  - a document fetched again from the origin of its pages;
  - the upcoming downloads that a loader is notified of;
  - a stored document in the form a plugin receives (its images as bytes);
  - a transient failure read again;
  - a read that runs outside the library and is then stored by it, where a page that no longer exists appears as a placeholder in its place with the reason;
  - the document as read so far stored as the book, then replaced by the complete read;
  - an observer that throws, which stops the fetch;
  - errors with their codes;
  - changing details and deleting a document;
  - search;
  - discovery;
  - the pages a document would be fetched again from;
  - a plugin's export: the plugin receives what the user approved, its metadata is checked and rejected with a reason, its files are zipped, and the output of several plugins is returned as one zip.


## Known limits

- A video embedded by a script leaves no URL in the page to link to. The text around it is kept.
- Images in formats other than PNG, JPEG, GIF, SVG and WebP (which the EPUB converts), such as AVIF, are not downloaded. They stay remote in Markdown and become links in EPUB.


## To revisit

- **Plugins in the other clients.** The Chrome extension runs plugins. The Mac app would run them in JavaScriptCore, implementing `RendererPlugin` through a foreign trait of the FFI. The command line would run them in an embedded engine (QuickJS). Until then, both export only ReadKnit's built-in formats.
- **More sources.** A document file (Word, PDF, EPUB...) is another `Source`. It is read into the same IR, then stored and rendered like a web page.

## AI-Era Fit: Ideas + Roadmap

### Where it fits well

- **Offline‑first knowledge packs**: scrape articles + internal links → produce EPUBs as portable “context capsules” for LLMs on device or in air‑gapped settings.
- **Retrieval‑friendly corpora**: generate clean XHTML chapters + metadata so you can chunk, embed, and index consistently (avoids HTML noise).
- **Training/eval datasets**: deterministic extraction (plus sitemap tools) to build curated reading lists for evaluation or fine‑tuning.

### Potential upgrades

- **Export extra formats**: alongside EPUB, emit JSONL (done) and Markdown (done).
- **Content scoring hooks**: store readability score or extraction confidence for filtering.
- **Boilerplate removal modes**: strict/lenient presets to control precision vs recall.
- **Dedup + canonicalization**: URL normalization + content hashing to avoid duplicates.
- **Structured metadata extraction**: author, publish date, tags, OpenGraph for ranking + citation.

### Concrete product ideas

- **Site → Study Pack**: point at docs/blog, get an EPUB + JSONL corpus.
- **Personal Knowledge Capsules**: cached EPUBs from a reading list for offline LLMs.
- **Curriculum builder**: sitemap + readability + sectioning to build course‑like sequences.

### Roadmap

- **Phase 1: Corpus export**
  - JSONL sidecar (done)
  - Markdown export (done)
  - Add metadata fields: `source_url`, `lang`, `hash`, `estimated_tokens`
- **Phase 2: Quality + filtering**
  - Add readability/confidence score
  - Boilerplate presets (strict/lenient)
  - URL canonicalization + dedup
- **Phase 3: Retrieval‑ready indexing**
  - Chunking with stable IDs
  - Per‑chunk embeddings (optional hook)
  - Export manifest with offsets for streaming
- **Phase 4: Packaging**
  - “Study Pack” bundle: EPUB + JSONL + manifest + config
  - Deterministic builds for reproducible datasets

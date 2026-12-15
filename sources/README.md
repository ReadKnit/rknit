# rknit-sources

Content sources that parse external inputs into ReadKnit's intermediate representation (IR).

## Modules

- **`web`:**
  - **`WebSource`:** Implements `Source` for a tree of web page URLs, downloading pages and images with transient-failure retries and missing-item tracking.
  - **`Downloader`:** Host abstraction for fetching HTML and binary assets (e.g., via a browser or web view). `DefaultDownloader` uses direct HTTP without cookies. Its `download_html` checks the chapter's content type on the GET response, avoiding a separate HEAD request. Discovery uses `download_page` so it can also read XML.
  - **`toc_discovery`:** Discovers ranked table-of-contents candidates from link clusters, post lists, HTML sidebar fallbacks, linked contents pages, RSS/Atom feeds, and `sitemap.xml`. Use `discover_toc_at` to load a URL and resolve links after redirects, `discover_toc` for HTML you already have, or `toc_candidates_in_page` to avoid network requests.
  - **`Origin`:** Serializable source metadata so any client can refetch a saved book.

Page parsing normalizes math formulas (MathJax, KaTeX, Wikipedia) into MathML, extracts readable article content via [readable-rs](https://crates.io/crates/readable-rs), and converts HTML to IR.

This crate also compiles for `wasm32-unknown-unknown`, delegating all network requests through the host `Downloader`.

## License

Released under the [MIT License](LICENSE).

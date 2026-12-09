# rknit-sources

The sources that ReadKnit reads into its IR, one module per source. The web (`web`) is the first. It downloads pages, extracts their readable part, reads it into the IR, and downloads the images the pages show.

- **`WebSource`**: the `Source` for a list of pages. Pages download in parallel, then their images. A download that fails temporarily is retried, then recorded as missing so that it can be retried later.
- **`Downloader`**: fetches pages and files. The caller supplies it, so a page can be fetched with a session the engine does not have (an app's web view, a browser's cookies). `DefaultDownloader` uses plain HTTP.
- **`toc_discovery`**: proposes tables of contents for a page from the link clusters in it, post lists, its feeds and the site's sitemap.
- **`Origin`**: records where a document's pages came from. It is stored as JSON with the document so that any client can refetch it.

Reading a page has three steps: readability ([readable-rs](https://crates.io/crates/readable-rs)), formulas (`math.rs`: MathJax, KaTeX and Wikipedia's formulas become MathML), and HTML → IR (`html.rs`). The role of each file is described in [CONTEXT.md](https://github.com/ReadKnit/rknit/blob/main/CONTEXT.md), under *The web source*.

The crate also builds for `wasm32-unknown-unknown`. On that target the downloads run sequentially, through the caller's downloader.

## Tests

`cargo test -p rknit-sources` tests discovery and formulas against the saved pages in [fixtures](https://github.com/ReadKnit/rknit/tree/main/fixtures).

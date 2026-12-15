<p align="center"><img src="branding/readknit.svg" width="128" alt="ReadKnit"></p>

# ReadKnit

ReadKnit turns web pages into offline books and structured exports. It discovers a site's table of contents, downloads the pages you select, stores them in a local SQLite library, and exports books in ten formats:

- **Offline reading:** EPUB and Markdown
- **AI and retrieval:** JSONL and Embedding Chunks
- **Knowledge bases:** Obsidian/Foam vault, TextPack, Logseq graph, Roam Research JSON, and Notion archive
- **Cloud docs:** Single-file HTML for Google Docs and Confluence

<p align="center"><img src="docs/rknit.gif" width="880" alt="rknit discovers a book's table of contents, fetches 111 pages, exports EPUB and Markdown, and searches the book"></p>

The demo above fetches [The Rust Programming Language](https://doc.rust-lang.org/book/) (dual-licensed under MIT and Apache 2.0), with download time sped up.

This repository contains the core Rust engine crates and the `rknit` CLI / MCP server.

## Install

The CLI and MCP server support macOS and Linux. Install stable Rust with [rustup](https://rustup.rs) and a C compiler for SQLite (Xcode Command Line Tools on macOS or `build-essential` on Debian/Ubuntu). Then run:

```bash
cargo install rknit
```

## Quick Start

Books are stored in a single SQLite library file. `--library FILE` takes precedence over `READKNIT_LIBRARY`. Without either override, the location depends on your system.

| System | Library file |
| --- | --- |
| macOS | `$HOME/Library/Application Support/org.ahmed.ReadKnitApp/library.sqlite` |
| Linux | `$XDG_DATA_HOME/readknit/library.sqlite`, normally `$HOME/.local/share/readknit/library.sqlite` |

On Linux, an existing library at the old macOS-style path still takes precedence. No books are moved. To use a different file for the examples below, set the environment variable first.

```bash
export READKNIT_LIBRARY=~/books.sqlite
```

Discover a table of contents, fetch a book, and export it using the book ID printed by `fetch` (`1` below):

```bash
rknit toc https://doc.rust-lang.org/book/
rknit fetch --toc 1 https://doc.rust-lang.org/book/
rknit export 1 --epub rust-book.epub
```

If your installed version needs a separate contents page, use `https://doc.rust-lang.org/book/toc.html` for both commands.

Run `rknit help` for all commands (`list`, `show`, `search`, `read`, `edit`, `delete`, `tokenizers`, `retry`, `refetch`, `mcp`, `share`, `browser-host`) and `rknit help export` for all ten export formats. See [rknit/README.md](rknit/README.md) for command details and MCP client setup.

Only fetch content you are permitted to read and use.

## Clients

| Client | Where | Description |
| --- | --- | --- |
| `rknit` | this repository | CLI, MCP server (`rknit mcp`), and Chrome native messaging host (`rknit browser-host`) |
| Chrome extension | [ReadKnit/chrome-extension](https://github.com/ReadKnit/chrome-extension) | The engine in WebAssembly, using your browser session |

The CLI and MCP server use the same library selection rules. The Chrome extension keeps its own library unless you connect it with `rknit share` and enable sharing in Settings → MCP. Run `rknit share` again if you change the library file.

## Build from Source

```bash
git clone https://github.com/ReadKnit/rknit
cd rknit
cargo build --release
```

Install locally with `cargo install --path rknit`. Run the offline test suite (EPUB validation requires `epubcheck` on your `PATH`, e.g. `brew install epubcheck`):

```bash
cargo test
```

### Try JavaScript rendering

The optional `render-probe` feature adds `--render` to `toc`, `fetch`, `retry` and `refetch`. From the repository root, build the CLI and run the local Python 3 demo. It compares direct HTTP with rendered pages using a temporary library and a three-chapter book whose navigation and text appear after page load.

```bash
cargo build -p rknit --features render-probe
python3 scripts/try_render.py target/debug/rknit
```

To try a site directly, use `target/debug/rknit toc --render URL` or `target/debug/rknit fetch --render URL`. Pass `--render` to both commands when fetching a numbered table of contents. Without the flag the CLI uses direct HTTP.

This experiment launches an installed Chrome or Chromium with a temporary profile. It checks `PATH` and, on macOS, `/Applications`. Set `READKNIT_BROWSER` to the full executable path to override discovery. The CLI never downloads a browser or uses your usual sign-ins.

The probe uses one browser per command. `fetch --render` opens up to four chapter tabs at once by default. Use `--jobs N` to change the limit or `--jobs 1` to fetch sequentially. Each tab waits one second after loading, so slower pages may still be incomplete. Images, feeds, sitemaps and MCP still use direct HTTP.

The book does not record the rendering option. Pass `--render` again to recover missing chapters with `rknit retry --render ID` or rebuild the book with `rknit refetch --render --strict ID`. A saved loading message counts as a downloaded page, so only a refetch will replace it. `--strict` stops on download or extraction errors but cannot guarantee that every chapter is complete.

### If a site asks for browser verification

Some sites respond with a verification page even when the URL opens normally in your browser. The CLI reports recognized challenges separately from ordinary HTTP 403 and 429 errors. It skips automatic retries for these challenges. During a book fetch, a rate limit with `Retry-After` pauses further downloads from the same origin. If the delay exceeds 60 seconds, the fetch skips the remaining requests to that origin. You can retry missing pages later.

If you can view the page in your usual Chrome session, fetch it with [ReadKnit for Chrome](https://github.com/ReadKnit/chrome-extension). Use **Settings → MCP** in the extension to share your library with the CLI. Then run `rknit list` to find the book and use `read` or `export` without downloading the pages again. Sharing moves browser books into the selected local library.

<details>
<summary>Workspace crates</summary>

| Crate | Path | Description |
| --- | --- | --- |
| `rknit-api` | [core/api](core/api) | Shared content IR, source/renderer traits, and plugin contract |
| `rknit-core` | [core/core](core/core) | SQLite library storage, full-text search, and export coordinator |
| `rknit-sources` | [sources](sources) | Web source: page/image fetching, readability, math extraction, and TOC discovery |
| `rknit-plugins` | [plugins](plugins) | Ten built-in export formats implemented as Rust plugins |
| `rknit-ffi` | [bindings/ffi](bindings/ffi) | UniFFI bindings for Swift |
| `rknit-wasm` | [bindings/wasm](bindings/wasm) | WebAssembly bindings for JavaScript |
| `rknit` | [rknit](rknit) | CLI binary, MCP server, and Chrome native messaging host |

For authoring export plugins, see [plugins/README.md](plugins/README.md).

</details>

## License

Released under the [MIT License](LICENSE).

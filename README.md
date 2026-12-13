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

Install `rknit` with Cargo (requires a current stable Rust toolchain via [rustup](https://rustup.rs) and a C compiler for SQLite—Xcode Command Line Tools on macOS or `build-essential` on Debian/Ubuntu):

```bash
cargo install rknit
```

## Quick Start

Books are stored in a single SQLite library file. Set `--library` or `READKNIT_LIBRARY` to choose a library path (if unset, `rknit` shares the Mac app's default library):

```bash
export READKNIT_LIBRARY=~/books.sqlite
```

Discover a table of contents, fetch a book, and export it using the book ID printed by `fetch` (`1` below):

```bash
rknit toc https://doc.rust-lang.org/book/toc.html
rknit fetch --toc 1 https://doc.rust-lang.org/book/toc.html
rknit export 1 --epub rust-book.epub
```

Run `rknit help` for all commands (`list`, `show`, `search`, `read`, `edit`, `delete`, `tokenizers`, `retry`, `refetch`, `mcp`, `share`, `browser-host`) and `rknit help export` for all ten export formats. See [rknit/README.md](rknit/README.md) for command details and MCP client setup.

Only fetch content you are permitted to read and use.

## Clients

Every ReadKnit client runs on this engine:

| Client | Repository | Description |
| --- | --- | --- |
| `rknit` | [rknit](rknit) (this repo) | CLI tool, MCP server (`rknit mcp`), and Chrome native messaging host (`rknit browser-host`) |
| Chrome extension | [ReadKnit/chrome-extension](https://github.com/ReadKnit/chrome-extension) | Browser extension running the engine in WebAssembly with your browser session |
| Mac app | [ReadKnit/swiftui](https://github.com/ReadKnit/swiftui) | macOS app with library, New Book picker, and menu bar quick fetch |
| Swift package | [ReadKnit/swift](https://github.com/ReadKnit/swift) | Swift bindings for embedding the engine in Apple apps |

`rknit` and the Mac app share the same default library. The Chrome extension keeps its own browser library unless connected to a local library via `rknit share`.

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

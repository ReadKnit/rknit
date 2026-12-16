# rknit

`rknit` is ReadKnit's command-line tool, Model Context Protocol (MCP) server, and Chrome native messaging host. By default, CLI commands and MCP tools fetch pages over direct HTTP without browser cookies.

## Install

On macOS or Linux, install stable Rust and a C compiler, then run:

```bash
cargo install rknit
```

## Commands

| Command | Description |
|---|---|
| `toc <url>` | Lists discovered tables of contents for a page, numbered from 1 |
| `fetch <url>...` | Fetches pages into a new book and prints its ID (`--toc N <url>` fetches candidate `N`) |
| `list` | Lists all books in the library |
| `show <id>` | Displays a book's metadata, source origin, missing items, and section outline |
| `search <word>...` | Searches all books for sections matching every query word and prints excerpts |
| `read <id> <section>` | Prints a single section as Markdown |
| `edit <id>` | Updates a book's metadata (title, author, publisher, description, language) |
| `delete <id>` | Deletes a book from the library |
| `export <id>` | Exports a book using one format flag: `--epub`, `--markdown`, `--jsonl`, `--chunks`, `--obsidian`, `--textpack`, `--logseq`, `--roam`, `--notion`, or `--html` (multi-file formats are written as a `.zip` archive) |
| `tokenizers` | Lists supported embedding tokenizers (`--pull SPEC` downloads and caches one locally) |
| `retry <id>` | Retries missing pages and images for a book |
| `refetch <id>` | Re-fetches a book from its recorded source and replaces its content |
| `mcp` | Runs the MCP server over stdio for AI assistants |
| `share --extension ID` | Installs the native messaging host for Chrome, `--browser` (`chromium`, `edge`, `brave`), or `--into DIR` so the Chrome extension can share your local library (macOS and Linux) |
| `browser-host` | Native messaging host launched by the browser after `rknit share` |

Run `rknit help <command>` for full options.

```bash
rknit toc https://doc.rust-lang.org/book/
rknit fetch --toc 1 https://doc.rust-lang.org/book/
rknit export 1 --epub rust-book.epub
```

For a book with a scripted sidebar, try the book's home page or a chapter. Discovery reads inline links, HTML fallbacks in `<noscript>`, same-origin contents frames and links marked `rel="contents"` or `rel="toc"`, feeds, and sitemaps. If a site requires JavaScript, open the page in [ReadKnit for Chrome](https://github.com/ReadKnit/chrome-extension) or try the experimental `render-probe` feature on macOS or Linux.

Build from source with `cargo build -p rknit --features render-probe` to enable `--render` for `toc`, `fetch`, `retry` and `refetch`. These commands use an installed Chrome or Chromium in a temporary profile when you pass the flag. Set `READKNIT_BROWSER` to its absolute executable path if discovery fails. `fetch --render --jobs 2` allows two chapter tabs at once. The default is four. Each tab waits one second after load and can miss later changes. Images and MCP still use direct HTTP.

Pass the flag each time. Use `retry --render ID` for missing chapters. If a chapter was saved with only a loading message, `refetch --render --strict ID` rebuilds the book and leaves the original in place on a reported failure. Check the resulting text with `read`. A successful extraction can still be incomplete.

If a site requires verification in your existing browser session, use the Chrome extension and share the resulting book through Settings → MCP. The CLI reports recognized verification challenges without automatically retrying them, including those that use HTTP 429. During a fetch, ordinary rate limits with `Retry-After` pause new requests to that origin. If the delay exceeds 60 seconds, further requests to it are skipped for this fetch.

Command output is printed to `stdout` (pass `--json` for structured JSON), and fetch progress is printed to `stderr`. Fetches continue past individual page errors unless `--strict` is set.

## Library Path

`rknit` uses `--library FILE` first, then a nonempty `READKNIT_LIBRARY`. With neither set, the CLI, MCP server and `share` use the same rules.

- **macOS** uses `$HOME/Library/Application Support/org.ahmed.ReadKnitApp/library.sqlite`.
- **Linux** keeps using that file if it already exists. New libraries use `$XDG_DATA_HOME/readknit/library.sqlite`. If `XDG_DATA_HOME` is unset, empty or relative, the location is `$HOME/.local/share/readknit/library.sqlite`.

`rknit share` records the absolute path at registration. Run it again if you change libraries.

## MCP Server (`rknit mcp`)

`rknit mcp` runs a Model Context Protocol server over stdio, allowing AI assistants to discover tables of contents, fetch books, search and read sections, and export books.

**Tools:** `discover_toc`, `fetch`, `list_documents`, `get_document`, `read_section`, `search`, `update_details`, `delete_document`, `list_tokenizers`, `export`, `retry_missing`, and `refetch`.

### Access from a shared library

The Chrome extension can set an access list in the library file. Each MCP request checks the current list, including requests by document ID and exports. A filtered selection is read-only. An empty selection pauses access to books. The selection contains document IDs and includes subsequent edits to those books. New books require a new selection. Libraries without a scope retain full access.

Use the same updated binary for the browser host and all MCP servers. Restart older servers before sharing, as they do not enforce this setting. It applies to all MCP clients of this file. Direct CLI and file access remain unrestricted.

Example MCP client configuration:

```json
{
  "mcpServers": {
    "readknit": {
      "command": "rknit",
      "args": ["--library", "/path/to/library.sqlite", "mcp"]
    }
  }
}
```

`rknit mcp` fetches pages over direct HTTP without cookies. To give an assistant access to books fetched behind browser logins, connect the Chrome extension to your local library from Settings → MCP (`rknit share`).

## License

Released under the [MIT License](LICENSE).

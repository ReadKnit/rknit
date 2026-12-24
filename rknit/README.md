# rknit

`rknit` is ReadKnit's command-line tool, Model Context Protocol (MCP) server, and Chrome native messaging host. By default, CLI commands fetch pages over direct HTTP without browser cookies.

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
| `share --extension ID` | Installs the native messaging host for Chrome, `--browser` (`chromium`, `edge`, `brave`), or `--into DIR` so Chrome can answer read-only MCP requests (macOS and Linux) |
| `browser-host` | Native messaging host launched by the browser after `rknit share` |

Run `rknit help <command>` for full options. Replace the example URL below with your site's contents page and use the book ID returned by `fetch`.

```bash
site=http://atlas.example/night-sky/
rknit toc "$site"
rknit fetch --toc 1 "$site"
rknit export 1 --epub sky.epub
```

Section numbers start at 1 and run through the entire book, including nested chapters and appendices. For example, if the first chapter has two subsections, the next chapter is section 4. Headings within a page do not get their own section numbers.

When menus share a label, `refetch` uses the chapter URLs saved by `fetch --toc` to identify the selected menu. If the match is ambiguous or none of the saved URLs remain, the book stays unchanged. Older books may lack those URLs. Use `toc --pages` to check the menus and `fetch --toc N` to save a new book.

For a book with a scripted sidebar, try the book's home page or a chapter. Discovery reads inline links, HTML fallbacks in `<noscript>`, same-origin contents frames and links marked `rel="contents"` or `rel="toc"`, feeds, and sitemaps. If a site requires JavaScript, open the page in [ReadKnit for Chrome](https://github.com/ReadKnit/chrome-extension) or try the experimental `render-probe` feature on macOS or Linux.

Build from source with `cargo build -p rknit --features render-probe` to enable `--render` for `toc`, `fetch`, `retry` and `refetch`. These commands use an installed Chrome or Chromium in a temporary profile when you pass the flag. Set `READKNIT_BROWSER` to its absolute executable path if discovery fails. `fetch --render --jobs 2` allows two chapter tabs at once. The default is four. Each tab waits one second after load and can miss later changes. Images still use direct HTTP.

Pass the flag each time. Use `retry --render ID` for missing chapters. If a chapter was saved with only a loading message, `refetch --render --strict ID` rebuilds the book and leaves the original in place on a reported failure. Check the resulting text with `read`. A successful extraction can still be incomplete.

If a site requires verification in your existing browser session, use the Chrome extension and share the resulting book through Settings → MCP. The CLI reports recognized verification challenges without automatically retrying them, including those that use HTTP 429. During a fetch, ordinary rate limits with `Retry-After` pause new requests to that origin. If the delay exceeds 60 seconds, further requests to it are skipped for this fetch.

Command output is printed to `stdout` (pass `--json` for structured JSON), and fetch progress is printed to `stderr`. Fetches continue past individual page errors unless `--strict` is set.

## Library Path

`rknit` uses `--library FILE` first, then a nonempty `READKNIT_LIBRARY`. With neither set, the CLI and file-based MCP server use the same rules.

- **macOS** uses `$HOME/Library/Application Support/org.ahmed.ReadKnitApp/library.sqlite`.
- **Linux** keeps using that file if it already exists. New libraries use `$XDG_DATA_HOME/readknit/library.sqlite`. If `XDG_DATA_HOME` is unset, empty or relative, the location is `$HOME/.local/share/readknit/library.sqlite`.

## MCP Server (`rknit mcp`)

Use `list_documents` for IDs, titles, section counts and available authors, `get_document` for a nested outline, `read_section` for one section as Markdown, and `search` for ranked matches. Fetch, edit, delete, retry and export remain CLI commands.

### Chrome library

On macOS or Linux, run `rknit share --extension ID` with the ID shown in the extension’s **Settings → MCP**. Enable sharing there and choose books and tools. Use the displayed command to configure your client. The first shared profile is remembered. For another profile, append its ID after `--chrome`.

```json
{
  "mcpServers": {
    "readknit": {
      "command": "rknit",
      "args": ["mcp", "--chrome"]
    }
  }
}
```

Chrome also offers `list_collections` with no arguments. Each result contains a collection name (`name`) and its shared book IDs (`document_ids`). Collections without shared books are omitted. Pass the exact name to `list_documents` with `{"collection":"Research"}` or to `search` with `{"query":"climate","collection":"Research","limit":5}`. The limit applies after filtering. Omit `collection` to list or search all shared books.

Chrome answers each request while the browser is running and sharing is enabled. Local processes running under your account can use enabled tools on the selected books while sharing is on. The native host relays requests over a private Unix socket. Books stay in Chrome. Disabling access stops new reads. A disconnected profile returns an error and never falls back to a file.

### Local file

Run `rknit --library /path/to/library.sqlite mcp` to read an existing SQLite library, or omit `--library` to use the path rules above. The server opens the file read-only and honors any existing MCP access list. Books moved by an older extension remain in that file. Restart older servers to pick up the read-only tool set.

## License

Released under the [MIT License](LICENSE).

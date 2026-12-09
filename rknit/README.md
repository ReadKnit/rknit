# rknit

`rknit` is ReadKnit for the command line, for assistants, and for a browser extension. Each command calls the core directly. Pages download over plain HTTP, without a session. `rknit mcp` serves the library as a Model Context Protocol server. `rknit browser-host` serves it to the ReadKnit extension of a browser, once `rknit share` has installed it.

To install it:

```bash
cargo install rknit
```

## Commands

| Command | Description |
|---|---|
| `toc <url>` | Lists the tables of contents found for a page, numbered from 1 |
| `fetch <url>...` | Fetches pages into a new book and prints its id; `--toc N <url>` fetches the pages of table of contents N |
| `list` | Lists the books in the library |
| `show <id>` | Shows a book: its details, its origin, what it is missing, and its outline |
| `search <word>...` | Finds the sections of every book that contain every word, with the surrounding text |
| `read <id> <section>` | Prints one section as Markdown |
| `edit <id>` | Changes a book's details |
| `delete <id>` | Removes a book |
| `export <id>` | Writes a book as one file: `--epub FILE`, `--markdown FILE`, `--jsonl FILE`, `--chunks FILE`, `--obsidian FILE`, `--textpack FILE`, `--logseq FILE`, `--roam FILE`, `--notion FILE`, or `--html FILE`. A format with many files (Markdown, Obsidian, Logseq) is written as a `.zip` of a folder named after the book |
| `tokenizers` | Lists supported embedding tokenizers (`--pull SPEC` downloads and caches one) |
| `retry <id>` | Refetches the parts that a book is missing |
| `refetch <id>` | Refetches a book's pages in their current state and replaces the book's content |
| `mcp` | Serves the library to an assistant, as an MCP server over stdio |
| `share --extension ID` | Shares the library with the ReadKnit extension of a browser on this computer. The extension's Settings show the command with its id. The command installs the native messaging host for Chrome, for the browser named by `--browser` (`chromium`, `edge`, `brave`), or into the folder named by `--into`. The shared library is the one the command is given, as for any command. Available on macOS and Linux |
| `browser-host` | Serves the library to the extension over native messaging. This is the command that `share` sets the browser up to run |

`rknit help <command>` lists a command's options.

The following commands fetch a book from a table of contents and export it by the id that `fetch` prints (1 in this example):

```bash
rknit toc https://doc.rust-lang.org/book/toc.html
rknit fetch --toc 1 https://doc.rust-lang.org/book/toc.html
rknit export 1 --epub rust-book.epub
```

Results go to stdout (`--json` prints the engine's types as JSON). A fetch reports its progress on stderr. It continues past failures unless `--strict` is given.

## The library

The library is the file given by `--library FILE`, otherwise the file named by `READKNIT_LIBRARY`, otherwise the Mac app's (`~/Library/Application Support/org.ahmed.ReadKnitApp/library.sqlite`). By default, the command line and the app therefore work on the same books.

## For assistants

`rknit mcp` is a Model Context Protocol server over stdio (`src/mcp`). An assistant can find the pages of a site, fetch them into a book, read the book, search the library and export it.

Its tools: `discover_toc`, `fetch`, `list_documents`, `get_document`, `read_section`, `search`, `update_details`, `delete_document`, `list_tokenizers`, `export` (`epub`, `markdown`, `jsonl`, `chunks`, `obsidian`, `textpack`, `logseq`, `roam`, `notion`, `html`; each format is one file, and a format with many files is zipped), `retry_missing`, `refetch`. Responses are the engine's types as JSON; `read_section` responds with Markdown. A fetch continues past failures and returns them. It reports its progress to a client that requests it.

Configure the MCP client to run `rknit mcp`. `--library <path>` specifies the library file:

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

Pages download over plain HTTP, without a session. Books that the Chrome extension fetched with the user's sign-ins are in the library once the extension shares it. The extension's Settings show the `rknit share` command to run, and the shared file.

## For a browser's extension

`rknit browser-host` is a native messaging host (`src/browser`). The browser runs it for the extension, which then stores its books in this computer's library file. `rknit share --extension ID` installs it. The protocol is described in [CONTEXT.md](https://github.com/ReadKnit/rknit/blob/main/CONTEXT.md), under *The browser's host*.

## Tests

`cargo test -p rknit` tests:

- the commands and the MCP tools, against the handbook in the fixtures;
- the MCP protocol, over an in-memory pipe to the server and against the built `rknit mcp`;
- the built `rknit browser-host`, run the way `share` installs it and driven with the messages the extension sends.

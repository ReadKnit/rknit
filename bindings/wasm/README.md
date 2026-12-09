# rknit-wasm

ReadKnit for JavaScript, as WebAssembly through wasm-bindgen. It is the JavaScript counterpart of [rknit-ffi](../ffi), the binding for Swift. The Chrome extension ([chrome-extension](https://github.com/ReadKnit/chrome-extension)) runs it, installed as the npm package `rknit-wasm`.

- **`Library`**: `open(name)` stores the library in the origin private file system; `inMemory()` stores nothing. Its methods are `documents`, `outline`, `search`, `fetch`, `refetch`, `readMissing`, `exportPlugin` (a plugin's rendering, see [plugins](../../plugins)), `exportPlugins` (the output of several plugins as one zip), `updateDetails` and `deleteDocument`. For a read that runs separately from the library, it also has `store`, `document` (the document as a plugin receives it, with its images as `Uint8Array`s) and `storeMissingRead`.
- **`readPages`**, **`readPagesAgain`**, **`readMissingOf`**: run the read of a fetch without a library, in a separate worker. Each returns the document (with its images as `Uint8Array`s) for the library's worker to store. The library stays readable during the download, and stopping the worker cancels the fetch.
- **`exportPluginOf`**, **`exportPluginsOf`**: `exportPlugin` and `exportPlugins` for a document that the client holds, without a library. They are for a client whose library is stored elsewhere, as the extension's is once it is shared with ReadKnit on the computer.
- **A loader** may also do the following:
  - Throw an error with the HTTP `status` and the number of seconds that its `Retry-After` requested (`retryAfter`).
  - Implement `hold(site, seconds)`. The read calls it when it will send the site no requests for that many seconds or, when no seconds are given, no more requests in this read. A loader that started downloads ahead holds or drops them.
  - Provide `courtesy: {robots, refusals}`, which specifies what the read honors of a site's rules for programs: its `robots.txt`, and its waits and refusals. It is for debug builds. Without it, the read honors all of them.
- **A document** records the sites that reserved its pages from AI training or data mining when they were read (`reserved: [{site, file}]`). Its summary includes this too.
- **`pagesUnasked`**: like `pagesAgain`, for a check that no one requested (the check of a watched source). It throws, and downloads nothing more, when the site's `robots.txt` asks programs not to fetch the page that lists the pages.
- **`pagesAgain`**: returns the pages a document would be refetched from. It finds them from the document's source in its current state, without reading them, to determine which pages are new.
- **`discoverToc`**, **`linksInHtml`**, **`errorCodeForHttpStatus`**, **`checkPluginMetadata`**.
- The crate links no exporter. A browser client writes its formats, lays out its preview and checks its tokenizers with its own plugins.
- **The page implements** `PageLoader` (`page(url)`, `file(url)`) and `FetchObserver`. An observer with `wantsReadSoFar()` and `readSoFar(document)` is offered the document as read so far each time pages arrive. When it answers that it wants the document, it receives it and can store it while the read continues. If an observer throws, the fetch stops and fails with that error.

The core's types cross as plain objects, with their fields named as in the engine (`section_count`, `lang_code`).

Every call blocks, so the module runs in a dedicated worker, which waits for the page to load what the module requests. This requires `SharedArrayBuffer`, and therefore a cross-origin isolated page or extension.

On any target other than `wasm32`, the crate is empty.

## Build

[scripts/build_wasm.sh](../../scripts/build_wasm.sh) builds the module and its bindings (an ES module) into `generated/`, which git ignores, and packs them as the npm package `rknit-wasm` in `dist/`. If the Chrome extension's folder is next to this repository's folder (or at the path in `READKNIT_CHROME_DIR`), the script also installs the package there. The script requires the `wasm32-unknown-unknown` target, the `wasm-bindgen-cli` version that matches this crate's wasm-bindgen version, and LLVM (`brew install llvm`).

## Tests

Run the tests after building, from the repository's root. They use the binding from Node, as JavaScript code uses it, against the handbook in the fixtures.

```bash
node --test bindings/wasm/tests/
```

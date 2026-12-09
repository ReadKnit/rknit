# rknit-ffi

ReadKnit for Swift (and any language UniFFI generates bindings for). The crate only converts types: the core's types cross the boundary as records, and the calls are the core's calls.

- **`Library`**: the library's calls, plus `refetch` and the exports. Each export is written by the plugin for its format, from the plugins bundled with the app ([rknit-plugins](../../plugins)). The plugins receive the app's settings.
- **`discover_toc`**, **`links_in_html`**: for a New Book screen.
- **The app implements** `PageLoader` (returns a page's HTML or a file's bytes) and `FetchObserver` (receives a fetch's downloads and failures). Without a loader, downloads use plain HTTP.

Every call blocks until it completes, so call them off the main thread.

## Build

[scripts/build_xcframework.sh](../../scripts/build_xcframework.sh) builds the library, generates the Swift bindings and packages the library as `ReadKnitFFI.xcframework`, in `dist/`. The Swift package, [swift](https://github.com/ReadKnit/swift), runs the script on the engine version it specifies and uses both outputs.

## Tests

`cargo test -p rknit-ffi`.

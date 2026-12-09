# Notices

ReadKnit's engine is Copyright (c) 2019 Ahmed Ali and is released under the [MIT license](LICENSE).

## What it is built from

Every build of the engine (the `rknit` command, the MCP server, the framework for Swift, the module for JavaScript) contains the crates listed in `Cargo.lock`, each under its own license. [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md) lists them under the text of each license. `scripts/third_party.sh` regenerates that file when the engine is released, and the builds for the other clients include it together with this file.

- Most crates are under MIT, Apache-2.0, or both at the user's choice. The rest are under BSD, ISC, Zlib, Unicode-3.0, CDLA-Permissive-2.0 (the root certificates) and the OpenSSL license (part of `aws-lc-sys`).
- The following crates are under the Mozilla Public License 2.0 and are used unmodified, as published. Their source is at the address the list gives for each: `cssparser`, `cssparser-macros`, `dtoa-short`, `selectors`, and UniFFI (`uniffi` and its crates).
- No crate is under the GPL, the LGPL alone or the AGPL. `about.toml` lists the accepted licenses, and the script fails on a crate under any other license.

## What it downloads

- The pages and images that a user asks ReadKnit to fetch belong to their sites and their authors. ReadKnit grants no rights to them. [LEGAL.md](LEGAL.md) describes the user's responsibilities when fetching and exporting them.
- A tokenizer vocabulary, used for the embedding chunks, is downloaded from the location that the user or the client specifies. It belongs to its publisher and is subject to the terms it is published under. This repository contains no tokenizer vocabulary.

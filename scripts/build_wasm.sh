#!/bin/bash
# Builds ReadKnit for JavaScript: compiles `rknit-wasm` to WebAssembly and
# generates ES module bindings (`wasm-bindgen`) in `bindings/wasm/generated/`
# (gitignored, loaded by the binding's tests). Release builds also pack the
# npm tarball `dist/rknit-wasm-<version>.tgz`, which GitHub releases attach
# for the Chrome extension to install.
#
# When a Chrome extension checkout is present next to this directory
# (`../chrome-extension`, or `READKNIT_CHROME_DIR`), this script also updates
# it: debug builds copy the generated files into `extension/engine/generated/`,
# and release builds copy the tarball into `vendor/` and install it via npm.
#
# Requirements:
#   - `wasm32-unknown-unknown` target (`rustup target add wasm32-unknown-unknown`)
#   - `wasm-bindgen-cli` matching the crate's `wasm-bindgen` version
#   - `cargo-about` for generating third-party licenses (`cargo install cargo-about`)
#   - `npm` (for packing release tarballs)
#   - Homebrew LLVM (`brew install llvm`) — needed to compile SQLite's C code
#     with `llvm-ar` so `wasm-ld` gets a valid symbol index
#
# Usage:
#   scripts/build_wasm.sh          # release build + npm tarball
#   scripts/build_wasm.sh debug    # faster debug build
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
generated="${root}/bindings/wasm/generated"
profile=${1:-release}
if [ "${profile}" != "release" ] && [ "${profile}" != "debug" ]; then
  echo "usage: scripts/build_wasm.sh [debug]" >&2
  exit 2
fi

if ! llvm="$(brew --prefix llvm 2>/dev/null)/bin" || [ ! -x "${llvm}/clang" ]; then
  echo "LLVM is needed to build SQLite for WebAssembly: brew install llvm" >&2
  exit 1
fi
export CC_wasm32_unknown_unknown="${llvm}/clang"
export AR_wasm32_unknown_unknown="${llvm}/llvm-ar"

cd "${root}"
if [ "${profile}" == "debug" ]; then
  cargo build -p rknit-wasm --target wasm32-unknown-unknown
else
  cargo build --release -p rknit-wasm --target wasm32-unknown-unknown
fi

rm -rf "${generated}"
wasm-bindgen --target web --out-dir "${generated}" \
  "${root}/target/wasm32-unknown-unknown/${profile}/rknit_wasm.wasm"
echo "Built ReadKnit's WebAssembly module and bindings into ${generated}"

chrome="${READKNIT_CHROME_DIR:-${root}/../chrome-extension}"

if [ "${profile}" == "debug" ]; then
  if [ -d "${chrome}/extension" ]; then
    mkdir -p "${chrome}/extension/engine/generated"
    cp "${generated}/rknit_wasm.js" "${generated}/rknit_wasm_bg.wasm" "${chrome}/extension/engine/generated/"
    echo "Updated ${chrome}/extension/engine/generated (debug)"
  fi
  exit 0
fi

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "${root}/Cargo.toml" | head -1)
work=$(mktemp -d)
trap 'rm -rf "${work}"' EXIT
package="${work}/rknit-wasm"
mkdir -p "${package}"
cp "${generated}"/* "${root}/LICENSE" "${package}/"
cp "${root}/bindings/wasm/README.md" "${package}/README.md"
# Generate third-party license notices for rknit-wasm's wasm32 dependencies directly into the package.
"${root}/bindings/third_party.sh" bindings/wasm wasm32-unknown-unknown "${package}/THIRD-PARTY-LICENSES.md"
cat > "${package}/package.json" <<EOF
{
  "name": "rknit-wasm",
  "version": "${version}",
  "description": "ReadKnit WebAssembly engine for JavaScript (designed to run in a dedicated Web Worker)",
  "license": "MIT",
  "repository": { "type": "git", "url": "https://github.com/ReadKnit/rknit" },
  "type": "module",
  "main": "rknit_wasm.js",
  "types": "rknit_wasm.d.ts",
  "files": ["rknit_wasm.js", "rknit_wasm.d.ts", "rknit_wasm_bg.wasm", "rknit_wasm_bg.wasm.d.ts", "THIRD-PARTY-LICENSES.md"]
}
EOF
mkdir -p "${root}/dist"
(cd "${root}/dist" && npm pack --silent "${package}" > /dev/null)
echo "Packed dist/rknit-wasm-${version}.tgz"

if [ -d "${chrome}/extension" ]; then
  mkdir -p "${chrome}/vendor"
  cp "${root}/dist/rknit-wasm-${version}.tgz" "${chrome}/vendor/"
  (
    cd "${chrome}"
    rm -rf node_modules/rknit-wasm
    npm install --prefer-offline --no-audit --no-fund "file:vendor/rknit-wasm-${version}.tgz"
    npm run --silent postinstall
  )
  echo "Installed rknit-wasm ${version} into ${chrome}"
fi

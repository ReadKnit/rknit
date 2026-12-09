#!/bin/bash
# Builds ReadKnit for JavaScript. Compiles the Rust library to WebAssembly and
# generates its bindings (wasm-bindgen, an ES module) into
# bindings/wasm/generated, which git ignores and the binding's tests load. A
# release build also packs them as the npm package rknit-wasm, into
# dist/rknit-wasm-<version>.tgz. A release includes that package, and the
# Chrome extension installs it.
#
# If the Chrome extension's folder is next to this one (../chrome-extension,
# or the folder named by READKNIT_CHROME_DIR), the script also updates it. A
# debug build copies the module and its bindings into the extension's
# extension/engine/generated. A release build copies the package into the
# extension's vendor/ and installs it from there with npm, replacing the
# rknit-wasm in its node_modules.
#
# Requires the wasm32-unknown-unknown target (rustup target add
# wasm32-unknown-unknown), the wasm-bindgen-cli version that matches the
# crate's wasm-bindgen version, cargo-about for the release's license list
# (cargo install cargo-about), and LLVM (brew install llvm). LLVM is required
# because SQLite is C, and Apple's ar writes archives without the symbol index
# that wasm-ld needs.
#
#   scripts/build_wasm.sh          # release, and the npm package
#   scripts/build_wasm.sh debug    # debug, quicker to build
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

# The package includes the licenses of this build's dependencies.
"${root}/scripts/third_party.sh"

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "${root}/Cargo.toml" | head -1)
work=$(mktemp -d)
trap 'rm -rf "${work}"' EXIT
package="${work}/rknit-wasm"
mkdir -p "${package}"
cp "${generated}"/* "${root}/LICENSE" "${root}/NOTICE.md" "${root}/THIRD-PARTY-LICENSES.md" "${package}/"
cp "${root}/bindings/wasm/README.md" "${package}/README.md"
cat > "${package}/package.json" <<EOF
{
  "name": "rknit-wasm",
  "version": "${version}",
  "description": "ReadKnit for JavaScript: the engine as WebAssembly, run in a dedicated worker",
  "license": "MIT",
  "repository": { "type": "git", "url": "https://github.com/ReadKnit/rknit" },
  "type": "module",
  "main": "rknit_wasm.js",
  "types": "rknit_wasm.d.ts",
  "files": ["rknit_wasm.js", "rknit_wasm.d.ts", "rknit_wasm_bg.wasm", "rknit_wasm_bg.wasm.d.ts", "NOTICE.md", "THIRD-PARTY-LICENSES.md"]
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

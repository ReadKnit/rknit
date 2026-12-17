#!/bin/bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
generated="${root}/bindings/wasm/generated"
profile=${1:-release}
case "$profile" in
  debug) build=debug ;;
  browser|release) build=release ;;
  *) echo "usage: scripts/build_wasm.sh [debug|browser|release]" >&2; exit 2 ;;
esac

if [ -z "${CC_wasm32_unknown_unknown:-}" ] && command -v brew >/dev/null && llvm=$(brew --prefix llvm 2>/dev/null) && [ -x "$llvm/bin/clang" ]; then
  export CC_wasm32_unknown_unknown="$llvm/bin/clang"
  export AR_wasm32_unknown_unknown="${AR_wasm32_unknown_unknown:-$llvm/bin/llvm-ar}"
fi
export CC_wasm32_unknown_unknown="${CC_wasm32_unknown_unknown:-clang}"
export AR_wasm32_unknown_unknown="${AR_wasm32_unknown_unknown:-llvm-ar}"

cd "$root"
flags=(--locked -p rknit-wasm --target wasm32-unknown-unknown)
if [ "$build" = release ]; then flags+=(--release); fi
cargo build "${flags[@]}"
target="${CARGO_TARGET_DIR:-$root/target}"
wasm-bindgen --target web --out-dir "$generated" "$target/wasm32-unknown-unknown/$build/rknit_wasm.wasm"
echo "Built ReadKnit's WebAssembly module and bindings into $generated"

chrome="${READKNIT_CHROME_DIR:-${root}/../chrome-extension}"
if [ "$profile" = debug ]; then
  if [ -d "$chrome/extension" ]; then
    mkdir -p "$chrome/extension/engine/generated"
    cp "$generated/rknit_wasm.js" "$generated/rknit_wasm_bg.wasm" "$chrome/extension/engine/generated/"
  fi
  exit 0
fi

"$root/bindings/third_party.sh" bindings/wasm wasm32-unknown-unknown "$generated/THIRD-PARTY-LICENSES.md"
if [ "$profile" = browser ]; then exit 0; fi

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "${root}/Cargo.toml" | head -1)
work=$(mktemp -d)
trap 'rm -rf "${work}"' EXIT
package="${work}/rknit-wasm"
mkdir -p "${package}"
cp "${generated}"/* "${root}/LICENSE" "${package}/"
cp "${root}/bindings/wasm/README.md" "${package}/README.md"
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

if [ -d "$chrome/extension" ]; then
  mkdir -p "$chrome/extension/engine/generated"
  cp "$package/rknit_wasm.js" "$package/rknit_wasm_bg.wasm" "$package/THIRD-PARTY-LICENSES.md" "$chrome/extension/engine/generated/"
  echo "Installed rknit-wasm $version into $chrome"
fi

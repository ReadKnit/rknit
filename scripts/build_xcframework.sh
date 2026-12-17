#!/bin/bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
dist="${root}/dist"
profile=${1:-release}

cd "${root}"
if [ "${profile}" == "debug" ]; then
  cargo build -p rknit-ffi
else
  cargo build --release -p rknit-ffi
fi
built="${root}/target/${profile}"

work=$(mktemp -d)
trap 'rm -rf "${work}"' EXIT
cargo run --quiet -p rknit-ffi-bindgen -- \
  generate --library "${built}/librknit_ffi.dylib" --language swift --out-dir "${work}/bindings"

mkdir -p "${work}/headers"
cp "${work}/bindings/ReadKnitFFI.h" "${work}/headers/"
cp "${work}/bindings/ReadKnitFFI.modulemap" "${work}/headers/module.modulemap"

mkdir -p "${dist}"
rm -rf "${dist}/ReadKnitFFI.xcframework"
xcodebuild -create-xcframework \
  -library "${built}/librknit_ffi.a" -headers "${work}/headers" \
  -output "${dist}/ReadKnitFFI.xcframework" > /dev/null
cp "${work}/bindings/ReadKnit.swift" "${dist}/"
cp "${root}/LICENSE" "${dist}/ReadKnitFFI.xcframework/"
if command -v cargo-about > /dev/null 2>&1; then
  host_target=$(rustc -vV | awk '/^host:/ { print $2 }')
  "${root}/bindings/third_party.sh" bindings/ffi "${host_target}" "${dist}/ReadKnitFFI.xcframework/THIRD-PARTY-LICENSES.md"
fi
echo "Built dist/ReadKnitFFI.xcframework and dist/ReadKnit.swift"

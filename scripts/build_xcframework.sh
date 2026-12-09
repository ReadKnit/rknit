#!/bin/bash
# Builds ReadKnit for Swift: the Rust library as a binary framework, and the
# Swift bindings that UniFFI generates for it, into dist/. The Swift package
# (github.com/ReadKnit/swift) runs this script on the engine version it
# specifies and uses both outputs.
#
#   dist/ReadKnitFFI.xcframework   the static library, for macOS on Apple silicon
#   dist/ReadKnit.swift            the bindings
#
#   scripts/build_xcframework.sh          # release
#   scripts/build_xcframework.sh debug    # debug, quicker to build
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
# Ship the licenses of the framework's dependencies inside the framework. This
# copies the committed list. scripts/release.sh releases only when the
# committed list matches the build's list.
cp "${root}/LICENSE" "${root}/NOTICE.md" "${root}/THIRD-PARTY-LICENSES.md" "${dist}/ReadKnitFFI.xcframework/"
echo "Built dist/ReadKnitFFI.xcframework and dist/ReadKnit.swift"

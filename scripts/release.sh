#!/bin/bash
# Releases the engine. The script:
#
#   1. builds the engine for JavaScript (scripts/build_wasm.sh, which
#      regenerates the third-party licenses and packs the npm package
#      rknit-wasm);
#   2. creates the release v<version> of github.com/ReadKnit/rknit with the
#      package, tagged on that repository's current commit;
#   3. publishes the crates to crates.io from the repository at that tag.
#
# The version is the workspace version. The Chrome extension installs the
# engine from that release, and the Swift package builds it from that release.
#
# The script releases only what is committed and public. It stops when the
# code is not formatted (rustfmt.toml), when a file in this folder has
# uncommitted changes (including the THIRD-PARTY-LICENSES.md that the build
# regenerates), or when github.com/ReadKnit/rknit is not yet at this commit.
# A version is released once. `--replace` recreates its release and moves the
# tag to this commit.
#
# If the Chrome extension's folder is next to this one, the build installs
# the package into it. This changes the extension's package-lock.json, which
# records the package's checksum, and the change is left uncommitted for you
# to commit.
#
# Requires everything scripts/build_wasm.sh requires, the GitHub CLI signed
# in to an account with write access to the repository, and cargo signed in
# to crates.io (cargo login).
#
#   scripts/release.sh             # the workspace's version, not yet released
#   scripts/release.sh --replace   # replaces the version's existing release
set -euo pipefail

repository=ReadKnit/rknit
replace=0
if [ "${1:-}" == "--replace" ]; then
  replace=1
elif [ $# -gt 0 ]; then
  echo "usage: scripts/release.sh [--replace]" >&2
  exit 2
fi

root=$(cd "$(dirname "$0")/.." && pwd)
cd "${root}"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
tag="v${version}"

if gh release view "${tag}" --repo "${repository}" > /dev/null 2>&1 && [ "${replace}" -eq 0 ]; then
  echo "${tag} is released: raise the version in Cargo.toml, or make it again with --replace" >&2
  exit 1
fi

if ! cargo fmt --all -- --check > /dev/null; then
  echo "The code is not formatted: cargo fmt --all" >&2
  exit 1
fi
scripts/build_wasm.sh

# This folder is either the repository itself or its folder in ReadKnit's
# workspace.
if [ -n "$(git status --porcelain -- .)" ]; then
  echo "Files here are changed: commit them, and release once ${repository} has the commit" >&2
  git status --short -- . >&2
  exit 1
fi
here=$(git rev-parse "HEAD:$(git rev-parse --show-prefix)")
published=$(gh api "repos/${repository}/commits/HEAD" --jq '.sha + " " + .commit.tree.sha')
commit=${published% *}
if [ "${published#* }" != "${here}" ]; then
  echo "${repository} is not at this commit: push, and release once it is" >&2
  exit 1
fi

if [ "${replace}" -eq 1 ]; then
  gh release delete "${tag}" --repo "${repository}" --cleanup-tag --yes 2> /dev/null || true
  # Also delete a tag that has no release, so that it moves too.
  gh api --silent -X DELETE "repos/${repository}/git/refs/tags/${tag}" 2> /dev/null || true
fi
gh release create "${tag}" "dist/rknit-wasm-${version}.tgz" --repo "${repository}" \
  --target "${commit}" --title "${tag}" \
  --notes "ReadKnit ${version}. \`rknit-wasm-${version}.tgz\` is the engine for JavaScript, the npm package the Chrome extension installs."
echo "Released ${tag} of ${repository} at ${commit}"

# Publish the crates from a checkout of the repository at the tag, so that
# each crate records the repository commit it was built from. A version that
# is already on crates.io is left unchanged.
if curl --silent --fail --output /dev/null -A "rknit-release" "https://crates.io/api/v1/crates/rknit/${version}"; then
  echo "The crates are on crates.io at ${version} already"
else
  checkout=$(mktemp -d)
  trap 'rm -rf "${checkout}"' EXIT
  git clone --quiet --depth 1 --branch "${tag}" "https://github.com/${repository}" "${checkout}/rknit"
  (cd "${checkout}/rknit" && cargo publish --workspace)
  echo "Published the crates at ${version}"
fi

chrome="${READKNIT_CHROME_DIR:-${root}/../chrome-extension}"
if [ -d "${chrome}" ] && [ -n "$(git -C "${chrome}" status --porcelain -- package-lock.json)" ]; then
  echo "Commit ${chrome}/package-lock.json: it names the package just released"
fi

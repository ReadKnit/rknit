#!/bin/bash
# Releases the ReadKnit engine for the current workspace version:
#
#   1. Builds the WebAssembly engine (`scripts/build_wasm.sh`, which generates
#      `THIRD-PARTY-LICENSES.md` into the package and packs `rknit-wasm`).
#   2. Creates GitHub release `v<version>` on `github.com/ReadKnit/rknit` at
#      the current commit with the npm tarball attached.
#   3. Publishes workspace crates to crates.io from a clean checkout of that tag.
#
# Only committed, publicly mirrored code is released. The script aborts if
# `cargo fmt --all -- --check` fails, if this directory has uncommitted changes,
# or if `github.com/ReadKnit/rknit` has not yet synced to the current commit. Each
# version is released once; `--replace` recreates the GitHub release and moves
# the tag to the current commit (crates already on crates.io are skipped).
#
# If a Chrome extension checkout exists next to this directory (or at
# `READKNIT_CHROME_DIR`), `build_wasm.sh` installs the tarball there, leaving
# `package.json` and `package-lock.json` updated for you to commit.
#
# Requirements: everything required by `scripts/build_wasm.sh`, an
# authenticated GitHub CLI (`gh`) with write access to the repository, and
# `cargo login` credentials for crates.io.
#
# Usage:
#   scripts/release.sh             # release a new workspace version
#   scripts/release.sh --replace   # recreate an existing GitHub release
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
  echo "Tag ${tag} is already released: bump the version in Cargo.toml, or re-run with --replace" >&2
  exit 1
fi

if ! cargo fmt --all -- --check > /dev/null; then
  echo "Code is not formatted: run \`cargo fmt --all\`" >&2
  exit 1
fi
scripts/build_wasm.sh

# Works whether this directory is a standalone repo or a subdirectory of a monorepo.
if [ -n "$(git status --porcelain -- .)" ]; then
  echo "Working tree has uncommitted changes: commit them and wait for ${repository} to sync before releasing" >&2
  git status --short -- . >&2
  exit 1
fi
# Strip `.member` (present only in the monorepo) so the tree matches the mirrored repo.
here=$(git ls-tree --full-tree "$(git rev-parse "HEAD:$(git rev-parse --show-prefix)")" | awk -F '\t' '$2 != ".member"' | git mktree)
published=$(gh api "repos/${repository}/commits/HEAD" --jq '.sha + " " + .commit.tree.sha')
commit=${published% *}
if [ "${published#* }" != "${here}" ]; then
  echo "${repository} does not match this commit yet: push and retry once synced" >&2
  exit 1
fi

if [ "${replace}" -eq 1 ]; then
  gh release delete "${tag}" --repo "${repository}" --cleanup-tag --yes 2> /dev/null || true
  # Also remove an orphaned tag with no release so the tag moves to the new commit.
  gh api --silent -X DELETE "repos/${repository}/git/refs/tags/${tag}" 2> /dev/null || true
fi
gh release create "${tag}" "dist/rknit-wasm-${version}.tgz" --repo "${repository}" \
  --target "${commit}" --title "${tag}" \
  --notes "ReadKnit ${version}. \`rknit-wasm-${version}.tgz\` is the WebAssembly engine npm package for the Chrome extension."
echo "Released ${tag} on ${repository} at ${commit}"

# Publish crates from a clean checkout of the release tag so each crate records
# its exact commit. Versions already on crates.io are left unchanged.
if curl --silent --fail --output /dev/null -A "rknit-release" "https://crates.io/api/v1/crates/rknit/${version}"; then
  echo "Crates version ${version} is already published on crates.io"
else
  checkout=$(mktemp -d)
  trap 'rm -rf "${checkout}"' EXIT
  git clone --quiet --depth 1 --branch "${tag}" "https://github.com/${repository}" "${checkout}/rknit"
  (cd "${checkout}/rknit" && cargo publish --workspace)
  echo "Published workspace crates at version ${version}"
fi

chrome="${READKNIT_CHROME_DIR:-${root}/../chrome-extension}"
if [ -d "${chrome}" ] && [ -n "$(git -C "${chrome}" status --porcelain -- package.json package-lock.json)" ]; then
  echo "Commit ${chrome}/package.json and ${chrome}/package-lock.json to record the released package"
fi

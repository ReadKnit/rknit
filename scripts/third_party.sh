#!/bin/bash
# Generates THIRD-PARTY-LICENSES.md: the engine's dependencies, as listed in
# Cargo.lock, grouped under the text of each license. The release build of the
# JavaScript package runs this script (scripts/build_wasm.sh), and
# scripts/release.sh refuses to release when the committed list is out of date.
# The script fails on a crate whose license about.toml does not accept.
#
# Requires cargo-about (`cargo install cargo-about`).
set -euo pipefail

cd "$(dirname "$0")/.."

# The cargo-about template is written here so that this script alone defines
# the list's layout.
template=$(mktemp -d)/third_party.hbs
trap 'rm -rf "$(dirname "${template}")"' EXIT
cat > "${template}" <<'TEMPLATE'
# Third-party licenses

The engine is built from the crates below, each under the license it is listed with. They are in every build of it: the `rknit` command, the MCP server, the framework for Swift and the module for JavaScript. Written by `scripts/third_party.sh` from `Cargo.lock`; ReadKnit's own crates, under [MIT](LICENSE), are left out.

{{#each overview}}
- [{{{name}}}](#{{id}})
{{/each}}

{{#each licenses}}
## <a id="{{id}}"></a>{{{name}}}

{{#each used_by}}
{{#unless (eq crate.repository "https://github.com/ReadKnit/rknit")}}
- [{{crate.name}} {{crate.version}}]({{#if crate.repository}}{{crate.repository}}{{else}}https://crates.io/crates/{{crate.name}}{{/if}})
{{/unless}}
{{/each}}

```
{{{text}}}
```

{{/each}}
TEMPLATE

cargo about generate --locked "${template}" -o THIRD-PARTY-LICENSES.md
# Remove a license section that has no crate left under it. Only ReadKnit's
# own crates use that license text (its LICENSE), and they are left out.
perl -0pi -e 's/^## <a id=[^\n]*\n(?:(?!^## <a id=|^- \[).)*?```\n.*?\n```\n\n//msg' THIRD-PARTY-LICENSES.md
echo "Wrote THIRD-PARTY-LICENSES.md"

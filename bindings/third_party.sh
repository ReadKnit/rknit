#!/bin/bash
# Generates THIRD-PARTY-LICENSES.md for a compiled binding binary (rknit-wasm
# or rknit-ffi), grouping its non-dev third-party dependencies for the target
# triple under their license texts. Fails if any crate uses a license not
# allowed by bindings/about.toml.
#
# Requires cargo-about (`cargo install cargo-about`).
#
# Usage:
#   bindings/third_party.sh <binding_dir> <target_triple> <output_path>
#
# Example:
#   bindings/third_party.sh bindings/wasm wasm32-unknown-unknown dist/THIRD-PARTY-LICENSES.md
set -euo pipefail

if [ $# -ne 3 ]; then
  echo "usage: bindings/third_party.sh <binding_dir> <target_triple> <output_path>" >&2
  exit 2
fi

bindings=$(cd "$(dirname "$0")" && pwd)
root=$(cd "${bindings}/.." && pwd)

case "$1" in
  /*) crate_dir="$1" ;;
  *) crate_dir="${root}/$1" ;;
esac
manifest="${crate_dir}/Cargo.toml"
if [ ! -f "${manifest}" ]; then
  echo "Binding manifest not found: ${manifest}" >&2
  exit 1
fi
crate_name=$(sed -n 's/^name = "\(.*\)"/\1/p' "${manifest}" | head -1)
target="$2"

out="$3"
case "${out}" in
  /*) ;;
  *) out="${PWD}/${out}" ;;
esac
mkdir -p "$(dirname "${out}")"

work=$(mktemp -d)
trap 'rm -rf "${work}"' EXIT

# Scope cargo-about to the target triple of this binding build.
config="${work}/about.toml"
cp "${bindings}/about.toml" "${config}"
printf '\ntargets = ["%s"]\n' "${target}" >> "${config}"

template="${work}/third_party.hbs"
printf '# Third-Party Licenses\n\nThis build of `%s` (`%s`) incorporates the third-party crates listed below, each under its respective license. MPL-2.0 crates are used unmodified as published, with upstream source links below. Generated from `Cargo.lock` by `bindings/third_party.sh`; ReadKnit'\''s own crates (licensed under [MIT](LICENSE)) are excluded.\n\n' "${crate_name}" "${target}" > "${template}"
cat >> "${template}" <<'TEMPLATE'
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

cd "${root}"
cargo about generate --locked --config "${config}" --manifest-path "${manifest}" "${template}" -o "${out}"
# Remove any license section left with no third-party crates (ReadKnit's own MIT crates are excluded above).
perl -0pi -e 's/^## <a id=[^\n]*\n(?:(?!^## <a id=|^- \[).)*?```\n.*?\n```\n\n//msg' "${out}"
# Keep each SPDX anchor id unique: multiple crates with distinct copyright texts
# share an id, so keep <a id="..."> only on the first section for each id.
perl -pi -e 's/^(## )<a id="([^"]+)"><\/a>/$seen{$2}++ ? $1 : "$1<a id=\"$2\"><\/a>"/e' "${out}"
echo "Wrote ${out}"

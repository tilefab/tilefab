#!/usr/bin/env bash
# Set the version of one crate by hand, or tag published crates (see "Versions and releases"
# in CONTRIBUTING.md):
#
#   tools/bump_version.sh CRATE minor|major|patch|X.Y.Z   # in the work tree, current branch
#   tools/bump_version.sh --tag CRATE...                  # on main: tag CRATE-vX.Y.Z, push
#
# Each crate has its own version. The pre-commit hook (tools/auto_version.py) raises the patch
# number of each crate a commit changes; this tool is for the rest, typically `minor` for a
# breaking change in 0.x (0.1 → 0.2). It sets `[package].version` in the crate's Cargo.toml,
# updates its entry in Cargo.lock (and fuzz/Cargo.lock when listed there), and, when the major
# or minor number changes, its requirement in `[workspace.dependencies]` of the root Cargo.toml
# and, for `tilefab`, the `tilefab = "X.Y"` snippets of the documentation. It neither commits
# nor creates a branch: commit it with the change. The hook keeps a version that already
# differs from HEAD, so it is not raised again.
#
# `--tag`, after publishing on crates.io (`cargo publish -p CRATE`), creates the annotated
# `CRATE-vX.Y.Z` tag of each named crate's current version on an up-to-date main and pushes it.

set -euo pipefail

cd "$(dirname "$0")/.."

die() {
    echo "error: $*" >&2
    exit 1
}

usage() {
    sed -n '5,6p' "$0" | sed 's/^# *//' >&2
    exit 2
}

# A key of the `[package]` table of the Cargo.toml $1: `name` or `version`.
package_field() {
    awk -v key="$2" '/^\[package\]/ { in_package = 1; next }
         /^\[/ { in_package = 0 }
         in_package && $0 ~ "^" key " *= *\"" { gsub(/^[^"]*"|".*$/, ""); print; exit }' "$1"
}

# The directory of the workspace member named $1: `members` of the root Cargo.toml.
crate_dir() {
    local member
    for member in $(sed -n '/^members = \[/,/^\]/s/^ *"\([^"]*\)",*$/\1/p' Cargo.toml); do
        if [[ "$(package_field "$member/Cargo.toml" name)" == "$1" ]]; then
            echo "$member"
            return
        fi
    done
    die "no workspace member named '$1'"
}

is_version() {
    [[ "$1" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]
}

# Whether version $1 is greater than version $2 (both X.Y.Z).
version_gt() {
    local a b i
    IFS=. read -r -a a <<<"$1"
    IFS=. read -r -a b <<<"$2"
    for i in 0 1 2; do
        ((a[i] > b[i])) && return 0
        ((a[i] < b[i])) && return 1
    done
    return 1
}

tag_crates() {
    (($# > 0)) || usage
    [[ "$(git branch --show-current)" == "main" ]] || die "tag from main (git switch main)"
    [[ -z "$(git status --porcelain)" ]] || die "the work tree has uncommitted changes"
    git fetch --quiet --tags origin main
    [[ "$(git rev-parse HEAD)" == "$(git rev-parse origin/main)" ]] ||
        die "main is not at origin/main (git pull --ff-only)"
    local crate version tags=()
    for crate in "$@"; do
        version=$(package_field "$(crate_dir "$crate")/Cargo.toml" version)
        if git rev-parse --quiet --verify "refs/tags/$crate-v$version" >/dev/null; then
            die "tag $crate-v$version already exists"
        fi
        tags+=("$crate-v$version")
    done
    for tag in "${tags[@]}"; do
        git tag -a "$tag" -m "${tag%-v*} ${tag##*-v}"
    done
    git push origin "${tags[@]}"
    echo "Tagged and pushed: ${tags[*]}"
}

bump_crate() {
    local crate="$1" level="$2" dir manifest current new major minor patch
    dir=$(crate_dir "$crate")
    manifest="$dir/Cargo.toml"
    current=$(package_field "$manifest" version)
    is_version "$current" || die "$manifest: unexpected version '$current'"
    IFS=. read -r major minor patch <<<"$current"
    case "$level" in
        patch) new="$major.$minor.$((patch + 1))" ;;
        minor) new="$major.$((minor + 1)).0" ;;
        major) new="$((major + 1)).0.0" ;;
        *)
            is_version "$level" || usage
            version_gt "$level" "$current" || die "$level is not greater than the current version $current"
            new="$level"
            ;;
    esac
    echo "==> $crate: $current → $new"

    # `version` of `[package]` only: the dependency tables have their own `version` keys.
    awk -v new="$new" '/^\[package\]/ { in_package = 1 }
         /^\[/ && !/^\[package\]/ { in_package = 0 }
         in_package && !done && /^version *= *"/ { sub(/"[^"]*"/, "\"" new "\""); done = 1 }
         { print }' "$manifest" >"$manifest.tmp"
    mv "$manifest.tmp" "$manifest"

    # The requirements on this crate (`"X.Y"`, or `"X.Y.Z"` when a crate needs an API added in
    # a patch release), and the documentation snippets of the façade.
    local old_req="${current%.*}" new_req="${new%.*}"
    if [[ "$old_req" != "$new_req" ]]; then
        local escaped="${old_req//./\\.}"
        sed -E -i.bak "s/^($crate = \{ path = \"[^\"]+\", version = )\"$escaped(\.[0-9]+)?\"/\1\"$new_req\"/" Cargo.toml
        rm Cargo.toml.bak
        if [[ "$crate" == "tilefab" ]]; then
            local pattern="tilefab = (\{ *version = )?\"$escaped\"" files file
            files=$(git grep -l -E "$pattern" -- ':!CHANGELOG.md' ':!tools/bump_version.sh' || true)
            for file in $files; do
                sed -E -i.bak "s/(tilefab = (\{ *version = )?)\"$escaped\"/\1\"$new_req\"/g" "$file"
                rm "$file.bak"
                echo "    Updated $file (tilefab = \"$new_req\")"
            done
        fi
    fi

    # The lock entries: this crate's version, nothing else (offline, no resolution).
    cargo update --quiet --offline -p "$crate"
    if grep -q "^name = \"$crate\"$" fuzz/Cargo.lock; then
        cargo update --quiet --offline --manifest-path fuzz/Cargo.toml -p "$crate"
    fi

    git diff --stat
    echo "$crate $new set in the work tree, not committed."
}

case "${1:-}" in
    -h | --help | "") usage ;;
    --tag)
        shift
        tag_crates "$@"
        ;;
    *)
        [[ $# -eq 2 ]] || usage
        bump_crate "$1" "$2"
        ;;
esac

#!/usr/bin/env bash
# Bump the version shared by every crate, or tag it (see "Releasing" in CONTRIBUTING.md):
#
#   tools/bump_version.sh patch|minor|major   # in the work tree, on the current branch
#   tools/bump_version.sh X.Y.Z               # same, with an explicit version
#   tools/bump_version.sh --tag               # on main: tag the current version and push the tag
#
# The bump sets the version in the root Cargo.toml (`[workspace.package]` and
# `[workspace.dependencies]`), Cargo.lock and fuzz/Cargo.lock, turns the `[Unreleased]` section
# of CHANGELOG.md into `[X.Y.Z] - date` (with its comparison link), and updates the
# `tilefab = "X.Y"` snippets of the documentation. It neither commits nor creates a branch:
# the changes are left in the work tree, to commit with the rest.
#
# `--tag` creates the annotated `vX.Y.Z` tag of the current version on an up-to-date main
# (after the merge of the bump) and pushes it. Publishing on crates.io stays a separate step
# (`cargo publish --workspace`).
#
# The level is a decision: in 0.x, a breaking change needs `minor` (0.1 → 0.2), anything else
# `patch`. tools/ci.sh (and so the CI) checks it with cargo-semver-checks against the last
# `v*` tag.
#
# Requires cargo-release 1.1.7 (`cargo install --locked cargo-release@1.1.7`), for the version
# bump and the CHANGELOG replacements (set in `[package.metadata.release]` of
# crates/tilefab/Cargo.toml).

set -euo pipefail

cd "$(dirname "$0")/.."

die() {
    echo "error: $*" >&2
    exit 1
}

usage() {
    sed -n '4,6p' "$0" | sed 's/^# *//' >&2
    exit 2
}

# The version of `[workspace.package]` in the root Cargo.toml.
workspace_version() {
    awk '/^\[workspace\.package\]/ { in_package = 1; next }
         /^\[/ { in_package = 0 }
         in_package && /^version *=/ { gsub(/^[^"]*"|".*$/, ""); print; exit }' Cargo.toml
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

# Fail if the tag already exists locally.
require_new_tag() {
    if git rev-parse --quiet --verify "refs/tags/$1" >/dev/null; then
        die "tag $1 already exists"
    fi
}

tag_version() {
    [[ "$(git branch --show-current)" == "main" ]] || die "tag from main (git switch main)"
    [[ -z "$(git status --porcelain)" ]] || die "the work tree has uncommitted changes"
    git fetch --quiet --tags origin main
    [[ "$(git rev-parse HEAD)" == "$(git rev-parse origin/main)" ]] ||
        die "main is not at origin/main (git pull --ff-only)"
    local version tag
    version=$(workspace_version)
    tag="v$version"
    require_new_tag "$tag"
    git tag -a "$tag" -m "tilefab $version"
    git push origin "$tag"
    cat <<EOF

Tagged and pushed $tag. To publish the crates on crates.io (cannot be undone):
  cargo publish --workspace --dry-run
  cargo publish --workspace
EOF
}

bump_version() {
    command -v cargo-release >/dev/null 2>&1 ||
        die "cargo-release is not installed (cargo install --locked cargo-release@1.1.7)"
    local current new major minor patch
    current=$(workspace_version)
    is_version "$current" || die "unexpected workspace version: '$current'"
    IFS=. read -r major minor patch <<<"$current"
    case "$1" in
        patch) new="$major.$minor.$((patch + 1))" ;;
        minor) new="$major.$((minor + 1)).0" ;;
        major) new="$((major + 1)).0.0" ;;
        *)
            is_version "$1" || usage
            version_gt "$1" "$current" || die "$1 is not greater than the current version $current"
            new="$1"
            ;;
    esac
    require_new_tag "v$new"
    echo "==> $current → $new"

    if ! awk '/^## \[Unreleased\]$/ { in_section = 1; next }
              /^## \[/ { in_section = 0 }
              in_section && NF { found = 1 }
              END { exit !found }' CHANGELOG.md; then
        echo "warning: the [Unreleased] section of CHANGELOG.md is empty: the [$new] section will be too" >&2
    fi

    # Its warnings are expected here: the branch may not be pushed yet (`push target … doesn't
    # exist`), and the work tree has uncommitted changes (the bump itself, at least).
    local branch
    branch=$(git branch --show-current)
    cargo release version "$new" --execute --no-confirm ${branch:+--allow-branch "$branch"}
    cargo release replace --execute --no-confirm ${branch:+--allow-branch "$branch"}
    # The fuzz crate (fuzz/, outside the workspace) has its own Cargo.lock, which records the
    # versions of the workspace crates it depends on: update them, and nothing else.
    local fuzz_deps=() crate
    for crate in $(sed -n 's/^name = "\(tilefab[a-z-]*\)"$/\1/p' fuzz/Cargo.lock); do
        [[ "$crate" != "tilefab-fuzz" ]] && fuzz_deps+=(-p "$crate")
    done
    if ((${#fuzz_deps[@]})); then
        cargo update --offline --manifest-path fuzz/Cargo.toml "${fuzz_deps[@]}"
    fi

    # The dependency snippets of the documentation (`tilefab = "X.Y"`, and the same with
    # `{ version = … }`) name the major and minor versions: update them when those change.
    local old_req="${current%.*}" new_req="${new%.*}"
    if [[ "$old_req" != "$new_req" ]]; then
        local pattern="tilefab = (\{ *version = )?\"${old_req//./\\.}\""
        local files file
        files=$(git grep -l -E "$pattern" -- ':!CHANGELOG.md' ':!tools/bump_version.sh' || true)
        for file in $files; do
            sed -E -i.bak "s/(tilefab = (\{ *version = )?)\"${old_req//./\\.}\"/\1\"$new_req\"/g" "$file"
            rm "$file.bak"
            echo "    Updated $file (tilefab = \"$new_req\")"
        done
    fi

    echo
    git diff --stat
    echo "Version $new set in the work tree, not committed."
}

[[ $# -eq 1 ]] || usage
case "$1" in
    -h | --help) usage ;;
    --tag) tag_version ;;
    *) bump_version "$1" ;;
esac

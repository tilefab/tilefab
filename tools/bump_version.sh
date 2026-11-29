#!/usr/bin/env bash
# Prepare a release, then tag it once merged (see "Releasing" in CONTRIBUTING.md):
#
#   tools/bump_version.sh patch|minor|major   # from an up-to-date main
#   tools/bump_version.sh X.Y.Z               # same, with an explicit version
#   tools/bump_version.sh --tag               # after the merge, from an up-to-date main
#
# The first form creates a `release-X.Y.Z` branch, where it bumps the version shared by every
# crate (root Cargo.toml, `[workspace.package]` and `[workspace.dependencies]`, and Cargo.lock),
# updates fuzz/Cargo.lock, turns the `[Unreleased]` section of CHANGELOG.md into
# `[X.Y.Z] - date` (with its comparison link), updates the `tilefab = "X.Y"` snippets of the
# documentation, runs tools/ci.sh, and commits. It neither pushes nor opens the pull request: the next commands are printed.
# `--tag` creates the annotated `vX.Y.Z` tag on the merged release commit and pushes it.
# Publishing on crates.io stays a separate step (`cargo publish --workspace`).
#
# The level is a decision: in 0.x, a breaking change needs `minor` (0.1 → 0.2), anything else
# `patch`. tools/ci.sh checks it with cargo-semver-checks against the last `v*` tag.
#
# Requires cargo-release 1.1.7 (`cargo install --locked cargo-release@1.1.7`), for the version
# bump and the CHANGELOG replacements (set in `[package.metadata.release]` of
# crates/tilefab/Cargo.toml), and what tools/ci.sh requires.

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

# Fail unless the work tree is clean and on `main`, at the same commit as `origin/main`.
require_up_to_date_main() {
    [[ -z "$(git status --porcelain)" ]] || die "the work tree has uncommitted changes"
    [[ "$(git branch --show-current)" == "main" ]] || die "run it from main (git switch main)"
    git fetch --quiet origin main
    [[ "$(git rev-parse HEAD)" == "$(git rev-parse origin/main)" ]] ||
        die "main is not at origin/main (git pull --ff-only)"
}

# Fail if the tag already exists, locally or on origin.
require_new_tag() {
    if git rev-parse --quiet --verify "refs/tags/$1" >/dev/null ||
        [[ -n "$(git ls-remote --tags origin "refs/tags/$1")" ]]; then
        die "tag $1 already exists"
    fi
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

tag_release() {
    require_up_to_date_main
    local version tag
    version=$(workspace_version)
    tag="v$version"
    require_new_tag "$tag"
    grep -q "^## \[$version\] - " CHANGELOG.md ||
        die "CHANGELOG.md has no [$version] section: is the release pull request merged?"
    git tag -a "$tag" -m "tilefab $version"
    git push origin "$tag"
    cat <<EOF

Tagged and pushed $tag. To publish the crates on crates.io (cannot be undone):
  cargo publish --workspace --dry-run
  cargo publish --workspace
EOF
}

prepare_release() {
    command -v cargo-release >/dev/null 2>&1 ||
        die "cargo-release is not installed (cargo install --locked cargo-release@1.1.7)"
    require_up_to_date_main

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
    # Something to release: at least one non-blank line in `[Unreleased]`.
    awk '/^## \[Unreleased\]$/ { in_section = 1; next }
         /^## \[/ { in_section = 0 }
         in_section && NF { found = 1 }
         END { exit !found }' CHANGELOG.md ||
        die "the [Unreleased] section of CHANGELOG.md is empty: nothing to release"

    local branch="release-$new"
    echo "==> $current → $new, on the new branch $branch"
    git switch --quiet -c "$branch"
    trap 'echo "error: release $new not prepared. To start over: git restore . && git switch main && git branch -D $branch" >&2' ERR

    # Its warnings are expected here: the branch is not pushed yet (`push target … doesn't
    # exist`), and the replacements run on the uncommitted bump (`uncommitted changes`).
    cargo release version "$new" --execute --no-confirm
    cargo release replace --execute --no-confirm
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
        local files
        files=$(git grep -l -E "$pattern" -- ':!CHANGELOG.md' ':!tools/bump_version.sh' || true)
        for file in $files; do
            sed -E -i.bak "s/(tilefab = (\{ *version = )?)\"${old_req//./\\.}\"/\1\"$new_req\"/g" "$file"
            rm "$file.bak"
            echo "    Updated $file (tilefab = \"$new_req\")"
        done
        if git grep -n -E "$pattern" -- ':!CHANGELOG.md' ':!tools/bump_version.sh'; then
            echo "error: the snippets above still name tilefab $old_req" >&2
            false
        fi
    fi

    git diff --stat
    echo "==> tools/ci.sh"
    tools/ci.sh

    git commit --quiet -am "release $new"
    trap - ERR
    cat <<EOF

Release $new committed on $branch. Next:
  git push -u origin $branch
  gh pr create --fill
then, once the pull request is merged with a green CI:
  git switch main && git pull --ff-only && tools/bump_version.sh --tag
EOF
}

[[ $# -eq 1 ]] || usage
case "$1" in
    -h | --help) usage ;;
    --tag) tag_release ;;
    *) prepare_release "$1" ;;
esac

#!/usr/bin/env bash
# Bump the version shared by every crate, then tag the release once merged (see "Releasing" in
# CONTRIBUTING.md):
#
#   tools/bump_version.sh patch|minor|major   # on the branch of a change, or from main
#   tools/bump_version.sh X.Y.Z               # same, with an explicit version
#   tools/bump_version.sh --tag               # after the merge, from an up-to-date main
#
# The first form bumps the version (root Cargo.toml, `[workspace.package]` and
# `[workspace.dependencies]`, Cargo.lock and fuzz/Cargo.lock), turns the `[Unreleased]` section
# of CHANGELOG.md into `[X.Y.Z] - date` (with its comparison link), updates the
# `tilefab = "X.Y"` snippets of the documentation, then runs tools/ci.sh:
#
# - on the branch of a change (any branch but main): in place, uncommitted changes included,
#   and it commits nothing, so that the bump goes into the pull request with the change;
# - from an up-to-date main with no uncommitted change: on a new `release-X.Y.Z` branch, where
#   it commits the bump alone.
#
# It never pushes: the next commands are printed. `--tag` creates the annotated `vX.Y.Z` tag on
# the merged commit and pushes it. Publishing on crates.io stays a separate step
# (`cargo publish --workspace`).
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
    sed -n '5,7p' "$0" | sed 's/^# *//' >&2
    exit 2
}

# The version of `[workspace.package]` in a root Cargo.toml read on stdin.
manifest_version() {
    awk '/^\[workspace\.package\]/ { in_package = 1; next }
         /^\[/ { in_package = 0 }
         in_package && /^version *=/ { gsub(/^[^"]*"|".*$/, ""); print; exit }'
}

# The version of the work tree.
workspace_version() {
    manifest_version <Cargo.toml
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

# Whether the `[Unreleased]` section of CHANGELOG.md has at least one non-blank line.
unreleased_has_entries() {
    awk '/^## \[Unreleased\]$/ { in_section = 1; next }
         /^## \[/ { in_section = 0 }
         in_section && NF { found = 1 }
         END { exit !found }' CHANGELOG.md
}

tag_release() {
    require_up_to_date_main
    local version tag
    version=$(workspace_version)
    tag="v$version"
    require_new_tag "$tag"
    grep -q "^## \[$version\] - " CHANGELOG.md ||
        die "CHANGELOG.md has no [$version] section: is the pull request of the bump merged?"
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
    local branch on_main=false
    branch=$(git branch --show-current)
    [[ -n "$branch" ]] || die "HEAD is detached: switch to a branch first"
    if [[ "$branch" == "main" ]]; then
        on_main=true
        require_up_to_date_main
    else
        git fetch --quiet origin main
    fi

    local current main_version new major minor patch last_tag
    current=$(workspace_version)
    is_version "$current" || die "unexpected workspace version: '$current'"
    # One bump per pull request, from the version of main.
    main_version=$(git show origin/main:Cargo.toml | manifest_version)
    [[ "$current" == "$main_version" ]] ||
        die "this branch already sets version $current (origin/main has $main_version)"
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
    if ! unreleased_has_entries; then
        if last_tag=$(git describe --tags --abbrev=0 --match 'v[0-9]*' 2>/dev/null) &&
            [[ -z "$(git status --porcelain)" && -z "$(git rev-list "$last_tag..HEAD")" ]]; then
            die "nothing to release: no change since $last_tag"
        fi
        die "the [Unreleased] section of CHANGELOG.md is empty: describe the changes there first"
    fi

    if $on_main; then
        branch="release-$new"
        echo "==> $current → $new, on the new branch $branch"
        git switch --quiet -c "$branch"
        trap 'echo "error: release $new not prepared. To start over: git restore . && git switch main && git branch -D $branch" >&2' ERR
    else
        echo "==> $current → $new, on the branch $branch"
        trap 'echo "error: bump to $new not finished: see git diff (Cargo.toml, Cargo.lock, fuzz/Cargo.lock, CHANGELOG.md, documentation snippets)" >&2' ERR
    fi

    # Its warnings are expected here: the branch may not be pushed yet (`push target … doesn't
    # exist`), and the work tree has uncommitted changes (the bump, and on the branch of a
    # change, the change itself).
    cargo release version "$new" --execute --no-confirm --allow-branch "$branch"
    cargo release replace --execute --no-confirm --allow-branch "$branch"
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
    trap - ERR

    if $on_main; then
        git commit --quiet -am "release $new"
        cat <<EOF

Release $new committed on $branch. Next:
  git push -u origin $branch
  gh pr create --fill
EOF
    else
        cat <<EOF

Version $new set on $branch, not committed: commit it with the change,
then push the branch and open the pull request.
EOF
    fi
    cat <<EOF
Once the pull request is merged with a green CI:
  git switch main && git pull --ff-only && tools/bump_version.sh --tag
EOF
}

[[ $# -eq 1 ]] || usage
case "$1" in
    -h | --help) usage ;;
    --tag) tag_release ;;
    *) prepare_release "$1" ;;
esac

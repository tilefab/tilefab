#!/usr/bin/env bash
# Fail when a change to what is published does not bump the version (see "Releasing" in
# CONTRIBUTING.md). Run by the workflow .github/workflows/version.yml on each pull request,
# and usable locally before pushing:
#
#   tools/check_version_bump.sh [BASE]   # BASE: the branch merged into, origin/main by default
#
# What is published: the library crates (crates/), the demo (apps/widget-demo/) and the root
# Cargo.toml (versions and dependencies of the workspace). When the changes since the merge
# base of BASE touch one of them, the workspace version must be greater than the one of BASE:
# bump it on the branch with tools/bump_version.sh patch (or minor). A change that needs no
# release (a comment, a test) gets the `no-version-bump` label on its pull request instead,
# which skips this check in the workflow.

set -euo pipefail

cd "$(dirname "$0")/.."

die() {
    echo "error: $*" >&2
    exit 1
}

[[ $# -le 1 ]] || die "usage: tools/check_version_bump.sh [BASE]"
base=${1:-origin/main}
git rev-parse --quiet --verify "$base^{commit}" >/dev/null ||
    die "unknown base '$base' (git fetch origin, or name another branch)"

# The version of `[workspace.package]` in a Cargo.toml read on stdin.
workspace_version() {
    awk '/^\[workspace\.package\]/ { in_package = 1; next }
         /^\[/ { in_package = 0 }
         in_package && /^version *=/ { gsub(/^[^"]*"|".*$/, ""); print; exit }'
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

merge_base=$(git merge-base "$base" HEAD)
published=$(git diff --name-only "$merge_base" HEAD -- crates apps/widget-demo Cargo.toml)
if [[ -z "$published" ]]; then
    echo "No change to the published crates since $base: no version bump needed."
    exit 0
fi

base_version=$(git show "$base:Cargo.toml" | workspace_version)
version=$(workspace_version <Cargo.toml)
[[ -n "$base_version" && -n "$version" ]] || die "no [workspace.package] version found"

if version_gt "$version" "$base_version"; then
    echo "Version $base_version → $version: bumped."
    exit 0
fi

{
    echo "error: the published crates changed since $base, but the version is still $version:"
    while IFS= read -r file; do echo "    $file"; done <<<"$published"
    echo "Bump it on this branch: tools/bump_version.sh patch (or minor for a breaking change)."
    echo "If the change needs no release, add the no-version-bump label to the pull request."
} >&2
exit 1

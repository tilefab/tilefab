#!/bin/bash
# Run every static check and the Rust test suite, stopping at the first failure.
# Used both locally and by the CI workflow (.github/workflows/ci.yml), so the two stay identical.
#
#   tools/ci.sh
#
# Requires cargo-deny 0.21.0, the version the CI installs (`cargo install --locked cargo-deny@0.21.0`),
# and, once a library crate is published on crates.io, cargo-semver-checks 0.51.0
# (`cargo install --locked cargo-semver-checks@0.51.0`): see the end of this script.
# Cargo commands run with `--locked`: a Cargo.lock out of sync with Cargo.toml fails instead of
# being updated silently.
# The pty scripts of tools/ (check_inline.py, check_app.py, check_default_terminal.py,
# check_session.py) run in
# the `pty` job of the CI workflow, and the fuzzing in fuzz.yml: neither is run here (see
# CONTRIBUTING.md).

set -euo pipefail

cd "$(dirname "$0")/.."

step() {
    printf '\n==> %s\n' "$*"
    "$@"
}

if ! command -v cargo-deny >/dev/null 2>&1; then
    echo "error: cargo-deny is not installed (cargo install --locked cargo-deny@0.21.0)" >&2
    exit 1
fi

step cargo fmt --check
step cargo clippy --locked --all-targets --all-features -- -D warnings
step cargo test --locked --all-features
# Release build: code under `cfg(debug_assertions)` (the hidden `panic` command) must
# compile cleanly without it, and its release-only tests must pass. The tests use the `ci`
# profile (Cargo.toml): `release` with overflow checks, so an overflow panics there too.
step cargo clippy --locked --release --all-targets --all-features -- -D warnings
step cargo test --locked --profile ci --all-features
RUSTDOCFLAGS="-D warnings" step cargo doc --locked --no-deps
# The façade with fewer features: each optional layer alone, and none (the terminal layer
# only). The workspace runs above enable every feature, which hides a missing `cfg`.
for features in "" "input" "widget" "tokio" "signals"; do
    step cargo clippy --locked -p tilefab --all-targets --no-default-features --features "$features" -- -D warnings
    step cargo test --locked -p tilefab --no-default-features --features "$features"
    RUSTDOCFLAGS="-D warnings" step cargo doc --locked --no-deps -p tilefab --no-default-features --features "$features"
done
# Fuzz targets (fuzz/, a crate outside the workspace): running them needs nightly, but they
# build with this toolchain, so an API change that breaks them fails here.
step cargo fmt --check --manifest-path fuzz/Cargo.toml
step cargo clippy --locked --manifest-path fuzz/Cargo.toml --all-targets -- -D warnings -W clippy::pedantic
step cargo deny --locked check
# The fuzz crate has its own Cargo.lock: libfuzzer-sys builds C++ (libFuzzer) in its build.rs.
step cargo deny --locked --manifest-path fuzz/Cargo.toml check

# The library crates, in the order of their dependencies.
LIBRARIES=(-p tilefab-core -p tilefab-term -p tilefab-widget -p tilefab-input -p tilefab-session -p tilefab)

# Packaging: each published crate (the libraries and the two applications) is built from its
# own archive, as `cargo publish` will do (files read by `include_str!`, the `LICENSE-MIT` and
# `LICENSE-APACHE` links, versions of the path dependencies). Cargo packages the workspace
# crates together, so a crate whose dependencies are not on crates.io yet is checked too.
# `--allow-dirty`: the check also runs on a work in progress; `cargo publish` itself still
# refuses uncommitted changes.
# It needs the network (the crates.io index).
step cargo package --locked --allow-dirty "${LIBRARIES[@]}" -p tilefab-demo -p tilefab-quickstart

# API compatibility of each library crate with its last version published on crates.io (the
# default baseline of cargo-semver-checks): its version must have gone up enough, in 0.x a new
# minor version (0.1 → 0.2) for a breaking change, raised with tools/bump_version.sh. A crate
# never published (absent from the crates.io index) has nothing to compare with: skipped.
# A new toolchain may need a newer cargo-semver-checks (rustdoc JSON format): update both.
published=()
for crate in "${LIBRARIES[@]}"; do
    [[ "$crate" == -p ]] && continue
    # Path in the sparse index of crates.io for names of 4 characters or more.
    if curl --silent --fail --output /dev/null "https://index.crates.io/${crate:0:2}/${crate:2:2}/$crate"; then
        published+=(-p "$crate")
    fi
done
if ((${#published[@]})); then
    if ! command -v cargo-semver-checks >/dev/null 2>&1; then
        echo "error: cargo-semver-checks is not installed (cargo install --locked cargo-semver-checks@0.51.0)" >&2
        exit 1
    fi
    step cargo semver-checks "${published[@]}"
else
    printf '\n==> cargo semver-checks: skipped, no library crate published on crates.io yet\n'
fi

printf '\nAll checks passed.\n'

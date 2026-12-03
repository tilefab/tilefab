//! Sets `TILEFAB_DEMO_VERSION`, the version shown by `tilefab-demo --version`: the package
//! version, followed in a git checkout of the repository by the commit it was built from.
//!
//! - `0.2.0`: built from the `tilefab-demo-v0.2.0` tag itself (set when it is published);
//! - `0.2.0+12.g8d0ce0c`: 12 commits after that tag, at commit `8d0ce0c`;
//! - `0.2.0+g8d0ce0c`: no tag of this version below this commit (not published, the usual
//!   case: the version goes up at each commit that changes the demo).
//!
//! Outside a checkout of this repository (a crates.io archive, or `git` missing), the package
//! version alone. Uncommitted changes are not marked: Cargo would not run this script again
//! when they change, so the mark could be stale.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let version = std::env::var("CARGO_PKG_VERSION").expect("Cargo sets CARGO_PKG_VERSION");
    let manifest_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR"),
    );
    println!("cargo:rerun-if-changed=build.rs");
    let full = match commit_suffix(&manifest_dir, &version) {
        Some(suffix) => format!("{version}+{suffix}"),
        None => version,
    };
    println!("cargo:rustc-env=TILEFAB_DEMO_VERSION={full}");
}

/// The `+…` part of the version, or `None` at the release tag or outside a checkout.
fn commit_suffix(manifest_dir: &Path, version: &str) -> Option<String> {
    // Only a checkout of this repository, whose root is two levels above this crate: not a
    // repository that happens to contain the build directory (a home directory under git).
    let root = manifest_dir.parent()?.parent()?.canonicalize().ok()?;
    let toplevel = git(manifest_dir, &["rev-parse", "--show-toplevel"])?;
    if Path::new(&toplevel).canonicalize().ok()? != root {
        return None;
    }
    watch_git_state(manifest_dir);

    let hash = git(manifest_dir, &["rev-parse", "--short=7", "HEAD"])?;
    let tag = format!("tilefab-demo-v{version}");
    // Commits since the tag of this version, if it is below HEAD.
    let since_tag = git(
        manifest_dir,
        &["rev-list", "--count", &format!("{tag}..HEAD")],
    )
    .filter(|_| git(manifest_dir, &["merge-base", "--is-ancestor", &tag, "HEAD"]).is_some());
    match since_tag.as_deref() {
        Some("0") => None,
        Some(count) => Some(format!("{count}.g{hash}")),
        None => Some(format!("g{hash}")),
    }
}

/// Run the build script again when HEAD moves (commit, checkout) or a tag is added: the files
/// git changes then. Only the paths that exist: Cargo reruns a script whose path is missing
/// at every build.
fn watch_git_state(manifest_dir: &Path) {
    let Some(git_dir) = git(manifest_dir, &["rev-parse", "--absolute-git-dir"]) else {
        return;
    };
    // In a linked worktree, the refs are in the main repository's git directory.
    let common_dir = git(
        manifest_dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .unwrap_or_else(|| git_dir.clone());
    let mut paths = vec![
        Path::new(&git_dir).join("HEAD"),
        Path::new(&common_dir).join("packed-refs"),
        Path::new(&common_dir).join("refs/tags"),
    ];
    if let Some(branch) = git(manifest_dir, &["symbolic-ref", "-q", "HEAD"]) {
        paths.push(Path::new(&common_dir).join(branch));
    }
    for path in paths.iter().filter(|path| path.exists()) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

/// The trimmed output of `git <args>` run in `dir`, or `None` if it fails.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8(output.stdout).ok()?.trim().to_owned())
}

#!/usr/bin/env python3
"""Bump the patch version of each workspace crate a commit changes (git pre-commit hook).

For each member of `[workspace].members` (root Cargo.toml, as staged) with a staged change
under its directory, the patch number of its `[package].version` goes up by one, unless the
staged version already differs from HEAD (a minor or major bump made by hand with
tools/bump_version.sh, or a retry after a rejected commit): it is then kept. The local entries
of Cargo.lock and fuzz/Cargo.lock follow, and the rewritten files are staged with the commit.
Nothing else is staged: partially staged and unstaged source changes stay as they are.

    python3 tools/auto_version.py --install   # once per clone: core.hooksPath=.githooks
    python3 tools/auto_version.py --dry-run   # show what the next commit would bump
    python3 tools/auto_version.py             # what the hook runs (writes and stages)

`git commit --no-verify` skips it. It runs no test and no Cargo command, and never tags,
pushes or publishes. See "Versions and releases" in CONTRIBUTING.md.

Needs Python 3.11 or newer (`tomllib`): started by an older one (the venv of tools/), it runs
itself again with the first newer `python3.1x` it finds.
"""

import os
import shutil
import subprocess
import sys

MIN_PYTHON = (3, 11)
LOCKFILES = ("Cargo.lock", "fuzz/Cargo.lock")
# The first lockfile must list every bumped crate; the others only some of them (the fuzz
# crate depends on a few library crates only).
REQUIRED_LOCKFILE = "Cargo.lock"

PRE_COMMIT = """#!/bin/sh
# .githooks/pre-commit: installed by `python3 tools/auto_version.py --install`.
# Resolve from Git so commits from package subdirectories use the same hook.
set -eu
cd "$(git rev-parse --show-toplevel)"
exec python3 tools/auto_version.py
"""


def ensure_python():
    """Run again with a Python that has `tomllib` when this one is too old."""
    if sys.version_info >= MIN_PYTHON:
        return
    if os.environ.get("AUTO_VERSION_REEXEC"):
        sys.exit("auto-version: Python 3.11 or newer is required")
    candidates = [f"python3.{minor}" for minor in range(20, MIN_PYTHON[1] - 1, -1)]
    candidates += ["/opt/homebrew/bin/python3", "/usr/local/bin/python3", "/usr/bin/python3"]
    for candidate in candidates:
        path = shutil.which(candidate)
        if not path:
            continue
        probe = subprocess.run(
            [path, "-c", f"import sys; sys.exit(sys.version_info < {MIN_PYTHON})"],
            check=False,
        )
        if probe.returncode == 0:
            os.environ["AUTO_VERSION_REEXEC"] = "1"
            os.execv(path, [path, os.path.abspath(__file__), *sys.argv[1:]])
    sys.exit(
        f"auto-version: Python 3.11 or newer is required (this one is "
        f"{sys.version.split()[0]}), and none was found on PATH"
    )


ensure_python()

import argparse  # noqa: E402
import re  # noqa: E402
import tomllib  # noqa: E402
from pathlib import Path  # noqa: E402


def git(*args, input=None, check=True):
    return subprocess.run(
        ["git", *args], input=input, stdout=subprocess.PIPE,
        stderr=subprocess.PIPE, check=check,
    )


def read_index(path):
    return git("show", f":{path}").stdout.decode()


def in_index(path):
    return git("cat-file", "-e", f":{path}", check=False).returncode == 0


def replace_version(text, version):
    updated, count = re.subn(
        r'(?m)^(version\s*=\s*)[\'"][^\'"\n]+[\'"]',
        lambda match: f'{match[1]}"{version}"', text, count=1,
    )
    if count != 1:
        raise ValueError("Expected an explicit version field")
    return updated


def package_version(text, version):
    # Limit the replacement to [package], leaving dependency requirements intact.
    match = re.search(r'(?ms)^\[package\][^\n]*\n.*?(?=^\[|\Z)', text)
    if not match:
        raise ValueError("Missing [package] table")
    return text[:match.start()] + replace_version(match[0], version) + text[match.end():]


def lock_versions(text, versions, required):
    blocks = re.split(r'(?m)(?=^\[\[package\]\])', text)
    found = set()
    renames = {}
    for i, block in enumerate(blocks):
        if not block.startswith("[[package]]"):
            continue
        package = tomllib.loads(block)["package"][0]
        name = package["name"]
        if name in versions and "source" not in package:
            if name in found:
                raise ValueError(f"Ambiguous local lock entry: {name}")
            found.add(name)
            renames[f'{name} {package["version"]}'] = f'{name} {versions[name]}'
            blocks[i] = replace_version(block, versions[name])
    if required and found != versions.keys():
        raise ValueError("Cargo.lock is missing a changed package; run cargo check and stage Cargo.lock")
    result = "".join(blocks)
    # Cargo disambiguates dependencies by version when names collide. Registry
    # references have a source suffix and must not follow local version changes.
    for old, new in renames.items():
        result = result.replace(f'"{old}"', f'"{new}"')
    tomllib.loads(result)
    return result


def head_version(manifest):
    """The `[package].version` of `manifest` in HEAD, or None (new crate, first commit)."""
    previous = git("show", f"HEAD:{manifest}", check=False)
    if previous.returncode != 0:
        return None
    # A version inherited from the workspace (`version.workspace = true`) is a table here:
    # it differs from the staged string, so the staged version is kept.
    return tomllib.loads(previous.stdout.decode())["package"].get("version")


def plan():
    # --only/pathspec commits use a disposable index and later restore another
    # one, losing version entries added by hooks. Refuse before touching files.
    selected_index = os.environ.get("GIT_INDEX_FILE")
    git_dir = Path(git("rev-parse", "--absolute-git-dir").stdout.decode().strip())
    if selected_index and Path(selected_index).resolve() not in {
        git_dir / "index", git_dir / "index.lock",
    }:
        raise ValueError("Temporary/custom commit index is unsupported; use git add followed by git commit without paths")
    if git("ls-files", "-u").stdout:
        raise ValueError("Resolve index conflicts before committing")
    changes = git("diff", "--cached", "--name-only", "--no-renames", "-z").stdout
    paths = changes.decode().split("\0")[:-1]
    workspace = tomllib.loads(read_index("Cargo.toml"))["workspace"]
    updates, versions, notices = {}, {}, []
    for member in workspace["members"]:
        if any(char in member for char in "*?[") or member in (".", ".."):
            raise ValueError("Automatic versioning requires explicit workspace member directories")
        member = member.rstrip("/")
        if not any(path.startswith(member + "/") for path in paths):
            continue
        manifest = member + "/Cargo.toml"
        original = read_index(manifest)
        package = tomllib.loads(original)["package"]
        version = package["version"]
        if not isinstance(version, str) or not re.fullmatch(r"\d+\.\d+\.\d+", version):
            raise ValueError(f"{manifest}: expected an explicit MAJOR.MINOR.PATCH version")
        old_version = head_version(manifest)
        if old_version == version:
            major, minor, patch = map(int, version.split("."))
            new_version = f"{major}.{minor}.{patch + 1}"
            updates[manifest] = package_version(original, new_version)
            notices.append(f'{package["name"]}: {version} -> {new_version}')
            version = new_version
        else:
            notices.append(f'{package["name"]}: keeping staged version {version}')
        versions[package["name"]] = version
    if versions:
        for lockfile in LOCKFILES:
            if lockfile != REQUIRED_LOCKFILE and not in_index(lockfile):
                continue
            original = read_index(lockfile)
            updated = lock_versions(original, versions, lockfile == REQUIRED_LOCKFILE)
            if updated != original:
                updates[lockfile] = updated
    # Validate all targets before writing any of them. Source files are never
    # read from the working tree or re-added, so partial staging remains intact.
    for path in updates:
        target = Path(path)
        if target.is_symlink() or target.read_bytes() != read_index(path).encode():
            raise ValueError(f"{path} has unstaged edits; stage or stash those edits before committing")
    return updates, notices


def install():
    current = git("config", "--get", "core.hooksPath", check=False).stdout.decode().strip()
    if current and current != ".githooks":
        raise ValueError(f"Existing core.hooksPath={current}; integrate hooks manually")
    if not current:
        hooks = Path(git("rev-parse", "--git-path", "hooks").stdout.decode().strip())
        active = [p.name for p in hooks.glob("*") if p.is_file()
                  and not p.name.endswith(".sample") and os.access(p, os.X_OK)]
        if active:
            raise ValueError(f"Existing executable hooks: {', '.join(active)}; integrate manually")
    hook = Path(".githooks/pre-commit")
    if hook.parent.is_symlink() or hook.is_symlink():
        raise ValueError("Refusing to install through a symlink at .githooks/pre-commit")
    if hook.exists() and (not hook.is_file() or hook.read_text() != PRE_COMMIT):
        raise ValueError("Existing .githooks/pre-commit differs; integrate hooks manually")
    # Keep the installer self-contained so copying tools/auto_version.py is sufficient.
    hook.parent.mkdir(exist_ok=True)
    if not hook.exists():
        with hook.open("x") as stream:
            stream.write(PRE_COMMIT)
    hook.chmod(hook.stat().st_mode | 0o111)
    git("config", "--local", "core.hooksPath", ".githooks")
    print("Local automatic patch versioning enabled.")


def main():
    parser = argparse.ArgumentParser(
        description=__doc__.split("\n\n")[0],
        epilog="See the header of tools/auto_version.py and CONTRIBUTING.md.",
    )
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--install", action="store_true", help="enable the pre-commit hook in this clone")
    group.add_argument("--dry-run", action="store_true", help="show the bumps without writing or staging")
    args = parser.parse_args()
    os.chdir(git("rev-parse", "--show-toplevel").stdout.decode().strip())
    if args.install:
        install()
        return
    updates, notices = plan()
    if not args.dry_run:
        originals = {path: Path(path).read_bytes() for path in updates}
        try:
            for path, content in updates.items():
                Path(path).write_bytes(content.encode())
            if updates:
                git("add", "--", *updates)
        except Exception:
            for path, content in originals.items():
                Path(path).write_bytes(content)
            raise
    prefix = "auto-version (dry run)" if args.dry_run else "auto-version"
    for notice in notices:
        print(f"{prefix}: {notice}")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, KeyError, subprocess.CalledProcessError) as error:
        print(f"auto-version: {error}", file=sys.stderr)
        if isinstance(error, subprocess.CalledProcessError):
            print(error.stderr.decode().strip(), file=sys.stderr)
        sys.exit(1)

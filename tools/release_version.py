#!/usr/bin/env python3
"""Set the version for a release: Cargo.toml, Cargo.lock and CHANGELOG.md.

    python tools/release_version.py 1.2.0 [2027-01-10]

Bumps [workspace.package] version in Cargo.toml and the workspace crates in
Cargo.lock, and renames "## Unreleased" in CHANGELOG.md to "## 1.2.0 - <date>"
with a fresh empty "## Unreleased" above it. Fails, changing nothing, if the
version isn't newer or Unreleased has no notes. Running it again for a version
that is already set does nothing. The release workflow's "Run workflow"
button calls this; you can also run it locally.
"""
import datetime
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def key(v):
    return tuple(int(p) for p in v.split("."))


def read(path):
    # Keep the file's own line endings (CRLF on a Windows checkout).
    raw = path.read_bytes().decode("utf-8")
    nl = "\r\n" if "\r\n" in raw else "\n"
    return raw.replace("\r\n", "\n"), nl


def write(path, text, nl):
    path.write_bytes(text.replace("\n", nl).encode("utf-8"))


def fail(msg):
    sys.exit(f"error: {msg}")


def main():
    if len(sys.argv) not in (2, 3):
        fail("usage: release_version.py <version> [date]")
    version = sys.argv[1].strip().lstrip("v")
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        fail(f"'{version}' isn't a version like 1.2.0")
    date = sys.argv[2] if len(sys.argv) == 3 else datetime.date.today().isoformat()

    # Cargo.toml: the one version every crate inherits.
    cargo_path = ROOT / "Cargo.toml"
    cargo, cargo_nl = read(cargo_path)
    m = re.search(r'(\[workspace\.package\][^\[]*?^version = ")([^"]+)(")', cargo, re.M | re.S)
    if not m:
        fail("no version under [workspace.package] in Cargo.toml")
    old = m.group(2)
    if key(version) < key(old):
        fail(f"{version} is older than the current version {old}")
    cargo = cargo[: m.start(2)] + version + cargo[m.end(2) :]

    # Cargo.lock: the workspace crates that inherit that version.
    members = re.search(r"^members = \[(.*?)\]", cargo, re.M | re.S).group(1)
    names = set()
    for member in re.findall(r'"([^"]+)"', members):
        toml, _ = read(ROOT / member / "Cargo.toml")
        if re.search(r"^version\.workspace = true", toml, re.M):
            names.add(re.search(r'^name = "([^"]+)"', toml, re.M).group(1))
    lock_path = ROOT / "Cargo.lock"
    lock, lock_nl = read(lock_path)
    blocks = lock.split("\n[[package]]\n")
    found = set()
    for i, b in enumerate(blocks):
        n = re.search(r'^name = "([^"]+)"', b, re.M)
        if n and n.group(1) in names and "\nsource = " not in b:
            blocks[i] = re.sub(r'^version = "[^"]+"', f'version = "{version}"', b, count=1, flags=re.M)
            found.add(n.group(1))
    if found != names:
        fail(f"Cargo.lock is missing {sorted(names - found)}; run cargo build first")
    lock = "\n[[package]]\n".join(blocks)

    # CHANGELOG.md: Unreleased becomes this version.
    log_path = ROOT / "CHANGELOG.md"
    log, log_nl = read(log_path)
    lines = log.split("\n")
    heads = [i for i, l in enumerate(lines) if l.startswith("## ")]
    unrel = next((i for i in heads if re.fullmatch(r"## \[?unreleased\]?\s*", lines[i], re.I)), None)
    has_version = any(re.match(r"## \[?v?" + re.escape(version) + r"\]?( |$)", lines[i]) for i in heads)
    if has_version:
        # Already renamed (by hand or an earlier run); leave it alone.
        pass
    elif unrel is None:
        fail("CHANGELOG.md has no '## Unreleased' section to release")
    else:
        end = next((i for i in heads if i > unrel), len(lines))
        if not any(l.strip() for l in lines[unrel + 1 : end]):
            fail("'## Unreleased' in CHANGELOG.md is empty; add notes for this release first")
        lines[unrel : unrel + 1] = ["## Unreleased", "", f"## {version} - {date}"]

    write(cargo_path, cargo, cargo_nl)
    write(lock_path, lock, lock_nl)
    write(log_path, "\n".join(lines), log_nl)
    print(f"{old} -> {version}")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Sync a release version into all version-bearing files (CI workspace only).

Used by build.yml after workflow_dispatch with a manual `version` input so that
every Cargo.toml (src-tauri + workspace crates), tauri.conf.json, package.json,
package-lock.json and the npm packages agree with the tag / GitHub Release /
updater manifests. Never commits the changes.

Every workspace member must be synced: the UI/CLI version is compiled from
wb-switch-core's `env!("CARGO_PKG_VERSION")`, so syncing only src-tauri left
release builds (e.g. v0.1.63) reporting the stale repo baseline (v0.1.62) and
offering an update to themselves.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path


def sync_cargo_package(path: Path, ver: str) -> bool:
    """Rewrite the [package] version in one Cargo.toml. Returns True if changed."""
    text = path.read_text(encoding="utf-8")
    updated, count = re.subn(
        r'(?m)^(\[package\][\s\S]*?^version = ")[^"]+(")',
        lambda m: f"{m.group(1)}{ver}{m.group(2)}",
        text,
        count=1,
    )
    if count != 1:
        raise RuntimeError(f"failed to update {path}")
    if updated == text:
        return False
    path.write_text(updated, encoding="utf-8")
    return True


def write_json(path: Path, data: dict) -> None:
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: sync-version.py <version>", file=sys.stderr)
        return 2
    ver = sys.argv[1].strip()
    if ver.startswith("v"):
        ver = ver[1:]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+([-.][0-9A-Za-z.-]+)?", ver):
        print(f"sync-version: invalid version {ver!r}", file=sys.stderr)
        return 2

    root = Path(__file__).resolve().parent.parent
    changed: list[str] = []

    # All workspace member manifests: src-tauri plus every crates/* member.
    # The UI/CLI version comes from wb-switch-core's CARGO_PKG_VERSION, so it
    # must be bumped alongside src-tauri or release builds report the old baseline.
    cargo_targets = [
        root / "src-tauri" / "Cargo.toml",
        *sorted((root / "crates").glob("*/Cargo.toml")),
    ]
    for cargo in cargo_targets:
        if not cargo.is_file():
            continue
        try:
            dirty = sync_cargo_package(cargo, ver)
        except RuntimeError as exc:
            print(f"sync-version: {exc}", file=sys.stderr)
            return 1
        if dirty:
            changed.append(str(cargo.relative_to(root)))

    # JSON files whose top-level "version" field should match.
    json_targets = [
        root / "src-tauri" / "tauri.conf.json",
        root / "package.json",
        root / "npm" / "package.json",
        *sorted((root / "npm" / "platform").glob("*/package.json")),
    ]
    for path in json_targets:
        if not path.is_file():
            continue
        data = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            continue
        dirty = False
        if "version" in data and data["version"] != ver:
            data["version"] = ver
            dirty = True
        # npm main package pins its platform packages in optionalDependencies;
        # leaving those stale would install the previous platform binaries.
        optional = data.get("optionalDependencies")
        if isinstance(optional, dict):
            for dep in list(optional):
                if dep.startswith("workbuddy-switch-") and optional[dep] != ver:
                    optional[dep] = ver
                    dirty = True
        if dirty:
            write_json(path, data)
            changed.append(str(path.relative_to(root)))

    # package-lock.json carries the root version twice (top-level + packages[""]).
    lock = root / "package-lock.json"
    if lock.is_file():
        data = json.loads(lock.read_text(encoding="utf-8"))
        if isinstance(data, dict):
            dirty = False
            if "version" in data and data["version"] != ver:
                data["version"] = ver
                dirty = True
            packages = data.get("packages")
            if isinstance(packages, dict):
                root_pkg = packages.get("")
                if isinstance(root_pkg, dict) and root_pkg.get("version") != ver:
                    root_pkg["version"] = ver
                    dirty = True
            if dirty:
                write_json(lock, data)
                changed.append(str(lock.relative_to(root)))

    print(f"sync-version: {ver} -> {', '.join(changed) if changed else '(already up to date)'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

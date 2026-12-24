#!/usr/bin/env python3
"""Sync a release version into all version-bearing files (CI workspace only).

Used by build.yml after workflow_dispatch with a manual `version` input so that
Cargo.toml, tauri.conf.json, package.json and the npm platform packages agree
with the tag / GitHub Release / updater manifests. Never commits the changes.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path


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

    # src-tauri/Cargo.toml: [package] version = "..."
    cargo = root / "src-tauri" / "Cargo.toml"
    text = cargo.read_text(encoding="utf-8")
    updated, count = re.subn(
        r'(?m)^(\[package\][\s\S]*?^version = ")[^"]+(")',
        lambda m: f"{m.group(1)}{ver}{m.group(2)}",
        text,
        count=1,
    )
    if count != 1 or updated == text:
        print("sync-version: failed to update src-tauri/Cargo.toml", file=sys.stderr)
        return 1
    cargo.write_text(updated, encoding="utf-8")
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
        if not isinstance(data, dict) or "version" not in data:
            continue
        if data["version"] == ver:
            continue
        data["version"] = ver
        path.write_text(
            json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
        )
        changed.append(str(path.relative_to(root)))

    print(f"sync-version: {ver} -> {', '.join(changed)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

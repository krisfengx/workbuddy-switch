#!/usr/bin/env python3
"""Regenerate all application icons from the vector masters in src-tauri/icons.

The app icon was previously an AI-raster artwork downscaled to 32x32 etc., which
turned into a muddy smear on the Windows taskbar. The SVG masters here draw the
same character (green cat + blue pixel accents on a cream squircle) as crisp
vector shapes; small sizes use simplified masters with bolder features so they
stay legible at 16-24 px.

Requirements: `rsvg-convert` on PATH (MSYS2 / librsvg).

Outputs:
  src-tauri/icons/32x32.png, 64x64.png, 128x128.png, 128x128@2x.png
  src-tauri/icons/icon.png            (512, opaque full-bleed square for macOS dev dock)
  src-tauri/icons/icon-windows.png    (512, rounded squircle on transparent)
  src-tauri/icons/icon.ico            (16/20/24/32/40/48/64/128/256, PNG entries)
  src-tauri/icons/icon.icns           (32..1024 macOS padded squircle, PNG entries)
  public/icon.png                     (512, rounded squircle on transparent)
  public/icon-transparent.png         (512, transparent background for in-app UI)
"""

from __future__ import annotations

import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ICONS = ROOT / "src-tauri" / "icons"
PUBLIC = ROOT / "public"


def render(svg: Path, size: int, tmp: Path) -> bytes:
    out = tmp / f"{svg.stem}-{size}.png"
    subprocess.run(
        ["rsvg-convert", "-w", str(size), "-h", str(size), str(svg), "-o", str(out)],
        check=True,
    )
    return out.read_bytes()


def pack_ico(entries: list[tuple[int, bytes]]) -> bytes:
    """Pack PNG-encoded images into a Windows .ico container."""
    header = struct.pack("<HHH", 0, 1, len(entries))
    directory = bytearray()
    offset = 6 + 16 * len(entries)
    payload = bytearray()
    for size, data in entries:
        width = 0 if size >= 256 else size
        directory += struct.pack(
            "<BBBBHHII", width, width, 0, 0, 1, 32, len(data), offset
        )
        payload += data
        offset += len(data)
    return header + bytes(directory) + bytes(payload)


def pack_icns(entries: list[tuple[bytes, bytes]]) -> bytes:
    """Pack PNG-encoded images into an Apple .icns container."""
    body = bytearray()
    for chunk_type, data in entries:
        body += chunk_type + struct.pack(">I", len(data) + 8) + data
    return b"icns" + struct.pack(">I", len(body) + 8) + bytes(body)


def main() -> int:
    if shutil.which("rsvg-convert") is None:
        print("generate-app-icons: rsvg-convert not found on PATH", file=sys.stderr)
        return 1

    full_svg = ICONS / "app-icon.svg"
    small_svg = ICONS / "app-icon-small.svg"
    tiny_svg = ICONS / "app-icon-tiny.svg"
    fullbleed_svg = ICONS / "app-icon-full.svg"
    transparent_svg = ICONS / "app-icon-transparent.svg"
    macos_svg = ICONS / "app-icon-macos.svg"
    for svg in (full_svg, small_svg, tiny_svg, fullbleed_svg, transparent_svg, macos_svg):
        if not svg.is_file():
            print(f"generate-app-icons: missing {svg}", file=sys.stderr)
            return 1

    with tempfile.TemporaryDirectory(prefix="wb-icons-") as tmpdir:
        tmp = Path(tmpdir)

        def r(svg: Path, size: int) -> bytes:
            return render(svg, size, tmp)

        # 小尺寸用简化母版，大尺寸用完整细节母版。
        tiny = {s: r(tiny_svg, s) for s in (16, 20, 24)}
        small = {s: r(small_svg, s) for s in (32, 40, 48)}
        full = {s: r(full_svg, s) for s in (64, 128, 256, 512)}

        (ICONS / "32x32.png").write_bytes(small[32])
        (ICONS / "64x64.png").write_bytes(full[64])
        (ICONS / "128x128.png").write_bytes(full[128])
        (ICONS / "128x128@2x.png").write_bytes(full[256])
        (ICONS / "icon.png").write_bytes(r(fullbleed_svg, 512))
        rounded_512 = r(full_svg, 512)
        (ICONS / "icon-windows.png").write_bytes(rounded_512)
        (PUBLIC / "icon.png").write_bytes(rounded_512)
        (PUBLIC / "icon-transparent.png").write_bytes(r(transparent_svg, 512))

        ico_entries = [
            (16, tiny[16]),
            (20, tiny[20]),
            (24, tiny[24]),
            (32, small[32]),
            (40, small[40]),
            (48, small[48]),
            (64, full[64]),
            (128, full[128]),
            (256, full[256]),
        ]
        (ICONS / "icon.ico").write_bytes(pack_ico(ico_entries))

        # macOS padded squircle: 1024/512/256/128/64/32 PNG chunks.
        macos = {s: r(macos_svg, s) for s in (1024, 512, 256, 128, 64, 32)}
        icns_entries = [
            (b"ic11", macos[32]),
            (b"ic12", macos[64]),
            (b"ic07", macos[128]),
            (b"ic13", macos[256]),
            (b"ic08", macos[256]),
            (b"ic14", macos[512]),
            (b"ic09", macos[512]),
            (b"ic10", macos[1024]),
        ]
        (ICONS / "icon.icns").write_bytes(pack_icns(icns_entries))

    print("generate-app-icons: wrote ico/icns/png icons from SVG masters")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

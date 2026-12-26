#!/usr/bin/env python3
"""Schreibt reproduzierbare SHA-256-Zeilen für fertige Release-Dateien."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import tomllib


ROOT = Path(__file__).resolve().parents[1]
PACKAGE_SUFFIXES = {".dmg", ".deb", ".AppImage", ".exe", ".msi"}
with (ROOT / "Cargo.toml").open("rb") as handle:
    VERSION = tomllib.load(handle)["workspace"]["package"]["version"]


def is_release_artifact(path: Path) -> bool:
    if path.name in ("latest.json", "linux-updates.json", "linux-feed.json"):
        try:
            document = json.loads(path.read_text(encoding="utf-8"))
            if path.name == "linux-feed.json":
                document = json.loads(document["payload"])
            return document.get("version") == VERSION
        except (OSError, ValueError, KeyError, TypeError):
            return False
    if path.name.endswith((".app.tar.gz", ".app.tar.gz.sig")):
        return True
    if path.name.endswith((".AppImage.sig", ".deb.sig", ".nsis.zip", ".nsis.zip.sig", ".msi.zip", ".msi.zip.sig", "-setup.exe.sig")):
        return f"_{VERSION}_" in path.name
    return path.suffix in PACKAGE_SUFFIXES and f"_{VERSION}_" in path.name


parser = argparse.ArgumentParser()
parser.add_argument("--target", default=None, help="Optionales Cargo-Target-Triple")
args = parser.parse_args()
TARGET_DIR = Path(os.environ.get("CARGO_TARGET_DIR", str(ROOT / "target"))).resolve()
BUNDLE_ROOT = (
    TARGET_DIR / args.target / "release/bundle"
    if args.target
    else TARGET_DIR / "release/bundle"
)
OUTPUT = BUNDLE_ROOT / "SHA256SUMS"

artifacts = sorted(
    path for path in BUNDLE_ROOT.rglob("*")
    if path.is_file() and is_release_artifact(path)
)
if not artifacts:
    raise SystemExit(
        f"Keine Release-Artefakte für Version {VERSION} gefunden."
    )

lines = []
for artifact in artifacts:
    digest = hashlib.sha256()
    with artifact.open("rb") as handle:
        for block in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(block)
    lines.append(f"{digest.hexdigest()}  {artifact.relative_to(BUNDLE_ROOT).as_posix()}")

temporary = OUTPUT.with_suffix(".tmp")
temporary.write_text("\n".join(lines) + "\n", encoding="utf-8")
os.replace(temporary, OUTPUT)
try:
    display_output = OUTPUT.relative_to(ROOT)
except ValueError:
    display_output = OUTPUT
print(f"{len(lines)} Prüfsumme(n) geschrieben: {display_output}")

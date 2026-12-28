#!/usr/bin/env python3
"""Prüft gebaute Windows-Release-Binaries (PE-Architektur), CLI-Sidecar und Installer."""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import re
import struct
import subprocess
import tomllib


ROOT = Path(__file__).resolve().parents[1]
TARGET_DIR = Path(os.environ.get("CARGO_TARGET_DIR", str(ROOT / "target"))).resolve()
with (ROOT / "Cargo.toml").open("rb") as handle:
    VERSION = tomllib.load(handle)["workspace"]["package"]["version"]

PE_MACHINES = {
    "aarch64-pc-windows-msvc": (0xAA64, "arm64"),
    "x86_64-pc-windows-msvc": (0x8664, "x64"),
}


def pe_machine(path: Path) -> int:
    data = path.read_bytes()
    if len(data) < 0x40 or data[:2] != b"MZ":
        raise SystemExit(f"Windows-Release-Prüfung: keine gültige PE-Datei: {path}")
    pe_offset = struct.unpack_from("<I", data, 0x3C)[0]
    if pe_offset + 6 > len(data) or data[pe_offset : pe_offset + 4] != b"PE\x00\x00":
        raise SystemExit(f"Windows-Release-Prüfung: PE-Signatur fehlt in {path}")
    return struct.unpack_from("<H", data, pe_offset + 4)[0]


def require_pe(path: Path, expected_machine: int, label: str) -> None:
    if not path.is_file():
        raise SystemExit(f"Windows-Release-Prüfung: {label} fehlt: {path}")
    actual = pe_machine(path)
    if actual != expected_machine:
        raise SystemExit(
            f"Windows-Release-Prüfung: {label} hat PE-Maschine 0x{actual:04x}, erwartet 0x{expected_machine:04x}"
        )


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--target",
        required=True,
        choices=tuple(PE_MACHINES.keys()),
        help="Geprüftes Windows-Rust-Target",
    )
    args = parser.parse_args()
    expected_machine, arch_label = PE_MACHINES[args.target]
    release_dir = TARGET_DIR / args.target / "release"
    bundle_dir = release_dir / "bundle"

    gui_exe = release_dir / "doppeldecker.exe"
    cli_exe = release_dir / "doppeldecker-cli.exe"
    sidecar_exe = ROOT / "target" / "sidecars" / f"doppeldecker-cli-{args.target}.exe"

    require_pe(gui_exe, expected_machine, "GUI-Binary")
    require_pe(cli_exe, expected_machine, "CLI-Binary")
    require_pe(sidecar_exe, expected_machine, "gebündelter CLI-Sidecar")

    # CLI direkt ausführen und exakte Version prüfen (klappt auf ARM64 nativ und für x64 emuliert).
    cli_out = subprocess.run(
        (str(cli_exe), "--version"),
        check=True,
        capture_output=True,
        text=True,
    )
    if VERSION not in cli_out.stdout:
        raise SystemExit(
            f"Windows-Release-Prüfung: doppeldecker-cli.exe meldet {cli_out.stdout!r}, erwartet Version {VERSION}"
        )

    expected_nsis = bundle_dir / "nsis" / f"Doppeldecker_{VERSION}_{arch_label}-setup.exe"
    if not expected_nsis.is_file():
        raise SystemExit(
            f"Windows-Release-Prüfung: erwarteter NSIS-Installer fehlt: {expected_nsis}"
        )
    # Prüft, dass auch der NSIS-Installer eine gültige PE-Datei ist.
    _ = pe_machine(expected_nsis)

    # Prüft, dass genau der architekturspezifische NSIS-Bauplan die gebündelten
    # Lizenzdateien tatsächlich per `File`-Direktive in den Installer aufnimmt
    # (nicht bloß über das Standard-Makro `!define LICENSE`).
    expected_script = release_dir / "nsis" / arch_label / "installer.nsi"
    if not expected_script.is_file():
        raise SystemExit(
            f"Windows-Release-Prüfung: generiertes NSIS-Skript fehlt: {expected_script}"
        )
    script_text = expected_script.read_text(encoding="utf-8", errors="replace")
    for notice in ("LICENSE", "THIRD-PARTY-NOTICES.md", "Geist-OFL.txt"):
        pattern = re.compile(rf'^\s*File\b.*(?:[\\/]|"){re.escape(notice)}"?\s*$', re.MULTILINE)
        if not pattern.search(script_text):
            raise SystemExit(
                f"Windows-Release-Prüfung: File-Anweisung für {notice} fehlt in {expected_script}"
            )

    print(
        f"Windows-Release-Prüfung grün ({args.target}): GUI+CLI PE 0x{expected_machine:04x}, "
        f"CLI {cli_out.stdout.strip()}, Installer: {expected_nsis.name}"
    )


if __name__ == "__main__":
    main()

"""Vertragstests für THIRD-PARTY-NOTICES.md und ihre Bundle-Mitlieferung."""

from __future__ import annotations

import json
from pathlib import Path
import unittest


ROOT = Path(__file__).resolve().parents[2]


def read(relative: str) -> str:
    return (ROOT / relative).read_text(encoding="utf-8")


class ThirdPartyNoticesContractTests(unittest.TestCase):
    def test_notices_file_contains_required_license_sections(self) -> None:
        notices = read("THIRD-PARTY-NOTICES.md")
        for marker in (
            "## Übersicht der Kernkomponenten",
            "## smb2 (vendort und gepatcht)",
            "vendor/smb2/DOPPELDECKER-PATCH.md",
            "## ring",
            "LICENSE-BoringSSL",
            "## webpki-roots",
            "CDLA-Permissive-2.0",
            "## MPL-2.0-Komponenten",
            "## Unicode-3.0-Komponenten",
            "## BSD-, ISC- und Zlib-Komponenten",
            "## Apache-2.0-Komponenten",
            "## MIT-lizenzierte Komponenten",
            "`bytes`",
            "`hyper`",
            "`objc2`",
            "`webview2-com`",
            "packages.ubuntu.com/noble/",
        ):
            with self.subTest(marker=marker):
                self.assertIn(marker, notices)

    def test_readmes_link_third_party_notices(self) -> None:
        for readme in ("README.md", "README.de.md"):
            with self.subTest(readme=readme):
                self.assertIn("[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)", read(readme))

    def test_tauri_config_bundles_license_and_notices(self) -> None:
        tauri = json.loads(read("src-tauri/tauri.conf.json"))
        resources = tauri.get("bundle", {}).get("resources", {})
        self.assertEqual(resources.get("../LICENSE"), "LICENSE")
        self.assertEqual(resources.get("../THIRD-PARTY-NOTICES.md"), "THIRD-PARTY-NOTICES.md")

    def test_desktop_overrides_bundle_geist_license(self) -> None:
        for platform in ("linux", "windows"):
            with self.subTest(platform=platform):
                tauri = json.loads(read(f"src-tauri/tauri.{platform}.conf.json"))
                self.assertEqual(
                    tauri["bundle"]["resources"]["../frontend/fonts/Geist-OFL.txt"],
                    "Geist-OFL.txt",
                )

    def test_platform_release_verifiers_enforce_bundled_notices(self) -> None:
        macos = read("tools/verify-macos-release.sh")
        self.assertIn("THIRD-PARTY-NOTICES.md", macos)
        self.assertIn("Contents/Resources/$notice", macos)

        linux = read("tools/verify-linux-release.py")
        self.assertIn("usr/lib/Doppeldecker/{notice}", linux)
        self.assertIn("THIRD-PARTY-NOTICES.md", linux)
        self.assertIn("read_bytes() != expected.read_bytes()", linux)

        windows = read("tools/verify-windows-release.py")
        self.assertIn('release_dir / "nsis" / arch_label / "installer.nsi"', windows)
        self.assertIn("THIRD-PARTY-NOTICES.md", windows)
        self.assertIn(r"^\s*File\b", windows)


if __name__ == "__main__":
    unittest.main()

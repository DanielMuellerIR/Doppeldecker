"""Prüft den CI-Vertrag als YAML-Struktur statt mit Texttreffern."""

import json
from pathlib import Path
import shlex
import subprocess
import unittest

from module_loader import load_tool_module


ROOT = Path(__file__).resolve().parents[2]
CHECK_GATES = load_tool_module("ci_check_gates", "check-gates.py")


class CiYamlStructureTests(unittest.TestCase):
    def test_beide_plattformen_fuehren_alle_gates_in_zwei_jobs_aus(self) -> None:
        script = r"""
import fs from "node:fs";
import { parseDocument } from "yaml";

const text = fs.readFileSync(process.argv[1], "utf8");
const document = parseDocument(text);
if (document.errors.length) {
  throw document.errors[0];
}
console.log(JSON.stringify(document.toJS()));
"""
        result = subprocess.run(
            ("node", "--input-type=module", "-e", script, ROOT / ".github/workflows/ci.yml"),
            cwd=ROOT,
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        self.assertEqual(result.returncode, 0, result.stderr or result.stdout)
        workflow = json.loads(result.stdout)
        self.assertEqual(workflow["permissions"]["contents"], "read")
        self.assertEqual(workflow["on"]["push"], {"branches": ["**"]})
        self.assertIn("pull_request", workflow["on"])
        job = workflow["jobs"]["gates"]
        self.assertNotIn("needs", job)
        self.assertNotIn("if", job)
        self.assertEqual(job["runs-on"], "${{ matrix.platform.runner }}")
        self.assertEqual(
            job["env"]["RUSTUP_TOOLCHAIN"],
            "${{ matrix.suite == 'Rust' && matrix.platform.rust || '' }}",
        )
        self.assertFalse(job["strategy"]["fail-fast"])
        matrix = job["strategy"]["matrix"]
        self.assertEqual(matrix["suite"], ["Rust", "Browser"])
        self.assertEqual(
            {platform["runner"]: platform["rust"] for platform in matrix["platform"]},
            {"macos-15": "1.95.0", "ubuntu-24.04": "1.96.1", "windows-latest": "1.95.0"},
        )
        self.assertEqual(set(matrix), {"suite", "platform"})

        steps = job["steps"]
        steps_by_command = {step["run"]: step for step in steps if "run" in step}
        rust = "matrix.suite == 'Rust'"
        browser = "matrix.suite == 'Browser'"
        linux = "runner.os == 'Linux'"
        self.assertEqual(
            steps_by_command["pnpm exec playwright install --with-deps chromium"]["if"],
            f"{browser} && {linux}",
        )
        self.assertEqual(
            steps_by_command["pnpm exec playwright install chromium"]["if"],
            f"{browser} && (runner.os == 'macOS' || runner.os == 'Windows')",
        )
        linux_packages = next(step for step in steps if step["name"] == "Tauri-Systemabhängigkeiten installieren")
        self.assertEqual(linux_packages["if"], f"{rust} && {linux}")
        self.assertIn("libwebkit2gtk-4.1-dev", linux_packages["run"])
        toolchain = next(step for step in steps if 'rustup toolchain install "$RUSTUP_TOOLCHAIN"' in step.get("run", ""))
        self.assertEqual(toolchain["if"], rust)

        known = {name for name, _ in CHECK_GATES.GATES}
        suites = {}
        for command, step in steps_by_command.items():
            arguments = shlex.split(command)
            if arguments[:3] != ["python3", "tools/check-gates.py", "--json"]:
                continue
            self.assertNotIn(step["if"], suites, "Pro Job wird die Gate-Auswahl einmal ausgeführt")
            options = arguments[3:]
            self.assertEqual(len(options) % 2, 0)
            selected = {"--only": [], "--skip": []}
            for flag, name in zip(options[::2], options[1::2]):
                self.assertIn(flag, selected)
                self.assertIn(name, known)
                selected[flag].append(name)
            suites[step["if"]] = {
                name for name, _ in CHECK_GATES.select_gates(selected["--only"], selected["--skip"])
            }

        self.assertEqual(set(suites), {rust, browser})
        self.assertEqual(suites[browser], {"pnpm-install", "check-ipc", "test-tools", "test-ui"})
        self.assertEqual(suites[rust], known - suites[browser])
        self.assertIn("test-cargo-safety", suites[rust])


if __name__ == "__main__":
    unittest.main()

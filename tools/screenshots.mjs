#!/usr/bin/env node

/** Reproduzierbare README-Screenshots gegen die echte Oberfläche und die
 * Demo-Daten des Mock-Servers (`?demo`). Erzeugt hochauflösende PNGs (Retina,
 * Petrol hell und dunkel, Übersicht auf Englisch und Deutsch) in `screenshots/`.
 * Verändert keine Nutzerdaten und kein echtes App-Profil. Rendert `frontend/` über die kontrollierte
 * Tauri-Mockbrücke.
 *
 * Aufruf: `node tools/screenshots.mjs` (Node 20+, Playwright + Chromium).
 */

import { execFileSync, spawn } from "node:child_process";
import { createRequire } from "node:module";
import { createServer } from "node:net";
import { once } from "node:events";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { createBrowserCleanup, pythonCommand } from "./browser-cleanup.mjs";

const require = createRequire(import.meta.url);
let playwright;
try {
  playwright = require("playwright");
} catch (error) {
  throw new Error("Playwright fehlt. Zuerst `pnpm install` und `pnpm exec playwright install chromium` ausführen.", { cause: error });
}

const ROOT = new URL("..", import.meta.url);
const OUT = fileURLToPath(new URL("screenshots/", ROOT));

// Systembilder des aufnehmenden Macs, auf anderen Plattformen die
// plattformneutralen Ersatzsymbole. Die Demo enthält nur künstliche Namen.
async function demoIcons() {
  if (process.platform !== "darwin") return {};
  const dir = await mkdtemp(join(tmpdir(), "dd-icons-"));
  try {
    const binary = join(dir, "symbols");
    execFileSync("clang", ["-fobjc-arc", "-framework", "AppKit", "-framework", "UniformTypeIdentifiers", "-framework", "ImageIO", "-framework", "CoreGraphics",
      "native/macos-file-icons.m", "tools/screenshot-icons.m", "-o", binary], { cwd: fileURLToPath(ROOT) });
    const types = [":folder", "pdf", "jpg", "csv", "mov", "png", "vcf", "gpx", "md", "xlsx", "zip", "txt", "bak"];
    const icons = execFileSync(binary, types, { encoding: "utf8" }).split("\n");
    if (!icons[0]) throw Error("Kein Systembild für Ordner erhalten");
    return Object.fromEntries(types.map((type, i) => [type, icons[i]]));
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

async function freePort() {
  const probe = createServer();
  probe.listen(0, "127.0.0.1");
  await once(probe, "listening");
  const { port } = probe.address();
  probe.close();
  await once(probe, "close");
  return port;
}

async function waitForServer(url, cleanup) {
  for (let attempt = 0; attempt < 80; attempt += 1) {
    cleanup.checkServer();
    try {
      if ((await fetch(url)).ok) return;
    } catch (_) {
      // Der Server braucht üblicherweise nur wenige Schleifendurchläufe zum Start.
    }
    await new Promise(resolve => setTimeout(resolve, 25));
  }
  throw new Error("Mock-Server wurde nicht rechtzeitig erreichbar.");
}

// Jede Ansicht stellt ihren Zustand über die echte App-Verdrahtung her (native
// Menü-Ereignisse), damit die Screenshots zeigen, was Nutzer wirklich sehen.
const VIEWS = [
  {
    name: "overview",
    async setup(page, left, english) {
      await left.getByText(english ? "note.txt" : "notiz.txt").click();
      await page.locator("#btn-inspector").click();
      await page.getByRole("button", { name: english ? "Load Preview" : "Vorschau laden" }).click();
      await page.locator("#inspector pre").waitFor();
      await page.mouse.move(0, 0);
    },
  },
  {
    name: "sync",
    async setup(page) {
      await page.evaluate(() => window.__MOCK_EMIT__("menu", "sync_mode"));
      await page.locator("#sync-comparison-list [role=option]").first().waitFor();
      await page.waitForTimeout(300);
    },
  },
];

// Getrennte Kontexte verhindern, dass die Werkzeugauswahl der ersten
// Aufnahme in der zweiten Sprache schon gespeichert ist.
const captures = ["light", "dark"].flatMap(theme => ["en", "de"].map(lang => ({ theme, lang })));

const port = await freePort();
const baseUrl = `http://127.0.0.1:${port}`;
const server = spawn(pythonCommand(), ["tools/mock-ui-server.py", "--port", String(port)], {
  cwd: fileURLToPath(ROOT),
  stdio: ["ignore", "pipe", "pipe"],
});
let serverStderr = "";
server.stderr.setEncoding("utf8");
server.stderr.on("data", chunk => { serverStderr += chunk; });
const cleanup = createBrowserCleanup(server);

let browser;
const written = [];
try {
  await waitForServer(baseUrl, cleanup);
  await mkdir(OUT, { recursive: true });
  const executablePath = process.env.DOPPELDECKER_PLAYWRIGHT_EXECUTABLE || undefined;
  browser = await cleanup.launch(playwright.chromium, { headless: true, executablePath });

  const icons = await demoIcons();
  for (const { theme, lang } of captures) {
    const english = lang === "en";
    const context = await browser.newContext({
      colorScheme: theme,
      timezoneId: "Europe/Berlin",
      viewport: { width: 1360, height: 800 },
      deviceScaleFactor: 2,
    });
    // Vor dem Rendern: etwas breitere Seitenleiste (volle Verbindungsnamen) und
    // festes Theme, damit die Aufnahme reproduzierbar ist.
    await context.addInitScript(({ chosenTheme, icons, english }) => {
      window.__MOCK_FILE_ICONS__ = icons;
      // Drei kleine, rein synthetische Bilddateien für die Nordsee-Demoliste.
      // Auch bei der Aufnahme gelangt kein Bild aus einem Nutzerordner ins Repo.
      const miniature = (sky, water, sand, map = false) => {
        const canvas = document.createElement("canvas");
        canvas.width = 40;
        canvas.height = 30;
        const ctx = canvas.getContext("2d");
        const horizon = ctx.createLinearGradient(0, 0, 0, 16);
        horizon.addColorStop(0, sky);
        horizon.addColorStop(1, "#ffe9ca");
        ctx.fillStyle = map ? "#dbe6ac" : horizon;
        ctx.fillRect(0, 0, 40, 30);
        ctx.fillStyle = "#ffda8b";
        ctx.beginPath();
        ctx.arc(27, 11, 5, 0, Math.PI * 2);
        ctx.fill();
        ctx.fillStyle = water;
        ctx.fillRect(0, map ? 0 : 16, map ? 12 : 40, 30);
        ctx.fillStyle = sand;
        ctx.beginPath();
        ctx.moveTo(0, 17);
        ctx.quadraticCurveTo(10, 20, 40, 30);
        ctx.lineTo(0, 30);
        ctx.fill();
        ctx.strokeStyle = map ? "#d54b36" : "#fcf4da";
        ctx.lineWidth = map ? 3 : 1;
        ctx.beginPath();
        ctx.moveTo(6, map ? 29 : 19);
        ctx.lineTo(25, map ? 13 : 25);
        ctx.lineTo(36, map ? 1 : 28);
        ctx.stroke();
        return canvas.toDataURL().split(",")[1];
      };
      window.__MOCK_LIST_ICONS__ = {
        [english ? "Dunes.jpg" : "Dünen.jpg"]: miniature("#54b2eb", "#448c98", "#ebab56"),
        [english ? "North Sea.jpg" : "Nordsee.jpg"]: miniature("#ee8053", "#1a638f", "#29495a"),
        [english ? "Map.png" : "Karte.png"]: miniature("#dbe6ac", "#58bbe1", "#bfda88", true),
      };
      localStorage.setItem("doppeldecker-sidebar-width", "242");
      localStorage.setItem("doppeldecker-theme", chosenTheme);
    }, { chosenTheme: theme, icons, english });

    for (const view of VIEWS) {
      if (english && view.name === "sync") continue;
      const page = await context.newPage();
      const problems = [];
      page.on("pageerror", error => problems.push(error.message));
      page.on("console", message => { if (message.type() === "error") problems.push(message.text()); });

      await page.goto(`${baseUrl}/?demo=1&lang=${lang}`, { waitUntil: "networkidle" });
      const left = page.getByRole("listbox", { name: english ? /Left file list/ : /Linke Dateiliste/ });
      await left.waitFor();
      if (view.name === "overview") {
        await page.locator("#btn-settings").click();
        await page.locator('input[name="palette"][value="petrol"]').check();
        await page.waitForFunction(() => document.documentElement.dataset.palette === "petrol");
        await page.locator(".toolbar-settings summary").click();
        await page.getByRole("button", { name: english ? "Add Refresh" : "Aktualisieren hinzufügen" }).click();
        await page.getByRole("button", { name: english ? "Add New Folder" : "Neuer Ordner hinzufügen" }).click();
        await page.getByRole("button", { name: english ? "Done" : "Fertig", exact: true }).click();
      }
      // Der Browser hat keine nativen Ampelknöpfe im Fensterkopf.
      await page.evaluate(() => { document.documentElement.dataset.platform = "linux"; });
      await page.waitForTimeout(250);
      await view.setup(page, left, english);
      if (view.name === "overview") {
        await page.locator(`html[lang="${lang}"][data-palette="petrol"][data-resolved-theme="${theme}"]`).waitFor();
      }

      const mockErrors = await page.evaluate(() => window.__DOPPELDECKER_MOCK_ERRORS__ || []);
      if (mockErrors.length || problems.length) {
        throw new Error(`Fehler beim Rendern von ${view.name}/${theme}: ${[...mockErrors, ...problems].join(" | ")}`);
      }

      const filename = `${view.name}${english ? "-en" : ""}-${theme}.png`;
      await page.screenshot({ path: join(OUT, filename) });
      written.push(`screenshots/${filename}`);
      await page.close();
    }
    await context.close();
  }
  console.log("Geschrieben:\n  " + written.join("\n  "));
} catch (error) {
  if (serverStderr.trim()) console.error(serverStderr.trim());
  console.error(String(error?.stack || error));
  process.exitCode = 1;
} finally {
  await cleanup.close();
}

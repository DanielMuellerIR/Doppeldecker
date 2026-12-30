#!/usr/bin/env node
// Headless-Playwright-Prüfung für DE- und EN-Lokalisierung:
// Prüft Rahmenoberfläche, ARIA-Namen, Spaltenköpfe, Einstellungen inkl.
// übersetzter Farbwelten/Symbole, Neustart-Hinweis und gemischtes Regionalformat.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createServer } from "node:net";
import { chromium } from "playwright";
import { createBrowserCleanup, pythonCommand } from "../browser-cleanup.mjs";

const probe = createServer();
probe.listen(0, "127.0.0.1");
await once(probe, "listening");
const { port } = probe.address();
probe.close();
await once(probe, "close");

const server = spawn(pythonCommand(), ["tools/mock-ui-server.py", "--port", String(port)], {
  cwd: new URL("../..", import.meta.url),
  stdio: ["ignore", "ignore", "pipe"],
});
const cleanup = createBrowserCleanup(server);
const baseUrl = `http://127.0.0.1:${port}`;

for (let attempt = 0; attempt < 80; attempt += 1) {
  cleanup.checkServer();
  try {
    const response = await fetch(baseUrl);
    if (response.ok) break;
  } catch {
    // Server startet gerade.
  }
  await new Promise(resolve => setTimeout(resolve, 25));
}

const browser = await cleanup.launch(chromium, {
  headless: true,
  executablePath: process.env.DOPPELDECKER_PLAYWRIGHT_EXECUTABLE || undefined,
});
let failed = false;

async function runCase(name, query, fn) {
  const page = await browser.newPage({ viewport: { width: 1180, height: 760 } });
  const errors = [];
  page.on("pageerror", error => { errors.push(String(error)); console.error("PAGEERROR:", error); });
  page.on("console", msg => { if (msg.type() === "error") console.error("CONSOLE:", msg.text()); });
  try {
    await page.goto(`${baseUrl}/${query}`, { waitUntil: "domcontentloaded" });
    await page.locator('.pane[data-side="left"] .listing [role="option"]').first().waitFor({ timeout: 5000 });
    await fn(page);
    assert.deepEqual(errors, [], `Unerwartete JS-Fehler: ${errors.join("; ")}`);
    console.log(`ok  ${name}`);
  } catch (error) {
    failed = true;
    console.error(`FEHLER  ${name}\n${error.stack || error}`);
  } finally {
    await page.close();
  }
}

try {
  await runCase("EN-Start übersetzt Rahmenoberfläche, ARIA-Namen und Spaltenköpfe", "?lang=en&regional=en-US", async page => {
    assert.equal(await page.evaluate(() => document.documentElement.lang), "en");
    assert.equal(await page.locator("#btn-sync-mode .tool-caption").textContent(), "Synchronize");
    assert.equal(await page.locator("#btn-queue .tool-caption").textContent(), "Transfers");
    assert.equal(await page.locator("#btn-inspector .tool-caption").textContent(), "Inspector");
    assert.equal(await page.locator("#side-devices-title").textContent(), "Devices");
    assert.equal(await page.locator("#side-favorites-title").textContent(), "Favorites");
    assert.equal(await page.locator('.pane[data-side="left"] .listing').getAttribute("aria-label"), "Left file list");
    assert.equal(await page.locator('.pane[data-side="right"] .listing').getAttribute("aria-label"), "Right file list");
    assert.equal(await page.locator('.pane[data-side="left"] .col-name').getAttribute("aria-label"), "Name, sorted ascending");
    assert.equal(await page.locator('.pane[data-side="left"] .col-size').textContent(), "Size");
    assert.equal(await page.locator('.pane[data-side="left"] .col-date').textContent(), "Modified");
    assert.equal(await page.locator("#btn-sync").textContent(), "Prepare Sync Execution");
    await page.locator("#btn-sync-mode").click();
    await page.getByRole("radio", { name: "Right to left", exact: true }).check();
    const route = page.getByRole("group", { name: "Right to left", exact: true }).filter({ has: page.locator(".sync-route-arrow") });
    assert.equal(await route.locator('[data-pane-side="left"] .sync-route-role').textContent(), "Target");
    assert.equal(await route.locator('[data-pane-side="right"] .sync-route-role').textContent(), "Source");
    assert.equal(await route.locator(".sync-route-arrow").textContent(), "←");
    await page.locator("#sync-special > summary").click();
    await page.locator(".sync-exclude-help summary").click();
    const help = page.locator(".sync-exclude-help");
    assert.match(await help.innerText(), /Matching is case-sensitive/);
    assert.deepEqual(await help.locator("code").allTextContents(), ["*.tmp", "cache/**", "cache", "*", "?", "**"]);
  });

  await runCase("EN-Einstellungen übersetzen Farbwelten, App-Symbole und zeigen Neustart-Hinweis bei Sprachwechsel", "?lang=en&regional=en-US", async page => {
    await page.locator("#btn-settings").click();
    await page.locator("#modal").waitFor({ state: "visible" });
    assert.equal(await page.locator("#modal-title").textContent(), "Settings");
    const bodyText = await page.locator("#modal-body").innerText();
    assert.match(bodyText, /Graphite · Turquoise/);
    assert.match(bodyText, /Blue Sky/);
    assert.match(bodyText, /Northern Lights/);
    assert.match(bodyText, /Storm and Golden Light/);
    await page.locator("#toolbar-editor").locator("..").locator("summary").click();
    const toolbarText = await page.locator("#toolbar-editor").innerText();
    assert.match(toolbarText, /Icons Only/);
    assert.match(toolbarText, /Restore Defaults/);
    for (const [id, label] of [["refresh", "Refresh"], ["new_folder", "New Folder"]]) {
      await page.getByRole("button", { name: `Add ${label}`, exact: true }).click();
      const tool = page.locator(`.window-head [data-tool="${id}"]`);
      assert.equal(await tool.locator(".tool-caption").textContent(), label);
      assert.equal(await tool.getAttribute("title"), label);
      assert.equal(await tool.getAttribute("aria-label"), label);
    }
    const restartNote = page.locator("[data-language-restart-note]");
    assert.equal(await restartNote.isHidden(), true);

    await page.locator('select[data-setting="language"]').selectOption("de");
    await restartNote.waitFor({ state: "visible" });
    assert.match(await restartNote.textContent(), /Restart required/);
  });

  await runCase("Gemischter Modus: EN-Oberfläche mit deutschem Regionalformat (de-DE)", "?lang=en&regional=de-DE", async page => {
    assert.equal(await page.evaluate(() => document.documentElement.lang), "en");
    assert.equal(await page.locator("#btn-sync-mode").textContent(), "Synchronize");
    assert.deepEqual(await page.evaluate(async () => {
      const { fmtEntrySize } = await import("/ui-utils.js");
      return [1, 19].map(size => fmtEntrySize(size));
    }), ["1 byte", "19 bytes"]);
    const sizes = await page.locator('.pane[data-side="left"] .r-size').allTextContents();
    assert.ok(sizes.some(text => /,/.test(text) || /bytes?/.test(text)), `Unerwartete Größen: ${sizes.join(", ")}`);
  });

  for (const [width, height] of [[760, 480], [1180, 760]]) {
    await runCase(`Automatische englische UI und Dialoge bei ${width}×${height}`, "?systemLang=fr-FR&keyboard=1&update=available", async page => {
      await page.setViewportSize({ width, height });
      page.setDefaultTimeout(4000);
      assert.equal(await page.locator("html").getAttribute("lang"), "en");
      const menu = action => page.evaluate(action => { void window.__MOCK_EMIT__("menu", action); }, action);
      async function checkDialog(name, text) {
        const panel = page.getByRole("dialog", { name });
        await panel.waitFor();
        assert.match(await panel.innerText(), text);
        assert.doesNotMatch(await panel.ariaSnapshot(), /\b(?:Abbrechen|Schließen|Übertragungen|Löschen|Ordner|Dateiname|Durchsuchen|Vorschau erstellen|Sicherungen)\b/u);
        await page.keyboard.press("Escape");
        await panel.waitFor({ state: "hidden" });
      }
      await page.locator("#btn-settings").click();
      assert.equal(await page.locator('select[data-setting="language"]').inputValue(), "auto");
      await page.keyboard.press("Escape");
      await page.locator("#btn-queue").click();
      await checkDialog("Transfers", /No open transfers/);
      await page.locator("#btn-sync-mode").click();
      await page.locator("#sync-view").waitFor();
      assert.match(await page.locator("#sync-view").innerText(), /Add missing items/);
      await page.locator("#btn-sync-close").click();
      await menu("quarantine");
      await checkDialog("Restore Previous Versions", /no backups/);
      assert.equal(await page.evaluate(() => window.__TAURI__.core.invoke("quarantine_purge_phrase", { runId: "run-1" })), "PURGE run-1");
      await page.locator('[data-side="left"] .pane-search').click();
      await checkDialog("Search Files and Folders", /Name contains/);
      await page.locator("#conn-add").click();
      await checkDialog("Add Connection", /SFTP/);
      await page.getByRole("listbox", { name: /Left file list/ }).getByRole("option", { name: /Alpha.txt/ }).click();
      await menu("archive_pack");
      await checkDialog("Create ZIP Archive", /Create Preview/);
      await menu("check_updates");
      await checkDialog(/Update .* Available/, /Download and Install/);
    });
  }

  await runCase("Deutsch auf deutschem System und Quarantäne-Purge nutzt Backend-Phrase", "", async page => {
    assert.equal(await page.evaluate(() => document.documentElement.lang), "de");
    assert.equal(await page.locator("#btn-sync-mode").textContent(), "Synchronisieren");
    assert.equal(await page.locator('.pane[data-side="left"] .listing').getAttribute("aria-label"), "Linke Dateiliste");
    const phrase = await page.evaluate(() => window.__TAURI__.core.invoke("quarantine_purge_phrase", { runId: "lauf-1" }));
    assert.equal(phrase, "LEEREN lauf-1");
  });
} finally {
  await cleanup.close();
}

if (failed) process.exit(1);

#!/usr/bin/env node
// Prüft die komplette Pane-/Menü-/Dialog-Verbindung ohne Dateisystemmutation.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createServer } from "node:net";
import { chromium } from "playwright";
import { createBrowserCleanup, pythonCommand } from "../browser-cleanup.mjs";

const probe = createServer().listen(0, "127.0.0.1");
await once(probe, "listening");
const url = `http://127.0.0.1:${probe.address().port}`;
const port = probe.address().port;
probe.close();
await once(probe, "close");
const server = spawn(pythonCommand(), ["tools/mock-ui-server.py", "--port", String(port)], {
  cwd: new URL("../..", import.meta.url), stdio: ["ignore", "ignore", "pipe"],
});
const cleanup = createBrowserCleanup(server);
let browser;

async function runCase(name, check) {
  const page = await browser.newPage({ viewport: { width: 760, height: 600 } });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  try {
    page.setDefaultTimeout(5000);
    await page.goto(`${url}/?keyboard=1`, { waitUntil: "networkidle" });
    const left = page.getByRole("listbox", { name: /Linke Dateiliste/ });
    await left.getByRole("option", { name: /Alpha.txt/ }).waitFor();
    await page.evaluate(() => {
      const invoke = window.__TAURI__.core.invoke;
      window.analysisCalls = [];
      window.fileTransfers = [];
      window.analysisResults = [];
      window.analysisCancels = [];
      window.__TAURI__.core.invoke = async (command, args) => {
        switch (command) {
          case "analyze_files_in_window":
            window.analysisCalls.push(args);
            return new Promise((resolve, reject) => window.analysisResults.push({ resolve, reject }));
          case "cancel_file_analysis": window.analysisCancels.push(args.clientToken); return null;
          case "scan_dir": {
            const listing = await invoke(command, { path: args.path, showHidden: args.showHidden });
            if (args.duplicateHandoff) {
              listing.verified_duplicate_names = args.duplicateHandoff.groups.flatMap(group =>
                group.retained.some(item => item.version === `unchanged:${item.path}`)
                  ? group.selected.filter(item => item.version === `unchanged:${item.path}`)
                    .map(item => item.path.split("/").at(-1)) : []);
            }
            return listing;
          }
          default:
            if (/delete|trash|queue/.test(command)) window.fileTransfers.push(command);
            return invoke(command, args);
        }
      };
    });
    await check(page, left);
    assert.deepEqual(errors, []);
    assert.deepEqual(await page.evaluate(() => window.__DOPPELDECKER_MOCK_ERRORS__), []);
    console.log(`ok ${name}`);
  } catch (error) {
    console.error(name, errors);
    throw error;
  } finally {
    await page.close();
  }
}

const stats = { entries: 3, directories: 1, bytes_read: 0, issues: 0 };
const report = { status: "complete", stats, limit: null, issues: [] };
const root = "/mock/quelle";
const resultItem = (name, bytes) => ({ path: `${root}/${name}`, name, parent: root, bytes });
async function menu(page, action) {
  await page.evaluate(action => window.__MOCK_EMIT__("menu", action), action);
  const dialog = page.getByRole("dialog");
  await dialog.waitFor();
  await page.waitForFunction(() => window.analysisResults.length === 1);
  return dialog;
}
async function answer(page, response) {
  await page.evaluate(result => window.analysisResults[0].resolve(result), response);
}

try {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    cleanup.checkServer();
    try { if ((await fetch(url)).ok) break; } catch { /* Serverstart */ }
    await new Promise(resolve => setTimeout(resolve, 25));
  }
  browser = await cleanup.launch(chromium, { headless: true, executablePath: process.env.DOPPELDECKER_PLAYWRIGHT_EXECUTABLE || undefined });
  await runCase("Zwei Dateien öffnen über das Kontextmenü den Prüfsummenvergleich", async (page, left) => {
    const alpha = left.getByRole("option", { name: /Alpha.txt/ });
    const beta = left.getByRole("option", { name: /Beta.txt/ });
    await alpha.click();
    await beta.click({ modifiers: ["ControlOrMeta"] });
    await beta.click({ button: "right" });
    await page.getByRole("menuitem", { name: "Prüfsummen vergleichen", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Prüfsummen vergleichen" });
    await page.waitForFunction(() => window.analysisResults.length === 1);
    const request = await page.evaluate(() => window.analysisCalls[0].request);
    assert.equal(request.mode, "checksum");
    assert.deepEqual(request.files.map(({ name }) => name).sort(), ["Alpha.txt", "Beta.txt"]);
    assert.ok(request.files.every(({ parent }) => parent === root));
    await answer(page, { mode: "checksum", equal: true, files: request.files.map(file => ({
      path: `${file.parent}/${file.name}`, bytes: 42, digest: "d".repeat(64),
    })) });
    await dialog.getByText("Die Prüfsummen stimmen überein.").waitFor();
    assert.equal(await dialog.locator("code").count(), 2);
    assert.equal(await dialog.getByRole("button", { name: "Schließen" }).evaluate(el => el === document.activeElement), true);
  });
  for (const scenario of ["stable", "drift", "hidden"]) {
    await runCase(scenario === "hidden" ? "Ausgeblendeter Duplikattreffer markiert keine andere Datei" : scenario === "drift" ? "Ohne verbliebene Originalkopie wird kein Duplikat ausgewählt" : "Duplikate übernehmen nur ausgewählte Namen und lassen eine Datei pro Gruppe übrig", async (page, left) => {
      const candidates = await page.evaluate(async () => {
        const listing = await window.__TAURI__.core.invoke("scan_dir", { path: "/mock/quelle", showHidden: true });
        return listing.entries.filter(entry => ["Alpha.txt", "Beta.txt"].includes(entry.name)).map(entry => ({
          path: `/mock/quelle/${entry.name}`, name: entry.name, parent: "/mock/quelle", bytes: entry.size,
          mtime: entry.mtime, hard_links: entry.hard_links ?? null, device: entry.device, inode: entry.inode,
          inode_high: entry.inode_high ?? null, version: `unchanged:/mock/quelle/${entry.name}`,
        }));
      });
      if (scenario === "hidden") {
        await page.evaluate(() => {
          const invoke = window.__TAURI__.core.invoke;
          window.__TAURI__.core.invoke = async (command, args) => {
            if (command === "scan_dir" && args.path === "/mock/gleich") {
              const listing = await invoke(command, { ...args, path: "/mock/quelle" });
              return { ...listing, path: "/mock/gleich", entries: listing.entries.filter(entry => entry.name === "Beta.txt") };
            }
            return invoke(command, args);
          };
        });
        const rightPath = page.locator('.pane[data-side="right"] .path');
        await rightPath.fill("/mock/gleich");
        await rightPath.press("Enter");
        await page.locator('.pane[data-side="right"] .listing').getByRole("option", { name: /Beta.txt/ }).waitFor();
        await page.evaluate(() => window.__MOCK_EMIT__("menu", "compare_folders"));
        await page.locator("#hide-matches").check();
      }
      await left.getByRole("option", { name: /Alpha.txt/ }).click();
      const dialog = await menu(page, "find_duplicates");
      const beta = candidates.find(file => file.name === "Beta.txt");
      if (scenario === "drift") candidates.find(file => file.name === "Alpha.txt").version = "changed";
      await answer(page, { mode: "duplicates", root, report, groups: [{ bytes: beta.bytes, files: candidates }] });
      await dialog.getByRole("checkbox", { name: "Beta.txt" }).check();
      assert.equal(await dialog.getByRole("checkbox", { name: "Alpha.txt" }).isDisabled(), true);
      await dialog.getByRole("button", { name: "1 in „/mock/quelle“ auswählen" }).click();
      await dialog.waitFor({ state: "hidden" });
      if (scenario !== "stable") {
        await page.getByText(/0 von 1 Dateien wurden im Ordner erneut erkannt/).waitFor();
        assert.equal(await left.getByRole("option", { name: /Beta.txt/, selected: true }).count(), 0);
        if (scenario === "hidden") {
          assert.equal(await left.getByRole("option", { selected: true }).count(), 0);
          assert.equal(await left.getAttribute("aria-activedescendant"), null);
        }
      } else {
        await left.getByRole("option", { name: /Beta.txt/, selected: true }).waitFor();
      }
      assert.equal(await page.evaluate(() => window.fileTransfers.some(command => /delete|trash_paths/.test(command))), false);
    });
  }
  await runCase("Speicherplatzbalken zeigen Anteil und öffnen einen großen Ordner", async (page, left) => {
    await left.getByRole("option", { name: /Alpha.txt/ }).click();
    const dialog = await menu(page, "disk_usage");
    await answer(page, { mode: "space", root, report, bytes: 100,
      files: [resultItem("Beta.txt", 40)], folders: [resultItem("Unterordner", 60)],
    });
    const meter = dialog.getByRole("meter", { name: /Unterordner/ });
    assert.equal(await meter.evaluate(element => element.value / element.max), 0.6);
    await dialog.getByRole("button", { name: "Unterordner", exact: true }).click();
    await page.waitForFunction(() => document.querySelector('[data-side="left"] .path').value === "/mock/quelle/Unterordner");
  });
  await runCase("Abbruch vor dem ersten Fortschritt erreicht nur den eigenen Lauf", async (page, left) => {
    await left.getByRole("option", { name: /Alpha.txt/ }).click();
    const dialog = await menu(page, "disk_usage");
    await dialog.getByRole("button", { name: "Analyse abbrechen" }).click();
    await page.evaluate(stats => {
      const { clientToken } = window.analysisCalls[0];
      window.__MOCK_EMIT__("analysis-progress", { client_token: clientToken + 1, stats });
      window.__MOCK_EMIT__("analysis-progress", { client_token: clientToken, stats });
    }, stats);
    await page.waitForFunction(() => window.analysisCancels.length === 1);
    assert.equal(await page.evaluate(() => window.analysisCancels[0] === window.analysisCalls[0].clientToken), true);
    await page.evaluate(() => window.analysisResults[0].reject({ code: "interrupted", message: "Abbruch" }));
    await dialog.getByText("Analyse abgebrochen.", { exact: true }).waitFor();
  });
} finally {
  await cleanup.close();
}

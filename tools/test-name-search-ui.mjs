#!/usr/bin/env node
// Echte Oberfläche, kontrollierte Leseantworten; keine Nutzerdateien oder Appdaten.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import { once } from "node:events";
import { createServer } from "node:net";
import { chromium } from "playwright";
import { createBrowserCleanup, pythonCommand } from "./browser-cleanup.mjs";

const readResults = JSON.parse(await readFile(new URL("./tests/command-read-results.json", import.meta.url)));
const searchWire = JSON.parse(await readFile(new URL("./tests/name-search-wire.json", import.meta.url)));

const probe = createServer(); probe.listen(0, "127.0.0.1"); await once(probe, "listening");
const port = probe.address().port; probe.close(); await once(probe, "close");
const server = spawn(pythonCommand(), ["tools/mock-ui-server.py", "--port", String(port)], {
  cwd: new URL("..", import.meta.url), stdio: ["ignore", "ignore", "pipe"],
});
server.stderr.resume();
const cleanup = createBrowserCleanup(server);
let browser;
let failures = 0;
async function setup(page, query = "") {
  await page.goto(`http://127.0.0.1:${port}/${query}`, { waitUntil: "networkidle" });
  await page.getByRole("listbox", { name: /Linke Dateiliste/ }).waitFor();
  await page.waitForFunction(() => document.querySelector('[data-side="left"] .path').value.length > 0);
  await page.evaluate(() => {
    const original = window.__TAURI__.core.invoke;
    window.__SEARCH_CALLS__ = [];
    window.__SEARCH_CANCELS__ = [];
    window.__SEARCH_CHECKS__ = [];
    window.__SEARCH_COPIES__ = [];
    window.__SEARCH_HOLD__ = false;
    window.__SEARCH_BUSY__ = false;
    window.__SEARCH_RELEASES__ = [];
    window.__TAURI__.core.invoke = async (command, args) => {
      if (command === "start_name_search") {
        const request = structuredClone(args.request);
        const runId = window.__SEARCH_CALLS__.push(request);
        if (window.__SEARCH_BUSY__) throw {code: "busy", message: "Die andere Seite sucht noch"};
        if (window.__SEARCH_HOLD__) await new Promise(resolve => window.__SEARCH_RELEASES__.push(resolve));
        return { run_id: runId };
      }
      if (command === "cancel_name_search") {
        window.__SEARCH_CANCELS__.push(structuredClone(args)); return null;
      }
      if (command === "verify_name_search_hits") {
        window.__SEARCH_CHECKS__.push(structuredClone(args.request));
        if (window.__SEARCH_STALE__) throw {code: "plan_drift", message: "Suchtreffer hat sich geändert"};
        return null;
      }
      if (command === "copy_paths" || command === "enqueue_provider_file") window.__SEARCH_COPIES__.push(structuredClone(args.request));
      return original(command, args);
    };
    window.__SEARCH_EMIT__ = (index, result, failed = false) => {
      const request = window.__SEARCH_CALLS__[index];
      window.__MOCK_EMIT__(failed ? "name-search-error" : "name-search-update", {
        run_id: index + 1, client_token: request.clientToken, side: request.side, result,
      });
    };
  });
}
const hit = (name, parent = "/mock/quelle") => ({ name, parent, relative_path: name, is_dir: false, is_symlink: false,
  observation: { kind: "file", size: "20", mtime: 1680000000, device: null, inode: null, inode_high: null } });
const update = (status, hits = [], issues = [], extra = {}) => ({ status, hits, issues, limit: null,
  stats: { entries: 101, directories: 3, hits: hits.length, skipped: issues.length, issues: issues.length }, ...extra });
async function emit(page, index, result) { await page.evaluate(([i, result]) => window.__SEARCH_EMIT__(i, result), [index, result]); }
async function open(page, side = "left") {
  await page.locator(`[data-side="${side}"] .pane-search`).click();
  return page.getByRole("dialog", { name: "Dateien und Ordner suchen" });
}
async function start(page, dialog, query = "txt", count = 1) {
  await dialog.getByLabel("Name enthält", { exact: true }).fill(query);
  await dialog.getByRole("button", { name: "Suchen", exact: true }).click();
  await page.waitForFunction(count => window.__SEARCH_CALLS__.length === count, count);
}
async function test(name, action, query = "") {
  const context = await browser.newContext(); const page = await context.newPage();
  page.setDefaultTimeout(5000);
  const errors = []; page.on("pageerror", error => errors.push(error.message));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  try {
    await setup(page, query); await action(page);
    assert.deepEqual(errors, []);
    assert.deepEqual(await page.evaluate(() => window.__DOPPELDECKER_MOCK_ERRORS__), []);
    console.log(`ok ${name}`);
  } catch (error) { failures += 1; console.error(`FEHLER ${name}\n${error.stack}\nBrowser: ${errors.join("; ")}`); }
  finally { await context.close(); }
}
try {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    try { if ((await fetch(`http://127.0.0.1:${port}/`)).ok) break; } catch (_) { /* Serverstart */ }
    await new Promise(resolve => setTimeout(resolve, 25));
  }
  browser = await cleanup.launch(chromium, { headless: true, executablePath: process.env.DOPPELDECKER_PLAYWRIGHT_EXECUTABLE || undefined });
  await test("Startantwort der Namenssuche entspricht dem Rust-IPC-Vertrag", async page => {
    const started = await page.evaluate(async request => {
      const { startNameSearch } = await import("/name-search-api.js");
      return startNameSearch(request);
    }, searchWire);
    assert.deepEqual(started, readResults.nameSearchStarted);
  });
  await test("Ein Listenerfehler lässt die Suche ohne Doppelregistrierung erneut starten", async page => {
    await page.evaluate(() => {
      const webview = window.__TAURI__.webview.getCurrentWebview();
      const original = webview.listen.bind(webview);
      window.__SEARCH_LISTENER_CALLS__ = [];
      webview.listen = async (name, callback) => {
        window.__SEARCH_LISTENER_CALLS__.push(name);
        if (name === "name-search-error" && window.__SEARCH_LISTENER_CALLS__.filter(value => value === name).length === 1) {
          throw new Error("Vorübergehender Listenerfehler");
        }
        return original(name, callback);
      };
    });
    const dialog = await open(page);
    await dialog.getByLabel("Name enthält", { exact: true }).fill("txt");
    await dialog.getByRole("button", { name: "Suchen", exact: true }).click();
    await dialog.getByRole("alert").filter({ hasText: "Vorübergehender Listenerfehler" }).waitFor();
    assert.equal(await page.evaluate(() => window.__SEARCH_CALLS__.length), 0);

    await start(page, dialog);
    assert.deepEqual(await page.evaluate(() => window.__SEARCH_LISTENER_CALLS__), [
      "name-search-update", "name-search-error", "name-search-error",
    ]);
    await emit(page, 0, update("complete", [hit("wieder-da.txt")]));
    await dialog.getByRole("button", { name: "Datei · wieder-da.txt", exact: true }).waitFor();
    assert.equal(await dialog.locator(".name-search-hit").count(), 1);
  });
  await test("Eine geänderte Pane startet nach verspäteter Listener-Anmeldung keine Suche", async page => {
    await page.evaluate(async () => {
      const { createNameSearchUi } = await import("/name-search-ui.js");
      const webview = window.__TAURI__.webview.getCurrentWebview();
      const listen = webview.listen.bind(webview);
      webview.listen = async (name, callback) => {
        if (name === "name-search-update") {
          await new Promise(resolve => { window.__SEARCH_RELEASE_LISTENER__ = resolve; });
        }
        return listen(name, callback);
      };
      const pane = { path: "/mock/quelle", provider: "local", navigationRevision: 0 };
      window.__SEARCH_CHANGE_PANE__ = () => { pane.path = "/mock/anders"; pane.navigationRevision += 1; };
      createNameSearchUi({
        panes: { left: pane },
        endpoint: () => ({ type: "Local", root: pane.path }),
        activate() {},
        revealHit() {},
      }).open("left");
    });
    const dialog = page.getByRole("dialog", { name: "Dateien und Ordner suchen" });
    await dialog.getByLabel("Name enthält", { exact: true }).fill("txt");
    await dialog.getByRole("button", { name: "Suchen", exact: true }).click();
    await page.waitForFunction(() => window.__SEARCH_RELEASE_LISTENER__ !== undefined);
    await page.evaluate(() => { window.__SEARCH_CHANGE_PANE__(); window.__SEARCH_RELEASE_LISTENER__(); });
    await dialog.getByRole("status").filter({ hasText: "Suche abgebrochen" }).waitFor();
    assert.deepEqual(await page.evaluate(() => window.__SEARCH_CALLS__), []);
  });
  for (const method of ["Klick", "Enter"]) {
    await test(`Start per ${method} hält den Dialogfokus und Escape cancelt vor der Lauf-ID`, async page => {
      await page.evaluate(() => { window.__SEARCH_HOLD__ = true; });
      const dialog = await open(page);
      const input = dialog.getByLabel("Name enthält", { exact: true });
      await input.fill("txt");
      if (method === "Klick") await dialog.getByRole("button", { name: "Suchen", exact: true }).click();
      else await input.press("Enter");
      await page.waitForFunction(() => window.__SEARCH_CALLS__.length === 1);
      assert.equal(await dialog.evaluate(element => element.contains(document.activeElement)), true,
        "Das Deaktivieren des Auslösers darf den Fokus nicht auf body verlieren.");
      await page.keyboard.press("Escape");
      await dialog.waitFor({ state: "hidden" });
      await page.waitForFunction(() => window.__SEARCH_CANCELS__.length === 1);
      const token = await page.evaluate(() => window.__SEARCH_CALLS__[0].clientToken);
      assert.equal(await page.evaluate(() => window.__SEARCH_CANCELS__[0].clientToken), token);
      await page.evaluate(() => window.__SEARCH_RELEASES__[0]());
      await page.waitForFunction(() => window.__SEARCH_CANCELS__.length === 2);
      assert.equal(await page.evaluate(token => window.__SEARCH_CANCELS__.every(call => call.clientToken === token), token), true);
    });
  }
  await test("Suche zeigt Teilbilanz, alle Ergebnisseiten und pfadgenaue Fehler", async page => {
    const dialog = await open(page); await start(page, dialog);
    const hits = Array.from({ length: 101 }, (_, index) => hit(`Treffer${index}.txt`));
    await emit(page, 0, update("running", hits));
    assert.equal(await dialog.locator(".name-search-hit").count(), 100);
    await dialog.getByRole("button", { name: "Weiter", exact: true }).click();
    await dialog.getByRole("button", { name: "Datei · Treffer100.txt", exact: true }).waitFor();
    await emit(page, 0, update("partial", [], [{ path: "/mock/quelle/gesperrt", message: "Kein Zugriff", code: "permission_denied" }], {
      stats: { entries: 150, directories: 4, hits: 101, skipped: 1, issues: 1 },
    }));
    await dialog.getByRole("status").filter({ hasText: "Unvollständige Suche" }).waitFor();
    await dialog.getByText(/Fehler und ausgelassene Namen/).click();
    assert.match(await dialog.locator("pre").textContent(), /\/mock\/quelle\/gesperrt: Kein Zugriff/);
    await dialog.getByRole("button", { name: "Zurück", exact: true }).click();
    assert.equal(await dialog.locator(".name-search-hit").count(), 100);
  });
  await test("Treffer navigiert zum Elternordner und leert den Schnellfilter", async page => {
    await page.locator('[data-side="left"] .filter-toggle').click();
    const filter = page.locator('[data-side="left"] .pane-filter-text');
    await filter.fill("kein Treffer");
    const dialog = await open(page); await start(page, dialog, "Beispiel");
    await emit(page, 0, update("complete", [hit("Beispiel.txt", "/mock/quelle")]));
    await dialog.getByRole("button", { name: "Datei · Beispiel.txt", exact: true }).click();
    await dialog.waitFor({ state: "hidden" });
    await page.waitForFunction(() => document.querySelector('[data-side="left"] .pane-filter-text').value === "");
    assert.equal(await page.locator('[data-side="left"] .path').inputValue(), "/mock/quelle");
    await page.locator('[data-side="left"] [role="option"][aria-selected="true"]').filter({ hasText: "Beispiel.txt" }).waitFor();
    await page.getByRole("button", { name: "Suchergebnisse (1)", exact: true }).click();
    await dialog.getByRole("button", { name: "Datei · Beispiel.txt", exact: true }).waitFor();
    assert.equal(await page.evaluate(() => window.__SEARCH_CALLS__.length), 1);
    assert.deepEqual(await page.evaluate(() => window.__SEARCH_CHECKS__[0].hits.map(item => item.name)), ["Beispiel.txt"]);
  });
  await test("Erweiterte Filter senden Typ, Bytegrenzen, Kalendertage, Muster und Text", async page => {
    const dialog = await open(page);
    await dialog.getByLabel("Platzhalter * und ? für den ganzen Namen").check();
    await dialog.getByLabel("Namensmuster", { exact: true }).fill("Rechnung-?.txt");
    await dialog.getByText("Weitere Filter", { exact: true }).click();
    await dialog.getByLabel("Typ", { exact: true }).selectOption("file");
    await dialog.getByLabel("Größe mindestens (Byte)", { exact: true }).fill("0");
    await dialog.getByLabel("Größe höchstens (Byte)", { exact: true }).fill("1024");
    await dialog.getByLabel("Geändert ab", { exact: true }).fill("2026-03-29");
    await dialog.getByLabel("Geändert bis einschließlich", { exact: true }).fill("2026-03-29");
    await dialog.getByLabel("Dateiinhalt enthält", { exact: true }).fill("Kundennummer");
    await dialog.getByRole("button", { name: "Suchen", exact: true }).click();
    await page.waitForFunction(() => window.__SEARCH_CALLS__.length === 1);
    const values = await page.evaluate(() => ({
      options: window.__SEARCH_CALLS__[0].options,
      from: new Date("2026-03-29T00:00:00").getTime() / 1000,
      before: new Date("2026-03-30T00:00:00").getTime() / 1000,
    }));
    assert.deepEqual(values.options, {
      query: "Rechnung-?.txt", caseSensitive: false, includeHidden: false, wildcard: true,
      kind: "file", minBytes: 0, maxBytes: 1024, modifiedFrom: values.from,
      modifiedBefore: values.before, content: "Kundennummer",
    });
  });
  await test("Mehrfachkopie prüft die ausgewählten Treffer frisch und behält ihre Auswahl", async page => {
    const dialog = await open(page); await start(page, dialog);
    await emit(page, 0, update("complete", [
      hit("Beispiel.txt"),
      { ...hit("Unterordner.txt", "/mock/quelle/Unterordner"), relative_path: "Unterordner/Unterordner.txt" },
    ]));
    await dialog.getByRole("button", { name: "Alle Treffer auswählen", exact: true }).click();
    await dialog.getByRole("button", { name: "In andere Pane kopieren", exact: true }).click();
    await dialog.waitFor({ state: "hidden" });
    await page.waitForFunction(() => window.__SEARCH_COPIES__.length === 2);
    const { checks, copies } = await page.evaluate(() => ({ checks: window.__SEARCH_CHECKS__, copies: window.__SEARCH_COPIES__ }));
    assert.equal(checks.length, 1);
    assert.equal(checks[0].endpoint.root, "/mock/quelle");
    assert.deepEqual(checks[0].hits.map(item => item.name), ["Beispiel.txt", "Unterordner.txt"]);
    assert.deepEqual(copies.map(item => item.items), [
      ["/mock/quelle/Beispiel.txt"], ["/mock/quelle/Unterordner/Unterordner.txt"],
    ]);
    assert.ok(copies.every(item => item.destDir === "/mock/ziel"));
    await page.getByRole("button", { name: "Suchergebnisse (2)", exact: true }).click();
    await dialog.getByText("2 ausgewählt", { exact: true }).waitFor();
  });
  await test("Ein veralteter Treffer löst keine Kopie aus und bleibt sichtbar", async page => {
    const dialog = await open(page); await start(page, dialog);
    await emit(page, 0, update("complete", [hit("Beispiel.txt")]));
    await page.evaluate(() => { window.__SEARCH_STALE__ = true; });
    await dialog.getByRole("checkbox", { name: "Beispiel.txt auswählen", exact: true }).check();
    await dialog.getByRole("button", { name: "In andere Pane kopieren", exact: true }).click();
    await dialog.getByRole("alert").filter({ hasText: "Suchtreffer hat sich geändert" }).waitFor();
    assert.deepEqual(await page.evaluate(() => window.__SEARCH_COPIES__), []);
    assert.equal(await dialog.getByRole("checkbox", { name: "Beispiel.txt auswählen", exact: true }).isChecked(), true);
  });
  await test("Versteckter Treffer wird nach Navigation sichtbar ausgewählt", async page => {
    const dialog = await open(page); await start(page, dialog, "verborgen");
    await emit(page, 0, update("complete", [hit(".verborgen")]));
    await dialog.getByRole("button", { name: "Datei · .verborgen", exact: true }).click();
    await page.locator('[data-side="left"] [role="option"][aria-selected="true"]').filter({ hasText: ".verborgen" }).waitFor();
  }, "?keyboard=1");
  await test("Native Verstecktmarkierung ohne Punktnamen wird beim Öffnen angezeigt", async page => {
    await page.evaluate(() => {
      const original = window.__TAURI__.core.invoke;
      window.__HIDDEN_REVEAL_SCANS__ = [];
      window.__TAURI__.core.invoke = async (command,args) => {
        const result = await original(command,args);
        if (command === "scan_dir") {
          window.__HIDDEN_REVEAL_SCANS__.push(args.showHidden);
          if (!args.showHidden) result.entries = result.entries.filter(entry=>entry.name!=="Beispiel.txt");
        }
        return result;
      };
    });
    const dialog = await open(page); await start(page,dialog,"Beispiel");
    await emit(page,0,update("complete",[{...hit("Beispiel.txt"),is_hidden:true}]));
    await dialog.getByRole("button",{name:"Datei · Beispiel.txt",exact:true}).click();
    await page.locator('[data-side="left"] [role="option"][aria-selected="true"]').filter({hasText:"Beispiel.txt"}).waitFor();
    assert.equal(await page.evaluate(()=>window.__HIDDEN_REVEAL_SCANS__.at(-1)),true);
  });
  await test("Grenze bleibt sichtbare unvollständige Bilanz", async page => {
    const dialog = await open(page); await start(page, dialog);
    await emit(page, 0, update("limited", [hit("Beispiel.txt")], [], { limit: "Treffergrenze von 5000 Treffern erreicht" }));
    await dialog.getByRole("status").filter({ hasText: "Suchgrenze erreicht · unvollständig" }).waitFor();
    assert.match(await dialog.locator(".name-search-note").textContent(), /5000 Treffern/);
    assert.equal(await dialog.getByRole("button", { name: "Suchen", exact: true }).isEnabled(), true);
  });
  await test("Abbruch und Schließen verwerfen verspätete Treffer des alten Laufs", async page => {
    let dialog = await open(page); await start(page, dialog);
    await dialog.getByRole("button", { name: "Suche abbrechen", exact: true }).click();
    await page.waitForFunction(() => window.__SEARCH_CANCELS__.length === 1);
    assert.equal(await dialog.getByRole("button", { name: "Suchen", exact: true }).isDisabled(), true);
    await emit(page, 0, update("cancelled", [hit("Alt.txt")]));
    await dialog.getByRole("status").filter({ hasText: "Suche abgebrochen" }).waitFor();
    await dialog.getByRole("button", { name: "Schließen", exact: true }).click();
    dialog = await open(page); await start(page, dialog, "Neu", 2);
    await emit(page, 0, update("complete", [hit("Verspätet.txt")]));
    await emit(page, 1, update("complete", [hit("Neu.txt")]));
    assert.equal(await dialog.locator(".name-search-hit").count(), 1);
    assert.match(await dialog.locator(".name-search-hit").textContent(), /Neu.txt/);
  });
  await test("Späte Startantwort setzt Folgelauf und seinen Fokus nicht zurück", async page => {
    await page.evaluate(() => { window.__SEARCH_HOLD__ = true; });
    let dialog = await open(page); await start(page, dialog, "Alt");
    await emit(page, 0, update("complete", [hit("Alt.txt")]));
    await page.keyboard.press("Escape");
    await dialog.waitFor({ state: "hidden" });
    dialog = await open(page);
    await start(page, dialog, "Neu", 2);
    await page.evaluate(() => { window.__SEARCH_RELEASES__[0](); window.__SEARCH_RELEASES__[1](); });
    await emit(page, 1, update("running", [hit("Neu.txt")]));
    const button = dialog.getByRole("button", { name: "Datei · Neu.txt", exact: true });
    await button.focus();
    await emit(page, 1, update("running", [hit("Zusatz.txt")], [], { stats: { hits: 2, entries: 2, directories: 2, skipped: 0, issues: 0 } }));
    assert.equal(await button.evaluate(element => element === document.activeElement), true);
    await emit(page, 1, update("complete", [], [], { stats: { hits: 2, entries: 2, directories: 2, skipped: 0, issues: 0 } }));
    assert.equal(await dialog.locator(".name-search-hit").count(), 2);
    assert.doesNotMatch(await dialog.locator(".name-search-results").textContent(), /Alt.txt/);
  });
  await test("Abgelehnter Neustart behält wiedergeöffnete Treffer und Auswahl", async page => {
    let dialog = await open(page);
    await start(page, dialog);
    await emit(page, 0, update("complete", [hit("Alt.txt")]));
    await dialog.getByRole("checkbox", { name: /Alt.txt/ }).check();
    await dialog.getByRole("button", { name: "Schließen", exact: true }).click();
    await page.locator('.pane[data-side="left"] .name-search-resume').click();
    dialog = page.getByRole("dialog", { name: "Dateien und Ordner suchen" });
    await page.evaluate(() => { window.__SEARCH_BUSY__ = true; });
    await start(page, dialog, "Neu", 2);
    await dialog.getByText("Die andere Seite sucht noch").waitFor();
    assert.equal(await dialog.getByRole("checkbox", { name: /Alt.txt/ }).isChecked(), true);
  });
  for (const provider of ["sftp", "ftps", "webdav", "smb"]) {
    await test(`${provider}: Suche bindet aktive Pane, Profilrevision und Sitzung`, async page => {
      await page.locator(`#connection-list [data-protocol="${provider}"][data-id="mock_${provider}"]`).click();
      const path = page.locator('[data-side="left"] .path'); await path.fill("/from"); await path.press("Enter");
      await page.waitForFunction(() => document.querySelector('[data-side="left"] .path').value === "/from");
      const dialog = await open(page);
      await dialog.getByLabel("Groß-/Kleinschreibung beachten").check();
      await dialog.getByLabel("Versteckte Namen und Ordner einbeziehen").check();
      await start(page, dialog, "Remote");
      const [request] = await page.evaluate(() => window.__SEARCH_CALLS__);
      assert.equal(request.endpoint.provider, provider);
      assert.equal(request.endpoint.root, "/from");
      assert.equal(request.endpoint.profileId, `mock_${provider}`);
      assert.equal(request.sessionGeneration, 1);
      assert.equal(Number.isSafeInteger(request.endpoint.profileRevision), true);
      assert.equal(request.options.caseSensitive, true);
      assert.equal(request.options.includeHidden, true);
      await emit(page, 0, update("complete", [hit("remote.txt", "/from")]));
      await dialog.getByRole("button", { name: "Datei · remote.txt", exact: true }).click();
      await dialog.waitFor({ state: "hidden" });
      assert.equal(await path.inputValue(), "/from");
    });
  }
  await test("SFTP-Namenssuche erhält ihre Bindung und bricht nur den aktuellen Lauf ab", async page => {
    await page.locator('#connection-list [data-protocol="sftp"][data-id="mock_sftp"]').click();
    await page.locator('[data-side="left"] .row.dir').filter({ hasText: "remote" }).waitFor();
    const path = page.locator('[data-side="left"] .path');
    await path.fill(searchWire.endpoint.root);
    await path.press("Enter");
    await page.waitForFunction(root => document.querySelector('[data-side="left"] .path').value === root, searchWire.endpoint.root);

    const dialog = await open(page);
    await dialog.getByLabel("Groß-/Kleinschreibung beachten").check();
    await dialog.getByLabel("Versteckte Namen und Ordner einbeziehen").check();
    await start(page, dialog, searchWire.options.query);
    const [request] = await page.evaluate(() => window.__SEARCH_CALLS__);
    assert.ok(Number.isSafeInteger(request.clientToken));
    assert.deepEqual(request, { ...searchWire, clientToken: request.clientToken });

    await page.evaluate(() => window.__SEARCH_EMIT__(0, { code: "plan_drift", message: "Die Verbindung wechselte während der Suche." }, true));
    await dialog.getByRole("status").filter({ hasText: "Unvollständige Suche" }).waitFor();
    await dialog.getByRole("alert").filter({ hasText: "Die Verbindung wechselte" }).waitFor();

    await start(page, dialog, searchWire.options.query, 2);
    const retry = await page.evaluate(() => window.__SEARCH_CALLS__[1]);
    assert.ok(retry.clientToken > request.clientToken);
    assert.deepEqual(retry, { ...searchWire, clientToken: retry.clientToken });
    await dialog.getByRole("button", { name: "Suche abbrechen", exact: true }).click();
    await page.waitForFunction(() => window.__SEARCH_CANCELS__.length === 1);
    assert.deepEqual(await page.evaluate(() => window.__SEARCH_CANCELS__), [{ clientToken: retry.clientToken }]);
    await emit(page, 0, update("complete", [hit("Veraltet.txt", searchWire.endpoint.root)]));
    await emit(page, 1, update("cancelled"));
    await dialog.getByRole("status").filter({ hasText: "Suche abgebrochen" }).waitFor();
    assert.equal(await dialog.locator(".name-search-hit").count(), 0);
  });
  await test("Schmaler dunkler Suchdialog bleibt ohne Überlauf bedienbar", async page => {
    await page.setViewportSize({ width: 800, height: 600 });
    await page.evaluate(async () => { (await import("/theme.js")).setTheme("dark"); });
    await page.locator('[data-side="right"] .listing').focus();
    await page.keyboard.press(process.platform === "darwin" ? "Meta+Shift+f" : "Control+Shift+f");
    const dialog = page.getByRole("dialog", { name: "Dateien und Ordner suchen" }); await dialog.waitFor();
    await start(page, dialog);
    await emit(page, 0, update("complete", [hit(`${"LangerName".repeat(18)}.txt`, "/mock/ziel")]));
    const dimensions = await dialog.evaluate(element => ({ width: element.clientWidth, scroll: element.scrollWidth,
      bottom: element.getBoundingClientRect().bottom, height: window.innerHeight }));
    assert.ok(dimensions.scroll <= dimensions.width);
    assert.ok(dimensions.bottom <= dimensions.height);
    await dialog.getByRole("button", { name: "Schließen", exact: true }).waitFor();
    if (process.env.DOPPELDECKER_SCREENSHOT_DIR) await page.screenshot({ path: `${process.env.DOPPELDECKER_SCREENSHOT_DIR}/namenssuche.png` });
  });
} finally { await cleanup.close(); }
process.exitCode = failures ? 1 : 0;

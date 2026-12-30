import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";

const wire = JSON.parse(await readFile(new URL("./file-preview-wire.json", import.meta.url)));

async function mockPreviewJobs(page, jobs, command = "prepare_file_preview") {
  await page.evaluate(({ jobs, target }) => {
    const original = window.__TAURI__.core.invoke;
    window.__PREVIEW_CALLS__ = [];
    window.__PREVIEW_RELEASES__ = [];
    let index = 0;
    window.__TAURI__.core.invoke = async (command, args) => {
      if (command === "release_file_preview") {
        window.__PREVIEW_RELEASES__.push(args.requestId);
        return null;
      }
      if (command !== target) return original(command, args);
      const request = window.__PREVIEW_REQUEST__ = args.request;
      window.__PREVIEW_CALLS__.push(request);
      const job = jobs[index++];
      if (!job) throw Error("Unerwarteter weiterer Vorschauabruf");
      if (job.hold) await new Promise(resolve => { window.__FINISH_PREVIEW__ = resolve; });
      if (job.error) throw job.error;
      const result = structuredClone(job.result);
      if (result?.content?.kind === "stream" && result.content.id === "request") result.content.id = request.requestId;
      return result;
    };
  }, { jobs, target: command });
}

async function mockPreview(page, result, assertShape, { hold = false, error = null } = {}) {
  if (result) {
    assertShape(result, wire.response);
    assertShape(result.content, wire[result.content.kind]);
  }
  await mockPreviewJobs(page, [{ result, hold, error }]);
}

function assertRequest(request, binding, bytes) {
  const { requestId, downloadBytes, ...endpointAndPath } = request;
  assert.match(requestId, /^[0-9a-f]{32}$/);
  if (binding) assert.deepEqual(endpointAndPath, { endpoint: binding.endpoint, path: binding.path });
  assert.equal(downloadBytes, bytes);
  return requestId;
}

async function selectRemoteFile(page) {
  await page.locator('#connection-list [data-protocol="sftp"][data-id="mock_sftp"]').click();
  const list = page.getByRole("listbox", { name: /Linke Dateiliste/ });
  await list.getByRole("option", { name: /remote\.txt/ }).click();
  await list.focus();
}

function silentWave(seconds = 2) {
  const samples = 8000 * seconds;
  const wave = Buffer.alloc(44 + samples * 2);
  wave.write("RIFF", 0);
  wave.writeUInt32LE(wave.length - 8, 4);
  wave.write("WAVEfmt ", 8);
  wave.writeUInt32LE(16, 16);
  wave.writeUInt16LE(1, 20);
  wave.writeUInt16LE(1, 22);
  wave.writeUInt32LE(8000, 24);
  wave.writeUInt32LE(16000, 28);
  wave.writeUInt16LE(2, 32);
  wave.writeUInt16LE(16, 34);
  wave.write("data", 36);
  wave.writeUInt32LE(samples * 2, 40);
  return wave;
}

async function selectFile(page) {
  const list = page.getByRole("listbox", { name: /Linke Dateiliste/ });
  await list.getByRole("option", { name: /Beispiel\.txt/ }).click();
  await list.focus();
  return list;
}

const streamOrigin = "http://127.0.0.1:34679";
// Eine Sekunde schwarzes, synthetisches VP8-Video ohne Tonspur.
const blackWebm = "GkXfo59ChoEBQveBAULygQRC84EIQoKEd2VibUKHgQJChYECGFOAZwEAAAAAAAImEU2bdLpNu4tTq4QVSalmU6yBoU27i1OrhBZUrmtTrIHYTbuMU6uEElTDZ1OsggE0TbuMU6uEHFO7a1OsggIQ7AEAAAAAAABZAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAVSalmsirXsYMPQkBNgI1MYXZmNjMuMTYuMTAwV0GNTGF2ZjYzLjE2LjEwMESJiECPQAAAAAAAFlSua9euAQAAAAAAAE7XgQFzxYjTcWJOeS6IbpyBACK1nIN1bmSIgQCGhVZfVlA4g4EBI+ODhBPeQ1XgkLCBELqBEJqBAlWwhFW5gQFV7oEA7AEAAAAAAAACAAASVMNn/HNzoGPAgGfImkWjh0VOQ09ERVJEh41MYXZmNjMuMTYuMTAwc3PWY8CLY8WI03FiTnkuiG5nyKFFo4dFTkNPREVSRIeUTGF2YzYzLjI0LjEwMCBsaWJ2cHhnyKFFo4hEVVJBVElPTkSHkzAwOjAwOjAxLjAwMDAwMDAwMAAfQ7Z11ueBAKOjgQAAgBACAJ0BKhAAEAAARwiFhYiFhIgCAgAMDWAA/v+rUICjlYEBTQCxAQAFEKwAGAAYWC/0AAgAAKOVgQKbALEBAAUQrAAYABhYL/QACAAAHFO7a5G7j7OBALeK94EB8YIBtfCBAw==";

async function mockLoopbackMedia(page, url, mime, body) {
  // Die native App setzt den erlaubten Port beim Start. Nur dieser Test
  // setzt denselben punktuellen CSP-Eintrag für den nachgebildeten Empfänger.
  const app = new URL(page.url()).origin;
  await page.route(path => path.origin === app && path.pathname === "/", async route => {
    const response = await route.fetch();
    const headers = response.headers();
    headers["content-security-policy"] = headers["content-security-policy"]
      .replace("media-src blob:", `media-src blob: ${streamOrigin}`);
    await route.fulfill({ response, headers });
  });
  const reads = [];
  await page.route(url, route => {
    reads.push(route.request().headers().range);
    return route.fulfill({ contentType: mime, body, headers: { "accept-ranges": "bytes" } });
  });
  await page.reload({ waitUntil: "networkidle" });
  return reads;
}

export async function runFilePreviewCases(runCase, assertShape) {
  await runCase("Inspektor zeigt lokale Auswahl sofort, behält Bereiche und trennt Entwürfe", "?keyboard=1", async page => {
    await page.setViewportSize({ width: 1250, height: 505 });
    await mockPreview(page, { bytes: 6, content: { kind: "text", text: "Lokal" }, limitations: [] }, assertShape);
    const panel = page.locator("#inspector");
    const listing = page.locator(".pane.active .listing");
    await listing.getByText("Alpha.txt").click();
    await page.keyboard.press("Control+Shift+p");
    await panel.locator("pre").getByText("Lokal").waitFor({ timeout: 2500 });
    const tags = panel.getByRole("button", { name: "Mit Tag Explosion analysieren" });
    assert.ok((await panel.locator("pre").boundingBox()).y < (await tags.boundingBox()).y);
    assert.ok((await tags.boundingBox()).y < (await panel.locator("#inspector-preview-panel dl").boundingBox()).y);
    await page.keyboard.press("F4");
    const info = panel.getByRole("tabpanel", { name: "Datei-Informationen" });
    const permissions = info.locator(".file-info-permissions");
    await permissions.locator("summary").waitFor();
    assert.equal(await page.getByRole("dialog").count(), 0);
    assert.ok(await listing.evaluate(node => node === document.activeElement));
    await page.keyboard.press("Tab");
    assert.ok(await panel.getByRole("tab", { name: "Datei-Informationen" }).evaluate(node => node === document.activeElement));
    for (let i = 0; i < 10 && !await permissions.locator("summary").evaluate(node => node === document.activeElement); i++) {
      await page.keyboard.press("Tab");
    }
    assert.ok(await permissions.locator("summary").evaluate(node => node === document.activeElement), await page.evaluate(() => document.activeElement.outerHTML.slice(0, 100)));
    await page.keyboard.press("Enter");
    await permissions.locator("input").first().waitFor({ timeout: 2000 });
    await info.getByLabel("Unix-Rechte (oktal)").fill("631");
    await listing.focus();
    await page.keyboard.press("ArrowDown");
    await info.getByText(/Beta\.txt/).first().waitFor();
    await permissions.locator("input").first().waitFor();
    assert.notEqual(await info.getByLabel("Unix-Rechte (oktal)").inputValue(), "631");
    assert.ok(await listing.evaluate(node => node === document.activeElement));
    const scroll = panel.locator("#inspector-body");
    await page.keyboard.press("PageDown");
    await page.waitForFunction(() => document.querySelector("#inspector-body").scrollTop > 0);
    await page.keyboard.press("PageUp");
    assert.equal(await scroll.evaluate(node => node.scrollTop), 0);
    assert.match(await info.innerText(), /Beta\.txt/);
    await page.keyboard.press("ArrowUp");
    await info.getByText(/Alpha\.txt/).first().waitFor();
    await permissions.locator("summary").press("Enter");
    await listing.focus();
    await page.keyboard.press("ArrowDown");
    await permissions.locator("summary").waitFor();
    assert.equal(await permissions.evaluate(node => node.open), false);
  });

  await runCase("Inspektor startet lokales Video und springt im pausierten Player ohne Dateiwechsel", "?keyboard=1", async page => {
    const video = { bytes: 598, content: { kind: "media", mime: "video/webm", data: blackWebm }, limitations: [] };
    const wave = silentWave(120);
    const audio = { bytes: wave.length, content: { kind: "media", mime: "audio/wav", data: wave.toString("base64") }, limitations: [] };
    await mockPreviewJobs(page, [{ result: video }, { result: audio }]);
    const list = page.locator(".pane.active .listing");
    const panel = page.locator("#inspector");
    await list.getByText("Alpha.txt").click();
    await page.keyboard.press("Control+Shift+p");
    await page.waitForFunction(() => document.querySelector("#inspector video")?.currentTime > 0);
    await panel.getByText("WEBM · 16 × 16", { exact: true }).waitFor();
    await page.keyboard.press("ArrowDown");
    await page.waitForFunction(() => document.querySelector("#inspector audio")?.duration === 120);
    const player = panel.locator("audio");
    assert.equal(await panel.locator("video").count(), 0);
    assert.ok(await player.evaluate(node => node.paused));
    for (const [key, time] of [["ArrowRight", 10], ["Control+ArrowUp", 70], ["ArrowLeft", 60], ["Control+ArrowDown", 0]]) {
      await page.keyboard.press(key);
      await page.waitForFunction(expected => {
        const node = document.querySelector("#inspector audio");
        return node?.paused && !node.seeking && Math.abs(node.currentTime - expected) < 0.1;
      }, time);
    }
    await page.keyboard.press("k");
    await page.waitForFunction(() => document.querySelector("#inspector audio")?.currentTime > 0);
    await page.keyboard.press("k");
    assert.ok(await player.evaluate(node => node.paused));
    await panel.getByRole("heading", { name: "Beta.txt" }).waitFor();
    assert.ok(await list.evaluate(node => node === document.activeElement));
  });

  await runCase("Inspektor teilt Tag Explosion zwischen den Reitern und merkt sich die Abschnitte", "?keyboard=1", async page => {
    const preview = { bytes: 1, content: { kind: "text", text: "Text" }, limitations: [] };
    await mockPreviewJobs(page, [{ result: preview }, { result: preview }]);
    await page.evaluate(() => {
      const original = window.__TAURI__.core.invoke;
      window.__TAGX_RUNS__ = 0;
      window.__TAURI__.core.invoke = (command, args) => command === "inspect_file_information"
        ? Promise.resolve({ kind: "report", limitations: [], report: {
          formatDisplayName: "Probe", sections: [{ title: "Tags", fields: [{ label: "Titel", value: String(++window.__TAGX_RUNS__) }] }],
          tables: [], warnings: [], textPreviews: [], embeddedItems: [],
        } }) : original(command, args);
    });
    const panel = page.locator("#inspector");
    const list = page.locator(".pane.active .listing");
    await list.getByText("Alpha.txt").click();
    await page.keyboard.press("Control+Shift+p");
    const analyze = panel.getByRole("button", { name: "Mit Tag Explosion analysieren" });
    await analyze.click();
    const section = panel.locator(".inspector-tagx details");
    await section.locator("summary").press("Enter");
    await page.keyboard.press("F4");
    assert.equal(await section.evaluate(node => node.open), false);
    await page.keyboard.press("F4");
    await page.keyboard.press("ArrowDown");
    await panel.getByRole("heading", { name: "Beta.txt" }).waitFor();
    assert.equal(await section.count(), 0);
    await analyze.click();
    await section.waitFor();
    assert.equal(await section.evaluate(node => node.open), false);
    assert.equal(await section.locator("dd").textContent(), "2");
  });

  await runCase("Inspektor hält eine laufende Änderung an der ursprünglichen Auswahl", "?keyboard=1", async page => {
    await page.evaluate(() => {
      const original = window.__TAURI__.core.invoke;
      window.__TAURI__.core.invoke = (command, args) => {
        if (command !== "change_file_permissions") return original(command, args);
        window.__EDITED_NAMES__ = args.request.names;
        return new Promise(resolve => {
          window.__FINISH_MODE__ = () => resolve([{ name: "Alpha.txt", mode: 0o640,
            code: null, changed: true, message: "Alpha bestätigt" }]);
        });
      };
    });
    const panel = page.locator("#inspector");
    const list = page.locator(".pane.active .listing");
    await list.getByText("Alpha.txt").click();
    await page.keyboard.press("Control+i");
    await panel.locator(".file-info-permissions summary").click();
    await panel.getByLabel("Unix-Rechte (oktal)").fill("640");
    await panel.getByRole("button", { name: "Rechte anwenden" }).click();
    await page.waitForFunction(() => window.__FINISH_MODE__);
    await list.focus();
    await page.keyboard.press("ArrowDown");
    await panel.getByRole("heading", { name: "Beta.txt" }).waitFor();
    await panel.getByRole("button", { name: /Änderung abbrechen · Alpha.txt/ }).waitFor();
    await page.evaluate(() => window.__FINISH_MODE__());
    await panel.getByLabel("Unix-Rechte (oktal)").waitFor();
    assert.deepEqual(await page.evaluate(() => window.__EDITED_NAMES__), ["Alpha.txt"]);
    assert.equal(await panel.getByLabel("Unix-Rechte (oktal)").inputValue(), "600");
    assert.doesNotMatch(await panel.innerText(), /Alpha bestätigt|Alpha.txt/);
    assert.ok(await list.evaluate(node => node === document.activeElement));
  });

  await runCase("Inspektor folgt der Auswahl und verwirft veraltete Vorschauen", "?demo=1", async page => {
    await mockPreview(page, { bytes: 3, content: { kind: "text", text: "alt" }, limitations: [] }, assertShape, { hold: true });
    const panel = page.locator("#inspector");
    const left = page.locator('[data-side="left"] .listing');
    await left.getByText("Reisebericht.md").click();
    await page.keyboard.press("Control+Shift+p");
    await panel.getByRole("heading", { name: "Reisebericht.md" }).waitFor();
    assert.equal(await panel.getByRole("button", { name: "Vorschau laden" }).count(), 0);
    await page.waitForFunction(() => window.__FINISH_PREVIEW__);
    await left.getByText("Präsentation.pdf").click();
    await page.evaluate(() => window.__FINISH_PREVIEW__());
    assert.match(await panel.innerText(), /Präsentation\.pdf/);
    assert.equal(await panel.locator("pre").count(), 0);
    await left.focus();
    await page.keyboard.press("Control+a");
    await panel.getByRole("heading", { name: /ausgewählt/ }).waitFor();
    assert.equal(await panel.getByRole("button", { name: "Vorschau laden" }).count(), 0);
    await page.setViewportSize({ width: 980, height: 600 });
    // matchMedia stellt die Andockposition in einem eigenen Ereignis um.
    await page.locator('#inspector[data-dock="bottom"]').waitFor();
    const [totals, location] = await panel.locator("#inspector-info-panel > dl").evaluateAll(nodes =>
      nodes.map(node => node.getBoundingClientRect().toJSON()));
    assert.ok(totals.right <= location.left);
    await page.locator('[data-side="right"] .listing').getByText("alte-version.bak").click();
    await panel.getByRole("heading", { name: "alte-version.bak" }).waitFor();
    await page.locator("#btn-sync-mode").click();
    assert.equal(await panel.isVisible(), false);
    await page.locator("#btn-sync-mode").click();
    assert.equal(await panel.isVisible(), true);
    await page.setViewportSize({ width: 760, height: 480 });
    const box = await panel.boundingBox();
    assert.ok(box.y >= (await left.boundingBox()).y && box.y + box.height <= 480);
    await panel.getByRole("button", { name: "Inspektor schließen" }).click();
    assert.equal(await panel.isVisible(), false);
    assert.equal(await page.locator(".pane.active .listing").evaluate(node => node === document.activeElement), true);
  });

  await runCase("Inspektor behält Textfokus, Scrolltasten und die Textzwischenablage", "?demo=1", async page => {
    await page.setViewportSize({ width: 760, height: 480 });
    const text = "Küstenroute\n".repeat(90);
    await mockPreview(page, { bytes: Buffer.byteLength(text), content: { kind: "text", text }, limitations: [] }, assertShape);
    const panel = page.locator("#inspector");
    await page.locator('[data-side="left"] .listing').getByText("notiz.txt").click();
    await page.locator("#btn-inspector").click();
    const preview = panel.locator("pre");
    const file = await page.locator('.pane.active .listing').getByText("notiz.txt").boundingBox();
    assert.ok(file.y + file.height <= (await panel.boundingBox()).y);
    await preview.focus();
    await page.keyboard.press("PageDown");
    await page.waitForFunction(() => document.querySelector("#inspector pre")?.scrollTop > 0);
    assert.ok(await preview.evaluate(node => {
      const selection = window.getSelection();
      selection.selectAllChildren(node);
      const event = new KeyboardEvent("keydown", { code: "KeyC", ctrlKey: true, bubbles: true, cancelable: true });
      return node.dispatchEvent(event) && node.dispatchEvent(new Event("copy", { bubbles: true, cancelable: true }));
    }));
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Tab");
    assert.equal(await panel.getByRole("button", { name: "Mit Tag Explosion analysieren" }).evaluate(el => el === document.activeElement), true);
    assert.equal(await preview.textContent(), text);
    await preview.focus();
    await page.keyboard.press("Control+j");
    await page.getByRole("dialog").waitFor();
    await page.keyboard.press("Escape");
    await preview.focus();
    await page.keyboard.press("Escape");
    assert.equal(await panel.isVisible(), false);
  });

  await runCase("Inspektor liest Remote-Inhalt nur auf Verlangen als passiven Text", "?remoteFile=1", async page => {
    await mockPreview(page, { bytes: 9, content: { kind: "text", text: "<b>xx</b>" }, limitations: ["Best Effort"] }, assertShape);
    await page.evaluate(() => window.__MOCK_EMIT__("menu", "inspector"));
    await page.locator('#connection-list [data-protocol="sftp"][data-id="mock_sftp"]').click();
    const panel = page.locator("#inspector");
    await panel.getByRole("heading", { name: "remote.txt" }).waitFor();
    assert.equal(await page.evaluate(() => window.__PREVIEW_REQUEST__), undefined);
    await panel.getByRole("button", { name: "Vorschau vom Server laden" }).click();
    await panel.locator("pre").waitFor();
    assertRequest(await page.evaluate(() => window.__PREVIEW_REQUEST__), wire.request);
    assert.equal(await panel.locator("pre").textContent(), "<b>xx</b>");
    assert.equal(await panel.locator("b").count(), 0);
    assert.match(await panel.locator("#inspector-preview-panel > [role=status]").innerText(), /Best Effort/);
  });

  await runCase("Inspektor verschiebt sich, ändert die Größe per Tastatur und lädt lokal standardmäßig nur im Vorschautab", "?demo=1", async page => {
    await page.setViewportSize({ width: 1250, height: 740 });
    await mockPreview(page, { bytes: 6, content: { kind: "text", text: "Lokal" }, limitations: [] }, assertShape);
    const panel = page.locator("#inspector");
    const listing = page.locator('[data-side="left"] .listing');
    await listing.getByText("notiz.txt").click();
    await page.locator("#btn-inspector").click();
    await panel.getByRole("tab", { name: "Vorschau", exact: true }).focus();
    await page.keyboard.press("ArrowRight");
    assert.equal(await panel.getByRole("tab", { name: "Datei-Informationen" }).getAttribute("aria-selected"), "true");
    assert.equal(await page.evaluate(() => window.__PREVIEW_REQUEST__), undefined);
    await panel.getByLabel("Inspektor-Einstellungen").click();
    await panel.getByLabel("Position").selectOption("left");
    assert.equal(await panel.getByLabel("Lokale Vorschau automatisch laden").isChecked(), true);
    await page.keyboard.press("Escape");
    assert.equal(await panel.isVisible(), true);
    assert.ok((await panel.boundingBox()).x < (await listing.boundingBox()).x);
    const grip = panel.getByRole("separator", { name: "Größe des Inspektors anpassen" });
    const oldWidth = (await panel.boundingBox()).width;
    await grip.focus();
    await page.keyboard.press("Shift+ArrowRight");
    assert.equal((await panel.boundingBox()).width, oldWidth + 40);
    await panel.getByRole("tab", { name: "Vorschau", exact: true }).click();
    await panel.locator("pre").getByText("Lokal").waitFor();
    assert.equal(await page.evaluate(() => window.__PREVIEW_REQUEST__.endpoint.provider), "local");
  });

  await runCase("Inspektor wechselt bei fehlender Vorschau zu Datei-Informationen und zeigt einen passiven Tagx-Bericht", "?demo=1", async page => {
    await mockPreview(page, { bytes: 5, content: { kind: "unsupported", reason: "Kein integriertes Format." }, limitations: [] }, assertShape);
    await page.evaluate(() => {
      const original = window.__TAURI__.core.invoke;
      window.__TAURI__.core.invoke = async (command, args) => {
        if (command !== "inspect_file_information") return original(command, args);
        window.__TAGX_REQUEST__ = args.request;
        return { kind: "report", limitations: [], report: {
          formatDisplayName: "Probe", formatVersion: null, detectionNote: null, isTruncated: false,
          sections: [{ title: "Tags", fields: [{ key: "TITLE", label: "Titel", value: "<b>Inert</b>" }] }],
          tables: [{ id: "tags", title: "Alle Tags", columns: ["Feld", "Wert"],
            firstPage: { hasMore: false, rows: Array.from({ length: 42 }, (_, i) => ["ARTIST", "Interpret " + i]) },
          }], warnings: [], textPreviews: [], embeddedItems: [],
        } };
      };
    });
    const panel = page.locator("#inspector");
    await page.locator('[data-side="left"] .listing').getByText("notiz.txt").click();
    await page.locator("#btn-inspector").click();
    const info = panel.getByRole("tabpanel", { name: "Datei-Informationen" });
    await info.getByText("Kein integriertes Format.").waitFor();
    assert.equal(await page.evaluate(() => window.__TAGX_REQUEST__), undefined);
    await info.getByRole("button", { name: "Mit Tag Explosion analysieren" }).click();
    await info.getByText("<b>Inert</b>", { exact: true }).waitFor();
    assert.equal(await info.locator("b").count(), 0);
    await info.getByText("Alle Tags", { exact: true }).click();
    assert.equal(await info.locator("tbody tr").count(), 32);
    await info.getByRole("button", { name: /Weitere Zeilen/ }).click();
    await info.getByText("Interpret 41", { exact: true }).waitFor();
    const previewRequest = await page.evaluate(() => window.__PREVIEW_REQUEST__);
    const tagRequest = await page.evaluate(() => window.__TAGX_REQUEST__);
    assert.notEqual(assertRequest(tagRequest, previewRequest), assertRequest(previewRequest));
  });

  for (const theme of ["light", "dark"]) for (const width of [1180, 440]) {
    await runCase(`Integrierte Vorschau · passiver Text · ${theme} · ${width}`, "", async page => {
      await page.setViewportSize({ width, height: 760 });
      await page.evaluate(theme => window.__MOCK_EMIT__("menu", `theme_${theme}`), theme);
      const text = '<script>window.previewExecuted = true</script>\n<svg onload="alert(1)">\n' + "Lange Zeile ohne Umbruch ".repeat(40);
      await mockPreview(page, { bytes: text.length, content: { kind: "text", text }, limitations: [] }, assertShape);
      const list = await selectFile(page);
      await page.keyboard.press("F3");
      const dialog = page.getByRole("dialog", { name: /Vorschau/ });
      const content = dialog.getByLabel("Dateiinhalt als Text");
      await content.waitFor();
      assert.equal(await content.textContent(), text);
      assert.equal(await content.locator("script, svg").count(), 0);
      const request = await page.evaluate(() => window.__PREVIEW_REQUEST__);
      assertRequest(request);
      assert.equal(request.endpoint.provider, "local");
      assert.equal(request.path, `${request.endpoint.root}/Beispiel.txt`);
      const rect = await dialog.boundingBox();
      assert.ok(rect.x >= 0 && rect.x + rect.width <= width);
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth), false);
      await dialog.getByRole("button", { name: "Mit System-App öffnen" }).focus();
      await page.keyboard.press("Tab");
      assert.equal(await dialog.getByLabel("Dateiinhalt als Text").evaluate(node => node === document.activeElement), true);
      if (process.env.DOPPELDECKER_PREVIEW_SCREENSHOTS) {
        await mkdir(process.env.DOPPELDECKER_PREVIEW_SCREENSHOTS, { recursive: true });
        await page.screenshot({ path: `${process.env.DOPPELDECKER_PREVIEW_SCREENSHOTS}/preview-text-${theme}-${width}.png` });
      }
      await page.keyboard.press("Escape");
      assert.equal(await dialog.isVisible(), false);
      assert.equal(await list.evaluate(node => node === document.activeElement), true);
    });
  }

  await runCase("Integrierte Vorschau · Rasterbild unter Produktions-CSP", "", async page => {
    const data_url = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aV1kAAAAASUVORK5CYII=";
    await mockPreview(page, { bytes: 68, content: { kind: "image", data_url, width: 1, height: 1 }, limitations: [] }, assertShape);
    await selectFile(page);
    await page.keyboard.press("ContextMenu");
    await page.getByRole("menuitem", { name: "Vorschau (F3)", exact: true }).click();
    const image = page.getByRole("dialog").getByRole("img");
    await image.waitFor();
    await page.waitForFunction(() => document.querySelector(".file-preview-image img")?.naturalWidth === 1);
    await page.keyboard.press("Escape");
  });

  await runCase("Integrierte Vorschau · WAV-Player und widerrufener Blob-Link", "", async page => {
    const wave = silentWave();
    await mockPreview(page, { bytes: wave.length, content: { kind: "media", mime: "audio/wav", data: wave.toString("base64") }, limitations: [] }, assertShape);
    await page.evaluate(() => {
      const revoke = URL.revokeObjectURL;
      URL.revokeObjectURL = url => { window.__REVOKED_PREVIEW__ = url; return revoke(url); };
    });
    await selectFile(page);
    await page.keyboard.press("F3");
    await page.waitForFunction(() => document.querySelector("#modal audio")?.duration === 2);
    const audio = page.locator("#modal audio");
    const src = await audio.evaluate(async el => {
      await el.play();
      return el.currentSrc;
    });
    assert.match(src, /^blob:/);
    await page.waitForFunction(() => document.querySelector("#modal audio")?.currentTime > 0);
    await page.keyboard.press("Escape");
    assert.equal(await page.evaluate(() => window.__REVOKED_PREVIEW__), src);
  });

  await runCase("Integrierte Vorschau · WebM spielt mit Videosteuerung ohne Autostart", "", async page => {
    await mockPreview(page, { bytes: 598, content: { kind: "media", mime: "video/webm", data: blackWebm }, limitations: [] }, assertShape);
    await selectFile(page);
    await page.keyboard.press("F3");
    await page.waitForFunction(() => document.querySelector("#modal video")?.videoWidth === 16);
    const video = page.locator("#modal video");
    assert.equal(await video.evaluate(el => el.controls && el.paused), true);
    await video.evaluate(el => el.play());
    await page.waitForFunction(() => document.querySelector("#modal video")?.currentTime > 0);
    await page.keyboard.press("Escape");
  });

  await runCase("Integrierte Vorschau · PDF-Seiten und strukturierter JSON-Text bleiben passiv", "", async page => {
    const png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aV1kAAAAASUVORK5CYII=";
    await mockPreview(page, { bytes: 91, content: { kind: "pdf", pages: [png, png], total_pages: 4 }, limitations: [] }, assertShape);
    await selectFile(page);
    await page.keyboard.press("F3");
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("img", { name: "Seite 1 von 4" }).waitFor();
    await dialog.getByRole("button", { name: "Nächste Seite" }).click();
    await dialog.getByRole("img", { name: "Seite 2 von 4" }).waitFor();
    assert.equal(await dialog.getByRole("button", { name: "Nächste Seite" }).isDisabled(), true);
    assert.equal(await dialog.locator("iframe, object, embed").count(), 0);
    await page.keyboard.press("Escape");

    const text = '{"Zahl":1234567890123456789012345,"Text":"<iframe>"}';
    await mockPreview(page, { bytes: Buffer.byteLength(text), content: { kind: "text", text }, limitations: [] }, assertShape);
    await selectFile(page);
    await page.keyboard.press("F3");
    await dialog.getByRole("button", { name: "JSON formatiert anzeigen" }).click();
    assert.equal(await dialog.locator("pre").textContent(), '{\n  "Zahl": 1234567890123456789012345,\n  "Text": "<iframe>"\n}');
    assert.equal(await dialog.locator("iframe, object, embed").count(), 0);
    await page.keyboard.press("Escape");
  });

  await runCase("Integrierte Vorschau · Fehler und System-App-Alternative", "", async page => {
    await mockPreview(page, null, assertShape, { error: { code: "invalid_input", message: "Die integrierte Vorschau liest höchstens 8 MiB." } });
    await selectFile(page);
    await page.evaluate(() => window.__MOCK_EMIT__("menu", "file_preview"));
    const dialog = page.getByRole("dialog", { name: /Vorschau/ });
    await dialog.getByText(/höchstens 8 MiB/).waitFor();
    await dialog.getByRole("button", { name: "Mit System-App öffnen" }).click();
    await page.waitForFunction(() => window.__DOPPELDECKER_LAST_OPENED__?.endsWith("/Beispiel.txt"));
  });

  await runCase("Integrierte Vorschau · Remote-Endpunkt und sichtbare Einschränkung", "?remoteFile=1", async page => {
    await mockPreview(page, { bytes: 3, content: { kind: "text", text: "remote" }, limitations: ["Best Effort: keine atomare Rootbindung"] }, assertShape);
    await page.locator('#connection-list [data-protocol="sftp"][data-id="mock_sftp"]').click();
    const list = page.getByRole("listbox", { name: /Linke Dateiliste/ });
    await list.getByRole("option", { name: /remote\.txt/ }).click();
    await list.focus();
    await page.keyboard.press("F3");
    await page.getByRole("dialog").getByText("Best Effort: keine atomare Rootbindung").waitFor();
    const request = await page.evaluate(() => window.__PREVIEW_REQUEST__);
    assertRequest(request, wire.request);
    await page.keyboard.press("Escape");
  });

  await runCase("Integrierte Vorschau · ungeeigneter Inhalt bleibt erklärbar", "", async page => {
    await mockPreview(page, { bytes: 5, content: { kind: "unsupported", reason: "Keine passive Vorschau für diese Binärdatei verfügbar." }, limitations: [] }, assertShape);
    await selectFile(page);
    await page.keyboard.press("F3");
    const dialog = page.getByRole("dialog");
    await dialog.getByText(/Binärdatei/).waitFor();
    assert.equal(await dialog.getByRole("button", { name: "Mit System-App öffnen" }).isEnabled(), true);
    await page.keyboard.press("Escape");
  });

  await runCase("Integrierte Vorschau · geschlossener Dialog ignoriert späte Antwort", "", async page => {
    await mockPreview(page, { bytes: 3, content: { kind: "text", text: "alt" }, limitations: [] }, assertShape, { hold: true });
    await selectFile(page);
    await page.keyboard.press("F3");
    await page.getByText("Vorschau wird vorbereitet …").waitFor();
    await page.waitForFunction(() => window.__FINISH_PREVIEW__);
    const id = assertRequest(await page.evaluate(() => window.__PREVIEW_REQUEST__));
    await page.keyboard.press("Escape");
    assert.deepEqual(await page.evaluate(() => window.__PREVIEW_RELEASES__), [id]);
    await page.keyboard.press("F2");
    await page.locator("#modal-input").waitFor();
    await page.evaluate(() => window.__FINISH_PREVIEW__());
    await page.waitForTimeout(50);
    assert.match(await page.locator("#modal-title").innerText(), /Umbenennen/);
    await page.keyboard.press("Escape");
  });

  await runCase("Vorschau großer Dateien · Loopback-WAV spielt direkt und wird beim Schließen freigegeben", "", async page => {
    const url = `${streamOrigin}/${"a".repeat(64)}`;
    const mediaReads = await mockLoopbackMedia(page, url, "audio/wav", silentWave());
    await mockPreviewJobs(page, [{ result: {
      bytes: 190_000_000, content: { kind: "stream", url, mime: "audio/wav", id: "request" }, limitations: [],
    } }]);
    await page.evaluate(() => {
      const create = URL.createObjectURL;
      window.__PREVIEW_BLOBS__ = 0;
      URL.createObjectURL = blob => { window.__PREVIEW_BLOBS__ += 1; return create(blob); };
    });
    await selectFile(page);
    await page.keyboard.press("F3");
    const dialog = page.getByRole("dialog", { name: /Vorschau/ });
    const audio = dialog.locator("audio");
    await audio.waitFor();
    const id = assertRequest(await page.evaluate(() => window.__PREVIEW_REQUEST__));
    assert.deepEqual(await audio.evaluate(media => ({
      src: media.src, preload: media.preload, controls: media.controls, paused: media.paused,
      autoplay: media.autoplay, remote: media.disableRemotePlayback,
    })), { src: url, preload: "none", controls: true, paused: true, autoplay: false, remote: true });
    assert.equal(mediaReads.length, 0, "Ohne Play dürfen keine Audiobytes angefordert werden.");
    assert.equal(await page.evaluate(() => window.__PREVIEW_BLOBS__), 0);
    assert.match(await dialog.innerText(), /Wiedergabe als Datenstrom/);
    assert.doesNotMatch(await dialog.innerText(), /Momentaufnahme/);
    await audio.evaluate(media => media.play());
    await page.waitForFunction(() => document.querySelector("#modal audio")?.currentTime > 0);
    assert.ok(mediaReads.length > 0);
    await dialog.getByRole("button", { name: "Schließen" }).click();
    assert.deepEqual(await page.evaluate(() => window.__PREVIEW_RELEASES__), [id]);
    assert.equal(await page.locator("#modal audio").getAttribute("src"), null);
  });

  await runCase("Vorschau großer Dateien · ungültige Streamadressen und fremde Kennung bleiben passiv", "", async page => {
    const token = "b".repeat(64);
    const valid = `${streamOrigin}/${token}`;
    const badStreams = [
      { url: `https://example.invalid/${token}`, id: "request" },
      { url: `http://127.0.0.1:65536/${token}`, id: "request" },
      { url: `${valid}?auswahl=1`, id: "request" },
      { url: valid, id: "c".repeat(32) },
    ];
    await mockPreviewJobs(page, badStreams.map(stream => ({
      result: { bytes: 100_000_000, content: { kind: "stream", mime: "video/webm", ...stream }, limitations: [] },
    })));
    for (const _ of badStreams) {
      await selectFile(page);
      await page.keyboard.press("F3");
      const dialog = page.getByRole("dialog", { name: /Vorschau/ });
      await dialog.getByText("Die Medienquelle ist nicht verfügbar.").waitFor();
      assert.equal(await dialog.locator("audio, video, iframe, a[href]").count(), 0);
      assert.equal(await dialog.getByRole("button", { name: "Mit System-App öffnen" }).isEnabled(), true);
      await page.keyboard.press("Escape");
    }
    const calls = await page.evaluate(() => window.__PREVIEW_CALLS__);
    const ids = calls.map(request => assertRequest(request));
    assert.equal(new Set(ids).size, ids.length);
    assert.deepEqual(await page.evaluate(() => window.__PREVIEW_RELEASES__), ids);
  });

  await runCase("Vorschau großer Dateien · F3 lädt die Serverkopie nur nach Zustimmung mit exakter Größe", "?remoteFile=1", async page => {
    const bytes = 78_123_456;
    const offer = { bytes, content: { kind: "download", reason: "Server liefert die Datei nur vollständig." }, limitations: [] };
    await mockPreviewJobs(page, [
      { result: offer },
      { result: offer },
      { result: { bytes, content: { kind: "text", text: "Aus der temporären Kopie" }, limitations: [] } },
    ]);
    await selectRemoteFile(page);
    await page.keyboard.press("F3");
    const dialog = page.getByRole("dialog", { name: /Vorschau/ });
    const accept = dialog.getByRole("button", { name: "Temporäre Kopie erstellen" });
    await accept.waitFor();
    await dialog.getByText(/78\.123\.456 Byte vom Server/).waitFor();
    await page.keyboard.press("Escape");
    await page.keyboard.press("F3");
    await accept.waitFor();
    const before = await page.evaluate(() => window.__PREVIEW_CALLS__);
    assert.equal(before.length, 2);
    const ids = before.map(request => assertRequest(request, wire.request));
    await accept.click();
    await dialog.getByText("Aus der temporären Kopie").waitFor();
    const requests = await page.evaluate(() => window.__PREVIEW_CALLS__);
    ids.push(assertRequest(requests[2], wire.request, bytes));
    assert.equal(new Set(ids).size, 3);
    await page.keyboard.press("Escape");
  });

  await runCase("Vorschau großer Dateien · nicht exakt bestätigbare Größen lösen keine Kopie aus", "?remoteFile=1", async page => {
    await mockPreviewJobs(page, [{ result: {
      bytes: Number.MAX_SAFE_INTEGER + 1,
      content: { kind: "download", reason: "Server liefert die Datei nur vollständig." }, limitations: [],
    } }]);
    await selectRemoteFile(page);
    await page.keyboard.press("F3");
    const dialog = page.getByRole("dialog", { name: /Vorschau/ });
    await dialog.getByText(/Dateigröße lässt sich nicht exakt bestätigen/).waitFor();
    assert.equal(await dialog.getByRole("button", { name: "Temporäre Kopie erstellen" }).count(), 0);
    assert.deepEqual(await page.evaluate(() => window.__PREVIEW_CALLS__.map(entry => entry.downloadBytes)), [undefined]);
    await page.keyboard.press("Escape");
  });

  await runCase("Vorschau großer Dateien · Inspektor bricht alte und versteckte Streamquellen ab", "?demo=1", async page => {
    const url = `${streamOrigin}/${"d".repeat(64)}`;
    await mockLoopbackMedia(page, url, "video/webm", Buffer.from(blackWebm, "base64"));
    const result = { bytes: 100_000_000,
      content: { kind: "stream", url, mime: "video/webm", id: "request" }, limitations: [] };
    await mockPreviewJobs(page, [{ result, hold: true }, { result }, { result }]);
    const panel = page.locator("#inspector");
    const list = page.locator('[data-side="left"] .listing');
    await list.getByText("Reisebericht.md").click();
    await page.locator("#btn-inspector").click();
    await page.waitForFunction(() => window.__FINISH_PREVIEW__);
    const first = assertRequest(await page.evaluate(() => window.__PREVIEW_REQUEST__));
    await list.getByText("Präsentation.pdf").click();
    assert.deepEqual(await page.evaluate(() => window.__PREVIEW_RELEASES__), [first]);
    assert.equal(await page.evaluate(() => window.__PREVIEW_CALLS__.length), 1);
    await page.evaluate(() => window.__FINISH_PREVIEW__());
    await panel.locator("video").waitFor();
    const second = assertRequest(await page.evaluate(() => window.__PREVIEW_REQUEST__));
    assert.notEqual(second, first);
    assert.deepEqual(await page.evaluate(() => window.__PREVIEW_RELEASES__), [first, first]);
    await panel.getByRole("tab", { name: "Datei-Informationen", exact: true }).click();
    assert.equal(await panel.locator("video").count(), 0);
    assert.deepEqual(await page.evaluate(() => window.__PREVIEW_RELEASES__), [first, first, second]);
    await panel.getByRole("tab", { name: "Vorschau", exact: true }).click();
    await panel.locator("video").waitFor();
    const third = assertRequest(await page.evaluate(() => window.__PREVIEW_REQUEST__));
    assert.equal(new Set([first, second, third]).size, 3);
    await panel.getByRole("button", { name: "Inspektor schließen" }).click();
    assert.deepEqual(await page.evaluate(() => window.__PREVIEW_RELEASES__), [first, first, second, third]);
  });

  await runCase("Vorschau großer Dateien · Tagx bietet eine lokale Kopie an und gibt den Abbruch frei", "?demo=1", async page => {
    const bytes = 34_567_890;
    const result = { kind: "download", bytes, reason: "Das Volume unterstützt keinen Klon." };
    await mockPreviewJobs(page, [
      { result },
      { result: { kind: "unavailable" }, hold: true },
    ], "inspect_file_information");
    const panel = page.locator("#inspector");
    await page.locator('[data-side="left"] .listing').getByText("notiz.txt").click();
    await page.locator("#btn-inspector").click();
    await panel.getByRole("tab", { name: "Datei-Informationen", exact: true }).click();
    await panel.getByRole("button", { name: "Mit Tag Explosion analysieren" }).click();
    await panel.getByText(/temporäre Kopie der vollständigen Datei mit 34\.567\.890 Byte/).waitFor();
    const firstRequest = await page.evaluate(() => window.__PREVIEW_REQUEST__);
    const first = assertRequest(firstRequest);
    assert.equal(firstRequest.endpoint.provider, "local");
    await panel.getByRole("button", { name: "Temporäre Kopie erstellen" }).click();
    await page.waitForFunction(() => window.__FINISH_PREVIEW__);
    const second = assertRequest(await page.evaluate(() => window.__PREVIEW_REQUEST__), firstRequest, bytes);
    assert.notEqual(first, second);
    await panel.getByText("Temporäre Kopie wird erstellt …", { exact: true }).waitFor();
    const cancel = panel.getByRole("button", { name: "Analyse abbrechen", exact: true });
    await cancel.focus();
    await cancel.press("Enter");
    await panel.getByText("Vorgang beendet.", { exact: true }).waitFor();
    assert.deepEqual(await page.evaluate(() => window.__PREVIEW_RELEASES__), [second]);
    assert.equal(await panel.getByRole("button", { name: "Mit Tag Explosion analysieren" })
      .evaluate(node => node === document.activeElement), true);
    await page.evaluate(() => window.__FINISH_PREVIEW__());
    assert.match(await panel.innerText(), /Vorgang beendet/);
  });


  await runCase("Vorschau großer Dateien · F3-Abbruch lässt den Dialog offen und verwirft den späten Stream", "", async page => {
    const first = { bytes: 100_000_000, content: { kind: "stream",
      url: `${streamOrigin}/${"d".repeat(64)}`, mime: "video/webm", id: "request" }, limitations: [] };
    const again = { bytes: 3, content: { kind: "text", text: "Neu" }, limitations: [] };
    await mockPreviewJobs(page, [{ result: first, hold: true }, { result: again }]);
    await selectFile(page);
    await page.keyboard.press("F3");
    await page.waitForFunction(() => window.__FINISH_PREVIEW__);
    const dialog = page.getByRole("dialog", { name: /Vorschau/ });
    const firstId = assertRequest(await page.evaluate(() => window.__PREVIEW_REQUEST__));
    await dialog.getByRole("button", { name: "Vorschau abbrechen" }).click();
    await dialog.getByText("Vorgang beendet.", { exact: true }).waitFor();
    assert.deepEqual(await page.evaluate(() => window.__PREVIEW_RELEASES__), [firstId]);
    await dialog.getByRole("button", { name: "Erneut laden" }).click();
    assert.equal(await page.evaluate(() => window.__PREVIEW_CALLS__.length), 1);
    await page.evaluate(() => window.__FINISH_PREVIEW__());
    await dialog.getByText("Neu", { exact: true }).waitFor();
    assert.equal(await dialog.locator("video").count(), 0);
    const secondId = assertRequest(await page.evaluate(() => window.__PREVIEW_REQUEST__));
    assert.notEqual(secondId, firstId);
    assert.deepEqual(await page.evaluate(() => window.__PREVIEW_RELEASES__), [firstId, firstId]);
    await page.keyboard.press("Escape");
  });

  await runCase("Vorschau großer Dateien · Inspektor verwirft ein altes Angebot und bricht die bestätigte Serverkopie ab", "?remoteFile=1", async page => {
    const bytes = 24_567_890;
    const offer = { bytes, content: { kind: "download", reason: "Server liefert die Datei nur vollständig." }, limitations: [] };
    const late = { bytes: 3, content: { kind: "text", text: "Spät" }, limitations: [] };
    await mockPreviewJobs(page, [{ result: offer }, { result: offer }, { result: late, hold: true }]);
    await selectRemoteFile(page);
    await page.locator("#btn-inspector").click();
    const panel = page.locator("#inspector");
    const start = panel.getByRole("button", { name: "Vorschau vom Server laden" });
    const accept = panel.getByRole("button", { name: "Temporäre Kopie erstellen" });
    await start.click();
    await accept.waitFor();
    await panel.getByRole("tab", { name: "Datei-Informationen", exact: true }).click();
    assert.equal(await page.evaluate(() => window.__PREVIEW_CALLS__.length), 1);
    await panel.getByRole("tab", { name: "Vorschau", exact: true }).click();
    await start.click();
    await accept.waitFor();
    await panel.getByText(/24\.567\.890 Byte vom Server/).waitFor();
    await accept.click();
    await page.waitForFunction(() => window.__FINISH_PREVIEW__);
    const [first, second, third] = await page.evaluate(() => window.__PREVIEW_CALLS__);
    const ids = [assertRequest(first, wire.request), assertRequest(second, wire.request),
      assertRequest(third, wire.request, bytes)];
    assert.equal(new Set(ids).size, ids.length);
    await panel.getByRole("button", { name: "Vorschau abbrechen" }).click();
    assert.deepEqual(await page.evaluate(() => window.__PREVIEW_RELEASES__), [ids[2]]);
    await page.evaluate(() => window.__FINISH_PREVIEW__());
    await panel.getByText("Vorgang beendet.", { exact: true }).waitFor();
    assert.equal(await panel.locator("pre").count(), 0);
  });
}

import test from "node:test";
import assert from "node:assert/strict";

import {
  applyDomTranslations,
  compareNames,
  currentLanguage,
  currentRegionalLocale,
  entryDateSamples,
  formatDecimal,
  formatEntryDate,
  formatNumber,
  formatShortcut,
  initI18n,
  t,
} from "../../frontend/i18n.js";

test("initI18n trennt UI-Sprache und Regionalformat und bietet saubere Fallbacks", () => {
  initI18n({ language: "de", regionalLocale: "de-DE" });
  assert.equal(currentLanguage(), "de");
  assert.equal(currentRegionalLocale(), "de-DE");
  assert.equal(formatDecimal(12.5, 2), "12,50");
  assert.equal(t("header.sync.label"), "Synchronisieren");

  // Englische UI mit deutschem System-Regionalformat (gemischter Modus)
  initI18n({ language: "en", regionalLocale: "de-DE" });
  assert.equal(currentLanguage(), "en");
  assert.equal(currentRegionalLocale(), "de-DE");
  assert.equal(formatDecimal(12.5, 2), "12,50");
  assert.equal(t("header.sync.label"), "Synchronize");
  const now = new Date(2026, 6, 17, 14, 0, 0);
  const todaySeconds = Math.floor(new Date(2026, 6, 17, 9, 5, 0).getTime() / 1000);
  assert.equal(formatEntryDate(todaySeconds, 3, true, now), "Today, 09:05");

  // Fehlendes oder neutrales POSIX-Regionalformat fällt unabhängig von
  // `navigator.language` deterministisch auf die aktive UI-Sprache zurück.
  const originalNavigator = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  try {
    Object.defineProperty(globalThis, "navigator", {
      value: { language: "de-DE" },
      configurable: true,
    });
    initI18n({ language: "en", regionalLocale: "C" });
    assert.equal(currentRegionalLocale(), "en-US");
    assert.equal(formatDecimal(12.5, 2), "12.50");
    assert.equal(formatNumber(12345), "12,345");
    const samples = entryDateSamples();
    assert.equal(samples.length, 4);
    assert.match(samples[3], /September/);
  } finally {
    if (originalNavigator) Object.defineProperty(globalThis, "navigator", originalNavigator);
    else delete globalThis.navigator;
  }

  // Deutsche Standardstufen bleiben zeichenidentisch
  initI18n({ language: "de", regionalLocale: "de-DE" });
  const julySeconds = Math.floor(new Date(2026, 6, 17, 12, 23, 0).getTime() / 1000);
  assert.equal(formatEntryDate(julySeconds, 1, false), "17.07.26");
  assert.equal(formatEntryDate(julySeconds, 2, false), "17.07.26, 12:23");
  assert.equal(formatEntryDate(julySeconds, 3, false), "17.07.2026, 12:23");
  assert.equal(formatEntryDate(julySeconds, 4, false), "17. Juli 2026 um 12:23");
  assert.equal(formatEntryDate(todaySeconds, 3, true, now), "Heute, 09:05");
});

test("formatShortcut und Sortierung passen sich Sprache und Plattform an", () => {
  initI18n({ language: "de", regionalLocale: "de-DE" });
  assert.equal(formatShortcut("mod+shift+p", "macos"), "⌘⇧P");
  assert.equal(formatShortcut("mod+shift+p", "windows"), "Strg+Umschalt+P");
  assert.equal(formatShortcut("delete", "linux"), "Entf");

  initI18n({ language: "en", regionalLocale: "en-US" });
  assert.equal(formatShortcut("mod+shift+p", "macos"), "⌘⇧P");
  assert.equal(formatShortcut("mod+shift+p", "windows"), "Ctrl+Shift+P");
  assert.equal(formatShortcut("delete", "linux"), "Del");
  assert.ok(compareNames("file2.txt", "file10.txt") < 0);
});

test("applyDomTranslations übersetzt Text, Titel mit Kürzel, ARIA und Placeholder", () => {
  initI18n({ language: "en", regionalLocale: "en-US" });
  const attrs = new Map([
    ["data-i18n", "header.inspector.label"],
    ["data-i18n-title", "header.inspector.title"],
    ["data-i18n-shortcut", "mod+shift+p"],
    ["data-i18n-aria-label", "inspector.title"],
    ["data-i18n-placeholder", "pane.filter.placeholder"],
  ]);
  const el = {
    textContent: "Inspektor",
    getAttribute: name => attrs.get(name) ?? null,
    setAttribute: (name, value) => attrs.set(name, value),
  };
  const fakeRoot = {
    querySelectorAll: selector => (
      selector.includes("data-i18n-title")
      || selector.includes("data-i18n-aria-label")
      || selector.includes("data-i18n-placeholder")
      || selector === "[data-i18n]"
        ? [el] : []
    ),
  };
  applyDomTranslations(fakeRoot);
  assert.equal(el.textContent, "Inspector");
  assert.equal(attrs.get("title"), "Show or hide Inspector (⌘⇧P)");
  assert.equal(attrs.get("aria-label"), "Inspector");
  assert.equal(attrs.get("placeholder"), "Filter name or extension");
});

test("Datumsbreiten behalten den Kalender, Zahlen folgen ihrer eigenen Region", () => {
  initI18n({ language: "en", regionalLocale: "th-TH" });
  const stamp = new Date(2026, 1, 1, 12).getTime() / 1000;
  for (const stage of [3, 4]) assert.match(formatEntryDate(stamp, stage, false), /2026/);
  initI18n({ language: "en", regionalLocale: "de-DE", numericLocale: "en-US" });
  assert.equal(formatDecimal(12.5, 2), "12.50");
  assert.match(formatEntryDate(stamp, 3, false), /01\.02\.2026/);
});

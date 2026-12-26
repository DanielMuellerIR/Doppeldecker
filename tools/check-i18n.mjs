#!/usr/bin/env node
// Prüft Vollständigkeit, Platzhalterparität, HTML-Freiheit, Schlüsselverwendung
// und Abwesenheit hartkodierter „de-DE"-Aufrufe in den Frontend-Lokalisierungen.

import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join, dirname } from "node:path";

const ROOT = dirname(dirname(fileURLToPath(import.meta.url)));
const FRONTEND = join(ROOT, "frontend");

const { default: de } = await import(new URL("../frontend/locales/de.js", import.meta.url));
const { default: en } = await import(new URL("../frontend/locales/en.js", import.meta.url));

const errors = [];

const deKeys = new Set(Object.keys(de));
const enKeys = new Set(Object.keys(en));

for (const key of deKeys) {
  if (!enKeys.has(key)) errors.push(`Fehlender EN-Schlüssel: ${key}`);
}
for (const key of enKeys) {
  if (!deKeys.has(key)) errors.push(`Fehlender DE-Schlüssel: ${key}`);
}

const placeholders = value => [...new Set([...String(value).matchAll(/\{([a-zA-Z0-9_]+)\}/g)].map(m => m[1]))].sort();
const HTML_TAG = /<[a-zA-Z!/][^>]*>/;

for (const [locale, catalog] of [["de", de], ["en", en]]) {
  for (const [key, value] of Object.entries(catalog)) {
    if (typeof value !== "string" || value.length === 0) {
      errors.push(`Leerer oder ungültiger Wert in ${locale}: ${key}`);
      continue;
    }
    if (HTML_TAG.test(value)) {
      errors.push(`HTML in Katalogwert verboten (${locale}:${key}): ${value}`);
    }
  }
}

for (const key of deKeys) {
  if (!enKeys.has(key)) continue;
  const deVars = placeholders(de[key]);
  const enVars = placeholders(en[key]);
  if (JSON.stringify(deVars) !== JSON.stringify(enVars)) {
    errors.push(`Platzhalter-Abweichung bei ${key}: de=${JSON.stringify(deVars)} vs en=${JSON.stringify(enVars)}`);
  }
}

const usedKeys = new Set(["app.name"]);
const html = readFileSync(join(FRONTEND, "index.html"), "utf8");
for (const match of html.matchAll(/data-i18n(?:-(?:title|aria-label|placeholder))?="([^"]+)"/g)) {
  const key = match[1];
  usedKeys.add(key);
  if (!deKeys.has(key)) errors.push(`Unbekannter data-i18n-Schlüssel in index.html: ${key}`);
}

const jsFiles = readdirSync(FRONTEND).filter(name => name.endsWith(".js"));
for (const name of jsFiles) {
  const text = readFileSync(join(FRONTEND, name), "utf8");
  if (name !== "i18n.js" && /["']de-DE["']/.test(text)) {
    errors.push(`Hartkodiertes "de-DE" außerhalb von i18n.js gefunden: frontend/${name}`);
  }
  for (const match of text.matchAll(/\bt\(\s*["']([^"']+)["']/g)) {
    const key = match[1];
    usedKeys.add(key);
    if (!deKeys.has(key)) errors.push(`Unbekannter t()-Schlüssel in frontend/${name}: ${key}`);
  }
  for (const match of text.matchAll(/\btn\(\s*["']([^"']+)["']/g)) {
    const base = match[1];
    for (const suffix of ["one", "other"]) {
      const key = `${base}.${suffix}`;
      usedKeys.add(key);
      if (!deKeys.has(key)) errors.push(`Unbekannter tn()-Schlüssel in frontend/${name}: ${key}`);
    }
  }
  // Dynamische Schlüsselgruppen (z. B. date.month.0..11, settings.palette.*, settings.icon.*)
  for (const match of text.matchAll(/["'](settings\.(?:palette|icon)\.[a-z0-9_]+)["']/g)) {
    const key = match[1];
    usedKeys.add(key);
    if (!deKeys.has(key)) errors.push(`Unbekannter Einstellungsschlüssel in frontend/${name}: ${key}`);
  }
}
for (let month = 0; month < 12; month += 1) usedKeys.add(`date.month.${month}`);

for (const key of deKeys) {
  if (!usedKeys.has(key)) {
    errors.push(`Ungenutzter Katalogschlüssel: ${key}`);
  }
}

if (errors.length) {
  for (const issue of errors) console.error(`FEHLER: ${issue}`);
  process.exit(1);
}

console.log(`i18n-Prüfung grün: ${deKeys.size} DE/EN-Schlüssel, 0 Platzhalterabweichungen, 0 hartkodierte de-DE-Stellen.`);

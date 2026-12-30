// @ts-check
// Zentrale Frontend-Lokalisierung ohne Bundler und ohne HTML in Katalogen.
// UI-Sprache ("de" | "en") und regionales Zahlen-/Datumsformat bleiben getrennt:
// Zahlen/Uhrzeiten folgen dem Systemregionalformat (Fallback passend zur Sprache),
// sprachliche Bestandteile („Heute"/„Today", Monatsnamen, Texte) folgen der UI-Sprache.

import DE from "./locales/de.js";
import EN from "./locales/en.js";

/** @typedef {"de" | "en"} ResolvedLanguage */

/** @type {Record<ResolvedLanguage, Readonly<Record<string, string>>>} */
const CATALOGS = { de: DE, en: EN };

/** @type {ResolvedLanguage} */
let activeLanguage = "de";
let regionalLocale = "de-DE";
let numericLocale = "de-DE";
/** @type {Intl.Collator} */
let nameCollator = new Intl.Collator("de-DE", { numeric: true, sensitivity: "base" });
/** @type {Intl.DateTimeFormat} */
let mediumDateTimeFormatter = new Intl.DateTimeFormat("de-DE", { dateStyle: "medium", timeStyle: "short" });
/** @type {Intl.PluralRules} */
let pluralRules = new Intl.PluralRules("de");
/** @type {Map<string, Intl.NumberFormat>} */
const numberFormatters = new Map();
/** @type {Map<string, Intl.DateTimeFormat>} */
const dateFormatters = new Map();

/** @param {string | null | undefined} value @returns {string | null} */
function normalizeRegionalLocale(value) {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (!trimmed || /^(?:c|posix)(?:\..+)?$/i.test(trimmed)) return null;
  const normalized = trimmed.split(/[.@]/)[0].replaceAll("_", "-");
  try {
    const [canonical] = Intl.getCanonicalLocales(normalized);
    return canonical || null;
  } catch {
    return null;
  }
}

/** @param {ResolvedLanguage} language */
function fallbackRegionalLocale(language) {
  return language === "en" ? "en-US" : "de-DE";
}

function rebuildFormatters() {
  numberFormatters.clear();
  dateFormatters.clear();
  const collatorLocale = activeLanguage === "en" ? "en-US" : "de-DE";
  nameCollator = new Intl.Collator(collatorLocale, { numeric: true, sensitivity: "base" });
  pluralRules = new Intl.PluralRules(activeLanguage);
  mediumDateTimeFormatter = new Intl.DateTimeFormat(regionalLocale, {
    calendar: "gregory",
    dateStyle: "medium",
    timeStyle: "short",
  });
}

/**
 * Initialisiert UI-Sprache und Regionalformat einmalig beim App-Start.
 * @param {{ language?: string | null, regionalLocale?: string | null, numericLocale?: string | null }} [options]
 */
export function initI18n({ language, regionalLocale: requestedRegional, numericLocale: requestedNumeric } = {}) {
  const preferred = language || (typeof navigator !== "undefined" ? navigator.language : "");
  activeLanguage = /^de(?:[-_]|$)/i.test(preferred) ? "de" : "en";
  // `navigator.language` dient nur als Notfall-Fallback, wenn überhaupt kein
  // Backend-Regionalformat übergeben wurde. Ein explizit neutrales oder
  // ungültiges Format („C“, „POSIX“, leer) fällt deterministisch auf die
  // aktive UI-Sprache zurück.
  const detectedNavigator = requestedRegional === undefined && typeof navigator !== "undefined"
    ? navigator.language
    : null;
  regionalLocale = normalizeRegionalLocale(requestedRegional)
    || normalizeRegionalLocale(detectedNavigator)
    || fallbackRegionalLocale(activeLanguage);
  numericLocale = normalizeRegionalLocale(requestedNumeric) || regionalLocale;
  rebuildFormatters();
  if (typeof document !== "undefined" && document.documentElement) {
    document.documentElement.lang = activeLanguage;
  }
}

/** @returns {ResolvedLanguage} */
export function currentLanguage() {
  return activeLanguage;
}

/** @returns {string} */
export function currentRegionalLocale() {
  return regionalLocale;
}

/**
 * Liefert einen übersetzten Klartext mit einfacher `{platzhalter}`-Ersetzung.
 * Katalogwerte enthalten niemals HTML; Aufrufer in `innerHTML` maskieren weiterhin selbst.
 * @param {string} key
 * @param {Record<string, string | number>} [params]
 * @returns {string}
 */
export function t(key, params) {
  const catalog = CATALOGS[activeLanguage] || CATALOGS.de;
  const template = catalog[key] ?? CATALOGS.de[key] ?? key;
  if (!params) return template;
  return template.replace(/\{([a-zA-Z0-9_]+)\}/g, (match, name) => (
    Object.prototype.hasOwnProperty.call(params, name) ? String(params[name]) : match
  ));
}

/**
 * Pluralisierte Übersetzung über `Intl.PluralRules` (`${key}.one` / `${key}.other`).
 * @param {string} key
 * @param {number} count
 * @param {Record<string, string | number>} [params]
 * @returns {string}
 */
export function tn(key, count, params = {}) {
  const category = pluralRules.select(count);
  const catalog = CATALOGS[activeLanguage] || DE;
  const specific = `${key}.${category}`;
  const fallback = `${key}.other`;
  const chosen = Object.prototype.hasOwnProperty.call(catalog, specific) ? specific : fallback;
  return t(chosen, { count: formatNumber(count), ...params });
}

/**
 * Formatiert Zahlen nach dem aktiven Regionalformat.
 * @param {number} value
 * @param {Intl.NumberFormatOptions} [options]
 * @returns {string}
 */
export function formatNumber(value, options) {
  const cacheKey = options ? `${numericLocale}:${JSON.stringify(options)}` : numericLocale;
  let formatter = numberFormatters.get(cacheKey);
  if (!formatter) {
    formatter = new Intl.NumberFormat(numericLocale, options);
    numberFormatters.set(cacheKey, formatter);
  }
  return formatter.format(value);
}

/**
 * Formatiert eine Dezimalzahl ohne Tausendertrennzeichen, aber mit regionalem
 * Dezimaltrennzeichen (z. B. `1,50` in `de-DE`, `1.50` in `en-US`).
 * @param {number} value
 * @param {number} fractionDigits
 * @returns {string}
 */
export function formatDecimal(value, fractionDigits) {
  return formatNumber(value, {
    minimumFractionDigits: fractionDigits,
    maximumFractionDigits: fractionDigits,
    useGrouping: false,
  });
}

/**
 * Mittleres Datum+Uhrzeit nach Regionalformat (z. B. Queue-Startzeit).
 * @param {Date | number} value
 * @returns {string}
 */
export function formatDateTimeMedium(value) {
  return mediumDateTimeFormatter.format(value);
}

/**
 * @param {string} key
 * @param {Intl.DateTimeFormatOptions} options
 */
function cachedDateFormat(key, options) {
  const cacheKey = `${regionalLocale}:${key}`;
  let formatter = dateFormatters.get(cacheKey);
  if (!formatter) {
    formatter = new Intl.DateTimeFormat(regionalLocale, { ...options, calendar: "gregory" });
    dateFormatters.set(cacheKey, formatter);
  }
  return formatter;
}

/**
 * Formatiert den Zeitstempel einer Dateispalte in vier Breitenstufen.
 * Im deutschen Standardregionalformat (`de-DE`) bleiben alle vier Stufen
 * zeichenidentisch zur bisherigen Darstellung; andere Regionalformate nutzen
 * ihre native Datums- und 12h/24h-Uhrzeitformatierung, während sprachliche
 * Bestandteile („Heute"/„Today", Monatsnamen) der UI-Sprache folgen.
 *
 * @param {number | null | undefined} seconds
 * @param {number} [stage]
 * @param {boolean} [relative]
 * @param {Date} [now]
 * @returns {string}
 */
export function formatEntryDate(seconds, stage = 3, relative = false, now = new Date()) {
  if (seconds == null) return "";
  const date = new Date(seconds * 1000);
  if (!Number.isFinite(date.getTime())) return "";
  const isGermanRegional = /^de(?:-|$)/i.test(regionalLocale);
  /** @param {number} value */
  const pad = value => String(value).padStart(2, "0");
  const time = isGermanRegional
    ? `${pad(date.getHours())}:${pad(date.getMinutes())}`
    : cachedDateFormat("time", { hour: "2-digit", minute: "2-digit" }).format(date);

  if (relative) {
    // Kalenderdaten statt 24-Stunden-Abstände: Nach einer Zeitumstellung bleibt
    // „Gestern"/„Yesterday" eindeutig.
    /** @param {Date} value */
    const dayStart = value => new Date(value.getFullYear(), value.getMonth(), value.getDate());
    const days = Math.round((dayStart(now).getTime() - dayStart(date).getTime()) / 86_400_000);
    if (days === 0) return stage <= 1 ? t("date.relative.today.short") : t("date.relative.today", { time });
    if (days === 1) return stage <= 1 ? t("date.relative.yesterday.short") : t("date.relative.yesterday", { time });
    if (days === -1) return stage <= 1 ? t("date.relative.tomorrow.short") : t("date.relative.tomorrow", { time });
  }

  if (isGermanRegional) {
    const day = pad(date.getDate());
    const month = pad(date.getMonth() + 1);
    const year = date.getFullYear();
    const shortYear = pad(((year % 100) + 100) % 100);
    if (stage <= 1) return `${day}.${month}.${shortYear}`;
    if (stage === 2) return `${day}.${month}.${shortYear}, ${time}`;
    if (stage === 3) return `${day}.${month}.${year}, ${time}`;
    return t("date.long", {
      day: date.getDate(),
      month: t(`date.month.${date.getMonth()}`),
      year,
      time,
    });
  }

  if (stage <= 1) {
    return cachedDateFormat("shortDate", { year: "2-digit", month: "2-digit", day: "2-digit" }).format(date);
  }
  if (stage === 2) {
    const shortDate = cachedDateFormat("shortDate", { year: "2-digit", month: "2-digit", day: "2-digit" }).format(date);
    return `${shortDate}, ${time}`;
  }
  if (stage === 3) {
    const fullDate = cachedDateFormat("fullDate", { year: "numeric", month: "2-digit", day: "2-digit" }).format(date);
    return `${fullDate}, ${time}`;
  }
  return t("date.long", {
    day: date.getDate(),
    month: t(`date.month.${date.getMonth()}`),
    year: date.getFullYear(),
    time,
  });
}

/**
 * Liefert die vier Worst-Case-Muster für `column-layout.js` aus dem aktiven
 * Datumsformatierer (inkl. 12h AM/PM bei englischen Regionalformaten).
 * @returns {[string, string, string, string]}
 */
export function entryDateSamples() {
  if (activeLanguage === "de" && /^de(?:-|$)/i.test(regionalLocale)) {
    return [
      "88.88.88",
      "88.88.88, 88:88",
      "88.88.8888, 88:88",
      "88. September 8888 um 88:88",
    ];
  }
  // 28. September 2028, 23:58 (bzw. 11:58 PM) liefert zweistellige Felder und
  // den längsten Monatsnamen „September".
  const probeSeconds = Math.floor(new Date(2028, 8, 28, 23, 58, 0).getTime() / 1000);
  return [
    formatEntryDate(probeSeconds, 1, false),
    formatEntryDate(probeSeconds, 2, false),
    formatEntryDate(probeSeconds, 3, false),
    formatEntryDate(probeSeconds, 4, false),
  ];
}

/**
 * Zentrale Tastaturkürzel-Formatierung für Tooltips, Menüs und Hinweise.
 * @param {string} spec z. B. `"mod+f"`, `"mod+shift+p"`, `"mod+t"`, `"delete"`
 * @param {"macos" | "windows" | "linux" | string} [platform]
 * @returns {string}
 */
export function formatShortcut(spec, platform) {
  const resolvedPlatform = platform
    || (typeof document !== "undefined" ? document.documentElement?.dataset?.platform : "")
    || "macos";
  const mac = resolvedPlatform === "macos";
  const parts = spec.split("+").map(part => part.trim().toLowerCase()).filter(Boolean);
  const tokens = parts.map(part => {
    if (part === "mod") return mac ? "⌘" : activeLanguage === "en" ? "Ctrl" : "Strg";
    if (part === "shift") return mac ? "⇧" : activeLanguage === "en" ? "Shift" : "Umschalt";
    if (part === "alt") return mac ? "⌥" : "Alt";
    if (part === "delete" || part === "del") return mac ? "⌫" : activeLanguage === "en" ? "Del" : "Entf";
    if (part === "backspace") return mac ? "⌫" : activeLanguage === "en" ? "Backspace" : "Rücktaste";
    if (part === "enter") return mac ? "↩" : "Enter";
    if (part === "esc" || part === "escape") return "Esc";
    return part.length === 1 ? part.toUpperCase() : part[0].toUpperCase() + part.slice(1);
  });
  return mac ? tokens.join("") : tokens.join("+");
}

/** @param {string} left @param {string} right */
export function compareNames(left, right) {
  return nameCollator.compare(left, right);
}

/** @param {string} text */
export function normalizeSearchText(text) {
  return String(text).normalize("NFC").toLocaleLowerCase(activeLanguage);
}

/** @param {string} text */
export function upperCaseLabel(text) {
  return String(text).toLocaleUpperCase(activeLanguage);
}

/**
 * Wendet alle deklarativen `data-i18n*`-Attribute im DOM an.
 * @param {ParentNode} [root]
 */
export function applyDomTranslations(root = document) {
  if (!root) return;
  for (const el of root.querySelectorAll("[data-i18n]")) {
    const key = el.getAttribute("data-i18n");
    if (!key) continue;
    const caption = el.querySelector?.(":scope > .tool-caption");
    if (caption) caption.textContent = t(key);
    else el.textContent = t(key);
  }
  for (const el of root.querySelectorAll("[data-i18n-title]")) {
    const key = el.getAttribute("data-i18n-title");
    if (!key) continue;
    const shortcutSpec = el.getAttribute("data-i18n-shortcut");
    el.setAttribute("title", shortcutSpec ? t(key, { shortcut: formatShortcut(shortcutSpec) }) : t(key));
  }
  for (const el of root.querySelectorAll("[data-i18n-aria-label]")) {
    const key = el.getAttribute("data-i18n-aria-label");
    if (key) el.setAttribute("aria-label", t(key));
  }
  for (const el of root.querySelectorAll("[data-i18n-placeholder]")) {
    const key = el.getAttribute("data-i18n-placeholder");
    if (key) el.setAttribute("placeholder", t(key));
  }
}

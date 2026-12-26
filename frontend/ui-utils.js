// Zustandsfreie DOM-, Format- und Fehlerhelfer der Oberfläche. Einzige Ausnahme ist
// die Größeneinheit: Basis und Kürzel kommen aus `byte-units.js`, damit alle
// Größenanzeigen derselben Wahl folgen. Die Rohwerte selbst bleiben unangetastet.

import { byteUnits } from "./byte-units.js";
import { formatDecimal, formatEntryDate, t, tn, upperCaseLabel } from "./i18n.js";

export function $(selector, root = document) {
  return root.querySelector(selector);
}

export function $$(selector, root = document) {
  return Array.from(root.querySelectorAll(selector));
}

export function fmtBytes(bytes) {
  if (bytes === 0) return "—";
  const { base, units } = byteUnits();
  let index = 0;
  let value = bytes;
  while (value >= base && index < units.length - 1) {
    value /= base;
    index++;
  }
  const formatted = index === 0 ? String(value) : formatDecimal(value, value < 10 ? 1 : 0);
  // In Bilanzen bleibt es beim knappen „B"; erst ab der nächsten Stufe zeigt das
  // Kürzel die gewählte Basis (KB/MB … dezimal, KiB/MiB … binär).
  return `${formatted} ${index === 0 ? "B" : units[index]}`;
}

/** In Summen bedeutet null wirklich „0 B“; der Gedankenstrich bleibt nur für die
 * kompakte Größenanzeige leerer Dateien in den Panes. */
export function fmtTransferBytes(bytes) {
  return bytes === 0 ? "0 B" : fmtBytes(bytes);
}

/**
 * Größenformat der Pane-Spalte mit fester Breite. Die Einheit wechselt, sobald vier
 * Stellen vor dem Komma entstünden; die breiteste mögliche Anzeige ist deshalb
 * „999,99 MB“ beziehungsweise „999,99 MiB“ (siehe entrySizeSample in
 * column-layout.js). Bytes bleiben ganzzahlig („999 Byte“), alle größeren Einheiten
 * haben zwei Nachkommastellen mit Komma.
 *
 * Die Basis folgt der Einstellung aus `byte-units.js`. Die Vier-Stellen-Regel greift
 * unabhängig davon schon ab 1000, weil sonst binär 1000–1023 Byte vier
 * Vorkommastellen ergäben.
 *
 * Fehlt der Wert (ein Provider liefert keine Größe), bleibt die Zelle sichtbar leer.
 * Es wird nie ein Wert erfunden.
 */
export function fmtEntrySize(bytes) {
  if (bytes == null) return "";
  const raw = Number(bytes);
  if (!Number.isFinite(raw) || raw < 0) return "";
  const { base, units } = byteUnits();
  let value = raw;
  let index = 0;
  while (value >= 1000 && index < units.length - 1) {
    value /= base;
    index += 1;
  }
  if (index === 0) return tn("pane.bytes", Math.round(value));
  let rounded = Number(value.toFixed(2));
  // Das Aufrunden der zweiten Nachkommastelle kann erneut vier Vorkommastellen
  // erzeugen (999,995 KB würde „1000,00“); dann gilt die nächstgrößere Einheit.
  if (rounded >= 1000 && index < units.length - 1) {
    value /= base;
    index += 1;
    rounded = Number(value.toFixed(2));
  }
  return `${formatDecimal(rounded, 2)} ${units[index]}`;
}

/**
 * Datumsformat der Pane-Spalte in vier Stufen. Welche Stufe gilt, entscheidet allein
 * die tatsächlich verfügbare Spaltenbreite (siehe column-layout.js); der Wert selbst
 * bleibt unverändert, sortiert wird immer numerisch über mtime.
 *
 * Ohne mtime (Provider liefert keinen Zeitstempel) bleibt die Zelle leer.
 */
export function fmtEntryDate(seconds, stage = 3, relative = false, now = new Date()) {
  return formatEntryDate(seconds, stage, relative, now);
}

/** Dateityp für die sichtbare Art-Spalte. Die Endung stammt bereits geprüft aus
 * dem Core; aus einem bloßen Namen leitet das Frontend niemals selbst eine ab. */
export function fmtEntryKind(entry) {
  if (entry?.is_symlink) return t("kind.symlink");
  if (entry?.is_dir) return t("kind.folder");
  if (entry?.is_file) {
    return entry.extension
      ? t("kind.fileWithExt", { ext: upperCaseLabel(entry.extension) })
      : t("kind.file");
  }
  return t("kind.special");
}

/** POSIX-Rechtebits als vertraute rwx-Folge. Fehlende Providerwerte bleiben leer. */
export function fmtEntryPermissions(mode) {
  if (mode == null || !Number.isInteger(Number(mode)) || Number(mode) < 0) return "";
  const value = Number(mode) & 0o777;
  const chars = [
    [0o400, "r"], [0o200, "w"], [0o100, "x"],
    [0o040, "r"], [0o020, "w"], [0o010, "x"],
    [0o004, "r"], [0o002, "w"], [0o001, "x"],
  ];
  return chars.map(([bit, label]) => value & bit ? label : "-").join("");
}

export function digestHex(bytes) {
  return (bytes || []).map(byte => Number(byte).toString(16).padStart(2, "0")).join("");
}

export function fmtDate(seconds) {
  if (seconds == null) return "";
  const date = new Date(seconds * 1000);
  const pad = (value) => String(value).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

// Providerpfade sind POSIX-Pfade. Ein Backslash kann dort (wie auf macOS und
// Linux) Teil eines Namens sein. Windows-Roots sind auch ohne DOM erkennbar.
const WINDOWS_ABSOLUTE_ROOT = /^(?:(?:\\\\\?\\)?[a-z]:\\|\\\\(?:\?\\UNC\\|(?![?.]\\))[^\\]+\\[^\\]+)/i;
const WINDOWS_CURRENT_DRIVE_ROOT = /^\\(?!\\)/;

/** @param {string} path @param {string} provider */
function windowsRoot(path, provider) {
  if (provider !== "local" || !/^(?:[a-z]:[\\/]|\\)/i.test(path)) return "";
  const normalized = path.replaceAll("/", "\\");
  return normalized.match(WINDOWS_ABSOLUTE_ROOT)?.[0] || normalized.match(WINDOWS_CURRENT_DRIVE_ROOT)?.[0] || "";
}

/** @param {string} path @param {string} [provider] */
export function isWindowsLocalPath(path, provider = "local") {
  return Boolean(windowsRoot(path, provider));
}

/** @param {string} path @param {string} [provider] */
export function pathSeparator(path, provider = "local") {
  return isWindowsLocalPath(path, provider) ? "\\" : "/";
}

/** @param {string} base @param {string} name @param {string} [provider] */
export function joinPath(base, name, provider = "local") {
  const separator = pathSeparator(base, provider);
  if (separator === "\\") {
    base = base.replaceAll("/", separator);
    name = name.replaceAll("/", separator);
  }
  return base.endsWith(separator) ? base + name : `${base}${separator}${name}`;
}

/** Liefert Beschriftungen mit vollständigen Navigationspfaden.
 * @param {string} path @param {string} [provider] */
export function pathSegments(path, provider = "local") {
  const root = windowsRoot(path, provider);
  if (root) path = path.replaceAll("/", "\\");
  const pattern = root ? /[^\\]+/g : /[^/]+/g;
  const segments = [...path.slice(root.length).matchAll(pattern)].map(match => ({
    name: match[0],
    path: path.slice(0, root.length + (match.index ?? 0) + match[0].length),
  }));
  const rootLabel = root
    ? root.replace(/^\\\\\?\\UNC\\/i, "\\\\").replace(/^\\\\\?\\/, "")
    : "";
  return root ? [{ name: rootLabel, path: root }, ...segments] : segments;
}

/** Elternpfad eines absoluten Pfades, oder null an der Wurzel.
 * @param {string} path @param {string} [provider] */
export function parentPath(path, provider = "local") {
  const root = windowsRoot(path, provider);
  if (root === "\\" || (!root && !path.startsWith("/"))) return null;
  const segments = pathSegments(path, provider);
  return segments.at(-2)?.path ?? (!root && segments.length ? "/" : null);
}

/** Anzeigerelation für Refresh und Gerätezuordnung. Dateizugriffe prüft der Core.
 * @param {string} path @param {string} root @param {string} [provider] */
export function pathWithin(path, root, provider = "local") {
  if (!path || !root) return false;
  const pathRoot = windowsRoot(path, provider);
  const boundaryRoot = windowsRoot(root, provider);
  if (Boolean(pathRoot) !== Boolean(boundaryRoot)) return false;
  const separator = boundaryRoot ? "\\" : "/";
  if (boundaryRoot) {
    if ((pathRoot === "\\") !== (boundaryRoot === "\\")) return false;
    // Rusts kanonische Pfade können das Präfix \\?\ tragen, Gerätepfade dagegen nicht.
    const comparable = (/** @type {string} */ value) => value.replaceAll("/", "\\").toLowerCase()
      .replace(/^\\\\\?\\unc\\/, "\\\\").replace(/^\\\\\?\\/, "").replace(/\\+$/, "");
    path = comparable(path);
    root = comparable(root);
  } else {
    path = path.replace(/\/+$/, "");
    root = root.replace(/\/+$/, "");
  }
  return path === root || path.startsWith(root + separator);
}

/** Lokale Namen ohne eindeutige UTF-8-Dekodierung sind nur Anzeige. Ältere und
 * Remote-Antworten ohne Flag bleiben kompatibel, weil deren Protokollnamen UTF-8 sind. */
export function isEntryNameSafe(entry) {
  return entry?.safely_decoded !== false;
}

/** Sichtbarer letzter Pfadteil für Bestätigungstexte.
 * @param {string} path @param {string} [provider] */
export function baseName(path, provider = "local") {
  return pathSegments(path || "", provider).at(-1)?.name || "";
}

export function escapeHtml(value) {
  return value.replace(
    /[&<>"']/g,
    (character) => ({
      "&": "&amp;",
      "<": "&lt;",
      ">": "&gt;",
      '"': "&quot;",
      "'": "&#39;",
    })[character],
  );
}

/** Anzeigetext eines strukturierten Command-Fehlers oder eines normalen JS-Fehlers. */
export function errText(error) {
  if (error && typeof error === "object" && typeof error.message === "string") {
    return error.message;
  }
  return String(error);
}

/** Stabiler Command-Fehlercode, ohne auf übersetzte Anzeigetexte zu matchen.
 * @param {unknown} error
 * @returns {string | null}
 */
export function errCode(error) {
  return error !== null && typeof error === "object" && "code" in error && typeof error.code === "string"
    ? error.code
    : null;
}

/**
 * Liest einen gemerkten Wert oder `null`, wenn es keinen gibt.
 *
 * `localStorage` kann in restriktiven oder privaten WebViews gesperrt sein und
 * wirft dann schon beim Zugriff. Die Oberfläche muss trotzdem weiterlaufen: Ein
 * fehlender Wert ist derselbe Fall wie ein gesperrter Zugriff, und der Aufrufer
 * fällt auf seinen Default zurück.
 */
export function readStoredValue(key) {
  try {
    return localStorage.getItem(key);
  } catch (_) {
    return null;
  }
}

/**
 * Merkt einen Wert und meldet, ob das gelang.
 *
 * Ein gescheitertes Speichern ist nie ein Fehler der Aktion selbst — die Wahl
 * gilt dann eben nur für diese Sitzung.
 */
export function writeStoredValue(key, value) {
  try {
    localStorage.setItem(key, value);
    return true;
  } catch (_) {
    return false;
  }
}

/** @param {string[]} [notes]
 * @param {{files: number, directories: number, omitted: unknown[]} | null} [tree]
 */
export function sourceReadReport(notes = [], tree = null) {
  const parts = [];
  if (notes.length) parts.push(escapeHtml(notes[0]));
  if (tree) {
    parts.push(escapeHtml(t("ws.utils.sourceScope", {
      files: tn("ws.utils.filesCount", tree.files, { count: tree.files }),
      dirs: tn("ws.utils.dirsCount", tree.directories, { count: tree.directories }),
      omitted: tn("ws.utils.omittedCount", tree.omitted.length, { count: tree.omitted.length }),
    })));
  }
  return {
    summary: parts.join(" · "),
    details: notes.length ? `<details class="operation-error-details"><summary>${escapeHtml(t("ws.utils.showSourceLimitations"))}</summary><textarea class="listing-omissions-text operation-error-body" aria-label="${escapeHtml(t("ws.conflict.sourceLimitations"))}" readonly>${escapeHtml(notes.join("\n"))}</textarea></details>` : "",
  };
}

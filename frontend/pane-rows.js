import { t, tn } from "./i18n.js";
import {
  fmtEntryDate, fmtEntryKind, fmtEntryPermissions, fmtEntrySize, isEntryNameSafe,
} from "./ui-utils.js";

import { fileGlyph } from "./glyphs.js";
import { byteUnitsMode } from "./byte-units.js";

export const VIRTUALIZE_AFTER = 300;
const VIRTUAL_OVERSCAN = 8;

export function rowHeightForPane(element) {
  const root = element || document.documentElement;
  const value = Number.parseFloat(
    getComputedStyle(root).getPropertyValue("--row-height"),
  );
  return Number.isFinite(value) && value > 0 ? value : 1;
}

export function optionId(side, index) {
  return `pane-${side}-option-${index}`;
}

export function directorySizeEligible(entry) {
  return entry.is_dir && !entry.is_symlink && isEntryNameSafe(entry);
}

function span(className, text = "") {
  const node = document.createElement("span");
  node.className = className;
  node.textContent = text;
  return node;
}

function writeAttribute(node, name, value) {
  if (node.getAttribute(name) !== value) node.setAttribute(name, value);
}

function optionNode(className) {
  const node = document.createElement("div");
  node.className = className;
  node.setAttribute("role", "option");
  return node;
}

function updateOption(side, pane, node, index) {
  writeAttribute(node, "id", optionId(side, index));
  writeAttribute(node, "aria-selected", String(pane.sel.has(index)));
  writeAttribute(node, "aria-posinset", String(index + 1));
  writeAttribute(node, "aria-setsize", String(pane.entries.length));
}

function dateCell(className, seconds, stage, relative, now) {
  const cell = span(className, fmtEntryDate(seconds, stage, relative, now));
  if (cell.textContent) cell.title = fmtEntryDate(seconds, 4, false, now);
  return cell;
}

function rowNode(pane, entry, now) {
  const safeName = isEntryNameSafe(entry);
  const classes = ["row", entry.is_dir ? "dir" : "file"];
  if (!safeName) classes.push("unsafe-name");

  const row = optionNode(classes.join(" "));
  // Sicher benannte Einträge sind Kopierquellen für die andere Pane. Echte
  // Ordner tragen zusätzlich den bisherigen Payload für die Favoritenliste.
  if (safeName) row.draggable = true;
  else row.title = t("ws.rows.unsafeNameTitle");

  const icon = span("r-icon");
  icon.setAttribute("aria-hidden", "true");
  icon.append(fileGlyph(entry, pane));
  if (entry.is_symlink) {
    const badge = span("link-badge", "↗");
    badge.setAttribute("aria-hidden", "true");
    icon.append(badge);
  }
  const name = span("r-name", entry.displayName || entry.name);
  if (entry.displayName) name.title = entry.name;
  const difference = pane.comparison?.get(entry);
  if (difference) {
    const hint = span("compare-tag", difference.mark);
    hint.setAttribute("aria-label", difference.label);
    hint.title = difference.label;
    row.dataset.comparison = difference.kind;
    name.prepend(hint);
  }
  if (!safeName) {
    const badge = span("unsafe-name-badge", "!");
    badge.setAttribute("aria-label", t("ws.rows.unsafeNameAria"));
    name.append(badge);
  }
  row.append(icon, name);

  const columns = pane.viewOptions.columns;
  // Die leere Trennerspur hält die Werte bündig mit den Griffen im Spaltenkopf.
  function addCell(cell) {
    const separator = span("r-col-separator");
    separator.setAttribute("aria-hidden", "true");
    row.append(separator, cell);
  }

  let sizeCell = null;
  if (columns.size) {
    sizeCell = span("r-size");
    if (entry.is_dir) {
      const sizeControl = directorySizeNode(pane, entry);
      if (sizeControl) sizeCell.append(sizeControl);
    } else {
      sizeCell.textContent = entry.is_file && entry.size == null ? "—" : fmtEntrySize(entry.size);
    }
    addCell(sizeCell);
  }
  if (columns.kind) addCell(span("r-kind", fmtEntryKind(entry)));
  if (columns.modified) {
    addCell(dateCell("r-date", entry.mtime, pane.dateStages.modified, pane.viewOptions.relativeDates, now));
  }
  if (columns.created) {
    addCell(dateCell("r-created", entry.created, pane.dateStages.created, pane.viewOptions.relativeDates, now));
  }
  if (columns.owner) addCell(span("r-owner", entry.owner || ""));
  if (columns.group) addCell(span("r-group", entry.group || ""));
  if (columns.permissions) addCell(span("r-permissions", fmtEntryPermissions(entry.mode)));
  return { row, sizeCell, directorySize: entry.directorySize };
}

export function knownDirectorySize(value) {
  return (value?.status === "complete" || value?.status === "observed") && Number.isFinite(value.bytes)
    ? value.bytes
    : null;
}

export function directorySizeDisplayText(value) {
  if (!value || value.status === "loading" || value.status === "cancelled") return "";
  if (value.status === "failed") return t("ws.common.error");
  return `${value.limitations?.length ? "≈ " : ""}${fmtEntrySize(value.bytes)}`;
}

function directorySizeButton(className, action, text, label) {
  const button = document.createElement("button");
  button.className = className;
  button.type = "button";
  button.dataset.directorySize = action;
  button.textContent = text;
  button.setAttribute("aria-label", label);
  return button;
}

function directorySizeNode(pane, entry) {
  if (!directorySizeEligible(entry)) return null;
  const value = entry.directorySize;
  const displayName = entry.displayName || entry.name;
  if (!value && pane.provider === "local") return null;
  if (!value || value.status === "cancelled") {
    return directorySizeButton(
      "folder-size-action", "calculate", t("ws.rows.dirSize.calculate"), t("ws.rows.dirSize.calculateAria", { name: displayName }),
    );
  }
  if (value.status === "loading") {
    const status = span("folder-size-loading", "…");
    status.setAttribute("role", "status");
    status.setAttribute("aria-label", t("ws.rows.dirSize.loadingAria", { name: displayName }));
    return status;
  }
  const text = directorySizeDisplayText(value);
  const issueText = (value.issues || []).map(issue => issue.message).join(" · ");
  const partial = value.status === "partial";
  const failed = value.status === "failed";
  const resultTitle = failed
    ? issueText || value.error?.message || t("ws.rows.dirSize.failedTitle")
    : partial
      ? t("ws.rows.dirSize.partialTitle", { reason: issueText || t("ws.rows.dirSize.partialFallback") })
      : t("ws.rows.dirSize.completeTitle", {
        files: tn("ws.rows.dirSize.files", value.files, { count: value.files }),
        dirs: tn("ws.rows.dirSize.subdirs", value.directories, { count: value.directories }),
      });
  const title = [resultTitle, ...(value.limitations || [])].join(" · ");
  const label = value.limitations?.length
    ? t("ws.rows.dirSize.recalculateBestEffortAria", { name: displayName, size: text })
    : t("ws.rows.dirSize.recalculateAria", { name: displayName });
  const button = directorySizeButton(
    partial || failed ? "folder-size-value incomplete" : "folder-size-value",
    "recalculate",
    partial ? `${text} ⚠` : text,
    label,
  );
  button.title = title;
  return button;
}

// Die CSP verbietet Inline-Styles. Ein leeres SVG mit numerischer Höhe hält den
// nicht gerenderten Scrollbereich deshalb ohne Style-Attribut frei.
function virtualSpacer() {
  const spacer = document.createElement("div");
  spacer.className = "virtual-spacer";
  spacer.setAttribute("aria-hidden", "true");
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("width", "1");
  spacer.append(svg);
  return spacer;
}

function setSpacerHeight(spacer, height) {
  writeAttribute(spacer.firstChild, "height", String(height));
}

/**
 * Der Listen-Scrollbalken verschiebt die Zeilen nach links, den Spaltenkopf aber
 * nicht. Seine gemessene Breite wandert deshalb als Variable an die Pane und wird
 * dort als zusätzliche rechte Polsterung des Kopfes wirksam — nur so bleiben
 * Trenner und Zellen bündig.
 */
function syncListGutter(pane) {
  const gutter = Math.max(0, pane.listing.offsetWidth - pane.listing.clientWidth);
  if (gutter === pane.listGutter) return;
  pane.listGutter = gutter;
  pane.el.style.setProperty("--list-gutter", `${gutter}px`);
}

// Jeder Cache hält nur die gerade montierten Zeilen. Unveränderte Zeilen
// überleben Scrollen, Auswahl und Resultate in anderen Größen-Zellen.
const rendered = new WeakMap();

function renderState(pane) {
  let state = rendered.get(pane);
  if (!state) {
    state = {
      rows: new Map(),
      top: virtualSpacer(),
      bottom: virtualSpacer(),
      proxy: optionNode("virtual-active-option"),
    };
    rendered.set(pane, state);
  }
  return state;
}

function updateRow(side, pane, row, index) {
  writeAttribute(row, "data-i", String(index));
  row.classList.toggle("stripe", pane.viewOptions.zebraRows && index % 2 === 1);
  row.classList.toggle("selected", pane.sel.has(index));
  row.classList.toggle("cursor", index === pane.cursor);
  updateOption(side, pane, row, index);
}

export function updatePaneRowSelection(side, pane) {
  const state = renderState(pane);
  for (const { row } of state.rows.values()) {
    const index = Number(row.dataset.i);
    row.classList.toggle("selected", pane.sel.has(index));
    row.classList.toggle("cursor", index === pane.cursor);
    writeAttribute(row, "aria-selected", String(pane.sel.has(index)));
  }
  updateActiveOption(side, pane, state);
}

function updateActiveOption(side, pane, state) {
  // Ein aktiver, weggescrollter Eintrag bleibt für Hilfstechniken in der
  // Listbox vorhanden. Er teilt seine ID mit der sichtbaren Zeile.
  const active = pane.entries[pane.cursor];
  const proxy = state.proxy;
  if (active && !state.rows.has(active)) {
    updateOption(side, pane, proxy, pane.cursor);
    const name = active.displayName || active.name;
    if (proxy.textContent !== name) proxy.textContent = name;
    if (!proxy.parentNode) pane.listing.append(proxy);
  } else {
    proxy.remove();
  }
  if (active) writeAttribute(pane.listing, "aria-activedescendant", optionId(side, pane.cursor));
  else pane.listing.removeAttribute("aria-activedescendant");
}

export function renderPaneRows(side, pane, { measure = true, scrollOnly = false } = {}) {
  const state = renderState(pane);
  const listing = pane.listing;
  const total = pane.entries.length;
  const virtualized = total > VIRTUALIZE_AFTER;
  writeAttribute(listing, "data-virtualized", String(virtualized));
  if (total === 0) {
    const emptyLabel = pane.filterText.trim() || pane.filterKind !== "all" || pane.hideMatches
      ? t("ws.rows.emptyFiltered")
      : pane.listingOmissions.length ? t("ws.rows.emptyOmitted") : t("ws.rows.emptyFolder");
    const hadFocus = listing.contains(document.activeElement);
    const empty = state.empty ??= document.createElement("div");
    empty.className = "empty";
    if (empty.textContent !== emptyLabel) empty.textContent = emptyLabel;
    if (!empty.parentNode) listing.replaceChildren(empty);
    state.rows.clear();
    state.entries = pane.entries;
    pane.renderStart = 0;
    pane.renderEnd = 0;
    updateActiveOption(side, pane, state);
    if (hadFocus && document.activeElement !== listing) listing.focus({ preventScroll: true });
    syncListGutter(pane);
    return;
  }
  state.empty?.remove();

  // Nur Breitenänderungen und reguläre Aufbauten messen die Datumsspalten.
  // Scrollen und Streaming-Resultate benutzen die bereits gemessene Stufe.
  if (measure && pane.columns) {
    pane.dateStages.modified = pane.columns.dateStage("date");
    pane.dateStages.created = pane.columns.dateStage("created");
  }
  const rowHeight = measure || !state.rowHeight ? rowHeightForPane(pane.el) : state.rowHeight;
  const visibleRows = virtualized ? Math.max(1, Math.ceil(listing.clientHeight / rowHeight)) : total;
  const firstVisible = virtualized
    ? Math.max(0, Math.min(total - visibleRows, Math.floor(listing.scrollTop / rowHeight))) : 0;
  const start = virtualized ? Math.max(0, firstVisible - VIRTUAL_OVERSCAN) : 0;
  const end = virtualized ? Math.min(total, firstVisible + visibleRows + VIRTUAL_OVERSCAN) : total;
  if (scrollOnly && state.entries === pane.entries && start === pane.renderStart && end === pane.renderEnd) return;
  pane.renderStart = start;
  pane.renderEnd = end;
  writeAttribute(listing, "data-render-start", String(start));
  writeAttribute(listing, "data-render-end", String(end));
  state.rowHeight = rowHeight;

  const now = new Date();
  const day = pane.viewOptions.relativeDates ? now.toDateString() : "";
  const style = [
    byteUnitsMode(), pane.dateStages.modified, pane.dateStages.created,
    pane.viewOptions.iconPreviews, day,
    ...Object.values(pane.viewOptions.columns),
  ].join("|");
  const refreshRows = style !== state.style || state.comparison !== pane.comparison;
  state.comparison = pane.comparison;
  const activeElement = document.activeElement;
  const activeRow = listing.contains(activeElement) ? activeElement.closest(".row") : null;
  const activeEntry = activeRow ? state.entries?.[Number(activeRow.dataset.i)] : null;
  const previous = state.rows;
  const next = new Map();
  for (let index = start; index < end; index += 1) {
    const entry = pane.entries[index];
    const cached = !refreshRows && previous.get(entry);
    const node = cached || rowNode(pane, entry, now);
    if (node.sizeCell && entry.is_dir && node.directorySize !== entry.directorySize) {
      const control = directorySizeNode(pane, entry);
      node.sizeCell.replaceChildren(...(control ? [control] : []));
      node.directorySize = entry.directorySize;
    }
    next.set(entry, node);
    updateRow(side, pane, node.row, index);
  }
  for (const [entry, { row }] of previous) {
    if (row !== next.get(entry)?.row) row.remove();
  }

  // Erst alte Nachfahren entfernen, bevor ihre IDs von sichtbaren Zeilen
  // übernommen werden. Überlappende Zeilen behalten dabei ihre DOM-Identität.
  if (state.proxy.parentNode && next.has(pane.entries[pane.cursor])) state.proxy.remove();
  if (virtualized) {
    setSpacerHeight(state.top, start * rowHeight);
    setSpacerHeight(state.bottom, (total - end) * rowHeight);
  }
  const order = Array.from(next.values(), ({ row }) => row);
  if (virtualized) {
    order.unshift(state.top);
    order.push(state.bottom);
  } else {
    state.top.remove();
    state.bottom.remove();
  }
  let child = listing.firstChild;
  for (const node of order) {
    if (node !== child) listing.insertBefore(node, child);
    child = node.nextSibling;
  }

  state.rows = next;
  state.entries = pane.entries;
  state.style = style;
  updateActiveOption(side, pane, state);
  if (activeRow && document.activeElement !== activeElement) {
    const control = next.get(activeEntry)?.sizeCell?.querySelector("button");
    (control || listing).focus({ preventScroll: true });
  }
  if (measure) syncListGutter(pane);
}

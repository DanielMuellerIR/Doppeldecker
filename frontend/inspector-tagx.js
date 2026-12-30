import { t } from "./i18n.js";
import {
  canConfirmPreviewCopy, downloadNotice, startPreviewRequest,
} from "./file-preview.js";
import { errText, fmtTransferBytes } from "./ui-utils.js";

// Der CLI-Bericht enthält fremde Dateiinhalte. Auch Tabellen, Warnungen und
// Verweise werden nur als Text ausgegeben; eingebettete Ziele bleiben passiv.
/** @param {HTMLElement} body @param {import("./file-preview-wire.js").FilePreviewRequest} request
 * @param {boolean} remote @param {() => boolean} blocked */
export function addTagInspection(body, request, remote, blocked, expanded = new Map()) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "btn small";
  const label = remote ? t("ws.inspector.inspectServer") : t("ws.inspector.inspect");
  button.textContent = label;
  /** @type {ReturnType<typeof startPreviewRequest<"inspect_file_information">> | null} */
  let operation = null;
  /** @type {number | undefined} */
  let downloadBytes;
  const copy = document.createElement("button");
  copy.type = "button";
  copy.className = "btn small";
  copy.textContent = t("ws.preview.downloadAction");
  copy.hidden = true;
  const status = document.createElement("p");
  status.className = "inspector-note";
  status.setAttribute("role", "status");
  const details = document.createElement("div");
  details.className = "inspector-tagx";
  // „toggle“ wird asynchron zugestellt. Vor einem schnellen Dateiwechsel
  // den tatsächlichen Zustand noch am alten Bericht ablesen.
  function rememberSections() {
    for (const section of details.querySelectorAll("details")) {
      const key = section.querySelector("summary").textContent;
      if (key.length > 256) continue;
      if (expanded.size >= 128 && !expanded.has(key)) expanded.delete(expanded.keys().next().value);
      expanded.set(key, section.open);
    }
  }
  function cancel(explicit = false) {
    rememberSections();
    if (!operation && downloadBytes === undefined) return;
    operation?.cancel();
    operation = null;
    downloadBytes = undefined;
    copy.hidden = true;
    button.textContent = label;
    status.textContent = explicit ? t("ws.preview.stopped") : "";
  }

  /** @param {number} [approvedBytes] */
  async function inspect(approvedBytes) {
    if (blocked() || operation) return;
    const restoreFocus = document.activeElement === copy;
    const job = operation = startPreviewRequest("inspect_file_information", request, approvedBytes);
    downloadBytes = undefined;
    copy.hidden = true;
    button.textContent = t("ws.inspector.cancelInspection");
    if (restoreFocus) button.focus({ preventScroll: true });
    rememberSections();
    details.replaceChildren();
    status.textContent = approvedBytes === undefined ? t("ws.inspector.inspectLoading") : t("ws.preview.copyPreparing");
    try {
      const result = await job.response;
      if (!result || operation !== job || !button.isConnected) return;
      if (result.kind === "report") {
        renderReport(details, result.report);
        for (const section of details.querySelectorAll("details")) {
          const key = section.querySelector("summary").textContent;
          if (expanded.has(key)) section.open = expanded.get(key);
        }
        status.textContent = result.limitations.join(" · ");
      } else if (result.kind === "download") {
        if (canConfirmPreviewCopy(result.bytes)) {
          downloadBytes = result.bytes;
          copy.hidden = false;
        }
        status.textContent = downloadNotice(result.reason, result.bytes, remote);
      } else {
        status.textContent = result.kind === "unavailable"
          ? t("ws.inspector.inspectUnavailable") : t("ws.inspector.inspectUnsupported");
      }
    } catch (error) {
      if (operation === job && button.isConnected) status.textContent = errText(error);
    } finally {
      if (operation === job) {
        operation = null;
        button.textContent = label;
      }
    }
  }
  button.onclick = () => {
    if (operation) cancel(true);
    else void inspect();
  };
  copy.onclick = () => {
    if (downloadBytes !== undefined) void inspect(downloadBytes);
  };
  body.append(button, status, copy, details);
  return cancel;
}

function append(parent, tag, text) {
  const item = document.createElement(tag);
  if (text != null) item.textContent = text;
  parent.append(item);
  return item;
}

function section(parent, title) {
  const details = append(parent, "details");
  append(details, "summary", title);
  return details;
}

function renderReport(body, report) {
  let shortened = report.isTruncated;
  // Große Tabellen nur schrittweise in den DOM einfügen. Der Bericht
  // bleibt an die geprüfte Auswahl gebunden, weitere Klicks lesen keine Datei.
  function showRows(target, items, render) {
    let count = 0;
    const more = append(target, "button");
    more.type = "button";
    more.className = "btn small";
    function next() {
      const limit = Math.min(items.length, count + 32);
      while (count < limit) render(items[count++]);
      if (count === items.length) {
        if (document.activeElement === more) target.querySelector("summary")?.focus({ preventScroll: true });
        more.remove();
      } else more.textContent = t("work.moreTags", { count: items.length - count });
    }
    more.onclick = next;
    next();
  }
  append(body, "h4", [report.formatDisplayName, report.formatVersion].filter(Boolean).join(" · "));
  if (report.detectionNote) append(body, "p", report.detectionNote);
  for (const item of report.sections) {
    const target = section(body, item.title);
    const fields = append(target, "dl");
    showRows(target, item.fields, field => {
      append(fields, "dt", field.label);
      append(fields, "dd", field.value);
    });
  }
  for (const item of report.tables) {
    const target = section(body, item.title);
    const scroll = append(target, "div");
    scroll.className = "inspector-tagx-table";
    const table = append(scroll, "table");
    const headings = append(append(table, "thead"), "tr");
    const columns = item.columns;
    for (const column of columns) {
      const th = append(headings, "th", column);
      th.scope = "col";
    }
    const rows = append(table, "tbody");
    showRows(target, item.firstPage.rows, row => {
      const line = append(rows, "tr");
      for (const value of row) append(line, "td", value);
    });
    if (item.firstPage.hasMore) shortened = true;
  }
  for (const item of report.textPreviews) {
    append(section(body, item.title), "pre", item.text).className = "file-preview-text";
    if (item.isTruncated) shortened = true;
  }
  if (report.embeddedItems.length) {
    const items = append(section(body, t("ws.inspector.embeddedItems")), "ul");
    showRows(items.parentElement, report.embeddedItems, item => {
      append(items, "li", [item.displayName, item.mimeType, item.byteSize == null ? "" : fmtTransferBytes(item.byteSize)].filter(Boolean).join(" · "));
    });
  }
  if (report.warnings.length) {
    const warnings = append(section(body, t("ws.inspector.inspectWarnings")), "ul");
    showRows(warnings.parentElement, report.warnings, item => append(warnings, "li", item.message));
  }
  if (shortened) append(body, "p", t("ws.inspector.inspectShortened")).className = "inspector-note";
  // Ein erster Abschnitt ist ohne weiteren Klick sichtbar. Weitere Bereiche
  // bleiben für schmale Fenster eingeklappt.
  const first = body.querySelector("details");
  if (first) first.open = true;
}

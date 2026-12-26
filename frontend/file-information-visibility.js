// @ts-check

import { editVisibility, readVisibility } from "./file-property-api.js";
import { t } from "./i18n.js";
import { $, errText, escapeHtml, isEntryNameSafe } from "./ui-utils.js";

/** @typedef {import("./file-information.js").FilePropertySnapshot} FilePropertySnapshot */
/** @typedef {FilePropertySnapshot & {
 * visibilityRows?: import("./file-property-wire.js").VisibilityReadRowWire[],
 * visibilityReadPage?: number, visibilityReadStatus?: string, visibilityReading?: boolean, visibilityStatus?: string
 * }} EditorSnapshot */
/** @typedef {import("./file-information.js").FilePropertyEditorCallbacks<
 * EditorSnapshot, {hidden: boolean},
 * import("./file-property-wire.js").VisibilityEditRowWire>} EditorOptions */

const PAGE_SIZE = 40;

/** @param {EditorOptions} options */
export function createVisibilityEditor({ getCurrent, scopeMatches, isBusy, refresh, applyEdit }) {
  let generation = 0;
  /** @param {EditorSnapshot} snapshot */
  const names = snapshot => snapshot.entries.filter(isEntryNameSafe).map(entry => entry.name);

  function html() {
    const snapshot = getCurrent();
    if (!snapshot?.propertyCapabilities?.visibility) return "";
    const selected = names(snapshot);
    if (!selected.length) return "";
    const rows = snapshot.visibilityRows || [];
    const single = selected.length === 1 && rows[0]?.state;
    const page = snapshot.visibilityReadPage || 0;
    const pages = Math.ceil(selected.length / PAGE_SIZE);
    const hiddenLabel = document.documentElement.dataset.platform === "windows"
      ? t("tools.fileInfo.visibility.labelWindows")
      : t("tools.fileInfo.visibility.labelMac");
    return `<details class="file-info-editor" data-file-info-editor="visibility"><summary>${escapeHtml(t("tools.fileInfo.visibility.summary"))}</summary>
      <p>${escapeHtml(t("tools.fileInfo.visibility.intro"))}</p>
      ${selected.length < snapshot.entries.length ? `<p class="file-info-note">${escapeHtml(t("tools.fileInfo.common.undecodableOmitted"))}</p>` : ""}
      <p role="status">${escapeHtml(snapshot.visibilityReadStatus || "")}</p>
      ${single ? `<label class="file-info-recursive"><input id="file-info-hidden" type="checkbox"${single.marked ? " checked" : ""}>${escapeHtml(hiddenLabel)}</label>
        ${single.byName ? `<p class="file-info-note">${escapeHtml(t("tools.fileInfo.visibility.dotfileNote"))}</p>` : ""}
        <button type="button" class="btn primary" data-visibility-apply data-file-info-edit-action="visibility">${escapeHtml(t("tools.fileInfo.visibility.apply"))}</button>`
        : `<ul class="file-info-tag-objects">${rows.map(row => `<li><strong>${escapeHtml(row.name)}</strong>: ${escapeHtml(row.state ? (row.state.marked ? t("tools.fileInfo.visibility.stateMarked") : row.state.byName ? t("tools.fileInfo.visibility.stateByName") : t("tools.fileInfo.visibility.stateVisible")) : `${row.message} (${row.code || "io"})`)}</li>`).join("")}</ul>
        ${selected.length > 1 ? `<div class="file-info-tag-actions"><button type="button" class="btn primary" data-visibility-set="true">${escapeHtml(t("tools.fileInfo.visibility.markAll", { count: selected.length }))}</button><button type="button" class="btn ghost" data-visibility-set="false">${escapeHtml(t("tools.fileInfo.visibility.unmarkAll", { count: selected.length }))}</button></div>` : ""}`}
      ${pages > 1 ? `<nav class="file-info-tag-pages" aria-label="${escapeHtml(t("tools.fileInfo.visibility.pagesAria"))}"><button type="button" class="btn ghost" data-visibility-page="-1"${!page || snapshot.visibilityReading ? " disabled" : ""}>${escapeHtml(t("tools.fileInfo.common.prevObjects"))}</button><span>${escapeHtml(t("tools.fileInfo.common.pageOf", { page: page + 1, pages }))}</span><button type="button" class="btn ghost" data-visibility-page="1"${page + 1 === pages || snapshot.visibilityReading ? " disabled" : ""}>${escapeHtml(t("tools.fileInfo.common.nextObjects"))}</button></nav>` : ""}
      <button type="button" class="btn ghost" data-file-info-property-cancel="visibility"${isBusy() && snapshot.propertyKind === "visibility" ? "" : " hidden"}>${escapeHtml(t("tools.fileInfo.common.cancelEdit"))}</button>
      <p role="status" data-file-info-visibility-status>${escapeHtml(snapshot.visibilityStatus || "")}</p>
    </details>`;
  }

  async function load(page = 0) {
    const snapshot = getCurrent();
    if (!snapshot?.propertyCapabilities?.visibility || !scopeMatches()) return;
    const selected = names(snapshot);
    if (!selected.length) return;
    const requestGeneration = ++generation;
    snapshot.visibilityReadPage = Math.max(0, Math.min(Math.ceil(selected.length / PAGE_SIZE) - 1, page));
    snapshot.visibilityRows = [];
    snapshot.visibilityReading = true;
    snapshot.visibilityReadStatus = t("tools.fileInfo.visibility.reading");
    refresh();
    try {
      const rows = await readVisibility({ provider: snapshot.provider,
        root: snapshot.parent, names: selected.slice(snapshot.visibilityReadPage * PAGE_SIZE, (snapshot.visibilityReadPage + 1) * PAGE_SIZE) });
      if (getCurrent() !== snapshot || generation !== requestGeneration || !scopeMatches()) return;
      snapshot.visibilityRows = rows;
      snapshot.visibilityReadStatus = "";
    } catch (error) {
      if (getCurrent() !== snapshot || generation !== requestGeneration || !scopeMatches()) return;
      snapshot.visibilityReadStatus = errText(error) || String(error);
    } finally {
      if (getCurrent() === snapshot && generation === requestGeneration) { snapshot.visibilityReading = false; refresh(); }
    }
  }

  /** @param {boolean} hidden */
  async function change(hidden) {
    const snapshot = getCurrent();
    if (!snapshot) return;
    const report = await applyEdit(
      "visibility",
      editVisibility,
      { hidden },
      t("tools.fileInfo.visibility.changing"),
    );
    if (report && getCurrent() === snapshot && scopeMatches()) await load(snapshot.visibilityReadPage || 0);
  }

  /** @param {Event} event */
  function click(event) {
    if (!(event.target instanceof Element)) return false;
    const button = event.target.closest("button");
    if (!(button instanceof HTMLButtonElement) || !Object.keys(button.dataset).some(key => key.startsWith("visibility"))) return false;
    const snapshot = getCurrent();
    if (!snapshot || isBusy() || !scopeMatches()) return true;
    if (button.hasAttribute("data-visibility-page")) void load((snapshot.visibilityReadPage || 0) + Number(button.dataset.visibilityPage));
    else if (button.hasAttribute("data-visibility-apply")) {
      const input = $("#file-info-hidden");
      if (input instanceof HTMLInputElement) void change(input.checked);
    } else if (button.hasAttribute("data-visibility-set")) void change(button.dataset.visibilitySet === "true");
    return true;
  }
  return { html, load, click };
}

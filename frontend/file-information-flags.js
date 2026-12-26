// @ts-check

import { editFileFlag, readFileFlags } from "./file-property-api.js";
import { t } from "./i18n.js";
import { $, errText, escapeHtml, isEntryNameSafe } from "./ui-utils.js";
/** @typedef {import("./file-information.js").FilePropertySnapshot} FilePropertySnapshot */
/** @typedef {import("./file-property-wire.js").FileFlagKind} FileFlagKind */
/** @typedef {import("./file-property-wire.js").FileFlagRowWire} FileFlagRowWire */
/** @typedef {"locked" | "extension"} FlagEditorId */
/** @typedef {FilePropertySnapshot
 * & Partial<Record<`${FlagEditorId}Rows`, FileFlagRowWire[]>>
 * & Partial<Record<`${FlagEditorId}ReadPage`, number>>
 * & Partial<Record<`${FlagEditorId}Reading`, boolean>>
 * & Partial<Record<`${FlagEditorId}${"ReadStatus" | "Status"}`, string>>} EditorSnapshot */
/** @typedef {import("./file-information.js").FilePropertyEditorCallbacks<
 * EditorSnapshot, {kind: FileFlagKind, enabled: boolean},
 * import("./file-property-wire.js").FileFlagRowWire>
 * & {id: FlagEditorId, kind: FileFlagKind, title: () => string, label: () => string, actionLabel: () => string, explanation: () => string}} EditorOptions */

const PAGE_SIZE = 40;

/** @param {EditorOptions} options */
export function createFileFlagEditor({ id, kind, title, label, actionLabel, explanation, getCurrent, scopeMatches, isBusy, refresh, applyEdit }) {
  let generation = 0;
  /** @param {EditorSnapshot} snapshot */
  const names = snapshot => snapshot.entries.filter(isEntryNameSafe).map(entry => entry.name);
  /**
   * @template {"Rows" | "ReadPage" | "Reading" | "ReadStatus" | "Status"} Suffix
   * @param {Suffix} suffix
   * @returns {`${FlagEditorId}${Suffix}`}
   */
  const field = suffix => `${id}${suffix}`;
  function html() {
    const snapshot = getCurrent();
    if (!snapshot?.propertyCapabilities?.nativeFlags) return "";
    const selected = names(snapshot);
    if (!selected.length) return "";
    const rows = snapshot[field("Rows")] || [];
    const single = selected.length === 1 && typeof rows[0]?.state === "boolean";
    const page = snapshot[field("ReadPage")] || 0;
    const pages = Math.ceil(selected.length / PAGE_SIZE);
    const titleText = title();
    return `<details class="file-info-editor" data-file-info-editor="${id}"><summary>${escapeHtml(titleText)}</summary>
      <p>${escapeHtml(t("tools.fileInfo.flags.hardlinkNote", { explanation: explanation() }))}</p>
      ${selected.length < snapshot.entries.length ? `<p class="file-info-note">${escapeHtml(t("tools.fileInfo.common.undecodableOmitted"))}</p>` : ""}
      <p role="status">${escapeHtml(snapshot[field("ReadStatus")] || "")}</p>
      ${single ? `<label class="file-info-recursive"><input id="file-info-${id}" type="checkbox"${rows[0].state ? " checked" : ""}>${escapeHtml(label())}</label><button type="button" class="btn primary" data-file-flag="${id}" data-flag-apply data-file-info-edit-action="${id}">${escapeHtml(actionLabel())}</button>`
        : `<ul class="file-info-tag-objects">${rows.map(row => `<li><strong>${escapeHtml(row.name)}</strong>: ${escapeHtml(typeof row.state === "boolean" ? (row.state ? t("tools.fileInfo.flags.stateActive") : t("tools.fileInfo.flags.stateInactive")) : `${row.message} (${row.code || "io"})`)}</li>`).join("")}</ul>
        ${selected.length > 1 ? `<div class="file-info-tag-actions"><button type="button" class="btn primary" data-file-flag="${id}" data-flag-set="true">${escapeHtml(t("tools.fileInfo.flags.enableAll", { count: selected.length }))}</button><button type="button" class="btn ghost" data-file-flag="${id}" data-flag-set="false">${escapeHtml(t("tools.fileInfo.flags.disableAll", { count: selected.length }))}</button></div>` : ""}`}
      ${pages > 1 ? `<nav class="file-info-tag-pages" aria-label="${escapeHtml(titleText)}"><button type="button" class="btn ghost" data-file-flag="${id}" data-flag-page="-1"${!page || snapshot[field("Reading")] ? " disabled" : ""}>${escapeHtml(t("tools.fileInfo.common.prevObjects"))}</button><span>${escapeHtml(t("tools.fileInfo.common.pageOf", { page: page + 1, pages }))}</span><button type="button" class="btn ghost" data-file-flag="${id}" data-flag-page="1"${page + 1 === pages || snapshot[field("Reading")] ? " disabled" : ""}>${escapeHtml(t("tools.fileInfo.common.nextObjects"))}</button></nav>` : ""}
      <button type="button" class="btn ghost" data-file-info-property-cancel="${id}"${isBusy() && snapshot.propertyKind === id ? "" : " hidden"}>${escapeHtml(t("tools.fileInfo.common.cancelEdit"))}</button>
      <p role="status" data-file-info-${id}-status>${escapeHtml(snapshot[field("Status")] || "")}</p>
    </details>`;
  }
  async function load(page = 0) {
    const snapshot = getCurrent();
    if (!snapshot?.propertyCapabilities?.nativeFlags || !scopeMatches()) return;
    const selected = names(snapshot);
    if (!selected.length) return;
    const requestGeneration = ++generation;
    const readPage = Math.max(0, Math.min(Math.ceil(selected.length / PAGE_SIZE) - 1, page));
    snapshot[field("ReadPage")] = readPage;
    snapshot[field("Rows")] = []; snapshot[field("Reading")] = true;
    snapshot[field("ReadStatus")] = t("tools.fileInfo.flags.reading"); refresh();
    try {
      const rows = await readFileFlags({ provider: snapshot.provider, root: snapshot.parent,
        kind, names: selected.slice(readPage * PAGE_SIZE, (readPage + 1) * PAGE_SIZE) });
      if (getCurrent() !== snapshot || generation !== requestGeneration || !scopeMatches()) return;
      snapshot[field("Rows")] = rows; snapshot[field("ReadStatus")] = "";
    } catch (error) {
      if (getCurrent() !== snapshot || generation !== requestGeneration || !scopeMatches()) return;
      snapshot[field("ReadStatus")] = errText(error) || String(error);
    } finally {
      if (getCurrent() === snapshot && generation === requestGeneration) { snapshot[field("Reading")] = false; refresh(); }
    }
  }
  /** @param {boolean} enabled */
  async function change(enabled) {
    const snapshot = getCurrent();
    if (!snapshot) return;
    const report = await applyEdit(
      id,
      editFileFlag,
      { kind, enabled },
      t("tools.fileInfo.flags.changing"),
    );
    if (report && getCurrent() === snapshot && scopeMatches()) await load(snapshot[field("ReadPage")] || 0);
  }
  /** @param {Event} event */
  function click(event) {
    if (!(event.target instanceof Element)) return false;
    const button = event.target.closest(`button[data-file-flag="${id}"]`);
    if (!(button instanceof HTMLButtonElement)) return false;
    const snapshot = getCurrent();
    if (!snapshot || isBusy() || !scopeMatches()) return true;
    if (button.hasAttribute("data-flag-page")) void load((snapshot[field("ReadPage")] || 0) + Number(button.dataset.flagPage));
    else if (button.hasAttribute("data-flag-apply")) {
      const input = $(`#file-info-${id}`);
      if (input instanceof HTMLInputElement) void change(input.checked);
    } else if (button.hasAttribute("data-flag-set")) void change(button.dataset.flagSet === "true");
    return true;
  }
  return { html, load, click };
}

import { invoke } from "./tauri-api.js";
import { paneEndpoint } from "./pane-endpoint.js";
import { hideModal, showOwnedModal } from "./modal.js";
import { t } from "./i18n.js";
import { $, escapeHtml, fmtTransferBytes, isEntryNameSafe, joinPath } from "./ui-utils.js";

const PAGE_SIZE = 40;
export function archivePackSummary(preview) {
  const omitted = preview.issues.filter(issue => issue.content_omitted).length;
  const metadata = preview.issues.length - omitted;
  return t("tools.archivePack.summary", {
    files: preview.files,
    dirs: preview.directories,
    bytes: fmtTransferBytes(preview.source_bytes),
    omitted,
    metadata,
  });
}
export function archiveUploadDetailsHtml(notice = null) {
  return `<details class="operation-error-details"><summary>${escapeHtml(t("tools.archivePack.uploadDetailsSummary"))}</summary>` +
    `<p>${escapeHtml(t("tools.archivePack.uploadDetailsLimits"))}</p>` +
    (notice ? `<p>${escapeHtml(notice)}</p>` : "") +
    `<p>${escapeHtml(t("tools.archivePack.uploadDetailsRecovery"))}</p></details>`;
}
export function archiveIssuesHtml(label) {
  return `<div class="archive-pack-issues" role="region" tabindex="0" aria-label="${escapeHtml(label)}"></div>` +
    `<div class="archive-pack-pages"><button type="button" class="btn ghost" data-archive-page="previous">${escapeHtml(t("tools.common.previous"))}</button><span aria-live="polite" data-archive-page-label></span><button type="button" class="btn ghost" data-archive-page="next">${escapeHtml(t("tools.common.next"))}</button></div>`;
}
export function archivePackPreviewHtml(preview, { targetLabel = preview.target, upload = false, notice = null } = {}) {
  if (upload) return `<p>${escapeHtml(t("tools.archivePack.targetLabel"))} <code class="archive-pack-path">${escapeHtml(targetLabel)}</code></p>` +
    `<p>${escapeHtml(archivePackSummary(preview))}</p>` +
    `<p>${escapeHtml(t("tools.archivePack.uploadFlowNote"))}</p>` +
    archiveUploadDetailsHtml(notice) + archiveIssuesHtml(t("tools.archivePack.uploadIssuesAria"));
  const bestEffort = preview.commit_class === "best_effort";
  const durabilityWarning = !preview.file_flush || !preview.directory_flush
    ? [
      t("tools.archivePack.durabilityPrefix"),
      !preview.file_flush ? t("tools.archivePack.fileFlushMissing") : "",
      !preview.directory_flush ? t("tools.archivePack.dirFlushMissing") : "",
      t("tools.archivePack.powerLossNote"),
    ].filter(Boolean).join(" ")
    : "";
  return `<p>${escapeHtml(t("tools.archivePack.localIntro"))}</p>` +
    `<code class="archive-pack-path">${escapeHtml(targetLabel)}</code>` +
    `<p>${escapeHtml(archivePackSummary(preview))}</p>` +
    `<p class="${bestEffort ? "archive-pack-warning" : ""}">${escapeHtml(bestEffort
      ? t("tools.archivePack.bestEffortCommit")
      : t("tools.archivePack.exclusiveCommit"))}</p>` +
    `${durabilityWarning ? `<p class="archive-pack-warning">${escapeHtml(durabilityWarning)}</p>` : ""}` +
    archiveIssuesHtml(t("tools.archivePack.localIssuesAria"));
}
export function bindArchivePackPages(container, preview) {
  let page = 0;
  const pages = Math.max(1, Math.ceil(preview.issues.length / PAGE_SIZE));
  const render = () => {
    container.querySelector(".archive-pack-issues").innerHTML = preview.issues.slice(page * PAGE_SIZE, (page + 1) * PAGE_SIZE)
      .map(issue => `<p><strong>${escapeHtml(issue.content_omitted ? t("tools.archivePack.issueOmitted") : t("tools.archivePack.issueMetadata"))}</strong> · <code>${escapeHtml(issue.path)}</code><br>${escapeHtml(issue.reason)}</p>`).join("")
      || `<p>${escapeHtml(t("tools.archivePack.noOmissions"))}</p>`;
    container.querySelector("[data-archive-page-label]").textContent = t("tools.archivePack.pageStatus", {
      page: page + 1,
      pages,
      count: preview.issues.length,
    });
    const previous = container.querySelector("[data-archive-page=previous]");
    const next = container.querySelector("[data-archive-page=next]");
    const focused = document.activeElement;
    previous.disabled = page === 0;
    next.disabled = page + 1 === pages;
    if ((focused === previous || focused === next) && focused.disabled) {
      const available = previous.disabled ? next : previous;
      (available.disabled ? container.querySelector(".archive-pack-issues") : available).focus({ preventScroll: true });
    }
  };
  container.querySelector("[data-archive-page=previous]").addEventListener("click", () => { page = Math.max(0, page - 1); render(); });
  container.querySelector("[data-archive-page=next]").addEventListener("click", () => { page = Math.min(pages - 1, page + 1); render(); });
  render();
}
/** @typedef {import("./archive-mutation-wire.js").ArchivePane} ArchivePane */
/** @typedef {import("./archive-mutation-wire.js").ArchivePaneSide} ArchivePaneSide */

/** @param {{
 * panes: Record<ArchivePaneSide, ArchivePane>, activeSide: () => ArchivePaneSide,
 * selectedEntries: (side: ArchivePaneSide) => {name: string, safely_decoded?: boolean}[],
 * blocked: () => boolean, showDock: (message: string, options: {closable: boolean}) => void,
 * showError: (title: string, error: unknown) => void
 * }} dependencies */
export function createArchivePackUi({ panes, activeSide, selectedEntries, blocked, showDock, showError }) {
  function open(side = activeSide()) {
    if (blocked()) return;
    const pane = panes[side];
    const entries = selectedEntries(side);
    if (!entries.length || !pane.path) return;
    /** @param {ArchivePane} value */
    const capture = value => ({ provider: value.provider, path: value.path, profileId: value.profileId,
      profileRevision: value.profileRevision, navigationRevision: value.navigationRevision, tabId: value.tabs?.active?.id });
    const scope = capture(pane);
    const otherSide = side === "left" ? "right" : "left";
    const other = capture(panes[otherSide]);
    const otherEndpoint = paneEndpoint(panes[otherSide]);
    const remoteAvailable = other.provider !== "local" && Boolean(other.path && other.profileId);
    if (entries.some(entry => !isEntryNameSafe(entry))) {
      showError(t("tools.archivePack.errorTitle"), new Error(t("tools.archivePack.unsafeNameError"))); return;
    }
    showOwnedModal("archive-pack", token => {
      $("#modal .modal").classList.add("archive-pack-modal");
      $("#modal-title").textContent = t("tools.archivePack.modalTitle");
      const body = $("#modal-body");
      body.innerHTML = `<p>${escapeHtml(t("tools.archivePack.selectionSourceIntro", { count: entries.length }))}</p><code class="archive-pack-path">${escapeHtml(scope.path)}</code>` +
        `<div class="archive-pack-options">${remoteAvailable ? `<label for="archive-pack-target">${escapeHtml(t("tools.archivePack.fieldTarget"))}</label><select id="archive-pack-target" class="modal-input"><option value="local">${escapeHtml(t("tools.archivePack.targetLocal"))}</option><option value="remote">${escapeHtml(t("tools.archivePack.targetRemote", { provider: other.provider.toUpperCase(), path: other.path }))}</option></select>` : ""}<label for="archive-pack-name">${escapeHtml(t("tools.archivePack.fieldName"))}</label><input id="archive-pack-name" class="modal-input" type="text" autocomplete="off" spellcheck="false">` +
        `<label for="archive-pack-compression">${escapeHtml(t("tools.archivePack.fieldCompression"))}</label><select id="archive-pack-compression" class="modal-input"><option value="deflate">${escapeHtml(t("tools.archivePack.compressionDeflate"))}</option><option value="stored">${escapeHtml(t("tools.archivePack.compressionStored"))}</option></select></div>` +
        `<p class="archive-pack-status" role="status">${escapeHtml(t("tools.archivePack.initialStatus"))}</p><div class="archive-pack-preview"></div>`;
      const name = /** @type {HTMLInputElement} */ (body.querySelector("#archive-pack-name"));
      name.value = `${entries.length === 1 ? entries[0].name : t("tools.archivePack.defaultMultiName")}.zip`;
      const compression = /** @type {HTMLSelectElement} */ (body.querySelector("#archive-pack-compression"));
      const target = body.querySelector("#archive-pack-target");
      const remote = () => target?.value === "remote";
      const status = body.querySelector(".archive-pack-status");
      const result = body.querySelector(".archive-pack-preview");
      const buttons = $("#modal .modal-buttons"); buttons.replaceChildren();
      const cancel = document.createElement("button"); cancel.className = "btn ghost"; cancel.textContent = t("tools.common.cancel");
      const prepare = document.createElement("button"); prepare.className = "btn primary"; prepare.textContent = t("tools.archivePack.createPreview");
      buttons.append(cancel, prepare);
      let closed = false;
      /** @type {string | null} */
      let preparationId = null;
      /** @type {string | undefined} */
      let requestId;
      let busy = false;
      /** @param {string | null | undefined} id */
      const discard = id => { if (id) void invoke("discard_archive_pack", { preparationId: id }).catch(() => {}); };
      const finish = () => { if (closed) return; closed = true; discard(preparationId); discard(requestId); hideModal(token); };
      const matches = (snapshot, currentPane) => snapshot.tabId === currentPane.tabs?.active?.id
        && Object.entries(snapshot).every(([key, value]) => key === "tabId" || currentPane[key] === value);
      const current = () => !closed && matches(scope, panes[side]) && (!remote() || matches(other, panes[otherSide]));
      cancel.addEventListener("click", finish);
      const reset = () => { discard(preparationId); preparationId = null; result.replaceChildren(); prepare.textContent = t("tools.archivePack.createPreview"); status.textContent = t("tools.archivePack.optionsChanged"); };
      name.addEventListener("input", reset); compression.addEventListener("change", reset); target?.addEventListener("change", reset);
      prepare.addEventListener("click", async () => {
        if (busy) return;
        if (!current()) { status.textContent = t("tools.archivePack.staleBeforeStart"); return; }
        busy = true; prepare.disabled = true; name.disabled = true; compression.disabled = true; if (target) target.disabled = true; cancel.focus({ preventScroll: true });
        try {
          if (preparationId) {
            await invoke("confirm_archive_pack", { preparationId });
            showDock(`<span class="pill copy">${escapeHtml(remote() ? t("tools.archivePack.queuedRemotePill") : t("tools.archivePack.queuedLocalPill"))}</span>${escapeHtml(t("tools.archivePack.queuedBody"))}`, { closable: true });
            finish();
          } else {
            requestId = crypto.randomUUID(); status.textContent = t("tools.archivePack.checkingStatus");
            const compressionMode = compression.value;
            if (compressionMode !== "deflate" && compressionMode !== "stored") throw new Error(t("tools.archivePack.invalidCompression"));
            const request = /** @satisfies {import("./archive-mutation-wire.js").ArchivePackPrepareRequest} */ ({
              requestId, provider: scope.provider, root: scope.path,
              items: entries.map(entry => joinPath(scope.path, entry.name, scope.provider)),
              targetName: name.value, options: { compression: compressionMode },
              ...(remote() ? { target: otherEndpoint } : {}),
            });
            const response = await invoke("prepare_archive_pack", { request });
            if (!current()) { discard(response.preparationId); if (!closed) status.textContent = t("tools.archivePack.staleAfterPrepare"); return; }
            preparationId = response.preparationId;
            const preview = response.binding.preview;
            result.innerHTML = archivePackPreviewHtml(preview, response.uploadTarget ? { targetLabel: response.uploadTarget, upload: true, notice: response.uploadNotice } : {}); bindArchivePackPages(result, response.binding.preview);
            status.textContent = response.uploadTarget ? t("tools.archivePack.readyRemoteStatus") : t("tools.archivePack.readyLocalStatus");
            prepare.textContent = response.uploadTarget ? t("tools.archivePack.createAndUpload") : t("tools.archivePack.createZip");
          }
        } catch (error) { if (!closed) { status.textContent = error.message || String(error); result.replaceChildren(); discard(preparationId); preparationId = null; prepare.textContent = t("tools.archivePack.createPreview"); } }
        finally { busy = false; if (!closed) { prepare.disabled = false; name.disabled = false; compression.disabled = false; if (target) target.disabled = false; } }
      });
      return { focusTarget: name, onEscape: finish };
    });
  }
  return { open };
}

export function confirmArchivePackPreview(preview, { confirm = true, upload = false, targetLabel = preview.target } = {}) {
  return new Promise(resolve => {
    showOwnedModal("archive-pack-review", token => {
      $("#modal .modal").classList.add("archive-pack-modal");
      $("#modal-title").textContent = confirm ? t("tools.archivePack.reviewConfirmTitle") : t("tools.archivePack.reviewInfoTitle");
      const body = $("#modal-body"); body.innerHTML = archivePackPreviewHtml(preview, { upload, targetLabel }); bindArchivePackPages(body, preview);
      const buttons = $("#modal .modal-buttons"); buttons.replaceChildren(); let closed = false;
      const finish = value => { if (closed || !hideModal(token)) return; closed = true; resolve(value); };
      const cancel = document.createElement("button"); cancel.className = "btn ghost"; cancel.textContent = confirm ? t("tools.common.cancel") : t("tools.common.close"); cancel.addEventListener("click", () => finish(false)); buttons.append(cancel);
      if (confirm) { const ok = document.createElement("button"); ok.className = "btn primary"; ok.textContent = upload ? t("tools.archivePack.createAndUpload") : t("tools.archivePack.createModifiedZip"); ok.addEventListener("click", () => finish(true)); buttons.append(ok); }
      return { focusTarget: cancel, onEscape: () => finish(false) };
    });
  });
}

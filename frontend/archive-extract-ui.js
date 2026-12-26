import { invoke } from "./tauri-api.js";
import { paneEndpoint } from "./pane-endpoint.js";
import { cancelOwnedModal, hideModal, showOwnedModal } from "./modal.js";
import { conflictChoiceModal } from "./conflict-dialog.js";
import { bindArchivePackPages, archiveUploadDetailsHtml, archiveIssuesHtml } from "./archive-pack-ui.js";
import { t } from "./i18n.js";
import { $, escapeHtml, fmtTransferBytes, errText, isEntryNameSafe, joinPath } from "./ui-utils.js";

const keys = ["provider", "profileId", "profileRevision", "sessionGeneration", "path", "navigationRevision"];
export function archiveExtractFormatLabel(preview) {
  return ({ tar: "TAR", tar_gzip: "TAR.GZ" })[preview?.format] || "ZIP";
}
export function archiveExtractFailureMessage(code) {
  if (code === "invalid_data") return t("tools.archiveExtract.fail.invalidData");
  if (code === "outcome_unclear") return t("tools.archiveExtract.fail.outcomeUnclear");
  return t("tools.archiveExtract.fail.incomplete");
}
export function archiveExtractFailureHtml(payload) {
  return `<span class="pill delete">${escapeHtml(t("tools.archiveExtract.fail.pill"))}</span>${escapeHtml(archiveExtractFailureMessage(payload.code))} ` +
    `${escapeHtml(t("tools.archiveExtract.fail.queueHint"))} ` +
    `<button class="dock-action" type="button" data-dock-action="open-queue" data-operation-id="${escapeHtml(payload.operationId)}">${escapeHtml(t("tools.archiveExtract.fail.openQueue"))}</button>`;
}
export function archiveExtractSummary(preview) {
  return t("tools.archiveExtract.summary", {
    files: preview.files,
    dirs: preview.directories,
    bytes: fmtTransferBytes(preview.source_bytes),
    omitted: preview.omitted_entries,
  });
}
export function archiveExtractScope(preview) {
  const kind = preview.selection?.kind;
  const path = preview.selection_path || preview.relative_root;
  return kind === "entry" ? t("tools.archiveExtract.scope.entry", { path })
    : kind === "subtree" ? t("tools.archiveExtract.scope.subtree", { path })
      : t("tools.archiveExtract.scope.whole");
}
export function archiveExtractSourceLabel(preview) {
  return preview.snapshot ? t("tools.archiveExtract.sourceSnapshot", { origin: preview.snapshot.origin }) : preview.source_path;
}
export function archiveExtractPreviewHtml(preview, { targetLabel = preview.target_dir, upload = false, notice = null } = {}) {
  if (upload) return `<p>${escapeHtml(archiveExtractScope(preview))}</p>` +
    `<p>${escapeHtml(t("tools.archiveExtract.sourceLabel"))} <code class="archive-pack-path">${escapeHtml(archiveExtractSourceLabel(preview))}</code></p>` +
    `<p>${escapeHtml(t("tools.archiveExtract.targetLabel"))} <code class="archive-pack-path">${escapeHtml(targetLabel)}</code></p>` +
    `<p>${escapeHtml(archiveExtractSummary(preview))}</p>` +
    `<p>${escapeHtml(t("tools.archiveExtract.uploadFlowNote"))}</p>` +
    `<p>${escapeHtml(t("tools.archiveExtract.noNativeMetadata"))}${preview.format === "tar" ? ` ${escapeHtml(t("tools.archiveExtract.tarNoChecksumShort"))}` : ""}${!preview.catalog_complete ? ` ${escapeHtml(t("tools.archiveExtract.partialOnlyShort"))}` : ""}</p>` +
    archiveUploadDetailsHtml(notice) + archiveIssuesHtml(t("tools.archiveExtract.issuesAria"));
  return `<p class="archive-pack-path">${escapeHtml(archiveExtractScope(preview))}</p><p>${escapeHtml(t("tools.archiveExtract.archiveSourceLabel"))} <code class="archive-pack-path">${escapeHtml(archiveExtractSourceLabel(preview))}</code></p>` +
    (preview.snapshot ? `<p>${escapeHtml(t("tools.archiveExtract.snapshotNote"))}</p>` : "") +
    `<p>${escapeHtml(t("tools.archiveExtract.targetDirLabel"))} <code class="archive-pack-path">${escapeHtml(targetLabel)}</code></p>` +
    (preview.relative_root ? `<p>${escapeHtml(t("tools.archiveExtract.relativeRootLabel"))} <code class="archive-pack-path">${escapeHtml(preview.relative_root)}</code></p>` : "") +
    `<p>${escapeHtml(archiveExtractSummary(preview))}</p>` +
    (!preview.catalog_complete ? `<p class="archive-pack-warning">${escapeHtml(t("tools.archiveExtract.partialCatalogWarning"))}</p>` : "") +
    `<p>${escapeHtml(t("tools.archiveExtract.localBehaviorNote"))}</p>` +
    (preview.format === "tar" ? `<p>${escapeHtml(t("tools.archiveExtract.tarNoChecksumLocal"))}</p>` : "") +
    (preview.commit_class === "best_effort" ? `<p class="archive-pack-warning">${escapeHtml(t("tools.archiveExtract.bestEffortCommit"))}</p>` : "") +
    (!preview.file_flush || !preview.directory_flush ? `<p class="archive-pack-warning">${escapeHtml(t("tools.archiveExtract.bestEffortDurability"))}</p>` : "") +
    archiveIssuesHtml(t("tools.archiveExtract.issuesAria"));
}
function conflictsFor(preview) {
  return preview.conflict_details.map(conflict => ({
    relative_name: conflict.relative_name,
    source: { endpoint: `${archiveExtractFormatLabel(preview)} · ${archiveExtractSourceLabel(preview)}`, exists: true, kind: "file", size: conflict.source_bytes, mtime: null },
    target: { endpoint: joinPath(preview.target_dir, conflict.relative_name), exists: true, kind: "file", size: conflict.target_bytes, mtime: conflict.target_mtime },
  }));
}
export async function chooseArchiveExtractConflicts(preview, signal = null) {
  if (!preview.conflicts.length && !preview.type_conflicts.length) return "skip";
  return conflictChoiceModal({
    title: t("tools.archiveExtract.conflicts.title"), conflicts: conflictsFor(preview), signal,
    sourceReadLimitations: preview.issues.filter(issue => issue.content_omitted).map(issue => `${issue.path}: ${issue.reason}`),
    note: t("tools.archiveExtract.conflicts.note", {
      regularCount: preview.conflicts.length,
      typeCount: preview.type_conflicts.length,
      typeConflicts: preview.type_conflicts.join("; "),
    }),
    choices: [
      { label: t("tools.archiveExtract.conflicts.skip"), value: "skip", explanation: t("tools.archiveExtract.conflicts.skipExplain") },
      ...(preview.conflicts.length ? [{
        label: preview.replace_best_effort ? t("tools.archiveExtract.conflicts.replacePermanent") : t("tools.archiveExtract.conflicts.replace"),
        value: "overwrite",
        danger: true,
        explanation: preview.replace_best_effort ? t("tools.archiveExtract.conflicts.replacePermanentExplain") : t("tools.archiveExtract.conflicts.replaceExplain"),
      }] : []),
    ],
  });
}
/** @typedef {import("./archive-mutation-wire.js").ArchivePane} ArchivePane */
/** @typedef {import("./archive-mutation-wire.js").ArchivePaneSide} ArchivePaneSide */
/** @typedef {import("./archive-mutation-wire.js").ArchiveExtractPreparedWire} ArchiveExtractPreparedWire */

/** @param {{
 * panes: Record<ArchivePaneSide, ArchivePane>, activeSide: () => ArchivePaneSide,
 * selectedEntries: (side: ArchivePaneSide) => {name: string, is_file?: boolean, is_symlink?: boolean, safely_decoded?: boolean}[],
 * blocked: () => boolean, showDock: (message: string, options: {closable: boolean}) => void,
 * showError: (title: string, error: unknown) => void
 * }} dependencies */
export function createArchiveExtractUi({ panes, activeSide, selectedEntries, blocked, showDock, showError }) {
  let current = null;
  /** @param {ArchivePaneSide} side */
  const snapshot = side => {
    const { provider, profileId, profileRevision, sessionGeneration, path, navigationRevision, tabs } = panes[side];
    return { side, tabId: tabs?.active?.id, provider, profileId, profileRevision, sessionGeneration, path, navigationRevision };
  };
  const matches = scope => panes[scope.side].tabs?.active?.id === scope.tabId && keys.every(key => panes[scope.side][key] === scope[key]);
  /** @param {string | null | undefined} id */
  const discard = id => { if (id) void invoke("discard_archive_extract", { preparationId: id }).catch(() => {}); };
  function finish(context) {
    if (context.closed) return;
    context.closed = true;
    clearInterval(context.timer);
    context.conflictAbort?.abort();
    discard(context.requestId); discard(context.preparationId);
    cancelOwnedModal(context.token);
    if (current === context) current = null;
  }
  const valid = context => !context.closed && !context.stale && current === context && matches(context.source) && matches(context.target)
    && selectedEntries(context.source.side).length === 1 && selectedEntries(context.source.side)[0]?.name === context.name;
  function check(context) {
    if (valid(context)) return true;
    if (!context.closed && !context.stale) {
      context.stale = true; discard(context.requestId); discard(context.preparationId);
      context.preparationId = null; context.start.disabled = true;
      if (context.conflictAbort) {
        context.conflictAbort.abort();
        showDock(`<span class="pill none">${escapeHtml(t("tools.archiveExtract.stale.pill"))}</span>${escapeHtml(t("tools.archiveExtract.stale.dockBody"))}`, { closable: true });
      }
      context.status.textContent = t("tools.archiveExtract.stale.status");
      if (context.cancel.isConnected) context.cancel.focus({ preventScroll: true });
    }
    return false;
  }
  /**
   * @param {ArchivePaneSide} side
   * @param {ArchiveExtractPreparedWire | null} prepared
   */
  function open(side = activeSide(), prepared = null) {
    if (blocked()) { if (prepared) discard(prepared.preparationId); return; }
    const entries = selectedEntries(side);
    if (entries.length !== 1 || !entries[0].is_file || entries[0].is_symlink || !isEntryNameSafe(entries[0])) {
      if (prepared) discard(prepared.preparationId);
      showError(t("tools.archiveExtract.errorTitle"), new Error(t("tools.archiveExtract.selectSingleFile"))); return;
    }
    if (current) finish(current);
    const targetSide = side === "left" ? "right" : "left";
    const targetEndpoint = paneEndpoint(panes[targetSide]);
    const context = { source: snapshot(side), target: snapshot(targetSide), name: entries[0].name,
      requestId: prepared?.requestId || crypto.randomUUID(), closed: false, stale: false, busy: true, preparationId: prepared?.preparationId || null };
    current = context;
    context.token = showOwnedModal("archive-extract", token => {
      context.token = token;
      $("#modal .modal").classList.add("archive-pack-modal");
      const format = prepared ? archiveExtractFormatLabel(prepared.binding.preview)
        : /\.tar$/i.test(context.name) ? "TAR" : /\.(?:tar\.gz|tgz)$/i.test(context.name) ? "TAR.GZ" : "ZIP";
      $("#modal-title").textContent = t("tools.archiveExtract.modalTitle", { format });
      const body = $("#modal-body");
      body.innerHTML = `<div class="archive-extract-initial"><p>${escapeHtml(t("tools.archiveExtract.initialArchiveLabel"))} <code class="archive-pack-path">${escapeHtml(context.name)}</code></p><p>${escapeHtml(t("tools.archiveExtract.initialTargetHint"))}</p><code class="archive-pack-path">${escapeHtml(context.target.path || t("tools.archiveExtract.noTargetFolder"))}</code></div><p class="archive-pack-status" role="status">${escapeHtml(t("tools.archiveExtract.checkingStatus"))}</p><div class="archive-extract-result"></div>`;
      context.status = body.querySelector("[role=status]"); context.result = body.querySelector(".archive-extract-result");
      const buttons = $("#modal .modal-buttons"); buttons.replaceChildren();
      context.cancel = document.createElement("button"); context.cancel.className = "btn ghost"; context.cancel.textContent = t("tools.common.cancel");
      context.start = document.createElement("button"); context.start.className = "btn primary"; context.start.textContent = t("tools.archiveExtract.extractAction"); context.start.disabled = true;
      buttons.append(context.cancel, context.start);
      context.cancel.addEventListener("click", () => finish(context));
      context.start.addEventListener("click", async () => {
        if (context.busy || !check(context) || !context.preparationId) return;
        context.busy = true; context.start.disabled = true; context.cancel.focus({ preventScroll: true });
        context.status.textContent = t("tools.archiveExtract.queueingStatus");
        try {
          let choice = "skip";
          if (context.preview.conflicts.length || context.preview.type_conflicts.length) {
            hideModal(context.token);
            context.conflictAbort = new AbortController();
            choice = await chooseArchiveExtractConflicts(context.preview, context.conflictAbort.signal);
            context.conflictAbort = null;
            if (!check(context) || choice == null) { finish(context); return; }
          }
          const id = await invoke("confirm_archive_extract", { preparationId: context.preparationId,
            overwrite: choice === "overwrite", allowPartial: !context.preview.catalog_complete });
          // Ein erfolgreicher Queuecommit bleibt auch nach Schließen oder Navigation
          // wirksam. Die Rückmeldung behauptet deshalb keinen Abbruch der Wirkung.
          if (!context.closed) showDock(`<span class="pill copy">${escapeHtml(t("tools.archiveExtract.queued.pill"))}</span>${escapeHtml(t("tools.archiveExtract.queued.body"))}`, { closable: true });
          finish(context);
          return id;
        } catch (error) {
          if (!context.closed) {
            if (context.status.isConnected) { context.status.textContent = errText(error); context.cancel.textContent = t("tools.common.close"); }
            else { showError(t("tools.archiveExtract.errorTitle"), error); finish(context); }
          }
        } finally { context.busy = false; }
      });
      context.timer = setInterval(() => check(context), 250);
      void (async () => {
        try {
          let response = prepared;
          if (!response) {
            const request = /** @satisfies {import("./archive-mutation-wire.js").ArchiveExtractPrepareRequest} */ ({
              requestId: context.requestId, provider: context.source.provider, root: context.source.path,
              sourcePath: joinPath(context.source.path, context.name, context.source.provider),
              targetProvider: targetEndpoint.provider, targetDir: targetEndpoint.root,
              ...(targetEndpoint.provider !== "local" ? { target: targetEndpoint } : {}),
            });
            response = await invoke("prepare_archive_extract", { request });
          }
          if (!check(context)) { discard(response.preparationId); return; }
          if (response.requestId !== context.requestId) { discard(response.preparationId); throw new Error(t("tools.archiveExtract.responseMismatch")); }
          context.preparationId = response.preparationId; context.preview = response.binding.preview; context.uploadTarget = response.uploadTarget;
          body.querySelector(".archive-extract-initial")?.remove();
          context.result.innerHTML = archiveExtractPreviewHtml(context.preview, response.uploadTarget ? { targetLabel: response.uploadTarget, upload: true, notice: response.uploadNotice } : {}); bindArchivePackPages(context.result, context.preview);
          context.status.textContent = response.uploadTarget ? t("tools.archiveExtract.readyUploadStatus")
            : (context.preview.conflicts.length || context.preview.type_conflicts.length) ? t("tools.archiveExtract.readyConflictsStatus", { count: context.preview.conflicts.length + context.preview.type_conflicts.length })
              : t("tools.archiveExtract.readyCleanStatus");
          context.start.textContent = response.uploadTarget
            ? (context.preview.catalog_complete ? t("tools.archiveExtract.extractAndUpload") : t("tools.archiveExtract.extractKnownAndUpload"))
            : context.preview.catalog_complete ? t("tools.archiveExtract.extractAction") : t("tools.archiveExtract.extractKnown");
          context.start.disabled = context.preview.files + context.preview.directories === 0;
        } catch (error) {
          if (check(context)) { context.status.textContent = errText(error); context.cancel.textContent = t("tools.common.close"); }
        } finally { context.busy = false; }
      })();
      return { focusTarget: context.cancel, onEscape: () => finish(context) };
    });
  }
  return { open, openPrepared: (side, response) => open(side, response) };
}
export function confirmArchiveExtractPreview(preview, { confirm = true, overwrite = false, upload = false, targetLabel = preview.target_dir } = {}) {
  return new Promise(resolve => {
    showOwnedModal("archive-extract-review", token => {
      $("#modal .modal").classList.add("archive-pack-modal");
      $("#modal-title").textContent = confirm ? t("tools.archiveExtract.reviewConfirmTitle") : t("tools.archiveExtract.reviewInfoTitle");
      $("#modal-body").innerHTML = archiveExtractPreviewHtml(preview, { upload, targetLabel })
        + (preview.conflicts.length ? `<p>${escapeHtml(overwrite
          ? t("tools.archiveExtract.reviewConflictsReplace", { count: preview.conflicts.length })
          : t("tools.archiveExtract.reviewConflictsSkip", { count: preview.conflicts.length }))}: ${preview.conflicts.map(name => `<code>${escapeHtml(name)}</code>`).join(" · ")}</p>` : "");
      bindArchivePackPages($("#modal-body"), preview);
      const bar = $("#modal .modal-buttons"); bar.replaceChildren();
      const finish = value => { if (hideModal(token)) resolve(value); };
      const cancel = document.createElement("button"); cancel.className = "btn ghost"; cancel.textContent = confirm ? t("tools.common.cancel") : t("tools.common.close"); cancel.addEventListener("click", () => finish(false)); bar.append(cancel);
      if (confirm) {
        const ok = document.createElement("button"); ok.className = "btn primary";
        ok.textContent = !preview.catalog_complete ? t("tools.archiveExtract.extractKnown")
          : overwrite && preview.conflicts.length ? t("tools.archiveExtract.replaceAndExtract")
            : t("tools.archiveExtract.extractChangedScope");
        ok.addEventListener("click", () => finish(true)); bar.append(ok);
      }
      return { focusTarget: cancel, onEscape: () => finish(false) };
    });
  });
}

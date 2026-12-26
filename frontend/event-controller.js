import { createdDirectoryDaclReportHtml } from "./created-directory-dacl-effects.js";
import { fileDaclReportHtml } from "./file-dacl-effects.js";
import { directoryDaclReportHtml } from "./directory-dacl-effects.js";
import { directoryStreamReportHtml } from "./directory-stream-effects.js";
import { archiveExtractFailureHtml } from "./archive-extract-ui.js";
import { t, tn } from "./i18n.js";
import { invoke, listen } from "./tauri-api.js";
import { $, baseName, escapeHtml, fmtTransferBytes, errCode, sourceReadReport } from "./ui-utils.js";

/** Verdrahtet Tauri-Ereignisse mit vorhandenen UI-Aktionen. Plan- und
 * Freigabelogik bleiben vollständig außerhalb dieses Moduls. */
export function createEventController(actions) {
  function showStreamReport(payload) {
    const summary = $("#dock-summary");
    summary?.querySelectorAll(".directory-stream-report, .directory-dacl-report, .file-dacl-report, .created-directory-dacl-report")
      .forEach(report => report.remove());
    summary?.insertAdjacentHTML("beforeend",
      directoryStreamReportHtml(payload.directory_stream_report) + directoryDaclReportHtml(payload.directory_dacl_report) +
      fileDaclReportHtml(payload.file_dacl_report) + createdDirectoryDaclReportHtml(payload.created_directory_dacl_report));
  }

  async function wire() {
    await listen("operation-context", event => {
      actions.bindOperationContext(event.payload);
      actions.onOperationContext?.(event.payload);
    });
    await listen("queue-updated", event => actions.applyQueueSnapshot(event.payload));
    await listen("queue-error", event => {
      $("#queue-count").textContent = "!";
      actions.showError(t("ws.events.queueError"), event.payload);
      showStreamReport(event.payload);
    });
    await listen("settings-error", event => {
      actions.showError(t("ws.events.settingsError"), event.payload);
    });
    await listen("bidirectional-ready", event => {
      actions.showDock(`<span class="pill update">${escapeHtml(t("ws.events.bidirReadyPill"))}</span>${escapeHtml(event.payload)}`, { closable: true });
      actions.refreshQueue();
    });
    await listen("bidirectional-progress", event => actions.onProgress(event.payload));
    await listen("bidirectional-done", async event => {
      if (!actions.acceptOperationEvent(event.payload)) return;
      actions.setRunning(false);
      const context = actions.endProgress();
      $("#progress").hidden = true;
      actions.showDock(
        `<span class="pill ok">${escapeHtml(event.payload.execution_class === "best_effort" ? t("ws.events.bidirDoneBestEffortPill") : t("ws.events.bidirDonePill"))}</span>${escapeHtml(t("ws.events.bidirDoneBody", { generation: event.payload.baseline_generation }))}`,
        { closable: true },
      );
      await actions.reloadPanes(context);
      actions.refreshQueue();
    });
    await listen("bidirectional-rollback-done", async event => {
      if (!actions.acceptOperationEvent(event.payload)) return;
      const context = actions.endProgress();
      $("#progress").hidden = true;
      actions.showDock(
        `<span class="pill ok">${escapeHtml(t("ws.events.rollbackDonePill"))}</span>${escapeHtml(tn("ws.events.rollbackDoneBody", event.payload.projections_rolled_back, { count: event.payload.projections_rolled_back }))}`,
        { closable: true },
      );
      await actions.reloadPanes(context);
    });
    await listen("bidirectional-error", event => {
      if (!actions.acceptOperationEvent(event.payload)) return;
      actions.setRunning(false);
      const context = actions.endProgress();
      $("#progress").hidden = true;
      actions.showError(t("ws.events.bidirError"), event.payload);
      actions.refreshPanes(context);
      actions.refreshQueue();
    });
    await listen("sync-progress", event => {
      actions.onProgress(event.payload);
      if (actions.acceptOperationEvent(event.payload)) showStreamReport(event.payload);
    });
    await listen("sync-done", event => syncDone(event.payload));
    await listen("sync-error", event => {
      if (!actions.acceptOperationEvent(event.payload)) return;
      actions.finishRealRun();
      const context = actions.endProgress();
      $("#progress").hidden = true;
      actions.showError(t("ws.common.error"), event.payload);
      showStreamReport(event.payload);
      actions.refreshPanes(context);
      actions.refreshQuarantine();
    });
    await listen("fileop-progress", event => actions.onProgress(event.payload, true));
    await listen("fileop-done", event => fileOperationDone(event.payload));
    await listen("fileop-error", event => {
      actions.onFileOperationDone?.(event.payload, true);
      if (!actions.acceptOperationEvent(event.payload)) return;
      const context = actions.endProgress();
      $("#progress").hidden = true;
      const unclear = errCode(event.payload) === "outcome_unclear";
      if (event.payload.operationKind === "archive_extract" && event.payload.operationId
        && errCode(event.payload) !== "queue_confirmation_required") {
        void invoke("record_app_error", { context: "Archiv entpacken", code: errCode(event.payload) }).catch(() => {});
        actions.showDock(archiveExtractFailureHtml(event.payload), { closable: true });
      } else {
        actions.showError(unclear ? t("ws.common.outcomeUnclear") : t("ws.common.error"), event.payload, { foldDetails: unclear });
      }
      // Ein Fehler kann nach bereits wirksamen Teilaktionen eintreffen.
      actions.refreshPanes(context);
    });
    await listen("sync-preparation-started", event => {
      actions.startFileProgress(t("ws.events.syncPrepProgress"));
      actions.showDock(`<span class="pill copy">${escapeHtml(t("ws.events.syncPrepPill"))}</span>${escapeHtml(event.payload)}`, {});
    });
    await listen("sync-preparation-done", () => {
      actions.endProgress();
      $("#progress").hidden = true;
    });
    await listen("fileop-preparation-started", event => {
      actions.startFileProgress(t("ws.events.fileopPrepProgress"));
      actions.showDock(`<span class="pill copy">${escapeHtml(t("ws.events.fileopPrepPill"))}</span>${escapeHtml(event.payload)}`, {});
    });
    await listen("fileop-preparation-done", () => {
      actions.endProgress();
      $("#progress").hidden = true;
    });
    await listen("file-diff-started", event => {
      const limitations = event.payload?.limitations || [];
      if (event.payload?.phase === "handoff") {
        $("#btn-cancel").hidden = true;
        $("#prog-text").textContent = t("ws.events.diffHandoffProgress");
        actions.showDock(`<span class="pill copy">${escapeHtml(t("ws.events.diffHandoffPill"))}</span>${escapeHtml(t("ws.events.diffHandoffBody"))} ${limitations.map(escapeHtml).join(" ")}`, {});
        return;
      }
      actions.startFileProgress(t("ws.events.diffPrepProgress"));
      actions.showDock(`<span class="pill copy">${escapeHtml(limitations.length ? t("ws.events.diffPrepBestEffortPill") : t("ws.events.diffPrepPill"))}</span>${escapeHtml(t("ws.events.diffPrepBody"))} ${limitations.map(escapeHtml).join(" ")}`, {});
    });
    await listen("file-diff-done", event => {
      actions.endProgress();
      $("#progress").hidden = true;
      const limitations = event.payload?.limitations || [];
      actions.showDock(`<span class="pill ok">${escapeHtml(limitations.length ? t("ws.events.diffDoneBestEffortPill") : t("ws.events.diffDonePill"))}</span>${escapeHtml(t("ws.events.diffDoneBody"))} ${limitations.map(escapeHtml).join(" ")}`, { closable: true });
    });
    await listen("file-diff-error", event => {
      actions.endProgress();
      $("#progress").hidden = true;
      if (errCode(event.payload) === "interrupted") {
        actions.showDock(`<span class="pill none">${escapeHtml(t("ws.events.diffCancelledPill"))}</span>${escapeHtml(t("ws.events.diffCancelledBody"))}`, { closable: true });
      } else actions.showError(t("ws.events.diffError"), event.payload);
    });
    await listen("remote-snapshot-started", event => {
      actions.startFileProgress(t("ws.events.remoteOpenProgress"));
      const limitations = event.payload?.limitations || [];
      if (limitations.length) actions.showDock(`<span class="pill copy">${escapeHtml(t("ws.events.remoteSnapshotBestEffortPill"))}</span>${limitations.map(escapeHtml).join(" ")}`, {});
    });
    await listen("remote-snapshot-done", event => {
      actions.endProgress();
      $("#progress").hidden = true;
      const hint = event.payload.editId ? t("ws.events.remoteSaveBackHint") : t("ws.events.remoteReadOnlyHint");
      actions.showDock(`<span class="pill ok">${escapeHtml(t("ws.events.remoteOpenedPill"))}</span>${escapeHtml(event.payload.name)} · ${escapeHtml(t("ws.events.bytesCount", { bytes: event.payload.bytes }))} · ${escapeHtml(hint)} ${(event.payload.limitations || []).map(escapeHtml).join(" ")}`, { closable: true });
      actions.onRemoteOpened?.(event.payload);
    });
    await listen("remote-snapshot-error", event => {
      actions.endProgress();
      $("#progress").hidden = true;
      if (errCode(event.payload) === "interrupted") {
        actions.showDock(`<span class="pill none">${escapeHtml(t("ws.common.cancelled"))}</span>${escapeHtml(t("ws.events.remoteOpenCancelledBody"))}`, { closable: true });
      } else actions.showError(t("ws.common.openFailed"), event.payload);
    });
    await listen("directory-size-result", event => actions.onDirectorySizeResult(event.payload));
    await listen("directory-size-done", event => actions.onDirectorySizeDone(event.payload));
    await listen("directory-size-error", event => actions.onDirectorySizeError(event.payload));
    await listen("connections-updated", event => actions.onConnectionsUpdated(event.payload));
    await listen("window-close-blocked", event => {
      actions.showDock(
        `<span class="pill update">${escapeHtml(t("ws.events.windowCloseBlockedPill"))}</span>${escapeHtml(event.payload)}`,
        { closable: true },
      );
    });
    await listen("menu", event => actions.onMenu(event.payload));
  }

  async function syncDone(summary) {
    if (!actions.acceptOperationEvent(summary)) return;
    actions.finishRealRun();
    const context = actions.endProgress(summary);
    const removed = summary.files_deleted || 0;
    const removalText = removed > 0
      ? (summary.quarantine != null
        ? t("ws.events.syncRemovedQuarantined", { count: removed })
        : t("ws.events.syncRemovedPermanent", { count: removed }))
      : t("ws.events.syncRemovedNone");
    let message;
    if (summary.dry_run) {
      message = `<span class="pill none">${escapeHtml(t("ws.events.syncDryRunPill"))}</span>${actions.metadataReportHtml(summary.metadata_report)}${escapeHtml(t("ws.events.syncDryRunBody", { copied: summary.files_copied, metadata: summary.metadata_updated, deleted: summary.files_deleted }))}`;
    } else if (summary.cancelled) {
      const execution = summary.local_execution;
      const bestEffort = summary.execution_class === "best_effort" || execution && (execution.new_file_commit === "best_effort" || !execution.file_flush || !execution.directory_flush);
      message = `<span class="pill none">${escapeHtml(bestEffort ? t("ws.events.syncCancelledBestEffortPill") : t("ws.common.cancelled"))}</span>${actions.metadataReportHtml(summary.metadata_report)}${escapeHtml(t("ws.events.syncCancelledBody", { copied: summary.files_copied, metadata: summary.metadata_updated, removed: removalText }))}`;
    } else {
      const execution = summary.local_execution;
      const bestEffort = summary.execution_class === "best_effort" || execution && (execution.new_file_commit === "best_effort" || !execution.file_flush || !execution.directory_flush);
      const pillLabel = bestEffort
        ? t("ws.events.syncDoneBestEffortPill")
        : execution ? t("ws.events.syncDoneGuardedPill") : t("ws.events.syncDonePill");
      message = `<span class="pill ok">${escapeHtml(pillLabel)}</span>${actions.metadataReportHtml(summary.metadata_report)}${escapeHtml(t("ws.events.syncDoneBody", { copied: summary.files_copied, metadata: summary.metadata_updated, removed: removalText, bytes: fmtTransferBytes(summary.bytes_copied) }))}`;
    }
    if (!summary.dry_run && summary.quarantine) {
      const run = baseName(summary.quarantine);
      message += ` · ${escapeHtml(t("ws.events.syncPreviousVersionsSaved"))} <button type="button" class="dock-action" data-saved-run="${escapeHtml(run)}">${escapeHtml(t("ws.events.syncRestoreAction"))}</button>`;
    }
    if (summary.irreversible_replacements) {
      message += ` · ${escapeHtml(t("ws.events.syncIrreversibleReplacements", { count: summary.irreversible_replacements }))}`;
    }
    if (Array.isArray(summary.temp_recovery_paths) && summary.temp_recovery_paths.length) {
      message += `<div class="quarantine-meta queue-attention">${escapeHtml(t("ws.events.syncTempRecoveryPrefix"))} ${summary.temp_recovery_paths.map(path => `<code>${escapeHtml(path)}</code>`).join(" · ")}</div>`;
    }
    message += directoryStreamReportHtml(summary.directory_stream_report);
    message += directoryDaclReportHtml(summary.directory_dacl_report) + fileDaclReportHtml(summary.file_dacl_report) + createdDirectoryDaclReportHtml(summary.created_directory_dacl_report);
    actions.showDock(message, { keepList: true });
    $("#progress").hidden = true;
    if (!summary.dry_run) actions.reloadTargetPane(context);
    await actions.refreshQuarantine();
  }

  function fileOperationDone(summary) {
    actions.onFileOperationDone?.(summary);
    if (!actions.acceptOperationEvent(summary)) return;
    const context = actions.endProgress(summary);
    const resumable = ["resumable_copy", "resumable_webdav_copy", "resumable_ftps_copy", "resumable_sftp_copy"].includes(summary.operationKind);
    if (resumable && summary.cancelled) {
      actions.showDock(
        `<span class="pill none">${escapeHtml(t("ws.events.copyPausedPill"))}</span> ${escapeHtml(t("ws.events.copyPausedBytes", { bytes: fmtTransferBytes(summary.bytes) }))} <button type="button" class="btn small" data-dock-action="open-queue" data-operation-id="${escapeHtml(summary.operationId)}">${escapeHtml(t("ws.events.showResumableCopy"))}</button>`,
        { closable: true },
      );
      actions.refreshPanes(context);
      return;
    }
    const countsFiles = summary.source_tree || resumable || summary.operationKind === "archive_extract";
    const parts = [
      countsFiles
        ? tn("ws.events.filesTransferred", summary.files, { count: summary.files })
        : t("ws.events.itemsTransferred", { count: summary.files }),
    ];
    if (summary.operationKind === "resumable_copy") parts.push(t("ws.events.resumableCopyNote"));
    if (summary.operationKind === "resumable_webdav_copy") parts.push(t("ws.events.resumableWebdavNote"));
    if (summary.operationKind === "resumable_ftps_copy") parts.push(t("ws.events.resumableFtpsNote"));
    if (summary.operationKind === "resumable_sftp_copy") parts.push(t("ws.events.resumableSftpNote"));
    if (summary.skipped) parts.push(t("ws.events.skippedCount", { count: summary.skipped }));
    if (summary.symlinks_skipped) parts.push(tn("ws.events.symlinksSkipped", summary.symlinks_skipped, { count: summary.symlinks_skipped }));
    if (summary.incomplete_resource_forks > 0) parts.push(tn("ws.events.incompleteResourceForks", summary.incomplete_resource_forks, { count: summary.incomplete_resource_forks }));
    const sourceReport = sourceReadReport(summary.source_read_limitations, summary.source_tree);
    const targetNotes = [...new Set(summary.target_write_limitations || [])];
    if (targetNotes.length) parts.push(tn("ws.events.targetNotesCount", targetNotes.length, { count: targetNotes.length }));
    if (summary.source_removal_best_effort) {
      parts.push(t("ws.events.sourceRemovalBestEffort"));
    }
    if (summary.target_copy_new_best_effort) {
      parts.push(t("ws.events.targetCopyNewBestEffort"));
    }
    if (summary.target_replace_best_effort) {
      parts.push(t("ws.events.targetReplaceBestEffort"));
    }
    const backups = Array.isArray(summary.retained_backup_paths) ? summary.retained_backup_paths : [];
    if (backups.length) parts.push(summary.cancelled ? t("ws.events.backupRetained") : t("ws.events.transferDoneBackupRetained"));
    const retainedSources = Array.isArray(summary.retained_source_paths) ? summary.retained_source_paths : [];
    const incomplete = summary.incomplete_resource_forks > 0 || retainedSources.length > 0;
    const label = summary.cancelled ? t("ws.common.cancelled") : incomplete ? t("ws.events.withOmissions") : t("ws.events.done");
    const pill = summary.cancelled ? "none" : incomplete || backups.length ? "update" : "ok";
    const recoveryPaths = Array.isArray(summary.temp_recovery_paths)
      ? summary.temp_recovery_paths
      : [];
    const remainderPaths = recoveryPaths.filter(path => !backups.includes(path));
    const backupNotice = backups.length ? `<div class="quarantine-meta queue-attention">${escapeHtml(t("ws.events.backupRetainedPrefix"))} ${backups.map(path => `<code>${escapeHtml(path)}</code>`).join(" · ")}</div>` : "";
    const sourceNotice = retainedSources.length ? `<div class="quarantine-meta queue-attention">${escapeHtml(tn("ws.events.moveIncompletePrefix", retainedSources.length, { count: retainedSources.length }))} ${retainedSources.slice(0, 5).map(path => `<code>${escapeHtml(path)}</code>`).join(" · ")}${retainedSources.length > 5 ? ` · ${escapeHtml(t("ws.events.moreItems", { count: retainedSources.length - 5 }))}` : ""}</div>` : "";
    const targetNotice = targetNotes.length ? `<details class="operation-error-details"><summary>${escapeHtml(t("ws.events.showTargetNotes"))}</summary><textarea class="listing-omissions-text operation-error-body" aria-label="${escapeHtml(t("ws.events.targetNotesAria"))}" readonly>${escapeHtml(targetNotes.join("\n"))}</textarea></details>` : "";
    const recovery = remainderPaths.length
      ? `<div class="quarantine-meta queue-attention">${escapeHtml(t("ws.events.tempRecoveryPrefix"))} ${remainderPaths
        .map(path => `<code>${escapeHtml(path)}</code>`)
        .join(" · ")}</div>`
      : "";
    const escapedParts = parts.map(escapeHtml);
    if (sourceReport.summary) escapedParts.splice(escapedParts.length - (targetNotes.length ? 1 : 0) - (summary.source_removal_best_effort ? 1 : 0) - (summary.target_copy_new_best_effort ? 1 : 0) - (summary.target_replace_best_effort ? 1 : 0) - (backups.length ? 1 : 0), 0, sourceReport.summary);
    actions.showDock(
      `<span class="pill ${pill}">${escapeHtml(label)}</span>${escapedParts.join(" · ")} · ${escapeHtml(fmtTransferBytes(summary.bytes))}${sourceNotice}${backupNotice}${recovery}${sourceReport.details}${targetNotice}`,
      { closable: true, keepTransfer: true },
    );
    actions.refreshPanes(context);
  }

  return { wire };
}

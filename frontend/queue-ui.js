import { archiveExtractFormatLabel, confirmArchiveExtractPreview } from "./archive-extract-ui.js";
import { confirmArchivePackPreview, bindArchivePackPages, archiveIssuesHtml } from "./archive-pack-ui.js";
import { t } from "./i18n.js";
import {
  choiceModal,
  confirmModal,
  hideModal,
  showOwnedModal,
} from "./modal.js";
import { invoke } from "./tauri-api.js";
import { confirmContentSync } from "./content-sync-ui.js";
import { confirmLocalSync } from "./local-sync-ui.js";
import { $, errCode, escapeHtml } from "./ui-utils.js";

import { archiveOperation, endpointLabel, operationLabel, queueStatus, renderQueuePopover, resumableProtocol } from "./queue-view.js";

/** @typedef {import("./queue-snapshot-wire.js").QueueSnapshotWire} QueueSnapshot */
/** @typedef {QueueSnapshot["entries"][number]} QueueEntry */

export { operationLabel };

/** Verwaltet ausschließlich Darstellung und Bedienung des persistenten Queue-
 * Journals. Ausführung, Driftprüfung und Freigaben bleiben vollständig im Backend. */
export function createQueueUi({
  queueErrorActive = () => false,
  realRunActive,
  recoverBidirectional,
  showDock,
  showError,
  startFileProgress,
  startSyncProgress,
  resumeGeneratedUpload,
  showGeneratedSource,
  closeCleanedGeneratedSources,
}) {
  /** @type {Omit<QueueSnapshot, "version">} */
  let snapshot = { revision: 0, paused: false, stop_on_error: false, entries: [] };
  let activeOperationId = null;

  function isClosedRemoteEdit(entry) {
    return entry.state === "Cancelled"
      && entry.generated_source?.kind === "remote_edit"
      && ["remote_edit_closed", "recovery_acknowledged"].includes(entry.progress?.phase);
  }

  function openCount(current = snapshot) {
    return current.entries.filter(entry => {
      const closedRemoteEdit = isClosedRemoteEdit(entry);
      const acknowledged = entry.progress?.phase === "recovery_acknowledged";
      return !["Completed", "Cancelled"].includes(entry.state)
        || entry.bidirectional_completion_recovery || entry.recovery_available
        || (!acknowledged && Boolean(entry.temp_recovery_paths?.length))
        || (!acknowledged && Boolean(entry.retained_backup_paths?.length))
        || entry.file_incomplete || entry.generated_source_recovery
        || (entry.state === "Cancelled" && Boolean(entry.generated_source) && !closedRemoteEdit)
        || entry.directory_dacl_recovery || entry.file_dacl_recovery || entry.created_directory_dacl_recovery
        || (entry.error_code === "outcome_unclear" && !acknowledged);
    }).length;
  }

  /** @param {QueueSnapshot} next */
  function applySnapshot(next) {
    const currentRevision = Number.isSafeInteger(snapshot.revision) ? snapshot.revision : 0;
    const nextRevision = Number.isSafeInteger(next?.revision) ? next.revision : 0;
    if (nextRevision < currentRevision) {
      // Command-Antworten und Events laufen über getrennte IPC-Wege. Ein bereits
      // sichtbarer terminaler Eventstand darf nie durch die ältere Startantwort
      // desselben Workers zurückgesetzt werden.
      return false;
    }
    if (closeCleanedGeneratedSources) {
      const remaining = new Set(next.entries.map(entry => entry.operation_id));
      const cleaned = new Set(snapshot.entries.filter(entry => (
        entry.generated_source || entry.operation.type === "ArchiveUpload"
      ) && !remaining.has(entry.operation_id)).map(entry => entry.operation_id));
      closeCleanedGeneratedSources(cleaned);
    }
    snapshot = next;
    const count = openCount(next);
    // Ein beim Start gefundenes beschädigtes Journal ist ein eigener Befund. Ein
    // späterer normaler Queue-Snapshot darf sein sichtbares Fehlerzeichen nicht
    // wieder durch eine Eintragszahl ersetzen.
    $("#queue-count").textContent = queueErrorActive() ? "!" : String(count);
    $("#btn-queue").title = queueStatus(next, count) || t("syncui.queue.noOpenTransfers");

    const active = next.entries.find(entry => entry.state === "Running"
      || entry.state === "Validating"
        && !["generated_cleanup", "resumable_discard"].includes(entry.progress?.phase)
        && ["ArchivePack", "ArchiveExtract", "ArchiveUpload", "ResumableCopy"].includes(entry.operation.type));
    const activeRun = active ? `${active.operation_id}/${active.attempts || 0}/${active.operation.type}` : null;
    if (active && activeRun !== activeOperationId && !realRunActive()) {
      activeOperationId = activeRun;
      const context = { operationId: active.operation_id, attempt: active.attempts || 0 };
      // Alle einseitigen Sync-Provider verwenden dieselbe Plan-/Fortschrittsanzeige.
      // SMB fehlte früher in dieser Matrix und erschien dadurch fälschlich als Move.
      if (["Sync", "LocalSync", "SftpSync", "FtpsSync", "WebDavSync", "SmbSync", "ProviderSync", "ContentSync"].includes(active.operation.type)) {
        startSyncProgress(active.operation.expected_plan, { ...context, localExecution: active.operation.execution_hint, bestEffort: active.operation.type === "ContentSync", simulated: active.operation.type === "Sync" && !active.operation.sandbox });
      } else if (["Bidirectional", "BidirectionalForward"].includes(active.operation.type)) {
        // Der bidirektionale Eintrag besitzt zwei Teilpläne statt eines
        // `expected_plan`. Bis zum ersten Progress-Event zeigen wir deshalb einen
        // neutralen Starttext und niemals fälschlich „Verschieben“.
        startFileProgress(active.operation.type === "BidirectionalForward" ? t("syncui.queue.progress.bidiForward") : t("syncui.queue.progress.bidi"), context);
      } else {
        if (active.operation.type === "ArchiveUpload") {
          const generation = active.operation.generation;
          const format = archiveExtractFormatLabel(generation.expected?.preview);
          startFileProgress(generation.kind === "pack" ? t("syncui.queue.progress.packBeforeUpload") : t("syncui.queue.progress.extractBeforeUpload", { format }), context);
        } else if (active.operation.type === "ArchiveExtract") {
          const format = archiveExtractFormatLabel(active.operation.expected?.preview);
          startFileProgress(active.state === "Validating" ? t("syncui.queue.progress.validateExtract", { format }) : t("syncui.queue.progress.extract", { format }), context);
        } else if (active.operation.type === "ArchivePack") {
          startFileProgress(active.state === "Validating" ? t("syncui.queue.progress.validatePack") : t("syncui.queue.progress.pack"), context);
        } else if (active.operation.type === "ResumableCopy") {
          const protocol = resumableProtocol(active.operation.plan);
          startFileProgress(protocol ? t("syncui.queue.progress.resumableDownload", { protocol }) : t("syncui.queue.progress.resumableCopy"), { ...context, pausable: true });
        } else if (active.operation.type === "ProviderDelete") {
          // `RemoteDeleteMode` serialisiert snake_case ("quarantine"/"permanent").
          startFileProgress(active.operation.mode === "quarantine"
            ? t("syncui.queue.progress.deleteQuarantine")
            : t("syncui.queue.progress.deletePermanent"), context);
        } else {
          startFileProgress(active.operation.kind === "Copy"
            ? active.operation.source?.provider === "Sftp" ? t("syncui.queue.progress.sftpDownload") : t("syncui.queue.progress.copy")
            : t("syncui.queue.progress.move"), context);
        }
      }
    } else if (!active && activeOperationId) {
      activeOperationId = null;
    }
    if (!$("#queue-popover").hidden) renderPopover();
  }

  function settleGeneratedSource(operationId) {
    const entry = snapshot.entries.find(entry => entry.operation_id === operationId);
    // Der terminale Datei-Event folgt dem Snapshot nach dem Cleanup. Ein früher
    // Journalabruf kann bereits Completed zeigen, während die Bereinigung läuft.
    if (entry?.generated_source && entry.state === "Completed" && entry.generated_source_recovery === false) {
      closeCleanedGeneratedSources?.(new Set([operationId]));
    }
  }

  async function refresh() {
    try {
      applySnapshot(await invoke("list_operation_queue"));
    } catch (error) {
      $("#queue-count").textContent = "!";
      throw error;
    }
  }

  async function action(request) {
    try {
      applySnapshot(await request());
      return true;
    } catch (error) {
      showError(t("syncui.queue.errorTitle"), error);
      return false;
    }
  }

  const ROW_DETAIL_FOCUS_SELECTORS = [
    ".queue-route > summary",
    ".operation-error-details > summary",
    ".operation-error-body",
    '[data-queue-detail="cycle-names"] > summary',
    '[data-queue-detail="cycle-paths"] > summary',
    "textarea",
  ];

  function capturePopoverFocus() {
    const focused = document.activeElement;
    const row = focused?.closest?.("[data-queue-id]");
    if (!row || !$("#queue-popover").contains(focused)) return null;
    const rows = [...$("#queue-popover").querySelectorAll("[data-queue-id]")];
    const actionName = focused.dataset.queueAction || null;
    const detailSelector = actionName
      ? null
      : ROW_DETAIL_FOCUS_SELECTORS.find(selector => focused.matches?.(selector)) || null;
    return {
      operationId: row.dataset.queueId,
      action: actionName,
      detailSelector,
      rowIndex: rows.indexOf(row),
    };
  }

  function restorePopoverFocus(previous) {
    if (!previous || $("#queue-popover").hidden) return;
    const rows = [...$("#queue-popover").querySelectorAll("[data-queue-id]")];
    const sameOperation = rows.find(row => row.dataset.queueId === previous.operationId);
    if (!previous.action) {
      // Fokus auf Aufklapp- oder Detailbereichen darf bei einem Queue-Update
      // niemals auf eine Aktionsschaltfläche wie „Erneut versuchen“ springen.
      const detailTarget = previous.detailSelector && sameOperation
        ? sameOperation.querySelector(previous.detailSelector)
        : null;
      if (detailTarget && detailTarget.getClientRects().length) {
        detailTarget.focus();
      } else {
        $("#queue-popover-close").focus();
      }
      return;
    }
    // Nach „Entfernen“ existiert die alte ID nicht mehr. Dann bleibt der Fokus
    // an derselben Listenposition oder wandert auf den letzten verbliebenen
    // Eintrag, statt unbemerkt auf den Dokumentanfang zurückzufallen.
    const fallbackIndex = Math.min(Math.max(previous.rowIndex, 0), rows.length - 1);
    const targetRow = sameOperation || rows[fallbackIndex];
    const buttons = targetRow
      ? [...targetRow.querySelectorAll("[data-queue-action]")]
      : [];
    // Nach „Schließen“ darf ein weiteres Enter weder einen Auftrag neu
    // starten noch die manuelle Prüfung einer anderen Meldung bestätigen.
    const target = buttons.find(button => button.dataset.queueAction === previous.action && button.getClientRects().length)
      || (previous.action === "dismiss" ? $("#queue-popover-close") : null)
      || buttons.find(button => button.getClientRects().length)
      || $("#queue-popover-close");
    target.focus();
  }

  function renderPopover() {
    const previousFocus = capturePopoverFocus();
    renderQueuePopover(snapshot, openCount(), {
      canResumeGeneratedUpload: Boolean(resumeGeneratedUpload),
      canShowGeneratedSource: Boolean(showGeneratedSource),
    });
    restorePopoverFocus(previousFocus);
  }

  function close({ restoreFocus = true } = {}) {
    pendingDismissAll = null;
    $("#queue-popover").hidden = true;
    $("#btn-queue").setAttribute("aria-expanded", "false");
    if (restoreFocus) $("#btn-queue").focus();
  }

  async function open(operationId = null) {
    operationId = typeof operationId === "string" ? operationId : null;
    if (!$("#queue-popover").hidden && !operationId) {
      close();
      return;
    }
    try {
      await refresh();
    } catch (error) {
      return showError(t("syncui.queue.errorTitle"), error);
    }
    renderPopover();
    $("#queue-popover").hidden = false;
    $("#btn-queue").setAttribute("aria-expanded", "true");
    const row = operationId ? [...$("#queue-popover").querySelectorAll("[data-queue-id]")]
      .find(candidate => candidate.dataset.queueId === operationId) : null;
    if (row) {
      const group = row.closest("details");
      if (group) group.open = true;
      row.scrollIntoView({ block: "nearest" });
    }
    (row?.querySelector("button") || $("#queue-popover-close")).focus({ preventScroll: true });
  }

  /** @param {Event} event */
  async function handleRowAction(event) {
    if (!(event.target instanceof Element)) return;
    const button = event.target.closest("[data-queue-action]");
    const row = event.target.closest("[data-queue-id]");
    if (!(button instanceof HTMLElement) || !(row instanceof HTMLElement)) return;
    const operationId = row.dataset.queueId;
    if (!operationId) return;
    const entry = snapshot.entries.find(candidate => candidate.operation_id === operationId);
    if (!entry) return;
    const selectedAction = button.dataset.queueAction;
    const selectedFocus = {
      operationId,
      action: selectedAction || null,
      rowIndex: [...$("#queue-popover").querySelectorAll("[data-queue-id]")].indexOf(row),
    };
    let succeeded = false;
    if (selectedAction === "generated-hints") {
      await new Promise(resolve => showOwnedModal("generated-source-hints", token => {
        $("#modal .modal").classList.add("archive-pack-modal");
        $("#modal-title").textContent = t("syncui.queue.archiveHintsTitle");
        const body = $("#modal-body"); body.innerHTML = `<p>${escapeHtml(entry.generated_source.label)}</p>` + archiveIssuesHtml(t("syncui.queue.archiveHintsRegion"));
        bindArchivePackPages(body, entry.generated_source);
        const buttons = $("#modal .modal-buttons"); buttons.replaceChildren();
        const close = document.createElement("button"); close.className = "btn ghost"; close.textContent = t("syncui.common.close");
        const finish = () => { if (hideModal(token)) resolve(); }; close.addEventListener("click", finish); buttons.append(close);
        return { focusTarget: close, onEscape: finish };
      }));
      await restoreAfterQueueModal(selectedFocus); return;
    }
    if (selectedAction === "generated-show") {
      try {
        const path = await invoke("generated_source_path", { operationId });
        const current = snapshot.entries.find(candidate => candidate.operation_id === operationId);
        if (current && (current.state !== "Completed" || current.generated_source_recovery)) {
          await showGeneratedSource(operationId, path);
        }
      }
      catch (error) { showError(t("syncui.queue.stagingErrorTitle"), error); }
      return;
    }
    if (selectedAction === "generated-conflicts") {
      await resumeGeneratedUpload(entry);
      await refresh(); await restoreAfterQueueModal(selectedFocus); return;
    }
    if (selectedAction === "extract-ack") {
      const parent = entry.operation.type === "ArchiveUpload";
      const confirmed = await confirmModal(
        parent ? t("syncui.queue.ackArchiveStagingTitle") : t("syncui.queue.ackExtractReportTitle"),
        parent ? t("syncui.queue.ackArchiveStagingBody") : t("syncui.queue.ackExtractReportBody"),
      );
      if (confirmed) await action(() => invoke("acknowledge_archive_extract_outcome", { operationId, effectsReviewed: true }));
      await restoreAfterQueueModal(selectedFocus); return;
    }
    if (selectedAction === "extract-preview") {
      const binding = entry.attention?.type === "ArchiveExtractChanged" ? entry.attention.current : archiveOperation(entry).expected;
      await confirmArchiveExtractPreview(binding.preview, { confirm: false, overwrite: archiveOperation(entry).request.options.overwrite, ...(entry.operation.type === "ArchiveUpload" ? { upload: true, targetLabel: endpointLabel(entry.operation.target, true) } : {}) });
      await restoreAfterQueueModal(selectedFocus); return;
    }
    if (selectedAction === "archive-preview") {
      const binding = entry.attention?.type === "ArchivePackChanged" ? entry.attention.current : archiveOperation(entry).expected;
      await confirmArchivePackPreview(binding.preview, { confirm: false, ...(entry.operation.type === "ArchiveUpload" ? { upload: true, targetLabel: endpointLabel(entry.operation.target, true) } : {}) });
      await restoreAfterQueueModal(selectedFocus); return;
    }
    if (selectedAction === "up" || selectedAction === "down") {
      succeeded = await action(() => invoke("move_queue_entry", {
        operationId,
        delta: selectedAction === "up" ? -1 : 1,
      }));
    } else if (selectedAction === "remove") {
      succeeded = await action(() => invoke("remove_queue_entry", { operationId }));
    } else if (selectedAction === "dismiss") {
      succeeded = await dismissFailures([operationId]);
    } else if (selectedAction === "retry") {
      succeeded = await action(() => invoke("retry_queue_entry", { operationId }));
    } else if (selectedAction === "discard-partial") {
      const choice = await choiceModal(t("syncui.queue.discardPartialTitle"),
        `<p>${escapeHtml(t("syncui.queue.discardPartialBody"))}</p>`,
        [{ label: t("syncui.common.cancel"), value: false }, { label: t("syncui.queue.btnDeletePartial"), value: true, cls: "danger" }]);
      if (choice) await action(() => invoke("discard_resumable_copy", { operationId }));
      await restoreAfterQueueModal(selectedFocus);
      return;
    } else if (selectedAction === "replan-discard") {
      succeeded = await action(() => invoke("discard_replan_required_queue_entry", { operationId }));
    } else if (selectedAction === "remote-edit-close") {
      succeeded = await action(() => invoke("close_failed_remote_edit_queue_entry", { operationId }));
    } else if (selectedAction === "created-dacl-recovery") {
      const confirmed = await confirmModal(t("syncui.queue.createdDaclRecoveryTitle"), t("syncui.queue.createdDaclRecoveryBody"));
      if (confirmed) await action(() => invoke("acknowledge_created_directory_dacl_outcome", { operationId, possibleEffectReviewed: true }));
      await restoreAfterQueueModal(selectedFocus); return;
    } else if (selectedAction === "file-dacl-recovery") {
      const confirmed = await confirmModal(t("syncui.queue.fileDaclRecoveryTitle"), t("syncui.queue.fileDaclRecoveryBody"));
      if (confirmed) await action(() => invoke("acknowledge_file_dacl_outcome", { operationId, possibleEffectReviewed: true }));
      await restoreAfterQueueModal(selectedFocus); return;
    } else if (selectedAction === "dacl-recovery") {
      const confirmed = await confirmModal(t("syncui.queue.dirDaclRecoveryTitle"), t("syncui.queue.dirDaclRecoveryBody"));
      if (confirmed) await action(() => invoke("acknowledge_directory_dacl_outcome", { operationId, possibleEffectReviewed: true }));
      await restoreAfterQueueModal(selectedFocus);
      return;
    } else if (selectedAction === "unclear-ack") {
      await acknowledgeUnclearOutcome(entry, selectedFocus);
      return;
    } else if (selectedAction === "legacy-ack") {
      const possibleEffectReviewed = entry.state === "Interrupted";
      if (possibleEffectReviewed) {
        const confirmed = await confirmModal(
          t("syncui.queue.legacyWebdavTitle"),
          t("syncui.queue.legacyWebdavBody"),
        );
        if (!confirmed) return;
      }
      succeeded = await action(() => invoke("acknowledge_legacy_webdav_delete", {
        operationId,
        possibleEffectReviewed,
      }));
    } else if (selectedAction === "recovery") {
      close({ restoreFocus: false });
      if (entry.operation.type === "BidirectionalForward") {
        try { await recoverBidirectional(entry); } finally { await restoreAfterQueueModal(selectedFocus); }
      } else await recoverBidirectional(entry);
      return;
    } else if (selectedAction === "approve") {
      succeeded = await approveEntry(entry, selectedFocus);
    } else if (selectedAction === "discard") {
      await discardEntry(entry, selectedFocus);
      return;
    }
    if (succeeded) renderPopover();
  }

  async function restoreAfterQueueModal(selectedFocus) {
    if ($("#queue-popover").hidden) await open();
    else renderPopover();
    restorePopoverFocus(selectedFocus);
  }

  /** @param {QueueEntry} entry */
  async function acknowledgeUnclearOutcome(entry, selectedFocus) {
    const body = entry.operation.type === "RenameCycleRecovery"
      ? `${t("syncui.queue.unclearBody")} ${t("syncui.queue.unclearCycleSuffix")}`
      : t("syncui.queue.unclearBody");
    const confirmed = await confirmModal(t("syncui.queue.unclearTitle"), body);
    if (confirmed) {
      const succeeded = await action(() => invoke("acknowledge_unclear_queue_outcome", {
        operationId: entry.operation_id,
        possibleEffectReviewed: true,
      }));
      if (succeeded) {
        showDock(`<span class="pill none">${escapeHtml(t("syncui.queue.unclearAckPill"))}</span>${escapeHtml(t("syncui.queue.unclearAckDetail"))}`, { closable: true });
      }
    }
    await restoreAfterQueueModal(selectedFocus);
  }

  /** @param {QueueEntry} entry */
  async function discardEntry(entry, selectedFocus) {
    const earlierAttemptWarning = entry.operation.type === "BidirectionalForward"
      ? t("syncui.queue.discardForwardWarning")
      : entry.attempts > 1
        ? t("syncui.queue.discardRetryWarning")
        : t("syncui.queue.discardFreshNote");
    const schedulerMessage = snapshot.paused
      ? t("syncui.queue.schedulerPaused")
      : t("syncui.queue.schedulerContinue");
    const confirmed = await confirmModal(
      t("syncui.queue.discardTitle"),
      `${t("syncui.queue.discardLead")} ${earlierAttemptWarning} ${schedulerMessage}`,
    );
    if (confirmed) {
      const succeeded = await action(() => invoke("discard_queue_confirmation", {
        operationId: entry.operation_id,
      }));
      if (succeeded) {
        const dockState = snapshot.paused
          ? t("syncui.queue.schedulerPaused")
          : t("syncui.queue.schedulerContinueShort");
        showDock(`<span class="pill none">${escapeHtml(t("syncui.queue.discardedPill"))}</span>${escapeHtml(t("syncui.queue.discardedDetail", { state: dockState }))}`, { closable: true });
      }
    }
    await restoreAfterQueueModal(selectedFocus);
  }

  /** @param {QueueEntry} entry */
  async function approveEntry(entry, selectedFocus) {
    const attention = structuredClone(entry.attention);
    if (!attention) {
      showError(t("syncui.queue.errorTitle"), { code: "plan_drift", message: t("syncui.queue.missingAttentionError") });
      return false;
    }
    if (entry.operation.type === "BidirectionalForward" && attention?.type === "RemoteRun") {
      try { return await recoverBidirectional(entry); }
      finally { await restoreAfterQueueModal(selectedFocus); }
    }
    if (entry.operation.type === "ContentSync" && attention?.type === "RemoteRun") {
      try {
        const preview = await invoke("content_sync_queue_preview", { operationId: entry.operation_id });
        const confirmation = await confirmContentSync(preview);
        if (!confirmation) return false;
        return await action(() => invoke("approve_content_sync_queue_entry", {
          operationId: entry.operation_id,
          preparationDigest: preview.digest,
          effectsConfirmed: confirmation.effectsConfirmed,
          removalPhrase: confirmation.removalPhrase,
        }));
      } catch (error) { showError(t("syncui.common.fileSync"), error); return false; }
      finally { await restoreAfterQueueModal(selectedFocus); }
    }
    if (entry.operation.type === "LocalSync" && attention?.type === "RemoteRun") {
      try {
        const preview = await invoke("local_sync_queue_preview", { operationId: entry.operation_id });
        if (!await confirmLocalSync(preview)) return false;
        return await action(() => invoke("approve_local_sync_queue_entry", {
          operationId: entry.operation_id, preparationDigest: preview.plan_digest,
          replacementsConfirmed: true,
        }));
      } catch (error) {
        showError(t("syncui.localSync.errorTitle"), error);
        return false;
      } finally {
        // Ein Klick im getrennten Wirkungsdialog schließt das Popover als
        // Außenklick. Der Rückweg gehört weiterhin zum gewählten Queueeintrag.
        await restoreAfterQueueModal(selectedFocus);
      }
    }
    if (attention?.type === "RemoteRun") {
      const confirmed = await confirmModal(t("syncui.common.runSyncTitle"),
        `<p>${escapeHtml(operationLabel(entry))}</p><p>${escapeHtml(attention.reason || entry.error || t("syncui.queue.runFreshSyncFallback"))}</p>`);
      if (!confirmed) {
        await restoreAfterQueueModal(selectedFocus);
        return false;
      }
      const succeeded = await action(() => approveRemoteQueueEntry(entry.operation.type, {
        operationId: entry.operation_id, effectsConfirmed: true,
      }));
      await restoreAfterQueueModal(selectedFocus);
      return succeeded;
    }
    if (attention?.type === "ArchiveExtractChanged") {
      if (!attention.current.preview.catalog_complete && !archiveOperation(entry).request.options.allow_partial) {
        showError(t("syncui.queue.extractErrorTitle"), new Error(t("syncui.queue.extractIncompleteError")));
        await restoreAfterQueueModal(selectedFocus); return false;
      }
      const confirmed = await confirmArchiveExtractPreview(attention.current.preview, { overwrite: archiveOperation(entry).request.options.overwrite, ...(entry.operation.type === "ArchiveUpload" ? { upload: true, targetLabel: endpointLabel(entry.operation.target, true) } : {}) });
      if (!confirmed) { await restoreAfterQueueModal(selectedFocus); return false; }
      const succeeded = await action(() => invoke("approve_queue_entry", { operationId: entry.operation_id, expectedAttention: attention, effectsConfirmed: true }));
      await restoreAfterQueueModal(selectedFocus); return succeeded;
    }
    if (attention?.type === "ArchivePackChanged") {
      const confirmed = await confirmArchivePackPreview(attention.current.preview, entry.operation.type === "ArchiveUpload" ? { upload: true, targetLabel: endpointLabel(entry.operation.target, true) } : {});
      if (!confirmed) { await restoreAfterQueueModal(selectedFocus); return false; }
      const succeeded = await action(() => invoke("approve_queue_entry", { operationId: entry.operation_id,
        expectedAttention: attention, effectsConfirmed: true }));
      await restoreAfterQueueModal(selectedFocus); return succeeded;
    }
    let description = entry.error || t("syncui.queue.operationChangedFallback");
    if (attention?.type === "PlanChanged") {
      const plan = attention.current_plan;
      description += ` ${t("syncui.queue.attentionPlanChanged", { copy: plan.copy_count, update: plan.update_count, del: plan.delete_count })}`;
    } else if (attention?.type === "ConflictsChanged") {
      description += ` ${t("syncui.queue.attentionConflictsChanged", { count: attention.current_conflicts.length, list: attention.current_conflicts.join(", ") })}`;
    } else if (attention?.type === "SourceTreeChanged") {
      const tree = attention.current_tree;
      description += tree
        ? ` ${t("syncui.queue.attentionSourceTreeChanged", { files: tree.files, dirs: tree.directories, bytes: tree.bytes, omitted: tree.omitted.length, list: tree.omitted.map(item => `${item.path}: ${item.reason}`).join("; ") })}`
        : ` ${t("syncui.queue.attentionSourceDirect")}`;
    } else if (attention?.type === "BidirectionalPlanChanged") {
      description += ` ${t("syncui.queue.attentionBidiPlanChanged")}`;
    }
    const title = attention?.type === "SourceTreeChanged" ? t("syncui.queue.confirmSourceTreeTitle")
      : ["LocalFileCommit", "BestEffortCommitDowngrade"].includes(attention?.type) ? t("syncui.queue.confirmBestEffortTitle")
      : t("syncui.queue.confirmEffectsTitle");
    const selectedSources = entry.operation.items?.length
      ? `\n${t("syncui.queue.selectedSourcesHeading")}\n${entry.operation.items.join("\n")}` : "";
    const boundSource = typeof entry.operation.source === "string"
      ? `\n${t("syncui.queue.boundSourceLine", { source: entry.operation.source })}` : "";
    const confirmed = await confirmModal(title,
      `<div class="modal-description modal-description-scroll" tabindex="0" role="region" aria-label="${escapeHtml(t("syncui.queue.effectsRegionAria"))}">` +
        `<p>${escapeHtml(operationLabel(entry))}</p><p>${escapeHtml(description + selectedSources + boundSource)}</p></div>`);
    if (!confirmed) {
      await restoreAfterQueueModal(selectedFocus);
      return false;
    }
    const succeeded = await action(() => invoke("approve_queue_entry", {
      operationId: entry.operation_id,
      expectedAttention: attention,
      effectsConfirmed: true,
    }));
    if (succeeded) {
      showDock(`<span class="pill ok">${escapeHtml(t("syncui.queue.approvedPill"))}</span>${escapeHtml(t("syncui.queue.approvedDetail"))}`, { closable: true });
    }
    await restoreAfterQueueModal(selectedFocus);
    return succeeded;
  }

  /**
   * @param {string} operationType
   * @param {{operationId: string, effectsConfirmed: boolean}} args
   */
  function approveRemoteQueueEntry(operationType, args) {
    switch (operationType) {
      case "Bidirectional": return invoke("approve_bidirectional_queue_entry", args);
      case "ProviderSync": return invoke("approve_provider_queue_entry", args);
      case "FtpsSync": return invoke("approve_ftps_queue_entry", args);
      case "WebDavSync": return invoke("approve_webdav_queue_entry", args);
      case "SmbSync": return invoke("approve_smb_queue_entry", args);
      default: return invoke("approve_sftp_queue_entry", args);
    }
  }

  let dismissing = false;
  /** @param {string[]} operationIds @param {number} [revision] */
  async function dismissFailures(operationIds, revision = snapshot.revision) {
    if (dismissing) return false;
    dismissing = true;
    try {
      applySnapshot(await invoke("dismiss_queue_failures", { operationIds, revision }));
      return true;
    } catch (error) {
      // Eine inzwischen veränderte Auswahl niemals automatisch erneut schließen.
      if (errCode(error) === "plan_drift") {
        try {
          await refresh();
        } catch (refreshError) {
          showError(t("syncui.queue.refreshTransfersError"), refreshError);
          return false;
        }
      }
      showError(t("syncui.queue.dismissFailuresError"), error);
      return false;
    } finally {
      dismissing = false;
    }
  }

  /** @type {{ ids: string[], revision: number } | null} */
  let pendingDismissAll = null;
  const dismissAllButton = $("#queue-dismiss-all");
  const captureDismissAll = () => {
    pendingDismissAll = {
      ids: [...(snapshot.dismissible_failures || [])],
      revision: snapshot.revision,
    };
  };
  dismissAllButton.addEventListener("pointerdown", captureDismissAll);
  dismissAllButton.addEventListener("keydown", event => {
    if ((event.key === " " || event.key === "Enter") && !event.repeat) {
      captureDismissAll();
    }
  });
  dismissAllButton.addEventListener("pointercancel", () => { pendingDismissAll = null; });
  dismissAllButton.addEventListener("blur", () => { pendingDismissAll = null; });
  dismissAllButton.addEventListener("click", async () => {
    const bound = pendingDismissAll;
    pendingDismissAll = null;
    const ids = bound ? bound.ids : (snapshot.dismissible_failures || []);
    const revision = bound ? bound.revision : snapshot.revision;
    if (ids.length && await dismissFailures(ids, revision) && !$("#queue-popover").hidden) {
      $("#queue-popover-close").focus();
    }
  });
  $("#queue-popover").addEventListener("click", handleRowAction);
  $("#queue-popover-close").addEventListener("click", () => close());
  $("#queue-toggle-pause").addEventListener("click", () => {
    void action(() => invoke("set_queue_paused", { paused: !snapshot.paused }));
  });
  $("#queue-toggle-stop").addEventListener("click", () => {
    void action(() => invoke("set_queue_stop_on_error", { stop: !snapshot.stop_on_error }));
  });
  $("#queue-popover").addEventListener("keydown", event => {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    close();
  });
  document.addEventListener("pointerdown", event => {
    if ($("#queue-popover").hidden) return;
    if ($("#queue-popover").contains(event.target) || $("#btn-queue").contains(event.target)) return;
    close({ restoreFocus: false });
  });

  return { applySnapshot, close, open, refresh, settleGeneratedSource };
}

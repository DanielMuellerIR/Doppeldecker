import { createdDirectoryDaclReportHtml, createdDirectoryBeforeChildrenPendingHtml } from "./created-directory-dacl-effects.js";
import { fileDaclReportHtml } from "./file-dacl-effects.js";
import { directoryDaclReportHtml } from "./directory-dacl-effects.js";
import { directoryStreamReportHtml } from "./directory-stream-effects.js";
import {
  archiveExtractFormatLabel,
  archiveExtractSourceLabel,
  archiveExtractFailureMessage,
  archiveExtractScope,
  archiveExtractSummary,
} from "./archive-extract-ui.js";
import { archivePackSummary } from "./archive-pack-ui.js";
import { formatDateTimeMedium, t, tn } from "./i18n.js";
import { $, baseName, escapeHtml, fmtTransferBytes } from "./ui-utils.js";

function queueStateLabel(state) {
  switch (state) {
    case "Pending": return t("syncui.queueView.state.pending");
    case "Validating": return t("syncui.queueView.state.validating");
    case "Running": return t("syncui.queueView.state.running");
    case "AwaitingConfirmation": return t("syncui.queueView.state.awaitingConfirmation");
    case "Completed": return t("syncui.queueView.state.completed");
    case "Failed": return t("syncui.queueView.state.failed");
    case "Cancelled": return t("syncui.queueView.state.cancelled");
    case "Interrupted": return t("syncui.queueView.state.interrupted");
    default: return state;
  }
}

const LEGACY_UNBOUND_WEBDAV_ETAG = "__doppeldecker_legacy_unbound__";

function renameCycleRecoveryHtml(operation) {
  if (operation.type !== "RenameCycleRecovery") return "";
  const record = operation.record;
  const names = record.old_names.map((name, index) => {
    const current = record.pending?.member === index
      ? t("syncui.queueView.cyclePending", { from: JSON.stringify(record.pending.from), to: JSON.stringify(record.pending.to) })
      : JSON.stringify(record.current_names[index]);
    return t("syncui.queueView.cycleLine", {
      from: JSON.stringify(name),
      to: JSON.stringify(record.new_names[index]),
      current,
    });
  }).join("\n");
  return `<details class="queue-cycle-details" data-queue-detail="cycle-names"><summary>${escapeHtml(t("syncui.queueView.cycleSummary", { count: record.old_names.length }))}</summary>
    <p>${escapeHtml(t("syncui.queueView.cycleNote"))} <code>${escapeHtml(record.temp_name)}</code></p>
    <textarea readonly rows="4" aria-label="${escapeHtml(t("syncui.queueView.cycleTextareaAria"))}">${escapeHtml(names)}</textarea></details>`;
}

function legacyWebdavDelete(entry) {
  return entry.operation?.type === "ProviderDelete"
    && entry.operation.expected_plan?.root_identity?.identity?.root_etag
      === LEGACY_UNBOUND_WEBDAV_ETAG;
}

export function endpointLabel(endpoint, includeServer = false) {
  if (!endpoint) return "?";
  const provider = endpoint.provider === "Local"
    ? t("syncui.common.local")
    : endpoint.provider === "Ftps" && endpoint.connection?.transport_security === "plaintext"
      ? "FTP"
      : ({ Sftp: "SFTP", Ftps: "FTPS", WebDav: "WebDAV", Smb: "SMB" }[endpoint.provider] || endpoint.provider);
  const connection = endpoint.connection;
  const server = includeServer && connection ? connection.origin || `${connection.host || ""}${connection.port ? `:${connection.port}` : ""}${connection.share ? `/${connection.share}` : ""}` : "";
  return `${provider}${server ? ` · ${server}` : ""} · ${endpoint.root}`;
}

export function archiveOperation(entry) {
  return entry.operation.type === "ArchiveUpload" ? entry.operation.generation : entry.operation;
}
export function resumableProtocol(plan) {
  if (plan.webdav) return "WebDAV";
  if (plan.ftps) return "FTPS";
  if (plan.sftp) return "SFTP";
  return null;
}

export function operationLabel(entry) {
  const operation = entry.operation;
  if (operation.type === "RenameCycleRecovery") {
    const record = operation.record;
    const server = record.identity.identity?.server;
    const provider = record.identity.provider === "Ftps"
      ? server?.transport_security === "plaintext" ? "FTP" : "FTPS"
      : ({ Sftp: "SFTP", Smb: "SMB", WebDav: "WebDAV" }[record.identity.provider] || record.identity.provider);
    const serverLabel = server?.origin || `${server?.host || ""}${server?.port ? `:${server.port}` : ""}${server?.share ? `/${server.share}` : ""}`;
    return `${record.finished ? t("syncui.queueView.op.cycleFinished") : t("syncui.queueView.op.cycleCheck")} · ${provider} · ${serverLabel} · ${record.root}`;
  }
  if (operation.type === "ArchiveUpload") {
    const target = endpointLabel(operation.target, true);
    return operation.generation.kind === "pack"
      ? t("syncui.queueView.op.archiveUploadPack", { target })
      : t("syncui.queueView.op.archiveUploadExtract", { format: archiveExtractFormatLabel(operation.generation.expected.preview), target });
  }
  if (entry.generated_source) {
    const { kind, label } = entry.generated_source;
    const action = kind === "remote_edit"
      ? t("syncui.queueView.op.genRemoteEdit")
      : kind === "zip"
        ? t("syncui.queueView.op.genZip")
        : t("syncui.queueView.op.genExtract");
    return t("syncui.queueView.op.generatedUpload", { action, label, target: endpointLabel(operation.target, true) });
  }
  if (operation.type === "ArchiveExtract") {
    const preview = (entry.attention?.type === "ArchiveExtractChanged" ? entry.attention.current : operation.expected).preview;
    const base = t("syncui.queueView.op.archiveExtract", {
      format: archiveExtractFormatLabel(preview),
      scope: archiveExtractScope(preview),
      source: archiveExtractSourceLabel(preview),
      target: operation.request.target_dir,
    });
    return preview.relative_root
      ? `${base}${t("syncui.queueView.op.archiveExtractTargetName", { root: preview.relative_root })}`
      : base;
  }
  if (operation.type === "ArchivePack") {
    return t("syncui.queueView.op.archivePack", {
      compression: operation.request.options.compression === "stored" ? "Stored" : "Deflate",
      target: operation.expected.preview.target,
    });
  }
  if (operation.type === "FtpsRecovery") {
    const identity = operation.identity;
    const provider = identity.server.transport_security === "plaintext" ? "FTP" : "FTPS";
    return t("syncui.queueView.op.ftpsRecovery", {
      provider,
      host: identity.server.host,
      port: identity.server.port,
      root: identity.virtual_root,
    });
  }
  if (operation.type === "ResumableCopy") {
    const protocol = resumableProtocol(operation.plan);
    const source = protocol ? `${protocol} · ${operation.plan.source}` : baseName(operation.plan.source);
    return t("syncui.queueView.op.resumableCopy", { source, target: operation.plan.target });
  }
  if (operation.type === "File" || operation.type === "ProviderFile") {
    const verb = operation.kind === "Copy" ? t("syncui.queueView.op.copy") : t("syncui.queueView.op.move");
    const route = operation.type === "ProviderFile"
      ? `${endpointLabel(operation.source)} → ${endpointLabel(operation.target)}`
      : operation.destination;
    const readClass = operation.type === "ProviderFile" && operation.source?.provider === "Sftp"
      ? t("syncui.queueView.op.sftpReadClass") : "";
    return tn("syncui.queueView.op.file", operation.items.length, { verb, readClass, route });
  }
  if (operation.type === "ProviderDelete") {
    // `RemoteDeleteMode` serialisiert snake_case ("quarantine"/"permanent").
    const mode = operation.mode === "quarantine"
      ? t("syncui.queueView.op.deleteQuarantine")
      : t("syncui.queueView.op.deletePermanent");
    return tn("syncui.queueView.op.providerDelete", operation.expected_plan.entries, {
      mode,
      selected: operation.expected_plan.items.length,
      endpoint: endpointLabel(operation.endpoint),
    });
  }
  if (["Bidirectional", "BidirectionalForward"].includes(operation.type)) {
    const prefix = operation.type === "BidirectionalForward"
      ? t("syncui.queueView.op.bidiForward")
      : t("syncui.queueView.op.bidi");
    return `${prefix} · ${operation.pair_name} · ${endpointLabel(operation.left)} ↔ ${endpointLabel(operation.right)}`;
  }
  if (["ProviderSync", "ContentSync"].includes(operation.type)) {
    const kind = operation.type === "ContentSync"
      ? t("syncui.common.fileSync")
      : t("syncui.queueView.op.providerSync");
    const noBackup = operation.skip_local_backup ? t("syncui.queueView.op.withoutBackup") : "";
    return `${kind} ${operation.options.mode}${noBackup} · ${endpointLabel(operation.source)} → ${endpointLabel(operation.target)}`;
  }
  const plan = operation.expected_plan;
  let provider = {
    SftpSync: "SFTP",
    FtpsSync: "FTPS",
    WebDavSync: "WebDAV",
    SmbSync: "SMB",
  }[operation.type];
  if (operation.type === "FtpsSync" && operation.connection?.transport_security === "plaintext") {
    provider = "FTP";
  }
  if (provider) {
    const arrow = operation.direction === "Upload"
      ? `${operation.local_root} → ${provider} ${operation.remote_root}`
      : `${provider} ${operation.remote_root} → ${operation.local_root}`;
    return t("syncui.queueView.op.remoteSync", {
      provider,
      mode: operation.options.mode,
      copy: plan.copy_count,
      update: plan.update_count,
      del: plan.delete_count,
      arrow,
    });
  }
  const profile = operation.execution_hint;
  const bestEffort = profile && (profile.new_file_commit === "best_effort" || !profile.file_flush || !profile.directory_flush);
  const execution = operation.type === "LocalSync"
    ? (profile
      ? (bestEffort ? t("syncui.queueView.op.localBestEffort") : t("syncui.queueView.op.localProtected"))
      : t("syncui.queueView.op.localRecheck"))
    : operation.sandbox
      ? t("syncui.queueView.op.testSync")
      : t("syncui.queueView.op.simulatedRun");
  return t("syncui.queueView.op.localSync", {
    execution,
    mode: operation.options.mode,
    copy: plan.copy_count,
    update: plan.update_count,
    del: plan.delete_count,
    target: operation.target,
  });
}

const startedAt = { format: value => formatDateTimeMedium(value) };

function entryHtml(entry, { canResumeGeneratedUpload, canShowGeneratedSource }, dismissible = false) {
  const progress = entry.progress || {};
  const resumable = entry.operation.type === "ResumableCopy";
  const checkpoint = resumable ? entry.operation.checkpoint : null;
  const partialStateLabel = resumable
    ? (progress.phase === "resumable_paused"
      ? t("syncui.queueView.state.resumablePaused")
      : progress.phase === "resumable_discarded"
        ? t("syncui.queueView.state.resumableDiscarded")
        : null)
    : null;
  const stateLabel = partialStateLabel || queueStateLabel(entry.state);
  const detail = progress.bytes_total && (!resumable || entry.state === "Completed")
    ? ` · ${fmtTransferBytes(progress.bytes_done || 0)}/${fmtTransferBytes(progress.bytes_total)}`
    : "";
  const attention = entry.attention
    ? `<div class="quarantine-meta queue-attention">${escapeHtml(entry.error || t("syncui.queueView.newConfirmationNeeded"))}</div>`
    : entry.error
      ? entry.operation.type === "ArchiveExtract"
        ? `<div class="quarantine-meta queue-attention">${escapeHtml(archiveExtractFailureMessage(entry.error_code))}</div><details class="operation-error-details"><summary>${escapeHtml(t("syncui.queueView.fullExtractError"))}</summary><div class="operation-error-body" tabindex="0">${escapeHtml(entry.error)}</div></details>`
        : `<div class="quarantine-meta queue-attention">${escapeHtml(entry.error)}</div>`
      : "";
  const sourceTree = entry.attention?.type === "SourceTreeChanged"
    ? entry.attention.current_tree : entry.operation.source_tree_expected;
  const sourceTreeDetail = sourceTree
    ? `<div class="quarantine-meta">${escapeHtml(entry.attention?.type === "SourceTreeChanged"
      ? t("syncui.queueView.sourceTreeNew", { files: sourceTree.files, dirs: sourceTree.directories, bytes: fmtTransferBytes(sourceTree.bytes), omitted: sourceTree.omitted.length })
      : t("syncui.queueView.sourceTreeConfirmed", { files: sourceTree.files, dirs: sourceTree.directories, bytes: fmtTransferBytes(sourceTree.bytes), omitted: sourceTree.omitted.length }))}</div>`
    : "";
  const retainedBackups = entry.retained_backup_paths || [];
  const backupLabel = entry.state === "Completed"
    ? t("syncui.queueView.backupCompletedRetained")
    : t("syncui.queueView.backupRetained");
  const backupRecovery = retainedBackups.map(path => `<div class="quarantine-meta queue-attention">${escapeHtml(backupLabel)}: <code>${escapeHtml(path)}</code></div>`).join("");
  const tempRecovery = backupRecovery + (entry.temp_recovery_paths || [])
    .filter(path => !retainedBackups.includes(path))
    .map(path => `<div class="quarantine-meta queue-attention">${escapeHtml(resumable && !entry.error
      ? t("syncui.queueView.tempPartialDir")
      : (entry.directory_dacl_recovery || entry.file_dacl_recovery || entry.created_directory_dacl_recovery)
        ? t("syncui.queueView.tempDaclCheckPath")
        : t("syncui.queueView.tempRecoveryPath"))} <code>${escapeHtml(path)}</code></div>`)
    .join("");
  const createdDaclRecovery = entry.created_directory_dacl_recovery === true && ["Failed", "Interrupted"].includes(entry.state);
  const fileDaclRecovery = entry.file_dacl_recovery === true && ["Failed", "Interrupted"].includes(entry.state);
  const daclRecovery = entry.directory_dacl_recovery === true && ["Failed", "Interrupted"].includes(entry.state);
  const hasDaclEffects = [entry.directory_dacl_report, progress.directory_dacl_report, entry.file_dacl_report, progress.file_dacl_report, entry.created_directory_dacl_report, progress.created_directory_dacl_report].some(report => report?.completed?.length || report?.uncertain?.length);
  const pending = entry.state === "Pending";
  const discardPartial = resumable
    && (entry.error_code !== "outcome_unclear" || progress.phase === "resumable_discard")
    && (["Failed", "Interrupted"].includes(entry.state) || pending && checkpoint);
  const saved = checkpoint?.phase === "bytes"
    ? `<div class="quarantine-meta">${escapeHtml(t("syncui.queueView.checkpointSaved", { written: fmtTransferBytes(checkpoint.written), total: fmtTransferBytes(entry.operation.plan.bytes) }))}</div>` : "";
  const legacyDelete = legacyWebdavDelete(entry);
  const completionMarker = entry.bidirectional_completion_recovery;
  const completionRecovery = ["Bidirectional", "BidirectionalForward"].includes(entry.operation.type)
    && (entry.state === "Interrupted"
      || (entry.state === "Completed" && completionMarker === "complete")
      || (entry.state === "Cancelled" && completionMarker === "rolled_back"))
    && Boolean(completionMarker);
  const recovery = !completionRecovery
    && ["Bidirectional", "BidirectionalForward"].includes(entry.operation.type)
    && entry.recovery_available === true
    && ["Failed", "Interrupted"].includes(entry.state);
  const remoteEdit = entry.generated_source?.kind === "remote_edit";
  const retry = !remoteEdit && !createdDaclRecovery && !daclRecovery && !fileDaclRecovery && !hasDaclEffects && !completionRecovery
    && !recovery
    && !legacyDelete
    && entry.operation.type !== "ArchiveExtract"
    && entry.operation.type !== "ArchiveUpload"
    && entry.operation.type !== "RenameCycleRecovery"
    && progress.phase !== "resumable_discarded"
    && entry.error_code !== "outcome_unclear"
    && entry.error_code !== "replan_required"
    && ["Failed", "Cancelled", "Interrupted"].includes(entry.state);
  const hasRecoveryPaths = Boolean(entry.temp_recovery_paths?.length || entry.retained_backup_paths?.length);
  const replanRequired = !remoteEdit && !createdDaclRecovery && !daclRecovery && !fileDaclRecovery && !completionRecovery
    && !recovery
    && entry.error_code === "replan_required"
    && entry.state === "Failed";
  const closeFailedRemoteEdit = remoteEdit
    && entry.state === "Failed"
    && entry.error_code !== "outcome_unclear"
    && progress.phase !== "generated_cleanup"
    && !hasRecoveryPaths
    && !createdDaclRecovery && !daclRecovery && !fileDaclRecovery
    && !completionRecovery && !recovery;
  const unclearOutcome = !createdDaclRecovery && !daclRecovery && !fileDaclRecovery && !completionRecovery
    && !recovery
    && !legacyDelete
    && entry.operation.type !== "ArchiveExtract"
    && entry.operation.type !== "ArchiveUpload"
    && progress.phase !== "resumable_discard"
    && ((entry.error_code === "outcome_unclear" && ["Failed", "Interrupted"].includes(entry.state))
      || (remoteEdit && entry.state === "Failed" && progress.phase !== "generated_cleanup" && hasRecoveryPaths));
  const approve = entry.state === "AwaitingConfirmation";
  // Eine wartende Remote-Vorbereitung hält Permit und Verbindung im Backend und
  // wird über ihren eigenen Weg abgebaut; alle anderen Rückfragen darf der
  // Nutzer hier ablehnen, ohne die Lage zu bestätigen, die er ablehnen will.
  const discard = approve && (entry.attention?.type !== "RemoteRun" || ["LocalSync", "BidirectionalForward"].includes(entry.operation.type));
  const items = entry.operation.items;
  const fileFailure = entry.state === "Failed" && !entry.generated_source
    && ["File", "ProviderFile"].includes(entry.operation.type) && typeof items?.[0] === "string";
  const label = operationLabel(entry);
  const title = fileFailure
    ? `${baseName(items[0], entry.operation.source?.provider?.toLowerCase()) || items[0]}${items.length > 1 ? ` + ${items.length - 1}` : ""} · ${entry.operation.kind === "Copy" ? t("syncui.queueView.op.copy") : t("syncui.queueView.op.move")}`
    : label;
  const destination = entry.operation.destination;
  const route = fileFailure && typeof destination === "string"
    ? `<details class="queue-route"><summary>${escapeHtml(t("syncui.queueView.routeTarget", { target: baseName(destination, entry.operation.target?.provider?.toLowerCase()) || "/" }))}</summary><div>${escapeHtml(label)}</div><div>${escapeHtml(items[0])}</div></details>`
    : "";
  const incompleteNotice = entry.file_incomplete
    ? `<div class="quarantine-meta queue-attention">${escapeHtml(entry.operation.kind === "Move" ? t("syncui.queueView.incompleteMove") : t("syncui.queueView.incompleteCopy"))}</div>`
    : "";
  const archive = archiveOperation(entry);
  const generated = Boolean(entry.generated_source);
  const generatedKindLabel = remoteEdit
    ? t("syncui.queueView.generatedRemoteEdit")
    : entry.generated_source?.kind === "zip"
      ? t("syncui.queueView.generatedZip")
      : t("syncui.queueView.generatedExtract");
  const parent = entry.operation.type === "ArchiveUpload";
  const conflictsChanged = approve && entry.attention?.type === "ConflictsChanged";
  const remoteEditConflict = remoteEdit && conflictsChanged;
  const generatedConflict = generated && !remoteEdit && conflictsChanged && canResumeGeneratedUpload;
  const cycleRecovery = entry.operation.type === "RenameCycleRecovery";
  const created = new Date(entry.created_unix_ms);
  const date = Number.isFinite(created.getTime()) ? startedAt.format(created) + " · " : "";
  const displayedState = entry.operation.type === "RenameCycleRecovery" && entry.state === "Interrupted"
    ? t("syncui.queueView.state.manualCheck")
    : entry.file_incomplete && entry.state === "Completed"
      ? t("syncui.queueView.state.completedWithOmissions")
      : stateLabel;
  return `<div class="quarantine-row queue-row${dismissible || fileFailure ? " queue-failed" : ""}${["ArchivePack", "ArchiveExtract", "ArchiveUpload"].includes(entry.operation.type) || generated ? " queue-archive-row" : ""}${cycleRecovery ? " queue-cycle-row" : ""}" data-queue-id="${escapeHtml(entry.operation_id)}">
    <div class="quarantine-main">
      <div class="quarantine-name" title="${escapeHtml(label)}">${escapeHtml(title)}</div>${route}
      <div class="quarantine-meta">${escapeHtml(date)}${escapeHtml(displayedState)} · ${escapeHtml(t("syncui.queueView.attempt", { count: entry.attempts }))}${escapeHtml(detail)}</div>
      ${attention}${remoteEditConflict ? `<div class="quarantine-meta queue-attention">${escapeHtml(t("syncui.queueView.remoteEditConflict"))}</div>` : ""}${incompleteNotice}${saved}
      ${generated ? `<div class="quarantine-meta">${escapeHtml(t("syncui.queueView.generatedSummary", { kind: generatedKindLabel, files: entry.generated_source.files, dirs: entry.generated_source.directories, bytes: fmtTransferBytes(entry.generated_source.bytes), uploadState: entry.state === "Completed" ? t("syncui.queueView.uploadComplete") : t("syncui.queueView.uploadIncomplete") }))}</div>` : ""}
      ${parent ? `<div class="quarantine-meta">${escapeHtml(archive.kind === "pack" ? t("syncui.queueView.parentPackNote") : t("syncui.queueView.parentExtractNote"))}</div>` : ""}
      ${sourceTreeDetail}
      ${renameCycleRecoveryHtml(entry.operation)}
      ${entry.operation.type === "ArchivePack" || parent && archive.kind === "pack" ? `<div class="quarantine-meta">${escapeHtml(archivePackSummary((entry.attention?.type === "ArchivePackChanged" ? entry.attention.current : archive.expected).preview))}</div>` : ""}
      ${entry.operation.type === "ArchiveExtract" || parent && archive.kind === "extract" ? `<div class="quarantine-meta">${escapeHtml(archiveExtractSummary((entry.attention?.type === "ArchiveExtractChanged" ? entry.attention.current : archive.expected).preview))}</div>` : ""}
      ${entry.archive_extract_report ? `<div class="quarantine-meta queue-attention">${escapeHtml(t("syncui.queueView.extractReport", { files: entry.archive_extract_report.files, dirs: entry.archive_extract_report.directories, skipped: entry.archive_extract_report.skipped, failed: entry.archive_extract_report.failed, unstarted: entry.archive_extract_report.unstarted }))}</div>` : ""}
      ${directoryStreamReportHtml(entry.directory_stream_report, progress.directory_stream_report)}
      ${directoryDaclReportHtml(entry.directory_dacl_report, progress.directory_dacl_report)}
      ${fileDaclReportHtml(entry.file_dacl_report, progress.file_dacl_report)}
      ${createdDirectoryDaclReportHtml(entry.created_directory_dacl_report, progress.created_directory_dacl_report)}
      ${createdDirectoryBeforeChildrenPendingHtml(entry.operation, createdDaclRecovery && ![entry.created_directory_dacl_report, progress.created_directory_dacl_report].some(report => report?.created?.length || report?.completed?.length || report?.uncertain?.length))}
      ${cycleRecovery && tempRecovery ? `<details class="queue-cycle-details" data-queue-detail="cycle-paths"><summary>${escapeHtml(t("syncui.queueView.fullCheckPaths"))}</summary>${tempRecovery}</details>` : tempRecovery}
    </div>
    <div class="quarantine-actions">
      ${entry.operation.type === "ArchiveExtract" || parent && archive.kind === "extract" ? `<button class="btn ghost small" data-queue-action="extract-preview">${escapeHtml(t("syncui.queueView.btn.extractHints"))}</button>` : ""}
      ${entry.operation.type === "ArchivePack" || parent && archive.kind === "pack" ? `<button class="btn ghost small" data-queue-action="archive-preview">${escapeHtml(t("syncui.queueView.btn.zipHints"))}</button>` : ""}
      ${generated && entry.generated_source.issues?.length ? `<button class="btn ghost small" data-queue-action="generated-hints">${escapeHtml(t("syncui.queueView.btn.archiveHints"))}</button>` : ""}
      ${(generated || parent) && (entry.state !== "Completed" || entry.generated_source_recovery) && canShowGeneratedSource ? `<button class="btn ghost small" data-queue-action="generated-show">${escapeHtml(t("syncui.queueView.btn.showStaging"))}</button>` : ""}
      ${generatedConflict ? `<button class="btn primary small" data-queue-action="generated-conflicts">${escapeHtml(t("syncui.queueView.btn.checkConflicts"))}</button>` : ""}
      ${pending ? `<button class="btn ghost small" data-queue-action="up" aria-label="${escapeHtml(t("syncui.queueView.btn.moveUp"))}" title="${escapeHtml(t("syncui.queueView.btn.moveUp"))}">↑</button><button class="btn ghost small" data-queue-action="down" aria-label="${escapeHtml(t("syncui.queueView.btn.moveDown"))}" title="${escapeHtml(t("syncui.queueView.btn.moveDown"))}">↓</button>` : ""}
      ${pending && !checkpoint ? `<button class="btn ghost small" data-queue-action="remove">${escapeHtml(t("syncui.queueView.btn.remove"))}</button>` : ""}
      ${entry.state === "Failed" && progress.phase === "generated_cleanup" ? `<button class="btn ghost small" data-queue-action="remove">${escapeHtml(t("syncui.queueView.btn.retryCleanup"))}</button>` : ""}
      ${createdDaclRecovery ? `<button class="btn primary small" data-queue-action="created-dacl-recovery">${escapeHtml(t("syncui.queueView.btn.checkCreatedDacl"))}</button>` : ""}
      ${fileDaclRecovery ? `<button class="btn primary small" data-queue-action="file-dacl-recovery">${escapeHtml(t("syncui.queueView.btn.checkFileDacl"))}</button>` : ""}
      ${daclRecovery ? `<button class="btn primary small" data-queue-action="dacl-recovery">${escapeHtml(t("syncui.queueView.btn.checkDirDacl"))}</button>` : ""}
      ${retry ? `<button class="btn ghost small" data-queue-action="retry">${escapeHtml(resumable ? t("syncui.common.resume") : t("syncui.queueView.btn.retry"))}</button>` : ""}
      ${dismissible ? `<button class="btn ghost small" data-queue-action="dismiss" title="${escapeHtml(t("syncui.queueView.btn.dismissTitle"))}">${escapeHtml(t("syncui.common.close"))}</button>` : ""}
      ${discardPartial ? `<button class="btn ghost small" data-queue-action="discard-partial">${escapeHtml(t("syncui.queueView.btn.discardPartial"))}</button>` : ""}
      ${replanRequired ? `<button class="btn danger small" data-queue-action="replan-discard">${escapeHtml(t("syncui.queueView.btn.discardOldPlan"))}</button>` : ""}
      ${closeFailedRemoteEdit ? `<button class="btn ghost small" data-queue-action="remote-edit-close">${escapeHtml(t("syncui.queueView.btn.closeRemoteEdit"))}</button>` : ""}
      ${["ArchiveExtract", "ArchiveUpload"].includes(entry.operation.type) && ["Failed", "Interrupted"].includes(entry.state) ? `<button class="btn ghost small" data-queue-action="extract-ack">${escapeHtml(t("syncui.queueView.btn.ackExtract"))}</button>` : ""}
      ${unclearOutcome ? `<button class="btn danger small" data-queue-action="unclear-ack">${escapeHtml(t("syncui.queueView.btn.ackUnclear"))}</button>` : ""}
      ${legacyDelete && entry.state === "Failed" ? `<button class="btn danger small" data-queue-action="legacy-ack">${escapeHtml(t("syncui.queueView.btn.discardLegacyPlan"))}</button>` : ""}
      ${legacyDelete && entry.state === "Interrupted" ? `<button class="btn danger small" data-queue-action="legacy-ack">${escapeHtml(t("syncui.queueView.btn.ackUnclear"))}</button>` : ""}
      ${recovery ? `<button class="btn danger small" data-queue-action="recovery">${escapeHtml(entry.operation.type === "BidirectionalForward" ? t("syncui.common.reconcileAgain") : t("syncui.queueView.btn.recovery"))}</button>` : ""}
      ${completionRecovery ? `<button class="btn primary small" data-queue-action="recovery">${escapeHtml(t("syncui.common.checkCompletion"))}</button>` : ""}
      ${approve && !generatedConflict && !remoteEditConflict ? `<button class="btn danger small" data-queue-action="approve">${escapeHtml(t("syncui.queueView.btn.approvePlan"))}</button>` : ""}
      ${discard ? `<button class="btn ghost small" data-queue-action="discard">${escapeHtml(t("syncui.queueView.btn.discard"))}</button>` : ""}
    </div>
  </div>`;
}

export function queueStatus(snapshot, openCount) {
  const count = state => snapshot.entries.filter(entry => entry.state === state).length;
  const running = count("Running") + count("Validating");
  const waiting = count("Pending");
  const failed = snapshot.dismissible_failures?.length || 0;
  const review = openCount - running - waiting - failed;
  const parts = [];
  if (running) parts.push(t("syncui.queueView.status.running", { count: running }));
  if (waiting) parts.push(t("syncui.queueView.status.waiting", { count: waiting }));
  if (review) parts.push(t("syncui.queueView.status.review", { count: review }));
  if (failed) parts.push(t("syncui.queueView.status.failed", { count: failed }));
  if (snapshot.paused) parts.push(t("syncui.queueView.status.paused"));
  return parts.join(" · ");
}

export function renderQueuePopover(snapshot, openCount, generatedSourceActions) {
  const active = snapshot.entries.find(entry => entry.state === "Running");
  const dismissible = new Set(snapshot.dismissible_failures);
  const finished = new Set(snapshot.finished_results);
  const dismiss = $("#queue-dismiss-all");
  dismiss.hidden = dismissible.size < 2;
  dismiss.textContent = t("syncui.queueView.dismissAll", { count: dismissible.size });
  dismiss.title = t("syncui.queueView.dismissAllTitle");
  $("#queue-popover-state").textContent = queueStatus(snapshot, openCount);
  $("#queue-toggle-pause").textContent = snapshot.paused ? t("syncui.common.resume") : t("syncui.queueView.pause");
  $("#queue-toggle-pause").classList.toggle("primary", snapshot.paused);
  $("#queue-toggle-pause").classList.toggle("ghost", !snapshot.paused);
  $("#queue-toggle-stop").textContent = snapshot.stop_on_error
    ? t("syncui.queueView.stopOnError")
    : t("syncui.queueView.continueOnError");

  $("#queue-popover-pinned").hidden = !active;
  $("#queue-popover-running").innerHTML = active ? entryHtml(active, generatedSourceActions) : "";
  const list = $("#queue-popover-list");
  const expanded = list.querySelector(".queue-finished")?.open;
  const openDetails = selector => new Set([...list.querySelectorAll(`${selector}[open]`)]
    .map(detail => detail.closest("[data-queue-id]").dataset.queueId));
  const openRoutes = openDetails(".queue-route");
  const openErrors = openDetails(".operation-error-details");
  const openCycleNames = openDetails('[data-queue-detail="cycle-names"]');
  const openCyclePaths = openDetails('[data-queue-detail="cycle-paths"]');
  const rows = [], failures = [], results = [];
  for (const entry of snapshot.entries) {
    if (entry === active) continue;
    if (finished.has(entry.operation_id)) results.push(entry);
    else if (dismissible.has(entry.operation_id)) failures.push(entry);
    else rows.push(entry);
  }
  // Wartende Aufträge behalten ihre Reihenfolge. Alte Meldungen können
  // weder eine Rückfrage noch eine laufende Übertragung verdrängen.
  const row = entry => entryHtml(entry, generatedSourceActions, dismissible.has(entry.operation_id));
  const finishedHtml = results.length
    ? `<details class="queue-finished"${expanded ? " open" : ""}><summary>${escapeHtml(t("syncui.queueView.finishedSummary", { count: results.length }))}</summary>${results.reverse().map(row).join("")}</details>`
    : "";
  const visible = rows.concat(failures.reverse()).map(row).join("");
  list.innerHTML = (visible || active ? visible : `<div class="quarantine-empty">${escapeHtml(t("syncui.queueView.empty"))}</div>`) + finishedHtml;
  for (const [selector, openIds] of [
    [".queue-route", openRoutes],
    [".operation-error-details", openErrors],
    ['[data-queue-detail="cycle-names"]', openCycleNames],
    ['[data-queue-detail="cycle-paths"]', openCyclePaths],
  ]) {
    for (const detail of list.querySelectorAll(selector)) {
      if (openIds.has(detail.closest("[data-queue-id]").dataset.queueId)) detail.open = true;
    }
  }
}

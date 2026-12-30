// Inspektor und gewöhnliche Metadatenänderungen für die aktuelle Pane-Auswahl.
//
// Metadaten stammen aus dem gebundenen Listing oder bestätigten Backendänderungen. Ordnerinhalte kommen aus derselben fenster- und panegebundenen Größenmessung
// wie die Größenspalte; partielle Resultate werden nie zu einer exakten Summe erklärt.

import { formatNumber, t, tn } from "./i18n.js";
import { invoke } from "./tauri-api.js";
import { createFinderCommentEditor } from "./file-information-comments.js";
import { createFileFlagEditor } from "./file-information-flags.js";
import { createVisibilityEditor } from "./file-information-visibility.js";
import { createFinderTagEditor } from "./file-information-tags.js";
import {
  $, escapeHtml, fmtEntryDate, fmtEntryKind, fmtEntryPermissions, fmtEntrySize,
  isEntryNameSafe, joinPath,
} from "./ui-utils.js";

function providerBaseLabel(provider) {
  switch (provider) {
    case "local": return t("tools.fileInfo.provider.local");
    case "sftp": return "SFTP";
    case "ftps": return "FTPS";
    case "webdav": return "WebDAV";
    case "smb": return "SMB";
    default: return String(provider).toUpperCase();
  }
}

function cloneEntry(entry) {
  return {
    ...entry,
    directorySize: entry.directorySize
      ? {
        ...entry.directorySize,
        issues: Array.isArray(entry.directorySize.issues)
          ? entry.directorySize.issues.map(issue => ({ ...issue }))
          : [],
      }
      : undefined,
  };
}

function exactBytes(bytes) {
  if (bytes == null) return "—";
  const raw = Number(bytes);
  if (!Number.isFinite(raw) || raw < 0) return "—";
  const formatted = fmtEntrySize(raw);
  // JSON-Zahlen oberhalb dieser Grenze sind in JavaScript bereits gerundet. Die
  // kompakte Einheit darf dann weiter Orientierung geben, aber keine exakte
  // Bytezahl behaupten.
  if (!Number.isSafeInteger(raw)) return formatted;
  const exact = tn("tools.fileInfo.bytes", Math.round(raw));
  return formatted === exact ? exact : `${formatted} (${exact})`;
}

function commonRaw(entries, getter) {
  if (!entries.length) return null;
  const first = getter(entries[0]);
  return entries.every(entry => getter(entry) === first) ? first : Symbol.for("different");
}

function commonText(entries, getter) {
  const value = commonRaw(entries, getter);
  if (value === Symbol.for("different")) return t("tools.fileInfo.different");
  return value == null || value === "" ? "—" : String(value);
}

function commonDate(entries, key) {
  const value = commonRaw(entries, entry => entry[key] ?? null);
  if (value === Symbol.for("different")) return t("tools.fileInfo.different");
  return value == null ? "—" : fmtEntryDate(value, 4);
}

function permissionsText(entries) {
  const value = commonRaw(entries, entry => entry.mode ?? null);
  if (value === Symbol.for("different")) return t("tools.fileInfo.different");
  if (value == null || value === "") return "—";
  const numericMode = Number(value);
  if (!Number.isInteger(numericMode)) return "—";
  const mode = numericMode & 0o777;
  return `${fmtEntryPermissions(mode)} (${mode.toString(8).padStart(3, "0")})`;
}

function selectionKind(entries) {
  if (entries.length === 1) return fmtEntryKind(entries[0]);
  const files = entries.filter(entry => entry.is_file).length;
  const folders = entries.filter(entry => entry.is_dir).length;
  const others = entries.length - files - folders;
  return [
    files ? tn("tools.fileInfo.count.files", files) : "",
    folders ? tn("tools.fileInfo.count.folders", folders) : "",
    others ? tn("tools.fileInfo.count.other", others) : "",
  ].filter(Boolean).join(" · ");
}

function sizeSummary(entries) {
  const files = entries.filter(entry => entry.is_file);
  const folders = entries.filter(entry => entry.is_dir && !entry.is_symlink);
  const knownFiles = files.filter(entry => Number.isFinite(entry.size) && entry.size >= 0);
  const unknownFiles = files.length - knownFiles.length;
  const fileBytes = knownFiles.reduce((sum, entry) => sum + entry.size, 0);
  const unknownNote = unknownFiles
    ? t("tools.fileInfo.size.unknownFiles", { files: tn("tools.fileInfo.count.files", unknownFiles) })
    : "";
  if (!folders.length) {
    if (!knownFiles.length) return t("tools.fileInfo.size.unavailable");
    return unknownFiles
      ? t("tools.fileInfo.size.knownWithUnknown", { size: exactBytes(fileBytes), unknown: unknownNote })
      : exactBytes(fileBytes);
  }

  const complete = folders.filter(entry => entry.directorySize?.status === "complete");
  const observed = folders.filter(entry => entry.directorySize?.status === "observed");
  const loading = folders.filter(entry => entry.directorySize?.status === "loading");
  const failed = folders.filter(entry => entry.directorySize?.status === "failed");
  const incomplete = folders.filter(entry => (
    entry.directorySize && !["complete", "observed", "loading", "failed", "cancelled"].includes(entry.directorySize.status)
  ));
  const cancelled = folders.filter(entry => entry.directorySize?.status === "cancelled");
  const unresolved = folders.filter(entry => !entry.directorySize);
  const completeBytes = complete.reduce(
    (sum, entry) => sum + Number(entry.directorySize.bytes || 0),
    fileBytes,
  );
  if (complete.length + observed.length === folders.length) {
    const folderBytes = [...complete, ...observed].reduce((sum, entry) => sum + Number(entry.directorySize.bytes || 0), 0);
    return `${observed.length ? "≈ " : ""}${exactBytes(fileBytes + folderBytes)}${unknownFiles ? ` ${t("tools.fileInfo.size.knownSuffix")}` : ""}${observed.length ? ` · ${t("tools.fileInfo.size.bestEffortSuffix")}` : ""}${unknownNote ? ` · ${unknownNote}` : ""}`;
  }
  if (loading.length) {
    return (fileBytes > 0 || complete.length
      ? t("tools.fileInfo.size.capturedCalculating", { size: exactBytes(completeBytes) })
      : t("tools.fileInfo.size.calculating"))
      + (unknownNote ? ` · ${unknownNote}` : "");
  }
  const notes = unknownNote ? [unknownNote] : [];
  if (fileBytes > 0 || complete.length) notes.push(t("tools.fileInfo.size.fullyMeasured", { size: exactBytes(completeBytes) }));
  if (incomplete.length) notes.push(t("tools.fileInfo.size.foldersIncomplete", { folders: tn("tools.fileInfo.count.folders", incomplete.length) }));
  if (observed.length) notes.push(t("tools.fileInfo.size.foldersObserved", { folders: tn("tools.fileInfo.count.folders", observed.length) }));
  if (failed.length) notes.push(t("tools.fileInfo.size.foldersFailed", { folders: tn("tools.fileInfo.count.folders", failed.length) }));
  if (unresolved.length || cancelled.length) {
    const missing = unresolved.length + cancelled.length;
    notes.push(t("tools.fileInfo.size.foldersNotCalculated", { folders: tn("tools.fileInfo.count.folders", missing) }));
  }
  return notes.length ? notes.join(" · ") : t("tools.fileInfo.size.notCalculated");
}

function containedSummary(entries) {
  const folders = entries.filter(entry => entry.is_dir && !entry.is_symlink);
  if (!folders.length) return null;
  if (!folders.every(entry => ["complete", "observed"].includes(entry.directorySize?.status))) {
    if (folders.some(entry => entry.directorySize?.status === "partial" && entry.directorySize.limitations?.length)) {
      return t("tools.fileInfo.contained.partialDetails");
    }
    return t("tools.fileInfo.contained.needsCalculation");
  }
  const directFiles = entries.filter(entry => entry.is_file).length;
  const files = folders.reduce((sum, entry) => sum + Number(entry.directorySize.files || 0), directFiles);
  const directories = folders.reduce(
    (sum, entry) => sum + Number(entry.directorySize.directories || 0),
    0,
  );
  const skipped = folders.reduce((sum, entry) => sum + Number(entry.directorySize.skipped || 0), 0);
  const parts = [tn("tools.fileInfo.count.files", files), tn("tools.fileInfo.count.subfolders", directories)];
  if (skipped) parts.push(t("tools.fileInfo.contained.omitted", { entries: tn("tools.fileInfo.count.entries", skipped) }));
  const summary = parts.join(" · ");
  return folders.some(entry => entry.directorySize?.status === "observed")
    ? t("tools.fileInfo.contained.observedPrefix", { summary })
    : summary;
}

function folderResultText(entry) {
  const result = entry.directorySize;
  if (!result || result.status === "cancelled") return t("tools.fileInfo.size.notCalculated");
  if (result.status === "loading") return t("tools.fileInfo.size.calculating");
  if (result.status === "failed") {
    const reason = errorMessage(result.error);
    return reason
      ? t("tools.fileInfo.folder.calcFailedWithReason", { reason })
      : t("tools.fileInfo.folder.calcFailed");
  }
  const counts = `${tn("tools.fileInfo.count.files", Number(result.files || 0))} · `
    + tn("tools.fileInfo.count.subfolders", Number(result.directories || 0));
  const prefix = result.status === "complete" ? exactBytes(result.bytes)
    : result.status === "observed" ? t("tools.fileInfo.folder.observedBestEffort", { size: exactBytes(result.bytes) })
      : result.limitations?.length ? t("tools.fileInfo.folder.capturedApprox", { size: exactBytes(result.bytes) })
        : t("tools.fileInfo.folder.capturedExact", { size: exactBytes(result.bytes) });
  return `${prefix} · ${counts}${result.status === "partial" ? ` · ${t("tools.fileInfo.folder.incompleteTag")}` : ""}`;
}

function errorMessage(error) {
  if (typeof error === "string") return error;
  return typeof error?.message === "string" ? error.message : "";
}

function entryDetailText(entry) {
  if (entry.is_dir && !entry.is_symlink) return folderResultText(entry);
  if (entry.is_file) return exactBytes(entry.size);
  return fmtEntryKind(entry);
}

function row(label, value, action = "") {
  return `<div class="file-info-row"><dt>${escapeHtml(label)}</dt><dd>${escapeHtml(value)}${action}</dd></div>`;
}

function issueHtml(entries) {
  const issues = entries.flatMap(entry => {
    const result = entry.directorySize;
    const listed = (result?.issues || []).map(issue => ({
      name: entry.name,
      message: issue.message || t("tools.fileInfo.issues.defaultMessage"),
    }));
    if (result?.status === "failed" && errorMessage(result.error) && !listed.length) {
      listed.push({ name: entry.name, message: errorMessage(result.error) });
    }
    return listed;
  });
  if (!issues.length) return "";
  const title = t("tools.fileInfo.issues.title");
  return `<section class="file-info-issues" aria-label="${escapeHtml(title)}">
    <h3>${escapeHtml(title)}</h3>
    <ul>${issues.map(issue => `<li><strong>${escapeHtml(issue.name)}:</strong> ${escapeHtml(String(issue.message))}</li>`).join("")}</ul>
  </section>`;
}

/** @typedef {import("./file-property-wire.js").FilePropertyEditRequest} FilePropertyEditRequest */
/** @typedef {import("./file-property-wire.js").FilePropertyRowWire} FilePropertyRowWire */
/** @typedef {{
 * provider: string, parent: string, entries: {name: string, safely_decoded?: boolean}[],
 * propertyCapabilities?: import("./file-property-wire.js").FilePropertyCapabilitiesWire,
 * propertyKind?: string | null,
 * }} FilePropertySnapshot */
/**
 * @template {FilePropertySnapshot} Snapshot
 * @template {object} Fields
 * @template {FilePropertyRowWire} Row
 * @typedef {{
 * getCurrent: () => Snapshot | null, scopeMatches: () => boolean,
 * isBusy: () => boolean, refresh: () => void,
 * applyEdit: (kind: string, sendRequest: (request: FilePropertyEditRequest & Fields) => Promise<Row[]>,
 * fields: Fields, progressText: string) => Promise<Row[] | undefined>
 * }} FilePropertyEditorCallbacks
 */

/** @typedef {"left" | "right"} PaneSide */
/** @typedef {import("./pane-endpoint.js").PaneEndpointLocation & {
 * profileId?: string | null, profileRevision?: number | null, profileName?: string | null,
 * securityStatus?: string | null, sessionGeneration?: number | null
 * }} FileInformationPane */
/** @typedef {FilePropertySnapshot & {
 * side: PaneSide, profileId?: string | null, profileRevision?: number | null,
 * profileName?: string | null, securityStatus?: string | null, sessionGeneration?: number | null,
 * propertyRequestId?: string | null, adminStatus?: import("./file-property-wire.js").AdminStatusWire,
 * adminMessage?: string, propertyCapabilitiesError?: string, permissionStatus?: string, ownershipStatus?: string
 * }} FileInformationSnapshot */
/** @param {{
 * panes: Record<PaneSide, FileInformationPane>,
 * selectedEntries: (side: PaneSide) => {name: string, safely_decoded?: boolean, directorySize?: object | null}[],
 * requestDirectorySizes: (side: PaneSide, names: string[], options: {recalculate: boolean}) => void,
 * refreshPane?: (side: PaneSide) => void | Promise<unknown>,
 * showDock?: (html: string, options: {closable: boolean}) => void
 * }} callbacks */
export function createFileInformationUi({ panes, selectedEntries, requestDirectorySizes, refreshPane, showDock }) {
  /** @type {FileInformationSnapshot | null} */
  let current = null;
  let body = null;
  const expanded = new Map();
  /** @type {FileInformationSnapshot | null} */
  let pendingEdit = null;
  const editProgress = $("#property-edit-progress");
  const cancelEditButton = $("#btn-cancel-property-edit");
  function cancelEdit() {
    const requestId = pendingEdit?.propertyRequestId;
    if (requestId == null) return false;
    void invoke("cancel_file_property_edit", { requestId }).catch(error =>
      showDock?.(escapeHtml(error.message || String(error)), { closable: true }));
    return true;
  }
  cancelEditButton?.addEventListener("click", cancelEdit);

  let refreshingPane = false;
  let adminStatusSequence = 0;
  let active = false;
  let propertyBusy = false;

  const tagEditor = createFinderTagEditor({ getCurrent: () => current, scopeMatches: currentScopeMatches,
    isBusy: () => propertyBusy, refresh, applyEdit: applyPropertyEdit });

  const visibilityEditor = createVisibilityEditor({ getCurrent: () => current, scopeMatches: currentScopeMatches,
    isBusy: () => propertyBusy, refresh, applyEdit: applyPropertyEdit });

  const commentEditor = createFinderCommentEditor({ getCurrent: () => current, scopeMatches: currentScopeMatches,
    isBusy: () => propertyBusy, refresh, applyEdit: applyPropertyEdit });

  const flagEditors = [
    {
      id: "locked",
      kind: "locked",
      title: () => t("tools.fileInfo.locked.title"),
      actionLabel: () => t("tools.fileInfo.locked.action"),
      label: () => document.documentElement.dataset.platform === "windows"
        ? t("tools.fileInfo.locked.labelWindows")
        : t("tools.fileInfo.locked.labelMac"),
      explanation: () => t("tools.fileInfo.locked.explanation"),
    },
    {
      id: "extension",
      kind: "hiddenExtension",
      title: () => t("tools.fileInfo.extension.title"),
      actionLabel: () => t("tools.fileInfo.extension.action"),
      label: () => document.documentElement.dataset.platform === "windows"
        ? t("tools.fileInfo.extension.labelWindows")
        : t("tools.fileInfo.extension.labelMac"),
      explanation: () => t("tools.fileInfo.extension.explanation"),
    },
  ].map(options => createFileFlagEditor({ ...options, getCurrent: () => current, scopeMatches: currentScopeMatches,
    isBusy: () => propertyBusy, refresh, applyEdit: applyPropertyEdit }));

  function hasEditableObject() {
    return current.entries.some(entry => isEntryNameSafe(entry) && !entry.is_symlink && (entry.is_file || entry.is_dir));
  }

  function administratorCheckbox(kind) {
    return current.propertyCapabilities?.administration
      ? `<label class="file-info-recursive"><input id="file-info-admin-${kind}" type="checkbox">${escapeHtml(t("tools.fileInfo.admin.checkbox"))}</label>` : "";
  }
  function administratorHtml() {
    if (!current.propertyCapabilities?.administration || !hasEditableObject()) return "";
    const status = current.adminStatus;
    return `<details class="file-info-editor" data-file-info-editor="administrator"><summary>${escapeHtml(t("tools.fileInfo.admin.summary"))}</summary>
      <p class="file-info-note">${escapeHtml(t("tools.fileInfo.admin.note"))}</p>
      <p role="status" data-file-info-admin-status>${escapeHtml(current.adminMessage || status?.message || t("tools.fileInfo.admin.checking"))}</p>
      ${["notRegistered", "notFound"].includes(status?.state) ? `<button type="button" class="btn ghost" data-file-info-admin-service="enable">${escapeHtml(t("tools.fileInfo.admin.enable"))}</button>` : ""}
      ${status?.state === "requiresApproval" ? `<button type="button" class="btn ghost" data-file-info-admin-settings>${escapeHtml(t("tools.fileInfo.admin.openSettings"))}</button><button type="button" class="btn ghost" data-file-info-admin-refresh>${escapeHtml(t("tools.fileInfo.admin.refresh"))}</button>` : ""}
      ${status?.state === "enabled" ? `<button type="button" class="btn ghost" data-file-info-admin-service="enable">${escapeHtml(t("tools.fileInfo.admin.update"))}</button>` : ""}
      ${["enabled", "requiresApproval"].includes(status?.state) ? `<button type="button" class="btn ghost" data-file-info-admin-service="disable">${escapeHtml(t("tools.fileInfo.admin.disable"))}</button>` : ""}
    </details>`;
  }
  async function loadAdministratorStatus(snapshot = current, { clearMessage = false } = {}) {
    const sequence = ++adminStatusSequence;
    try {
      const status = await invoke("get_metadata_admin_status");
      if (sequence !== adminStatusSequence || current !== snapshot || !currentScopeMatches()) return;
      snapshot.adminStatus = status;
      if (clearMessage) snapshot.adminMessage = "";
      refresh();
    } catch (error) {
      if (sequence !== adminStatusSequence || current !== snapshot) return;
      snapshot.adminMessage = error.message || String(error); refresh();
    }
  }
  /** @param {boolean} enabled */
  async function changeAdministratorService(enabled) {
    if (propertyBusy || !currentScopeMatches()) return;
    const snapshot = current;
    propertyBusy = true;
    adminStatusSequence++;
    snapshot.propertyKind = "administrator";
    snapshot.propertyRequestId = null;
    snapshot.adminMessage = enabled ? t("tools.fileInfo.admin.enabling") : t("tools.fileInfo.admin.disabling");
    refresh();
    try { snapshot.adminStatus = await invoke("set_metadata_admin_service", { enabled }); snapshot.adminMessage = ""; }
    catch (error) { snapshot.adminMessage = error.message || String(error); }
    finally {
      propertyBusy = false;
      if (current === snapshot) await loadAdministratorStatus(snapshot);
      else if (current) loadCapabilities(current);
    }
  }

  function permissionEditorHtml() {
    if (!current.propertyCapabilities?.permissions || !hasEditableObject()) return "";
    const value = commonRaw(current.entries, entry => entry.mode ?? null);
    const mode = Number.isInteger(value) ? (value & 0o777).toString(8).padStart(3, "0") : "";
    const scopeNote = current.entries.length === 1
      ? t("tools.fileInfo.permissions.scopeSingle")
      : t("tools.fileInfo.permissions.scopeMulti", { count: current.entries.length });
    return `<details class="file-info-permissions file-info-editor" data-file-info-editor="permission"><summary>${escapeHtml(t("tools.fileInfo.permissions.summary"))}</summary>
      <p>${escapeHtml(scopeNote)}</p>
      ${(current.propertyCapabilities.limitations || []).map(text => `<p class="file-info-note">${escapeHtml(text)}</p>`).join("")}
      <label for="file-info-mode">${escapeHtml(t("tools.fileInfo.permissions.modeLabel"))}</label>
      <div class="file-info-permission-controls"><input id="file-info-mode" class="modal-input" type="text" inputmode="numeric" maxlength="3" pattern="[0-7]{3}" autocomplete="off" spellcheck="false" placeholder="${escapeHtml(t("tools.fileInfo.permissions.modePlaceholder"))}" value="${mode}">
      <button type="button" class="btn primary" data-file-info-permissions data-file-info-edit-action="permission">${escapeHtml(t("tools.fileInfo.permissions.apply"))}</button></div>
      ${current.propertyCapabilities.recursivePermissions && current.entries.some(entry => entry.is_dir) ? `<label class="file-info-recursive"><input id="file-info-recursive" type="checkbox">${escapeHtml(t("tools.fileInfo.permissions.recursive"))}</label><p class="file-info-note">${escapeHtml(t("tools.fileInfo.permissions.recursiveNote"))}</p>` : ""}
      ${administratorCheckbox("permission")}
      <button type="button" class="btn ghost" data-file-info-property-cancel="permission"${propertyBusy && current.propertyKind === "permission" ? "" : " hidden"}>${escapeHtml(t("tools.fileInfo.common.cancelEdit"))}</button>
      <p class="file-info-note">${escapeHtml(t("tools.fileInfo.permissions.help"))}</p>
      <p role="status" data-file-info-permission-status>${escapeHtml(current.permissionStatus || "")}</p>
    </details>`;
  }

  function ownershipEditorHtml() {
    if (!current.propertyCapabilities?.ownership || !hasEditableObject()) return "";
    const unchangedPlaceholder = escapeHtml(t("tools.fileInfo.ownership.unchangedPlaceholder"));
    return `<details class="file-info-owner file-info-editor" data-file-info-editor="ownership"><summary>${escapeHtml(t("tools.fileInfo.ownership.summary"))}</summary>
      <p>${escapeHtml(t("tools.fileInfo.ownership.intro"))}</p>
      <div class="file-info-owner-fields"><div><label for="file-info-owner-name">${escapeHtml(t("tools.fileInfo.ownership.ownerLabel"))}</label><input id="file-info-owner-name" class="modal-input" type="text" autocomplete="off" spellcheck="false" placeholder="${unchangedPlaceholder}"></div>
      <div><label for="file-info-group-name">${escapeHtml(t("tools.fileInfo.ownership.groupLabel"))}</label><input id="file-info-group-name" class="modal-input" type="text" autocomplete="off" spellcheck="false" placeholder="${unchangedPlaceholder}"></div></div>
      <p class="file-info-note">${escapeHtml(t("tools.fileInfo.ownership.note"))}</p>
      ${administratorCheckbox("ownership")}
      <button type="button" class="btn primary" data-file-info-ownership data-file-info-edit-action="ownership">${escapeHtml(t("tools.fileInfo.ownership.apply"))}</button>
      <button type="button" class="btn ghost" data-file-info-property-cancel="ownership"${propertyBusy && current.propertyKind === "ownership" ? "" : " hidden"}>${escapeHtml(t("tools.fileInfo.common.cancelEdit"))}</button>
      <p role="status" data-file-info-ownership-status>${escapeHtml(current.ownershipStatus || "")}</p>
    </details>`;
  }

  function providerText(snapshot) {
    let provider = providerBaseLabel(snapshot.provider);
    if (snapshot.provider === "ftps" && snapshot.securityStatus === "plaintext") {
      provider = t("tools.fileInfo.provider.ftpPlain");
    } else if (snapshot.provider === "ftps" && snapshot.securityStatus === "tls_identity_unverified") {
      provider = t("tools.fileInfo.provider.ftpsUnverified");
    } else if (snapshot.provider === "sftp" && snapshot.securityStatus === "sftp_path_best_effort") {
      provider = t("tools.fileInfo.provider.sftpBestEffort");
    }
    return snapshot.profileName ? `${provider} · ${snapshot.profileName}` : provider;
  }

  function eligibleFolders() {
    return current.entries.filter(entry => entry.is_dir && !entry.is_symlink && isEntryNameSafe(entry));
  }

  function calculateActionHtml() {
    const folders = eligibleFolders();
    if (!folders.length) return "";
    const loading = folders.some(entry => entry.directorySize?.status === "loading");
    const measured = folders.some(entry => (
      entry.directorySize && !["loading", "cancelled"].includes(entry.directorySize.status)
    ));
    const label = loading
      ? t("tools.fileInfo.calc.calculating")
      : measured ? t("tools.fileInfo.calc.recalculate") : t("tools.fileInfo.calc.calculate");
    return ` <button class="btn ${measured ? "ghost" : "primary"} small file-info-calculate" type="button"
      data-file-info-calculate${loading ? " disabled" : ""}>${escapeHtml(label)}</button>`;
  }

  function bodyHtml() {
    const entries = current.entries;
    const single = entries.length === 1;
    const unsafe = entries.some(entry => !isEntryNameSafe(entry));
    // Ein verlustbehafteter Anzeigename darf niemals als eindeutiger Dateipfad
    // ausgegeben werden: Zwei verschiedene Byte-Namen können gleich aussehen.
    const path = single && !unsafe
      ? joinPath(current.parent, entries[0].name, current.provider)
      : single
        ? t("tools.fileInfo.unidentifiablePath", { parent: current.parent })
        : current.parent;
    const contained = containedSummary(entries);
    const hardLinks = single && entries[0].hard_links != null
      ? row(t("tools.fileInfo.row.hardLinks"), formatNumber(Number(entries[0].hard_links)))
      : "";
    const folderDetails = entries.filter(entry => entry.is_dir && !entry.is_symlink);
    const detailEntries = entries.length > 1
      ? entries
      : folderDetails.filter(entry => entry.directorySize?.status === "partial");
    return `${single && unsafe ? `<p class="file-info-note">${escapeHtml(t("tools.fileInfo.undecodableTag", { name: entries[0].name }))}</p>` : ""}
    <dl class="file-info-grid">
      ${row(t("tools.fileInfo.row.kind"), selectionKind(entries))}
      ${row(t("tools.fileInfo.row.path"), path)}
      ${row(t("tools.fileInfo.row.location"), providerText(current))}
      ${current.provider === "local" ? "" : row(t("tools.fileInfo.row.session"), current.sessionGeneration == null ? "—" : String(current.sessionGeneration))}
      ${row(t("tools.fileInfo.row.size"), sizeSummary(entries), calculateActionHtml())}
      ${contained == null ? "" : row(t("tools.fileInfo.row.contained"), contained)}
      ${row(t("tools.fileInfo.row.modified"), commonDate(entries, "mtime"))}
      ${row(t("tools.fileInfo.row.created"), commonDate(entries, "created"))}
      ${row(t("tools.fileInfo.row.owner"), commonText(entries, entry => entry.owner))}
      ${row(t("tools.fileInfo.row.group"), commonText(entries, entry => entry.group))}
      ${row(t("tools.fileInfo.row.permissions"), permissionsText(entries))}
      ${hardLinks}
    </dl>
    ${pendingEdit && current !== pendingEdit ? `<button type="button" class="btn ghost" data-file-info-property-cancel="pending">${escapeHtml(t("tools.fileInfo.common.cancelEdit"))} · ${escapeHtml(pendingEdit.entries[0].name)}</button>` : ""}
    ${!current.propertyCapabilities ? `<p class="file-info-note" role="status">${escapeHtml(current.propertyCapabilitiesError || t("tools.fileInfo.loadingCapabilities"))}</p>` : !current.propertyCapabilities.permissions ? `<p class="file-info-note">${(current.propertyCapabilities.limitations || []).map(escapeHtml).join(" ")}</p>` : ""}
    ${permissionEditorHtml()}
    ${ownershipEditorHtml()}
    ${administratorHtml()}
    ${tagEditor.html()}
    ${visibilityEditor.html()}
    ${flagEditors.map(editor => editor.html()).join("")}
    ${commentEditor.html()}
    ${propertyReportHtml("permission", t("tools.fileInfo.report.permission"))}
    ${propertyReportHtml("ownership", t("tools.fileInfo.report.ownership"))}
    ${propertyReportHtml("tags", t("tools.fileInfo.report.tags"))}
    ${propertyReportHtml("visibility", t("tools.fileInfo.report.visibility"))}
    ${propertyReportHtml("locked", t("tools.fileInfo.report.locked"))}
    ${propertyReportHtml("extension", t("tools.fileInfo.report.extension"))}
    ${propertyReportHtml("comments", t("tools.fileInfo.report.comments"))}
    ${detailEntries.length
      ? `<section class="file-info-folders" aria-label="${escapeHtml(t("tools.fileInfo.selectedEntriesAria"))}"><h3>${escapeHtml(entries.length > 1 ? t("tools.fileInfo.section.selection") : t("tools.fileInfo.section.folder"))}</h3><ul>${detailEntries.map(entry => (
        `<li><span>${escapeHtml(entry.name)}</span><span>${escapeHtml(entryDetailText(entry))}</span></li>`
      )).join("")}</ul></section>`
      : ""}
    ${unsafe ? `<p class="file-info-note">${escapeHtml(t("tools.fileInfo.unsafeNamesNote"))}</p>` : ""}
    ${current.provider === "local" ? "" : `<p class="file-info-note">${escapeHtml(t("tools.fileInfo.remoteMetadataNote"))}</p>`}
    ${[...new Set(entries.flatMap(entry => entry.directorySize?.limitations || []))].map(note => `<p class="file-info-note">${escapeHtml(note)}</p>`).join("")}
    ${issueHtml(entries)}`;
  }

  function propertyReportHtml(kind, title) {
    const report = current[`${kind}Report`];
    if (!report) return "";
    const page = current[`${kind}Page`] || 0;
    const pages = Math.max(1, Math.ceil(report.length / 40));
    return `<section class="file-info-permission-report" aria-label="${escapeHtml(t("tools.fileInfo.report.aria", { title }))}" aria-live="polite"><h3>${escapeHtml(title)}</h3>
      <p>${escapeHtml(t("tools.fileInfo.report.summary", { ok: report.filter(row => !row.code).length, total: report.length, page: page + 1, pages }))}</p>
      <ul>${report.slice(page * 40, (page + 1) * 40).map(row => `<li><strong>${escapeHtml(row.name)}</strong>: ${escapeHtml(row.message)}${row.code ? ` (${escapeHtml(row.code)})` : ""}</li>`).join("")}</ul>
      ${pages > 1 ? `<button type="button" class="btn ghost" data-file-info-report="${kind}" data-file-info-permission-page="-1"${page === 0 ? " disabled" : ""}>${escapeHtml(t("tools.common.previous"))}</button><button type="button" class="btn ghost" data-file-info-report="${kind}" data-file-info-permission-page="1"${page + 1 === pages ? " disabled" : ""}>${escapeHtml(t("tools.common.next"))}</button>` : ""}</section>`;
  }

  function refresh() {
    if (!current || !active) return;
    const focused = document.activeElement;
    const restoreBodyFocus = body.contains(focused);
    const editors = [...body.querySelectorAll(".file-info-editor")].map(editor => ({
      kind: editor.dataset.fileInfoEditor, open: editor.open, draft: !editor.querySelector(".file-info-draft").hidden,
      fields: [...editor.querySelectorAll("input, select, textarea")].map(input => ({ id: input.id, value: input.value,
        checked: input.checked, start: input.selectionStart, end: input.selectionEnd })),
      focus: editor.contains(focused) ? focused : null,
    }));
    body.innerHTML = bodyHtml();
    body.onclick = handleBodyClick;
    commentEditor.connect(body);
    // Nur der Aufklappzustand gilt auch für das nächste Objekt. Entwürfe,
    // Rekursion und Administratorfreigabe bleiben an diese Auswahl gebunden.
    for (const editor of body.querySelectorAll(".file-info-editor")) {
      editor.open = expanded.get(editor.dataset.fileInfoEditor) ?? false;
      const hint = document.createElement("p");
      hint.className = "file-info-draft";
      hint.textContent = t("tools.fileInfo.draft");
      hint.hidden = true;
      editor.querySelector("summary").after(hint);
    }
    let restoredEditorFocus = null;
    for (const saved of editors) {
      const editor = body.querySelector(`[data-file-info-editor="${saved.kind}"]`);
      if (!editor) continue;
      editor.open = saved.open;
      editor.querySelector(".file-info-draft").hidden = !saved.draft;
      for (const field of saved.fields) {
        const input = editor.querySelector(`#${field.id}`);
        if (!input) continue;
        input.value = field.value; input.checked = field.checked;
        if (field.start != null) input.setSelectionRange(field.start, field.end);
      }
      if (saved.focus) {
        const old = saved.focus;
        const match = old.id ? editor.querySelector("#" + old.id)
          : [...editor.querySelectorAll("summary, button, [role=status]")].find(node =>
            node.tagName === old.tagName && node.textContent === old.textContent &&
            node.getAttribute("aria-label") === old.getAttribute("aria-label"));
        restoredEditorFocus = match && !match.disabled && !match.hidden ? match : editor.querySelector("summary");
        if (restoredEditorFocus.matches("[role=status]")) restoredEditorFocus.tabIndex = -1;
      }
    }
    if (propertyBusy) for (const control of body.querySelectorAll("button:not([data-file-info-property-cancel]), input, select, textarea")) control.disabled = true;
    if (restoredEditorFocus && !restoredEditorFocus.disabled) {
      restoredEditorFocus.focus({ preventScroll: true });
    } else if (restoreBodyFocus) {
      // Der Größenstart ersetzt den gerade fokussierten Berechnen-Knopf durch
      // seinen deaktivierten Ladezustand. Der Fokus bleibt dann am nächsten
      // bedienbaren Element im Inspektor.
      const target = body.querySelector("[data-file-info-calculate]:not([disabled])")
        || body.querySelector("summary") || body;
      target?.focus({ preventScroll: true });
    }
  }

  function close() {
    if (!body) return false;
    for (const editor of body.querySelectorAll(".file-info-editor")) {
      expanded.set(editor.dataset.fileInfoEditor, editor.open);
    }
    body.onclick = null;
    body.oninput = null;
    body.replaceChildren();
    active = false;
    body = null;
    current = null;
    return true;
  }

  function handleBodyClick(event) {
    const summary = event.target.closest("summary");
    const editor = summary?.parentElement;
    if (editor?.matches("details[data-file-info-editor]")) {
      const snapshot = current;
      const kind = editor.dataset.fileInfoEditor;
      requestAnimationFrame(() => {
        if (!active || current !== snapshot || body.closest("[hidden]")) return;
        const expanded = body.querySelector(`details[data-file-info-editor="${kind}"]`);
        if (expanded?.open) {
          expanded.scrollIntoView({ block: expanded.offsetHeight <= $("#inspector-body").clientHeight ? "nearest" : "start" });
        }
      });
      return;
    }
    const serviceButton = event.target.closest("[data-file-info-admin-service]");
    if (serviceButton) { void changeAdministratorService(serviceButton.dataset.fileInfoAdminService === "enable"); return; }
    if (event.target.closest("[data-file-info-admin-refresh]")) { void loadAdministratorStatus(current, { clearMessage: true }); return; }
    if (event.target.closest("[data-file-info-admin-settings]")) {
      const snapshot = current;
      void invoke("open_metadata_admin_settings").catch(error => { if (current !== snapshot || !active) return; snapshot.adminMessage = error.message || String(error); refresh(); }); return;
    }
    if (event.target.closest("[data-file-info-property-cancel]")) {
      cancelEdit();
      return;
    }
    if (tagEditor.click(event) || visibilityEditor.click(event) || flagEditors.some(editor => editor.click(event)) || commentEditor.click(event)) return;
    const pageButton = event.target.closest("[data-file-info-permission-page]");
    if (pageButton) {
      if (propertyBusy) return;
      const kind = pageButton.dataset.fileInfoReport;
      if (!["permission", "ownership", "tags", "visibility", "comments", "locked", "extension"].includes(kind)) return;
      current[`${kind}Page`] = Math.max(0, Math.min(Math.ceil(current[`${kind}Report`].length / 40) - 1,
        (current[`${kind}Page`] || 0) + Number(pageButton.dataset.fileInfoPermissionPage)));
      refresh();
      const report = body.querySelector(`[data-file-info-report="${kind}"]`)?.closest("section");
      const next = report?.querySelector(`[data-file-info-permission-page="${pageButton.dataset.fileInfoPermissionPage}"]:not([disabled])`)
        || report?.querySelector("[data-file-info-permission-page]:not([disabled])");
      next?.focus({ preventScroll: true });
      return;
    }
    if (event.target.closest("[data-file-info-permissions]")) {
      void changePermissions();
      return;
    }
    if (event.target.closest("[data-file-info-ownership]")) { void changeOwnership(); return; }
    if (!event.target.closest("[data-file-info-calculate]")) return;
    if (!currentScopeMatches()) {
      // Die Pane kann durch `connections-updated` synchron auf einen anderen
      // Endpunkt wechseln, während der Inspektor offen bleibt. Die alte Auswahl
      // darf den einzigen Größenlauf der neuen Pane nicht ersetzen.
      close();
      return;
    }
    const folders = eligibleFolders();
    const recalculate = folders.some(entry => (
      entry.directorySize && !["loading", "cancelled"].includes(entry.directorySize.status)
    ));
    void requestDirectorySizes(current.side, folders.map(entry => entry.name), { recalculate });
  }

  async function changePermissions() {
    if (propertyBusy || !currentScopeMatches()) return;
    const input = $("#file-info-mode");
    if (!(input instanceof HTMLInputElement)) return;
    if (!/^[0-7]{3}$/.test(input.value)) {
      current.permissionStatus = t("tools.fileInfo.permissions.invalidMode");
      $("[data-file-info-permission-status]").textContent = current.permissionStatus;
      input.focus(); return;
    }
    const recursive = Boolean($("#file-info-recursive")?.checked);
    await applyPropertyEdit(
      "permission",
      request => invoke("change_file_permissions", { request }),
      /** @satisfies {import("./file-property-wire.js").PermissionEditFields} */ ({
        mode: input.value, recursive,
        ...($("#file-info-admin-permission")?.checked ? { administrator: true } : {}),
        profileId: current.profileId ?? null, profileRevision: current.profileRevision ?? null,
      }),
      recursive ? t("tools.fileInfo.permissions.progressRecursive") : t("tools.fileInfo.permissions.progress"),
      (entry, row) => {
        if (row.changed) entry.mode = row.mode;
        else if (["outcome_unclear", "plan_drift", "not_found"].includes(row.code)) entry.mode = null;
      },
    );
  }
  async function changeOwnership() {
    if (propertyBusy || !currentScopeMatches()) return;
    const ownerInput = $("#file-info-owner-name");
    const groupInput = $("#file-info-group-name");
    if (!(ownerInput instanceof HTMLInputElement) || !(groupInput instanceof HTMLInputElement)) return;
    const owner = ownerInput.value;
    const group = groupInput.value;
    if (!owner.trim() && !group.trim()) {
      current.ownershipStatus = t("tools.fileInfo.ownership.missingInput");
      $("[data-file-info-ownership-status]").textContent = current.ownershipStatus;
      $("#file-info-owner-name").focus(); return;
    }
    await applyPropertyEdit(
      "ownership",
      request => invoke("change_file_ownership", { request }),
      /** @satisfies {import("./file-property-wire.js").OwnerEditFields} */ ({
        owner, group, ...($("#file-info-admin-ownership")?.checked ? { administrator: true } : {}),
      }),
      t("tools.fileInfo.ownership.progress"),
      (entry, row) => {
        if (row.changed) { entry.owner = row.owner; entry.group = row.group; }
        else if (["outcome_unclear", "plan_drift", "not_found"].includes(row.code)) { entry.owner = null; entry.group = null; }
      },
    );
  }
  /**
   * @template {object} Fields
   * @template {FilePropertyRowWire} Row
   * @param {string} kind
   * @param {(request: FilePropertyEditRequest & Fields) => Promise<Row[]>} sendRequest
   * @param {Fields} fields
   * @param {string} progressText
   * @param {(entry: ReturnType<typeof cloneEntry>, row: Row) => void} [updateEntry]
   */
  async function applyPropertyEdit(kind, sendRequest, fields, progressText, updateEntry = () => {}) {
    if (propertyBusy || !currentScopeMatches()) return;
    const snapshot = current;
    propertyBusy = true;
    pendingEdit = snapshot;
    snapshot.propertyKind = kind;
    const requestId = crypto.randomUUID();
    snapshot.propertyRequestId = requestId;
    if (editProgress) {
      $("#property-edit-status").textContent = progressText;
      editProgress.hidden = false;
    }
    const controls = [...body.querySelectorAll("button:not([data-file-info-property-cancel]), input, select, textarea")].map(control => [control, control.disabled]);
    for (const [control] of controls) control.disabled = true;
    $(`[data-file-info-property-cancel="${kind}"]`).hidden = false;
    snapshot[`${kind}Status`] = progressText;
    const status = $(`[data-file-info-${kind}-status]`);
    status.textContent = progressText; status.tabIndex = -1; status.focus({ preventScroll: true });
    try {
      const report = await sendRequest({
        requestId, provider: snapshot.provider, root: snapshot.parent,
        names: snapshot.entries.filter(isEntryNameSafe).map(entry => entry.name), ...fields,
      });
      for (const row of report) {
        const entry = snapshot.entries.find(entry => entry.name === row.name);
        if (entry) updateEntry(entry, row);
      }
      if (current === snapshot && report.every(row => !row.code)) {
        const hint = body.querySelector(`[data-file-info-editor="${kind}"] .file-info-draft`);
        if (hint) hint.hidden = true;
      }
      snapshot[`${kind}Report`] = report; snapshot[`${kind}Page`] = 0; snapshot[`${kind}Status`] = "";
      const label = kind === "permission" ? t("tools.fileInfo.dock.permission")
        : kind === "tags" ? t("tools.fileInfo.dock.tags")
          : kind === "visibility" ? t("tools.fileInfo.dock.visibility")
            : kind === "comments" ? t("tools.fileInfo.dock.comments")
              : ["locked", "extension"].includes(kind) ? t("tools.fileInfo.dock.flags")
                : t("tools.fileInfo.dock.ownership");
      const dockSummary = t("tools.fileInfo.dock.confirmed", {
        ok: report.filter(row => !row.code).length,
        total: report.length,
        label,
      });
      showDock?.(
        `${escapeHtml(dockSummary)}${report.some(row => row.code === "outcome_unclear") ? ` ${escapeHtml(t("tools.fileInfo.dock.unclearHint"))}` : ""}`,
        { closable: true },
      );
      if (current === snapshot && currentScopeMatches()) refresh();
      // Nur den noch sichtbaren Endpunkt nachladen. Dabei die gerade
      // bestätigte Bilanz und weitere Entwürfe derselben Auswahl erhalten.
      if (scopeMatches(snapshot)) {
        refreshingPane = true;
        await refreshPane?.(snapshot.side);
      }
      return report;
    } catch (error) {
      if (current === snapshot && active) {
        snapshot[`${kind}Status`] = error.message || String(error);
        $(`[data-file-info-${kind}-status]`).textContent = snapshot[`${kind}Status`];
      } else {
        showDock?.(escapeHtml(error.message || String(error)), { closable: true });
      }
    } finally {
      refreshingPane = false;
      pendingEdit = null;
      if (editProgress) editProgress.hidden = true;
      propertyBusy = false;
      if (current === snapshot && active) {
        const restoreFocus = body.contains(document.activeElement);
        for (const [control, disabled] of controls) if (control.isConnected) control.disabled = disabled;
        refresh();
        if (restoreFocus && snapshot[`${kind}Status`]) {
          const failureStatus = $(`[data-file-info-${kind}-status]`);
          failureStatus.tabIndex = -1;
          failureStatus.focus();
          failureStatus.scrollIntoView({ block: "nearest" });
        } else if (restoreFocus) {
          body.querySelector(`[data-file-info-editor="${kind}"] summary`)?.focus({ preventScroll: true });
        }
      } else if (current) loadCapabilities(current);
    }
  }

  function scopeMatches(snapshot) {
    const pane = panes[snapshot.side];
    return Boolean(pane) && !pane.navigationPending
      && pane.provider === snapshot.provider
      && pane.profileId === snapshot.profileId
      && pane.profileRevision === snapshot.profileRevision
      && pane.sessionGeneration === snapshot.sessionGeneration
      && pane.path === snapshot.parent;
  }

  function currentScopeMatches() {
    if (!current || !scopeMatches(current)) return false;
    const selected = selectedEntries(current.side);
    const names = new Set(current.entries.map(entry => entry.name));
    return names.size === current.entries.length && selected.length === names.size
      && selected.every(entry => names.delete(entry.name));
  }

  /** @param {PaneSide} side */
  function open(side, target) {
    close();
    const pane = panes[side];
    const entries = selectedEntries(side).map(cloneEntry);
    if (!pane || !entries.length) return;
    /** @type {FileInformationSnapshot} */
    const snapshot = {
      side,
      provider: pane.provider,
      profileId: pane.profileId,
      profileRevision: pane.profileRevision,
      profileName: pane.profileName,
      securityStatus: pane.securityStatus,
      sessionGeneration: pane.sessionGeneration,
      parent: pane.path,
      entries,
    };
    current = snapshot;
    body = target;
    active = true;
    body.setAttribute("role", "region");
    body.setAttribute("aria-label", entries.length === 1
      ? t("tools.fileInfo.modalTitleSingle", { name: entries[0].name })
      : t("tools.fileInfo.modalTitleMulti", { objects: tn("tools.fileInfo.count.objects", entries.length) }));
    body.tabIndex = -1;
    body.oninput = event => {
      const editor = event.target.closest(".file-info-editor");
      if (!editor || event.target.matches("#file-info-recursive, [id^=file-info-admin-]")) return;
      const hint = editor.querySelector(".file-info-draft");
      if (hint.hidden) {
        hint.hidden = false;
        if (editor.offsetHeight <= $("#inspector-body").clientHeight) editor.scrollIntoView({ block: "nearest" });
        else event.target.scrollIntoView({ block: "nearest" });
      }
    };
    refresh();
    if (!propertyBusy) loadCapabilities(snapshot);
  }

  /** @param {FileInformationSnapshot} snapshot */
  function loadCapabilities(snapshot) {
    void invoke("get_file_property_capabilities", { provider: snapshot.provider }).then(capabilities => {
      if (current !== snapshot || !active || !currentScopeMatches()) return;
      snapshot.propertyCapabilities = capabilities;
      refresh();
      if (capabilities.administration) void loadAdministratorStatus(snapshot);
      if (capabilities.tags) void tagEditor.load();
      if (capabilities.visibility) void visibilityEditor.load();
      if (capabilities.nativeFlags) for (const editor of flagEditors) void editor.load();
    }).catch(error => {
      if (current !== snapshot || !active) return;
      snapshot.propertyCapabilitiesError = error.message || String(error);
      refresh();
    });
  }

  function onDirectorySizeChange(side, entries) {
    if (!current || side !== current.side) return;
    if (!currentScopeMatches()) {
      close();
      return;
    }
    const changed = new Map(Array.from(entries, entry => [entry.name, entry]));
    let refreshNeeded = false;
    for (const entry of current.entries) {
      const updated = changed.get(entry.name);
      if (!updated) continue;
      entry.directorySize = cloneEntry(updated).directorySize;
      refreshNeeded = true;
    }
    if (refreshNeeded) refresh();
  }

  return {
    close, onDirectorySizeChange, open, refresh,
    retainsSelection: side => refreshingPane && current === pendingEdit && current?.side === side && currentScopeMatches(),
  };
}

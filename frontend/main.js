// Verbindet Ansichten, Tauri-Ereignisse und Befehle der App.
import { showFileHistory } from "./file-history.js";
import { initWingMark } from "./wing-marks.js";
import { createWorkspaceTools } from "./workspace-tools.js";
import { showCommands } from "./command-search.js";
import { createAnalysisTools } from "./analysis-tools.js";
import { wireWindowControls } from "./window-controls.js";
import { wireToolbar } from "./toolbar.js";
import { createArchiveExtractUi } from "./archive-extract-ui.js";
import { metadataClassLabels } from "./metadata-labels.js";
import { createArchiveReadUi } from "./archive-read-ui.js";
import { createArchivePackUi } from "./archive-pack-ui.js";
import { wireFileDrops } from "./file-drops.js";
import { createDuplicateActions } from "./duplicate-actions.js";

import { invoke } from "./tauri-api.js";
import { desktopPreferences } from "./desktop-preferences-api.js";
import { applyDomTranslations, initI18n, t, tn } from "./i18n.js";
import { createBatchRenameUi } from "./batch-rename-ui.js";
import { createBidirectionalUi } from "./bidirectional-ui.js";
import { createContextMenu } from "./context-menu.js";
import { createConnectionsUi } from "./connections-ui.js";
import { createDevicesUi } from "./devices-ui.js";
import { createConnectionEditors } from "./connection-editors.js";
import { createFileActions } from "./file-actions.js";
import { createFileClipboard, isMac } from "./file-clipboard.js";
import { createFilePreviewUi } from "./file-preview.js";
import { createNameSearchUi } from "./name-search-ui.js";
import { createFileInformationUi } from "./file-information.js";
import { createFavoritesUi } from "./favorites-ui.js";
import { createEventController } from "./event-controller.js";
import { createInputController } from "./input-controller.js";
import { createOperationUi } from "./operation-ui.js";
import { createNetworkDiscoveryUi } from "./network-discovery-ui.js";
import { createOneWaySyncUi } from "./one-way-sync-ui.js";
import { createLocalSyncUi } from "./local-sync-ui.js";
import { createPaneController } from "./pane-controller.js";
import { paneEndpoint } from "./pane-endpoint.js";
import { choiceModal, onModalKeyDown } from "./modal.js";
import { byteUnitsMode, initByteUnits, setByteUnits } from "./byte-units.js";
import { createInspector } from "./inspector.js";
import { glyph } from "./glyphs.js";
import { initTheme, setTheme, themePreference } from "./theme.js";
import { createPlanView } from "./plan-view.js";
import { createQueueUi } from "./queue-ui.js";
import { createRecoveryUi } from "./recovery-ui.js";
import { createQuarantineUi } from "./quarantine-ui.js";
import { createRemoteEditUi } from "./remote-edit-ui.js";
import { createRealModeUi } from "./real-mode-ui.js";
import { initSidebarSections } from "./sidebar-sections.js";
import { initSplitter } from "./splitter.js";
import { createSyncView } from "./sync-view.js";
import { syncHost, syncRemotePath } from "./sync-route.js";
import { createSyncJobsUi } from "./sync-jobs-ui.js";
import { createSettingsUi } from "./settings-ui.js";
import { createUpdateUi, supportsAutomaticUpdates } from "./update-ui.js";
import { localFolderSizesEnabled } from "./view-options.js";
import {
  $, $$,
  digestHex,
  errCode,
  errText,
  escapeHtml,
  fmtDate,
  isEntryNameSafe,
  joinPath,
} from "./ui-utils.js";

// -------------------------------------------------------------------------
// Zustand
// -------------------------------------------------------------------------
/** @type {import("./window-session-wire.js").PaneSide} */
let activeSide = "left";
let operationRunning = false;
let startupQueueErrorActive = false;
const activityOwners = new Set();
let realModeUi = null;
let localSyncUi = null;
let fileInformationUi = null;
let settingsUi = null;

function changeTheme(preference) {
  if (settingsUi) {
    setTheme(preference);
    return settingsUi.set({ theme: preference });
  }
  return setTheme(preference);
}

function changeByteUnits(mode) {
  if (settingsUi) {
    applyByteUnits(mode);
    return settingsUi.set({ byteUnits: mode });
  }
  return applyByteUnits(mode);
}

function isRunning() {
  return operationRunning || activityOwners.size > 0;
}

function isBrowsingBlocked() {
  return activityOwners.size > 0;
}

function setOperationRunning(value) {
  operationRunning = Boolean(value);
}

/** Reserviert eine eigene Aktivitätsgrenze. Das zurückgegebene Ende entfernt nur
 * diesen Besitzer und kann deshalb keinen parallel gemeldeten Queue-Lauf freigeben. */
function beginActivity(owner) {
  if (isRunning()) return null;
  const token = Symbol(owner);
  activityOwners.add(token);
  $("#app").classList.add("activity-locked");
  let active = true;
  return () => {
    if (!active) return false;
    active = false;
    const removed = activityOwners.delete(token);
    $("#app").classList.toggle("activity-locked", activityOwners.size > 0);
    return removed;
  };
}

/** Bietet auf macOS den stabilen Terminalbefehl an, sobald die App aus einem
 * Programme-Ordner läuft. Der Backendzustand enthält absichtlich keine Pfade. */
async function offerCliInstall() {
  let status;
  try {
    status = await invoke("cli_install_status");
  } catch (error) {
    // Nur „auf dieser Plattform nicht vorhanden“ ist ein normaler stiller
    // Zustand. Konfigurations-, Rechte- und Dateisystemfehler müssen sichtbar sein.
    if (errCode(error) !== "unavailable") showError(t("ws.cli.errorTitle"), error);
    return;
  }
  if (status?.state !== "offer") return;

  const choice = await choiceModal(
    t("ws.cli.installTitle"),
    `<p>${escapeHtml(t("ws.cli.installBody1", { cmd: "\u0001" })).replace("\u0001", "<code>doppeldecker-cli</code>")}</p>` +
      `<p>${escapeHtml(t("ws.cli.installBody2", { dir: "\u0001" })).replace("\u0001", "<code>/usr/local/bin</code>")}</p>`,
    [
      { label: t("ws.cli.later"), value: "later", cls: "ghost" },
      { label: t("ws.cli.decline"), value: "decline", cls: "ghost" },
      { label: t("ws.cli.install"), value: "install", cls: "primary" },
    ],
  );
  if (choice === "decline") {
    try {
      await invoke("decline_cli_install");
    } catch (error) {
      showError(t("ws.cli.errorTitle"), error);
    }
    return;
  }
  if (choice !== "install") return;
  try {
    await invoke("install_cli");
    showDock(
      `<span class="pill add">${escapeHtml(t("ws.cli.readyPill"))}</span>${escapeHtml(t("ws.cli.readyBody", { cmd: "\u0001" })).replace("\u0001", "<code>doppeldecker-cli</code>")}`,
      { closable: true },
    );
  } catch (error) {
    showError(t("ws.cli.errorTitle"), error);
  }
}

let bidirectionalUi = null;
function discardRealPreparation() {
  return Promise.all([realModeUi?.discard(), localSyncUi?.discard(), bidirectionalUi?.discard()]);
}

const syncView = createSyncView({
  discardPreparation: discardRealPreparation,
  endpoints: currentSourceTarget,
  displayEndpoints: currentSyncRoute,
  onDirectionChanged: () => {
    invalidateQuarantineBadge();
    refreshQuarantineBadge();
  },
  onMetadataChanged: () => updateMetadataNote(),
  remoteSyncContext: () => remoteSyncContext(),
  running: isRunning,
});
const syncTargetSide = () => (syncView.direction() === "rl" ? "left" : "right");

let connectionsUi;
const {
  acceptEvent: acceptOperationEvent,
  bindContext: bindOperationContext,
  dockRevision,
  end: endProgressUi,
  showDock,
  showDownloadPreparation,
  startFile: startOpUi,
  startSync: startProgressUi,
  update: onProgress,
} = createOperationUi({
  captureEndpoints: () => ["left", "right"].map(side => {
    const { provider, profileId, profileRevision, path } = panes[side];
    return { provider, profileId, profileRevision, path };
  }),
  planSummaryHtml: plan => planSummaryHtml(plan),
  setRunning: setOperationRunning,
});

/** Einheitliche Fehleranzeige im Dock (ersetzt die früher ~20-fach duplizierte
 *  showDock-Fehlerzeile).
 * @param {string} label
 * @param {unknown} e
 */
function showError(label, e, { foldDetails = false } = {}) {
  // Das Backend akzeptiert für das Log nur einen kurzen Kontext und stabilen Code.
  // Der Fehlertext selbst kann Providerantworten oder Pfade enthalten und wird nie
  // an den Logger gesendet.
  void invoke("record_app_error", {
    context: label,
    code: errCode(e) ?? "app",
  }).catch(() => {});
  // Wartet der Auftrag auf eine Bestätigung, führt ein Knopf direkt dorthin. Die
  // Queue hängt sonst nur an einem kleinen Symbol im Seitenleistenkopf; im
  // GUI-Test vom 2026-09-04 war der Weg dorthin nicht zu finden. Erkannt wird der
  // Fall am stabilen Code, nie am deutschen Text.
  const wartetAufBestaetigung = errCode(e) === "queue_confirmation_required";
  const aktion = wartetAufBestaetigung
    ? `<button class="dock-action" type="button" data-dock-action="open-queue">${escapeHtml(t("ws.main.openQueue"))}</button>`
    : "";
  const text = errText(e);
  const preview = Array.from(text).slice(0, 180).join("");
  const content = foldDetails
    ? `${escapeHtml(preview)}${preview.length < text.length ? "…" : ""}<div class="quarantine-meta">${escapeHtml(t("ws.main.unclearMeta"))}</div><details class="operation-error-details"><summary>${escapeHtml(t("ws.main.fullErrorDetails"))}</summary><div class="operation-error-body">${escapeHtml(text)}</div></details>`
    : escapeHtml(text);
  return showDock(
    `<span class="pill delete">${escapeHtml(label)}</span>${content}${aktion}`,
    { closable: true },
  );
}

const paneController = createPaneController({
  activate: setActive,
  changeByteUnits,
  direction: syncView.direction,
  targetSide: syncTargetSide,
  discardRealPreparation,
  hideContextMenu: (...args) => hideContextMenu(...args),
  invalidateQuarantineBadge: (...args) => invalidateQuarantineBadge(...args),
  onDirectorySizeChange: (...args) => fileInformationUi?.onDirectorySizeChange(...args),
  navigateFolder: (...args) => workspaceTools.navigate(...args),
  onPanesChanged: () => { workspaceTools.changed(); filePreviewUi?.invalidateSelection(); syncView.onPanesChanged(); inspector.update(); },
  onSelectionChanged: side => { filePreviewUi?.invalidateSelection(side); if (side === activeSide) { inspector.update(); workspaceTools.updateToolbar(); } },
  availableSpace: pane => devicesUi.spaceForPane(pane),
  onStateChanged: () => settingsUi?.rememberSoon(),
  onGlobalPreferenceChange: patch => settingsUi?.set(patch),
  running: isBrowsingBlocked,
  resolveProfile: (protocol, profileId) => connectionsUi?.profileLocation(protocol, profileId),
  refreshQuarantineBadge: (...args) => refreshQuarantineBadge(...args),
  renderConnections: (...args) => renderConnections(...args),
  showDock,
  showError,
  showContextMenu: (...args) => showContextMenu(...args),
});
const {
  back,
  clearSelection,
  changeLocalFolderSizes,
  disablePane,
  invalidateProfileTabs,
  focusPath,
  forward,
  goHome,
  goUp,
  loadPane,
  moveCursor,
  moveCursorTo,
  onDirectorySizeDone,
  onDirectorySizeError,
  onDirectorySizeResult,
  openCursor,
  openViewOptions,
  optionId,
  pageSize,
  paneRowHeight,
  panes,
  refresh,
  refreshColumnDefaults,
  renderRows,
  selectAll,
  setPaneLocation,
  setSort,
  startDirectorySizes,
  swapPanes,
  toggleHidden,
  typeAhead,
  updateProfileName,
  wirePane,
} = paneController;

const devicesUi = createDevicesUi({
  activeSide: () => activeSide,
  onSpaceChanged: paneController.refreshPaneStatus,
  disablePane,
  panes,
  setPaneLocation,
  showDock,
  showError,
});

const updateUi = createUpdateUi({
  beginActivity,
  running: isRunning,
  showDock,
  showError,
});


// -------------------------------------------------------------------------
// Pane-Aktivierung
// -------------------------------------------------------------------------
/** @param {import("./window-session-wire.js").PaneSide} side */
function setActive(side, { focus = true } = {}) {
  const changed = activeSide !== side;
  activeSide = side;
  if (changed) { inspector.update(); workspaceTools.updateToolbar(); }
  for (const s of ["left", "right"]) panes[s].el.classList.toggle("active", s === side);
  if (focus) panes[side].listing.focus();
  settingsUi?.rememberSoon();
}

/**
 * Größeneinheit umschalten (Menü „Darstellung"). Die Wahl ändert nur die
 * Schreibweise, nie einen Wert. Sichtbar wirkt sie sofort in den Panes; bereits
 * gerenderte Nebenansichten (Plan, Queue, Quarantäne) zeigen die neue Einheit beim
 * nächsten Öffnen — sie werden dafür bewusst nicht im Hintergrund neu aufgebaut.
 */
function applyByteUnits(mode, persist = true) {
  setByteUnits(mode, persist);
  inspector.refresh();
  for (const side of ["left", "right"]) {
    refreshColumnDefaults(side);
    renderRows(side);
  }
  devicesUi.render();
}

// -------------------------------------------------------------------------
// Datei-Operationen (Kopieren/Verschieben/Papierkorb/Umbenennen/Neuer Ordner)
// Laufen über die Sicherheitsschicht im Kern; Löschen geht in den Papierkorb
// (recoverable). Vor dem Überschreiben wird immer gefragt.
// -------------------------------------------------------------------------

let spaceRefreshFrame = null;
function refreshLocalSpace() {
  if (spaceRefreshFrame != null) return;
  spaceRefreshFrame = requestAnimationFrame(() => {
    spaceRefreshFrame = null;
    void devicesUi.load({ silent: true });
  });
}

const fileActions = createFileActions({
  panes,
  refreshLocalSpace,
  dockRevision,
  activeSide: () => activeSide,
  running: isRunning,
  enqueueBlocked: isBrowsingBlocked,
  loadPane,
  showDock,
  showDownloadPreparation,
  showError,
});
const selectedEntries = (side) => fileActions.selectedEntries(side);
const duplicateActions = createDuplicateActions({ panes, activeSide: () => activeSide,
  selectedEntries, blocked: isBrowsingBlocked, showDock, showError });
const duplicateSelection = side => duplicateActions.duplicate(side);
const archivePackUi = createArchivePackUi({ panes, activeSide: () => activeSide, selectedEntries,
  blocked: isBrowsingBlocked, showDock, showError });
const archivePackSelection = side => archivePackUi.open(side);
const archiveExtractUi = createArchiveExtractUi({ panes, activeSide: () => activeSide, selectedEntries,
  blocked: isBrowsingBlocked, showDock, showError });
const archiveExtractSelection = (side = activeSide) => panes[side].provider === "local"
  ? archiveExtractUi.open(side)
  : archiveReadUi.open(side, { extractAll: true });

const refreshBothPanes = context => fileActions.refreshBothPanes(context);
const transferToOther = (kind) => fileActions.transferToOther(kind);
const trashSelection = () => fileActions.trashSelection();
const renameCursor = () => fileActions.renameCursor();
const newFolder = () => fileActions.newFolder();
const fileClipboard = createFileClipboard({ panes, activeSide: () => activeSide,
  selectedEntries, fileActions, blocked: isBrowsingBlocked, showDock, showError });
for (const event of ["copy", "cut", "paste"]) document.addEventListener(event, fileClipboard.onNativeEvent);
fileInformationUi = createFileInformationUi({
  panes,
  selectedEntries,
  requestDirectorySizes: startDirectorySizes,
  refreshPane: side => loadPane(side, panes[side].path, { push: false, preserveView: true, passive: true }),
  showDock,
});
function showInformation(side) {
  if (side !== activeSide) setActive(side);
  inspector.openInformation();
}
const showViewOptions = side => openViewOptions(side);

const filePreviewUi = createFilePreviewUi({
  panes, selectedEntries, endpointFor: paneEndpoint, showDock, showError,
  showInspectorInformation: () => inspector.openInformation(),
});
const showPreview = side => filePreviewUi.open(side);
const inspector = createInspector({
  panes, activeSide: () => activeSide, selectedEntries, fileInformationUi,
  move: delta => paneController.moveCursor(activeSide, delta, false),
  blocked: () => isBrowsingBlocked() || syncView.isOpen(),
  resize: () => {
    for (const side of ["left", "right"]) renderRows(side);
    if (!$("#inspector").hidden) paneController.scrollCursorIntoView(activeSide);
  },
});
const archiveReadUi = createArchiveReadUi({ panes, selectedEntries, showDock, blocked: isBrowsingBlocked, extractSelectionReady: (side, response) => archiveExtractUi.openPrepared(side, response) });
const showArchiveRead = side => archiveReadUi.open(side);
const analysisTools = createAnalysisTools({
  panes, selectedEntries, activeSide: () => activeSide, activate: setActive,
  blocked: () => isBrowsingBlocked() || syncView.isOpen(), showDock,
  openFolder: (side, path) => loadPane(side, path),
  reveal: (side, item) => paneController.revealEntry(side, item.parent, item.name, true),
  revealSelection: async (side, parent, files, handoff) => {
    const found = await paneController.revealAnalysisSelection(side, parent, files, handoff);
    if (found != null && found !== files.length) {
      showDock(escapeHtml(t("tools.analysis.handOffChanged", { found, requested: files.length })), { closable: true });
    }
  },
});
const nameSearchUi = createNameSearchUi({
  panes, endpoint: paneEndpoint, activate: setActive,
  captureCopyTarget: fileActions.capturePasteTarget,
  copyHits: fileActions.copySearchPaths,
  inspect: showInformation,
  showError,
  revealHit: async (side, parent, name, isHidden) => {
    if (!await paneController.revealEntry(side, parent, name, isHidden)) return false;
    if (!selectedEntries(side).some(entry => entry.name === name && isEntryNameSafe(entry))) {
      throw new Error(t("tools.nameSearch.hitMissing", { name }));
    }
    return true;
  },
});
for (const side of ["left", "right"]) {
  $(`.pane[data-side="${side}"] .pane-search`).addEventListener("click", () => nameSearchUi.open(side));
}
const batchRenameUi = createBatchRenameUi({ panes, selectedEntries, endpointFor: paneEndpoint, showDock, refreshPanes: refreshBothPanes });
const showBatchRename = side => batchRenameUi.open(side);

/** @param {"left" | "right"} side
 * @returns {import("./file-opening-wire.js").DiffFileRequestWire | null}
 */
function selectedDiffFile(side) {
  const pane = panes[side];
  const [entry] = selectedEntries(side);
  if (selectedEntries(side).length !== 1 || !entry || entry.is_dir || !isEntryNameSafe(entry)) return null;
  return { endpoint: paneEndpoint(pane), path: joinPath(pane.path, entry.name, pane.provider), name: entry.name };
}

function canCompareFiles() { return Boolean(selectedDiffFile("left") && selectedDiffFile("right")); }

async function compareFiles() {
  const left = selectedDiffFile("left");
  const right = selectedDiffFile("right");
  if (!left || !right) {
    showDock(`<span class="pill warn">${escapeHtml(t("ws.events.diffError"))}</span>${escapeHtml(t("ws.main.compareInvalidSelection"))}`, { closable: true });
    return;
  }
  try {
    // Das fenstergebundene Terminalevent kommt vor dem nächsten Queueworker.
    // Die Command-Antwort darf dessen neuere Anzeige nicht wieder überschreiben.
    await invoke("compare_files", { request: { left, right } });
  } catch (error) { showError(t("ws.events.diffError"), error); }
}

/** @param {import("./window-session-wire.js").PaneStartLocationWire} pane */
function paneStartLocation(pane) {
  return {
    provider: pane.provider,
    profileId: pane.profileId,
    profileRevision: pane.profileRevision,
    profileName: pane.profileName,
    path: pane.path,
  };
}

/** @param {import("./window-session-wire.js").PaneStartLocationWire} pane */
function paneSessionLocation(pane) {
  // codereview-ok: Der Sitzungsvertrag speichert absichtlich nur Endpunkt-ID,
  // Revision und Pfad. Nach dem Löschen eines Profils ist dessen ID der sichere
  // Fallback; ein alter Anzeigename dürfte keinen fortbestehenden Treffer vortäuschen (2026-09-12).
  const { profileName, ...location } = paneStartLocation(pane);
  return location;
}

async function newWindow() {
  // Beide Orte werden synchron eingefroren. Würden wir sie erst nach dem
  // Default-Abruf lesen, könnte eine Navigation im alten Fenster unbemerkt den
  // Startzustand des neuen Fensters verändern.
  const frozen = {
    left: paneStartLocation(panes.left),
    right: paneStartLocation(panes.right),
  };
  try {
    const needsDefaults = ["left", "right"].filter(
      side => frozen[side].provider === "local" && !frozen[side].path,
    );
    const defaults = needsDefaults.length ? await invoke("default_dirs") : null;
    /** @param {import("./window-session-wire.js").PaneSide} side
     * @returns {import("./window-session-wire.js").PaneStartLocationWire}
     */
    const location = side => needsDefaults.includes(side)
      ? { provider: "local", profileId: null, profileRevision: null,
        profileName: null, path: defaults[side] }
      : frozen[side];
    await invoke("new_app_window", {
      left: location("left"),
      right: location("right"),
    });
  } catch (error) {
    showError(t("ws.main.newWindowError"), error);
  }
}

const {
  add: addFavorite,
  load: loadFavorites,
  wire: wireFavorites,
  importFromFinder: importFinderFavorites,
} = createFavoritesUi({
  activeSide: () => activeSide,
  panes,
  resolveProfile: (protocol, profileId) => connectionsUi?.profileLocation(protocol, profileId),
  setPaneLocation,
  showDock,
  showError,
});

connectionsUi = createConnectionsUi({
  activeSide: () => activeSide,
  panes,
  disablePane,
  invalidateProfileTabs,
  setPaneLocation,
  showError,
  updateProfileName,
});
const renderConnections = (...args) => connectionsUi.render(...args);
/** @param {import("./connection-profile-api.js").SaveProfileArgs} args */
const saveConnectionProfile = (...args) => connectionsUi.save(...args);
let loadingConnections = null;
const loadConnections = () => {
  // CLI und GUI teilen dieselben atomar geschriebenen Profildateien. Während eines
  // laufenden Abrufs bündelt dieser Promise weitere Fokusereignisse, damit nie zwei
  // Profilladevorgänge gegeneinander rendern.
  if (!loadingConnections) {
    loadingConnections = connectionsUi.loadAll().finally(() => {
      loadingConnections = null;
    });
  }
  return loadingConnections;
};
const { openDiscoveredService, openProfileEditor, openProtocolPicker } = createConnectionEditors({
  digestHex,
  reloadProfiles: loadConnections,
  saveProfile: saveConnectionProfile,
  showDock,
  showError,
});
const networkDiscoveryUi = createNetworkDiscoveryUi({
  onEnabledChange: enabled => settingsUi?.set({ networkDiscovery: enabled }),
  openService: openDiscoveredService,
  showError,
});
function wireConnections() {
  connectionsUi.wire({
    editProfile: openProfileEditor,
    openPicker: openProtocolPicker,
    openQuarantine: () => openQuarantineManager(),
    openQueue: () => openQueueManager(),
  });
}

// -------------------------------------------------------------------------
// Persistente Operations-Queue
// -------------------------------------------------------------------------
const quarantineUi = createQuarantineUi({
  currentSourceTarget,
  refreshPanes: refreshBothPanes,
  running: isRunning,
  showDock,
  showError,
});
const {
  closeModal: closeQuarantineModal,
  invalidateBadge: invalidateQuarantineBadge,
  open: openQuarantineManager,
  refreshBadge: refreshQuarantineBadge,
  setRetentionDays: setQuarantineRetentionDays,
  showModal: showQuarantineModal,
} = quarantineUi;

bidirectionalUi = createBidirectionalUi({
  panes,
  describePane: describeSyncPane,
  showPreview: syncView.showBidirectionalPreview,
  dockRevision,
  syncScope,
  realRunActive: () => realModeUi?.isActive() ?? false,
  running: isRunning,
  startRun: label => startOpUi(label),
  endRun: () => endProgressUi(),
  showDock,
  showError,
});
const doBidirectionalSync = () => bidirectionalUi.run();
const recoverBidirectionalQueueEntry = entry => bidirectionalUi.recoverQueueEntry(entry);

const {
  applySnapshot: applyQueueSnapshot,
  close: closeQueueManager,
  open: openQueueManager,
  refresh: refreshQueue,
  settleGeneratedSource,
} = createQueueUi({
  closeModal: closeQuarantineModal,
  queueErrorActive: () => startupQueueErrorActive,
  realRunActive: () => realModeUi?.isActive() ?? false,
  recoverBidirectional: recoverBidirectionalQueueEntry,
  showDock,
  showError,
  showModal: showQuarantineModal,
  startFileProgress: startOpUi,
  startSyncProgress: startProgressUi,
  resumeGeneratedUpload: entry => fileActions.resumeGeneratedUpload(entry),
  showGeneratedSource: (operationId, path) => paneController.showGeneratedSource(activeSide, operationId, path),
  closeCleanedGeneratedSources: paneController.closeCleanedGeneratedSources,
});

const recoveryUi = createRecoveryUi({
  openQueue: openQueueManager,
  inspectQuarantine: quarantineUi.inspection,
});
$("#queue-recovery").addEventListener("click", () => {
  closeQueueManager();
  recoveryUi.open();
});

// Ein einziger Handler am Container statt eines Handlers je Meldung: `showDock`
// ersetzt seinen Inhalt bei jedem neuen Ereignis. Ein direkt am Knopf angehängter
// Handler überlebt nur, solange dieselbe Fehleranzeige ihn neu setzt — rendert
// eine andere Stelle das Dock neu, bliebe ein sichtbarer, aber toter Knopf übrig.
$("#dock-summary").addEventListener("click", event => {
  const saved = event.target.closest("[data-saved-run]");
  if (saved) return void quarantineUi.openSavedRun(saved.dataset.savedRun);
  const queueButton = event.target.closest("[data-dock-action=\"open-queue\"]");
  if (queueButton) {
    void openQueueManager(queueButton.dataset.operationId || null);
  }
});

// -------------------------------------------------------------------------
// Kontextmenü (Rechtsklick)
// -------------------------------------------------------------------------
const contextMenu = createContextMenu({
  selectedEntries,
  pane: (side) => panes[side],
  open: openCursor,
  preview: showPreview,
  archiveRead: showArchiveRead,
  batchRename: showBatchRename,
  addFavorite,
  transfer: transferToOther,
  resumableCopy: fileActions.resumableCopy,
  canResumeCopy: fileActions.canResumeCopy,
  duplicate: duplicateSelection,
  archivePack: archivePackSelection,
  archiveExtract: archiveExtractSelection,
  clipboardCopy: side => fileClipboard.copy(false, side),
  clipboardCut: side => fileClipboard.copy(true, side),
  clipboardPaste: (side, move = false) => fileClipboard.paste(move, side),
  isMac,
  rename: renameCursor,
  trash: trashSelection,
  newFolder,
  information: showInformation,
  viewOptions: showViewOptions,
  analysisTools,
  canCompare: canCompareFiles,
  compare: compareFiles,
});
const hideContextMenu = (restoreFocus = false) => contextMenu.hide(restoreFocus);
const showContextMenu = (side, x, y, keyboard = false) => contextMenu.show(side, x, y, keyboard);

const workspaceTools = createWorkspaceTools({
  controller: paneController, activeSide: () => activeSide, showDock, showError,
  blocked: () => isBrowsingBlocked() || syncView.isOpen() || !$("#modal").hidden,
  openPair: pair => openSyncJob(pair, { foldersOnly: true }),
});
const { onKeyDown, onMenu } = createInputController({
  workspaceTools,
  showCommands: help => showCommands(onMenu, help),
  showHistory: () => showFileHistory({ refresh: refreshBothPanes, showError, showDock }),
  browsingBlocked: isBrowsingBlocked,
  clipboard: fileClipboard,
  addTab: side => paneController.addTab(side),
  closeTab: side => paneController.closeTab(side),
  cycleTab: (side, offset) => paneController.cycleTab(side, offset),
  activeSide: () => activeSide,
  back,
  clearSelection,
  checkForUpdates: updateUi.check,
  compareFiles,
  focusConnections: () => { workspaceTools.revealConnections(); connectionsUi.focusProfiles(); },
  focusFilter: paneController.focusFilter,
  toggleInspector: inspector.toggle,
  inspectorKey: inspector.handleKey,
  focusPath,
  forward,
  goHome,
  goUp,
  hideContextMenu,
  importFinderFavorites,
  moveCursor,
  moveCursorTo,
  newFolder,
  newWindow,
  openCursor,
  showPreview,
  showArchiveRead,
  showBatchRename,
  openQuarantineManager,
  openRecovery: recoveryUi.open,
  optionId,
  pageSize,
  paneRowHeight,
  panes,
  refresh,
  renameCursor,
  running: isRunning,
  selectAll,
  setActive,
  setByteUnits: changeByteUnits,
  setSort,
  setTheme: changeTheme,
  showPreferences: () => settingsUi?.open(),
  showContextMenu,
  showInformation,
  showNameSearch: side => nameSearchUi.open(side),
  showAnalysis: (mode, side) => analysisTools.open(mode, side),
  showViewOptions,
  swapPanes,
  syncView,
  toggleHidden,
  transferToOther,
  resumableCopy: fileActions.resumableCopy,
  duplicateSelection,
  archivePackSelection,
  archiveExtractSelection,
  trashSelection,
  typeAhead,
});

const remoteEditUi = createRemoteEditUi({ showDock, showError, refreshQueue });

const eventController = createEventController({
  onRemoteOpened: snapshot => remoteEditUi.onOpened(snapshot),
  onOperationContext: context => fileClipboard.onContext(context),
  onFileOperationDone: (summary, failed) => {
    if (!failed) settleGeneratedSource(summary.operationId);
    fileClipboard.onDone(summary, failed);
  },
  acceptOperationEvent,
  bindOperationContext,
  startFileProgress: startOpUi,
  applyQueueSnapshot,
  endProgress: endProgressUi,
  finishRealRun: () => realModeUi?.finishActive(),
  metadataReportHtml,
  onMenu,
  onProgress,
  onDirectorySizeDone,
  onDirectorySizeError,
  onDirectorySizeResult,
  refreshPanes: refreshBothPanes,
  refreshQuarantine: refreshQuarantineBadge,
  refreshQueue,
  onConnectionsUpdated: update => connectionsUi.handleConnectionUpdate(update),
  reloadPanes: refreshBothPanes,
  reloadTargetPane: context => {
    if (context) return refreshBothPanes(context);
    const side = syncTargetSide();
    return loadPane(side, panes[side].path, { push: false });
  },
  setRunning: setOperationRunning,
  showDock,
  showError,
});
const wireEvents = () => eventController.wire();

// -------------------------------------------------------------------------
// Sync (Vorschau / Testlauf)
// -------------------------------------------------------------------------
function currentSourceTarget() {
  // „In beide Richtungen" hat keine Rollen; die Chips zeigen dann links zuerst.
  const dstSide = syncTargetSide();
  const srcSide = dstSide === "left" ? "right" : "left";
  return { source: panes[srcSide].path, target: panes[dstSide].path, sourcePane: panes[srcSide], targetPane: panes[dstSide] };
}

function describeSyncPane(pane) {
  const { provider, profileId, profileName, securityStatus, path } = pane;
  if (provider === "local") return { provider, path };
  const profile = connectionsUi?.profileLocation(provider, profileId);
  return {
    provider,
    profileName: profileName || profile?.profileName || profileId,
    securityStatus: securityStatus ?? profile?.securityStatus,
    host: profile?.connectionOrigin || syncHost(profile?.connectionHost, profile?.connectionPort),
    path: syncRemotePath(profile?.connectionRoot, path, profile?.connectionShare),
  };
}

function currentSyncRoute() {
  const direction = syncView.direction();
  const left = describeSyncPane(panes.left);
  const right = describeSyncPane(panes.right);
  return { direction, left, right, source: direction === "rl" ? right : left, target: direction === "rl" ? left : right };
}

function remoteSyncContext() {
  const current = currentSourceTarget();
  const remoteCount = [current.sourcePane, current.targetPane].filter((pane) => pane.provider !== "local").length;
  // Auch zwei lokale Ordner können den Inhaltssync nutzen. Nur seine
  // Vorschau kann dauerhafte Ersetzungen und Entfernungen gemeinsam binden.
  if (syncView.skipLocalBackup()) return { protocol: "content", skipLocalBackup: true,
    source: paneEndpoint(current.sourcePane), target: paneEndpoint(current.targetPane) };
  if (remoteCount === 0) return null;
  return { protocol: "content", source: paneEndpoint(current.sourcePane), target: paneEndpoint(current.targetPane) };
}
function syncOptions() {
  return syncView.options();
}

function captureSyncJob() {
  const direction = syncView.direction();
  if (direction === "both") return null;
  function endpoint({ provider, profileId, path, navigationPending }) {
    if (navigationPending || !path || (provider !== "local" && !profileId)) {
      throw new Error(t("ws.main.syncJobSelectFolders"));
    }
    return provider === "local" ? { provider, path } : { provider, profileId, path };
  }
  return { left: endpoint(panes.left), right: endpoint(panes.right), direction, options: syncOptions() };
}

function loadSyncJobLocation(side, location) {
  const pane = panes[side];
  if (pane.provider === location.provider && (pane.profileId || null) === (location.profileId || null)
    && pane.profileRevision === (location.profileRevision ?? null)) {
    return loadPane(side, location.path, { preserveView: true, throwOnError: true });
  }
  return setPaneLocation(side, location, { throwOnError: true });
}

async function openSyncJob(job, { foldersOnly = false } = {}) {
  const sides = ["left", "right"];
  const sideLabel = side => side === "left" ? t("ws.main.leftFolder") : t("ws.main.rightFolder");
  const locations = sides.map(side => {
    const endpoint = job[side];
    if (endpoint.provider === "local") return endpoint;
    const profile = connectionsUi.profileLocation(endpoint.provider, endpoint.profileId);
    if (!profile || profile.unavailable) {
      throw new Error(`${sideLabel(side)} · ${profile ? t("ws.main.syncJobProfileUpdating") : t("ws.main.syncJobProfileMissing")}`);
    }
    return { ...profile, path: endpoint.path };
  });
  const finish = beginActivity("sync-job-open");
  if (!finish) return false;
  const previous = sides.map(side => paneStartLocation(panes[side]));
  syncView.close({ restoreFocus: false });
  let failure = null;
  try {
    const results = await Promise.allSettled(sides.map((side, i) => loadSyncJobLocation(side, locations[i])));
    const failed = results.findIndex(result => result.status !== "fulfilled" || !result.value);
    if (failed !== -1) {
      const result = results[failed];
      const error = result.status === "rejected" ? result.reason : new Error(t("ws.main.syncJobFolderChanged"));
      failure = { code: errCode(error), message: `${sideLabel(sides[failed])} · ${errText(error)}` };
      // Die Ladeversuche sind abgeschlossen. Einen gleichzeitig geänderten Remote-
      // Eintrag darf die Rückkehr nicht mit einer alten Profilrevision erneut öffnen.
      await Promise.allSettled(sides.map((side, i) => {
        const location = previous[i];
        if (!location.path) return;
        const profile = location.provider === "local" ? null : connectionsUi.profileLocation(location.provider, location.profileId);
        if (location.provider !== "local" && profile?.profileRevision !== location.profileRevision) return;
        return loadSyncJobLocation(side, location);
      }));
    }
  } finally {
    finish();
  }
  if (failure) {
    $(".pane.active .listing")?.focus();
    throw failure;
  }
  if (foldersOnly) setActive(activeSide);
  else syncView.reopenForJob(job);
  return true;
}

const syncJobsUi = createSyncJobsUi({
  capture: captureSyncJob,
  load: openSyncJob,
  describeEndpoint: describeSyncPane,
  running: isRunning,
  showError,
  showDock,
});

// Nur sichtbaren Bedienzustand binden; ausführbare Pläne und Permits bleiben im
// Backend. Die Zähler erkennen auch Weg-und-zurück-Navigation und erneut geöffnete
// Syncansichten mit denselben Pfaden und Optionen.
function syncScope() {
  return JSON.stringify({
    revision: syncView.revision(),
    skipLocalBackup: syncView.skipLocalBackup(),
    options: syncOptions(),
    panes: [panes.left, panes.right].map(pane => ({
      provider: pane.provider, profileId: pane.profileId,
      profileRevision: pane.profileRevision, path: pane.path,
      loadSeq: pane.loadSeq, tab: pane.tabs?.active?.id,
    })),
  });
}

function metadataReportHtml(report) {
  if (!report) return "";
  const transferred = (report.classes || []).reduce((sum, item) => sum + item.transferred, 0);
  const omitted = (report.classes || []).reduce((sum, item) => sum + item.omitted, 0);
  if (report.profile === "Portable") {
    const count = name => (report.classes || []).filter(item => item.class === name).reduce((sum, item) => sum + item.omitted, 0);
    const times = count("Mtime");
    const rights = count("NormalMode");
    const other = omitted - times - rights;
    return (rights ? `<span class="pill delete">${escapeHtml(t("ws.main.metaRightsOmitted", { count: rights }))}</span>` : "") +
      (times ? `<span class="pill delete">${escapeHtml(tn("ws.main.metaTimesOmitted", times, { count: times }))}</span>` : "") +
      (other ? `<span class="pill delete">${escapeHtml(t("ws.main.metaOtherOmitted", { count: other }))}</span>` : "");
  }
  let html = `<span class="pill update">${escapeHtml(t("ws.main.metaNativeTransferred", { count: transferred }))}</span>`;
  if (omitted) html += `<span class="pill delete">${escapeHtml(t("ws.main.metaNativeOmitted", { count: omitted }))}</span>`;
  if (report.strict_verified) html += `<span class="pill ok">${escapeHtml(t("ws.main.metaStrictVerified"))}</span>`;
  return html;
}

/** Klartext-Zeile unter der Metadaten-Profilwahl der Sync-Ansicht (früher die
 *  dauerhafte „Noch kein Vollbackup"-Box der Seitenleiste): benennt, was das
 *  gewählte Profil wirklich überträgt. Der Backup-Satz darunter steht statisch
 *  im Markup und bleibt in jedem Profil sichtbar. */
function updateMetadataNote(report = null) {
  const title = $("#sync-metadata-note-title");
  if (syncView.metadata() === "Portable") {
    const omittedRights = (report?.classes || []).some(item => item.class === "NormalMode" && item.omitted > 0);
    const omittedTime = (report?.classes || []).some(item => item.class === "Mtime" && item.omitted > 0);
    title.textContent = omittedTime
      ? (omittedRights ? t("ws.main.metaNotePortableNoTimeNoRights") : t("ws.main.metaNotePortableNoTime"))
      : omittedRights
        ? t("ws.main.metaNotePortableNoRights")
        : t("ws.main.metaNotePortableDefault");
  } else if (syncView.metadata() === "NativeBestEffort") {
    title.textContent = t("ws.main.metaNoteNativeBestEffort");
  } else if (report && report.strict_verified) {
    title.textContent = t("ws.main.metaNoteStrictVerified");
  } else {
    title.textContent = t("ws.main.metaNoteStrictDefault");
  }
}


const { planSummaryHtml, showPlan } = createPlanView({
  direction: syncView.direction,
  metadataClassLabels,
  metadataReportHtml,
  updateMetadataNote,
  showDock,
});
// Startbefüllung für das voreingestellte Profil; danach halten Profilwechsel
// (onMetadataChanged) und Planvorschauen (showPlan) die Zeile aktuell.
updateMetadataNote();

realModeUi = createRealModeUi({
  currentSourceTarget,
  currentSyncRoute,
  dockRevision,
  syncScope,
  endProgress: endProgressUi,
  ensureContentHash: syncView.ensureContentHash,
  mode: syncView.mode,
  onProgressStart: startProgressUi,
  remoteSyncContext,
  running: isRunning,
  showDock,
  showError,
  showPlan,
  syncOptions,
});

const doRemoteSync = remote => realModeUi.runRemote(remote);
const doRealSync = () => realModeUi.run();

localSyncUi = createLocalSyncUi({ currentSourceTarget, currentSyncRoute, syncOptions,
  showPlan, showDock, showError, dockRevision });

const oneWaySyncUi = createOneWaySyncUi({
  compare: syncView.compare,
  currentSourceTarget,
  syncScope,
  discardPreparation: discardRealPreparation,
  dockRevision,
  ensureContentHash: syncView.ensureContentHash,
  metadata: syncView.metadata,
  prepareRemotePreview: remote => realModeUi.prepareRemotePreview(remote),
  previewAllowed: () => syncView.isOpen() && syncView.direction() !== "both" && !isRunning(),
  remoteSyncContext,
  runRemote: doRemoteSync,
  runLocal: current => localSyncUi.run(current),
  runMirror: () => realModeUi.run(),
  running: isRunning,
  showDock,
  showError,
  showPlan,
  syncOptions,
});
const preview = () => oneWaySyncUi.preview();
const doSync = () => oneWaySyncUi.run();

async function init() {
  const { platform } = document.documentElement.dataset;
  if (document.fonts && (platform === "windows" || platform === "linux")) {
    // Die Spalten messen und speichern ihre Standardbreiten beim Verdrahten.
    // Bis dahin beide lokalen Schriften laden. Bei einem Ladefehler misst die Systemschrift.
    await Promise.allSettled([document.fonts.load('11px Geist'), document.fonts.load('11px "Geist Mono"')]);
  }
  // Zuerst die Größeneinheit: Die Standardbreite der Größenspalte wird beim
  // Verdrahten der Panes gemessen und hängt am Einheitenkürzel („MB" oder „MiB").
  initByteUnits();
  for (const button of $$("[data-glyph]")) button.prepend(glyph(button.dataset.glyph));
  $("#btn-sync-mode").addEventListener("click", () => {
    if (!isBrowsingBlocked()) syncView.toggle();
  });
  $("#btn-settings").addEventListener("click", () => settingsUi?.open());
  initSidebarSections();
  wirePane("left");
  wirePane("right");
  devicesUi.wire();
  networkDiscoveryUi.wire();
  syncView.wire({
    bidirectional: doBidirectionalSync,
    bidirectionalPreview: () => bidirectionalUi.run({ onlyPreview: true }),
    preview,
    real: doRealSync,
    sync: doSync,
    simulate: () => oneWaySyncUi.run({ simulate: true }),
  });
  syncJobsUi.wire();
  initTheme();
  void invoke("app_version").then(version => {
    if (version) $(".window-version").textContent = version;
  }).catch(() => { /* Der Versionshinweis ist optional. */ });
  // Eine schmalere Seitenleiste macht die Panes breiter: Die Listen müssen neu
  // gezeichnet werden, damit das Datumsformat der neuen Spaltenbreite folgt.
  initSplitter({ onResize: () => { for (const side of ["left", "right"]) renderRows(side); } });
  wireFavorites();
  wireConnections();
  settingsUi = createSettingsUi({
    storageActions: {
      inspectBackups: quarantineUi.inspection,
      openRecovery: recoveryUi.open,
      openRemoteEdits: remoteEditUi.open,
    },
    applyByteUnits,
    applyLocalFolderSizes: enabled => changeLocalFolderSizes(enabled, true, false),
    applyNetworkDiscovery: (enabled, persist) => networkDiscoveryUi.setEnabled(enabled, persist),
    applyTheme: setTheme,
    // Die Sitzungsdatei enthält je Remote-Endpunkt nur Protokoll, Profil-ID,
    // Revision und Pfad. Der Profilname wird beim Start ohnehin aus dem Profil
    // aufgelöst und würde in der Datei nach einer Umbenennung nur veralten.
    rememberWindow: () => {
      const tabs = paneController.tabsSnapshot();
      if (!tabs) return;
      /** @param {import("./window-session-wire.js").PaneSide} side */
      const sessionLocation = side => {
        const saved = tabs[side];
        const pane = panes[side];
        const active = saved?.tabs.find(tab => tab.id === saved.activeId);
        const location = active && saved.activeId !== pane.tabs.active.id ? active.location : pane;
        return paneSessionLocation(location);
      };
      const locations = { left: sessionLocation("left"), right: sessionLocation("right") };
      if (locations.left.path && locations.right.path) {
        void invoke("remember_window", { panes: locations, tabs, activeSide })
          .catch(error => showError(t("ws.main.sessionStateError"), error));
      }
    },
    legacyPreferences: () => ({
      theme: themePreference(),
      byteUnits: byteUnitsMode(),
      localFolderSizes: localFolderSizesEnabled(),
      networkDiscovery: networkDiscoveryUi.enabled(),
    }),
    showError,
  });
  $("#modal").addEventListener("keydown", onModalKeyDown);
  document.addEventListener("keydown", onKeyDown);
  window.addEventListener("resize", () => {
    for (const side of ["left", "right"]) renderRows(side);
  });
  // Jeder Klick ins Fenster schließt ein offenes Kontextmenü (die Menüpunkte selbst
  // schließen es vor ihrer Aktion, ihr Bubble-Klick trifft hier nur noch ins Leere).
  document.addEventListener("click", () => hideContextMenu());
  try {
    if (!window.__TAURI__ || !window.__TAURI__.core || !window.__TAURI__.webview) {
      const keys = window.__TAURI__ ? Object.keys(window.__TAURI__).join(", ") : t("ws.main.noTauriGlobal");
      throw new Error(t("ws.main.tauriApiMissing", { keys }));
    }
    // Sprache und Regionalformat als allererster Startschritt anwenden, damit
    // Rahmenoberfläche, Spaltenbreiten und folgende Ansichten konsistent starten.
    let initialPrefs = null;
    try {
      initialPrefs = await desktopPreferences();
      initI18n({
        language: initialPrefs?.activeLanguage,
        regionalLocale: initialPrefs?.regionalLocale,
        numericLocale: initialPrefs?.numericLocale,
      });
    } catch {
      initI18n();
    }
    // Optionale Werkzeuge liegen zunächst außerhalb des DOM. Sie müssen schon
    // beim Anlegen die aktive Sprache für Titel, Beschriftung und ARIA kennen.
    initWingMark();
    wireWindowControls(showError);
    wireToolbar(onMenu, () => settingsUi?.open(true));
    applyDomTranslations();
    workspaceTools.wire();
    updateMetadataNote();
    networkDiscoveryUi.render();
    for (const side of ["left", "right"]) {
      panes[side].viewPopover?.refreshLabels();
      panes[side].columns?.refreshDefaults();
    }
    await wireEvents();
    await wireFileDrops({ panes, fileActions, running: isBrowsingBlocked, showError });
    await settingsUi.init();
    // Setup kann beschädigte Nebenfenster-Journale schon finden, bevor diese
    // Webview Ereignisse abonnieren kann. Erst jetzt wird der backendseitig
    // gehaltene Befund einmalig und ausschließlich für `main` abgeholt.
    const [startupQueueError, startupAppError] = await Promise.all([
      invoke("take_startup_queue_error"),
      invoke("take_startup_app_error"),
    ]);
    startupQueueErrorActive = Boolean(startupQueueError);
    if (startupQueueError) {
      $("#queue-count").textContent = "!";
      showError(t("ws.events.queueError"), startupQueueError);
    }
    if (startupAppError) showError(t("ws.main.startupError"), startupAppError);
    // Verbindungsprofile werden vor dem Sitzungsstand gelesen, damit gespeicherte
    // Remote-Ziele die aktuelle monotone Profilrevision verwenden.
    await loadConnections();
    const initial = await invoke("take_window_start_state");
    const savedTabs = await invoke("restored_pane_tabs");
    if (savedTabs) {
      await paneController.restoreTabs(savedTabs);
    } else if (initial) {
      const current = location => {
        if (location.provider === "local") return location;
        const profile = connectionsUi.profileLocation(location.provider, location.profileId);
        return profile ? { ...location, ...profile } : location;
      };
      await Promise.all([
        setPaneLocation("left", current(initial.left)),
        setPaneLocation("right", current(initial.right)),
      ]);
    } else {
      const defaults = await invoke("default_dirs");
      await loadPane("left", defaults.left);
      await loadPane("right", defaults.right);
    }
    // Mount-Erkennung und Bonjour-Suche sind reine Seitenleistenanreicherung. Ein
    // träges Systemvolume oder die erste macOS-LAN-Freigabe darf weder Pane-Bedienung
    // noch den restlichen Startpfad aufhalten.
    void devicesUi.load();
    void networkDiscoveryUi.refresh({ force: true });
    const restoredSide = await invoke("restored_active_side");
    setActive(restoredSide === "right" ? "right" : "left");
    // Ab jetzt ist der Fensterstand vollständig; frühere `rememberSoon`-Aufrufe
    // aus den Start-Listings waren absichtlich wirkungslos.
    const safety = await invoke("safety_info");
    syncView.setSafetyInfo(safety);
    setQuarantineRetentionDays(safety.quarantine_retention_days);
    realModeUi.setAvailable(safety.real_mode_available);
    if (safety.real_enabled) {
      const banner = $("#test-mode-banner");
      banner.textContent = t("ws.main.realTestModeBanner", { sandbox: safety.sandbox });
      banner.hidden = false;
    }
    // Remote-Favoriten werden erst sichtbar, wenn ihre aktuelle Profilrevision
    // aufgelöst werden kann. So gibt es beim Start kein bedienbares Zwischenfenster
    // mit einem fälschlichen „Profil nicht gefunden“.
    await loadFavorites();
    // Nach einem Import im Terminal kehrt der Fokus zur App zurück. Dann werden die
    // geheimnisfreien Profile neu gelesen; ein Neustart von Doppeldecker ist unnötig.
    window.addEventListener("focus", () => {
      void loadConnections();
      void devicesUi.load({ silent: true });
      void networkDiscoveryUi.refresh({ silent: true });
    });
    await refreshQueue();
    // `refreshQueue()` schreibt den normalen Eintragszähler. Ein beim Start
    // gefundener Recovery-Fehler bleibt davon unabhängig offen und behält deshalb
    // das sichtbare Fehlerzeichen bis zum nächsten App-Start.
    if (startupQueueError) $("#queue-count").textContent = "!";
    await refreshQuarantineBadge();
    // Die optionale Einrichtung darf den App-Start nicht blockieren. Sie läuft
    // erst, nachdem Panes, Queue und Profile bereits vollständig bedienbar sind.
    void offerCliInstall();
    if (supportsAutomaticUpdates() && window.__TAURI__.webview.getCurrentWebview().label === "main") {
      setTimeout(updateUi.checkAutomatically, 3000);
      setInterval(updateUi.checkAutomatically, 3_600_000);
    }
  } catch (e) {
    showError(t("ws.main.startupError"), e);
  } finally {
    // Auch wenn ein Pane-Listing oder die Sandbox-Vorbereitung scheitert, müssen
    // spätere Navigation und Fensterbewegungen den Sitzungsstand wieder speichern
    // können. Solange beide Pane-Pfade fehlen, bleibt der sofortige Aufruf wirkungslos.
    settingsUi.startRemembering();
  }
}

window.addEventListener("DOMContentLoaded", init);

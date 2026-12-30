import { connectProfile } from "./connection-profile-api.js";
import { invoke } from "./tauri-api.js";
import { scanDir } from "./scan-dir-api.js";
import { scanRemoteDir } from "./scan-remote-dir-api.js";
import { createPaneTabs } from "./pane-tabs.js";
import { isMac } from "./file-clipboard.js";
import { paneEndpoint } from "./pane-endpoint.js";
import { createPaneDirectorySizes } from "./pane-directory-sizes.js";
import { renderLocation } from "./pane-location.js";
import { createPaneTabsView } from "./pane-tabs-ui.js";
import {
  directorySizeDisplayText,
  directorySizeEligible,
  knownDirectorySize,
  optionId,
  renderPaneRows,
  updatePaneRowSelection,
  rowHeightForPane,
  VIRTUALIZE_AFTER,
} from "./pane-rows.js";
import {
  dateWidestSample,
  entrySizeSample,
  initPaneColumns,
  measureText,
} from "./column-layout.js";
import { FOLDER_DRAG_TYPE } from "./favorites-ui.js";
import {
  $, $$, escapeHtml, fmtEntryKind, fmtEntryPermissions, fmtEntrySize,
  baseName, isEntryNameSafe, isWindowsLocalPath, joinPath, pathWithin,
} from "./ui-utils.js";
import { compareNames, normalizeSearchText, t, tn } from "./i18n.js";
import {
  defaultViewOptions,
  initViewOptionsPopover,
  loadViewOptions,
  saveFolderViewOptions,
} from "./view-options.js";

export { VIRTUALIZE_AFTER };

const TYPE_RESET_MS = 500;
const SORT_KEYS = new Set([
  "name", "size", "kind", "modified", "created", "owner", "group", "permissions",
]);

function makePane() {
  return {
    provider: "local",
    profileId: null,
    profileRevision: null,
    profileName: null,
    securityStatus: null,
    quarantineCapabilities: null,
    securityNoticeKey: null,
    path: "",
    parent: null,
    entries: [],
    allEntries: [],
    directoriesByName: new Map(),
    allDirectoryCount: 0,
    directoryCount: 0,
    directorySizeEntries: new Set(),
    frame: null,
    footerSelection: null,
    filterOpen: false,
    filterText: "",
    filterKind: "all",
    listingOmissions: [],
    listingOmissionText: "",
    listingOmissionsExpanded: false,
    sel: new Set(),
    cursor: 0,
    anchor: 0,
    history: [],
    hpos: -1,
    typeBuffer: "",
    typeTime: 0,
    // Jede neue Ladeanforderung entwertet ältere Antworten. Langsame Remote-
    // Antworten können so niemals eine inzwischen neuere Navigation zurückdrehen.
    loadSeq: 0,
    navigationRevision: 0,
    navigationPending: false,
    el: null,
    listing: null,
    renderStart: 0,
    renderEnd: 0,
    // Spaltenbedienung dieser Pane und die daraus folgende Datumsstufe. Die Stufe
    // ist reine Darstellung; sortiert wird weiterhin numerisch über mtime.
    columns: null,
    dateStages: { modified: 3, created: 3 },
    sort: { key: "name", dir: 1 },
    viewOptions: defaultViewOptions(),
    viewOptionsRevision: 0,
    viewPopover: null,
    listGutter: -1,
    // Lauf-ID und Frontend-Token sind panegebunden. Das Token entwertet auch ein
    // Ergebnis, das nach einer Navigation noch aus dem Backend eintrifft.
    directorySizeToken: 0,
    tabs: null,
    tabsView: null,
  };
}

/**
 * Kapselt Pane-Zustand, Navigation, Auswahl und Virtualisierung. Fachaktionen wie
 * Sync, Quarantäne und Verbindungslisten bleiben über kleine Rückrufe im Hauptmodul.
 */
export function createPaneController({
  activate,
  changeByteUnits,
  discardRealPreparation,
  direction,
  targetSide = () => (direction() === "rl" ? "left" : "right"),
  hideContextMenu,
  invalidateQuarantineBadge,
  onDirectorySizeChange = () => {},
  onPanesChanged = () => {},
  navigateFolder = null,
  availableSpace = () => null,
  onStateChanged = () => {},
  onSelectionChanged = () => {},
  onGlobalPreferenceChange = () => {},
  running = () => false,
  resolveProfile = () => null,
  refreshQuarantineBadge,
  renderConnections,
  showDock,
  showError,
  showContextMenu,
}) {
  const panes = { left: makePane(), right: makePane() };
  function invalidateTargetBadge(side) {
    if (side === targetSide()) invalidateQuarantineBadge();
  }
  const {
    cancelDirectorySizeRun,
    startDirectorySizes,
    startAutomaticDirectorySizes,
    changeLocalFolderSizes,
    onDirectorySizeResult,
    onDirectorySizeDone,
    onDirectorySizeError,
  } = createPaneDirectorySizes({
    panes, onGlobalPreferenceChange, renderDirectorySizeChange, showError,
  });

  function saveActiveTab(pane) {
    if (!pane.path) return;
    // Nach einem fehlgeschlagenen Tabwechsel ist die sichtbare Liste leer.
    // Bis zum nächsten erfolgreichen Listing bleibt der letzte bewiesene Stand erhalten.
    if (pane.tabs?.active.runtime.reads.has("listing")
        || pane.tabs?.active.runtime.status === "failed") return;
    if (!pane.tabs) pane.tabs = createPaneTabs({
      provider: pane.provider, profileId: pane.profileId,
      profileRevision: pane.profileRevision, path: pane.path,
    }, pane.viewOptions);
    const tab = pane.tabs.active;
    tab.location = { provider: pane.provider, profileId: pane.profileId,
      profileRevision: pane.profileRevision, path: pane.path };
    const historyStart = Math.max(0, pane.hpos - 127);
    tab.history = pane.history.length ? pane.history.slice(historyStart, historyStart + 128) : [pane.path];
    tab.historyIndex = pane.history.length ? pane.hpos - historyStart : 0;
    tab.selectedNames = [...new Set([...pane.sel].map(index => pane.entries[index]?.name).filter(Boolean))];
    tab.cursorName = pane.entries[pane.cursor]?.name ?? null;
    tab.anchorName = pane.entries[pane.anchor]?.name ?? null;
    tab.scrollTop = pane.listing?.scrollTop || 0;
    tab.sort = { ...pane.sort };
    tab.viewOptions = structuredClone(pane.viewOptions);
    tab.runtime.displayName = pane.displayNames?.get(pane.path);
  }

  function renderTabs(side) {
    const pane = panes[side];
    if (pane.tabs) pane.tabsView?.render(pane.tabs);
  }

  async function loadTab(side, tab) {
    const pane = panes[side];
    pane.navigationRevision += 1;
    // Vor jedem Await werden alte Listen und ihre Tokens entwertet. Auch ein
    // zuvor sichtbarer Remote-Tab erhält erst nach frischem Listing wieder Zeilen.
    const sequence = ++pane.loadSeq;
    pane.navigationPending = true;
    pane.directorySizeToken += 1;
    const location = tab.location;
    const profile = location.provider === "local" ? null
      : resolveProfile(location.provider, location.profileId);
    tab.location = { ...location, profileRevision: profile?.profileRevision ?? location.profileRevision };
    const restore = { ...tab, selectedNames: [...tab.selectedNames], sort: { ...tab.sort },
      viewOptions: structuredClone(tab.viewOptions) };
    pane.provider = location.provider;
    pane.profileId = location.profileId;
    pane.profileRevision = profile?.profileRevision ?? location.profileRevision;
    pane.profileName = profile?.profileName ?? null;
    pane.securityStatus = null;
    pane.securityNoticeKey = null;
    pane.quarantineCapabilities = location.provider === "local" ? null
      : { listing: false, restore: false, purge: false };
    clearPaneContents(pane);
    pane.path = location.path;
    pane.history = [...tab.history];
    pane.hpos = tab.historyIndex;
    pane.sort = { ...tab.sort };
    pane.viewOptions = structuredClone(tab.viewOptions);
    applyViewOptions(side, { renderNow: false });
    render(side);
    renderTabs(side);
    renderConnections();
    invalidateTargetBadge(side);
    onPanesChanged();
    if (location.provider !== "local" && (!profile || profile.unavailable)) {
      try {
        await discardRealPreparation();
        if (sequence !== pane.loadSeq) return;
        await cancelDirectorySizeRun(side);
        if (sequence !== pane.loadSeq) return;
        tab.runtime.status = "failed";
        renderTabs(side);
        showError(t("ws.pane.openTabError"), profile?.unavailable
          ? { code: "plan_drift", message: t("ws.pane.tabProfileUpdating") }
          : { code: "not_found", message: t("ws.pane.tabProfileMissing") });
        onStateChanged();
      } finally {
        if (sequence === pane.loadSeq) { pane.navigationPending = false; onSelectionChanged(side); }
      }
      return;
    }
    await loadPane(side, location.path, { push: false, tabRestore: restore });
    onStateChanged();
  }

  function selectTab(side, id) {
    const pane = panes[side];
    if (running() || !pane.tabs || id === pane.tabs.active.id) return;
    saveActiveTab(pane);
    return loadTab(side, pane.tabs.activate(id));
  }

  function addTab(side) {
    const pane = panes[side];
    if (running() || !pane.path) return;
    saveActiveTab(pane);
    if (pane.tabs.tabs.length === 32) return;
    const fallback = pane.tabs.active.runtime.generatedSource?.fallback;
    const tab = pane.tabs.add(fallback?.location ?? pane.tabs.active.location, fallback?.viewOptions);
    tab.sort = { ...(fallback?.sort ?? pane.sort) };
    return loadTab(side, pane.tabs.activate(tab.id));
  }

  function showGeneratedSource(side, operationId, path) {
    const pane = panes[side];
    if (!pane.tabs) return;
    saveActiveTab(pane);
    const existing = pane.tabs.tabs.find(tab => {
      const inspection = tab.runtime.generatedSource;
      return inspection?.operationId === operationId && inspection.path === path;
    });
    if (existing) {
      if (existing.id !== pane.tabs.active.id) return loadTab(side, pane.tabs.activate(existing.id));
      return;
    }
    if (pane.tabs.tabs.length === 32) {
      showError(t("ws.pane.generatedSourceError"), t("ws.pane.closeTabFirst"));
      return;
    }
    const location = { provider: "local", path };
    const previous = pane.tabs.active;
    const fallback = previous.runtime.generatedSource?.fallback
      ?? pane.tabs.snapshot().tabs.find(tab => tab.id === previous.id);
    const tab = pane.tabs.add(location, loadViewOptions(location));
    tab.runtime.generatedSource = { operationId, path, previousId: previous.id, fallback };
    return loadTab(side, pane.tabs.activate(tab.id));
  }

  function closeCleanedGeneratedSources(operationIds) {
    if (!operationIds.size) return;
    for (const side of ["left", "right"]) {
      const pane = panes[side];
      if (!pane.tabs) continue;
      const active = pane.tabs.active;
      const removed = pane.tabs.tabs.filter(tab => operationIds.has(tab.runtime.generatedSource?.operationId));
      if (!removed.length) continue;
      for (const tab of removed) {
        if (pane.tabs.tabs.length > 1) pane.tabs.close(tab.id);
      }
      if (removed.includes(pane.tabs.active)) {
        const { fallback } = pane.tabs.active.runtime.generatedSource;
        pane.tabs = createPaneTabs(fallback.location, fallback.viewOptions, {
          saved: { activeId: fallback.id, tabs: [fallback] },
        });
        void loadTab(side, pane.tabs.active);
        continue;
      } else if (removed.includes(active)) {
        const previous = pane.tabs.tabs.find(tab => tab.id === active.runtime.generatedSource.previousId);
        void loadTab(side, previous ? pane.tabs.activate(previous.id) : pane.tabs.active);
        continue;
      }
      renderTabs(side);
      onStateChanged();
    }
  }

  function closeTab(side, id = panes[side].tabs?.active.id) {
    const pane = panes[side];
    if (running() || !pane.tabs || pane.tabs.tabs.length === 1) return;
    saveActiveTab(pane);
    const active = pane.tabs.active.id === id;
    const next = pane.tabs.close(id);
    if (active) return loadTab(side, next);
    renderTabs(side);
    onStateChanged();
  }

  function cycleTab(side, offset) {
    const model = panes[side].tabs;
    if (!model) return;
    const tabs = model.tabs;
    const index = tabs.findIndex(tab => tab.id === model.active.id);
    return selectTab(side, tabs[(index + offset + tabs.length) % tabs.length].id);
  }

  function invalidateProfileTabs(provider, profileId) {
    for (const side of ["left", "right"]) {
      const pane = panes[side];
      saveActiveTab(pane);
      pane.tabs?.invalidateProfile(provider, profileId);
      renderTabs(side);
    }
  }

  /** @returns {import("./window-session-wire.js").WindowTabsWire | null} */
  function tabsSnapshot() {
    for (const pane of Object.values(panes)) saveActiveTab(pane);
    /** @param {"left" | "right"} side */
    const snapshot = side => {
      const model = panes[side].tabs;
      if (!model) return null;
      const saved = model.snapshot();
      const permanent = model.tabs.filter(tab => !tab.runtime.generatedSource);
      if (permanent.length < saved.tabs.length) {
        // Prüfpfade können beim App-Neustart bereits bereinigt sein. Die
        // Fensterqueue ist für erhaltene Zwischenstände der Wiedereinstieg.
        const ids = new Set(permanent.map(tab => tab.id));
        saved.tabs = saved.tabs.filter(tab => ids.has(tab.id));
        if (!ids.has(saved.activeId)) {
          const { previousId, fallback } = model.active.runtime.generatedSource;
          if (!saved.tabs.length) saved.tabs.push(structuredClone(fallback));
          saved.activeId = ids.has(previousId) ? previousId : saved.tabs[0].id;
        }
      }
      // Die persistierte Auswahl ist laut Sitzungsvertrag begrenzt. Im offenen
      // Tab bleibt die vollständige Auswahl im RAM erhalten.
      for (const tab of saved.tabs) tab.selectedNames = tab.selectedNames.slice(0, 4096);
      return saved;
    };
    const left = snapshot("left"), right = snapshot("right");
    return left && right ? { left, right } : null;
  }

  async function restoreTabs(saved) {
    for (const side of ["left", "right"]) {
      const active = saved[side].tabs.find(tab => tab.id === saved[side].activeId);
      panes[side].tabs = createPaneTabs(active.location, active.viewOptions, { saved: saved[side] });
    }
    await Promise.all(["left", "right"].map(side => loadTab(side, panes[side].tabs.active)));
  }

  function paneLocation(pane, path = pane.path) {
    return { provider: pane.provider, profileId: pane.profileId, path };
  }

  /**
   * Leert alles, was zur bisherigen Dateiliste einer Pane gehört.
   *
   * Bei einem Endpunktwechsel gehört die bisherige Liste zum ALTEN Provider.
   * Bliebe sie stehen und das erste Listing des neuen Endpunkts scheitert, würden
   * Dateiaktionen die alten Einträge als gleichnamige Pfade des NEUEN Providers
   * öffnen, umbenennen oder löschen. Erst ein erfolgreiches Listing füllt die
   * Pane wieder.
   */
  function clearPaneContents(pane) {
    pane.path = "";
    pane.displayNames = null;
    pane.parent = null;
    pane.entries = [];
    pane.allEntries = [];
    pane.directoriesByName = new Map();
    pane.allDirectoryCount = 0;
    pane.directoryCount = 0;
    pane.directorySizeEntries.clear();
    pane.footerSelection = null;
    pane.filterOpen = false;
    pane.filterText = "";
    pane.filterKind = "all";
    pane.listingOmissions = [];
    pane.listingOmissionText = "";
    pane.listingOmissionsExpanded = false;
    pane.sel = new Set();
    pane.cursor = 0;
    pane.anchor = 0;
  }

  function sortColumnVisible(pane, key) {
    return key === "name" || Boolean(pane.viewOptions.columns[key]);
  }

  function ensureVisibleSort(pane) {
    if (sortColumnVisible(pane, pane.sort.key)) return false;
    pane.sort = { key: "name", dir: 1 };
    return true;
  }

  function sortValue(entry, key) {
    if (key === "size") {
      // Nur eine abgeschlossene Bilanz ohne Auslassungen wird nach Bytes sortiert.
      // Beobachtete SFTP-Größen bleiben dabei sichtbar als Best Effort markiert; laufende,
      // fehlgeschlagene und partielle Werte bleiben in beiden Richtungen am Ende.
      if (entry.is_dir) return knownDirectorySize(entry.directorySize);
      return Number.isFinite(entry.size) ? entry.size : null;
    }
    if (key === "kind") return fmtEntryKind(entry);
    if (key === "modified") return Number.isFinite(entry.mtime) ? entry.mtime : null;
    if (key === "created") return Number.isFinite(entry.created) ? entry.created : null;
    if (key === "owner") return entry.owner || null;
    if (key === "group") return entry.group || null;
    if (key === "permissions") return Number.isFinite(entry.mode) ? entry.mode : null;
    return null;
  }

  function compareEntryNames(a, b) {
    return compareNames(a.displayName || a.name, b.displayName || b.name)
      || compareNames(a.name, b.name);
  }

  function sortEntries(entries, pane) {
    const { key, dir } = pane.sort;
    const options = pane.viewOptions;
    // Artbezeichnungen werden lokalisiert, weshalb sich die Aufbereitung pro
    // Eintrag lohnt. Name und Zahlenfelder sind direkt verfügbar.
    const kinds = key === "kind" ? new Map(entries.map(entry => [entry, fmtEntryKind(entry)])) : null;
    return entries.slice().sort((a, b) => {
      if (options.foldersFirst) {
        if (a.is_dir !== b.is_dir) return a.is_dir ? -1 : 1;
        // Alphabetisch ist bewusst eine Unteroption des zusammenhängenden
        // Ordnerblocks. Ohne diesen Block muss dieselbe Spaltensortierung für alle
        // gemischten Paare gelten; sonst kann der Comparator Zyklen bilden.
        if (options.foldersAlphabetical && a.is_dir && b.is_dir) {
          return compareEntryNames(a, b);
        }
      }
      if (key === "name") return compareEntryNames(a, b) * dir;
      const left = kinds ? kinds.get(a) : sortValue(a, key);
      const right = kinds ? kinds.get(b) : sortValue(b, key);
      const leftMissing = left == null || left === "";
      const rightMissing = right == null || right === "";
      // Unbekannte Providerwerte bleiben in beiden Richtungen am Ende. Andernfalls
      // würden sie beim Richtungswechsel wie echte kleinste Werte an den Anfang
      // springen und damit eine nicht vorhandene Information vortäuschen.
      if (leftMissing !== rightMissing) return leftMissing ? 1 : -1;
      let cmp = 0;
      if (!leftMissing) {
        cmp = typeof left === "number"
          ? left - right
          : compareNames(String(left), String(right));
      }
      if (cmp === 0) cmp = compareEntryNames(a, b);
      return cmp * dir;
    });
  }

  async function loadPane(side, path, opts = {}) {
    const pane = panes[side];
    // Ein Abschluss aktualisiert nur den sichtbaren Ort. Eine bereits angeforderte
    // Navigation besitzt Vorrang, auch solange Home noch seinen Zielpfad auflöst.
    if (opts.passive && pane.navigationPending) return false;
    const seq = ++pane.loadSeq;
    pane.selectionHandoff = Boolean(opts.duplicateHandoff || opts.revealName);
    pane.navigationPending = opts.push !== false || path !== pane.path
      || opts.historyPosition != null || Boolean(opts.tabRestore);
    if (opts.push !== false || path !== pane.path || opts.historyPosition != null) {
      pane.navigationRevision += 1;
    }
    if (path !== pane.path) invalidateTargetBadge(side);
    onPanesChanged();
    // Der gesamte Abruf gehört zu genau dem Endpunkt, der beim Start sichtbar war.
    // Während die beiden Vorbereitungs-Awaits laufen, kann ein anderes Fensterereignis
    // dieselbe Pane bereits auf ein anderes Profil umstellen. Deshalb lesen wir die
    // Providerdaten danach nicht nochmals aus dem veränderlichen Pane-Objekt.
    const requestedProvider = pane.provider;
    const requestedProfileId = pane.profileId;
    const requestedProfileRevision = pane.profileRevision;
    const requestedPath = path;
    const requestedLocation = {
      provider: requestedProvider,
      profileId: requestedProfileId,
      path: requestedPath,
    };
    const activeTab = pane.tabs?.active;
    const inspection = activeTab?.runtime.generatedSource;
    const inspectionPath = inspection && requestedProvider === "local"
      && pathWithin(requestedPath, inspection.path);
    const leaveInspection = inspection && !inspectionPath && !opts.passive;
    const sameTabLocation = activeTab?.location.provider === requestedProvider
      && activeTab.location.profileId === requestedProfileId
      && activeTab.location.path === requestedPath;
    const tabRestore = opts.tabRestore || (sameTabLocation && activeTab.runtime.status === "failed"
      ? { selectedNames: [...activeTab.selectedNames], cursorName: activeTab.cursorName,
        anchorName: activeTab.anchorName, scrollTop: activeTab.scrollTop,
        viewOptions: structuredClone(activeTab.viewOptions) }
      : null);
    // Refresh behält die Darstellung dieses Tabs; Ordnerdefaults gelten beim Ortswechsel.
    const requestedOptions = structuredClone(tabRestore?.viewOptions
      || (sameTabLocation ? pane.viewOptions : loadViewOptions(requestedLocation)));
    const requestedOptionsRevision = pane.viewOptionsRevision;
    const refreshingVisibleLocation = sameTabLocation && requestedPath === pane.path;
    const tabRead = pane.tabs?.beginRead(pane.tabs.active.id, "listing");
    renderTabs(side);
    const { push = true, keepSelName = null, historyPosition = null } = opts;
    try {
      await discardRealPreparation();
      if (seq !== pane.loadSeq) return false;
      await cancelDirectorySizeRun(side);
      // Unmittelbar vor dem eigentlichen Provideraufruf gilt das Sequenz-Token noch
      // einmal. Ein veralteter Abruf darf den inzwischen gewählten Server nicht
      // einmal kurz ansprechen und seine Sitzung dabei lazy öffnen.
      if (seq !== pane.loadSeq) return false;
      const listing = requestedProvider === "local"
        ? await scanDir({ path: requestedPath, showHidden: requestedOptions.showHidden, duplicateHandoff: opts.duplicateHandoff })
        : await scanRemoteDir(requestedProvider, {
          profileId: requestedProfileId,
          profileRevision: requestedProfileRevision,
          path: requestedPath,
          showHidden: requestedOptions.showHidden,
        });
      // Die Antwort gehört erst nach dieser Prüfung noch zur Pane. Insbesondere
      // darf ein altes SFTP-Listing keine bereits getrennte Sitzung neu öffnen.
      if (seq !== pane.loadSeq) return false;
      if (requestedProvider !== "local"
          && (!Number.isSafeInteger(listing.profile_revision)
            || listing.profile_revision < 0
            || listing.profile_revision !== requestedProfileRevision)) {
        throw {
          code: "plan_drift",
          message: t("ws.pane.listingProfileDrift"),
        };
      }
      const quarantineCapabilities = requestedProvider !== "local"
        ? (await connectProfile(requestedProvider, {
          profileId: requestedProfileId,
          profileRevision: requestedProfileRevision,
        }))
          .quarantine_capabilities
        : null;
      if (seq !== pane.loadSeq) return false;
      const observed = opts.duplicateHandoff ? new Set(listing.verified_duplicate_names || []) : null;
      if (observed && (listing.path !== requestedPath || !listing.entries.some(entry => observed.has(entry.name)))) {
        // Bei einer veralteten Übergabe weder navigieren noch auf irgendeine
        // andere Cursorzeile zurückfallen. Der bestehende Pane-Ort bleibt aktiv.
        opts.onSelectionRestored(0);
        if (tabRead) pane.tabs.finishRead(tabRead, () => {});
        pane.navigationPending = false;
        renderTabs(side);
        onPanesChanged();
        startAutomaticDirectorySizes(side);
        return false;
      }
      if (leaveInspection) {
        delete activeTab.runtime.generatedSource;
        pane.history = [listing.path];
        pane.hpos = 0;
      } else if (historyPosition !== null) {
        pane.hpos = historyPosition;
      } else if (push && listing.path !== pane.path) {
        pane.history = pane.history.slice(0, pane.hpos + 1);
        pane.history.push(listing.path);
        pane.hpos = pane.history.length - 1;
      }
      pane.path = listing.path;
      pane.displayNames = requestedProvider === "local" ? new Map(listing.display_names) : null;
      if (pane.displayNames?.size) {
        for (const entry of listing.entries) {
          if (!entry.is_dir || entry.is_symlink || !isEntryNameSafe(entry)) continue;
          const label = pane.displayNames.get(joinPath(pane.path, entry.name, pane.provider));
          if (label) entry.displayName = label;
        }
      }
      pane.parent = listing.parent;
      pane.profileRevision = requestedProvider === "local"
        ? null
        : listing.profile_revision;
      pane.sessionGeneration = listing.session_generation || null;
      pane.securityStatus = listing.security || null;
      pane.listingOmissions = Array.isArray(listing.omitted) ? listing.omitted : [];
      pane.listingOmissionText = pane.listingOmissions.map(omission => `${omission.display_name}: ${omission.reason}`).join("\n");
      pane.listingOmissionsExpanded = false;
      pane.quarantineCapabilities = quarantineCapabilities;
      if (!refreshingVisibleLocation || requestedOptionsRevision === pane.viewOptionsRevision) {
        pane.viewOptions = requestedOptions;
      }
      ensureVisibleSort(pane);
      applyViewOptions(side, { renderNow: false });
      // Ein Hintergrundabschluss liest denselben sichtbaren Ort frisch, ohne
      // eine zwischenzeitlich geänderte Auswahl oder Scrollposition zurückzusetzen.
      const viewRestore = tabRestore || (opts.preserveView && refreshingVisibleLocation
        ? { selectedNames: [...pane.sel].map(index => pane.entries[index]?.name).filter(Boolean),
          cursorName: pane.entries[pane.cursor]?.name,
          anchorName: pane.entries[pane.anchor]?.name,
          scrollTop: pane.listing?.scrollTop || 0 }
        : null);
      if (!refreshingVisibleLocation) pane.filterOpen = false;
      if (!refreshingVisibleLocation || observed || opts.revealName) {
        pane.filterText = "";
        pane.filterKind = "all";
      }
      pane.allEntries = sortEntries(listing.entries, pane);
      pane.entries = pane.allEntries;
      pane.directoriesByName = new Map();
      pane.allDirectoryCount = 0;
      pane.directorySizeEntries.clear();
      for (const entry of pane.allEntries) {
        if (entry.is_dir) pane.allDirectoryCount += 1;
        if (directorySizeEligible(entry) && !pane.directoriesByName.has(entry.name)) {
          pane.directoriesByName.set(entry.name, entry);
        }
      }
      restoreCursor(pane, keepSelName);
      if (viewRestore) {
        const saved = viewRestore;
        const selectedNames = new Set(saved.selectedNames);
        pane.sel = new Set();
        for (const [index, entry] of pane.entries.entries()) {
          if (selectedNames.has(entry.name) && (!observed || observed.has(entry.name))) pane.sel.add(index);
        }
        if (observed) {
          pane.cursor = pane.sel.values().next().value ?? -1;
          pane.anchor = pane.cursor;
        } else {
          pane.cursor = Math.max(0, pane.entries.findIndex(entry => entry.name === saved.cursorName));
          pane.anchor = Math.max(0, pane.entries.findIndex(entry => entry.name === saved.anchorName));
        }
      }
      pane.typeBuffer = "";
      applyFilter(side, { renderNow: false });
      render(side);
      if (viewRestore) {
        pane.listing.scrollTop = viewRestore.scrollTop;
        renderRows(side);
        if (observed) scrollCursorIntoView(side);
      }
      if (tabRead) pane.tabs.finishRead(tabRead, () => {});
      saveActiveTab(pane);
      renderTabs(side);
      onStateChanged();
      startAutomaticDirectorySizes(side);
      // Nach einem Remote-Listing existiert (lazy aufgebaut) eine lebende
      // Sitzung — die Seitenleiste zieht ihren Eject-Status nach.
      if (pane.provider !== "local") renderConnections();
      const sftpNoticeKey = `${pane.profileId || ""}\u0000sftp_path_best_effort`;
      if (pane.provider === "sftp"
          && pane.securityStatus === "sftp_path_best_effort"
          && pane.securityNoticeKey !== sftpNoticeKey) {
        pane.securityNoticeKey = sftpNoticeKey;
        showDock(
          `<span class="pill update">SFTP</span>${escapeHtml(t("ws.pane.sftpNoticeLead"))} <details class="sftp-details"><summary>${escapeHtml(t("ws.common.details"))}</summary>${escapeHtml(t("ws.pane.sftpNoticeDetails"))}</details>`,
          { closable: true },
        );
      } else if (pane.provider === "ftps"
          && (pane.securityStatus === "plaintext" || pane.securityStatus === "tls_identity_unverified")) {
        // Wie im SFTP-Zweig darüber: einmal je Profil und Transportstufe. Ohne den
        // Schlüssel feuerte der Hinweis bei JEDEM Listing und ersetzte über
        // showDock den kompletten Dock-Inhalt — also auch die gerade gemeldete
        // „Ordner angelegt"-Bestätigung oder den Fehler eines gescheiterten
        // Umbenennens, den der Nutzer dann nie zu sehen bekam.
        const ftpsNoticeKey = `${pane.profileId || ""}\u0000${pane.securityStatus}`;
        if (pane.securityNoticeKey !== ftpsNoticeKey) {
          pane.securityNoticeKey = ftpsNoticeKey;
          const connectionName = pane.profileName || t("ws.pane.thisConnection");
          showDock(
            pane.securityStatus === "plaintext"
              ? `<span class="pill update">${escapeHtml(t("ws.pane.ftpPlaintextPill"))}</span>${escapeHtml(t("ws.pane.ftpPlaintextBody", { name: connectionName }))}`
              : `<span class="pill update">${escapeHtml(t("ws.pane.ftpsUnverifiedPill"))}</span>${escapeHtml(t("ws.pane.ftpsUnverifiedBody", { name: connectionName }))}`,
            { closable: true },
          );
        }
      }
      if (side === targetSide() && panes.left.path && panes.right.path) refreshQuarantineBadge();
      if (seq === pane.loadSeq) pane.navigationPending = false;
      onPanesChanged();
      if (observed || opts.revealName) {
        // Erst nach dem abschließenden Listenvergleich bestätigen. Der
        // normale Filter-Fallback darf keine fremde Datei zum Treffer machen.
        pane.sel = new Set(pane.entries.flatMap((entry, index) =>
          (observed ? observed.has(entry.name)
            : entry.name === opts.revealName && isEntryNameSafe(entry)) ? [index] : []));
        pane.cursor = pane.sel.values().next().value ?? -1;
        pane.anchor = pane.cursor;
        renderRows(side);
        updatePaneFooter(pane);
        onSelectionChanged(side);
        saveActiveTab(pane);
        if (pane.sel.size) scrollCursorIntoView(side);
        opts.onSelectionRestored?.(pane.sel.size);
      }
      return true;
    } catch (error) {
      if (seq !== pane.loadSeq) return false;
      if (tabRead) pane.tabs.finishRead(tabRead, tab => { tab.runtime.status = "failed"; });
      renderTabs(side);
      $(".path", pane.el).value = pane.path;
      if (seq === pane.loadSeq) pane.navigationPending = false;
      onPanesChanged();
      if (opts.throwOnError) throw error;
      if (pane.provider === "local") {
        showError(t("ws.pane.localListingError"), error);
      } else {
        const provider = pane.provider === "ftps" && pane.securityStatus === "plaintext"
          ? "FTP"
          : pane.provider.toUpperCase();
        showError(t("ws.pane.remoteListingError", { provider }), error);
      }
      return false;
    } finally {
      if (seq === pane.loadSeq) {
        pane.navigationPending = false;
        pane.selectionHandoff = false;
      }
    }
  }

  function revealEntry(side, parent, name, isHidden = false) {
    const pane = panes[side];
    clearFilter(side);
    return loadPane(side, parent, { keepSelName: name, revealName: name, tabRestore: {
      selectedNames: [name], cursorName: name, anchorName: name, scrollTop: 0,
      viewOptions: { ...pane.viewOptions, showHidden: pane.viewOptions.showHidden || isHidden || name.startsWith(".") },
    } });
  }

  function revealAnalysisSelection(side, parent, files, duplicateHandoff) {
    const pane = panes[side];
    const selectedNames = files.map(file => file.name);
    let found = null;
    return loadPane(side, parent, {
      duplicateHandoff, onSelectionRestored: count => { found = count; },
      tabRestore: {
        selectedNames, cursorName: selectedNames[0], anchorName: selectedNames[0], scrollTop: 0,
        viewOptions: { ...pane.viewOptions, showHidden: true },
      },
    }).then(() => found);
  }

  function restoreCursor(pane, keepSelName) {
    let index = 0;
    if (keepSelName) {
      let found = pane.entries.findIndex(entry => entry.name === keepSelName);
      if (found < 0 && isWindowsLocalPath(pane.path, pane.provider)) {
        const name = keepSelName.toLowerCase();
        found = pane.entries.findIndex(entry => entry.name.toLowerCase() === name);
      }
      if (found >= 0) index = found;
    }
    pane.cursor = pane.entries.length ? Math.min(index, pane.entries.length - 1) : 0;
    pane.anchor = pane.cursor;
    pane.sel = pane.entries.length ? new Set([pane.cursor]) : new Set();
  }

  function paneRowHeight(side) {
    return rowHeightForPane(side && panes[side]?.el);
  }

  /**
   * Wunschbreite einer Spalte für den Doppelklick auf ihren Trenner.
   *
   * Größe: exakt der breiteste Wert, der in dieser Pane wirklich vorkommt.
   * Datum: die breiteste Variante der ausführlichsten Stufe. Nur so bleibt die volle
   * Form beim Scrollen garantiert vollständig — die Breite eines einzelnen Datums
   * sagt nichts über die restlichen Einträge (Monatsnamen sind unterschiedlich lang).
   */
  function fitColumnWidth(side, key) {
    const pane = panes[side];
    if (key === "date" || key === "created") return measureText(dateWidestSample(), pane.el);
    // Zwei Formen kommen vor: ganzzahlige Bytes und Werte mit zwei Nachkommastellen.
    // Innerhalb einer Form ist die längste Zeichenkette auch die breiteste (alle
    // Einheitskürzel sind gleich lang, Ziffern sind tabellarisch); zwischen den
    // Formen entscheidet die gemessene Breite.
    if (key === "size") {
      let longestBytes = "";
      let longestScaled = "";
      for (const entry of pane.entries) {
        const text = entry.is_dir
          ? directorySizeDisplayText(entry.directorySize)
          : (entry.is_file && entry.size == null ? "—" : fmtEntrySize(entry.size));
        if (!text) continue;
        if (text.includes(",") || text.includes(".")) {
          if (text.length > longestScaled.length) longestScaled = text;
        } else if (text.length > longestBytes.length) {
          longestBytes = text;
        }
      }
      if (!longestBytes && !longestScaled) return measureText(entrySizeSample(), pane.el);
      return Math.max(
        longestBytes ? measureText(longestBytes, pane.el) : 0,
        longestScaled ? measureText(longestScaled, pane.el) : 0,
      );
    }
    const text = entry => {
      if (key === "kind") return fmtEntryKind(entry);
      if (key === "owner") return entry.owner || "";
      if (key === "group") return entry.group || "";
      if (key === "permissions") return fmtEntryPermissions(entry.mode);
      return "";
    };
    return pane.entries.reduce(
      (width, entry) => Math.max(width, measureText(text(entry), pane.el, key)),
      0,
    );
  }

  /** Nach einem Wechsel der Größeneinheit passen die Standardbreiten nicht mehr. */
  function refreshColumnDefaults(side) {
    panes[side].columns?.refreshDefaults();
  }

  function resortPane(side, { preserveAnchor = false } = {}) {
    const pane = panes[side];
    pane.allEntries = sortEntries(pane.allEntries, pane);
    applyFilter(side, { renderNow: false });
    if (!preserveAnchor) pane.anchor = pane.cursor;
  }

  // Suchschlüssel entstehen erst bei Bedarf. Der WeakMap gehören keine
  // Listings, die nach einem Ortswechsel ansonsten freigegeben werden können.
  const searchKeys = new WeakMap();
  function entrySearchKeys(entry) {
    let keys = searchKeys.get(entry);
    if (!keys) {
      keys = [normalizeSearchText(entry.name), entry.displayName ? normalizeSearchText(entry.displayName) : ""];
      searchKeys.set(entry, keys);
    }
    return keys;
  }

  function filteredEntries(pane) {
    const query = normalizeSearchText(pane.filterText.trim());
    const kind = pane.filterKind;
    if (!query && kind === "all" && !pane.hideMatches) {
      pane.directoryCount = pane.allDirectoryCount;
      return pane.allEntries;
    }
    let directories = 0;
    const entries = pane.allEntries.filter(entry => {
      if (pane.hideMatches && pane.comparison?.get(entry)?.kind === "match") return false;
      if ((kind === "files" && !entry.is_file) || (kind === "folders" && !entry.is_dir)) return false;
      if (query) {
        const [name, label] = entrySearchKeys(entry);
        if (!name.includes(query) && !label.includes(query)) return false;
      }
      if (entry.is_dir) directories += 1;
      return true;
    });
    pane.directoryCount = directories;
    return entries;
  }

  function applyFilter(side, { renderNow = true, preserveScroll = false } = {}) {
    const pane = panes[side];
    const previous = pane.entries;
    const scrollTop = preserveScroll ? pane.listing.scrollTop : 0;
    const rowHeight = preserveScroll ? rowHeightForPane(pane.el) : 1;
    const topEntry = previous[Math.floor(scrollTop / rowHeight)];
    pane.entries = filteredEntries(pane);
    if (pane.entries !== previous) {
      const cursorEntry = previous[pane.cursor];
      const anchorEntry = previous[pane.anchor];
      const selected = new Set();
      for (const index of pane.sel) selected.add(previous[index]);
      pane.cursor = pane.selectionHandoff ? -1 : 0;
      pane.anchor = pane.cursor;
      pane.sel = new Set();
      // Objektreferenzen bleiben beim Sortieren und Filtern eindeutig, auch wenn
      // ein unsicherer Rohname genauso aussieht wie ein echter UTF-8-Name.
      for (const [index, entry] of pane.entries.entries()) {
        if (entry === cursorEntry) pane.cursor = index;
        if (entry === anchorEntry) pane.anchor = index;
        if (selected.has(entry)) pane.sel.add(index);
      }
    }
    if (!pane.selectionHandoff && !pane.sel.size && pane.entries.length) pane.sel.add(pane.cursor);
    if (renderNow) {
      pane.typeBuffer = "";
      pane.typeTime = 0;
      renderFilter(pane);
      if (preserveScroll) {
        const nextTop = topEntry ? pane.entries.indexOf(topEntry) : -1;
        renderRows(side);
        pane.listing.scrollTop = nextTop < 0 ? scrollTop : nextTop * rowHeight + scrollTop % rowHeight;
      } else {
        pane.listing.scrollTop = 0;
      }
      renderRows(side);
      updatePaneFooter(pane);
      onSelectionChanged(side);
      onStateChanged();
    }
  }

  function showFilter(pane, visible) {
    pane.filterOpen = visible;
    $(".pane-filter", pane.el).hidden = !visible;
    const toggle = $(".filter-toggle", pane.el);
    toggle.setAttribute("aria-expanded", String(visible));
    toggle.title = visible ? t("ws.pane.filterCloseTitle") : t("ws.pane.filterOpenTitle");
  }

  function focusFilter(side) {
    const pane = panes[side];
    showFilter(pane, true);
    const input = $(".pane-filter-text", pane.el);
    input.focus();
    input.select();
  }

  function clearFilter(side) {
    const pane = panes[side];
    pane.filterText = "";
    pane.filterKind = "all";
    applyFilter(side);
  }

  function schedulePaneFrame(side, { scroll = false, sizeEntries = null, sizeOrderChanged = false } = {}) {
    const pane = panes[side];
    if (!pane.frame) {
      pane.frame = { scroll: false, sizes: new Set(), sizeOrderChanged: false, listing: null };
      requestAnimationFrame(() => {
        const frame = pane.frame;
        pane.frame = null;
        const sizesChanged = frame.listing === pane.directoriesByName && frame.sizes.size > 0;
        if (sizesChanged) {
          const sort = frame.sizeOrderChanged && pane.sort.key === "size"
            && !(pane.viewOptions.foldersFirst && pane.viewOptions.foldersAlphabetical);
          if (sort) {
            // Laufende, unvollständige und fehlende Werte bilden dieselbe
            // Sortiergruppe. Nur geänderte sortierbare Größen können sie verlassen.
            resortPane(side, { preserveAnchor: true });
          }
          renderRows(side, { measure: false });
          if (pane.footerSelection && [...frame.sizes].some(entry => pane.footerSelection.folders.has(entry))) {
            pane.footerSelection = null;
          }
          updatePaneFooter(pane);
          onDirectorySizeChange(side, frame.sizes);
          if (sort) onSelectionChanged(side);
        } else if (frame.scroll && pane.entries.length > VIRTUALIZE_AFTER) {
          renderRows(side, { measure: false, scrollOnly: true });
        }
        if (frame.scroll) onStateChanged();
      });
    }
    const frame = pane.frame;
    frame.scroll ||= scroll;
    if (sizeEntries) {
      if (frame.listing !== pane.directoriesByName) {
        frame.listing = pane.directoriesByName;
        frame.sizes.clear();
        frame.sizeOrderChanged = false;
      }
      for (const entry of sizeEntries) frame.sizes.add(entry);
      frame.sizeOrderChanged ||= sizeOrderChanged;
    }
  }

  function renderDirectorySizeChange(side, sizeEntries, sizeOrderChanged) {
    schedulePaneFrame(side, { sizeEntries, sizeOrderChanged });
  }

  function applyViewOptions(side, { renderNow = true } = {}) {
    const pane = panes[side];
    if (!pane.el) return;
    pane.el.dataset.density = pane.viewOptions.density;
    pane.el.dataset.textSize = pane.viewOptions.textSize;
    pane.el.classList.toggle("view-bold-folders", pane.viewOptions.boldFolders);
    pane.el.classList.toggle("view-zebra", pane.viewOptions.zebraRows);
    pane.columns?.setVisibility(pane.viewOptions.columns);
    pane.viewPopover?.sync();
    if (renderNow) render(side);
  }

  function updateViewOptions(side, next, changedKey, { persist = true } = {}) {
    const pane = panes[side];
    const oldShowHidden = pane.viewOptions.showHidden;
    pane.viewOptionsRevision++;
    pane.viewOptions = next;
    if (persist) saveFolderViewOptions(paneLocation(pane), next);
    const sortReset = ensureVisibleSort(pane);
    applyViewOptions(side, { renderNow: false });
    if (changedKey === "textSize") pane.columns?.refreshDefaults();
    if (sortReset || changedKey === "foldersFirst" || changedKey === "foldersAlphabetical") {
      resortPane(side);
    }
    if (oldShowHidden !== next.showHidden && pane.path) {
      const selected = pane.entries[pane.cursor];
      return loadPane(side, pane.path, {
        push: false,
        keepSelName: selected ? selected.name : null,
      });
    }
    renderSortedListing(side);
    onStateChanged();
  }

  function renderRows(side, options) {
    const pane = panes[side];
    renderPaneRows(side, pane, options);
  }

  function paneSelectionSize(pane) {
    const cached = pane.footerSelection;
    if (cached?.selection === pane.sel && cached.entries === pane.entries) return cached;
    const summary = { selection: pane.sel, entries: pane.entries, known: 0, bytes: 0,
      unknown: 0, approximate: false, folders: new Set() };
    for (const index of pane.sel) {
      const entry = pane.entries[index];
      if (!entry) continue;
      if (entry.is_dir) summary.folders.add(entry);
      const bytes = entry.is_symlink ? null
        : entry.is_dir ? knownDirectorySize(entry.directorySize)
        : entry.is_file && Number.isFinite(entry.size) ? entry.size : null;
      if (bytes == null || bytes < 0) {
        summary.unknown += 1;
      } else {
        summary.known += 1;
        summary.bytes += bytes;
        summary.approximate ||= entry.directorySize?.status === "observed";
      }
    }
    pane.footerSelection = summary;
    return summary;
  }

  function updatePaneFooter(pane) {
    const dirs = pane.directoryCount;
    const files = pane.entries.length - dirs;
    const parts = [tn("ws.pane.footer.dirs", dirs), tn("ws.pane.footer.files", files)];
    if (pane.filterText.trim() || pane.filterKind !== "all" || pane.hideMatches) {
      parts.push(t("ws.pane.footer.filtered", { shown: pane.entries.length, total: pane.allEntries.length }));
    }
    if (pane.sel.size > 0) {
      parts.push(t("ws.pane.footer.selected", { count: pane.sel.size }));
      const size = paneSelectionSize(pane);
      if (size.known > 0) parts.push(`${size.approximate ? "≈ " : ""}${fmtEntrySize(size.bytes)}`);
      if (size.unknown > 0) parts.push(tn("ws.pane.footer.unknownSize", size.unknown));
    } else {
      pane.footerSelection = null;
    }
    const count = $(".count", pane.el);
    const text = parts.join(" · ");
    if (count.textContent !== text) count.textContent = text;
  }

  function refreshPaneStatus() {
    for (const side of ["left", "right"]) {
      const pane = panes[side];
      if (!pane.el) continue;
      updatePaneFooter(pane);
      const opposite = panes[side === "left" ? "right" : "left"];
      const mount = availableSpace(opposite);
      const status = $(".pane-target-space", pane.el);
      status.hidden = !mount;
      const size = mount ? fmtEntrySize(mount.available_bytes) : "";
      const text = mount ? t("ws.pane.footer.oppositeFree", { size }) : "";
      if (status.textContent !== text) status.textContent = text;
      status.title = mount ? t("ws.pane.footer.oppositeFreeTitle",
        { name: mount.name, path: mount.path, size }) : "";
    }
  }

  function updateListingOmissions(pane) {
    const button = $(".listing-omissions-toggle", pane.el);
    const reportField = $(".listing-omissions-text", pane.el);
    const omissions = pane.listingOmissions;
    if (!omissions.length && [button, reportField].includes(document.activeElement)) {
      pane.listing.focus();
    } else if (!pane.listingOmissionsExpanded && document.activeElement === reportField) {
      button.focus();
    }
    button.hidden = !omissions.length;
    button.textContent = t("ws.pane.omissionsCount", { count: omissions.length });
    button.setAttribute("aria-label", tn("ws.pane.omissionsAria", omissions.length, { count: omissions.length }));
    button.setAttribute("aria-expanded", String(pane.listingOmissionsExpanded && omissions.length > 0));
    reportField.hidden = !pane.listingOmissionsExpanded || !omissions.length;
    if (reportField.value !== pane.listingOmissionText) reportField.value = pane.listingOmissionText;
  }

  function renderFilter(pane) {
    showFilter(pane, pane.filterOpen || Boolean(pane.filterText) || pane.filterKind !== "all");
    const text = $(".pane-filter-text", pane.el);
    if (text.value !== pane.filterText) text.value = pane.filterText;
    $(".pane-filter-kind", pane.el).value = pane.filterKind;
    $(".pane-filter-clear", pane.el).disabled = !pane.filterText && pane.filterKind === "all";
  }

  function render(side) {
    const pane = panes[side];
    $(".path", pane.el).value = pane.path;
    renderFilter(pane);
    const providerLabel = pane.provider === "ftps" && pane.securityStatus === "plaintext"
      ? "FTP"
      : pane.provider.toUpperCase();
    $(".path", pane.el).title = pane.provider !== "local"
      ? `${t("ws.pane.remotePathTitle", {
        provider: providerLabel,
        profile: pane.profileName || pane.profileId,
        session: pane.sessionGeneration || "–",
      })}${pane.provider === "sftp" && pane.securityStatus === "sftp_path_best_effort"
        ? ` · ${t("ws.pane.sftpListingBestEffort")}`
        : ""}`
      : pane.path;
    renderLocation(pane, path => {
      if (!running()) {
        pane.listing.focus();
        void loadPane(side, path);
      }
    }, () => focusPath(side));
    renderSortedListing(side);
    updateListingOmissions(pane);
    refreshPaneStatus();
  }

  function renderSortedListing(side) {
    const pane = panes[side];
    renderRows(side);
    $$(".list-header .col[data-sort]", pane.el).forEach((column) => {
      const selected = column.dataset.sort === pane.sort.key;
      column.classList.toggle("sorted", selected);
      column.classList.toggle("desc", selected && pane.sort.dir === -1);
      const label = column.dataset.sortLabel || column.textContent.trim();
      column.dataset.sortLabel = label;
      column.setAttribute(
        "aria-label",
        selected
          ? (pane.sort.dir === 1 ? t("column.sort.asc", { label }) : t("column.sort.desc", { label }))
          : t("column.sort.action", { label }),
      );
    });
    updatePaneFooter(pane);
    onSelectionChanged(side);
  }

  function refreshSelection(side) {
    const pane = panes[side];
    updatePaneRowSelection(side, pane);
    updatePaneFooter(pane);
    onSelectionChanged(side);
    onStateChanged();
  }

  function scrollCursorIntoView(side) {
    const pane = panes[side];
    if (pane.entries.length > VIRTUALIZE_AFTER) {
      const rowHeight = paneRowHeight(side);
      const itemTop = pane.cursor * rowHeight;
      const itemBottom = itemTop + rowHeight;
      const viewportTop = pane.listing.scrollTop;
      const viewportBottom = viewportTop + pane.listing.clientHeight;
      if (itemTop < viewportTop) pane.listing.scrollTop = itemTop;
      else if (itemBottom > viewportBottom) {
        pane.listing.scrollTop = Math.max(0, itemBottom - pane.listing.clientHeight);
      }
      renderRows(side, { measure: false, scrollOnly: true });
      return;
    }
    const row = $(`.row[data-i="${pane.cursor}"]`, pane.listing);
    if (row) row.scrollIntoView({ block: "nearest" });
  }

  function rangeSet(a, b) {
    const set = new Set();
    const [low, high] = a <= b ? [a, b] : [b, a];
    for (let index = low; index <= high; index += 1) set.add(index);
    return set;
  }

  function moveCursorTo(side, index, extend) {
    const pane = panes[side];
    if (!pane.entries.length) return;
    index = Math.max(0, Math.min(index, pane.entries.length - 1));
    pane.cursor = index;
    if (extend && pane.anchor >= 0) pane.sel = rangeSet(pane.anchor, index);
    else {
      pane.anchor = index;
      pane.sel = new Set([index]);
    }
    scrollCursorIntoView(side);
    refreshSelection(side);
  }

  function moveCursor(side, delta, extend) {
    moveCursorTo(side, panes[side].cursor + delta, extend);
  }

  function pageSize(side) {
    const pane = panes[side];
    return Math.max(1, Math.floor(pane.listing.clientHeight / paneRowHeight(side)) - 1);
  }

  function selectAll(side) {
    const pane = panes[side];
    pane.sel = new Set(pane.entries.map((_, index) => index));
    refreshSelection(side);
  }

  function clearSelection(side) {
    panes[side].sel = new Set();
    refreshSelection(side);
  }

  /** @param {"left" | "right"} side
   * @param {import("./file-opening-wire.js").RemoteOpenMode} mode
   * @param {import("./file-opening-wire.js").SnapshotVerification} verification
   */
  async function openCursor(side, mode = "original", verification = "streaming") {
    const pane = panes[side];
    const entry = pane.entries[pane.cursor];
    if (!entry) return;
    if (!isEntryNameSafe(entry)) {
      return showDock(`<span class="pill delete">${escapeHtml(t("ws.common.unsafeFilenamePill"))}</span>${escapeHtml(t("ws.pane.unsafeNameOpenBody"))}`, { closable: true });
    }
    const path = joinPath(pane.path, entry.name, pane.provider);
    if (entry.is_dir) return navigateFolder ? navigateFolder(side, entry.name, path) : loadPane(side, path);
    if (!entry.is_file || entry.is_symlink) {
      return showDock(`<span class="pill none">${escapeHtml(t("ws.pane.notOpenedPill"))}</span>${escapeHtml(t("ws.pane.notOpenedBody"))}`, { closable: true });
    }
    try {
      if (pane.provider === "local") {
        await invoke("open_path", { path });
        showDock(`<span class="pill ok">${escapeHtml(t("ws.pane.openedPill"))}</span>${escapeHtml(t("ws.pane.openedBody", { name: entry.name }))}`, { closable: true });
      } else {
        const request = /** @satisfies {import("./file-opening-wire.js").OpenRemoteSnapshotRequestWire} */ ({
          endpoint: paneEndpoint(pane), path, mode, verification,
        });
        await invoke("open_remote_snapshot", { request });
      }
    } catch (error) {
      showError(t("ws.common.openFailed"), error);
    }
  }

  function goUp(side) {
    const pane = panes[side];
    if (pane.parent) {
      const cameFrom = baseName(pane.path, pane.provider);
      if (navigateFolder) return navigateFolder(side, null, pane.parent, { keepSelName: cameFrom });
      return loadPane(side, pane.parent, { keepSelName: cameFrom });
    }
  }

  function goHome(side) {
    const pane = panes[side];
    pane.navigationRevision += 1;
    if (pane.provider !== "local") return loadPane(side, "/");
    // Schon der Default-Abruf gehört zu dieser Navigation. Ohne das frühe Token
    // könnte ein dazwischen gestarteter manueller Pfadwechsel nach der langsamen
    // Antwort wieder vom Home-Pfad überschrieben werden.
    const request = ++pane.loadSeq;
    pane.navigationPending = true;
    onSelectionChanged(side);
    invoke("default_dirs")
      .then(defaults => {
        if (request === pane.loadSeq) return loadPane(side, defaults[side]);
      })
      .catch(error => {
        if (request === pane.loadSeq) showError(t("ws.common.error"), error);
      })
      .finally(() => {
        if (request === pane.loadSeq) { pane.navigationPending = false; onSelectionChanged(side); }
      });
  }

  function refresh(side) {
    const pane = panes[side];
    const selected = pane.entries[pane.cursor];
    loadPane(side, pane.path, {
      push: false,
      keepSelName: selected ? selected.name : null,
    });
  }

  function back(side) {
    const pane = panes[side];
    if (pane.hpos > 0) {
      const historyPosition = pane.hpos - 1;
      loadPane(side, pane.history[historyPosition], { push: false, historyPosition });
    }
  }

  function forward(side) {
    const pane = panes[side];
    if (pane.hpos < pane.history.length - 1) {
      const historyPosition = pane.hpos + 1;
      loadPane(side, pane.history[historyPosition], { push: false, historyPosition });
    }
  }

  function focusPath(side) {
    const input = $(".path", panes[side].el);
    input.focus();
    input.select();
  }

  function swapPanes() {
    const left = {
      provider: panes.left.provider,
      profileId: panes.left.profileId,
      profileRevision: panes.left.profileRevision,
      profileName: panes.left.profileName,
      securityStatus: panes.left.securityStatus,
      quarantineCapabilities: panes.left.quarantineCapabilities,
      securityNoticeKey: panes.left.securityNoticeKey,
      path: panes.left.path,
    };
    const right = {
      provider: panes.right.provider,
      profileId: panes.right.profileId,
      profileRevision: panes.right.profileRevision,
      profileName: panes.right.profileName,
      securityStatus: panes.right.securityStatus,
      quarantineCapabilities: panes.right.quarantineCapabilities,
      securityNoticeKey: panes.right.securityNoticeKey,
      path: panes.right.path,
    };
    setPaneLocation("left", right);
    setPaneLocation("right", left);
  }

  function setPaneLocation(side, location, opts) {
    const pane = panes[side];
    // Zielpfad VOR dem Leeren bestimmen: der lokale Fallback nutzt den bisherigen Pfad.
    const provider = location.provider || "local";
    if (provider !== "local"
        && (!Number.isSafeInteger(location.profileRevision) || location.profileRevision < 0)) {
      showError(t("ws.pane.remotePaneError"), {
        code: "plan_drift",
        message: t("ws.pane.profileMissingRevision"),
      });
      return Promise.resolve(false);
    }
    invalidateTargetBadge(side);
    const targetPath = location.path || (provider !== "local" ? "/" : pane.path);
    pane.navigationRevision += 1;
    pane.provider = provider;
    pane.profileId = location.profileId || null;
    pane.profileRevision = provider === "local" ? null : location.profileRevision;
    pane.profileName = location.profileName || null;
    pane.securityStatus = location.securityStatus || null;
    // Bis der Backendstatus nach dem ersten Listing gebunden ist, bleibt jeder Remote-Provider
    // fail-closed. So kann ein Klick im schmalen Endpunktwechsel-Fenster keine
    // Quarantäneoperation mit einer alten Capability starten.
    pane.quarantineCapabilities = location.quarantineCapabilities
      || (provider !== "local" ? { listing: false, restore: false, purge: false } : null);
    pane.securityNoticeKey = location.securityNoticeKey || null;
    pane.history = [];
    pane.hpos = -1;
    clearPaneContents(pane);
    pane.viewOptions = loadViewOptions(paneLocation(pane, targetPath));
    ensureVisibleSort(pane);
    if (pane.el) {
      applyViewOptions(side, { renderNow: false });
      render(side);
    }
    renderConnections();
    return loadPane(side, targetPath, opts);
  }

  /** Macht eine Pane sofort wirkungslos, noch bevor ein langsamer lokaler
   * Standardpfad geladen wird. Alte Remote-Zeilen und laufende Listings besitzen
   * danach weder einen Endpunkt noch ein gültiges Requesttoken. */
  function disablePane(side) {
    const pane = panes[side];
    pane.loadSeq += 1;
    pane.navigationPending = false;
    pane.directorySizeToken += 1;
    pane.provider = "local";
    pane.profileId = null;
    pane.profileRevision = null;
    pane.profileName = null;
    pane.securityStatus = null;
    pane.quarantineCapabilities = null;
    pane.securityNoticeKey = null;
    clearPaneContents(pane);
    pane.history = [];
    pane.hpos = -1;
    invalidateTargetBadge(side);
    onPanesChanged();
    if (pane.el) render(side);
  }

  /** Ein reines Umbenennen ändert weder Endpunkt noch laufende Dateiliste. Der
   * sichtbare Pane-Titel kann deshalb ohne erneutes Remote-Listing nachziehen. */
  function updateProfileName(provider, profileId, profileName) {
    for (const side of ["left", "right"]) {
      const pane = panes[side];
      if (pane.provider === provider && pane.profileId === profileId) {
        pane.profileName = profileName;
        render(side);
      }
      renderTabs(side);
    }
  }

  function setSort(side, key) {
    const pane = panes[side];
    if (!pane || !SORT_KEYS.has(key) || !sortColumnVisible(pane, key)) return;
    if (pane.sort.key === key) pane.sort.dir = -pane.sort.dir;
    else pane.sort = { key, dir: 1 };
    resortPane(side);
    renderSortedListing(side);
    onStateChanged();
  }

  function toggleHidden(side) {
    const pane = panes[side];
    updateViewOptions(
      side,
      { ...pane.viewOptions, showHidden: !pane.viewOptions.showHidden },
      "showHidden",
    );
  }

  function typeAhead(side, char) {
    const pane = panes[side];
    if (!pane.entries.length) return;
    const now = performance.now();
    if (now - pane.typeTime > TYPE_RESET_MS) pane.typeBuffer = "";
    pane.typeTime = now;
    const next = normalizeSearchText(char);
    const repeated = pane.typeBuffer.length >= 1
      && [...pane.typeBuffer].every(value => value === pane.typeBuffer[0]);
    const cycling = repeated && next === pane.typeBuffer[0];
    let prefix;
    let start;
    if (cycling) {
      pane.typeBuffer += next;
      prefix = pane.typeBuffer[0];
      start = pane.cursor + 1;
    } else {
      pane.typeBuffer += next;
      prefix = pane.typeBuffer;
      start = pane.cursor < 0 ? 0 : pane.cursor;
    }
    for (let offset = 0; offset < pane.entries.length; offset += 1) {
      const index = (start + offset) % pane.entries.length;
      const entry = pane.entries[index];
      const [name, label] = entrySearchKeys(entry);
      if (name.startsWith(prefix) || label.startsWith(prefix)) {
        moveCursorTo(side, index, false);
        return;
      }
    }
  }

  function wirePane(side) {
    const pane = panes[side];
    pane.el = document.querySelector(`.pane[data-side="${side}"]`);
    pane.listing = $(".listing", pane.el);
    pane.tabsView = createPaneTabsView({ side, paneEl: pane.el,
      select: id => { activate(side); return selectTab(side, id); },
      close: id => { activate(side); return closeTab(side, id); },
      add: () => { activate(side); return addTab(side); }, locked: running,
      profileName: location => resolveProfile(location.provider, location.profileId)?.profileName,
    });
    // Spaltentrenner samt gemerkten Breiten. Jede Änderung zeichnet die Zeilen neu,
    // weil das Datumsformat von der verfügbaren Breite abhängt.
    pane.columns = initPaneColumns(side, pane.el, {
      onChange: () => renderRows(side),
      fitWidth: key => fitColumnWidth(side, key),
    });
    pane.viewPopover = initViewOptionsPopover({
      side,
      paneEl: pane.el,
      getLocation: () => paneLocation(pane),
      getOptions: () => pane.viewOptions,
      onOptionsChange: (next, key) => updateViewOptions(side, next, key),
      onReset: (next) => updateViewOptions(side, next, "reset", { persist: false }),
      onByteUnitsChange: changeByteUnits,
      onLocalFolderSizesChange: changeLocalFolderSizes,
    });
    applyViewOptions(side, { renderNow: false });

    const omissionsReport = $(".listing-omissions-text", pane.el);
    omissionsReport.id = `${side}-listing-omissions`;
    $(".listing-omissions-toggle", pane.el).setAttribute("aria-controls", omissionsReport.id);
    $(".listing-omissions-toggle", pane.el).addEventListener("click", event => {
      pane.listingOmissionsExpanded = !pane.listingOmissionsExpanded;
      updateListingOmissions(pane);
      // Die Pane-Aktivierung setzt zuvor Listenfokus; der betätigte Knopf
      // benötigt ihn auch nach nativer AX-/Mausbedienung ausdrücklich zurück.
      event.currentTarget.focus();
    });
    pane.el.addEventListener("mousedown", event => {
      // Eingabefelder behalten beim Markieren den Fokus. Sonst legt sich die
      // Pfadanzeige während des Mausklicks wieder über das Textfeld.
      activate(side, { focus: !event.target.closest("input, select, textarea") });
    });
    pane.el.addEventListener("focusin", () => activate(side, { focus: false }));
    $(".filter-toggle", pane.el).addEventListener("click", () => {
      if (!pane.filterOpen) return focusFilter(side);
      if (pane.filterText || pane.filterKind !== "all") clearFilter(side);
      showFilter(pane, false);
      pane.listing.focus();
    });
    const filter = $(".pane-filter-text", pane.el);
    filter.addEventListener("input", () => {
      pane.filterText = filter.value;
      applyFilter(side);
    });
    $(".pane-filter-kind", pane.el).addEventListener("change", event => {
      pane.filterKind = event.target.value;
      applyFilter(side);
    });
    $(".pane-filter-clear", pane.el).addEventListener("click", () => {
      clearFilter(side);
      filter.focus();
    });
    pane.el.addEventListener("keydown", event => {
      if (event.key === "Escape" && pane.filterOpen && !event.defaultPrevented && !event.isComposing
          && !$(".view-options-popover:not([hidden])", pane.el)) {
        if (pane.filterText || pane.filterKind !== "all") clearFilter(side);
        showFilter(pane, false);
        pane.listing.focus();
        event.preventDefault();
        event.stopPropagation();
      }
    });
    pane.listing.addEventListener("click", (event) => {
      const sizeAction = event.target.closest("[data-directory-size]");
      if (sizeAction) {
        const row = sizeAction.closest(".row");
        const entry = row ? pane.entries[Number(row.dataset.i)] : null;
        if (entry && directorySizeEligible(entry)) {
          void startDirectorySizes(side, [entry.name], {
            recalculate: sizeAction.dataset.directorySize === "recalculate",
          });
        }
        event.preventDefault();
        event.stopPropagation();
        return;
      }
      const row = event.target.closest(".row");
      if (!row) {
        clearSelection(side);
        return;
      }
      const index = Number(row.dataset.i);
      if (event.shiftKey) {
        pane.cursor = index;
        pane.sel = rangeSet(pane.anchor, index);
      } else if (isMac ? event.metaKey : event.ctrlKey) {
        pane.sel = new Set(pane.sel);
        if (pane.sel.has(index)) pane.sel.delete(index);
        else pane.sel.add(index);
        pane.cursor = index;
        pane.anchor = index;
      } else {
        pane.cursor = index;
        pane.anchor = index;
        pane.sel = new Set([index]);
      }
      refreshSelection(side);
    });

    pane.listing.addEventListener("dblclick", (event) => {
      if (event.target.closest("[data-directory-size]")) {
        event.preventDefault();
        return;
      }
      const row = event.target.closest(".row");
      if (!row) return;
      const index = Number(row.dataset.i);
      pane.cursor = index;
      pane.anchor = index;
      pane.sel = new Set([index]);
      refreshSelection(side);
      openCursor(side);
    });

    // Rechtsklick auf eine fremde Zeile wählt sie zuerst aus. Auf leerer Fläche
    // bleibt nur die Ordneraktion verfügbar, wie bei nativen Dateimanagern.
    pane.listing.addEventListener("contextmenu", (event) => {
      event.preventDefault();
      activate(side);
      const row = event.target.closest(".row");
      if (row) {
        const index = Number(row.dataset.i);
        if (!pane.sel.has(index)) {
          pane.cursor = index;
          pane.anchor = index;
          pane.sel = new Set([index]);
        } else {
          pane.cursor = index;
        }
        refreshSelection(side);
      } else {
        clearSelection(side);
      }
      showContextMenu(side, event.clientX, event.clientY);
    });

    // Ordnerzeilen als Drag-Quelle für die Favoriten-Seitenleiste. Der Payload trägt
    // Endpoint, Anzeigename und absoluten Providerpfad; die Sicherheitsprüfung bleibt
    // beim Backend. Profil-IDs sind Referenzen und enthalten keine Zugangsdaten.
    pane.listing.addEventListener("dragstart", (event) => {
      const row = event.target.closest(".row");
      const entry = row ? pane.entries[Number(row.dataset.i)] : null;
      if (!entry || !isEntryNameSafe(entry)) {
        event.preventDefault();
        return;
      }
      if (entry.is_dir && !entry.is_symlink) event.dataTransfer.setData(FOLDER_DRAG_TYPE, JSON.stringify({
        path: joinPath(pane.path, entry.name, pane.provider),
        name: entry.name,
        provider: pane.provider,
        profileId: pane.profileId,
      }));
      event.dataTransfer.effectAllowed = "copy";
    });

    pane.listing.addEventListener("scroll", () => {
      hideContextMenu();
      schedulePaneFrame(side, { scroll: true });
    });
    $(".up", pane.el).addEventListener("click", () => goUp(side));
    $(".nav-back", pane.el).addEventListener("click", () => back(side));
    $(".nav-fwd", pane.el).addEventListener("click", () => forward(side));
    $(".path", pane.el).addEventListener("blur", event => { event.target.value = pane.path; });
    $(".path", pane.el).addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        loadPane(side, event.target.value.trim());
        pane.listing.focus();
      } else if (event.key === "Escape") {
        event.target.value = pane.path;
        event.preventDefault();
        pane.listing.focus();
      }
    });
    $$(".list-header .col[data-sort]", pane.el).forEach((column) => {
      column.addEventListener("click", () => setSort(side, column.dataset.sort));
      column.addEventListener("keydown", (event) => {
        if (event.key !== "Enter" && event.key !== " ") return;
        setSort(side, column.dataset.sort);
        event.preventDefault();
      });
    });
  }

  return {
    applyFilter,
    addTab,
    closeCleanedGeneratedSources,
    closeTab,
    cycleTab,
    invalidateProfileTabs,
    restoreTabs,
    tabsSnapshot,
    back,
    clearSelection,
    changeLocalFolderSizes,
    disablePane,
    focusFilter,
    focusPath,
    forward,
    goHome,
    goUp,
    loadPane,
    revealEntry,
    revealAnalysisSelection,
    moveCursor,
    moveCursorTo,
    onDirectorySizeDone,
    onDirectorySizeError,
    onDirectorySizeResult,
    openCursor,
    optionId,
    pageSize,
    paneRowHeight,
    panes,
    rangeSet,
    refresh,
    refreshColumnDefaults,
    refreshPaneStatus,
    refreshSelection,
    startDirectorySizes,
    renderRows,
    scrollCursorIntoView,
    selectAll,
    setPaneLocation,
    showGeneratedSource,
    setSort,
    swapPanes,
    toggleHidden,
    typeAhead,
    updateProfileName,
    openViewOptions: side => panes[side]?.viewPopover?.open(),
    wirePane,
  };
}

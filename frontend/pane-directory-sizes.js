// @ts-check

import { t } from "./i18n.js";
import { paneEndpoint } from "./pane-endpoint.js";
import { directorySizeEligible, knownDirectorySize } from "./pane-rows.js";
import { invoke } from "./tauri-api.js";
import { localFolderSizesEnabled, setLocalFolderSizesEnabled } from "./view-options.js";

/** @typedef {import("./pane-endpoint.js").PaneEndpointLocation} PaneEndpointLocation */
/** @typedef {import("./pane-endpoint.js").BidirectionalEndpointRequest} BidirectionalEndpointRequest */
/** @typedef {"left" | "right"} PaneSide */
/** @typedef {{ side: PaneSide, endpoint: BidirectionalEndpointRequest, names: string[], sessionGeneration?: number | null, recalculate: boolean, clientToken: number }} DirectorySizeRequest */
/** @typedef {{ status: string, error?: unknown }} DirectorySizeStatus */
/** @typedef {{ name: string, directorySize?: DirectorySizeStatus }} SizeEntry */
/** @typedef {{ side: PaneSide, parent: string, client_token: number }} DirectorySizeEvent */
/** @typedef {PaneEndpointLocation & {
 * entries: SizeEntry[], directoriesByName: Map<string, SizeEntry>,
 * directorySizeEntries: Set<SizeEntry>, directorySizeToken: number,
 * sessionGeneration?: number | null, el?: HTMLElement | null, viewPopover?: { sync: () => void } | null
 * }} DirectorySizePane */

/** @param {{
 * panes: Record<PaneSide, DirectorySizePane>,
 * onGlobalPreferenceChange: (change: {localFolderSizes: boolean}) => void,
 * renderDirectorySizeChange: (side: PaneSide, entries: Iterable<SizeEntry>, sortChanged: boolean) => void,
 * showError: (context: string, error: unknown) => void
 * }} dependencies */
export function createPaneDirectorySizes({
  panes, onGlobalPreferenceChange, renderDirectorySizeChange, showError,
}) {
  /** @param {PaneSide} side */
  async function cancelDirectorySizeRun(side, { clear = true } = {}) {
    const pane = panes[side];
    pane.directorySizeToken += 1;
    if (clear && pane.directorySizeEntries.size) {
      const changed = [...pane.directorySizeEntries];
      const sortChanged = changed.some(entry => knownDirectorySize(entry.directorySize) != null);
      for (const entry of changed) delete entry.directorySize;
      pane.directorySizeEntries.clear();
      if (pane.el) renderDirectorySizeChange(side, changed, sortChanged);
    }
    // Ein fehlgeschlagener Abbruch darf Navigation nicht sperren. Das Frontend-
    // Token verwirft in diesem Fehlerfall weiterhin jedes verspätete Resultat.
    try {
      await invoke("cancel_directory_sizes", { side });
    } catch (_) {
      // Der nächste Backend-Start ersetzt denselben panegebundenen Lauf zusätzlich.
    }
  }

  /**
   * @param {PaneSide} side
   * @param {Iterable<string>} names
   */
  async function startDirectorySizes(side, names, { recalculate = false, automatic = false } = {}) {
    const pane = panes[side];
    const entries = [...new Set(names)].map(name => pane.directoriesByName.get(name)).filter(entry => entry !== undefined);
    if (!entries.length || !pane.path) return;

    // Pro Pane existiert genau ein Größenlauf. Ein manueller Neulauf ersetzt einen
    // noch laufenden Batch; fertige Resultate anderer Ordner bleiben sichtbar.
    const token = ++pane.directorySizeToken;
    const changed = new Set(entries);
    for (const entry of pane.directorySizeEntries) {
      if (entry.directorySize?.status === "loading") {
        delete entry.directorySize;
        pane.directorySizeEntries.delete(entry);
        changed.add(entry);
      }
    }
    const sortChanged = entries.some(entry => knownDirectorySize(entry.directorySize) != null);
    for (const entry of entries) {
      entry.directorySize = { status: "loading" };
      pane.directorySizeEntries.add(entry);
    }
    renderDirectorySizeChange(side, changed, sortChanged);
    const parent = pane.path;
    try {
      await invoke("start_directory_sizes", {
        request: /** @satisfies {DirectorySizeRequest} */ ({
          side,
          endpoint: paneEndpoint(pane),
          names: entries.map(entry => entry.name),
          ...(pane.provider === "local"
            ? {}
            : { sessionGeneration: pane.sessionGeneration }),
          recalculate,
          clientToken: token,
        }),
      });
    } catch (error) {
      if (token !== pane.directorySizeToken || parent !== pane.path) return;
      for (const entry of entries) entry.directorySize = { status: "failed", error };
      renderDirectorySizeChange(side, entries, false);
      showError(automatic ? t("ws.dirSize.autoError") : t("ws.dirSize.error"), error);
    }
  }

  /** @param {PaneSide} side */
  function startAutomaticDirectorySizes(side) {
    const pane = panes[side];
    if (pane.provider !== "local" || !localFolderSizesEnabled()) return;
    const names = pane.entries.filter(directorySizeEligible).map(entry => entry.name);
    if (names.length) void startDirectorySizes(side, names, { automatic: true });
  }

  /** @param {boolean} enabled */
  function changeLocalFolderSizes(enabled, persist = true, notify = true) {
    if (persist && notify) {
      onGlobalPreferenceChange({ localFolderSizes: Boolean(enabled) });
      return;
    }
    setLocalFolderSizesEnabled(enabled, persist);
    for (const side of /** @type {const} */ (["left", "right"])) {
      const pane = panes[side];
      pane.viewPopover?.sync();
      if (pane.provider !== "local" || !pane.path) continue;
      if (enabled) startAutomaticDirectorySizes(side);
      else void cancelDirectorySizeRun(side);
    }
  }

  /** @param {PaneSide} side @param {DirectorySizeEvent} payload */
  function directorySizeEventMatches(side, payload) {
    const pane = panes[side];
    return payload?.side === side
      && payload.client_token === pane.directorySizeToken
      && payload.parent === pane.path;
  }

  /** @param {DirectorySizeEvent & {name: string, result: DirectorySizeStatus}} payload */
  function onDirectorySizeResult(payload) {
    const side = payload?.side;
    if (!panes[side] || !directorySizeEventMatches(side, payload)) return;
    const pane = panes[side];
    const entry = pane.directoriesByName.get(payload.name);
    if (!entry || !pane.directorySizeEntries.has(entry)) return;
    const sortChanged = knownDirectorySize(entry.directorySize) !== knownDirectorySize(payload.result);
    entry.directorySize = payload.result;
    renderDirectorySizeChange(side, [entry], sortChanged);
  }

  /**
   * Beendet einen Messlauf und gibt jeder noch wartenden Zeile ihren Endzustand.
   *
   * Eine Zeile, die auf „lädt“ stehen bleibt, würde eine laufende Messung
   * vortäuschen, die es nicht mehr gibt. Das Ereignis wird nur angenommen, wenn
   * es zum aktuellen Lauf genau dieser Pane gehört.
   * @param {DirectorySizeEvent} payload
   * @param {DirectorySizeStatus} pendingResult
   */
  function finishDirectorySizeRun(payload, pendingResult) {
    const side = payload?.side;
    if (!panes[side] || !directorySizeEventMatches(side, payload)) return false;
    const pane = panes[side];
    const changed = [];
    for (const entry of pane.directorySizeEntries) {
      if (entry.directorySize?.status === "loading") {
        entry.directorySize = pendingResult;
        changed.push(entry);
      }
    }
    if (changed.length) renderDirectorySizeChange(side, changed, false);
    return true;
  }

  /** @param {DirectorySizeEvent} payload */
  function onDirectorySizeDone(payload) {
    finishDirectorySizeRun(payload, { status: "cancelled" });
  }

  /** @param {DirectorySizeEvent & {error: unknown}} payload */
  function onDirectorySizeError(payload) {
    if (!finishDirectorySizeRun(payload, { status: "failed", error: payload.error })) return;
    showError(t("ws.dirSize.error"), payload.error);
  }

  return {
    cancelDirectorySizeRun,
    startDirectorySizes,
    startAutomaticDirectorySizes,
    changeLocalFolderSizes,
    onDirectorySizeResult,
    onDirectorySizeDone,
    onDirectorySizeError,
  };
}

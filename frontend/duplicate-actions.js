import { invoke } from "./tauri-api.js";
import { duplicateDialog } from "./duplicate-dialog.js";
import { t } from "./i18n.js";
import { escapeHtml, isEntryNameSafe, joinPath } from "./ui-utils.js";

/** @typedef {"left" | "right"} PaneSide */
/** @typedef {{provider: string, path: string, profileId?: string | null,
 * profileRevision?: number | null, navigationRevision: number}} DuplicatePane */

/** @param {{
 * panes: Record<PaneSide, DuplicatePane>, activeSide: () => PaneSide,
 * selectedEntries: (side: PaneSide) => {name: string, safely_decoded?: boolean}[],
 * blocked: () => boolean, showDock: (message: string, options: {closable: boolean}) => void,
 * showError: (title: string, error: unknown) => void
 * }} dependencies */
export function createDuplicateActions({ panes, activeSide, selectedEntries, blocked, showDock, showError }) {
  let generation = 0;
  async function duplicate(side = activeSide()) {
    if (blocked()) return;
    const pane = panes[side];
    const entries = selectedEntries(side);
    if (!entries.length) return;
    if (!pane.path || entries.some(entry => !isEntryNameSafe(entry))) {
      showDock(`<span class="pill warn">${escapeHtml(t("tools.duplicate.notPreparedPill"))}</span>${escapeHtml(t("tools.duplicate.notPreparedBody"))}`, { closable: true });
      return;
    }
    const scope = { provider: pane.provider, profileId: pane.profileId, profileRevision: pane.profileRevision,
      path: pane.path, navigationRevision: pane.navigationRevision };
    const requestGeneration = ++generation;
    const current = () => requestGeneration === generation && Object.entries(scope).every(([key, value]) => panes[side][key] === value);
    /** @type {string | null} */
    let preparationId = null;
    try {
      showDock(`<span class="pill copy">${escapeHtml(t("tools.duplicate.preparingPill"))}</span>${escapeHtml(t("tools.duplicate.preparingBody"))}`, { closable: true });
      const request = /** @satisfies {import("./duplicate-wire.js").DuplicateRequestWire} */ ({
        provider: scope.provider, root: scope.path, items: entries.map(entry => joinPath(scope.path, entry.name, scope.provider)),
      });
      const preview = await invoke("prepare_duplicate", { request });
      preparationId = preview.preparationId;
      if (!current()) return;
      if (!preview.supported) {
        showDock(`<span class="pill warn">${escapeHtml(t("tools.duplicate.unavailablePill"))}</span>${escapeHtml(preview.blockers.join(" "))}`, { closable: true });
        return;
      }
      if (!preparationId || preview.mappings.length !== entries.length) {
        throw new Error(t("tools.duplicate.unboundError"));
      }
      if (!await duplicateDialog(preview) || !current()) return;
      await invoke("confirm_duplicate", { preparationId });
      showDock(`<span class="pill copy">${escapeHtml(t("tools.duplicate.queuedPill"))}</span>${escapeHtml(t("tools.duplicate.queuedBody", { count: preview.mappings.length, parent: preview.parent }))}`, { closable: true });
    } catch (error) {
      if (current()) showError(t("tools.duplicate.errorTitle"), error);
    } finally {
      if (preparationId) {
        try { await invoke("discard_duplicate", { preparationId }); } catch { /* Fensterabbau gibt den Plan ebenfalls frei. */ }
      }
    }
  }
  return { duplicate };
}

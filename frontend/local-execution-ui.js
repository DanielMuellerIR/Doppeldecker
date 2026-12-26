/** Gemeinsame Hilfen für ersetzende Hardlinks und lokale Ausführungszusagen
 *  in `local-sync-ui.js` und `content-sync-ui.js`. */

import { t } from "./i18n.js";
import { escapeHtml } from "./ui-utils.js";

export function isReplacingHardlink(action) {
  return action?.type === "CreateHardlink" && action.target_size != null;
}

export function isBestEffortLocalExecution(execution) {
  return Boolean(
    execution
      && (execution.new_file_commit === "best_effort"
        || !execution.file_flush
        || !execution.directory_flush),
  );
}

export function localExecutionWarningsHtml(execution) {
  if (!execution) return "";
  return (execution.new_file_commit === "best_effort"
    ? `<p>${escapeHtml(t("syncui.localExec.bestEffortCommit"))}</p>`
    : "")
    + (!execution.file_flush
      ? `<p>${escapeHtml(t("syncui.localExec.noFileFlush"))}</p>`
      : "")
    + (!execution.directory_flush
      ? `<p>${escapeHtml(t("syncui.localExec.noDirFlush"))}</p>`
      : "");
}

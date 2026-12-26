import { t } from "./i18n.js";
import { escapeHtml } from "./ui-utils.js";

function directoryHtml(outcome) {
  return `<li>${escapeHtml(t("syncui.common.folder"))} <code>${escapeHtml(outcome.directory || t("syncui.common.unknownParen"))}</code></li>`;
}

export function directoryDaclEffectsHtml(effects = []) {
  if (!effects.length) return "";
  return `<div class="real-card"><strong>${escapeHtml(t("syncui.dirDacl.title", { count: effects.length }))}</strong>` +
    `<p class="real-warning">${escapeHtml(t("syncui.dirDacl.warning"))}</p>` +
    `<p>${escapeHtml(t("syncui.dirDacl.info"))}</p>` +
    `<details class="operation-error-details"><summary>${escapeHtml(t("syncui.dirDacl.showAll", { count: effects.length }))}</summary><ul>${effects.map(directoryHtml).join("")}</ul></details></div>`;
}

export function directoryDaclReportHtml(...reports) {
  const completed = new Map();
  const uncertain = new Map();
  for (const report of reports) {
    for (const item of report?.completed || []) completed.set(JSON.stringify(item), item);
    for (const item of report?.uncertain || []) uncertain.set(JSON.stringify(item), item);
  }
  for (const key of completed.keys()) uncertain.delete(key);
  if (!completed.size && !uncertain.size) return "";
  const group = (items, label) => items.size
    ? `<details class="operation-error-details"><summary>${escapeHtml(t("syncui.dacl.folderGroupSummary", { label, count: items.size }))}</summary><ul>${[...items.values()].map(directoryHtml).join("")}</ul></details>` : "";
  return `<div class="directory-dacl-report quarantine-meta"><strong>${escapeHtml(t("syncui.dirDacl.reportStatus", { completed: completed.size, uncertain: uncertain.size }))}</strong>` +
    `<p>${escapeHtml(t("syncui.dirDacl.reportBody"))}</p>` +
    group(completed, t("syncui.dacl.confirmedChanges")) + group(uncertain, t("syncui.dacl.uncertainChanges")) + `</div>`;
}

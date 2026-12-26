import { t } from "./i18n.js";
import { escapeHtml } from "./ui-utils.js";

function fileHtml(outcome) {
  const scope = outcome.alias_scope || {};
  const paths = scope.selected_paths || [];
  const count = scope.observed_link_count;
  return `<li>${escapeHtml(t("syncui.fileDacl.fileObject"))} <code>${escapeHtml(outcome.file || t("syncui.common.unknownParen"))}</code> · ${escapeHtml(t("syncui.fileDacl.selectedNames", { count: paths.length }))}` +
    ` · ${escapeHtml(t("syncui.fileDacl.observedLinkCount", { count: count == null ? t("syncui.common.unknown") : String(count) }))}` +
    `<ul>${paths.map(path => `<li><code>${escapeHtml(path)}</code></li>`).join("")}</ul></li>`;
}

export function fileDaclEffectsHtml(effects = []) {
  if (!effects.length) return "";
  const aliases = effects.reduce((count, effect) => count + (effect.alias_scope?.selected_paths?.length || 0), 0);
  return `<div class="real-card"><strong>${escapeHtml(t("syncui.fileDacl.title", { objects: effects.length, aliases }))}</strong>` +
    `<p class="real-warning">${escapeHtml(t("syncui.fileDacl.warning"))}</p>` +
    `<p>${escapeHtml(t("syncui.fileDacl.info"))}</p>` +
    `<details class="operation-error-details"><summary>${escapeHtml(t("syncui.fileDacl.showAll", { count: effects.length }))}</summary><ul>${effects.map(fileHtml).join("")}</ul></details></div>`;
}

export function fileDaclReportHtml(...reports) {
  const completed = new Map();
  const uncertain = new Map();
  for (const report of reports) {
    for (const item of report?.completed || []) completed.set(JSON.stringify(item), item);
    for (const item of report?.uncertain || []) uncertain.set(JSON.stringify(item), item);
  }
  for (const key of completed.keys()) uncertain.delete(key);
  if (!completed.size && !uncertain.size) return "";
  const group = (items, label) => items.size ? `<details class="operation-error-details"><summary>${escapeHtml(t("syncui.fileDacl.groupSummary", { label, count: items.size }))}</summary><ul>${[...items.values()].map(fileHtml).join("")}</ul></details>` : "";
  return `<div class="file-dacl-report quarantine-meta"><strong>${escapeHtml(t("syncui.fileDacl.reportStatus", { completed: completed.size, uncertain: uncertain.size }))}</strong>` +
    `<p>${escapeHtml(t("syncui.fileDacl.reportBody"))}</p>` +
    group(completed, t("syncui.fileDacl.confirmed")) + group(uncertain, t("syncui.fileDacl.uncertain")) + `</div>`;
}

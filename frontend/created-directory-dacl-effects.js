import { t } from "./i18n.js";
import { escapeHtml } from "./ui-utils.js";

const itemHtml = item => `<li><code>${escapeHtml(item.directory || t("syncui.common.unknownParen"))}</code></li>`;

export function createdDirectoryDaclEffectsHtml(effects = []) {
  if (!effects.length) return "";
  return `<div class="real-card"><strong>${escapeHtml(t("syncui.createdDacl.emptyTitle", { count: effects.length }))}</strong>` +
    `<p>${escapeHtml(t("syncui.createdDacl.emptyBody"))}</p>` +
    `<details class="operation-error-details"><summary>${escapeHtml(t("syncui.createdDacl.showAffected", { count: effects.length }))}</summary><ul>${effects.map(itemHtml).join("")}</ul></details></div>`;
}

export function createdDirectoryBeforeChildrenEffectsHtml(effects = []) {
  if (!effects.length) return "";
  return `<div class="real-card"><strong>${escapeHtml(t("syncui.createdDacl.beforeChildrenTitle", { count: effects.length }))}</strong>` +
    `<p>${escapeHtml(t("syncui.createdDacl.beforeChildrenBody"))}</p>` +
    `<details class="operation-error-details"><summary>${escapeHtml(t("syncui.createdDacl.showAffected", { count: effects.length }))}</summary><ul>${effects.map(itemHtml).join("")}</ul></details></div>`;
}

const beforeChildrenOrigin = "ExclusiveMinimalCreateBeforeChildren";
const isBeforeChildren = item => (item.effect_key || item).origin === beforeChildrenOrigin;

export function createdDirectoryBeforeChildrenPendingHtml(operation, recovery) {
  const planned = operation?.type === "ContentSync" && operation.expected_plan?.actions?.some(action =>
    action.type === "CreateDir" && action.metadata?.windows_dacl?.CreatedDirectoryBeforeChildrenExact);
  if (!recovery || !planned) return "";
  return `<div class="created-directory-dacl-report quarantine-meta"><strong>${escapeHtml(t("syncui.createdDacl.pendingTitle"))}</strong><p>${escapeHtml(t("syncui.createdDacl.pendingBody"))}</p></div>`;
}

export function createdDirectoryDaclReportHtml(...reports) {
  return reportHtml(reports, false) + reportHtml(reports, true);
}

function reportHtml(reports, beforeChildren) {
  const created = new Map();
  const completed = new Map();
  const uncertain = new Map();
  for (const report of reports) {
    for (const item of report?.created || []) {
      if (isBeforeChildren(item) !== beforeChildren) continue;
      const key = JSON.stringify(item.effect_key);
      const previous = created.get(key);
      if (!previous || item.ordinary_metadata_applied) created.set(key, item);
    }
    for (const item of report?.completed || []) if (isBeforeChildren(item) === beforeChildren) completed.set(JSON.stringify(item), item);
    for (const item of report?.uncertain || []) if (isBeforeChildren(item) === beforeChildren) uncertain.set(JSON.stringify(item), item);
  }
  for (const key of completed.keys()) uncertain.delete(key);
  if (!created.size && !completed.size && !uncertain.size) return "";
  const group = (items, label) => items.size ? `<details class="operation-error-details"><summary>${escapeHtml(t("syncui.dacl.folderGroupSummary", { label, count: items.size }))}</summary><ul>${[...items.values()].map(itemHtml).join("")}</ul></details>` : "";
  const normalConfirmed = [...created.values()].filter(item => item.ordinary_metadata_applied).length;
  const heading = beforeChildren ? t("syncui.createdDacl.reportBeforeChildrenHeading") : t("syncui.createdDacl.reportNewHeading");
  const explanation = beforeChildren
    ? t("syncui.createdDacl.reportBeforeChildrenBody")
    : t("syncui.createdDacl.reportNewBody");
  return `<div class="created-directory-dacl-report quarantine-meta">${created.size ? `<details class="operation-error-details"><summary>${escapeHtml(t("syncui.createdDacl.createdSummary", { created: created.size, confirmed: normalConfirmed }))}</summary><ul>${[...created.values()].map(item => itemHtml(item.effect_key)).join("")}</ul></details>` : ""}<strong>${escapeHtml(t("syncui.createdDacl.reportStatus", { heading, completed: completed.size, uncertain: uncertain.size }))}</strong>` +
    `<p>${escapeHtml(explanation)}</p>` + group(completed, t("syncui.dacl.confirmedChanges")) + group(uncertain, t("syncui.dacl.uncertainChanges")) + `</div>`;
}

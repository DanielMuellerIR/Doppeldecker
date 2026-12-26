import { t } from "./i18n.js";
import { escapeHtml } from "./ui-utils.js";

function streamEffectLabel(kind) {
  if (kind === "add") return t("syncui.dirStream.kind.add");
  if (kind === "replace") return t("syncui.dirStream.kind.replace");
  if (kind === "remove") return t("syncui.dirStream.kind.remove");
  return kind;
}

function streamEffectHtml({ directory, effect }) {
  const before = effect.before;
  const after = effect.after;
  const name = new TextDecoder("utf-8").decode(new Uint8Array((after || before)?.name || []));
  const label = streamEffectLabel(effect.kind);
  const bytes = effect.kind === "replace"
    ? t("syncui.dirStream.bytesReplace", { before: before.value.size, after: after.value.size })
    : t("syncui.dirStream.bytesSingle", { size: (after || before).value.size });
  return `<li>${escapeHtml(label)}: ${escapeHtml(t("syncui.common.folder"))} <code>${escapeHtml(directory || t("syncui.dirStream.selectedRoot"))}</code> · ${escapeHtml(t("syncui.dirStream.streamLabel"))} <code>${escapeHtml(name || t("syncui.dirStream.emptyName"))}</code> · ${escapeHtml(bytes)}</li>`;
}

export function directoryStreamEffectsHtml(effects = []) {
  if (!effects.length) return "";
  const permanent = effects.some(({ effect }) => ["replace", "remove"].includes(effect.kind));
  return `<div class="real-card"><strong>${escapeHtml(t("syncui.dirStream.title", { count: effects.length }))}</strong>` +
    (permanent ? `<p class="real-warning">${escapeHtml(t("syncui.dirStream.permanentWarning"))}</p>` : "") +
    (effects.some(({ effect }) => effect.kind === "replace") ? `<p>${escapeHtml(t("syncui.dirStream.replaceNote"))}</p>` : "") +
    `<details class="operation-error-details"><summary>${escapeHtml(t("syncui.dirStream.showAll", { count: effects.length }))}</summary><ul>${effects.map(streamEffectHtml).join("")}</ul></details></div>`;
}

export function directoryStreamReportHtml(...reports) {
  // Queue und letzter Fortschritt können dieselben bestätigten Wirkungen enthalten.
  const completed = new Map();
  const uncertain = new Map();
  for (const report of reports) {
    for (const item of report?.completed || []) completed.set(JSON.stringify(item), item);
    for (const item of report?.uncertain || []) uncertain.set(JSON.stringify(item), item);
  }
  for (const key of completed.keys()) uncertain.delete(key);
  if (!completed.size && !uncertain.size) return "";
  const group = (items, label) => items.size ? `<details class="operation-error-details"><summary>${escapeHtml(t("syncui.dirStream.groupSummary", { label, count: items.size }))}</summary><ul>${[...items.values()].map(streamEffectHtml).join("")}</ul></details>` : "";
  return `<div class="directory-stream-report quarantine-meta"><strong>${escapeHtml(t("syncui.dirStream.reportStatus", { completed: completed.size, uncertain: uncertain.size }))}</strong>` +
    `<p>${escapeHtml(t("syncui.dirStream.reportBody"))}</p>` +
    group(completed, t("syncui.dirStream.confirmed")) + group(uncertain, t("syncui.dirStream.uncertain")) + `</div>`;
}

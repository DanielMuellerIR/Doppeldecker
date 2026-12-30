import { formatNumber, t, tn } from "./i18n.js";
import { escapeHtml } from "./ui-utils.js";

export function syncActionCategory(action) {
  switch (action.type) {
    case "CopyFile":
    case "CreateDir": return "Add";
    case "CreateHardlink": return action.target_size == null ? "Add" : "Update";
    case "UpdateFile":
    case "SetMode":
    case "SetDirectoryMetadata":
    case "SetFileDacl": return "Update";
    case "DeleteFile":
    case "DeleteDir": return "Quarantine";
    default: return "Skip";
  }
}

export function syncActionReason(action, row) {
  if (action?.type === "SkipSymlink") return t("syncui.reason.symlink");
  if (action?.type === "SkipConflict") return t("syncui.reason.typeConflict");
  if (action?.type === "SkipUnsupported") return t("syncui.reason.special");
  if (action?.type === "SetMode" || action?.type === "SetFileDacl") return t("syncui.reason.permissions");
  if (action?.type === "SetDirectoryMetadata" || action?.metadata_only) return t("syncui.reason.metadata");
  if (action?.type === "CreateHardlink") return t("syncui.reason.hardlink");
  if (action?.source_hash && action?.target_hash && action.source_hash !== action.target_hash) return t("syncui.reason.content");
  const category = row?.action || (action && syncActionCategory(action));
  if (category === "Add") return t("syncui.reason.missingTarget");
  if (category === "Quarantine") return t("syncui.reason.onlyTarget");
  if (category === "Update" && row?.source && row?.target && row.source.kind === "File" && row.target.kind === "File") {
    if (row.source.size !== row.target.size) return t("syncui.reason.size");
    if (row.source.mtime !== row.target.mtime) return t("syncui.reason.mtime");
  }
  return "";
}

export function syncFilterLabel(category, count, permanentRemovals) {
  const values = { count: formatNumber(count) };
  switch (category) {
    case "All": return t("syncui.filters.all", values);
    case "Add": return t("syncui.comparison.categoryAdd", values);
    case "Update": return t("syncui.comparison.categoryUpdate", values);
    case "Quarantine":
      if (permanentRemovals === true) return t("syncui.comparison.categoryRemovePermanent", values);
      if (permanentRemovals === false) return t("syncui.comparison.categoryQuarantine", values);
      return t("syncui.comparison.categoryRemove", values);
    case "Baseline": return t("syncui.filters.baseline", values);
    case "Metadata": return t("syncui.filters.metadata", values);
    default: return t("syncui.comparison.categorySkipped", values);
  }
}

// Native Schaltflächen bleiben beim Filtern im DOM und behalten ihren Fokus.
export function renderSyncEffectFilters(root, counts, onSelect, permanentRemovals) {
  root.setAttribute("role", "group");
  root.setAttribute("aria-label", t("syncui.filters.label"));
  root.replaceChildren();
  for (const [category, count] of Object.entries(counts)) {
    if (category !== "All" && !count) continue;
    const button = document.createElement("button");
    button.type = "button";
    button.className = "sync-effect-filter";
    button.dataset.category = category;
    button.textContent = syncFilterLabel(category, count, permanentRemovals);
    button.setAttribute("aria-pressed", String(category === "All"));
    button.addEventListener("click", () => {
      for (const other of root.children) other.setAttribute("aria-pressed", String(other === button));
      onSelect(category);
    });
    root.append(button);
  }
}

export function syncEffectBreakdownHtml({
  savedReplacements = 0, savedRemovals = 0, permanentReplacements = 0, permanentRemovals = 0,
} = {}) {
  const saved = savedReplacements || savedRemovals
    ? `<p class="sync-effect-saved">${escapeHtml(t("syncui.effects.saved", { replacements: formatNumber(savedReplacements), removals: formatNumber(savedRemovals) }))}</p>`
    : "";
  const permanent = permanentReplacements || permanentRemovals
    ? `<p class="real-warning sync-effect-permanent">${escapeHtml(t("syncui.effects.permanent", { replacements: formatNumber(permanentReplacements), removals: formatNumber(permanentRemovals) }))}</p>`
    : "";
  return saved || permanent ? `<div class="sync-effect-breakdown">${saved}${permanent}</div>` : "";
}

export function syncStartText(button, label, count) {
  button.textContent = label;
  if (!Number.isSafeInteger(count) || count === 0) return;
  const badge = document.createElement("span");
  badge.className = "sync-start-count";
  badge.id = "sync-start-count";
  badge.textContent = tn("syncui.effects.startCount", count);
  badge.setAttribute("aria-hidden", "true");
  button.setAttribute("aria-describedby", badge.id);
  button.append(" ", badge);
}

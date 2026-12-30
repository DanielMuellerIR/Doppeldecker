import { t } from "./i18n.js";
import { renderSyncEffectFilters } from "./sync-effects.js";
import { boundSyncEndpoint, syncRouteHtml, syncSideLabel } from "./sync-route.js";
import { escapeHtml } from "./ui-utils.js";

export function bidirectionalRouteHtml(plan, visibleRoles, { left = {}, right = {}, queued = false } = {}) {
  const endpoint = (side, fallback) => ({
    ...fallback,
    ...boundSyncEndpoint(plan?.[`${visibleRoles[side]}_root_identity`], fallback.path || fallback.root),
  });
  return syncRouteHtml({ direction: "both", left: endpoint("left", left), right: endpoint("right", right), queued });
}

export function displayPath(path) {
  if (typeof path === "string") return path;
  if (!Array.isArray(path)) return t("syncui.forwardBidi.unrepresentablePath");
  return path.map(segment => {
    try { return new TextDecoder("utf-8", { fatal: true }).decode(Uint8Array.from(segment)); }
    catch (_) { return t("syncui.forwardBidi.nonUtf8Name"); }
  }).join("/");
}

function actionPresentation(action) {
  switch (action.type) {
    case "copy": return { category: action.expected_target == null ? "Add" : "Update", label: t("syncui.forwardBidi.action.copy") };
    case "type_swap": return { category: "Update", label: t("syncui.forwardBidi.action.typeSwap") };
    case "delete": return { category: "Quarantine", label: t("syncui.forwardBidi.action.delete") };
    case "conflict_copy": return { category: "Add", label: t("syncui.forwardBidi.action.conflictCopy") };
    case "converged": return { category: "Baseline", label: t("syncui.forwardBidi.action.converged") };
    case "tombstone": return { category: "Baseline", label: t("syncui.forwardBidi.action.tombstone") };
    case "conflict": return { category: "Skip", label: t("syncui.forwardBidi.action.conflict") };
    case "skipped_conflict": return { category: "Skip", label: t("syncui.forwardBidi.action.skippedConflict") };
    default: return { category: "Skip", label: t("syncui.forwardBidi.action.default") };
  }
}

function actionSides(action) {
  if (action.type === "conflict_copy") return [action.source_side, action.target_side];
  if (action.direction === "left_to_right") return ["left", "right"];
  if (action.direction === "right_to_left") return ["right", "left"];
  return [];
}

const actionableCategories = new Set(["Add", "Update", "Quarantine"]);

export function bidirectionalActionCount(plan) {
  return (plan?.actions || []).filter(action => actionableCategories.has(actionPresentation(action).category)).length;
}

export function bidirectionalPlanHtml(plan, visibleRoles, { queued = false } = {}) {
  const actions = plan?.actions || [];
  if (!actions.length) return "";
  const visibleSide = pairSide => visibleRoles.left === pairSide ? "left" : "right";
  const label = pairSide => syncSideLabel(visibleSide(pairSide), queued);
  const path = value => `<code>${escapeHtml(displayPath(value))}</code>`;
  const targetGroups = { left: [], right: [], neither: [] };
  for (const action of actions) {
    const [sourceSide, targetSide] = actionSides(action);
    const { category, label: actionLabel } = actionPresentation(action);
    const group = targetSide ? visibleSide(targetSide) : "neither";
    const direction = sourceSide ? `<strong>${escapeHtml(label(sourceSide))} → ${escapeHtml(label(targetSide))}</strong> · ` : "";
    const paths = action.type === "conflict_copy"
      ? `${path(action.source_path)} → ${path(action.target_path)}` : path(action.path);
    const subtree = action.subtree || [];
    targetGroups[group].push(`<li data-sync-category="${category}">${direction}${escapeHtml(actionLabel)} · ${paths}` +
      (subtree.length ? `<ul>${subtree.map(entry => `<li>${path(entry.source_path)} → ${path(entry.target_path)}</li>`).join("")}</ul>` : "") + "</li>");
  }
  return `<details class="forward-sync-details sync-bidi-plan"${actions.length <= 20 ? " open" : ""}>` +
    `<summary>${escapeHtml(t("syncui.forwardBidi.allActionsSummary", { count: actions.length }))}</summary>` +
    '<div class="sync-comparison-categories sync-bidi-filters"></div>' +
    Object.entries(targetGroups).filter(([, rows]) => rows.length).map(([side, rows]) => {
      const heading = side === "neither" ? t("syncui.bidi.noFileChanges")
        : t("syncui.bidi.toSide", { side: syncSideLabel(side, queued) });
      return `<section class="sync-bidi-side" data-bidi-side="${side}"><h4>${escapeHtml(heading)}</h4><ul>${rows.join("")}</ul></section>`;
    }).join("") + "</details>";
}

export function wireBidirectionalPlan(body, permanentRemovals = null) {
  const root = body.querySelector(".sync-bidi-plan");
  if (!root) return;
  const rows = [...root.querySelectorAll("[data-sync-category]")];
  const groups = [...root.querySelectorAll("[data-bidi-side]")];
  const counts = { All: rows.length, Add: 0, Update: 0, Quarantine: 0, Skip: 0, Baseline: 0 };
  for (const row of rows) counts[row.dataset.syncCategory] += 1;
  renderSyncEffectFilters(root.querySelector(".sync-bidi-filters"), counts, category => {
    for (const row of rows) row.hidden = category !== "All" && row.dataset.syncCategory !== category;
    for (const group of groups) group.hidden = !group.querySelector("[data-sync-category]:not([hidden])");
  }, permanentRemovals);
}

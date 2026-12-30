// Darstellung einer bereits vom Kern gebundenen Sync-Vorschau. Dieses Modul plant
// und mutiert nichts; es übersetzt nur DTOs in die sichtbare Bilanz.

import { t } from "./i18n.js";
import { $, escapeHtml, fmtBytes, fmtTransferBytes } from "./ui-utils.js";
import { createSyncComparisonView } from "./sync-comparison.js";
import { renderSyncEffectFilters, syncActionCategory, syncActionReason, syncEffectBreakdownHtml } from "./sync-effects.js";

export function syncExclusionReportHtml(plan) {
  const report = plan.exclusions;
  if (!report?.source_count && !report?.target_count) return "";
  const entries = (role, count, paths) => !count ? "" :
    `<p>${escapeHtml(role)}</p><ul>` +
    paths.map(path => `<li><code>${escapeHtml(path)}</code></li>`).join("") +
    (count > paths.length ? `<li>${escapeHtml(t("syncui.plan.exclusionsMore", { count: count - paths.length }))}</li>` : "") + "</ul>";
  return `<details class="sync-exclusion-report"><summary>` +
    `${escapeHtml(t("syncui.plan.exclusionsSummary", { source: report.source_count, target: report.target_count }))}</summary>` +
    `<p>${escapeHtml(t("syncui.plan.exclusionsBody"))}</p>` +
    entries(t("syncui.common.source"), report.source_count, report.source_paths) +
    entries(t("syncui.common.target"), report.target_count, report.target_paths) + "</details>";
}

function planActionTagLabel(type, permanentRemovals) {
  switch (type) {
    case "CopyFile": return t("syncui.plan.tag.copy");
    case "UpdateFile": return t("syncui.plan.tag.update");
    case "CreateHardlink": return t("syncui.plan.tag.hardlink");
    case "DeleteFile":
    case "DeleteDir":
      return permanentRemovals === null
        ? t("syncui.plan.tag.remove")
        : permanentRemovals
          ? t("syncui.plan.tag.removePermanent")
          : t("syncui.plan.tag.quarantine");
    case "CreateDir": return t("syncui.plan.tag.createDir");
    case "SetMode": return t("syncui.plan.tag.setMode");
    case "SetDirectoryMetadata": return t("syncui.plan.tag.setDirMeta");
    case "SetFileDacl": return t("syncui.plan.tag.setFileDacl");
    case "SkipSymlink": return t("syncui.plan.tag.skipSymlink");
    case "SkipConflict": return t("syncui.plan.tag.skipConflict");
    case "SkipUnsupported": return t("syncui.plan.tag.skipUnsupported");
    default: return type;
  }
}

export function createPlanView({ direction, metadataClassLabels, metadataReportHtml, updateMetadataNote, showDock }) {
  const comparisonView = createSyncComparisonView({
    root: $("#sync-comparison"),
    list: $("#sync-comparison-list"),
    categorySummary: $("#sync-comparison-categories"),
    leftHead: $("#sync-comparison-left"),
    rightHead: $("#sync-comparison-right"),
    metadataClassLabels,
  });

  function planSummaryHtml(plan) {
    const parts = [];
    if (plan.copy_count) parts.push(`<span class="pill copy">${escapeHtml(t("syncui.plan.pill.copy", { count: plan.copy_count }))}</span>`);
    if (plan.update_count) parts.push(`<span class="pill update">${escapeHtml(t("syncui.plan.pill.update", { count: plan.update_count }))}</span>`);
    if (plan.metadata_count) parts.push(`<span class="pill update">${escapeHtml(t("syncui.plan.pill.metadata", { count: plan.metadata_count }))}</span>`);
    if (plan.delete_count) parts.push(`<span class="pill delete">${escapeHtml(t("syncui.plan.pill.delete", { count: plan.delete_count, bytes: fmtBytes(plan.delete_bytes) }))}</span>`);
    if (plan.skip_count) parts.push(`<span class="pill none">${escapeHtml(t("syncui.plan.pill.skip", { count: plan.skip_count }))}</span>`);
    const hashPart = plan.hashed_files
      ? `<span class="pill none">${escapeHtml(t("syncui.plan.pill.hash", { count: plan.hashed_files, bytes: fmtTransferBytes(plan.bytes_hashed) }))}</span>`
      : "";
    const metadataPart = metadataReportHtml(plan.metadata_report);
    if (parts.length === 0) return `<span class="pill none">${escapeHtml(t("syncui.plan.alreadySynced"))}</span>${hashPart}${metadataPart}`;
    if (hashPart) parts.push(hashPart);
    if (metadataPart) parts.push(metadataPart);
    const transfer = plan.bytes_to_transfer === 0 && plan.metadata_count
      ? t("syncui.plan.noDataTransfer")
      : t("syncui.plan.bytesToTransfer", { bytes: fmtTransferBytes(plan.bytes_to_transfer) });
    return parts.join("") + `<span class="dim">${escapeHtml(transfer)}</span>`;
  }

  function renderActionList(actions, report = null, list = $("#actions-list"), { permanentRemovals = false } = {}) {
    const cssClass = {
      CopyFile: "copy", UpdateFile: "update", CreateHardlink: "link",
      DeleteFile: "delete", DeleteDir: "delete", CreateDir: "copy",
      SetMode: "update", SetDirectoryMetadata: "update", SetFileDacl: "update", SkipSymlink: "skip",
      SkipConflict: "skip", SkipUnsupported: "skip",
    };
    const actionHtml = actions.slice(0, 500).map((action) => {
      const transfer = action.metadata;
      const classes = transfer ? [
        transfer.owner && "Owner", transfer.acl && "Acl",
        transfer.normal_mode && "NormalMode",
        transfer.special_mode_bits && "SpecialModeBits",
        transfer.xattrs && "Xattrs", transfer.resource_fork && "ResourceFork",
        transfer.named_streams && "NamedStreams",
        transfer.sparse_extents && "SparseExtents", transfer.hardlinks && "Hardlinks",
      ].filter(Boolean).map((name) => metadataClassLabels[name]).join(", ") : "";
      const detail = [syncActionReason(action), classes].filter(Boolean).join(" · ");
      const suffix = detail ? `<small class="metadata-detail">${escapeHtml(detail)}</small>` : "";
      return `<li><span class="tag ${cssClass[action.type] || "skip"}">${escapeHtml(planActionTagLabel(action.type, permanentRemovals))}</span>` +
        `<span class="a-path"><span>${escapeHtml(action.path)}</span>${suffix}</span></li>`;
    }).join("") + (actions.length > 500
      ? `<li><span class="a-path">${escapeHtml(t("syncui.plan.andMore", { count: actions.length - 500 }))}</span></li>`
      : "");
    const issueHtml = (report?.issues || []).slice(0, 500).map((issue) =>
      `<li><span class="tag skip">${escapeHtml(t("syncui.plan.tag.skipped"))}</span><span class="a-path">${escapeHtml(issue.path)}` +
      `<small class="metadata-detail">${escapeHtml(metadataClassLabels[issue.class] || issue.class)} · ${escapeHtml(issue.reason)}</small></span></li>`
    ).join("");
    list.innerHTML = actionHtml + issueHtml + ((report?.issues?.length || 0) > 500
      ? `<li><span class="a-path">${escapeHtml(t("syncui.plan.andMore", { count: report.issues.length - 500 }))}</span></li>`
      : "");
  }

  function renderFallback(plan, presentation) {
    const filters = $("#sync-action-filters");
    const list = $("#sync-actions");
    const issues = plan.metadata_report?.issues || [];
    const counts = { All: plan.actions.length + issues.length, Add: 0, Update: 0, Quarantine: 0, Skip: 0, Metadata: issues.length };
    for (const action of plan.actions) counts[syncActionCategory(action)] += 1;
    const applyFilter = category => {
      const selected = category === "All" ? plan.actions : plan.actions.filter(action => syncActionCategory(action) === category);
      const report = category === "All" || category === "Metadata" ? plan.metadata_report : null;
      list.scrollTop = 0;
      renderActionList(selected, report, list, presentation);
    };
    filters.hidden = !counts.All;
    renderSyncEffectFilters(filters, counts, applyFilter, presentation.permanentRemovals);
    applyFilter("All");
  }

  function showPlan(plan, presentation = {}) {
    updateMetadataNote(plan.metadata_report);
    // Im offenen Sync-Modus ist die Vorschau die Hauptansicht; sonst fällt die
    // Anzeige wie bisher ins Dock (z. B. Realmodus-Vorbereitung aus der Queue).
    const syncView = $("#sync-view");
    if (syncView && !syncView.hidden) {
      $("#sync-hint").hidden = true;
      if (presentation.routeHtml) $("#sync-route").innerHTML = presentation.routeHtml;
      $("#sync-summary").innerHTML = planSummaryHtml(plan) + syncEffectBreakdownHtml(presentation.effects);
      const exclusions = $("#sync-plan-exclusions");
      exclusions.innerHTML = syncExclusionReportHtml(plan);
      exclusions.hidden = !exclusions.firstElementChild;
      const hasComparison = Array.isArray(plan.comparison?.rows) && plan.comparison.rows.length > 0;
      $("#sync-actions").hidden = hasComparison;
      if (hasComparison) {
        $("#sync-action-filters").hidden = true;
        comparisonView.render(plan.comparison, plan, { ...presentation, direction: direction() });
      } else {
        comparisonView.render(null);
        renderFallback(plan, { permanentRemovals: null, ...presentation });
      }
      return;
    }
    showDock(planSummaryHtml(plan), { showList: plan.actions.length > 0 });
    renderActionList(plan.actions, plan.metadata_report, $("#actions-list"), presentation);
  }

  return { planSummaryHtml, showPlan };
}

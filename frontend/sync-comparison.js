// Virtualisierte, zweispaltige Darstellung des plan-gebundenen Vergleichs-DTOs.
// Dieses Modul bewertet keine Datei neu: Pfad, Tiefe, Metadaten und Wirkung stammen
// vollständig aus dem Core-Plan, der auch vom Realmodus-Digest geschützt wird.

import { t, upperCaseLabel } from "./i18n.js";
import { renderSyncEffectFilters, syncActionCategory, syncActionReason } from "./sync-effects.js";
import { syncSideLabel, syncSideRole } from "./sync-route.js";
import {
  escapeHtml,
  fmtDate,
  fmtEntryPermissions,
  fmtEntrySize,
} from "./ui-utils.js";

const ROW_HEIGHT = 84;
const VIRTUALIZE_AFTER = 80;
const OVERSCAN = 6;

function virtualSpacer(height) {
  if (height <= 0) return "";
  // Die CSP verbietet Inline-Styles. Wie in den Pane-Listen hält deshalb ein
  // leeres SVG den nicht gerenderten Bereich frei.
  return `<div class="virtual-spacer" aria-hidden="true"><svg width="1" height="${Math.ceil(height)}" aria-hidden="true"></svg></div>`;
}

function kindLabel(entry) {
  return {
    Directory: t("kind.folder"),
    File: entry?.extension ? t("kind.fileWithExt", { ext: upperCaseLabel(entry.extension) }) : t("kind.file"),
    Symlink: t("kind.symlink"),
    Unsupported: t("kind.special"),
  }[entry?.kind] || t("syncui.comparison.entryFallback");
}

function metadataHtml(entry, counterpart) {
  if (!entry) return escapeHtml(t("syncui.comparison.missing"));
  const value = (text, field) => text && (counterpart && entry[field] !== counterpart[field]
    ? `<strong>${escapeHtml(text)}</strong>` : escapeHtml(text));
  return [
    value(kindLabel(entry), "kind"),
    entry.kind === "File" && value(fmtEntrySize(entry.size), "size"),
    entry.mtime != null && value(fmtDate(entry.mtime), "mtime"),
    value(entry.owner, "owner"),
    value(entry.group, "group"),
    value(fmtEntryPermissions(entry.mode), "mode"),
  ].filter(Boolean).join(" · ");
}

function actionAriaLabel(action, permanentRemovals = false) {
  if (action === "Add") return t("syncui.comparison.aria.add");
  if (action === "Update") return t("syncui.comparison.aria.update");
  if (action === "Quarantine") {
    return permanentRemovals === null
      ? t("syncui.comparison.aria.remove")
      : permanentRemovals
        ? t("syncui.comparison.aria.removePermanent")
        : t("syncui.comparison.aria.quarantine");
  }
  if (action === "Skip") return t("syncui.comparison.aria.skip");
  return action;
}

function affectedAriaLabel(side) {
  if (side === "Source") return t("syncui.comparison.affected.source");
  if (side === "Target") return t("syncui.comparison.affected.target");
  if (side === "Neither") return t("syncui.comparison.affected.neither");
  return t("syncui.comparison.affected.unknown");
}

function badgeHtml(row, side, permanentRemovals) {
  const affected = row.affected_side === side;
  // Eine Auslassung verändert keine Seite, braucht aber weiterhin einen sichtbaren
  // Status. Er steht neutral in der Zielspalte, nicht als behauptete Zielwirkung.
  const neutralSkip = row.action === "Skip" && side === "Target";
  if (!affected && !neutralSkip) return "";
  const css = row.action.toLowerCase();
  return `<span class="sync-diff-badge ${css}" title="${escapeHtml(actionAriaLabel(row.action, permanentRemovals))}" aria-label="${escapeHtml(actionAriaLabel(row.action, permanentRemovals))}">${escapeHtml(actionAriaLabel(row.action, permanentRemovals))}</span>`;
}

function indentHtml(depth) {
  const width = Math.max(0, Math.min(Number(depth) || 0, 64)) * 14;
  return width
    ? `<span class="sync-diff-indent" aria-hidden="true"><svg width="${width}" height="1" aria-hidden="true"></svg></span>`
    : "";
}

function sideHtml(row, side, paneSide, issues, metadataClassLabels, permanentRemovals, reason) {
  const entry = row[side.toLowerCase()] || null;
  const counterpart = row[side === "Source" ? "target" : "source"];
  const pathParts = String(row.path || "").split("/");
  const name = pathParts.at(-1) || row.path || "—";
  const context = (row.ancestors || []).join(" / ");
  const issueText = side === "Target" && issues.length
    ? issues.map(issue => `${metadataClassLabels[issue.class] || issue.class}: ${issue.reason}`).join(" · ")
    : "";
  return `<div class="sync-diff-side${entry ? "" : " ghost"}" data-side="${side.toLowerCase()}" data-pane-side="${paneSide}">
    ${indentHtml(row.depth)}
    <span class="sync-diff-entry" title="${escapeHtml(row.path)}">
      ${context ? `<small class="sync-diff-context">${escapeHtml(context)}</small>` : ""}
      <span class="sync-diff-name">${escapeHtml(name)}</span>
      <small class="sync-diff-meta">${metadataHtml(entry, counterpart)}</small>
      ${reason && side === "Target" ? `<small class="sync-diff-reason" title="${escapeHtml(reason)}">${escapeHtml(reason)}</small>` : ""}
      ${issueText ? `<small class="sync-diff-issue" title="${escapeHtml(issueText)}">⚠ ${escapeHtml(issueText)}</small>` : ""}
      ${badgeHtml(row, side, permanentRemovals)}
    </span>
  </div>`;
}

function rowHtml(row, index, total, selected, issues, metadataClassLabels, permanentRemovals, direction) {
  const { reason } = row;
  const left = direction === "rl" ? "Target" : "Source";
  const right = direction === "rl" ? "Source" : "Target";
  const affected = [row.affected_side === left && syncSideLabel("left"), row.affected_side === right && syncSideLabel("right")].find(Boolean);
  const label = `${row.path}: ${actionAriaLabel(row.action, permanentRemovals)}, ${affectedAriaLabel(row.affected_side)}` +
    (affected ? ` · ${affected}` : "") +
    (reason ? ` · ${reason}` : "") +
    (issues.length ? ` · ${issues.map(issue => `${metadataClassLabels[issue.class] || issue.class}: ${issue.reason}`).join(" · ")}` : "");
  return `<div id="sync-comparison-option-${index}" class="sync-diff-row${selected ? " selected" : ""}"
    data-i="${index}" role="option" aria-selected="${selected}" aria-posinset="${index + 1}"
    aria-setsize="${total}" aria-label="${escapeHtml(label)}">
    ${sideHtml(row, left, "left", issues, metadataClassLabels, permanentRemovals, reason)}
    ${sideHtml(row, right, "right", issues, metadataClassLabels, permanentRemovals, reason)}
  </div>`;
}

export function createSyncComparisonView({ root, list, categorySummary, leftHead, rightHead, metadataClassLabels }) {
  let rows = [];
  let permanentRemovals = null;
  let direction = "lr";
  let selected = 0;
  let issuesByPath = new Map();

  function ensureVisible(index) {
    const top = index * ROW_HEIGHT;
    const bottom = top + ROW_HEIGHT;
    if (top < list.scrollTop) list.scrollTop = top;
    else if (bottom > list.scrollTop + list.clientHeight) {
      list.scrollTop = Math.max(0, bottom - list.clientHeight);
    }
  }

  function renderRows() {
    const total = rows.length;
    if (!total) {
      list.innerHTML = "";
      list.removeAttribute("aria-activedescendant");
      list.dataset.virtualized = "false";
      return;
    }
    selected = Math.max(0, Math.min(selected, total - 1));
    const virtualized = total > VIRTUALIZE_AFTER;
    const firstVisible = Math.floor(list.scrollTop / ROW_HEIGHT);
    const visibleCount = Math.ceil((list.clientHeight || 420) / ROW_HEIGHT);
    const start = virtualized ? Math.max(0, firstVisible - OVERSCAN) : 0;
    const end = virtualized ? Math.min(total, firstVisible + visibleCount + OVERSCAN) : total;
    // `aria-activedescendant` darf nie auf eine wegvirtualisierte Zeile zeigen.
    // Beim freien Scrollen folgt der Cursor deshalb der ersten sichtbaren Position;
    // tastaturgesteuertes Scrollen hat sein Ziel bereits vorab ausgewählt.
    if (virtualized && (selected < start || selected >= end)) {
      selected = Math.max(0, Math.min(firstVisible, total - 1));
    }
    const rendered = [];
    for (let index = start; index < end; index += 1) {
      rendered.push(rowHtml(
        rows[index],
        index,
        total,
        index === selected,
        issuesByPath.get(rows[index].path) || [],
        metadataClassLabels,
        permanentRemovals,
        direction,
      ));
    }
    list.dataset.virtualized = String(virtualized);
    list.innerHTML = virtualSpacer(start * ROW_HEIGHT)
      + rendered.join("")
      + virtualSpacer((total - end) * ROW_HEIGHT);
    list.setAttribute("aria-activedescendant", `sync-comparison-option-${selected}`);
  }

  function select(index, { scroll = true } = {}) {
    if (!rows.length) return;
    selected = Math.max(0, Math.min(index, rows.length - 1));
    if (scroll) ensureVisible(selected);
    renderRows();
  }

  function render(comparison, plan = {}, presentation = {}) {
    permanentRemovals = presentation.permanentRemovals ?? null;
    direction = presentation.direction || "lr";
    const columns = [leftHead, rightHead];
    columns.forEach((head, index) => {
      const side = index ? "right" : "left";
      head.textContent = `${syncSideLabel(side)} · ${syncSideRole(side, direction)}`;
    });

    const actions = new Map();
    for (const action of plan.actions || []) {
      const key = `${syncActionCategory(action)}:${action.path}`;
      const samePath = actions.get(key) || [];
      samePath.push(action);
      actions.set(key, samePath);
    }
    const allRows = (comparison?.rows || []).map(row => {
      const key = `${row.action}:${row.path}`;
      return { ...row, reason: syncActionReason(actions.get(key)?.shift(), row) };
    });
    issuesByPath = new Map();
    const issues = plan.metadata_report?.issues || [];
    for (const issue of issues) {
      const existing = issuesByPath.get(issue.path) || [];
      existing.push(issue);
      issuesByPath.set(issue.path, existing);
    }
    const counts = { All: allRows.length, Add: 0, Update: 0, Quarantine: 0, Skip: 0, Metadata: 0 };
    for (const row of allRows) {
      counts[row.action] += 1;

    }
    const byPath = new Map(allRows.map(row => [row.path, row]));
    const metadataRows = Array.from(issuesByPath.keys(), path =>
      byPath.get(path) || { path, action: "Metadata", affected_side: "Neither" });
    counts.Metadata = issues.length;
    function applyFilter(category) {
      rows = category === "All" ? allRows : category === "Metadata" ? metadataRows
        : allRows.filter(row => row.action === category);
      selected = 0;
      list.scrollTop = 0;
      renderRows();
    }
    renderSyncEffectFilters(categorySummary, counts, applyFilter, permanentRemovals);
    root.hidden = allRows.length === 0;
    applyFilter("All");
  }

  list.addEventListener("scroll", renderRows, { passive: true });
  list.addEventListener("click", event => {
    const option = event.target.closest('[role="option"][data-i]');
    if (option) select(Number(option.dataset.i), { scroll: false });
  });
  list.addEventListener("keydown", event => {
    const page = Math.max(1, Math.floor((list.clientHeight || 420) / ROW_HEIGHT));
    const next = {
      ArrowUp: selected - 1,
      ArrowDown: selected + 1,
      Home: 0,
      End: rows.length - 1,
      PageUp: selected - page,
      PageDown: selected + page,
    }[event.key];
    if (next == null) return;
    event.preventDefault();
    select(next);
  });

  return { render };
}

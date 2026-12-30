// Lokale Werkzeuge mit eigenem Dialog und Abbruchkanal. Treffer dienen der
// Navigation; die Dateiliste liest das gewählte Ziel für Dateiaktionen frisch.
import { analyzeFiles, cancelFileAnalysis } from "./file-analysis-api.js";
import { formatNumber, t } from "./i18n.js";
import { cancelOwnedModal, showOwnedModal } from "./modal.js";
import { listen } from "./tauri-api.js";
import { $, errCode, errText, escapeHtml, fmtEntrySize, isEntryNameSafe, pathSeparator } from "./ui-utils.js";

const GROUPS_PER_PAGE = 20;
let sequence = Date.now() * 1000;

export function analysisTitle(mode) {
  switch (mode) {
    case "checksum": return t("tools.analysis.checksumTitle");
    case "duplicates": return t("tools.analysis.duplicatesTitle");
    case "space": return t("tools.analysis.spaceTitle");
  }
}

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function button(text, onClick, className = "ghost") {
  const node = element("button", text, `btn ${className}`);
  node.type = "button";
  node.addEventListener("click", onClick);
  return node;
}

function relativePath(root, path) {
  const delimiter = pathSeparator(root);
  return path.slice(root.length + Number(!root.endsWith(delimiter)));
}

function progressText(stats) {
  return t("tools.analysis.progress", {
    entries: formatNumber(stats.entries),
    directories: formatNumber(stats.directories),
    bytes: fmtEntrySize(stats.bytes_read),
  });
}

function limitLabel(limit) {
  switch (limit) {
    case "entries": return t("tools.analysis.limitEntries");
    case "directories": return t("tools.analysis.limitDirectories");
    case "depth": return t("tools.analysis.limitDepth");
    case "paths": return t("tools.analysis.limitPaths");
    case "content": return t("tools.analysis.limitBytes");
    case "results": return t("tools.analysis.limitResults");
    default: return "";
  }
}

function reportNotes(report) {
  const notes = element("div", null, "analysis-notes");
  if (report.status !== "complete") {
    notes.append(element("p", t("tools.analysis.partial"), "analysis-warning"));
  }
  if (report.limit) notes.append(element("p", limitLabel(report.limit)));
  if (report.stats.issues) {
    const details = element("details");
    details.append(element("summary", t("tools.analysis.issues", {
      count: formatNumber(report.stats.issues), shown: formatNumber(report.issues.length),
    })));
    const lines = element("ul");
    for (const issue of report.issues) lines.append(element("li", `${issue.path} · ${issue.message}`));
    details.append(lines);
    notes.append(details);
  }
  return notes;
}

function renderChecksum(content, result) {
  content.append(element("p", result.equal
    ? t("tools.analysis.equal") : t("tools.analysis.different"), "analysis-verdict"));
  const values = element("dl", null, "analysis-digests");
  for (const file of result.files) {
    const path = element("dt", file.path);
    const value = element("dd");
    value.append(element("code", file.digest, "analysis-digest"), element("small", fmtEntrySize(file.bytes)));
    values.append(path, value);
  }
  content.append(values);
}

function renderDuplicateList(content, result, revealSelected) {
  const selected = new Map();
  const selectedFolders = element("div", null, "analysis-handoffs");
  const list = element("div", null, "analysis-results analysis-duplicate-results");
  const pageLabel = element("span");
  const total = result.groups.length;
  let page = 0;

  function updateHandoffs() {
    const folders = new Map();
    for (const file of selected.values()) {
      const files = folders.get(file.parent) || [];
      files.push(file);
      folders.set(file.parent, files);
    }
    selectedFolders.replaceChildren();
    for (const [parent, files] of folders) {
      const folderLabel = relativePath(result.root, parent) || result.root;
      selectedFolders.append(button(t("tools.analysis.revealSelected", {
        count: formatNumber(files.length), folder: folderLabel,
      }), () => {
        const requested = new Set(files.map(file => file.path));
        const version = ({ path, version }) => ({ path, version });
        const groups = result.groups.flatMap(group => {
          const chosen = group.files.filter(file => requested.has(file.path));
          return chosen.length ? [{
            selected: chosen.map(version),
            retained: group.files.filter(file => !selected.has(file.path)).map(version),
          }] : [];
        });
        revealSelected(parent, files, { root: result.root, groups });
      }, "primary"));
    }
  }

  function renderPage() {
    list.replaceChildren();
    const start = page * GROUPS_PER_PAGE;
    for (const group of result.groups.slice(start, start + GROUPS_PER_PAGE)) {
      const groupNode = element("fieldset", null, "analysis-duplicate-group");
      groupNode.append(element("legend", t("tools.analysis.duplicateGroup", {
        count: formatNumber(group.files.length), bytes: fmtEntrySize(group.bytes),
      })));
      const inputs = new Map();
      let chosen = group.files.filter(file => selected.has(file.path)).length;
      function updateGroup() {
        for (const [path, input] of inputs) {
          input.disabled = !selected.has(path) && chosen === group.files.length - 1;
        }
      }
      for (const file of group.files) {
        const line = element("label", null, "analysis-duplicate-row");
        const input = element("input");
        input.type = "checkbox";
        input.checked = selected.has(file.path);
        inputs.set(file.path, input);
        input.addEventListener("change", () => {
          if (input.checked) { selected.set(file.path, file); chosen += 1; }
          else { selected.delete(file.path); chosen -= 1; }
          updateGroup();
          updateHandoffs();
        });
        line.append(input, element("span", relativePath(result.root, file.path)));
        if (file.hard_links > 1) {
          line.append(element("small", t("tools.analysis.hardLinks", { count: formatNumber(file.hard_links) })));
        }
        groupNode.append(line);
      }
      updateGroup();
      list.append(groupNode);
    }
    pageLabel.textContent = t("tools.analysis.page", {
      start: formatNumber(start + 1), end: formatNumber(Math.min(start + GROUPS_PER_PAGE, total)), total: formatNumber(total),
    });
    previous.disabled = page === 0;
    next.disabled = start + GROUPS_PER_PAGE >= total;
  }

  content.append(reportNotes(result.report));
  if (!total) {
    content.append(element("p", t("tools.analysis.noDuplicates")));
    return;
  }
  content.append(element("p", t("tools.analysis.duplicateHelp")), selectedFolders, list);
  const previous = button(t("tools.common.previous"), () => {
    page -= 1;
    renderPage();
    if (previous.disabled) next.focus();
  });
  const next = button(t("tools.common.next"), () => {
    page += 1;
    renderPage();
    if (next.disabled) previous.focus();
  });
  if (total > GROUPS_PER_PAGE) {
    const pages = element("div", null, "analysis-pages");
    pages.append(previous, pageLabel, next);
    content.append(pages);
  }
  renderPage();
}

function renderSpace(content, result, reveal, openFolder) {
  const total = result.bytes;
  content.append(element("p", t("tools.analysis.spaceSummary", { bytes: fmtEntrySize(total) }), "analysis-verdict"));
  content.append(element("p", t("tools.analysis.logicalSize")), reportNotes(result.report));
  const columns = element("div", null, "analysis-space-columns");
  for (const [title, items, folders] of [
    [t("tools.analysis.largestFolders"), result.folders, true],
    [t("tools.analysis.largestFiles"), result.files, false],
  ]) {
    const section = element("section");
    section.append(element("h3", title));
    if (!items.length) section.append(element("p", t("tools.analysis.noItems")));
    const list = element("ol", null, "analysis-size-results");
    for (const item of items) {
      const row = element("li");
      const label = relativePath(result.root, item.path);
      const percentage = formatNumber(total ? item.bytes / total : 0, { style: "percent", maximumFractionDigits: 1 });
      const target = button(label, () => folders ? openFolder(item.path) : reveal(item), "ghost analysis-space-target");
      target.title = item.path;
      const sizeLabel = t("tools.analysis.spaceShare", { bytes: fmtEntrySize(item.bytes), share: percentage });
      const meter = element("meter");
      meter.max = Math.max(total, 1);
      meter.value = item.bytes;
      meter.setAttribute("aria-label", `${label} · ${sizeLabel}`);
      row.append(target, element("small", sizeLabel), meter);
      list.append(row);
    }
    section.append(list);
    columns.append(section);
  }
  content.append(columns);
}

export function createAnalysisTools({ panes, selectedEntries, activeSide, activate, blocked, showDock, reveal, revealSelection, openFolder }) {
  function localPane(side) {
    const pane = panes[side];
    if (pane?.provider !== "local" || !pane.path || pane.navigationPending) return null;
    return pane;
  }

  function capture(side) {
    const pane = localPane(side);
    return pane && { side, root: pane.path, revision: pane.navigationRevision };
  }

  function filesAt(side) {
    const pane = localPane(side);
    if (!pane) return [];
    const entries = selectedEntries(side);
    if (entries.length > 2 || !entries.every(entry => entry.is_file && !entry.is_symlink && isEntryNameSafe(entry))) return [];
    return entries.map(entry => ({ parent: pane.path, name: entry.name }));
  }

  function prepare(mode, side) {
    const scope = capture(side);
    if (!scope) return null;
    if (mode !== "checksum") return { scopes: [scope], request: { mode, root: scope.root } };
    const files = filesAt(side);
    if (files.length === 2) return { scopes: [scope], request: { mode, files } };
    const other = side === "left" ? "right" : "left";
    const otherFiles = filesAt(other);
    if (files.length === 1 && otherFiles.length === 1
      && (files[0].parent !== otherFiles[0].parent || files[0].name !== otherFiles[0].name)) {
      return { scopes: [scope, capture(other)], request: { mode, files: [...files, ...otherFiles] } };
    }
    return null;
  }

  function scopeMatches(scopes) {
    return scopes.every(({ side, root, revision }) => {
      const pane = localPane(side);
      return pane?.path === root && pane.navigationRevision === revision;
    });
  }

  function available(mode, side = activeSide()) {
    return !blocked() && Boolean(prepare(mode, side));
  }

  function open(mode, side = activeSide()) {
    if (blocked()) return;
    const setup = prepare(mode, side);
    if (!setup) {
      const message = mode === "checksum" ? t("tools.analysis.selectTwo") : t("tools.analysis.localOnly");
      showDock(escapeHtml(message), { closable: true });
      return;
    }
    activate(side);
    showOwnedModal("file-analysis", modalToken => {
      const { request, scopes } = setup;
      const clientToken = ++sequence;
      const root = scopes[0].root;
      let started = false;
      let running = true;
      let closed = false;
      let cancelling = false;
      const status = element("p", t("tools.analysis.running"), "analysis-status");
      status.setAttribute("role", "status");
      const content = element("div");
      const stop = button(t("tools.analysis.stop"), cancel);
      const closeButton = button(t("tools.common.close"), close);
      const subject = element("p", mode === "checksum"
        ? `${request.files.map(file => file.name).join(" · ")} · ${t("tools.analysis.algorithm")}`
        : root, "analysis-root");
      $("#modal .modal").classList.add("file-analysis-modal");
      $("#modal-title").textContent = analysisTitle(mode);
      $("#modal-body").replaceChildren(subject, status, content);
      $("#modal .modal-buttons").replaceChildren(stop, closeButton);

      function sendCancel() {
        void cancelFileAnalysis(clientToken).catch(error => {
          if (!closed && running) {
            cancelling = false;
            stop.disabled = false;
            status.textContent = errText(error);
          }
        });
      }

      function cancel() {
        if (!running || cancelling) return;
        cancelling = true;
        stop.disabled = true;
        status.textContent = t("tools.analysis.stopping");
        closeButton.focus();
        if (started) sendCancel();
      }

      function close() {
        cancel();
        closed = true;
        cancelOwnedModal(modalToken);
      }

      function navigate(action) {
        if (!scopeMatches(scopes)) {
          status.textContent = t("tools.analysis.sourceChanged");
          return;
        }
        close();
        void action();
      }

      async function run() {
        let unlisten;
        try {
          unlisten = await listen("analysis-progress", ({ payload }) => {
            if (payload.client_token !== clientToken) return;
            const first = !started;
            started = true;
            if (cancelling && first) sendCancel();
            if (!closed && !cancelling) status.textContent = progressText(payload.stats);
          });
          if (cancelling || closed) {
            if (!closed) status.textContent = t("tools.analysis.cancelled");
            return;
          }
          if (!scopeMatches(scopes)) {
            status.textContent = t("tools.analysis.sourceChanged");
            return;
          }
          const result = await analyzeFiles(request, clientToken);
          if (closed) return;
          if (cancelling) {
            status.textContent = t("tools.analysis.cancelled");
            return;
          }
          if (!scopeMatches(scopes)) {
            status.textContent = t("tools.analysis.sourceChanged");
            return;
          }
          if (result.mode === "checksum") {
            status.textContent = "";
            renderChecksum(content, result);
          } else {
            status.textContent = progressText(result.report.stats);
            if (result.mode === "space") renderSpace(content, result,
              item => navigate(() => reveal(side, item)), path => navigate(() => openFolder(side, path)));
            else renderDuplicateList(content, result,
              (parent, files, handoff) => navigate(() => revealSelection(side, parent, files, handoff)));
          }
        } catch (error) {
          if (!closed) status.textContent = errCode(error) === "interrupted"
            ? t("tools.analysis.cancelled") : errText(error);
        } finally {
          unlisten?.();
          running = false;
          if (!closed) {
            if (document.activeElement === stop) closeButton.focus();
            stop.hidden = true;
          }
        }
      }

      void run();
      return { focusTarget: stop, onEscape: close };
    });
  }

  return { available, open };
}

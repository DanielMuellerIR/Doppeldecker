// Die Listenansicht vergleicht ausschließlich bereits gemeldete Werte. Mutationen
// und der Sync bauen ihre eigenen frischen Belege im Core auf.
import { $, $$, baseName, joinPath, escapeHtml, isEntryNameSafe, readStoredValue, writeStoredValue } from "./ui-utils.js";
import { t } from "./i18n.js";
import { glyph } from "./glyphs.js";
import { promptModal, choiceModal } from "./modal.js";

const sides = ["left", "right"];
const opposite = side => side === "left" ? "right" : "left";
const pairKey = "doppeldecker-folder-pairs-v1";
const sameLocation = (left, right) => left.provider === right.provider &&
  left.path === right.path && (left.profileId ?? null) === (right.profileId ?? null);

function readPairs() {
  const valid = endpoint => typeof endpoint?.path === "string" && endpoint.path &&
    (endpoint.provider === "local" || (["sftp","ftps","webdav","smb"].includes(endpoint.provider)
      && typeof endpoint.profileId === "string" && endpoint.profileId));
  try {
    const saved = JSON.parse(readStoredValue(pairKey));
    return Array.isArray(saved) ? saved.filter(pair => typeof pair?.label === "string"
      && pair.label && valid(pair.left) && valid(pair.right)) : [];
  } catch { return []; }
}

function button(label, action) {
  const el = document.createElement("button");
  el.type = "button";
  el.textContent = label;
  el.addEventListener("click", action);
  return el;
}

// Alle Zeilen mit demselben Befund teilen sich Text und Symbol. Der Vergleich
// benötigt so auch bei sehr großen Listen nur acht Beschriftungen.
function comparisonLabels() {
  return {
    unknown: { kind: "unknown", label: t("work.unchecked"), mark: "?" },
    missing: { kind: "missing", label: t("work.onlyHere"), mark: "+" },
    folder: { kind: "unknown", label: t("work.subfolder"), mark: "…" },
    conflict: { kind: "different", label: t("work.typeConflict"), mark: "≠" },
    newer: { kind: "newer", label: t("work.newer"), mark: "↑" },
    older: { kind: "older", label: t("work.older"), mark: "↓" },
    match: { kind: "match", label: t("work.match"), mark: "=" },
    size: { kind: "different", label: t("work.sizeDiff"), mark: "≠" },
  };
}

function quickDifference(entry, peer, complete, labels) {
  if (!isEntryNameSafe(entry) || entry.is_symlink) return labels.unknown;
  if (!peer) return complete ? labels.missing : labels.unknown;
  if (!isEntryNameSafe(peer) || peer.is_symlink) return labels.unknown;
  if (entry.is_dir && peer.is_dir) return labels.folder;
  if (entry.is_dir !== peer.is_dir) return labels.conflict;
  if (!entry.is_file || !peer.is_file || !Number.isSafeInteger(entry.size) ||
      !Number.isSafeInteger(peer.size) || !Number.isFinite(entry.mtime) || !Number.isFinite(peer.mtime)) return labels.unknown;
  if (entry.mtime !== peer.mtime) return entry.mtime > peer.mtime ? labels.newer : labels.older;
  return entry.size === peer.size ? labels.match : labels.size;
}

export function createWorkspaceTools({ controller, activeSide, openPair, blocked, showError, showDock }) {
  const { panes, loadPane, applyFilter } = controller;
  let linked = false, comparing = false, navigating = false, hide = false;
  let lastLists = [], anchors = [];
  let pairs = readPairs();
  const bar = $("#work-strip");
  const ready = () => sides.every(side => panes[side].path && !panes[side].navigationPending
    && !panes[side].tabs?.active.runtime.generatedSource && panes[side].tabs?.active.runtime.status !== "failed");
  const notice = message => showDock(escapeHtml(message), { closable: true });

  function applySidebar(visible) {
    $("#workspace-sidebar").hidden = !visible;
    $("#splitter").hidden = !visible;
    $("#app").classList.toggle("no-sidebar", !visible);
    writeStoredValue("doppeldecker-show-sidebar", String(visible));
    updateToolbar();
    for (const side of sides) if (panes[side].listing) controller.renderRows(side);
  }

  function updateToolbar() {
    const toRight = activeSide() === "left";
    for (const [id, label, key] of [["copy_over", t("ws.actions.copy"), "F5"], ["move_over", t("ws.actions.move"), "F6"]]) {
      const control = $('[data-tool="' + id + '"]');
      if (!control) continue;
      const title = t("work.transfer", { label, key, direction: toRight ? t("work.right") : t("work.left") });
      control.setAttribute("aria-label", title);
      control.title = title;
      control.classList.toggle("reverse", !toRight);
      control.disabled = !ready() || navigating || !panes[activeSide()].sel.size;
    }
    for (const [id, state] of [["link_folders", linked], ["compare_folders", comparing], ["sidebar", !$("#workspace-sidebar").hidden]]) {
      $('[data-tool="' + id + '"]')?.setAttribute("aria-pressed", String(state));
    }
  }

  function redrawComparison(preserveScroll = false) {
    const labels = comparisonLabels();
    // Gesamte eingelesene Ordner vergleichen, auch wenn ein Schnellfilter aktiv ist.
    for (const side of sides) {
      const pane = panes[side], peer = panes[opposite(side)];
      pane.hideMatches = comparing && hide;
      pane.comparison = null;
      if (!comparing) continue;
      const index = new Map();
      for (const item of peer.allEntries) index.set(item.name, index.has(item.name) ? null : item);
      pane.comparison = new WeakMap();
      for (const item of pane.allEntries) {
        const match = index.get(item.name);
        pane.comparison.set(item, quickDifference(item, match, !peer.listingOmissions.length &&
          pane.viewOptions.showHidden === peer.viewOptions.showHidden && match !== null, labels));
      }
    }
    lastLists = comparing ? sides.map(side => panes[side].allEntries) : [];
    for (const side of sides) applyFilter(side, { preserveScroll });
  }

  function renderBar() {
    bar.hidden = !linked && !comparing;
    $("#unlink-folders").hidden = !linked;
    $("#compare-controls").hidden = !comparing;
    $("#hide-matches").checked = hide;
    updateToolbar();
  }

  function rememberAnchors() {
    anchors = sides.map(side => ({ tab: panes[side].tabs?.active.id, path: panes[side].path,
      provider: panes[side].provider, profileId: panes[side].profileId }));
  }
  function changed() {
    if (linked && !navigating && sides.some((side,i) => !sameLocation(anchors[i], panes[side])
      || anchors[i].tab !== panes[side].tabs?.active.id)) linked = false;
    if (comparing && sides.some((side,i) => lastLists[i] !== panes[side].allEntries)) {
      if (!ready()) comparing = hide = false;
      redrawComparison(true);
    }
    renderBar();
  }

  function toggleLink() {
    if (!linked && !ready()) return notice(t("ws.main.syncJobSelectFolders"));
    linked = !linked;
    rememberAnchors();
    renderBar();
  }

  function toggleCompare() {
    if (!comparing && !ready()) return notice(t("ws.main.syncJobSelectFolders"));
    comparing = !comparing;
    hide = false;
    redrawComparison();
    renderBar();
  }

  async function navigate(side, name, path, options = {}) {
    if (linked && navigating) {
      linked = false;
      notice(t("work.unlinked"));
    }
    if (!linked || !ready()) return loadPane(side, path, options);
    const other = opposite(side), peer = panes[other];
    // Nur ein tatsächlich gelistetes Verzeichnis der Gegenseite öffnen. Ein
    // fehlender Partner darf weder einen Ordner anlegen noch die Auswahl umleiten.
    const entry = name && peer.allEntries.find(e => e.name === name && e.is_dir && !e.is_symlink && isEntryNameSafe(e));
    const counterpart = name === null ? peer.parent : entry && joinPath(peer.path, entry.name, peer.provider);
    const pane = panes[side];
    const tab = pane.tabs?.active.id;
    const peerTab = peer.tabs?.active.id;
    const peerRevision = peer.navigationRevision;
    navigating = true;
    try {
      if (!await loadPane(side, path, options)) { linked = false; return false; }
      const revision = pane.navigationRevision;
      if (!linked || pane.tabs?.active.id !== tab || peer.tabs?.active.id !== peerTab ||
        peer.navigationRevision !== peerRevision || !counterpart ||
        !await loadPane(other, counterpart, name === null ? { keepSelName: baseName(peer.path, peer.provider) } : {}) ||
        pane.tabs?.active.id !== tab || pane.navigationRevision !== revision || peer.tabs?.active.id !== peerTab) {
        linked = false;
        notice(t("work.unlinked"));
      }
      return true;
    } finally {
      navigating = false;
      if (linked) rememberAnchors();
      renderBar();
    }
  }

  function persist(next) {
    if (!writeStoredValue(pairKey, JSON.stringify(next))) return notice(t("work.storeError"));
    pairs = next;
    renderPairs();
  }
  async function addPair() {
    if (blocked()) return;
    if (!ready()) return notice(t("ws.main.syncJobSelectFolders"));
    const capture = ({ provider, profileId, path }) => provider === "local" ? { provider, path } : { provider, profileId, path };
    const left = capture(panes.left), right = capture(panes.right);
    const label = await promptModal(t("work.savePair"), [left,right].map(p => baseName(p.path, p.provider) || p.path).join(" ⇄ "),
      { description: left.path + " ⇄ " + right.path, inputLabel: t("work.pairName") });
    if (!label?.trim()) return;
    if (pairs.some(pair => pair.label === label.trim())) return notice(t("work.usedName"));
    persist([...pairs, { left, right, label: label.trim() }]);
  }
  function renderPairs() {
    const list = $("#pair-list");
    list.replaceChildren();
    for (const pair of pairs) {
      const li = document.createElement("li");
      const open = button(pair.label, async () => {
        if (blocked()) return;
        try {
          if (!await openPair(pair)) notice(t("work.busy"));
        } catch (e) { showError(t("work.pairFailed"), e); }
      });
      open.prepend(glyph("linked"));
      open.title = pair.left.path + " ⇄ " + pair.right.path;
      const remove = button("×", async () => {
        const yes = await choiceModal(t("work.removePair"), escapeHtml(pair.label), [
          { label: t("ws.common.cancel"), value: false },
          { label: t("work.forget"), value: true, cls: "primary" },
        ]);
        if (yes) persist(pairs.filter(p => p !== pair));
      });
      remove.setAttribute("aria-label", t("work.removeName", { name: pair.label }));
      li.append(open, remove);
      list.append(li);
    }
  }

  function wire() {
    for (const section of $$(".side-section")) {
      const title = $(".side-title", section);
      const toggle = button("", () => {
        const collapsed = section.classList.toggle("folded");
        toggle.setAttribute("aria-expanded", String(!collapsed));
        writeStoredValue("doppeldecker-fold-" + section.dataset.sidebarSection, String(collapsed));
      });
      toggle.className = "icon-btn fold";
      toggle.setAttribute("aria-labelledby", title.id);
      toggle.append(glyph("forward"));
      title.before(toggle);
      if (readStoredValue("doppeldecker-fold-" + section.dataset.sidebarSection) === "true") section.classList.add("folded");
      toggle.setAttribute("aria-expanded", String(!section.classList.contains("folded")));
    }
    $("#pair-add").addEventListener("click", addPair);
    $("#unlink-folders").addEventListener("click", toggleLink);
    $("#compare-close").addEventListener("click", toggleCompare);
    $("#hide-matches").addEventListener("change", event => {
      hide = event.target.checked;
      for (const side of sides) {
        panes[side].hideMatches = comparing && hide;
        applyFilter(side);
      }
    });
    window.addEventListener("storage", event => {
      if (event.key === pairKey || event.key === null) { pairs = readPairs(); renderPairs(); }
    });
    $(".window-head").addEventListener("toolbar-layout", updateToolbar);
    renderPairs();
    if (readStoredValue("doppeldecker-show-sidebar") === "false") applySidebar(false);
    renderBar();
  }

  function revealConnections() {
    applySidebar(true);
    const fold = $('[data-sidebar-section="favorites"].folded .fold');
    if (fold) fold.click();
  }
  return { wire, changed, updateToolbar, navigate, addPair, toggleCompare, toggleLink, revealConnections,
    toggleSidebar: () => applySidebar($("#workspace-sidebar").hidden) };
}

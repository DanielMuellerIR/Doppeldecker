import {
  canConfirmPreviewCopy, downloadNotice, releasePreviewMedia, renderPassivePreviewContent, startPreviewRequest,
} from "./file-preview.js";
import { fileGlyph, glyph } from "./glyphs.js";
import { formatNumber, t } from "./i18n.js";
import { initInspectorLayout } from "./inspector-layout.js";
import { handleInspectorKey } from "./inspector-keys.js";
import { setupPlayer } from "./inspector-player.js";
import { addTagInspection } from "./inspector-tagx.js";
import { paneEndpoint } from "./pane-endpoint.js";
import {
  $, errText, fmtEntryDate, fmtEntryKind, fmtEntryPermissions, fmtTransferBytes,
  isEntryNameSafe, joinPath,
} from "./ui-utils.js";

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function property(table, name, value) {
  if (value == null || value === "") return;
  table.append(element("dt", name), element("dd", value));
}

function selectionSummary(entries) {
  const files = entries.filter(entry => entry.is_file && !entry.is_symlink);
  const folders = entries.filter(entry => entry.is_dir && !entry.is_symlink);
  const known = files.filter(entry => Number.isSafeInteger(entry.size) && entry.size >= 0);
  const total = known.reduce((sum, entry) => sum + entry.size, 0);
  const details = element("dl");
  property(details, t("ws.inspector.folders"), folders.length);
  property(details, t("ws.inspector.files"), files.length);
  const other = entries.length - files.length - folders.length;
  if (other) property(details, t("ws.inspector.other"), other);
  if (files.length) {
    property(details, t("ws.inspector.fileSizes"), known.length && Number.isSafeInteger(total) ? fmtTransferBytes(total) : "–");
    if (known.length < files.length) property(details, t("ws.inspector.unknownSize"), files.length - known.length);
  }
  return details;
}

function addInformation(body, pane, entries) {
  if (entries.length > 1) {
    body.append(selectionSummary(entries), element("p", t("ws.inspector.selectedFilesOnlyNote"), "inspector-note inspector-selection-note"));
  }
  const details = element("dl");
  if (entries.length === 1) {
    const [entry] = entries;
    property(details, t("tools.fileInfo.row.kind"), fmtEntryKind(entry));
    if (entry.size != null) property(details, t("tools.fileInfo.row.size"), fmtTransferBytes(entry.size));
  }
  property(details, t("ws.inspector.field.location"), pane.path);
  if (pane.provider !== "local") {
    const protocol = pane.securityStatus === "plaintext" ? "FTP" : pane.provider.toUpperCase();
    property(details, t("ws.inspector.field.connection"), [pane.profileName, protocol].filter(Boolean).join(" · "));
    if (pane.securityStatus === "plaintext") property(details, t("ws.inspector.field.transport"), t("ws.inspector.value.unencrypted"));
    if (pane.securityStatus === "tls_identity_unverified") property(details, t("ws.inspector.field.identity"), t("ws.inspector.value.unverified"));
    if (pane.securityStatus === "sftp_path_best_effort") property(details, t("ws.inspector.field.pathCheck"), t("ws.common.bestEffort"));
  }
  if (entries.length === 1) {
    const [entry] = entries;
    property(details, t("ws.inspector.field.modified"), fmtEntryDate(entry.mtime));
    property(details, t("ws.inspector.field.created"), fmtEntryDate(entry.created));
    property(details, t("ws.inspector.field.owner"), entry.owner);
    property(details, t("ws.inspector.field.group"), entry.group);
    const permissions = fmtEntryPermissions(entry.mode);
    if (permissions) property(details, t("ws.inspector.field.permissions"), permissions + " · " + (entry.mode & 0o7777).toString(8).padStart(3, "0"));
  }
  body.append(details);
  return details;
}

function button(label) {
  const node = element("button", label, "btn small");
  node.type = "button";
  return node;
}

export function createInspector({ panes, activeSide, selectedEntries, fileInformationUi, move, blocked, resize }) {
  const panel = $("#inspector");
  const body = $("#inspector-body");
  const toggleButton = $("#btn-inspector");
  const tabs = { preview: $("#inspector-preview-tab"), info: $("#inspector-info-tab") };
  let preferredTab = "preview";
  let activeTab = preferredTab;
  let previous = null;
  let autoTimer;
  const tagSections = new Map();

  const layout = initInspectorLayout(panel, { resize, preferencesChanged: scheduleAutomatic });
  const panels = Object.fromEntries(Object.entries(tabs).map(([id, tab]) => {
    const tabPanel = element("div", null, "inspector-tab-panel");
    tabPanel.id = tab.getAttribute("aria-controls");
    tabPanel.setAttribute("role", "tabpanel");
    tabPanel.setAttribute("aria-labelledby", tab.id);
    return [id, tabPanel];
  }));

  function selectTab(tab, { user = false, focus = false } = {}) {
    if (user) preferredTab = tab;
    if (previous && activeTab !== tab && activeTab === "preview") suspendPreview(previous);
    activeTab = tab;
    for (const [id, node] of Object.entries(tabs)) {
      const selected = id === tab;
      node.setAttribute("aria-selected", String(selected));
      node.tabIndex = selected ? 0 : -1;
      panels[id].hidden = !selected;
    }
    const record = previous;
    if (record?.tags && record.tags.parentElement !== record.tagSlots[tab]) record.tagSlots[tab].append(record.tags);
    if (tab === "info" && record?.details && !record.details.hasChildNodes()) {
      fileInformationUi.open(record.side, record.details);
    }
    body.scrollTop = 0;
    if (focus) tabs[tab].focus();
    scheduleAutomatic();
  }

  for (const [tab, node] of Object.entries(tabs)) {
    node.title = t("ws.inspector.switchTab");
    node.addEventListener("click", event => {
      selectTab(tab, { user: true });
      if (event.detail) panes[activeSide()].listing.focus({ preventScroll: true });
    });
    node.addEventListener("keydown", event => {
      if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
      event.preventDefault();
      event.stopPropagation();
      const target = event.key === "Home" ? "preview" : event.key === "End" ? "info" : tab === "preview" ? "info" : "preview";
      selectTab(target, { user: true, focus: true });
    });
  }

  function scheduleAutomatic() {
    clearTimeout(autoTimer);
    const record = previous;
    if (record?.request) updateLoadButton(record);
    if (panel.hidden || showingSync || !record?.request || record.remote || record.loaded || record.loading
        || record.skipAutomatic || activeTab !== "preview" || !layout.autoPreview()) return;
    // Eine rasche Tastaturbewegung über die Liste löst nur für die nach
    // der kurzen Pause noch aktive Auswahl einen Inhaltsread aus.
    autoTimer = setTimeout(() => {
      if (previous === record && activeTab === "preview") void loadPreview(record, true);
    }, 120);
  }

  function updateLoadButton(record) {
    record.loadButton.textContent = previewLabel(record);
    const hide = !record.remote && layout.autoPreview() && !record.loading
      && !record.skipAutomatic && !record.failed;
    if (hide && document.activeElement === record.loadButton) {
      const target = record.copyButton.hidden ? record.content.querySelector("button, pre") : record.copyButton;
      (target || tabs.preview).focus({ preventScroll: true });
    }
    record.loadButton.hidden = hide;
  }

  function previewLabel(record) {
    if (record.loading) return t("ws.preview.stop");
    if (record.loaded || record.skipAutomatic) return t("ws.inspector.reloadPreview");
    return record.remote ? t("ws.inspector.loadServerPreview") : t("ws.inspector.loadPreview");
  }

  function cancelPreview(record, explicit = false) {
    if (!record?.request) return;
    clearTimeout(autoTimer);
    record.previewTask?.cancel();
    record.previewTask = null;
    record.player = null;
    record.failed = false;
    record.loading = record.streaming = record.loaded = false;
    record.downloadBytes = undefined;
    record.copyButton.hidden = true;
    record.skipAutomatic = explicit;
    updateLoadButton(record);
    releasePreviewMedia(record.content);
    record.content.replaceChildren();
    record.dimensions?.remove();
    record.status.textContent = explicit ? t("ws.preview.stopped") : "";
  }

  function suspendPreview(record) {
    if (record.loading || record.player || record.downloadBytes !== undefined) cancelPreview(record);
  }

  function dispose(record) {
    fileInformationUi.close();
    record?.previewTask?.cancel();
    record?.cancelTags?.();
    releasePreviewMedia(body);
  }

  async function loadPreview(record, automatic = false, downloadBytes) {
    if (panel.hidden || previous !== record || record.loading) return;
    if (blocked()) {
      if (automatic && !showingSync) autoTimer = setTimeout(scheduleAutomatic, 250);
      return;
    }
    const restoreFocus = document.activeElement === record.copyButton;
    cancelPreview(record);
    record.loading = true;
    updateLoadButton(record);
    if (restoreFocus) record.loadButton.focus({ preventScroll: true });
    record.fallback.textContent = "";
    record.status.textContent = downloadBytes === undefined ? t("ws.preview.preparing") : t("ws.preview.copyPreparing");
    const job = record.previewTask = startPreviewRequest("prepare_file_preview", record.request, downloadBytes);
    const current = () => previous === record && !panel.hidden && record.previewTask === job;

    function fallback(reason) {
      if (!current()) return;
      record.failed = true;
      record.player = null;
      updateLoadButton(record);
      record.fallback.textContent = reason;
      if (activeTab === "preview") {
        selectTab("info", { focus: panels.preview.contains(document.activeElement) });
      }
    }

    try {
      const result = await job.response;
      if (!result || !current()) return;
      record.loaded = true;
      record.loading = false;
      const preview = result.content;
      if (preview.kind === "download") {
        if (canConfirmPreviewCopy(result.bytes)) {
          record.downloadBytes = result.bytes;
          record.copyButton.hidden = false;
        }
        record.status.textContent = [downloadNotice(preview.reason, result.bytes, record.remote),
          ...result.limitations].filter(Boolean).join(" · ");
        updateLoadButton(record);
        if (record.downloadBytes === undefined) fallback(record.status.textContent);
        return;
      }
      const rendered = renderPassivePreviewContent(record.content, preview, {
        name: record.entry.name,
        streamId: job.id,
        onUnavailable: async () => {
          if (!current()) return;
          const media = preview.kind === "media" || preview.kind === "stream";
          const failure = preview.kind === "stream" ? await job.rangeFailure() : null;
          if (!current()) return;
          if (media) {
            releasePreviewMedia(record.content);
            record.streaming = false;
            job.cancel();
          }
          if (failure === "unsupported" && record.remote && canConfirmPreviewCopy(result.bytes)) {
            record.downloadBytes = result.bytes;
            record.copyButton.hidden = false;
            record.content.replaceChildren();
            record.status.textContent = downloadNotice(t("ws.preview.rangeUnavailable"), result.bytes, true);
            updateLoadButton(record);
            return;
          }
          const reason = failure === "plan_drift" ? t("ws.preview.selectionChanged")
            : failure === "interrupted" ? t("ws.preview.stopped")
            : media ? t("ws.preview.mediaDecodeError") : t("ws.preview.imageDecodeError");
          fallback(reason);
          record.content.replaceChildren();
          record.status.textContent = reason;
        },
      });
      const media = record.content.querySelector("video, audio");
      if (media) record.player = setupPlayer(media, {
        mime: preview.mime, local: !record.remote,
        showInfo: () => selectTab("info", { user: true, focus: true }),
      });
      record.streaming = rendered && preview.kind === "stream";
      if (!rendered && preview.kind === "stream") job.cancel();
      const summary = rendered
        ? (record.remote ? (record.streaming ? t("ws.preview.streamPlayer") : t("ws.inspector.readOnlySnapshot")) : "")
        : (preview.kind === "unsupported" ? preview.reason : t("ws.preview.streamUnavailable"));
      if (preview.kind === "image") {
        record.dimensions = element("div", null, "inspector-dimensions");
        property(record.dimensions, t("ws.inspector.dimensions"),
          t("ws.preview.imageDimensions", { width: preview.width, height: preview.height }));
        record.compact.append(record.dimensions);
      }
      record.status.textContent = [summary, ...result.limitations].filter(Boolean).join(" · ");
      updateLoadButton(record);
      if (!rendered) fallback(record.status.textContent);
    } catch (error) {
      if (!current()) return;
      record.loading = false;
      record.failed = true;
      updateLoadButton(record);
      record.status.textContent = errText(error);
      if (automatic && error?.code === "busy" && !record.retried) {
        record.retried = true;
        autoTimer = setTimeout(scheduleAutomatic, 300);
      } else if (error?.code !== "busy") fallback(record.status.textContent);
    }
  }

  function update() {
    if (panel.hidden) return;
    const side = activeSide();
    const pane = panes[side];
    const entries = pane.navigationPending ? [] : selectedEntries(side);
    const location = JSON.stringify([side, pane.provider, pane.profileId, pane.profileRevision,
      pane.sessionGeneration, pane.securityStatus, pane.profileName, pane.path, pane.loadSeq, pane.navigationPending]);
    const iconPreviews = pane.viewOptions.iconPreviews;
    if (previous?.location === location && entries.length === previous.entries.length
        && entries.every((entry, index) => entry === previous.entries[index])) {
      if (previous.iconPreviews !== iconPreviews && entries.length === 1) {
        body.querySelector("h3 dd-file-icon")?.replaceWith(fileGlyph(entries[0], pane));
        previous.iconPreviews = iconPreviews;
      }
      return;
    }

    if (previous?.details && fileInformationUi.retainsSelection(side)) {
      previous.location = location;
      previous.entries = entries;
      refreshInformation();
      return;
    }
    const record = { side, location, entries, iconPreviews };
    const restoreFocus = body.contains(document.activeElement);
    dispose(previous);
    previous = record;
    panels.preview.replaceChildren();
    panels.info.replaceChildren();
    body.replaceChildren();
    if (!entries.length) {
      body.append(element("p", pane.navigationPending ? t("ws.inspector.loadingFolder") : t("ws.inspector.noSelection")));
      selectTab(preferredTab, { focus: restoreFocus });
      body.append(panels.preview, panels.info);
      return;
    }

    const single = entries.length === 1;
    const entry = entries[0];
    const title = element("h3", single ? entry.displayName || entry.name : t("ws.inspector.selectedCount", { count: formatNumber(entries.length) }));
    title.prepend(single ? fileGlyph(entry, pane) : glyph("table"));
    body.append(title);
    record.entry = entry;
    record.remote = pane.provider !== "local";
    const validName = single && isEntryNameSafe(entry);
    if (single && !validName) body.append(element("p", t("ws.inspector.unsafeName")));

    const canPreview = validName && entry.is_file && !entry.is_symlink;
    const info = panels.info;
    info.classList.toggle("inspector-selection-summary", entries.length > 1);
    record.fallback = element("p", null, "inspector-note");
    record.fallback.setAttribute("role", "status");
    info.append(record.fallback);
    if (!single) addInformation(info, pane, entries);
    record.details = element("div", null, "inspector-properties");
    info.append(record.details);

    if (canPreview) {
      record.request = { endpoint: paneEndpoint(pane), path: joinPath(pane.path, entry.name, pane.provider) };
      record.content = element("div", null, "inspector-preview");
      record.status = element("p", null, "inspector-note");
      record.status.setAttribute("role", "status");
      record.loadButton = button(previewLabel(record));
      record.loadButton.onclick = () => {
        if (record.loading) cancelPreview(record, true);
        else void loadPreview(record);
      };
      record.copyButton = button(t("ws.preview.downloadAction"));
      record.copyButton.hidden = true;
      record.copyButton.onclick = () => {
        if (record.downloadBytes !== undefined) void loadPreview(record, false, record.downloadBytes);
      };
      // Ein Bericht pro Auswahl. Beim Reiterwechsel bleiben ausgeklappte
      // Tabellen und bereits geladene Zeilen erhalten, ohne zweiten CLI-Aufruf.
      record.tags = element("div", null, "inspector-analysis");
      record.tagSlots = { preview: element("div"), info: element("div") };
      info.insertBefore(record.tagSlots.info, record.details);
      panels.preview.append(record.content, record.loadButton, record.status, record.copyButton, record.tagSlots.preview);
      record.compact = addInformation(panels.preview, pane, entries);
      record.cancelTags = addTagInspection(record.tags, record.request, record.remote, blocked, tagSections);
    } else {
      panels.preview.append(element("p", t("ws.preview.invalidSelection"), "inspector-note"));
    }
    body.append(panels.preview, panels.info);
    selectTab(canPreview ? preferredTab : "info", { focus: restoreFocus });
  }

  function setOpen(open) {
    panel.hidden = !open;
    toggleButton.setAttribute("aria-expanded", String(open));
    if (open) update();
    else {
      dispose(previous);
      previous = null;
      clearTimeout(autoTimer);
      body.replaceChildren();
      layout.closeOptions();
    }
    resize();
    panes[activeSide()].listing.focus();
  }

  function toggle() {
    if (!blocked()) setOpen(panel.hidden);
  }
  toggleButton.addEventListener("click", toggle);
  $("#inspector-close").addEventListener("click", toggle);
  panel.addEventListener("keydown", event => {
    if (event.key === "Escape" && !event.defaultPrevented && !event.isComposing && !document.fullscreenElement) {
      event.preventDefault();
      event.stopPropagation();
      toggle();
    }
  });

  // Die Sync-Ansicht verdeckt den Inspektor. Laufende Reads und Streamquellen
  // werden freigegeben, auch wenn derselbe Inspektor später wieder sichtbar wird.
  let showingSync = $("#app").classList.contains("sync-mode");
  new MutationObserver(() => {
    const next = $("#app").classList.contains("sync-mode");
    if (next === showingSync) return;
    showingSync = next;
    if (next) {
      clearTimeout(autoTimer);
      if (previous) suspendPreview(previous);
      previous?.cancelTags?.();
    } else {
      scheduleAutomatic();
    }
  }).observe($("#app"), { attributes: true, attributeFilter: ["class"] });

  function refreshInformation() {
    // Eine andere Größeneinheit ändert weder Auswahlscope noch Medienquelle.
    if (previous?.compact) {
      const record = previous;
      const updated = addInformation(document.createDocumentFragment(), panes[record.side], record.entries);
      if (record.dimensions?.isConnected) updated.append(record.dimensions);
      record.compact.replaceWith(updated);
      record.compact = updated;
    }
    if (previous?.entries.length > 1) {
      for (const node of panels.info.querySelectorAll(":scope > dl, :scope > .inspector-selection-note")) node.remove();
      const fragment = document.createDocumentFragment();
      addInformation(fragment, panes[previous.side], previous.entries);
      panels.info.insertBefore(fragment, previous.details);
    }
    fileInformationUi.refresh();
  }

  return {
    update,
    toggle,
    refresh: refreshInformation,
    handleKey(event) {
      return handleInspectorKey(event, {
        panel, body, tab: tabs[activeTab], listing: panes[activeSide()].listing, move,
        player: activeTab === "preview" ? previous?.player : null,
        switchTab: focus => selectTab(activeTab === "preview" ? "info" : "preview", { user: true, focus }),
      });
    },
    openInformation() {
      if (blocked()) return;
      preferredTab = "info";
      setOpen(true);
      selectTab("info");
    },
  };
}

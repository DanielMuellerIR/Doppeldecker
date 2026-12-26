import { invoke } from "./tauri-api.js";
import { paneEndpoint } from "./pane-endpoint.js";
import { cancelOwnedModal, showOwnedModal } from "./modal.js";
import { renderPassivePreviewContent } from "./file-preview.js";
import { formatNumber, t } from "./i18n.js";
import { $, errText, escapeHtml, fmtEntrySize, isEntryNameSafe, joinPath } from "./ui-utils.js";

let dialogSequence = 0;
const scopeKeys = ["provider", "profileId", "profileRevision", "sessionGeneration", "path", "navigationRevision"];
const terminalCodes = new Set(["expired", "plan_drift", "not_found"]);
const formatLabels = new Map([["zip", "ZIP"], ["tar", "TAR"], ["tar_gzip", "TAR.GZ"]]);
const element = (tag, className, text) => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
};
const button = (text, action, className = "btn ghost") => {
  const node = element("button", className, text);
  node.type = "button";
  node.addEventListener("click", action);
  return node;
};

/** @typedef {import("./archive-mutation-wire.js").ArchivePane} ArchivePane */
/** @typedef {import("./archive-mutation-wire.js").ArchivePaneSide} ArchivePaneSide */
/** @typedef {import("./archive-mutation-wire.js").ArchiveExtractPreparedWire} ArchiveExtractPreparedWire */
/** @typedef {import("./archive-read-wire.js").ArchiveRowWire} ArchiveRow */
/** @typedef {{openRequestId: string, sessionId: string | null}} ArchiveReadIdentity */

/** @param {{
 * panes: Record<ArchivePaneSide, ArchivePane>,
 * selectedEntries: (side: ArchivePaneSide) => {name: string, is_file?: boolean, is_symlink?: boolean, safely_decoded?: boolean}[],
 * showDock: (message: string, options: {closable: boolean}) => void, blocked?: () => boolean,
 * extractSelectionReady?: ((side: ArchivePaneSide, response: ArchiveExtractPreparedWire) => void) | null
 * }} dependencies */
export function createArchiveReadUi({ panes, selectedEntries, showDock, blocked = () => false, extractSelectionReady = null }) {
  let current = null;
  const live = context => current === context && !context.closed;
  const scopeMatches = context => {
    const pane = panes[context.side];
    const selected = selectedEntries(context.side);
    return pane && scopeKeys.every(key => pane[key] === context.scope[key])
      && pane.tabs?.active?.id === context.tabId
      && selected.length === 1 && selected[0].name === context.name;
  };
  /** @param {string | null | undefined} requestId */
  const cancelRequest = requestId => {
    if (requestId) void invoke("cancel_archive_read", { requestId }).catch(() => {});
  };
  /** @param {ArchiveReadIdentity} context */
  const closeBackend = (context, sessionId = context.sessionId) => {
    void invoke("close_archive_read", { openRequestId: context.openRequestId, sessionId: sessionId || null }).catch(() => {});
  };
  function cancelPreview(context) {
    context.previewRevision += 1;
    if (context.read && !context.read.cancelled) {
      context.read.cancelled = true;
      cancelRequest(context.read.requestId);
    }
  }
  /** @param {string | null | undefined} id */
  const discardExtract = id => { if (id) void invoke("discard_archive_extract", { preparationId: id }).catch(() => {}); };
  function cancelExtract(context) {
    if (context.extract) discardExtract(context.extract.requestId);
  }
  function close(context) {
    if (!live(context)) return;
    context.closed = true;
    clearInterval(context.scopeTimer);
    context.body?.removeEventListener("keydown", context.keyHandler);
    cancelRequest(context.openRequestId);
    cancelPreview(context);
    cancelExtract(context);
    closeBackend(context);
    cancelOwnedModal(context.modalToken);
    current = null;
  }
  function invalidate(context, message) {
    if (!live(context) || context.stale) return;
    context.stale = true;
    clearInterval(context.scopeTimer);
    cancelRequest(context.openRequestId);
    cancelPreview(context);
    cancelExtract(context);
    closeBackend(context);
    context.error = message;
    context.rows = [];
    context.selected = null;
    context.list.replaceChildren();
    context.list.removeAttribute("aria-activedescendant");
    context.preview.replaceChildren(element("p", "archive-read-note", message));
    context.breadcrumbs.replaceChildren();
    context.closeButton.focus({ preventScroll: true });
    renderState(context);
  }
  function ensureScope(context) {
    if (!live(context) || context.stale) return false;
    if (scopeMatches(context)) return true;
    invalidate(context, t("tools.archiveRead.scopeChanged"));
    return false;
  }
  function renderState(context) {
    if (!live(context)) return;
    const busy = context.opening || context.listing || Boolean(context.extract);
    context.list.setAttribute("aria-busy", String(busy));
    context.preview.setAttribute("aria-busy", String(Boolean(context.read)));
    context.previous.disabled = busy || context.stale || !context.listingData || context.listingData.page === 0;
    context.next.disabled = busy || context.stale || !context.listingData
      || (context.listingData.page + 1) * context.listingData.pageSize >= context.listingData.totalRows;
    context.previewButton.disabled = busy || context.stale || Boolean(context.read)
      || !context.selected?.canPreview || !context.selected.entryId;
    for (const node of context.breadcrumbs.querySelectorAll("button")) node.disabled = busy || context.stale || node.dataset.current === "true";
    if (context.wholeExtractButton) context.wholeExtractButton.disabled = busy || context.stale || !context.canExtract;
    if (context.fileExtractButton) context.fileExtractButton.disabled = busy || context.stale || !context.canExtractFile;
    if (context.folderExtractButton) {
      context.folderExtractButton.hidden = !(context.listingData?.breadcrumbs.length > 1);
      context.folderExtractButton.disabled = busy || context.stale || !context.canExtract;
    }
    context.status.textContent = context.error || (context.extract ? t("tools.archiveRead.status.extracting")
      : context.opening ? t("tools.archiveRead.status.opening")
      : context.listing ? t("tools.archiveRead.status.listing")
        : context.read ? context.read.cancelled ? t("tools.archiveRead.status.previewEnding") : context.tar ? t("tools.archiveRead.status.readingContent") : t("tools.archiveRead.status.verifyingContent")
          : context.listingData ? t("tools.archiveRead.status.ready") : t("tools.archiveRead.status.openFailed"));
    const modal = context.status.closest(".modal");
    if (!modal.contains(document.activeElement) || document.activeElement.matches?.(":disabled")) {
      (context.rows.length && !context.stale ? context.list : context.closeButton).focus({ preventScroll: true });
    }
  }
  function appendFileAction(context) {
    context.fileExtractButton = null;
    if (extractSelectionReady && context.selected?.kind === "file" && context.selected.entryId) {
      context.fileExtractButton = button(t("tools.archiveRead.extractFile"), () => prepareSelection(context, "entry"));
      context.fileExtractButton.classList.add("archive-read-extract-action");
      context.preview.insertBefore(context.fileExtractButton, context.preview.children[1] || null);
    }
  }
  function captureTarget(side) {
    const targetSide = side === "left" ? "right" : "left";
    const target = panes[targetSide];
    const endpoint = paneEndpoint(target);
    const targetScope = Object.fromEntries(scopeKeys.map(key => [key, target[key]]));
    const tabId = target.tabs?.active?.id;
    const targetMatches = () => panes[targetSide].tabs?.active?.id === tabId && scopeKeys.every(key => panes[targetSide][key] === targetScope[key]);
    return { endpoint, targetMatches };
  }

  /** @param {"entry" | "all" | "subtree"} kind */
  async function prepareSelection(context, kind, target = captureTarget(context.side)) {
    if (!ensureScope(context) || !(kind === "entry" ? context.canExtractFile : context.canExtract) || context.opening || context.listing || context.extract) return;
    const { endpoint, targetMatches } = target;
    if (!targetMatches()) {
      context.error = t("tools.archiveRead.targetPaneChanged");
      renderState(context);
      return;
    }
    const work = { requestId: crypto.randomUUID(), targetMatches };
    /** @type {import("./archive-read-wire.js").ArchiveRowWire | null} */
    const selected = context.selected;
    /** @type {import("./archive-read-wire.js").ArchiveListingWire | null} */
    const listing = context.listingData;
    /** @type {string | null} */
    const sessionId = context.sessionId;
    const entryId = kind === "entry" ? selected?.entryId : null;
    const directoryId = kind === "all" ? listing?.breadcrumbs[0]?.directoryId
      : kind === "subtree" ? listing?.directoryId : null;
    const selection = entryId ? { entryId } : directoryId ? { directoryId } : null;
    if (!selection || !sessionId) { context.error = t("tools.archiveRead.selectionUnavailable"); renderState(context); return; }
    context.extract = work;
    context.error = null;
    cancelPreview(context);
    context.closeButton.focus({ preventScroll: true });
    renderState(context);
    try {
      if (context.read) await context.read.settled;
      const validTarget = () => !work.invalid && targetMatches();
      if (!ensureScope(context) || context.extract !== work || !validTarget()) { discardExtract(work.requestId); return; }
      const request = /** @satisfies {import("./archive-mutation-wire.js").ArchiveExtractSelectionPrepareRequest} */ ({
        requestId: work.requestId, sessionId, ...selection,
        targetProvider: endpoint.provider, targetDir: endpoint.root,
        ...(endpoint.provider !== "local" ? { target: endpoint } : {}),
      });
      const response = await invoke("prepare_archive_extract_selection", { request });
      if (!ensureScope(context) || context.extract !== work || !validTarget()) { discardExtract(response.preparationId); return; }
      if (response.requestId !== work.requestId) { discardExtract(response.preparationId); throw new Error(t("tools.archiveRead.responseMismatch")); }
      context.extract = null;
      close(context);
      extractSelectionReady(context.side, response);
    } catch (error) {
      if (ensureScope(context)) context.error = errText(error);
    } finally {
      if (context.extract === work) context.extract = null;
      renderState(context);
    }
  }
  function showSelection(context) {
    const row = context.selected;
    context.fileExtractButton = null;
    context.preview.replaceChildren();
    context.preview.append(element("h3", "archive-read-preview-title", row?.displayName || t("tools.archiveRead.previewTitle")));
    if (!row) {
      context.preview.append(element("p", "archive-read-note", t("tools.archiveRead.selectHint")));
      return;
    }
    if (row.uncompressedBytes != null) context.preview.append(element("p", "archive-read-note", fmtEntrySize(row.uncompressedBytes)));
    if (row.issues?.length) {
      const issues = element("ul", "archive-read-problems");
      for (const issue of row.issues) issues.append(element("li", "", issue.message));
      context.preview.append(issues);
    }
    context.preview.append(element("p", "archive-read-note", row.directoryId
      ? t("tools.archiveRead.virtualFolderHint")
      : row.canPreview ? t("tools.archiveRead.canPreviewHint")
        : t("tools.archiveRead.noPreviewHint")));
    appendFileAction(context);
  }
  function selectRow(context, row) {
    if (!ensureScope(context) || context.listing || context.extract) return;
    if (context.selected?.rowId !== row.rowId) {
      cancelPreview(context);
      context.selected = row;
      context.error = null;
      showSelection(context);
    }
    for (const option of context.list.children) option.setAttribute("aria-selected", String(option.dataset.rowId === row.rowId));
    const index = context.rows.indexOf(row);
    const option = context.list.children[index];
    if (option) {
      context.list.setAttribute("aria-activedescendant", option.id);
      option.scrollIntoView({ block: "nearest" });
    }
    context.list.focus({ preventScroll: true });
    renderState(context);
  }
  function protocolError(context) {
    invalidate(context, t("tools.archiveRead.protocolError"));
  }
  /** @param {import("./archive-read-wire.js").ArchiveListingWire} listing */
  function acceptListing(context, listing, expectedDirectory, expectedPage) {
    if (listing.sessionId !== context.sessionId || (expectedDirectory && listing.directoryId !== expectedDirectory)
      || listing.page !== expectedPage || listing.rows.length > 100) { protocolError(context); return; }
    context.listingData = listing;
    context.rows = listing.rows;
    context.selected = null;
    context.error = null;
    const catalog = listing.catalog;
    const omitted = catalog.entryCount - catalog.displayedEntryCount;
    context.summary.textContent = omitted > 0
      ? t("tools.archiveRead.summaryWithOmitted", {
        entries: formatNumber(catalog.entryCount),
        displayed: formatNumber(catalog.displayedEntryCount),
        omitted: formatNumber(omitted),
        problems: formatNumber(catalog.problemCount),
      })
      : t("tools.archiveRead.summary", {
        entries: formatNumber(catalog.entryCount),
        problems: formatNumber(catalog.problemCount),
      });
    context.partial.hidden = catalog.complete;
    context.partial.textContent = catalog.complete ? "" : t("tools.archiveRead.partialCatalog", {
      reason: catalog.stopReason?.message || t("tools.archiveRead.partialDefaultReason"),
    });
    context.breadcrumbs.replaceChildren();
    for (let index = 0; index < listing.breadcrumbs.length; index += 1) {
      const crumb = listing.breadcrumbs[index];
      const control = button(crumb.label, () => navigate(context, crumb.directoryId, 0), "btn ghost small");
      control.dataset.current = String(index + 1 === listing.breadcrumbs.length);
      if (control.dataset.current === "true") control.setAttribute("aria-current", "location");
      context.breadcrumbs.append(control);
    }
    context.list.replaceChildren();
    context.list.removeAttribute("aria-activedescendant");
    for (const [index, row] of listing.rows.entries()) {
      const option = element("div", "archive-read-row");
      option.id = `archive-read-${context.uiId}-${index}`;
      option.dataset.rowId = row.rowId;
      option.setAttribute("role", "option");
      option.setAttribute("aria-selected", "false");
      const position = listing.page * listing.pageSize + index + 1;
      const kindLabel = row.kind === "directory" ? t("tools.archiveRead.kind.folder")
        : row.kind === "problem" ? t("tools.archiveRead.kind.problem")
          : t("tools.archiveRead.kind.file");
      option.setAttribute("aria-label", row.duplicateName
        ? t("tools.archiveRead.rowDuplicateAria", { kind: kindLabel, name: row.displayName, position })
        : `${kindLabel} · ${row.displayName}`);
      option.setAttribute("aria-posinset", String(position));
      option.setAttribute("aria-setsize", String(listing.totalRows));
      const identity = element("div", "archive-read-identity");
      identity.append(element("span", "archive-read-kind", kindLabel));
      identity.append(element("span", "archive-read-name", row.displayName));
      if (row.duplicateName) identity.append(element("span", "archive-read-tag", t("tools.archiveRead.duplicateNameTag")));
      if (row.issues?.length) identity.append(element("span", "archive-read-tag archive-read-issue", t("tools.archiveRead.issuesTag", { count: row.issues.length })));
      option.append(identity, element("span", "archive-read-size", row.uncompressedBytes == null ? "" : fmtEntrySize(row.uncompressedBytes)));
      option.addEventListener("click", () => selectRow(context, row));
      option.addEventListener("dblclick", () => { selectRow(context, row); if (row.directoryId) navigate(context, row.directoryId, 0); });
      context.list.append(option);
    }
    if (!listing.rows.length) context.list.append(element("p", "archive-read-empty", t("tools.archiveRead.emptyFolder")));
    const pages = Math.max(1, Math.ceil(listing.totalRows / listing.pageSize));
    context.pageLabel.textContent = t("tools.archiveRead.pageStatus", {
      page: listing.page + 1,
      pages,
      rows: formatNumber(listing.totalRows),
    });
    showSelection(context);
  }
  /** @param {string} directoryId @param {number} page */
  async function navigate(context, directoryId, page) {
    if (!ensureScope(context) || context.opening || context.listing || context.extract) return;
    const sessionId = context.sessionId;
    if (typeof sessionId !== "string") return;
    cancelPreview(context);
    context.selected = null;
    showSelection(context);
    context.listing = true;
    const revision = ++context.navigationRevision;
    context.list.focus({ preventScroll: true });
    renderState(context);
    try {
      const listing = await invoke("list_archive_directory", { sessionId, directoryId, page });
      if (!ensureScope(context) || revision !== context.navigationRevision) return;
      acceptListing(context, listing, directoryId, page);
    } catch (error) {
      if (!ensureScope(context) || revision !== context.navigationRevision) return;
      if (terminalCodes.has(error?.code)) invalidate(context, errText(error));
      else context.error = errText(error);
    } finally {
      context.listing = false;
      renderState(context);
    }
  }
  async function previewSelection(context) {
    if (!ensureScope(context) || context.opening || context.listing || context.extract || context.read || !context.selected?.canPreview) return;
    const sessionId = context.sessionId;
    /** @type {ArchiveRow} */
    const row = context.selected;
    const { entryId } = row;
    if (typeof sessionId !== "string" || !entryId) return;
    const read = { requestId: crypto.randomUUID(), revision: ++context.previewRevision, entryId, cancelled: false };
    read.settled = new Promise(resolve => { read.resolve = resolve; });
    context.read = read;
    context.error = null;
    context.list.focus({ preventScroll: true });
    renderState(context);
    try {
      const response = await invoke("preview_archive_entry", { requestId: read.requestId, sessionId, entryId });
      if (!ensureScope(context) || read.cancelled || read.revision !== context.previewRevision || context.selected?.rowId !== row.rowId) return;
      if (response.requestId !== read.requestId || response.sessionId !== context.sessionId || response.entryId !== read.entryId) { protocolError(context); return; }
      const preview = response.preview;
      context.preview.replaceChildren(element("h3", "archive-read-preview-title", row.displayName));
      context.preview.append(element("p", "archive-read-note", `${fmtEntrySize(preview.bytes)} · ${context.tar ? t("tools.archiveRead.previewVerifiedTar") : t("tools.archiveRead.previewVerifiedFull")}${preview.content.kind === "image" ? ` · ${t("tools.archiveRead.previewImagePixels", { width: preview.content.width, height: preview.content.height })}` : ""}`));
      if (!renderPassivePreviewContent(context.preview, preview.content, { name: row.displayName })) {
        const reason = preview.content.kind === "unsupported" ? preview.content.reason : null;
        context.preview.append(element("p", "archive-read-note", reason || t("tools.archiveRead.noPreviewAvailable")));
      }
      if (preview.limitations?.length) context.preview.append(element("p", "archive-read-note", preview.limitations.join(" ")));
      appendFileAction(context);
    } catch (error) {
      if (!ensureScope(context) || read.cancelled || read.revision !== context.previewRevision) return;
      if (terminalCodes.has(error?.code)) invalidate(context, errText(error));
      else context.error = errText(error);
    } finally {
      if (context.read === read) context.read = null;
      read.resolve();
      renderState(context);
    }
  }
  function open(side, { extractAll = false } = {}) {
    if (blocked()) return;
    const entries = selectedEntries(side);
    if (entries.length !== 1 || !entries[0].is_file || entries[0].is_symlink || !isEntryNameSafe(entries[0])) {
      showDock(`<span class="pill none">${escapeHtml(t("tools.archiveRead.invalidPill"))}</span>${escapeHtml(t("tools.archiveRead.invalidBody"))}`, { closable: true });
      return;
    }
    if (current) close(current);
    const pane = panes[side];
    const initialTarget = extractAll ? captureTarget(side) : undefined;
    const tar = /\.(?:tar(?:\.gz)?|tgz)$/i.test(entries[0].name);
    const context = { side, tar, name: entries[0].name, scope: Object.fromEntries(scopeKeys.map(key => [key, pane[key]])), tabId: pane.tabs?.active?.id,
      uiId: ++dialogSequence, openRequestId: crypto.randomUUID(), sessionId: null, canExtract: false, canExtractFile: false, opening: true, listing: false, closed: false, stale: false,
      rows: [], selected: null, read: null, previewRevision: 0, navigationRevision: 0 };
    current = context;
    context.modalToken = showOwnedModal("archive-read", token => {
      context.modalToken = token;
      $("#modal .modal").classList.add("archive-read-modal");
      const initialFormat = tar ? (/\.tar$/i.test(context.name) ? "TAR" : "TAR.GZ") : "ZIP";
      $("#modal-title").textContent = t("tools.archiveRead.modalTitle", { format: initialFormat, name: context.name });
      const body = $("#modal-body");
      body.replaceChildren();
      context.body = body;
      context.keyHandler = event => {
        if (event.key === "F3" && !event.defaultPrevented) { event.preventDefault(); void previewSelection(context); }
      };
      body.addEventListener("keydown", context.keyHandler);
      context.summary = element("p", "archive-read-summary", t("tools.archiveRead.readOnlyTitle"));
      context.origin = element("p", "archive-read-note"); context.origin.hidden = true;
      context.partial = element("p", "archive-read-partial"); context.partial.hidden = true; context.partial.setAttribute("role", "status");
      context.breadcrumbs = element("nav", "archive-read-breadcrumbs"); context.breadcrumbs.setAttribute("aria-label", t("tools.archiveRead.breadcrumbsAria"));
      const layout = element("div", "archive-read-layout");
      const browser = element("section", "archive-read-browser"); browser.setAttribute("aria-label", t("tools.archiveRead.browserAria"));
      context.list = element("div", "archive-read-list"); context.list.tabIndex = 0; context.list.setAttribute("role", "listbox"); context.list.setAttribute("aria-label", t("tools.archiveRead.entriesAria"));
      context.list.addEventListener("keydown", event => {
        if (event.key === "F3") { event.preventDefault(); void previewSelection(context); return; }
        if (event.key === "Enter") { event.preventDefault(); if (context.selected?.directoryId) void navigate(context, context.selected.directoryId, 0); return; }
        if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key) || !context.rows.length) return;
        event.preventDefault();
        const index = context.rows.indexOf(context.selected);
        const next = event.key === "Home" ? 0 : event.key === "End" ? context.rows.length - 1 : event.key === "ArrowDown" ? Math.min(context.rows.length - 1, index + 1) : Math.max(0, index - 1);
        selectRow(context, context.rows[next]);
      });
      const paging = element("div", "archive-read-pages");
      context.previous = button(t("tools.common.previous"), () => navigate(context, context.listingData.directoryId, context.listingData.page - 1));
      context.next = button(t("tools.common.next"), () => navigate(context, context.listingData.directoryId, context.listingData.page + 1));
      context.pageLabel = element("span", "archive-read-page-label"); context.pageLabel.setAttribute("aria-live", "polite");
      paging.append(context.previous, context.pageLabel, context.next);
      browser.append(context.list, paging);
      context.preview = element("section", "archive-read-preview"); context.preview.setAttribute("aria-label", t("tools.archiveRead.previewAria"));
      layout.append(browser, context.preview);
      context.status = element("p", "archive-read-status"); context.status.setAttribute("role", "status");
      context.folderExtractButton = extractSelectionReady ? button(t("tools.archiveRead.extractFolder"), () => prepareSelection(context, "subtree")) : null;
      if (context.folderExtractButton) { context.folderExtractButton.classList.add("archive-read-extract-action"); context.folderExtractButton.hidden = true; body.append(context.origin, context.summary, context.partial, context.breadcrumbs, context.folderExtractButton, layout, context.status); }
      else body.append(context.origin, context.summary, context.partial, context.breadcrumbs, layout, context.status);
      const buttons = $("#modal .modal-buttons"); buttons.replaceChildren();
      context.closeButton = button(t("tools.common.close"), () => close(context));
      context.previewButton = button(t("tools.archiveRead.previewButton"), () => previewSelection(context), "btn primary");
      buttons.append(context.closeButton, context.previewButton);
      if (extractSelectionReady) { context.wholeExtractButton = button(t("tools.archiveRead.extractWhole"), () => prepareSelection(context, "all")); buttons.append(context.wholeExtractButton); }
      showSelection(context);
      renderState(context);
      context.scopeTimer = setInterval(() => {
        if (!ensureScope(context)) return;
        const work = context.extract;
        if (work && !work.invalid && !work.targetMatches()) {
          work.invalid = true;
          discardExtract(work.requestId);
          context.error = t("tools.archiveRead.targetPaneChangedPreparing");
          renderState(context);
        }
      }, 250);
      void (async () => {
        try {
          const request = /** @satisfies {import("./archive-read-wire.js").ArchiveOpenRequest} */ ({
            endpoint: paneEndpoint(context.scope), path: joinPath(context.scope.path, context.name, context.scope.provider),
          });
          const response = await invoke("open_archive_read", { requestId: context.openRequestId, request });
          if (!ensureScope(context)) { if (response.sessionId) closeBackend(context, response.sessionId); return; }
          const format = response.listing.catalog?.format;
          if (response.requestId !== context.openRequestId || response.listing.sessionId !== response.sessionId || !formatLabels.has(format)) { if (response.sessionId) closeBackend(context, response.sessionId); protocolError(context); return; }
          context.sessionId = response.sessionId;
          context.tar = format !== "zip";
          $("#modal-title").textContent = t("tools.archiveRead.modalTitle", { format: formatLabels.get(format), name: context.name });
          context.canExtract = response.canExtract === true;
          context.canExtractFile = response.canExtractFile === true || context.canExtract;
          context.origin.hidden = !response.origin;
          context.origin.textContent = response.origin
            ? (context.canExtractFile
              ? t("tools.archiveRead.snapshotOriginExtractable", { origin: response.origin })
              : t("tools.archiveRead.snapshotOriginReadOnly", { origin: response.origin }))
            : "";
          acceptListing(context, response.listing, null, 0);
          if (extractAll && !context.canExtract) {
            context.error = t("tools.archiveRead.cannotExtractWhole");
          }
        } catch (error) {
          if (ensureScope(context)) context.error = errText(error);
        } finally {
          context.opening = false;
          renderState(context);
        }
        if (extractAll) await prepareSelection(context, "all", initialTarget);
      })();
      return { focusTarget: context.closeButton, onEscape: () => close(context) };
    });
  }
  return { open };
}

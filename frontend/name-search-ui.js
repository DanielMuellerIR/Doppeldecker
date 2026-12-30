// Ein Suchergebnis bleibt an seinen Ausgangsort gebunden, auch wenn die Pane
// inzwischen einen Trefferordner zeigt. Jede Aktion prüft den beobachteten Eintrag frisch.
import { listen } from "./tauri-api.js";
import { cancelNameSearch, startNameSearch, verifyNameSearchHits } from "./name-search-api.js";
import { cancelOwnedModal, showOwnedModal } from "./modal.js";
import { formatEntryDate, formatNumber, t } from "./i18n.js";
import { $, escapeHtml, errText, fmtTransferBytes } from "./ui-utils.js";

const PAGE_SIZE = 100;
const KINDS = ["any", "file", "folder", "link", "other"];

function statusLabel(status) {
  switch (status) {
    case "running": return t("tools.nameSearch.status.running");
    case "complete": return t("tools.nameSearch.status.complete");
    case "partial": return t("tools.nameSearch.status.partial");
    case "limited": return t("tools.nameSearch.status.limited");
    case "cancelled": return t("tools.nameSearch.status.cancelled");
    case "cancelling": return t("tools.nameSearch.status.cancelling");
    default: return t("tools.nameSearch.status.ready");
  }
}

function kindLabel(kind) {
  switch (kind) {
    case "file": return t("tools.nameSearch.kind.file");
    case "folder": return t("tools.nameSearch.kind.folder");
    case "link": return t("tools.nameSearch.kind.link");
    case "other": return t("tools.nameSearch.kind.other");
    default: return t("tools.nameSearch.kind.any");
  }
}

function searchOptions(form) {
  const values = new FormData(form);
  const query = values.get("query");
  const kind = values.get("kind");
  const content = values.get("content");
  const options = {
    query,
    caseSensitive: values.has("caseSensitive"),
    includeHidden: values.has("includeHidden"),
    ...(values.has("wildcard") ? { wildcard: true } : {}),
    ...(kind !== "any" ? { kind } : {}),
    ...(content.trim() ? { content } : {}),
  };
  for (const name of ["minBytes", "maxBytes"]) {
    if (!values.get(name)) continue;
    const value = Number(values.get(name));
    if (!Number.isSafeInteger(value) || value < 0) throw new Error(t("tools.nameSearch.invalidSize"));
    options[name] = value;
  }
  for (const name of ["modifiedFrom", "modifiedBefore"]) {
    if (!values.get(name)) continue;
    const date = new Date(`${values.get(name)}T00:00:00`);
    if (name === "modifiedBefore") date.setDate(date.getDate() + 1);
    if (!Number.isFinite(date.getTime())) throw new Error(t("tools.nameSearch.invalidDate"));
    options[name] = date.getTime() / 1000;
  }
  if (!query.trim() && Object.keys(options).every(key => ["query", "caseSensitive", "includeHidden", "wildcard"].includes(key))) {
    throw new Error(t("tools.nameSearch.criterionRequired"));
  }
  return options;
}

function readForm(form) {
  return [...form.elements].filter(element => element.name).map(element =>
    [element.name, element.type === "checkbox" ? element.checked : element.value]);
}

function restoreForm(form, values) {
  for (const [name, value] of values) {
    const element = form.elements.namedItem(name);
    if (element.type === "checkbox") element.checked = value;
    else element.value = value;
  }
}

function sameBinding(pane, search) {
  return pane && pane.provider === search.provider && pane.profileId === search.profileId
    && pane.profileRevision === search.profileRevision && pane.sessionGeneration === search.sessionGeneration;
}

export function createNameSearchUi({ panes, endpoint, revealHit, activate, captureCopyTarget, copyHits, inspect, showError }) {
  let current = null;
  let sequence = Date.now() * 1000;
  const resultsBySide = new Map();
  const startingByToken = new Map();
  const latestStartBySide = new Map();
  const resultButtons = new Map();
  const listenerRegistrations = new Map();

  function ensureListener(name, failed = false) {
    if (!listenerRegistrations.has(name)) {
      // Ein Fehler gibt nur diese Registrierung zum Wiederholen frei.
      const registration = Promise.resolve().then(() => listen(name, event => receive(event.payload, failed)))
        .catch(error => {
          listenerRegistrations.delete(name);
          throw error;
        });
      listenerRegistrations.set(name, registration);
    }
    return listenerRegistrations.get(name);
  }

  function publish(context) {
    resultsBySide.set(context.side, context);
    renderShortcut(context.side);
  }

  function renderShortcut(side) {
    const context = resultsBySide.get(side);
    let button = resultButtons.get(side);
    if (!button && context) {
      const panel = panes[side]?.el?.querySelector(".pane-content");
      if (!panel) return;
      button = document.createElement("button");
      button.type = "button";
      button.className = "btn ghost small name-search-resume";
      button.addEventListener("click", () => {
        const saved = resultsBySide.get(side);
        if (saved && !current) display(saved);
      });
      panel.before(button);
      resultButtons.set(side, button);
    }
    if (!button) return;
    button.hidden = !context;
    if (!context) return;
    button.textContent = t("tools.nameSearch.resume", { count: formatNumber(context.hits.length) });
    button.title = context.root;
  }

  function cancel(context) {
    if (!context.running && !context.startingToken || context.cancelling) return;
    context.cancelling = true;
    const clientToken = context.startingToken ?? context.clientToken;
    renderStatus(context);
    void cancelNameSearch(clientToken).catch(error => {
      if ((context.startingToken ?? context.clientToken) !== clientToken) return;
      context.error = t("tools.nameSearch.cancelFailed", { error: errText(error) });
      renderStatus(context);
    });
  }

  function hide(context, stop = false) {
    if (current !== context) return;
    if (stop) cancel(context);
    if (context.verificationToken) void cancelNameSearch(context.verificationToken).catch(() => {});
    context.formValues = readForm(context.form);
    context.detailsOpen = context.filters.open;
    context.scrollTop = context.resultsElement.scrollTop;
    context.displayEvents.abort();
    cancelOwnedModal(context.modalToken);
    current = null;
  }

  function renderStatus(context) {
    if (current !== context || !context.statusElement?.isConnected) return;
    const number = value => formatNumber(Number(value || 0));
    const stats = context.stats;
    const status = context.cancelling && (context.running || context.startingToken) ? "cancelling" : context.startingToken ? "running" : context.status || "ready";
    context.statusElement.textContent = t("tools.nameSearch.statusLine", {
      status: statusLabel(status),
      hits: number(stats.hits),
      entries: number(stats.entries),
      directories: number(stats.directories),
      skipped: number(stats.skipped),
      issues: number(stats.issues),
    });
    context.noteElement.textContent = [context.error, context.limit].filter(Boolean).join(" · ");
    context.startButton.disabled = Boolean(context.startingToken) || context.running || context.actionPending || !sameBinding(panes[context.side], context);
    context.stopButton.disabled = (!context.running && !context.startingToken) || context.cancelling;
    for (const control of context.form.elements) {
      if (control.name) control.disabled = context.running || Boolean(context.startingToken);
    }
    context.minimizeButton.hidden = !context.clientToken;
    const modal = context.statusElement.closest(".modal");
    if (!modal.contains(document.activeElement) || document.activeElement.matches?.(":disabled")) {
      ((context.running || context.startingToken) && !context.cancelling ? context.stopButton : context.closeButton)?.focus({ preventScroll: true });
    }
    context.issuesSummary.textContent = t("tools.nameSearch.issuesSummary", {
      shown: context.issues.length,
      total: number(stats.issues),
    });
  }

  function kindOf(hit) {
    return hit.observation?.kind ?? (hit.is_symlink ? "link" : hit.is_dir ? "folder" : "file");
  }

  function copyable(hit) {
    const kind = kindOf(hit);
    return kind === "file" || kind === "folder";
  }

  function renderSelection(context) {
    if (current !== context || !context.selectionBar?.isConnected) return;
    const selected = context.selection;
    const hasHits = context.hits.length > 0;
    context.selectionBar.hidden = !hasHits;
    const copyableCount = [...selected].filter(copyable).length;
    const omitted = selected.size - copyableCount;
    const countLabel = t("tools.nameSearch.selectedCount", { count: formatNumber(selected.size) });
    context.selectionLabel.textContent = omitted
      ? `${countLabel} · ${t("tools.nameSearch.copyOmitted", { count: formatNumber(omitted) })}`
      : countLabel;
    const allSelected = hasHits && selected.size === context.hits.length;
    context.selectAll.textContent = (allSelected ? t("tools.nameSearch.clearSelection") : t("tools.nameSearch.selectAll"));
    context.inspectButton.disabled = selected.size !== 1 || context.actionPending;
    context.copyButton.disabled = copyableCount === 0 || context.actionPending;
    if (context.selectionBar.contains(document.activeElement) && document.activeElement.matches(":disabled")) {
      context.selectAll.focus({ preventScroll: true });
    }
  }

  async function actOnHits(context, hits, action) {
    if (current !== context || context.actionPending || context.startingToken || !hits.length) return;
    const modalToken = context.modalToken;
    let handedOff = false;
    const pane = panes[context.side];
    const otherSide = context.side === "left" ? "right" : "left";
    const targetPane = panes[otherSide];
    const targetGeneration = targetPane?.sessionGeneration;
    const targetRevision = targetPane?.navigationRevision;
    const sourceIsCurrent = () => sameBinding(panes[context.side], context)
      && (action !== "copy" || (targetPane?.sessionGeneration === targetGeneration
        && targetPane?.navigationRevision === targetRevision));
    const target = action === "copy" ? captureCopyTarget(otherSide) : null;
    const revision = pane.navigationRevision;
    if (!sourceIsCurrent() || pane.navigationPending
      || (action === "copy" && (!target?.path || targetPane.navigationPending))) {
      context.error = t("tools.nameSearch.sourceChangedClick");
      renderStatus(context);
      return;
    }
    const selected = action === "copy" ? hits.filter(copyable) : hits;
    if (!selected.length) {
      context.error = t("tools.nameSearch.copyTypes");
      renderStatus(context);
      return;
    }
    context.error = null;
    context.actionPending = true;
    context.verificationToken = ++sequence;
    renderStatus(context);
    renderSelection(context);
    try {
      await verifyNameSearchHits({
        clientToken: context.verificationToken,
        endpoint: context.endpoint,
        sessionGeneration: context.sessionGeneration,
        hits: selected.map(({ parent, name, observation }) => ({ parent, name, observation })),
      });
      context.verificationToken = null;
      if (current !== context || context.modalToken !== modalToken) return;
      if (!sourceIsCurrent() || pane.navigationRevision !== revision || pane.navigationPending) {
        throw new Error(t("tools.nameSearch.sourceChangedClick"));
      }
      hide(context);
      handedOff = true;
      if (action === "copy") {
        const { provider, profileId, profileRevision, root } = context.endpoint;
        await copyHits({ provider, profileId: profileId ?? null, profileRevision, path: root }, target, selected, sourceIsCurrent);
      } else {
        const [hit] = selected;
        activate(context.side);
        const found = await revealHit(context.side, hit.parent, hit.name, Boolean(hit.is_hidden));
        if (found && action === "inspect") inspect(context.side);
      }
    } catch (error) {
      if (handedOff) showError?.(t("tools.nameSearch.modalTitle"), error);
      else if (current === context && context.modalToken === modalToken) context.error = errText(error);
    } finally {
      context.verificationToken = null;
      context.actionPending = false;
      renderStatus(context);
      renderSelection(context);
    }
  }

  function resultRow(context, hit) {
    const item = document.createElement("li");
    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    checkbox.checked = context.selection.has(hit);
    checkbox.setAttribute("aria-label", t("tools.nameSearch.selectHit", { path: hit.relative_path }));
    checkbox.addEventListener("change", () => {
      if (checkbox.checked) context.selection.add(hit);
      else context.selection.delete(hit);
      renderSelection(context);
    });
    const button = document.createElement("button");
    button.type = "button";
    button.className = "name-search-hit";
    button.textContent = `${kindLabel(kindOf(hit))} · ${hit.relative_path}`;
    button.title = t("tools.nameSearch.hitTitle", { name: hit.name });
    button.addEventListener("click", () => void actOnHits(context, [hit], "reveal"));
    const facts = document.createElement("span");
    facts.className = "name-search-facts";
    const { size, mtime } = hit.observation ?? {};
    facts.textContent = [size == null ? "" : fmtTransferBytes(Number(size)), formatEntryDate(mtime)].filter(Boolean).join(" · ");
    item.append(checkbox, button, facts);
    return item;
  }

  function renderResults(context) {
    if (current !== context || !context.resultsElement?.isConnected) return;
    const start = context.page * PAGE_SIZE;
    const list = context.resultsElement;
    const scrollTop = context.scrollTop;
    if (context.renderedPage !== context.page) {
      list.replaceChildren();
      context.scrollTop = 0;
      context.renderedPage = context.page;
    }
    for (const hit of context.hits.slice(start + list.children.length, start + PAGE_SIZE)) {
      list.appendChild(resultRow(context, hit));
    }
    if (scrollTop) queueMicrotask(() => { list.scrollTop = scrollTop; });
    const total = context.hits.length;
    context.pageLabel.textContent = total
      ? t("tools.nameSearch.pageRange", { start: start + 1, end: Math.min(start + PAGE_SIZE, total), total: formatNumber(total) })
      : t("tools.nameSearch.noHits");
    context.previousButton.disabled = context.page === 0;
    context.nextButton.disabled = start + PAGE_SIZE >= total;
    context.issuesElement.textContent = context.issues.map(issue => `${issue.path}: ${issue.message}`).join("\n");
    context.issuesDetails.hidden = !context.issues.length;
    renderSelection(context);
  }

  function receive(payload, failed = false) {
    const starting = startingByToken.get(payload.client_token);
    if (starting) {
      starting.push([payload, failed]);
      return;
    }
    const context = resultsBySide.get(payload.side);
    if (!context || payload.client_token !== context.clientToken
      || (context.runId != null && payload.run_id !== context.runId)) return;
    context.runId = payload.run_id;
    if (failed) {
      context.running = false;
      context.status = "partial";
      context.error = errText(payload.result);
    } else {
      const update = payload.result;
      context.hits.push(...update.hits);
      context.issues.push(...update.issues);
      context.stats = update.stats;
      context.status = update.status;
      context.limit = update.limit;
      context.running = update.status === "running";
    }
    renderShortcut(context.side);
    renderStatus(context);
    if (failed || payload.result.hits.length || payload.result.issues.length) renderResults(context);
  }

  async function start(context) {
    const pane = panes[context.side];
    if (current !== context || context.startingToken || context.running || context.actionPending || !sameBinding(pane, context)) return;
    let options;
    try {
      options = searchOptions(context.form);
    } catch (error) {
      context.error = errText(error);
      renderStatus(context);
      return;
    }
    const navigationRevision = pane.navigationRevision;
    const clientToken = ++sequence;
    const earlyEvents = [];
    context.startingToken = clientToken;
    context.cancelling = false;
    context.error = null;
    startingByToken.set(clientToken, earlyEvents);
    latestStartBySide.set(context.side, clientToken);
    renderStatus(context);
    try {
      await Promise.all([
        ensureListener("name-search-update"),
        ensureListener("name-search-error", true),
      ]);
      if (context.cancelling || !sameBinding(pane, context) || pane.navigationRevision !== navigationRevision) {
        if (context.hits.length === 0) context.status = "cancelled";
        return;
      }
      const started = await startNameSearch({
        side: context.side, endpoint: context.endpoint, sessionGeneration: context.sessionGeneration,
        clientToken, options,
      });
      if (context.cancelling || latestStartBySide.get(context.side) !== clientToken) {
        void cancelNameSearch(clientToken).catch(() => {});
        return;
      }
      // Erst die Startzusage ersetzt frühere Treffer und ihre Auswahl.
      context.clientToken = clientToken;
      context.runId = started.run_id;
      context.running = true;
      context.status = "running";
      context.hits = [];
      context.issues = [];
      context.selection.clear();
      context.stats = {};
      context.page = 0;
      context.scrollTop = 0;
      context.renderedPage = null;
      context.limit = null;
      context.startingToken = null;
      publish(context);
      startingByToken.delete(clientToken);
      for (const [payload, failed] of earlyEvents) receive(payload, failed);
      renderResults(context);
    } catch (error) {
      context.error = errText(error);
    } finally {
      startingByToken.delete(clientToken);
      context.startingToken = null;
      renderStatus(context);
    }
  }

  function display(context) {
    context.modalToken = showOwnedModal("name-search", token => {
      context.modalToken = token;
      current = context;
      $("#modal .modal").classList.add("name-search-modal");
      $("#modal-title").textContent = t("tools.nameSearch.modalTitle");
      const body = $("#modal-body");
      const cancelNote = context.provider === "sftp"
        ? t("tools.nameSearch.helpSftpCancel")
        : t("tools.nameSearch.helpDefaultCancel");
      body.innerHTML = `<p class="name-search-root">${escapeHtml(t("tools.nameSearch.fromRoot"))} <code>${escapeHtml(context.root)}</code></p>
        <form class="name-search-form">
          <label class="modal-input-label" for="name-search-query">${escapeHtml(t("tools.nameSearch.queryLabel"))}</label>
          <input id="name-search-query" name="query" class="modal-input" type="search" maxlength="1024" autocomplete="off" spellcheck="false" placeholder="${escapeHtml(t("tools.nameSearch.queryPlaceholder"))}">
          <div class="name-search-options">
            <label><input type="checkbox" name="wildcard"> ${escapeHtml(t("tools.nameSearch.wildcard"))}</label>
            <label><input type="checkbox" name="caseSensitive" data-search-case> ${escapeHtml(t("tools.nameSearch.caseSensitive"))}</label>
            <label><input type="checkbox" name="includeHidden" data-search-hidden> ${escapeHtml(t("tools.nameSearch.includeHidden"))}</label>
          </div>
          <details class="name-search-filters">
            <summary>${escapeHtml(t("tools.nameSearch.advanced"))}</summary>
            <div class="name-search-filter-grid">
              <label>${escapeHtml(t("tools.nameSearch.type"))}<select class="modal-input" name="kind" aria-label="${escapeHtml(t("tools.nameSearch.type"))}">${KINDS.map(kind =>
                `<option value="${kind}">${escapeHtml(kindLabel(kind))}</option>`).join("")}</select></label>
              <label>${escapeHtml(t("tools.nameSearch.content"))}<input class="modal-input" name="content" type="search" maxlength="1024" autocomplete="off"></label>
              <label>${escapeHtml(t("tools.nameSearch.minBytes"))}<input class="modal-input" name="minBytes" type="number" step="1" min="0"></label>
              <label>${escapeHtml(t("tools.nameSearch.maxBytes"))}<input class="modal-input" name="maxBytes" type="number" step="1" min="0"></label>
              <label>${escapeHtml(t("tools.nameSearch.modifiedFrom"))}<input class="modal-input" name="modifiedFrom" type="date"></label>
              <label>${escapeHtml(t("tools.nameSearch.modifiedThrough"))}<input class="modal-input" name="modifiedBefore" type="date"></label>
            </div>
            <p class="name-search-help">${escapeHtml(t("tools.nameSearch.contentHelp"))}</p>
          </details>
          <details class="name-search-help">
            <summary>${escapeHtml(t("tools.nameSearch.scopeAndLimits"))}</summary>
            <p>${escapeHtml(t("tools.nameSearch.helpBase"))} ${escapeHtml(cancelNote)}</p>
            <p>${escapeHtml(t("tools.nameSearch.helpLimits", { hits: formatNumber(5000), entries: formatNumber(250000), dirs: formatNumber(25000) }))}</p>
          </details>
          <div class="name-search-actions">
            <button class="btn primary" type="submit" data-search-start>${escapeHtml(t("tools.nameSearch.startAction"))}</button>
            <button class="btn ghost" type="button" data-search-stop disabled>${escapeHtml(t("tools.nameSearch.stopAction"))}</button>
          </div>
        </form>
        <p class="name-search-status" role="status" aria-live="polite"></p><p class="name-search-note" role="alert"></p>
        <div class="name-search-actions name-search-selection" hidden>
          <span data-search-selected aria-live="polite"></span>
          <button class="btn ghost small" type="button" data-search-all></button>
          <button class="btn ghost small" type="button" data-search-inspect>${escapeHtml(t("tools.nameSearch.inspect"))}</button>
          <button class="btn ghost small" type="button" data-search-copy>${escapeHtml(t("tools.nameSearch.copy"))}</button>
        </div>
        <ul class="name-search-results" aria-label="${escapeHtml(t("tools.nameSearch.resultsAria"))}"></ul>
        <div class="name-search-pages"><button class="btn ghost" type="button" data-search-previous>${escapeHtml(t("tools.common.previous"))}</button>
          <span data-search-page></span><button class="btn ghost" type="button" data-search-next>${escapeHtml(t("tools.common.next"))}</button></div>
        <details class="name-search-issues" hidden><summary></summary><pre tabindex="0"></pre></details>`;
      context.form = $("form", body);
      context.filters = $(".name-search-filters", body);
      restoreForm(context.form, context.formValues);
      const wildcard = context.form.elements.namedItem("wildcard");
      const queryLabel = $("label[for='name-search-query']", body);
      const updateQueryLabel = () => {
        queryLabel.textContent = wildcard.checked
          ? t("tools.nameSearch.queryPatternLabel")
          : t("tools.nameSearch.queryLabel");
      };
      wildcard.addEventListener("change", updateQueryLabel);
      updateQueryLabel();
      context.filters.open = context.detailsOpen;
      context.startButton = $("[data-search-start]", body);
      context.stopButton = $("[data-search-stop]", body);
      context.statusElement = $(".name-search-status", body);
      context.noteElement = $(".name-search-note", body);
      context.resultsElement = $(".name-search-results", body);
      context.renderedPage = null;
      context.selectionBar = $(".name-search-selection", body);
      context.selectionLabel = $("[data-search-selected]", body);
      context.selectAll = $("[data-search-all]", body);
      context.inspectButton = $("[data-search-inspect]", body);
      context.copyButton = $("[data-search-copy]", body);
      context.pageLabel = $("[data-search-page]", body);
      context.previousButton = $("[data-search-previous]", body);
      context.nextButton = $("[data-search-next]", body);
      context.issuesDetails = $(".name-search-issues", body);
      context.issuesSummary = $("summary", context.issuesDetails);
      context.issuesElement = $("pre", context.issuesDetails);
      context.form.addEventListener("submit", event => { event.preventDefault(); void start(context); });
      context.stopButton.addEventListener("click", () => cancel(context));
      context.selectAll.addEventListener("click", () => {
        context.selection = new Set(context.selection.size === context.hits.length ? [] : context.hits);
        [...context.resultsElement.children].forEach((item, index) => {
          $("input", item).checked = context.selection.has(context.hits[context.page * PAGE_SIZE + index]);
        });
        renderSelection(context);
      });
      context.inspectButton.addEventListener("click", () => void actOnHits(context, [...context.selection], "inspect"));
      context.copyButton.addEventListener("click", () => void actOnHits(context, [...context.selection], "copy"));
      body.addEventListener("keydown", event => {
        if (event.key !== "F5" || !context.selection.size) return;
        event.preventDefault();
        void actOnHits(context, [...context.selection], "copy");
      }, { signal: (context.displayEvents = new AbortController()).signal });
      for (const [button, delta] of [[context.previousButton, -1], [context.nextButton, 1]]) {
        button.addEventListener("click", () => {
          context.page += delta;
          renderResults(context);
          context.resultsElement.scrollTop = 0;
        });
      }
      const closeButton = document.createElement("button");
      closeButton.type = "button";
      closeButton.className = "btn ghost";
      closeButton.textContent = t("tools.common.close");
      context.closeButton = closeButton;
      closeButton.addEventListener("click", () => hide(context, true));
      const minimizeButton = document.createElement("button");
      minimizeButton.type = "button";
      minimizeButton.className = "btn ghost";
      minimizeButton.textContent = t("tools.nameSearch.returnToFiles");
      context.minimizeButton = minimizeButton;
      minimizeButton.addEventListener("click", () => hide(context));
      $("#modal .modal-buttons").replaceChildren(minimizeButton, closeButton);
      renderStatus(context);
      renderResults(context);
      return { focusTarget: context.running ? context.stopButton : context.form.elements.namedItem("query"),
        onEscape: () => hide(context, true) };
    });
  }

  function open(side) {
    const pane = panes[side];
    if (!pane?.path || pane.navigationPending || current) return;
    const existing = resultsBySide.get(side);
    if (existing?.running) {
      display(existing);
      return;
    }
    activate(side);
    display({
      side, provider: pane.provider, profileId: pane.profileId, profileRevision: pane.profileRevision,
      sessionGeneration: pane.sessionGeneration, root: pane.path, endpoint: endpoint(pane),
      clientToken: null, runId: null, running: false, cancelling: false, actionPending: false,
      hits: [], issues: [], selection: new Set(), stats: {}, page: 0, status: null,
      detailsOpen: false, formValues: [],
    });
  }

  return { open };
}

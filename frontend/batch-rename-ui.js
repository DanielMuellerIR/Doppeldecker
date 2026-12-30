// @ts-check
// Der Dialog bearbeitet nur Regeln und zeigt Backendzeilen. Ausführbare Namen,
// Identitäten und die einmalige Freigabe bleiben im fenstergebundenen Backendplan.
import { invoke, listen } from "./tauri-api.js";
import { hideModal, showOwnedModal } from "./modal.js";
import { t } from "./i18n.js";
import { $, errText, escapeHtml, isEntryNameSafe } from "./ui-utils.js";

/** @typedef {import("./batch-rename-wire.js").BatchRenameRequestWire} BatchRenameRequest */
/** @typedef {import("./batch-rename-wire.js").BatchRenameReportWire} BatchRenameReport */
/** @typedef {import("./batch-rename-wire.js").BatchRenameProgressWire} BatchRenameProgress */
/** @typedef {{name: string, safely_decoded?: boolean}} BatchEntry */
/** @typedef {import("./pane-endpoint.js").PaneEndpointLocation & {
 *   entries: BatchEntry[], sessionGeneration?: number, navigationRevision: number,
 *   profileId?: string | null, profileRevision?: number | null,
 *   tabs?: {active?: {id: string}}
 * }} BatchPane */
/** @typedef {{running: boolean, planId: string | null, progress: (payload: BatchRenameProgress) => void}} BatchSession */

/** @param {string} status */
function statusLabel(status) {
  switch (status) {
    case "ready": return t("tools.batchRename.status.ready");
    case "unchanged": return t("tools.batchRename.status.unchanged");
    case "blocked": return t("tools.batchRename.status.blocked");
    case "renamed": return t("tools.batchRename.status.renamed");
    case "partially_renamed": return t("tools.batchRename.status.partiallyRenamed");
    case "failed_unchanged": return t("tools.batchRename.status.failedUnchanged");
    case "outcome_unclear": return t("tools.batchRename.status.outcomeUnclear");
    case "cancelled": return t("tools.batchRename.status.cancelled");
    default: return status;
  }
}

/**
 * @param {{
 *   panes: Record<"left" | "right", BatchPane>,
 *   selectedEntries: (side: "left" | "right") => BatchEntry[],
 *   endpointFor: (pane: import("./pane-endpoint.js").PaneEndpointLocation) => BatchRenameRequest["endpoint"],
 *   showDock: (html: string, options: {closable: boolean}) => void,
 *   refreshPanes: (options: {affectedEndpoints: Array<BatchRenameRequest["endpoint"] & {path: string}>}) => unknown,
 * }} dependencies
 */
export function createBatchRenameUi({ panes, selectedEntries, endpointFor, showDock, refreshPanes }) {
  /** @type {BatchSession | null} */
  let session = null;
  void listen("batch-rename-progress", ({ payload }) => {
    if (session?.running && session.planId === payload.planId) session.progress(payload);
  }).catch(() => {});

  /** @param {"left" | "right"} side */
  function selectedInPaneOrder(side) {
    const selected = new Set(selectedEntries(side));
    return panes[side].entries.filter(entry => selected.has(entry));
  }
  /** @param {"left" | "right"} side */
  function open(side) {
    const pane = panes[side];
    const selected = selectedInPaneOrder(side);
    const names = selected.filter(isEntryNameSafe).map(entry => entry.name);
    const omitted = selected.length - names.length;
    if (!names.length) {
      showDock(`<span class="pill none">${escapeHtml(t("tools.batchRename.title"))}</span>${escapeHtml(t("tools.batchRename.noSafeNames"))}`, { closable: true });
      return;
    }
    const endpoint = endpointFor(pane);
    const scopeKeys = /** @type {const} */ (["provider", "profileId", "profileRevision", "sessionGeneration", "path", "navigationRevision"]);
    const scope = Object.fromEntries(scopeKeys.map(key => [key, pane[key]]));
    const tabId = pane.tabs?.active?.id;
    const scopeMatches = () => {
      const current = panes[side]; const selection = selectedInPaneOrder(side);
      const currentNames = selection.filter(isEntryNameSafe).map(entry => entry.name);
      return current && current.tabs?.active?.id === tabId && scopeKeys.every(key => current[key] === scope[key])
        && selection.length === selected.length && currentNames.length === names.length && currentNames.every((name, index) => name === names[index]);
    };
    showOwnedModal("batch-rename", /** @param {symbol} token */ (token) => {
      let closed = false;
      let generation = 0;
      let preparing = false;
      let running = false;
      let cancelling = false;
      /** @type {string | null} */
      let planId = null;
      /** @type {string | null} */
      let requestId = null;
      let stale = false;
      let completed = false;
      /** @type {BatchRenameReport["rows"]} */
      let rows = [];
      /** @type {BatchSession} */
      const ownSession = { running: false, planId: null, progress: payload => { status.textContent = t("tools.batchRename.progress", { done: payload.done, total: payload.total }); } };
      session = ownSession;
      $("#modal .modal").classList.add("batch-rename-modal");
      $("#modal-title").textContent = t("tools.batchRename.title");
      const body = $("#modal-body"); body.replaceChildren();
      const description = document.createElement("p");
      description.className = "batch-rename-description";
      description.textContent = (names.length === 1
        ? t("tools.batchRename.descriptionOne", { count: names.length, root: endpoint.root })
        : t("tools.batchRename.descriptionOther", { count: names.length, root: endpoint.root }))
        + (omitted ? ` ${t("tools.batchRename.omittedNote", { count: omitted })}` : "");
      body.append(description);
      const limitations = document.createElement("section"); limitations.className = "batch-rename-limitations";
      limitations.setAttribute("aria-label", t("tools.batchRename.limitationsAria")); limitations.hidden = true; body.append(limitations);
      /** @param {Pick<BatchRenameReport, "executionClass" | "limitations">} value */
      const renderLimitations = value => {
        limitations.replaceChildren();
        limitations.hidden = !value.executionClass && !value.limitations?.length;
        if (value.executionClass) {
          const title = document.createElement("strong");
          title.textContent = value.executionClass === "best_effort"
            ? t("tools.batchRename.execClassBestEffort")
            : t("tools.batchRename.execClassProtected");
          limitations.append(title);
        }
        const messages = value.limitations || [];
        /** @param {HTMLElement} parent @param {string} message */
        const appendMessage = (parent, message) => { const line = document.createElement("p"); line.textContent = message; parent.append(line); };
        for (const message of messages.slice(0, 2)) appendMessage(limitations, message);
        if (messages.length > 2) {
          const details = document.createElement("details");
          const summary = document.createElement("summary"); summary.tabIndex = 0;
          summary.textContent = t("tools.batchRename.moreLimitations", { count: messages.length - 2 }); details.append(summary);
          for (const message of messages.slice(2)) appendMessage(details, message);
          limitations.append(details);
        }
      };
      const form = document.createElement("div"); form.className = "batch-rename-fields";
      /** @param {string} label */
      const addTextField = label => {
        const group = document.createElement("label"); group.textContent = label;
        const input = document.createElement("input"); input.type = "text"; input.className = "modal-input";
        input.maxLength = 4096; input.autocomplete = "off"; input.spellcheck = false;
        group.append(input); form.append(group);
        return input;
      };
      const fields = {
        find: addTextField(t("tools.batchRename.field.find")),
        replacement: addTextField(t("tools.batchRename.field.replacement")),
        prefix: addTextField(t("tools.batchRename.field.prefix")),
        suffix: addTextField(t("tools.batchRename.field.suffix")),
      };
      const metadata = document.createElement("select");
      if (endpoint.provider === "local") {
        const label = document.createElement("label");
        label.textContent = t("work.metadataPrefix");
        metadata.className = "modal-input";
        metadata.name = "metadata";
        for (const [value, title] of [
          ["", t("work.noPrefix")], ["taken", t("work.taken")], ["artist", t("work.artist")],
          ["album", t("work.album")], ["title", t("work.track")], ["date", t("work.trackDate")],
        ]) metadata.add(new Option(title, value));
        label.append(metadata); form.append(label);
      }
      body.append(form);
      const extensionLabel = document.createElement("label"); extensionLabel.className = "batch-rename-extension";
      const extension = document.createElement("input"); extension.type = "checkbox"; extension.checked = true;
      extensionLabel.append(extension, document.createTextNode(t("tools.batchRename.field.preserveExtension"))); body.append(extensionLabel);
      const trimLabel = document.createElement("label"); trimLabel.className = "batch-rename-extension";
      const trimOuterSpaces = document.createElement("input"); trimOuterSpaces.type = "checkbox";
      trimLabel.append(trimOuterSpaces, document.createTextNode(t("tools.batchRename.field.trimOuterSpaces"))); body.append(trimLabel);
      const trimHelp = document.createElement("p"); trimHelp.className = "batch-rename-help";
      trimHelp.textContent = t("tools.batchRename.field.trimHelp"); body.append(trimHelp);
      const numberingGroup = document.createElement("fieldset"); numberingGroup.className = "batch-rename-numbering";
      const numberingLegend = document.createElement("legend"); numberingLegend.textContent = t("tools.batchRename.numbering.legend"); numberingGroup.append(numberingLegend);
      const numberingLabel = document.createElement("label"); numberingLabel.className = "batch-rename-numbering-toggle";
      const numbering = document.createElement("input"); numbering.type = "checkbox";
      numberingLabel.append(numbering, document.createTextNode(t("tools.batchRename.numbering.enable"))); numberingGroup.append(numberingLabel);
      const numberingDetails = document.createElement("div"); numberingDetails.hidden = true;
      const numberingForm = document.createElement("div"); numberingForm.className = "batch-rename-numbering-fields";
      /** @param {string} label @param {number} value @param {number} min @param {number} max */
      const addNumberField = (label, value, min, max) => {
        const group = document.createElement("label"); group.textContent = label;
        const input = document.createElement("input"); input.type = "number"; input.className = "modal-input";
        input.min = String(min); input.max = String(max); input.step = "1"; input.required = true; input.value = String(value); input.disabled = true;
        group.append(input); numberingForm.append(group);
        return input;
      };
      const start = addNumberField(t("tools.batchRename.numbering.start"), 1, 0, 4294967295);
      const step = addNumberField(t("tools.batchRename.numbering.step"), 1, 1, 4294967295);
      const minDigits = addNumberField(t("tools.batchRename.numbering.minDigits"), 3, 1, 20);
      const positionLabel = document.createElement("label"); positionLabel.textContent = t("tools.batchRename.numbering.position");
      const position = document.createElement("select"); position.className = "modal-input"; position.disabled = true;
      for (const [value, title] of [["before", t("tools.batchRename.numbering.before")], ["after", t("tools.batchRename.numbering.after")]]) {
        const option = document.createElement("option"); option.value = value; option.textContent = title; position.append(option);
      }
      const numberingFields = [start, step, minDigits, position];
      positionLabel.append(position); numberingForm.append(positionLabel); numberingDetails.append(numberingForm);
      const numberingHelp = document.createElement("p"); numberingHelp.className = "batch-rename-help";
      numberingHelp.textContent = t("tools.batchRename.numbering.help");
      numberingDetails.append(numberingHelp); numberingGroup.append(numberingDetails); body.append(numberingGroup);
      const help = document.createElement("p"); help.className = "batch-rename-help";
      help.textContent = t("tools.batchRename.help");
      body.append(help);
      const status = document.createElement("p"); status.className = "batch-rename-status"; status.setAttribute("role", "status");
      status.textContent = t("tools.batchRename.statusInitial"); body.append(status);
      const tableRegion = document.createElement("div"); tableRegion.className = "batch-rename-results";
      tableRegion.setAttribute("role", "region"); tableRegion.setAttribute("aria-label", t("tools.batchRename.resultsAria")); tableRegion.tabIndex = 0;
      body.append(tableRegion);
      const bar = $("#modal .modal-buttons"); bar.replaceChildren();
      const closeButton = document.createElement("button"); closeButton.className = "btn ghost"; closeButton.textContent = t("tools.common.close");
      const previewButton = document.createElement("button"); previewButton.className = "btn ghost"; previewButton.textContent = t("tools.batchRename.createPreview");
      const executeButton = document.createElement("button"); executeButton.className = "btn primary"; executeButton.textContent = t("tools.batchRename.executeReady"); executeButton.disabled = true;
      bar.append(closeButton, previewButton, executeButton);

      /** @param {string | null} id */
      const discard = id => { if (id) void invoke("discard_batch_rename", { planId: id }).catch(() => {}); };
      const updateControls = () => {
        for (const field of [...Object.values(fields), metadata, extension, trimOuterSpaces, numbering]) field.disabled = running || stale;
        numberingDetails.hidden = !numbering.checked;
        for (const field of numberingFields) field.disabled = running || stale || !numbering.checked;
        previewButton.disabled = preparing || running || stale;
        executeButton.hidden = completed;
        executeButton.disabled = preparing || running || stale || !planId || !rows.some(row => row.status === "ready");
        const ready = rows.filter(row => row.status === "ready").length;
        executeButton.textContent = ready === 1 ? t("tools.batchRename.executeOne")
          : ready ? t("tools.batchRename.executeCount", { count: ready }) : t("tools.batchRename.executeReady");
        closeButton.textContent = running ? cancelling ? t("tools.batchRename.cancelling") : t("tools.common.cancel") : t("tools.common.close");
        closeButton.disabled = cancelling;
        // Das Sperren des gerade betätigten Knopfs kann den Browserfokus auf
        // body zurücksetzen. Escape und Tab müssen im Modal bleiben.
        const modal = $("#modal .modal");
        if (!modal.contains(document.activeElement) || document.activeElement?.matches(":disabled")) {
          (closeButton.disabled ? tableRegion : closeButton).focus({ preventScroll: true });
        }
      };
      const renderRows = () => {
        tableRegion.replaceChildren();
        if (!rows.length) return;
        const table = document.createElement("table");
        const head = document.createElement("thead"); const header = document.createElement("tr");
        for (const title of [t("tools.batchRename.col.oldName"), t("tools.batchRename.col.newName"), t("tools.batchRename.col.result")]) { const cell = document.createElement("th"); cell.scope = "col"; cell.textContent = title; header.append(cell); }
        head.append(header); table.append(head); const content = document.createElement("tbody");
        for (const row of rows) {
          const line = document.createElement("tr"); line.dataset.status = row.status;
          for (const value of [row.oldName, row.newName]) { const cell = document.createElement("td"); cell.textContent = value; line.append(cell); }
          const result = document.createElement("td"); const label = document.createElement("strong"); label.textContent = statusLabel(row.status);
          const detail = document.createElement("span"); detail.textContent = row.message; result.append(label);
          if (row.currentName != null && row.status !== "outcome_unclear") {
            const current = document.createElement("span"); current.textContent = t("tools.batchRename.lastConfirmedName", { name: row.currentName }); result.append(current);
          }
          if (row.message && row.message !== label.textContent) result.append(detail);
          line.append(result); content.append(line);
        }
        table.append(content); tableRegion.append(table);
      };
      const invalidate = () => {
        generation += 1; discard(requestId); discard(planId); requestId = null; planId = null; completed = false; rows = []; renderRows();
        status.textContent = t("tools.batchRename.inputsChanged"); updateControls();
      };
      for (const field of [...Object.values(fields), metadata, extension, trimOuterSpaces, numbering, ...numberingFields]) {
        field.addEventListener(field === position || field === metadata ? "change" : "input", invalidate);
      }
      const cancel = async () => {
        if (!running || !planId || cancelling) return;
        cancelling = true; updateControls();
        status.textContent = `${stale ? `${t("tools.batchRename.stalePrefix")} ` : ""}${t("tools.batchRename.cancelRequested")}`;
        try { await invoke("cancel_batch_rename", { planId }); }
        catch (error) { cancelling = false; status.textContent = t("tools.batchRename.cancelFailed", { error: errText(error) }); updateControls(); }
      };
      const close = () => {
        if (running) { void cancel(); return; }
        if (!hideModal(token)) return;
        closed = true; clearInterval(scopeTimer); generation += 1; discard(requestId); discard(planId); planId = null;
        if (session === ownSession) session = null;
      };
      const checkScope = () => {
        if (closed || stale || scopeMatches()) return !closed && !stale;
        stale = true; generation += 1; discard(requestId); discard(planId);
        if (running) { void cancel(); }
        else {
          planId = null;
          if (!completed) { rows = []; renderRows(); }
          status.textContent += ` ${t("tools.batchRename.scopeChanged")}`;
          updateControls();
        }
        return false;
      };
      const scopeTimer = setInterval(checkScope, 200);
      closeButton.addEventListener("click", close);
      previewButton.addEventListener("click", async () => {
        if (preparing || running || !checkScope()) return;
        const invalidNumber = numbering.checked && numberingFields.find(field => !field.checkValidity());
        if (invalidNumber) {
          invalidate(); status.textContent = t("tools.batchRename.invalidNumbering");
          invalidNumber.reportValidity(); return;
        }
        discard(requestId); discard(planId); planId = null; completed = false; rows = []; renderRows();
        const requestGeneration = ++generation;
        const ownRequestId = crypto.randomUUID(); requestId = ownRequestId;
        preparing = true; status.textContent = t("tools.batchRename.preparing"); updateControls();
        /** @type {BatchRenameRequest["options"]} */
        const options = {
          find: fields.find.value,
          replacement: fields.replacement.value,
          prefix: fields.prefix.value,
          suffix: fields.suffix.value,
          preserveExtension: extension.checked,
        };
        if (trimOuterSpaces.checked) options.trimOuterSpaces = true;
        if (numbering.checked) options.numbering = {
          start: start.valueAsNumber,
          step: step.valueAsNumber,
          minDigits: minDigits.valueAsNumber,
          position: position.value === "after" ? "after" : "before",
        };
        try {
          const request = /** @satisfies {BatchRenameRequest} */ ({ requestId: ownRequestId, endpoint, names, options,
            ...(metadata.value ? { metadata: /** @type {NonNullable<BatchRenameRequest["metadata"]>} */ (metadata.value) } : {}),
          });
          const preview = await invoke("prepare_batch_rename", { request });
          if (closed || requestGeneration !== generation || !checkScope()) { discard(preview.planId); return; }
          if (preview.requestId !== ownRequestId) { discard(preview.planId); throw new Error(t("tools.batchRename.responseMismatch")); }
          renderLimitations(preview);
          planId = preview.planId; rows = preview.rows; renderRows();
          const ready = rows.filter(row => row.status === "ready").length;
          status.textContent = (ready === 1
            ? t("tools.batchRename.previewSummaryOne", { ready, total: rows.length })
            : t("tools.batchRename.previewSummaryOther", { ready, total: rows.length }))
            + ` ${preview.executionClass ? t("tools.batchRename.previewSuffixClass") : t("tools.batchRename.previewSuffixReadback")}`;
          if (rows.length) { tableRegion.focus({ preventScroll: true }); tableRegion.scrollIntoView({ block: "nearest" }); }
        } catch (error) { if (!closed && requestGeneration === generation) status.textContent = errText(error); }
        finally { preparing = false; if (!closed) updateControls(); }
      });
      executeButton.addEventListener("click", async () => {
        if (running || preparing || !checkScope() || !planId || !rows.some(row => row.status === "ready")) return;
        const executingId = planId;
        running = true; ownSession.running = true; ownSession.planId = executingId; cancelling = false;
        status.textContent = t("tools.batchRename.executing"); updateControls();
        try {
          const report = await invoke("execute_batch_rename", { planId: executingId });
          completed = true; rows = report.rows; renderRows(); renderLimitations(report);
          status.textContent = t("tools.batchRename.completedSummary", {
            renamed: report.renamed,
            partiallyRenamed: report.partiallyRenamed || 0,
            failedUnchanged: report.failedUnchanged,
            outcomeUnclear: report.outcomeUnclear,
            cancelled: report.cancelled,
          })
            + (report.outcomeUnclear ? ` ${t("tools.batchRename.completedUnclearHint")}` : "")
            + (stale ? ` ${t("tools.batchRename.completedStaleHint")}` : "");
        } catch (error) {
          completed = true;
          status.textContent = t("tools.batchRename.executeFailed", { error: errText(error) });
        } finally {
          running = false; ownSession.running = false; planId = null; cancelling = false; updateControls();
          void refreshPanes({ affectedEndpoints: [{ ...endpoint, path: endpoint.root }] });
        }
      });
      return { focusTarget: fields.find, onEscape: close };
    });
  }
  return { open };
}

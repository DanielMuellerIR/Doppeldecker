// @ts-check

import { t } from "./i18n.js";
import { invoke } from "./tauri-api.js";
import { hideModal, showOwnedModal } from "./modal.js";
import { $, errText, escapeHtml } from "./ui-utils.js";

/** @param {{
 * showDock: (html: string, options: {closable: boolean}) => void,
 * showError: (label: string, error: unknown) => void,
 * refreshQueue: () => unknown,
 * }} dependencies */
export function createRemoteEditUi({ showDock, showError, refreshQueue }) {
  /** @type {import("./file-opening-wire.js").RemoteEditViewWire[]} */
  let entries = [];
  let refreshGeneration = 0;

  function updateBadge() {
    $("#remote-edit-count").textContent = String(entries.length);
    $("#btn-remote-edits").hidden = !entries.length;
  }

  async function refresh() {
    const generation = ++refreshGeneration;
    const result = await invoke("list_remote_edits");
    if (generation !== refreshGeneration) return;
    entries = result;
    updateBadge();
  }

  async function open() {
    try { await refresh(); }
    catch (error) { showError(t("syncui.remoteEdit.title"), error); return; }
    showOwnedModal("remote-edits", /** @param {symbol} token */ (token) => {
      $("#modal-title").textContent = t("syncui.remoteEdit.title");
      const body = $("#modal-body");
      body.innerHTML = `<p class="modal-description">${escapeHtml(t("syncui.remoteEdit.description"))}</p><div class="remote-edit-list"></div><p role="status" class="modal-description"></p><p class="quarantine-meta">${escapeHtml(t("syncui.remoteEdit.footerNote"))}</p>`;
      const list = body.querySelector(".remote-edit-list");
      const status = body.querySelector('[role="status"]');
      let pending = false;
      const render = () => {
        list.innerHTML = entries.length ? entries.map((entry, index) => `<section class="remote-edit-entry"><h3>${escapeHtml(entry.name)}</h3><p class="remote-edit-endpoint">${escapeHtml(entry.endpointLabel)}</p><p>${escapeHtml(entry.lastOperationId ? t("syncui.remoteEdit.statusRecorded") : t("syncui.remoteEdit.statusNone"))}${entry.dirty ? escapeHtml(t("syncui.remoteEdit.localChangesSuffix")) : ""}</p>${entry.limitations?.length ? `<details class="operation-error-details"><summary>${escapeHtml(t("syncui.remoteEdit.connectionDetails"))}</summary><textarea class="listing-omissions-text" aria-label="${escapeHtml(t("syncui.remoteEdit.connectionDetails"))}" readonly>${escapeHtml(entry.limitations.join("\n"))}</textarea></details>` : ""}${entry.saveBlocker ? `<p>${escapeHtml(entry.saveBlocker)}</p>` : ""}<p>${escapeHtml(entry.replaceBestEffort ? t("syncui.remoteEdit.replaceBestEffort") : t("syncui.remoteEdit.replaceChecked"))}</p><div class="remote-edit-actions"><button class="btn primary" data-save="${index}" ${entry.saveAvailable === false ? "disabled" : ""}>${escapeHtml(t("syncui.remoteEdit.saveBack"))}</button><button class="btn ghost" data-close="${index}">${escapeHtml(t("syncui.remoteEdit.endEdit"))}</button></div></section>`).join("") : `<p>${escapeHtml(t("syncui.remoteEdit.empty"))}</p>`;
      };
      /** @param {boolean} value */
      const busy = value => {
        pending = value;
        for (const button of list.querySelectorAll("button")) {
          const entry = button.hasAttribute("data-save") ? entries[Number(button.dataset.save)] : null;
          button.disabled = value || entry?.saveAvailable === false;
        }
      };
      list.addEventListener("click", /** @param {MouseEvent} event */ async (event) => {
        if (pending) return;
        const button = event.target instanceof Element ? event.target.closest("button") : null;
        if (!button) return;
        const saving = button.hasAttribute("data-save");
        const entry = entries[Number(saving ? button.dataset.save : button.dataset.close)];
        if (!entry) return;
        busy(true);
        status.textContent = saving ? t("syncui.remoteEdit.statusSaving") : t("syncui.remoteEdit.statusClosing");
        try {
          const request = { id: entry.id };
          if (saving) {
            entry.lastOperationId = await invoke("save_remote_edit", { request });
            entry.saveAvailable = false;
            entry.saveBlocker = t("syncui.remoteEdit.saveEnqueuedBlocker");
          } else {
            await invoke("close_remote_edit", { request });
            entries = entries.filter(current => current.id !== entry.id);
            updateBadge();
          }
          refreshQueue();
          if (!status.isConnected) return;
          render();
          status.textContent = saving ? t("syncui.remoteEdit.statusEnqueued") : t("syncui.remoteEdit.statusClosed");
          (list.querySelector("button") || dismiss).focus();
        } catch (error) {
          if (status.isConnected) status.textContent = errText(error);
          else showError(t("syncui.remoteEdit.title"), error);
        } finally {
          busy(false);
        }
      });
      render();
      const bar = $("#modal .modal-buttons");
      bar.replaceChildren();
      const reload = document.createElement("button");
      reload.className = "btn ghost";
      reload.textContent = t("syncui.common.refresh");
      reload.addEventListener("click", async () => {
        if (pending) return;
        busy(true);
        reload.disabled = true;
        try {
          await refresh();
          if (status.isConnected) {
            render();
            status.textContent = t("syncui.remoteEdit.statusRefreshed");
          }
        } catch (error) {
          if (status.isConnected) status.textContent = errText(error);
        } finally {
          busy(false);
          reload.disabled = false;
        }
      });
      const dismiss = document.createElement("button");
      dismiss.className = "btn ghost";
      dismiss.textContent = t("syncui.common.close");
      dismiss.addEventListener("click", () => hideModal(token));
      bar.append(reload, dismiss);
      return { focusTarget: dismiss, onEscape: () => hideModal(token) };
    });
  }

  /** @param {{editId?: string | null, name: string}} snapshot */
  async function onOpened(snapshot) {
    if (!snapshot.editId) return;
    try { await refresh(); }
    catch (error) { showError(t("syncui.remoteEdit.title"), error); return; }
    showDock(`<span class="pill ok">${escapeHtml(t("syncui.remoteEdit.dockOpenedPill"))}</span>${escapeHtml(t("syncui.remoteEdit.dockOpenedDetail", { name: snapshot.name }))}`, { closable: true });
  }

  $("#btn-remote-edits").addEventListener("click", open);
  return { onOpened, open, refresh };
}

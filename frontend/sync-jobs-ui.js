import { currentLanguage, t } from "./i18n.js";
import { hideModal, showOwnedModal } from "./modal.js";
import { invoke } from "./tauri-api.js";
import { $, escapeHtml } from "./ui-utils.js";

/** @typedef {import("./saved-sync-job-wire.js").SyncJobDraftWire} SyncJobDraftWire */
/** @typedef {import("./saved-sync-job-wire.js").SyncJobEndpointWire} SyncJobEndpointWire */
/** @typedef {import("./saved-sync-job-wire.js").SavedSyncJobWire} SavedSyncJobWire */
/** @typedef {{name: string, existing: SavedSyncJobWire | null}} SyncJobChoice */

function syncJobModeLabel(mode) {
  if (mode === "AddOnly") return t("syncui.syncJobs.mode.addOnly");
  if (mode === "Update") return t("syncui.syncJobs.mode.update");
  if (mode === "Mirror") return t("syncui.syncJobs.mode.mirror");
  return mode;
}

/** @param {{
 * capture: () => SyncJobDraftWire | null,
 * load: (job: SavedSyncJobWire) => Promise<boolean>,
 * describeEndpoint: (endpoint: SyncJobEndpointWire) => string,
 * running: () => boolean,
 * showError: (title: string, error: unknown) => void,
 * showDock: (message: string, options: {closable: boolean}) => void,
 * }} dependencies */
export function createSyncJobsUi({ capture, load, describeEndpoint, running, showError, showDock }) {
  /** @type {SavedSyncJobWire | null} */
  let current = null;
  let busy = false;

  /** @param {SyncJobDraftWire} job */
  function endpointsHtml(job) {
    const [source, target] = job.direction === "rl" ? [job.right, job.left] : [job.left, job.right];
    return `<dl class="sync-job-endpoints"><dt>${escapeHtml(t("syncui.common.source"))}</dt><dd>${escapeHtml(describeEndpoint(source))}</dd>` +
      `<dt>${escapeHtml(t("syncui.common.target"))}</dt><dd>${escapeHtml(describeEndpoint(target))}</dd>` +
      `<dt>${escapeHtml(t("syncui.syncJobs.effectLabel"))}</dt><dd>${escapeHtml(syncJobModeLabel(job.options.mode))}</dd></dl>`;
  }

  /** @param {SavedSyncJobWire} job */
  function markCurrent(job) {
    current = job;
    const label = $("#sync-job-current");
    label.textContent = job.name;
    label.hidden = false;
    $("#sync-job-save").textContent = t("syncui.syncJobs.editButton");
  }

  /** @param {SavedSyncJobWire[]} jobs @returns {Promise<SavedSyncJobWire | null>} */
  function selectJob(jobs) {
    return new Promise(resolve => showOwnedModal("sync-job-open", token => {
      $("#modal-title").textContent = t("syncui.syncJobs.openModalTitle");
      const body = $("#modal-body");
      body.innerHTML = jobs.length
        ? `<div class="sync-job-fields"><label for="saved-sync-job">${escapeHtml(t("syncui.syncJobs.jobFieldLabel"))}</label>` +
          `<select class="modal-input" id="saved-sync-job"></select><div id="saved-sync-job-endpoints"></div></div>`
        : `<p>${escapeHtml(t("syncui.syncJobs.emptyState"))}</p>`;
      const select = $("#saved-sync-job");
      const buttons = $("#modal .modal-buttons");
      const finish = value => { if (hideModal(token)) resolve(value); };
      const cancel = document.createElement("button");
      cancel.className = "btn ghost";
      cancel.textContent = jobs.length ? t("syncui.common.cancel") : t("syncui.common.close");
      cancel.addEventListener("click", () => finish(null));
      buttons.replaceChildren(cancel);
      if (select) {
        for (const job of jobs) select.add(new Option(job.name, job.id));
        if (jobs.some(job => job.id === current?.id)) select.value = current.id;
        const selectedJob = () => jobs[select.selectedIndex];
        const describe = () => { $("#saved-sync-job-endpoints").innerHTML = endpointsHtml(selectedJob()); };
        select.addEventListener("change", describe);
        describe();
        const open = document.createElement("button");
        open.className = "btn primary";
        open.textContent = t("syncui.syncJobs.openConfirm");
        open.addEventListener("click", () => finish(selectedJob()));
        buttons.append(open);
      }
      return { focusTarget: select || cancel, onEscape: () => finish(null) };
    }));
  }

  /** @param {SyncJobDraftWire} draft @returns {Promise<SyncJobChoice | null>} */
  function nameJob(draft) {
    return new Promise(resolve => showOwnedModal("sync-job-save", token => {
      $("#modal-title").textContent = current ? t("syncui.syncJobs.editModalTitle") : t("syncui.syncJobs.saveModalTitle");
      $("#modal-body").innerHTML = `<div class="sync-job-fields"><label for="saved-sync-job-name">${escapeHtml(t("syncui.syncJobs.nameFieldLabel"))}</label>` +
        `<input class="modal-input" id="saved-sync-job-name" type="text" autocomplete="off" /></div>` +
        endpointsHtml(draft) + `<p>${escapeHtml(t("syncui.syncJobs.saveHelp"))}</p>`;
      const input = $("#saved-sync-job-name");
      input.value = current?.name || "";
      const bar = $("#modal .modal-buttons");
      const finish = value => { if (hideModal(token)) resolve(value); };
      const cancel = document.createElement("button");
      cancel.className = "btn ghost";
      cancel.textContent = t("syncui.common.cancel");
      cancel.addEventListener("click", () => finish(null));
      bar.replaceChildren(cancel);
      const save = (label, cls, existing) => {
        const button = document.createElement("button");
        button.className = `btn ${cls}`;
        button.textContent = label;
        button.disabled = !input.value.trim();
        input.addEventListener("input", () => { button.disabled = !input.value.trim(); });
        button.addEventListener("click", () => finish({ name: input.value.trim(), existing }));
        bar.append(button);
        return button;
      };
      if (current) save(t("syncui.syncJobs.saveAsNew"), "ghost", null);
      const primary = save(current ? t("syncui.syncJobs.saveChanges") : t("syncui.syncJobs.saveButton"), "primary", current);
      input.addEventListener("keydown", event => {
        if (event.key === "Enter" && !event.isComposing) primary.click();
      });
      input.select();
      return { focusTarget: input, onEscape: () => finish(null) };
    }));
  }

  function wire() {
    $("#sync-job-open").addEventListener("click", async () => {
      if (busy || running()) return;
      busy = true;
      try {
        const jobs = await invoke("list_saved_sync_jobs");
        jobs.sort((a, b) => a.name.localeCompare(b.name, currentLanguage()));
        const selected = await selectJob(jobs);
        if (selected && await load(selected)) markCurrent(selected);
      } catch (error) {
        showError(t("syncui.syncJobs.openErrorTitle"), error);
      } finally {
        busy = false;
      }
    });

    $("#sync-job-save").addEventListener("click", async () => {
      if (busy || running()) return;
      busy = true;
      try {
        const draft = capture();
        if (!draft) return;
        const choice = await nameJob(draft);
        if (!choice) return;
        const id = choice.existing?.id;
        const revision = choice.existing?.revision;
        const request = /** @satisfies {import("./saved-sync-job-wire.js").SaveSyncJobRequestWire} */ ({
          ...draft, name: choice.name, id, revision,
        });
        const job = await invoke("save_sync_job", { request });
        markCurrent(job);
        showDock(`<span class="pill ok">${escapeHtml(t("syncui.syncJobs.savedPill"))}</span>${escapeHtml(job.name)}`, { closable: true });
      } catch (error) {
        showError(t("syncui.syncJobs.saveModalTitle"), error);
      } finally {
        busy = false;
      }
    });
  }

  return { wire };
}

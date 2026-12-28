import { t } from "./i18n.js";
import { hideModal, replaceModal, showLatestOwnedModal } from "./modal.js";
import { operationLabel } from "./queue-ui.js";
import { invoke } from "./tauri-api.js";
import { $, errText, escapeHtml } from "./ui-utils.js";

/** @typedef {import("./recovery-trash-wire.js").RecoveryOverviewWire} RecoveryOverviewWire */

function queueReasonLabel(reason) {
  switch (reason) {
    case "outcome_unclear": return t("syncui.recovery.reason.outcomeUnclear");
    case "settlement_pending": return t("syncui.recovery.reason.settlementPending");
    case "decision_required": return t("syncui.recovery.reason.decisionRequired");
    case "interrupted": return t("syncui.recovery.reason.interrupted");
    case "failed": return t("syncui.recovery.reason.failed");
    case "retained": return t("syncui.recovery.reason.retained");
    case "incomplete": return t("syncui.recovery.reason.incomplete");
    default: return t("syncui.recovery.reason.default");
  }
}

function note(message) {
  return `<p class="quarantine-meta">${escapeHtml(message)}</p>`;
}

function row(title, detail, action = "") {
  return `<div class="quarantine-row">
    <div class="quarantine-main">
      <div class="quarantine-name">${escapeHtml(title)}</div>
      ${note(detail)}
    </div>${action}
  </div>`;
}

/** @param {RecoveryOverviewWire["queue"]} queue */
function queueRows(queue) {
  if (!queue) return note(t("syncui.recovery.queueReadError"));
  if (!queue.length) return note(t("syncui.recovery.queueEmpty"));
  return queue.map(({ entry, reason }, index) => row(
    operationLabel(entry),
    queueReasonLabel(reason),
    `<div class="quarantine-actions"><button class="btn ghost small" type="button"
      data-recovery-queue="${index}">${escapeHtml(t("syncui.recovery.openOperation"))}</button></div>`,
  )).join("");
}

/** @param {RecoveryOverviewWire["trash"]} trash */
function trashRows(trash) {
  if (trash?.Err) return note(errText(trash.Err));
  if (!trash?.Ok?.length) return note(t("syncui.recovery.trashEmpty"));
  return trash.Ok.map((journal, index) => row(journal.name, journal.error
    ? t("syncui.recovery.trashUnreadable", { error: journal.error })
    : t("syncui.recovery.trashJournalDetail", {
      count: journal.entry_count,
      state: journal.effects_unclear ? t("syncui.recovery.reason.outcomeUnclear") : t("syncui.recovery.trashJournalPresent"),
    }), journal.manual_review ? `<details class="recovery-trash-review">
      <summary>${escapeHtml(t("syncui.recovery.reviewTrash"))}</summary>
      ${note(t("syncui.recovery.reviewTrashNote"))}
      <ul>${journal.manual_review.originals.map(path => `<li>${escapeHtml(path)}</li>`).join("")}</ul>
      <button class="btn ghost small" type="button" data-trash-review="${index}">${escapeHtml(t("syncui.recovery.ackTrash"))}</button>
      <p role="alert"></p></details>` : "")).join("");
}

function quarantineRows(overview) {
  if (overview.message) return note(overview.message);
  if (!overview.runs.length) return note(t("syncui.recovery.quarantineEmpty"));
  return overview.runs.map(run => {
    const { automatic, manual } = run.available;
    return row(run.id, t("syncui.recovery.quarantineRunDetail", { label: run.label, automatic, manual }));
  }).join("") + `<button class="btn ghost small" id="recovery-quarantine" type="button">${escapeHtml(t("syncui.recovery.openBackups"))}</button>`;
}

export function createRecoveryUi({ openQueue, inspectQuarantine }) {
  let generation = 0;

  function render({ data, quarantine, error, focusRefresh = false } = {}) {
    return token => {
      $("#modal .modal").classList.add("quarantine-modal");
      $("#modal-title").textContent = t("syncui.recovery.title");
      const body = $("#modal-body");
      const close = () => hideModal(token);
      if (error) {
        body.innerHTML = note(error);
      } else if (data) {
        body.innerHTML = `<section class="recovery-section">
            <h3>${escapeHtml(t("syncui.recovery.sectionQueue"))}</h3>${queueRows(data.queue)}
          </section>
          <section class="recovery-section">
            <h3>${escapeHtml(t("syncui.recovery.sectionBackups"))}</h3>
            ${quarantine.target ? note(quarantine.target) : ""}
            ${quarantineRows(quarantine)}
          </section>
          <section class="recovery-section">
            <h3>${escapeHtml(t("syncui.recovery.sectionTrash"))}</h3>${trashRows(data.trash)}
          </section>`;
        body.onclick = event => {
          const review = event.target.closest("[data-trash-review]");
          if (review) {
            /** @type {RecoveryOverviewWire["trash"]} */
            const trash = data.trash;
            const journal = trash.Ok?.[Number(review.dataset.trashReview)];
            if (!journal?.manual_review) return;
            review.disabled = true;
            void invoke("acknowledge_trash_journal", {
              name: journal.name, digest: journal.manual_review.digest,
            }).then(() => reload(token)).catch(error => {
              review.disabled = false;
              review.nextElementSibling.textContent = errText(error);
            });
            return;
          }
          const button = event.target.closest("[data-recovery-queue]");
          if (button) {
            const selected = data.queue[Number(button.dataset.recoveryQueue)];
            if (selected && close()) void openQueue(selected.entry.operation_id);
          } else if (event.target.closest("#recovery-quarantine")) {
            if (!quarantine.current()) {
              reload(token);
            } else if (close()) {
              void quarantine.open();
            }
          }
        };
      } else {
        body.innerHTML = `<p role="status">${escapeHtml(t("syncui.recovery.loading"))}</p>`;
      }
      const bar = $("#modal .modal-buttons");
      bar.innerHTML = `<button class="btn ghost" id="recovery-refresh" type="button">${escapeHtml(t("syncui.common.refresh"))}</button>
        <button class="btn primary" id="recovery-close" type="button">${escapeHtml(t("syncui.common.close"))}</button>`;
      $("#recovery-refresh").addEventListener("click", () => reload(token));
      $("#recovery-close").addEventListener("click", close);
      return { focusTarget: $(focusRefresh ? "#recovery-refresh" : "#recovery-close"), onEscape: close };
    };
  }

  function read(token, focusRefresh) {
    const request = ++generation;
    const quarantine = inspectQuarantine().catch(error => ({ message: errText(error) }));
    Promise.all([invoke("inspect_recovery"), quarantine]).then(([data, result]) => {
      if (request === generation) replaceModal(token, render({ data, quarantine: result, focusRefresh }));
    }).catch(error => {
      if (request === generation) replaceModal(token, render({ error: errText(error), focusRefresh }));
    });
  }

  function reload(token) {
    if (replaceModal(token, render({ focusRefresh: true }))) read(token, true);
  }

  function open() {
    showLatestOwnedModal("recovery", token => {
      queueMicrotask(() => read(token, false));
      return render()(token);
    });
  }

  return { open };
}

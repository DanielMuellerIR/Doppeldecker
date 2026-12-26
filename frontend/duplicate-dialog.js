import { hideModal, showOwnedModal } from "./modal.js";
import { t } from "./i18n.js";
import { $, escapeHtml } from "./ui-utils.js";

/** @param {import("./duplicate-wire.js").DuplicatePreviewWire} preview */
export function duplicateDialog(preview) {
  return new Promise(resolve => {
    showOwnedModal("duplicate", token => {
      $("#modal .modal").classList.add("duplicate-modal");
      $("#modal-title").textContent = t("tools.duplicate.dialogTitle");
      $("#modal-body").innerHTML =
        `<p>${escapeHtml(t("tools.duplicate.dialogIntro"))}</p>` +
        `<code class="duplicate-parent">${escapeHtml(preview.parent)}</code>` +
        `<div class="duplicate-mapping-scroll" role="region" aria-label="${escapeHtml(t("tools.duplicate.mappingAria"))}" tabindex="0"><table class="duplicate-mappings"><thead><tr><th scope="col">${escapeHtml(t("tools.duplicate.colOriginal"))}</th><th scope="col">${escapeHtml(t("tools.duplicate.colDuplicate"))}</th></tr></thead>` +
        `<tbody>${preview.mappings.map(mapping => `<tr><td>${escapeHtml(mapping.sourceName)}</td><td>${escapeHtml(mapping.targetName)}</td></tr>`).join("")}</tbody></table></div>`;
      const bar = $("#modal .modal-buttons");
      bar.replaceChildren();
      let finished = false;
      const finish = value => {
        if (finished || !hideModal(token)) return;
        finished = true;
        resolve(value);
      };
      const cancel = document.createElement("button");
      cancel.className = "btn ghost";
      cancel.textContent = t("tools.common.cancel");
      cancel.addEventListener("click", () => finish(false));
      const confirm = document.createElement("button");
      confirm.className = "btn primary";
      confirm.textContent = t("tools.duplicate.confirmAction");
      confirm.addEventListener("click", () => finish(true));
      bar.append(cancel, confirm);
      return { focusTarget: cancel, onEscape: () => finish(false) };
    });
  });
}

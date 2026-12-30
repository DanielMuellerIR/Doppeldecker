import { $, escapeHtml, baseName } from "./ui-utils.js";
import { showOwnedModal, hideModal, choiceModal } from "./modal.js";
import { invoke } from "./tauri-api.js";
import { t } from "./i18n.js";

export async function showFileHistory({ refresh, showError, showDock }) {
  const title = t("work.history");
  try {
    const changes = await invoke("list_name_changes");
    showOwnedModal("file-history", token => {
      const close = () => hideModal(token);
      $("#modal-title").textContent = title;
      const body = $("#modal-body");
      body.textContent = t("work.historyLimit");
      const done = document.createElement("button");
      done.type = "button";
      done.className = "btn ghost";
      done.textContent = t("dock.close");
      done.onclick = close;
      $("#modal .modal-buttons").replaceChildren(done);
      if (!changes.length) {
        const empty = document.createElement("p");
        empty.textContent = t("work.historyEmpty");
        body.append(empty);
      }
      for (const change of changes) {
        const row = document.createElement("button");
        row.type = "button";
        row.className = "command-result history-row";
        const current = baseName(change.current, "local");
        const original = baseName(change.original, "local");
        const from = change.current.slice(0, -current.length);
        const to = change.original.slice(0, -original.length);
        const names = document.createElement("strong");
        names.textContent = current === original ? current : current + " → " + original;
        const folders = document.createElement("small");
        folders.textContent = from === to ? from : from + " → " + to;
        row.append(names, folders);
        row.onclick = async () => {
          if (!hideModal(token)) return;
          const confirmed = await choiceModal(t("work.undoQuestion"),
            "<p>" + escapeHtml(t("work.undoFrom")) + "</p><code>" + escapeHtml(change.current) +
            "</code><p>" + escapeHtml(t("work.undoTo")) + "</p><code>" + escapeHtml(change.original) + "</code>", [
              { label: t("ws.common.cancel"), value: false },
              { label: t("work.undo"), value: true, cls: "primary" },
            ]);
          if (!confirmed) return;
          try {
            await invoke("undo_name_change", { id: change.id });
            showDock(escapeHtml(t("work.undone")), { closable:true });
          } catch (error) {
            showError(title, error);
          } finally {
            await refresh();
          }
        };
        body.append(row);
      }
      return { focusTarget: done, onEscape: close };
    });
  } catch (error) { showError(title, error); }
}

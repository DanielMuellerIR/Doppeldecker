import { t, tn } from "./i18n.js";
import { choiceModal } from "./modal.js";
import { invoke } from "./tauri-api.js";
import { errText, escapeHtml, fmtTransferBytes } from "./ui-utils.js";

/** @param {StorageCacheKind} kind */
function cacheLabel(kind) {
  switch (kind) {
    case "opened": return t("settings.storage.cache.opened");
    case "diff": return t("settings.storage.cache.diff");
    case "preview": return t("settings.storage.cache.preview");
    case "archive": return t("settings.storage.cache.archive");
  }
}

/** @typedef {import("./storage-wire.js").StorageCacheKind} StorageCacheKind */
/** @typedef {import("./storage-wire.js").StorageOverviewWire} StorageOverview */

/** @param {{caption: string, detail: string, action?: string, button?: string, kind?: string}} content */
function row({ caption, detail, action, button, kind }) {
  return `<div class="quarantine-row">
    <div class="quarantine-main"><div class="quarantine-name">${escapeHtml(caption)}</div>
      <p class="quarantine-meta">${escapeHtml(detail)}</p></div>
    ${action ? `<button class="btn ghost small" type="button" data-storage-action="${action}"
      ${kind ? `data-storage-kind="${kind}" aria-label="${escapeHtml(t("settings.storage.cleanAction", { name: caption }))}"` : ""}>${escapeHtml(button || "")}</button>` : ""}
  </div>`;
}

/** Erst beim Aufklappen lesen. Queue, Bearbeitung und Sicherungen öffnen die
 * vorhandenen Fachdialoge mit ihren jeweiligen Prüfungen und Freigaben.
 * @param {HTMLDetailsElement} root
 * @param {{
 *   parentToken: () => symbol | null,
 *   closeSettings: () => void,
 *   resyncSettings: () => void,
 *   openRecovery: () => void,
 *   openRemoteEdits: () => unknown,
 *   inspectBackups: () => Promise<{target?: string, message?: string, bytes?: number, runs?: unknown[], open?: () => unknown, current?: () => boolean}>,
 * }} actions
 */
export function bindStorageSettings(root, actions) {
  const overview = root.querySelector(".storage-overview");
  const status = root.querySelector(".storage-status");
  const refresh = root.querySelector("button[data-storage-refresh]");
  if (!(overview instanceof HTMLElement) || !(status instanceof HTMLElement) || !(refresh instanceof HTMLButtonElement)) return;
  let pending = false;
  let loaded = false;
  /** @type {Awaited<ReturnType<typeof actions.inspectBackups>> | null} */
  let backups = null;

  /** @param {StorageOverview | null} data */
  function render(data) {
    const queue = data?.queue;
    const edits = data
      ? tn("settings.storage.editCount", data.remoteEdits)
      : t("settings.storage.unavailable");
    const transfers = queue
      ? [
        tn("settings.storage.queueOperations", queue.reviewOperations),
        tn("settings.storage.queueTemps", queue.tempPaths),
        tn("settings.storage.queueBackups", queue.backupPaths),
      ].join(" · ")
      : t("settings.storage.queueUnavailable");
    const saved = backups?.message
      || (backups?.target && backups.runs && backups.current?.()
        ? tn("settings.storage.backupCount", backups.runs.length, {
          path: backups.target, size: fmtTransferBytes(backups.bytes ?? 0),
        })
        : t("settings.storage.unavailable"));
    const caches = data?.caches.map(({ kind, usage }) => {
      const caption = cacheLabel(kind);
      if (usage.Err) return row({ caption, detail: errText(usage.Err) });
      const { snapshots, bytes, expired, unclassified, truncated } = usage.Ok;
      const parts = [tn("settings.storage.cacheUsage", snapshots, { size: fmtTransferBytes(bytes) })];
      if (kind !== "archive" && expired) parts.push(t("settings.storage.expired", { count: expired }));
      if (unclassified) parts.push(t("settings.storage.unclassified", { count: unclassified }));
      if (truncated) parts.push(t("settings.storage.truncated"));
      if (kind === "archive") parts.push(t("settings.storage.archivePolicy"));
      return row({ caption, detail: parts.join(" · "),
        action: kind !== "archive" && expired ? "clean" : undefined,
        button: t("settings.storage.clean"), kind });
    }) ?? [row({ caption: t("settings.storage.cache"), detail: t("settings.storage.unavailable") })];
    overview.innerHTML = [
      row({ caption: t("settings.storage.temporary"), detail: edits, action: "edits", button: t("settings.storage.openEdits") }),
      row({ caption: t("settings.storage.transfers"), detail: transfers, action: "recovery", button: t("settings.storage.openRecovery") }),
      row({ caption: t("settings.storage.backups"), detail: saved,
        action: backups?.open && backups.current?.() ? "backups" : undefined,
        button: t("settings.storage.openBackups") }),
      ...caches,
    ].join("");
  }

  /** @param {string} [message] */
  async function load(message = "") {
    const restoreFocus = document.activeElement === refresh || overview.contains(document.activeElement);
    pending = true;
    refresh.disabled = true;
    overview.setAttribute("aria-busy", "true");
    status.textContent = t("settings.storage.loading");
    const [report, saved] = await Promise.allSettled([invoke("inspect_storage"), actions.inspectBackups()]);
    if (!root.isConnected) return;
    backups = saved.status === "fulfilled" ? saved.value : { message: errText(saved.reason) };
    render(report.status === "fulfilled" ? report.value : null);
    status.textContent = [message, report.status === "rejected" ? errText(report.reason) : ""].filter(Boolean).join(" · ");
    overview.setAttribute("aria-busy", "false");
    pending = false;
    loaded = true;
    refresh.disabled = false;
    if (restoreFocus && document.activeElement === document.body) refresh.focus();
  }

  root.addEventListener("toggle", () => { if (root.open && !loaded && !pending) void load(); });
  refresh.addEventListener("click", () => { if (!pending) void load(); });
  overview.addEventListener("click", async event => {
    const button = event.target instanceof Element ? event.target.closest("button[data-storage-action]") : null;
    if (!(button instanceof HTMLButtonElement) || pending) return;
    if (button.dataset.storageAction === "edits") {
      actions.closeSettings();
      void actions.openRemoteEdits();
    } else if (button.dataset.storageAction === "recovery") {
      actions.closeSettings();
      actions.openRecovery();
    } else if (button.dataset.storageAction === "backups") {
      if (!backups?.current?.()) {
        await load();
        return;
      }
      actions.closeSettings();
      void backups.open?.();
    } else if (button.dataset.storageAction === "clean") {
      const kind = button.dataset.storageKind;
      const token = actions.parentToken();
      if (!token || (kind !== "opened" && kind !== "diff" && kind !== "preview")) return;
      pending = true;
      const name = cacheLabel(kind);
      const confirmed = await choiceModal(
        t("settings.storage.cleanAction", { name }),
        `<p>${escapeHtml(t("settings.storage.confirm", { name }))}</p>`,
        [
          { label: t("ws.common.cancel"), value: false },
          { label: t("settings.storage.clean"), value: true, cls: "danger" },
        ],
        { parentToken: token },
      );
      actions.resyncSettings();
      if (!confirmed) { pending = false; return; }
      status.textContent = t("settings.storage.cleaning");
      overview.setAttribute("aria-busy", "true");
      refresh.disabled = true;
      let message;
      try {
        /** @type {{kind: Exclude<StorageCacheKind, "archive">}} */
        const request = { kind };
        const count = await invoke("cleanup_storage_cache", request);
        message = tn("settings.storage.cleaned", count);
      } catch (error) {
        message = t("settings.storage.cleanupError", { error: errText(error) });
      }
      if (!root.isConnected) return;
      await load(message);
    }
  });
}

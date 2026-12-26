import { t } from "./i18n.js";
import { choiceModal, isModalOpen } from "./modal.js";
import { invoke, listen } from "./tauri-api.js";
import { escapeHtml } from "./ui-utils.js";

// Die bisherigen Speicherschlüssel erhalten die Linux-Einstellung und das Prüfintervall.
const AUTOMATIC_UPDATE_KEY = "linuxAutomaticUpdates";
const LAST_UPDATE_CHECK_KEY = "linuxLastUpdateCheck";

export function supportsAutomaticUpdates() {
  const { platform } = document.documentElement.dataset;
  return platform === "linux" || platform === "windows" || /Linux|Windows/.test(navigator.userAgent);
}
export const automaticUpdatesEnabled = () => localStorage.getItem(AUTOMATIC_UPDATE_KEY) !== "false";
export const setAutomaticUpdates = enabled => localStorage.setItem(AUTOMATIC_UPDATE_KEY, String(enabled));

// Suche und bestätigte Installation bleiben getrennte Aktionen.
export function createUpdateUi({ beginActivity, running, showDock, showError }) {
  let busy = false;
  /** @type {import("./update-wire.js").UpdateCheckWire | null} */
  let pendingResult = null;

  /** @param {string} version */
  async function install(version) {
    const finishActivity = beginActivity("update-install");
    if (!finishActivity) {
      showDock(
        `<span class="pill none">${escapeHtml(t("syncui.update.deferredPill", { version }))}</span>` +
          escapeHtml(t("syncui.update.deferredBusyDetail")),
        { closable: true },
      );
      return false;
    }
    showDock(
      `<span class="pill update">${escapeHtml(t("syncui.update.versionPill", { version }))}</span>${escapeHtml(t("syncui.update.downloadingDetail"))}`,
      {},
    );
    // Wirkungslose Vorbelegung: Schlägt schon das Registrieren des
    // Fortschritts-Listeners fehl, muss der Fehlerweg trotzdem durch `finally`
    // laufen und die Aktionssperre wieder freigeben. Stünde das `await` vor dem
    // `try`, bliebe das Fenster bis zum Neuladen gesperrt.
    let unlisten = () => {};
    try {
      unlisten = await listen("update-progress", event => {
        const downloaded = Number(event.payload?.downloaded || 0);
        const total = Number(event.payload?.total || 0);
        const detail = total > 0
          ? t("syncui.update.progressPercent", { percent: Math.min(100, Math.floor((downloaded / total) * 100)) })
          : t("syncui.update.progressMb", { mb: (downloaded / 1_000_000).toFixed(1) });
        // Während des Downloads ist ausschließlich der Ladestand belegt: Die
        // Signaturprüfung kann erst nach der vollständigen Nutzlast stattfinden.
        showDock(
          `<span class="pill update">${escapeHtml(t("syncui.update.versionPill", { version }))}</span>${escapeHtml(t("syncui.update.progressLoaded", { detail }))}`,
          {},
        );
      });
      try {
        await invoke("install_update", { expectedVersion: version });
        pendingResult = null;
      } catch (error) {
        // Ein abgewiesenes Invoke kann bedeuten, dass der Command nie zugestellt
        // wurde, oder dass Download/Signatur erst nach dem Verbrauch scheiterten.
        // Nur der Backend-Readback darf diesen Unterschied entscheiden. Ist auch
        // er nicht erreichbar, bleibt der lokale Fund vorsichtshalber erhalten.
        try {
          const status = await invoke("prepared_update_status");
          if (!status.available || status.version !== version) pendingResult = null;
        } catch {
          // Unklarer Transportzustand: Beim nächsten Klick erneut nachfragen.
        }
        throw error;
      }
      showDock(
        `<span class="pill ok">${escapeHtml(t("syncui.update.installedPill"))}</span>${escapeHtml(t("syncui.update.installedDetail", { version }))}`,
        { closable: true },
      );
    } finally {
      unlisten();
      finishActivity();
    }
    return true;
  }

  async function check({ automatic = false } = {}) {
    if (busy) return;
    // Die native Menüaktion kann jederzeit kommen, auch während ein Rename-,
    // Konflikt- oder Realmodus-Dialog offen ist. Beide Dialoge teilen sich das
    // eine `#modal`: Ein Update-Dialog würde den offenen ersetzen und dessen
    // wartende Dateioperation dauerhaft hängen lassen.
    if (isModalOpen()) {
      if (automatic) return;
      showDock(
        `<span class="pill none">${escapeHtml(t("syncui.update.checkDeferredPill"))}</span>${escapeHtml(t("syncui.update.checkDeferredDetail"))}`,
        { closable: true },
      );
      return;
    }
    busy = true;
    let installing = false;
    if (!pendingResult && !automatic) {
      showDock(`<span class="pill update">${escapeHtml(t("syncui.update.checkPill"))}</span>${escapeHtml(t("syncui.update.checkDetail"))}`, {});
    }
    try {
      // Ein bereits vom Backend vorbereiteter Updatefund bleibt lokal gebunden,
      // falls zwischen Prüfung und Installationsklick eine Dateioperation beginnt.
      const result = pendingResult || await invoke("check_for_update");
      if (automatic) localStorage.setItem(LAST_UPDATE_CHECK_KEY, String(Date.now()));
      if (!result.available) {
        pendingResult = null;
        if (automatic) return;
        showDock(
          `<span class="pill ok">${escapeHtml(t("syncui.update.upToDatePill"))}</span>${escapeHtml(t("syncui.update.upToDateDetail", { version: result.current_version }))}`,
          { closable: true },
        );
        return;
      }
      pendingResult = result;
      const version = String(result.version || "");
      const notes = result.notes
        ? `<p>${escapeHtml(result.notes).replaceAll("\n", "<br>")}</p>`
        : `<p>${escapeHtml(t("syncui.update.noNotes"))}</p>`;
      // Zwischen Menüaufruf und HTTPS-Antwort kann beispielsweise F2, ein
      // Konflikt oder der Realmodus einen Dialog belegen. Die zentrale Modal-Queue
      // hält den Updatefund dann fest und zeigt ihn nach der laufenden Entscheidung,
      // ohne deren Promise oder Inhalt zu verdrängen.
      if (running()) {
        showDock(
          `<span class="pill none">${escapeHtml(t("syncui.update.deferredPill", { version }))}</span>` +
            escapeHtml(t("syncui.update.deferredRunningDetail")),
          { closable: true },
        );
        return;
      }
      if (isModalOpen()) {
        showDock(
          `<span class="pill none">${escapeHtml(t("syncui.update.deferredPill", { version }))}</span>${escapeHtml(t("syncui.update.deferredModalDetail"))}`,
          { closable: true },
        );
      }
      const windows = document.documentElement.dataset.platform === "windows" || /Windows/.test(navigator.userAgent);
      const choice = await choiceModal(
        t("syncui.update.availableTitle", { version }),
        `<p>${escapeHtml(t("syncui.update.availableLead", { version: result.current_version }))}</p>${notes}<p>${escapeHtml(windows ? t("syncui.update.windowsLockNote") : t("syncui.update.availableLockNote"))}</p>`,
        [
          { label: t("syncui.update.later"), value: "later", cls: "ghost" },
          { label: t("syncui.update.downloadAndInstall"), value: "install", cls: "primary" },
        ],
      );
      if (choice === "install") {
        installing = true;
        const installed = await install(version);
        if (installed) pendingResult = null;
      } else {
        pendingResult = null;
        showDock(`<span class="pill none">${escapeHtml(t("syncui.update.postponedPill"))}</span>${escapeHtml(t("syncui.update.postponedDetail"))}`, { closable: true });
      }
    } catch (error) {
      if (!automatic || installing) showError(t("syncui.update.errorTitle"), error);
    } finally {
      busy = false;
    }
  }

  function checkAutomatically() {
    if (!automaticUpdatesEnabled() || busy || pendingResult || running() || isModalOpen()) return;
    const previous = Number(localStorage.getItem(LAST_UPDATE_CHECK_KEY)) || 0;
    if (Date.now() - previous < 86_400_000) return;
    void check({ automatic: true });
  }

  return { check, checkAutomatically };
}

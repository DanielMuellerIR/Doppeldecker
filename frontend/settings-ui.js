// @ts-check

import { renderWingChoices } from "./wing-marks.js";
import { bindStorageSettings } from "./storage-settings.js";
import { renderToolbarEditor } from "./toolbar.js";
import { setPalette } from "./theme.js";
import { hideModal, showOwnedModal } from "./modal.js";
import {
  desktopPreferences, diffToolStatus, listenDesktopPreferences, updateDesktopPreferences,
} from "./desktop-preferences-api.js";
import { t } from "./i18n.js";
import { currentTauriWindow, invoke } from "./tauri-api.js";
import { $, escapeHtml } from "./ui-utils.js";
import { automaticUpdatesEnabled, supportsAutomaticUpdates, setAutomaticUpdates } from "./update-ui.js";

/** @typedef {import("./desktop-preferences-wire.js").DesktopPreferencesWire} Preferences */
/** @typedef {import("./desktop-preferences-wire.js").PreferencesSnapshotWire} PreferencesSnapshot */
/** @typedef {import("./desktop-preferences-wire.js").DiffToolAvailabilityWire} DiffToolAvailability */
/** @typedef {Pick<Preferences, "theme" | "byteUnits" | "localFolderSizes" | "networkDiscovery">} LegacyPreferences */
/** @typedef {{
 * applyByteUnits: (value: Preferences["byteUnits"], persist: boolean) => void,
 * applyLocalFolderSizes: (value: boolean, persist: boolean) => void,
 * applyNetworkDiscovery: (value: boolean, persist: boolean) => void,
 * applyTheme: (value: Preferences["theme"], persist: boolean) => void,
 * rememberWindow: () => void,
 * legacyPreferences: () => LegacyPreferences,
 * storageActions?: Omit<Parameters<typeof bindStorageSettings>[1], "parentToken" | "closeSettings" | "resyncSettings">,
 * showError: (title: string, error: unknown) => void
 * }} SettingsCallbacks */

/** @type {[Preferences["icon"], string][]} */
const ICONS = [
  ["blue", "settings.icon.blue"], ["sunset", "settings.icon.sunset"],
  ["aurora", "settings.icon.aurora"], ["turquoise", "settings.icon.turquoise"],
  ["rose", "settings.icon.rose"], ["storm", "settings.icon.storm"],
];
/** @type {[Preferences["palette"], string][]} */
const PALETTES = [
  ["graphite", "settings.palette.graphite"],
  ["atlantic", "settings.palette.atlantic"],
  ["copper", "settings.palette.copper"],
  ["petrol", "settings.palette.petrol"],
];
/** @type {[Preferences["diffTool"], string][]} */
const TOOLS = [["xcode", "Xcode FileMerge"], ["fastra", "Fastra"], ["bbedit", "BBEdit"]];
/** @type {["localFolderSizes", "networkDiscovery", "restoreSession", "verifyFtpUploads"]} */
const CHECKBOX_SETTINGS = ["localFolderSizes", "networkDiscovery", "restoreSession", "verifyFtpUploads"];
/** @type {Record<"icon" | "diff-tool" | "palette", "icon" | "diffTool" | "palette">} */
const RADIO_PREFERENCES = { palette: "palette", icon: "icon", "diff-tool": "diffTool" };

/** @param {EventTarget | null} target @returns {Partial<Preferences> | undefined} */
function patchFromControl(target) {
  if (target instanceof HTMLSelectElement) {
    const { value } = target;
    if (target.dataset.setting === "language" && (value === "auto" || value === "de" || value === "en")) {
      return { language: value };
    }
    if (target.dataset.setting === "theme" && (value === "auto" || value === "light" || value === "dark")) {
      return { theme: value };
    }
    if (target.dataset.setting === "byteUnits" && (value === "decimal" || value === "binary")) {
      return { byteUnits: value };
    }
  }
  if (!(target instanceof HTMLInputElement)) return;
  if (target.type === "checkbox") {
    if (target.hasAttribute("data-automatic-updates")) {
      setAutomaticUpdates(target.checked);
      return;
    }
    const field = CHECKBOX_SETTINGS.find(key => key === target.dataset.setting);
    if (field) return { [field]: target.checked };
  }
  if (target.name === "palette") {
    const choice = PALETTES.find(([id]) => id === target.value);
    if (choice) return { palette: choice[0] };
  }
  if (target.name === "icon") {
    const choice = ICONS.find(([id]) => id === target.value);
    if (choice) return { icon: choice[0] };
  }
  if (target.name === "diff-tool") {
    const choice = TOOLS.find(([id]) => id === target.value);
    if (choice) return { diffTool: choice[0] };
  }
}

/** @param {SettingsCallbacks} callbacks */

export function createSettingsUi({
  applyByteUnits, applyLocalFolderSizes, applyNetworkDiscovery, applyTheme,
  rememberWindow, legacyPreferences, storageActions, showError,
}) {
  /** @type {PreferencesSnapshot | null} */
  let snapshot = null;
  /** @type {DiffToolAvailability[]} */
  let statuses = [];
  /** @type {ReturnType<typeof showOwnedModal> | null} */
  let modalToken = null;
  let opening = false;
  let rememberTimer = 0;
  // Bis der Start die gespeicherte aktive Pane übernommen hat, darf kein
  // Zwischenstand gespeichert werden; siehe `startRemembering`.
  let rememberEnabled = false;

  /** @param {PreferencesSnapshot} next */
  function accept(next) {
    // Die Revision wächst unter der Backend-Mutex streng monoton. Nur auf
    // Ungleichheit zu prüfen genügt deshalb nicht: Trifft die eigene, ältere
    // Antwort nach einem Ereignis aus einem anderen Fenster ein, würde dieses
    // Fenster auf den überholten Stand zurückspringen.
    if (!next || (snapshot && next.revision <= snapshot.revision)) return;
    const previous = snapshot?.preferences;
    snapshot = next;
    // Bei einem Lesefehler trägt der Snapshot die Vorgabewerte, nicht die Wahl des
    // Nutzers — das Backend kann sie ja gerade nicht lesen. Sie anzuwenden hieße,
    // sie über `applyTheme` und die drei anderen Wege in genau die lokalen
    // Schlüssel zu schreiben, die dann die letzte Kopie dieser Wahl sind. Der
    // Dialog zeigt sie weiterhin an; ändern lässt sich dort ohnehin nichts,
    // solange das Backend jeden Schreibversuch mit demselben Fehler ablehnt.
    if (!snapshot.loadError) apply(snapshot.preferences, previous);
    // Kein Neuaufbau des Dialogs: `innerHTML` würde das gerade bediente Select oder
    // Radio samt Tastaturfokus verwerfen. Nur die Werte werden nachgezogen — auch
    // bei einer Änderung aus einem anderen Fenster.
    if (modalToken) syncBody();
  }

  /** @param {Preferences} preferences @param {Preferences | null} [previous] */
  function apply(preferences, previous = null) {
    if (!preferences) return;
    // Theme-Boot und frühe Spaltenmessung lesen weiterhin die bisherigen lokalen
    // Schlüssel. Sie spiegeln den Backendwert, damit der nächste Start nicht kurz
    // mit einem veralteten Theme oder Einheitenkürzel zeichnet.
    if (!previous || preferences.palette !== previous.palette) setPalette(preferences.palette);
    if (!previous || preferences.theme !== previous.theme) {
      applyTheme(preferences.theme, true);
    }
    if (!previous || preferences.byteUnits !== previous.byteUnits) {
      applyByteUnits(preferences.byteUnits, true);
    }
    if (!previous || preferences.localFolderSizes !== previous.localFolderSizes) {
      applyLocalFolderSizes(preferences.localFolderSizes, true);
    }
    if (!previous || preferences.networkDiscovery !== previous.networkDiscovery) {
      applyNetworkDiscovery(preferences.networkDiscovery, true);
    }
  }

  /** @param {Partial<Preferences>} patch */
  async function update(patch) {
    try {
      accept(await updateDesktopPreferences(patch));
    } catch (error) {
      // Menübefehle stellen Theme und Einheit für direkte Rückmeldung zunächst
      // optimistisch dar. Ein Schreibfehler setzt sie auf den bestätigten Stand.
      if (snapshot && !snapshot.loadError) {
        // Nur Felder des fehlgeschlagenen Patches zurückspiegeln. Ohne diesen
        // Vergleich würden unbeteiligte bestätigte Werte erneut in localStorage
        // geschrieben; bei einem Lesefehler sind selbst die Snapshotwerte bloße
        // Vorgaben und dürfen die letzte lokale Nutzerwahl gar nicht berühren.
        apply(snapshot.preferences, { ...snapshot.preferences, ...patch });
      }
      // Auch die Bedienelemente zurückziehen: Sonst zeigt der offene Dialog
      // weiterhin den abgelehnten Wert, während Anzeige und gespeicherter Stand
      // längst wieder der alte sind.
      if (modalToken) syncBody();
      showError(t("settings.title"), error);
    }
  }

  /**
   * @param {Preferences["diffTool"]} id
   * @param {string} label
   * @param {boolean} checked
   * @param {boolean} disabled
   * @param {string} detail
   */
  function option(id, label, checked, disabled, detail) {
    return `<label class="settings-tool${disabled ? " disabled" : ""}">
      <input type="radio" name="diff-tool" value="${id}" ${checked ? "checked" : ""} ${disabled ? "disabled" : ""}>
      <span><strong>${escapeHtml(label)}</strong><small>${escapeHtml(detail)}</small></span></label>`;
  }

  function renderBody() {
    const body = $("#modal-body");
    if (!(body instanceof HTMLElement) || !snapshot) return;
    const p = snapshot.preferences;
    const lang = p.language || "auto";
    body.innerHTML = `<div class="settings-sections">
      <fieldset><legend>${escapeHtml(t("settings.section.appearance"))}</legend>
        <label>${escapeHtml(t("settings.theme.label"))} <select data-setting="theme">
          <option value="auto" ${p.theme === "auto" ? "selected" : ""}>${escapeHtml(t("settings.theme.auto"))}</option>
          <option value="light" ${p.theme === "light" ? "selected" : ""}>${escapeHtml(t("settings.theme.light"))}</option>
          <option value="dark" ${p.theme === "dark" ? "selected" : ""}>${escapeHtml(t("settings.theme.dark"))}</option>
        </select></label>
        <label>${escapeHtml(t("settings.language.label"))} <select data-setting="language">
          <option value="auto" ${lang === "auto" ? "selected" : ""}>${escapeHtml(t("settings.language.auto"))}</option>
          <option value="de" ${lang === "de" ? "selected" : ""}>${escapeHtml(t("settings.language.de"))}</option>
          <option value="en" ${lang === "en" ? "selected" : ""}>${escapeHtml(t("settings.language.en"))}</option>
        </select></label>
        <small class="settings-restart-note" data-language-restart-note ${snapshot.languageRestartRequired ? "" : "hidden"}>${escapeHtml(t("settings.language.restartNotice"))}</small>
        <span class="settings-group-label" id="settings-palette-label">${escapeHtml(t("settings.palette.label"))}</span>
        <div class="icon-choices palette-choices" role="radiogroup" aria-labelledby="settings-palette-label">${PALETTES.map(([id, key]) => `
          <label class="icon-choice"><input type="radio" name="palette" value="${id}" ${p.palette === id ? "checked" : ""}>
            <span class="palette-sample" data-palette="${id}" aria-hidden="true"></span>
            <span>${escapeHtml(t(key))}</span></label>`).join("")}</div>
        <span class="settings-group-label" id="settings-icon-label">${escapeHtml(t("settings.icon.label"))}</span>
        <div class="icon-choices" role="radiogroup" aria-labelledby="settings-icon-label">${ICONS.map(([id, key]) => `
          <label class="icon-choice"><input type="radio" name="icon" value="${id}" ${p.icon === id ? "checked" : ""}>
            <img src="icons/preview/${id}.png" alt=""><span>${escapeHtml(t(key))}</span></label>`).join("")}</div>
        <small>${escapeHtml(t("settings.icon.note"))}</small>
        <span class="settings-group-label" id="wing-label">${escapeHtml(t("work.wingTitle"))}</span>
        <div id="wing-choices" role="radiogroup" aria-labelledby="wing-label"></div>
      </fieldset>
      <details class="toolbar-settings">
        <summary>${escapeHtml(t("settings.toolbar.summary"))}</summary>
        <div id="toolbar-editor"></div>
      </details>
      <fieldset><legend>${escapeHtml(t("settings.section.files"))}</legend>
        <label>${escapeHtml(t("settings.byteUnits.label"))} <select data-setting="byteUnits">
          <option value="decimal" ${p.byteUnits === "decimal" ? "selected" : ""}>${escapeHtml(t("settings.byteUnits.decimal"))}</option>
          <option value="binary" ${p.byteUnits === "binary" ? "selected" : ""}>${escapeHtml(t("settings.byteUnits.binary"))}</option>
        </select></label>
        <label><input type="checkbox" data-setting="localFolderSizes" ${p.localFolderSizes ? "checked" : ""}> ${escapeHtml(t("settings.localFolderSizes"))}</label>
        <label><input type="checkbox" data-setting="networkDiscovery" ${p.networkDiscovery ? "checked" : ""}> ${escapeHtml(t("settings.networkDiscovery"))}</label>
        ${supportsAutomaticUpdates() ? `<label><input type="checkbox" data-automatic-updates
          ${automaticUpdatesEnabled() ? "checked" : ""}> ${escapeHtml(t("settings.automaticUpdates"))}</label>` : ""}
        <label><input type="checkbox" data-setting="verifyFtpUploads" ${p.verifyFtpUploads ? "checked" : ""}> ${escapeHtml(t("settings.verifyFtpUploads"))}</label>
        <small>${escapeHtml(t("settings.verifyFtpUploads.note"))}</small>
      </fieldset>
      ${storageActions ? `<details class="settings-storage">
        <summary>${escapeHtml(t("settings.storage.title"))}</summary>
        <p class="quarantine-meta">${escapeHtml(t("settings.storage.scope"))}</p>
        <div class="storage-overview"></div>
        <p role="status" class="storage-status"></p>
        <button class="btn ghost small" type="button" data-storage-refresh>${escapeHtml(t("syncui.common.refresh"))}</button>
      </details>` : ""}
      <fieldset><legend>${escapeHtml(t("settings.section.session"))}</legend>
        <label><input type="checkbox" data-setting="restoreSession" ${p.restoreSession ? "checked" : ""}> ${escapeHtml(t("settings.restoreSession"))}</label>
        <small>${escapeHtml(t("settings.restoreSession.note"))}</small>
      </fieldset>
      <fieldset><legend>${escapeHtml(t("settings.section.diff"))}</legend>${TOOLS.map(([id, label]) => {
        const item = statuses.find(item => item.id === id) || { available: false, detail: t("settings.diff.checking") };
        return option(id, label, p.diffTool === id, !item.available, item.detail);
      }).join("")}</fieldset>
    </div>
    <nav class="settings-links" aria-label="${escapeHtml(t("settings.links.aria"))}">
      <a href="https://github.com/DanielMuellerIR/Doppeldecker/issues" data-project-page="support">${escapeHtml(t("settings.links.support"))}</a>
      <a href="https://dm0.de/impressum.html" data-project-page="imprint">${escapeHtml(t("settings.links.imprint"))}</a>
      <a href="https://dm0.de/datenschutz.html#doppeldecker" data-project-page="privacy">${escapeHtml(t("settings.links.privacy"))}</a>
    </nav>`;
    renderWingChoices(body.querySelector("#wing-choices"));
    renderToolbarEditor(body.querySelector("#toolbar-editor"));
    const storage = body.querySelector("details.settings-storage");
    if (storageActions && storage instanceof HTMLDetailsElement) {
      bindStorageSettings(storage, { ...storageActions, parentToken: () => modalToken, closeSettings: close, resyncSettings: syncBody });
    }
    body.querySelector(".settings-links")?.addEventListener("click", event => {
      if (!(event.target instanceof Element)) return;
      const link = event.target.closest("[data-project-page]");
      if (!(link instanceof HTMLAnchorElement)) return;
      const page = link.dataset.projectPage;
      if (page !== "support" && page !== "imprint" && page !== "privacy") return;
      event.preventDefault();
      /** @type {{page: "support" | "imprint" | "privacy"}} */
      const request = { page };
      void invoke("open_project_page", request)
        .catch(error => showError(t("settings.links.aria"), error));
    });
    body.onchange = event => {
      const patch = patchFromControl(event.target);
      if (patch) void update(patch);
    };
  }

  /** Zieht die Steuerelemente eines offenen Dialogs auf den Snapshot nach,
   * ohne das DOM neu zu bauen. */
  function syncBody() {
    const body = $("#modal-body");
    if (!(body instanceof HTMLElement) || !snapshot) return;
    const p = snapshot.preferences;
    for (const control of body.querySelectorAll("[data-setting]")) {
      if (control instanceof HTMLInputElement) {
        const field = CHECKBOX_SETTINGS.find(key => key === control.dataset.setting);
        if (field) control.checked = p[field];
      } else if (control instanceof HTMLSelectElement) {
        const field = control.dataset.setting;
        if (field === "language" || field === "theme" || field === "byteUnits") {
          const value = p[field] ?? (field === "byteUnits" ? "decimal" : "auto");
          if (control.value !== value) control.value = value;
        }
      }
    }
    const restartNote = body.querySelector("[data-language-restart-note]");
    if (restartNote instanceof HTMLElement) {
      restartNote.hidden = !snapshot.languageRestartRequired;
    }
    for (const [name, preference] of Object.entries(RADIO_PREFERENCES)) {
      for (const radio of body.querySelectorAll(`input[name="${name}"]`)) {
        if (radio instanceof HTMLInputElement) radio.checked = radio.value === p[preference];
      }
    }
  }

  function close() {
    if (modalToken && hideModal(modalToken)) modalToken = null;
  }

  async function open(customizeToolbar = false) {
    // Der Menüeintrag „Einstellungen …" ist auch bei offenem Dialog erreichbar.
    // Ein zweiter Durchlauf würde `modalToken` durch das Token eines nur
    // eingereihten Leases ersetzen; danach schlösse weder „Fertig" noch Escape den
    // sichtbaren Dialog, und das Fenster bliebe bis zum Schließen unbedienbar.
    // Auch während der asynchronen Abfragen darf nur ein Öffnen laufen.
    if (modalToken || opening) return;
    opening = true;
    try {
      const [current, found] = await Promise.all([
        desktopPreferences(), diffToolStatus(),
      ]);
      accept(current);
      statuses = found;
    } catch (error) {
      showError(t("settings.title"), error);
      return;
    } finally {
      opening = false;
    }
    modalToken = showOwnedModal("settings", () => {
      const modal = $("#modal .modal");
      const title = $("#modal-title");
      if (modal) modal.className = "modal settings-modal";
      if (title) title.textContent = t("settings.title");
      renderBody();
      const buttons = $("#modal .modal-buttons");
      buttons?.replaceChildren();
      const done = document.createElement("button");
      done.type = "button"; done.className = "btn primary"; done.textContent = t("settings.done");
      done.addEventListener("click", close); buttons?.appendChild(done);
      const details = document.querySelector("details.toolbar-settings");
      if (customizeToolbar && details instanceof HTMLDetailsElement) {
        details.open = true;
        requestAnimationFrame(() => details.scrollIntoView({ block: "start" }));
        return { focusTarget: details.querySelector("summary"), onEscape: close };
      }
      return { focusTarget: $("#modal-body select"), onEscape: close };
    });
  }

  function rememberSoon() {
    if (!rememberEnabled) return;
    clearTimeout(rememberTimer);
    rememberTimer = window.setTimeout(rememberWindow, 250);
  }

  /** Erst nach dem vollständigen Start aufrufen. Während der Start-Listings hat
   * `activeSide` noch den Vorgabewert „links"; ein früher `remember_window`
   * überschriebe die gespeicherte aktive Pane, bevor `restored_active_side` sie
   * gelesen hat. Der erste Stand wird hier bewusst sofort erfasst. */
  function startRemembering() {
    rememberEnabled = true;
    rememberSoon();
  }

  async function init() {
    // Listener zuerst anmelden, danach frisch lesen, damit Änderungen anderer
    // Fenster zwischen erstem Startabruf und Listener-Start nicht verloren gehen.
    await listenDesktopPreferences(accept);
    const initial = await desktopPreferences();
    // Die bisherigen globalen Werte lagen pro Fenster in localStorage. Beim ersten
    // Start mit der Backend-Datei übernehmen wir sie einmal, statt eine vorhandene
    // Wahl auf die neuen Vorgaben zurückzusetzen. Scheitert das Schreiben (etwa
    // ein nicht beschreibbarer Konfigurationsordner), bleibt es beim gelesenen
    // Stand: Die Migration darf den Pane-Start nicht blockieren.
    let migrated = initial;
    if (initial.needsMigration && !initial.loadError) {
      const legacy = legacyPreferences();
      try {
        migrated = await updateDesktopPreferences(legacy, true);
      } catch (error) {
        // Noch nicht gespeicherte Vorgaben dürfen die letzte lokale Nutzerwahl
        // nicht verdrängen. Ein späterer Start kann genau diese Werte erneut migrieren.
        migrated = { ...initial, preferences: { ...initial.preferences, ...legacy } };
        showError(t("settings.title"), error);
      }
    }
    accept(migrated);
    if (snapshot?.loadError) showError(t("settings.title"), snapshot.loadError);
    const current = currentTauriWindow();
    if (current) {
      await Promise.all([current.onMoved(rememberSoon), current.onResized(rememberSoon)]);
    }
  }

  return { init, open, rememberSoon, set: update, startRemembering };
}

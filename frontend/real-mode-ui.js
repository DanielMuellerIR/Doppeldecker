import { confirmContentSync, contentSyncPlanPresentation, identityDisplay } from "./content-sync-ui.js";
import { fingerprint } from "./connections-ui.js";
import { hideModal, showOwnedModal } from "./modal.js";
import { syncExclusionReportHtml } from "./plan-view.js";
import { remoteSyncCommands } from "./provider-command-names.js";
import { invoke } from "./tauri-api.js";
import { $, digestHex, escapeHtml, fmtTransferBytes } from "./ui-utils.js";

function stableKey(value) {
  if (Array.isArray(value)) return `[${value.map(stableKey).join(",")}]`;
  if (value && typeof value === "object") {
    return `{${Object.keys(value).sort().map(key => `${JSON.stringify(key)}:${stableKey(value[key])}`).join(",")}}`;
  }
  return JSON.stringify(value);
}


function mountSummary(identity) {
  if (!identity?.mount) {
    const server = identity?.server || {};
    if (server.transport_security === "plaintext") {
      return `FTP unverschlüsselt · Sitzung ${identity?.session_generation || "?"}`;
    }
    if (server.certificate) {
      const label = server.origin ? "WebDAV" : "FTPS";
      return `${label} · Zertifikat ${fingerprint(server.certificate.sha256)} · Sitzung ${identity?.session_generation || "?"}`;
    }
    if (server.server_guid) {
      return `SMB ${Number(server.dialect || 0).toString(16)} · GUID ${digestHex(server.server_guid)} · Signing + Verschlüsselung aktiv · Sitzung ${identity?.session_generation || "?"}`;
    }
    return `SFTP ${server.sftp_version || "?"} · Hostkey ${server.host_key ? fingerprint(server.host_key.sha256) : "?"} · Sitzung ${identity?.session_generation || "?"}`;
  }
  const mount = identity.mount;
  const volume = mount.volume_id ? ` · Volume ${digestHex(mount.volume_id)}` : "";
  return `${mount.fs_type} · Mount ${mount.mount_id}${volume} · Flags 0x${Number(mount.mount_flags).toString(16)}`;
}

/** @typedef {import("./real-mode-wire.js").RemoteSyncContext} RemoteSyncContext */
/** @typedef {import("./real-mode-wire.js").RemoteSyncPreparationRequest} RemoteSyncPreparationRequest */
/** @typedef {import("./real-mode-wire.js").PreparedRemoteSyncWire} PreparedRemoteSyncWire */
/** @typedef {import("./real-mode-wire.js").PreparedRealModeWire} PreparedRealModeWire */
/** @typedef {import("./real-mode-wire.js").RealRunPreviewWire} RealRunPreviewWire */
/** @typedef {import("./real-mode-wire.js").ContentSyncPreviewWire} ContentSyncPreviewWire */
/** @typedef {import("./local-sync-wire.js").SyncOptionsWire} SyncOptionsWire */

/** @param {{protocol: string, source?: {provider: string}}} remote */
export function isStrictWebDavSource(remote) {
  return remote.protocol === "webdav"
    || (remote.protocol === "provider" && remote.source?.provider === "webdav");
}

/**
 * @param {RemoteSyncContext} remote
 * @param {SyncOptionsWire} options
 * @returns {RemoteSyncPreparationRequest}
 */
function remotePreparationRequest(remote, options) {
  const { protocol } = remote;
  if (protocol === "content" && remote.skipLocalBackup) {
    return { protocol, request: { source: remote.source, target: remote.target, options, skipLocalBackup: true } };
  }
  if (protocol === "content" || protocol === "provider") {
    return { protocol, request: { source: remote.source, target: remote.target, options } };
  }
  const { profileId, profileRevision, direction, localRoot, remoteRoot } = remote;
  return { protocol, request: { profileId, profileRevision, direction, localRoot, remoteRoot, options } };
}

/**
 * @param {RemoteSyncPreparationRequest} preparation
 * @returns {Promise<PreparedRemoteSyncWire>}
 */
async function prepareRemote({ protocol, request }) {
  if (protocol === "content") {
    return { protocol, preview: await invoke("prepare_content_sync", { request }) };
  }
  if (protocol === "provider") {
    return { protocol, preview: await invoke("prepare_provider_sync", { request }) };
  }
  return { protocol, preview: await invoke(remoteSyncCommands(protocol).prepare, { request }) };
}

/** Verwaltet ausschließlich den sichtbaren Realmodus-Assistenten und dessen
 * kurzlebigen Frontendzustand. Das nicht serialisierbare Permit bleibt im Backend.
 * @param {{
 * currentSourceTarget: () => {source: string, target: string},
 * dockRevision?: () => number, syncScope: () => string, endProgress: () => void,
 * ensureContentHash: () => void, mode: () => import("./local-sync-wire.js").SyncModeWire,
 * onProgressStart: (plan: import("./local-sync-wire.js").SyncPlanWire) => void,
 * remoteSyncContext: () => RemoteSyncContext | null, running: () => boolean,
 * showDock: (message: string, options: {closable?: boolean}) => void,
 * showError: (title: string, error: unknown) => void,
 * showPlan: (plan: import("./local-sync-wire.js").SyncPlanWire, options?: {permanentRemovals?: boolean | null}) => void,
 * syncOptions: () => SyncOptionsWire,
 * }} dependencies
 */
export function createRealModeUi({
  currentSourceTarget,
  dockRevision = () => 0,
  syncScope,
  endProgress,
  ensureContentHash,
  mode,
  onProgressStart,
  remoteSyncContext,
  running,
  showDock,
  showError,
  showPlan,
  syncOptions,
}) {
  let available = false;
  /** @type {PreparedRealModeWire | null} */
  let prepared = null;
  /** @type {string | null} */
  let preparedKey = null;
  let runActive = false;
  /** @type {ReturnType<typeof setInterval> | null} */
  let bannerTimer = null;
  /** @type {string | null} */
  let preparedScope = null;
  let preparationRevision = 0;
  /** @type {Promise<unknown>} */
  let preparationTail = Promise.resolve();
  let starting = false;

  // Vorbereitung, Dialog und Discard teilen einen Besitzer. Ein Discard einer
  // verspäteten Antwort muss fertig sein, bevor die nächste Vorbereitung beginnt.
  /** @template T @param {() => T | PromiseLike<T>} action */
  function withPreparation(action) {
    const result = preparationTail.then(action);
    preparationTail = result.catch(() => {});
    return result;
  }

  /** @template T @param {() => T | PromiseLike<T>} action */
  function withStart(action) {
    if (starting || running()) return;
    starting = true;
    return withPreparation(action).finally(() => { starting = false; });
  }

  function currentAction() {
    const scope = syncScope();
    const revision = preparationRevision;
    return () => scope === syncScope() && revision === preparationRevision;
  }

  /** @param {() => boolean} current */
  async function checkCurrent(current) {
    if (current()) return true;
    await discardPrepared();
    return false;
  }

  function hideBanner() {
    if (bannerTimer) clearInterval(bannerTimer);
    bannerTimer = null;
    $("#real-mode-banner").hidden = true;
  }

  function discard() {
    preparationRevision += 1;
    return withPreparation(discardPrepared);
  }

  async function discardPrepared() {
    if (!prepared || runActive) return;
    const command = prepared.protocol ? remoteSyncCommands(prepared.protocol).discard : "discard_real_sync";
    try {
      await invoke(command);
      prepared = null;
      preparedKey = null;
      preparedScope = null;
      hideBanner();
    } catch (_) {
      // Ein Busy-/Transportfehler beweist nicht, dass das Backend-Permit fort ist.
      // Der sichtbare Zustand bleibt deshalb für Retry oder erneutes Discard erhalten.
    }
  }

  /** @param {RealRunPreviewWire | ContentSyncPreviewWire} preview */
  function showBanner(preview, active = false) {
    if (bannerTimer) clearInterval(bannerTimer);
    const banner = $("#real-mode-banner");
    const target = preview.target_root || identityDisplay(preview.target_identity);
    const render = () => {
      const remaining = Math.max(0, Math.ceil((Number(preview.expires_unix_ms ?? preview.expires_at_unix_ms) - Date.now()) / 1000));
      const time = active
        ? "Permit wird einmalig verbraucht"
        : `noch ${Math.floor(remaining / 60)}:${String(remaining % 60).padStart(2, "0")}`;
      banner.textContent = `REALMODUS ${active ? "AKTIV" : "VORBEREITET"} · ${preview.options.mode} · Ziel ${target} · ${time}`;
      banner.hidden = false;
      if (!active && remaining === 0) {
        discard();
        showDock("<span class=\"pill delete\">Realmodus abgelaufen</span>Bitte vollständige Vorprüfung wiederholen.", { closable: true });
      }
    };
    render();
    if (!active) bannerTimer = setInterval(render, 1000);
  }

  /** @param {boolean} value */
  function setAvailable(value) {
    available = Boolean(value);
    const button = $("#btn-real");
    button.disabled = !available;
    if (!available) button.title = "Im markierten Testmodus absichtlich getrennt und deaktiviert";
  }

  function finishActive() {
    if (!runActive) return;
    // Das Terminalevent beweist, dass der Backendstart angenommen und die
    // Einmalvorbereitung verbraucht wurde. Es kann noch vor der Auflösung des
    // Invoke-Promises eintreffen; deshalb muss auch dieser Pfad den gehaltenen
    // Frontendverweis löschen, bevor das Schließen des Sync-Modus `discard` ruft.
    prepared = null;
    preparedKey = null;
    preparedScope = null;
    runActive = false;
    hideBanner();
  }

  /** @param {RemoteSyncContext} remote */
  function prepareRemotePreview(remote) {
    if (remote.protocol !== "content" && (mode() !== "AddOnly" || isStrictWebDavSource(remote))) {
      ensureContentHash();
    }
    const current = currentAction();
    return withPreparation(async () => {
      if (!current()) return;
      await discardPrepared();
      if (prepared) throw new Error("Die vorige Backendvorbereitung konnte nicht verworfen werden");
      if (!current()) return;
      const scope = syncScope();
      const request = remotePreparationRequest(remote, syncOptions());
      const next = await prepareRemote(request);
      prepared = next;
      preparedKey = stableKey(request);
      preparedScope = scope;
      if (!await checkCurrent(current)) return;
      showBanner(next.preview);
      showPlan(next.preview.plan, next.protocol === "content" ? contentSyncPlanPresentation(next.preview) : {});
      return next.preview;
    });
  }

  /** @param {RemoteSyncContext} remote */
  function runRemote(remote) {
    if (remote.protocol !== "content" && (mode() !== "AddOnly" || isStrictWebDavSource(remote))) {
      ensureContentHash();
    }
    const current = currentAction();
    return withStart(() => runRemoteCurrent(remote, current));
  }

  /** @param {RemoteSyncContext} remote @param {() => boolean} current */
  async function runRemoteCurrent(remote, current) {
    if (running() || !current()) return;
    const protocol = remote.protocol;
    const scope = syncScope();
    const label = protocol === "content" ? "Dateisync" : protocol === "provider" ? "REMOTE↔REMOTE" : protocol.toUpperCase();
    const identityCheck = protocol === "sftp"
      ? "Hostkey"
      : protocol === "ftps"
        ? "FTP-/FTPS-Transportstatus, Provideridentität und Datenkanal"
        : protocol === "webdav"
          ? "Zertifikat-Pin, HTTPS-Origin und starke ETags"
          : protocol === "smb"
            ? "Server-GUID-Pin, SMB 3.1.1, Signing und Verschlüsselung"
            : "beide öffentlichen Provideridentitäten, Capabilities und vollständige Listings";
    showDock(`<span class="pill delete">${label}-Sicherheitsprüfung</span>${identityCheck}, Provideridentität und vollständige Listings werden gebunden …`, {});
    const request = remotePreparationRequest(remote, syncOptions());
    const actionKey = stableKey(request);
    let next = preparedKey === actionKey && prepared?.protocol === protocol
      && preparedScope === syncScope() ? prepared : null;
    if (!next) {
      await discardPrepared();
      if (prepared) {
        return showError(`${label} gesperrt`, new Error("Die vorige Backendvorbereitung konnte nicht verworfen werden"));
      }
      if (!current()) return;
      try {
        next = await prepareRemote(request);
      } catch (error) {
        return showError(`${label} gesperrt`, error);
      }
      prepared = next;
      preparedKey = actionKey;
      preparedScope = scope;
    }
    if (!await checkCurrent(current)) return;
    showBanner(next.preview);
    showPlan(next.preview.plan, next.protocol === "content" ? contentSyncPlanPresentation(next.preview) : {});
    if (!next.preview.plan.actions.length) {
      await discardPrepared();
      return;
    }
    const confirmation = next.protocol === "content"
      ? { protocol: next.protocol, effects: await confirmContentSync(next.preview), digest: next.preview.digest }
      : { protocol: next.protocol, effects: await confirmationModal(next.preview, `${label}-Sync ausführen`) };
    if (!await checkCurrent(current)) return;
    if (!confirmation.effects) {
      await discardPrepared();
      return showDock(`<span class="pill none">${label}-Lauf verworfen</span>Es wurde nichts verändert.`, { closable: true });
    }
    if (confirmation.protocol === "content") {
      try {
        const presentation = dockRevision();
        await invoke("enqueue_content_sync", { ...confirmation.effects, preparationDigest: confirmation.digest });
        prepared = null; preparedKey = null; preparedScope = null; hideBanner();
        if (current() && dockRevision() === presentation) {
          showDock('<span class="pill copy">Eingereiht</span>Dateisync wartet in der Fensterqueue.', { closable: true });
        }
        return true;
      } catch (error) { showError("Dateisync", error); return; }
    }
    runActive = true;
    showBanner(next.preview, true);
    onProgressStart(next.preview.plan);
    try {
      await invoke(remoteSyncCommands(confirmation.protocol).start, confirmation.effects);
      prepared = null;
      preparedKey = null;
      preparedScope = null;
    } catch (error) {
      runActive = false;
      showBanner(next.preview);
      endProgress();
      $("#progress").hidden = true;
      showError(`${label}-Fehler`, error);
    }
  }

  /**
   * @param {RealRunPreviewWire} preview
   * @returns {Promise<{effectsConfirmed: true} | null>}
   */
  function confirmationModal(preview, title = "Sync ausführen") {
    return new Promise(resolve => {
      showOwnedModal("real-mode", leaseToken => {
      const modal = $("#modal .modal");
      modal.classList.remove("quarantine-modal");
      modal.classList.add("real-mode-modal");
      $("#modal-title").textContent = title;
      const source = preview.source_identity.identity;
      const target = preview.target_identity.identity;
      const impact = preview.impact;
      const restoreText = preview.restore_probe_ok
        ? "bestanden"
        : (preview.options.mode === "AddOnly" ? "für AddOnly nicht nötig" : "fehlgeschlagen");
      const spaceText = impact.available_bytes_known
        ? `${fmtTransferBytes(impact.required_available_bytes)} benötigt / ${fmtTransferBytes(impact.available_bytes)} verfügbar`
        : `${fmtTransferBytes(impact.required_available_bytes)} benötigt / Provider meldet keine verlässliche Quota`;
      const warningsHtml = (preview.scope_warnings || []).map(warning => `<p class="real-warning">${escapeHtml(warning)}</p>`).join("");
      const capabilities = preview.provider_capabilities;
      const capabilityHtml = capabilities
        ? `<div class="real-card"><strong>Verbindungsfähigkeiten</strong><small>` +
          `AddOnly ${capabilities.add_only ? "verfügbar" : "gesperrt"} · ` +
          `Update ${capabilities.update ? "verfügbar" : "gesperrt"} · ` +
          `Mirror ${capabilities.mirror ? "verfügbar" : "gesperrt"} · ` +
          `Sicherung ${capabilities.quarantine_verified ? "geprüft" : "nicht geprüft"} · ` +
          `Verzeichnis-Dauerhaftigkeit ${capabilities.durable_directory_flush ? "geprüft" : "nicht belegt"}` +
          `</small></div>`
        : "";
      $("#modal-body").innerHTML = `
        <p>Dieser Sync verändert Dateien. Richtung, Bestand und Plan werden unmittelbar vor dem Start erneut geprüft.</p>
        ${warningsHtml}
        <div class="real-grid">
          <div class="real-card"><strong>Quelle</strong><code title="${escapeHtml(identityDisplay(preview.source_identity))}">${escapeHtml(identityDisplay(preview.source_identity))}</code><small>${escapeHtml(mountSummary(source))} · ${preview.source_listing.entries_seen} Einträge vollständig</small></div>
          <div class="real-card"><strong>Ziel</strong><code title="${escapeHtml(identityDisplay(preview.target_identity))}">${escapeHtml(identityDisplay(preview.target_identity))}</code><small>${escapeHtml(mountSummary(target))} · ${preview.target_listing.entries_seen} Einträge vollständig</small></div>
          <div class="real-card"><strong>Wirkung</strong><small>${impact.new_files} neu (${fmtTransferBytes(impact.new_bytes)}) · ${impact.replacements} ersetzen (${fmtTransferBytes(impact.replacement_old_bytes)} gesichert) · ${impact.quarantine_entries} entfernen und sichern (${fmtTransferBytes(impact.quarantine_bytes)})</small></div>
          <div class="real-card"><strong>Schutzprüfungen</strong><small>Listing Quelle/Ziel vollständig · Restore-Probe ${restoreText} · Platz ${spaceText}</small></div>
          ${capabilityHtml}
        </div>
        ${syncExclusionReportHtml(preview.plan)}
        <div class="real-card"><strong>Plan-Digest</strong><code>${digestHex(preview.plan_digest)}</code></div>
`;
      $("#modal-body").onclick = null;
      const bar = $("#modal .modal-buttons");
      bar.innerHTML = "";
      const cancel = document.createElement("button");
      cancel.className = "btn ghost";
      cancel.textContent = "Vorbereitung verwerfen";
      const start = document.createElement("button");
      start.className = "btn danger";
      start.textContent = preview.plan.delete_count > 0 ? "Entfernen und Sichern bestätigen"
        : impact.replacements > 0 ? "Ersetzungen bestätigen und starten" : "Sync starten";
      bar.append(cancel, start);
      let finished = false;
      const finish = value => {
        if (finished || !leaseToken || !hideModal(leaseToken)) return;
        finished = true;
        if ($("#modal").hidden) modal.classList.remove("real-mode-modal");
        resolve(value);
      };
      cancel.addEventListener("click", () => finish(null));
      start.addEventListener("click", () => finish({ effectsConfirmed: true }));
      return { focusTarget: cancel, onEscape: () => finish(null) };
      });
    });
  }

  function run() {
    if (running()) return;
    const remote = remoteSyncContext();
    if (remote?.error) return showError("Remote gesperrt", new Error(remote.error));
    if (remote) {
      return runRemote(remote);
    }
    const current = currentAction();
    return withStart(() => runLocal(current));
  }

  /** @param {() => boolean} current */
  async function runLocal(current) {
    if (running() || !current()) return;
    const scope = syncScope();
    if (!available) {
      return showDock("<span class=\"pill delete\">Realmodus nicht verfügbar</span>Der markierte Testmodus und der echte Datenmodus sind technisch getrennt.", { closable: true });
    }
    const { source, target } = currentSourceTarget();
    if (!source || !target || source === target) {
      return showDock("<span class=\"pill delete\">Ungültige Wurzeln</span>Quelle und Ziel müssen verschiedene vorhandene Ordner sein.", { closable: true });
    }
    const request = { source, target, options: syncOptions() };
    const compare = request.options.compare === "ContentHash" ? "BLAKE3" : "Größe und Änderungszeit";
    showDock(`<span class="pill delete">Realmodus-Prüfung</span>Vergleich: ${compare}. Prüfe Mounts, Bestand, Speicher und Wiederherstellung …`, {});
    const actionKey = stableKey({ protocol: "local", request });
    let next = preparedKey === actionKey && prepared?.protocol === null
      && preparedScope === syncScope() ? prepared.preview : null;
    if (!next) {
      await discardPrepared();
      if (prepared) {
        return showError("Realmodus gesperrt", new Error("Die vorige Backendvorbereitung konnte nicht verworfen werden"));
      }
      if (!current()) return;
      try {
        next = await invoke("prepare_real_sync", request);
      } catch (error) {
        return showError("Realmodus gesperrt", error);
      }
      prepared = { protocol: null, preview: next };
      preparedKey = actionKey;
      preparedScope = scope;
    }
    if (!await checkCurrent(current)) return;
    showBanner(next);
    showPlan(next.plan);
    const confirmation = await confirmationModal(next);
    if (!await checkCurrent(current)) return;
    if (!confirmation) {
      await discardPrepared();
      return showDock("<span class=\"pill none\">Realmodus verworfen</span>Es wurde nichts an Nutzerdaten verändert.", { closable: true });
    }
    runActive = true;
    showBanner(next, true);
    onProgressStart(next.plan);
    try {
      await invoke("run_real_sync", confirmation);
      prepared = null;
      preparedKey = null;
      preparedScope = null;
    } catch (error) {
      runActive = false;
      showBanner(next);
      endProgress();
      $("#progress").hidden = true;
      showError("Realmodus-Fehler", error);
    }
  }

  return {
    discard,
    finishActive,
    isActive: () => runActive,
    prepareRemotePreview,
    run,
    runRemote,
    setAvailable,
  };
}

import { confirmContentSync, contentSyncPlanPresentation, identityDisplay } from "./content-sync-ui.js";
import { fingerprint } from "./connections-ui.js";
import { t } from "./i18n.js";
import { hideModal, showOwnedModal } from "./modal.js";
import { syncExclusionReportHtml } from "./plan-view.js";
import { boundSyncEndpoint, oneWayRouteHtml } from "./sync-route.js";
import { syncEffectBreakdownHtml, syncStartText } from "./sync-effects.js";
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
    const session = identity?.session_generation || "?";
    if (server.transport_security === "plaintext") {
      return t("syncui.realMode.mount.ftpPlaintext", { session });
    }
    if (server.certificate) {
      const label = server.origin ? "WebDAV" : "FTPS";
      return t("syncui.realMode.mount.tls", { label, fingerprint: fingerprint(server.certificate.sha256), session });
    }
    if (server.server_guid) {
      return t("syncui.realMode.mount.smb", { dialect: Number(server.dialect || 0).toString(16), guid: digestHex(server.server_guid), session });
    }
    return t("syncui.realMode.mount.sftp", { version: server.sftp_version || "?", hostKey: server.host_key ? fingerprint(server.host_key.sha256) : "?", session });
  }
  const mount = identity.mount;
  const volume = mount.volume_id ? ` · Volume ${digestHex(mount.volume_id)}` : "";
  return t("syncui.realMode.mount.local", { fs: mount.fs_type, mountId: mount.mount_id, volume, flags: Number(mount.mount_flags).toString(16) });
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
 * currentSyncRoute?: () => Parameters<typeof oneWayRouteHtml>[2],
 * dockRevision?: () => number, syncScope: () => string, endProgress: () => void,
 * ensureContentHash: () => void, mode: () => import("./local-sync-wire.js").SyncModeWire,
 * onProgressStart: (plan: import("./local-sync-wire.js").SyncPlanWire) => void,
 * remoteSyncContext: () => RemoteSyncContext | null, running: () => boolean,
 * showDock: (message: string, options: {closable?: boolean}) => void,
 * showError: (title: string, error: unknown) => void,
 * showPlan: (plan: import("./local-sync-wire.js").SyncPlanWire, presentation?: object) => void,
 * syncOptions: () => SyncOptionsWire,
 * }} dependencies
 */
export function createRealModeUi({
  currentSourceTarget,
  currentSyncRoute = () => ({}),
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
        ? t("syncui.realMode.banner.permitConsumed")
        : t("syncui.realMode.banner.remaining", { minutes: Math.floor(remaining / 60), seconds: String(remaining % 60).padStart(2, "0") });
      banner.textContent = active
        ? t("syncui.realMode.banner.active", { mode: preview.options.mode, target, time })
        : t("syncui.realMode.banner.prepared", { mode: preview.options.mode, target, time });
      banner.hidden = false;
      if (!active && remaining === 0) {
        discard();
        showDock(`<span class="pill delete">${escapeHtml(t("syncui.realMode.expiredPill"))}</span>${escapeHtml(t("syncui.realMode.expiredDetail"))}`, { closable: true });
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
    if (!available) button.title = t("syncui.realMode.disabledTitle");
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

  function preparedPresentation(preview, route) {
    const endpoint = (identity, listing) => boundSyncEndpoint(identity, "",
      t("syncui.realMode.listingComplete", { mount: mountSummary(identity.identity), count: listing.entries_seen }));
    return {
      routeHtml: oneWayRouteHtml(endpoint(preview.source_identity, preview.source_listing),
        endpoint(preview.target_identity, preview.target_listing), route),
      effects: { savedReplacements: preview.impact.replacements, savedRemovals: preview.plan.delete_count },
      permanentRemovals: false,
    };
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
      if (prepared) throw new Error(t("syncui.realMode.previousDiscardFailed"));
      if (!current()) return;
      const scope = syncScope();
      const route = currentSyncRoute();
      const request = remotePreparationRequest(remote, syncOptions());
      const next = await prepareRemote(request);
      prepared = next;
      preparedKey = stableKey(request);
      preparedScope = scope;
      if (!await checkCurrent(current)) return;
      showBanner(next.preview);
      showPlan(next.preview.plan, next.protocol === "content" ? contentSyncPlanPresentation(next.preview, route)
        : preparedPresentation(next.preview, route));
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
    const label = protocol === "content" ? t("syncui.common.fileSync") : protocol === "provider" ? "REMOTE↔REMOTE" : protocol.toUpperCase();
    const identityCheck = protocol === "sftp"
      ? t("syncui.realMode.identity.sftp")
      : protocol === "ftps"
        ? t("syncui.realMode.identity.ftps")
        : protocol === "webdav"
          ? t("syncui.realMode.identity.webdav")
          : protocol === "smb"
            ? t("syncui.realMode.identity.smb")
            : t("syncui.realMode.identity.other");
    showDock(`<span class="pill delete">${escapeHtml(t("syncui.realMode.securityCheckPill", { label }))}</span>${escapeHtml(t("syncui.realMode.securityCheckDetail", { identityCheck }))}`, {});
    const route = currentSyncRoute();
    const request = remotePreparationRequest(remote, syncOptions());
    const actionKey = stableKey(request);
    let next = preparedKey === actionKey && prepared?.protocol === protocol
      && preparedScope === syncScope() ? prepared : null;
    if (!next) {
      await discardPrepared();
      if (prepared) {
        return showError(t("syncui.realMode.remoteBlockedTitle", { label }), new Error(t("syncui.realMode.previousDiscardFailed")));
      }
      if (!current()) return;
      try {
        next = await prepareRemote(request);
      } catch (error) {
        return showError(t("syncui.realMode.remoteBlockedTitle", { label }), error);
      }
      prepared = next;
      preparedKey = actionKey;
      preparedScope = scope;
    }
    if (!await checkCurrent(current)) return;
    showBanner(next.preview);
    showPlan(next.preview.plan, next.protocol === "content" ? contentSyncPlanPresentation(next.preview, route)
        : preparedPresentation(next.preview, route));
    if (!next.preview.plan.actions.some(action => !action.type.startsWith("Skip"))) {
      await discardPrepared();
      return;
    }
    const confirmation = next.protocol === "content"
      ? { protocol: next.protocol, effects: await confirmContentSync(next.preview, route), digest: next.preview.digest }
      : { protocol: next.protocol, effects: await confirmationModal(next.preview, route, t("syncui.realMode.remoteSyncTitle", { label })) };
    if (!await checkCurrent(current)) return;
    if (!confirmation.effects) {
      await discardPrepared();
      return showDock(`<span class="pill none">${escapeHtml(t("syncui.realMode.remoteDiscardedPill", { label }))}</span>${escapeHtml(t("syncui.realMode.nothingChanged"))}`, { closable: true });
    }
    if (confirmation.protocol === "content") {
      try {
        const presentation = dockRevision();
        await invoke("enqueue_content_sync", { ...confirmation.effects, preparationDigest: confirmation.digest });
        prepared = null; preparedKey = null; preparedScope = null; hideBanner();
        if (current() && dockRevision() === presentation) {
          showDock(`<span class="pill copy">${escapeHtml(t("syncui.common.pillEnqueued"))}</span>${escapeHtml(t("syncui.realMode.contentEnqueuedDetail"))}`, { closable: true });
        }
        return true;
      } catch (error) { showError(t("syncui.common.fileSync"), error); return; }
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
      showError(t("syncui.realMode.remoteErrorTitle", { label }), error);
    }
  }

  /**
   * @param {RealRunPreviewWire} preview
   * @returns {Promise<{effectsConfirmed: true} | null>}
   */
  function confirmationModal(preview, route, title = t("syncui.common.runSyncTitle")) {
    return new Promise(resolve => {
      showOwnedModal("real-mode", leaseToken => {
      const modal = $("#modal .modal");
      modal.classList.remove("quarantine-modal");
      modal.classList.add("real-mode-modal");
      $("#modal-title").textContent = title;
      const presentation = preparedPresentation(preview, route);
      const impact = preview.impact;
      const restoreText = preview.restore_probe_ok
        ? t("syncui.realMode.restore.passed")
        : (preview.options.mode === "AddOnly" ? t("syncui.realMode.restore.notNeeded") : t("syncui.realMode.restore.failed"));
      const spaceText = impact.available_bytes_known
        ? t("syncui.realMode.space.known", { required: fmtTransferBytes(impact.required_available_bytes), available: fmtTransferBytes(impact.available_bytes) })
        : t("syncui.realMode.space.unknown", { required: fmtTransferBytes(impact.required_available_bytes) });
      const warningsHtml = (preview.scope_warnings || []).map(warning => `<p class="real-warning">${escapeHtml(warning)}</p>`).join("");
      const capabilities = preview.provider_capabilities;
      const capabilityHtml = capabilities
        ? `<div class="real-card"><strong>${escapeHtml(t("syncui.realMode.capabilitiesTitle"))}</strong><small>` +
          escapeHtml(t("syncui.realMode.capabilitiesDetail", {
            addOnly: capabilities.add_only ? t("syncui.realMode.cap.available") : t("syncui.realMode.cap.blocked"),
            update: capabilities.update ? t("syncui.realMode.cap.available") : t("syncui.realMode.cap.blocked"),
            mirror: capabilities.mirror ? t("syncui.realMode.cap.available") : t("syncui.realMode.cap.blocked"),
            quarantine: capabilities.quarantine_verified ? t("syncui.realMode.cap.verified") : t("syncui.realMode.cap.notVerified"),
            dirFlush: capabilities.durable_directory_flush ? t("syncui.realMode.cap.verified") : t("syncui.realMode.cap.notProven"),
          })) +
          `</small></div>`
        : "";
      $("#modal-body").innerHTML = `${presentation.routeHtml}${syncEffectBreakdownHtml(presentation.effects)}
        <p>${escapeHtml(t("syncui.realMode.confirmIntro"))}</p>
        ${warningsHtml}
        <div class="real-grid">
          <div class="real-card"><strong>${escapeHtml(t("syncui.realMode.impactTitle"))}</strong><small>${escapeHtml(t("syncui.realMode.impactDetail", { newFiles: impact.new_files, newBytes: fmtTransferBytes(impact.new_bytes), replacements: impact.replacements, oldBytes: fmtTransferBytes(impact.replacement_old_bytes), quarantineEntries: impact.quarantine_entries, quarantineBytes: fmtTransferBytes(impact.quarantine_bytes) }))}</small></div>
          <div class="real-card"><strong>${escapeHtml(t("syncui.realMode.checksTitle"))}</strong><small>${escapeHtml(t("syncui.realMode.checksDetail", { restore: restoreText, space: spaceText }))}</small></div>
          ${capabilityHtml}
        </div>
        ${syncExclusionReportHtml(preview.plan)}
        <div class="real-card"><strong>${escapeHtml(t("syncui.realMode.planDigest"))}</strong><code>${digestHex(preview.plan_digest)}</code></div>
`;
      $("#modal-body").onclick = null;
      const bar = $("#modal .modal-buttons");
      bar.innerHTML = "";
      const cancel = document.createElement("button");
      cancel.className = "btn ghost";
      cancel.textContent = t("syncui.realMode.btnDiscard");
      const start = document.createElement("button");
      start.className = "btn danger";
      const startLabel = preview.plan.delete_count > 0
        ? t("syncui.realMode.btnConfirmRemove")
        : impact.replacements > 0
          ? t("syncui.localSync.btnConfirmReplacements")
          : t("syncui.common.startSync");
      syncStartText(start, startLabel, preview.plan.actions.filter(action => !action.type.startsWith("Skip")).length);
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
    if (remote?.error) return showError(t("syncui.common.remoteBlocked"), new Error(remote.error));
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
      return showDock(`<span class="pill delete">${escapeHtml(t("syncui.realMode.unavailablePill"))}</span>${escapeHtml(t("syncui.realMode.unavailableDetail"))}`, { closable: true });
    }
    const { source, target } = currentSourceTarget();
    const route = currentSyncRoute();
    if (!source || !target || source === target) {
      return showDock(`<span class="pill delete">${escapeHtml(t("syncui.realMode.invalidRootsPill"))}</span>${escapeHtml(t("syncui.realMode.invalidRootsDetail"))}`, { closable: true });
    }
    const request = { source, target, options: syncOptions() };
    const compare = request.options.compare === "ContentHash" ? "BLAKE3" : t("syncui.common.compareSizeAndTime");
    showDock(`<span class="pill delete">${escapeHtml(t("syncui.realMode.checkPill"))}</span>${escapeHtml(t("syncui.realMode.checkDetail", { compare }))}`, {});
    const actionKey = stableKey({ protocol: "local", request });
    let next = preparedKey === actionKey && prepared?.protocol === null
      && preparedScope === syncScope() ? prepared.preview : null;
    if (!next) {
      await discardPrepared();
      if (prepared) {
        return showError(t("syncui.realMode.blockedTitle"), new Error(t("syncui.realMode.previousDiscardFailed")));
      }
      if (!current()) return;
      try {
        next = await invoke("prepare_real_sync", request);
      } catch (error) {
        return showError(t("syncui.realMode.blockedTitle"), error);
      }
      prepared = { protocol: null, preview: next };
      preparedKey = actionKey;
      preparedScope = scope;
    }
    if (!await checkCurrent(current)) return;
    showBanner(next);
    showPlan(next.plan, preparedPresentation(next, route));
    const confirmation = await confirmationModal(next, route);
    if (!await checkCurrent(current)) return;
    if (!confirmation) {
      await discardPrepared();
      return showDock(`<span class="pill none">${escapeHtml(t("syncui.realMode.discardedPill"))}</span>${escapeHtml(t("syncui.realMode.discardedDetail"))}`, { closable: true });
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
      showError(t("syncui.realMode.errorTitle"), error);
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

import { t, tn } from "./i18n.js";
import {
  confirmModal,
  hideModal,
  promptModal,
  replaceModal,
  showOwnedModal,
} from "./modal.js";
import { invoke } from "./tauri-api.js";
import { $, errCode, escapeHtml, fmtDate, fmtTransferBytes } from "./ui-utils.js";

/** @typedef {import("./pane-endpoint.js").PaneEndpointLocation} PaneEndpointLocation */
/** @typedef {Extract<import("./pane-endpoint.js").BidirectionalEndpointRequest, {profileId: string}>} RemoteEndpoint */
/** @typedef {import("./quarantine-wire.js").QuarantineRunWire} QuarantineRun */
/** @typedef {import("./quarantine-wire.js").QuarantineEntryWire} QuarantineEntry */
/** @typedef {{listing: boolean, restore: boolean, purge: boolean}} QuarantineCapabilities */
/** @typedef {PaneEndpointLocation & {profileName?: string | null, quarantineCapabilities?: QuarantineCapabilities | null}} QuarantinePane */
/** @typedef {{remote: false, target: string | null} | {remote: true, targetName: string, capabilities: QuarantineCapabilities, endpoint: RemoteEndpoint}} QuarantineScope */

/** Kapselt ausschließlich die Quarantäne-Ansicht. Manifestbindung, Restore ohne
 * Überschreiben und endgültiges Leeren werden weiterhin im Backend erzwungen.
 * @param {{
 *   currentSourceTarget: () => {target: string, targetPane: QuarantinePane},
 *   refreshPanes: () => unknown, running: () => boolean,
 *   showDock: (html: string, options: {closable: boolean}) => void,
 *   showError: (title: string, error: unknown) => void,
 * }} options
 */
export function createQuarantineUi({
  currentSourceTarget,
  refreshPanes,
  running,
  showDock,
  showError,
}) {
  let retentionDays = 30;
  let modalToken = null;
  let navigationSequence = 0;
  let badgeSequence = 0;

  function quarantineLimitation(scope) {
    return scope.endpoint.provider === "sftp"
      ? t("syncui.quarantine.limitationSftp")
      : t("syncui.quarantine.limitationOther");
  }

  /** @param {QuarantinePane} pane */
  function quarantineCapabilities(pane) {
    const value = pane?.quarantineCapabilities;
    return Object.freeze({
      listing: value?.listing === true,
      restore: value?.restore === true,
      purge: value?.purge === true,
    });
  }

  /** @returns {QuarantineScope} */
  function currentScope() {
    const current = currentSourceTarget();
    return current.targetPane.provider !== "local"
      ? Object.freeze({
        remote: true,
        targetName: current.targetPane.profileName || current.targetPane.provider.toUpperCase(),
        capabilities: quarantineCapabilities(current.targetPane),
        endpoint: Object.freeze({
          provider: current.targetPane.provider,
          profileId: current.targetPane.profileId,
          profileRevision: current.targetPane.profileRevision,
          root: current.target,
        }),
      })
      : Object.freeze({ remote: false, target: current.target || null });
  }

  function sameScope(left, right) {
    if (left.remote !== right.remote) return false;
    if (!left.remote) return left.target === right.target;
    return left.endpoint.provider === right.endpoint.provider
      && left.endpoint.profileId === right.endpoint.profileId
      && left.endpoint.profileRevision === right.endpoint.profileRevision
      && left.endpoint.root === right.endpoint.root
      && left.capabilities.listing === right.capabilities.listing
      && left.capabilities.restore === right.capabilities.restore
      && left.capabilities.purge === right.capabilities.purge;
  }

  /**
   * @template {object} Args
   * @template Result
   * @param {QuarantineScope} boundScope
   * @param {Args} args
   * @param {(payload: Args & {target: string | null}) => Promise<Result>} local
   * @param {(payload: Args & {endpoint: RemoteEndpoint}) => Promise<Result>} remote
   */
  function call(boundScope, args, local, remote) {
    return boundScope.remote
      ? remote({
        ...args,
        endpoint: boundScope.endpoint,
      })
      : local({ ...args, target: boundScope.target });
  }

  /** @param {QuarantineScope} boundScope */
  function listRuns(boundScope) {
    return call(
      boundScope,
      {},
      args => invoke("list_quarantine_runs", args),
      args => invoke("list_provider_quarantine_runs", args),
    );
  }

  function invalidateBadge() {
    badgeSequence += 1;
    $("#quarantine-count").textContent = "–";
    $("#btn-quarantine").hidden = true;
  }

  // Kleine, abgeschlossene Sicherungen bleiben über das Menü erreichbar.
  // Ab 1 GiB Nutzdaten bieten wir die Bereinigung an. Der Wert beschreibt
  // die Dateigrößen, nicht den belegten Platz auf komprimierenden Volumes.
  function presentRuns(runs) {
    const counts = recoveryCounts(runs);
    const bytes = runs.reduce((sum, run) => sum + (run.bytes_available || 0), 0);
    const review = counts.manual || runs.some(run => run.items_recovery_pending
      || ["crash_recovery", "purge_recovery"].includes(run.status));
    const button = $("#btn-quarantine");
    button.hidden = !review && bytes < 1024 ** 3;
    $("#quarantine-label").textContent = review ? t("syncui.quarantine.badgeCheck") : t("syncui.quarantine.badgeLabel");
    $("#quarantine-count").textContent = review || button.hidden ? String(counts.automatic + counts.manual) : fmtTransferBytes(bytes);
    button.title = [
      t("syncui.quarantine.bytesSaved", { bytes: fmtTransferBytes(bytes) }),
      counts.manual ? t("syncui.quarantine.manualCount", { count: counts.manual }) : "",
      t("syncui.quarantine.badgeTitleHint"),
    ].filter(Boolean).join(" · ");
    return bytes;
  }

  /** @param {QuarantineRun[]} runs */
  function recoveryCounts(runs) {
    return runs.reduce((counts, run) => ({
      automatic: counts.automatic
        + (run.items_restorable || 0)
        + (run.items_recovery_pending || 0),
      manual: counts.manual + (run.items_manual_recovery || 0),
    }), { automatic: 0, manual: 0 });
  }

  function presentFreshRuns(runs) {
    badgeSequence += 1;
    return presentRuns(runs);
  }

  function presentBadgeError(error) {
    // `busy` ist kein Quarantänefehler, sondern die Aussage „während einer Datei-
    // oder Sync-Operation ist die Quarantäne gesperrt". Ein Fehlerzeichen bliebe
    // danach stehen, bis zufällig ein Sync endet — der Abschluss einer
    // Dateioperation räumt es nicht weg. Der Zähler behält deshalb seinen Stand.
    if (errCode(error) === "busy") return;
    badgeSequence += 1;
    const button = $("#btn-quarantine");
    button.hidden = false;
    button.disabled = false;
    $("#quarantine-label").textContent = t("syncui.quarantine.badgeCheck");
    $("#quarantine-count").textContent = "!";
    button.title = t("syncui.quarantine.badgeErrorTitle");
  }

  async function refreshBadge() {
    const request = ++badgeSequence;
    const boundScope = currentScope();
    if (boundScope.remote && !boundScope.capabilities.listing) {
      $("#quarantine-count").textContent = "–";
      $("#btn-quarantine").hidden = true;
      $("#btn-quarantine").disabled = true;
      $("#btn-quarantine").title = quarantineLimitation(boundScope);
      return;
    }
    $("#btn-quarantine").disabled = false;
    try {
      const badgeRuns = await listRuns(boundScope);
      if (request !== badgeSequence || !sameScope(boundScope, currentScope())) return;
      presentRuns(badgeRuns);
    } catch (error) {
      if (request !== badgeSequence || !sameScope(boundScope, currentScope())) return;
      presentBadgeError(error);
    }
  }

  function renderSpecialModal(title, bodyHtml, buttons, onBodyClick = null) {
    return token => {
      $("#modal .modal").classList.add("quarantine-modal");
      $("#modal-title").textContent = title;
      const body = $("#modal-body");
      body.innerHTML = bodyHtml;
      // Auch die delegierte Klickbehandlung entsteht innerhalb des Leases. Ein
      // später eingereihter Dialog kann sie deshalb nicht versehentlich erben.
      body.onclick = onBodyClick ? event => onBodyClick(event, token) : null;
      const bar = $("#modal .modal-buttons");
      bar.innerHTML = "";
      for (const button of buttons) {
        const element = document.createElement("button");
        element.className = "btn " + (button.cls || "ghost");
        element.textContent = button.label;
        element.disabled = Boolean(button.disabled);
        element.addEventListener("click", () => { void button.action(token); });
        bar.appendChild(element);
      }
      return {
        focusTarget: bar.querySelector("button"),
        onEscape: () => closeSpecialModal(token),
      };
    };
  }

  // Queue und Quarantäne teilen bewusst dieselbe fokussichere Spezialansicht.
  function showSpecialModal(title, bodyHtml, buttons, onBodyClick = null) {
    const render = renderSpecialModal(title, bodyHtml, buttons, onBodyClick);
    if (modalToken && replaceModal(modalToken, render)) return modalToken;
    modalToken = showOwnedModal("quarantine", render);
    return modalToken;
  }

  function closeSpecialModal(token) {
    if (!token || !hideModal(token)) return false;
    if (modalToken === token) modalToken = null;
    if ($("#modal").hidden) $("#modal .modal").classList.remove("quarantine-modal");
    return true;
  }

  function stillOwns(token) {
    return !token || modalToken === token;
  }

  function beginNavigation(token) {
    navigationSequence += 1;
    return { id: navigationSequence, token };
  }

  function stillOwnsNavigation(request) {
    return request.id === navigationSequence && stillOwns(request.token);
  }

  function stillOwnsScope(request, boundScope) {
    return stillOwnsNavigation(request) && sameScope(boundScope, currentScope());
  }

  async function open(expectedToken = null, inheritedScope = null, savedRun = null) {
    if (running()) return;
    // Eine geöffnete Ansicht gehört unveränderlich zu genau dem Ziel, für das ihre
    // Liste geladen wurde. „Zurück" bleibt deshalb ebenfalls in diesem Scope.
    const boundScope = inheritedScope || currentScope();
    if (boundScope.remote && !boundScope.capabilities.listing) {
      showDock(`<span class="pill none">${escapeHtml(t("syncui.quarantine.noBackupPill"))}</span>${escapeHtml(quarantineLimitation(boundScope))}`, { closable: true });
      return;
    }
    const request = beginNavigation(expectedToken);
    let nextRuns;
    try {
      nextRuns = await listRuns(boundScope);
    } catch (error) {
      if (!stillOwnsScope(request, boundScope)) return;
      presentBadgeError(error);
      return showError(t("syncui.quarantine.loadErrorTitle"), error);
    }
    if (!stillOwnsScope(request, boundScope)) return;
    // Eine spätere Badge-Antwort darf den neueren Dialogstand nicht verdrängen.
    const bytes = presentFreshRuns(nextRuns);
    if (savedRun) {
      const match = nextRuns.find(run => run.id === savedRun);
      if (match) return openRun(match, null, boundScope);
      return showDock(escapeHtml(t("syncui.quarantine.runNotAtTarget")), { closable: true });
    }
    return showOverview(boundScope, nextRuns, bytes);
  }

  function showOverview(boundScope, nextRuns, bytes) {
    const rows = nextRuns.length
      ? nextRuns.map((run, index) => runRow(run, index)).join("")
      : `<div class="quarantine-empty">${escapeHtml(t("syncui.quarantine.emptyOverview"))}</div>`;
    const target = boundScope.remote ? boundScope.endpoint.root : boundScope.target;
    showSpecialModal(
      t("syncui.quarantine.overviewTitle"),
      `<div class="quarantine-note">${escapeHtml(t("syncui.quarantine.overviewIntroLead"))}<code>${escapeHtml(target || "")}</code>${escapeHtml(t("syncui.quarantine.overviewIntroTail"))}</div>` +
      (nextRuns.length ? `<div class="quarantine-note"><strong>${escapeHtml(t("syncui.quarantine.bytesSaved", { bytes: fmtTransferBytes(bytes) }))}</strong>${escapeHtml(t("syncui.quarantine.retentionNote", { days: retentionDays }))}</div>` : "") +
      `<div class="quarantine-list">${rows}</div>`,
      [{ label: t("syncui.common.close"), cls: "ghost", action: token => closeSpecialModal(token) }],
      (event, token) => {
        const button = event.target.closest("[data-open-run]");
        if (!button) return;
        const run = nextRuns[Number(button.dataset.openRun)];
        if (run) void openRun(run, token, boundScope);
      },
    );
  }

  /** @param {QuarantineRun} run */
  function runRow(run, index) {
    const state = runStatusLabel(run.status);
    const expiry = Date.now() >= run.expires_unix_ms
      ? t("syncui.quarantine.retentionReached")
      : t("syncui.quarantine.retentionUntil", { date: fmtDate(run.expires_unix_ms / 1000) });
    return `<div class="quarantine-row">
      <div class="quarantine-main">
        <div class="quarantine-name" title="${escapeHtml(run.id)}">${fmtDate(run.created_unix_ms / 1000)}</div>
        <div class="quarantine-meta">${escapeHtml(t("syncui.quarantine.runMeta", { state, available: run.items_available, total: run.items_total }))}${run.items_manual_recovery ? ` · ${escapeHtml(t("syncui.quarantine.manualCount", { count: run.items_manual_recovery }))}` : ""}${run.items_recovery_pending ? ` · ${escapeHtml(t("syncui.quarantine.pendingCheckCount", { count: run.items_recovery_pending }))}` : ""} · ${fmtTransferBytes(run.bytes_available)}</div>
        <div class="quarantine-meta" title="${escapeHtml(run.target_root)}">${escapeHtml(t("syncui.quarantine.runTarget", { target: run.target_root, expiry }))}</div>
      </div>
      <div class="quarantine-actions"><button class="btn ghost small" data-open-run="${index}">${escapeHtml(t("syncui.quarantine.btnShow"))}</button></div>
    </div>`;
  }

  function runStatusLabel(status) {
    switch (status) {
      case "live": return t("syncui.quarantine.status.live");
      case "crash_recovery": return t("syncui.quarantine.status.crashRecovery");
      case "purge_recovery": return t("syncui.quarantine.status.purgeRecovery");
      case "complete": return t("syncui.quarantine.status.complete");
      case "purged": return t("syncui.quarantine.status.purged");
      default: return t("syncui.quarantine.status.unknown");
    }
  }

  function runAllowsRestore(run) {
    return run?.status === "complete" || run?.status === "crash_recovery";
  }

  function runAllowsPurge(run) {
    return runAllowsRestore(run) || run?.status === "purge_recovery";
  }

  /** Sperrt den wieder eingesetzten Laufdialog während einer laufenden Mutation,
   *  damit weder veraltete Restbytes gelöscht noch doppelte Aktionen ausgelöst werden. */
  function showMutationInProgress(token, title, message) {
    if (!token || modalToken !== token) return;
    replaceModal(token, renderSpecialModal(
      title,
      `<div class="quarantine-note">${escapeHtml(message)}</div>`,
      [{ label: t("syncui.common.close"), cls: "ghost", action: current => closeSpecialModal(current) }],
    ));
  }

  /** @param {QuarantineRun} run @param {QuarantineScope} boundScope */
  async function openRun(run, expectedToken, boundScope) {
    const request = beginNavigation(expectedToken);
    let entries;
    try {
      entries = await call(
        boundScope,
        { runId: run.id },
        args => invoke("list_quarantine_entries", args),
        args => invoke("list_provider_quarantine_entries", args),
      );
    } catch (error) {
      if (!stillOwnsScope(request, boundScope)) return;
      showError(t("syncui.quarantine.loadErrorTitle"), error);
      return open(expectedToken, boundScope);
    }
    if (!stillOwnsScope(request, boundScope)) return;
    const restoreAllowed = runAllowsRestore(run);
    const purgeAllowed = runAllowsPurge(run);
    const rows = entries.length
      ? entries.map((entry, index) => entryRow(
        entry,
        index,
        restoreAllowed && (!boundScope.remote || boundScope.capabilities.restore),
      )).join("")
      : `<div class="quarantine-empty">${escapeHtml(t("syncui.quarantine.emptyRun"))}</div>`;
    showSpecialModal(
      t("syncui.quarantine.runTitle", { date: fmtDate(run.created_unix_ms / 1000) }),
      `<div class="quarantine-note">${escapeHtml(t("syncui.quarantine.runNoteLead"))}<code>${escapeHtml(run.target_root)}</code>${escapeHtml(t("syncui.quarantine.runNoteTail"))}</div><div class="quarantine-list">${rows}</div>`,
      [
        { label: t("syncui.quarantine.btnBack"), cls: "ghost", action: token => open(token, boundScope) },
        {
          label: t("syncui.quarantine.btnPurge"),
          cls: "danger",
          disabled: !purgeAllowed || (boundScope.remote && !boundScope.capabilities.purge),
          action: token => purge(run, token, boundScope),
        },
        { label: t("syncui.common.close"), cls: "ghost", action: token => closeSpecialModal(token) },
      ],
      (event, token) => { void restoreSelected(event, run, entries, token, boundScope); },
    );
  }

  /** @param {QuarantineEntry} entry */
  function entryRow(entry, index, restoreAllowed) {
    const status = entry.restored
      ? t("syncui.quarantine.entry.restored")
      : entry.manual_recovery_required
        ? t("syncui.quarantine.entry.manualOnly")
      : entry.recovery_pending && !entry.available
        ? t("syncui.quarantine.entry.checkRestore")
      : entry.available
        ? tn("syncui.quarantine.entry.available", entry.entries, { bytes: fmtTransferBytes(entry.bytes) })
        : t("syncui.quarantine.entry.unavailable");
    const reason = entry.reason === "replaced"
      ? t("syncui.quarantine.reason.replaced")
      : entry.reason === "user_delete"
        ? t("syncui.quarantine.reason.userDelete")
        : t("syncui.quarantine.reason.mirror");
    const canRestore = entry.automatic_restore_available ?? (entry.available || entry.recovery_pending);
    const disabled = !restoreAllowed || !canRestore || entry.restored ? " disabled" : "";
    const action = entry.recovery_pending && !entry.available
      ? t("syncui.common.checkCompletion")
      : t("syncui.quarantine.btnRestore");
    return `<div class="quarantine-row">
      <div class="quarantine-main">
        <div class="quarantine-name" title="${escapeHtml(entry.relative_path)}">${escapeHtml(entry.relative_path)}</div>
        <div class="quarantine-meta">${escapeHtml(reason)} · ${escapeHtml(status)}</div>
      </div>
      <div class="quarantine-actions"><button class="btn primary small" data-restore-entry="${index}"${disabled}>${escapeHtml(action)}</button></div>
    </div>`;
  }

  async function refreshAfterMutation(runId, parentToken, boundScope, request) {
    // Das Badge gehört zum Pane, der Dialog nur zur aktuellen Navigation.
    if (!sameScope(boundScope, currentScope())) return;
    if (!stillOwnsNavigation(request)) return refreshBadge();
    const sequence = ++badgeSequence;
    try {
      const currentRuns = await listRuns(boundScope);
      if (!sameScope(boundScope, currentScope())) return;
      if (sequence === badgeSequence) presentRuns(currentRuns);
      if (!stillOwnsNavigation(request)) return;
      const currentRun = currentRuns.find(candidate => candidate.id === runId);
      return currentRun
        ? openRun(currentRun, parentToken, boundScope)
        : showOverview(boundScope, currentRuns, currentRuns.reduce((sum, run) => sum + (run.bytes_available || 0), 0));
    } catch (refreshError) {
      if (sequence === badgeSequence && sameScope(boundScope, currentScope())) presentBadgeError(refreshError);
      if (stillOwnsScope(request, boundScope)) {
        // Der wieder eingesetzte Eltern-Dialog enthält noch den Snapshot vor der
        // Mutation. Scheitert der zwingende Reload, muss er geschlossen werden.
        closeSpecialModal(parentToken);
        showError(t("syncui.quarantine.refreshErrorTitle"), refreshError);
      }
      return undefined;
    }
  }

  /** @param {QuarantineRun} run @param {QuarantineScope} boundScope */
  async function purge(run, parentToken, boundScope) {
    if (!runAllowsPurge(run)
        || (boundScope.remote && !boundScope.capabilities.purge)) return;
    const request = beginNavigation(parentToken);
    const expected = await invoke("quarantine_purge_phrase", { runId: run.id });
    if (!stillOwnsNavigation(request)) return;
    const typed = await promptModal(
      t("syncui.quarantine.purgePrompt", { bytes: fmtTransferBytes(run.bytes_available), phrase: expected }),
      "",
      { parentToken },
    );
    if (!stillOwnsNavigation(request)) return;
    if (typed !== expected) return openRun(run, parentToken, boundScope);
    if (!sameScope(boundScope, currentScope())) {
      showDock(`<span class="pill none">${escapeHtml(t("syncui.quarantine.targetChangedPill"))}</span>${escapeHtml(t("syncui.quarantine.targetChangedDetail"))}`, { closable: true });
      return closeSpecialModal(parentToken);
    }
    showMutationInProgress(
      parentToken,
      t("syncui.quarantine.purgingTitle"),
      t("syncui.quarantine.purgingBody"),
    );
    try {
      await call(
        boundScope,
        { runId: run.id, confirmation: expected },
        args => invoke("purge_quarantine_run", args),
        args => invoke("purge_provider_quarantine_run", args),
      );
      showDock(`<span class="pill ok">${escapeHtml(t("syncui.quarantine.purgedPill"))}</span>${escapeHtml(t("syncui.quarantine.purgedDetail"))}`, { closable: true });
      return refreshAfterMutation(null, parentToken, boundScope, request);
    } catch (error) {
      showError(t("syncui.quarantine.purgeFailedTitle"), error);
      // Der Purge-Intent entsteht vor der eigentlichen Mutation. Nach einem Fehler
      // darf deshalb nie das vor dem Aufruf geladene Run-Objekt Restore wieder
      // freischalten. Die frische Core-Liste liefert insbesondere `purge_recovery`.
      return refreshAfterMutation(run.id, parentToken, boundScope, request);
    }
  }

  /**
   * @param {QuarantineRun} run
   * @param {QuarantineEntry[]} entries
   * @param {QuarantineScope} boundScope
   */
  async function restoreSelected(event, run, entries, parentToken, boundScope) {
    const button = event.target.closest("[data-restore-entry]");
    if (!button) return;
    const entry = entries[Number(button.dataset.restoreEntry)];
    if (!runAllowsRestore(run)
        || (boundScope.remote && !boundScope.capabilities.restore)
        || !entry
        || !(entry.automatic_restore_available ?? (entry.available || entry.recovery_pending))
        || entry.restored) return;
    const request = beginNavigation(parentToken);
    const reconciliationOnly = entry.recovery_pending && !entry.available;
    const confirmed = await confirmModal(
      reconciliationOnly ? t("syncui.quarantine.reconcileTitle") : t("syncui.quarantine.restoreTitle"),
      reconciliationOnly
        ? `${escapeHtml(t("syncui.quarantine.reconcileBodyLead"))}<code>${escapeHtml(entry.relative_path)}</code>${escapeHtml(t("syncui.quarantine.reconcileBodyMid"))}<code>${escapeHtml(run.target_root)}</code>${escapeHtml(t("syncui.quarantine.reconcileBodyTail"))}<br><br>${escapeHtml(t("syncui.quarantine.reconcileBodyNote"))}`
        : `<code>${escapeHtml(entry.relative_path)}</code>${escapeHtml(t("syncui.quarantine.restoreBodyMid"))}<code>${escapeHtml(run.target_root)}</code>${escapeHtml(t("syncui.quarantine.restoreBodyTail"))}<br><br>${escapeHtml(t("syncui.quarantine.restoreBodyNote"))}`,
      { parentToken },
    );
    if (!stillOwnsNavigation(request)) return;
    if (!confirmed) return openRun(run, parentToken, boundScope);
    if (!sameScope(boundScope, currentScope())) {
      showDock(`<span class="pill none">${escapeHtml(t("syncui.quarantine.targetChangedPill"))}</span>${escapeHtml(t("syncui.quarantine.targetChangedDetail"))}`, { closable: true });
      return closeSpecialModal(parentToken);
    }
    showMutationInProgress(
      parentToken,
      reconciliationOnly ? t("syncui.quarantine.reconcilingTitle") : t("syncui.quarantine.restoringTitle"),
      t("syncui.quarantine.restoringBody"),
    );
    try {
      const restored = await call(
        boundScope,
        { runId: run.id, relativePath: entry.relative_path },
        args => invoke("restore_quarantine_entry", args),
        args => invoke("restore_provider_quarantine_entry", args),
      );
      if (!restored
          || typeof restored.path !== "string"
          || restored.path.length === 0
          || (restored.outcome !== "restored" && restored.outcome !== "reconciled")) {
        throw new Error(t("syncui.quarantine.invalidRestoreResponse"));
      }
      const reconciled = restored.outcome === "reconciled";
      const label = reconciled ? t("syncui.quarantine.reconciledPill") : t("syncui.quarantine.restoredPill");
      showDock(`<span class="pill ok">${escapeHtml(label)}</span><code>${escapeHtml(restored.path)}</code>`, { closable: true });
      if (sameScope(boundScope, currentScope())) {
        await refreshPanes();
      }
    } catch (error) {
      showError(t("syncui.quarantine.restoreFailedTitle"), error);
    }
    // Lauf frisch laden, damit ein anschließender Löschdialog die aktuellen Restbytes zeigt.
    return refreshAfterMutation(run.id, parentToken, boundScope, request);
  }

  async function inspection() {
    const scope = currentScope();
    const target = scope.remote ? `${scope.targetName} · ${scope.endpoint.root}` : scope.target;
    if (scope.remote && !scope.capabilities.listing) {
      return { target, message: t("syncui.quarantine.inspectUnavailable") };
    }
    if (!target) return { message: t("syncui.quarantine.inspectNoTarget") };
    const runs = await listRuns(scope);
    if (!sameScope(scope, currentScope())) return { message: t("syncui.quarantine.inspectTargetChanged") };
    const reviews = runs.flatMap(run => {
      const available = recoveryCounts([run]);
      if (available.automatic || available.manual || run.items_available
          || ["crash_recovery", "purge_recovery"].includes(run.status)) {
        return [{ id: run.id, label: runStatusLabel(run.status), available }];
      }
      return [];
    });
    return {
      target,
      bytes: runs.reduce((sum, run) => sum + (run.bytes_available || 0), 0),
      runs: reviews,
      open: () => sameScope(scope, currentScope()) && open(null, scope),
      current: () => sameScope(scope, currentScope()),
    };
  }

  function setRetentionDays(days) {
    retentionDays = days || 30;
  }

  return {
    closeModal: closeSpecialModal,
    inspection,
    open,
    openSavedRun: id => open(null, null, id),
    invalidateBadge,
    refreshBadge,
    setRetentionDays,
    showModal: showSpecialModal,
  };
}

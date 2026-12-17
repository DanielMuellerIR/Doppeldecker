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
      ? "Auf diesem SFTP-Server kann Doppeldecker keine früheren Versionen sichern."
      : "Für dieses Ziel unterstützt Doppeldecker keine Sicherungen.";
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
    $("#quarantine-label").textContent = review ? "Sicherung prüfen" : "Sicherungen";
    $("#quarantine-count").textContent = review || button.hidden ? String(counts.automatic + counts.manual) : fmtTransferBytes(bytes);
    button.title = [fmtTransferBytes(bytes) + " gesichert", counts.manual ? counts.manual + " nur manuell rettbar" : "",
      "Frühere Versionen anzeigen oder Speicher freigeben"].filter(Boolean).join(" · ");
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
      // `busy` ist kein Quarantänefehler, sondern die Aussage „während einer Datei-
      // oder Sync-Operation ist die Quarantäne gesperrt". Ein Fehlerzeichen bliebe
      // danach stehen, bis zufällig ein Sync endet — der Abschluss einer
      // Dateioperation räumt es nicht weg. Der Zähler behält deshalb seinen Stand.
      if (errCode(error) === "busy") return;
      $("#btn-quarantine").hidden = true;
      $("#quarantine-count").textContent = "!";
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
      showDock(`<span class="pill none">Keine Sicherung</span>${quarantineLimitation(boundScope)}`, { closable: true });
      return;
    }
    const request = beginNavigation(expectedToken);
    let nextRuns;
    try {
      nextRuns = await listRuns(boundScope);
    } catch (error) {
      if (!stillOwnsScope(request, boundScope)) return;
      $("#btn-quarantine").hidden = true;
      $("#quarantine-count").textContent = "!";
      return showError("Sicherungen konnten nicht geladen werden", error);
    }
    if (!stillOwnsScope(request, boundScope)) return;
    // Eine spätere Badge-Antwort darf den neueren Dialogstand nicht verdrängen.
    badgeSequence += 1;
    const bytes = presentRuns(nextRuns);
    if (savedRun) {
      const match = nextRuns.find(run => run.id === savedRun);
      if (match) return openRun(match, null, boundScope);
      return showDock("Diese Sicherung ist am aktuellen Ziel nicht verfügbar. Öffnen Sie den ursprünglichen Zielordner und wählen Sie „Gehe zu → Frühere Versionen wiederherstellen“.", { closable: true });
    }
    const rows = nextRuns.length
      ? nextRuns.map((run, index) => runRow(run, index)).join("")
      : '<div class="quarantine-empty">Für diesen Zielordner gibt es noch keine Sicherungen.</div>';
    const target = boundScope.remote ? boundScope.endpoint.root : boundScope.target;
    showSpecialModal(
      "Frühere Versionen wiederherstellen",
      `<div class="quarantine-note">Hier finden Sie frühere Fassungen ersetzter oder entfernter Dateien im Zielordner <code>${escapeHtml(target || "")}</code>. Vorhandene Dateien bleiben beim Wiederherstellen erhalten.</div>` +
      (nextRuns.length ? `<div class="quarantine-note"><strong>${fmtTransferBytes(bytes)} gesichert</strong> · Empfohlene Aufbewahrung ${retentionDays} Tage. Es wird nichts automatisch gelöscht. Öffnen Sie eine Sicherung, um Speicher freizugeben.</div>` : "") +
      `<div class="quarantine-list">${rows}</div>`,
      [{ label: "Schließen", cls: "ghost", action: token => closeSpecialModal(token) }],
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
      ? "Empfohlene Aufbewahrungszeit erreicht"
      : `Aufbewahrung empfohlen bis ${fmtDate(run.expires_unix_ms / 1000)}`;
    return `<div class="quarantine-row">
      <div class="quarantine-main">
        <div class="quarantine-name" title="${escapeHtml(run.id)}">${fmtDate(run.created_unix_ms / 1000)}</div>
        <div class="quarantine-meta">${state} · ${run.items_available} von ${run.items_total} verfügbar${run.items_manual_recovery ? ` · ${run.items_manual_recovery} nur manuell rettbar` : ""}${run.items_recovery_pending ? ` · ${run.items_recovery_pending} Abschlussprüfung` : ""} · ${fmtTransferBytes(run.bytes_available)}</div>
        <div class="quarantine-meta" title="${escapeHtml(run.target_root)}">Ziel: ${escapeHtml(run.target_root)} · ${expiry}</div>
      </div>
      <div class="quarantine-actions"><button class="btn ghost small" data-open-run="${index}">Anzeigen</button></div>
    </div>`;
  }

  function runStatusLabel(status) {
    switch (status) {
      case "live": return "wird gerade erstellt";
      case "crash_recovery": return "unterbrochene Sicherung prüfen";
      case "purge_recovery": return "Löschen der Sicherung unvollständig";
      case "complete": return "abgeschlossen";
      case "purged": return "Sicherung gelöscht · Protokoll erhalten";
      default: return "unbekannter Zustand · nur Anzeige";
    }
  }

  function runAllowsRestore(run) {
    return run?.status === "complete" || run?.status === "crash_recovery";
  }

  function runAllowsPurge(run) {
    return runAllowsRestore(run) || run?.status === "purge_recovery";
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
      showError("Sicherungen konnten nicht geladen werden", error);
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
      : `<div class="quarantine-empty">Diese Sicherung enthält keine Dateien.</div>`;
    showSpecialModal(
      `Sicherung vom ${fmtDate(run.created_unix_ms / 1000)}`,
      `<div class="quarantine-note">Ursprüngliches Ziel: <code>${escapeHtml(run.target_root)}</code>. Zum Wiederherstellen einer älteren Fassung benennen Sie die aktuelle Datei zuerst um. Bereits vorhandene Dateien werden nie überschrieben.</div><div class="quarantine-list">${rows}</div>`,
      [
        { label: "Zurück", cls: "ghost", action: token => open(token, boundScope) },
        {
          label: "Sicherung endgültig löschen",
          cls: "danger",
          disabled: !purgeAllowed || (boundScope.remote && !boundScope.capabilities.purge),
          action: token => purge(run, token, boundScope),
        },
        { label: "Schließen", cls: "ghost", action: token => closeSpecialModal(token) },
      ],
      (event, token) => { void restoreSelected(event, run, entries, token, boundScope); },
    );
  }

  /** @param {QuarantineEntry} entry */
  function entryRow(entry, index, restoreAllowed) {
    const status = entry.restored
      ? "wiederhergestellt"
      : entry.manual_recovery_required
        ? "nur manuell wiederherstellbar"
      : entry.recovery_pending && !entry.available
        ? "Wiederherstellung prüfen"
      : entry.available
        ? `${entry.entries} ${entry.entries === 1 ? "Eintrag" : "Einträge"} · ${fmtTransferBytes(entry.bytes)}`
        : "keine gesicherte Datei vorhanden";
    const reason = entry.reason === "replaced" ? "ersetzte Version" : entry.reason === "user_delete" ? "gelöscht" : "beim Spiegeln entfernt";
    const canRestore = entry.automatic_restore_available ?? (entry.available || entry.recovery_pending);
    const disabled = !restoreAllowed || !canRestore || entry.restored ? " disabled" : "";
    const action = entry.recovery_pending && !entry.available
      ? "Abschluss prüfen"
      : "Wiederherstellen";
    return `<div class="quarantine-row">
      <div class="quarantine-main">
        <div class="quarantine-name" title="${escapeHtml(entry.relative_path)}">${escapeHtml(entry.relative_path)}</div>
        <div class="quarantine-meta">${reason} · ${status}</div>
      </div>
      <div class="quarantine-actions"><button class="btn primary small" data-restore-entry="${index}"${disabled}>${action}</button></div>
    </div>`;
  }

  /** @param {QuarantineRun} run @param {QuarantineScope} boundScope */
  async function purge(run, parentToken, boundScope) {
    if (!runAllowsPurge(run)
        || (boundScope.remote && !boundScope.capabilities.purge)) return;
    const request = beginNavigation(parentToken);
    const expected = `LEEREN ${run.id}`;
    const typed = await promptModal(
      `${fmtTransferBytes(run.bytes_available)} Sicherungsdaten endgültig löschen? Zur Bestätigung „${expected}“ eingeben`,
      "",
      { parentToken },
    );
    if (!stillOwnsNavigation(request)) return;
    if (typed !== expected) return openRun(run, parentToken, boundScope);
    if (!sameScope(boundScope, currentScope())) {
      showDock(`<span class="pill none">Ziel gewechselt</span>Bitte öffnen Sie die Sicherungen für das neue Ziel erneut.`, { closable: true });
      return closeSpecialModal(parentToken);
    }
    try {
      await call(
        boundScope,
        { runId: run.id, confirmation: expected },
        args => invoke("purge_quarantine_run", args),
        args => invoke("purge_provider_quarantine_run", args),
      );
      showDock(`<span class="pill ok">Sicherung gelöscht</span>Das Protokoll bleibt erhalten.`, { closable: true });
      if (!stillOwnsScope(request, boundScope)) return undefined;
      // Der vom Prompt wieder eingesetzte Dialog beschreibt den Zustand vor der
      // endgültigen Mutation. Er muss verschwinden, bevor irgendein Reload
      // scheitern kann; erst ein erfolgreiches Listing darf neue Knöpfe anzeigen.
      closeSpecialModal(parentToken);
      if (!sameScope(boundScope, currentScope())) return undefined;
      await refreshBadge();
      if (!sameScope(boundScope, currentScope())) return undefined;
      return open(null, boundScope);
    } catch (error) {
      showError("Leeren fehlgeschlagen", error);
      if (!stillOwnsScope(request, boundScope)) return undefined;
      // Der Purge-Intent entsteht vor der eigentlichen Mutation. Nach einem Fehler
      // darf deshalb nie das vor dem Aufruf geladene Run-Objekt Restore wieder
      // freischalten. Die frische Core-Liste liefert insbesondere `purge_recovery`.
      try {
        const currentRuns = await listRuns(boundScope);
        if (!stillOwnsScope(request, boundScope)) return undefined;
        const currentRun = currentRuns.find(candidate => candidate.id === run.id);
        return currentRun
          ? openRun(currentRun, parentToken, boundScope)
          : open(parentToken, boundScope);
      } catch (refreshError) {
        if (stillOwnsScope(request, boundScope)) {
          // Der wieder eingesetzte Eltern-Dialog enthält noch den Snapshot vor dem
          // Purge. Wenn auch der zwingende Reload scheitert, darf daraus keine
          // Restore- oder erneute Purge-Wirkung mehr angeboten werden.
          closeSpecialModal(parentToken);
          showError("Sicherungen konnten nicht aktualisiert werden", refreshError);
        }
        return undefined;
      }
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
      reconciliationOnly ? "Restore-Abschluss prüfen" : "Frühere Version wiederherstellen",
      reconciliationOnly
        ? `Doppeldecker prüft, ob <code>${escapeHtml(entry.relative_path)}</code> bereits identitätsgleich unter <code>${escapeHtml(run.target_root)}</code> liegt, und schließt dann ausschließlich das Manifest ab.<br><br>Ein fremder oder fehlender Zielname bleibt unangetastet.`
        : `<code>${escapeHtml(entry.relative_path)}</code> wird nach <code>${escapeHtml(run.target_root)}</code> zurückgelegt.<br><br>Ein vorhandener Zielname wird nicht ersetzt.`,
      { parentToken },
    );
    if (!stillOwnsNavigation(request)) return;
    if (!confirmed) return openRun(run, parentToken, boundScope);
    if (!sameScope(boundScope, currentScope())) {
      showDock(`<span class="pill none">Ziel gewechselt</span>Bitte öffnen Sie die Sicherungen für das neue Ziel erneut.`, { closable: true });
      return closeSpecialModal(parentToken);
    }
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
        throw new Error("Ungültige Restore-Antwort des Backends");
      }
      const reconciled = restored.outcome === "reconciled";
      const label = reconciled ? "Restore-Abschluss bestätigt" : "Wiederhergestellt";
      showDock(`<span class="pill ok">${label}</span><code>${escapeHtml(restored.path)}</code>`, { closable: true });
      if (sameScope(boundScope, currentScope())) {
        await refreshPanes();
        await refreshBadge();
      }
    } catch (error) {
      showError("Wiederherstellung fehlgeschlagen", error);
    }
    if (!stillOwnsScope(request, boundScope)) return;
    return openRun(run, parentToken, boundScope);
  }

  async function inspection() {
    const scope = currentScope();
    const target = scope.remote ? `${scope.targetName} · ${scope.endpoint.root}` : scope.target;
    if (scope.remote && !scope.capabilities.listing) {
      return { target, message: "Für dieses Ziel sind keine Sicherungen verfügbar." };
    }
    if (!target) return { message: "Kein Zielordner geöffnet." };
    const runs = await listRuns(scope);
    if (!sameScope(scope, currentScope())) return { message: "Das Ziel hat gewechselt. Bitte aktualisieren." };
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

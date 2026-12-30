// Interaktive Standard-Dateiaktionen. Der Controller hält keinen eigenen Pane-Zustand;
// er erhält den jeweils aktuellen Zustand und die sichere Backendbrücke von außen.

import { createFileTransfer } from "./file-transfer.js";
import { t, tn } from "./i18n.js";
import { paneEndpoint } from "./pane-endpoint.js";
import { invoke } from "./tauri-api.js";
import { choiceModal, promptModal } from "./modal.js";
import { baseName, escapeHtml, isEntryNameSafe, joinPath, parentPath, pathSeparator, pathWithin, errCode } from "./ui-utils.js";

const resumableProtocols = new Map([["webdav", "WebDAV"], ["ftps", "FTPS"], ["sftp", "SFTP"]]);

/** @typedef {"left" | "right"} PaneSide */
/** @typedef {import("./pane-endpoint.js").PaneEndpointLocation & {
 * profileId?: string | null, profileRevision?: number | null, navigationRevision: number
 * }} FileActionLocation */
/** @typedef {{name: string, is_file?: boolean, is_symlink?: boolean, safely_decoded?: boolean}} FileActionEntry */
/** @typedef {FileActionLocation & {sel: Set<number>, cursor: number, entries: FileActionEntry[]}} FileActionPane */

/** @param {{
 * panes: Record<PaneSide, FileActionPane>, activeSide: () => PaneSide, running: () => boolean,
 * enqueueBlocked?: () => boolean,
 * loadPane: (side: PaneSide, path: string, options: {passive: boolean, push: boolean, keepSelName: string | null, preserveView?: boolean}) => Promise<unknown>,
 * showDock: (message: string, options: {closable: boolean}) => void,
 * showDownloadPreparation: (message: string, cancel: () => Promise<null>) => () => void,
 * showError: (context: string, error: unknown, options?: {foldDetails: boolean}) => void,
 * refreshLocalSpace?: () => void,
 * dockRevision?: () => number
 * }} dependencies */
export function createFileActions({ panes, activeSide, running, enqueueBlocked = running, loadPane, showDock, showDownloadPreparation, showError, refreshLocalSpace = () => {}, dockRevision = () => 0 }) {
  let actionGeneration = 0;
  let downloadPreparing = false;
  const transfer = createFileTransfer({ paneEndpoint, actionIsCurrent, running, showDock, showError, dockRevision });

  function directMutationBlocked(action) {
    if (!running()) return false;
    showDock(`<span class="pill none">${escapeHtml(t("ws.actions.busyPill", { action }))}</span>` +
      escapeHtml(t("ws.actions.busyBody")), { closable: true });
    return true;
  }

  /** Ein Dateiaktions-Scope ist ein unveränderliches Abbild genau der Pane, die
   * der Nutzer gesehen hat. Nur Navigation entwertet die Absicht; ein passiver
   * Refresh während eines Queueabschlusses besitzt dieselbe Navigationsrevision.
   * @param {PaneSide} side
   */
  function paneScope(side) {
    const pane = panes[side];
    return /** @type {Readonly<FileActionLocation & {side: PaneSide}>} */ (Object.freeze({
      side,
      navigationRevision: pane.navigationRevision,
      provider: pane.provider,
      profileId: pane.profileId,
      profileRevision: pane.profileRevision,
      path: pane.path,
    }));
  }

  function sameScope(scope) {
    const pane = panes[scope.side];
    return pane.navigationRevision === scope.navigationRevision
      && sameEndpoint(pane, scope);
  }

  function sameEndpoint(pane, scope) {
    return pane.provider === scope.provider
      && pane.profileId === scope.profileId
      && pane.profileRevision === scope.profileRevision
      && pane.path === scope.path;
  }

  function beginAction(scopes) {
    return Object.freeze({ generation: ++actionGeneration, scopes });
  }

  /** Aktion mit festem Ziel und Navigationsrevision, unabhängig von der
   * Aktionsgeneration und einem passiven `loadSeq`. Ein Finder-Drop aus
   * mehreren Quellordnern reiht seine Gruppen nacheinander ein; schließt die Queue
   * die erste Gruppe ab, lädt `fileop-done` beide Panes neu und hätte die
   * strenge Aktion still entwertet — die restlichen Gruppen wären ohne Meldung
   * verloren. Das Backend prüft die erwarteten Konflikte vor jedem Schreiben
   * ohnehin erneut. Echte Navigation entwertet dagegen die verbleibenden Gruppen,
   * auch wenn danach wieder derselbe Zielordner geöffnet wird. */
  function beginEndpointAction(scope, stillCurrent = () => true) {
    const endpointScope = Object.freeze({
      side: scope.side,
      provider: scope.provider,
      profileId: scope.profileId,
      profileRevision: scope.profileRevision,
      path: scope.path,
      navigationRevision: scope.navigationRevision,
    });
    actionGeneration += 1;
    return Object.freeze({ scopes: [endpointScope], endpointOnly: true, stillCurrent });
  }

  function sameEndpointScope(scope) {
    return sameEndpoint(panes[scope.side], scope)
      && panes[scope.side].navigationRevision === scope.navigationRevision;
  }

  function actionIsCurrent(action) {
    if (action.endpointOnly) return action.stillCurrent() && action.scopes.every(sameEndpointScope);
    return action.generation === actionGeneration && action.scopes.every(sameScope);
  }

  /** Auswahl der Pane; ohne Mehrfachauswahl gilt der Eintrag unter dem Cursor.
   * @param {PaneSide} side
   */
  function selectedEntries(side) {
    const pane = panes[side];
    const indices = pane.sel.size
      ? [...pane.sel]
      : pane.entries[pane.cursor]
        ? [pane.cursor]
        : [];
    return indices.map((index) => pane.entries[index]).filter(Boolean);
  }

  /** @param {PaneSide} side @param {string} action */
  function safeSelectedEntries(side, action) {
    const entries = selectedEntries(side);
    if (entries.some((entry) => !isEntryNameSafe(entry))) {
      showDock(
        `<span class="pill delete">${escapeHtml(t("ws.common.unsafeFilenamePill"))}</span>${escapeHtml(t("ws.actions.unsafeFilenameBody", { action }))}`,
        { closable: true },
      );
      return null;
    }
    return entries;
  }

  async function refreshBothPanes(context) {
    const requests = ["left", "right"].map((side) => {
      const scope = paneScope(side);
      const selected = panes[side].entries[panes[side].cursor];
      return { scope, keepSelName: selected ? selected.name : null };
    });
    const affected = context?.affectedEndpoints;
    if ((affected || requests.map(({ scope }) => scope)).some(endpoint => endpoint.provider === "local")) refreshLocalSpace();
    await Promise.all(requests.map(({ scope, keepSelName }) => {
      if (!sameScope(scope) || !scope.path) {
        return Promise.resolve();
      }
      if (Array.isArray(affected) && !affected.some(endpoint => (
        endpoint.provider === scope.provider
        && endpoint.profileId === scope.profileId
        && endpoint.profileRevision === scope.profileRevision
        && pathWithin(scope.path, endpoint.path, scope.provider)
      ))) {
        return Promise.resolve();
      }
      return loadPane(scope.side, scope.path, {
        passive: true,
        push: false,
        keepSelName,
        preserveView: true,
      });
    }));
  }

  async function refreshMatchingPanes(mutationScope, keepSelName = null) {
    if (mutationScope.provider === "local") refreshLocalSpace();
    // Ab dem schreibenden IPC-Aufruf ist eine Dateiaktion nicht mehr abbrechbar.
    // Ein später Abschluss darf keine inzwischen anders verwendete Pane
    // zurücknavigieren. Panes, die JETZT noch denselben Endpunkt und Ordner
    // zeigen, lesen dagegen den tatsächlichen Bestand neu — auch wenn eine andere
    // Aktion den ursprünglichen Generationstoken inzwischen abgelöst hat.
    const matching = ["left", "right"]
      .map(paneScope)
      .filter(scope => sameEndpoint(scope, mutationScope));
    await Promise.all(matching.map(scope => (
      sameScope(scope)
        ? loadPane(scope.side, scope.path, { passive: true, push: false, keepSelName })
        : Promise.resolve()
    )));
  }

  async function transferToOther(kind) {
    if (enqueueBlocked()) return;
    const side = activeSide();
    const destinationSide = side === "left" ? "right" : "left";
    const source = paneScope(side);
    const target = paneScope(destinationSide);
    const entries = safeSelectedEntries(side, kind === "copy" ? t("ws.actions.copy") : t("ws.actions.move"));
    if (!entries) return;
    return transfer(kind, source, target, entries.map(entry => joinPath(source.path, entry.name, source.provider)),
      beginAction([source, target]));
  }

  function canResumeCopy(side, entries) {
    const source = panes[side];
    const target = panes[side === "left" ? "right" : "left"];
    return (source.provider === "local" || resumableProtocols.has(source.provider))
      && target.provider === "local"
      && entries.length > 0 && entries.every(entry => entry.is_file && !entry.is_symlink);
  }

  async function resumableCopy(side = activeSide()) {
    if (enqueueBlocked()) return;
    const source = paneScope(side);
    const target = paneScope(side === "left" ? "right" : "left");
    const entries = safeSelectedEntries(side, t("ws.actions.resumableCopyAction"));
    if (!entries) return;
    if (!canResumeCopy(side, entries)) {
      showDock(`<span class="pill none">${escapeHtml(t("ws.actions.resumableCopyPill"))}</span>${escapeHtml(t("ws.actions.resumableCopyHint"))}`, { closable: true });
      return;
    }
    const remoteProtocol = resumableProtocols.get(source.provider);
    let finishPreparation;
    let requestId;
    if (remoteProtocol) {
      if (downloadPreparing) return;
      downloadPreparing = true;
      const clientId = crypto.randomUUID();
      requestId = clientId;
      const check = source.provider !== "webdav"
        ? t("ws.actions.resumablePrepChecksum")
        : t("ws.actions.resumablePrepWebdav");
      finishPreparation = showDownloadPreparation(
        `<span class="pill copy">${escapeHtml(t("ws.actions.resumableDownloadPill", { protocol: remoteProtocol }))}</span> ${escapeHtml(check)}`,
        () => invoke("cancel_resumable_copy_preparation", { requestId: clientId }),
      );
    }
    const revision = dockRevision();
    try {
      await invoke("enqueue_resumable_copy", {
        sourceRoot: source.path,
        sourcePaths: entries.map(entry => joinPath(source.path, entry.name, source.provider)),
        targetRoot: target.path,
        ...(remoteProtocol ? { remoteSource: paneEndpoint(source), requestId } : {}),
      });
      if (revision === dockRevision()) {
        showDock(`<span class="pill copy">${escapeHtml(t("ws.actions.resumableEnqueuedPill"))}</span>${escapeHtml(tn("ws.actions.resumableEnqueuedBody", entries.length, { count: entries.length }))}`, { closable: true });
      }
    } catch (error) {
      if (remoteProtocol && errCode(error) === "interrupted") {
        if (revision === dockRevision()) showDock(`<span class="pill none">${escapeHtml(t("ws.actions.resumablePrepCancelled"))}</span>`, { closable: true });
      } else {
        showError(t("ws.actions.copy"), error);
      }
    } finally {
      if (finishPreparation) {
        finishPreparation();
        downloadPreparing = false;
      }
    }
  }

  function captureDrag(side, index) {
    const pane = panes[side];
    const entries = pane.sel.has(index) ? selectedEntries(side) : [pane.entries[index]];
    if (!entries.length || entries.some(entry => !entry || !isEntryNameSafe(entry))) return null;
    return { source: paneScope(side), items: entries.map(entry => joinPath(pane.path, entry.name, pane.provider)) };
  }

  async function copyDrop(side, drag, paths = []) {
    if (enqueueBlocked()) return;
    const target = paneScope(side);
    if (drag) {
      if (!sameScope(drag.source)) return;
      return transfer("copy", drag.source, target, drag.items, beginAction([drag.source, target]));
    }
    return pastePaths("copy", target, paths, undefined, t("ws.actions.originDrop"));
  }

  async function pastePaths(kind, target, paths, onEnqueued, origin = t("ws.actions.originClipboard")) {
    return transferPaths(kind, target, paths, onEnqueued, origin);
  }

  async function copySearchPaths(source, target, hits, sourceIsCurrent) {
    const folders = new Set(hits.filter(hit => hit.observation.kind === "folder")
      .map(hit => joinPath(hit.parent, hit.name, source.provider)));
    const paths = hits.filter(hit => {
      // Ein kopierter Ordner schließt seine ausgewählten Nachfahren ein.
      for (let parent = hit.parent; parent !== null; parent = parentPath(parent, source.provider)) {
        if (folders.has(parent)) return false;
        if (!pathWithin(parent, source.path, source.provider) || parent === source.path) break;
      }
      return true;
    }).map(hit => joinPath(hit.parent, hit.name, source.provider));
    return transferPaths("copy", target, paths, null, t("tools.nameSearch.copyOrigin"), source, sourceIsCurrent);
  }

  async function transferPaths(kind, target, paths, onEnqueued, origin, sourceEndpoint = null, sourceIsCurrent = () => true) {
    if (enqueueBlocked() || !sameScope(target)) return false;
    // Die native Übergabe kann mehrere Ordner betreffen. Jeder Elternordner
    // bleibt ein eigener Quell-Root, den das Backend prüft.
    const groups = new Map();
    for (const path of new Set(paths)) {
      if (typeof path !== "string" || path.endsWith("/") || path.endsWith(pathSeparator(path, sourceEndpoint?.provider))) continue;
      const parent = parentPath(path, sourceEndpoint?.provider);
      if (parent === null) continue;
      if (!groups.has(parent)) groups.set(parent, []);
      groups.get(parent).push(path);
    }
    if (groups.size === 0) {
      showDock(
        `<span class="pill delete">${escapeHtml(t("ws.actions.originNotQueuedPill", { origin }))}</span>${escapeHtml(t("ws.actions.noRegularAbsolutePaths"))}`,
        { closable: true },
      );
      return;
    }
    const action = beginEndpointAction(target, sourceIsCurrent);
    let handled = 0;
    let unchangedMove = false;
    let stopped;
    for (const [path, items] of groups) {
      if (!actionIsCurrent(action) || !sourceIsCurrent()) break;
      const source = sourceEndpoint ? { ...sourceEndpoint, path } : { provider: "local", profileId: null, path };
      const result = await transfer(kind, source, target, items, action, onEnqueued);
      // „skipped" (Quelle ist der Zielordner) lässt die übrigen Gruppen weiterlaufen;
      // Abbruch, Sperre oder Fehler beenden den Drop für alle folgenden Gruppen.
      if (result !== true && result !== "skipped") {
        stopped = result;
        break;
      }
      if (kind === "move" && result === "skipped") unchangedMove = true;
      handled += 1;
    }
    const remaining = groups.size - handled;
    if (remaining > 0) {
      // Ein stiller Teilabbruch wäre Datenverlust aus Nutzersicht: sichtbar machen,
      // wie viele Quellordner dieses Drops nicht eingereiht wurden.
      const detail = t("ws.actions.remainingSourceFolders", { remaining, total: groups.size });
      if (stopped?.error) {
        showError(t("ws.actions.transferIncompleteError", { detail }), stopped.error);
      } else {
        showDock(
          `<span class="pill delete">${escapeHtml(t("ws.actions.originIncompletePill", { origin }))}</span>${escapeHtml(detail)}${stopped?.blockerHtml ? `<br>${stopped.blockerHtml}` : ""}`,
          { closable: true },
        );
      }
    }
    return remaining === 0 && !unchangedMove;
  }

  async function trashSelection() {
    if (directMutationBlocked(t("ws.actions.delete"))) return;
    const side = activeSide();
    const scope = paneScope(side);
    const action = beginAction([scope]);
    const entries = safeSelectedEntries(side, t("ws.actions.trash"));
    if (!entries?.length) return;
    const items = entries.map((entry) => joinPath(scope.path, entry.name, scope.provider));
    if (scope.provider !== "local") {
      const operation = /** @satisfies {import("./routine-file-wire.js").ProviderDeleteRequestWire} */ ({
        endpoint: paneEndpoint(scope), items,
      });
      try {
        const preview = await invoke("check_provider_delete", { request: operation });
        if (!actionIsCurrent(action)) return;
        let confirmation = null;
        if (preview.mode === "quarantine") {
          const bodyHtml = escapeHtml(t("ws.actions.deleteQuarantineBody", {
            items: "\u0001",
            entries: "\u0002",
            bytes: "\u0003",
            provider: scope.provider.toUpperCase(),
            profileId: scope.profileId,
            path: "\u0004",
          }))
            .replace("\u0001", `<b>${preview.plan.items.length}</b>`)
            .replace("\u0002", `<b>${preview.plan.entries}</b>`)
            .replace("\u0003", `<b>${preview.plan.bytes}</b>`)
            .replace("\u0004", `<code>${escapeHtml(scope.path)}</code>`) +
            `<br><br>${escapeHtml(t("ws.actions.deleteQuarantineHint"))}`;
          const choice = await choiceModal(
            t("ws.actions.removeAndBackup"),
            bodyHtml,
            [
              { label: t("ws.common.cancel"), value: "cancel", cls: "ghost" },
              { label: t("ws.actions.removeAndBackup"), value: "quarantine", cls: "danger" },
            ],
          );
          if (!actionIsCurrent(action)) return;
          if (choice !== "quarantine") return;
        } else {
          const limitations = preview.capabilities?.limitations || [];
          const summaryArgs = {
            items: preview.plan.items.length,
            entries: preview.plan.entries,
            bytes: preview.plan.bytes,
          };
          const warning = t("ws.actions.deletePermanentWarning");
          const description = `${t("ws.actions.deletePermanentSummary", { ...summaryArgs, path: scope.path })}\n\n`
            + `${warning}\n\n`
            + limitations.join("\n\n");
          const summaryHtml = escapeHtml(t("ws.actions.deletePermanentSummary", { ...summaryArgs, path: "\u0001" }))
            .replace("\u0001", `<code>${escapeHtml(scope.path)}</code>`);
          const detail = `<p>${summaryHtml}</p>`
            + `<p>${escapeHtml(warning)}</p>`
            + limitations.map(note => `<p>${escapeHtml(note)}</p>`).join("");
          if (preview.confirmation) {
            confirmation = await promptModal(t("ws.actions.deleteLargePrompt", { confirmation: preview.confirmation }), "", { description });
            if (!actionIsCurrent(action) || confirmation !== preview.confirmation) return;
          } else {
            const choice = await choiceModal(t("ws.actions.deletePermanent"), detail,
              [{ label: t("ws.common.cancel"), value: "cancel", cls: "ghost" }, { label: t("ws.actions.deletePermanent"), value: "confirm", cls: "danger" }]);
            if (!actionIsCurrent(action) || choice !== "confirm") return;
          }
        }
        if (!actionIsCurrent(action)) return;
        const request = /** @satisfies {import("./routine-file-wire.js").EnqueueProviderDeleteRequestWire} */ ({
          ...operation,
          mode: preview.mode,
          expectedPlan: preview.plan,
          confirmation,
          effectsConfirmed: true,
        });
        await invoke("enqueue_provider_delete", { request });
        if (!actionIsCurrent(action)) return;
        const label = preview.mode === "quarantine"
          ? t("ws.actions.removeAndBackup")
          : t("ws.actions.deletePermanent");
        showDock(
          `<span class="pill delete">${escapeHtml(label)}</span>${escapeHtml(tn("ws.actions.deleteQueuedBody", items.length, { count: items.length }))}`,
          { closable: true },
        );
      } catch (error) {
        if (actionIsCurrent(action)) showError(t("ws.actions.remoteDeleteError"), error);
      }
      return;
    }
    try {
      if (!actionIsCurrent(action)) return;
      const result = await invoke("trash_paths", { items });
      // Ein unklarer Ausgang ist weder Erfolg noch Fehlschlag und wird deshalb
      // eigens benannt: `trashed + failed + unclear` ergibt die Gesamtzahl.
      const bilanz = [
        result.failed ? t("ws.actions.trashFailedCount", { count: result.failed }) : "",
        result.unclear ? t("ws.actions.trashUnclearCount", { count: result.unclear }) : "",
      ].filter(Boolean);
      const detail = result.errors.length
        ? ` · ${escapeHtml(bilanz.length ? bilanz.join(", ") : t("ws.common.warning"))}: ${escapeHtml(result.errors.join("; "))}`
        : "";
      showDock(
        `<span class="pill ok">${escapeHtml(t("ws.actions.trash"))}</span>${escapeHtml(tn("ws.actions.trashedBody", result.trashed, { count: result.trashed }))}${detail}`,
        { closable: true },
      );
      await refreshMatchingPanes(scope);
    } catch (error) {
      // Der Aufruf kann nach Teilwirkung scheitern. Auch dann bleibt sein Fehler
      // sichtbar und jede noch passende Pane liest den tatsächlichen Bestand neu.
      showError(t("ws.common.error"), error);
      await refreshMatchingPanes(scope).catch(() => {});
    }
  }

  async function renameCursor() {
    if (directMutationBlocked(t("ws.actions.rename"))) return;
    const side = activeSide();
    const pane = panes[side];
    const entry = pane.entries[pane.cursor];
    if (!entry) return;
    const scope = paneScope(side);
    const action = beginAction([scope]);
    const entryName = entry.name;
    // F2 wirkt ausschließlich auf den Cursor-Eintrag — genau der muss sicher
    // dekodierbar sein. Die Auswahl kann nach Strg-Klick ein ANDERER, sicherer
    // Eintrag sein; eine Auswahlprüfung würde dann fälschlich passieren und der
    // verlustbehaftete Anzeigename einen fremden Servereintrag umbenennen.
    if (!isEntryNameSafe(entry)) {
      showDock(
        `<span class="pill delete">${escapeHtml(t("ws.common.unsafeFilenamePill"))}</span>${escapeHtml(t("ws.actions.unsafeFilenameBody", { action: t("ws.actions.rename") }))}`,
        { closable: true },
      );
      return;
    }
    /** @type {import("./routine-file-wire.js").RenameInteractionContractWire} */
    let contract = { kind: "existing" };
    if (scope.provider !== "local") {
      try {
        contract = await invoke("provider_rename_contract", { endpoint: paneEndpoint(scope) });
      } catch (error) {
        if (actionIsCurrent(action)) showError(t("ws.common.error"), error);
        return;
      }
      if (!actionIsCurrent(action)) return;
      if (contract.kind === "blocked") {
        showDock(`<span class="pill warn">${escapeHtml(t("ws.actions.rename"))}</span>${escapeHtml((contract.blockers || []).join(" · "))}`, { closable: true });
        return;
      }
    }
    const name = await promptModal(t("ws.actions.rename"), entryName, {
      copyableDescription: contract.kind === "confirmed",
      description: contract.kind === "confirmed"
        ? [contract.execution_class === "best_effort" ? t("ws.common.bestEffort") : t("ws.common.guarded"), ...(contract.limitations || [])].join(" · ")
        : "",
    });
    if (!actionIsCurrent(action)) return;
    if (name == null || name.trim() === "" || name === entryName) return;
    try {
      const path = joinPath(scope.path, entryName, scope.provider);
      let newPath;
      let resultDetail = "";
      if (!actionIsCurrent(action)) return;
      if (scope.provider === "local") {
        newPath = await invoke("rename_path", { path, newName: name });
      } else {
        // Der Core liefert ein eindeutiges, rückgelesenes Resultat samt
        // Ausführungsklasse. Das Frontend zeigt es nur an und erfindet keine
        // eigene Providerlogik: Eine Kollision ist keine Ausnahme, sondern ein
        // sichtbares Ergebnis ohne Mutation.
        const request = /** @satisfies {import("./routine-file-wire.js").RenameProviderPathRequestWire} */ ({
          endpoint: paneEndpoint(scope),
          path,
          newName: name,
          ...(contract.kind === "confirmed" ? { expectedExecutionClass: contract.execution_class } : {}),
        });
        const report = await invoke("rename_provider_path", { request });
        if (report.outcome === "collision") {
          // Dieselbe dreiwertige Auskunft wie im CLI: Ordner, Datei oder (bei
          // einer erst serverseitig erkannten späten Kollision) unbestimmt.
          const existing = report.existingIsDir === true
            ? t("ws.actions.existingFolder")
            : report.existingIsDir === false
              ? t("ws.actions.existingFile")
              : t("ws.actions.existingEntry");
          showDock(
            `<span class="pill warn">${escapeHtml(t("ws.actions.rename"))}</span>${escapeHtml(t("ws.actions.renameCollision", { name: name.trim(), existing }))}`,
            { closable: true },
          );
          return;
        }
        newPath = report.newPath;
        // Einschränkungen hängen an JEDER verfügbaren Ausführungsklasse: Auch ein
        // abgesichertes Umbenennen schützt nur das Ziel, während die Quelle allein
        // über ihren Pfad gebunden bleibt (core/src/remote_real_mode.rs). Sie
        // deshalb immer anzeigen; Klasse und Reconnect-Bestätigung stehen nur als
        // zusätzliche Angabe davor. Ein kurzer Hinweis statt einer modalen Warnung.
        const notes = [];
        if (report.class === "best_effort") notes.push(t("ws.common.bestEffort"));
        if (report.verifiedAfterReconnect) {
          notes.push(t("ws.actions.verifiedAfterReconnect"));
        }
        const limitations = Array.isArray(report.limitations) ? report.limitations : [];
        resultDetail = [...notes, ...limitations].join(" · ");
      }
      const newName = baseName(newPath, scope.provider);
      showDock(
        `<span class="pill ok">${escapeHtml(t("ws.actions.renamedPill"))}</span>${escapeHtml(newName)}`
          + (resultDetail ? ` · ${escapeHtml(resultDetail)}` : ""),
        { closable: true },
      );
      await refreshMatchingPanes(scope, newName);
    } catch (error) {
      const unclear = errCode(error) === "outcome_unclear";
      showError(unclear ? t("ws.common.outcomeUnclear") : t("ws.common.error"), error, { foldDetails: unclear });
      // Auch ein Fehler kann nach bereits vollzogener Wirkung eintreffen. Jede
      // noch passende Pane liest deshalb neu; eine andere Navigation bleibt stehen.
      await refreshMatchingPanes(scope).catch(() => {});
    }
  }

  async function newFolder() {
    if (directMutationBlocked(t("ws.actions.createFolder"))) return;
    const side = activeSide();
    const scope = paneScope(side);
    const action = beginAction([scope]);
    // Eine Pane ohne Pfad ist keine gültige Grundlage: `setPaneLocation` leert
    // `pane.path` beim Endpunktwechsel, und scheitert das erste Listing, bleibt der
    // Leerstring stehen. Er würde als `parent` an das Backend gehen und dort als
    // relativer Name an der kanonischen Provider-Root landen — der Ordner entstünde
    // also an einer Stelle, die der Nutzer nie gesehen hat. Deshalb sichtbar
    // abbrechen statt still.
    if (!scope.path) {
      showDock(
        `<span class="pill warn">${escapeHtml(t("ws.actions.createFolder"))}</span>${escapeHtml(t("ws.actions.createFolderNoPath"))}`,
        { closable: true },
      );
      return;
    }
    let contract = null;
    if (scope.provider !== "local") {
      try {
        contract = await invoke("provider_folder_contract", { endpoint: paneEndpoint(scope) });
      } catch (error) { if (actionIsCurrent(action)) showError(t("ws.actions.createFolder"), error); return; }
      if (!actionIsCurrent(action)) return;
      if (!contract.execution_class) {
        showDock(`<span class="pill warn">${escapeHtml(t("ws.actions.createFolderBlockedPill"))}</span>${escapeHtml((contract.blockers || []).join("; "))}`, { closable: true });
        return;
      }
    }
    const name = await promptModal(t("ws.actions.newFolder"), t("ws.actions.newFolder"), {
      copyableDescription: Boolean(contract),
      description: (contract?.limitations || []).join(" ") || null,
    });
    if (!actionIsCurrent(action)) return;
    if (name == null || name.trim() === "") return;
    try {
      // Lokal und Remote teilen denselben Kernpfad (Namensprüfung, späte Kollision,
      // reine AddOnly-Mutation). Remote geht immer als vollständiger Endpunkt an
      // EIN Backend-Kommando; das Frontend kennt keine providerspezifischen Commands.
      if (!actionIsCurrent(action)) return;
      const report = contract?.execution_class
        ? await invoke("create_provider_folder", {
          endpoint: paneEndpoint(scope),
          name,
          expectedExecutionClass: contract.execution_class,
        })
        : await invoke("create_folder", { parent: scope.path, name });
      const path = typeof report === "string" ? report : report.path;
      const notes = typeof report === "string" ? [] : report.limitations || [];
      const folderName = baseName(path, scope.provider);
      showDock(
        `<span class="pill ok">${escapeHtml(t("ws.actions.folderCreatedPill"))}</span>${escapeHtml(folderName)}${notes.length ? ` · ${escapeHtml(notes.join(" · "))}` : ""}`,
        { closable: true },
      );
      await refreshMatchingPanes(scope, folderName);
    } catch (error) {
      const unclear = errCode(error) === "outcome_unclear";
      showError(unclear ? t("ws.common.outcomeUnclear") : t("ws.common.error"), error, { foldDetails: unclear });
      await refreshMatchingPanes(scope).catch(() => {});
    }
  }

  async function resumeGeneratedUpload(entry) {
    if (!entry.generated_source || entry.attention?.type !== "ConflictsChanged") return;
    return transfer("copy", { provider: "local", path: "" }, { provider: "local", path: "" }, [], beginAction([]), null,
      { operationId: entry.operation_id, label: entry.generated_source.label });
  }

  return {
    resumableCopy,
    canResumeCopy,
    resumeGeneratedUpload,
    capturePasteTarget: paneScope,
    copySearchPaths,
    pastePaths,
    captureDrag,
    copyDrop,
    newFolder,
    refreshBothPanes,
    renameCursor,
    selectedEntries,
    transferToOther,
    trashSelection,
  };
}

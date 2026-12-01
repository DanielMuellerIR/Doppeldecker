import { invoke } from "./tauri-api.js";
import { createTransferDetails } from "./transfer-details.js";
import { $, $$, escapeHtml } from "./ui-utils.js";

/** Gemeinsame Dock- und Fortschrittsanzeige für Datei-, Sync- und Queue-Läufe.
 * Der fachliche Laufzustand bleibt im Orchestrator und wird nur über setRunning gesetzt. */
export function createOperationUi({ planSummaryHtml, setRunning, captureEndpoints = () => [] }) {
  const contexts = new Map();
  const completed = new Set();
  const transferDetails = createTransferDetails();
  let activeContext = null;
  let dockRevision = 0;

  const runKey = context => `${context?.operationId}/${context?.attempt || 0}`;

  function bindContext(context) {
    if (!context?.operationId || !Array.isArray(context.affectedEndpoints)) return;
    if (completed.has(runKey(context))) return;
    const bound = { operationId: context.operationId, attempt: context.attempt || 0,
      affectedEndpoints: context.affectedEndpoints.map(endpoint => ({ ...endpoint })) };
    contexts.set(runKey(context), bound);
    if (contexts.size > 256) contexts.delete(contexts.keys().next().value);
    if (runKey(activeContext) === runKey(context)) activeContext = bound;
  }

  function acceptEvent(payload) {
    const id = payload?.operationId;
    if (!id) return true;
    if (completed.has(runKey(payload)) || (activeContext?.operationId && runKey(activeContext) !== runKey(payload))) return false;
    bindContext(payload);
    activeContext = contexts.get(runKey(payload)) || { operationId: id, attempt: payload.attempt || 0, affectedEndpoints: captureEndpoints() };
    return true;
  }
  // Die Dock-Knöpfe gehören zur Anzeige selbst und werden hier direkt verdrahtet.
  $("#btn-cancel").addEventListener("click", () => invoke("cancel_sync"));
  $("#btn-dock-close").addEventListener("click", () => { $("#dock").hidden = true; });
  $("#btn-toggle-list").addEventListener("click", () => {
    const list = $("#actions-list");
    list.hidden = !list.hidden;
    $("#btn-toggle-list").textContent = list.hidden ? "Details" : "Weniger";
  });

  function showDock(summaryHtml, options = {}) {
    if (!options.keepTransfer && transferDetails.clearCompleted()) $("#progress").hidden = true;
    dockRevision += 1;
    $("#dock").hidden = false;
    $("#dock-summary").innerHTML = summaryHtml;
    if (!options.keepList) {
      $("#actions-list").hidden = true;
      $("#btn-toggle-list").hidden = !options.showList;
    }
    if (options.showList) $("#btn-toggle-list").hidden = false;
  }

  function showDownloadPreparation(summaryHtml, cancel) {
    const button = $("#btn-cancel-resume-preparation");
    const preparation = $("#resume-preparation");
    const summary = $("#resume-preparation-summary");
    summary.innerHTML = summaryHtml;
    preparation.hidden = false;
    button.textContent = "Downloadvorbereitung abbrechen";
    button.disabled = false;
    button.onclick = async () => {
      button.disabled = true;
      button.textContent = "Abbruch angefordert …";
      try {
        await cancel();
      } catch {
        button.disabled = false;
        button.textContent = "Downloadvorbereitung abbrechen";
      }
    };
    return () => {
      button.onclick = null;
      preparation.hidden = true;
      summary.replaceChildren();
    };
  }

  function setLocked(locked) {
    $("#app").classList.toggle("operation-running", locked);
    // Der Lauf besitzt seinen vorbereiteten Plan. Nur dessen Bedienelemente
    // bleiben gesperrt; sichtbare Panes und weitere Queueaufträge sind unabhängig.
    const auswahl = $$(".sync-view button:not(#btn-sync-close), .sync-view input:not(#sync-add), .sync-view textarea, #btn-quarantine");
    $("#btn-sync-close").textContent = locked ? "Dateiansicht" : "Schließen";
    if (locked) {
      // Beim Sperren merken, was schon aus fachlichen Gründen gesperrt war.
      auswahl.forEach(element => {
        if (element.dataset.lockedBefore === undefined) {
          element.dataset.lockedBefore = element.disabled ? "1" : "";
        }
        element.disabled = true;
      });
      return;
    }
    // Beim Freigeben nur die Laufsperre zurücknehmen. Zuvor hob das Laufende jede
    // Sperre auf — auch die von Quarantäne- und Realmodus-Knopf, die eine fehlende
    // Providerfähigkeit gesetzt hatte. Der Knopf war danach klickbar, während
    // Zähler und Titel weiter „gesperrt" sagten.
    auswahl.forEach(element => {
      element.disabled = element.dataset.lockedBefore === "1" || element.dataset.tabUnavailable === "true";
      delete element.dataset.lockedBefore;
    });
  }

  /**
   * Versetzt die Oberfläche in den Laufzustand: Abbruch und Fortschritt sichtbar,
   * Balken auf null, Planbedienelemente gesperrt. Der Text darüber unterscheidet sich
   * je nach Art des Laufs und kommt deshalb vom Aufrufer.
   */
  function startRun(phaseText, context) {
    activeContext = contexts.get(runKey(context))
      || { operationId: context?.operationId, attempt: context?.attempt || 0, affectedEndpoints: captureEndpoints() };
    setRunning(true);
    setLocked(true);
    $("#btn-cancel").textContent = context?.pausable ? "Kopie pausieren" : "Abbrechen";
    $("#btn-cancel").hidden = false;
    transferDetails.start(context);
    $("#progress").hidden = false;
    $("#progress-status").hidden = false;
    $("#bar-fill").value = 0;
    $("#prog-text").textContent = phaseText;
    $("#prog-text").title = phaseText;
  }

  function startFile(label, context) {
    startRun(label, context);
    showDock(`<span class="pill copy">${escapeHtml(label)}</span>`, {});
  }

  function startSync(plan, context) {
    const execution = context?.localExecution;
    const bestEffort = context?.bestEffort || execution && (execution.new_file_commit === "best_effort" || !execution.file_flush || !execution.directory_flush);
    startRun(context?.simulated ? "Simulierter Testlauf startet …" : "Sync-Ausführung startet …", context);
    showDock(`<span class="pill ${context?.simulated ? "none" : "copy"}">${context?.simulated ? "Simulation · keine Dateiänderungen" : bestEffort ? "Best-Effort-Sync-Ausführung" : execution ? "Abgesicherte Sync-Ausführung" : "Echte Sync-Ausführung"}</span>` + planSummaryHtml(plan), { keepList: true });
  }

  function update(progress, isFileOperation = false) {
    if (!acceptEvent(progress)) return;
    const ratio = progress.bytes_total > 0 ? progress.bytes_done / progress.bytes_total
      : progress.files_total > 0 ? progress.files_done / progress.files_total : 0;
    // Der Fortschritt zählt geschriebene Bytes. Der Erfolg folgt erst mit dem
    // Abschlussereignis nach Prüfung, Commit und Queue-Journal.
    $("#bar-fill").value = Math.min(99, ratio * 100);
    const lastFile = progress.files_done + 1 >= progress.files_total;
    const progressPhase = progress.phase === "copy" && ratio >= 1 && lastFile ? "copy_finalize" : progress.phase;
    if (isFileOperation) transferDetails.observe({ ...progress, phase: progressPhase });
    const phase = {
      copy: "Kopiere",
      copy_finalize: "Prüfe und übernehme",
      resumable_verify: "Prüfe Teilkopie",
      move: "Verschiebe",
      move_finalize: "Prüfe und übernehme",
      metadata: "Übertrage Metadaten",
      archive_pack: "Erstelle ZIP-Archiv",
      archive_extract_extracting: "Entpacke Archiv",
      archive_extract_verifying: "Prüfe entpackten Inhalt",
      archive_extract_committing: "Übernehme entpackte Datei",
      archive_upload_ready: "Bereite Archivupload vor",
      archive_finalize: "Schließe ZIP-Archiv ab",
      archive_verify: "Prüfe ZIP-Archiv",
      archive_commit: "Übernehme ZIP-Zielnamen",
      generated_cleanup: "Bereinige lokalen Zwischenstand",
      quarantine: "Sichere",
      delete: "Lösche",
      done: "Schließe Vorgang ab",
      cancelled: "Abgebrochen",
    }[progressPhase] || progressPhase;
    const current = progress.current ? ` · ${progress.current}` : "";
    const count = progress.phase === "archive_upload_ready" ? "" : ` ${progress.files_done}/${progress.files_total}`;
    const status = `${phase}${count}${current}`;
    $("#prog-text").textContent = status;
    $("#prog-text").title = status;
  }

  function end(summary) {
    const finished = activeContext;
    activeContext = null;
    if (finished?.operationId) {
      contexts.delete(runKey(finished));
      completed.add(runKey(finished));
      if (completed.size > 256) completed.delete(completed.values().next().value);
    }
    setRunning(false);
    setLocked(false);
    $("#btn-cancel").hidden = true;
    const showCompletedTransfer = transferDetails.finish(summary);
    if (summary && !summary.cancelled) $("#bar-fill").value = 100;
    $("#progress-status").hidden = showCompletedTransfer;
    $("#progress").hidden = !showCompletedTransfer;
    return finished;
  }

  return { acceptEvent, bindContext, dockRevision: () => dockRevision, end, setLocked, showDock, showDownloadPreparation, startFile, startSync, update };
}

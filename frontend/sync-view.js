import { t } from "./i18n.js";
import { $ } from "./ui-utils.js";

/** Eigenständiger Sync-Modus: ein bewusst betretener Overlay-Zustand mit
 * Optionen-Panel und Plan-Vorschau. Hält ausschließlich die sichtbare Auswahl und
 * die Ansicht-Ereignisse; der Kern validiert Optionen, Capabilities und Plan
 * unabhängig von diesem UI-Zustand erneut. */
export function createSyncView({
  discardPreparation,
  endpoints,
  onDirectionChanged,
  onMetadataChanged,
  remoteSyncContext,
  running,
}) {
  let direction = "lr";
  let mode = "AddOnly";
  let compare = "SizeAndTime";
  let metadata = "Portable";
  let exclude = [];
  let mtimeTolerance = 2;
  let wiredActions = null;
  let previewTimer = null;
  let revision = 0;
  let realTestEnabled = false;

  const view = () => $("#sync-view");
  const isOpen = () => !view().hidden;

  // ---------------------------------------------------------------------
  // Sichtbare Auswahl <-> interner Zustand
  // ---------------------------------------------------------------------
  // Eine bewusste Ausnahme gilt nur für die gewählte Richtung und diese
  // beiden Ordner. Sie ist kein Teil der speicherbaren Auftragsoptionen.
  let unprotectedPair = null;
  function pairKey() {
    const { sourcePane, targetPane } = endpoints();
    return JSON.stringify([direction, mode, ...[sourcePane, targetPane].map(pane =>
      [pane.provider, pane.profileId, pane.profileRevision, pane.path, pane.loadSeq])]);
  }
  function skipLocalBackup() {
    return unprotectedPair !== null && unprotectedPair === pairKey()
      && direction !== "both" && mode !== "AddOnly" && endpoints().targetPane.provider === "local";
  }
  function resetBackup() {
    unprotectedPair = null;
    $("#sync-skip-backup").checked = false;
  }

  function readEffects() {
    const mirror = $("#sync-mirror").checked;
    const update = $("#sync-update").checked;
    mode = mirror ? "Mirror" : update ? "Update" : "AddOnly";
    // Spiegeln schließt Aktualisieren fachlich ein; die Checkbox spiegelt das
    // sichtbar und bleibt gesperrt, solange Verwaiste entfernt werden sollen.
    $("#sync-update").checked = mirror || update;
    $("#sync-update").disabled = mirror;
  }

  function applyMode() {
    $("#sync-mirror").checked = mode === "Mirror";
    $("#sync-update").checked = mode !== "AddOnly";
    $("#sync-update").disabled = mode === "Mirror";
  }

  function applyMetadata() {
    const radio = $(`#sync-metadata-group [value=${metadata}]`);
    if (radio) radio.checked = true;
    onMetadataChanged();
  }

  function ensureContentHash() {
    if (compare === "ContentHash") return;
    compare = "ContentHash";
    const radio = $("#sync-compare-group [value=ContentHash]");
    if (radio) radio.checked = true;
  }

  // ---------------------------------------------------------------------
  // Kopf-Chips: Wer ist Quelle, wer ist Ziel?
  // ---------------------------------------------------------------------
  function protoLabel(pane) {
    if (!pane || pane.provider === "local" || !pane.provider) return t("syncui.common.local");
    if (pane.provider === "ftps" && pane.securityStatus === "plaintext") return t("syncui.syncView.protoFtpPlaintext");
    if (pane.provider === "ftps" && pane.securityStatus === "tls_identity_unverified") {
      return t("syncui.syncView.protoFtpsUnverified");
    }
    return { sftp: "SFTP", ftps: "FTPS", webdav: "WebDAV", smb: "SMB" }[pane.provider] || pane.provider;
  }

  function renderExecution() {
    const fast = $("#sync-compare-group [value=SizeAndTime]");
    fast.disabled = metadata !== "Portable";
    fast.parentElement.title = fast.disabled
      ? t("syncui.syncView.fastDisabledTitle")
      : t("syncui.syncView.fastEnabledTitle");
    if (!skipLocalBackup()) resetBackup();
    const remote = remoteSyncContext();
    const both = direction === "both";
    $("#sync-job-save").disabled = both;
    $("#sync-metadata-group").title = remote?.protocol === "content"
      ? t("syncui.syncView.metadataContentTitle")
      : t("syncui.syncView.metadataDefaultTitle");
    const canChoose = !both && mode !== "AddOnly" && endpoints().targetPane.provider === "local";
    $("#sync-backup-choice").hidden = !canChoose;
    $("#sync-backup-help").hidden = !canChoose;
    $("#sync-backup-help").textContent = skipLocalBackup()
      ? (mode === "Mirror" ? t("syncui.syncView.backupHelpMirrorPermanent") : t("syncui.syncView.backupHelpUpdatePermanent"))
      : t("syncui.syncView.backupHelpDefault");
    // Der bidirektionale Request besitzt keine Einwegoptionen. Seine festen
    // Inhalts-/Metadatenbelege dürfen keine hier wirkungslose Auswahl vortäuschen.
    for (const id of ["sync-effects-group", "sync-compare-group", "sync-metadata-group", "sync-exclude-group", "sync-metadata-note-title", "btn-real"]) {
      $(`#${id}`).hidden = both;
    }
    if (skipLocalBackup()) $("#btn-real").hidden = true;
    const normalLocal = !both && !remote && mode !== "Mirror";
    $("#btn-sync-simulate").hidden = both || Boolean(remote) || (mode === "Mirror" && !realTestEnabled);
    $("#btn-sync").textContent = both
      ? t("sync.btn.prepareBidirectional")
      : remote || normalLocal
      ? t("sync.btn.prepare")
      : realTestEnabled
      ? t("sync.btn.realTest")
      : t("sync.btn.mirrorSimulate");
    $("#sync-execution-note").textContent = skipLocalBackup()
      ? t("sync.note.skipBackup")
      : both || remote || normalLocal
      ? t("sync.note.previewFollows")
      : realTestEnabled
      ? t("sync.note.realSandbox")
      : t("sync.note.previewSimulate");
  }

  function renderChips() {
    renderExecution();
    const { source, target, sourcePane, targetPane } = endpoints();
    const both = direction === "both";
    // Bei „in beide Richtungen" gibt es keine Quelle/Ziel-Rollen; die Chips
    // zeigen dann neutral die beiden Panes (endpoints() liefert links zuerst).
    $("#sync-source-role").textContent = both ? t("sync.role.left") : t("sync.role.source");
    $("#sync-target-role").textContent = both ? t("sync.role.right") : t("sync.role.target");
    $("#sync-arrow").textContent = both ? "↔" : "→";
    // Die Chips ellipsieren lange Pfade vorn (CSS direction: rtl), damit das
    // aussagekräftige Ende sichtbar bleibt. Damit dabei führende/abschließende
    // Slashes nicht umsortiert werden, bleibt der Pfad ein expliziter LTR-Lauf.
    const ltr = text => "\u202A" + (text || "") + "\u202C";
    $("#sync-source-path").textContent = ltr(source);
    $("#sync-source-path").title = source || "";
    $("#sync-target-path").textContent = ltr(target);
    $("#sync-target-path").title = target || "";
    $("#sync-source-proto").textContent = protoLabel(sourcePane);
    $("#sync-target-proto").textContent = protoLabel(targetPane);
  }

  // ---------------------------------------------------------------------
  // Vorschau-Planung: lokal automatisch, remote bewusst per Knopf (die
  // Remote-Vorschau bindet Identität, Listings und ein einmaliges Permit).
  // ---------------------------------------------------------------------
  function clearPlanArea() {
    $("#sync-summary").innerHTML = "";
    $("#sync-plan-exclusions").hidden = true;
    $("#sync-plan-exclusions").innerHTML = "";
    $("#sync-actions").innerHTML = "";
    $("#sync-actions").hidden = false;
    $("#sync-comparison").hidden = true;
    $("#sync-comparison-list").innerHTML = "";
    $("#sync-comparison-categories").textContent = "";
  }

  function showHint(text, { remoteButton = false } = {}) {
    clearPlanArea();
    $("#sync-hint-text").textContent = text;
    $("#sync-preview-remote").hidden = !remoteButton;
    $("#sync-hint").hidden = false;
  }

  function schedulePreview() {
    if (!isOpen() || running()) return;
    clearTimeout(previewTimer);
    previewTimer = setTimeout(() => {
      if (!isOpen() || running()) return;
      if (direction === "both") {
        showHint(t("syncui.syncView.hintBidirectional"));
        return;
      }
      const remote = remoteSyncContext();
      if (remote) {
        showHint(
          skipLocalBackup()
            ? t("syncui.syncView.hintRemoteSkipBackup")
            : t("syncui.syncView.hintRemoteDefault"),
          { remoteButton: true },
        );
        return;
      }
      $("#sync-hint").hidden = true;
      wiredActions?.preview();
    }, 160);
  }

  function reconcileOptions(profileChosen = false) {
    // Beim Kontextwechsel die gewählte Wirkung bewahren. Nur eine explizite
    // Profilwahl darf stattdessen den strikten Mirror auf Update zurücknehmen.
    if (mode === "Mirror" && metadata === "NativeBestEffort" && remoteSyncContext()?.protocol !== "content") {
      if (profileChosen) {
        mode = "Update";
        applyMode();
      } else {
        metadata = "NativeStrict";
        applyMetadata();
      }
    }
    if (metadata !== "Portable") ensureContentHash();
  }

  function optionChanged() {
    reconcileOptions();
    revision += 1;
    renderExecution();
    showHint(t("syncui.syncView.hintReplanning"));
    discardPreparation();
    schedulePreview();
  }

  // ---------------------------------------------------------------------
  // Öffnen/Schließen des Modus
  // ---------------------------------------------------------------------
  function open() {
    if (isOpen() || running()) return;
    revision += 1;
    $("#app").classList.add("sync-mode");
    $("#btn-sync-mode").setAttribute("aria-pressed", "true");
    view().hidden = false;
    reconcileOptions();
    renderChips();
    clearPlanArea();
    schedulePreview();
    $("#sync-direction-group input:checked")?.focus();
  }

  function close({ restoreFocus = true } = {}) {
    if (!isOpen()) return;
    revision += 1;
    clearTimeout(previewTimer);
    resetBackup();
    view().hidden = true;
    $("#app").classList.remove("sync-mode");
    $("#btn-sync-mode").setAttribute("aria-pressed", "false");
    discardPreparation();
    if (restoreFocus) $(".pane.active .listing")?.focus();
  }

  function reopenForJob(job) {
    resetBackup();
    direction = job.direction;
    ({ mode, compare, metadata, mtime_tolerance: mtimeTolerance, exclude = [] } = job.options);
    $(`#sync-direction-group [value=${direction}]`).checked = true;
    $(`#sync-compare-group [value=${compare}]`).checked = true;
    $("#sync-exclude").value = exclude.join("\n");
    applyMode();
    applyMetadata();
    onDirectionChanged();
    open();
  }

  // ---------------------------------------------------------------------
  // Verdrahtung
  // ---------------------------------------------------------------------
  function wire(actions) {
    wiredActions = actions;
    const start = async action => {
      if (running()) return;
      const ownerRevision = revision;
      const queued = await action();
      if (queued && ownerRevision === revision) close();
    };

    $("#sync-direction-group").addEventListener("change", event => {
      resetBackup();
      direction = event.target.value;
      onDirectionChanged();
      renderChips();
      optionChanged();
    });

    $("#sync-effects-group").addEventListener("change", event => {
      if (event.target.id === "sync-skip-backup") {
        unprotectedPair = event.target.checked ? pairKey() : null;
      } else {
        resetBackup();
        readEffects();
      }
      optionChanged();
    });

    $("#sync-compare-group").addEventListener("change", event => {
      compare = event.target.value;
      optionChanged();
    });

    $("#sync-metadata-group").addEventListener("change", event => {
      metadata = event.target.value;
      reconcileOptions(true);
      onMetadataChanged();
      optionChanged();
    });

    $("#sync-exclude").addEventListener("input", event => {
      exclude = event.target.value.split("\n").filter(pattern => pattern !== "");
      optionChanged();
    });

    $("#sync-preview-remote").addEventListener("click", () => actions.preview());

    $("#btn-sync-close").addEventListener("click", () => close());

    $("#btn-sync").addEventListener("click", async () => {
      if (running()) return;
      if (direction === "both") return actions.bidirectional();
      // Nach erfolgreichem Einreihen in die Queue schließt sich der Modus; bei
      // abgebrochenen Bestätigungen bleibt er mit dem sichtbaren Plan offen.
      await start(actions.sync);
    });

    $("#btn-real").addEventListener("click", () => {
      if (direction === "both") return;
      // Die beim Öffnen geplante Vorschau darf den gerade begonnenen
      // Bestätigungsdialog nicht durch discardPreparation entwerten.
      clearTimeout(previewTimer);
      actions.real();
    });
    $("#btn-sync-simulate").addEventListener("click", () => start(actions.simulate));
  }

  function onPanesChanged() {
    if (!skipLocalBackup()) resetBackup();
    if (!isOpen()) return;
    reconcileOptions();
    revision += 1;
    renderChips();
    const { sourcePane, targetPane } = endpoints();
    if (sourcePane?.navigationPending || targetPane?.navigationPending) {
      clearTimeout(previewTimer);
      showHint(t("syncui.syncView.hintLoadingFolder"));
      return;
    }
    showHint(t("syncui.syncView.hintReplanning"));
    schedulePreview();
  }

  return {
    close,
    skipLocalBackup,
    setSafetyInfo: info => { realTestEnabled = Boolean(info.real_enabled); renderExecution(); },
    compare: () => compare,
    direction: () => direction,
    ensureContentHash,
    isOpen,
    metadata: () => metadata,
    mode: () => mode,
    onPanesChanged,
    open,
    reopenForJob,
    revision: () => revision,
    options: () => ({ mode, compare, metadata, mtime_tolerance: mtimeTolerance, exclude: direction === "both" ? [] : [...exclude] }),
    toggle: () => (isOpen() ? close() : open()),
    wire,
  };
}

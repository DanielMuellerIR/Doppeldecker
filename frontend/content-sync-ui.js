import { createdDirectoryDaclEffectsHtml, createdDirectoryBeforeChildrenEffectsHtml } from "./created-directory-dacl-effects.js";
import { fileDaclEffectsHtml } from "./file-dacl-effects.js";
import { directoryDaclEffectsHtml } from "./directory-dacl-effects.js";
import { directoryStreamEffectsHtml } from "./directory-stream-effects.js";
import { t, tn } from "./i18n.js";
import { hideModal, showOwnedModal } from "./modal.js";
import { isReplacingHardlink, localExecutionWarningsHtml } from "./local-execution-ui.js";
import { metadataClassLabels as metadataLabels } from "./metadata-labels.js";
import { syncExclusionReportHtml } from "./plan-view.js";
import { boundSyncEndpoint, oneWayRouteHtml } from "./sync-route.js";
import { syncEffectBreakdownHtml, syncStartText } from "./sync-effects.js";
import { $, escapeHtml, fmtTransferBytes } from "./ui-utils.js";

export function identityDisplay(root) {
  const identity = root?.identity || {};
  if (root?.provider === "Sftp") {
    return `sftp://${identity.server?.host || "?"}:${identity.server?.port || 22}${identity.virtual_root || "/"}`;
  }
  if (root?.provider === "Ftps") {
    const scheme = identity.server?.transport_security === "plaintext" ? "ftp" : "ftps";
    return `${scheme}://${identity.server?.host || "?"}:${identity.server?.port || 21}${identity.virtual_root || "/"}`;
  }
  if (root?.provider === "WebDav") {
    return `${identity.server?.origin || "https://?"}${identity.virtual_root || "/"}`;
  }
  if (root?.provider === "Smb") {
    // Der virtuelle Pfad liegt unter dem Profilroot, nicht direkt unter der Freigabe.
    const path = "/" + [identity.server?.canonical_root || "/", identity.virtual_root || "/"]
      .flatMap(part => part.split("/").filter(Boolean)).join("/");
    const host = identity.server?.host || "?";
    const authority = host.includes(":") && !host.startsWith("[") ? `[${host}]` : host;
    const port = identity.server?.port;
    return `smb://${authority}${port && port !== 445 ? `:${port}` : ""}/${identity.server?.share || "?"}${path}`;
  }
  return identity.display_path || t("syncui.contentSync.unknownTarget");
}

function contentSyncActionLabel(action) {
  if (action === "UpdateFile") return t("syncui.contentSync.action.updateFile");
  if (action === "CreateHardlink") return t("syncui.contentSync.action.createHardlink");
  if (action === "DeleteFile") return t("syncui.contentSync.action.deleteFile");
  if (action === "DeleteDir") return t("syncui.contentSync.action.deleteDir");
  return action;
}

/** Alle Wirkungsangaben stammen aus dem gebundenen Backendplan.
 * @param {import("./real-mode-wire.js").ContentSyncPreviewWire} preview
 * @returns {Promise<false | {effectsConfirmed: true, removalPhrase: string | null}>}
 */
export function confirmContentSync(preview, route = {}) {
  return new Promise(resolve => showOwnedModal("content-sync", token => {
    const modal = $("#modal .modal");
    modal.classList.add("local-sync-modal");
    $("#modal-title").textContent = t("syncui.contentSync.title");
    const plan = preview.plan;
    const metadataIssues = plan.metadata_report?.issues || [];
    const replacements = preview.irreversible_replacements || 0;
    const removals = preview.irreversible_removals || 0;
    const streamEffects = preview.directory_stream_effects || [];
    const daclEffects = preview.directory_dacl_effects || [];
    const fileDaclEffects = preview.file_dacl_effects || [];
    const createdDaclEffects = preview.created_directory_dacl_effects || [];
    const beforeChildrenEffects = preview.created_directory_before_children_effects || [];
    const permanentStreams = streamEffects.some(({ effect }) => ["replace", "remove"].includes(effect.kind));
    const savedReplacements = preview.quarantined_replacements || 0;
    const savedRemovals = preview.quarantined_removals || 0;
    const changes = plan.actions.filter(action => ["UpdateFile", "DeleteFile", "DeleteDir"].includes(action.type) || isReplacingHardlink(action));
    const effects = [];
    if (replacements) effects.push(tn("syncui.contentSync.irreversibleReplacements", replacements));
    if (removals) effects.push(tn("syncui.contentSync.irreversibleRemovals", removals, { bytes: fmtTransferBytes(preview.irreversible_removal_bytes ?? plan.delete_bytes ?? 0) }));
    // Nur bekannte Erläuterungen ausblenden. Neue oder zielbezogene Warnungen
    // bleiben immer sichtbar, insbesondere bei leerer Quelle oder vielen Löschungen.
    const details = [];
    const warnings = [];
    for (const note of preview.limitations || []) {
      if (preview.skip_local_backup && /^(Keine dauerhafte Temp-Recovery:|Best Effort: frischer Bestandscheck|Schneller Vergleich nach Größe und Änderungszeit|Temporary files have no durable recovery\.|Best effort: fresh inventory check|Quick comparison by size and modification time\.)/.test(note)) {
        details.push(note);
      } else {
        warnings.push(note);
      }
    }
    $("#modal-body").innerHTML = `<section class="local-sync-content" tabindex="0" aria-label="${escapeHtml(t("syncui.contentSync.sectionAria"))}">` +
      contentSyncRouteHtml(preview, route) +
      syncEffectBreakdownHtml(contentSyncEffects(preview)) +
      (preview.skip_local_backup ? "" : `<p>${escapeHtml(t("syncui.contentSync.recheckIntro"))}</p>`) +
      `<p>${escapeHtml(t("syncui.contentSync.countsSummary", { copy: plan.copy_count, update: plan.update_count, del: plan.delete_count, bytes: fmtTransferBytes(plan.bytes_to_transfer || 0) }))}</p>` +
      syncExclusionReportHtml(plan) +
      (savedReplacements || savedRemovals ? `<div class="real-card"><strong>${escapeHtml(t("syncui.contentSync.previousVersionsTitle"))}</strong><p>${escapeHtml(t("syncui.contentSync.previousVersionsBody"))}</p></div>` : "") +
      (preview.skip_local_backup || effects.length ? `<div class="real-warning">` +
        (preview.skip_local_backup ? `<strong>${escapeHtml(t("syncui.contentSync.skipBackupLead"))}</strong> ${escapeHtml(t("syncui.contentSync.skipBackupTail"))}` : "") +
        (effects.length ? `<p><strong>${escapeHtml(effects.join(" "))}</strong> ${escapeHtml(t("syncui.contentSync.cannotUndo"))}</p>` : "") +
        "</div>" : "") +
      createdDirectoryDaclEffectsHtml(createdDaclEffects) + createdDirectoryBeforeChildrenEffectsHtml(beforeChildrenEffects) + directoryStreamEffectsHtml(streamEffects) + directoryDaclEffectsHtml(daclEffects) + fileDaclEffectsHtml(fileDaclEffects) +
      localExecutionWarningsHtml(preview.local_execution) +
      (preview.blocked_removals ? `<p class="real-warning">${escapeHtml(t("syncui.contentSync.blockedRemovals", { count: preview.blocked_removals }))}</p>` : "") +
      warnings.map(text => `<p class="real-warning">${escapeHtml(text)}</p>`).join("") +
      (changes.length ? `<details class="sync-effect-paths"${changes.length <= 6 ? " open" : ""}>` +
        `<summary>${escapeHtml(t("syncui.effects.paths", { count: changes.length }))}</summary>` +
        `<ul>${changes.slice(0, 50).map(action => `<li>${escapeHtml(contentSyncActionLabel(action.type))} · <code>${escapeHtml(action.path)}</code></li>`).join("")}</ul></details>` : "") +
      (changes.length > 50 ? `<p>${escapeHtml(t("syncui.contentSync.moreChanges", { count: changes.length - 50 }))}</p>` : "") +
      (details.length ? `<details><summary>${escapeHtml(t("syncui.contentSync.detailsSummary"))}</summary>${details.map(text => `<p>${escapeHtml(text)}</p>`).join("")}</details>` : "") +
      (metadataIssues.length ? `<div class="real-card"><strong>${escapeHtml(t("syncui.contentSync.omittedMetadataTitle"))}</strong><ul>${metadataIssues.slice(0, 50).map(issue => `<li><code>${escapeHtml(issue.path)}</code>: ${escapeHtml(metadataLabels[issue.class] || t("syncui.contentSync.metadataFallback"))} · ${escapeHtml(issue.reason)}</li>`).join("")}</ul></div>` : "") +
      (metadataIssues.length > 50 ? `<p>${escapeHtml(t("syncui.contentSync.moreMetadataIssues", { count: metadataIssues.length - 50 }))}</p>` : "") +
      (plan.skip_count ? `<p>${escapeHtml(t("syncui.common.skippedEntriesNote", { count: plan.skip_count }))}</p>` : "") + `</section>`;
    let phraseInput = null;
    if (preview.removal_confirmation) {
      const label = document.createElement("label");
      label.textContent = t("syncui.common.confirmLargeRemovalLabel");
      const phrase = document.createElement("code"); phrase.textContent = preview.removal_confirmation;
      phraseInput = document.createElement("input"); phraseInput.type = "text";
      phraseInput.autocomplete = "off"; phraseInput.spellcheck = false;
      phraseInput.setAttribute("aria-label", t("syncui.contentSync.removalPhraseAria"));
      label.append(phrase, phraseInput); $("#modal-body section").append(label);
    }
    let objectScopeInput = null;
    if (fileDaclEffects.length) {
      const label = document.createElement("label");
      objectScopeInput = document.createElement("input"); objectScopeInput.type = "checkbox";
      label.append(objectScopeInput, document.createTextNode(t("syncui.contentSync.fileDaclConfirmCheckbox")));
      $("#modal-body section").append(label);
    }
    $("#modal-body").onclick = null;
    const buttons = $("#modal .modal-buttons"); buttons.replaceChildren();
    const cancel = document.createElement("button"); cancel.className = "btn ghost"; cancel.textContent = t("syncui.common.cancel");
    const start = document.createElement("button"); start.className = replacements || removals || permanentStreams || daclEffects.length || fileDaclEffects.length || createdDaclEffects.length || beforeChildrenEffects.length || savedReplacements || savedRemovals ? "btn danger" : "btn primary";
    const startLabel = replacements || removals || permanentStreams || daclEffects.length || fileDaclEffects.length || createdDaclEffects.length || beforeChildrenEffects.length
      ? t("syncui.contentSync.btnConfirmPermanent")
      : savedReplacements || savedRemovals
        ? t("syncui.contentSync.btnConfirmWithBackup")
        : t("syncui.contentSync.btnConfirmStart");
    syncStartText(start, startLabel, plan.actions.filter(action => !action.type.startsWith("Skip")).length);
    const updateStart = () => { start.disabled = Boolean((phraseInput && phraseInput.value !== preview.removal_confirmation) || (objectScopeInput && !objectScopeInput.checked)); };
    phraseInput?.addEventListener("input", updateStart); objectScopeInput?.addEventListener("change", updateStart); updateStart();
    buttons.append(cancel, start);
    let finished = false;
    const finish = value => { if (finished || !hideModal(token)) return; finished = true; modal.classList.remove("local-sync-modal"); resolve(value); };
    cancel.addEventListener("click", () => finish(false)); start.addEventListener("click", () => finish({ effectsConfirmed: true, removalPhrase: phraseInput?.value ?? null }));
    return { focusTarget: cancel, onEscape: () => finish(false) };
  }));
}

function contentSyncEffects(preview) {
  return {
    savedReplacements: preview.quarantined_replacements,
    savedRemovals: preview.quarantined_removals,
    permanentReplacements: preview.irreversible_replacements,
    permanentRemovals: preview.irreversible_removals,
  };
}

function contentSyncRouteHtml(preview, route) {
  const source = { provider: preview.source_provider, ...boundSyncEndpoint(preview.source_identity, preview.source_root) };
  const target = { provider: preview.target_provider, ...boundSyncEndpoint(preview.target_identity, preview.target_root) };
  return oneWayRouteHtml(source, target, route);
}

export function contentSyncPlanPresentation(preview, route) {
  const permanent = preview.irreversible_removals > 0;
  const quarantined = preview.quarantined_removals > 0;
  return { effects: contentSyncEffects(preview), permanentRemovals: permanent === quarantined ? null : permanent,
    routeHtml: contentSyncRouteHtml(preview, route) };
}
